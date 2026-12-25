//! Session selection: what command `Backend::start_session` runs, and the
//! session-pill row style guide §7 draws below the field ("a session list
//! as ivory pills below the field").
//!
//! Two sources feed one [`List`] (mirroring `modules::users`' "two
//! discovery paths, one pipeline" shape):
//!
//! - **Default** (`show_sessions #false`, the config default) — exactly one
//!   [`Session`], built by [`default_list`] from `session_command`,
//!   whitespace-split. A `session_command` whose path or an argument itself
//!   contains a space cannot be expressed this way — PLAN.md's Stage 7
//!   bullet 1 asks for the split and for this limitation to be documented,
//!   not fixed, in v0.1.
//! - **Discovered** (`show_sessions #true`) — every
//!   `/usr/share/wayland-sessions/*.desktop` file, parsed for `Name`,
//!   `Exec` and `DesktopNames`, sorted by display name. Falls back to
//!   [`default_list`] when the directory is missing, unreadable, or yields
//!   nothing parseable — a misconfigured `show_sessions #true` must not
//!   leave the greeter with no session to start at all.
//!
//! # Read synchronously, not as a `boot()` `Task`
//!
//! [`List::discover`] is called once from
//! [`Reveal::new`](crate::modules::reveal::Reveal::new), not handed to
//! `Task::perform` the way `modules::users::discover` is. Two reasons:
//!
//! 1. The common case (`show_sessions #false`) is a pure string split with
//!    no I/O at all, and even the discovery path only ever reads a handful
//!    of small files under one directory — the same "one small read, not
//!    worth a `Task`" reasoning `state_file.rs`'s own module doc comment
//!    gives for reading `state.toml` synchronously in `boot()`.
//! 2. Doing this asynchronously would reopen a real race that Stage 4/5's
//!    `users`/`Roster` design deliberately tolerates only because tiles
//!    have nothing to submit before the roster arrives: a login submitted
//!    before a `Task` resolved would hand `Reveal::hand_off` an empty list
//!    and abandon a session that greetd was otherwise ready to start.

use std::path::Path;

use crate::config::GreeterConfig;

/// `XDG_CURRENT_DESKTOP`'s value when a session names no `DesktopNames` at
/// all — always true for [`default_list`]'s single entry, and true for any
/// hand-written `.desktop` file that omits the key. PLAN.md's Stage 7
/// bullet 2 names this literal fallback.
const DEFAULT_DESKTOP_NAME: &str = "niri";

/// Where discovered sessions live on a real system. A `const` for the same
/// reason `modules::users::PASSWD_PATH` is one — there is exactly one real
/// answer on a running system; the parts that need to vary for tests
/// ([`discover_dir`]) take a path directly instead.
const WAYLAND_SESSIONS_DIR: &str = "/usr/share/wayland-sessions";

/// One selectable session: what [`crate::backend::Backend::start_session`]
/// is handed, and what one pill in the Stage 7 row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The pill's label — a `.desktop` file's `Name`, or the raw
    /// `session_command` string for [`default_list`]'s single entry (there
    /// is no other human-facing name to show when nothing was discovered).
    pub name: String,
    /// `Backend::start_session`'s `cmd` — whitespace-split. See the module
    /// doc comment's quoting limitation.
    pub exec: Vec<String>,
    /// A `.desktop` file's `DesktopNames` key, already split on `;`. Empty
    /// for [`default_list`]'s entry, which names no `.desktop` file at all.
    pub desktop_names: Vec<String>,
}

impl Session {
    /// `XDG_CURRENT_DESKTOP`'s value for this session (PLAN.md's Stage 7
    /// bullet 2: `"XDG_CURRENT_DESKTOP=<desktop_names or niri>"`). The XDG
    /// desktop-entry spec joins a `DesktopNames` list with `:`, so this
    /// does too, rather than inventing a different separator for the
    /// environment variable.
    pub fn xdg_current_desktop(&self) -> String {
        if self.desktop_names.is_empty() {
            DEFAULT_DESKTOP_NAME.to_string()
        } else {
            self.desktop_names.join(":")
        }
    }
}

/// The whole selectable list — one field on
/// [`crate::modules::reveal::Reveal`], mirroring
/// [`crate::modules::users::Roster`]'s shape.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct List {
    pub sessions: Vec<Session>,
}

impl List {
    /// Built once, synchronously, from `config` — see the module doc
    /// comment's "Read synchronously" section for why this is not a
    /// `boot()` `Task`.
    pub fn discover(config: &GreeterConfig) -> Self {
        if !config.show_sessions {
            return default_list(&config.session_command);
        }
        let discovered = discover_dir(Path::new(WAYLAND_SESSIONS_DIR));
        if discovered.sessions.is_empty() {
            default_list(&config.session_command)
        } else {
            discovered
        }
    }

