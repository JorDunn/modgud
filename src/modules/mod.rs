//! Per-surface and per-subsystem modules, mirroring saola-lockscreen's and
//! saola-panel's `modules/` pattern (a state struct, `view(&Theme) ->
//! Element`, a `subscription()` where a module needs to tick).
//!
//! `clock` and `battery` landed in Stage 3, `users` in Stage 4, and
//! `focus` + `reveal` (the reveal state machine — see PLAN.md's "Reveal
//! state machine" section, binding) in Stage 5. PLAN.md's module map lists
//! the remaining members later stages add: `power` (Stage 6), `keyboard`
//! (Stage 6) and `session` (Stage 7).

pub mod battery;
pub mod clock;
pub mod focus;
pub mod reveal;
pub mod users;
