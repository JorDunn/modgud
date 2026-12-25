//! A scripted greetd server, for development and for this crate's tests.
//!
//! The real greetd is never touched by an agent session or by `cargo test`
//! (CLAUDE.md's nested-niri rule): everything that needs a greetd on the
//! other end of `$GREETD_SOCK` talks to this instead. It speaks the genuine
//! wire protocol through `greetd_ipc`, so `greetd::GreetdBackend` is
//! exercised for real — this is a fake *server*, not a mocked client.
//!
//! # Where this module is compiled
//!
//! Two places, from one file:
//!
//! - `src/bin/fake-greetd.rs` pulls it in with `#[path = "../fake_server.rs"]`
//!   and gives it a `main`.
//! - `src/main.rs` declares it `#[cfg(test)]` only, so `greetd.rs`'s tests
//!   can spin a listener up in-process — and so the shipped greeter binary
//!   contains no scripted-auth code whatsoever.
//!
//! A side effect of that arrangement: this module's own unit tests are
//! compiled into both test binaries and therefore run twice. That is
//! harmless, and it is cheaper than introducing a library target just to
//! share a dev fixture.
//!
//! # Scripts
//!
//! A [`Scenario`] compiles to a `Vec<Beat>` — the replies the server sends,
//! in order, one per request that advances the conversation. `create_session`
//! resets the script and sends beat 0; each `post_auth_message_response`
//! sends the next. Timing is data ([`Beat::delay`]) rather than a hard-coded
//! `sleep`, which is what lets the tests run the "slow" and "fingerprint"
//! scenarios without waiting five and three seconds.

use std::path::Path;
use std::time::Duration;

use greetd_ipc::codec::TokioCodec;
use greetd_ipc::{AuthMessageType, ErrorType, Request, Response};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::UnboundedSender;

/// What this server answers when a request arrives with no session under
/// configuration — after an `auth_error`, after a `cancel_session`, or once
/// authentication has already succeeded.
///
/// The real greetd differs after an error: it keeps holding the failed
/// session, and refuses a new `create_session` until it gets a
/// `cancel_session`. This server does not copy that yet (issue #15).
const NO_SESSION: &str = "no active session";

/// What `password-wrong` always answers, and what `password-ok` answers when
/// the client sends the wrong password. Copied from what `pam_unix` actually
/// produces, so the greeter's error copy is developed against realistic text.
const AUTH_FAILURE: &str = "pam_authenticate: Authentication failure";

// ---------------------------------------------------------------------------
// Scenario
// ---------------------------------------------------------------------------

/// One scripted conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    /// Secret prompt, then success if the answer matches `--password`, and
    /// an `auth_error` if it does not. The everyday development scenario.
    PasswordOk,
    /// Secret prompt, then `auth_error` no matter what was typed. This
    /// server then drops the session, so a fresh `create_session` starts
    /// over. The real greetd wants a `cancel_session` first (issue #15).
    PasswordWrong,
    /// The PAM "your password has expired" chain: prompt, info, then three
    /// more secret prompts, then success.
    ExpiredPassword,
    /// An `info` message with no question (a fingerprint reader), acked with
    /// `post_auth_message_response { response: null }`, then success after
    /// [`Config::info_delay`].
    FingerprintInfo,
    /// `error_type: error` on `create_session` — greetd itself is unhappy.
    GreetdError,
    /// `password-ok`, but every reply is held back by
    /// [`Config::reply_delay`] so the greeter's pending states are visible.
    Slow,
}

/// Every scenario name the `--scenario` flag accepts, in the order the usage
/// message lists them.
pub const SCENARIOS: [&str; 6] = [
    "password-ok",
    "password-wrong",
    "expired-password",
    "fingerprint-info",
    "greetd-error",
    "slow",
];

impl Scenario {
    /// Parses a `--scenario` value. The error is the user-facing message.
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "password-ok" => Ok(Scenario::PasswordOk),
            "password-wrong" => Ok(Scenario::PasswordWrong),
            "expired-password" => Ok(Scenario::ExpiredPassword),
            "fingerprint-info" => Ok(Scenario::FingerprintInfo),
            "greetd-error" => Ok(Scenario::GreetdError),
            "slow" => Ok(Scenario::Slow),
            other => Err(format!(
                "unknown scenario {other:?}; expected one of: {}",
                SCENARIOS.join(", ")
            )),
        }
    }

    /// The name this scenario is spelled with on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Scenario::PasswordOk => "password-ok",
            Scenario::PasswordWrong => "password-wrong",
            Scenario::ExpiredPassword => "expired-password",
            Scenario::FingerprintInfo => "fingerprint-info",
            Scenario::GreetdError => "greetd-error",
            Scenario::Slow => "slow",
        }
    }
}

