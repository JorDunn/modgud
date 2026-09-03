//! `/var/lib/saola-greeter/state.kdl` — `last-user` and
//! `last-session-started-at`.
//!
//! Read once in `boot()`; written in exactly one place, the reveal state
//! machine's `Effect::RecordStart` arm, atomically (tmp file + rename).
//! `last-session-started-at` backs the "Session ended unexpectedly" message
//! when a `start_session` handoff returns in under 60 s (PLAN.md's
//! "Handoff" row). The state directory itself is created by tmpfiles.d
//! (`0750 greeter greeter`), not by this crate.
