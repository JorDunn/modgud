//! Wallpaper loading — a port of saola-lockscreen's `wallpaper.rs`.
//!
//! Decodes `wallpaper "/usr/share/saola/wallpaper.png"` (config-driven) to
//! RGBA8 itself, off the synchronous boot path, caching the result under
//! the greeter's state dir so a repeated boot doesn't re-decode. Painted at
//! rest behind `scrim(ScrimKind::LockRest)` / `scrim(ScrimKind::LockAwake)`
//! once the reveal machine wakes (PLAN.md's "Wallpaper" row).