    /// The index of the session named `name`, if this list has one —
    /// what [`crate::modules::reveal::Reveal::new`] uses to restore
    /// `last-session` from the state file.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.sessions
            .iter()
            .position(|session| session.name == name)
    }
}

/// The `show_sessions #false` default: one entry, whitespace-split from
/// `session_command`. An empty (or all-whitespace) `session_command`
/// produces an empty list — `Reveal::hand_off` reads that as "no session
/// command is configured" rather than trying to start nothing.
fn default_list(session_command: &str) -> List {
    let exec: Vec<String> = session_command
        .split_whitespace()
        .map(str::to_string)
        .collect();
    if exec.is_empty() {
        return List::default();
    }
    List {
        sessions: vec![Session {
            name: session_command.to_string(),
            exec,
            desktop_names: Vec::new(),
        }],
    }
}

/// Every `*.desktop` file directly under `dir`, parsed and sorted by
/// display name — a stable, human-facing pill order, ties broken by
/// filename so the order is still deterministic when two files declare the
/// same `Name`. A missing or unreadable directory, or one with nothing
/// parseable in it, is an empty [`List`] — [`List::discover`] supplies the
/// default-list fallback for that case.
fn discover_dir(dir: &Path) -> List {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return List::default();
    };

    let mut sessions: Vec<(String, Session)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("desktop"))
        .filter_map(|entry| {
            let filename = entry.file_name().to_string_lossy().into_owned();
            let contents = std::fs::read_to_string(entry.path()).ok()?;
            parse_desktop(&contents).map(|session| (filename, session))
        })
        .collect();

    sessions.sort_by(|(file_a, session_a), (file_b, session_b)| {
        session_a
            .name
            .cmp(&session_b.name)
            .then_with(|| file_a.cmp(file_b))
    });

    List {
        sessions: sessions.into_iter().map(|(_, session)| session).collect(),
    }
}

