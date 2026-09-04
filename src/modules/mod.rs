//! Per-surface and per-subsystem modules, mirroring saola-lockscreen's and
//! saola-panel's `modules/` pattern (a state struct, `view(&Theme) ->
//! Element`, a `subscription()` where a module needs to tick).
//!
//! `clock` and `battery` landed in Stage 3, `users` in Stage 4, and
//! `focus` + `reveal` (the reveal state machine — see PLAN.md's "Reveal
//! state machine" section, binding) in Stage 5. `power` and `keyboard`
//! land in Stage 6. PLAN.md's module map lists the one remaining member a
//! later stage adds: `session` (Stage 7).

pub mod battery;
pub mod clock;
pub mod focus;
pub mod keyboard;
pub mod power;
pub mod reveal;
pub mod users;
