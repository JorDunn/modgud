//! `/etc/xdg/midgard/greeter.toml` (override: `$MIDGARD_GREETER_CONFIG`) — the
//! greeter's own configuration file.
//!
//! Port of saola-lockscreen's `config.rs` (same parse-by-hand approach, same
//! resilience rules — see that crate's `config.rs` for the fuller rationale),
//! with one deliberate difference: **this loader never reads `$HOME` or any
//! XDG variable**. The greeter process's home directory is `/`
//! (`docs/ARCHITECTURE.md`, "Environment"), so there is no per-user config
//! location to fall back to the way the lockscreen falls back to
//! `~/.config/saola/lockscreen.toml` — `$MIDGARD_GREETER_CONFIG` is a full
//! file path override, not a directory rung in a chain. The default,
//! `/etc/xdg/midgard/greeter.toml`, is a fixed path too: it is not looked up
//! through `$XDG_CONFIG_DIRS`.
//!
//! # Why TOML, and why by hand (teaching note)
//!
//! This module read KDL until 2026-09-06, when the config-format decision
//! (`docs/ARCHITECTURE.md`, "Decisions", Config and State rows) moved both of
//! this crate's own on-disk files to TOML, matching the family standard
//! saola-capture and saola-files already set. See `Cargo.toml`'s `toml`
//! dependency essay for the crate pick.
//!
//! The parsing *posture* is unchanged by the format swap: a [`toml::Table`]
//! is walked explicitly — `table.get("session-command")`, `.as_str()`, … —
//! rather than deriving `serde::Deserialize` on [`GreeterConfig`] itself.
//! Two reasons, both from `CLAUDE.md`: a newer-to-Rust reader can trace an
//! explicit walk line by line, and a hand-written extractor can name exactly
//! *which* knob was bad ("`show-sessions "yes"` is not a boolean") where a
//! derive would only ever report "deserialize failed" and take the whole
//! document down with it. (`toml`'s own default features do pull in `serde`
//! — that is how `Table`/`Value` get their `Deserialize` impls — but that is
//! `toml` deserializing into its own generic value tree, not this module
//! deriving anything.)
//!
//! # No wrapper table (a deliberate schema choice)
//!
//! The KDL schema wrapped every knob in a top-level `greeter { }` node,
//! mirroring the panel's `panel { }`. TOML has no reason to copy that:
//! `greeter.toml` is already this crate's own file and nothing else will ever
//! read it, so every knob is a **bare top-level key** — one less level to
//! walk and to hand-write. TOML's bare-key grammar allows `-`, so the
//! hyphenated names below need no quoting.
//!
//! # Schema
//!
//! ```toml
//! wallpaper = "/usr/share/midgard/wallpaper.png"
//! session-command = "niri-session"
//! show-sessions = false
//! show-user-list = true
//! hide-users = ["gdm", "sddm"]
//! failure-delay = 2
//! state-dir = "/var/lib/midgard-greeter"
//! ```
//!
//! Every knob is independently optional — a missing file, an empty file, and a
//! file that sets every knob to its default all parse to the exact same
//! [`GreeterConfig::default`]. Defaults:
//!
//!   - `wallpaper` — `/usr/share/midgard/wallpaper.png`. No image is shipped
//!     there, so the theme's plain background is the normal default. Passed to
//!     `wallpaper::load`, which falls back to that on any failure — this
//!     loader does not check the path exists.
//!   - `session-command` — `niri-session`. Whitespace-split by
//!     `modules::session`; this loader hands back the raw string.
//!   - `show-sessions` — `false`. Session pills stay hidden until turned on.
//!   - `show-user-list` — `true`. User tiles show by default.
//!   - `hide-users` — empty. An array of usernames to exclude, regardless of
//!     what `modules::users`' uid/shell filter would otherwise include.
//!   - `failure-delay` — `2` (seconds). The reveal machine's escalating
//!     post-failure delay multiplier.
//!   - `state-dir` — `/var/lib/midgard-greeter`. Where the wallpaper cache
//!     and `state.toml` live; tmpfiles.d creates it, this crate never does
//!     (see `contrib/tmpfiles.d/midgard-greeter.conf`).
//!
//! Keys this loader does not recognize are ignored silently, the same as
//! saola-capture: an unknown knob is far more likely a knob from a newer
//! version than a typo worth failing a login over.
//!
//! # Resilience rules (binding — mirrors the lockscreen's loader)
//!
//! A greeter must never fail to start because of a config typo — see
//! `CLAUDE.md`'s panic-surface rule:
//!
//! - **No file at all** → [`GreeterConfig::default`], silently.
//! - **File present but not valid TOML** → one `eprintln!` warning naming
//!   the file and the parse error, then the whole config falls back to
//!   [`GreeterConfig::default`] — not a partial merge.
//! - **File parses, but a single knob's value is the wrong type** (e.g.
//!   `show-sessions = "yes"`, a string where a bool belongs) → warn on that
//!   one knob, keep the rest of the document, and default just that knob.
//! - **No `greeter.toml`, but a `greeter.kdl` sits in its place** → a
//!   one-line migration hint naming both paths, then defaults. See
//!   [`warn_if_stale_kdl_sibling`].
//!
//! Every one of these paths is unit-tested below.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use toml::Table;

