//! The greeter's settings: the `[greeter]` table of the machine's
//! `midgard/config.toml`, by default `/etc/xdg/midgard/config.toml`.
//!
//! All Midgard apps share that one file, and each owns one table in it. The
//! `midgard-config` crate finds the file, parses it and picks our table out.
//! This module says what the table *means*. The two meet in
//! [`GreeterSettings`], the type the crate fills in through serde's
//! `Deserialize` trait.
//!
//! # Only the system folders
//!
//! The login screen belongs to the machine, not to one user, so [`Config::system`]
//! is used: it looks in the folders of `$XDG_CONFIG_DIRS` (`/etc/xdg` when that
//! is not set) and never in `$HOME`, `$XDG_CONFIG_HOME` or
//! `$MIDGARD_CONFIG_DIR`. The first `midgard/config.toml` that exists is read;
//! files are not merged. A test run with other settings sets
//! `$XDG_CONFIG_DIRS`, which moves the theme along with them (`system_theme.rs`).
//!
//! # Why the table is walked by hand (teaching note)
//!
//! `#[derive(Deserialize)]` stops at the first value that does not fit, and
//! `midgard-config` then has nothing but the defaults to give: a typo in
//! `show-sessions` would also throw away `session-command`. So
//! [`GreeterSettings`] has a small hand-written `Deserialize` that accepts any
//! table and looks up one key at a time ([`Table::read`]). An explicit walk can
//! also name exactly *which* setting was bad, and is easier to trace line by
//! line. saola-panel's `config.rs` does the same.
//!
//! # Schema
//!
//! ```toml
//! [greeter]
//! wallpaper = "/usr/share/midgard/wallpaper.png"
//! session-command = "niri-session"
//! show-sessions = false
//! show-user-list = true
//! hide-users = ["gdm", "sddm"]
//! failure-delay = 2
//! state-dir = "/var/lib/midgard-greeter"
//! user-wallpaper-dir = "/var/lib/midgard-wallpapers"
//! ```
//!
//! Every setting is optional. A missing file, a file with no `[greeter]`, an
//! empty table, and a table that sets every default all behave the same way.
//! Defaults:
//!
//!   - `wallpaper` — `/usr/share/midgard/wallpaper.png`. No image is shipped
//!     there, so the theme's plain background is the normal default. Passed to
//!     `wallpaper::load`, which falls back to that on any failure — this
//!     loader does not check the path exists.
//!   - `session-command` — `niri-session`. A command line, with quotes around
//!     an argument that has a space. A value that
//!     `modules::session::parse_command` refuses is no good; this loader hands
//!     back the raw string.
//!   - `show-sessions` — `false`. Session pills stay hidden until turned on.
//!   - `show-user-list` — `true`. User tiles show by default.
//!   - `hide-users` — empty. An array of usernames to exclude, regardless of
//!     what `modules::users`' uid/shell filter would otherwise include.
//!   - `failure-delay` — `2` (seconds). The reveal machine's escalating
//!     post-failure delay multiplier. A value above
//!     [`MAX_FAILURE_DELAY_SECS`] is reduced to it.
//!   - `state-dir` — `/var/lib/midgard-greeter`. Where the wallpaper cache
//!     and `state.toml` live; tmpfiles.d creates it, this crate never does
//!     (see `contrib/tmpfiles.d/midgard-greeter.conf`).
//!   - `user-wallpaper-dir` — `/var/lib/midgard-wallpapers`. Holds one folder
//!     for each user, with the wallpaper that `user_wallpaper.rs` reads. The
//!     programs that write there know only the default path, so another one is
//!     useful mainly for a test.
//!
//! Keys this loader does not recognize are ignored silently, the same as
//! saola-capture: an unknown knob is far more likely a knob from a newer
//! version than a typo worth failing a login over.
//!
//! # Resilience rules (binding)
//!
//! A greeter must never fail to start because of a config typo; see
//! `CLAUDE.md`'s panic-surface rule. Each problem is one line in the log:
//!
//! - **No file, or no `[greeter]` in it** → [`GreeterConfig::default`],
//!   silently.
//! - **The file exists but cannot be read, or is not valid TOML** (or `greeter`
//!   is not a table) → one line that names the file and the reason, and the
//!   defaults for everything.
//! - **One value is no good** (`show-sessions = "yes"`) → one line that names
//!   the setting, and the default for that setting only.
//! - **`failure-delay` is above [`MAX_FAILURE_DELAY_SECS`]** → one line, and
//!   the limit is used.
//! - **A `greeter.toml` (or the older `greeter.kdl`) is still there** → never
//!   read, moved or deleted; one line says where the settings live now. See
//!   [`leftover_file`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use midgard_config::Config;
use serde::{Deserialize, Deserializer};
use toml::Value;

