//! The greeter's top-right battery readout, fed by UPower over D-Bus.
//!
//! A trimmed port of saola-panel's `modules::battery`: the zbus→iced bridge
//! pattern (an async worker owns the D-Bus proxy and pushes snapshots through
//! an `iced::stream` channel; the UI thread never touches D-Bus) is identical,
//! but the *rendering* follows `docs/ARCHITECTURE.md`'s Battery decision
//! (shown when present; glyph and percentage; accent-colored while charging):
//! where the panel went icon-only (2026-08-01) and moved the percentage into
//! its popover, the greeter has no popover to put it in, so both the leveled
//! glyph ([`midgard::icon::battery_icon`]) and the bare `NN%` render
//! inline.
//!
//! The panel's proxy also tracks `time_to_empty`/`time_to_full`/
//! `energy_rate` for its popover's duration and wattage labels; none of
//! that is read here, so this module's copy of the proxy trait only
//! declares the three properties [`Battery::view`] actually needs
//! (`percentage`, `state`, `is_present`) rather than carrying fields this
//! crate has nowhere to show.
//!
//! # Design language
//!
//! `interaction.accent_text` is reserved for the *live* state — charging —
//! (`docs/ARCHITECTURE.md`, "Decisions", Battery row), and even then it's a
//! small accent, not a flood; everything else is a plain `text.primary`
//! glyph and label. No third treatment, no green/red battery colors. If no
//! battery is present — or UPower isn't on the bus at all — the module
//! renders nothing and the greeter carries on (the same "quiet until proven
//! otherwise" contract [`Battery::default`] gives the panel's copy).

use iced::futures::channel::mpsc;
use iced::futures::stream::{self, StreamExt};
use iced::futures::{SinkExt, Stream};
use iced::widget::{row, text, Space};
use iced::{Center, Element, Subscription};
use midgard::convert::{ui_font_regular, ColorExt};
use midgard::icon::{battery_icon, icon};
use midgard::theme::TypeRole;
use midgard::{Chrome, Theme};
use zbus::Connection;

/// The battery module's own message type, nested into `main.rs`'s outer
/// `Message` enum as `Message::Battery(battery::Message)`.
#[derive(Debug, Clone)]
pub enum Message {
    Updated(Battery),
}

/// UPower's `State` value for "charging" (the only state that earns the
/// accent color — everything else is "at rest", `text.primary`).
const UPOWER_STATE_CHARGING: u32 = 1;

/// A zbus proxy for UPower's aggregate battery.
///
/// See saola-panel's `modules::battery` for the fuller teaching note on the
/// `#[zbus::proxy]` macro and why `DisplayDevice` (UPower's composite "the
/// battery as the UI should show it" object) means this crate never has to
/// enumerate individual devices. This copy declares only the three
/// properties [`Battery::view`] reads.
#[zbus::proxy(
    interface = "org.freedesktop.UPower.Device",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower/devices/DisplayDevice"
)]
trait UPowerDevice {
    /// Charge level, 0.0–100.0.
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<f64>;

    /// Charging state: 1 = charging, 2 = discharging (other values exist —
    /// unknown/empty/fully-charged — and all count as "at rest" here).
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;

    /// Whether a battery is physically present (false on desktops).
    #[zbus(property)]
    fn is_present(&self) -> zbus::Result<bool>;
}

/// Battery module state: the last snapshot the D-Bus worker pushed through
/// [`Message::Updated`]. This module *must* cache — reading D-Bus during
/// `view` would block the UI thread.
///
/// `Default` is the boot state: `present: false`, i.e. "no battery known
/// yet", so the readout stays hidden until UPower actually reports one.
/// That makes "no battery", "UPower missing", and "worker hasn't reported
/// yet" all render identically: as nothing.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Battery {
    /// Charge level, 0.0–100.0 (as UPower reports it).
    percentage: f64,
    /// True while on AC and charging — the module's "live" state, and the
    /// only thing that earns the accent color.
    charging: bool,
    /// False when there is no battery (or none known yet) — renders
    /// nothing.
    present: bool,
}

impl Battery {
    /// A reading for the tests that draw the screens, which have no UPower.
    #[cfg(test)]
    pub(crate) fn discharging(percentage: f64) -> Self {
        Battery {
            percentage,
            charging: false,
            present: true,
        }
    }

    /// Renders the leveled battery glyph plus its `NN%` label, or nothing
    /// at all when no battery is present (`Space::new()` with no size is a
    /// zero-area widget — the row simply closes up around it).
    pub fn view(&self, theme: &Theme) -> Element<'_, Message> {
        if !self.present {
            return Space::new().into();
        }

