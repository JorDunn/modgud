//! Per-surface and per-subsystem modules, mirroring saola-lockscreen's and
//! saola-panel's `modules/` pattern (a state struct, `view(&Theme) ->
//! Element`, a `subscription()` where a module needs to tick).
//!
//! Empty at Stage 1. PLAN.md's module map lists the eventual members:
//! `clock`, `battery`, `power`, `users`, `session`, `keyboard`, `focus`,
//! and `reveal` (the reveal state machine — see PLAN.md's "Reveal state
//! machine" section, binding).
