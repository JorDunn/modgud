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
#![allow(dead_code)] // Stage 1 stubs are unused until later stages wire them up.

mod backend;
mod config;
mod greetd;
mod modules;
mod state_file;
mod wallpaper;

fn main() {
    eprintln!("saola-greeter {}", env!("CARGO_PKG_VERSION"));
    std::process::exit(1);
}