use crate::modules::session::parse_command;

/// Our table in the shared `config.toml`.
const TABLE: &str = "greeter";

/// The fixed folder where versions before the shared `config.toml` kept their
/// own file. Only looked at to find a file that somebody still has to move.
const OLD_DIR: &str = "/etc/xdg/midgard";

const DEFAULT_WALLPAPER: &str = "/usr/share/midgard/wallpaper.png";
const DEFAULT_SESSION_COMMAND: &str = "niri-session";
const DEFAULT_FAILURE_DELAY_SECS: u64 = 2;
/// The largest `failure-delay`, in seconds. The reveal machine multiplies the
/// delay by up to five, so this is at most a five-minute wait: a slip in the
/// file must not keep a person out for longer.
pub const MAX_FAILURE_DELAY_SECS: u64 = 60;
const DEFAULT_STATE_DIR: &str = "/var/lib/midgard-greeter";
const DEFAULT_USER_WALLPAPER_DIR: &str = "/var/lib/midgard-wallpapers";

/// The whole `[greeter]` table, resolved to typed values — loaded once at boot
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
    /// Whether the table has a `wallpaper` key at all, even one that spells
    /// out the default path. A missing file at a path nobody asked for is
    /// normal (no image is shipped), so only a named one gets a warning.
    pub wallpaper_named: bool,
    /// `session-command = "cmd"` — the default session when `show-sessions` is
    /// off, or when discovery finds no usable `.desktop` file. Parsed by
    /// `modules::session`; this loader keeps it as one string.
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
    /// delay before a multiplier is applied. A loaded value is never above
    /// [`MAX_FAILURE_DELAY_SECS`].
    pub failure_delay: u64,
    /// `state-dir = "path"` — where the wallpaper cache and `state.toml` are
    /// read/written. Never created by this crate (tmpfiles.d's job).
    pub state_dir: PathBuf,
    /// `user-wallpaper-dir = "path"` — where each user's folder with their
    /// login wallpaper is. Only read, and never created by this crate.
    pub user_wallpaper_dir: PathBuf,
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
            user_wallpaper_dir: PathBuf::from(DEFAULT_USER_WALLPAPER_DIR),
        }
    }
}

impl GreeterConfig {
    /// Load the config at boot. Never fails: every problem is a line in the log
    /// (via `eprintln!`; there is no window yet to show one on) and a usable
    /// value. Called exactly once, from `main.rs`'s `Greeter::boot`.
    pub fn load() -> Self {
        let (config, problems) = load_from(&Config::system(), Path::new(OLD_DIR));
        for problem in problems {
            eprintln!("modgud: {problem}");
        }
        config
    }
}

/// [`GreeterConfig::load`] for any file and any old folder. The second value is
/// the lines for the log, returned rather than printed so that a test can read
/// them.
fn load_from(file: &Config, old_dir: &Path) -> (GreeterConfig, Vec<String>) {
    let loaded = file.load::<GreeterSettings>(TABLE);
    // On an error the settings are the defaults, so there are no warnings.
    let error = loaded
        .error
        .map(|error| format!("{error} — using the default settings"));
    let warnings = loaded.settings.warnings.into_iter();
    let warnings = warnings.map(|warning| format!("config.toml: [{TABLE}] {warning}"));
    let problems = error
        .into_iter()
        .chain(warnings)
        .chain(leftover_file(old_dir))
        // A TOML error or a quoted value can be several lines long.
        .map(|problem| problem.lines().map(str::trim).collect::<Vec<_>>().join(" "))
        .collect();
    (loaded.settings.config, problems)
}