// ---------------------------------------------------------------------------
// Script
// ---------------------------------------------------------------------------

/// One scripted reply, before it is turned into a wire [`Response`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// `auth_message` — a question.
    Prompt { secret: bool, text: String },
    /// `auth_message` of type `info`.
    Info(String),
    /// `error_type: auth_error`. Ends this server's session.
    AuthError(String),
    /// `error_type: error`. Ends this server's session.
    Error(String),
    /// `success`.
    Success,
    /// `success` if the client's answer matched [`Config::password`],
    /// otherwise an `auth_error` carrying [`AUTH_FAILURE`].
    VerifyPassword,
}

/// A [`Reply`] plus how long the server waits before sending it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beat {
    pub delay: Duration,
    pub reply: Reply,
}

/// A `start_session` request, as observed by a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRequest {
    pub cmd: Vec<String>,
    pub env: Vec<String>,
}

/// How the server behaves. Deliberately does not derive `Debug`: `password`
/// is a fixture rather than a real secret, but a dev tool that prints
/// something labelled "password" teaches the wrong reflex.
#[derive(Clone)]
pub struct Config {
    pub scenario: Scenario,
    /// The answer `password-ok` (and `slow`) accepts.
    pub password: String,
    /// Held before *every* reply. 5 s for `slow`, zero otherwise.
    pub reply_delay: Duration,
    /// Held before `fingerprint-info`'s final success, simulating the time
    /// the reader takes. 3 s by default.
    pub info_delay: Duration,
    /// Set by tests that want to assert on what `start_session` carried.
    /// `None` in the binary, which prints to stdout instead.
    pub start_tx: Option<UnboundedSender<StartRequest>>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            scenario: Scenario::PasswordOk,
            password: "hunter2".to_string(),
            reply_delay: Duration::ZERO,
            info_delay: Duration::from_secs(3),
            start_tx: None,
        }
    }
}

/// The replies `cfg`'s scenario sends, in order.
pub fn script(cfg: &Config) -> Vec<Beat> {
    // Every beat carries the same `reply_delay`; only `fingerprint-info`'s
    // final success differs, because that one models a device that is slow
    // rather than a server that is.
    let pace = cfg.reply_delay;
    let beat = |reply| Beat { delay: pace, reply };
    let secret = |text: &str| Reply::Prompt {
        secret: true,
        text: text.to_string(),
    };

    match cfg.scenario {
        // `slow` is `password-ok` with a pace; the difference lives entirely
        // in `reply_delay`, which `parse_args` has already set.
        Scenario::PasswordOk | Scenario::Slow => {
            vec![beat(secret("Password:")), beat(Reply::VerifyPassword)]
        }
        Scenario::PasswordWrong => vec![
            beat(secret("Password:")),
            beat(Reply::AuthError(AUTH_FAILURE.to_string())),
        ],
        Scenario::ExpiredPassword => vec![
            beat(secret("Password:")),
            beat(Reply::Info(
                "You are required to change your password immediately".to_string(),
            )),
            beat(secret("Current password:")),
            beat(secret("New password:")),
            beat(secret("Retype new password:")),
            beat(Reply::Success),
        ],
        Scenario::FingerprintInfo => vec![
            beat(Reply::Info("Place your finger on the reader".to_string())),
            Beat {
                delay: cfg.info_delay,
                reply: Reply::Success,
            },
        ],
        Scenario::GreetdError => vec![beat(Reply::Error(
            "unable to create session: pam_open_session: System error".to_string(),
        ))],
    }
}

// ---------------------------------------------------------------------------
// Command line
// ---------------------------------------------------------------------------

pub const USAGE: &str = "\
usage: fake-greetd [--scenario NAME] [--password PW]
                   [--reply-delay-ms N] [--info-delay-ms N]

Serves the greetd IPC protocol on the socket named by $GREETD_SOCK, one
client at a time. Never talks to the real greetd.

  --scenario NAME       password-ok (default), password-wrong,
                        expired-password, fingerprint-info, greetd-error, slow
  --password PW         the answer password-ok accepts (default: hunter2)
  --reply-delay-ms N    delay before every reply (default: 5000 for slow, else 0)
  --info-delay-ms N     delay before fingerprint-info's success (default: 3000)
  -h, --help            this message";

