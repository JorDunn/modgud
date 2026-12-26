//! Session selection: what command `Backend::start_session` runs, and the
//! session-pill row for style guide §7's "Session choices only when
//! configured and more than one session is installed".
//!
//! Two sources feed one [`List`] (mirroring `modules::users`' "two
//! discovery paths, one pipeline" shape):
//!
//! - **Default** (`show_sessions #false`, the config default) — exactly one
//!   [`Session`], built by [`default_list`] from `session_command`, split by
//!   [`parse_command`].
//! - **Discovered** (`show_sessions #true`) — every
//!   `/usr/share/wayland-sessions/*.desktop` file, parsed for `Name`,
//!   `Exec` and `DesktopNames`, sorted by display name. Falls back to
//!   [`default_list`] when the directory is missing, unreadable, or yields
//!   nothing parseable — a misconfigured `show_sessions #true` must not
//!   leave the greeter with no session to start at all.
//!
//! # From a command line to what greetd runs
//!
//! 1. A desktop file's `Exec` value has the escapes of every string value
//!    undone first ([`unescape_value`]). `session_command` skips this step:
//!    TOML has already undone its own escapes.
//! 2. [`parse_command`] splits the line into arguments and takes the quotes
//!    off.
//! 3. `Exec` only: field codes are removed ([`strip_field_codes`]).
//! 4. [`Session::start_command`] quotes the arguments again, because greetd
//!    hands them to a shell.
//!
//! The rules are those of version 1.5 of the Desktop Entry Specification
//! ("The Exec key" and "Possible value types"):
//! <https://specifications.freedesktop.org/desktop-entry/1.5/exec-variables.html>
//!
//! # Read synchronously, not as a `boot()` `Task`
//!
//! [`List::discover`] is called once from
//! [`Reveal::new`](crate::modules::reveal::Reveal::new), not handed to
//! `Task::perform` the way `modules::users::discover` is. Two reasons:
//!
//! 1. The common case (`show_sessions #false`) is a pure string parse with
//!    no I/O at all, and even the discovery path only ever reads a handful
//!    of small files under one directory — the same "one small read, not
//!    worth a `Task`" reasoning `state_file.rs`'s own module doc comment
//!    gives for reading `state.toml` synchronously in `boot()`.
//! 2. Doing this asynchronously would reopen a real race that the
//!    `users`/`Roster` design deliberately tolerates only because tiles have
//!    nothing to submit before the roster arrives: a login submitted before a
//!    `Task` resolved would hand `Reveal::hand_off` an empty list and abandon
//!    a session that greetd was otherwise ready to start.

use std::path::Path;

use crate::config::GreeterConfig;

/// `XDG_CURRENT_DESKTOP`'s value when a session names no `DesktopNames` at all
/// — always true for [`default_list`]'s single entry, and true for any
/// hand-written `.desktop` file that omits the key. Modgud targets niri, so
/// that is the literal fallback.
const DEFAULT_DESKTOP_NAME: &str = "niri";

/// Where discovered sessions live on a real system. A `const` for the same
/// reason `modules::users::PASSWD_PATH` is one — there is exactly one real
/// answer on a running system; the parts that need to vary for tests
/// ([`discover_dir`]) take a path directly instead.
const WAYLAND_SESSIONS_DIR: &str = "/usr/share/wayland-sessions";

/// One selectable session: what [`crate::backend::Backend::start_session`] is
/// handed, and what one pill in the session row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The pill's label — a `.desktop` file's `Name`, or the raw
    /// `session_command` string for [`default_list`]'s single entry (there
    /// is no other human-facing name to show when nothing was discovered).
    pub name: String,
    /// The program and its arguments, unquoted: what the session is meant to
    /// receive. Send [`Session::start_command`], not this, to greetd.
    pub exec: Vec<String>,
    /// A `.desktop` file's `DesktopNames` key, already split on `;`. Empty
    /// for [`default_list`]'s entry, which names no `.desktop` file at all.
    pub desktop_names: Vec<String>,
}

