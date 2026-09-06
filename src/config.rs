//! `/etc/saola/greeter.kdl` (override: `$SAOLA_GREETER_CONFIG`) — the
//! greeter's own configuration file.
//!
//! Port of saola-lockscreen's `config.rs` (same KDL-by-hand approach, same
//! resilience rules — see that crate's `config.rs` for the fuller
//! rationale), with one deliberate difference: **this loader never reads
//! `$HOME` or any XDG variable**. The greeter process's home directory is
//! `/` (PLAN.md's "Verified environment facts"), so there is no per-user
//! config location to fall back to the way the lockscreen falls back to
//! `~/.config/saola/lockscreen.kdl` — `$SAOLA_GREETER_CONFIG` is a full file
//! path override, not a directory rung in a chain.
//!
//! # Schema
//!
//! ```kdl
//! greeter {
//!     wallpaper "/usr/share/saola/wallpaper.png"
//!     session_command "niri-session"
//!     show_sessions false
//!     show_user_list true
//!     hide_users "gdm" "sddm"
//!     failure_delay 2
//!     state_dir "/var/lib/saola-greeter"
//! }
//! ```
//!
//! Every knob is independently optional, and so is the `greeter { }` node
//! itself — a missing file, an empty file, a file with no `greeter { }`
//! node, and a file that sets every knob to its default all parse to the
//! exact same [`GreeterConfig::default`]. Defaults (PLAN.md's Stage 3
//! instructions):
//!
//!   - `wallpaper` — `/usr/share/saola/wallpaper.png`. Passed to
//!     `wallpaper::load`, which falls back to solid ink on any decode
//!     failure — this loader does not check the path exists.
//!   - `session_command` — `niri-session`. Whitespace-split by
//!     `modules::session` (Stage 7); this loader hands back the raw string.
//!   - `show_sessions` — `false`. Session pills stay hidden until turned on.
//!   - `show_user_list` — `true`. User tiles show by default.
//!   - `hide_users` — empty. Every string argument on the node is a
//!     username to exclude, regardless of what `modules::users`' uid/shell
//!     filter would otherwise include.
//!   - `failure_delay` — `2` (seconds). The reveal machine's (Stage 5)
//!     escalating post-failure delay multiplier.
//!   - `state_dir` — `/var/lib/saola-greeter`. Where the wallpaper cache
//!     and `state.kdl` live; tmpfiles.d creates it, this crate never does
//!     (see `contrib/tmpfiles.d/saola-greeter.conf`).
//!
//! # Resilience rules (binding — mirrors the lockscreen's loader)
//!
//! A greeter must never fail to start because of a config typo — see
//! `CLAUDE.md`'s panic-surface rule:
//!
//! - **No file at all** → [`GreeterConfig::default`], silently.
//! - **File present but not valid KDL** → one `eprintln!` warning naming
//!   the file and the parse error, then the whole config falls back to
//!   [`GreeterConfig::default`] — not a partial merge.
//! - **File parses, but a single knob's value is the wrong type** (e.g.
//!   `show_sessions "yes"`, a string where a bool belongs) → warn on that
//!   one knob, keep the rest of the document, and default just that knob.
//!
//! Every one of these paths is unit-tested below.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use kdl::{KdlDocument, KdlValue};

/// Where the config lives when `$SAOLA_GREETER_CONFIG` is unset or empty.
const DEFAULT_CONFIG_PATH: &str = "/etc/saola/greeter.kdl";

const DEFAULT_WALLPAPER: &str = "/usr/share/saola/wallpaper.png";
const DEFAULT_SESSION_COMMAND: &str = "niri-session";
const DEFAULT_FAILURE_DELAY_SECS: u64 = 2;
const DEFAULT_STATE_DIR: &str = "/var/lib/saola-greeter";

