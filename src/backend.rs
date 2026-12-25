//! The `Backend` trait, `Step`, and `Password` — the greetd conversation
//! surface the reveal state machine (`modules::reveal`) drives.
//!
//! `docs/ARCHITECTURE.md`, "Backend contract" (binding), describes every shape
//! in this file. The real implementation is [`crate::greetd::GreetdBackend`];
//! [`FakeBackend`] (test-only) replays a scripted `VecDeque<Step>` so the
//! state machine can be unit-tested without a socket.
//!
//! # Why a boxed future instead of `async fn` in the trait
//!
//! `Reveal` holds an `Arc<dyn Backend>` so tests can swap the real backend
//! for [`FakeBackend`]. Rust allows `async fn` in traits, but a trait with
//! one is not *dyn-compatible*, so it could not be used behind `dyn`.
//! Boxing the future ([`StepFuture`]) is the standard price for that — the
//! same trade saola-lockscreen's `auth::Authenticator` makes.
//!
//! iced's `update` is synchronous and must return immediately, so a
//! `Backend` method never does the work: it hands back a ready-to-run future
//! that `main.rs` feeds to `iced::Task::perform`.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use zeroize::Zeroizing;

// ---------------------------------------------------------------------------
// Password
// ---------------------------------------------------------------------------

/// A password buffer that zeroes itself when dropped.
///
/// `Zeroizing<String>` overwrites the buffer before freeing it, so every
/// `Password` that goes out of scope wipes itself with no explicit call.
/// Deliberately does **not** derive `Debug` — see the hand-written impl.
///
/// Constructed by `modules::reveal`'s answer field (one per keystroke,
/// each replacement zeroizing the last) and consumed by
/// [`Backend::respond`].
#[derive(Clone)]
pub struct Password(Zeroizing<String>);

impl Password {
    /// Wraps a freshly-typed value. The `String` is *moved* in, so its
    /// allocation becomes this `Password`'s and is covered by the zeroing
    /// `Drop` from here on.
    pub fn new(value: String) -> Self {
        Password(Zeroizing::new(value))
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The bytes to hand to greetd. `pub(crate)` and named `expose` rather
    /// than `as_str` so the one legitimate call site
    /// (`greetd::round_trip`, building `Request::PostAuthMessageResponse`)
    /// reads as a deliberate act. Nothing else in this crate may read a
    /// password back out.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// What the answer field renders. A second accessor rather than a wider
    /// [`Self::expose`] (the name is saola-lockscreen's): the two call sites
    /// have different justifications — one writes the bytes to greetd's
    /// socket, the other hands them to a `text_input` that draws them masked —
    /// and keeping them separate keeps `grep` honest about which is which.
    pub(crate) fn displayable(&self) -> &str {
        &self.0
    }
}

impl Default for Password {
    /// The empty password — what a cleared field resets to.
    fn default() -> Self {
        Password(Zeroizing::new(String::new()))
    }
}

/// Redacted. `reveal::Message` carries a `Password` and `main.rs`'s
/// top-level `Message` has a `Debug` impl that iced's tracing and devtools
/// can and do format. This impl is what makes that safe.
impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not even the length: that is a real, if small, leak.
        f.write_str("Password(<redacted>)")
    }
}

/// Compares *content*, for tests only — so a test can assert "the buffer was
/// cleared". Not constant-time and does not need to be: it compares two
/// buffers this process already owns, never a secret against a guess.
impl PartialEq for Password {
    fn eq(&self, other: &Self) -> bool {
        *self.0 == *other.0
    }
}

// ---------------------------------------------------------------------------
// Step
// ---------------------------------------------------------------------------

/// One reply from greetd, already mapped out of the wire protocol.
///
/// Binding shape (`docs/ARCHITECTURE.md`, "Backend contract"). Contains no
/// secrets: every string here comes from greetd, never from the user's
/// keystrokes, so deriving `Debug` is safe and the state machine's messages
/// can be logged.
///
/// `modules::reveal`'s state machine is the only consumer: every variant is
/// matched in `Reveal::update`, and `main.rs` routes each reply back to it
/// as `reveal::Message::Step`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// `auth_message` of type `visible` or `secret` — a question to put to
    /// the user. `secret` decides whether the field masks its input.
    Prompt { secret: bool, text: String },
    /// `auth_message` of type `info`. Not a question: the UI shows it and
    /// immediately acks with `Effect::Respond(None)`.
    Info(String),
    /// `auth_message` of type `error`. Also not a question, also acked with
    /// `Effect::Respond(None)` — this is PAM chatter, not a dead session.
    Error(String),
    /// The request succeeded. After `create_session`/`respond` this means
    /// the session is ready to `start_session`; after `start_session` it
    /// means greetd will launch the session once this process exits.
    Success,
    /// `error_type: auth_error` — authentication failed. The session cannot
    /// continue, so `respond` is no longer valid, but **greetd still holds
    /// it**: it refuses a new `create_session` until it gets a
    /// `cancel_session`, which the reveal machine sends after every error.
    Failed(String),
    /// `error_type: error`, a transport or codec failure, or no socket at
    /// all. The session cannot continue, though greetd may still hold it,
    /// and the greeter cannot assume the socket still works.
    Unavailable(String),
}