/// Where the config lives when `$MIDGARD_GREETER_CONFIG` is unset or empty.
const DEFAULT_CONFIG_PATH: &str = "/etc/xdg/midgard/greeter.toml";

const DEFAULT_WALLPAPER: &str = "/usr/share/midgard/wallpaper.png";
const DEFAULT_SESSION_COMMAND: &str = "niri-session";
const DEFAULT_FAILURE_DELAY_SECS: u64 = 2;
const DEFAULT_STATE_DIR: &str = "/var/lib/midgard-greeter";

/// The whole of `greeter.toml`, resolved to typed values — loaded once at boot
/// (`GreeterConfig::load`, called from `main.rs`'s `Greeter::boot`) and never
/// re-read (`docs/ARCHITECTURE.md`, "Decisions", Config row).
///
/// Unlike `LockscreenConfig`, every field here has a concrete *value* default
/// (the module doc comment's "Schema" list) rather than `Option::None` meaning
/// "not configured" — there is always a wallpaper path to try, a session
/// command to run, a state directory to write to.
///
/// Rust field names stay snake_case; only the on-disk key spellings are
/// hyphenated (`session-command` → `session_command`).
#[derive(Debug, Clone, PartialEq)]
pub struct GreeterConfig {
    /// `wallpaper = "path"` — see the module doc comment's schema section.
    pub wallpaper: PathBuf,
    /// Whether the file has a `wallpaper` key at all, even one that spells
    /// out the default path. A missing file at a path nobody asked for is
    /// normal (no image is shipped), so only a named one gets a warning.
    pub wallpaper_named: bool,
    /// `session-command = "cmd"` — the default session when `show-sessions` is
    /// off, or when no `.desktop` file names it explicitly. Consumed
    /// whitespace-split by `modules::session`; this loader keeps it as one
    /// string.
    pub session_command: String,
    /// `show-sessions = true|false` — whether the session-pill row is
    /// offered at all.
    pub show_sessions: bool,
    /// `show-user-list = true|false` — whether user tiles show by default
    /// (a "Not listed?" entry is always offered regardless).
    pub show_user_list: bool,
    /// `hide-users = ["a", "b"]` — usernames excluded from the tile list on
    /// top of `modules::users`' own uid/shell filter.
    pub hide_users: Vec<String>,
    /// `failure-delay = N` — seconds, the reveal machine's base post-failure
    /// delay before a multiplier is applied.
    pub failure_delay: u64,
    /// `state-dir = "path"` — where the wallpaper cache and `state.toml` are
    /// read/written. Never created by this crate (tmpfiles.d's job).
    pub state_dir: PathBuf,
}

impl Default for GreeterConfig {
    fn default() -> Self {
        GreeterConfig {
            wallpaper: PathBuf::from(DEFAULT_WALLPAPER),
            wallpaper_named: false,
            session_command: DEFAULT_SESSION_COMMAND.to_string(),
            show_sessions: false,
            show_user_list: true,
            hide_users: Vec::new(),
            failure_delay: DEFAULT_FAILURE_DELAY_SECS,
            state_dir: PathBuf::from(DEFAULT_STATE_DIR),
        }
    }
}

