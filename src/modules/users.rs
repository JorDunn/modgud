//! §7's user roster: who gets a tile, and what avatar it shows.
//!
//! Two discovery paths feed one shared pipeline (`docs/ARCHITECTURE.md`,
//! "Decisions", User discovery row): `org.freedesktop.Accounts`
//! (accounts-daemon) when it is on the system bus, else a direct read of
//! `/etc/passwd`. **On this development machine `accounts-daemon` is
//! inactive** (`systemctl is-active accounts-daemon` → `inactive`), so the
//! passwd path is the one actually exercised here and in every test below that
//! doesn't construct its own [`Row`] fixtures.
//!
//! Both paths produce the same intermediate shape, [`Row`]: a plain,
//! `Debug`/`Clone`/`PartialEq` struct with no D-Bus or filesystem type in it,
//! so [`passes`] (the uid/shell/hide/lock filter) and [`load_pictures`] are
//! unit-tested against fixture rows — never a live bus or the real
//! `/etc/passwd` (filter tests must not touch the live file).
//!
//! # The list first, the pictures after
//!
//! [`discover`] reports the users with initials, and then each profile picture
//! as it is ready. A picture is a user's file, so it may be slow or hostile,
//! and no tile and no login waits for it.
//!
//! # Why `Locked` is filtered too
//!
//! AccountsService reports `Locked` next to the properties the rest of the
//! filter uses (uid range, shell, `hide_users`, `SystemAccount`). This module
//! treats a locked account the same as a `nologin` shell: it cannot
//! authenticate, so it does not get a login tile.
//!
//! # Why AccountsService reads `Shell` and `HomeDirectory` too
//!
//! `UserName`, `RealName`, `IconFile`, `SystemAccount` and `Locked` are not
//! every property a [`Row`] needs to exist at all. [`passes`] cannot apply the
//! shell filter without a shell, and the `~/.face` fallback of a profile
//! picture cannot try a candidate without a home directory. Both `Shell` and `HomeDirectory` are real, standard
//! `org.freedesktop.Accounts.User` properties (the same ones a live `busctl
//! introspect` against accounts-daemon shows).
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};

use iced::futures::{SinkExt, Stream};
use iced::widget::image::Handle;
use image::RgbaImage;
use midgard::avatar::{initials_from, Avatar};
use rustix::io::Errno;

use crate::config::GreeterConfig;
use crate::file_threads;
use crate::picture_loads::PictureLoads;
use crate::user_wallpaper::{self, Bounds, NotUsed};

/// uid range §7 tiles are drawn from (`docs/ARCHITECTURE.md`, "Decisions",
/// Users row).
const MIN_UID: u32 = 1000;
const MAX_UID: u32 = 60000;

/// The longest side a decoded avatar photo is downscaled to before becoming
/// a [`Handle`]. Chosen independently of `midgard::theme::SIZES.avatar_lock`
/// (88 px, the *display* diameter — see `avatar.rs`'s doc comment on why
/// decoding stays with the consumer): 176 px is exactly 2x that, enough
/// headroom for a scale-2 HiDPI output without ever handing `iced_wgpu` a
/// multi-megapixel source photo to hold onto for the life of the roster —
/// unlike the wallpaper (one image, `wallpaper.rs`'s 3840 px cap), a roster
/// can hold one photo per account, so keeping each one small matters more
/// here.
const AVATAR_MAX_DIMENSION: u32 = 176;

/// A profile picture is read before anybody has logged in, from a file that
/// its user chose (`~/.face`, an `IconFile`), so it goes through the same
/// check as a login wallpaper ([`user_wallpaper::decode_checked`]), with
/// limits for a small picture.
///
/// The memory limit is what one load may take, everything included. It is just
/// enough for a photo of 4032 x 3024 pixels as a progressive JPEG with full
/// color. The sides stay wide for long pictures. `docs/ARCHITECTURE.md`,
/// "Profile pictures", has the numbers.
///
/// `max_pixels` is what the `image` crate itself is told to allow. The sum
/// counts the pixels at least twice, so `max_memory` refuses first, and this
/// one only holds if the sum is ever wrong.
///
/// `scaling` is for the resize to [`AVATAR_MAX_DIMENSION`]: `image` first
/// shrinks one side, into 16 bytes for each pixel of the other.
const PICTURE: Bounds = Bounds {
    max_side: 8192,
    max_memory: 128 * 1024 * 1024,
    max_pixels: 64 * 1024 * 1024,
    scaling: |_, _| 16 * AVATAR_MAX_DIMENSION as u64 * 8192,
};

/// The most that the pictures of all listed users may take together. They are
/// decoded one after another, so only the finished ones add up, and each stays
/// for as long as the greeter runs. A square one takes 121 KiB, so this is
/// enough for 67 of them. Users after that show their initials.
const ALL_PICTURES_MAX_BYTES: usize = 8 * 1024 * 1024;

/// The name of the thread that loads the profile pictures.
pub const PICTURE_THREAD: &str = "profile-pictures";

/// Where the passwd fallback reads from. A `const` (not a parameter to
/// [`discover`]) because there is exactly one real answer on a running
/// system; the parts that need to vary for tests — [`parse_passwd`] and
/// [`discover_via_passwd_at`] — take a path or a string directly instead.
const PASSWD_PATH: &str = "/etc/passwd";

/// One listed account, resolved and ready for the reveal machine's tile view.
///
/// `Avatar` has no `Debug` impl (libmidgard's `avatar.rs`: it holds an
/// `iced::widget::image::Handle`, which doesn't derive one either), so this
/// type's own `Debug` is hand-written below rather than derived — the same
/// discipline `main.rs`'s `Message` and `backend::Password` already follow.
/// Nothing here is a *secret* the way a password is, but a login surface
/// should never get in the habit of piping raw pixel/handle data through a
/// derived `Debug` by accident.
pub struct User {
    /// The login/`getpwnam` username — what greetd's `create_session` wants.
    pub name: String,
    /// What the tile actually shows: `RealName`/GECOS field 0, falling back
    /// to `name` when that's empty (see [`Row`]'s doc comment).
    pub display_name: String,
    pub uid: u32,
    /// Initials at discovery time, then the photo if one loads ([`Discovered`]) —
    /// never resolved by the view. The hand-written `Debug`
    /// below deliberately leaves it out — see the struct doc comment. The tile
    /// view in `modules::reveal` reads it.
    #[allow(dead_code)] // the tile view renders this
    pub avatar: Avatar,
}

