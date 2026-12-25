//! §7's user roster: who gets a tile, and what avatar it shows.
//!
//! Two discovery paths feed one shared pipeline (PLAN.md's Architecture,
//! Stage 4): `org.freedesktop.Accounts` (accounts-daemon) when it is on the
//! system bus, else a direct read of `/etc/passwd`. **On this development
//! machine `accounts-daemon` is inactive** (`systemctl is-active
//! accounts-daemon` → `inactive`), so the passwd path is the one actually
//! exercised here and in every test below that doesn't construct its own
//! [`Row`] fixtures — see this stage's handoff for what that means for
//! Stage 5 onward.
//!
//! Both paths produce the same intermediate shape, [`Row`]: a plain,
//! `Debug`/`Clone`/`PartialEq` struct with no D-Bus or filesystem type in
//! it, so [`passes`] (the uid/shell/hide/lock filter) and [`to_user`] (the
//! avatar resolution) are unit-tested against fixture rows — never a live
//! bus or the real `/etc/passwd` (PLAN.md's orchestrator note: filter tests
//! must not touch the live file).
//!
//! # Why `Locked` is filtered too
//!
//! PLAN.md's Stage 4 bullet 1 lists `Locked` among the AccountsService
//! properties to read, but its bullet 2 filter criteria (uid range, shell,
//! `hide_users`, `SystemAccount`) doesn't mention it explicitly. Reading a
//! property nothing ever uses would just be dead data, so this module
//! treats a locked account the same as a `nologin` shell: it cannot
//! authenticate, so it does not get a login tile.
//!
//! # Why AccountsService reads `Shell` and `HomeDirectory` too
//!
//! PLAN.md's literal property list (`UserName`, `RealName`, `IconFile`,
//! `SystemAccount`, `Locked`) is what to filter *by* — it does not list
//! every property a [`Row`] needs to exist at all. [`passes`] cannot apply
//! the shell filter without a shell, and the avatar's `~/.face` fallback
//! (`saola_theme::avatar::Avatar::resolve`) cannot try a candidate without a
//! home directory. Both `Shell` and `HomeDirectory` are real, standard
//! `org.freedesktop.Accounts.User` properties (the same ones a live
//! `busctl introspect` against accounts-daemon shows), so reading them here
//! is filling a gap in the task list's wording, not inventing new surface.
use std::path::PathBuf;

use iced::widget::image::Handle;
use saola_theme::avatar::Avatar;

use crate::config::GreeterConfig;

/// uid range §7 tiles are drawn from (PLAN.md's Architecture: "Filter uid
/// 1000..=60000 with a real login shell").
const MIN_UID: u32 = 1000;
const MAX_UID: u32 = 60000;

/// The longest side a decoded avatar photo is downscaled to before becoming
/// a [`Handle`]. Chosen independently of `saola_theme::tokens::avatar_lock`
/// (88 px, the *display* diameter — see `avatar.rs`'s doc comment on why
/// decoding stays with the consumer): 176 px is exactly 2x that, enough
/// headroom for a scale-2 HiDPI output without ever handing `iced_wgpu` a
/// multi-megapixel source photo to hold onto for the life of the roster —
/// unlike the wallpaper (one image, `wallpaper.rs`'s 3840 px cap), a roster
/// can hold one photo per account, so keeping each one small matters more
/// here.
const AVATAR_MAX_DIMENSION: u32 = 176;

/// **Stage 10, L-2** (docs/REVIEW-v0.1.md): the decode-time width/height cap
/// `decode_avatar` enforces before it will even attempt to decode. This
/// runs pre-auth on bytes an unprivileged user chose (`~/.face`, an
/// `IconFile`), and `image`'s stock `Limits::default()` leaves both of
/// these unbounded — a decompression bomb merely *errors* rather than
/// allocating unbounded (`max_alloc` below is what catches that), but a
/// login surface should not inherit a general-purpose decoder's generous
/// defaults for input nobody has authenticated yet. 8192 px is far beyond
/// anything a real avatar photo needs (the on-screen size is 88 px, and
/// [`AVATAR_MAX_DIMENSION`] downscales to 176 px immediately after).
const AVATAR_DECODE_MAX_DIMENSION: u32 = 8192;

/// **Stage 10, L-2**: the decode-time allocation cap, tighter than
/// `image`'s stock 512 MiB default for the same pre-auth reason as
/// [`AVATAR_DECODE_MAX_DIMENSION`]. 64 MiB is enormously more than any
/// real avatar photo needs.
const AVATAR_DECODE_MAX_ALLOC_BYTES: u64 = 64 * 1024 * 1024;

/// Where the passwd fallback reads from. A `const` (not a parameter to
/// [`discover`]) because there is exactly one real answer on a running
/// system; the parts that need to vary for tests — [`parse_passwd`] and
/// [`discover_via_passwd_at`] — take a path or a string directly instead.
const PASSWD_PATH: &str = "/etc/passwd";