/// A TOML document that failed to parse at all — the "garbage file" case.
/// Once the document parses, every remaining problem (a knob with the wrong
/// value type) is handled knob-by-knob with a warning, never by returning
/// `Err` — see the module doc comment.
#[derive(Debug)]
pub struct ConfigError(toml::de::Error);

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
        let path = resolve_path(std::env::var_os("MIDGARD_GREETER_CONFIG"));
        Self::load_from(&path)
    }

    fn load_from(path: &Path) -> Self {
        let contents = match std::fs::read_to_string(path) {
            Ok(contents) => contents,
            // Missing file (the common case) and any other I/O error
            // (permissions, ...) both degrade to defaults silently — an I/O
            // error here is not "malformed TOML", so it does not get the
            // parse failure's stderr warning. A sibling `greeter.kdl` is the
            // one thing worth a word here: it almost certainly means a
            // pre-migration config nobody has ported yet.
            Err(_) => {
                warn_if_stale_kdl_sibling(path);
                return Self::default();
            }
        };
        match Self::parse(&contents) {
            Ok(config) => config,
            Err(err) => {
                eprintln!(
                    "modgud: {} is not valid TOML ({err}) — using defaults",
                    path.display()
                );
                Self::default()
            }
        }
    }

    /// Parse a `greeter.toml` document's contents into a [`GreeterConfig`].
    ///
    /// Returns `Err` **only** if `contents` isn't valid TOML at all — every
    /// other problem (an absent knob, a knob holding the wrong value type)
    /// resolves to that one knob's default and is reported with `eprintln!`
    /// rather than failing the whole parse. This is the function the unit
    /// tests below exercise directly, without touching the filesystem.
    pub fn parse(contents: &str) -> Result<Self, ConfigError> {
        // No `[greeter]` wrapper table (see the module doc comment): every
        // knob is a bare top-level key, so `body` is the parsed top-level
        // table itself — no `.get("greeter")` indirection like the KDL
        // version needed. Unknown keys simply never get looked at.
        let body: Table = contents.parse().map_err(ConfigError)?;
        let default = Self::default();

        let wallpaper = read_str(&body, "wallpaper")
            .map(PathBuf::from)
            .unwrap_or(default.wallpaper);
        let wallpaper_named = body.contains_key("wallpaper");
        let session_command = read_session_command(&body).unwrap_or(default.session_command);
        let show_sessions = read_bool(&body, "show-sessions").unwrap_or(default.show_sessions);
        let show_user_list = read_bool(&body, "show-user-list").unwrap_or(default.show_user_list);
        let hide_users = read_hide_users(&body).unwrap_or(default.hide_users);
        let failure_delay = read_unsigned(&body, "failure-delay").unwrap_or(default.failure_delay);
        let state_dir = read_str(&body, "state-dir")
            .map(PathBuf::from)
            .unwrap_or(default.state_dir);

        Ok(GreeterConfig {
            wallpaper,
            wallpaper_named,
            session_command,
            show_sessions,
            show_user_list,
            hide_users,
            failure_delay,
            state_dir,
        })
    }
}

/// The migration hint: a `greeter.toml` that doesn't exist is unremarkable on
/// its own (nobody has to write one), but a **sibling `greeter.kdl`** sitting
/// exactly where the TOML file would go is almost certainly a pre-2026-09-06
/// config that nobody has ported. Worth one `eprintln!` naming both paths so
/// the fix is obvious, without turning it into an error — defaults still
/// apply exactly as they would for any other missing file.
///
/// Returns whether the stale file was found, which is what makes the
/// behaviour unit-testable: a bare `eprintln!` is not something a test can
/// assert on without capturing stderr.
fn warn_if_stale_kdl_sibling(toml_path: &Path) -> bool {
    let kdl_path = toml_path.with_extension("kdl");
    if !kdl_path.is_file() {
        return false;
    }
    eprintln!(
        "modgud: found {} but no {} — the config format moved to TOML and \
         greeter.kdl is no longer read; copy its knobs into {} using the hyphenated \
         key names, or delete it to stop seeing this hint — using defaults for now",
        kdl_path.display(),
        toml_path.display(),
        toml_path.display()
    );
    true
}

/// Where `greeter.toml` lives: `$MIDGARD_GREETER_CONFIG` if set to a non-empty
/// value, else [`DEFAULT_CONFIG_PATH`]. Unlike the lockscreen's
/// `config_dir_from` chain, there is no `$HOME`/XDG rung — the greeter's home
/// is `/` (`docs/ARCHITECTURE.md`, "Environment"), so this crate must never go
/// looking there.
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

