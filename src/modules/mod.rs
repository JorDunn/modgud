//! Per-surface and per-subsystem modules, mirroring saola-lockscreen's and
//! saola-panel's `modules/` pattern (a state struct, `view(&Theme) ->
//! Element`, a `subscription()` where a module needs to tick).
//!
//! `docs/ARCHITECTURE.md` has the module map, and the rules for `reveal` under
//! "Reveal state machine" (binding).

pub mod battery;
pub mod clock;
pub mod focus;
pub mod keyboard;
pub mod notices;
pub mod power;
pub mod reveal;
pub mod session;
pub mod users;