/// What the command line asked for.
pub enum Args {
    Run(Config),
    Help,
}

/// Parses the argument list, *excluding* argv[0]. Hand-rolled: this crate
/// has no CLI-parsing dependency and a dev tool does not justify adding one.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
    let mut cfg = Config::default();
    let mut reply_delay_given = false;
    let mut args = args.into_iter().peekable();

    // `--flag value` and `--flag=value` both work. `take` pulls the value
    // out of whichever spelling was used, or names the flag in the error.
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
            None => (arg, None),
        };

        let mut take = || -> Result<String, String> {
            match inline.clone().or_else(|| args.next()) {
                Some(value) => Ok(value),
                None => Err(format!("{flag} needs a value")),
            }
        };

        match flag.as_str() {
            "-h" | "--help" => return Ok(Args::Help),
            "--scenario" => cfg.scenario = Scenario::parse(&take()?)?,
            "--password" => cfg.password = take()?,
            "--reply-delay-ms" => {
                cfg.reply_delay = parse_millis(&take()?)?;
                reply_delay_given = true;
            }
            "--info-delay-ms" => cfg.info_delay = parse_millis(&take()?)?,
            other => return Err(format!("unknown argument {other:?}\n\n{USAGE}")),
        }
    }

    // The `slow` scenario's whole point is the wait, so it gets a default
    // pace — but never one that overrides an explicit `--reply-delay-ms`,
    // which is how the tests run `slow` in milliseconds instead of seconds.
    if cfg.scenario == Scenario::Slow && !reply_delay_given {
        cfg.reply_delay = Duration::from_secs(5);
    }

    Ok(Args::Run(cfg))
}

fn parse_millis(value: &str) -> Result<Duration, String> {
    match value.parse::<u64>() {
        Ok(millis) => Ok(Duration::from_millis(millis)),
        Err(_) => Err(format!("{value:?} is not a whole number of milliseconds")),
    }
}

// ---------------------------------------------------------------------------
// Serving
// ---------------------------------------------------------------------------

/// Whether `path` looks like the *real* greetd's socket.
///
/// greetd names its socket `/run/greetd.sock` or `/run/greetd-<pid>.sock`
/// (`docs/ARCHITECTURE.md`, "Environment"). Binding over it, or serving a
/// scripted "authentication succeeded" on it, is the worst mistake available
/// in this repo, so `fake-greetd` refuses outright.
///
/// Note this is a string-prefix test, not `Path::starts_with`: that method
/// compares whole path *components*, so `Path::new("/run/greetd-9.sock")
/// .starts_with("/run/greetd")` is false and the guard would never fire.
pub fn is_real_greetd_socket(path: &Path) -> bool {
    let name = path.to_string_lossy();
    name == "/run/greetd.sock" || name.starts_with("/run/greetd-")
}

/// Binds `path`, first removing a stale socket left by a previous run.
///
/// Only a *socket* is removed. If something else is sitting at that path the
/// bind is allowed to fail, because deleting an unknown regular file because
/// `$GREETD_SOCK` was mistyped would be a nasty surprise.
pub fn bind(path: &Path) -> std::io::Result<UnixListener> {
    use std::os::unix::fs::FileTypeExt;

    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            let _ = std::fs::remove_file(path);
        }
    }

    UnixListener::bind(path)
}

/// Accepts and serves connections, one at a time, forever.
pub async fn serve(listener: UnixListener, cfg: Config) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => serve_connection(stream, &cfg).await,
            Err(err) => {
                eprintln!("fake-greetd: accept failed: {err}");
                return;
            }
        }
    }
}