        // Accent color while charging (live), `text.primary` at rest — see
        // the module doc comment's "Design language". The bolt glyph
        // ([`battery_icon`]) already tells the state apart on shape alone,
        // so the accent is reinforcement, not the only signal.
        let ground = theme.ground(Chrome::Shell);
        let color = if self.charging {
            ground.interaction.accent_text
        } else {
            ground.text.primary
        }
        .into_iced();

        row![
            icon(
                theme,
                battery_icon(self.percentage, self.charging),
                theme.sizes.icon_bar,
                color,
            ),
            text(format!("{:.0}%", self.percentage))
                .font(ui_font_regular(theme))
                .size(theme.typography.role(TypeRole::Bar).size)
                .color(color),
        ]
        .align_y(Center)
        .spacing(theme.sizes.pill_gap)
        .into()
    }

    /// The battery's D-Bus feed as an iced subscription. See saola-panel's
    /// `modules::battery::Battery::subscription` for the full teaching note
    /// on why `Subscription::run` takes a plain function pointer (its
    /// identity is what lets iced recognize the already-running worker
    /// across repeated `subscription()` calls, instead of spawning a new
    /// one every time).
    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::run(battery_stream)
    }
}

/// Builds the async stream the subscription runs: a channel whose sending
/// half is owned by the D-Bus worker future. See saola-panel's identical
/// helper for the full teaching note on the `iced::stream::channel` bridge
/// and why only plain `Battery` values (not the connection or proxy) ever
/// cross to the UI side.
fn battery_stream() -> impl Stream<Item = Message> {
    iced::stream::channel(8, async |mut sender: mpsc::Sender<Message>| {
        // Any D-Bus failure — no system bus, UPower not on it, a property
        // read failing — lands here. Report "no battery" so the module
        // hides, and let the worker end quietly: the greeter keeps running.
        if watch_upower(&mut sender).await.is_err() {
            let _ = sender.send(Message::Updated(Battery::default())).await;
        }
    })
}

/// The worker proper: connect, read once, then re-read and push a snapshot
/// on every property change, forever.
async fn watch_upower(sender: &mut mpsc::Sender<Message>) -> zbus::Result<()> {
    // System bus: hardware services (UPower, iwd, ...) live there, not on
    // the per-user session bus.
    let connection = Connection::system().await?;
    let proxy = UPowerDeviceProxy::new(&connection).await?;

    // One merged "something changed" stream — see the panel's identical
    // worker for why each `receive_*_changed` stream is mapped to `()`
    // before merging (only the *fact* of a change matters; the snapshot
    // below re-reads everything).
    let mut changed = {
        let percentage = proxy.receive_percentage_changed().await;
        let state = proxy.receive_state_changed().await;
        let present = proxy.receive_is_present_changed().await;
        stream::select(
            percentage.map(|_| ()),
            stream::select(state.map(|_| ()), present.map(|_| ())),
        )
    };

    loop {
        // Property reads are served from zbus's local cache once it's
        // warm, so this "re-read everything" is cheap.
        let snapshot = Battery {
            percentage: proxy.percentage().await?,
            charging: is_charging(proxy.state().await?),
            present: proxy.is_present().await?,
        };

        // A send error means the receiving side is gone (the subscription
        // was dropped) — stop quietly rather than erroring.
        if sender.send(Message::Updated(snapshot)).await.is_err() {
            return Ok(());
        }

        // Park until any watched property changes, then loop and re-read.
        if changed.next().await.is_none() {
            return Ok(());
        }
    }
}

/// UPower `State` → is the battery charging? (1 = charging.) Everything
/// else — discharging (2), unknown (0), fully-charged (4), ... — is "at
/// rest": only *live* gets the accent color.
///
/// Pure function, unit-tested below; the D-Bus plumbing above is not.
fn is_charging(state: u32) -> bool {
    state == UPOWER_STATE_CHARGING
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_upower_state_charging_is_live() {
        assert!(is_charging(1)); // charging
        assert!(!is_charging(0)); // unknown
        assert!(!is_charging(2)); // discharging
        assert!(!is_charging(4)); // fully charged: plugged in, but not live
    }

    #[test]
    fn default_battery_renders_nothing() {
        // `view` early-returns on `!self.present`; `Default`'s `present:
        // false` is what makes "no battery", "UPower missing", and "worker
        // hasn't reported yet" all render identically, per the struct's
        // doc comment.
        assert!(!Battery::default().present);
    }
}