/// The line about a settings file from before the shared `config.toml`, when
/// there is one in `dir`. `greeter.toml` was the last name of that file and
/// `greeter.kdl` the one before it.
fn leftover_file(dir: &Path) -> Option<String> {
    let old = ["greeter.toml", "greeter.kdl"]
        .map(|name| dir.join(name))
        .into_iter()
        .find(|path| path.is_file())?;
    Some(format!(
        "{} is no longer read — move its settings to the [{TABLE}] table of {}, then delete it \
         to stop this message",
        old.display(),
        dir.join("config.toml").display()
    ))
}

/// What the `[greeter]` table says: the settings, plus a warning for every
/// value in it that could not be used. The warnings are carried along, not
/// printed here, so that a test can read them.
#[derive(Debug, Default)]
struct GreeterSettings {
    config: GreeterConfig,
    warnings: Vec<String>,
}

/// The bridge to `midgard-config`, which can load any type that implements
/// this trait.
///
/// Teaching note: a `Deserializer` is a source of data in some format. Here it
/// is first turned into a map of names and generic values, and that is then
/// walked by hand. The only thing left that can fail is `greeter` not being a
/// table at all (`greeter = 5`).
impl<'de> Deserialize<'de> for GreeterSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let values = BTreeMap::deserialize(deserializer)?;
        Ok(Self::from(Table {
            values,
            warnings: Vec::new(),
        }))
    }
}

/// One value of the table, or why it cannot be held at all.
///
/// TOML allows whole numbers that do not fit in 64 bits, and [`Value`] has no
/// room for them. Keeping that error *inside* the value, instead of returning
/// it, is what stops one such number from discarding the whole table.
struct AnyValue(Result<Value, String>);

impl<'de> Deserialize<'de> for AnyValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer);
        Ok(AnyValue(value.map_err(|error| error.to_string())))
    }
}

/// The `[greeter]` table while it is walked.
struct Table {
    values: BTreeMap<String, AnyValue>,
    warnings: Vec<String>,
}

impl Table {
    /// The setting `name`, converted by `convert`. `None` means that the caller
    /// uses the default: the key is not there, or its value is no good, which
    /// leaves a warning that says what was `expected`.
    fn read<T>(
        &mut self,
        name: &str,
        expected: &str,
        convert: impl FnOnce(&Value) -> Option<T>,
    ) -> Option<T> {
        let problem = match &self.values.get(name)?.0 {
            Ok(value) => match convert(value) {
                Some(setting) => return Some(setting),
                None => format!("{name} {value} is not {expected}"),
            },
            Err(error) => format!("{name} cannot be used ({error})"),
        };
        self.warnings
            .push(format!("{problem} — using the default for it"));
        None
    }

    /// Like [`Table::read`], for a command line. The warning gives the
    /// parser's own reason, so that whoever reads it knows what to change.
    fn read_command(&mut self, name: &str) -> Option<String> {
        let command = self.read(name, "a command in quotes", |value| {
            value.as_str().map(str::to_string)
        })?;
        match parse_command(&command) {
            Ok(_) => Some(command),
            Err(reason) => {
                self.warnings.push(format!(
                    "{name} {} cannot be used: {reason} — using the default for it",
                    Value::String(command)
                ));
                None
            }
        }
    }

    fn read_bool(&mut self, name: &str) -> Option<bool> {
        self.read(name, "true or false", Value::as_bool)
    }

    /// `failure-delay`: a number of seconds. One above the limit is not
    /// replaced by the default but reduced to the limit, which is closer to
    /// what was asked for, and leaves a warning too.
    fn read_failure_delay(&mut self) -> Option<u64> {
        // TOML integers are `i64`; `u64::try_from` rejects a negative one.
        let seconds = self.read("failure-delay", "a whole number, 0 or more", |value| {
            u64::try_from(value.as_integer()?).ok()
        })?;
        if seconds > MAX_FAILURE_DELAY_SECS {
            self.warnings.push(format!(
                "failure-delay {seconds} is more than {MAX_FAILURE_DELAY_SECS} — using \
                 {MAX_FAILURE_DELAY_SECS}"
            ));
        }
        Some(seconds.min(MAX_FAILURE_DELAY_SECS))
    }