/// Serves one client until it disconnects or sends something unparseable.
///
/// Never panics on a malformed client: a decode failure is logged (by kind,
/// never by content) and the connection is dropped, leaving [`serve`] free to
/// accept the next one.
pub async fn serve_connection(mut stream: UnixStream, cfg: &Config) {
    let mut session = Session::new(cfg);

    loop {
        let request = match Request::read_from(&mut stream).await {
            Ok(request) => request,
            Err(greetd_ipc::codec::Error::Eof) => return, // the client hung up
            Err(err) => {
                // Log the *kind*, never the bytes: a malformed frame is
                // still attacker-shaped input.
                eprintln!("fake-greetd: dropping connection: {}", error_kind(&err));
                return;
            }
        };

        let (delay, response) = match request {
            Request::CreateSession { username } => {
                eprintln!("fake-greetd: create_session for {username:?}");
                session.restart();
                session.advance(None)
            }
            // The answer is never logged or printed, here or anywhere else
            // in this file: a fake server is exactly where a bad habit about
            // password handling would take root.
            Request::PostAuthMessageResponse { response } => session.advance(response.as_deref()),
            Request::StartSession { cmd, env } => {
                println!("fake-greetd: start_session cmd={cmd:?} env={env:?}");
                if let Some(tx) = &cfg.start_tx {
                    let _ = tx.send(StartRequest { cmd, env });
                }
                (cfg.reply_delay, Response::Success)
            }
            Request::CancelSession => {
                eprintln!("fake-greetd: cancel_session");
                session.active = false;
                (cfg.reply_delay, Response::Success)
            }
        };

        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }

        if let Err(err) = response.write_to(&mut stream).await {
            eprintln!("fake-greetd: dropping connection: {}", error_kind(&err));
            return;
        }
    }
}

/// One client's position in the script.
struct Session {
    password: String,
    reply_delay: Duration,
    beats: Vec<Beat>,
    next: usize,
    /// False before the first `create_session`, and again as soon as the
    /// session ends — on an error, on a cancel, or once the script runs out
    /// (which is what "authentication already succeeded" looks like here).
    active: bool,
}

impl Session {
    fn new(cfg: &Config) -> Self {
        Session {
            password: cfg.password.clone(),
            reply_delay: cfg.reply_delay,
            beats: script(cfg),
            next: 0,
            active: false,
        }
    }

    /// `create_session` always starts over, even mid-conversation — which is
    /// what the greeter relies on after an `auth_error`. The real greetd
    /// refuses it while it still holds a session (issue #15).
    fn restart(&mut self) {
        self.next = 0;
        self.active = true;
    }

    /// Consumes the next beat and turns it into a wire response.
    fn advance(&mut self, answer: Option<&str>) -> (Duration, Response) {
        if !self.active {
            return (self.reply_delay, no_session());
        }

        let Some(beat) = self.beats.get(self.next).cloned() else {
            self.active = false;
            return (self.reply_delay, no_session());
        };
        self.next += 1;

        let response = match beat.reply {
            Reply::Prompt { secret, text } => Response::AuthMessage {
                auth_message_type: if secret {
                    AuthMessageType::Secret
                } else {
                    AuthMessageType::Visible
                },
                auth_message: text,
            },
            Reply::Info(text) => Response::AuthMessage {
                auth_message_type: AuthMessageType::Info,
                auth_message: text,
            },
            Reply::Success => Response::Success,
            Reply::AuthError(description) => {
                self.active = false;
                Response::Error {
                    error_type: ErrorType::AuthError,
                    description,
                }
            }
            Reply::Error(description) => {
                self.active = false;
                Response::Error {
                    error_type: ErrorType::Error,
                    description,
                }
            }
            Reply::VerifyPassword => {
                if answer == Some(self.password.as_str()) {
                    Response::Success
                } else {
                    self.active = false;
                    Response::Error {
                        error_type: ErrorType::AuthError,
                        description: AUTH_FAILURE.to_string(),
                    }
                }
            }
        };

        (beat.delay, response)
    }
}

fn no_session() -> Response {
    Response::Error {
        error_type: ErrorType::Error,
        description: NO_SESSION.to_string(),
    }
}

/// The codec error's variant, with no payload — see the logging rule above.
fn error_kind(err: &greetd_ipc::codec::Error) -> &'static str {
    match err {
        greetd_ipc::codec::Error::Serialization(_) => "serialization error",
        greetd_ipc::codec::Error::Io(_) => "i/o error",
        greetd_ipc::codec::Error::Eof => "end of stream",
    }
}