impl Session {
    /// `Backend::start_session`'s `cmd`: [`Session::exec`] quoted for a shell.
    ///
    /// Teaching note: greetd takes a list, but does not run it as one. Its
    /// session worker joins the list with spaces and runs
    /// `/bin/sh -c "... exec <joined>"` (greetd 0.10.3,
    /// `greetd/src/session/worker.rs`). Without quotes of our own, `a b` would
    /// arrive as two arguments and `;` would end the command.
    pub fn start_command(&self) -> Vec<String> {
        self.exec.iter().map(|arg| shell_quote(arg)).collect()
    }

    /// `XDG_CURRENT_DESKTOP`'s value for this session (its desktop names, or
    /// `niri`). The XDG desktop-entry spec joins a `DesktopNames` list with
    /// `:`, so this does too, rather than inventing a different separator for
    /// the environment variable.
    pub fn xdg_current_desktop(&self) -> String {
        if self.desktop_names.is_empty() {
            DEFAULT_DESKTOP_NAME.to_string()
        } else {
            self.desktop_names.join(":")
        }
    }
}

/// Why a command line cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    UnclosedQuote,
    /// `%` and the character after it, `None` when `%` ends the argument.
    UnknownFieldCode(Option<char>),
    /// Nothing is left to run, or the program's name is empty.
    NoProgram,
    EqualsInProgram,
    /// `-` or `~`: greetd's `exec` would take `-` as an option of its own,
    /// and `~` stays as written, so no such program is found.
    ProgramStartsWith(char),
    /// `$` or a backtick anywhere in the program, or an unquoted `*`, `?` or
    /// `[`: greetd's shell used to expand it, and now gets it as written.
    ProgramHas(char),
    /// A command cannot be handed to the system with this character in it.
    NulCharacter,
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommandError::UnclosedQuote => f.write_str("a quote is not closed"),
            CommandError::UnknownFieldCode(Some(code)) => {
                write!(f, "%{} is not a field code", code.escape_debug())
            }
            CommandError::UnknownFieldCode(None) => f.write_str("a % stands alone"),
            CommandError::NoProgram => f.write_str("it names no program"),
            CommandError::EqualsInProgram => f.write_str(
                "the program's name has an =; to set a variable, use \
                 env NAME=value program, or sh -c \"...\"",
            ),
            CommandError::NulCharacter => f.write_str("it has a NUL character"),
            CommandError::ProgramHas(found @ ('*' | '?' | '[')) => write!(
                f,
                "the program's path has {found}, which is not expanded; write the path \
                 out (in quotes if the {found} is part of it), or use sh -c \"...\""
            ),
            CommandError::ProgramHas(found) => write!(
                f,
                "the program's path has {found}, which is not expanded; write the path \
                 out, or use sh -c \"...\""
            ),
            CommandError::ProgramStartsWith('-') => f.write_str(
                "the program's name starts with -, which the shell would read as an \
                 option; name the program first, or use sh -c \"...\"",
            ),
            CommandError::ProgramStartsWith(first) => write!(
                f,
                "the program's name starts with {first}, which is not expanded; give \
                 the full path, or use sh -c \"...\""
            ),
        }
    }
}

/// One argument, as [`split_arguments`] read it.
struct Word {
    /// The argument with its quotes taken off.
    text: String,
    /// The first `*`, `?` or `[` that stood outside quotes, which a shell
    /// would have read as a file name pattern. Only the program's is used.
    pattern: Option<char>,
}