impl std::fmt::Debug for User {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `avatar` is deliberately omitted — see the struct doc comment.
        f.debug_struct("User")
            .field("name", &self.name)
            .field("display_name", &self.display_name)
            .field("uid", &self.uid)
            .finish_non_exhaustive()
    }
}

/// The whole listed roster, as `main.rs`'s `Message::UsersLoaded` delivers it
/// and `Greeter::users` stores it. An empty `Roster` (the boot-time starting
/// value, before discovery resolves) renders no tiles, and `Idle` needs none.
pub struct Roster {
    pub users: Vec<User>,
}

impl std::fmt::Debug for Roster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Names only, by rule: a roster dump must never carry avatar
        // pixel/handle data, even indirectly through a derived `Vec<User>`
        // `Debug`.
        f.debug_list()
            .entries(self.users.iter().map(|user| &user.name))
            .finish()
    }
}

/// One discovered account row, before the uid/shell/`hide_users`/lock
/// filter and before avatar resolution. The shape both discovery paths
/// ([`discover_via_accounts_service`], [`discover_via_passwd`]) produce, so
/// [`passes`] and [`to_user`] are testable against plain fixtures — no bus,
/// no real `/etc/passwd`.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    name: String,
    /// GECOS field 0 (passwd path) or `RealName` (AccountsService path),
    /// falling back to `name` when empty either way.
    display_name: String,
    uid: u32,
    shell: String,
    /// `IconFile`/nothing (passwd has no such field) — `None` means "no
    /// configured avatar", not "avatar lookup failed".
    icon_file: Option<PathBuf>,
    /// The account's home directory, if known — the `~/.face` candidate, after
    /// `icon_file`. Passwd rows always have one (it's a
    /// required field); AccountsService rows fall back to `None` only if
    /// `HomeDirectory` somehow comes back empty.
    home: Option<PathBuf>,
    system_account: bool,
    locked: bool,
}

/// What discovery reports, in this order.
pub enum Discovered {
    /// Every listed user, with initials. Comes first and once.
    Listed(Roster),
    /// The profile picture of the user with this name.
    Picture(String, Handle),
}

/// Discover the roster: try `org.freedesktop.Accounts` on the system bus, and
/// on **any** failure — no bus, no accounts-daemon, a malformed response —
/// fall back to parsing `/etc/passwd` directly. This is a whole-path fallback,
/// not a per-row one: a single bad row from accounts-daemon aborts that
/// attempt entirely rather than mixing bus rows with passwd rows.
///
/// Called once from `main.rs`'s `boot()` as a `Task::run`. The list does not
/// wait for any picture, so a slow file cannot keep the tiles away.
///
/// With `show-user-list = false` it ends at once and reports nothing. Nothing
/// on the screen may show who has an account then, so nobody needs the list,
/// and no user's picture is opened for nothing.
pub fn discover(config: GreeterConfig, loads: PictureLoads) -> impl Stream<Item = Discovered> {
    // A stream that is written like a function: each `send` hands one item to
    // iced, which turns it into a message.
    iced::stream::channel(1, async move |steps| {
        if !config.show_user_list {
            return;
        }
        let rows = match discover_via_accounts_service().await {
            Ok(rows) => rows,
            Err(err) => {
                eprintln!(
                    "modgud: org.freedesktop.Accounts unavailable ({err}) — falling back to /etc/passwd"
                );
                discover_via_passwd()
            }
        };
        report(rows, &config, loads, steps).await;
    })
}

/// [`discover`] once the accounts are read: sends the list of those that get a
/// tile, then their pictures.
async fn report(
    rows: Vec<Row>,
    config: &GreeterConfig,
    loads: PictureLoads,
    mut steps: iced::futures::channel::mpsc::Sender<Discovered>,
) {
    let rows = filter(rows, config);
    let roster = Roster {
        users: rows.iter().map(to_user).collect(),
    };
    // An error means that the greeter is closing.
    let _ = steps.send(Discovered::Listed(roster)).await;

    // Reading and decoding block, so they get a plain thread. It hands
    // each picture back through a channel, and the channel closes when the
    // thread ends and drops its sender. The greeter does not wait for it when
    // it exits. A picture on a file system that never answers can still keep
    // the process; `file_threads.rs` makes sure that the session starts anyway.
    let (found, mut pictures) = tokio::sync::mpsc::unbounded_channel();
    let started = file_threads::start(PICTURE_THREAD, move || {
        load_pictures(
            &rows,
            ALL_PICTURES_MAX_BYTES,
            &loads,
            |name, picture| {
                let (width, height) = picture.dimensions();
                let handle = Handle::from_rgba(width, height, picture.into_raw());
                let _ = found.send(Discovered::Picture(name.to_string(), handle));
            },
            |line| eprintln!("modgud: {line}"),
        );
    });
    if let Err(err) = started {
        eprintln!("modgud: the profile pictures are not loaded ({err})");
    }
    while let Some(step) = pictures.recv().await {
        let _ = steps.send(step).await;
    }
}

/// A zbus proxy for accounts-daemon's manager object — just enough to list
/// every cached account. See `modules/battery.rs`'s `UPowerDevice` proxy for
/// the fuller teaching note on `#[zbus::proxy]`; the one new thing here is
/// that this proxy's *path* is fixed (`default_path`) while the per-user
/// proxy below is not — each cached user is a separate object, discovered
/// at run time, not known until `list_cached_users` returns.
#[zbus::proxy(
    interface = "org.freedesktop.Accounts",
    default_service = "org.freedesktop.Accounts",
    default_path = "/org/freedesktop/Accounts"
)]
trait Accounts {
    /// `ListCachedUsers() -> ao` — every account accounts-daemon has ever
    /// seen log in, as object paths, each exposing `AccountsUser` below.
    fn list_cached_users(&self) -> zbus::Result<Vec<zbus::zvariant::OwnedObjectPath>>;
}

