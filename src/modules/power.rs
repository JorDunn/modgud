//! The top-right power cluster: shutdown/reboot/suspend over logind D-Bus,
//! and the two-step confirm that guards them (PLAN.md's Stage 6, Architecture
//! module map: "login1 PowerOff/Reboot/Suspend via zbus; confirm-within-3s").
//!
//! # Where the three actions actually run
//!
//! Every call goes through `org.freedesktop.login1.Manager` on the *system*
//! bus — the same bus `modules::battery` talks to for UPower, for the same
//! reason: shutdown/reboot/suspend are hardware-adjacent, session-independent
//! operations, not something scoped to this process's login session. Unlike
//! the battery module there is no persistent worker here: each action is a
//! single one-shot method call, so [`execute`] opens a fresh connection, asks,
//! and drops it — a subscription would be the wrong shape for something that
//! happens at most a few times per boot.
//!
//! **`interactive = false` on every call** (PLAN.md, binding): the greeter
//! has no desktop session of its own for logind to pop a polkit
//! authentication dialog into, so an interactive request would just hang.
//! Authorization instead comes from `contrib/polkit/50-saola-greeter.rules`
//! (also this stage), which grants the `greeter` user these three actions
//! outright. **That rule is never installed by this crate** (`CLAUDE.md`'s
//! sudo rule) and is therefore unverified by anything in this repository —
//! nested-niri testing runs as Jordan, not `greeter`, so a call that
//! succeeds there proves nothing about polkit's real-greeter behavior. See
//! this stage's handoff for the exact smoke-test procedure.
//!
//! # The two-step confirm
//!
//! [`Confirm`] is arm-and-expire state, held by `modules::reveal::Reveal`
//! (not here — the confirm is *when* a click means something, which is the
//! reveal machine's job, same as every other timeout in this crate).
//! `modules::reveal` constructs one via [`Confirm::arm`] on a button's first
//! activation and checks [`Confirm::is_expired`] on every later message; a
//! second activation on the *same* action inside [`CONFIRM_WINDOW`] is what
//! actually produces `reveal::Effect::Power`. See that module's
//! `activate_power` for the state machine this type serves.
//!
//! # The icons: embedded locally, not from `saola-theme`
//!
//! `saola_theme::icon::Icon` (pinned at `saola-theme-v0.13.0`) has no
//! `Power`/`RotateCw`/`Moon` variants — they were requested upstream
//! 2026-09-03 alongside `UserRound` (PLAN.md's Stage 6 bullet 1) but the
//! pinned tag predates that request. [`LocalIcon`] is the interim: three
//! Lucide assets under `assets/icons/`, authored with the theme's own
//! `stroke-width="2.75"`/`fill="none"`/`24×24 viewBox` conventions (see
//! `tests::every_local_asset_matches_the_theme_stroke_convention`) so they
//! are visually indistinguishable from a real `saola_theme::icon::Icon` once
//! one exists. **TODO(saola-theme)**: once `Icon::Power`/`RotateCw`/`Moon`
//! ship, delete `LocalIcon`, `local_icon`, and `assets/icons/{power,
//! rotate-cw,moon}.svg`, and change [`cluster_item`] to call
//! `saola_theme::icon::icon` directly — the reason it cannot today (a
//! closed enum this crate cannot extend) is the whole reason this module
//! exists in its current shape.
//!
//! [`cluster_item`] otherwise reimplements `saola_theme::widget::
//! bare_icon_item`'s exact recipe (style guide's "bare-icon menu": ivory at
//! 55% at rest, full terracotta hovered/selected, one reserved caption slot
//! per item) byte-for-byte, using [`saola_theme::widget::role`]/[`Emphasis`]
//! for the tint the same way the original does — the *only* thing this
//! module reimplements is the glyph source.

use std::time::{Duration, Instant};

use iced::widget::svg::{Handle, Style as SvgStyle};
use iced::widget::{button, column, container, svg, text, Space, Svg};
use iced::{Center, Color, Element, Fill};
use saola_theme::convert::{ui_font_regular, ColorExt};
use saola_theme::widget::{role, Emphasis};
use saola_theme::{style, Surface, Theme};
use zbus::Connection;

// ---------------------------------------------------------------------------
// PowerAction
// ---------------------------------------------------------------------------

/// The three logind actions §7's power cluster offers.
///
/// **Moved here from `modules::focus`** (Stage 5's handoff): that module
/// needed the type for `FocusTarget::Power` before this one existed, but
/// owns none of its behaviour. `focus.rs` now imports it from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    PowerOff,
    Reboot,
    Suspend,
}