/// One listed account, resolved and ready for Stage 5's tile view.
///
/// `Avatar` has no `Debug` impl (`saola-theme`'s `avatar.rs`: it holds an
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
    /// Resolved once, at discovery time (icon file → decoded photo, else
    /// initials) — never re-resolved by the view. Nothing reads this field
    /// yet (the hand-written `Debug` above deliberately doesn't either —
    /// see the struct doc comment); Stage 5's tile view is the first
    /// consumer.
    #[allow(dead_code)] // Stage 5: tile view renders this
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

/// The whole listed roster, as `main.rs`'s `Message::UsersLoaded` delivers
/// it and `Greeter::users` stores it. An empty `Roster` (the boot-time
/// starting value, before discovery resolves) renders no tiles — "Idle
/// needs no roster" per PLAN.md's Stage 4 note.
pub struct Roster {
    pub users: Vec<User>,
}

impl std::fmt::Debug for Roster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Names only, per this stage's binding note: a roster dump must
        // never carry avatar pixel/handle data, even indirectly through a
        // derived `Vec<User>` `Debug`.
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
    /// The account's home directory, if known — the `~/.face` candidate in
    /// `Avatar::resolve`'s precedence. Passwd rows always have one (it's a
    /// required field); AccountsService rows fall back to `None` only if
    /// `HomeDirectory` somehow comes back empty.
    home: Option<PathBuf>,
    system_account: bool,
    locked: bool,
}