/// A zbus proxy for one `org.freedesktop.Accounts.User` object. Unlike
/// `Accounts` above, this trait has **no** `default_path` — every instance
/// is built with `AccountsUserProxy::builder(&connection).path(path)`,
/// pointed at one of the object paths `list_cached_users` returned, because
/// there is no single fixed path for "a user" the way there is for UPower's
/// `DisplayDevice`.
#[zbus::proxy(
    interface = "org.freedesktop.Accounts.User",
    default_service = "org.freedesktop.Accounts"
)]
trait AccountsUser {
    /// `Uid` is a D-Bus `t` (uint64) — real Linux uids never come close to
    /// overflowing a `u32`, but this module still checks with
    /// `u32::try_from` rather than an `as` cast (CLAUDE.md's panic-surface
    /// rule flags exactly this: "no `as` casts on uid"). A row whose uid
    /// doesn't fit is skipped, not truncated.
    #[zbus(property)]
    fn uid(&self) -> zbus::Result<u64>;

    #[zbus(property)]
    fn user_name(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn real_name(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn icon_file(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn home_directory(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn shell(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn system_account(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn locked(&self) -> zbus::Result<bool>;
}

/// The AccountsService discovery attempt. Returns `Err` on the very first
/// D-Bus failure — no system bus, accounts-daemon not registered, a
/// property read failing partway through the list — so [`discover`] can
/// fall back to passwd cleanly instead of mixing partial results.
async fn discover_via_accounts_service() -> zbus::Result<Vec<Row>> {
    let connection = zbus::Connection::system().await?;
    let accounts = AccountsProxy::new(&connection).await?;
    let paths = accounts.list_cached_users().await?;

    let mut rows = Vec::with_capacity(paths.len());
    for path in paths {
        let user = AccountsUserProxy::builder(&connection)
            .path(path)?
            .build()
            .await?;

        let name = user.user_name().await?;

        // See `AccountsUser::uid`'s doc comment: skip, don't cast, don't
        // abort the whole discovery over one oddity.
        let Ok(uid) = u32::try_from(user.uid().await?) else {
            eprintln!(
                "modgud: AccountsService reported a uid for {name} that does not fit u32 — skipping"
            );
            continue;
        };

        let real_name = user.real_name().await?;
        let display_name = if real_name.trim().is_empty() {
            name.clone()
        } else {
            real_name
        };

        let icon_file = user.icon_file().await?;
        let icon_file = (!icon_file.is_empty()).then(|| PathBuf::from(icon_file));

        let home_directory = user.home_directory().await?;
        let home = (!home_directory.is_empty()).then(|| PathBuf::from(home_directory));

        rows.push(Row {
            name,
            display_name,
            uid,
            shell: user.shell().await?,
            icon_file,
            home,
            system_account: user.system_account().await?,
            locked: user.locked().await?,
        });
    }

    Ok(rows)
}

/// The passwd fallback, at the real system path. Never fails: an unreadable
/// `/etc/passwd` (should not happen — it's world-readable by convention,
/// but this is a login surface, see `CLAUDE.md`'s panic-surface rule)
/// degrades to an empty roster rather than a panic or a `Result` `main.rs`
/// would have to handle.
fn discover_via_passwd() -> Vec<Row> {
    discover_via_passwd_at(PASSWD_PATH)
}

/// [`discover_via_passwd`]'s testable core: reads and parses whatever path is
/// given, instead of always the live `/etc/passwd` — filter and parser tests
/// must use fixtures, not the real file.
fn discover_via_passwd_at(path: &str) -> Vec<Row> {
    match std::fs::read_to_string(path) {
        Ok(contents) => parse_passwd(&contents),
        Err(err) => {
            eprintln!("modgud: {path} is not readable ({err}) — no user tiles");
            Vec::new()
        }
    }
}

/// Parses `/etc/passwd`-formatted text into [`Row`]s. Pure — no filesystem
/// access here at all — so it's unit-tested directly against fixture
/// strings, including the malformed-line cases a real (if unusual) passwd
/// file can contain.
///
/// Every line is `name:passwd:uid:gid:gecos:home:shell` (7 colon-separated
/// fields); a line with the wrong field count or a non-numeric uid is
/// **skipped**, not treated as a fatal parse error — one corrupt or exotic
/// entry (an NIS `+` line, a truncated write) must not cost every other
/// account its tile.
fn parse_passwd(contents: &str) -> Vec<Row> {
    contents.lines().filter_map(parse_passwd_line).collect()
}

fn parse_passwd_line(line: &str) -> Option<Row> {
    let fields: Vec<&str> = line.split(':').collect();
    let &[name, _passwd, uid, _gid, gecos, home, shell] = fields.as_slice() else {
        return None;
    };

    if name.is_empty() {
        return None;
    }
    let uid: u32 = uid.parse().ok()?;

    // GECOS field 0: the comma-separated subfields are full name, room
    // number, work phone, home phone — only the first is a display name.
    // An empty GECOS (or an empty first subfield) falls back to the
    // username, same as the AccountsService path's empty-`RealName` case.
    let display_name = gecos
        .split(',')
        .next()
        .filter(|candidate| !candidate.is_empty())
        .unwrap_or(name)
        .to_string();

    // `/etc/passwd` has no `IconFile` or `Locked` concept — every row gets
    // `icon_file: None` (so only `~/.face` is ever tried for
    // this path) and `locked: false` (a locked account here would show as a
    // login failure instead, which is an acceptable v0.1 gap on the
    // fallback path — accounts-daemon is what actually tracks locking).
    Some(Row {
        name: name.to_string(),
        display_name,
        uid,
        shell: shell.to_string(),
        icon_file: None,
        home: (!home.is_empty()).then(|| PathBuf::from(home)),
        system_account: false,
        locked: false,
    })
}

/// The uid/shell/`hide_users`/lock predicate (`docs/ARCHITECTURE.md`,
/// "Decisions", Users row; for `locked`, see the module doc comment). Pure and
/// unit-tested directly against [`Row`] fixtures, independent of the pictures.
fn passes(row: &Row, config: &GreeterConfig) -> bool {
    if !(MIN_UID..=MAX_UID).contains(&row.uid) {
        return false;
    }
    if row.system_account || row.locked {
        return false;
    }
    if row.shell.ends_with("nologin") || row.shell.ends_with("false") {
        return false;
    }
    if config.hide_users.iter().any(|hidden| hidden == &row.name) {
        return false;
    }
    true
}

/// The rows that get a tile.
fn filter(mut rows: Vec<Row>, config: &GreeterConfig) -> Vec<Row> {
    rows.retain(|row| passes(row, config));
    rows
}

/// The tile's user, with initials. The picture comes later, from
/// [`load_pictures`].
fn to_user(row: &Row) -> User {
    User {
        name: row.name.clone(),
        display_name: row.display_name.clone(),
        uid: row.uid,
        avatar: Avatar::Initials(initials_from(&row.display_name)),
    }
}

/// Loads the picture of each row, one at a time, until all of them together
/// would take more than `left` bytes. `found` gets each picture with its
/// user's name, and `log` one line for each picture that is not used, or one
/// for all of them when no file may be opened.
fn load_pictures(
    rows: &[Row],
    mut left: usize,
    loads: &PictureLoads,
    mut found: impl FnMut(&str, RgbaImage),
    mut log: impl FnMut(String),
) {
    // Held until the last one is done, and dropped there: `_` alone would drop
    // it at once.
    let _loading = match loads.users_files() {
        Ok(loading) => loading,
        Err(reason) => {
            log(format!("the profile pictures are not loaded: {reason}"));
            return;
        }
    };
    for row in rows {
        if let Some(picture) = load_picture(row, left, loads, &mut log) {
            left = left.saturating_sub(picture.as_raw().len());
            found(&row.name, picture);
        }
    }
}

/// The first usable picture of one user: the `IconFile`, then `~/.face`.
fn load_picture(
    row: &Row,
    left: usize,
    loads: &PictureLoads,
    log: &mut impl FnMut(String),
) -> Option<RgbaImage> {
    let face = row.home.as_ref().map(|home| home.join(".face"));
    // accounts-daemon names `~/.face` as the `IconFile` of an account that has
    // set none, so such a name says nothing about what the user wants. Drop it,
    // and `~/.face` is tried once, as the file that nobody named.
    //
    // Both paths come from the account, and are compared part by part without a
    // look at the file system: a slash too many makes no difference. A link is
    // not resolved, so an `IconFile` that reaches the same file by another path
    // counts as named.
    let configured = row
        .icon_file
        .clone()
        .filter(|icon| Some(icon) != face.as_ref());

    let candidates = [
        configured.map(|path| (path, true)),
        face.map(|path| (path, false)),
    ];
    for (path, configured) in candidates.into_iter().flatten() {
        let refused = |reason: &str| {
            format!(
                "avatar {} for {} is not used: {reason}",
                user_wallpaper::reason(path.display()),
                row.name
            )
        };
        let bytes = match read_picture(&path, row.uid) {
            Ok(bytes) => bytes,
            // Most accounts have no `~/.face`, or one that is closed to the
            // greeter. That says nothing. A missing `IconFile` that is another
            // file does.
            Err(NotRead::Unavailable(_)) if !configured => continue,
            Err(NotRead::Unavailable(reason) | NotRead::Refused(reason)) => {
                log(refused(&reason));
                continue;
            }
        };
        // A decoder may panic on a damaged file. That costs this picture only.
        // `AssertUnwindSafe` is a promise that nobody uses what the panic left
        // half done: only `loads` is still used, and it is ready for that.
        let decoded = std::panic::catch_unwind(AssertUnwindSafe(|| decode_avatar(bytes, loads)))
            .unwrap_or_else(|_| Err("reading it failed".to_string()));
        match decoded {
            Ok(picture) if picture.as_raw().len() <= left => return Some(picture),
            Ok(_) => {
                log(refused(
                    "the pictures of the listed users would take too much memory together",
                ));
                return None;
            }
            Err(reason) => log(refused(&reason)),
        }
    }
    None
}

/// Why there are no bytes to decode.
enum NotRead {
    /// There is no file, or the greeter may not look at it or read it.
    Unavailable(String),
    Refused(String),
}

impl From<NotUsed> for NotRead {
    fn from(why: NotUsed) -> NotRead {
        let err = match why {
            NotUsed::Failed(err) => err,
            NotUsed::Refused(reason) => return NotRead::Refused(reason),
        };
        let reason = user_wallpaper::reason(err);
        match err {
            Errno::NOENT | Errno::NOTDIR | Errno::ACCESS | Errno::PERM => {
                NotRead::Unavailable(reason)
            }
            // For example links that lead in a circle.
            _ => NotRead::Refused(reason),
        }
    }
}

/// Reads a picture file of at most [`user_wallpaper::MAX_FILE_BYTES`] for the
/// account `uid`. A link is followed, to a file of that user or of root; see
/// [`user_wallpaper::open_linked`].
fn read_picture(path: &Path, uid: u32) -> Result<Vec<u8>, NotRead> {
    let file = user_wallpaper::open_linked(path, user_wallpaper::MAX_FILE_BYTES, Some(uid))?;
    user_wallpaper::read(file, user_wallpaper::MAX_FILE_BYTES).map_err(NotRead::Refused)
}

/// Checks and decodes one picture, and scales it to at most
/// [`AVATAR_MAX_DIMENSION`].
fn decode_avatar(file: Vec<u8>, loads: &PictureLoads) -> Result<RgbaImage, String> {
    user_wallpaper::decode_checked(file, &PICTURE, loads, |image| {
        let largest = AVATAR_MAX_DIMENSION;
        if image.width() <= largest && image.height() <= largest {
            return image.to_rgba8();
        }
        let filter = image::imageops::FilterType::CatmullRom;
        image.resize(largest, largest, filter).to_rgba8()
    })
}

#[cfg(test)]
mod tests {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and the gate in `docs/DISPATCH.md` enforces that with
    // `-D clippy::unwrap_used -D clippy::expect_used` over `--all-targets`.
    // A test is not a runtime path: a failed `expect` here is how a test
    // reports a broken fixture, and rewriting each one as a match would
    // make the failures harder to read, not the greeter safer.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::picture_loads::tests::State;
    use crate::user_wallpaper::tests::encoded;
    use rustix::fs::{FileType, Mode};

    /// [`super::decode_avatar`] with all the memory it wants.
    fn decode_avatar(file: Vec<u8>) -> Result<RgbaImage, String> {
        super::decode_avatar(file, &PictureLoads::roomy(Path::new("/nowhere")))
    }

    fn row(name: &str, uid: u32, shell: &str) -> Row {
        Row {
            name: name.to_string(),
            display_name: name.to_string(),
            uid,
            shell: shell.to_string(),
            icon_file: None,
            home: None,
            system_account: false,
            locked: false,
        }
    }

    // ---- passes() -----------------------------------------------------

    #[test]
    fn a_normal_account_passes() {
        let config = GreeterConfig::default();
        assert!(passes(&row("jordan", 1000, "/bin/zsh"), &config));
        assert!(passes(&row("jordan", 60000, "/bin/bash"), &config));
    }

    #[test]
    fn uid_outside_the_range_is_rejected() {
        let config = GreeterConfig::default();
        assert!(!passes(&row("root", 0, "/bin/bash"), &config));
        assert!(!passes(&row("daemon", 999, "/usr/sbin/nologin"), &config));
        assert!(!passes(&row("nobody", 65534, "/usr/sbin/nologin"), &config));
        assert!(!passes(&row("weird", 60001, "/bin/bash"), &config));
    }

    #[test]
    fn a_nologin_or_false_shell_is_rejected() {
        let config = GreeterConfig::default();
        assert!(!passes(&row("gitea", 1500, "/usr/sbin/nologin"), &config));
        assert!(!passes(&row("svc", 1501, "/bin/false"), &config));
        // A shell path ending in "nologin"/"false" without the usual
        // directory prefix is still rejected — the check is a suffix, not
        // an exact path match.
        assert!(!passes(&row("svc2", 1502, "/opt/custom/nologin"), &config));
    }

    #[test]
    fn a_system_account_flag_is_rejected_even_inside_the_uid_range() {
        let config = GreeterConfig::default();
        let mut account = row("service", 1200, "/bin/bash");
        account.system_account = true;
        assert!(!passes(&account, &config));
    }

    #[test]
    fn a_locked_account_is_rejected() {
        let config = GreeterConfig::default();
        let mut account = row("jordan", 1000, "/bin/zsh");
        account.locked = true;
        assert!(!passes(&account, &config));
    }

    #[test]
    fn hide_users_rejects_by_exact_name() {
        let config = GreeterConfig {
            hide_users: vec!["gdm".to_string(), "sddm".to_string()],
            ..GreeterConfig::default()
        };
        assert!(!passes(&row("gdm", 120, "/usr/sbin/nologin"), &config));
        assert!(!passes(&row("sddm", 121, "/bin/bash"), &config));
        assert!(passes(&row("jordan", 1000, "/bin/zsh"), &config));
    }

    // ---- filter()/to_user() -> User -------------------------------------

    #[test]
    fn filter_resolves_survivors_to_initials_when_no_avatar_exists() {
        let config = GreeterConfig::default();
        let rows = vec![
            row("jordan", 1000, "/bin/zsh"),
            row("daemon", 1, "/usr/sbin/nologin"),
        ];

        let users: Vec<User> = filter(rows, &config).iter().map(to_user).collect();

        assert_eq!(users.len(), 1);
        assert_eq!(users[0].name, "jordan");
        assert!(matches!(users[0].avatar, Avatar::Initials(_)));
    }

    #[test]
    fn filter_preserves_display_name_and_uid() {
        let config = GreeterConfig::default();
        let mut account = row("jordan", 1000, "/bin/zsh");
        account.display_name = "Jordan Dunn".to_string();

        let users: Vec<User> = filter(vec![account], &config).iter().map(to_user).collect();

        assert_eq!(users[0].display_name, "Jordan Dunn");
        assert_eq!(users[0].uid, 1000);
    }

    // ---- parse_passwd() -------------------------------------------------

    #[test]
    fn parses_a_normal_line() {
        let rows = parse_passwd("jordan:x:1000:1000:Jordan Dunn,,,:/home/jordan:/bin/zsh\n");
        assert_eq!(
            rows,
            vec![Row {
                name: "jordan".to_string(),
                display_name: "Jordan Dunn".to_string(),
                uid: 1000,
                shell: "/bin/zsh".to_string(),
                icon_file: None,
                home: Some(PathBuf::from("/home/jordan")),
                system_account: false,
                locked: false,
            }]
        );
    }

    #[test]
    fn empty_gecos_falls_back_to_the_username() {
        let rows = parse_passwd("svc:x:1500:1500::/home/svc:/bin/bash\n");
        assert_eq!(rows[0].display_name, "svc");
    }

    #[test]
    fn only_the_first_gecos_subfield_is_the_display_name() {
        let rows =
            parse_passwd("jordan:x:1000:1000:Jordan Dunn,Room 1,555-1234:/home/jordan:/bin/zsh\n");
        assert_eq!(rows[0].display_name, "Jordan Dunn");
    }

    #[test]
    fn a_line_with_the_wrong_field_count_is_skipped() {
        let rows =
            parse_passwd("broken:x:1000:1000:Nope\nok:x:1001:1001:Ok User,,,:/home/ok:/bin/bash\n");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "ok");
    }

    #[test]
    fn a_non_numeric_uid_is_skipped() {
        let rows = parse_passwd("weird:x:notanumber:1000:Weird,,,:/home/weird:/bin/bash\n");
        assert!(rows.is_empty());
    }

    #[test]
    fn empty_home_is_none_not_an_empty_path() {
        let rows = parse_passwd("svc:x:1500:1500:Svc,,,::/usr/sbin/nologin\n");
        assert_eq!(rows[0].home, None);
    }

    #[test]
    fn a_fully_malformed_file_yields_no_rows_not_a_panic() {
        let rows = parse_passwd("not\na\npasswd\nfile\nat\nall");
        assert!(rows.is_empty());
    }

    #[test]
    fn multiple_valid_lines_all_parse() {
        let rows = parse_passwd(concat!(
            "root:x:0:0:root:/root:/bin/bash\n",
            "jordan:x:1000:1000:Jordan Dunn,,,:/home/jordan:/bin/zsh\n",
            "nobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n",
        ));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].name, "jordan");
    }

    // ---- discover_via_passwd_at() ---------------------------------------

    #[test]
    fn discover_via_passwd_at_reads_and_parses_a_real_file() {
        let path = std::env::temp_dir().join(format!(
            "modgud-test-passwd-{}-{}",
            std::process::id(),
            "reads-real-file"
        ));
        std::fs::write(
            &path,
            "jordan:x:1000:1000:Jordan Dunn,,,:/home/jordan:/bin/zsh\n",
        )
        .unwrap();

        let rows = discover_via_passwd_at(path.to_str().unwrap());

        std::fs::remove_file(&path).ok();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "jordan");
    }

    #[test]
    fn discover_via_passwd_at_a_missing_path_yields_no_rows() {
        let path =
            std::env::temp_dir().join(format!("modgud-test-passwd-missing-{}", std::process::id()));
        std::fs::remove_file(&path).ok();

        let rows = discover_via_passwd_at(path.to_str().unwrap());

        assert!(rows.is_empty());
    }

    // ---- decode_avatar() -------------------------------------------------

    fn tiny_png_bytes(width: u32, height: u32) -> Vec<u8> {
        let pixels = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn a_small_avatar_decodes_without_scaling() {
        let picture = decode_avatar(tiny_png_bytes(2, 2)).unwrap();
        assert_eq!(picture.dimensions(), (2, 2));
    }

    #[test]
    fn an_oversized_avatar_is_downscaled_to_the_cap() {
        // The longer side goes to the cap, and the shape stays.
        let picture = decode_avatar(tiny_png_bytes(300, 200)).unwrap();
        assert_eq!(picture.dimensions(), (176, 117));
    }

    #[test]
    fn garbage_bytes_fail_to_decode() {
        assert!(decode_avatar(b"not an image".to_vec()).is_err());
    }

    // ---- L-2 (docs/REVIEW-v0.1.md): explicit decode limits --------------
    //
    // `decode_avatar` runs pre-auth, on bytes an unprivileged user chose
    // (`~/.face`, an `IconFile`) — see this crate's module doc comment.
    // `image::load_from_memory` inherits `image`'s stock 512 MiB/unbounded-
    // dimension `Limits::default()`, which is a generous budget for a login
    // screen. Both cases below decode successfully under that default and
    // must not once this function sets its own tighter limits.

    #[test]
    fn an_avatar_wider_than_the_decode_dimension_cap_is_rejected() {
        // A thin strip — cheap to build (36 KB of pixels) — but wider than
        // the decode-time cap, so this isolates the width/height limit
        // from the allocation limit below.
        assert!(decode_avatar(tiny_png_bytes(9_000, 1)).is_err());
    }

    #[test]
    fn an_avatar_over_the_decode_allocation_cap_is_rejected() {
        // 4200x4200 RGBA is ~67 MiB raw, and the sum for it about 141 MiB.
        // Both dimensions stay well under the width/height cap, so this is the
        // memory limit alone. It is comfortably under `image`'s stock 512 MiB
        // default, so it would decode without this decoder's own tighter cap.
        assert!(decode_avatar(tiny_png_bytes(4_200, 4_200)).is_err());
    }

    // ---- Crafted files (issue #49) --------------------------------------

    /// One pixel, and code tables that took over 1.3 GB.
    #[test]
    fn a_tiny_webp_that_needs_much_memory_is_refused() {
        let file = crate::hostile_images::webp_with_groups(65_536);
        assert!(decode_avatar(file).is_err());
    }

    /// The coefficients of a progressive JPEG are not pixels, so `image`'s
    /// limit does not count them: 175 KB that took 235 MiB.
    #[test]
    fn a_small_jpeg_that_needs_much_memory_is_refused() {
        let file = crate::hostile_images::progressive_jpeg(4096, 4096, 4, 1);
        assert!(decode_avatar(file).is_err());
    }

    /// The size of an ordinary picture of each format, after loading.
    #[test]
    fn an_ordinary_picture_of_each_format_loads() {
        use image::ImageFormat::{Jpeg, Png, WebP};
        for format in [Jpeg, Png, WebP] {
            let small = decode_avatar(encoded(20, 10, format)).unwrap();
            assert_eq!(small.dimensions(), (20, 10), "{format:?}");
            let large = decode_avatar(encoded(400, 300, format)).unwrap();
            assert_eq!(large.dimensions(), (176, 132), "{format:?}");
        }
    }

    /// The sum comes from the headers, so nothing is decoded here: that takes
    /// many seconds for each in a debug build.
    #[test]
    fn a_photo_of_12_megapixels_is_within_the_memory_limit() {
        use crate::hostile_images::{chunk, lossy, png_chunk, progressive_jpeg, webp};
        use image::ImageFormat::{Jpeg, Png, WebP};
        // 8 bits for each of three colors.
        let header = [
            &4032_u32.to_be_bytes()[..],
            &3024_u32.to_be_bytes(),
            &[8, 2, 0, 0, 0],
        ]
        .concat();
        let png = [
            b"\x89PNG\r\n\x1a\n".to_vec(),
            png_chunk(b"IHDR", &header),
            png_chunk(b"IEND", &[]),
        ]
        .concat();
        for (format, file) in [
            // Full color and in several scans, which needs the most.
            (Jpeg, progressive_jpeg(4032, 3024, 3, 1)),
            (Png, png),
            (WebP, webp(&[chunk(b"VP8 ", &lossy(4032, 3024))])),
        ] {
            let sifted = crate::image_sieve::sift(
                format,
                &file,
                PICTURE.max_side,
                PICTURE.max_memory,
                PICTURE.scaling,
            )
            .unwrap();
            let memory = sifted.memory;
            assert!(memory <= PICTURE.max_memory, "{format:?}: {memory}");
        }
    }

    // ---- load_pictures() ------------------------------------------------

    /// The user who runs the tests, and so owns the files that they write.
    /// These tests need a user other than root.
    fn me() -> u32 {
        rustix::process::getuid().as_raw()
    }

    /// An account with this home whose user id does not own the test's files.
    /// Only root can give a file away, so the account changes instead.
    fn another_user(home: &Home, icon: Option<PathBuf>) -> Row {
        let mut row = home.row("eve", icon);
        row.uid = me() + 1;
        row
    }

    /// A made-up home folder with an icon file next to it.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Home {
            let dir = std::env::temp_dir()
                .join(format!("modgud-test-home-{}-{name}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            Home(dir)
        }

        fn face(&self) -> PathBuf {
            self.0.join(".face")
        }

        fn icon(&self) -> PathBuf {
            self.0.join("icon")
        }

        /// An account with this home and, if `icon` is set, this `IconFile`.
        /// Its user id is that of whoever runs the tests, so the files that a
        /// test writes are the account's own.
        fn row(&self, name: &str, icon: Option<PathBuf>) -> Row {
            let mut row = row(name, me(), "/bin/bash");
            row.home = Some(self.0.clone());
            row.icon_file = icon;
            row
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    /// A loaded picture: the user's name, and the width and height.
    type Shown = (String, (u32, u32));

    /// The pictures that load, and the log lines.
    fn load(rows: &[Row], budget: usize) -> (Vec<Shown>, Vec<String>) {
        load_with(rows, budget, &State::new().start())
    }

    fn load_with(rows: &[Row], budget: usize, loads: &PictureLoads) -> (Vec<Shown>, Vec<String>) {
        let (mut pictures, mut lines) = (Vec::new(), Vec::new());
        load_pictures(
            rows,
            budget,
            loads,
            |name, picture| pictures.push((name.to_string(), picture.dimensions())),
            |line| lines.push(line),
        );
        (pictures, lines)
    }

    fn crafted_files() -> [Vec<u8>; 2] {
        [
            crate::hostile_images::webp_with_groups(65_536),
            crate::hostile_images::progressive_jpeg(4096, 4096, 4, 1),
        ]
    }

    #[test]
    fn a_refused_face_gives_no_picture_and_one_line() {
        let home = Home::new("refused-face");
        for file in crafted_files().into_iter().chain([b"junk".to_vec()]) {
            std::fs::write(home.face(), file).unwrap();
            let (pictures, lines) = load(&[home.row("ada", None)], ALL_PICTURES_MAX_BYTES);
            assert!(pictures.is_empty());
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].contains(".face for ada"), "{lines:?}");
        }
    }

    #[test]
    fn a_refused_icon_file_falls_back_to_the_face() {
        let home = Home::new("refused-icon");
        std::fs::write(home.face(), tiny_png_bytes(2, 3)).unwrap();
        for file in crafted_files() {
            std::fs::write(home.icon(), file).unwrap();
            let rows = [home.row("ada", Some(home.icon()))];
            let (pictures, lines) = load(&rows, ALL_PICTURES_MAX_BYTES);
            assert_eq!(pictures, [("ada".to_string(), (2, 3))]);
            assert_eq!(lines.len(), 1, "{lines:?}");
        }
    }

    #[test]
    fn the_face_as_the_icon_file_is_read_once() {
        let home = Home::new("face-as-icon");
        std::fs::write(home.face(), b"junk").unwrap();
        let (_, lines) = load(
            &[home.row("ada", Some(home.face()))],
            ALL_PICTURES_MAX_BYTES,
        );
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    #[test]
    fn a_missing_face_says_nothing_and_a_missing_icon_file_says_so() {
        let home = Home::new("missing");
        let (_, lines) = load(&[home.row("ada", None)], ALL_PICTURES_MAX_BYTES);
        assert_eq!(lines, Vec::<String>::new());
        let rows = [home.row("ada", Some(home.icon()))];
        let (_, lines) = load(&rows, ALL_PICTURES_MAX_BYTES);
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    /// Needs a user that file modes apply to, so not root.
    #[test]
    fn a_face_that_the_greeter_may_not_read_says_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let home = Home::new("closed");
        std::fs::write(home.face(), tiny_png_bytes(2, 2)).unwrap();
        std::fs::set_permissions(home.face(), std::fs::Permissions::from_mode(0o000)).unwrap();
        let (pictures, lines) = load(&[home.row("ada", None)], ALL_PICTURES_MAX_BYTES);
        assert!(pictures.is_empty());
        assert_eq!(lines, Vec::<String>::new());
    }

    /// accounts-daemon names `~/.face` as the `IconFile` of an account that has
    /// set none. A home folder that the account names with a slash at its end,
    /// or through a link, is compared the same way.
    #[test]
    fn a_missing_or_closed_face_that_is_the_icon_file_says_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let home = Home::new("face-is-icon-missing");
        let linked = Home::new("face-is-icon-link");
        let link = linked.0.join("home");
        std::os::unix::fs::symlink(&home.0, &link).unwrap();
        let slash = PathBuf::from(format!("{}/", home.0.display()));
        let rows: Vec<Row> = [home.0.clone(), slash, link]
            .into_iter()
            .map(|folder| {
                let mut row = home.row("ada", Some(folder.join(".face")));
                row.home = Some(folder);
                row
            })
            .collect();

        let (_, lines) = load(&rows, ALL_PICTURES_MAX_BYTES);
        assert_eq!(lines, Vec::<String>::new(), "missing");

        std::fs::write(home.face(), tiny_png_bytes(2, 2)).unwrap();
        std::fs::set_permissions(home.face(), std::fs::Permissions::from_mode(0o000)).unwrap();
        let (pictures, lines) = load(&rows, ALL_PICTURES_MAX_BYTES);
        assert!(pictures.is_empty());
        assert_eq!(lines, Vec::<String>::new(), "closed");
    }

    #[test]
    fn a_face_that_links_in_a_circle_gives_one_line() {
        let home = Home::new("circle");
        std::os::unix::fs::symlink(home.face(), home.face()).unwrap();
        let (_, lines) = load(&[home.row("ada", None)], ALL_PICTURES_MAX_BYTES);
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    #[test]
    fn a_linked_face_is_followed() {
        let home = Home::new("linked");
        std::fs::write(home.icon(), tiny_png_bytes(2, 2)).unwrap();
        std::os::unix::fs::symlink(home.icon(), home.face()).unwrap();
        let (pictures, _) = load(&[home.row("ada", None)], ALL_PICTURES_MAX_BYTES);
        assert_eq!(pictures.len(), 1);
    }

    // ---- Whose file it is -------------------------------------------------

    /// As `~/.face` and as the `IconFile`, directly and through a link.
    #[test]
    fn a_picture_of_another_user_is_refused_with_one_line() {
        let home = Home::new("others");
        let photo = home.0.join("photo");
        std::fs::write(&photo, tiny_png_bytes(2, 2)).unwrap();
        let linked_face = Home::new("others-linked-face");
        std::os::unix::fs::symlink(&photo, linked_face.face()).unwrap();
        std::fs::write(home.face(), tiny_png_bytes(2, 2)).unwrap();

        // An account without a home has only the `IconFile` to try.
        let mut icon_only = another_user(&linked_face, Some(photo.clone()));
        icon_only.home = None;

        for (row, path) in [
            (another_user(&home, None), home.face()),
            (another_user(&linked_face, None), linked_face.face()),
            (icon_only, photo),
        ] {
            let (pictures, lines) = load(&[row], ALL_PICTURES_MAX_BYTES);
            assert!(pictures.is_empty());
            assert_eq!(lines, [refused_owner(&path)]);
        }
    }

    /// The line for a file of somebody else: the path that was asked for, and
    /// nothing that was found out about the file.
    fn refused_owner(path: &Path) -> String {
        format!(
            "avatar {} for eve is not used: it belongs to another user",
            path.display()
        )
    }

    /// The type and the size of another user's file stay unsaid.
    #[test]
    fn the_line_for_another_users_file_is_the_same_whatever_the_file_is() {
        let home = Home::new("others-kind");
        let target = home.0.join("target");
        std::os::unix::fs::symlink(&target, home.face()).unwrap();
        let line = |row| load(&[row], ALL_PICTURES_MAX_BYTES).1;

        std::fs::create_dir(&target).unwrap();
        assert_eq!(
            line(another_user(&home, None)),
            [refused_owner(&home.face())]
        );

        std::fs::remove_dir(&target).unwrap();
        let file = std::fs::File::create(&target).unwrap();
        file.set_len(user_wallpaper::MAX_FILE_BYTES + 1).unwrap();
        assert_eq!(
            line(another_user(&home, None)),
            [refused_owner(&home.face())]
        );
    }

    /// accounts-daemon stores its copies of the icons as root. `/etc/passwd` is
    /// a file of root that is on every machine. It gets as far as the look at
    /// its content, so the owner was accepted.
    #[test]
    fn a_file_of_root_is_accepted_for_any_user() {
        let home = Home::new("roots");
        let rows = [another_user(&home, Some(PathBuf::from("/etc/passwd")))];
        let (_, lines) = load(&rows, ALL_PICTURES_MAX_BYTES);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("not a JPEG, PNG or WebP"), "{lines:?}");
    }

    /// An ordinary open of a pipe waits for somebody to write to it.
    #[test]
    fn a_pipe_as_the_face_is_refused_without_waiting() {
        let home = Home::new("pipe");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            home.face(),
            FileType::Fifo,
            Mode::RUSR | Mode::WUSR,
            0,
        )
        .unwrap();
        let rows = [home.row("ada", None)];
        let (done, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(load(&rows, ALL_PICTURES_MAX_BYTES)));
        // Far longer than it can take, so that a busy machine does not fail.
        let (pictures, lines) = answer
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the pipe was opened and nothing writes to it");
        assert!(pictures.is_empty());
        assert!(lines[0].contains("not a regular file"), "{lines:?}");
    }

    #[test]
    fn a_face_over_the_file_limit_is_refused() {
        let home = Home::new("large");
        let file = std::fs::File::create(home.face()).unwrap();
        file.set_len(user_wallpaper::MAX_FILE_BYTES + 1).unwrap();
        let (_, lines) = load(&[home.row("ada", None)], ALL_PICTURES_MAX_BYTES);
        assert!(lines[0].contains("over 16 MiB"), "{lines:?}");
    }

    #[test]
    fn when_memory_is_short_each_picture_that_is_left_out_gives_one_line() {
        let home = Home::new("short");
        std::fs::write(home.face(), tiny_png_bytes(2, 2)).unwrap();
        let rows = ["ada", "bob"].map(|name| home.row(name, None));
        let state = State::new();
        let short = PictureLoads::on_a_machine_with(&state.0, Some(1024 * 1024));
        let (pictures, lines) = load_with(&rows, ALL_PICTURES_MAX_BYTES, &short);
        assert!(pictures.is_empty());
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].contains("for bob is not used: too little memory"));
        assert!(!state.has_marker());
    }

