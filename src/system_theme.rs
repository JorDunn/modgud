//! The machine's selected Midgard theme and mode, read once at boot.
//!
//! Two kinds of file decide the look. `midgard/theme.toml` in the system
//! config folders (`$XDG_CONFIG_DIRS`, `/etc/xdg` by default) names a theme
//! and a mode. `midgard/themes/<id>.toml` in the system data folders
//! (`$XDG_DATA_DIRS`) holds a theme that is not built into the library.
//! libmidgard finds and reads both; this file decides which folders it may
//! look in, and what happens when a file is no good.
//!
//! # Only system folders
//!
//! The login screen belongs to the machine, not to one user, so a user's own
//! theme must not reach it. libmidgard looks in the user's folders first, and
//! finds them through [`Env`]. [`system_folders`] hands it an `Env` that has
//! only the two system variables, so it never learns where a user's folders
//! are.
//!
//! # A bad file never stops the greeter
//!
//! Every failure gives a usable theme and one line in the log:
//!
//! - A `theme.toml` that cannot be read or is not valid counts as if it were
//!   not there.
//! - A theme that is missing or broken gives Index, in the mode that
//!   `theme.toml` asks for. That includes a text size that is not a number
//!   above 0 and at most 200 px, which the library refuses because the text
//!   engine would panic or hang on it.
//!
//! No `theme.toml` at all is normal and logs nothing: the look is then the
//! library's own default, Index in light mode.

use midgard::theme::paths::Env;
use midgard::theme::{load_with, Catalog, Selection, SystemAppearance, ThemeError};
use midgard::Theme;

/// The theme the login screen draws with. Never fails; a problem goes to the
/// log as one line. Called once, from `main.rs`'s `Greeter::boot`.
pub fn load() -> Theme {
    let (theme, problem) = load_from(&Env::from_process());
    if let Some(problem) = problem {
        eprintln!("modgud: {problem}");
    }
    theme
}

/// [`load`] for any set of variables. The second value is the line for the
/// log, returned rather than printed so that a test can read it.
///
/// At most one of the two steps can fail: a selection that cannot be read
/// becomes the default one, which names the built-in Index.
fn load_from(process: &Env) -> (Theme, Option<String>) {
    let folders = system_folders(process);
    let (selection, unreadable) = match Selection::read(&folders) {
        Ok(selection) => (selection, None),
        Err(err) => (
            Selection::default(),
            Some(format!(
                "{} cannot be used ({}) — using the default theme",
                selection_file(&folders),
                one_line(&err)
            )),
        ),
    };

    // `SystemAppearance` is what the desktop portal says about light and dark.
    // There is no portal at the login screen, so `mode = "auto"` means the
    // theme's own default mode.
    let loaded = load_with(
        &Catalog::discover_in(&folders),
        &selection,
        &SystemAppearance::default(),
    );
    // `loaded.warnings` is left out on purpose: it lists contrast advice and
    // unknown keys, none of which changes what the user can do here, and the
    // built-in Classic alone gives several.
    let refused = loaded.error.map(|err| {
        format!(
            "the theme \"{}\" cannot be used ({}) — using Index",
            selection.theme,
            one_line(&err)
        )
    });
    (loaded.theme, unreadable.or(refused))
}

/// Only the variables that name system folders. Everything else is left
/// empty, also a variable that a later libmidgard may add.
fn system_folders(process: &Env) -> Env {
    Env {
        xdg_config_dirs: process.xdg_config_dirs.clone(),
        xdg_data_dirs: process.xdg_data_dirs.clone(),
        ..Env::default()
    }
}

/// The name of the file that [`Selection::read`] reads, for the log.
fn selection_file(folders: &Env) -> String {
    folders
        .selection_files()
        .into_iter()
        .find(|path| path.is_file())
        .map_or_else(
            || "theme.toml".to_string(),
            |path| path.display().to_string(),
        )
}