/// The future a [`Backend`] method hands back. Boxed and dynamically
/// dispatched so `Backend` stays dyn-compatible — see the module docs.
pub type StepFuture = Pin<Box<dyn Future<Output = Step> + Send + 'static>>;

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

/// One greetd conversation.
///
/// `Send + Sync + 'static` because `Reveal` holds this behind an `Arc` and
/// the futures it produces are handed to iced's executor, which may poll
/// them on any thread.
///
/// Every method takes `&self`, never `&mut self`: the real implementation
/// serialises itself internally on a `tokio::sync::Mutex`, which is what
/// keeps "exactly one request in flight" true even when the state machine
/// fires a `cancel_session` while a `respond` is still awaiting its reply.
///
/// Requests must reach greetd in the order in which these methods are
/// called, whatever order the futures are polled in: a cancel has to follow
/// the request it cancels.
///
/// `main.rs`'s `Greeter::boot` constructs an `Arc<dyn Backend>` from
/// `GreetdBackend::connect`; `Greeter::converse` is the only place a method
/// below is ever called, and it is reached only from a `reveal::Effect`.
pub trait Backend: Send + Sync + 'static {
    /// Start a login attempt for `username`. **Must not block** — this is
    /// called from inside iced's `update`, on the UI thread.
    fn create_session(&self, username: String) -> StepFuture;

    /// Answer the last auth message. `None` acks an `info`/`error` message
    /// that asked nothing. The [`Password`] is taken by value and zeroized
    /// as soon as the request has been written to the socket, on every path
    /// including errors.
    fn respond(&self, response: Option<Password>) -> StepFuture;

    /// Abandon the session under configuration, also one whose login has
    /// already failed. Such a cancel may be answered with an error; greetd has
    /// released the session all the same. After a `start_session` that greetd
    /// accepted, it succeeds and does nothing.
    fn cancel_session(&self) -> StepFuture;

    /// Hand off: greetd runs `cmd` with `env` added to PAM's environment,
    /// once this process exits.
    fn start_session(&self, cmd: Vec<String>, env: Vec<String>) -> StepFuture;
}

// ---------------------------------------------------------------------------
// FakeBackend — test-only
// ---------------------------------------------------------------------------

#[cfg(test)]
pub use fake::{Call, FakeBackend};