/// Every action, in the order the cluster draws them (PLAN.md: "shutdown/
/// reboot/suspend").
pub const ALL: [PowerAction; 3] = [
    PowerAction::PowerOff,
    PowerAction::Reboot,
    PowerAction::Suspend,
];

impl PowerAction {
    /// The "one shared label" caption (style guide §7) while the button is
    /// merely hovered or keyboard-focused — not yet armed.
    pub fn label(self) -> &'static str {
        match self {
            PowerAction::PowerOff => "Shut down",
            PowerAction::Reboot => "Restart",
            PowerAction::Suspend => "Suspend",
        }
    }

    /// PLAN.md's own wording: "shows 'Click again to shut down' (etc.)" —
    /// the caption once [`Confirm::arm`] has fired for this action.
    pub fn confirm_copy(self) -> &'static str {
        match self {
            PowerAction::PowerOff => "Click again to shut down",
            PowerAction::Reboot => "Click again to restart",
            PowerAction::Suspend => "Click again to suspend",
        }
    }

    /// The verb form for [`execute`]'s failure line ("Could not shut
    /// down: …").
    fn verb(self) -> &'static str {
        match self {
            PowerAction::PowerOff => "shut down",
            PowerAction::Reboot => "restart",
            PowerAction::Suspend => "suspend",
        }
    }

    fn glyph(self) -> LocalIcon {
        match self {
            PowerAction::PowerOff => LocalIcon::Power,
            PowerAction::Reboot => LocalIcon::RotateCw,
            PowerAction::Suspend => LocalIcon::Moon,
        }
    }
}

// ---------------------------------------------------------------------------
// The two-step confirm
// ---------------------------------------------------------------------------

/// How long a first click/Enter stays armed before it must be repeated
/// (PLAN.md: "executes on a second click or Enter within 3 s").
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(3);

/// The shortest gap between arming and confirming that counts as two
/// deliberate acts (**Stage 10, M-1**: docs/REVIEW-v0.1.md). One Enter
/// keypress reaches `modules::reveal::Reveal::update` **twice** while a
/// text field still holds iced's own focus — once from `main.rs`'s global
/// key listener, once from the field's own `on_submit` (see
/// `modules::reveal::event_to_message`'s doc comment) — microseconds
/// apart. A human's second, deliberate press is tens of milliseconds later
/// at the very least, so this gap absorbs the double-delivery without
/// touching the two-click UX §7 asks for.
pub const MIN_CONFIRM_GAP: Duration = Duration::from_millis(250);

/// One action, armed and waiting for a repeat. Held by `modules::reveal::
/// Reveal` as `Option<Confirm>` — `None` means no button is armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Confirm {
    pub action: PowerAction,
    armed_at: Instant,
}

impl Confirm {
    /// Arms `action`, starting the countdown from `now`.
    pub fn arm(action: PowerAction, now: Instant) -> Self {
        Confirm {
            action,
            armed_at: now,
        }
    }

    /// Whether [`CONFIRM_WINDOW`] has run out since [`Self::arm`].
    pub fn is_expired(&self, now: Instant) -> bool {
        now.duration_since(self.armed_at) >= CONFIRM_WINDOW
    }

    /// Whether at least [`MIN_CONFIRM_GAP`] has passed since [`Self::arm`]
    /// — **Stage 10, M-1**. `modules::reveal::activate_power` requires this
    /// before honouring a second activation, so iced's own double-delivery
    /// of one Enter keypress cannot both arm and confirm a power action.
    pub fn is_ripe(&self, now: Instant) -> bool {
        now.duration_since(self.armed_at) >= MIN_CONFIRM_GAP
    }
}

// ---------------------------------------------------------------------------
// logind, over D-Bus
// ---------------------------------------------------------------------------

/// A zbus proxy for the three logind calls this cluster needs. See
/// saola-panel's `modules::battery` for the fuller teaching note on
/// `#[zbus::proxy]`; this one declares methods, not properties, since a
/// power action has no state to watch.
#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Login1Manager {
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
}

/// Runs one power action for real. `Ok(())` means logind accepted the
/// request (for `PowerOff`/`Reboot` this process may not live long enough to
/// see anything after that — the compositor tears down around it). `Err`
/// carries a message safe to show under the cluster (`modules::reveal`'s
/// `power_error` — see that field's doc comment); it never contains
/// anything the user typed, only zbus's/logind's own wording, so it needs no
/// redaction the way `backend::Password` does.
///
/// **Never call this against a real system from a test or a nested-niri
/// dev run** — see this module's doc comment and `CLAUDE.md`'s nested-niri
/// rule. Nothing in this crate's test suite does.
pub async fn execute(action: PowerAction) -> Result<(), String> {
    let connection = Connection::system()
        .await
        .map_err(|err| dbus_failure(action, &err))?;
    let proxy = Login1ManagerProxy::new(&connection)
        .await
        .map_err(|err| dbus_failure(action, &err))?;

    let result = match action {
        PowerAction::PowerOff => proxy.power_off(false).await,
        PowerAction::Reboot => proxy.reboot(false).await,
        PowerAction::Suspend => proxy.suspend(false).await,
    };
    result.map_err(|err| dbus_failure(action, &err))
}