/// The whole of `greeter.kdl`, resolved to typed values — loaded once at
/// boot (`GreeterConfig::load`, called from `main.rs`'s `Greeter::boot`) and
/// never re-read (Architecture: no live reload).
///
/// Unlike `LockscreenConfig`, every field here has a concrete *value*
/// default (PLAN.md's Stage 3 defaults table) rather than `Option::None`
/// meaning "not configured" — there is always a wallpaper path to try, a
/// session command to run, a state directory to write to.
#[derive(Debug, Clone, PartialEq)]
pub struct GreeterConfig {
    /// `wallpaper "path"` — see the module doc comment's schema section.
    pub wallpaper: PathBuf,
    /// `session_command "cmd"` — the default session when `show_sessions` is
    /// off, or when no `.desktop` file names it explicitly. Consumed
    /// whitespace-split by `modules::session` (Stage 7); this loader keeps
    /// it as one string.
    pub session_command: String,
    /// `show_sessions #true`/`#false` — whether the session-pill row is
    /// offered at all.
    pub show_sessions: bool,
    /// `show_user_list #true`/`#false` — whether user tiles show by
    /// default (a "Not listed?" entry is always offered regardless).
    pub show_user_list: bool,
    /// `hide_users "a" "b"` — usernames excluded from the tile list on top
    /// of `modules::users`' own uid/shell filter (Stage 4).
    pub hide_users: Vec<String>,
    /// `failure_delay N` — seconds, the reveal machine's (Stage 5) base
    /// post-failure delay before a multiplier is applied.
    pub failure_delay: u64,
    /// `state_dir "path"` — where the wallpaper cache and `state.kdl` are
    /// read/written. Never created by this crate (tmpfiles.d's job).
    pub state_dir: PathBuf,
}

impl Default for GreeterConfig {
    fn default() -> Self {
        GreeterConfig {
            wallpaper: PathBuf::from(DEFAULT_WALLPAPER),
            session_command: DEFAULT_SESSION_COMMAND.to_string(),
            show_sessions: false,
            show_user_list: true,
            hide_users: Vec::new(),
            failure_delay: DEFAULT_FAILURE_DELAY_SECS,
            state_dir: PathBuf::from(DEFAULT_STATE_DIR),
        }
    }
}

/// A KDL document that failed to parse at all — the "garbage file" case.
/// Once the document parses, every remaining problem (a knob with the wrong
/// value type) is handled knob-by-knob with a warning, never by returning
/// `Err` — see the module doc comment.
#[derive(Debug)]
pub struct ConfigError(kdl::KdlError);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ConfigError {}

impl GreeterConfig {
    /// Load the config at boot. Never fails — every error path prints a
    /// warning (via `eprintln!`; there is no window yet to show one on) and
    /// returns a value, not a `Result`. Called exactly once, from
    /// `main.rs`'s `Greeter::boot`.
    pub fn load() -> Self {
        let path = resolve_path(std::env::var_os("SAOLA_GREETER_CONFIG"));
        Self::load_from(&path)
    }

    fn load_from(path: &Path) -> Self {
        let contents = match std::fs::read_to_string(path) {
            Ok(contents) => contents,
            // Missing file (the common case) and any other I/O error
            // (permissions, ...) both degrade to defaults silently — an I/O
            // error here is not "malformed KDL", so it does not get the
            // parse failure's stderr warning.
            Err(_) => return Self::default(),
        };
        match Self::parse(&contents) {
            Ok(config) => config,
            Err(err) => {
                eprintln!(
                    "saola-greeter: {} is not valid KDL ({err}) — using defaults",
                    path.display()
                );
                Self::default()
            }
        }
    }