    #[test]
    fn a_start_after_one_that_ended_while_loading_shows_initials() {
        let home = Home::new("after-a-kill");
        std::fs::write(home.face(), tiny_png_bytes(2, 2)).unwrap();
        let rows = ["ada", "bob"].map(|name| home.row(name, None));
        let state = State::new();
        state.killed_while_loading();
        let (pictures, lines) = load_with(&rows, ALL_PICTURES_MAX_BYTES, &state.start());
        assert!(pictures.is_empty());
        assert_eq!(lines.len(), 1, "{lines:?}");

        state.start().handed_over();
        let (pictures, _) = load_with(&rows, ALL_PICTURES_MAX_BYTES, &state.start());
        assert_eq!(pictures.len(), 2);
    }

    /// The tiles must not wait for a file.
    #[tokio::test]
    async fn the_users_are_listed_before_their_pictures() {
        use iced::futures::StreamExt;
        let home = Home::new("order");
        std::fs::write(home.face(), tiny_png_bytes(2, 2)).unwrap();
        let rows = vec![home.row("ada", None)];
        let steps = iced::stream::channel(1, async move |steps| {
            let state = State::new();
            report(rows, &GreeterConfig::default(), state.start(), steps).await;
        });

        let steps: Vec<Discovered> = steps.collect().await;

        match steps.as_slice() {
            [Discovered::Listed(roster), Discovered::Picture(name, _)] => {
                assert!(matches!(roster.users[0].avatar, Avatar::Initials(_)));
                assert_eq!(name, "ada");
            }
            _ => panic!("the list and then one picture, not {} steps", steps.len()),
        }
    }

