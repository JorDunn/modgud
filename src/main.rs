//! saola-greeter: a greetd frontend for the Saola desktop environment.
//!
//! Stage 1 is crate skeleton only — there is no window yet. Every module
//! below is a stub; see each module's doc comment for its eventual role
//! (per `PLAN.md`'s module map) and `.claude/handoffs/handoff_stage_1.*.md`
//! for what Stage 2 picks up.
//!
//! Until the real iced app lands, running this binary is a no-op that
//! reports its own version and exits non-zero — there is deliberately no
//! zero-exit path here. PLAN.md's exit-code invariant ("exit 0 only from
//! `Starting` after `Step::Success`; every other exit non-zero") starts
//! being enforced from the very first commit, not bolted on later.
// Stage 2 landed `backend` and `greetd` in full, but `main.rs` is still the
// Stage 1 placeholder, so nothing in the *non-test* build constructs a
// `GreetdBackend` or a `Password` yet. These two allows replace Stage 1's
// crate-level `#![allow(dead_code)]`; **Stage 3 deletes them** when `boot()`
// builds the `Arc<dyn Backend>`.
#[allow(dead_code)]
mod backend;
mod config;
#[allow(dead_code)]
mod greetd;
mod modules;
mod state_file;
mod wallpaper;

/// The scripted greetd server (`src/bin/fake-greetd.rs`). Compiled into this
/// binary **only under `cfg(test)`** so `greetd.rs`'s tests can drive a real
/// socket conversation, and so the shipped greeter carries no scripted-auth
/// code at all. The `fake-greetd` binary pulls the same file in with
/// `#[path = "../fake_server.rs"]`.
#[cfg(test)]
mod fake_server;

fn main() {
    eprintln!("saola-greeter {}", env!("CARGO_PKG_VERSION"));
    std::process::exit(1);
}