    fn read_path(&mut self, name: &str) -> Option<PathBuf> {
        self.read(name, "a path in quotes", |value| {
            value.as_str().map(PathBuf::from)
        })
    }
}

impl From<Table> for GreeterSettings {
    /// Never fails: whatever cannot be used gets its default and a warning.
    /// Keys that are not named here are never looked at.
    fn from(mut table: Table) -> Self {
        let default = GreeterConfig::default();
        let config = GreeterConfig {
            wallpaper_named: table.values.contains_key("wallpaper"),
            wallpaper: table.read_path("wallpaper").unwrap_or(default.wallpaper),
            // An empty command, or one that cannot be parsed, would give an
            // empty session list, and `modules::reveal::Reveal::hand_off` would
            // then cancel every login (M-3 in docs/REVIEW-v0.1.md).
            session_command: table
                .read_command("session-command")
                .unwrap_or(default.session_command),
            show_sessions: table
                .read_bool("show-sessions")
                .unwrap_or(default.show_sessions),
            show_user_list: table
                .read_bool("show-user-list")
                .unwrap_or(default.show_user_list),
            // An entry that is not a string is dropped without a warning; the
            // other names still apply.
            hide_users: table
                .read("hide-users", "a list of names", |value| {
                    let names = value.as_array()?.iter().filter_map(Value::as_str);
                    Some(names.map(str::to_string).collect())
                })
                .unwrap_or(default.hide_users),
            failure_delay: table.read_failure_delay().unwrap_or(default.failure_delay),
            state_dir: table.read_path("state-dir").unwrap_or(default.state_dir),
            user_wallpaper_dir: table
                .read_path("user-wallpaper-dir")
                .unwrap_or(default.user_wallpaper_dir),
        };
        GreeterSettings {
            config,
            warnings: table.warnings,
        }
    }
}