    /// No list, so no picture is opened either: they come after it.
    #[tokio::test]
    async fn with_the_list_hidden_no_account_and_no_picture_is_reported() {
        use iced::futures::StreamExt;
        let config = GreeterConfig {
            show_user_list: false,
            ..GreeterConfig::default()
        };
        // Panics as soon as a picture is about to be decoded.
        let state = State::new();
        let loads = PictureLoads::that_panics(&state.0);

        let steps: Vec<Discovered> = discover(config, loads).collect().await;

        assert_eq!(steps.len(), 0);
        assert!(!state.has_marker());
    }

    /// Each 10 x 10 picture takes 400 bytes.
    #[test]
    fn pictures_past_the_total_for_all_users_are_left_out() {
        let home = Home::new("total");
        std::fs::write(home.face(), tiny_png_bytes(10, 10)).unwrap();
        let rows = ["ada", "bob", "cy"].map(|name| home.row(name, None));
        let (pictures, lines) = load(&rows, 800);
        let names: Vec<_> = pictures.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["ada", "bob"]);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("for cy"), "{lines:?}");
    }

    // ---- Roster/User Debug redaction --------------------------------------

    #[test]
    fn roster_debug_shows_names_only() {
        let roster = Roster {
            users: vec![User {
                name: "jordan".to_string(),
                display_name: "Jordan Dunn".to_string(),
                uid: 1000,
                avatar: Avatar::Initials("JD".to_string()),
            }],
        };
        let debug = format!("{roster:?}");
        assert!(debug.contains("jordan"));
    }
}