// ---------------------------------------------------------------------------
// Test helpers, shared with greetd.rs's tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub mod testing {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and the gate in `docs/DISPATCH.md` enforces that with
    // `-D clippy::unwrap_used -D clippy::expect_used` over `--all-targets`.
    // A test is not a runtime path: a failed `expect` here is how a test
    // reports a broken fixture, and rewriting each one as a match would
    // make the failures harder to read, not the greeter safer.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::task::JoinHandle;

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    /// A unique socket path under the system temp dir. Includes the pid and
    /// a counter so the whole suite can run in parallel, and stays short
    /// because `sun_path` is ~107 bytes.
    pub fn temp_socket_path() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("modgud-{}-{n}.sock", std::process::id()))
    }

    /// A running fake server. Aborts its task and removes its socket file
    /// when dropped, so a test never leaves litter in the temp dir.
    pub struct FakeServer {
        pub path: PathBuf,
        handle: JoinHandle<()>,
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.handle.abort();
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// Starts a fake server on a fresh temp socket.
    pub fn start(cfg: Config) -> FakeServer {
        let path = temp_socket_path();
        let listener = bind(&path).expect("bind the fake greetd socket");
        let handle = tokio::spawn(serve(listener, cfg));
        FakeServer { path, handle }
    }

    /// A config with every delay switched off — the default for tests that
    /// are not about timing.
    pub fn instant(scenario: Scenario) -> Config {
        Config {
            scenario,
            reply_delay: Duration::ZERO,
            info_delay: Duration::ZERO,
            ..Config::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and the gate in `docs/DISPATCH.md` enforces that with
    // `-D clippy::unwrap_used -D clippy::expect_used` over `--all-targets`.
    // A test is not a runtime path: a failed `expect` here is how a test
    // reports a broken fixture, and rewriting each one as a match would
    // make the failures harder to read, not the greeter safer.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::testing::*;
    use super::*;

    fn args(list: &[&str]) -> Result<Args, String> {
        parse_args(list.iter().map(|s| s.to_string()))
    }

    fn run(list: &[&str]) -> Config {
        match args(list) {
            Ok(Args::Run(cfg)) => cfg,
            Ok(Args::Help) => panic!("expected a Run, got Help"),
            Err(err) => panic!("expected a Run, got error: {err}"),
        }
    }

    /// Sends one request and reads one reply, the way a greeter does.
    async fn exchange(stream: &mut UnixStream, request: Request) -> Response {
        request.write_to(stream).await.expect("write request");
        Response::read_from(stream).await.expect("read response")
    }

    // ---- Scenario names ---------------------------------------------------

    #[test]
    fn every_scenario_name_round_trips() {
        for name in SCENARIOS {
            let scenario = Scenario::parse(name).expect("a listed scenario parses");
            assert_eq!(scenario.as_str(), name);
        }
    }

    #[test]
    fn an_unknown_scenario_name_is_rejected_with_the_valid_ones() {
        let err = Scenario::parse("password-maybe").expect_err("unknown scenario");
        assert!(err.contains("password-maybe"), "{err}");
        assert!(err.contains("password-ok"), "{err}");
    }

    // ---- Argument parsing -------------------------------------------------

    #[test]
    fn no_arguments_means_password_ok_with_hunter2_and_no_delay() {
        let cfg = run(&[]);
        assert_eq!(cfg.scenario, Scenario::PasswordOk);
        assert_eq!(cfg.password, "hunter2");
        assert_eq!(cfg.reply_delay, Duration::ZERO);
        assert_eq!(cfg.info_delay, Duration::from_secs(3));
    }

    #[test]
    fn scenario_and_password_are_read_in_both_spellings() {
        let spaced = run(&["--scenario", "expired-password", "--password", "s3cret"]);
        assert_eq!(spaced.scenario, Scenario::ExpiredPassword);
        assert_eq!(spaced.password, "s3cret");

        let equals = run(&["--scenario=expired-password", "--password=s3cret"]);
        assert_eq!(equals.scenario, Scenario::ExpiredPassword);
        assert_eq!(equals.password, "s3cret");
    }

    #[test]
    fn the_slow_scenario_defaults_to_a_five_second_reply_delay() {
        assert_eq!(
            run(&["--scenario", "slow"]).reply_delay,
            Duration::from_secs(5)
        );
    }

    #[test]
    fn an_explicit_reply_delay_overrides_the_slow_default() {
        let cfg = run(&["--scenario", "slow", "--reply-delay-ms", "10"]);
        assert_eq!(cfg.reply_delay, Duration::from_millis(10));
    }

    #[test]
    fn help_is_not_an_error() {
        assert!(matches!(args(&["--help"]), Ok(Args::Help)));
        assert!(matches!(args(&["-h"]), Ok(Args::Help)));
    }

    #[test]
    fn an_unknown_flag_is_an_error() {
        let err = args(&["--wat"]).err().expect("unknown flag is rejected");
        assert!(err.contains("--wat"), "{err}");
    }

    #[test]
    fn a_flag_with_no_value_is_an_error() {
        let err = args(&["--scenario"])
            .err()
            .expect("missing value is rejected");
        assert!(err.contains("--scenario"), "{err}");
    }

    #[test]
    fn a_non_numeric_delay_is_an_error() {
        let err = args(&["--reply-delay-ms", "soon"])
            .err()
            .expect("non-numeric delay is rejected");
        assert!(err.contains("soon"), "{err}");
    }

    // ---- Scripts ----------------------------------------------------------

    #[test]
    fn the_expired_password_script_walks_the_whole_pam_change_chain() {
        let replies: Vec<Reply> = script(&instant(Scenario::ExpiredPassword))
            .into_iter()
            .map(|beat| beat.reply)
            .collect();

        assert_eq!(
            replies,
            vec![
                Reply::Prompt {
                    secret: true,
                    text: "Password:".to_string()
                },
                Reply::Info("You are required to change your password immediately".to_string()),
                Reply::Prompt {
                    secret: true,
                    text: "Current password:".to_string()
                },
                Reply::Prompt {
                    secret: true,
                    text: "New password:".to_string()
                },
                Reply::Prompt {
                    secret: true,
                    text: "Retype new password:".to_string()
                },
                Reply::Success,
            ]
        );
    }

    #[test]
    fn the_fingerprint_script_holds_its_success_for_the_info_delay() {
        let cfg = Config {
            scenario: Scenario::FingerprintInfo,
            info_delay: Duration::from_secs(3),
            ..Config::default()
        };
        let beats = script(&cfg);

        assert_eq!(beats.len(), 2);
        assert_eq!(beats[0].delay, Duration::ZERO);
        assert!(matches!(beats[0].reply, Reply::Info(_)));
        assert_eq!(beats[1].delay, Duration::from_secs(3));
        assert_eq!(beats[1].reply, Reply::Success);
    }

    #[test]
    fn the_slow_scenario_holds_every_beat_for_the_reply_delay() {
        let cfg = Config {
            scenario: Scenario::Slow,
            reply_delay: Duration::from_secs(5),
            ..Config::default()
        };
        for beat in script(&cfg) {
            assert_eq!(beat.delay, Duration::from_secs(5));
        }
    }

    // ---- The server -------------------------------------------------------

    #[tokio::test]
    async fn a_correct_password_is_prompted_for_and_accepted() {
        let server = start(instant(Scenario::PasswordOk));
        let mut client = UnixStream::connect(&server.path).await.expect("connect");

        let first = exchange(
            &mut client,
            Request::CreateSession {
                username: "jordan".to_string(),
            },
        )
        .await;
        assert!(matches!(
            first,
            Response::AuthMessage { auth_message_type: AuthMessageType::Secret, ref auth_message }
                if auth_message == "Password:"
        ));

        let second = exchange(
            &mut client,
            Request::PostAuthMessageResponse {
                response: Some("hunter2".to_string()),
            },
        )
        .await;
        assert!(matches!(second, Response::Success));
    }

    #[tokio::test]
    async fn a_wrong_password_ends_the_session_until_it_is_created_again() {
        let server = start(instant(Scenario::PasswordOk));
        let mut client = UnixStream::connect(&server.path).await.expect("connect");

        exchange(
            &mut client,
            Request::CreateSession {
                username: "jordan".to_string(),
            },
        )
        .await;
        let refused = exchange(
            &mut client,
            Request::PostAuthMessageResponse {
                response: Some("wrong".to_string()),
            },
        )
        .await;
        assert!(matches!(
            refused,
            Response::Error {
                error_type: ErrorType::AuthError,
                ..
            }
        ));

        // This server dropped the session: answering again is an error, not
        // another prompt.
        let orphan = exchange(
            &mut client,
            Request::PostAuthMessageResponse {
                response: Some("hunter2".to_string()),
            },
        )
        .await;
        assert!(matches!(
            orphan,
            Response::Error { error_type: ErrorType::Error, ref description } if description == NO_SESSION
        ));

        // A fresh create_session restarts the script on the same connection.
        let again = exchange(
            &mut client,
            Request::CreateSession {
                username: "jordan".to_string(),
            },
        )
        .await;
        assert!(matches!(again, Response::AuthMessage { .. }));
    }

    #[tokio::test]
    async fn the_greetd_error_scenario_fails_the_create_session_itself() {
        let server = start(instant(Scenario::GreetdError));
        let mut client = UnixStream::connect(&server.path).await.expect("connect");

        let response = exchange(
            &mut client,
            Request::CreateSession {
                username: "jordan".to_string(),
            },
        )
        .await;
        assert!(matches!(
            response,
            Response::Error {
                error_type: ErrorType::Error,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn start_session_reports_the_command_and_environment_it_received() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cfg = Config {
            start_tx: Some(tx),
            ..instant(Scenario::PasswordOk)
        };
        let server = start(cfg);
        let mut client = UnixStream::connect(&server.path).await.expect("connect");

        let response = exchange(
            &mut client,
            Request::StartSession {
                cmd: vec!["niri-session".to_string()],
                env: vec!["XDG_SESSION_DESKTOP=niri".to_string()],
            },
        )
        .await;

        assert!(matches!(response, Response::Success));
        assert_eq!(
            rx.recv().await,
            Some(StartRequest {
                cmd: vec!["niri-session".to_string()],
                env: vec!["XDG_SESSION_DESKTOP=niri".to_string()],
            })
        );
    }

    #[tokio::test]
    async fn cancel_session_is_acknowledged_and_ends_the_session() {
        let server = start(instant(Scenario::PasswordOk));
        let mut client = UnixStream::connect(&server.path).await.expect("connect");

        exchange(
            &mut client,
            Request::CreateSession {
                username: "jordan".to_string(),
            },
        )
        .await;
        assert!(matches!(
            exchange(&mut client, Request::CancelSession).await,
            Response::Success
        ));
        assert!(matches!(
            exchange(
                &mut client,
                Request::PostAuthMessageResponse {
                    response: Some("hunter2".to_string())
                }
            )
            .await,
            Response::Error {
                error_type: ErrorType::Error,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn a_malformed_frame_drops_that_connection_and_no_more() {
        use tokio::io::AsyncWriteExt;

        let server = start(instant(Scenario::PasswordOk));

        // A well-framed length with a body that is not JSON. Deliberately a
        // *small* length: `greetd_ipc`'s decoder allocates `vec![0; len]`
        // from the wire, so a huge one would be an out-of-memory test, not a
        // malformed-input test.
        let mut rude = UnixStream::connect(&server.path).await.expect("connect");
        let body = b"not json";
        rude.write_all(&(body.len() as u32).to_ne_bytes())
            .await
            .expect("write length");
        rude.write_all(body).await.expect("write body");
        drop(rude);

        // The server survived: a new client gets a normal conversation.
        let mut polite = UnixStream::connect(&server.path)
            .await
            .expect("connect again");
        let response = exchange(
            &mut polite,
            Request::CreateSession {
                username: "jordan".to_string(),
            },
        )
        .await;
        assert!(matches!(response, Response::AuthMessage { .. }));
    }

    #[test]
    fn the_real_greetd_socket_is_recognised_whatever_its_pid_suffix() {
        for real in [
            "/run/greetd.sock",
            "/run/greetd-1234.sock",
            "/run/greetd-966.sock",
        ] {
            assert!(
                is_real_greetd_socket(Path::new(real)),
                "{real} must be refused"
            );
        }
    }

    #[test]
    fn a_development_socket_is_not_mistaken_for_the_real_one() {
        for fake in [
            "/tmp/fake-greetd.sock",
            "/run/user/1000/fake-greetd.sock",
            "/home/jordan/greetd.sock",
        ] {
            assert!(
                !is_real_greetd_socket(Path::new(fake)),
                "{fake} must be allowed"
            );
        }
    }

    #[tokio::test]
    async fn binding_replaces_a_stale_socket_but_refuses_a_regular_file() {
        let path = temp_socket_path();

        // A stale socket from a previous run is replaced.
        let first = bind(&path).expect("first bind");
        drop(first);
        let second = bind(&path).expect("stale socket is replaced");
        drop(second);
        let _ = std::fs::remove_file(&path);

        // Something that is not a socket is left alone, and the bind fails.
        std::fs::write(&path, b"important").expect("write the decoy file");
        assert!(
            bind(&path).is_err(),
            "a regular file must not be bound over"
        );
        assert_eq!(std::fs::read(&path).expect("decoy survives"), b"important");
        let _ = std::fs::remove_file(&path);
    }
}