#[cfg(test)]
mod tests {
    // Test code, not a runtime path; see `main.rs`'s test module.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A temporary folder, deleted at the end of the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Folder {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!("modgud-test-config-{}-{count}", std::process::id());
            let root = std::env::temp_dir().join(name);
            std::fs::remove_dir_all(&root).ok();
            std::fs::create_dir_all(&root).unwrap();
            Folder(root)
        }

        fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        /// Load this folder's own `config.toml`, which must exist: without one
        /// `midgard-config` goes on to the real system folders. The tests that
        /// need a missing file use [`load_as_process`].
        fn load(&self) -> (GreeterConfig, Vec<String>) {
            assert!(self.0.join("config.toml").exists());
            load_from(&Config::in_dir(&self.0), &self.0.join("old"))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    /// What a `config.toml` with these contents gives.
    fn load(contents: impl AsRef<[u8]>) -> (GreeterConfig, Vec<String>) {
        let folder = Folder::new();
        folder.write("config.toml", contents);
        folder.load()
    }

    /// What a file with this `[greeter]` table gives, when nothing is wrong.
    fn load_table(table: &str) -> GreeterConfig {
        let (config, problems) = load(format!("[greeter]\n{table}\n"));
        assert_eq!(problems, Vec::<String>::new(), "{table}");
        config
    }

    /// `line` (a bad setting) costs only itself: a good setting beside it still
    /// applies, and one line in the log names the bad one.
    fn assert_costs_only_itself(line: &str) {
        let (config, problems) = load(format!(
            "[greeter]\n{line}\nenable-teleportation = true\n{}\n",
            // A neighbour that is not the setting under test.
            if line.starts_with("hide-users") {
                "failure-delay = 7"
            } else {
                "hide-users = [\"gdm\"]"
            }
        ));
        let expected = if line.starts_with("hide-users") {
            GreeterConfig {
                failure_delay: 7,
                ..GreeterConfig::default()
            }
        } else {
            GreeterConfig {
                hide_users: vec!["gdm".to_string()],
                wallpaper_named: line.starts_with("wallpaper"),
                ..GreeterConfig::default()
            }
        };
        assert_eq!(config, expected, "{line}");
        let name = line.split(' ').next().unwrap();
        assert_one_line_with(&problems, &["config.toml", "[greeter]", name]);
    }

    /// There is one problem, it is one line, and it has every one of `parts`.
    fn assert_one_line_with(problems: &[String], parts: &[&str]) {
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].lines().count(), 1, "{problems:?}");
        for part in parts {
            assert!(
                problems[0].contains(part),
                "{part:?} is not in {problems:?}"
            );
        }
    }

    // ---- Good settings ---------------------------------------------------

    /// Every setting, with a value that is not the default. The tables of
    /// other apps in the same file make no difference.
    #[test]
    fn every_setting_is_read_from_the_greeter_table() {
        let (config, problems) = load(
            r#"
            [panel]
            wallpaper = "/not/ours.png"
            show-sessions = "not ours"

            [greeter]
            wallpaper = "/opt/wallpapers/dune.png"
            session-command = "sway-session"
            show-sessions = true
            show-user-list = false
            hide-users = ["gdm", "sddm"]
            failure-delay = 5
            state-dir = "/opt/greeter-state"
            user-wallpaper-dir = "/opt/user-wallpapers"
            "#,
        );

        assert_eq!(problems, Vec::<String>::new());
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
                user_wallpaper_dir: PathBuf::from("/opt/user-wallpapers"),
            }
        );
    }

    #[test]
    fn a_setting_that_is_left_out_has_its_default() {
        assert_eq!(
            load_table("show-sessions = true"),
            GreeterConfig {
                show_sessions: true,
                ..GreeterConfig::default()
            }
        );
        assert_eq!(load_table("hide-users = []"), GreeterConfig::default());
    }

    #[test]
    fn a_file_without_our_table_gives_the_defaults_and_logs_nothing() {
        // The last one is how `greeter.toml` looked: its keys are not ours
        // outside the `[greeter]` table.
        for contents in ["", "[greeter]\n", "[panel]\n", "show-sessions = true\n"] {
            let (config, problems) = load(contents);
            assert_eq!(config, GreeterConfig::default(), "{contents:?}");
            assert_eq!(problems, Vec::<String>::new(), "{contents:?}");
        }
    }

    /// Spelling out the default path still counts as naming it, so that a
    /// missing file there is reported. So does a value that is no good:
    /// whoever wrote the key expected an image.
    #[test]
    fn a_wallpaper_key_counts_as_named() {
        for value in [
            "\"/usr/share/midgard/wallpaper.png\"",
            "3",
            "99999999999999999999",
        ] {
            let (config, _) = load(format!("[greeter]\nwallpaper = {value}\n"));
            assert!(config.wallpaper_named, "{value}");
        }
        assert!(!GreeterConfig::default().wallpaper_named);
    }

    /// An unknown key is far more likely a newer version's setting than a typo
    /// worth a message, whatever its value is.
    #[test]
    fn an_unknown_key_is_ignored() {
        let table =
            "enable-teleportation = true\nreach = 99999999999999999999\nshow-sessions = true";
        assert_eq!(
            load_table(table),
            GreeterConfig {
                show_sessions: true,
                ..GreeterConfig::default()
            }
        );
    }

    // ---- One bad value ---------------------------------------------------

    #[test]
    fn a_value_of_the_wrong_type_costs_only_that_setting() {
        for line in [
            "wallpaper = 3",
            "session-command = [\"niri\"]",
            "show-sessions = \"yes\"",
            "show-user-list = 0",
            "hide-users = \"gdm\"",
            "failure-delay = \"soon\"",
            "failure-delay = 1.5",
            "state-dir = false",
            "user-wallpaper-dir = 7",
        ] {
            assert_costs_only_itself(line);
        }
    }

    /// Right type, but no use: a negative delay must not wrap around, and an
    /// empty command would leave nothing to start after a login (M-3 in
    /// `docs/REVIEW-v0.1.md`).
    #[test]
    fn a_value_that_makes_no_sense_costs_only_that_setting() {
        for line in [
            "failure-delay = -1",
            "session-command = \"\"",
            "session-command = \"   \"",
            "session-command = \"sway 'open\"",
            "session-command = 'sway \"open'",
            "session-command = \"-l sway\"",
            "session-command = \"~/bin/sway\"",
            "session-command = \"$HOME/bin/sway\"",
            "session-command = \"/home/$USER/bin/sway\"",
            "session-command = \"/opt/`uname`/sway\"",
            "session-command = \"/opt/sway-*/sway\"",
            "session-command = \"/opt/sway-?/sway\"",
            "session-command = \"/opt/sway-[0-9]/sway\"",
        ] {
            assert_costs_only_itself(line);
        }
    }

    #[test]
    fn a_session_command_that_cannot_be_parsed_is_reported_with_the_reason() {
        for (command, reason) in [
            ("A=b niri", "has an ="),
            ("sway 'open", "a quote is not closed"),
            ("~/bin/sway", "starts with ~"),
        ] {
            let (config, problems) = load(format!("[greeter]\nsession-command = \"{command}\"\n"));
            assert_eq!(config, GreeterConfig::default());
            assert_one_line_with(&problems, &["session-command", command, reason]);
        }
    }

    /// TOML allows a whole number of any size, but `toml::Value` holds 64 bits.
    /// Such a number must not take the rest of the table with it.
    #[test]
    fn a_number_that_is_too_big_costs_only_that_setting() {
        assert_costs_only_itself("failure-delay = 99999999999999999999");
        assert_costs_only_itself("hide-users = [99999999999999999999]");
    }

    /// The delay is multiplied by up to five, so an unlimited one would keep
    /// a person waiting for ever after a slip in the file.
    #[test]
    fn a_failure_delay_above_the_limit_is_reduced_to_it_with_one_warning() {
        for value in ["61", "3600", "9223372036854775807"] {
            let (config, problems) = load(format!(
                "[greeter]\nfailure-delay = {value}\nshow-sessions = true\n"
            ));
            assert_eq!(
                config,
                GreeterConfig {
                    failure_delay: 60,
                    show_sessions: true,
                    ..GreeterConfig::default()
                },
                "{value}"
            );
            assert_one_line_with(
                &problems,
                &[
                    "config.toml",
                    "[greeter]",
                    "failure-delay",
                    value,
                    "using 60",
                ],
            );
        }
    }

    #[test]
    fn a_failure_delay_at_the_limit_is_taken_as_it_is() {
        assert_eq!(load_table("failure-delay = 60").failure_delay, 60);
    }

    /// The log quotes the bad value, which may be several lines long.
    #[test]
    fn a_bad_value_of_several_lines_is_reported_on_one() {
        assert_costs_only_itself("show-sessions = \"\"\"a\nb\"\"\"");
    }

    /// The other names still apply.
    #[test]
    fn an_entry_of_hide_users_that_is_not_a_name_is_dropped() {
        let config = load_table("hide-users = [\"gdm\", 42, \"sddm\"]");
        assert_eq!(config.hide_users, ["gdm", "sddm"]);
    }

    // ---- A bad file ------------------------------------------------------

    #[test]
    fn a_file_that_is_not_valid_toml_gives_the_defaults_and_one_line() {
        let contents: [&[u8]; 3] = [
            b"[greeter]\nshow-sessions = true\nthis is not [[[ toml",
            b"[greeter]\nshow-sessions = true\nhide-users = [",
            b"[greeter]\nshow-sessions = true\n# \xff",
        ];
        for contents in contents {
            let (config, problems) = load(contents);
            assert_eq!(config, GreeterConfig::default());
            assert_one_line_with(&problems, &["config.toml:3"]);
        }
    }

    #[test]
    fn a_greeter_that_is_not_a_table_gives_the_defaults_and_one_line() {
        for contents in ["greeter = 5\n", "[[greeter]]\nshow-sessions = true\n"] {
            let (config, problems) = load(contents);
            assert_eq!(config, GreeterConfig::default());
            assert_one_line_with(&problems, &["config.toml:1", "[greeter]"]);
        }
    }

    /// The file is there but cannot be read. A folder in its place gives a read
    /// error for every user; a file without read permission would not for root.
    #[test]
    fn a_file_that_cannot_be_read_gives_the_defaults_and_one_line() {
        let folder = Folder::new();
        std::fs::create_dir(folder.0.join("config.toml")).unwrap();
        let (config, problems) = folder.load();
        assert_eq!(config, GreeterConfig::default());
        assert_one_line_with(&problems, &["config.toml", "using the default settings"]);
    }

    // ---- A file from an older version ------------------------------------

    #[test]
    fn an_old_file_is_not_read_and_one_line_says_so() {
        for name in ["greeter.toml", "greeter.kdl"] {
            let folder = Folder::new();
            folder.write("config.toml", "[greeter]\nfailure-delay = 7\n");
            let old = format!("old/{name}");
            folder.write(&old, "show-sessions = true\n");

            let (config, problems) = folder.load();

            assert_eq!(
                config,
                GreeterConfig {
                    failure_delay: 7,
                    ..GreeterConfig::default()
                }
            );
            assert_one_line_with(&problems, &[&old, "no longer read", "old/config.toml"]);
            let kept = std::fs::read_to_string(folder.0.join(&old)).unwrap();
            assert_eq!(kept, "show-sessions = true\n", "{name} must stay as it is");
        }
    }

    /// Both old files together still give one line, about the newer one.
    #[test]
    fn two_old_files_give_one_line() {
        let folder = Folder::new();
        folder.write("config.toml", "");
        folder.write("old/greeter.toml", "");
        folder.write("old/greeter.kdl", "");
        assert_one_line_with(&folder.load().1, &["greeter.toml"]);
    }

    // ---- Which file ------------------------------------------------------

    /// Set for the process that [`load_as_process`] starts.
    const CHILD: &str = "MODGUD_TEST_CONFIG_CHILD";

    /// Load as the greeter does, from the variables of the process, with every
    /// variable that names a folder pointing into `folder`.
    ///
    /// Teaching note: the environment belongs to the whole process, and tests
    /// run as threads of one process, so a test that changed it would disturb
    /// the others. Instead this starts the test program again, for the one test
    /// below, with other variables.
    fn load_as_process(folder: &Folder) -> String {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "config::tests::child_process", "--nocapture"])
            .env(CHILD, "1")
            .env("XDG_CONFIG_DIRS", folder.0.join("etc"))
            .env("XDG_CONFIG_HOME", folder.0.join("user/config"))
            .env("MIDGARD_CONFIG_DIR", folder.0.join("user/midgard"))
            .env("HOME", folder.0.join("user/home"))
            .env("MIDGARD_GREETER_CONFIG", folder.0.join("user/greeter.toml"))
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let loaded = stdout.split("LOADED ").nth(1);
        let loaded = loaded.unwrap_or_else(|| panic!("the child printed no result: {stdout}"));
        loaded.lines().next().unwrap().to_string()
    }

    /// The other half of [`load_as_process`]. Does nothing in a normal run.
    #[test]
    fn child_process() {
        if std::env::var_os(CHILD).is_some() {
            let loaded = load_from(&Config::system(), Path::new("/nonexistent"));
            println!("LOADED {loaded:?}");
        }
    }

    fn printed(config: GreeterConfig) -> String {
        format!("{:?}", (config, Vec::<String>::new()))
    }

    #[test]
    fn a_missing_file_gives_the_defaults_and_logs_nothing() {
        let loaded = load_as_process(&Folder::new());
        assert_eq!(loaded, printed(GreeterConfig::default()));
    }

    #[test]
    fn settings_come_from_the_system_folder_and_never_from_a_user() {
        let folder = Folder::new();
        for path in [
            "user/midgard/config.toml",
            "user/config/midgard/config.toml",
            "user/home/.config/midgard/config.toml",
        ] {
            folder.write(path, "[greeter]\nshow-sessions = true\n");
        }
        // The variable that used to name another file.
        folder.write("user/greeter.toml", "show-sessions = true\n");
        let loaded = load_as_process(&folder);
        assert_eq!(loaded, printed(GreeterConfig::default()));

        folder.write("etc/midgard/config.toml", "[greeter]\nfailure-delay = 7\n");
        let loaded = load_as_process(&folder);
        let expected = GreeterConfig {
            failure_delay: 7,
            ..GreeterConfig::default()
        };
        assert_eq!(loaded, printed(expected));
    }
}
