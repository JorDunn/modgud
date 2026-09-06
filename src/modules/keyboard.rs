//! The caps-lock heuristic and the XKB layout name (PLAN.md's Stage 6,
//! Architecture module map: "keyboard-lock heuristic + niri-ipc layout
//! name").
//!
//! # Why this module reads keystrokes `modules::reveal` never sees
//!
//! `modules::reveal::event_to_message` deliberately drops every key's
//! content (Stage 5's `the_wake_message_carries_no_key_content` test pins
//! this) — the reveal machine only ever learns *that* a key was pressed,
//! never *which* one. The caps-lock heuristic needs the opposite: the exact
//! [`iced::keyboard::Key`] and [`iced::keyboard::Modifiers`] of every
//! keypress, including every character typed into the password field. So
//! this module's [`Message::KeyEvent`] rides its **own**
//! `iced::event::listen_with` in `main.rs`'s subscription batch — a second,
//! independent listener, not a widened `reveal::Message` (Stage 5's
//! handoff, "Gotchas for Stage 6"). The two listeners see the same raw
//! events; they just extract different things from them, and neither one's
//! output ever crosses into the other's message type.
//!
//! **That means `KeyEvent` can carry a password character**, and iced logs
//! `Message`'s `Debug` output in its own tracing (the same reasoning
//! `main.rs`'s module doc comment gives for its hand-written `Debug`). So
//! [`Message`]'s `Debug` impl below is hand-written too, and redacts the
//! key exactly the way `backend::Password` and `reveal::Message::Changed`
//! do — see [`tests::key_event_debug_never_carries_the_key`].
//!
//! # The layout name
//!
//! Two niri-ipc calls, exactly as PLAN.md specifies rather than relying on
//! the event stream's own "full state up-front" guarantee (niri-ipc's own
//! `Request::EventStream` docs): a one-shot [`fetch_layouts`]
//! (`Request::KeyboardLayouts`) run once from `main.rs`'s `boot`, then
//! [`layout_stream`], a long-lived `EventStream` connection filtered to
//! `KeyboardLayoutsChanged`/`KeyboardLayoutSwitched`. Keeping them separate
//! makes the boot-time snapshot a plain, testable `async fn` rather than
//! "the first event off a stream that also carries everything else niri
//! reports" — and it means the layout name is on screen even if the event
//! stream connection is momentarily behind.
//!
//! No `$NIRI_SOCKET` (this crate's own `cargo test`, or any environment
//! that is not a niri session) is not an error: both paths return
//! `None`/end quietly, the same "absent-service rule" every zbus worker in
//! this crate already follows (`modules::battery`'s doc comment names it
//! first).
//!
//! Unlike saola-panel's `modules::niri` (`~/Developer/saola-panel/src/
//! modules/niri.rs:440-475`, the pattern this stage was pointed at), there
//! is only one consumer here and only one derived value, so this module
//! skips that file's shared-bridge machinery and its exponential
//! reconnect backoff — see [`RECONNECT_DELAY`]'s doc comment for why a
//! fixed delay is enough for a single-compositor process.

use std::ffi::OsStr;
use std::time::Duration;

use iced::futures::channel::mpsc;
use iced::futures::{SinkExt, Stream};
use iced::keyboard::{key::Named, Key, Modifiers};
use iced::widget::{text, Space};
use iced::{Element, Subscription};
use niri_ipc::socket::SOCKET_PATH_ENV;
use niri_ipc::{Event, KeyboardLayouts, Reply, Request, Response};
use saola_theme::convert::{ui_font_regular, ColorExt};
use saola_theme::Theme;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// How long [`layout_stream`] waits before retrying a lost or refused niri
/// connection. Fixed rather than saola-panel's exponential ladder
/// (`modules::niri::RECONNECT_BACKOFF_START`/`_MAX`): this crate's niri
/// instance *is* the compositor the greeter runs inside — if it is gone
/// there is no session left to reconnect to, so a gentle fixed poll costs
/// nothing extra a backoff would have saved.
const RECONNECT_DELAY: Duration = Duration::from_secs(5);

/// Keyboard module state: the caps-lock guess and the last known layout
/// configuration.
#[derive(Debug, Clone, Default)]
pub struct Keyboard {
    caps: bool,
    layouts: Option<KeyboardLayouts>,
}