/// `table.get(name)` as a string, if the key exists and its value is a TOML
/// string. A key present but holding a non-string value falls through to
/// `None` — same "absent knob" fallback path as the lockscreen's identical
/// helper.
fn read_str<'a>(table: &'a Table, name: &str) -> Option<&'a str> {
    table.get(name)?.as_str()
}

/// `session-command = "cmd"`. Present but empty or all-whitespace warns and
/// falls back to `None` (the caller's default) — **M-3**
/// (docs/REVIEW-v0.1.md). `modules::session::default_list` whitespace-splits
/// this string, so an empty one produces an empty session list, which makes
/// `modules::reveal::Reveal::hand_off` cancel *every* login with "No session
/// command is configured." — a typo greetd itself has no way to warn about,
/// caught here instead the same way every other bad knob in this file is.
fn read_session_command(table: &Table) -> Option<String> {
    let value = read_str(table, "session-command")?;
    if value.trim().is_empty() {
        eprintln!("modgud: greeter.toml: session-command is empty — using the default");
        return None;
    }
    Some(value.to_string())
}

/// `show-sessions`/`show-user-list` as a `bool`. A key present but holding a
/// non-boolean value warns and falls back to `None` — the per-knob
/// resilience rule every bad value in this file gets.
fn read_bool(table: &Table, name: &str) -> Option<bool> {
    let value = table.get(name)?;
    match value.as_bool() {
        Some(b) => Some(b),
        None => {
            eprintln!("modgud: greeter.toml: {name} {value} is not a boolean — ignored");
            None
        }
    }
}

/// `failure-delay` as a `u64` (seconds). Accepts a TOML integer; a negative
/// value or a non-integer both warn and fall back to `None`. TOML integers
/// are `i64`, so `u64::try_from` is what rejects the negative case without an
/// explicit cast.
fn read_unsigned(table: &Table, name: &str) -> Option<u64> {
    let value = table.get(name)?;
    match value.as_integer().and_then(|n| u64::try_from(n).ok()) {
        Some(n) => Some(n),
        None => {
            eprintln!(
                "modgud: greeter.toml: {name} {value} is not a non-negative whole number — ignored"
            );
            None
        }
    }
}