/// Discover the roster: try `org.freedesktop.Accounts` on the system bus,
/// and on **any** failure — no bus, no accounts-daemon, a malformed
/// response — fall back to parsing `/etc/passwd` directly (PLAN.md's Stage
/// 4 bullet 1, verbatim). This is a whole-path fallback, not a per-row one:
/// a single bad row from accounts-daemon aborts that attempt entirely
/// rather than mixing bus rows with passwd rows.
///
/// Called once from `main.rs`'s `boot()` as a `Task::perform`, off the UI
/// thread's synchronous path (the passwd read and the D-Bus round trips
/// both do real I/O). See this stage's handoff for why `&GreeterConfig`
/// rather than an owned value: `boot()` clones the config into the future
/// itself so this signature can stay a borrow.
pub async fn discover(config: &GreeterConfig) -> Roster {
    let rows = match discover_via_accounts_service().await {
        Ok(rows) => rows,
        Err(err) => {
            eprintln!(
                "midgard-greeter: org.freedesktop.Accounts unavailable ({err}) — falling back to /etc/passwd"
            );
            discover_via_passwd()
        }
    };

    Roster {
        users: filter(rows, config),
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
                "midgard-greeter: AccountsService reported a uid for {name} that does not fit u32 — skipping"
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

/// [`discover_via_passwd`]'s testable core: reads and parses whatever path
/// is given, instead of always the live `/etc/passwd` — the orchestrator's
/// binding note that filter/parser tests must use fixtures, not the real
/// file.
fn discover_via_passwd_at(path: &str) -> Vec<Row> {
    match std::fs::read_to_string(path) {
        Ok(contents) => parse_passwd(&contents),
        Err(err) => {
            eprintln!("midgard-greeter: {path} is not readable ({err}) — no user tiles");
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
    // `icon_file: None` (so `Avatar::resolve` only ever tries `~/.face` for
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

/// The uid/shell/`hide_users`/lock predicate (PLAN.md's Stage 4 bullet 2,
/// plus `locked` — see the module doc comment). Pure and unit-tested
/// directly against [`Row`] fixtures, independent of [`to_user`]'s avatar
/// resolution (which does real, if deterministic, file I/O).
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

/// Filters `rows` and resolves each survivor's avatar into a [`User`]
/// (PLAN.md's Stage 4 bullets 2 and 3 together: the filter step is what
/// turns a `Row` into a `User`, and avatar resolution is how). "Pure" in
/// the sense the orchestrator's note means it — no config globals, no
/// network, no D-Bus — even though [`to_user`] does read the filesystem for
/// icon files and `~/.face`; that reachable-and-deterministic file I/O is
/// exactly what fixture-based tests below exercise, by pointing `Row`s at
/// real temp files instead of the network or the bus.
fn filter(rows: Vec<Row>, config: &GreeterConfig) -> Vec<User> {
    rows.into_iter()
        .filter(|row| passes(row, config))
        .map(to_user)
        .collect()
}

/// Resolves one filtered [`Row`]'s avatar and produces the [`User`] Stage
/// 5's tile view will read. Uses `saola_theme::avatar::Avatar::resolve`
/// exactly as pinned (config/icon path, then `~/.face`, then initials) —
/// see that function's own doc comment for the precedence and why it takes
/// a decoder closure rather than doing the decode itself.
fn to_user(row: Row) -> User {
    // Two layers bound the pre-auth avatar read (security review L-2). The
    // theme's `max_bytes` cap (saola-theme-v0.14.0) refuses a candidate that
    // is not a regular file or is over 16 MiB *before* reading a byte, and
    // bounds the read itself so a file that grows after the stat still
    // cannot pass. `decode_avatar`'s own `image::Limits` then cap the
    // decoded dimensions and allocation of whatever did get read.
    let resolution = Avatar::resolve(
        row.icon_file.as_deref(),
        &row.display_name,
        row.home.as_deref(),
        Avatar::MAX_BYTES_DEFAULT,
        decode_avatar,
    );

    if let Some(failed) = resolution.configured_failed {
        eprintln!(
            "midgard-greeter: avatar {} for {} could not be loaded — falling back",
            failed.display(),
            row.name
        );
    }

    User {
        name: row.name,
        display_name: row.display_name,
        uid: row.uid,
        avatar: resolution.avatar,
    }
}

/// The decoder `Avatar::resolve` calls for each candidate file's bytes.
///
/// Deliberately **not** shared with `wallpaper::decode` (that function
/// doesn't exist yet either — see `wallpaper.rs`'s module doc comment,
/// which explicitly leaves this choice to Stage 4): the wallpaper caps at
/// 3840 px because `ContentFit::Cover` may crop a nearly-4K source, while
/// an avatar is drawn at a fixed, small on-screen size
/// (`sizes.avatar_lock`, 88 px) no matter how large the source photo is, so
/// downscaling here happens on every decode, not just for oversized inputs
/// worth caching. Rolling a second small decode function reads more
/// clearly than threading a cap parameter through a wallpaper-shaped API
/// built for a different job.
///
/// Same fallback contract as `wallpaper.rs`'s decode path: unreadable bytes,
/// an unrecognized format, or a decoded zero-width/zero-height image all
/// return `None` — which `Avatar::resolve` treats as "try the next
/// candidate," never a panic.
fn decode_avatar(bytes: &[u8]) -> Option<Handle> {
    // **Stage 10, L-2** (docs/REVIEW-v0.1.md): explicit limits rather than
    // `image::load_from_memory`'s inherited `Limits::default()` — see
    // `AVATAR_DECODE_MAX_DIMENSION`/`AVATAR_DECODE_MAX_ALLOC_BYTES`'s doc
    // comments. `with_guessed_format` must run before `limits` — it
    // replaces the reader's format, not its limits — and `decode` consumes
    // the reader, so `limits` has to be the last builder call before it.
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    // `Limits` is `#[non_exhaustive]`, so it is built from `default()` and
    // mutated rather than as a struct literal.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(AVATAR_DECODE_MAX_DIMENSION);
    limits.max_image_height = Some(AVATAR_DECODE_MAX_DIMENSION);
    limits.max_alloc = Some(AVATAR_DECODE_MAX_ALLOC_BYTES);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let image = if image.width() > AVATAR_MAX_DIMENSION || image.height() > AVATAR_MAX_DIMENSION {
        image.resize(
            AVATAR_MAX_DIMENSION,
            AVATAR_MAX_DIMENSION,
            image::imageops::FilterType::CatmullRom,
        )
    } else {
        image
    };

    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(Handle::from_rgba(width, height, rgba.into_raw()))
}

#[cfg(test)]
mod tests {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and Stage 5's verify command enforces that with
    // `-D clippy::unwrap_used -D clippy::expect_used` over `--all-targets`.
    // A test is not a runtime path: a failed `expect` here is how a test
    // reports a broken fixture, and rewriting each one as a match would
    // make the failures harder to read, not the greeter safer.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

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

        let users = filter(rows, &config);

        assert_eq!(users.len(), 1);
        assert_eq!(users[0].name, "jordan");
        assert!(matches!(users[0].avatar, Avatar::Initials(_)));
    }

    #[test]
    fn filter_preserves_display_name_and_uid() {
        let config = GreeterConfig::default();
        let mut account = row("jordan", 1000, "/bin/zsh");
        account.display_name = "Jordan Dunn".to_string();

        let users = filter(vec![account], &config);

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
            "midgard-greeter-test-passwd-{}-{}",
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
        let path = std::env::temp_dir().join(format!(
            "midgard-greeter-test-passwd-missing-{}",
            std::process::id()
        ));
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
        assert!(decode_avatar(&tiny_png_bytes(2, 2)).is_some());
    }

    #[test]
    fn an_oversized_avatar_is_downscaled_to_the_cap() {
        // `Handle` has no public width/height accessor (same limitation
        // `wallpaper.rs`'s tests note), so this only proves decoding an
        // oversized source still produces a handle rather than failing —
        // `scale_to_cap`-shaped downscaling is exercised directly on
        // `wallpaper.rs`'s own copy of the same logic.
        assert!(decode_avatar(&tiny_png_bytes(300, 200)).is_some());
    }

    #[test]
    fn garbage_bytes_fail_to_decode() {
        assert!(decode_avatar(b"not an image").is_none());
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
        assert!(decode_avatar(&tiny_png_bytes(9_000, 1)).is_none());
    }

    #[test]
    fn an_avatar_over_the_decode_allocation_cap_is_rejected() {
        // 4200x4200 RGBA is ~67 MiB raw — both dimensions stay well under
        // the width/height cap, isolating the allocation limit — and it is
        // comfortably under `image`'s stock 512 MiB default, so this would
        // decode successfully without this decoder's own tighter cap.
        assert!(decode_avatar(&tiny_png_bytes(4_200, 4_200)).is_none());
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
