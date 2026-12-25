//! `/var/lib/midgard-greeter/state.toml` — `last-user` and
//! `last-session-started-at`.
//!
//! Read once in `boot()`; written in exactly one place, the reveal state
//! machine's `Effect::RecordStart` arm, atomically (tmp file + rename).
//! `last-session-started-at` backs the "Session ended unexpectedly" message
//! when a `start_session` handoff returns in under 60 s (PLAN.md's
//! "Handoff" row). The state directory itself is created by tmpfiles.d
//! (`0750 greeter greeter`), not by this crate.
//!
//! **2026-09-06**: this file was KDL through Stage 10 — see `config.rs`'s
//! module doc comment and `CLAUDE.md`'s amendment for the format decision.
//! The key names were already hyphenated and carried over unchanged; the
//! wrapping `state { }` node did not, for the same reason `greeter.toml`
//! dropped its own wrapper (nothing but this crate ever reads the file).
//!
//! # Schema
//!
//! ```toml
//! last-user = "jordan"
//! last-session-started-at = 1725350000
//! last-session = "niri"
//! ```
//!
//! Every field is independently optional, same resilience shape as
//! `config.rs`: a missing file, an empty file, and a file naming only some
//! of the three fields all parse without error — the fields simply come back
//! `None`. `last-session` is Stage 7's session-pill memory:
//! `modules::reveal::Reveal::new` reads it back to preselect a pill the same
//! way `last-user` preselects a tile.
//!
//! # Resilience (binding — CLAUDE.md's panic-surface rule)
//!
//! - **No file at all, or unreadable** → [`State::default`] (all `None`),
//!   silently — this is the normal first-boot case.
//! - **File present but not valid TOML** → [`State::default`], silently. No
//!   `eprintln!` here unlike `config.rs`'s loader: a corrupted state file
//!   is not a user misconfiguration to warn about, just a boot with no
//!   memory of the last session, and warning on every boot after would be
//!   noise for a self-healing condition (the next successful
//!   `Effect::RecordStart` overwrites it).
//! - **A field holds the wrong TOML type** (e.g. `last-user = 42`, an
//!   integer where a string belongs) → that one field falls back to `None`,
//!   the rest of the document still loads.
//!
//! # Why `write` is atomic
//!
//! [`write`] renders the whole document, writes it to `state.toml.tmp`, then
//! renames over the real path. A crash or power loss mid-write can leave a
//! stale or missing `.tmp` file, but `state.toml` itself is never observed
//! half-written — `read` never has to guess whether a truncated file means
//! "old state" or "corrupt state" (either way it degrades to
//! [`State::default`], per the resilience rules above, but a torn write
//! would otherwise risk landing exactly on a byte boundary that *parses*
//! into a wrong, silently-swapped username, which a full-document
//! replacement makes impossible).

use std::path::Path;

use toml::{Table, Value};

/// The state file's fixed name under `state_dir`.
const STATE_FILE_NAME: &str = "state.toml";

/// The whole of `state.toml`, resolved to typed values. `None` means "not
/// recorded yet" for every field — there is no meaningful default value the
/// way `config.rs`'s `GreeterConfig` has one for `wallpaper`/`session_command`
/// (a state file with nothing in it just means "this is the first boot").
///
/// Deliberately **not** `#[derive(Serialize, Deserialize)]`: like
/// `GreeterConfig`, this type is hand-walked in and hand-built out, so one
/// corrupt field degrades alone instead of taking the document with it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    /// `last-user = "jordan"` — Stage 5's tile-preselection default.
    pub last_user: Option<String>,
    /// `last-session-started-at = 1725350000` — Unix seconds, written the
    /// instant `Effect::RecordStart` fires (before `start_session` is even
    /// called) so a start that never completes still leaves a timestamp the
    /// next boot can compare against.
    pub last_session_started_at: Option<u64>,
    /// `last-session = "niri"` — Stage 7's remembered session-pill choice.
    pub last_session: Option<String>,
}

