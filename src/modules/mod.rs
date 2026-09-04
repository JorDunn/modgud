//! Per-surface and per-subsystem modules, mirroring saola-lockscreen's and
//! saola-panel's `modules/` pattern (a state struct, `view(&Theme) ->
//! Element`, a `subscription()` where a module needs to tick).
//!
//! `clock` and `battery` land in Stage 3, `users` in Stage 4. PLAN.md's
//! module map lists the remaining members later stages add: `power`,
//! `session`, `keyboard`, `focus`, and `reveal` (the reveal state machine —
//! see PLAN.md's "Reveal state machine" section, binding).

pub mod battery;
pub mod clock;
pub mod users;