#[cfg(test)]
mod fake {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// What a [`FakeBackend`] was asked to do. Deliberately **never**
    /// records the password itself — only whether one was supplied — so a
    /// test that dumps the call log cannot leak a fixture password into
    /// output that later becomes a habit on real code.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Call {
        CreateSession(String),
        Respond { secret: bool },
        CancelSession,
        StartSession { cmd: Vec<String>, env: Vec<String> },
    }

    /// A [`Backend`] that replays a scripted `VecDeque<Step>`.
    pub struct FakeBackend {
        script: Mutex<VecDeque<Step>>,
        calls: Mutex<Vec<Call>>,
    }

    impl FakeBackend {
        pub fn new(script: impl IntoIterator<Item = Step>) -> Self {
            FakeBackend {
                script: Mutex::new(script.into_iter().collect()),
                calls: Mutex::new(Vec::new()),
            }
        }

        /// The calls made so far, in order.
        pub fn calls(&self) -> Vec<Call> {
            match self.calls.lock() {
                Ok(calls) => calls.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        /// Records the call and pops the next scripted step. Recovers from
        /// a poisoned mutex instead of unwrapping: even in a test, a panic
        /// inside a future handed to an executor is a confusing failure, and
        /// this crate's habit is to have no panicking runtime paths at all.
        fn take(&self, call: Call) -> StepFuture {
            match self.calls.lock() {
                Ok(mut calls) => calls.push(call),
                Err(poisoned) => poisoned.into_inner().push(call),
            }

            let step = match self.script.lock() {
                Ok(mut script) => script.pop_front(),
                Err(poisoned) => poisoned.into_inner().pop_front(),
            };

            // An exhausted script is a test-authoring mistake, not a reason
            // to panic inside an executor: report it the way a dead socket
            // would, so the state machine under test still takes a defined
            // path and the assertion that fails names the real problem.
            let step = step
                .unwrap_or_else(|| Step::Unavailable("fake backend: script exhausted".to_string()));

            Box::pin(async move { step })
        }
    }

    impl Backend for FakeBackend {
        fn create_session(&self, username: String) -> StepFuture {
            self.take(Call::CreateSession(username))
        }

        fn respond(&self, response: Option<Password>) -> StepFuture {
            self.take(Call::Respond {
                secret: response.is_some(),
            })
        }

        fn cancel_session(&self) -> StepFuture {
            self.take(Call::CancelSession)
        }

        fn start_session(&self, cmd: Vec<String>, env: Vec<String>) -> StepFuture {
            self.take(Call::StartSession { cmd, env })
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// The fixture password every redaction test looks for. If any of these
    /// bytes reach a `Debug` rendering, the test fails.
    const SECRET: &str = "correct-horse-battery-staple";

    #[test]
    fn password_debug_is_redacted() {
        let rendered = format!("{:?}", Password::new(SECRET.to_string()));
        assert_eq!(rendered, "Password(<redacted>)");
        assert!(!rendered.contains(SECRET));
    }

    #[test]
    fn debug_of_a_derived_type_holding_a_password_is_redacted() {
        // The real risk is not `format!("{:?}", password)` — nobody writes
        // that — but a `#[derive(Debug)]` enclosing type doing it for free.
        // clippy's dead-code analysis deliberately ignores derived `Debug`
        // access when deciding whether a field is "read" (see its own
        // `-D dead-code` message), so both fields need an explicit allow
        // even though the derive is the entire point of this test.
        #[derive(Debug)]
        #[allow(dead_code)]
        struct Submitted {
            username: String,
            password: Password,
        }

        let rendered = format!(
            "{:?}",
            Submitted {
                username: "jordan".to_string(),
                password: Password::new(SECRET.to_string()),
            }
        );
        assert!(
            !rendered.contains(SECRET),
            "password leaked into Debug output: {rendered}"
        );
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn password_reports_emptiness() {
        assert!(Password::default().is_empty());
        assert!(!Password::new("x".to_string()).is_empty());
    }

    #[test]
    fn password_exposes_exactly_what_was_put_in() {
        assert_eq!(Password::new(SECRET.to_string()).expose(), SECRET);
    }

    #[test]
    fn passwords_compare_by_content() {
        assert_eq!(
            Password::new("a".to_string()),
            Password::new("a".to_string())
        );
        assert_ne!(
            Password::new("a".to_string()),
            Password::new("b".to_string())
        );
    }

    #[test]
    fn step_debug_is_safe_to_log() {
        // Step never carries user input, so it derives Debug; this pins that
        // the variants render usefully for the reveal machine's tracing.
        assert_eq!(
            format!(
                "{:?}",
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string()
                }
            ),
            r#"Prompt { secret: true, text: "Password:" }"#
        );
    }

    #[tokio::test]
    async fn fake_backend_replays_the_scripted_steps_in_order() {
        let backend = FakeBackend::new([
            Step::Prompt {
                secret: true,
                text: "Password:".to_string(),
            },
            Step::Success,
            Step::Success,
        ]);

        assert_eq!(
            backend.create_session("jordan".to_string()).await,
            Step::Prompt {
                secret: true,
                text: "Password:".to_string()
            }
        );
        assert_eq!(
            backend
                .respond(Some(Password::new(SECRET.to_string())))
                .await,
            Step::Success
        );
        assert_eq!(
            backend
                .start_session(vec!["niri-session".to_string()], vec![])
                .await,
            Step::Success
        );
    }

    #[tokio::test]
    async fn fake_backend_records_calls_without_the_password() {
        let backend = FakeBackend::new([Step::Success, Step::Success, Step::Success]);

        backend.create_session("jordan".to_string()).await;
        backend
            .respond(Some(Password::new(SECRET.to_string())))
            .await;
        backend.cancel_session().await;

        let calls = backend.calls();
        assert_eq!(
            calls,
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: true },
                Call::CancelSession,
            ]
        );
        assert!(
            !format!("{calls:?}").contains(SECRET),
            "password leaked into the fake backend's call log"
        );
    }

    #[tokio::test]
    async fn fake_backend_reports_unavailable_when_the_script_runs_out() {
        let backend = FakeBackend::new([]);
        assert!(matches!(
            backend.create_session("jordan".to_string()).await,
            Step::Unavailable(_)
        ));
    }

    #[tokio::test]
    async fn a_fake_backend_is_usable_behind_arc_dyn_backend() {
        // The whole reason `Backend`'s futures are boxed: `Reveal` holds an
        // `Arc<dyn Backend>`. If this stops compiling the trait has lost
        // dyn-compatibility.
        let backend: Arc<dyn Backend> = Arc::new(FakeBackend::new([Step::Success]));
        assert_eq!(backend.cancel_session().await, Step::Success);
    }
}
