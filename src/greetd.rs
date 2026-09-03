//! `GreetdBackend` — the real `backend::Backend` implementation.
//!
//! Holds one `tokio::sync::Mutex<UnixStream>` at `$GREETD_SOCK`; each
//! `Backend` method writes one `greetd_ipc::Request`, reads one
//! `greetd_ipc::Response` (via the `tokio-codec` framing), and maps it onto
//! `backend::Step`. Exactly one greetd request is in flight at a time. Logs
//! request *variant names* only — never prompt responses (PLAN.md's
//! security invariants).
