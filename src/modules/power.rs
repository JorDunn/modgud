//! The top-right power cluster: shutdown/reboot/suspend over logind D-Bus, and
//! the two-step confirm that guards them (`docs/ARCHITECTURE.md`, "Decisions",
//! Power row).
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
//! **`interactive = false` on every call** (binding): the greeter has no
//! desktop session of its own for logind to pop a polkit authentication dialog
//! into, so an interactive request would just hang. logind allows these
//! actions for the active greeter session without any rule of ours: in a
//! virtual machine, with `contrib/polkit/50-midgard-greeter.rules` removed and
//! the machine restarted, polkit allowed power-off, reboot, suspend and
//! their `-multiple-sessions` forms, because the greeter's session was active
//! and local (<https://github.com/MidgardDesktop/modgud/issues/7>). The rule, which
//! grants the `greeter` user the same actions outright, is still shipped.
//! Nested-niri testing runs as Jordan, not `greeter`, so a call that succeeds
//! there says nothing about the greeter's own authorization.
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
//! # The icons and the item recipe come from `libmidgard`
//!
//! [`cluster_item`] is a thin wrapper over `midgard::widget::bare_icon_item`
//! (style guide §8 "Bare-icon menu": `text.tertiary` at rest,
//! `interaction.accent_text` when hovered or chosen, one reserved label block
//! per item) that only maps a
//! [`PowerAction`] to its glyph and documents what "emphasized" means for this
//! cluster.
//!
//! Each item is a fixed 84 px square, so its caption has room for two lines
//! of about 11 characters. The library cuts anything longer and ends it in
//! `…`, so every caption here is written to fit; a test below checks that.
//!

use std::time::{Duration, Instant};

use iced::Element;
use midgard::icon::Icon;
use midgard::widget::bare_icon_item;
use midgard::{Chrome, Theme};
use zbus::Connection;

// ---------------------------------------------------------------------------
// PowerAction
// ---------------------------------------------------------------------------

/// The three logind actions §7's power cluster offers.
///
/// Owned here, not in `modules::focus`: that module names the type in
/// `FocusTarget::Power`, but owns none of its behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    PowerOff,
    Reboot,
    Suspend,
}

/// Every action, in the order the cluster draws them.
pub const ALL: [PowerAction; 3] = [
    PowerAction::PowerOff,
    PowerAction::Reboot,
    PowerAction::Suspend,
];

impl PowerAction {
    /// The label under the button (style guide §8, "Bare-icon menu") while
    /// the button is merely hovered or keyboard-focused — not yet armed.
    pub fn label(self) -> &'static str {
        match self {
            PowerAction::PowerOff => "Shut down",
            PowerAction::Reboot => "Restart",
            PowerAction::Suspend => "Suspend",
        }
    }

    /// "Click again to restart" (etc.) — the caption once [`Confirm::arm`]
    /// has fired for this action. "Turn off", not "shut down": the second
    /// line has room for 11 characters and "to shut down" is 12.
    pub fn confirm_copy(self) -> &'static str {
        match self {
            PowerAction::PowerOff => "Click again to turn off",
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

    /// The theme glyph for this action. `RotateCw` for reboot is the
    /// theme's own choice: `RotateCcw` is the undo glyph, and a reboot is a
    /// fresh start, not a step back.
    fn glyph(self) -> Icon {
        match self {
            PowerAction::PowerOff => Icon::Power,
            PowerAction::Reboot => Icon::RotateCw,
            PowerAction::Suspend => Icon::Moon,
        }
    }
}

// ---------------------------------------------------------------------------
// The two-step confirm
// ---------------------------------------------------------------------------

/// How long a first click/Enter stays armed before it must be repeated
/// (`docs/ARCHITECTURE.md`, "Decisions", Power row).
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(3);