    /// Parse a `greeter.kdl` document's contents into a [`GreeterConfig`].
    ///
    /// Returns `Err` **only** if `contents` isn't valid KDL at all — every
    /// other problem (no top-level `greeter { }` node, an absent knob, a
    /// knob holding the wrong value type) resolves to that one knob's
    /// default and is reported with `eprintln!` rather than failing the
    /// whole parse. This is the function the unit tests below exercise
    /// directly, without touching the filesystem.
    pub fn parse(contents: &str) -> Result<Self, ConfigError> {
        let document = KdlDocument::parse(contents).map_err(ConfigError)?;

        // No top-level `greeter { }` node at all is not "garbage" — see the
        // module doc comment. Every knob below is read through this
        // `Option`, so "no greeter node" and "node present but every knob
        // absent" produce the identical result: `GreeterConfig::default()`.
        let body = document.get("greeter").and_then(|node| node.children());
        let default = Self::default();

        let wallpaper = read_arg_str(body, "wallpaper")
            .map(PathBuf::from)
            .unwrap_or(default.wallpaper);
        let session_command = read_session_command(body).unwrap_or(default.session_command);
        let show_sessions = read_arg_bool(body, "show_sessions").unwrap_or(default.show_sessions);
        let show_user_list =
            read_arg_bool(body, "show_user_list").unwrap_or(default.show_user_list);
        let hide_users = read_hide_users(body).unwrap_or(default.hide_users);
        let failure_delay =
            read_arg_unsigned(body, "failure_delay").unwrap_or(default.failure_delay);
        let state_dir = read_arg_str(body, "state_dir")
            .map(PathBuf::from)
            .unwrap_or(default.state_dir);

        Ok(GreeterConfig {
            wallpaper,
            session_command,
            show_sessions,
            show_user_list,
            hide_users,
            failure_delay,
            state_dir,
        })
    }
}

/// Where `greeter.kdl` lives: `$SAOLA_GREETER_CONFIG` if set to a non-empty
/// value, else [`DEFAULT_CONFIG_PATH`]. Unlike the lockscreen's
/// `config_dir_from` chain, there is no `$HOME`/XDG rung — the greeter's
/// home is `/` (PLAN.md's verified environment facts), so this crate must
/// never go looking there.
///
/// Split out from [`GreeterConfig::load`] so the env var can be a plain
/// argument in tests instead of mutating the process environment, which is
/// racy under a parallel test runner.
fn resolve_path(env: Option<OsString>) -> PathBuf {
    match env {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => PathBuf::from(DEFAULT_CONFIG_PATH),
    }
}

/// `body.get_arg(name)` as a string, if the node exists and its first
/// positional argument is a KDL string. A node present but holding a
/// non-string value falls through to `None` — same "absent knob" fallback
/// path as the lockscreen's identical helper.
fn read_arg_str<'a>(body: Option<&'a KdlDocument>, name: &str) -> Option<&'a str> {
    body?.get_arg(name)?.as_string()
}

/// `session_command "cmd"`. Present but empty or all-whitespace warns and
/// falls back to `None` (the caller's default) — **Stage 10, M-3**
/// (docs/REVIEW-v0.1.md). `modules::session::default_list` whitespace-splits
/// this string, so an empty one produces an empty session list, which makes
/// `modules::reveal::Reveal::hand_off` cancel *every* login with "No session
/// command is configured." — a typo greetd itself has no way to warn about,
/// caught here instead the same way every other bad knob in this file is.
fn read_session_command(body: Option<&KdlDocument>) -> Option<String> {
    let value = read_arg_str(body, "session_command")?;
    if value.trim().is_empty() {
        eprintln!("saola-greeter: greeter.kdl: session_command is empty — using the default");
        return None;
    }
    Some(value.to_string())
}

/// `show_sessions`/`show_user_list` as a `bool`. A node present but holding
/// a non-boolean value warns and falls back to `None` — the per-knob
/// resilience rule every bad value in this file gets.
fn read_arg_bool(body: Option<&KdlDocument>, name: &str) -> Option<bool> {
    let value = body?.get_arg(name)?;
    match value.as_bool() {
        Some(b) => Some(b),
        None => {
            eprintln!("saola-greeter: greeter.kdl: {name} \"{value}\" is not a boolean — ignored");
            None
        }
    }
}

/// `failure_delay` as a `u64` (seconds). Accepts a KDL integer; a negative
/// value or a non-integer both warn and fall back to `None` — `u64::try_from`
/// is what rejects the negative case without an explicit cast.
fn read_arg_unsigned(body: Option<&KdlDocument>, name: &str) -> Option<u64> {
    let value = body?.get_arg(name)?;
    match value.as_integer().and_then(|n| u64::try_from(n).ok()) {
        Some(n) => Some(n),
        None => {
            eprintln!(
                "saola-greeter: greeter.kdl: {name} \"{value}\" is not a non-negative whole number — ignored"
            );
            None
        }
    }
}