/// Splits a command line into the program and its arguments, and takes the
/// quotes off.
///
/// Spaces, tabs and line breaks separate arguments. Outside quotes a backslash
/// makes the next character an ordinary one, so `my\ file` is one argument.
/// Inside double quotes a backslash before `"`, `` ` ``, `$` or `\` gives that
/// character, and before anything else it is kept.
///
/// The specification only allows double quotes around a whole argument. This
/// also reads single quotes (everything up to the next one is literal) and
/// quotes around part of an argument, because greetd's shell always has, and
/// commands that rely on it work today. Nothing is expanded: `$HOME`, `~`,
/// `*`, `|` and the like are ordinary characters.
pub fn parse_command(command: &str) -> Result<Vec<String>, CommandError> {
    checked(split_arguments(command)?)
}

/// [`parse_command`] without the checks on the program, which `Exec` can only
/// make after its field codes are gone.
fn split_arguments(command: &str) -> Result<Vec<Word>, CommandError> {
    if command.contains('\0') {
        return Err(CommandError::NulCharacter);
    }

    let mut args = Vec::new();
    // `None` between arguments. This is what tells `""`, an empty argument,
    // apart from no argument at all.
    let mut current: Option<Word> = None;
    let mut chars = command.chars().peekable();

    while let Some(c) = chars.next() {
        if c.is_ascii_whitespace() {
            args.extend(current.take());
            continue;
        }
        let word = current.get_or_insert_with(|| Word {
            text: String::new(),
            pattern: None,
        });
        let arg = &mut word.text;
        match c {
            '\'' => loop {
                match chars.next().ok_or(CommandError::UnclosedQuote)? {
                    '\'' => break,
                    other => arg.push(other),
                }
            },
            '"' => loop {
                match chars.next().ok_or(CommandError::UnclosedQuote)? {
                    '"' => break,
                    '\\' => {
                        let escaped = chars.next_if(|next| matches!(next, '"' | '`' | '$' | '\\'));
                        arg.push(escaped.unwrap_or('\\'));
                    }
                    other => arg.push(other),
                }
            },
            // At the very end there is no next character, and it stays.
            '\\' => arg.push(chars.next().unwrap_or('\\')),
            other => {
                if matches!(other, '*' | '?' | '[') {
                    word.pattern.get_or_insert(other);
                }
                arg.push(other);
            }
        }
    }
    args.extend(current);
    Ok(args)
}

/// The arguments, unless the program could only fail after the password, when
/// it is too late to fall back to another command. Only the program is looked
/// at: an argument with `$` or `*` in it reaches the program as written.
fn checked(words: Vec<Word>) -> Result<Vec<String>, CommandError> {
    let program = words.first().ok_or(CommandError::NoProgram)?;
    match program.text.chars().next() {
        None => return Err(CommandError::NoProgram),
        Some(first @ ('-' | '~')) => return Err(CommandError::ProgramStartsWith(first)),
        Some(_) => {}
    }
    // Quoted or not: the shell expanded these inside double quotes too.
    if let Some(found) = program.text.chars().find(|c| matches!(c, '$' | '`')) {
        return Err(CommandError::ProgramHas(found));
    }
    if let Some(found) = program.pattern {
        return Err(CommandError::ProgramHas(found));
    }
    if program.text.contains('=') {
        return Err(CommandError::EqualsInProgram);
    }
    Ok(words.into_iter().map(|word| word.text).collect())
}

/// An `Exec` value, as it stands in the file, to the program and arguments.
fn parse_exec(value: &str) -> Result<Vec<String>, CommandError> {
    checked(strip_field_codes(split_arguments(&unescape_value(value))?)?)
}

/// Undoes the escapes that every string value of a desktop file has: `\s`,
/// `\n`, `\t`, `\r` and `\\`. Any other backslash is kept, with what follows
/// it, for the quoting rule to read: files with `\"` where `\\"` is meant are
/// common.
fn unescape_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();

    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => out.extend(['\\', other]),
            None => out.push('\\'),
        }
    }
    out
}