/// The keyboard module's own message type, nested into `main.rs`'s outer
/// `Message` enum as `Message::Keyboard`.
#[derive(Clone)]
pub enum Message {
    /// One raw keypress, from `main.rs`'s own listener — see the module
    /// doc comment for why this is a second listener rather than a
    /// widened `reveal::Message`.
    KeyEvent { key: Key, modifiers: Modifiers },
    /// [`fetch_layouts`]'s boot-time `Task` resolved. `None` means no
    /// niri session was reachable (or niri answered something this
    /// module doesn't recognise) — the indicator just stays hidden.
    LayoutsLoaded(Option<KeyboardLayouts>),
    /// The configured layout set changed (a config reload).
    LayoutsChanged(KeyboardLayouts),
    /// The active layout switched, by index into the last-known set.
    LayoutSwitched(u8),
}

/// Hand-written — see the module doc comment. `KeyEvent` can carry a
/// password character; nothing else here is a secret.
impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Message::KeyEvent { .. } => f.write_str("KeyEvent(..)"),
            Message::LayoutsLoaded(layouts) => write!(f, "LayoutsLoaded({layouts:?})"),
            Message::LayoutsChanged(layouts) => write!(f, "LayoutsChanged({layouts:?})"),
            Message::LayoutSwitched(idx) => write!(f, "LayoutSwitched({idx})"),
        }
    }
}

impl Keyboard {
    pub fn update(&mut self, message: Message) {
        match message {
            Message::KeyEvent { key, modifiers } => {
                self.caps = next_caps(self.caps, &key, &modifiers);
            }
            Message::LayoutsLoaded(layouts) => self.layouts = layouts,
            Message::LayoutsChanged(layouts) => self.layouts = Some(layouts),
            Message::LayoutSwitched(idx) => {
                if let Some(layouts) = &mut self.layouts {
                    layouts.current_idx = idx;
                }
            }
        }
    }

    /// The active layout's XKB name, only when more than one is configured
    /// (PLAN.md: "shown only when more than one layout is configured") —
    /// a machine with a single layout has nothing worth naming.
    fn layout_name(&self) -> Option<&str> {
        let layouts = self.layouts.as_ref()?;
        if layouts.names.len() < 2 {
            return None;
        }
        layouts
            .names
            .get(usize::from(layouts.current_idx))
            .map(String::as_str)
    }

    /// "Caps Lock on" and/or the layout name, joined on one line. Renders
    /// nothing (a zero-size `Space`, matching `modules::battery`'s "quiet
    /// until proven otherwise" convention) when neither applies.
    ///
    /// **Rendered unconditionally by `main.rs`**, regardless of
    /// `Reveal::is_awake` — like `modules::power`'s cluster, and for the
    /// identical reason (Stage 5's handoff: "`Reveal::view` returns
    /// nothing at `Idle`... a caps-lock indicator that should show at rest
    /// cannot live inside it"). PLAN.md's own wording ("shown ... under
    /// the field") would hide it exactly when it matters most — before
    /// the first keystroke, when a wrongly-cased password is easiest to
    /// avoid — so this deliberately shows at rest too.
    pub fn view<'a, M: 'a>(&self, t: &Theme) -> Element<'a, M> {
        let copy = match (self.caps.then_some("Caps Lock on"), self.layout_name()) {
            (Some(caps), Some(layout)) => Some(format!("{caps} · {layout}")),
            (Some(caps), None) => Some(caps.to_string()),
            (None, Some(layout)) => Some(layout.to_string()),
            (None, None) => None,
        };
        match copy {
            Some(copy) => text(copy)
                .font(ui_font_regular(t))
                .size(t.typography.size.secondary)
                .color(t.on_ink.secondary.into_iced())
                .into(),
            None => Space::new().into(),
        }
    }

    /// The layout-change event stream. `Subscription::none()` never
    /// happens here — [`layout_stream`] itself is what goes quiet when
    /// there is no niri session to watch (see the module doc comment's
    /// absent-service rule), so this method always runs it.
    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::run(layout_stream)
    }
}

