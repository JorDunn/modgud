//! `GreetdBackend` — the real [`crate::backend::Backend`] implementation.
//!
//! Holds one `tokio::sync::Mutex<Option<UnixStream>>` connected to
//! `$GREETD_SOCK`. Every `Backend` method writes one `greetd_ipc::Request`,
//! reads one `greetd_ipc::Response`, and maps it onto a
//! [`Step`](crate::backend::Step).
//!
//! # Why the mutex, and what it guarantees
//!
//! greetd's protocol is a strict request/response lockstep on a single stream:
//! there are no message ids, so a reply belongs to whichever request went out
//! last. Holding the mutex across *both* the write and the read is what makes
//! "exactly one request in flight" true. It also settles the race the reveal
//! machine can produce — a 30 s idle timeout firing `cancel_session` while a
//! `respond` is still waiting for PAM. The cancel does not jump the queue and
//! does not corrupt the stream; it waits, sends, and gets its own reply.
//! Requests go out in the order in which the `Backend` methods were called
//! ([`GreetdBackend::request`]).
//!
//! What the mutex does **not** know is whether the login that sent a request
//! is still the one on screen. The reveal machine numbers its requests for
//! that (`modules::reveal::RequestId`) and drops a reply that comes too late.
//!
//! # Why a slow greetd is waited for, not reconnected to
//!
//! In greetd 0.10.3 the session being configured belongs to greetd as a whole,
//! not to the connection that created it (`Context` in its `context.rs`). A
//! second connection would find the same session still held. While PAM is busy
//! it would also just wait, because greetd keeps that session locked until PAM
//! answers. Closing the old connection helps no more: greetd cancels nothing
//! when a client hangs up, and cancels whatever it is configuring *by then*
//! when it fails to write the old reply, which could be the next user's login.
//! So the requests stay in order on one stream.
//!
//! # Why `Option<UnixStream>`
//!
//! A codec error means the framing is no longer trustworthy — a short read,
//! a truncated frame, a peer that went away mid-message. Continuing to use
//! that stream would silently pair replies with the wrong requests, which on
//! a login surface is the worst class of bug available. So the first
//! transport error takes the stream out of the mutex and every later call
//! reports [`Step::Unavailable`] without touching the socket again.
//!
//! # Password hygiene
//!
//! `Request::PostAuthMessageResponse` needs an owned `String`, so the password
//! is copied out of its `Zeroizing` buffer to build the request.
//! [`round_trip`] zeroizes that copy the moment the write returns, on every
//! path including the error path. What remains outside this crate's control
//! (docs/REVIEW-v0.1.md, I-2):
//!
//! - the `Vec<u8>` `serde_json::to_vec` builds inside `greetd_ipc`'s
//!   `write_to`, freed but not zeroed;
//! - the copy inside a [`StepFuture`] that is *dropped before it is polled
//!   to completion* — iced cancelling a `Task` would free that `String`
//!   without zeroing it. The reveal machine never drops a `respond` future
//!   (its cancel path lets the future finish and discards the `Step`), so
//!   this is latent rather than live; and
//! - the kernel's socket buffer, which is greetd's and the kernel's problem.
//!
//! # Logging
//!
//! Request *variant names* only — never a request body, never a response body,
//! never a codec error's payload (`docs/ARCHITECTURE.md`, "Security
//! invariants"). The crate has no `log`/`tracing` dependency yet, so this is
//! `eprintln!`; swapping it for a real logger is a mechanical change confined
//! to [`log_request`].

use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use greetd_ipc::codec::TokioCodec;
use greetd_ipc::{AuthMessageType, ErrorType, Request, Response};
use tokio::net::UnixStream;
use tokio::sync::{Mutex, OwnedMutexGuard};
use zeroize::Zeroize;

use crate::backend::{Backend, Password, Step, StepFuture};

