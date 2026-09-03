//! `/etc/saola/greeter.kdl` (override: `$SAOLA_GREETER_CONFIG`) — the
//! greeter's own configuration file.
//!
//! Port of saola-lockscreen's `config.rs`: parsed by hand with the `kdl`
//! crate (no serde derive), rather than deriving a deserializer — see the
//! lockscreen's/panel's `config.rs` for the established pattern and its
//! reasoning. Eventual knobs per PLAN.md's binding decisions table:
//! `wallpaper`, `show_sessions`, `session_command`, `show_user_list`,
//! `hide_users`, `failure_delay`.