fn dbus_failure(action: PowerAction, err: &zbus::Error) -> String {
    format!("Could not {}: {err}", action.verb())
}

// ---------------------------------------------------------------------------
// Rendering — the bare-icon cluster item
// ---------------------------------------------------------------------------

/// The three Lucide glyphs this cluster needs that `saola-theme-v0.13.0`
/// does not yet ship. See this module's doc comment's "TODO(saola-theme)".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalIcon {
    Power,
    RotateCw,
    Moon,
}

impl LocalIcon {
    fn bytes(self) -> &'static [u8] {
        match self {
            LocalIcon::Power => include_bytes!("../../assets/icons/power.svg"),
            LocalIcon::RotateCw => include_bytes!("../../assets/icons/rotate-cw.svg"),
            LocalIcon::Moon => include_bytes!("../../assets/icons/moon.svg"),
        }
    }
}

/// Builds a sized, tinted `Svg` for a [`LocalIcon`] — the same shape as
/// `saola_theme::icon::icon`, over a locally-embedded asset instead of the
/// theme's closed `Icon` enum. See that function's doc comment for exactly
/// how `color` reaches the pixels (this mirrors it verbatim).
fn local_icon<'a>(kind: LocalIcon, size: f32, color: Color) -> Svg<'a> {
    svg(Handle::from_memory(kind.bytes()))
        .width(size)
        .height(size)
        .style(move |_theme, _status| SvgStyle { color: Some(color) })
}

/// One power button in the top-right cluster, styled per style guide's
/// "bare-icon menu" recipe — see this module's doc comment for why this
/// reimplements `saola_theme::widget::bare_icon_item` instead of calling it.
///
/// `emphasized` covers both of style guide's "hovered or selected": the
/// caller passes `true` when this action currently holds the focus ring
/// *or* is the one [`Confirm`] has armed, so a button that was clicked and
/// then left (mouse moved away, keyboard elsewhere) still reads as "waiting
/// for a second click" rather than fading back to 55%.
pub fn cluster_item<'a, M: Clone + 'a>(
    t: &Theme,
    action: PowerAction,
    caption: &'a str,
    emphasized: bool,
    on_press: Option<M>,
) -> Element<'a, M> {
    let tint = if emphasized {
        role(t, Surface::Ink, Emphasis::Live)
    } else {
        t.on_ink.tertiary.into_iced()
    };
    let label: Element<'a, M> = if emphasized {
        text(caption)
            .font(ui_font_regular(t))
            .size(t.typography.size.secondary)
            .color(tint)
            .into()
    } else {
        Space::new().into()
    };
    let content = column![
        local_icon(action.glyph(), t.sizes.icon_bare, tint),
        container(label)
            .width(Fill)
            .height(t.sizes.grid_tile_label)
            .align_x(Center)
            .align_y(Center),
    ]
    .align_x(Center)
    .spacing(t.sizes.gap_tight);

    button(content)
        .style(style::button::bare_icon(t))
        .on_press_maybe(on_press)
        .into()
}