/// Parses one `.desktop` file's `[Desktop Entry]` group for `Name`, `Exec`
/// and `DesktopNames`. `None` when the file has no usable `Name` or
/// `Exec` — both are required for a pill to mean anything: a session with
/// no command cannot be started, and one with no name has nothing to put
/// on the pill.
///
/// Deliberately minimal: no `%f`/`%u` field-code stripping, no `TryExec`
/// check, no locale-suffixed `Name[xx]` — the same "whitespace split,
/// document the limitation" spirit as [`default_list`]'s `Exec` handling.
/// niri's own shipped `.desktop` file (this stage's required reading) needs
/// none of it. Keys are read only from the first `[Desktop Entry]` group —
/// a later `[Desktop Action ...]` group (a right-click menu entry some
/// `.desktop` files carry) has its own `Name`/`Exec` and must not shadow
/// the main entry's.
fn parse_desktop(contents: &str) -> Option<Session> {
    let mut name = None;
    let mut exec = None;
    let mut desktop_names = Vec::new();
    let mut in_desktop_entry = false;

    for line in contents.lines() {
        let line = line.trim();

        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if in_desktop_entry {
                // Any group after [Desktop Entry] is out of scope for this
                // parser — stop before its keys can shadow the main entry's.
                break;
            }
            in_desktop_entry = section == "Desktop Entry";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }

        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Name" => name = Some(value.trim().to_string()),
            "Exec" => {
                let parsed: Vec<String> = value.split_whitespace().map(str::to_string).collect();
                if !parsed.is_empty() {
                    exec = Some(parsed);
                }
            }
            "DesktopNames" => {
                desktop_names = value
                    .trim()
                    .trim_end_matches(';')
                    .split(';')
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            _ => {}
        }
    }

    Some(Session {
        name: name?,
        exec: exec?,
        desktop_names,
    })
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

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "midgard-greeter-test-sessions-{}-{}",
            std::process::id(),
            label
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_desktop(dir: &Path, filename: &str, contents: &str) {
        std::fs::write(dir.join(filename), contents).unwrap();
    }

    // ---- default_list ------------------------------------------------

    #[test]
    fn default_list_wraps_a_single_word_command() {
        let list = default_list("niri-session");
        assert_eq!(
            list.sessions,
            vec![Session {
                name: "niri-session".to_string(),
                exec: vec!["niri-session".to_string()],
                desktop_names: Vec::new(),
            }]
        );
    }

    #[test]
    fn default_list_splits_arguments_by_whitespace() {
        let list = default_list("sway --config /etc/sway/config");
        assert_eq!(
            list.sessions[0].exec,
            vec!["sway", "--config", "/etc/sway/config"]
        );
    }

    #[test]
    fn an_empty_session_command_produces_an_empty_list() {
        assert_eq!(default_list("   "), List::default());
    }

    // ---- xdg_current_desktop ------------------------------------------

    #[test]
    fn xdg_current_desktop_falls_back_to_niri_with_no_desktop_names() {
        let session = Session {
            name: "x".to_string(),
            exec: vec!["x".to_string()],
            desktop_names: Vec::new(),
        };
        assert_eq!(session.xdg_current_desktop(), "niri");
    }

    #[test]
    fn xdg_current_desktop_joins_multiple_names_with_a_colon() {
        let session = Session {
            name: "x".to_string(),
            exec: vec!["x".to_string()],
            desktop_names: vec!["niri".to_string(), "wlroots".to_string()],
        };
        assert_eq!(session.xdg_current_desktop(), "niri:wlroots");
    }

    // ---- parse_desktop --------------------------------------------------

    #[test]
    fn parses_niris_own_shipped_desktop_file() {
        // Verbatim `/usr/share/wayland-sessions/niri.desktop` (this
        // stage's required reading).
        let contents = "[Desktop Entry]\n\
Name=Niri\n\
Comment=A scrollable-tiling Wayland compositor\n\
Exec=niri-session\n\
Type=Application\n\
DesktopNames=niri\n";
        let session = parse_desktop(contents).expect("parses");
        assert_eq!(session.name, "Niri");
        assert_eq!(session.exec, vec!["niri-session"]);
        assert_eq!(session.desktop_names, vec!["niri"]);
    }

    #[test]
    fn a_desktop_file_missing_exec_is_rejected() {
        assert_eq!(parse_desktop("[Desktop Entry]\nName=Nothing\n"), None);
    }

    #[test]
    fn a_desktop_file_missing_name_is_rejected() {
        assert_eq!(parse_desktop("[Desktop Entry]\nExec=foo\n"), None);
    }

    #[test]
    fn desktop_names_with_a_trailing_semicolon_splits_cleanly() {
        let contents = "[Desktop Entry]\nName=X\nExec=x\nDesktopNames=GNOME;GNOME-Classic;\n";
        let session = parse_desktop(contents).expect("parses");
        assert_eq!(session.desktop_names, vec!["GNOME", "GNOME-Classic"]);
    }

    #[test]
    fn a_desktop_action_group_does_not_shadow_the_main_entry() {
        let contents = "[Desktop Entry]\n\
Name=Main\n\
Exec=main-session\n\
[Desktop Action New]\n\
Name=Should not win\n\
Exec=should-not-win\n";
        let session = parse_desktop(contents).expect("parses");
        assert_eq!(session.name, "Main");
        assert_eq!(session.exec, vec!["main-session"]);
    }

    // ---- discover_dir -----------------------------------------------------

    #[test]
    fn discover_dir_sorts_by_display_name() {
        let dir = temp_dir("sort");
        write_desktop(
            &dir,
            "zzz.desktop",
            "[Desktop Entry]\nName=Alpha\nExec=alpha\n",
        );
        write_desktop(
            &dir,
            "aaa.desktop",
            "[Desktop Entry]\nName=Beta\nExec=beta\n",
        );

        let list = discover_dir(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(
            list.sessions
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Alpha", "Beta"]
        );
    }

    #[test]
    fn discover_dir_ignores_non_desktop_files() {
        let dir = temp_dir("ignore-non-desktop");
        write_desktop(&dir, "session.desktop", "[Desktop Entry]\nName=X\nExec=x\n");
        std::fs::write(dir.join("readme.txt"), "not a session").unwrap();

        let list = discover_dir(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(list.sessions.len(), 1);
    }

    #[test]
    fn discover_dir_of_a_missing_directory_is_empty() {
        let dir = std::env::temp_dir().join("midgard-greeter-test-sessions-definitely-missing");
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(discover_dir(&dir), List::default());
    }

    // ---- List::discover / index_of ------------------------------------

    #[test]
    fn discover_uses_the_default_list_when_show_sessions_is_off() {
        let config = GreeterConfig {
            show_sessions: false,
            session_command: "niri-session".to_string(),
            ..GreeterConfig::default()
        };
        let list = List::discover(&config);
        assert_eq!(list.sessions.len(), 1);
        assert_eq!(list.sessions[0].name, "niri-session");
    }

    #[test]
    fn index_of_finds_a_session_by_name() {
        let list = default_list("niri-session");
        assert_eq!(list.index_of("niri-session"), Some(0));
        assert_eq!(list.index_of("nope"), None);
    }
}