/// Shown when the socket has already been taken out of service by an
/// earlier transport error, or was never there.
///
/// `pub(crate)` because `main.rs` renders the same sentence when the reveal
/// machine asks for a `Backend` call and there is no connected backend to make
/// it with, so the two paths cannot drift apart.
pub(crate) const NOT_CONNECTED: &str =
    "The login service is no longer reachable. Restart the greeter.";

/// Shown when a read or write against the socket fails. Deliberately free of
/// the error's payload — see the logging note in the module docs.
const TRANSPORT_FAILED: &str = "Lost contact with the login service.";

/// The greetd conversation, over the real socket.
pub struct GreetdBackend {
    /// `None` once a transport error has retired the stream. Not read
    /// outside `round_trip`, which every `Backend` method goes through.
    socket: Arc<Mutex<Option<UnixStream>>>,
}

/// Hand-written rather than derived: a derived impl would print the
/// underlying `UnixStream` (its file descriptor and peer address) into any
/// log line that formats the app's state, which is more than a greeter has
/// any reason to say out loud.
impl fmt::Debug for GreetdBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GreetdBackend")
    }
}

impl GreetdBackend {
    /// Connects to the socket named by `$GREETD_SOCK`.
    pub async fn connect() -> Result<Self, String> {
        let path = socket_path(std::env::var_os("GREETD_SOCK"))?;
        Self::connect_at(&path).await
    }

    /// Connects to an explicit path. This is what the tests drive, against
    /// `fake_server`; nothing in the app calls it directly.
    pub async fn connect_at(path: &Path) -> Result<Self, String> {
        let stream = UnixStream::connect(path).await.map_err(|err| {
            format!(
                "cannot reach the login service at {}: {err}",
                path.display()
            )
        })?;

        Ok(GreetdBackend {
            socket: Arc::new(Mutex::new(Some(stream))),
        })
    }
}

/// Validates `$GREETD_SOCK`. Split out from [`GreetdBackend::connect`] so it
/// can be tested without mutating the process environment, which is racy
/// under a parallel test runner.
fn socket_path(var: Option<OsString>) -> Result<PathBuf, String> {
    match var {
        // An empty value would resolve to the current directory and produce
        // a baffling error much later; reject it where the cause is obvious.
        Some(value) if !value.is_empty() => Ok(PathBuf::from(value)),
        Some(_) => {
            Err("GREETD_SOCK is set but empty; greetd did not start this process".to_string())
        }
        None => Err("GREETD_SOCK is not set; this greeter must be started by greetd".to_string()),
    }
}

/// The request's variant name — the only part of a request that may be
/// logged.
fn variant_name(request: &Request) -> &'static str {
    match request {
        Request::CreateSession { .. } => "create_session",
        Request::PostAuthMessageResponse { .. } => "post_auth_message_response",
        Request::StartSession { .. } => "start_session",
        Request::CancelSession => "cancel_session",
    }
}

fn log_request(name: &str) {
    eprintln!("greetd: {name}");
}

/// The codec error's variant, with no payload.
fn error_kind(err: &greetd_ipc::codec::Error) -> &'static str {
    match err {
        greetd_ipc::codec::Error::Serialization(_) => "serialization error",
        greetd_ipc::codec::Error::Io(_) => "i/o error",
        greetd_ipc::codec::Error::Eof => "end of stream",
    }
}

/// Maps one greetd response onto a [`Step`].
fn map_response(response: Response) -> Step {
    match response {
        Response::AuthMessage {
            auth_message_type,
            auth_message,
        } => match auth_message_type {
            AuthMessageType::Visible => Step::Prompt {
                secret: false,
                text: auth_message,
            },
            AuthMessageType::Secret => Step::Prompt {
                secret: true,
                text: auth_message,
            },
            AuthMessageType::Info => Step::Info(auth_message),
            AuthMessageType::Error => Step::Error(auth_message),
        },
        Response::Success => Step::Success,
        // `auth_error` is not fatal to the greeter, but it *is* fatal to the
        // session: another `respond` cannot continue it. greetd still holds
        // it, though, and refuses a fresh `create_session` until it gets a
        // `cancel_session`, which the reveal machine sends.
        Response::Error {
            error_type: ErrorType::AuthError,
            description,
        } => Step::Failed(description),
        // A general error keeps greetd's own description, which is written
        // by greetd and never echoes anything the user typed.
        Response::Error {
            error_type: ErrorType::Error,
            description,
        } => Step::Unavailable(description),
    }
}