/// The caps-lock guess, folded forward one keypress: `Named::CapsLock`
/// flips it outright; a **cased** character infers it from whether the
/// letter's case agrees with Shift (PLAN.md: `caps = c.is_uppercase() !=
/// modifiers.shift()`); anything else (a digit, a function key, a
/// modifier held alone) leaves the guess exactly as it was — there is
/// nothing in those events to learn from.
///
/// **Stage 10, L-3** (docs/REVIEW-v0.1.md): the guard is `is_uppercase() ||
/// is_lowercase()`, not `is_alphabetic()`. `is_alphabetic()` is also true
/// for scripts with no case at all — Hebrew, Arabic, Devanagari, Thai, Han,
/// Hiragana/Katakana — where `is_uppercase()` is always `false`, so PLAN.md's
/// own formula reduced to `!modifiers.shift()`: "Caps Lock on" would appear
/// on the very first keystroke of any of those layouts and never clear,
/// since only a cased letter or a physical `CapsLock` press can change the
/// guess back. `is_uppercase`/`is_lowercase` are the Unicode
/// `Uppercase`/`Lowercase` properties, so a caseless letter now falls
/// through to "nothing to learn from this event" — the same answer digits
/// and function keys already get.
///
/// Pure function of its arguments — see `tests::CAPS_TABLE` for the case
/// table this stage's task list asks for.
fn next_caps(current: bool, key: &Key, modifiers: &Modifiers) -> bool {
    match key {
        Key::Named(Named::CapsLock) => !current,
        Key::Character(text) => match text.chars().next() {
            Some(ch) if ch.is_uppercase() || ch.is_lowercase() => {
                ch.is_uppercase() != modifiers.shift()
            }
            _ => current,
        },
        _ => current,
    }
}

/// One-shot: ask niri for the configured layouts right now
/// (`Request::KeyboardLayouts`). `None` on any failure — no
/// `$NIRI_SOCKET`, a refused connection, or a reply this module doesn't
/// recognise — per the module doc comment's absent-service rule.
pub async fn fetch_layouts() -> Option<KeyboardLayouts> {
    let socket_path = std::env::var_os(SOCKET_PATH_ENV)?;
    request_layouts(&socket_path).await
}

async fn request_layouts(socket_path: &OsStr) -> Option<KeyboardLayouts> {
    let stream = UnixStream::connect(socket_path).await.ok()?;
    let (reader, mut writer) = stream.into_split();

    let mut request = serde_json::to_string(&Request::KeyboardLayouts).ok()?;
    request.push('\n');
    writer.write_all(request.as_bytes()).await.ok()?;

    let mut line = String::new();
    BufReader::new(reader).read_line(&mut line).await.ok()?;
    match serde_json::from_str::<Reply>(&line).ok()? {
        Ok(Response::KeyboardLayouts(layouts)) => Some(layouts),
        _ => None,
    }
}

/// The long-lived event stream: connect, subscribe, forward every
/// `KeyboardLayoutsChanged`/`KeyboardLayoutSwitched` line, and — on any
/// disconnect that is not the subscription itself being dropped — wait
/// [`RECONNECT_DELAY`] and try again forever.
fn layout_stream() -> impl Stream<Item = Message> {
    iced::stream::channel(8, |mut sender: mpsc::Sender<Message>| async move {
        loop {
            let Some(socket_path) = std::env::var_os(SOCKET_PATH_ENV) else {
                // No niri session at all — nothing to watch, and (per the
                // absent-service rule) nothing worth retrying either.
                return;
            };
            match run_event_session(&socket_path, &mut sender).await {
                Ok(()) => tokio::time::sleep(RECONNECT_DELAY).await,
                // The channel itself is gone: the subscription was
                // dropped. Ending quietly here is what lets the
                // `iced::stream::channel` worker actually stop instead of
                // looping forever against a sender nothing reads from.
                Err(()) => return,
            }
        }
    })
}