/// `hide_users "a" "b" ...` — every positional string argument on the node,
/// in order. A non-string entry is dropped rather than warned on
/// individually: `iter_args` hands back the raw values and a mixed-type
/// list is unusual enough that a whole-knob warning would be noise for a
/// typo in one of several names.
fn read_hide_users(body: Option<&KdlDocument>) -> Option<Vec<String>> {
    let body = body?;
    body.get("hide_users")?;
    Some(
        body.iter_args("hide_users")
            .filter_map(KdlValue::as_string)
            .map(str::to_string)
            .collect(),
    )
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

    /// An absent file (represented here as an empty document, which is
    /// what `GreeterConfig::load_from` effectively sees when a real file is
    /// missing and falls back before ever calling `parse`) yields every
    /// field at its default.
    #[test]
    fn default_config_parses() {
        let config = GreeterConfig::parse("").expect("an empty document is valid KDL");
        assert_eq!(config, GreeterConfig::default());
    }

    /// Every knob the schema defines, set to non-default values, all land
    /// correctly.
    #[test]
    fn full_config_parses() {
        let kdl = r##"
            greeter {
                wallpaper "/opt/wallpapers/dune.png"
                session_command "sway-session"
                show_sessions #true
                show_user_list #false
                hide_users "gdm" "sddm"
                failure_delay 5
                state_dir "/opt/greeter-state"
            }
        "##;
        let config = GreeterConfig::parse(kdl).expect("well-formed KDL");

        assert_eq!(
            config,
            GreeterConfig {
                wallpaper: PathBuf::from("/opt/wallpapers/dune.png"),
                session_command: "sway-session".to_string(),
                show_sessions: true,
                show_user_list: false,
                hide_users: vec!["gdm".to_string(), "sddm".to_string()],
                failure_delay: 5,
                state_dir: PathBuf::from("/opt/greeter-state"),
            }
        );
    }

    /// A config that only sets one knob leaves the rest at their
    /// defaults — proves knob-by-knob fallback, not "any knob present
    /// disables all defaults".
    #[test]
    fn partial_config_parses() {
        let kdl = r##"
            greeter {
                show_sessions #true
            }
        "##;
        let config = GreeterConfig::parse(kdl).expect("well-formed KDL");

        assert!(config.show_sessions);
        assert_eq!(
            config,
            GreeterConfig {
                show_sessions: true,
                ..GreeterConfig::default()
            }
        );
    }

    /// A non-boolean `show_sessions` warns and defaults just that knob —
    /// the rest of the document still loads.
    #[test]
    fn non_boolean_show_sessions_is_ignored() {
        let kdl = r##"
            greeter {
                show_sessions "yes"
                session_command "sway-session"
            }
        "##;
        let config = GreeterConfig::parse(kdl).expect("well-formed KDL");

        assert!(!config.show_sessions);
        assert_eq!(config.session_command, "sway-session");
    }

    /// A negative `failure_delay` is rejected rather than silently wrapping
    /// to a huge `u64`.
    #[test]
    fn negative_failure_delay_is_ignored() {
        let kdl = r##"
            greeter {
                failure_delay -1
            }
        "##;
        let config = GreeterConfig::parse(kdl).expect("well-formed KDL");
        assert_eq!(config.failure_delay, GreeterConfig::default().failure_delay);
    }

    /// A non-numeric `failure_delay` is rejected the same way.
    #[test]
    fn non_numeric_failure_delay_is_ignored() {
        let kdl = r##"
            greeter {
                failure_delay "soon"
            }
        "##;
        let config = GreeterConfig::parse(kdl).expect("well-formed KDL");
        assert_eq!(config.failure_delay, GreeterConfig::default().failure_delay);
    }

    /// M-3 (docs/REVIEW-v0.1.md): `session_command ""` (or all-whitespace)
    /// makes `session::default_list` produce an empty session list, which
    /// makes `hand_off` cancel *every* login attempt with "No session
    /// command is configured." — a config typo that greetd cannot warn
    /// about the way it warns about a bad `command`/`user` line. This
    /// belt-and-braces check catches it at load time instead, the same
    /// "warn and fall back to the default" treatment every other bad knob
    /// in this file gets.
    #[test]
    fn an_empty_session_command_falls_back_to_the_default_and_warns() {
        let kdl = r##"
            greeter {
                session_command ""
            }
        "##;
        let config = GreeterConfig::parse(kdl).expect("well-formed KDL");
        assert_eq!(config.session_command, DEFAULT_SESSION_COMMAND);
    }

    /// Same treatment for a value that is nothing but whitespace —
    /// `modules::session::default_list` whitespace-splits it, so this is
    /// exactly as empty as `""` to everything downstream.
    #[test]
    fn a_whitespace_only_session_command_falls_back_to_the_default() {
        let kdl = r##"
            greeter {
                session_command "   "
            }
        "##;
        let config = GreeterConfig::parse(kdl).expect("well-formed KDL");
        assert_eq!(config.session_command, DEFAULT_SESSION_COMMAND);
    }

    /// `hide_users` with no node at all leaves the default (empty) list,
    /// distinct from a node present with zero arguments.
    #[test]
    fn absent_hide_users_defaults_to_empty() {
        let config = GreeterConfig::parse("greeter { }").expect("well-formed KDL");
        assert_eq!(config.hide_users, Vec::<String>::new());
    }

    /// A `hide_users` node with no arguments is also an empty list, not a
    /// parse error.
    #[test]
    fn empty_hide_users_node_is_an_empty_list() {
        let kdl = r##"
            greeter {
                hide_users
            }
        "##;
        let config = GreeterConfig::parse(kdl).expect("well-formed KDL");
        assert_eq!(config.hide_users, Vec::<String>::new());
    }

    /// Syntactically invalid KDL is the one case `parse` itself rejects —
    /// `load_from` (not exercised here, since it touches the filesystem) is
    /// what turns this `Err` into a full-default fallback plus a warning.
    #[test]
    fn garbage_is_rejected_by_parse() {
        let result = GreeterConfig::parse("greeter { this is not } valid kdl {{{");
        assert!(result.is_err());
    }

    /// `load_from`'s fallback path, exercised directly against a temp file
    /// so the "malformed file → full defaults" resilience rule is proven
    /// end to end, not just at the `parse` layer.
    #[test]
    fn garbage_file_falls_back_to_defaults() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "saola-greeter-test-garbage-{}.kdl",
            std::process::id()
        ));
        std::fs::write(&path, "greeter { this is not } valid kdl {{{").unwrap();

        let config = GreeterConfig::load_from(&path);

        std::fs::remove_file(&path).ok();
        assert_eq!(config, GreeterConfig::default());
    }

    /// A path that doesn't exist at all falls back to defaults, not an
    /// error and not a panic.
    #[test]
    fn missing_file_falls_back_to_defaults() {
        let path = std::env::temp_dir().join("saola-greeter-test-definitely-missing.kdl");
        std::fs::remove_file(&path).ok();

        let config = GreeterConfig::load_from(&path);

        assert_eq!(config, GreeterConfig::default());
    }

    /// `$SAOLA_GREETER_CONFIG` wins over the fixed `/etc/saola/greeter.kdl`
    /// path when it names a non-empty value.
    #[test]
    fn env_override_wins_over_the_default_path() {
        let path = resolve_path(Some(OsString::from("/tmp/custom-greeter.kdl")));
        assert_eq!(path, PathBuf::from("/tmp/custom-greeter.kdl"));
    }

    /// An env var set to the empty string is treated as unset, not as a
    /// literal empty path.
    #[test]
    fn empty_env_override_falls_back_to_the_default_path() {
        let path = resolve_path(Some(OsString::from("")));
        assert_eq!(path, PathBuf::from(DEFAULT_CONFIG_PATH));
    }

    /// Nothing set at all resolves to the fixed default path — never
    /// `$HOME` or any XDG variable (the greeter's home is `/`).
    #[test]
    fn unset_env_resolves_to_the_default_path() {
        let path = resolve_path(None);
        assert_eq!(path, PathBuf::from(DEFAULT_CONFIG_PATH));
    }
}