/// Zeroizes the password copy a [`Request::PostAuthMessageResponse`] holds,
/// if any. A no-op for every other variant.
///
/// **L-1** (docs/REVIEW-v0.1.md): pulled out of [`round_trip`] so there is
/// exactly one place doing this, called from **both** of that function's exits
/// — the early return on a retired socket, and the original post-write site.
/// Before this, only the second call site existed, so a `respond` that found
/// the socket already retired dropped its plain `String` copy of the password
/// unwiped.
fn wipe(request: &mut Request) {
    if let Request::PostAuthMessageResponse {
        response: Some(secret),
    } = request
    {
        secret.zeroize();
    }
}

/// Writes one request, reads one response, maps it. `socket` is what the
/// mutex guards; the caller keeps it locked across the pair.
async fn round_trip(socket: &mut Option<UnixStream>, mut request: Request) -> Step {
    let name = variant_name(&request);

    let Some(stream) = socket.as_mut() else {
        // L-1: this early return must wipe too — see `wipe`'s doc comment.
        wipe(&mut request);
        return Step::Unavailable(NOT_CONNECTED.to_string());
    };

    log_request(name);
    let written = request.write_to(stream).await;

    // Wipe the password copy the wire type forced us to make, before
    // anything can go wrong with the result above. This runs on the error
    // path too, which is the point: an early `return` must not be able to
    // skip it.
    wipe(&mut request);
    drop(request);

    if let Err(err) = written {
        eprintln!("greetd: {name} failed to send: {}", error_kind(&err));
        // The framing is no longer trustworthy — retire the stream so no
        // later reply can be paired with the wrong request.
        *socket = None;
        return Step::Unavailable(TRANSPORT_FAILED.to_string());
    }

    match Response::read_from(stream).await {
        Ok(response) => map_response(response),
        Err(err) => {
            eprintln!("greetd: {name} got no reply: {}", error_kind(&err));
            *socket = None;
            Step::Unavailable(TRANSPORT_FAILED.to_string())
        }
    }
}

impl Backend for GreetdBackend {
    fn create_session(&self, username: String) -> StepFuture {
        self.request(Request::CreateSession { username })
    }

    fn respond(&self, response: Option<Password>) -> StepFuture {
        // The password is copied out of its zeroizing buffer here because
        // the wire type owns a plain `String`; `round_trip` wipes that copy
        // as soon as it has been written. The `Password` itself is dropped
        // at the end of this statement, which zeroizes the original.
        let response = response.map(|password| password.expose().to_string());
        self.request(Request::PostAuthMessageResponse { response })
    }

    fn cancel_session(&self) -> StepFuture {
        self.request(Request::CancelSession)
    }

    fn start_session(&self, cmd: Vec<String>, env: Vec<String>) -> StepFuture {
        self.request(Request::StartSession { cmd, env })
    }
}