/// `hide-users = ["a", "b", ...]` — every string entry in the array, in
/// order.
///
/// Two different failure shapes, deliberately treated differently. The key
/// holding something that isn't an array at all (`hide-users = "gdm"`) is a
/// whole-knob mistake, so it warns and defaults like any other bad knob. A
/// *non-string entry inside* an otherwise fine array is dropped silently
/// instead: a mixed-type list is unusual enough that a whole-knob warning
/// would be noise for a typo in one of several names.
fn read_hide_users(table: &Table) -> Option<Vec<String>> {
    let value = table.get("hide-users")?;
    let Some(array) = value.as_array() else {
        eprintln!("modgud: greeter.toml: hide-users {value} is not an array — ignored");
        return None;
    };
    Some(
        array
            .iter()
            .filter_map(toml::Value::as_str)
            .map(str::to_string)
            .collect(),
    )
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

    /// An absent file (represented here as an empty document, which is
    /// what `GreeterConfig::load_from` effectively sees when a real file is
    /// missing and falls back before ever calling `parse`) yields every
    /// field at its default.
    #[test]
    fn default_config_parses() {
        let config = GreeterConfig::parse("").expect("an empty document is valid TOML");
        assert_eq!(config, GreeterConfig::default());
    }

    /// Every knob the schema defines, set to non-default values, all land
    /// correctly. Bare top-level keys, no `[greeter]` wrapper table.
    #[test]
    fn full_config_parses() {
        let toml = r#"
            wallpaper = "/opt/wallpapers/dune.png"
            session-command = "sway-session"
            show-sessions = true
            show-user-list = false
            hide-users = ["gdm", "sddm"]
            failure-delay = 5
            state-dir = "/opt/greeter-state"
        "#;
        let config = GreeterConfig::parse(toml).expect("well-formed TOML");

        assert_eq!(
            config,
            GreeterConfig {
                wallpaper: PathBuf::from("/opt/wallpapers/dune.png"),
                wallpaper_named: true,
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
        let config = GreeterConfig::parse("show-sessions = true").expect("well-formed TOML");

        assert!(config.show_sessions);
        assert_eq!(
            config,
            GreeterConfig {
                show_sessions: true,
                ..GreeterConfig::default()
            }
        );
    }

    /// Spelling out the default path still counts as naming it, so that a
    /// missing file there is reported. So does a value of the wrong type:
    /// whoever wrote the key expected an image.
    #[test]
    fn a_wallpaper_key_counts_as_named() {
        for toml in [
            r#"wallpaper = "/usr/share/midgard/wallpaper.png""#,
            "wallpaper = 3",
        ] {
            let config = GreeterConfig::parse(toml).expect("well-formed TOML");
            assert!(config.wallpaper_named, "{toml}");
        }
        assert!(!GreeterConfig::default().wallpaper_named);
    }

    /// A non-boolean `show-sessions` warns and defaults just that knob —
    /// the rest of the document still loads.
    #[test]
    fn non_boolean_show_sessions_is_ignored() {
        let toml = r#"
            show-sessions = "yes"
            session-command = "sway-session"
        "#;
        let config = GreeterConfig::parse(toml).expect("well-formed TOML");

        assert!(!config.show_sessions);
        assert_eq!(config.session_command, "sway-session");
    }

    /// A negative `failure-delay` is rejected rather than silently wrapping
    /// to a huge `u64`.
    #[test]
    fn negative_failure_delay_is_ignored() {
        let config = GreeterConfig::parse("failure-delay = -1").expect("well-formed TOML");
        assert_eq!(config.failure_delay, GreeterConfig::default().failure_delay);
    }

    /// A non-numeric `failure-delay` is rejected the same way.
    #[test]
    fn non_numeric_failure_delay_is_ignored() {
        let config = GreeterConfig::parse(r#"failure-delay = "soon""#).expect("well-formed TOML");
        assert_eq!(config.failure_delay, GreeterConfig::default().failure_delay);
    }

    /// M-3 (docs/REVIEW-v0.1.md): `session-command = ""` (or all-whitespace)
    /// makes `session::default_list` produce an empty session list, which
    /// makes `hand_off` cancel *every* login attempt with "No session
    /// command is configured." — a config typo that greetd cannot warn
    /// about the way it warns about a bad `command`/`user` line. This
    /// belt-and-braces check catches it at load time instead, the same
    /// "warn and fall back to the default" treatment every other bad knob
    /// in this file gets.
    #[test]
    fn an_empty_session_command_falls_back_to_the_default_and_warns() {
        let config = GreeterConfig::parse(r#"session-command = """#).expect("well-formed TOML");
        assert_eq!(config.session_command, DEFAULT_SESSION_COMMAND);
    }

    /// Same treatment for a value that is nothing but whitespace —
    /// `modules::session::default_list` whitespace-splits it, so this is
    /// exactly as empty as `""` to everything downstream.
    #[test]
    fn a_whitespace_only_session_command_falls_back_to_the_default() {
        let config = GreeterConfig::parse(r#"session-command = "   ""#).expect("well-formed TOML");
        assert_eq!(config.session_command, DEFAULT_SESSION_COMMAND);
    }

    /// `hide-users` with no key at all leaves the default (empty) list,
    /// distinct from a key present holding an empty array.
    #[test]
    fn absent_hide_users_defaults_to_empty() {
        let config = GreeterConfig::parse("").expect("well-formed TOML");
        assert_eq!(config.hide_users, Vec::<String>::new());
    }

    /// A `hide-users` key holding an empty array is also an empty list, not
    /// a parse error.
    #[test]
    fn empty_hide_users_array_is_an_empty_list() {
        let config = GreeterConfig::parse("hide-users = []").expect("well-formed TOML");
        assert_eq!(config.hide_users, Vec::<String>::new());
    }

    /// `hide-users` holding a bare string rather than an array of them is a
    /// whole-knob mistake: warn and default to empty, keeping the rest.
    #[test]
    fn hide_users_that_is_not_an_array_warns_and_defaults_to_empty() {
        let toml = r#"
            hide-users = "gdm"
            session-command = "sway-session"
        "#;
        let config = GreeterConfig::parse(toml).expect("well-formed TOML");
        assert_eq!(config.hide_users, Vec::<String>::new());
        assert_eq!(config.session_command, "sway-session");
    }

    /// A non-string entry *inside* the array is dropped, not warned on — the
    /// rest of the names still apply. See `read_hide_users`' doc comment.
    #[test]
    fn non_string_hide_users_entries_are_dropped() {
        let config =
            GreeterConfig::parse(r#"hide-users = ["gdm", 42, "sddm"]"#).expect("well-formed TOML");
        assert_eq!(
            config.hide_users,
            vec!["gdm".to_string(), "sddm".to_string()]
        );
    }

    /// A key this loader has never heard of is ignored silently — the same
    /// posture saola-capture takes. An unknown knob is far more likely a
    /// newer version's knob than a typo worth failing a login over.
    #[test]
    fn unknown_keys_are_ignored() {
        let toml = r#"
            wallpaper = "/opt/wallpapers/dune.png"
            enable-teleportation = true
        "#;
        let config = GreeterConfig::parse(toml).expect("well-formed TOML");
        assert_eq!(config.wallpaper, PathBuf::from("/opt/wallpapers/dune.png"));
        assert_eq!(
            config,
            GreeterConfig {
                wallpaper: PathBuf::from("/opt/wallpapers/dune.png"),
                wallpaper_named: true,
                ..GreeterConfig::default()
            }
        );
    }

    /// Syntactically invalid TOML is the one case `parse` itself rejects —
    /// `load_from` is what turns this `Err` into a full-default fallback
    /// plus a warning.
    #[test]
    fn garbage_is_rejected_by_parse() {
        let result = GreeterConfig::parse("this is not = valid [[[ toml");
        assert!(result.is_err());
    }

    /// `load_from`'s fallback path, exercised directly against a temp file
    /// so the "malformed file → full defaults" resilience rule is proven
    /// end to end, not just at the `parse` layer.
    #[test]
    fn garbage_file_falls_back_to_defaults() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("modgud-test-garbage-{}.toml", std::process::id()));
        std::fs::write(&path, "this is not = valid [[[ toml").unwrap();

        let config = GreeterConfig::load_from(&path);

        std::fs::remove_file(&path).ok();
        assert_eq!(config, GreeterConfig::default());
    }

    /// A path that doesn't exist at all falls back to defaults, not an
    /// error and not a panic.
    #[test]
    fn missing_file_falls_back_to_defaults() {
        let path = std::env::temp_dir().join("modgud-test-definitely-missing.toml");
        std::fs::remove_file(&path).ok();

        let config = GreeterConfig::load_from(&path);

        assert_eq!(config, GreeterConfig::default());
    }

    /// A missing `greeter.toml` with a stale `greeter.kdl` in its place
    /// still resolves to defaults (the hint is a warning, not an error), and
    /// the detector itself reports the sibling — which is the part a test
    /// can assert on without capturing stderr.
    #[test]
    fn a_stale_kdl_sibling_is_reported() {
        let dir =
            std::env::temp_dir().join(format!("modgud-test-stale-kdl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let toml_path = dir.join("greeter.toml");
        let kdl_path = dir.join("greeter.kdl");
        std::fs::write(&kdl_path, "greeter { show_sessions #true }").unwrap();

        let found = warn_if_stale_kdl_sibling(&toml_path);
        let config = GreeterConfig::load_from(&toml_path);

        std::fs::remove_dir_all(&dir).ok();
        assert!(found, "the sibling greeter.kdl must be detected");
        assert_eq!(config, GreeterConfig::default());
    }

    /// No sibling, no hint — the ordinary "nobody wrote a config" case must
    /// stay silent.
    #[test]
    fn no_stale_kdl_sibling_is_not_reported() {
        let dir =
            std::env::temp_dir().join(format!("modgud-test-no-stale-kdl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let toml_path = dir.join("greeter.toml");

        let found = warn_if_stale_kdl_sibling(&toml_path);

        std::fs::remove_dir_all(&dir).ok();
        assert!(!found);
    }

    /// `$MIDGARD_GREETER_CONFIG` wins over the fixed `/etc/xdg/midgard/greeter.toml`
    /// path when it names a non-empty value.
    #[test]
    fn env_override_wins_over_the_default_path() {
        let path = resolve_path(Some(OsString::from("/tmp/custom-greeter.toml")));
        assert_eq!(path, PathBuf::from("/tmp/custom-greeter.toml"));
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