/// An error message on one line. A TOML error is several lines long and
/// quotes the file, in lines that start with a line number and a `|`. Those
/// make no sense on one line, so they are dropped; the position stays.
fn one_line(err: &ThemeError) -> String {
    let is_quote = |line: &str| {
        line.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ')
            .starts_with('|')
    };
    err.to_string()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !is_quote(line))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    // Test code, not a runtime path; see `main.rs`'s test module.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use midgard::theme::{Mode, TypeRole};
    use std::path::{Path, PathBuf};

    /// A temporary folder that holds a whole made-up machine: `etc` and
    /// `share` are its system folders, `user` is somebody's home.
    struct Machine(PathBuf);

    impl Machine {
        fn new(label: &str) -> Machine {
            let name = format!("modgud-test-theme-{}-{label}", std::process::id());
            let root = std::env::temp_dir().join(name);
            std::fs::remove_dir_all(&root).ok();
            std::fs::create_dir_all(&root).unwrap();
            Machine(root)
        }

        fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        /// The system's `theme.toml`.
        fn select(&self, contents: &str) {
            self.write("etc/midgard/theme.toml", contents);
        }

        /// A system theme that is Index plus `extra`, selected in dark mode.
        fn select_index_with(&self, extra: &str) {
            self.write("share/midgard/themes/mine.toml", child("mine", extra));
            self.select("theme = \"mine\"\nmode = \"dark\"\n");
        }

        /// Every variable is set, the user's ones too.
        fn env(&self) -> Env {
            let dir = |path: &str| Some(self.0.join(path).into_os_string());
            Env {
                midgard_config_dir: dir("user/midgard"),
                xdg_config_home: dir("user/config"),
                xdg_config_dirs: dir("etc"),
                xdg_data_home: dir("user/data"),
                xdg_data_dirs: dir("share"),
                home: dir("user/home"),
            }
        }

        fn load(&self) -> (Theme, Option<String>) {
            load_from(&self.env())
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn child(id: &str, extra: &str) -> String {
        format!("schema = 2\nid = \"{id}\"\nextends = \"index\"\nname = \"Mine\"\n{extra}")
    }

    fn assert_look(theme: &Theme, id: &str, mode: Mode) {
        assert_eq!((theme.id.as_str(), theme.mode), (id, mode));
    }

    /// The problem is there, and it is one line that names `part`.
    fn assert_one_line_with(problem: Option<String>, part: &str) {
        let problem = problem.expect("a problem should be reported");
        assert_eq!(problem.lines().count(), 1, "{problem:?}");
        assert!(problem.contains(part), "{part:?} is not in {problem:?}");
    }

    // ---- The selection ---------------------------------------------------

    #[test]
    fn no_theme_toml_gives_index_light_and_logs_nothing() {
        let (theme, problem) = Machine::new("missing").load();
        assert_look(&theme, "index", Mode::Light);
        assert_eq!(problem, None);
    }

    #[test]
    fn each_built_in_theme_and_mode_can_be_selected() {
        let machine = Machine::new("built-in");
        for id in ["index", "classic"] {
            for (name, mode) in [("light", Mode::Light), ("dark", Mode::Dark)] {
                machine.select(&format!("theme = \"{id}\"\nmode = \"{name}\"\n"));
                let (theme, problem) = machine.load();
                assert_look(&theme, id, mode);
                assert_eq!(problem, None);
            }
        }
    }

    #[test]
    fn a_theme_from_the_system_data_folder_can_be_selected() {
        let machine = Machine::new("system-theme");
        machine.select_index_with("");
        let (theme, problem) = machine.load();
        assert_look(&theme, "mine", Mode::Dark);
        assert_eq!(problem, None);
    }

    #[test]
    fn a_users_own_files_have_no_effect() {
        let machine = Machine::new("user-files");
        // Every place where libmidgard looks for a user's files.
        for folder in [
            "user/midgard",
            "user/config/midgard",
            "user/home/.config/midgard",
        ] {
            machine.write(&format!("{folder}/theme.toml"), "theme = \"theirs\"\n");
            machine.write(&format!("{folder}/themes/theirs.toml"), child("theirs", ""));
        }
        for folder in ["user/data", "user/home/.local/share"] {
            let path = format!("{folder}/midgard/themes/theirs.toml");
            machine.write(&path, child("theirs", ""));
        }

        let (theme, problem) = machine.load();
        assert_look(&theme, "index", Mode::Light);
        assert_eq!(problem, None);

        // The machine asks for a theme that only the user has.
        machine.select("theme = \"theirs\"\n");
        let (theme, problem) = machine.load();
        assert_look(&theme, "index", Mode::Light);
        assert_one_line_with(problem, "theirs");
    }

    #[test]
    fn an_unusable_theme_toml_gives_the_default_look_and_one_line() {
        let machine = Machine::new("bad-selection");
        for contents in [
            "theme = [",
            "theme = \"classic\"\nmode = \"blue\"\n",
            "theme = \"../classic\"\n",
            "schema = 99\n",
        ] {
            machine.select(contents);
            let (theme, problem) = machine.load();
            assert_look(&theme, "index", Mode::Light);
            assert_one_line_with(problem, "etc/midgard/theme.toml");
        }
    }

    #[test]
    fn a_theme_toml_that_is_not_text_gives_the_default_look_and_one_line() {
        let machine = Machine::new("not-text");
        machine.write("etc/midgard/theme.toml", [0xff, 0xfe, 0x00]);
        let (theme, problem) = machine.load();
        assert_look(&theme, "index", Mode::Light);
        assert_one_line_with(problem, "etc/midgard/theme.toml");
    }

    // ---- The theme it names ----------------------------------------------

    #[test]
    fn an_unknown_theme_gives_index_in_the_selected_mode_and_one_line() {
        let machine = Machine::new("unknown");
        machine.select("theme = \"gone\"\nmode = \"dark\"\n");
        let (theme, problem) = machine.load();
        assert_look(&theme, "index", Mode::Dark);
        assert_one_line_with(problem, "gone");
    }

    #[test]
    fn a_broken_theme_file_gives_index_in_the_selected_mode_and_one_line() {
        let machine = Machine::new("broken");
        for extra in [
            "[type.body\n",
            "[type.body]\nsize = \"big\"\n",
            "[modes.dark]\nshell = \"nowhere\"\n",
        ] {
            machine.select_index_with(extra);
            let (theme, problem) = machine.load();
            assert_look(&theme, "index", Mode::Dark);
            assert_one_line_with(problem, "mine");
        }
    }

    #[test]
    fn an_unusable_text_size_gives_index_and_one_line() {
        let machine = Machine::new("size");
        for size in ["0", "-4", "nan", "inf", "-inf", "201", "1e30"] {
            for role in TypeRole::ALL {
                let key = role.key();
                machine.select_index_with(&format!("[type.{key}]\nsize = {size}\n"));
                let (theme, problem) = machine.load();
                assert_look(&theme, "index", Mode::Dark);
                assert_one_line_with(problem, &format!("type.{key}.size"));
            }
        }
    }

    #[test]
    fn an_unusable_line_height_gives_index_and_one_line() {
        let machine = Machine::new("line-height");
        for height in ["0", "-1", "nan", "inf"] {
            machine.select_index_with(&format!("[type.metrics]\nline_height = {height}\n"));
            let (theme, problem) = machine.load();
            assert_look(&theme, "index", Mode::Dark);
            assert_one_line_with(problem, "type.metrics.line_height");
        }
    }

    // ---- The folders -----------------------------------------------------

    #[test]
    fn the_folders_without_any_variable_are_the_standard_system_ones() {
        let env = system_folders(&Env::default());
        assert_eq!(
            env.selection_files(),
            [Path::new("/etc/xdg/midgard/theme.toml")]
        );
        assert_eq!(
            env.theme_dirs(),
            [
                Path::new("/usr/local/share/midgard/themes"),
                Path::new("/usr/share/midgard/themes"),
            ]
        );
    }
}