impl GreetdBackend {
    /// Hands back a future that performs one round trip. Nothing is sent
    /// until it is polled — `Backend`'s methods are called from inside
    /// iced's synchronous `update` and must not block it.
    ///
    /// Its place in the queue for the socket is taken **now**, though.
    /// tokio's mutex serves waiters in the order in which they were first
    /// polled, and iced runs every request as its own task on a pool of
    /// threads, where a later task can be polled first. A cancel that overtook
    /// the `create_session` it is for would miss that session, and greetd
    /// would keep it. So this function does the first poll itself, and the
    /// order on the wire is the order of the calls.
    fn request(&self, request: Request) -> StepFuture {
        let mut lock: Pin<Box<dyn Future<Output = OwnedMutexGuard<_>> + Send>> =
            Box::pin(Arc::clone(&self.socket).lock_owned());

        // A waker is how a future asks to be polled again. This poll needs
        // none (`noop`): it either gets the lock at once, or joins the queue.
        // The `await` below polls again with the task's own waker, and finds
        // the lock ready if it was granted in between.
        let first_poll = lock.as_mut().poll(&mut Context::from_waker(Waker::noop()));

        Box::pin(async move {
            let mut socket = match first_poll {
                Poll::Ready(guard) => guard,
                Poll::Pending => lock.await,
            };
            // `socket` is the lock guard, and lives until this block ends: it
            // is held across the write *and* the read. See the module docs.
            round_trip(&mut socket, request).await
        })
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

    use super::*;
    use crate::fake_server::{self, Config, Scenario, StartRequest};
    use std::time::{Duration, Instant};
    use tokio::net::UnixListener;

    const PASSWORD: &str = "hunter2";

    fn password() -> Option<Password> {
        Some(Password::new(PASSWORD.to_string()))
    }

    async fn backend_for(cfg: Config) -> (fake_server::testing::FakeServer, GreetdBackend) {
        let server = fake_server::testing::start(cfg);
        let backend = GreetdBackend::connect_at(&server.path)
            .await
            .expect("connect to the fake greetd");
        (server, backend)
    }

    fn prompt(text: &str) -> Step {
        Step::Prompt {
            secret: true,
            text: text.to_string(),
        }
    }

    // ---- $GREETD_SOCK -----------------------------------------------------

    #[test]
    fn an_unset_greetd_sock_names_the_variable_in_the_error() {
        let err = socket_path(None).expect_err("no socket variable");
        assert!(err.contains("GREETD_SOCK"), "{err}");
    }

    #[test]
    fn an_empty_greetd_sock_is_rejected_rather_than_used() {
        let err = socket_path(Some(OsString::from(""))).expect_err("empty socket variable");
        assert!(err.contains("GREETD_SOCK"), "{err}");
    }

    #[test]
    fn a_set_greetd_sock_becomes_the_socket_path() {
        assert_eq!(
            socket_path(Some(OsString::from("/run/greetd.sock"))).expect("a path"),
            PathBuf::from("/run/greetd.sock")
        );
    }

    #[tokio::test]
    async fn connecting_to_a_missing_socket_is_an_error_not_a_panic() {
        let missing = fake_server::testing::temp_socket_path();
        let err = GreetdBackend::connect_at(&missing)
            .await
            .expect_err("a socket that is not there");
        assert!(err.contains(&missing.display().to_string()), "{err}");
    }

    // ---- The conversation -------------------------------------------------

    #[tokio::test]
    async fn a_correct_password_walks_prompt_then_success() {
        let (_server, backend) =
            backend_for(fake_server::testing::instant(Scenario::PasswordOk)).await;

        assert_eq!(
            backend.create_session("jordan".to_string()).await,
            prompt("Password:")
        );
        assert_eq!(backend.respond(password()).await, Step::Success);
    }

    #[tokio::test]
    async fn a_wrong_password_is_a_failed_step_carrying_pams_wording() {
        let (_server, backend) =
            backend_for(fake_server::testing::instant(Scenario::PasswordOk)).await;

        backend.create_session("jordan".to_string()).await;
        let step = backend
            .respond(Some(Password::new("not-the-password".to_string())))
            .await;

        match step {
            Step::Failed(description) => {
                assert!(
                    description.contains("Authentication failure"),
                    "{description}"
                )
            }
            other => panic!("expected Step::Failed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_failed_session_blocks_the_next_one_until_it_is_cancelled() {
        let (_server, backend) =
            backend_for(fake_server::testing::instant(Scenario::PasswordWrong)).await;

        assert_eq!(
            backend.create_session("jordan".to_string()).await,
            prompt("Password:")
        );
        assert!(matches!(backend.respond(password()).await, Step::Failed(_)));

        // The session cannot continue after `auth_error`: answering again
        // only repeats the error.
        assert!(matches!(backend.respond(password()).await, Step::Failed(_)));

        // greetd still holds it, so it refuses a new one. This is why the
        // reveal machine cancels every login that greetd ends with an error.
        assert_eq!(
            backend.create_session("jordan".to_string()).await,
            Step::Unavailable("a session is already being configured".to_string())
        );
        assert_eq!(backend.cancel_session().await, Step::Success);
        assert_eq!(
            backend.create_session("jordan".to_string()).await,
            prompt("Password:")
        );
    }

    #[tokio::test]
    async fn the_expired_password_chain_maps_every_auth_message_type() {
        let (_server, backend) =
            backend_for(fake_server::testing::instant(Scenario::ExpiredPassword)).await;

        assert_eq!(
            backend.create_session("jordan".to_string()).await,
            prompt("Password:")
        );
        assert_eq!(
            backend.respond(password()).await,
            Step::Info("You are required to change your password immediately".to_string())
        );
        // An info message is acked with no response at all.
        assert_eq!(backend.respond(None).await, prompt("Current password:"));
        assert_eq!(backend.respond(password()).await, prompt("New password:"));
        assert_eq!(
            backend.respond(password()).await,
            prompt("Retype new password:")
        );
        assert_eq!(backend.respond(password()).await, Step::Success);
    }

    #[tokio::test]
    async fn a_fingerprint_info_message_is_acked_and_then_succeeds() {
        let (_server, backend) =
            backend_for(fake_server::testing::instant(Scenario::FingerprintInfo)).await;

        assert_eq!(
            backend.create_session("jordan".to_string()).await,
            Step::Info("Place your finger on the reader".to_string())
        );
        assert_eq!(backend.respond(None).await, Step::Success);
    }

    #[tokio::test]
    async fn a_greetd_side_error_is_unavailable_and_keeps_its_description() {
        let (_server, backend) =
            backend_for(fake_server::testing::instant(Scenario::GreetdError)).await;

        match backend.create_session("jordan".to_string()).await {
            Step::Unavailable(description) => {
                assert!(
                    description.contains("unable to create session"),
                    "{description}"
                )
            }
            other => panic!("expected Step::Unavailable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn start_session_hands_over_the_command_and_environment() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cfg = Config {
            start_tx: Some(tx),
            ..fake_server::testing::instant(Scenario::PasswordOk)
        };
        let (_server, backend) = backend_for(cfg).await;

        backend.create_session("jordan".to_string()).await;
        backend.respond(password()).await;

        let step = backend
            .start_session(
                vec!["niri-session".to_string()],
                vec!["XDG_SESSION_DESKTOP=niri".to_string()],
            )
            .await;

        assert_eq!(step, Step::Success);
        assert_eq!(
            rx.recv().await,
            Some(StartRequest {
                cmd: vec!["niri-session".to_string()],
                env: vec!["XDG_SESSION_DESKTOP=niri".to_string()],
            })
        );
    }

    #[tokio::test]
    async fn cancel_session_is_acknowledged() {
        let (_server, backend) =
            backend_for(fake_server::testing::instant(Scenario::PasswordOk)).await;

        backend.create_session("jordan".to_string()).await;
        assert_eq!(backend.cancel_session().await, Step::Success);
    }

    // ---- Timing and concurrency ------------------------------------------

    #[tokio::test]
    async fn a_slow_server_produces_the_same_steps_after_the_wait() {
        // The real `slow` scenario waits five seconds per reply. The delay
        // is configuration, not a hard-coded sleep, so the test can assert
        // the wait actually happens without paying for it.
        let cfg = Config {
            scenario: Scenario::Slow,
            reply_delay: Duration::from_millis(60),
            info_delay: Duration::ZERO,
            ..Config::default()
        };
        let (_server, backend) = backend_for(cfg).await;

        let started = Instant::now();
        assert_eq!(
            backend.create_session("jordan".to_string()).await,
            prompt("Password:")
        );
        assert_eq!(backend.respond(password()).await, Step::Success);
        assert!(
            started.elapsed() >= Duration::from_millis(120),
            "both replies should have been held back, took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn a_cancel_racing_a_pending_respond_is_serialised_not_interleaved() {
        // The cancel race (`docs/ARCHITECTURE.md`, "Reveal state machine"):
        // the 30 s idle timeout can fire `cancel_session` while a `respond` is
        // still in flight. The mutex must make the cancel wait rather than
        // write into the middle of the other exchange — if it did not, the two
        // replies would be paired with the wrong requests and this test would
        // see them swapped.
        let cfg = Config {
            scenario: Scenario::PasswordOk,
            reply_delay: Duration::from_millis(40),
            ..Config::default()
        };
        let (_server, backend) = backend_for(cfg).await;

        backend.create_session("jordan".to_string()).await;

        let (responded, cancelled) =
            tokio::join!(backend.respond(password()), backend.cancel_session());

        assert_eq!(responded, Step::Success);
        assert_eq!(cancelled, Step::Success);
    }

    #[tokio::test]
    async fn requests_reach_greetd_in_the_order_they_were_made_not_polled() {
        // iced runs each request as its own task on a pool of threads, so a
        // later one can be polled first. If the cancel overtook the answer
        // here, greetd would get an answer to a session that is gone, and in
        // the same way a cancel could miss the `create_session` it is for.
        let (_server, backend) =
            backend_for(fake_server::testing::instant(Scenario::PasswordOk)).await;
        backend.create_session("jordan".to_string()).await;

        let respond = backend.respond(password());
        let cancel = backend.cancel_session();
        // `join!` polls its arguments from first to last.
        let (cancelled, responded) = tokio::join!(cancel, respond);

        assert_eq!(responded, Step::Success, "the cancel overtook the answer");
        assert_eq!(cancelled, Step::Success);
    }

    // ---- Transport failure ------------------------------------------------

    #[tokio::test]
    async fn a_socket_closed_mid_conversation_is_unavailable_and_retires_the_stream() {
        let path = fake_server::testing::temp_socket_path();
        let listener = UnixListener::bind(&path).expect("bind");

        // A server that accepts and immediately hangs up: the write may well
        // succeed into the kernel buffer, and the read then hits EOF. That
        // is the "socket closes mid-read" case.
        let hangup = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                drop(stream);
            }
        });

        let backend = GreetdBackend::connect_at(&path).await.expect("connect");
        let first = backend.create_session("jordan".to_string()).await;
        assert_eq!(first, Step::Unavailable(TRANSPORT_FAILED.to_string()));

        // The stream has been retired: the next call does not touch the
        // socket at all, and says something different.
        let second = backend.cancel_session().await;
        assert_eq!(second, Step::Unavailable(NOT_CONNECTED.to_string()));

        hangup.abort();
        let _ = std::fs::remove_file(&path);
    }

    // ---- Mapping ----------------------------------------------------------

    #[test]
    fn every_response_variant_maps_to_its_step() {
        assert_eq!(
            map_response(Response::AuthMessage {
                auth_message_type: AuthMessageType::Visible,
                auth_message: "Verification code:".to_string(),
            }),
            Step::Prompt {
                secret: false,
                text: "Verification code:".to_string()
            }
        );
        assert_eq!(
            map_response(Response::AuthMessage {
                auth_message_type: AuthMessageType::Secret,
                auth_message: "Password:".to_string(),
            }),
            Step::Prompt {
                secret: true,
                text: "Password:".to_string()
            }
        );
        assert_eq!(
            map_response(Response::AuthMessage {
                auth_message_type: AuthMessageType::Info,
                auth_message: "Insert your token".to_string(),
            }),
            Step::Info("Insert your token".to_string())
        );
        assert_eq!(
            map_response(Response::AuthMessage {
                auth_message_type: AuthMessageType::Error,
                auth_message: "Your password will expire soon".to_string(),
            }),
            Step::Error("Your password will expire soon".to_string())
        );
        assert_eq!(map_response(Response::Success), Step::Success);
        assert_eq!(
            map_response(Response::Error {
                error_type: ErrorType::AuthError,
                description: "nope".to_string(),
            }),
            Step::Failed("nope".to_string())
        );
        assert_eq!(
            map_response(Response::Error {
                error_type: ErrorType::Error,
                description: "broken".to_string(),
            }),
            Step::Unavailable("broken".to_string())
        );
    }

    #[test]
    fn request_variant_names_are_the_wire_names_and_carry_no_body() {
        let named = [
            (
                Request::CreateSession {
                    username: "jordan".to_string(),
                },
                "create_session",
            ),
            (
                Request::PostAuthMessageResponse {
                    response: Some(PASSWORD.to_string()),
                },
                "post_auth_message_response",
            ),
            (
                Request::StartSession {
                    cmd: vec!["niri-session".to_string()],
                    env: vec![],
                },
                "start_session",
            ),
            (Request::CancelSession, "cancel_session"),
        ];

        for (request, expected) in named {
            let name = variant_name(&request);
            assert_eq!(name, expected);
            assert!(
                !name.contains(PASSWORD) && !name.contains("jordan"),
                "a variant name must carry no body: {name}"
            );
        }
    }

    // ---- L-1 (docs/REVIEW-v0.1.md): the password wipe -------------------

    #[test]
    fn wipe_clears_a_post_auth_message_responses_password_copy() {
        let mut request = Request::PostAuthMessageResponse {
            response: Some(PASSWORD.to_string()),
        };

        wipe(&mut request);

        match request {
            Request::PostAuthMessageResponse {
                response: Some(secret),
            } => {
                // `zeroize::Zeroize`'s `String` impl clears the backing
                // `Vec`'s length to 0 as part of wiping it (see that
                // crate's `impl Zeroize for Vec`), so an emptied string is
                // the one externally observable proof the wipe ran —
                // `round_trip`'s own callers cannot inspect freed memory.
                assert!(secret.is_empty(), "the password copy must be wiped");
            }
            other => panic!("wipe must not change the request's shape: {other:?}"),
        }
    }

    #[test]
    fn wipe_leaves_every_other_request_untouched() {
        // `wipe` must be a no-op for every request that carries no
        // password — in particular it must never panic on `None` or on a
        // variant with no `response` field at all. `Request` has no
        // `PartialEq` (it is `greetd_ipc`'s own type), so each case is
        // checked by destructuring rather than `assert_eq!`.
        let mut create = Request::CreateSession {
            username: "jordan".to_string(),
        };
        wipe(&mut create);
        match create {
            Request::CreateSession { username } => assert_eq!(username, "jordan"),
            other => panic!("wipe changed the request's shape: {other:?}"),
        }

        let mut no_answer = Request::PostAuthMessageResponse { response: None };
        wipe(&mut no_answer);
        match no_answer {
            Request::PostAuthMessageResponse { response } => {
                assert!(response.is_none());
            }
            other => panic!("wipe changed the request's shape: {other:?}"),
        }

        let mut cancel = Request::CancelSession;
        wipe(&mut cancel);
        assert!(matches!(cancel, Request::CancelSession));
    }

    #[tokio::test]
    async fn a_response_to_a_retired_socket_is_reported_unavailable_without_panicking() {
        // The shape L-1 fixes: `round_trip`'s early return on a socket
        // already taken out of service used to skip the wipe entirely.
        // The wipe itself is not observable from outside this function
        // (the request is dropped with it) — `wipe_clears_a_post_auth_
        // message_responses_password_copy` above is what actually proves
        // the zeroize runs. This test pins the surrounding shape: a
        // password-bearing request against a retired socket must still
        // resolve to `Step::Unavailable`, on the early-return path just
        // the same as the transport-error path.
        let request = Request::PostAuthMessageResponse {
            response: Some(PASSWORD.to_string()),
        };

        let step = round_trip(&mut None, request).await;

        assert_eq!(step, Step::Unavailable(NOT_CONNECTED.to_string()));
    }
}