/// Reads `<dir>/state.toml`. Never fails and never panics: a missing file,
/// an unreadable one, or one that isn't valid TOML at all all degrade to
/// [`State::default`] — see the module doc comment's resilience rules.
/// Called exactly once, from `main.rs`'s `Greeter::boot`.
pub fn read(dir: &Path) -> State {
    match std::fs::read_to_string(state_path(dir)) {
        Ok(contents) => parse(&contents),
        Err(_) => State::default(),
    }
}

/// [`read`]'s testable core: parses already-read text, so the "garbage TOML"
/// and "one field has the wrong type" cases below don't need a real file on
/// disk.
fn parse(contents: &str) -> State {
    // `let ... else` on the parse result is what keeps the "not valid TOML"
    // rule silent and total: nothing below can see a half-parsed document.
    let Ok(body) = contents.parse::<Table>() else {
        return State::default();
    };

    State {
        last_user: read_str(&body, "last-user"),
        last_session_started_at: read_unsigned(&body, "last-session-started-at"),
        last_session: read_str(&body, "last-session"),
    }
}

/// Writes `state` to `<dir>/state.toml` atomically: the full document is
/// rendered, written to a sibling `.tmp` path, then renamed over the real
/// file — see the module doc comment's "Why `write` is atomic" section.
///
/// **The only production call site is `main.rs`'s `record_start`**, called
/// from `Greeter::apply`'s `Effect::Start` arm (PLAN.md's Architecture:
/// "written in exactly one place") — **Stage 7**.
pub fn write(dir: &Path, state: &State) -> std::io::Result<()> {
    let path = state_path(dir);
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, render(state))?;
    std::fs::rename(&tmp, &path)
}

fn state_path(dir: &Path) -> std::path::PathBuf {
    dir.join(STATE_FILE_NAME)
}

/// Builds the document as a [`toml::Table`] of [`toml::Value`]s and renders
/// it through the table's own `Display` impl (rather than hand-formatting a
/// string with `format!`) so a username or session name containing a quote or
/// a backslash still round-trips — the `toml` crate's writer handles the
/// escaping, this function never has to.
///
/// A `u64` timestamp goes out as an `i64`: TOML integers are signed 64-bit,
/// so a value past `i64::MAX` has no representation. `i64::try_from` failing
/// there means a Unix timestamp roughly 292 billion years out, which is a
/// clock fault rather than a state worth persisting — the field is simply
/// omitted, and the next boot reads it back as `None`, exactly as if it had
/// never been recorded.
fn render(state: &State) -> String {
    let mut table = Table::new();

    if let Some(user) = &state.last_user {
        table.insert("last-user".to_string(), Value::String(user.clone()));
    }
    if let Some(started_at) = state.last_session_started_at {
        if let Ok(seconds) = i64::try_from(started_at) {
            table.insert(
                "last-session-started-at".to_string(),
                Value::Integer(seconds),
            );
        }
    }
    if let Some(session) = &state.last_session {
        table.insert("last-session".to_string(), Value::String(session.clone()));
    }

    table.to_string()
}

/// A string field, if the key exists and its value is a TOML string — same
/// "wrong type falls back to `None`" rule as `config.rs`'s identical helper.
fn read_str(table: &Table, name: &str) -> Option<String> {
    table.get(name)?.as_str().map(str::to_string)
}

