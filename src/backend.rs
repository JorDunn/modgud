//! The `Backend` trait, `Step`, and `Password` — the greetd conversation
//! surface the reveal state machine (`modules::reveal`) drives.
//!
//! PLAN.md's "Backend trait and Step (binding)" section is the source of
//! truth for the shapes that land here in Stage 2: `Step::{Prompt, Info,
//! Error, Success, Failed, Unavailable}`, `StepFuture`, and a `Backend`
//! trait (`create_session`, `respond`, `cancel_session`, `start_session`)
//! implemented by `greetd::GreetdBackend` and, behind `cfg(test)`, a
//! `FakeBackend`. `Password` wraps a `zeroize::Zeroizing<String>` with a
//! hand-written, redacting `Debug` impl — no password content ever reaches
//! a log or a derived `Debug`.