#[cfg(test)]
mod tests {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and this crate's stricter verify command enforces that
    // with `-D clippy::unwrap_used -D clippy::expect_used` over
    // `--all-targets`. A test is not a runtime path — see every other test
    // module in this crate for the identical allow and rationale.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn t0() -> Instant {
        Instant::now()
    }

    // ---- Confirm expiry (a table, per this stage's task list) --------

    #[test]
    fn a_fresh_confirm_is_not_expired() {
        let now = t0();
        let confirm = Confirm::arm(PowerAction::PowerOff, now);
        assert!(!confirm.is_expired(now));
    }

    #[test]
    fn a_confirm_is_still_live_one_tick_before_the_window_closes() {
        let now = t0();
        let confirm = Confirm::arm(PowerAction::PowerOff, now);
        assert!(!confirm.is_expired(now + CONFIRM_WINDOW - Duration::from_millis(1)));
    }

    #[test]
    fn a_confirm_expires_exactly_at_the_window_boundary() {
        // `>=`, not `>`: the boundary itself must already read as expired,
        // matching the failure-delay countdown's own "never say 0 s" logic
        // in `modules::reveal` (a boundary that read as "still live" would
        // let a very fast re-click land after logind was already free to
        // treat the session as gone).
        let now = t0();
        let confirm = Confirm::arm(PowerAction::PowerOff, now);
        assert!(confirm.is_expired(now + CONFIRM_WINDOW));
    }

    #[test]
    fn a_confirm_stays_expired_well_past_the_window() {
        let now = t0();
        let confirm = Confirm::arm(PowerAction::Suspend, now);
        assert!(confirm.is_expired(now + CONFIRM_WINDOW * 10));
    }

    #[test]
    fn every_action_carries_its_own_confirm_correctly() {
        let now = t0();
        for action in ALL {
            let confirm = Confirm::arm(action, now);
            assert_eq!(confirm.action, action);
            assert!(!confirm.is_expired(now));
            assert!(confirm.is_expired(now + CONFIRM_WINDOW));
        }
    }

    // ---- M-1 (docs/REVIEW-v0.1.md): the minimum arm-to-confirm gap -----

    #[test]
    fn a_freshly_armed_confirm_is_not_yet_ripe() {
        // This is the exact shape M-1 found: iced delivers one Enter
        // keypress as two `Message::Submitted`s, microseconds apart. The
        // first arms; the second must not be able to confirm.
        let now = t0();
        let confirm = Confirm::arm(PowerAction::PowerOff, now);
        assert!(!confirm.is_ripe(now));
    }

    #[test]
    fn a_confirm_is_not_ripe_one_tick_before_the_minimum_gap() {
        let now = t0();
        let confirm = Confirm::arm(PowerAction::PowerOff, now);
        assert!(!confirm.is_ripe(now + MIN_CONFIRM_GAP - Duration::from_millis(1)));
    }

    #[test]
    fn a_confirm_becomes_ripe_exactly_at_the_minimum_gap() {
        let now = t0();
        let confirm = Confirm::arm(PowerAction::PowerOff, now);
        assert!(confirm.is_ripe(now + MIN_CONFIRM_GAP));
    }

    #[test]
    fn a_confirm_stays_ripe_well_past_the_minimum_gap() {
        let now = t0();
        let confirm = Confirm::arm(PowerAction::Reboot, now);
        assert!(confirm.is_ripe(now + CONFIRM_WINDOW));
    }

    // ---- Copy ----------------------------------------------------------

    #[test]
    fn every_action_has_distinct_label_and_confirm_copy() {
        for action in ALL {
            assert_ne!(action.label(), action.confirm_copy());
            assert!(action.confirm_copy().starts_with("Click again to "));
        }
    }

    #[test]
    fn failure_copy_names_the_action_and_the_underlying_error() {
        // `dbus_failure` is exercised directly rather than through
        // `execute` — connecting to a real system bus is exactly what
        // this module's doc comment (and `CLAUDE.md`'s nested-niri rule)
        // says a test must never do.
        let err = zbus::Error::Failure("no bus".to_string());
        assert_eq!(
            dbus_failure(PowerAction::PowerOff, &err),
            "Could not shut down: no bus"
        );
        assert_eq!(
            dbus_failure(PowerAction::Reboot, &err),
            "Could not restart: no bus"
        );
        assert_eq!(
            dbus_failure(PowerAction::Suspend, &err),
            "Could not suspend: no bus"
        );
    }

    // ---- Local icon assets ---------------------------------------------

    /// Same convention `saola_theme::icon`'s own asset tests enforce on
    /// its bundled set (`every_asset_bakes_in_the_theme_stroke_width`,
    /// `every_asset_is_a_24x24_svg`) — applied here so these three
    /// interim assets are visually indistinguishable from a real
    /// `saola_theme::icon::Icon` once one exists to replace them.
    #[test]
    fn every_local_asset_matches_the_theme_stroke_convention() {
        for kind in [LocalIcon::Power, LocalIcon::RotateCw, LocalIcon::Moon] {
            let source = std::str::from_utf8(kind.bytes())
                .unwrap_or_else(|_| panic!("{kind:?}'s asset is not valid UTF-8"));
            assert!(
                source.contains("viewBox=\"0 0 24 24\""),
                "{kind:?}'s asset is not a 24x24 viewBox"
            );
            assert!(
                source.contains("stroke-width=\"2.75\""),
                "{kind:?}'s asset is missing stroke-width=\"2.75\""
            );
            assert!(
                source.contains("fill=\"none\""),
                "{kind:?}'s asset should be an unfilled outline (fill=\"none\")"
            );
        }
    }
}