/// `last-session-started-at` as a `u64` (Unix seconds). A negative value or
/// a non-integer both fall back to `None` — TOML integers are `i64`, and
/// `u64::try_from` rejects the negative case without an explicit cast.
fn read_unsigned(table: &Table, name: &str) -> Option<u64> {
    table
        .get(name)?
        .as_integer()
        .and_then(|n| u64::try_from(n).ok())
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
            "midgard-greeter-test-state-{}-{}",
            std::process::id(),
            label
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // ---- parse() ----------------------------------------------------------

    #[test]
    fn empty_document_parses_to_default() {
        assert_eq!(parse(""), State::default());
    }

    #[test]
    fn a_full_document_parses_every_field() {
        let toml = r#"
            last-user = "jordan"
            last-session-started-at = 1725350000
            last-session = "niri"
        "#;
        assert_eq!(
            parse(toml),
            State {
                last_user: Some("jordan".to_string()),
                last_session_started_at: Some(1_725_350_000),
                last_session: Some("niri".to_string()),
            }
        );
    }

    #[test]
    fn a_partial_document_leaves_the_rest_none() {
        let state = parse(r#"last-user = "jordan""#);
        assert_eq!(state.last_user, Some("jordan".to_string()));
        assert_eq!(state.last_session_started_at, None);
        assert_eq!(state.last_session, None);
    }

    #[test]
    fn a_wrong_typed_field_falls_back_to_none_but_keeps_the_rest() {
        let toml = r#"
            last-user = 42
            last-session = "niri"
        "#;
        let state = parse(toml);
        assert_eq!(state.last_user, None);
        assert_eq!(state.last_session, Some("niri".to_string()));
    }

    #[test]
    fn a_negative_timestamp_is_rejected() {
        assert_eq!(
            parse("last-session-started-at = -1").last_session_started_at,
            None
        );
    }

    #[test]
    fn garbage_toml_falls_back_to_default_with_no_panic() {
        assert_eq!(parse("this is not = valid [[[ toml"), State::default());
    }

    /// A valid document that names none of the three fields is the same as
    /// an empty one — the replacement for the old "no `state { }` node"
    /// case, now that there is no wrapper node to be missing.
    #[test]
    fn an_empty_document_is_default() {
        assert_eq!(parse("unrelated-key = \"value\""), State::default());
    }

    // ---- read() -------------------------------------------------------

    #[test]
    fn read_of_a_missing_file_is_default() {
        let dir = temp_dir("read-missing");
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(read(&dir), State::default());
    }

    #[test]
    fn read_of_a_garbage_file_is_default() {
        let dir = temp_dir("read-garbage");
        std::fs::write(state_path(&dir), "not valid [[[ toml").unwrap();

        let state = read(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(state, State::default());
    }

    // ---- write()/read() round trip ------------------------------------

    #[test]
    fn write_then_read_round_trips_every_field() {
        let dir = temp_dir("round-trip");
        let state = State {
            last_user: Some("jordan".to_string()),
            last_session_started_at: Some(1_725_350_000),
            last_session: Some("niri".to_string()),
        };

        write(&dir, &state).unwrap();
        let read_back = read(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(read_back, state);
    }

    #[test]
    fn write_then_read_round_trips_a_partial_state() {
        let dir = temp_dir("round-trip-partial");
        let state = State {
            last_user: Some("jordan".to_string()),
            last_session_started_at: None,
            last_session: None,
        };

        write(&dir, &state).unwrap();
        let read_back = read(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(read_back, state);
    }

    #[test]
    fn write_leaves_no_tmp_file_behind() {
        let dir = temp_dir("no-tmp-leftover");
        write(&dir, &State::default()).unwrap();

        let tmp_exists = state_path(&dir).with_extension("toml.tmp").exists();

        std::fs::remove_dir_all(&dir).ok();
        assert!(!tmp_exists);
    }

    #[test]
    fn a_username_with_a_quote_round_trips_safely() {
        let dir = temp_dir("quoted-username");
        let state = State {
            last_user: Some("weird\"name".to_string()),
            last_session_started_at: None,
            last_session: None,
        };

        write(&dir, &state).unwrap();
        let read_back = read(&dir);

        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(read_back, state);
    }

    #[test]
    fn write_to_an_unwritable_directory_returns_an_error_not_a_panic() {
        let missing_dir = std::env::temp_dir().join(format!(
            "midgard-greeter-test-state-missing-dir-{}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&missing_dir).ok();

        let result = write(&missing_dir, &State::default());

        assert!(result.is_err());
        assert!(!missing_dir.exists());
    }
}