/// One connection's worth of the niri event stream. `Ok(())` covers every
/// niri-side failure (refused connection, EOF, an unparsable line) — the
/// outer loop treats all of those the same way, by waiting and trying
/// again. `Err(())` means the *channel back to iced* closed, which is the
/// only case that should end the subscription for good.
async fn run_event_session(
    socket_path: &OsStr,
    sender: &mut mpsc::Sender<Message>,
) -> Result<(), ()> {
    let Ok(stream) = UnixStream::connect(socket_path).await else {
        return Ok(());
    };
    let (reader, mut writer) = stream.into_split();

    let Ok(mut request) = serde_json::to_string(&Request::EventStream) else {
        return Ok(());
    };
    request.push('\n');
    if writer.write_all(request.as_bytes()).await.is_err() {
        return Ok(());
    }
    // Half-close the write side once the request is sent — niri-ipc's own
    // blocking client does this too (saola-panel's `modules::niri` doc
    // comment): it is how niri knows no further requests are coming on
    // this connection.
    if writer.shutdown().await.is_err() {
        return Ok(());
    }
    drop(writer);

    let mut lines = BufReader::new(reader).lines();

    // The handshake reply — exactly one line — before the event flood.
    match lines.next_line().await {
        Ok(Some(line)) => match serde_json::from_str::<Reply>(&line) {
            Ok(Ok(Response::Handled)) => {}
            _ => return Ok(()),
        },
        _ => return Ok(()),
    }

    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(event) = serde_json::from_str::<Event>(&line) else {
            continue;
        };
        let message = match event {
            Event::KeyboardLayoutsChanged { keyboard_layouts } => {
                Message::LayoutsChanged(keyboard_layouts)
            }
            Event::KeyboardLayoutSwitched { idx } => Message::LayoutSwitched(idx),
            // Every other event this crate has no use for.
            _ => continue,
        };
        if sender.send(message).await.is_err() {
            return Err(());
        }
    }
    Ok(())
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

    fn character(c: &str) -> Key {
        Key::Character(c.into())
    }

    fn named(named: Named) -> Key {
        Key::Named(named)
    }

    // ---- The caps heuristic table (this stage's task list) -----------

    #[test]
    fn caps_lock_toggles_regardless_of_the_current_guess() {
        assert!(next_caps(
            false,
            &named(Named::CapsLock),
            &Modifiers::default()
        ));
        assert!(!next_caps(
            true,
            &named(Named::CapsLock),
            &Modifiers::default()
        ));
    }

    #[test]
    fn an_uppercase_letter_with_no_shift_means_caps_is_on() {
        assert!(next_caps(false, &character("A"), &Modifiers::default()));
    }

    #[test]
    fn an_uppercase_letter_with_shift_held_means_caps_is_off() {
        assert!(!next_caps(false, &character("A"), &Modifiers::SHIFT));
    }

    #[test]
    fn a_lowercase_letter_with_no_shift_means_caps_is_off() {
        assert!(!next_caps(true, &character("a"), &Modifiers::default()));
    }

    #[test]
    fn a_lowercase_letter_with_shift_held_means_caps_is_on() {
        // Shift + a physically-lowercase key producing "a" only happens
        // with caps lock already on (shift cancels it back to lowercase) —
        // the heuristic reads that combination correctly either way.
        assert!(next_caps(false, &character("a"), &Modifiers::SHIFT));
    }

    #[test]
    fn a_digit_leaves_the_guess_exactly_as_it_was() {
        assert!(!next_caps(false, &character("3"), &Modifiers::default()));
        assert!(next_caps(true, &character("3"), &Modifiers::default()));
    }

    #[test]
    fn a_non_alphabetic_symbol_leaves_the_guess_exactly_as_it_was() {
        assert!(!next_caps(false, &character("!"), &Modifiers::SHIFT));
        assert!(next_caps(true, &character("-"), &Modifiers::default()));
    }

    #[test]
    fn a_named_key_other_than_caps_lock_leaves_the_guess_exactly_as_it_was() {
        assert!(!next_caps(
            false,
            &named(Named::Enter),
            &Modifiers::default()
        ));
        assert!(next_caps(true, &named(Named::Tab), &Modifiers::default()));
    }

    #[test]
    fn an_empty_character_string_leaves_the_guess_exactly_as_it_was() {
        // Defensive: iced's `Key::Character` is a `SmolStr` and could in
        // principle be empty for a dead key or an IME composition event.
        assert!(!next_caps(false, &character(""), &Modifiers::default()));
    }

    // ---- L-3 (docs/REVIEW-v0.1.md): caseless alphabetic scripts ----------
    //
    // `ch.is_alphabetic()` is true for Hebrew, Arabic, Devanagari, Thai, Han
    // and Hiragana/Katakana characters, none of which have a case — for
    // those, `ch.is_uppercase()` is always `false`, so the old formula
    // reduced to `!modifiers.shift()`: "Caps Lock on" would appear on the
    // very first keystroke of any of those layouts and never clear. The fix
    // requires a *cased* character (`is_uppercase() || is_lowercase()`), so
    // a caseless letter falls through to "nothing to learn from this event"
    // — the same answer digits and function keys already get.

    #[test]
    fn a_hebrew_letter_leaves_the_guess_exactly_as_it_was() {
        // א (Hebrew letter Aleph, U+05D0) — alphabetic, caseless.
        assert!(!next_caps(false, &character("א"), &Modifiers::default()));
        assert!(next_caps(true, &character("א"), &Modifiers::default()));
        // Shift held must not flip it either — a caseless letter teaches
        // this heuristic nothing regardless of modifiers.
        assert!(!next_caps(false, &character("א"), &Modifiers::SHIFT));
        assert!(next_caps(true, &character("א"), &Modifiers::SHIFT));
    }

    #[test]
    fn a_han_character_leaves_the_guess_exactly_as_it_was() {
        // 中 (U+4E2D) — alphabetic, caseless.
        assert!(!next_caps(false, &character("中"), &Modifiers::default()));
        assert!(next_caps(true, &character("中"), &Modifiers::default()));
        assert!(!next_caps(false, &character("中"), &Modifiers::SHIFT));
        assert!(next_caps(true, &character("中"), &Modifiers::SHIFT));
    }

    // ---- Layout name gating --------------------------------------------

    #[test]
    fn a_single_configured_layout_shows_no_name() {
        let mut keyboard = Keyboard::default();
        keyboard.update(Message::LayoutsLoaded(Some(KeyboardLayouts {
            names: vec!["English (US)".to_string()],
            current_idx: 0,
        })));
        assert_eq!(keyboard.layout_name(), None);
    }

    #[test]
    fn more_than_one_layout_names_the_active_one() {
        let mut keyboard = Keyboard::default();
        keyboard.update(Message::LayoutsLoaded(Some(KeyboardLayouts {
            names: vec!["English (US)".to_string(), "French".to_string()],
            current_idx: 1,
        })));
        assert_eq!(keyboard.layout_name(), Some("French"));
    }

    #[test]
    fn switching_layouts_updates_the_active_index() {
        let mut keyboard = Keyboard::default();
        keyboard.update(Message::LayoutsLoaded(Some(KeyboardLayouts {
            names: vec!["English (US)".to_string(), "French".to_string()],
            current_idx: 0,
        })));
        keyboard.update(Message::LayoutSwitched(1));
        assert_eq!(keyboard.layout_name(), Some("French"));
    }

    #[test]
    fn a_switch_with_no_layouts_loaded_yet_is_a_no_op() {
        let mut keyboard = Keyboard::default();
        keyboard.update(Message::LayoutSwitched(1));
        assert_eq!(keyboard.layout_name(), None);
    }

    #[test]
    fn no_niri_session_shows_no_layout_name() {
        let keyboard = Keyboard::default();
        assert_eq!(keyboard.layout_name(), None);
    }

    // ---- Message hygiene (this stage's task list: keyboard events never
    // carry key content) -------------------------------------------------

    /// The whole reason [`Message`]'s `Debug` is hand-written: a
    /// character typed into the password field passes through this
    /// module's own listener just as much as `reveal::event_to_message`'s
    /// does, and iced's tracing can format any `Message` it is handed.
    #[test]
    fn key_event_debug_never_carries_the_key() {
        let message = Message::KeyEvent {
            key: character("s"),
            modifiers: Modifiers::default(),
        };
        assert_eq!(format!("{message:?}"), "KeyEvent(..)");
    }

    #[test]
    fn layout_messages_are_fine_to_log_in_full() {
        // Layout names are compositor configuration, never user input —
        // unlike `KeyEvent`, these two are safe to derive-style print.
        assert_eq!(
            format!("{:?}", Message::LayoutSwitched(2)),
            "LayoutSwitched(2)"
        );
        assert!(format!("{:?}", Message::LayoutsLoaded(None)).contains("None"));
    }
}