/// Turns `%%` into `%` and removes every field code. A greeter opens no files,
/// so there is nothing to put in their place. An argument that was nothing but
/// codes goes away altogether.
///
/// This runs after the quotes are gone, as the specification says to, so it
/// treats a code that was inside quotes like any other.
fn strip_field_codes(words: Vec<Word>) -> Result<Vec<Word>, CommandError> {
    let mut out = Vec::with_capacity(words.len());

    for Word { text, pattern } in words {
        let mut kept = String::with_capacity(text.len());
        let mut removed = false;
        let mut chars = text.chars();

        while let Some(c) = chars.next() {
            if c != '%' {
                kept.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => kept.push('%'),
                // `d D n N v m` are the deprecated ones.
                Some(
                    'f' | 'F' | 'u' | 'U' | 'i' | 'c' | 'k' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm',
                ) => removed = true,
                other => return Err(CommandError::UnknownFieldCode(other)),
            }
        }

        if !(removed && kept.is_empty()) {
            out.push(Word {
                text: kept,
                pattern,
            });
        }
    }
    Ok(out)
}

/// `arg` as one word of a POSIX shell command. A word that needs no quotes is
/// left alone, so that the usual command goes to greetd as it is written.
fn shell_quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./=:,+@%".contains(c));
    if plain {
        arg.to_string()
    } else {
        // Nothing is special between single quotes, and nothing escapes one
        // there: close, add `\'`, open again.
        format!("'{}'", arg.replace('\'', "'\\''"))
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

/// The `show_sessions #false` default: one entry, from `session_command`.
///
/// A `session_command` that [`parse_command`] refuses gives an empty list,
/// which `Reveal::hand_off` reads as "no session command is configured".
/// `config.rs` has already replaced such a command with the default, and
/// logged it, so this is not expected to happen and logs nothing.
fn default_list(session_command: &str) -> List {
    let Ok(exec) = parse_command(session_command) else {
        return List::default();
    };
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
            match parse_desktop(&contents) {
                Ok(session) => session.map(|session| (filename, session)),
                Err(err) => {
                    let path = entry.path();
                    eprintln!(
                        "modgud: {}: Exec cannot be used ({err}) — skipping this session",
                        path.display()
                    );
                    None
                }
            }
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
/// and `DesktopNames`. `Ok(None)` when the file has no `Name` or no `Exec` —
/// both are required for a pill to mean anything: a session with no command
/// cannot be started, and one with no name has nothing to put on the pill.
/// `Err` when there are both but the `Exec` cannot be parsed, which the caller
/// reports.
///
/// Deliberately minimal: no `TryExec` check and no locale-suffixed `Name[xx]`.
/// Keys are read only from the first
/// `[Desktop Entry]` group — a later `[Desktop Action ...]` group (a
/// right-click menu entry some `.desktop` files carry) has its own
/// `Name`/`Exec` and must not shadow the main entry's.
fn parse_desktop(contents: &str) -> Result<Option<Session>, CommandError> {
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
            "Exec" => exec = Some(value.trim()),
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

    let (Some(name), Some(exec)) = (name, exec) else {
        return Ok(None);
    };
    Ok(Some(Session {
        name,
        exec: parse_exec(exec)?,
        desktop_names,
    }))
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

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "modgud-test-sessions-{}-{}",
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

    // ---- parse_exec -------------------------------------------------------

    /// `line` is the value exactly as it stands in the file.
    fn assert_exec(line: &str, expected: &[&str]) {
        let parsed = parse_exec(line);
        let expected: Vec<String> = expected.iter().map(ToString::to_string).collect();
        assert_eq!(parsed, Ok(expected), "{line}");
    }

    #[test]
    fn a_quoted_argument_stays_whole() {
        assert_exec(
            r#"sway --config "/etc/my sway/config""#,
            &["sway", "--config", "/etc/my sway/config"],
        );
        assert_exec(r#""/opt/My Desktop/start""#, &["/opt/My Desktop/start"]);
        assert_exec(r#"run "" end"#, &["run", "", "end"]);
        assert_exec("run   a    b", &["run", "a", "b"]);
    }

    /// Not allowed by the specification, but greetd's shell has always read
    /// them, so they keep working.
    #[test]
    fn single_quotes_and_partly_quoted_arguments_are_read() {
        assert_exec(r#"sh -c 'exec "$HOME"'"#, &["sh", "-c", r#"exec "$HOME""#]);
        assert_exec(r#"run --dir="a b"/c"#, &["run", "--dir=a b/c"]);
    }

    /// The specification's two layers: the escapes of every string value
    /// first, then the quoting rule.
    #[test]
    fn escapes_are_undone_in_two_layers() {
        // Four backslashes in the file are one in the argument.
        assert_exec(r#"run "a\\\\b""#, &["run", r"a\b"]);
        assert_exec(r#"run "\\$HOME \\` \\"x\\"""#, &["run", r#"$HOME ` "x""#]);
        // Before any other character a backslash inside quotes is kept.
        assert_exec(r#"run "a\\qb""#, &["run", r"a\qb"]);
        // `\s`, `\t`, `\n` and `\r` become the characters, which separate
        // arguments outside quotes and belong to the argument inside them.
        assert_exec(r"run\sa\tb\nc\rd", &["run", "a", "b", "c", "d"]);
        assert_exec(r#"run "a\sb\tc\nd\re""#, &["run", "a b\tc\nd\re"]);
        // Not a general escape, so both characters reach the quoting rule.
        assert_exec(r#"run "say \"hi\"""#, &["run", r#"say "hi""#]);
        assert_exec(r"run a\qb c\", &["run", "aqb", r"c\"]);
    }

    #[test]
    fn known_field_codes_are_removed() {
        assert_exec(
            "run %f %F %u %U %i %c %k %d %D %n %N %v %m end",
            &["run", "end"],
        );
        assert_exec("run --open=%u x%Uy", &["run", "--open=", "xy"]);
        // The specification leaves a code inside quotes undefined.
        assert_exec(r#"run "%U" "open %f now""#, &["run", "open  now"]);
    }

    #[test]
    fn a_doubled_percent_sign_is_one_percent_sign() {
        assert_exec(r#"run 100%% "%%U" %%%U"#, &["run", "100%", "%U", "%"]);
    }

    #[test]
    fn a_command_that_cannot_be_parsed_is_an_error() {
        use CommandError::*;
        for (line, error) in [
            (r#"run "open"#, UnclosedQuote),
            ("run 'open", UnclosedQuote),
            (r#"run "a\\""#, UnclosedQuote),
            ("run %x", UnknownFieldCode(Some('x'))),
            (r#"run "+%H""#, UnknownFieldCode(Some('H'))),
            ("run 50%", UnknownFieldCode(None)),
            ("", NoProgram),
            ("%U", NoProgram),
            (r#""" a"#, NoProgram),
            ("A=b run", EqualsInProgram),
            ("run \0", NulCharacter),
        ] {
            assert_eq!(parse_exec(line), Err(error), "{line:?}");
        }
    }

    /// As greetd's shell read it before there was a parser here: the next
    /// character is an ordinary one, so an escaped space does not split.
    #[test]
    fn a_backslash_outside_quotes_escapes_the_next_character() {
        let line = r#"niri -c /etc/my\ niri.kdl \"a\' b\\c"#;
        let args = ["niri", "-c", "/etc/my niri.kdl", "\"a'", r"b\c"];
        assert_eq!(default_list(line).sessions[0].exec, args);
        assert_exec(r"niri -c /etc/my\ niri.kdl", &args[..3]);
        // Four in the file are two after the string escapes, and one here.
        assert_exec(r"run b\\\\c", &["run", r"b\c"]);
    }

    /// Each of these would fail only after the password: `exec` reads `-x` as
    /// an option of its own, and `~` and `$` are no longer expanded.
    #[test]
    fn a_program_that_the_shell_cannot_start_is_an_error() {
        for (line, first) in [
            ("-l niri-session", '-'),
            ("~/bin/session", '~'),
            ("'~/bin/session'", '~'),
        ] {
            let error = Err(CommandError::ProgramStartsWith(first));
            assert_eq!(parse_command(line), error, "session-command {line}");
            assert_eq!(parse_exec(line), error, "Exec {line}");
            assert_eq!(default_list(line), List::default(), "{line}");

            let contents = format!("[Desktop Entry]\nName=X\nExec={line}\n");
            assert_eq!(
                parse_desktop(&contents),
                Err(CommandError::ProgramStartsWith(first))
            );
        }
        // Only the program: an argument may start with any of them.
        assert_exec("run -l ~ $HOME", &["run", "-l", "~", "$HOME"]);
    }

    /// greetd's shell expanded these anywhere in the program's path, so such a
    /// command worked, and quoted as it now is it would fail after the
    /// password.
    #[test]
    fn a_program_path_that_relied_on_the_shell_is_an_error() {
        for (line, found) in [
            ("$HOME/bin/session", '$'),
            ("/home/$USER/bin/session", '$'),
            (r#""/home/$USER/bin/session""#, '$'),
            (r#""$SESSION""#, '$'),
            ("/opt/`uname`/session", '`'),
            (r#""/opt/`uname`/session""#, '`'),
            ("/opt/app-*/session", '*'),
            ("/opt/app-?/session", '?'),
            ("/opt/app-[0-9]/session", '['),
            (r#""/opt/my apps"/*/session"#, '*'),
        ] {
            let error = Err(CommandError::ProgramHas(found));
            assert_eq!(parse_command(line), error, "session-command {line}");
            assert_eq!(parse_exec(line), error, "Exec {line}");

            let dir = temp_dir("expansion");
            let contents = format!("[Desktop Entry]\nName=X\nExec={line}\n");
            assert_eq!(
                parse_desktop(&contents),
                Err(CommandError::ProgramHas(found))
            );
            write_desktop(&dir, "x.desktop", &contents);
            let list = discover_dir(&dir);
            std::fs::remove_dir_all(&dir).ok();
            assert_eq!(list, List::default(), "{line}");
        }
    }

    /// A quoted or escaped `*`, `?` or `[` was never a pattern to the shell,
    /// so it worked before and still does. Arguments are not looked at.
    #[test]
    fn a_quoted_pattern_character_and_any_argument_are_left_alone() {
        for line in [
            r#""/opt/App [beta]/start""#,
            "'/opt/why?/start'",
            r#"/opt/a"*"b/start"#,
        ] {
            assert!(parse_command(line).is_ok(), "{line}");
            assert!(parse_exec(line).is_ok(), "{line}");
        }
        assert_eq!(
            parse_command(r"/opt/a\*/start"),
            Ok(vec!["/opt/a*/start".to_string()])
        );
        assert_exec(
            "run $X `y` *.z a? [b] /home/$USER",
            &["run", "$X", "`y`", "*.z", "a?", "[b]", "/home/$USER"],
        );
    }

    /// The log line is all the help there is, so it says what to do.
    #[test]
    fn the_reason_names_a_way_to_fix_the_program() {
        for error in [
            CommandError::ProgramStartsWith('-'),
            CommandError::ProgramStartsWith('~'),
            CommandError::ProgramHas('$'),
            CommandError::ProgramHas('`'),
            CommandError::ProgramHas('*'),
            CommandError::ProgramHas('?'),
            CommandError::ProgramHas('['),
            CommandError::EqualsInProgram,
        ] {
            assert!(error.to_string().contains("sh -c"), "{error}");
        }
    }

    /// `session-command` is not a desktop file: TOML has undone its escapes
    /// and it has no field codes.
    #[test]
    fn a_session_command_takes_quotes_and_keeps_percent_signs() {
        assert_eq!(
            default_list(r#"run "a b" %U 100%% "x\sy""#).sessions[0].exec,
            vec!["run", "a b", "%U", "100%%", r"x\sy"]
        );
    }

    #[test]
    fn a_session_command_that_cannot_be_parsed_gives_an_empty_list() {
        assert_eq!(default_list(r#"run "open"#), List::default());
    }

    // ---- start_command ----------------------------------------------------

    fn session_running(exec: &[&str]) -> Session {
        Session {
            name: "x".to_string(),
            exec: exec.iter().map(ToString::to_string).collect(),
            desktop_names: Vec::new(),
        }
    }

    #[test]
    fn start_command_leaves_plain_words_as_they_are() {
        let exec = ["/usr/bin/niri-session", "--a=b,c:d+e@f%g_h.i"];
        assert_eq!(session_running(&exec).start_command(), exec);
    }

    /// greetd joins the command with spaces and gives it to `sh -c`. This
    /// does the same and lets `printf` say which arguments arrived.
    #[test]
    fn start_command_survives_the_shell_greetd_runs_it_with() {
        let args = [
            "a b",
            "",
            "it's",
            "$HOME",
            "`id`",
            "\"q\"",
            r"back\slash",
            "; exit 3",
            "*",
            "~",
            "#no",
            "two\nlines",
            "é",
        ];
        let mut exec = vec!["printf", "%s\\0"];
        exec.extend(args);
        let line = format!("exec {}", session_running(&exec).start_command().join(" "));

        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&line)
            .output()
            .expect("sh runs");

        assert!(output.status.success(), "{line}");
        let expected: String = args.iter().map(|arg| format!("{arg}\0")).collect();
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{line}");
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
        // Verbatim `/usr/share/wayland-sessions/niri.desktop`.
        let contents = "[Desktop Entry]\n\
Name=Niri\n\
Comment=A scrollable-tiling Wayland compositor\n\
Exec=niri-session\n\
Type=Application\n\
DesktopNames=niri\n";
        let session = parse_desktop(contents).unwrap().expect("parses");
        assert_eq!(session.name, "Niri");
        assert_eq!(session.exec, vec!["niri-session"]);
        assert_eq!(session.desktop_names, vec!["niri"]);
    }

    #[test]
    fn a_desktop_file_missing_exec_is_rejected() {
        assert_eq!(parse_desktop("[Desktop Entry]\nName=Nothing\n"), Ok(None));
    }

    #[test]
    fn a_desktop_file_missing_name_is_rejected() {
        assert_eq!(parse_desktop("[Desktop Entry]\nExec=foo\n"), Ok(None));
    }

    #[test]
    fn desktop_names_with_a_trailing_semicolon_splits_cleanly() {
        let contents = "[Desktop Entry]\nName=X\nExec=x\nDesktopNames=GNOME;GNOME-Classic;\n";
        let session = parse_desktop(contents).unwrap().expect("parses");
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
        let session = parse_desktop(contents).unwrap().expect("parses");
        assert_eq!(session.name, "Main");
        assert_eq!(session.exec, vec!["main-session"]);
    }

    #[test]
    fn a_desktop_file_with_an_exec_that_cannot_be_parsed_is_rejected() {
        let contents = "[Desktop Entry]\nName=Broken\nExec=run \"open\n";
        assert_eq!(parse_desktop(contents), Err(CommandError::UnclosedQuote));
    }

    // ---- discover_dir -----------------------------------------------------

    #[test]
    fn discover_dir_skips_only_the_file_it_cannot_parse() {
        let dir = temp_dir("skip-broken");
        write_desktop(
            &dir,
            "good.desktop",
            "[Desktop Entry]\nName=Good\nExec=good\n",
        );
        write_desktop(
            &dir,
            "bad.desktop",
            "[Desktop Entry]\nName=Bad\nExec=bad %z\n",
        );

        let list = discover_dir(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(list.sessions.len(), 1);
        assert_eq!(list.sessions[0].name, "Good");
    }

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
        let dir = std::env::temp_dir().join("modgud-test-sessions-definitely-missing");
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