/// The shortest gap between arming and confirming that counts as two
/// deliberate acts (**M-1**: docs/REVIEW-v0.1.md). One Enter keypress reaches
/// `modules::reveal::Reveal::update` **twice** while a text field still holds
/// iced's own focus — once from `main.rs`'s global key listener, once from the
/// field's own `on_submit` (see `modules::reveal::event_to_message`'s doc
/// comment) — microseconds apart. A human's second, deliberate press is tens
/// of milliseconds later at the very least, so this gap absorbs the
/// double-delivery without touching the two-click UX §7 asks for.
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

    /// Whether at least [`MIN_CONFIRM_GAP`] has passed since [`Self::arm`] —
    /// **M-1**. `modules::reveal::activate_power` requires this before
    /// honouring a second activation, so iced's own double-delivery of one
    /// Enter keypress cannot both arm and confirm a power action.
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

/// One power button in the top-right cluster: `midgard::widget::
/// bare_icon_item` over this action's glyph.
///
/// `emphasized` is what the theme calls `hovered`, widened to cover both of
/// style guide §8's "hovered" and "chosen": the caller passes `true` when this
/// action is the keyboard's current choice *or* is the one [`Confirm`] has
/// armed, so a button that was clicked and then left (mouse moved away,
/// keyboard elsewhere) still reads as "waiting for a second click" rather
/// than fading back to the resting `text.tertiary` tint.
///
/// `focused` draws the theme's focus ring. A ring alone shows no caption, so
/// the caller passes `emphasized` with it.
pub fn cluster_item<'a, M: Clone + 'a>(
    t: &Theme,
    action: PowerAction,
    caption: &'a str,
    emphasized: bool,
    focused: bool,
    on_press: Option<M>,
) -> Element<'a, M> {
    bare_icon_item(
        t,
        Chrome::Shell,
        action.glyph(),
        caption,
        emphasized,
        focused,
        on_press,
    )
}

#[cfg(test)]
mod tests {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and this crate's stricter verify command enforces that
    // with `-D clippy::unwrap_used -D clippy::expect_used` over
    // `--all-targets`. A test is not a runtime path — see every other test
    // module in this crate for the identical allow and rationale.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation, Tree};
    use iced::advanced::{layout, Layout};
    use iced::{Rectangle, Size};
    use midgard::theme::Mode;

    use super::*;

    fn t0() -> Instant {
        Instant::now()
    }

    // ---- Confirm expiry (a table) -------------------------------------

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

    /// Every piece of text a laid-out widget draws. iced hands each `text`
    /// widget's content to `Operation::text`, so this reads what is really on
    /// screen, after the library has cut a caption that is too long.
    #[derive(Default)]
    struct DrawnText(Vec<String>);

    impl Operation for DrawnText {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, _bounds: Rectangle, text: &str) {
            self.0.push(text.to_string());
        }
    }

    /// Lays one button out with the software renderer, which needs no
    /// display, and returns its caption with line breaks as spaces.
    fn drawn_caption(theme: &Theme, action: PowerAction, caption: &str) -> String {
        let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            iced::Font::DEFAULT,
            iced::Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("the software renderer needs no display");

        let mut item: Element<'_, ()> = cluster_item(theme, action, caption, true, true, Some(()));
        let mut tree = Tree::new(item.as_widget());
        let limits = layout::Limits::new(Size::ZERO, Size::new(800.0, 600.0));
        let node = item.as_widget_mut().layout(&mut tree, &renderer, &limits);

        let mut drawn = DrawnText::default();
        item.as_widget_mut()
            .operate(&mut tree, Layout::new(&node), &renderer, &mut drawn);
        drawn.0.join(" ").replace('\n', " ")
    }

    #[test]
    fn every_caption_fits_its_button_without_being_cut() {
        for theme in [Theme::classic(Mode::Dark), Theme::index(Mode::Dark)] {
            for action in ALL {
                for caption in [action.label(), action.confirm_copy()] {
                    assert_eq!(drawn_caption(&theme, action, caption), caption);
                }
            }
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
}
