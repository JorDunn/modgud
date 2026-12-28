//! The startup command of the shipped `contrib/niri-greeter.kdl`, run by a
//! real `/bin/sh` with stand-ins for `modgud`, `niri` and `systemd-cat`.
//!
//! niri starts its programs with no standard output or error, so the command
//! has to send Modgud's lines to the journal itself. A log that is missing or
//! broken must never stop Modgud, or keep niri from quitting after it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const CONFIG: &str = include_str!("../contrib/niri-greeter.kdl");

const STAND_IN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/niri_config/stand-in.sh");

/// What `systemd-cat` does when it works: connect, then become `cat`.
const JOURNAL: &str = r#"echo "$*" > "$D/logger-args"
echo $$ > "$D/logger.pid"
exec cat > "$D/journal""#;

/// Writes far more than a pipe holds, and notes any write that fails. Rust
/// ignores `SIGPIPE`, so a lost reader gives Modgud an error, and `eprintln!`
/// panics on one.
const FLOOD: &str = r#"i=0
while [ "$i" -lt 3000 ]; do
    echo "a line that is long enough to fill the pipe in the end, number $i" >&2 ||
        : > "$D/write-failed"
    i=$((i + 1))
done
: > "$D/modgud-finished""#;

fn startup_command() -> &'static str {
    CONFIG
        .lines()
        .filter_map(|line| line.strip_prefix(r#"spawn-at-startup "sh" "-c" ""#))
        .find_map(|rest| rest.strip_suffix('"'))
        .expect("the config starts modgud through `sh -c`")
}

/// A folder holding the stand-ins, which is also the whole `PATH`.
struct Stage(PathBuf);

impl Stage {
    fn new(name: &str, modgud: &str, systemd_cat: Option<&str>) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("niri-config-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stage = Stage(dir);

        for tool in ["cat", "sleep"] {
            symlink(Path::new("/usr/bin").join(tool), stage.0.join(tool)).unwrap();
        }
        stage.script("modgud", &format!("trap '' PIPE\n{modgud}"));
        stage.script("niri", r#"echo "$*" > "$D/niri-args""#);
        if let Some(body) = systemd_cat {
            stage.script("systemd-cat", body);
        }
        stage
    }

    /// Puts a stand-in on the `PATH`. Only its body is written here; the
    /// program that runs is the checked-in `stand-in.sh`, which says why.
    fn script(&self, name: &str, body: &str) {
        fs::write(self.0.join(format!("{name}.body")), body).unwrap();
        symlink(STAND_IN, self.0.join(name)).unwrap();
    }

    fn start(&self) -> Child {
        Command::new("/bin/sh")
            .args(["-c", startup_command()])
            .env_clear()
            .env("PATH", &self.0)
            .env("D", &self.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn run(&self) {
        let mut child = self.start();
        wait_for("the startup command to end", || {
            child.try_wait().unwrap().is_some()
        });
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.0.join(file)).unwrap_or_default()
    }

    fn has(&self, file: &str) -> bool {
        self.0.join(file).exists()
    }

    fn assert_niri_quit(&self) {
        assert_eq!(
            self.read("niri-args"),
            "msg action quit --skip-confirmation\n"
        );
    }

    fn assert_modgud_ran_to_the_end(&self) {
        assert!(self.has("modgud-finished"), "modgud did not finish");
        assert!(!self.has("write-failed"), "a write by modgud failed");
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn both_output_streams_reach_the_journal_tagged_modgud() {
    let stage = Stage::new(
        "streams",
        "echo from-stdout\necho from-stderr >&2",
        Some(JOURNAL),
    );
    stage.run();

    assert_eq!(stage.read("journal"), "from-stdout\nfrom-stderr\n");
    assert_eq!(stage.read("logger-args"), "-t modgud\n");
    stage.assert_niri_quit();
}

#[test]
fn niri_quits_after_modgud_fails() {
    let stage = Stage::new("failure", "echo oh-no >&2\nexit 101", Some(JOURNAL));
    stage.run();

    assert_eq!(stage.read("journal"), "oh-no\n");
    stage.assert_niri_quit();
}

#[test]
fn a_journal_that_cannot_be_reached_does_not_stop_modgud() {
    let stage = Stage::new("no-journal", FLOOD, Some("exit 1"));
    stage.run();

    stage.assert_modgud_ran_to_the_end();
    stage.assert_niri_quit();
}

#[test]
fn a_missing_systemd_cat_does_not_stop_modgud() {
    let stage = Stage::new("no-systemd-cat", FLOOD, None);
    stage.run();

    stage.assert_modgud_ran_to_the_end();
    stage.assert_niri_quit();
}

#[test]
fn a_log_process_that_is_killed_does_not_stop_modgud() {
    // `kill` is built into the shell, so the stand-in needs nothing more.
    let modgud = format!(
        "i=0\n\
         while [ ! -s \"$D/logger.pid\" ]; do\n\
             i=$((i + 1))\n\
             [ \"$i\" -le 3000 ] || exit 1\n\
             sleep 0.01\n\
         done\n\
         kill -KILL \"$(cat \"$D/logger.pid\")\"\n{FLOOD}"
    );
    let stage = Stage::new("killed", &modgud, Some(JOURNAL));
    stage.run();

    stage.assert_modgud_ran_to_the_end();
    stage.assert_niri_quit();
}

#[test]
fn niri_quits_at_once_when_something_still_holds_the_log_open() {
    let stage = Stage::new(
        "held-open",
        "sleep 60 &\necho $! > \"$D/holder.pid\"",
        Some(JOURNAL),
    );
    let mut child = stage.start();

    // The log stays open for a minute; the wait gives up well before that.
    wait_for("niri to be told to quit", || {
        !stage.read("niri-args").is_empty()
    });
    stage.assert_niri_quit();

    Command::new("/bin/sh")
        .args(["-c", "kill \"$1\"", "sh", stage.read("holder.pid").trim()])
        .status()
        .unwrap();
    wait_for("the startup command to end", || {
        child.try_wait().unwrap().is_some()
    });
}
