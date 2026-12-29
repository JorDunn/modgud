//! The reveal flow and the greetd conversation it drives. **This is the
//! security core** (`docs/ARCHITECTURE.md`, "Reveal state machine" and
//! "Security invariants", both binding).
//!
//! ```text
//! Idle ──any key/click──▶ Selecting ──Enter/click tile──▶ Creating
//! Creating ──Step::Prompt──▶ Prompting ──Enter──▶ Authenticating
//! Authenticating ──Step::Prompt──▶ Prompting              (expired chain, 2FA)
//! Authenticating ──Step::Info/Error──▶ (auto-ack, stays)  Authenticating
//! Authenticating ──Step::Failed──▶ Delaying ──delay elapsed──▶ Creating
//! (failure-delay = 0) Delaying ──reply to the cancel, or a tick──▶ Creating
//! {Creating,Authenticating,Starting} ──any other error──▶ Selecting
//! {Creating,Authenticating} ──Step::Success──▶ Starting ──Step::Success──▶ Exiting
//! {Creating,Prompting,Authenticating,Delaying} ──Escape/30 s idle──▶ Cancelling
//! Cancelling ──the cancel's own reply, or 5 s──▶ Idle
//! ```
//!
//! # Every login that ends with an error is cancelled
//!
//! greetd 0.10.3 keeps holding a session whose login has failed, and refuses
//! every `create_session` until it gets a `cancel_session`. So the update that
//! takes an error reply also asks for a cancel: [`Reveal::fail`] for a wrong
//! password, [`Reveal::abandon_and_release`] for everything else. greetd gets
//! requests in the order in which they were asked for, so that cancel is always
//! ahead of the next `create_session`, however soon the user acts.
//!
//! No state waits for the reply to such a cancel, and nothing depends on it,
//! with one exception: with `failure-delay = 0` there is no countdown to sit
//! out, so the reply is what moves `Delaying` on to the retry. Only the fact
//! that greetd answered counts, not what it said.
//! It may be an error, because the process behind the failed session has
//! usually ended by then. greetd has let go of the session all the same.
//!
//! # The exit-code invariant, and how this module makes it checkable
//!
//! `CLAUDE.md` states it bluntly: **`exit(0)` happens in exactly one place,
//! the `Starting` state after `Step::Success`.** As in saola-lockscreen's
//! `modules::reveal` (this module's port source), the way that claim is
//! kept true through refactors is that this module never constructs an
//! `iced::Task` and cannot reach `iced::exit()` at all. [`Reveal::update`]
//! returns a plain [`Effect`], and `main.rs` translates exactly one of its
//! variants — [`Effect::Exit`] — into `iced::exit()`.
//!
//! Three things follow, and a security review needs all three:
//!
//! 1. `grep -n 'Effect::Exit' src/` enumerates the crate's whole exit
//!    surface: the enum declaration, the one arm that produces it, and the
//!    one arm in `main.rs` that consumes it.
//! 2. The producing arm is reachable only from `(State::Starting,
//!    Message::Step(_, Step::Success))`, and [`Reveal::update`] drops every
//!    `Step` that does not answer the newest request (see [`RequestId`]). In
//!    `Starting` the newest request is this login's `start_session`, and
//!    greetd only answers `success` to one it actually accepted.
//! 3. Because `Effect` is an ordinary value, the claim is *testable*:
//!    [`tests::exit_is_produced_by_exactly_one_state_and_message`] walks the
//!    whole cross product of states × messages and asserts `Effect::Exit`
//!    appears exactly once in it.
//!
//! # Time is injected, never read
//!
//! [`Reveal::update`] takes `now: Instant` rather than calling
//! `Instant::now()`, for the same reason `modules::clock`'s formatters take
//! a `DateTime`: the 30 s idle timeout and the failure delay are otherwise
//! only testable by sleeping. `main.rs` passes the real clock; the tests
//! below pass `t0 + 30s` and get a deterministic answer in microseconds.
//!
//! # Password lifetime
//!
//! The buffer is a [`Password`] (a zeroizing `String` with a redacting
//! `Debug`). It is *moved* out of this struct into [`Effect::Respond`] on
//! submit, so while a response is in flight the machine holds no secret at
//! all ([`tests::the_password_buffer_is_empty_after_respond`]). Every path
//! back to `Idle`, every failure, and every new prompt replaces the buffer
//! with a fresh empty one, which drops — and therefore zeroes — the old
//! contents.
//!
//! # Three choices in the diagram, and why
//!
//! `docs/ARCHITECTURE.md`'s diagram records all three:
//!
//! 1. **`Step::Info`/`Step::Error` in `Authenticating` stay in
//!    `Authenticating`** rather than returning to `Prompting`. The message is
//!    shown and acked with `Respond(None)`, and the field stays disabled while
//!    that ack is in flight. Returning to `Prompting` would let the user
//!    submit a second response against a conversation that already has one
//!    outstanding, which on a login surface is the wrong risk to take for a
//!    cosmetic gain.
//! 2. **`Creating` also handles `Info`/`Error`/`Success`.** greetd answers
//!    `create_session` with an info message in the fingerprint case (and
//!    with `success` when no authentication is needed at all), so a
//!    `Creating` state that only understood `Prompt` would strand those
//!    conversations.
//! 3. **A failed `start_session` returns to `Selecting`, not `Prompting`.**
//!    The session must be re-created, and `Selecting` is the only state that
//!    leads to a fresh `create_session`; a `Prompting` field would answer a
//!    session that no longer exists.
//!
//! # The power cluster ignores this machine's own state
//!
//! §7's power cluster is drawn by [`Reveal::power_view`] *unconditionally* —
//! `main.rs` calls it regardless of [`Reveal::is_awake`], the same as
//! `modules::battery`'s readout, because shutting a machine down cannot
//! require waking the login prompt first. [`Message::PowerFocused`] and
//! [`Message::PowerChosen`] follow that: [`Reveal::update`] handles both as
//! two guarded arms placed *before* the per-state blocks below, reachable from
//! every [`State`] except `Exiting` — the one state where a new power action
//! starting mid-handoff would be a genuine hazard, not just an unusual click.
//! This is the one deliberate exception to "no catch-all across states": the
//! cross-product tests
//! ([`tests::exit_is_produced_by_exactly_one_state_and_message`],
//! [`tests::no_state_and_message_pair_panics`]) still walk every (state,
//! message) pair for these variants via [`tests::every_message`], so the
//! coverage the "no catch-all" rule exists to protect is intact — what changed
//! is that nine near-identical per-state arms collapsed into one.
//!
//! Keyboard reach is narrower, by choice: [`FocusTarget::Power`] only enters
//! [`Reveal::layout`]'s Tab ring the way tiles do, and
//! [`Reveal::move_focus`]/[`Reveal::activate_focus`] are only called while
//! `Selecting` — so Tab-and-Enter reaches a power button only there, while a
//! mouse click reaches [`Reveal::activate_power`] from anywhere. Both paths
//! end up in the same method, so behaviour agrees regardless of how a button
//! was reached; only *whether keyboard-only navigation can find it yet*
//! differs.
//!
//! # Session selection and the Starting handoff
//!
//! [`Reveal`] now owns a third roster-shaped thing alongside [`Self::users`]
//! and the power cluster: [`Self::sessions`] (`modules::session::List`),
//! resolved once at [`Reveal::new`] time — synchronously, not as a
//! `boot()` `Task` (see `modules::session`'s doc comment for why). Session
//! pills ([`Self::sessions_view`]) render only from [`Self::view`]'s
//! `Selecting` arm, gated by [`Self::session_pill_count`]'s three
//! conditions — deliberately narrower than the power cluster's "every
//! state" reach, because choosing *which* session to start belongs with
//! the rest of the pre-login picks (tile, username), not mid-conversation.
//!
//! [`Self::hand_off`] reads [`Self::selected_session`] to build
//! [`Effect::Start`]'s `cmd` and `env` (`XDG_SESSION_TYPE=wayland`,
//! `XDG_CURRENT_DESKTOP=<desktop_names or niri>` — see `modules::session`),
//! and deliberately leaves [`Self::message`] untouched: the `Starting` surface
//! is [`Self::starting_view`]'s dedicated 44 px `Title` text, not the
//! lines under the field that every other state uses.
//!
//! # What this module deliberately does not do
//!
//! - **It does not seed the password from the key that woke it** (the
//!   lockscreen's reasoning, verbatim: the copy would live outside
//!   [`Password`]'s zeroizing discipline, and "any key wakes" includes keys
//!   with no text at all).
//! - **It never cancels an in-flight `respond` future.** Escape moves the
//!   machine to `Cancelling` and `main.rs` sends `cancel_session`; the
//!   original response is left to finish and its `Step` is dropped here. The
//!   reason is in `greetd.rs`: a dropped `respond` future frees its `String`
//!   copy of the password unzeroed.

use std::time::{Duration, Instant};

use iced::widget::{button, column, container, mouse_area, row, text, text_input};
use iced::{Center, Element, Length, Subscription};
use midgard::convert::{display_font, ui_font, ui_font_regular, ColorExt};
use midgard::style;
use midgard::theme::TypeRole;
use midgard::widget::text::error as error_text;
use midgard::{avatar, Chrome, Theme};

use crate::backend::{Password, Step};
use crate::config::{GreeterConfig, MAX_FAILURE_DELAY_SECS};
use crate::modules::focus::{self, FocusTarget};
use crate::modules::notices::{Notice, NoticeKind, Notices};
use crate::modules::power::{self, PowerAction};
use crate::modules::session;
use crate::modules::users::{Roster, User};
use crate::state_file::State as SavedState;

/// How long the revealed surface stays up with no input before folding back to
/// the at-rest clock (`docs/ARCHITECTURE.md`, "Decisions", Reveal row).
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the idle check and the failure countdown tick. One second is
/// fine granularity for a 30 s timeout, and it is what redraws the
/// "Try again in N s." copy.
const TICK: Duration = Duration::from_secs(1);

/// How long the field keeps its rejected (danger-colored ring) styling after a
/// wrong password, counted from the next question: the library draws the ring
/// only on a field that accepts input. [`TICK`] ends it, so it can stay up to
/// one tick longer.
const REJECTED_FOR: Duration = Duration::from_millis(1_200);

/// The failure-delay multiplier's ceiling: `failure_delay × min(failures, 5)`
/// (`docs/ARCHITECTURE.md`, "Reveal state machine", Failure delay).
const MAX_FAILURE_MULTIPLIER: u32 = 5;

/// How recently the previous session must have started for the greeter to read
/// its own presence as "that session died" (`docs/ARCHITECTURE.md`,
/// "Decisions", Handoff row).
const SESSION_FAILED_WINDOW_SECS: u64 = 60;

/// The banner copy for that case.
const SESSION_FAILED_COPY: &str = "The last session ended unexpectedly.";

/// What the surface says between `start_session` and process exit —
/// "Starting niri…" (`docs/ARCHITECTURE.md`, "Decisions", Handoff row), in
/// style guide §1's `Title` type role (44 px in both built-in themes).
/// Rendered by [`Reveal::starting_view`], not the shared [`Reveal::message`]
/// line: `hand_off` deliberately leaves `message` untouched, so this copy is the *only* thing on screen while `Starting`.
const STARTING_COPY: &str = "Starting niri…";

/// Shown when `session_command` is configured to nothing at all — greetd
/// would refuse an empty command, and a silent refusal on a login surface
/// is worse than a sentence.
const NO_SESSION_COMMAND: &str = "No session command is configured.";

/// **M-4** (docs/REVIEW-v0.1.md): how long `Cancelling` waits for
/// `cancel_session`'s reply before giving up on its own. The cancel waits its
/// turn behind the request it follows, so a slow PAM module can use this time
/// up while nothing is broken.
///
/// Giving up does not take anything back: greetd still answers both requests,
/// possibly after the next user has started a login. Those replies carry the
/// ids of the old requests, so [`Reveal::update`] drops them.
const CANCELLING_TIMEOUT: Duration = Duration::from_secs(5);

/// **M-4**: how long `Starting` waits for `start_session`'s reply before
/// giving up. Generous — well above any plausible PAM round trip — because
/// firing early would abandon a handoff that was genuinely still in progress,
/// which this crate cannot walk back: greetd may still accept the request later,
/// and then starts that session by itself, and a cancel does not reach it (see
/// [`Reveal::check_starting_timeout`]).
const STARTING_TIMEOUT: Duration = Duration::from_secs(30);

/// Shown when [`STARTING_TIMEOUT`] runs out with no reply.
const STARTING_TIMEOUT_COPY: &str = "The login service did not respond. Try again.";

/// The wrong-password line when `failure-delay` is 0, so there is no wait to
/// name. With a delay it is [`countdown_copy`].
const INCORRECT_PASSWORD_COPY: &str = "Incorrect password.";

/// Shown while a new login waits behind requests of an earlier one that greetd
/// has not answered. See [`Reveal::message_line`].
const STILL_BUSY_COPY: &str = "The login service is still busy with an earlier login. Please wait.";

/// The widget id of the answer field, so `main.rs` can focus it. A fixed
/// string rather than `Id::unique()` for the same reason the lockscreen
/// uses one: the id has to be nameable from outside `view`.
pub fn password_input_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("modgud-password")
}

/// The widget id of the "Not listed?" username field. Separate from
/// [`password_input_id`] because both can exist across one another's
/// lifetimes in the same session (type a username, get a password prompt,
/// fail, come back), and iced's focus operation matches on the id.
pub fn username_input_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("modgud-username")
}

// ---------------------------------------------------------------------------
// Messages and effects
// ---------------------------------------------------------------------------

/// Which tile was activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// User tile `n` in the roster.
    User(usize),
    /// The "Not listed?" tile, which opens the username field.
    NotListed,
}

/// Whose wallpaper belongs behind the screen; see [`Reveal::selected`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selected {
    /// The listed user with this uid.
    User(u32),
    /// No listed user, so the machine's own.
    Nobody,
    /// The keyboard is on something that has to do with no user, such as a
    /// power button. Whoever was selected still is.
    Unchanged,
}

/// Names one request to greetd, so that its reply can be told apart from the
/// reply to any other request.
///
/// greetd's protocol has no message ids. The mutex in `greetd.rs` pairs each
/// reply with the request that caused it, but it cannot know whether the
/// login that sent the request is still the one on screen. This number carries
/// that fact: [`Reveal::update`] puts a new one in every [`Effect`] that talks
/// to greetd, `main.rs` moves it into the request's `Task`, and it comes back
/// with the reply in [`Message::Step`]. It never goes to greetd.
///
/// A struct around a `u64`, not a bare `u64`, so the compiler refuses a
/// failure count or a tile index in its place. The field is private: only this
/// module can make one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestId(u64);

impl RequestId {
    /// The id after this one. `wrapping_add` because a plain `+` panics on
    /// overflow in a debug build, and nothing on this surface may panic.
    fn next(self) -> Self {
        RequestId(self.0.wrapping_add(1))
    }
}

/// The reveal flow's own message type, nested into `main.rs`'s outer
/// `Message` as `Message::Reveal`.
#[derive(Clone)]
pub enum Message {
    /// Any click, tap or keypress. Wakes the surface from `Idle`;
    /// elsewhere it is an activity signal that pushes the idle timeout
    /// back. **Carries no key content** — see
    /// [`tests::the_wake_message_carries_no_key_content`].
    Woke,
    /// Escape.
    Dismissed,
    /// One [`TICK`] elapsed while awake — the idle-timeout check.
    Tick,
    /// One [`TICK`] elapsed while `Delaying` — the failure countdown, and
    /// the edge that re-creates the session when it runs out.
    FailureDelayElapsed,
    /// The pointer or the keyboard put the focus ring on user tile `n`.
    TileFocused(usize),
    /// A tile was activated (clicked, or Enter on the focused one).
    TileChosen(Choice),
    /// The "Not listed?" username field's contents changed. Not a secret —
    /// it is echoed on screen.
    UsernameChanged(String),
    /// The answer field's contents changed.
    Changed(Password),
    /// Enter — in the answer field, the username field, or on a focused
    /// tile.
    Submitted,
    /// Session pill `n` was chosen (clicked, or Enter on the focused one
    /// routes through [`Reveal::activate_focus`] instead — see its own
    /// `FocusTarget::Session` arm).
    SessionChosen(usize),
    /// One reply from greetd, routed back by `main.rs` with the id of the
    /// request it answers. [`Reveal::update`] drops it unless that is the
    /// newest request; see [`RequestId`].
    Step(RequestId, Step),
    /// Tab / Shift-Tab / an arrow key — how `modules::focus`'s traversal
    /// reaches the machine.
    FocusMoved(focus::Move),
    /// A power button took the mouse's hover (mirrors
    /// [`Message::TileFocused`]). Reachable from every state but `Exiting` —
    /// see this module's doc comment, "The power cluster ignores this
    /// machine's own state". **M-2 (docs/REVIEW-v0.1.md):** this moves only
    /// [`Reveal::hovered`], the power cluster's own caption-emphasis field —
    /// never the keyboard focus ring ([`Reveal::focus`]) `Message::
    /// TileFocused`'s counterpart moves. See [`Message::PowerBlurred`] and
    /// this module's doc comment for why the two had to split apart.
    PowerFocused(PowerAction),
    /// The mouse left a power button that [`Message::PowerFocused`] had
    /// entered. **M-2.** Clears [`Reveal::hovered`] so the caption fades back
    /// to plain, the same "look but don't touch the ring" contract
    /// `PowerFocused` now keeps.
    PowerBlurred,
    /// A power button was clicked, or Enter landed on one while `Selecting`.
    /// First arms the two-step confirm; a second one on the same action within
    /// [`power::CONFIRM_WINDOW`] executes it.
    PowerChosen(PowerAction),
    /// One [`TICK`] elapsed while a power confirm is armed — the window's own
    /// countdown, independent of the idle timeout and the failure delay.
    PowerConfirmElapsed,
    /// `modules::power::execute`'s `Task` resolved. `Err` is what reaches the
    /// power cluster's own message line ([`Reveal::power_error`]); `Ok` needs
    /// no acknowledgement — a successful `PowerOff`/`Reboot` tears this
    /// process down from outside, and a successful `Suspend` simply resumes
    /// into whatever was on screen.
    PowerCompleted(Result<(), String>),
}

/// Hand-written rather than derived, so `Message::Changed` cannot print the
/// password. `main.rs`'s top-level `Message` formats this one, and iced's
/// own tracing formats that — a derive here would put the user's password
/// into the journal one keystroke at a time.
impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Message::Woke => f.write_str("Woke"),
            Message::Dismissed => f.write_str("Dismissed"),
            Message::Tick => f.write_str("Tick"),
            Message::FailureDelayElapsed => f.write_str("FailureDelayElapsed"),
            Message::TileFocused(index) => write!(f, "TileFocused({index})"),
            Message::TileChosen(choice) => write!(f, "TileChosen({choice:?})"),
            // The username is not a secret, but it is user input, and a
            // login surface should not put user input in the journal by
            // accident. Only its presence is printed.
            Message::UsernameChanged(_) => f.write_str("UsernameChanged(..)"),
            Message::Changed(_) => f.write_str("Changed(<redacted>)"),
            Message::Submitted => f.write_str("Submitted"),
            Message::SessionChosen(index) => write!(f, "SessionChosen({index})"),
            Message::Step(id, step) => write!(f, "Step({id:?}, {step:?})"),
            Message::FocusMoved(movement) => write!(f, "FocusMoved({movement:?})"),
            Message::PowerFocused(action) => write!(f, "PowerFocused({action:?})"),
            Message::PowerBlurred => f.write_str("PowerBlurred"),
            Message::PowerChosen(action) => write!(f, "PowerChosen({action:?})"),
            Message::PowerConfirmElapsed => f.write_str("PowerConfirmElapsed"),
            Message::PowerCompleted(result) => write!(f, "PowerCompleted({result:?})"),
        }
    }
}

/// What [`Reveal::update`] asks `main.rs` to do. See this module's doc
/// comment for why the machine returns a value instead of an `iced::Task`.
///
/// Each of the five variants that talk to greetd carries the [`RequestId`] of
/// its one request. The id travels inside the value, so it stays right however
/// long `main.rs` waits before it acts on the effect.
pub enum Effect {
    /// Nothing beyond the state change that already happened.
    None,
    /// Give this widget iced's keyboard focus.
    Focus(iced::advanced::widget::Id),
    /// `Backend::create_session` for this username.
    CreateSession(RequestId, String),
    /// `Backend::respond`. `None` is the ack for an `info`/`error` message
    /// that asked nothing.
    Respond(RequestId, Option<Password>),
    /// `Backend::cancel_session`.
    Cancel(RequestId),
    /// [`Effect::Cancel`] and [`Effect::Focus`] together: a login failed, and
    /// the username field is what the user types into next. One variant because
    /// `update` returns exactly one effect, and because neither half can wait:
    /// the cancel has to go out ahead of the next `create_session`, and a field
    /// without iced's focus loses what is typed.
    CancelAndFocus(RequestId, iced::advanced::widget::Id),
    /// Record the start and hand off: write `username`/`session_name` to
    /// the state file, then `Backend::start_session(cmd, env)`.
    ///
    /// Recording and starting are one variant because `update` returns exactly
    /// one effect per message and greetd's handoff has no message between the
    /// two halves; `main.rs`'s `Effect::Start` arm performs them in order —
    /// the state file first (`state_file::write`, via `main.rs`'s
    /// `record_start` helper), so a start that never completes still leaves
    /// the timestamp the next boot's session-failed banner reads.
    Start {
        request: RequestId,
        username: String,
        /// The chosen [`session::Session::name`] — what the state file
        /// remembers as `last-session`.
        session_name: String,
        cmd: Vec<String>,
        env: Vec<String>,
    },
    /// Run `modules::power::execute(action)` for real. Produced by
    /// [`Reveal::activate_power`]'s second click/Enter within the confirm
    /// window; `main.rs` routes the result back as
    /// [`Message::PowerCompleted`].
    Power(PowerAction),
    /// **THE exit edge.** greetd accepted `start_session`; the session
    /// starts as soon as this process exits. Produced in exactly one arm of
    /// [`Reveal::update`], consumed in exactly one arm of `main.rs`, which
    /// is the only place in this crate that calls `iced::exit()`.
    Exit,
}

/// Hand-written: [`Effect::Respond`] carries a [`Password`], and
/// [`Effect::Focus`] an iced id with no useful rendering. Keeping this impl
/// explicit means a future variant cannot gain an unredacted `Debug` for
/// free.
impl std::fmt::Debug for Effect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Effect::None => f.write_str("None"),
            Effect::Focus(_) => f.write_str("Focus(..)"),
            Effect::CreateSession(_, username) => write!(f, "CreateSession({username:?})"),
            Effect::Respond(_, Some(_)) => f.write_str("Respond(Some(<redacted>))"),
            Effect::Respond(_, None) => f.write_str("Respond(None)"),
            Effect::Cancel(_) => f.write_str("Cancel"),
            Effect::CancelAndFocus(..) => f.write_str("CancelAndFocus(..)"),
            Effect::Start { .. } => f.write_str("Start { .. }"),
            Effect::Power(action) => write!(f, "Power({action:?})"),
            Effect::Exit => f.write_str("Exit"),
        }
    }
}

/// The states of `docs/ARCHITECTURE.md`'s diagram, and nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// At rest: clock and date in the centre, battery and power buttons at
    /// the top (`docs/ARCHITECTURE.md`, "Decisions", Reveal row).
    Idle,
    /// Tiles are up. Nothing has been sent to greetd yet.
    Selecting,
    /// `create_session` (or the ack of an info message that followed it) is
    /// in flight. No field is shown.
    Creating,
    /// greetd asked something and the field accepts the answer.
    Prompting,
    /// A response is in flight. The field is **disabled** — no second
    /// submission is possible.
    Authenticating,
    /// A failed attempt is being waited out before the session is
    /// re-created.
    Delaying,
    /// `cancel_session` is in flight. No reply is acted on; the cancel's own
    /// one, or [`CANCELLING_TIMEOUT`], takes the machine to `Idle`.
    Cancelling,
    /// `start_session` is in flight.
    Starting,
    /// greetd accepted the handoff; the process is on its way out.
    Exiting,
}

/// One question from greetd, as the field renders it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Prompt {
    /// `true` for an `auth_message` of type `secret` — the field masks its
    /// input.
    secret: bool,
    /// greetd's own wording ("Password:", "Retype new password:").
    text: String,
}

// ---------------------------------------------------------------------------
// The state machine
// ---------------------------------------------------------------------------

/// The reveal flow's whole state, held as one field on `Greeter`.
pub struct Reveal {
    state: State,
    /// The live answer buffer. Zeroized on every replacement and clear.
    password: Password,
    /// Who the conversation is for — the tile's `name`, or what was typed
    /// into the "Not listed?" field. `None` at rest.
    username: Option<String>,
    /// The "Not listed?" field's contents. Echoed on screen, so not a
    /// [`Password`].
    username_input: String,
    /// Whether that field is open.
    username_field_open: bool,
    /// greetd's current question, or `None` when it has not asked one.
    prompt: Option<Prompt>,
    /// The lines under the field: greetd's info/error copy, the failure
    /// countdown, or a transport failure.
    message: Notices,
    /// Failures **this boot**, for the escalating delay. Deliberately not
    /// reset by a successful attempt or a return to `Idle`: the point is to
    /// slow down a machine being guessed at, not to reward a lucky hit.
    failures: u32,
    /// When the current failure delay runs out.
    delay_until: Option<Instant>,
    /// When the field's rejected styling reverts. `Some` from a wrong password
    /// on: [`Self::ask`] starts the time again when the field can show the
    /// ring, so until then only the `Some` counts and the time may pass.
    rejected_until: Option<Instant>,
    /// Last user activity, for the idle timeout.
    last_activity: Instant,
    /// Where the focus ring is. Ours, not iced's — see `modules::focus`.
    focus: FocusTarget,
    users: Roster,
    /// Whether the previous boot's session died within
    /// [`SESSION_FAILED_WINDOW_SECS`]. Computed once, at construction.
    session_failed: bool,
    /// `show_user_list` — whether tiles are drawn at all.
    show_user_list: bool,
    /// `show_sessions` — whether the session-pill row is ever offered (it
    /// still only actually renders with more than one session to choose
    /// between — see [`Self::session_pill_count`]).
    show_sessions: bool,
    /// The selectable sessions — [`session::List::discover`]'s result,
    /// resolved once at construction (see `modules::session`'s doc comment
    /// for why this is not a `boot()` `Task`).
    sessions: session::List,
    /// `failure_delay`, before the per-failure multiplier.
    base_failure_delay: Duration,
    /// `last-user` from the state file — the preselected tile.
    last_user: Option<String>,
    /// Injected so the timeout tests do not wait 30 seconds.
    timeout: Duration,
    /// Which entry of [`Self::sessions`] `Backend::start_session` uses.
    /// Preselected from the state file's `last-session` at construction
    /// (mirrors [`Self::last_user`]/[`Self::preselected_index`]); a click or
    /// Enter on a pill updates it while `Selecting`.
    selected_session: usize,
    /// Which power action is armed for the two-step confirm, and since when.
    /// `None` means nothing is armed. Independent of `state` — see this
    /// module's doc comment, "The power cluster ignores this machine's own
    /// state".
    power_confirm: Option<power::Confirm>,
    /// Which power button the mouse is over right now, for
    /// [`Self::power_view`]'s caption only. **M-2** (docs/REVIEW-v0.1.md):
    /// split off from [`Self::focus`] because the power cluster sits outside
    /// the centred stack and the pointer crosses it incidentally — a hover
    /// that moved the keyboard focus ring left Enter arming a shutdown the
    /// user never meant to reach. `None` means the pointer is over none of the
    /// three buttons; the ring itself only ever lands on
    /// [`FocusTarget::Power`] via [`Self::move_focus`] now.
    hovered: Option<PowerAction>,
    /// The power cluster's own message line: the D-Bus failure from the last
    /// attempted action. Kept **separate** from
    /// [`Self::message`] rather than literally reusing that field, because
    /// [`Self::power_error_view`] is drawn regardless of [`Self::is_awake`] and
    /// [`Self::view`] (which owns `message`) does not — see this module's doc
    /// comment. The caps-lock indicator has the identical trap.
    power_error: Option<String>,
    /// How many replies greetd still owes. A cancel does not stop the request
    /// before it, it adds a second one, and both timeouts can leave replies
    /// owed. Every [`Effect`] that starts a round trip increments this, and
    /// every `Message::Step` decrements it, also one that is then dropped.
    ///
    /// Only [`Self::message_line`] reads it. Whether a reply may be acted on
    /// is decided by [`Self::newest_request`], never by this count.
    in_flight: usize,
    /// The id of the newest request sent to greetd, and so the only one whose
    /// reply may change anything. One id is enough: every state that acts on a
    /// reply (`Creating`, `Authenticating`, `Cancelling`, `Starting`) is
    /// entered by sending a request, which makes every older one stale.
    newest_request: RequestId,
    /// The cancel that was sent because a login failed, until greetd answers
    /// it. [`Self::update`] takes its reply out before any state sees it, so
    /// that an error in it cannot be read as news about the next login. With
    /// no failure delay, its arrival also starts the retry.
    ///
    /// One is enough. A second one follows only after another login has failed,
    /// and greetd answers in order, so the first was answered before that. If
    /// iced still delivered that answer late, it would be dropped like any
    /// other reply to an older request.
    cleanup_cancel: Option<RequestId>,
}

impl Reveal {
    /// Boot state: [`State::Idle`], empty buffer, no roster yet (discovery
    /// resolves into [`Reveal::set_users`] a moment later — "Idle needs no
    /// roster").
    ///
    /// `now_unix` is the wall clock in Unix seconds, only for the
    /// session-failed window; `now` is the monotonic clock everything else
    /// uses. Two clocks because the state file records wall time (it
    /// outlives the process) while every timeout here must be immune to the
    /// wall clock jumping.
    pub fn new(config: &GreeterConfig, state: &SavedState, now: Instant, now_unix: u64) -> Self {
        let sessions = session::List::discover(config);
        // Mirrors `last_user`/`preselected_index`: an unknown or absent
        // `last-session` falls back to the first entry rather than an
        // out-of-range index `hand_off` would have to guard against later.
        let selected_session = state
            .last_session
            .as_deref()
            .and_then(|name| sessions.index_of(name))
            .unwrap_or(0);

        Reveal {
            state: State::Idle,
            password: Password::default(),
            username: None,
            username_input: String::new(),
            username_field_open: false,
            prompt: None,
            message: Notices::default(),
            failures: 0,
            delay_until: None,
            rejected_until: None,
            last_activity: now,
            focus: FocusTarget::NotListed,
            users: Roster { users: Vec::new() },
            session_failed: session_failed(state, now_unix),
            show_user_list: config.show_user_list,
            show_sessions: config.show_sessions,
            sessions,
            base_failure_delay: Duration::from_secs(config.failure_delay),
            last_user: state.last_user.clone(),
            timeout: IDLE_TIMEOUT,
            selected_session,
            power_confirm: None,
            hovered: None,
            power_error: None,
            in_flight: 0,
            newest_request: RequestId(0),
            cleanup_cancel: None,
        }
    }

    /// Offers these sessions as pills, whatever is installed on the machine.
    #[cfg(test)]
    pub fn set_sessions(&mut self, sessions: Vec<session::Session>) {
        self.show_sessions = true;
        self.sessions = session::List { sessions };
    }

    /// Replaces the roster wholesale when `modules::users::discover`'s task
    /// resolves.
    pub fn set_users(&mut self, users: Roster) {
        self.users = users;
        // Focus may be pointing at a tile the new roster does not have.
        if !self.layout().contains(self.focus) {
            if let Some(first) = self.layout().first() {
                self.focus = first;
            }
        }
    }

    /// Puts the profile picture of `name` on their tile. Pictures come after
    /// the roster, and change nothing else: not the focus, and not the login.
    pub fn set_picture(&mut self, name: &str, picture: iced::widget::image::Handle) {
        if let Some(user) = self.users.users.iter_mut().find(|user| user.name == name) {
            user.avatar = midgard::avatar::Avatar::Photo(picture);
        }
    }

    /// Numbers one new request. Called exactly where an [`Effect`] that talks
    /// to greetd is built; such an effect cannot be built without an id.
    ///
    /// `main.rs`'s `converse` answers every one of them with one
    /// [`Message::Step`], even with no backend connected, so [`Self::in_flight`]
    /// comes back to zero.
    fn new_request(&mut self) -> RequestId {
        self.in_flight += 1;
        self.newest_request = self.newest_request.next();
        self.newest_request
    }

    /// Whether anything beyond the at-rest clock is showing. `main.rs` uses
    /// this to pick the scrim (style guide §7, "Scrims over the wallpaper":
    /// `LockRest` vs `LockAwake`) and to decide whether to draw this module's view at all.
    pub fn is_awake(&self) -> bool {
        self.state != State::Idle
    }

    /// Which user the screen is about right now. `main.rs` asks after every
    /// message, and shows the wallpaper of that user.
    ///
    /// This is a question and not an [`Effect`], because the selection also
    /// changes in updates that already have an effect: a click on a tile
    /// selects the user and starts the login.
    ///
    /// With `show-user-list = false` it is always nobody. Whoever turns the
    /// list off does not want the login screen to show who has an account.
    pub fn selected(&self) -> Selected {
        if !self.show_user_list {
            return Selected::Nobody;
        }
        let user = if self.username.is_some() {
            self.chosen_user()
        } else if self.state == State::Idle {
            // The one that waking will put the focus on.
            self.users.users.get(self.preselected_index())
        } else {
            match self.focus {
                FocusTarget::Tile(index) => self.users.users.get(index),
                FocusTarget::NotListed | FocusTarget::Field => None,
                FocusTarget::Session(_) | FocusTarget::Power(_) => return Selected::Unchanged,
            }
        };
        user.map_or(Selected::Nobody, |user| Selected::User(user.uid))
    }

    /// The state machine. Every transition in the binding diagram lives in
    /// this one function, and nothing outside it changes `self.state` (the
    /// test module aside, which sets it directly to build fixtures).
    ///
    /// `now` is injected rather than read — see this module's doc comment.
    pub fn update(&mut self, message: Message, now: Instant) -> Effect {
        // A reply to an older request belongs to something the user has already
        // left: a cancelled answer, or a login that ran into a timeout. Drop
        // it here, before any state can read it as the answer to its own
        // request. greetd's `success` says only "the request succeeded", so a
        // stale one would otherwise pass for an accepted password, or for a
        // started session.
        if let Message::Step(request, step) = &message {
            self.in_flight = self.in_flight.saturating_sub(1);
            // Success or error, greetd has let go of the failed session. There
            // is nothing to report. With no failure delay, this is also the
            // moment greetd can take the retry.
            if self.cleanup_cancel == Some(*request) {
                self.cleanup_cancel = None;
                if self.state == State::Delaying && self.base_failure_delay.is_zero() {
                    return self.retry(now);
                }
                return Effect::None;
            }
            if *request != self.newest_request {
                return self.ignore_step(step);
            }
        }

        match (self.state, message) {
            // ---- The power cluster ------------------------------------
            //
            // Reachable from every state but `Exiting` — see this module's
            // doc comment, "The power cluster ignores this machine's own
            // state", for why these arms sit *before* the per-state blocks
            // rather than being repeated inside each one, and why that is
            // still covered by the cross-product tests below.
            (state, Message::PowerFocused(action)) if state != State::Exiting => {
                self.focus_power(action, now)
            }
            (state, Message::PowerBlurred) if state != State::Exiting => self.blur_power(now),
            (state, Message::PowerChosen(action)) if state != State::Exiting => {
                self.activate_power(action, now)
            }
            (state, Message::PowerConfirmElapsed) if state != State::Exiting => {
                self.count_down_power_confirm(now)
            }
            (state, Message::PowerCompleted(result)) if state != State::Exiting => {
                self.power_completed(result, now)
            }

            // ---- Idle ------------------------------------------------
            //
            // The Reveal row of `docs/ARCHITECTURE.md`'s "Decisions": a click,
            // a tap or any key except Escape wakes. `event_to_message`
            // routes Tab, Enter and the arrows to their own messages before
            // the machine ever sees them — so all three have to wake the
            // surface too, or the greeter would sit at the clock under a user
            // pressing Tab. (Found live in a nested-niri run, where Tab was
            // the first key tried.) Escape is the deliberate exception: at
            // rest there is nothing to dismiss, and it must **not** exit — the
            // binding diagram has no such edge and a greeter that quits on
            // Escape hands control back to greetd for no reason.
            (State::Idle, Message::Woke)
            | (State::Idle, Message::FocusMoved(_))
            | (State::Idle, Message::Submitted) => self.wake(now),
            (State::Idle, Message::Step(_, step)) => self.ignore_step(&step),
            (State::Idle, _) => Effect::None,

            // ---- Selecting -------------------------------------------
            (State::Selecting, Message::Woke) => self.mark_active(now),
            (State::Selecting, Message::Dismissed) => {
                self.return_to_idle();
                Effect::None
            }
            (State::Selecting, Message::Tick) => self.check_idle(now),
            (State::Selecting, Message::FocusMoved(movement)) => self.move_focus(movement, now),
            (State::Selecting, Message::TileFocused(index)) => {
                // An index from a stale view (the roster shrank between the
                // frame and the click) must not move focus somewhere that
                // does not exist.
                if index < self.tile_count() {
                    self.focus = FocusTarget::Tile(index);
                }
                self.mark_active(now)
            }
            (State::Selecting, Message::TileChosen(choice)) => self.choose(choice, now),
            (State::Selecting, Message::UsernameChanged(value)) => {
                self.username_input = value;
                self.message.clear();
                self.mark_active(now)
            }
            (State::Selecting, Message::Submitted) => self.activate_focus(now),
            (State::Selecting, Message::SessionChosen(index)) => {
                // A stale index (the list changed under the click) must not
                // move the selection somewhere that does not exist — same
                // guard `Message::TileFocused` applies above.
                if index < self.sessions.sessions.len() {
                    self.selected_session = index;
                    self.focus = FocusTarget::Session(index);
                }
                self.mark_active(now)
            }
            (State::Selecting, Message::Step(_, step)) => self.ignore_step(&step),
            (State::Selecting, _) => Effect::None,

            // ---- Creating --------------------------------------------
            (State::Creating, Message::Step(_, step)) => self.step_while_configuring(step, now),
            (State::Creating, Message::Dismissed) => self.cancel(now),
            (State::Creating, Message::Tick) => self.check_idle_or_cancel(now),
            (State::Creating, Message::Woke) => self.mark_active(now),
            (State::Creating, _) => Effect::None,

            // ---- Prompting -------------------------------------------
            (State::Prompting, Message::Changed(password)) => {
                // Assigning drops the previous buffer, which zeroizes it.
                self.password = password;
                self.message.clear();
                self.rejected_until = None;
                self.mark_active(now)
            }
            (State::Prompting, Message::Submitted) => self.submit(now),
            (State::Prompting, Message::Woke) => self.mark_active(now),
            (State::Prompting, Message::Dismissed) => self.cancel(now),
            (State::Prompting, Message::Tick) => {
                self.expire_rejection(now);
                self.check_idle_or_cancel(now)
            }
            // The newest request is already answered in this state, so
            // nothing is expected here.
            (State::Prompting, Message::Step(_, step)) => self.ignore_step(&step),
            (State::Prompting, _) => Effect::None,

            // ---- Authenticating --------------------------------------
            (State::Authenticating, Message::Step(_, step)) => self.step_while_answering(step, now),
            (State::Authenticating, Message::Dismissed) => self.cancel(now),
            (State::Authenticating, Message::Tick) => self.check_idle_or_cancel(now),
            (State::Authenticating, Message::Woke) => self.mark_active(now),
            // Everything else — a second Enter, a keystroke that beat the
            // disabled field — is refused here as well as in `view`, so the
            // "no second response" guarantee is a property of this function
            // rather than of a widget's rendering.
            (State::Authenticating, _) => Effect::None,

            // ---- Delaying --------------------------------------------
            (State::Delaying, Message::FailureDelayElapsed) => self.count_down(now),
            (State::Delaying, Message::Dismissed) => self.cancel(now),
            (State::Delaying, Message::Woke) => self.mark_active(now),
            (State::Delaying, Message::Step(_, step)) => self.ignore_step(&step),
            (State::Delaying, _) => Effect::None,

            // ---- Cancelling ------------------------------------------
            //
            // The newest request is the cancel, so this is the cancel's own
            // reply, and greetd has let go of the session. The reply to the
            // request that was cancelled usually comes first; it is stale, and
            // was dropped at the top of this function.
            (State::Cancelling, Message::Step(..)) => {
                self.return_to_idle();
                Effect::None
            }
            // M-4: the watchdog. If `cancel_session`'s reply never shows up
            // at all, `Cancelling` must not sit here forever.
            (State::Cancelling, Message::Tick) => self.check_cancelling_timeout(now),
            (State::Cancelling, _) => Effect::None,

            // ---- Starting --------------------------------------------
            //
            // ==================================================
            //  THE exit edge. greetd accepted the handoff.
            //
            //  The only arm in this crate that produces
            //  `Effect::Exit`, which `main.rs` turns into the only
            //  `iced::exit()` call there is. See this module's doc
            //  comment and
            //  `tests::exit_is_produced_by_exactly_one_state_and_message`.
            // ==================================================
            (State::Starting, Message::Step(_, Step::Success)) => {
                self.state = State::Exiting;
                Effect::Exit
            }
            (State::Starting, Message::Step(_, step)) => self.start_failed(step, now),
            // M-4: the watchdog. If `start_session`'s reply never shows up
            // at all, `Starting` must not sit on "Starting niri…" forever.
            (State::Starting, Message::Tick) => self.check_starting_timeout(now),
            // No cancel while `start_session` is unanswered: greetd accepts
            // one, but it reaches only a session that is still being
            // configured, so it would do nothing.
            (State::Starting, _) => Effect::None,

            // ---- Exiting ---------------------------------------------
            //
            // Terminal. The process is already on its way out; nothing that
            // arrives in the meantime may change anything.
            (State::Exiting, _) => Effect::None,
        }
    }

    // ---- Transitions -----------------------------------------------------

    /// `Idle` → `Selecting`: clear everything from the previous visit and
    /// preselect the last user, or open the username field when there are
    /// no tiles to show.
    fn wake(&mut self, now: Instant) -> Effect {
        self.clear_secret();
        self.username = None;
        self.username_input.clear();
        self.prompt = None;
        self.message.clear();
        self.rejected_until = None;
        self.delay_until = None;
        self.state = State::Selecting;
        self.last_activity = now;

        if self.tile_count() > 0 {
            self.username_field_open = false;
            self.focus = FocusTarget::Tile(self.preselected_index());
            Effect::None
        } else {
            // No tiles: `show_user_list #false`, or discovery found nobody.
            // The username field is the only way in, so open it and put
            // iced's own focus in it.
            self.username_field_open = true;
            self.focus = FocusTarget::Field;
            Effect::Focus(username_input_id())
        }
    }

    /// A tile was activated.
    fn choose(&mut self, choice: Choice, now: Instant) -> Effect {
        self.last_activity = now;
        match choice {
            Choice::User(index) => match self.users.users.get(index) {
                Some(user) => {
                    let username = user.name.clone();
                    self.focus = FocusTarget::Tile(index);
                    self.start_conversation(username)
                }
                // A stale index: redraw rather than start a login for
                // whoever happens to be at that position now.
                None => Effect::None,
            },
            Choice::NotListed => {
                self.username_field_open = true;
                self.focus = FocusTarget::Field;
                self.message.clear();
                Effect::Focus(username_input_id())
            }
        }
    }

    /// Enter, while `Selecting`: activate whatever the focus ring is on.
    fn activate_focus(&mut self, now: Instant) -> Effect {
        self.last_activity = now;
        match self.focus {
            FocusTarget::Tile(index) => self.choose(Choice::User(index), now),
            FocusTarget::NotListed => self.choose(Choice::NotListed, now),
            FocusTarget::Field => {
                let username = self.username_input.trim().to_string();
                if username.is_empty() {
                    // Not an attempt: greetd would answer `auth_error` for
                    // an empty username, and every failed attempt reaches
                    // `pam_faillock`, whose stock Arch policy locks the
                    // account after three. This is the cheapest place not
                    // to spend one.
                    return Effect::None;
                }
                self.start_conversation(username)
            }
            FocusTarget::Power(action) => self.activate_power(action, now),
            // Enter on a focused session pill: select it. `hand_off`
            // reads `selected_session` when the login actually completes —
            // there is nothing further to do here, and no reason to
            // disturb the greetd conversation just for a selection change.
            FocusTarget::Session(index) => {
                if index < self.sessions.sessions.len() {
                    self.selected_session = index;
                }
                Effect::None
            }
        }
    }

    /// `Selecting` → `Creating`, for a named account.
    fn start_conversation(&mut self, username: String) -> Effect {
        self.message.clear();
        self.state = State::Creating;
        self.username = Some(username.clone());
        Effect::CreateSession(self.new_request(), username)
    }

    /// Enter, in the answer field.
    fn submit(&mut self, now: Instant) -> Effect {
        self.last_activity = now;
        if self.password.is_empty() {
            // See `activate_focus` for the faillock reasoning.
            return Effect::None;
        }
        // Moved, not copied: while the response is in flight this struct
        // holds no secret at all.
        let password = std::mem::take(&mut self.password);
        self.state = State::Authenticating;
        self.message.clear();
        self.rejected_until = None;
        Effect::Respond(self.new_request(), Some(password))
    }

    /// A reply that arrived while the session was still being configured.
    fn step_while_configuring(&mut self, step: Step, now: Instant) -> Effect {
        match step {
            Step::Prompt { secret, text } => self.ask(secret, text, now),
            // greetd sends an info message before the first prompt in the
            // fingerprint case; it asked nothing, so ack it and keep
            // waiting.
            Step::Info(copy) => self.show_and_ack(Notice::info(copy)),
            Step::Error(copy) => self.show_and_ack(Notice::error(copy)),
            Step::Success => self.hand_off(now),
            // No password was ever submitted here, so this is not a wrong
            // guess to slow down — it is an account greetd will not
            // configure (an unknown user, a locked one). Back to the tiles
            // with the reason.
            Step::Failed(copy) | Step::Unavailable(copy) => self.abandon_and_release(copy, now),
        }
    }

    /// A reply that arrived while a response was in flight.
    fn step_while_answering(&mut self, step: Step, now: Instant) -> Effect {
        match step {
            Step::Prompt { secret, text } => self.ask(secret, text, now),
            // Shown and acked, and the field stays disabled until the next
            // prompt — see refinement 1 in this module's doc comment.
            Step::Info(copy) => self.show_and_ack(Notice::info(copy)),
            Step::Error(copy) => self.show_and_ack(Notice::error(copy)),
            Step::Success => self.hand_off(now),
            // This session cannot continue; only a fresh one can. The
            // payload is PAM's own wording ("pam_authenticate: Authentication
            // failure") and is deliberately **not** shown: what this shows
            // is the countdown below (`docs/ARCHITECTURE.md`, "Failure delay").
            Step::Failed(_) => self.fail(now),
            Step::Unavailable(copy) => self.abandon_and_release(copy, now),
        }
    }

    /// greetd said something that needs no answer: show it, and tell greetd to
    /// go on.
    fn show_and_ack(&mut self, notice: Notice) -> Effect {
        self.message.push(notice);
        Effect::Respond(self.new_request(), None)
    }

    /// greetd asked a question: show it and let the field take the answer.
    fn ask(&mut self, secret: bool, text: String, now: Instant) -> Effect {
        self.clear_secret();
        // A refused password is still to be shown. A first question has none,
        // and `submit` has cleared it for a follow-up one.
        if self.rejected_until.is_some() {
            self.rejected_until = Some(now + REJECTED_FOR);
        }
        self.prompt = Some(Prompt { secret, text });
        self.state = State::Prompting;
        self.focus = FocusTarget::Field;
        self.last_activity = now;
        Effect::Focus(password_input_id())
    }

    /// The session is configured: record the start and hand off to greetd.
    ///
    /// The view draws [`Self::message`] under [`Self::starting_view`]'s title
    /// too. greetd's own lines stay there, such as a password expiry warning.
    /// The "Incorrect password." line goes: with no failure delay, it is still
    /// up when greetd accepts the retry without a question.
    fn hand_off(&mut self, now: Instant) -> Effect {
        // An out-of-range `selected_session` (an empty list, or a stale
        // index) reads the same as "nothing configured" — `NO_SESSION_
        // COMMAND` covers both without a second message.
        //
        // **M-3** (docs/REVIEW-v0.1.md): both returns below used to call
        // `self.abandon(..)`, which never sends `cancel_session`. That is
        // wrong *here* specifically — `hand_off` runs only after greetd has
        // already answered `success`, so the session is configured and
        // authenticated, and walking away without cancelling it leaves that
        // session alive while every later `create_session` this greeter tries
        // is refused. `cancel_with` sends the cancel `abandon` skipped.
        let Some(session) = self.sessions.sessions.get(self.selected_session) else {
            return self.cancel_with(now, NO_SESSION_COMMAND.to_string());
        };
        if session.exec.is_empty() {
            return self.cancel_with(now, NO_SESSION_COMMAND.to_string());
        }
        let cmd = session.start_command();
        let env = vec![
            "XDG_SESSION_TYPE=wayland".to_string(),
            format!("XDG_CURRENT_DESKTOP={}", session.xdg_current_desktop()),
        ];
        let session_name = session.name.clone();

        self.clear_secret();
        self.prompt = None;
        self.message.drop_refusal();
        self.state = State::Starting;
        self.last_activity = now;

        Effect::Start {
            request: self.new_request(),
            // `username` is always `Some` here — every path into this state
            // went through `start_conversation` — but a login surface does
            // not `expect()`; an empty name simply records nothing.
            username: self.username.clone().unwrap_or_default(),
            session_name,
            cmd,
            env,
        }
    }

    /// greetd refused the handoff. The session is gone, so the only way
    /// forward is a fresh `create_session` — see refinement 3 in this
    /// module's doc comment.
    ///
    /// greetd lets go of the session before it answers with an error, so the
    /// cancel finds nothing to do. It goes out all the same, to keep one rule
    /// for every error. It cannot hurt a session that did start: a cancel
    /// reaches only one that is still being configured.
    fn start_failed(&mut self, step: Step, now: Instant) -> Effect {
        let copy = match step {
            Step::Failed(copy) | Step::Unavailable(copy) | Step::Info(copy) | Step::Error(copy) => {
                copy
            }
            // greetd does not answer `start_session` with a question; if it
            // ever did, treating it as a refusal is the safe reading.
            Step::Prompt { text, .. } => text,
            Step::Success => return Effect::None,
        };
        self.abandon_and_release(copy, now)
    }

    /// A wrong answer: release the failed session at once, wait out an
    /// escalating delay, then create a new one.
    ///
    /// The cancel goes out now rather than when the delay ends, so greetd is
    /// free however the user leaves this state. Its reply arrives during the
    /// delay and changes neither the countdown nor the message.
    ///
    /// With `failure-delay = 0` there is nothing to count down: the machine is
    /// in `Delaying` only until greetd answers the cancel, and [`Self::update`]
    /// retries then.
    fn fail(&mut self, now: Instant) -> Effect {
        self.failures = self.failures.saturating_add(1);
        let delay = failure_delay(self.base_failure_delay, self.failures);

        self.clear_secret();
        // The prompt deliberately **stays**, disabled, above "Incorrect
        // password. Try again in N s." (`docs/ARCHITECTURE.md`, Failure
        // delay): a field that vanished for the delay and came back would make
        // the whole stack jump. `answer_field` renders it disabled because
        // only `Prompting` accepts input.
        // `Instant + Duration` panics on overflow, `checked_add` does not.
        // `failure_delay` keeps the delay short, so the fallback (no wait) is
        // out of reach on a real clock.
        self.delay_until = Some(now.checked_add(delay).unwrap_or(now));
        self.rejected_until = Some(now + REJECTED_FOR);
        let copy = if delay.is_zero() {
            INCORRECT_PASSWORD_COPY.to_string()
        } else {
            countdown_copy(delay)
        };
        self.message.push(Notice::refused(copy));
        self.state = State::Delaying;
        Effect::Cancel(self.release_session())
    }

    /// One second of the failure delay. Also the edge that re-creates the
    /// session once it runs out. [`Self::fail`] has already asked greetd to let
    /// go of the failed one.
    fn count_down(&mut self, now: Instant) -> Effect {
        // Belt and braces: the longest delay is
        // `failure_delay × 5` = 10 s by default, well inside the 30 s idle
        // timeout, so this branch is normally unreachable. It exists so a
        // configured `failure_delay` larger than the timeout cannot leave
        // the surface awake forever.
        if now.duration_since(self.last_activity) >= self.timeout {
            return self.cancel(now);
        }

        let remaining = match self.delay_until {
            Some(deadline) => deadline.saturating_duration_since(now),
            None => Duration::ZERO,
        };

        // With no failure delay this is reached only when greetd has not
        // answered the cancel within a tick. The retry then queues behind the
        // cancel, and the screen says that greetd is busy.
        if remaining.is_zero() {
            return self.retry(now);
        }

        // Redraw the countdown. `remaining` is rounded up so the copy never
        // says "0 s".
        self.message.count_down(countdown_copy(remaining));
        Effect::None
    }

    /// `Delaying` → `Creating`: a new session for the same user.
    ///
    /// A countdown line goes away with its countdown. With no failure delay the
    /// line is all the user has been told, and it would be gone before it could
    /// be read, so it stays until the user types, as other lines do, or until
    /// greetd says something else or accepts the login.
    fn retry(&mut self, now: Instant) -> Effect {
        self.delay_until = None;
        let Some(username) = self.username.clone() else {
            // No account to retry — nothing sane to do but go back to the
            // tiles.
            return self.abandon(String::new(), now);
        };
        let kept = std::mem::take(&mut self.message);
        let effect = self.start_conversation(username);
        if self.base_failure_delay.is_zero() {
            self.message = kept;
            self.message.keep_from_earlier_login();
        }
        effect
    }

    /// Escape, or the idle timeout, while a session is under configuration.
    /// `now` becomes [`Self::last_activity`] — **M-4** (docs/REVIEW-v0.1.md)
    /// reads it back as the moment `Cancelling` started, for
    /// [`Self::check_cancelling_timeout`]'s watchdog.
    fn cancel(&mut self, now: Instant) -> Effect {
        self.clear_secret();
        self.prompt = None;
        self.message.clear();
        self.rejected_until = None;
        self.delay_until = None;
        self.state = State::Cancelling;
        self.last_activity = now;
        Effect::Cancel(self.new_request())
    }

    /// Same as [`Self::cancel`], but leaves an error message for the `Cancelling`
    /// frame that follows. **M-3** (docs/REVIEW-v0.1.md): [`Self::cancel`]
    /// clears `self.message` as part of its own reset, so the copy has to be
    /// set *after* it runs, not before — hence this helper rather than two
    /// call-site lines that would be easy to get backwards.
    /// [`Self::return_to_idle`] clears `message` again once the cancel's reply
    /// lands, so the copy is visible for one frame only; that is accepted (see
    /// the finding) rather than threading the message through
    /// `Cancelling`/`Idle` for a misconfiguration this rare.
    fn cancel_with(&mut self, now: Instant, copy: String) -> Effect {
        let effect = self.cancel(now);
        self.message.push(Notice::error(copy));
        effect
    }

    /// **M-4.** `Cancelling`'s watchdog: if `cancel_session`'s reply never
    /// arrives at all — the socket wedges, greetd is SIGSTOPped — the surface
    /// must not sit here forever. The password is already zeroized
    /// (`cancel`'s own job).
    ///
    /// The replies stay owed, and may arrive during the next login, which then
    /// waits behind them ([`STILL_BUSY_COPY`]). They cannot be taken for its
    /// own: they carry older ids. Nor can that login get hold of the old
    /// session, even if greetd accepts the old password in the meantime: the
    /// cancel is ahead of the new `create_session` in the queue, and greetd
    /// refuses a `create_session` while it still holds a session.
    fn check_cancelling_timeout(&mut self, now: Instant) -> Effect {
        if now.duration_since(self.last_activity) >= CANCELLING_TIMEOUT {
            self.return_to_idle();
        }
        Effect::None
    }

    /// **M-4.** `Starting`'s watchdog: if `start_session`'s reply never
    /// arrives, "Starting niri…" must not sit on screen forever with no key
    /// that does anything. Returns to `Selecting`, never `Idle`, and without a
    /// `cancel_session`. greetd would accept one, but it would do nothing:
    /// `start_session` takes the session out of the slot that a cancel
    /// empties, and the cancel would wait in the queue behind it.
    ///
    /// That also means the start cannot be taken back. If greetd accepts it
    /// after all, its reply is dropped here, greetd refuses every new login
    /// ("a session is already scheduled"), and about five seconds later it
    /// ends the greeter and starts the session of the user who did log in.
    ///
    /// **Never an exit path**: `main.rs`'s `HANDED_OFF` flag (H-1) must stay
    /// false on this route, and nothing here touches it.
    fn check_starting_timeout(&mut self, now: Instant) -> Effect {
        if now.duration_since(self.last_activity) >= STARTING_TIMEOUT {
            self.abandon(STARTING_TIMEOUT_COPY.to_string(), now)
        } else {
            Effect::None
        }
    }

    /// Asks for the cancel that makes greetd let go of a failed session. The
    /// caller puts the id into the effect it returns.
    fn release_session(&mut self) -> RequestId {
        let request = self.new_request();
        self.cleanup_cancel = Some(request);
        request
    }

    /// greetd ended the login with an error: back to the tiles with a message,
    /// and release the session that greetd may still hold. Every error reply
    /// that does not lead to [`Self::fail`] comes through here.
    fn abandon_and_release(&mut self, copy: String, now: Instant) -> Effect {
        let effect = self.abandon(copy, now);
        let request = self.release_session();
        match effect {
            Effect::Focus(field) => Effect::CancelAndFocus(request, field),
            // `abandon` asks for the focus or for nothing.
            _ => Effect::Cancel(request),
        }
    }

    /// Back to the tiles with an error message; the conversation has to start
    /// over.
    /// Sends no cancel, so a caller that got an error from greetd wants
    /// [`Self::abandon_and_release`].
    fn abandon(&mut self, copy: String, now: Instant) -> Effect {
        self.clear_secret();
        self.prompt = None;
        self.username = None;
        self.delay_until = None;
        // This login is over, so the next field has refused nothing.
        self.rejected_until = None;
        // Below what greetd said on the way here, which may be the reason.
        self.message.drop_earlier();
        self.message.push(Notice::error(copy));
        self.state = State::Selecting;
        self.last_activity = now;

        if self.tile_count() > 0 && !self.username_field_open {
            self.focus = FocusTarget::Tile(self.preselected_index());
            Effect::None
        } else {
            // The username field is what the user will type into next, and
            // iced's focus is currently on a password field that this frame
            // removes from the tree.
            self.username_field_open = true;
            self.focus = FocusTarget::Field;
            Effect::Focus(username_input_id())
        }
    }

    // ---- The power cluster ------------------------------------------------

    /// A power button took the mouse's hover. **M-2** (docs/REVIEW-v0.1.md):
    /// unlike [`Self::choose`]'s `TileFocused` counterpart, this moves only
    /// [`Self::hovered`] — never [`Self::focus`], the keyboard ring
    /// [`Self::activate_focus`] reads. The power cluster sits outside the
    /// centred stack the ring otherwise lives in, so the pointer crosses it
    /// incidentally; moving the ring there left a stray hover one Enter away
    /// from arming a shutdown the user never meant to reach. Reachable from
    /// every state but `Exiting` (see [`Self::update`]'s guarded arm).
    fn focus_power(&mut self, action: PowerAction, now: Instant) -> Effect {
        self.last_activity = now;
        self.hovered = Some(action);
        Effect::None
    }

    /// The mouse left a power button. **M-2.** The other half of
    /// [`Self::focus_power`] — without it, [`Self::hovered`] would stick to
    /// whichever button was last entered even after the pointer moved away.
    fn blur_power(&mut self, now: Instant) -> Effect {
        self.last_activity = now;
        self.hovered = None;
        Effect::None
    }

    /// A power button was clicked, or Enter landed on one while
    /// `Selecting` (via [`Self::activate_focus`]). The first activation
    /// for a given action arms [`Self::power_confirm`]; a second one on
    /// the *same* action inside [`power::CONFIRM_WINDOW`] produces
    /// [`Effect::Power`] and disarms. A first activation while a
    /// *different* action is armed simply re-arms for the new one — a
    /// stray click elsewhere must not accidentally confirm the original
    /// choice.
    fn activate_power(&mut self, action: PowerAction, now: Instant) -> Effect {
        self.last_activity = now;
        self.focus = FocusTarget::Power(action);
        // A fresh attempt supersedes whatever the last one reported.
        self.power_error = None;

        match self.power_confirm {
            // `confirm.is_ripe(now)`: a same-action activation that arrives
            // too soon (a double click, a bouncing key) falls through to
            // the `_` arm below and simply re-arms. One press arrives here
            // once (see `event_to_message`), so this is not what keeps a
            // single press from doing both.
            Some(confirm)
                if confirm.action == action && confirm.is_ripe(now) && !confirm.is_expired(now) =>
            {
                self.power_confirm = None;
                Effect::Power(action)
            }
            _ => {
                self.power_confirm = Some(power::Confirm::arm(action, now));
                Effect::None
            }
        }
    }

    /// One [`TICK`] of the confirm window. Disarms once
    /// [`power::CONFIRM_WINDOW`] has run out with no second click — see
    /// [`Self::subscription`] for the timer this answers.
    fn count_down_power_confirm(&mut self, now: Instant) -> Effect {
        if self
            .power_confirm
            .is_some_and(|confirm| confirm.is_expired(now))
        {
            self.power_confirm = None;
        }
        Effect::None
    }

    /// `modules::power::execute`'s result came back. Success needs no
    /// acknowledgement (see [`Message::PowerCompleted`]'s doc comment);
    /// failure populates [`Self::power_error`], the power cluster's own
    /// message line.
    fn power_completed(&mut self, result: Result<(), String>, now: Instant) -> Effect {
        self.last_activity = now;
        if let Err(copy) = result {
            self.power_error = Some(copy);
        }
        Effect::None
    }

    /// Back to rest, with every buffer cleared.
    fn return_to_idle(&mut self) {
        self.clear_secret();
        self.username = None;
        self.username_input.clear();
        self.username_field_open = false;
        self.prompt = None;
        self.message.clear();
        self.delay_until = None;
        self.rejected_until = None;
        self.state = State::Idle;
        // `failures` deliberately survives — see its field doc comment.
    }

    // ---- Small helpers ---------------------------------------------------

    /// Replace the buffer with an empty one, zeroizing the old contents via
    /// [`Password`]'s `Drop`.
    fn clear_secret(&mut self) {
        self.password = Password::default();
    }

    fn mark_active(&mut self, now: Instant) -> Effect {
        self.last_activity = now;
        Effect::None
    }

    /// The idle check for states with no session to cancel.
    fn check_idle(&mut self, now: Instant) -> Effect {
        if now.duration_since(self.last_activity) >= self.timeout {
            self.return_to_idle();
        }
        Effect::None
    }

    /// The idle check for states that *do* hold a greetd session.
    fn check_idle_or_cancel(&mut self, now: Instant) -> Effect {
        if now.duration_since(self.last_activity) >= self.timeout {
            return self.cancel(now);
        }
        Effect::None
    }

    fn expire_rejection(&mut self, now: Instant) {
        if self.rejected_until.is_some_and(|until| now >= until) {
            self.rejected_until = None;
        }
    }

    /// A `Step` that answers an older request, or that arrived in a state
    /// that expects none. Logged by
    /// **variant name only** — greetd's own wording may name an account or
    /// a PAM module, and this is a line nobody is reading in context.
    fn ignore_step(&mut self, step: &Step) -> Effect {
        eprintln!(
            "modgud: ignoring a late {} reply while {:?}",
            step_kind(step),
            self.state
        );
        Effect::None
    }

    fn move_focus(&mut self, movement: focus::Move, now: Instant) -> Effect {
        self.last_activity = now;
        let layout = self.layout();
        let Some(next) = focus::advance(&layout, self.focus, movement) else {
            return Effect::None;
        };
        if next == self.focus {
            return Effect::None;
        }
        self.focus = next;
        // A text field only receives keystrokes while iced considers it
        // focused, so moving *onto* the field has to hand iced's focus over
        // as well as move our own ring.
        if next == FocusTarget::Field {
            Effect::Focus(username_input_id())
        } else {
            Effect::None
        }
    }

    /// What is on screen, for `modules::focus`. While `Selecting`,
    /// [`Self::view`] draws from this too, so a key cannot reach something
    /// that is not drawn.
    fn layout(&self) -> focus::Layout {
        let tiles = self.tile_count();
        focus::Layout {
            tiles,
            // The last tile of the strip. With no user tiles there is no
            // strip, and the username field is open already.
            not_listed: self.state == State::Selecting && tiles > 0,
            field: self.username_field_open || self.prompt.is_some(),
            sessions: self.session_pill_count(),
            // Always present, matching `Self::power_view` being drawn
            // regardless of `state` — this module's doc comment, "The power
            // cluster ignores this machine's own state". Tab/arrow *reach* is
            // still `Selecting`-only (only `Self::move_focus` consults this
            // layout at all); a mouse click reaches every button
            // unconditionally via `Self::activate_power`.
            power: power::ALL.to_vec(),
        }
    }

    /// How many user tiles are drawn. `show-user-list = false` hides them all
    /// (`docs/ARCHITECTURE.md`, "Decisions", Users row).
    fn tile_count(&self) -> usize {
        if self.show_user_list {
            self.users.users.len()
        } else {
            0
        }
    }

    /// How many session pills are drawn. Gated three ways: only while
    /// `Selecting` (session choice belongs with the rest of the pre-login
    /// picks — tiles and the username field — not mid-conversation), only when
    /// `show_sessions` is configured, and only when there is more than one
    /// session to choose between (style guide §7: "Session choices only when
    /// configured and more than one session is installed" — a lone
    /// session has nothing to select).
    fn session_pill_count(&self) -> usize {
        if self.state == State::Selecting && self.show_sessions && self.sessions.sessions.len() > 1
        {
            self.sessions.sessions.len()
        } else {
            0
        }
    }

    /// The tile the surface wakes on: `last-user` from the state file, else
    /// the first one.
    fn preselected_index(&self) -> usize {
        self.last_user
            .as_deref()
            .and_then(|last| {
                self.users
                    .users
                    .iter()
                    .position(|user| user.name.as_str() == last)
            })
            .unwrap_or(0)
    }

    /// The account the current conversation belongs to, when it is one of
    /// the listed ones.
    ///
    /// With `show-user-list = false` it is always `None`, also for a typed name
    /// that has an account. Everything that is drawn about a user comes from
    /// here, so nothing on the screen tells whether the name exists. `main.rs`
    /// does not even look the accounts up then; this holds without that.
    fn chosen_user(&self) -> Option<&User> {
        if !self.show_user_list {
            return None;
        }
        let username = self.username.as_deref()?;
        self.users
            .users
            .iter()
            .find(|user| user.name.as_str() == username)
    }

    /// greetd's current question. Only the tests read it — `view` has the
    /// whole [`Prompt`] in hand — so it is compiled only for them rather
    /// than carrying a dead-code allow.
    #[cfg(test)]
    fn prompt_text(&self) -> Option<&str> {
        self.prompt.as_ref().map(|prompt| prompt.text.as_str())
    }

    // ---- Subscription ----------------------------------------------------

    /// The two timers, each armed only where it can fire: the idle-timeout
    /// tick while the surface is awake with a live (or forming) session,
    /// and the failure countdown while `Delaying`. At rest, neither is
    /// armed — an idle greeter still redraws only on the clock's minute
    /// tick.
    pub fn subscription(&self) -> Subscription<Message> {
        let state_timer = if self.ticks() {
            iced::time::every(TICK).map(|_instant| Message::Tick)
        } else if self.counts_down() {
            iced::time::every(TICK).map(|_instant| Message::FailureDelayElapsed)
        } else {
            Subscription::none()
        };

        // Independent of `state_timer` above — a power confirm can be
        // armed in *any* state (see this module's doc comment), including
        // `Idle`, where `state_timer` is otherwise `Subscription::none()`.
        let confirm_timer = if self.power_confirm.is_some() {
            iced::time::every(TICK).map(|_instant| Message::PowerConfirmElapsed)
        } else {
            Subscription::none()
        };

        Subscription::batch([state_timer, confirm_timer])
    }

    /// The predicate [`Self::subscription`] branches on, split out because
    /// `iced::Subscription`'s `Debug` carries no recipe information, so "is
    /// the timer running?" is only assertable at this level.
    fn ticks(&self) -> bool {
        matches!(
            self.state,
            State::Selecting
                | State::Creating
                | State::Prompting
                | State::Authenticating
                // **M-4** (docs/REVIEW-v0.1.md): before this, neither state
                // armed any timer at all, so a greetd that never answered
                // `cancel_session`/`start_session` left the surface stuck
                // forever with no key that did anything. The `Message::Tick`
                // arms these two states route to —
                // `check_cancelling_timeout`/`check_starting_timeout` — are
                // their watchdogs.
                | State::Cancelling
                | State::Starting
        )
    }

    fn counts_down(&self) -> bool {
        self.state == State::Delaying
    }

    // ---- View ------------------------------------------------------------

    /// The awake surface: tiles, or the chosen account and greetd's
    /// question, plus the message line. `main.rs` only calls this when
    /// [`Self::is_awake`] — at rest the centre holds only the clock and date
    /// (`docs/ARCHITECTURE.md`, "Decisions", Reveal row).
    pub fn view(&self, t: &Theme) -> Element<'_, Message> {
        let mut stack = column![]
            .align_x(Center)
            .spacing(t.sizes.lock_stack_gap)
            .width(Length::Shrink);

        if self.session_failed {
            stack = stack.push(
                error_text(t, Chrome::Shell, SESSION_FAILED_COPY)
                    .size(t.typography.role(TypeRole::Secondary).size),
            );
        }

        match self.state {
            // `main.rs` does not call this at rest; an empty column is the
            // total-function answer rather than an `unreachable!`.
            State::Idle => {}
            State::Selecting => {
                // Drawn from the same description that Tab and the arrows
                // walk, so the keyboard cannot reach what is not here.
                let shown = self.layout();
                if shown.not_listed {
                    stack = stack.push(self.tiles(t));
                }
                if shown.field {
                    stack = stack.push(self.username_field(t));
                }
                // The session choices of style guide §7, drawn here as pills
                // below the field, and last in this column regardless of whether
                // the field itself is open, so the row's position does not
                // jump depending on tile vs. "Not listed?" state.
                if shown.sessions > 0 {
                    stack = stack.push(self.sessions_view(t));
                }
            }
            // Neither state renders the greetd conversation — `Starting`'s own
            // screen title is the whole point, and `Exiting` is the same frame
            // held one instant longer while the process is on its way out (see
            // `Self::starting_view`'s doc comment).
            State::Starting | State::Exiting => {
                stack = stack.push(self.starting_view(t));
            }
            _ => {
                stack = stack.push(self.account(t));
                if let Some(prompt) = &self.prompt {
                    stack = stack.push(
                        text(prompt.text.as_str())
                            .font(ui_font_regular(t))
                            .size(t.typography.role(TypeRole::Body).size)
                            .color(t.ground(Chrome::Shell).text.secondary.into_iced()),
                    );
                    stack = stack.push(self.answer_field(t, prompt));
                }
            }
        }

        let lines = self.message_lines();
        if !lines.is_empty() {
            let mut messages = column![].align_x(Center).spacing(t.sizes.pill_gap);
            for (kind, line) in lines {
                messages = messages.push(match kind {
                    NoticeKind::Error => error_text(t, Chrome::Shell, line),
                    NoticeKind::Info => text(line)
                        .font(ui_font_regular(t))
                        .size(t.typography.role(TypeRole::Body).size)
                        .color(t.ground(Chrome::Shell).interaction.accent_text.into_iced()),
                });
            }
            stack = stack.push(messages);
        }

        stack.into()
    }

    /// The lines under the field, from top to bottom: [`Self::message`], or
    /// [`STILL_BUSY_COPY`] alone while this login's `create_session` waits for
    /// greetd to answer older requests. Waiting for an earlier login is not an
    /// error: it can still go on by itself.
    ///
    /// Requests wait behind each other for the socket, so without this line a
    /// greetd that is still busy, or that never answers, would look like a
    /// login that does nothing. It is worked out on every draw rather than
    /// stored, so it goes away by itself when the old replies arrive and
    /// greetd turns to the new request.
    fn message_lines(&self) -> Vec<(NoticeKind, &str)> {
        if self.waits_for_older_replies() {
            vec![(NoticeKind::Info, STILL_BUSY_COPY)]
        } else {
            self.message.lines().collect()
        }
    }

    /// The newest of [`Self::message_lines`].
    #[cfg(test)]
    fn message_line(&self) -> Option<&str> {
        self.message_lines().last().map(|&(_, line)| line)
    }

    /// What kind of line [`Self::message_line`] is.
    #[cfg(test)]
    fn message_kind(&self) -> NoticeKind {
        self.message_lines()
            .last()
            .map_or(NoticeKind::Info, |&(kind, _)| kind)
    }

    /// Whether this login's `create_session` is still behind older requests.
    fn waits_for_older_replies(&self) -> bool {
        self.state == State::Creating && self.in_flight > 1
    }

    /// The top-right power cluster: three bare-icon buttons (shutdown,
    /// reboot, suspend), each with its own label. **Rendered
    /// unconditionally by `main.rs`**, regardless of [`Self::is_awake`] —
    /// see this module's doc comment, "The power cluster ignores this
    /// machine's own state". Each button's label (style guide §8,
    /// "Bare-icon menu") shows either its plain name (hovered/focused) or
    /// [`PowerAction::confirm_copy`] (armed). A D-Bus failure from the last
    /// attempt is a separate widget, [`Self::power_error_view`].
    pub fn power_view(&self, t: &Theme) -> Element<'_, Message> {
        let mut cluster = row![].spacing(t.sizes.lock_stack_gap).align_y(Center);

        for action in power::ALL {
            let armed = self
                .power_confirm
                .is_some_and(|confirm| confirm.action == action);
            // Emphasis follows the hover ([`Self::hovered`], mouse-only —
            // M-2), the keyboard ring landing here via Tab, or the confirm
            // being armed. Hover deliberately does **not** move `self.focus`
            // any more — see `Self::focus_power`'s doc comment.
            let chosen = self.focus == FocusTarget::Power(action);
            let emphasized = armed || self.hovered == Some(action) || chosen;
            // The ring says "Enter presses this", which is only true while
            // `Selecting`. A click moves `self.focus` here in every state,
            // and at rest or at a prompt Enter then does something else.
            let focused = chosen && self.state == State::Selecting;
            let caption = if armed {
                action.confirm_copy()
            } else {
                action.label()
            };

            let item = power::cluster_item(
                t,
                action,
                caption,
                emphasized,
                focused,
                Some(Message::PowerChosen(action)),
            );
            cluster = cluster.push(
                mouse_area(item)
                    .on_enter(Message::PowerFocused(action))
                    .on_exit(Message::PowerBlurred),
            );
        }

        cluster.into()
    }

    /// The D-Bus failure from the last power action, if there is one.
    ///
    /// Kept apart from [`Self::power_view`] so that `main.rs` can put it
    /// under the whole cluster: inside the buttons' own widget, a long error
    /// would widen that widget and push the buttons and the battery aside.
    pub fn power_error_view(&self, t: &Theme) -> Option<Element<'_, Message>> {
        let error = self.power_error.as_ref()?;
        let line = error_text(t, Chrome::Shell, error.as_str())
            .size(t.typography.role(TypeRole::Secondary).size)
            .align_x(iced::alignment::Horizontal::Right)
            // A D-Bus error name can be one word wider than the window.
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph);
        Some(line.into())
    }

    /// The §7 tile strip: every listed account, then "Not listed?".
    fn tiles(&self, t: &Theme) -> Element<'_, Message> {
        let mut strip = row![].spacing(t.sizes.lock_stack_gap).align_y(Center);

        for (index, user) in self.users.users.iter().enumerate() {
            let focused = self.focus == FocusTarget::Tile(index);
            let content = column![
                avatar::view(t, Chrome::Shell, &user.avatar, t.sizes.avatar_lock),
                text(user.display_name.clone())
                    .font(ui_font(t))
                    .size(t.typography.role(TypeRole::InputLarge).size),
            ]
            .align_x(Center)
            .spacing(t.sizes.pill_gap);

            let tile = button(content)
                .padding(t.sizes.popover_padding)
                // Style guide §4, "Touch": `sizes.hit_target_touch` (44, listed
                // in §5) is the minimum on the lock screen and greeter. The
                // avatar alone is already taller; the floor is stated so a
                // future icon-only tile cannot fall below it.
                .height(Length::Shrink)
                .style(style::button::selection_tile(
                    t,
                    Chrome::Shell,
                    focused,
                    focused,
                ))
                .on_press(Message::TileChosen(Choice::User(index)));

            // The pointer moves the focus ring too, so the ring always
            // agrees with what a click would do — iced's `button` has no
            // hover message of its own, hence the wrapper.
            strip = strip.push(mouse_area(tile).on_enter(Message::TileFocused(index)));
        }

        let not_listed_focused = self.focus == FocusTarget::NotListed;
        // The same column shape as a user tile, with the theme's person glyph
        // (`avatar::placeholder`, a `UserRound` in the initials disc) where
        // the avatar would be, so the strip reads as one row of tiles. The
        // disc is taller than the 44 px hit-target floor, so `Length::Shrink`
        // matches the user tiles above rather than pinning a fixed height.
        let not_listed_content = column![
            avatar::placeholder(t, Chrome::Shell, t.sizes.avatar_lock),
            text("Not listed?")
                .font(ui_font(t))
                .size(t.typography.role(TypeRole::InputLarge).size),
        ]
        .align_x(Center)
        .spacing(t.sizes.pill_gap);
        strip = strip.push(
            button(not_listed_content)
                .padding(t.sizes.popover_padding)
                .height(Length::Shrink)
                .style(style::button::selection_tile(
                    t,
                    Chrome::Shell,
                    not_listed_focused,
                    not_listed_focused,
                ))
                .on_press(Message::TileChosen(Choice::NotListed)),
        );

        strip.into()
    }

    /// The session-pill row: the session choices of style guide §7. Drawn here
    /// as pills below the field, one per [`Self::sessions`] entry. Only ever
    /// reached through [`Self::view`]'s `Selecting` arm, guarded by
    /// [`Self::session_pill_count`] — see that method's doc comment for the
    /// three-way gate.
    ///
    /// `style::button::list_row` rather than `selection_tile`: the tiles
    /// above are square grid tiles at `radius.tile`, but a session pill is a
    /// plain text pill at `radius.row` — the distinction style guide §8,
    /// "Lists, menus and grids", draws between a row (`list_row`) and a grid
    /// tile (`selection_tile`).
    fn sessions_view(&self, t: &Theme) -> Element<'_, Message> {
        let mut strip = row![].spacing(t.sizes.pill_gap).align_y(Center);

        for (index, session) in self.sessions.sessions.iter().enumerate() {
            let selected = self.selected_session == index;
            let focused = self.focus == FocusTarget::Session(index);

            let name = text(session.name.clone())
                .font(ui_font(t))
                .size(t.typography.role(TypeRole::Body).size);
            // A row has a fixed height and pads its sides only. Padding the
            // top and bottom too would leave the name no height at all. iced's
            // `button` puts its content at the top, so a container as tall as
            // the pill centres it, as `widget::disclosure_row` does.
            let pill = button(container(name).height(Length::Fill).align_y(Center))
                .padding([0.0, t.sizes.popover_padding])
                .height(Length::Fixed(t.sizes.list_row))
                .style(style::button::list_row(t, Chrome::Shell, selected, focused))
                .on_press(Message::SessionChosen(index));

            strip = strip.push(pill);
        }

        strip.into()
    }

    /// The account the conversation belongs to: its avatar and display
    /// name when it is a listed one, otherwise just the typed username. With
    /// the list hidden, it is always just the typed username.
    fn account(&self, t: &Theme) -> Element<'_, Message> {
        let name = self
            .chosen_user()
            .map(|user| user.display_name.clone())
            .or_else(|| self.username.clone())
            .unwrap_or_default();

        let mut stack = column![].align_x(Center).spacing(t.sizes.pill_gap);
        if let Some(user) = self.chosen_user() {
            stack = stack.push(avatar::view(
                t,
                Chrome::Shell,
                &user.avatar,
                t.sizes.avatar_lock,
            ));
        }
        stack = stack.push(
            text(name)
                .font(ui_font(t))
                .size(t.typography.role(TypeRole::InputLarge).size)
                .color(t.ground(Chrome::Shell).text.primary.into_iced()),
        );
        stack.into()
    }

    /// The `Starting`/`Exiting` surface: a full-screen title, style guide §1's
    /// `Title` role in the display face, centred over the
    /// `LockAwake` scrim `main.rs` already draws for every awake state. Unlike
    /// [`Self::account`]'s `InputLarge`-sized text, this is the same
    /// visual weight as [`crate::modules::clock::Clock`]'s at-rest clock line
    /// — the greeter's one other full-size title — because a handoff in
    /// progress deserves the same prominence as the clock it is about to
    /// replace.
    fn starting_view(&self, t: &Theme) -> Element<'_, Message> {
        text(STARTING_COPY)
            .font(display_font(t))
            .size(t.typography.role(TypeRole::Title).size)
            .color(t.ground(Chrome::Shell).text.primary.into_iced())
            .into()
    }

    /// The "Not listed?" username field. Never masked — a username is not a
    /// secret, and typing one blind is a needless way to fail a login.
    fn username_field(&self, t: &Theme) -> Element<'_, Message> {
        let field = text_input("Username", &self.username_input)
            .id(username_input_id())
            .font(ui_font_regular(t))
            .size(t.typography.role(TypeRole::InputLarge).size)
            .padding(field_padding(t))
            .width(Length::Fixed(t.sizes.popover_width))
            .style(style::text_input::prompt(t, Chrome::Shell))
            // No `on_submit`: Enter comes from the window's key listener
            // only. See `event_to_message`.
            .on_input(Message::UsernameChanged);
        field.into()
    }

    /// greetd's answer field. Disabled while a response is in flight. After a
    /// wrong password, the next question's field wears the rejected ring for
    /// [`REJECTED_FOR`].
    fn answer_field(&self, t: &Theme, prompt: &Prompt) -> Element<'_, Message> {
        // Only `Prompting` accepts input: in `Authenticating` a response is
        // already in flight, and in `Delaying` the attempt is being waited
        // out. `on_input` being `None` is what iced reads as "disabled".
        let accepting = self.state == State::Prompting;

        // The two prompt styles are distinct opaque closure types, so the
        // choice has to be boxed rather than branched around the builder.
        let rejected = self.rejected_until.is_some();
        let styling: FieldStyle = if rejected {
            Box::new(style::text_input::prompt_rejected(t, Chrome::Shell))
        } else {
            Box::new(style::text_input::prompt(t, Chrome::Shell))
        };

        text_input("", self.password.displayable())
            .id(password_input_id())
            .secure(prompt.secret)
            .font(ui_font_regular(t))
            .size(t.typography.role(TypeRole::InputLarge).size)
            .padding(field_padding(t))
            .width(Length::Fixed(t.sizes.popover_width))
            .style(move |theme, status| styling(theme, status))
            .on_input_maybe(accepting.then_some(|value: String| {
                // The `String` iced hands over is moved straight into a
                // zeroizing buffer and never copied again on this side.
                Message::Changed(Password::new(value))
            }))
            // No `on_submit`, as in `Self::username_field`.
            .into()
    }
}

// ---------------------------------------------------------------------------
// Free functions
// ---------------------------------------------------------------------------

/// One of libmidgard's two prompt-field styles, chosen at render time.
///
/// `style::text_input::prompt` and `::prompt_rejected` return distinct
/// opaque `impl Fn` types, so the choice between them cannot be an
/// `if`/`else` around the builder call — it has to be boxed, and the boxed
/// type is worth a name.
type FieldStyle = Box<dyn Fn(&iced::Theme, text_input::Status) -> text_input::Style>;

/// iced's default `LineHeight::Relative(1.3)` (verified in
/// `iced_core-0.14.0/src/text.rs`). Not a design token — it is a property
/// of the renderer — but [`field_padding`] needs it to turn the
/// `field_lock` height token into the padding iced actually accepts, since
/// `text_input` has no `height` builder.
const DEFAULT_LINE_HEIGHT: f32 = 1.3;

/// Vertical padding that makes an `InputLarge`-sized field exactly
/// `field_lock` (62 px) tall, with `popover_padding` either side. Every
/// number comes from a token; the arithmetic is the derivation, spelled out
/// here rather than as a constant.
fn field_padding(t: &Theme) -> iced::Padding {
    let content = t.typography.role(TypeRole::InputLarge).size * DEFAULT_LINE_HEIGHT;
    let vertical = ((t.sizes.field_lock - content) / 2.0).max(0.0);
    iced::Padding {
        top: vertical,
        right: t.sizes.popover_padding,
        bottom: vertical,
        left: t.sizes.popover_padding,
    }
}

/// `failure_delay × min(failures, 5)` — the escalating, greeter-side delay
/// (`docs/ARCHITECTURE.md`, "Reveal state machine").
///
/// `config.rs` already limits the setting; `base` is limited here too, so that
/// no `GreeterConfig`, however it was built, can overflow the arithmetic.
fn failure_delay(base: Duration, failures: u32) -> Duration {
    base.min(Duration::from_secs(MAX_FAILURE_DELAY_SECS))
        .saturating_mul(failures.min(MAX_FAILURE_MULTIPLIER))
}

/// The wrong-password copy. Rounded **up** so the last second still reads
/// "1 s" rather than "0 s".
fn countdown_copy(remaining: Duration) -> String {
    let seconds = remaining
        .as_secs()
        .saturating_add(u64::from(remaining.subsec_nanos() > 0));
    format!("Incorrect password. Try again in {seconds} s.")
}

/// Whether the previous boot's session died inside
/// [`SESSION_FAILED_WINDOW_SECS`].
///
/// A clock that went backwards (`now_unix` earlier than the recorded start)
/// reads as "not recent": a wrong banner on a login screen teaches people
/// to ignore it.
fn session_failed(state: &SavedState, now_unix: u64) -> bool {
    match state.last_session_started_at {
        Some(started) => now_unix
            .checked_sub(started)
            .is_some_and(|elapsed| elapsed < SESSION_FAILED_WINDOW_SECS),
        None => false,
    }
}

/// A [`Step`]'s variant name, with none of its payload — the only thing
/// this module ever logs about a reply.
fn step_kind(step: &Step) -> &'static str {
    match step {
        Step::Prompt { .. } => "prompt",
        Step::Info(_) => "info",
        Step::Error(_) => "error",
        Step::Success => "success",
        Step::Failed(_) => "auth_error",
        Step::Unavailable(_) => "error",
    }
}

/// Maps a raw iced event to a reveal message, or `None` to ignore it.
///
/// Split out of the subscription closure so the routing rules are a pure
/// function and can be unit-tested (there is no way to synthesise an
/// `iced::Subscription`'s output without a running runtime).
///
/// Note on Escape: iced's `text_input` *captures* it, so `main.rs`'s listener
/// deliberately ignores the event status — a status-filtered listener would
/// never see the Escape that dismisses the prompt.
///
/// **This is the only place that makes [`Message::Submitted`] out of Enter**,
/// so that one press is one message. The text fields have no `on_submit`: a
/// focused field with one would publish a second copy of the same press, and
/// with the ring on a power button the two copies would count as two
/// activations. The listener hears Enter whether or not a field has iced's
/// focus. A held key is one press too, so its repeats are dropped; without
/// that, holding Enter would confirm a power action on its own.
pub fn event_to_message(event: &iced::Event) -> Option<Message> {
    use iced::keyboard::{key::Named, Event as Keyboard, Key};
    use iced::mouse::Event as Mouse;
    use iced::touch::Event as Touch;

    match event {
        iced::Event::Keyboard(Keyboard::KeyPressed {
            key,
            modifiers,
            repeat,
            ..
        }) => match key {
            Key::Named(Named::Escape) => Some(Message::Dismissed),
            // `then_some` is `None` for a repeat.
            Key::Named(Named::Enter) => (!repeat).then_some(Message::Submitted),
            Key::Named(Named::Tab) => Some(Message::FocusMoved(if modifiers.shift() {
                focus::Move::Previous
            } else {
                focus::Move::Next
            })),
            Key::Named(Named::ArrowLeft) => Some(Message::FocusMoved(focus::Move::Left)),
            Key::Named(Named::ArrowRight) => Some(Message::FocusMoved(focus::Move::Right)),
            Key::Named(Named::ArrowUp) => Some(Message::FocusMoved(focus::Move::Up)),
            Key::Named(Named::ArrowDown) => Some(Message::FocusMoved(focus::Move::Down)),
            // Any other key at all wakes (`docs/ARCHITECTURE.md`, Reveal row).
            // The key itself is dropped here and never reaches the machine.
            _ => Some(Message::Woke),
        },
        iced::Event::Mouse(Mouse::ButtonPressed(_)) => Some(Message::Woke),
        iced::Event::Touch(Touch::FingerPressed { .. }) => Some(Message::Woke),
        // Everything else — pointer motion, key releases, window events —
        // is not activity for this purpose. Moving the mouse must not wake
        // the greeter: a nudged desk would light the screen all night.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    // `unwrap`/`expect` are banned on this crate's runtime paths
    // (`CLAUDE.md`), and the gate in `docs/DISPATCH.md` enforces that with
    // `-D clippy::unwrap_used -D clippy::expect_used` over `--all-targets`.
    // A test is not a runtime path: a failed `expect` here is how a test
    // reports a broken fixture, and rewriting each one as a match would
    // make the failures harder to read, not the greeter safer.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::backend::{Backend, Call, FakeBackend};
    use crate::fake_server::testing::instant;
    use crate::fake_server::{Config, Progress, Reply, Scenario, Session as FakeSession, Slots};
    use crate::modules::session::{self, Session};
    use crate::modules::users::{Roster, User};
    use midgard::avatar::Avatar;
    use std::sync::Arc;

    const PASSWORD: &str = "hunter2";

    fn roster(names: &[&str]) -> Roster {
        Roster {
            users: names
                .iter()
                .enumerate()
                .map(|(index, name)| User {
                    name: (*name).to_string(),
                    display_name: format!("{name} the tester"),
                    uid: 1000 + index as u32,
                    avatar: Avatar::Initials("T".to_string()),
                })
                .collect(),
        }
    }

    #[test]
    fn a_picture_that_arrives_later_goes_on_its_users_tile() {
        let mut reveal = Reveal::new(
            &GreeterConfig::default(),
            &SavedState::default(),
            Instant::now(),
            0,
        );
        reveal.set_users(roster(&["ada", "bob"]));
        let focus = reveal.focus;

        reveal.set_picture(
            "bob",
            iced::widget::image::Handle::from_rgba(1, 1, vec![0; 4]),
        );

        let users = &reveal.users.users;
        assert!(matches!(users[0].avatar, avatar::Avatar::Initials(_)));
        assert!(matches!(users[1].avatar, avatar::Avatar::Photo(_)));
        assert_eq!(reveal.focus, focus);
    }

    /// A miniature `main.rs`: it performs the effects the machine returns
    /// against a [`FakeBackend`] and feeds every resulting [`Step`] back in,
    /// exactly the way `Greeter::update`'s `Effect` arms do. Tests therefore
    /// exercise the whole loop — machine, effect, backend, step — not just
    /// one `update` call.
    struct Harness {
        reveal: Reveal,
        backend: Arc<FakeBackend>,
        now: Instant,
        effects: Vec<String>,
    }

    impl Harness {
        fn new(script: impl IntoIterator<Item = Step>, users: &[&str]) -> Self {
            Self::with_config(
                script,
                users,
                GreeterConfig::default(),
                SavedState::default(),
            )
        }

        fn with_config(
            script: impl IntoIterator<Item = Step>,
            users: &[&str],
            config: GreeterConfig,
            state: SavedState,
        ) -> Self {
            let now = Instant::now();
            let mut reveal = Reveal::new(&config, &state, now, 0);
            reveal.set_users(roster(users));
            Harness {
                reveal,
                backend: Arc::new(FakeBackend::new(script)),
                now,
                effects: Vec::new(),
            }
        }

        /// Deliver one message and run the resulting effect chain to
        /// quiescence.
        async fn send(&mut self, message: Message) {
            let mut effect = self.reveal.update(message, self.now);
            // A guard rather than `loop {}`: a machine that ping-ponged
            // between two effects would hang the test run instead of
            // failing it.
            for _ in 0..32 {
                self.effects.push(format!("{effect:?}"));
                let step = match effect {
                    // `Effect::Power` never produces a `Step` — greetd has
                    // no part in it. A real run would separately call
                    // `modules::power::execute` and feed `PowerCompleted`
                    // back through `send` again; the power-cluster tests
                    // below do exactly that by hand rather than teaching
                    // this harness about a second, unrelated backend.
                    Effect::None | Effect::Focus(_) | Effect::Exit | Effect::Power(_) => return,
                    Effect::CreateSession(_, username) => {
                        self.backend.create_session(username).await
                    }
                    Effect::Respond(_, response) => self.backend.respond(response).await,
                    Effect::Cancel(_) | Effect::CancelAndFocus(..) => {
                        self.backend.cancel_session().await
                    }
                    Effect::Start { cmd, env, .. } => self.backend.start_session(cmd, env).await,
                };
                effect = self.reveal.update(self.reply(step), self.now);
            }
            panic!("the effect chain did not settle");
        }

        /// greetd's answer to the newest request.
        fn reply(&self, step: Step) -> Message {
            Message::Step(self.reveal.newest_request, step)
        }

        /// Wake, then choose the first tile — the shape almost every test
        /// below starts from.
        async fn choose_first_user(&mut self) {
            self.send(Message::Woke).await;
            self.send(Message::TileChosen(Choice::User(0))).await;
        }

        async fn type_and_submit(&mut self, value: &str) {
            self.send(Message::Changed(Password::new(value.to_string())))
                .await;
            self.send(Message::Submitted).await;
        }

        fn advance(&mut self, by: Duration) {
            self.now += by;
        }

        fn calls(&self) -> Vec<Call> {
            self.backend.calls()
        }
    }

    fn password_ok() -> Vec<Step> {
        vec![
            Step::Prompt {
                secret: true,
                text: "Password:".to_string(),
            },
            Step::Success,
            Step::Success,
        ]
    }

    // ---- The happy path --------------------------------------------------

    #[tokio::test]
    async fn the_ok_path_reaches_the_exit_edge() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);

        harness.choose_first_user().await;
        assert_eq!(harness.reveal.state, State::Prompting);

        harness.type_and_submit(PASSWORD).await;

        assert_eq!(harness.reveal.state, State::Exiting);
        assert!(harness.effects.iter().any(|effect| effect == "Exit"));
        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: true },
                Call::StartSession {
                    cmd: vec!["niri-session".to_string()],
                    env: vec![
                        "XDG_SESSION_TYPE=wayland".to_string(),
                        "XDG_CURRENT_DESKTOP=niri".to_string(),
                    ],
                },
            ]
        );
    }

    #[tokio::test]
    async fn the_password_buffer_is_empty_after_respond() {
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                // Nothing after the prompt: the machine parks in
                // `Authenticating` with the response in flight, which is
                // exactly the window this test cares about.
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness
            .send(Message::Changed(Password::new(PASSWORD.to_string())))
            .await;
        assert!(!harness.reveal.password.is_empty());

        // Take the effect directly rather than through the harness, so the
        // buffer is inspected at the moment the response leaves.
        let effect = harness.reveal.update(Message::Submitted, harness.now);
        assert!(matches!(effect, Effect::Respond(_, Some(_))));
        assert!(
            harness.reveal.password.is_empty(),
            "the password stayed in the machine after Respond"
        );
    }

    #[tokio::test]
    async fn an_empty_submission_never_reaches_greetd() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.choose_first_user().await;

        harness.send(Message::Submitted).await;

        assert_eq!(harness.reveal.state, State::Prompting);
        assert_eq!(harness.calls(), vec![Call::CreateSession("jordan".into())]);
    }

    // ---- Failure and the escalating delay --------------------------------

    #[tokio::test]
    async fn a_wrong_password_delays_then_re_creates_the_session() {
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Failed("pam_authenticate: Authentication failure".to_string()),
                Step::Success, // the cancel's own reply
                // The re-created session's prompt.
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness.type_and_submit("wrong").await;

        assert_eq!(harness.reveal.state, State::Delaying);
        assert!(harness.reveal.password.is_empty());
        assert_eq!(harness.reveal.failures, 1);
        assert!(harness
            .reveal
            .message_line()
            .is_some_and(|copy| copy.contains("Incorrect password")));

        // Not yet.
        harness.send(Message::FailureDelayElapsed).await;
        assert_eq!(harness.reveal.state, State::Delaying);

        harness.advance(Duration::from_secs(2));
        harness.send(Message::FailureDelayElapsed).await;

        assert_eq!(harness.reveal.state, State::Prompting);
        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: true },
                // The failed session cannot continue, so the retry is a
                // fresh `create_session`, never another `respond`. greetd
                // refuses it unless the failed one is cancelled first.
                Call::CancelSession,
                Call::CreateSession("jordan".to_string()),
            ]
        );
    }

    /// The field stays on screen for the delay, disabled, with no layout jump.
    #[tokio::test]
    async fn the_field_stays_up_and_disabled_while_delaying() {
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Failed("no".to_string()),
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness.type_and_submit("wrong").await;

        assert_eq!(harness.reveal.state, State::Delaying);
        assert_eq!(harness.reveal.prompt_text(), Some("Password:"));
        // The rejected ring is on for its 1.2 s, and the layout still has a
        // field in it for focus traversal.
        assert!(harness.reveal.rejected_until.is_some());
        assert!(harness.reveal.layout().field);
    }

    #[tokio::test]
    async fn the_failure_delay_escalates_and_is_capped() {
        let base = Duration::from_secs(2);
        assert_eq!(failure_delay(base, 1), Duration::from_secs(2));
        assert_eq!(failure_delay(base, 3), Duration::from_secs(6));
        assert_eq!(failure_delay(base, 5), Duration::from_secs(10));
        // Capped at five failures' worth.
        assert_eq!(failure_delay(base, 6), Duration::from_secs(10));
        assert_eq!(failure_delay(base, 99), Duration::from_secs(10));
    }

    /// The arithmetic holds for any number, not only for what `config.rs`
    /// lets through.
    #[test]
    fn the_failure_delay_arithmetic_takes_the_largest_values() {
        assert_eq!(
            failure_delay(Duration::MAX, u32::MAX),
            Duration::from_secs(300)
        );
        assert_eq!(failure_delay(Duration::MAX, 0), Duration::ZERO);
        assert!(countdown_copy(Duration::MAX).contains("Try again in"));
    }

    /// Adding the delay to the clock used to overflow on the first wrong
    /// password.
    #[tokio::test]
    async fn the_largest_failure_delay_does_not_panic_on_a_wrong_password() {
        let mut harness = Harness::with_config(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Failed("no".to_string()),
            ],
            &["jordan"],
            GreeterConfig {
                failure_delay: u64::MAX,
                ..GreeterConfig::default()
            },
            SavedState::default(),
        );

        harness.choose_first_user().await;
        harness.type_and_submit("wrong").await;

        assert_eq!(harness.reveal.state, State::Delaying);
        assert_eq!(
            harness.reveal.delay_until,
            Some(harness.now + Duration::from_secs(60))
        );
        assert_eq!(
            harness.reveal.message_line(),
            Some("Incorrect password. Try again in 60 s.")
        );
    }

    #[tokio::test]
    async fn a_second_failure_waits_longer_than_the_first() {
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Failed("no".to_string()),
                Step::Success, // the cancel's own reply
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Failed("no".to_string()),
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness.type_and_submit("wrong").await;
        harness.advance(Duration::from_secs(2));
        harness.send(Message::FailureDelayElapsed).await;
        harness.type_and_submit("wrong again").await;

        assert_eq!(harness.reveal.state, State::Delaying);
        assert_eq!(harness.reveal.failures, 2);
        // Four seconds, not two: still delaying after the first two.
        harness.advance(Duration::from_secs(2));
        harness.send(Message::FailureDelayElapsed).await;
        assert_eq!(harness.reveal.state, State::Delaying);
    }

    // ---- The greetd conversation's other shapes --------------------------

    #[tokio::test]
    async fn the_expired_password_chain_answers_four_prompts() {
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Info("You are required to change your password immediately".to_string()),
                Step::Prompt {
                    secret: true,
                    text: "Current password:".to_string(),
                },
                Step::Prompt {
                    secret: true,
                    text: "New password:".to_string(),
                },
                Step::Prompt {
                    secret: true,
                    text: "Retype new password:".to_string(),
                },
                Step::Success,
                Step::Success,
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        // 1: the original password. The info arrives as its answer and is
        // acked without the user seeing a field.
        harness.type_and_submit(PASSWORD).await;
        assert_eq!(harness.reveal.state, State::Prompting);
        assert_eq!(harness.reveal.prompt_text(), Some("Current password:"));

        harness.type_and_submit(PASSWORD).await;
        assert_eq!(harness.reveal.prompt_text(), Some("New password:"));

        harness.type_and_submit("new one").await;
        assert_eq!(harness.reveal.prompt_text(), Some("Retype new password:"));

        harness.type_and_submit("new one").await;

        assert_eq!(harness.reveal.state, State::Exiting);
        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: true },
                // The auto-ack for the info message: no password.
                Call::Respond { secret: false },
                Call::Respond { secret: true },
                Call::Respond { secret: true },
                Call::Respond { secret: true },
                Call::StartSession {
                    cmd: vec!["niri-session".to_string()],
                    env: vec![
                        "XDG_SESSION_TYPE=wayland".to_string(),
                        "XDG_CURRENT_DESKTOP=niri".to_string(),
                    ],
                },
            ]
        );
    }

    #[tokio::test]
    async fn an_info_message_is_acked_without_a_password() {
        // The fingerprint scenario: greetd answers `create_session` with an
        // info message and then succeeds — no password field ever appears.
        let mut harness = Harness::new(
            vec![
                Step::Info("Place your finger on the reader".to_string()),
                Step::Success,
                Step::Success,
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;

        assert_eq!(harness.reveal.state, State::Exiting);
        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: false },
                Call::StartSession {
                    cmd: vec!["niri-session".to_string()],
                    env: vec![
                        "XDG_SESSION_TYPE=wayland".to_string(),
                        "XDG_CURRENT_DESKTOP=niri".to_string(),
                    ],
                },
            ]
        );
    }

    #[tokio::test]
    async fn an_error_message_is_shown_and_acked() {
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Error("Account expired".to_string()),
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness.type_and_submit(PASSWORD).await;

        assert_eq!(harness.reveal.message_line(), Some("Account expired"));
        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: true },
                Call::Respond { secret: false },
            ]
        );
    }

    #[tokio::test]
    async fn a_greetd_error_shows_its_message_and_returns_to_selecting() {
        let mut harness = Harness::new(
            vec![Step::Unavailable("failed to create session".to_string())],
            &["jordan"],
        );

        harness.choose_first_user().await;

        assert_eq!(harness.reveal.state, State::Selecting);
        assert_eq!(
            harness.reveal.message_line(),
            Some("failed to create session")
        );
        assert!(harness.reveal.password.is_empty());
    }

    #[tokio::test]
    async fn a_failed_start_returns_to_selecting_rather_than_the_prompt() {
        // greetd's session is gone by then, so the only way forward is a
        // fresh `create_session` — which only `Selecting` leads to.
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Success,
                Step::Unavailable("failed to start session".to_string()),
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness.type_and_submit(PASSWORD).await;

        assert_eq!(harness.reveal.state, State::Selecting);
        assert_eq!(
            harness.reveal.message_line(),
            Some("failed to start session")
        );
        assert!(!harness.effects.iter().any(|effect| effect == "Exit"));
    }

    // ---- Cancelling and the races ----------------------------------------

    #[tokio::test]
    async fn escape_while_authenticating_cancels_and_the_late_step_is_ignored() {
        let mut harness = Harness::new(
            vec![Step::Prompt {
                secret: true,
                text: "Password:".to_string(),
            }],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness
            .send(Message::Changed(Password::new(PASSWORD.to_string())))
            .await;
        // Submit without letting the harness deliver the answer, so the
        // response is still "in flight" when Escape arrives.
        let effect = harness.reveal.update(Message::Submitted, harness.now);
        assert!(matches!(effect, Effect::Respond(_, Some(_))));
        let respond = harness.reveal.newest_request;
        assert_eq!(harness.reveal.state, State::Authenticating);

        let effect = harness.reveal.update(Message::Dismissed, harness.now);
        assert!(matches!(effect, Effect::Cancel(_)));
        assert_eq!(harness.reveal.state, State::Cancelling);

        // The in-flight response now lands. It must be dropped — but this
        // is only *one* of the two round trips still outstanding (the
        // `respond` from `submit` and the `cancel_session` `Dismissed` just
        // sent), so `Cancelling` must not fold to `Idle` yet — see H-2
        // (docs/REVIEW-v0.1.md). Before that fix, this single
        // reply ended the cancel outright, leaving the *second* reply
        // (the cancel's own) to land wherever the machine went next.
        let effect = harness
            .reveal
            .update(Message::Step(respond, Step::Success), harness.now);
        assert!(matches!(effect, Effect::None));
        assert_eq!(
            harness.reveal.state,
            State::Cancelling,
            "one outstanding reply landing must not end a cancel with another still in flight"
        );

        // The cancel's own reply lands next. Only now does the machine
        // reach rest — never `Starting`, whatever either reply said.
        let effect = harness
            .reveal
            .update(harness.reply(Step::Success), harness.now);
        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.state, State::Idle);
        assert!(harness.reveal.password.is_empty());
        assert!(harness.reveal.username.is_none());
    }

    #[tokio::test]
    async fn a_reply_to_an_abandoned_request_cannot_be_mistaken_for_an_answer_to_a_new_session() {
        // docs/REVIEW-v0.1.md H-2, the full failure scenario traced there:
        // two greetd round trips (R1 = the abandoned `respond`, R2 = the
        // `cancel_session` that followed it) are outstanding at once. If
        // `Cancelling` left on the *first* reply regardless of which one it
        // was, a new session started while R2 was still in flight would let
        // R2's reply (a stale `Step::Success`) reach `Creating` and hand off
        // to `start_session` with no authentication performed at all.
        let mut harness = Harness::new(
            vec![Step::Prompt {
                secret: true,
                text: "Password:".to_string(),
            }],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness
            .send(Message::Changed(Password::new(PASSWORD.to_string())))
            .await;

        // R1: submit, held in flight.
        let effect = harness.reveal.update(Message::Submitted, harness.now);
        assert!(matches!(effect, Effect::Respond(_, Some(_))));
        let respond = harness.reveal.newest_request;

        // R2: Escape cancels while R1 is still outstanding.
        let effect = harness.reveal.update(Message::Dismissed, harness.now);
        assert!(matches!(effect, Effect::Cancel(_)));
        assert_eq!(harness.reveal.state, State::Cancelling);

        // R1's reply lands. R2 is still outstanding, so the machine must
        // stay in `Cancelling` — never `Idle`, which is what would let the
        // next tile click start a fresh `Creating` for R2's reply to land
        // in.
        let effect = harness
            .reveal
            .update(Message::Step(respond, Step::Success), harness.now);
        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.state, State::Cancelling);

        // While still `Cancelling`, nothing but a `Step` (or a power
        // action) can move the machine — a tile click here must be a
        // no-op, not the start of a new, unauthenticated `Creating`.
        let effect = harness
            .reveal
            .update(Message::TileChosen(Choice::User(0)), harness.now);
        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.state, State::Cancelling);

        // R2's reply — the cancel's own — finally lands, and only now does
        // the machine reach `Idle`.
        let effect = harness
            .reveal
            .update(harness.reply(Step::Success), harness.now);
        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.state, State::Idle);
    }

    #[tokio::test]
    async fn the_idle_timeout_during_prompting_cancels_the_session() {
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Success, // the cancel's own reply
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness
            .send(Message::Changed(Password::new(PASSWORD.to_string())))
            .await;

        harness.advance(IDLE_TIMEOUT);
        harness.send(Message::Tick).await;

        assert_eq!(harness.reveal.state, State::Idle);
        assert!(harness.reveal.password.is_empty());
        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::CancelSession,
            ]
        );
    }

    #[tokio::test]
    async fn typing_pushes_the_idle_timeout_back() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.choose_first_user().await;

        harness.advance(IDLE_TIMEOUT - TICK);
        harness
            .send(Message::Changed(Password::new("h".to_string())))
            .await;
        harness.advance(TICK);
        harness.send(Message::Tick).await;

        assert_eq!(harness.reveal.state, State::Prompting);
    }

    #[tokio::test]
    async fn submitting_while_authenticating_is_a_no_op() {
        let mut harness = Harness::new(
            vec![Step::Prompt {
                secret: true,
                text: "Password:".to_string(),
            }],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness
            .send(Message::Changed(Password::new(PASSWORD.to_string())))
            .await;
        let _ = harness.reveal.update(Message::Submitted, harness.now);

        let effect = harness.reveal.update(Message::Submitted, harness.now);

        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.state, State::Authenticating);
        assert_eq!(
            harness.calls(),
            vec![Call::CreateSession("jordan".to_string())],
            "a second Enter sent a second response"
        );
    }

    #[tokio::test]
    async fn a_step_arriving_at_rest_is_ignored() {
        let mut harness = Harness::new(vec![], &["jordan"]);

        let effect = harness
            .reveal
            .update(harness.reply(Step::Success), harness.now);

        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.state, State::Idle);
    }

    #[tokio::test]
    async fn any_key_wakes_the_surface_but_escape_does_not() {
        for (name, message) in [
            ("Woke", Message::Woke),
            ("Tab", Message::FocusMoved(focus::Move::Next)),
            ("Enter", Message::Submitted),
        ] {
            let mut harness = Harness::new(password_ok(), &["jordan"]);
            harness.send(message).await;
            assert_eq!(
                harness.reveal.state,
                State::Selecting,
                "{name} did not reveal the tiles"
            );
        }

        // Escape at rest is not a wake — and emphatically not an exit.
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        let effect = harness.reveal.update(Message::Dismissed, harness.now);
        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.state, State::Idle);
    }

    #[tokio::test]
    async fn escape_at_the_tile_list_returns_to_rest() {
        let mut harness = Harness::new(vec![], &["jordan"]);
        harness.send(Message::Woke).await;
        assert!(harness.reveal.is_awake());

        harness.send(Message::Dismissed).await;

        assert_eq!(harness.reveal.state, State::Idle);
        assert!(!harness.reveal.is_awake());
    }

    // ---- The power cluster ------------------------------------------------

    #[tokio::test]
    async fn a_first_click_arms_the_confirm_without_executing() {
        let mut harness = Harness::new(vec![], &["jordan"]);

        let effect = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::PowerOff), harness.now);

        assert!(matches!(effect, Effect::None));
        assert_eq!(
            harness.reveal.power_confirm.map(|c| c.action),
            Some(PowerAction::PowerOff)
        );
    }

    #[tokio::test]
    async fn a_second_click_on_the_same_action_within_the_window_executes() {
        let mut harness = Harness::new(vec![], &["jordan"]);

        let _ = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::Reboot), harness.now);
        // A real second click is deliberate and comes well after the first
        // — advance past `MIN_CONFIRM_GAP` (M-1) so this test models an
        // actual repeat click, not a double click.
        harness.advance(power::MIN_CONFIRM_GAP);
        let effect = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::Reboot), harness.now);

        assert!(matches!(effect, Effect::Power(PowerAction::Reboot)));
        assert!(harness.reveal.power_confirm.is_none(), "should disarm");
    }

    #[tokio::test]
    async fn m1_one_enters_double_delivery_cannot_both_arm_and_confirm_a_power_action() {
        // docs/REVIEW-v0.1.md M-1: two activations at the same `Instant` are
        // not two deliberate acts. Enter no longer arrives twice (see
        // `one_enter_in_a_text_field_submits_once`); this pins the minimum
        // gap that also covers a double click or a bouncing key.
        let mut harness = Harness::new(vec![], &["jordan"]);
        harness.send(Message::Woke).await;
        harness.reveal.focus = FocusTarget::Power(PowerAction::PowerOff);

        let first = harness.reveal.update(Message::Submitted, harness.now);
        let second = harness.reveal.update(Message::Submitted, harness.now);

        assert!(matches!(first, Effect::None));
        assert!(
            matches!(second, Effect::None),
            "a same-instant second Submitted must not execute the power action"
        );
        assert_eq!(
            harness.reveal.power_confirm.map(|c| c.action),
            Some(PowerAction::PowerOff),
            "the action should still be armed, awaiting a genuine second press"
        );
    }

    #[tokio::test]
    async fn a_second_click_after_the_window_re_arms_instead_of_executing() {
        let mut harness = Harness::new(vec![], &["jordan"]);

        let _ = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::Suspend), harness.now);
        harness.advance(power::CONFIRM_WINDOW);
        let effect = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::Suspend), harness.now);

        assert!(matches!(effect, Effect::None));
        assert_eq!(
            harness.reveal.power_confirm.map(|c| c.action),
            Some(PowerAction::Suspend),
            "an expired confirm should re-arm, not silently vanish"
        );
    }

    #[tokio::test]
    async fn a_click_on_a_different_action_re_arms_for_that_one() {
        let mut harness = Harness::new(vec![], &["jordan"]);

        let _ = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::PowerOff), harness.now);
        let effect = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::Reboot), harness.now);

        assert!(
            matches!(effect, Effect::None),
            "a stray click on Reboot must not confirm the original PowerOff"
        );
        assert_eq!(
            harness.reveal.power_confirm.map(|c| c.action),
            Some(PowerAction::Reboot)
        );
    }

    #[tokio::test]
    async fn power_confirm_elapsed_disarms_only_once_the_window_has_passed() {
        let mut harness = Harness::new(vec![], &["jordan"]);
        let _ = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::PowerOff), harness.now);

        harness.advance(power::CONFIRM_WINDOW - Duration::from_millis(1));
        let _ = harness
            .reveal
            .update(Message::PowerConfirmElapsed, harness.now);
        assert!(
            harness.reveal.power_confirm.is_some(),
            "one tick early must still be armed"
        );

        harness.advance(Duration::from_millis(1));
        let _ = harness
            .reveal
            .update(Message::PowerConfirmElapsed, harness.now);
        assert!(harness.reveal.power_confirm.is_none());
    }

    #[tokio::test]
    async fn a_dbus_failure_sets_the_clusters_own_message_line() {
        let mut harness = Harness::new(vec![], &["jordan"]);

        let effect = harness.reveal.update(
            Message::PowerCompleted(Err("logind said no".to_string())),
            harness.now,
        );

        assert!(matches!(effect, Effect::None));
        assert_eq!(
            harness.reveal.power_error.as_deref(),
            Some("logind said no")
        );
    }

    #[tokio::test]
    async fn success_clears_nothing_and_sets_no_message() {
        let mut harness = Harness::new(vec![], &["jordan"]);
        harness.reveal.power_error = Some("stale".to_string());

        let effect = harness
            .reveal
            .update(Message::PowerCompleted(Ok(())), harness.now);

        assert!(matches!(effect, Effect::None));
        // `Ok` genuinely does nothing to `power_error` — only a fresh
        // `activate_power` call clears a stale message (see that method).
        assert_eq!(harness.reveal.power_error.as_deref(), Some("stale"));
    }

    #[tokio::test]
    async fn a_fresh_activation_clears_a_stale_error() {
        let mut harness = Harness::new(vec![], &["jordan"]);
        harness.reveal.power_error = Some("stale".to_string());

        let _ = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::Suspend), harness.now);

        assert_eq!(harness.reveal.power_error, None);
    }

    /// The whole point of the power cluster's design ("The power cluster
    /// ignores this machine's own state"): a click reaches [`Effect::Power`]
    /// from states that have nothing to do with the login flow at all — `Idle`
    /// included, and mid-conversation states like `Prompting` and
    /// `Authenticating`.
    #[tokio::test]
    async fn power_clicks_work_from_every_state_except_exiting() {
        for state in every_state() {
            let mut harness = Harness::new(password_ok(), &["jordan"]);
            drive_to(&mut harness, state).await;

            let _ = harness
                .reveal
                .update(Message::PowerChosen(PowerAction::PowerOff), harness.now);
            // A real second click, not M-1's same-instant double-delivery
            // — see `m1_one_enters_double_delivery_cannot_both_arm_and_confirm_a_power_action`
            // for that scenario.
            harness.advance(power::MIN_CONFIRM_GAP);
            let effect = harness
                .reveal
                .update(Message::PowerChosen(PowerAction::PowerOff), harness.now);

            if state == State::Exiting {
                assert!(
                    !matches!(effect, Effect::Power(_)),
                    "Exiting must never start a new power action"
                );
            } else {
                assert!(
                    matches!(effect, Effect::Power(PowerAction::PowerOff)),
                    "{state:?} did not let a power click through"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_power_click_does_not_disturb_the_login_state_underneath_it() {
        // Clicking a power button while a password prompt is up must not
        // cancel the greetd conversation or touch the field — only a
        // *second confirming* click executes anything, and even then
        // nothing about the login flow itself changes.
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.choose_first_user().await;
        assert_eq!(harness.reveal.state, State::Prompting);

        let _ = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::Suspend), harness.now);

        assert_eq!(harness.reveal.state, State::Prompting);
        assert_eq!(harness.calls().len(), 1, "no extra greetd call was made");
    }

    // ---- One key press is one message -------------------------------------

    /// The messages one press of Enter produces, from both places that can
    /// produce one: the widgets on screen, and then the window's own key
    /// listener. The widgets are the real ones from [`Reveal::view`], with
    /// iced's focus in `focused` (a text field), as `Effect::Focus` leaves it.
    /// `repeat` is what a held key sends after its first event. Laid out with
    /// the software renderer, so no display is needed.
    fn press_enter(
        reveal: &Reveal,
        focused: Option<iced::widget::Id>,
        repeat: bool,
    ) -> Vec<Message> {
        use iced::advanced::renderer::Headless;
        use iced::advanced::widget::{operation, Tree};
        use iced::advanced::{clipboard, layout, Layout, Shell};
        use iced::keyboard::{key, Event as Keyboard, Key, Location, Modifiers};

        let event = iced::Event::Keyboard(Keyboard::KeyPressed {
            key: Key::Named(key::Named::Enter),
            modified_key: Key::Named(key::Named::Enter),
            physical_key: key::Physical::Code(key::Code::Enter),
            location: Location::Standard,
            modifiers: Modifiers::default(),
            text: None,
            repeat,
        });
        let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            iced::Font::DEFAULT,
            iced::Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("the software renderer needs no display");
        let theme = Theme::classic(midgard::theme::Mode::Dark);

        let mut view = reveal.view(&theme);
        let mut tree = Tree::new(view.as_widget());
        let window = iced::Size::new(1280.0, 800.0);
        let limits = layout::Limits::new(iced::Size::ZERO, window);
        let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
        if let Some(id) = focused {
            let mut focus = operation::focusable::focus::<()>(id);
            view.as_widget_mut()
                .operate(&mut tree, Layout::new(&node), &renderer, &mut focus);
        }

        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        view.as_widget_mut().update(
            &mut tree,
            &event,
            Layout::new(&node),
            iced::mouse::Cursor::Unavailable,
            &renderer,
            &mut clipboard::Null,
            &mut shell,
            &iced::Rectangle::with_size(window),
        );
        messages.extend(event_to_message(&event));
        messages
    }

    /// Delivers one press of Enter and returns the power actions it ran.
    fn enter_runs(
        harness: &mut Harness,
        focused: Option<iced::widget::Id>,
        repeat: bool,
    ) -> Vec<PowerAction> {
        press_enter(&harness.reveal, focused, repeat)
            .into_iter()
            .filter_map(
                |message| match harness.reveal.update(message, harness.now) {
                    Effect::Power(action) => Some(action),
                    _ => None,
                },
            )
            .collect()
    }

    /// The three ways to have the ring on "Shut down", each with the text
    /// field that still holds iced's focus there, if there is one.
    async fn on_the_power_off_button() -> Vec<(&'static str, Harness, Option<iced::widget::Id>)> {
        let hidden = GreeterConfig {
            show_user_list: false,
            ..GreeterConfig::default()
        };
        let mut cases = vec![
            ("the user list", Harness::new(vec![], &["jordan"]), None),
            (
                "the Not listed? name field",
                Harness::new(vec![], &["jordan"]),
                Some(username_input_id()),
            ),
            (
                "the hidden user list",
                Harness::with_config(vec![], &["jordan"], hidden, SavedState::default()),
                Some(username_input_id()),
            ),
        ];
        for (name, harness, field) in &mut cases {
            harness.send(Message::Woke).await;
            if *name == "the Not listed? name field" {
                assert!(field.is_some());
                harness.send(Message::TileChosen(Choice::NotListed)).await;
            }
            while harness.reveal.focus != FocusTarget::Power(PowerAction::PowerOff) {
                harness.send(Message::FocusMoved(focus::Move::Next)).await;
            }
        }
        cases
    }

    #[tokio::test]
    async fn the_enter_after_a_confirming_one_only_asks_again() {
        for (name, mut harness, field) in on_the_power_off_button().await {
            let mut ran = Vec::new();
            for _ in 0..3 {
                ran.extend(enter_runs(&mut harness, field.clone(), false));
                harness.advance(Duration::from_millis(800));
            }

            assert_eq!(ran, vec![PowerAction::PowerOff], "{name}");
            assert!(harness.reveal.power_confirm.is_some(), "{name}");

            // The second deliberate press since the action ran.
            assert_eq!(
                enter_runs(&mut harness, field, false),
                vec![PowerAction::PowerOff],
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn a_held_enter_is_one_press() {
        for (name, mut harness, field) in on_the_power_off_button().await {
            let mut ran = enter_runs(&mut harness, field.clone(), false);
            // Past niri's repeat delay, then a few repeats.
            harness.advance(Duration::from_millis(600));
            for _ in 0..5 {
                ran.extend(enter_runs(&mut harness, field.clone(), true));
                harness.advance(Duration::from_millis(40));
            }

            assert_eq!(ran, vec![], "{name}");
        }
    }

    #[tokio::test]
    async fn a_failed_power_action_can_be_tried_again() {
        for (name, mut harness, field) in on_the_power_off_button().await {
            for round in 0..2 {
                assert_eq!(enter_runs(&mut harness, field.clone(), false), vec![]);
                harness.advance(power::MIN_CONFIRM_GAP);
                assert_eq!(
                    enter_runs(&mut harness, field.clone(), false),
                    vec![PowerAction::PowerOff],
                    "{name}, round {round}"
                );
                harness
                    .send(Message::PowerCompleted(Err("logind said no".to_string())))
                    .await;
                assert!(harness.reveal.power_error.is_some(), "{name}");
                harness.advance(Duration::from_millis(800));
            }
        }
    }

    #[tokio::test]
    async fn one_enter_in_a_text_field_submits_once() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.send(Message::Woke).await;
        harness.send(Message::TileChosen(Choice::NotListed)).await;
        harness
            .send(Message::UsernameChanged("jordan".to_string()))
            .await;

        let typed_name = press_enter(&harness.reveal, Some(username_input_id()), false);
        assert!(
            matches!(typed_name.as_slice(), [Message::Submitted]),
            "{typed_name:?}"
        );
        harness.send(Message::Submitted).await;
        assert_eq!(harness.reveal.state, State::Prompting);

        harness
            .send(Message::Changed(Password::new(PASSWORD.to_string())))
            .await;
        let password = press_enter(&harness.reveal, Some(password_input_id()), false);
        assert!(
            matches!(password.as_slice(), [Message::Submitted]),
            "{password:?}"
        );
        for message in password {
            harness.send(message).await;
        }
        assert!(harness.calls().contains(&Call::Respond { secret: true }));
    }

    // ---- Sessions and the Starting handoff --------------------------------

    fn two_sessions() -> session::List {
        session::List {
            sessions: vec![
                Session {
                    name: "Niri".to_string(),
                    exec: vec!["niri-session".to_string()],
                    desktop_names: vec!["niri".to_string()],
                },
                Session {
                    name: "GNOME".to_string(),
                    exec: vec!["gnome-session".to_string()],
                    desktop_names: vec!["GNOME".to_string(), "GNOME-Classic".to_string()],
                },
            ],
        }
    }

    #[test]
    fn the_starting_copy_matches_the_architecture_doc() {
        // The literal wording in `docs/ARCHITECTURE.md`'s Handoff row.
        // Pinned as its own assertion so a future edit to the
        // constant has to touch this test deliberately.
        assert_eq!(STARTING_COPY, "Starting niri…");
    }

    #[tokio::test]
    async fn hand_off_sends_the_default_sessions_cmd_and_env() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);

        harness.choose_first_user().await;
        harness.type_and_submit(PASSWORD).await;

        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: true },
                Call::StartSession {
                    cmd: vec!["niri-session".to_string()],
                    env: vec![
                        "XDG_SESSION_TYPE=wayland".to_string(),
                        "XDG_CURRENT_DESKTOP=niri".to_string(),
                    ],
                },
            ]
        );
    }

    /// greetd reads the command with a shell, so what goes out is quoted for
    /// one (`session::Session::start_command`).
    #[tokio::test]
    async fn hand_off_quotes_an_argument_with_a_space_for_greetds_shell() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.reveal.sessions = two_sessions();
        for session in &mut harness.reveal.sessions.sessions {
            session.exec = vec!["run".to_string(), "a b".to_string()];
        }

        harness.choose_first_user().await;
        harness.type_and_submit(PASSWORD).await;

        let calls = harness.calls();
        let Some(Call::StartSession { cmd, .. }) = calls.last() else {
            panic!("no start_session: {calls:?}");
        };
        assert_eq!(cmd, &["run", "'a b'"]);
    }

    #[tokio::test]
    async fn hand_off_uses_the_selected_sessions_exec_and_desktop_names() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.reveal.sessions = two_sessions();
        harness.reveal.selected_session = 1;

        harness.choose_first_user().await;
        harness.type_and_submit(PASSWORD).await;

        assert_eq!(
            harness.calls().last(),
            Some(&Call::StartSession {
                cmd: vec!["gnome-session".to_string()],
                env: vec![
                    "XDG_SESSION_TYPE=wayland".to_string(),
                    "XDG_CURRENT_DESKTOP=GNOME:GNOME-Classic".to_string(),
                ],
            })
        );
    }

    #[tokio::test]
    async fn an_out_of_range_selected_session_cancels_the_session_rather_than_starting() {
        // M-3 (docs/REVIEW-v0.1.md): `hand_off` runs only *after* greetd
        // has answered `success` — the session is already configured and
        // authenticated. Before this fix, the local state gave up on it
        // without telling greetd, leaving an authenticated session alive
        // and stranding every later login attempt behind it (greetd
        // refuses a second `create_session` while one is still open). The
        // fix sends `cancel_session` instead of silently walking away —
        // the third scripted `Step::Success` below is that cancel's own
        // reply.
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        // The list shrank (or was never populated) under a stale index —
        // `hand_off` must not panic or index out of bounds.
        harness.reveal.sessions = session::List::default();

        harness.choose_first_user().await;
        harness.type_and_submit(PASSWORD).await;

        assert_eq!(
            harness.reveal.state,
            State::Idle,
            "cancelling with nothing outstanding folds all the way to rest"
        );
        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: true },
                Call::CancelSession,
            ],
            "hand_off must cancel the authenticated session, not abandon it uncancelled"
        );
        assert!(
            !harness
                .calls()
                .iter()
                .any(|call| matches!(call, Call::StartSession { .. })),
            "a session that does not exist must never reach start_session"
        );
    }

    #[tokio::test]
    async fn reaching_starting_leaves_the_message_line_untouched() {
        // Drives the machine to the exact instant `hand_off` runs, without
        // letting the harness perform `start_session` and race past
        // `Starting` — mirrors `the_password_buffer_is_empty_after_respond`'s
        // hand-driven style for the same reason.
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Success,
            ],
            &["jordan"],
        );

        harness.choose_first_user().await;
        harness
            .send(Message::Changed(Password::new(PASSWORD.to_string())))
            .await;
        let effect = harness.reveal.update(Message::Submitted, harness.now);
        let Effect::Respond(_, response) = effect else {
            panic!("expected Respond, got {effect:?}");
        };
        let step = harness.backend.respond(response).await;

        let start_effect = harness.reveal.update(harness.reply(step), harness.now);

        assert_eq!(harness.reveal.state, State::Starting);
        assert_eq!(harness.reveal.message_line(), None);
        assert!(matches!(start_effect, Effect::Start { .. }));
    }

    #[tokio::test]
    async fn choosing_a_session_pill_updates_the_selection_and_focus() {
        let mut harness = Harness::new(vec![], &["jordan"]);
        harness.reveal.sessions = two_sessions();
        harness.send(Message::Woke).await;

        harness.send(Message::SessionChosen(1)).await;

        assert_eq!(harness.reveal.selected_session, 1);
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Session(1));
    }

    #[tokio::test]
    async fn an_out_of_range_session_choice_is_ignored() {
        let mut harness = Harness::new(vec![], &["jordan"]);
        harness.send(Message::Woke).await;

        harness.send(Message::SessionChosen(9)).await;

        assert_eq!(harness.reveal.selected_session, 0);
    }

    #[tokio::test]
    async fn enter_on_a_focused_session_pill_selects_it() {
        let mut harness = Harness::new(vec![], &["jordan"]);
        harness.reveal.sessions = two_sessions();
        harness.send(Message::Woke).await;
        harness.reveal.focus = focus::FocusTarget::Session(1);

        let effect = harness.reveal.update(Message::Submitted, harness.now);

        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.selected_session, 1);
    }

    #[tokio::test]
    async fn session_pills_need_show_sessions_and_more_than_one_session() {
        let mut harness = Harness::new(vec![], &["jordan"]);
        harness.send(Message::Woke).await;
        assert_eq!(
            harness.reveal.layout().sessions,
            0,
            "show_sessions is off by default"
        );

        harness.reveal.show_sessions = true;
        assert_eq!(
            harness.reveal.layout().sessions,
            0,
            "one session is nothing to choose between"
        );

        harness.reveal.sessions = two_sessions();
        assert_eq!(harness.reveal.layout().sessions, 2);
    }

    #[tokio::test]
    async fn session_pills_leave_the_tab_ring_outside_selecting() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.reveal.show_sessions = true;
        harness.reveal.sessions = two_sessions();

        harness.choose_first_user().await;
        assert_eq!(harness.reveal.state, State::Prompting);

        assert_eq!(
            harness.reveal.layout().sessions,
            0,
            "sessions are a pre-login pick, not a mid-conversation one"
        );
    }

    #[test]
    fn new_preselects_the_last_session_by_name() {
        // The default (`show_sessions #false`) list's one entry is named
        // after `session_command` itself — see `modules::session::
        // default_list` — so a matching `last-session` resolves to it.
        let config = GreeterConfig {
            session_command: "sway".to_string(),
            ..GreeterConfig::default()
        };
        let state = SavedState {
            last_session: Some("sway".to_string()),
            ..SavedState::default()
        };

        let reveal = Reveal::new(&config, &state, Instant::now(), 0);

        assert_eq!(reveal.selected_session, 0);
    }

    #[test]
    fn new_falls_back_to_the_first_session_for_an_unknown_last_session() {
        let state = SavedState {
            last_session: Some("nonexistent".to_string()),
            ..SavedState::default()
        };

        let reveal = Reveal::new(&GreeterConfig::default(), &state, Instant::now(), 0);

        assert_eq!(reveal.selected_session, 0);
    }

    // ---- The exit-edge invariant -----------------------------------------

    /// **The exit-code invariant, as an executable assertion** (mirrors
    /// saola-lockscreen's `unlock_is_produced_by_exactly_one_state_and_message`).
    ///
    /// Walks the whole cross product of states × messages and asserts that
    /// exactly one pair produces [`Effect::Exit`]: `Starting` +
    /// `Step(Success)`. Any new arm that reaches the exit edge fails here.
    #[tokio::test]
    async fn exit_is_produced_by_exactly_one_state_and_message() {
        let mut exiting = Vec::new();

        for state in every_state() {
            for (name, message) in every_message(newest_request_in(state).await) {
                let mut harness = Harness::new(password_ok(), &["jordan"]);
                drive_to(&mut harness, state).await;
                assert_eq!(
                    harness.reveal.state, state,
                    "test setup did not reach {state:?}"
                );

                if matches!(harness.reveal.update(message, harness.now), Effect::Exit) {
                    exiting.push(format!("{state:?} + {name}"));
                }
            }
        }

        assert_eq!(
            exiting,
            vec!["Starting + Step(Success)".to_string()],
            "the set of (state, message) pairs that exit changed"
        );
    }

    #[tokio::test]
    async fn no_state_and_message_pair_panics() {
        for state in every_state() {
            for (_, message) in every_message(newest_request_in(state).await) {
                let mut harness = Harness::new(password_ok(), &["jordan"]);
                drive_to(&mut harness, state).await;
                let _ = harness.reveal.update(message, harness.now);
                // Reaching here at all is the assertion; the state must
                // still be one this machine knows.
                assert!(every_state().contains(&harness.reveal.state));
            }
        }
    }

    fn every_state() -> Vec<State> {
        vec![
            State::Idle,
            State::Selecting,
            State::Creating,
            State::Prompting,
            State::Authenticating,
            State::Delaying,
            State::Cancelling,
            State::Starting,
            State::Exiting,
        ]
    }

    /// The id of the newest request once a machine is in `state`. The ids are a
    /// plain count, so every harness driven the same way agrees on it.
    async fn newest_request_in(state: State) -> RequestId {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, state).await;
        harness.reveal.newest_request
    }

    fn every_message(request: RequestId) -> Vec<(&'static str, Message)> {
        vec![
            ("Woke", Message::Woke),
            ("Dismissed", Message::Dismissed),
            ("Tick", Message::Tick),
            ("FailureDelayElapsed", Message::FailureDelayElapsed),
            ("TileFocused", Message::TileFocused(0)),
            ("TileChosen(User)", Message::TileChosen(Choice::User(0))),
            (
                "TileChosen(NotListed)",
                Message::TileChosen(Choice::NotListed),
            ),
            (
                "UsernameChanged",
                Message::UsernameChanged("jordan".to_string()),
            ),
            (
                "Changed",
                Message::Changed(Password::new(PASSWORD.to_string())),
            ),
            ("Submitted", Message::Submitted),
            ("SessionChosen", Message::SessionChosen(0)),
            ("FocusMoved", Message::FocusMoved(focus::Move::Next)),
            ("Step(Success)", Message::Step(request, Step::Success)),
            (
                "Step(Prompt)",
                Message::Step(
                    request,
                    Step::Prompt {
                        secret: true,
                        text: "Password:".to_string(),
                    },
                ),
            ),
            (
                "Step(Info)",
                Message::Step(request, Step::Info("i".to_string())),
            ),
            (
                "Step(Error)",
                Message::Step(request, Step::Error("e".to_string())),
            ),
            (
                "Step(Failed)",
                Message::Step(request, Step::Failed("f".to_string())),
            ),
            (
                "Step(Unavailable)",
                Message::Step(request, Step::Unavailable("u".to_string())),
            ),
            ("PowerFocused", Message::PowerFocused(PowerAction::PowerOff)),
            ("PowerBlurred", Message::PowerBlurred),
            ("PowerChosen", Message::PowerChosen(PowerAction::PowerOff)),
            ("PowerConfirmElapsed", Message::PowerConfirmElapsed),
            ("PowerCompleted(Ok)", Message::PowerCompleted(Ok(()))),
            (
                "PowerCompleted(Err)",
                Message::PowerCompleted(Err("d-bus said no".to_string())),
            ),
        ]
    }

    /// Drives a fresh harness into `state` without using the message under
    /// test, so the cross-product sweeps above start from a real machine
    /// rather than a hand-built one.
    async fn drive_to(harness: &mut Harness, state: State) {
        match state {
            State::Idle => {}
            State::Selecting => harness.send(Message::Woke).await,
            State::Creating => {
                harness.send(Message::Woke).await;
                // Take the effect without performing it: the create is now
                // in flight for as long as the test wants.
                harness.reveal.username = Some("jordan".to_string());
                harness.reveal.state = State::Creating;
            }
            State::Prompting => harness.choose_first_user().await,
            State::Authenticating => {
                harness.choose_first_user().await;
                harness
                    .send(Message::Changed(Password::new(PASSWORD.to_string())))
                    .await;
                let _ = harness.reveal.update(Message::Submitted, harness.now);
            }
            State::Delaying => {
                harness.choose_first_user().await;
                harness
                    .send(Message::Changed(Password::new(PASSWORD.to_string())))
                    .await;
                let _ = harness.reveal.update(Message::Submitted, harness.now);
                let _ = harness
                    .reveal
                    .update(harness.reply(Step::Failed("no".to_string())), harness.now);
            }
            State::Cancelling => {
                harness.choose_first_user().await;
                let _ = harness.reveal.update(Message::Dismissed, harness.now);
            }
            State::Starting => {
                harness.choose_first_user().await;
                harness
                    .send(Message::Changed(Password::new(PASSWORD.to_string())))
                    .await;
                let _ = harness.reveal.update(Message::Submitted, harness.now);
                let _ = harness
                    .reveal
                    .update(harness.reply(Step::Success), harness.now);
            }
            State::Exiting => {
                harness.choose_first_user().await;
                harness
                    .send(Message::Changed(Password::new(PASSWORD.to_string())))
                    .await;
                let _ = harness.reveal.update(Message::Submitted, harness.now);
                let _ = harness
                    .reveal
                    .update(harness.reply(Step::Success), harness.now);
                let _ = harness
                    .reveal
                    .update(harness.reply(Step::Success), harness.now);
            }
        }
    }

    // ---- Selection, preselection, "Not listed?" --------------------------

    #[tokio::test]
    async fn waking_preselects_the_last_user() {
        let state = SavedState {
            last_user: Some("morgan".to_string()),
            ..SavedState::default()
        };
        let mut harness = Harness::with_config(
            password_ok(),
            &["jordan", "morgan"],
            GreeterConfig::default(),
            state,
        );

        harness.send(Message::Woke).await;

        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(1));
        harness.send(Message::Submitted).await;
        assert_eq!(harness.calls(), vec![Call::CreateSession("morgan".into())]);
    }

    #[tokio::test]
    async fn waking_with_an_unknown_last_user_falls_back_to_the_first_tile() {
        let state = SavedState {
            last_user: Some("nobody".to_string()),
            ..SavedState::default()
        };
        let mut harness = Harness::with_config(
            password_ok(),
            &["jordan", "morgan"],
            GreeterConfig::default(),
            state,
        );

        harness.send(Message::Woke).await;

        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(0));
    }

    // ---- Whose wallpaper shows --------------------------------------------

    /// Two users, of whom the second one logged in last.
    fn two_users(config: &GreeterConfig) -> (Reveal, [Selected; 2]) {
        let state = SavedState {
            last_user: Some("morgan".to_string()),
            ..SavedState::default()
        };
        let mut reveal = Reveal::new(config, &state, Instant::now(), 0);
        reveal.set_users(roster(&["jordan", "morgan"]));
        (reveal, [1000, 1001].map(Selected::User))
    }

    #[test]
    fn at_rest_the_last_user_is_selected_once_the_users_are_known() {
        let (reveal, [_, morgan]) = two_users(&GreeterConfig::default());
        assert_eq!(reveal.selected(), morgan);

        let state = SavedState::default();
        let unknown = Reveal::new(&GreeterConfig::default(), &state, Instant::now(), 0);
        assert_eq!(unknown.selected(), Selected::Nobody);
    }

    #[test]
    fn the_selected_user_follows_the_tiles_and_the_login() {
        let (mut reveal, [jordan, morgan]) = two_users(&GreeterConfig::default());
        let now = Instant::now();
        reveal.update(Message::Woke, now);
        assert_eq!(reveal.selected(), morgan);
        reveal.update(Message::TileFocused(0), now);
        assert_eq!(reveal.selected(), jordan);
        // A power button belongs to nobody, so the user stays.
        reveal.update(Message::PowerChosen(PowerAction::Suspend), now);
        assert_eq!(reveal.selected(), Selected::Unchanged);

        reveal.update(Message::TileChosen(Choice::User(0)), now);
        assert_eq!(reveal.state, State::Creating);
        assert_eq!(reveal.selected(), jordan);
        // Back at rest, it is the one that waking selects.
        let effect = reveal.update(Message::Dismissed, now);
        assert_eq!(reveal.selected(), jordan);
        let Effect::Cancel(request) = effect else {
            panic!("expected a cancel, got {effect:?}");
        };
        reveal.update(Message::Step(request, Step::Success), now);
        assert_eq!(reveal.state, State::Idle);
        assert_eq!(reveal.selected(), morgan);
    }

    #[test]
    fn a_typed_name_selects_a_user_only_when_the_login_starts() {
        for (name, listed) in [("jordan", true), ("nobody", false)] {
            let (mut reveal, [jordan, _]) = two_users(&GreeterConfig::default());
            let now = Instant::now();
            reveal.update(Message::Woke, now);
            reveal.update(Message::TileChosen(Choice::NotListed), now);
            reveal.update(Message::UsernameChanged(name.to_string()), now);
            assert_eq!(reveal.selected(), Selected::Nobody, "{name}");
            reveal.update(Message::Submitted, now);
            let expected = if listed { jordan } else { Selected::Nobody };
            assert_eq!(reveal.selected(), expected, "{name}");
        }
    }

    /// The picture must not tell who has an account when the list does not.
    #[test]
    fn with_the_user_list_off_nobody_is_ever_selected() {
        let (mut reveal, _) = two_users(&GreeterConfig {
            show_user_list: false,
            ..GreeterConfig::default()
        });
        let now = Instant::now();
        assert_eq!(reveal.selected(), Selected::Nobody);
        reveal.update(Message::Woke, now);
        reveal.update(Message::UsernameChanged("jordan".to_string()), now);
        reveal.update(Message::Submitted, now);
        assert_eq!(reveal.state, State::Creating);
        assert_eq!(reveal.selected(), Selected::Nobody);
    }

    #[tokio::test]
    async fn not_listed_opens_a_username_field_that_creates_a_session() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.send(Message::Woke).await;

        harness.send(Message::TileChosen(Choice::NotListed)).await;
        assert!(harness.reveal.username_field_open);
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Field);

        harness
            .send(Message::UsernameChanged("  morgan  ".to_string()))
            .await;
        harness.send(Message::Submitted).await;

        assert_eq!(harness.calls(), vec![Call::CreateSession("morgan".into())]);
    }

    #[tokio::test]
    async fn an_empty_username_never_reaches_greetd() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        harness.send(Message::Woke).await;
        harness.send(Message::TileChosen(Choice::NotListed)).await;

        harness
            .send(Message::UsernameChanged("   ".to_string()))
            .await;
        harness.send(Message::Submitted).await;

        assert_eq!(harness.reveal.state, State::Selecting);
        assert!(harness.calls().is_empty());
    }

    #[tokio::test]
    async fn with_no_tiles_the_username_field_opens_straight_away() {
        let config = GreeterConfig {
            show_user_list: false,
            ..GreeterConfig::default()
        };
        let mut harness =
            Harness::with_config(password_ok(), &["jordan"], config, SavedState::default());

        let effect = harness.reveal.update(Message::Woke, harness.now);

        assert!(harness.reveal.username_field_open);
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Field);
        assert!(matches!(effect, Effect::Focus(_)));
    }

    #[tokio::test]
    async fn tab_walks_the_tiles_while_selecting() {
        let mut harness = Harness::new(password_ok(), &["jordan", "morgan"]);
        harness.send(Message::Woke).await;

        harness.send(Message::FocusMoved(focus::Move::Next)).await;
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(1));
        harness.send(Message::FocusMoved(focus::Move::Next)).await;
        assert_eq!(harness.reveal.focus, focus::FocusTarget::NotListed);

        // The power cluster is part of the same ring — see `Reveal::layout`'s
        // doc comment — so Tab continues into it before wrapping back to the
        // first tile, rather than wrapping straight from "Not listed?".
        for action in power::ALL {
            harness.send(Message::FocusMoved(focus::Move::Next)).await;
            assert_eq!(harness.reveal.focus, focus::FocusTarget::Power(action));
        }
        harness.send(Message::FocusMoved(focus::Move::Next)).await;
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(0));
    }

    /// The two ways to have no tiles: the list is switched off, or nobody was
    /// found. Woken, with `sessions` pills to choose from.
    fn awake_with_no_tiles(sessions: usize) -> [Harness; 2] {
        let hidden = GreeterConfig {
            show_user_list: false,
            ..GreeterConfig::default()
        };
        let mut harnesses = [
            Harness::with_config([], &["jordan"], hidden, SavedState::default()),
            Harness::new([], &[]),
        ];
        for harness in &mut harnesses {
            if sessions > 0 {
                harness.reveal.show_sessions = true;
                harness.reveal.sessions = two_sessions();
            }
            harness.reveal.update(Message::Woke, harness.now);
        }
        harnesses
    }

    /// Presses `movement` once for each of `expected`, and checks where the
    /// focus goes and that only the field asks for iced's focus.
    fn walk(harness: &mut Harness, movement: focus::Move, expected: &[FocusTarget]) {
        for &target in expected {
            let effect = harness
                .reveal
                .update(Message::FocusMoved(movement), harness.now);
            assert_eq!(harness.reveal.focus, target, "{movement:?}");
            assert_eq!(
                matches!(effect, Effect::Focus(_)),
                target == FocusTarget::Field,
                "{movement:?} to {target:?} gave {effect:?}"
            );
        }
    }

    const POWER_OFF: FocusTarget = FocusTarget::Power(PowerAction::PowerOff);
    const REBOOT: FocusTarget = FocusTarget::Power(PowerAction::Reboot);
    const SUSPEND: FocusTarget = FocusTarget::Power(PowerAction::Suspend);

    #[test]
    fn with_an_empty_user_list_tab_and_shift_tab_skip_the_hidden_entry() {
        use focus::Move::{Next, Previous};
        for mut harness in awake_with_no_tiles(0) {
            assert_eq!(harness.reveal.focus, FocusTarget::Field);
            let field = FocusTarget::Field;
            walk(&mut harness, Next, &[POWER_OFF, REBOOT, SUSPEND, field]);
            walk(&mut harness, Previous, &[SUSPEND, REBOOT, POWER_OFF, field]);
        }
    }

    #[test]
    fn with_an_empty_user_list_the_arrows_skip_the_hidden_entry() {
        use focus::Move::{Down, Left, Right, Up};
        for mut harness in awake_with_no_tiles(2) {
            // The field is the top row, and alone in it.
            for movement in [Up, Left, Right] {
                harness
                    .reveal
                    .update(Message::FocusMoved(movement), harness.now);
                assert_eq!(harness.reveal.focus, FocusTarget::Field, "{movement:?}");
            }
            walk(&mut harness, Down, &[FocusTarget::Session(0), POWER_OFF]);
            walk(
                &mut harness,
                Up,
                &[FocusTarget::Session(0), FocusTarget::Field],
            );
        }
    }

    #[test]
    fn users_that_arrive_after_waking_bring_the_entry_into_the_tab_order() {
        let mut harness = Harness::new([], &[]);
        harness.reveal.update(Message::Woke, harness.now);

        harness.reveal.set_users(roster(&["jordan"]));

        walk(
            &mut harness,
            focus::Move::Previous,
            &[FocusTarget::NotListed, FocusTarget::Tile(0)],
        );
    }

    #[tokio::test]
    async fn a_hovered_tile_takes_the_focus_ring() {
        let mut harness = Harness::new(password_ok(), &["jordan", "morgan"]);
        harness.send(Message::Woke).await;

        harness.send(Message::TileFocused(1)).await;
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(1));

        // Out of range — the roster shrank, or the message is stale.
        harness.send(Message::TileFocused(9)).await;
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(1));
    }

    #[tokio::test]
    async fn m2_hovering_a_power_button_does_not_move_the_keyboard_focus_ring() {
        // docs/REVIEW-v0.1.md M-2: the power cluster sits outside the
        // centred stack, so the pointer crosses it incidentally — moving
        // the ring there used to leave the very next Enter arming a
        // shutdown instead of doing whatever tile was actually focused.
        let mut harness = Harness::new(password_ok(), &["jordan", "morgan"]);
        harness.send(Message::Woke).await;
        harness.send(Message::TileFocused(1)).await;
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(1));

        let effect = harness
            .reveal
            .update(Message::PowerFocused(PowerAction::PowerOff), harness.now);

        assert!(matches!(effect, Effect::None));
        assert_eq!(
            harness.reveal.focus,
            focus::FocusTarget::Tile(1),
            "a power-button hover must not move the keyboard focus ring"
        );
        assert_eq!(harness.reveal.hovered, Some(PowerAction::PowerOff));

        // The pointer leaves: the hover clears, still without touching the
        // ring.
        let effect = harness.reveal.update(Message::PowerBlurred, harness.now);
        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.hovered, None);
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(1));
    }

    // ---- The session-failed banner ---------------------------------------

    #[test]
    fn the_session_failed_banner_only_shows_inside_the_window() {
        let started = SavedState {
            last_session_started_at: Some(1_000),
            ..SavedState::default()
        };
        assert!(session_failed(&started, 1_010));
        assert!(session_failed(&started, 1_000));
        assert!(!session_failed(
            &started,
            1_000 + SESSION_FAILED_WINDOW_SECS
        ));
        // A clock that went backwards must not light the banner either.
        assert!(!session_failed(&started, 900));
        assert!(!session_failed(&SavedState::default(), 1_010));
    }

    // ---- Subscription ----------------------------------------------------

    #[tokio::test]
    async fn the_idle_tick_runs_only_where_it_can_fire() {
        for state in every_state() {
            let mut harness = Harness::new(password_ok(), &["jordan"]);
            drive_to(&mut harness, state).await;
            // M-4 (docs/REVIEW-v0.1.md): `Starting` and `Cancelling` now
            // arm this same tick too, for their own watchdogs — see
            // `check_starting_timeout`/`check_cancelling_timeout`. Before
            // this fix neither ticked at all, so a greetd that never
            // replied to `start_session`/`cancel_session` left the
            // surface stuck forever with no key that did anything.
            let expected = matches!(
                state,
                State::Selecting
                    | State::Creating
                    | State::Prompting
                    | State::Authenticating
                    | State::Cancelling
                    | State::Starting
            );
            assert_eq!(
                harness.reveal.ticks(),
                expected,
                "{state:?} armed the wrong idle tick"
            );
        }
    }

    // ---- M-4 (docs/REVIEW-v0.1.md): watchdogs on Starting/Cancelling ----

    #[tokio::test]
    async fn cancelling_times_out_and_returns_to_idle_if_no_reply_ever_arrives() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, State::Cancelling).await;
        assert_eq!(harness.reveal.state, State::Cancelling);

        // One tick short of the watchdog: still waiting.
        harness.advance(CANCELLING_TIMEOUT - Duration::from_secs(1));
        let _ = harness.reveal.update(Message::Tick, harness.now);
        assert_eq!(harness.reveal.state, State::Cancelling);

        // The watchdog fires: nothing ever answered `cancel_session`, so
        // the surface must not be stuck here forever.
        harness.advance(Duration::from_secs(1));
        let effect = harness.reveal.update(Message::Tick, harness.now);
        assert!(matches!(effect, Effect::None));
        assert_eq!(harness.reveal.state, State::Idle);
        assert!(harness.reveal.password.is_empty());
    }

    #[tokio::test]
    async fn starting_times_out_and_returns_to_selecting_never_exiting() {
        // `drive_to(Starting)` submits the password and delivers greetd's
        // `Step::Success`, so `Effect::Start` has already gone out and
        // nothing has answered it — exactly the "greetd never replies to
        // start_session" shape M-4 covers.
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, State::Starting).await;
        assert_eq!(harness.reveal.state, State::Starting);

        harness.advance(STARTING_TIMEOUT - Duration::from_secs(1));
        let _ = harness.reveal.update(Message::Tick, harness.now);
        assert_eq!(
            harness.reveal.state,
            State::Starting,
            "one tick early must still be waiting"
        );

        harness.advance(Duration::from_secs(1));
        let effect = harness.reveal.update(Message::Tick, harness.now);

        // H-1's invariant, restated for this watchdog specifically: a
        // `start_session` that never answers must never look like a
        // completed handoff. `Effect::Exit` is the only thing that could
        // make that true, and it must not appear here.
        assert!(!matches!(effect, Effect::Exit));
        assert_eq!(
            harness.reveal.state,
            State::Selecting,
            "a stuck start_session returns to the tiles, not to rest and not to exit"
        );
        assert!(harness.reveal.message_line().is_some());
        // A `cancel_session` does nothing once greetd has handled
        // `start_session` — the watchdog must not have tried it.
        assert!(
            !harness
                .calls()
                .iter()
                .any(|call| matches!(call, Call::CancelSession)),
            "a stuck Starting must never send cancel_session"
        );
    }

    // ---- Late replies (issue #14) ----------------------------------------

    /// Submits a password and returns the id of that `respond`, which stays
    /// unanswered.
    async fn submit_unanswered(harness: &mut Harness) -> RequestId {
        harness
            .send(Message::Changed(Password::new(PASSWORD.to_string())))
            .await;
        let effect = harness.reveal.update(Message::Submitted, harness.now);
        assert!(matches!(effect, Effect::Respond(_, Some(_))));
        harness.reveal.newest_request
    }

    /// Chooses tile `index` and returns the id of its `create_session`, which
    /// stays unanswered.
    fn choose_unanswered(harness: &mut Harness, index: usize) -> RequestId {
        let effect = harness
            .reveal
            .update(Message::TileChosen(Choice::User(index)), harness.now);
        assert!(matches!(effect, Effect::CreateSession(..)), "{effect:?}");
        assert_eq!(harness.reveal.state, State::Creating);
        harness.reveal.newest_request
    }

    /// Alice submits her password and presses Escape, greetd answers neither
    /// request within the limit, and bob is chosen. Returns the ids of alice's
    /// `respond` and of the cancel, both still owed.
    async fn abandon_alice_and_choose_bob(harness: &mut Harness) -> (RequestId, RequestId) {
        harness.choose_first_user().await;
        let respond = submit_unanswered(harness).await;
        let effect = harness.reveal.update(Message::Dismissed, harness.now);
        assert!(matches!(effect, Effect::Cancel(_)));
        let cancel = harness.reveal.newest_request;

        harness.advance(CANCELLING_TIMEOUT);
        let _ = harness.reveal.update(Message::Tick, harness.now);
        assert_eq!(harness.reveal.state, State::Idle);

        let _ = harness.reveal.update(Message::Woke, harness.now);
        choose_unanswered(harness, 1);
        (respond, cancel)
    }

    #[tokio::test]
    async fn replies_later_than_the_cancelling_limit_do_not_log_the_next_user_in() {
        let mut harness = Harness::new(password_ok(), &["alice", "bob"]);
        let (respond, cancel) = abandon_alice_and_choose_bob(&mut harness).await;

        let effects: Vec<String> = [respond, cancel]
            .into_iter()
            .map(|request| {
                let late = Message::Step(request, Step::Success);
                format!("{:?}", harness.reveal.update(late, harness.now))
            })
            .collect();

        assert_eq!(effects, ["None", "None"], "a late reply was acted on");
        assert_eq!(harness.reveal.state, State::Creating);

        // Bob's own reply still gets through.
        let effect = harness.reveal.update(
            harness.reply(Step::Prompt {
                secret: true,
                text: "Password:".to_string(),
            }),
            harness.now,
        );
        assert!(matches!(effect, Effect::Focus(_)));
        assert_eq!(harness.reveal.state, State::Prompting);
    }

    #[tokio::test]
    async fn a_reply_later_than_the_starting_limit_does_not_log_the_next_user_in() {
        let mut harness = Harness::new(password_ok(), &["alice", "bob"]);
        drive_to(&mut harness, State::Starting).await;
        let start = harness.reveal.newest_request;
        harness.advance(STARTING_TIMEOUT);
        let _ = harness.reveal.update(Message::Tick, harness.now);
        assert_eq!(harness.reveal.state, State::Selecting);
        choose_unanswered(&mut harness, 1);

        let effect = harness
            .reveal
            .update(Message::Step(start, Step::Success), harness.now);

        assert_eq!(format!("{effect:?}"), "None", "a late reply was acted on");
        assert_eq!(harness.reveal.state, State::Creating);
    }

    #[tokio::test]
    async fn no_state_acts_on_a_reply_to_an_older_request() {
        for state in every_state() {
            // No driven machine gets this far, so no request has this id.
            for (name, message) in every_message(RequestId(u64::MAX)) {
                if !name.starts_with("Step(") {
                    continue;
                }
                let mut harness = Harness::new(password_ok(), &["jordan"]);
                drive_to(&mut harness, state).await;

                let effect = harness.reveal.update(message, harness.now);

                assert_eq!(format!("{effect:?}"), "None", "{state:?} + {name}");
                assert_eq!(harness.reveal.state, state, "{state:?} + {name}");
            }
        }
    }

    #[tokio::test]
    async fn a_login_that_waits_for_an_earlier_one_says_so() {
        let mut harness = Harness::new(password_ok(), &["alice", "bob"]);
        let (respond, cancel) = abandon_alice_and_choose_bob(&mut harness).await;
        assert_eq!(harness.reveal.message_line(), Some(STILL_BUSY_COPY));

        // The line goes away by itself once only bob's own request is owed.
        let late = Message::Step(respond, Step::Success);
        let _ = harness.reveal.update(late, harness.now);
        assert_eq!(harness.reveal.message_line(), Some(STILL_BUSY_COPY));
        let late = Message::Step(cancel, Step::Success);
        let _ = harness.reveal.update(late, harness.now);
        assert_eq!(harness.reveal.message_line(), None);
    }

    // ---- What counts as an error -----------------------------------------

    /// The line on the screen after greetd answers a login in `state` with
    /// `step`.
    async fn line_after(state: State, step: Step) -> (NoticeKind, Option<String>) {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, state).await;
        let _ = harness.reveal.update(harness.reply(step), harness.now);
        let line = harness.reveal.message_line().map(str::to_string);
        (harness.reveal.message_kind(), line)
    }

    #[tokio::test]
    async fn only_greetds_info_messages_are_information() {
        let copy = || "text".to_string();
        let shown = Some(copy());
        for state in [State::Creating, State::Authenticating] {
            assert_eq!(
                line_after(state, Step::Info(copy())).await,
                (NoticeKind::Info, shown.clone()),
                "{state:?}"
            );
            for step in [Step::Error(copy()), Step::Unavailable(copy())] {
                let why = format!("{state:?}, {step:?}");
                assert_eq!(
                    line_after(state, step).await,
                    (NoticeKind::Error, shown.clone()),
                    "{why}"
                );
            }
        }
        assert_eq!(
            line_after(State::Creating, Step::Failed(copy())).await,
            (NoticeKind::Error, shown.clone())
        );
        // Whatever words greetd refuses to start the session with.
        for step in [Step::Info(copy()), Step::Unavailable(copy())] {
            assert_eq!(
                line_after(State::Starting, step).await,
                (NoticeKind::Error, shown.clone())
            );
        }
    }

    #[tokio::test]
    async fn the_whole_countdown_after_a_wrong_password_is_an_error() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, State::Delaying).await;
        assert_eq!(harness.reveal.message_kind(), NoticeKind::Error);

        harness.advance(Duration::from_secs(1));
        let _ = harness
            .reveal
            .update(Message::FailureDelayElapsed, harness.now);
        assert_eq!(harness.reveal.state, State::Delaying);
        assert_eq!(harness.reveal.message_kind(), NoticeKind::Error);
    }

    #[tokio::test]
    async fn a_start_that_never_answers_is_an_error() {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, State::Starting).await;
        harness.advance(STARTING_TIMEOUT);
        let _ = harness.reveal.update(Message::Tick, harness.now);
        assert_eq!(harness.reveal.message_line(), Some(STARTING_TIMEOUT_COPY));
        assert_eq!(harness.reveal.message_kind(), NoticeKind::Error);
    }

    #[tokio::test]
    async fn waiting_for_an_earlier_login_is_information() {
        let mut harness = Harness::new(password_ok(), &["alice", "bob"]);
        abandon_alice_and_choose_bob(&mut harness).await;
        assert_eq!(harness.reveal.message_line(), Some(STILL_BUSY_COPY));
        assert_eq!(harness.reveal.message_kind(), NoticeKind::Info);
    }

    #[tokio::test]
    async fn an_ordinary_login_never_claims_that_greetd_is_busy() {
        for state in every_state() {
            let mut harness = Harness::new(password_ok(), &["jordan"]);
            drive_to(&mut harness, state).await;
            assert_ne!(
                harness.reveal.message_line(),
                Some(STILL_BUSY_COPY),
                "{state:?}"
            );
        }
    }

    // ---- Late replies, through the real `GreetdBackend` and a socket -----

    /// A greetd that handles one request per permit, so a test decides how
    /// late each reply is. What it answers comes from `fake_server`, which
    /// keeps greetd's rules for held sessions.
    struct LateGreetd {
        permits: Arc<tokio::sync::Semaphore>,
        session: Arc<std::sync::Mutex<FakeSession>>,
        path: std::path::PathBuf,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for LateGreetd {
        fn drop(&mut self) {
            self.task.abort();
            let _ = std::fs::remove_file(&self.path);
        }
    }

    impl LateGreetd {
        fn start() -> Self {
            Self::with_config(instant(Scenario::PasswordOk))
        }

        fn with_config(cfg: Config) -> Self {
            use greetd_ipc::codec::TokioCodec;

            let path = crate::fake_server::testing::temp_socket_path();
            let listener = tokio::net::UnixListener::bind(&path).expect("bind");
            let permits = Arc::new(tokio::sync::Semaphore::new(0));
            let session = Arc::new(std::sync::Mutex::new(FakeSession::new(cfg)));
            let (gate, state) = (Arc::clone(&permits), Arc::clone(&session));
            let task = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("accept");
                while let Ok(request) = greetd_ipc::Request::read_from(&mut stream).await {
                    gate.acquire().await.expect("open gate").forget();
                    let (_, response) = state.lock().expect("session").handle(request);
                    response.write_to(&mut stream).await.expect("reply");
                }
            });
            LateGreetd {
                permits,
                session,
                path,
                task,
            }
        }

        fn slots(&self) -> Slots {
            self.session.lock().expect("session").slots()
        }

        /// Replaces what greetd answers in the logins that follow.
        fn play(&self, replies: Vec<Reply>) {
            self.session.lock().expect("session").play(replies);
        }

        /// Lets greetd handle one more request, and waits for the reply that
        /// `request` gets.
        async fn answer(&self, request: tokio::task::JoinHandle<Message>) -> Message {
            self.permits.add_permits(1);
            request.await.expect("a reply")
        }
    }

    /// `main.rs`'s `Greeter::apply` and `converse`, with a tokio task in place
    /// of an iced one: the request is on its way, and the machine goes on
    /// without waiting for it.
    fn send_to_greetd(
        backend: &crate::greetd::GreetdBackend,
        effect: Effect,
    ) -> tokio::task::JoinHandle<Message> {
        let (request, reply) = match effect {
            Effect::CreateSession(request, username) => (request, backend.create_session(username)),
            Effect::Respond(request, response) => (request, backend.respond(response)),
            Effect::Cancel(request) | Effect::CancelAndFocus(request, _) => {
                (request, backend.cancel_session())
            }
            Effect::Start {
                request, cmd, env, ..
            } => (request, backend.start_session(cmd, env)),
            other => panic!("{other:?} does not talk to greetd"),
        };
        tokio::spawn(async move { Message::Step(request, reply.await) })
    }

    #[tokio::test]
    async fn a_late_greetd_gives_the_next_user_neither_a_start_nor_an_exit() {
        let greetd = LateGreetd::start();
        let backend = crate::greetd::GreetdBackend::connect_at(&greetd.path)
            .await
            .expect("connect");
        let mut now = Instant::now();
        let mut reveal = Reveal::new(&GreeterConfig::default(), &SavedState::default(), now, 0);
        reveal.set_users(roster(&["alice", "bob"]));

        // Alice gets a prompt, submits, and presses Escape. greetd is slow
        // with both requests.
        let _ = reveal.update(Message::Woke, now);
        let effect = reveal.update(Message::TileChosen(Choice::User(0)), now);
        let create = send_to_greetd(&backend, effect);
        let _ = reveal.update(greetd.answer(create).await, now);
        let typed = Message::Changed(Password::new(PASSWORD.to_string()));
        let _ = reveal.update(typed, now);
        let effect = reveal.update(Message::Submitted, now);
        let respond = send_to_greetd(&backend, effect);
        let effect = reveal.update(Message::Dismissed, now);
        let cancel = send_to_greetd(&backend, effect);

        // The limit runs out, and bob is chosen.
        now += CANCELLING_TIMEOUT;
        let _ = reveal.update(Message::Tick, now);
        let _ = reveal.update(Message::Woke, now);
        let effect = reveal.update(Message::TileChosen(Choice::User(1)), now);
        let create = send_to_greetd(&backend, effect);

        // greetd accepts alice's password. It now holds an authenticated
        // session that is not bob's.
        let late = greetd.answer(respond).await;
        assert_eq!(
            greetd.slots().configuring,
            Some(("alice".to_string(), Progress::Ready))
        );
        let effect = reveal.update(late, now);
        assert_eq!(format!("{effect:?}"), "None", "alice's reply was acted on");

        // The cancel was in the queue before anything of bob's, so alice's
        // session is gone before greetd sees his first request.
        let late = greetd.answer(cancel).await;
        assert_eq!(greetd.slots(), Slots::default());
        let effect = reveal.update(late, now);
        assert_eq!(
            format!("{effect:?}"),
            "None",
            "the cancel's reply was acted on"
        );

        // Bob gets his own prompt, and must give his own password.
        let _ = reveal.update(greetd.answer(create).await, now);
        assert_eq!(reveal.state, State::Prompting);
        assert_eq!(
            greetd.slots().configuring,
            Some(("bob".to_string(), Progress::Asking))
        );

        // The rest of bob's login works, and the exit is his.
        let typed = Message::Changed(Password::new(PASSWORD.to_string()));
        let _ = reveal.update(typed, now);
        let effect = reveal.update(Message::Submitted, now);
        let respond = send_to_greetd(&backend, effect);
        let effect = reveal.update(greetd.answer(respond).await, now);
        let start = send_to_greetd(&backend, effect);
        let effect = reveal.update(greetd.answer(start).await, now);
        assert!(matches!(effect, Effect::Exit));
        assert_eq!(greetd.slots().scheduled.as_deref(), Some("bob"));
    }

    #[tokio::test]
    async fn a_login_behind_a_silent_greetd_waits_visibly_and_recovers() {
        let greetd = LateGreetd::start();
        let backend = crate::greetd::GreetdBackend::connect_at(&greetd.path)
            .await
            .expect("connect");
        let mut now = Instant::now();
        let mut reveal = Reveal::new(&GreeterConfig::default(), &SavedState::default(), now, 0);
        reveal.set_users(roster(&["alice", "bob"]));

        // Alice gets a prompt and submits, and greetd falls silent.
        let _ = reveal.update(Message::Woke, now);
        let effect = reveal.update(Message::TileChosen(Choice::User(0)), now);
        let create = send_to_greetd(&backend, effect);
        let _ = reveal.update(greetd.answer(create).await, now);
        let typed = Message::Changed(Password::new(PASSWORD.to_string()));
        let _ = reveal.update(typed, now);
        let effect = reveal.update(Message::Submitted, now);
        let mut owed = vec![send_to_greetd(&backend, effect)];

        // Every state that waits still ends, and every new attempt says why
        // it is waiting.
        for _ in 0..3 {
            now += IDLE_TIMEOUT;
            let effect = reveal.update(Message::Tick, now);
            assert_eq!(format!("{effect:?}"), "Cancel");
            owed.push(send_to_greetd(&backend, effect));
            now += CANCELLING_TIMEOUT;
            let _ = reveal.update(Message::Tick, now);
            assert_eq!(reveal.state, State::Idle);

            let _ = reveal.update(Message::Woke, now);
            let effect = reveal.update(Message::TileChosen(Choice::User(1)), now);
            owed.push(send_to_greetd(&backend, effect));
            assert_eq!(reveal.message_line(), Some(STILL_BUSY_COPY));
        }
        assert!(owed.iter().all(|request| !request.is_finished()));

        // greetd wakes up and works through the queue. Only the last request,
        // bob's current one, has any effect.
        let current = owed.pop().expect("bob's create_session");
        for request in owed {
            let effect = reveal.update(greetd.answer(request).await, now);
            assert_eq!(format!("{effect:?}"), "None");
            assert_eq!(reveal.state, State::Creating);
        }
        assert_eq!(greetd.slots(), Slots::default());
        let _ = reveal.update(greetd.answer(current).await, now);
        assert_eq!(reveal.state, State::Prompting);
        assert_eq!(reveal.message_line(), None);
        assert_eq!(
            greetd.slots().configuring,
            Some(("bob".to_string(), Progress::Asking))
        );
    }

    #[tokio::test]
    async fn a_login_is_never_left_with_an_answer_owed_and_no_cancel_sent() {
        // These two states wait for greetd to open or authenticate a session.
        // Whatever ends the wait, other than the reply itself, must queue a
        // cancel, or greetd could be left holding a session nobody wants.
        for state in [State::Creating, State::Authenticating] {
            for late in [Duration::ZERO, IDLE_TIMEOUT] {
                for (name, message) in every_message(RequestId(u64::MAX)) {
                    let mut harness = Harness::new(password_ok(), &["jordan"]);
                    drive_to(&mut harness, state).await;
                    harness.advance(late);

                    let effect = harness.reveal.update(message, harness.now);

                    assert!(
                        harness.reveal.state == state || matches!(effect, Effect::Cancel(_)),
                        "{state:?} + {name} left for {:?} with {effect:?}",
                        harness.reveal.state
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn an_effect_keeps_its_own_request_id_after_a_newer_request() {
        // `main.rs` may act on an effect after the machine has moved on. The
        // id is read out of the older effect only at the end here.
        let mut harness = Harness::new(password_ok(), &["alice", "bob"]);
        harness.send(Message::Woke).await;
        let create = harness
            .reveal
            .update(Message::TileChosen(Choice::User(0)), harness.now);
        let cancel = harness.reveal.update(Message::Dismissed, harness.now);

        let (Effect::CreateSession(older, _), Effect::Cancel(newer)) = (create, cancel) else {
            panic!("expected a create_session and a cancel");
        };
        assert_ne!(older, newer);

        let _ = harness
            .reveal
            .update(Message::Step(older, Step::Success), harness.now);
        assert_eq!(harness.reveal.state, State::Cancelling);
        let _ = harness
            .reveal
            .update(Message::Step(newer, Step::Success), harness.now);
        assert_eq!(harness.reveal.state, State::Idle);
    }

    // ---- After a failed login (issue #15), through a socket --------------

    /// A machine, the real [`crate::greetd::GreetdBackend`] and a server with
    /// greetd's rules, joined the way `main.rs` joins them.
    struct Login {
        greetd: LateGreetd,
        backend: crate::greetd::GreetdBackend,
        reveal: Reveal,
        now: Instant,
        effects: Vec<String>,
    }

    impl Login {
        /// Two users, alice and bob, on the tile list. greetd answers at once.
        async fn new(cfg: Config) -> Self {
            let greetd = LateGreetd::with_config(cfg);
            greetd.permits.add_permits(1_000);
            let backend = crate::greetd::GreetdBackend::connect_at(&greetd.path)
                .await
                .expect("connect");
            let now = Instant::now();
            let mut reveal = Reveal::new(&GreeterConfig::default(), &SavedState::default(), now, 0);
            reveal.set_users(roster(&["alice", "bob"]));
            let mut login = Login {
                greetd,
                backend,
                reveal,
                now,
                effects: Vec::new(),
            };
            login.send(Message::Woke).await;
            login
        }

        /// Delivers one message, and then every reply it leads to.
        async fn send(&mut self, message: Message) {
            let mut effect = self.reveal.update(message, self.now);
            for _ in 0..32 {
                self.effects.push(format!("{effect:?}"));
                if matches!(effect, Effect::None | Effect::Focus(_) | Effect::Exit) {
                    return;
                }
                let reply = send_to_greetd(&self.backend, effect).await.expect("reply");
                effect = self.reveal.update(reply, self.now);
            }
            panic!("the effect chain did not settle");
        }

        async fn choose(&mut self, index: usize) {
            self.send(Message::TileChosen(Choice::User(index))).await;
        }

        async fn answer(&mut self, value: &str) {
            let typed = Password::new(value.to_string());
            self.send(Message::Changed(typed)).await;
            self.send(Message::Submitted).await;
        }

        /// Waits until the failure delay is over, and lets the timer notice.
        async fn sit_out_the_delay(&mut self) {
            assert_eq!(self.reveal.state, State::Delaying);
            self.now = self.reveal.delay_until.expect("a delay");
            self.send(Message::FailureDelayElapsed).await;
        }

        /// The login ended well, for `user`: one start, one exit, no other.
        fn assert_logged_in(&self, user: &str, why: &str) {
            let count = |name: &str| self.effects.iter().filter(|e| *e == name).count();
            assert_eq!(
                self.greetd.slots(),
                Slots {
                    configuring: None,
                    scheduled: Some(user.to_string()),
                },
                "{why}: {:?} on screen after {:?}",
                self.reveal.message,
                self.effects
            );
            assert_eq!(count("Start { .. }"), 1, "{why}: {:?}", self.effects);
            assert_eq!(count("Exit"), 1, "{why}: {:?}", self.effects);
            assert_eq!(self.reveal.state, State::Exiting, "{why}");
        }
    }

    /// The two ways in which greetd can answer the cancel of a failed login.
    fn either_cancel_reply(scenario: Scenario) -> [Config; 2] {
        [false, true].map(|cancel_error| Config {
            cancel_error,
            ..instant(scenario)
        })
    }

    #[tokio::test]
    async fn a_right_password_after_wrong_ones_logs_in() {
        for cfg in either_cancel_reply(Scenario::PasswordOk) {
            let why = format!("cancel_error: {}", cfg.cancel_error);
            let mut login = Login::new(cfg).await;
            login.choose(0).await;
            for _ in 0..2 {
                login.answer("wrong").await;
                login.sit_out_the_delay().await;
            }

            login.answer(PASSWORD).await;

            login.assert_logged_in("alice", &why);
        }
    }

    #[tokio::test]
    async fn another_user_can_log_in_after_a_wrong_password() {
        for cfg in either_cancel_reply(Scenario::PasswordOk) {
            let why = format!("cancel_error: {}", cfg.cancel_error);
            let mut login = Login::new(cfg).await;
            login.choose(0).await;
            login.answer("wrong").await;
            assert_eq!(login.reveal.state, State::Delaying);

            login.send(Message::Dismissed).await;
            login.send(Message::Woke).await;
            login.choose(1).await;
            login.answer(PASSWORD).await;

            login.assert_logged_in("bob", &why);
        }
    }

    #[tokio::test]
    async fn the_next_login_works_whichever_request_failed() {
        let ask = || Reply::Prompt {
            secret: true,
            text: "Password:".to_string(),
        };
        let info = || Reply::Info("Place your finger on the reader".to_string());
        let auth_error = || Reply::AuthError("pam_authenticate: no".to_string());
        let error = || Reply::Error("the session worker ended".to_string());
        // Each one ends alice's login with an error. She answers every prompt.
        let failures = [
            ("create, auth_error", vec![auth_error()]),
            ("create, error", vec![error()]),
            ("ack, auth_error", vec![info(), auth_error()]),
            ("ack, error", vec![info(), error()]),
            ("answer, auth_error", vec![ask(), auth_error()]),
            ("answer, error", vec![ask(), error()]),
            (
                "second answer, auth_error",
                vec![ask(), ask(), auth_error()],
            ),
            ("second answer, error", vec![ask(), ask(), error()]),
            ("ack after answer, error", vec![ask(), info(), error()]),
        ];

        for (name, replies) in failures {
            for cfg in either_cancel_reply(Scenario::PasswordOk) {
                let why = format!("{name}, cancel_error: {}", cfg.cancel_error);
                let mut login = Login::new(cfg).await;
                login.greetd.play(replies.clone());
                login.choose(0).await;
                while login.reveal.state == State::Prompting {
                    login.answer(PASSWORD).await;
                }
                if login.reveal.state == State::Delaying {
                    // Escape and wake are the way back to the tiles.
                    login.send(Message::Dismissed).await;
                    login.send(Message::Woke).await;
                }
                assert_eq!(login.reveal.state, State::Selecting, "{why}");

                login.greetd.play(vec![ask(), Reply::VerifyPassword]);
                login.choose(1).await;
                login.answer(PASSWORD).await;

                login.assert_logged_in("bob", &why);
            }
        }
    }

    #[tokio::test]
    async fn the_next_login_works_after_a_refused_start() {
        let mut login = Login::new(Config {
            start_error: Some("the session worker ended".to_string()),
            ..instant(Scenario::PasswordOk)
        })
        .await;
        login.choose(0).await;
        login.answer(PASSWORD).await;
        assert_eq!(login.reveal.state, State::Selecting);
        assert_eq!(
            login.reveal.message_line(),
            Some("the session worker ended")
        );
        assert_eq!(login.greetd.slots(), Slots::default());
        // What follows must be bob's own start and exit.
        assert!(!login.effects.iter().any(|effect| effect == "Exit"));
        login.effects.clear();

        login
            .greetd
            .session
            .lock()
            .expect("session")
            .cfg
            .start_error = None;
        login.choose(1).await;
        login.answer(PASSWORD).await;

        login.assert_logged_in("bob", "after a refused start");
    }

    /// Alice has given a wrong password, and greetd has not answered the cancel
    /// that followed. Returns that cancel, still on its way.
    async fn fail_with_the_cancel_unanswered(
        login: &mut Login,
    ) -> tokio::task::JoinHandle<Message> {
        login.choose(0).await;
        let typed = Password::new("wrong".to_string());
        login.send(Message::Changed(typed)).await;
        let effect = login.reveal.update(Message::Submitted, login.now);
        let refused = send_to_greetd(&login.backend, effect).await.expect("reply");
        // From here on greetd answers only when the test lets it.
        login.greetd.permits.forget_permits(usize::MAX);
        let effect = login.reveal.update(refused, login.now);
        assert_eq!(format!("{effect:?}"), "Cancel");
        assert_eq!(login.reveal.state, State::Delaying);
        send_to_greetd(&login.backend, effect)
    }

    #[tokio::test]
    async fn a_failure_delay_that_ends_before_the_cancel_is_answered_still_retries() {
        for cfg in either_cancel_reply(Scenario::PasswordOk) {
            let why = format!("cancel_error: {}", cfg.cancel_error);
            let mut login = Login::new(cfg).await;
            let cancel = fail_with_the_cancel_unanswered(&mut login).await;

            login.now = login.reveal.delay_until.expect("a delay");
            let effect = login.reveal.update(Message::FailureDelayElapsed, login.now);
            let create = send_to_greetd(&login.backend, effect);
            assert_eq!(login.reveal.message_line(), Some(STILL_BUSY_COPY));

            // The cancel's reply, an error or not, says nothing about the
            // retry that is now waiting.
            let reply = login.greetd.answer(cancel).await;
            assert_eq!(login.greetd.slots(), Slots::default(), "{why}");
            let effect = login.reveal.update(reply, login.now);
            assert_eq!(format!("{effect:?}"), "None", "{why}");
            assert_eq!(login.reveal.state, State::Creating, "{why}");
            assert_eq!(login.reveal.message_line(), None, "{why}");

            let reply = login.greetd.answer(create).await;
            let _ = login.reveal.update(reply, login.now);
            assert_eq!(login.reveal.state, State::Prompting, "{why}");
            login.greetd.permits.add_permits(1_000);
            login.answer(PASSWORD).await;
            login.assert_logged_in("alice", &why);
        }
    }

    #[tokio::test]
    async fn another_user_chosen_before_the_cancel_is_answered_gets_their_own_login() {
        for cfg in either_cancel_reply(Scenario::PasswordOk) {
            let why = format!("cancel_error: {}", cfg.cancel_error);
            let mut login = Login::new(cfg).await;
            let cleanup = fail_with_the_cancel_unanswered(&mut login).await;

            // Escape sends a cancel of its own. The older reply must not end
            // `Cancelling` in its place.
            let effect = login.reveal.update(Message::Dismissed, login.now);
            let escape = send_to_greetd(&login.backend, effect);
            let reply = login.greetd.answer(cleanup).await;
            let _ = login.reveal.update(reply, login.now);
            assert_eq!(login.reveal.state, State::Cancelling, "{why}");
            let reply = login.greetd.answer(escape).await;
            let _ = login.reveal.update(reply, login.now);
            assert_eq!(login.reveal.state, State::Idle, "{why}");

            login.greetd.permits.add_permits(1_000);
            login.send(Message::Woke).await;
            login.choose(1).await;
            assert_eq!(
                login.greetd.slots().configuring,
                Some(("bob".to_string(), Progress::Asking)),
                "{why}"
            );
            login.answer(PASSWORD).await;
            login.assert_logged_in("bob", &why);
        }
    }

    // ---- After a failed login, the machine alone --------------------------

    #[tokio::test]
    async fn the_reply_to_a_cleanup_cancel_changes_nothing_the_user_sees() {
        // What the user does after a wrong password, before the reply.
        for later in ["nothing", "escape", "retry"] {
            for (name, _) in every_message(RequestId(0)) {
                if !name.starts_with("Step(") {
                    continue;
                }
                let mut harness = Harness::new(password_ok(), &["jordan"]);
                drive_to(&mut harness, State::Delaying).await;
                let cleanup = harness.reveal.newest_request;
                let _ = match later {
                    "escape" => harness.reveal.update(Message::Dismissed, harness.now),
                    "retry" => {
                        harness.advance(Duration::from_secs(2));
                        harness
                            .reveal
                            .update(Message::FailureDelayElapsed, harness.now)
                    }
                    _ => Effect::None,
                };
                let before = (
                    harness.reveal.state,
                    harness.reveal.message.clone(),
                    harness.reveal.delay_until,
                    harness.reveal.rejected_until,
                );

                let (_, reply) = every_message(cleanup)
                    .into_iter()
                    .find(|(candidate, _)| *candidate == name)
                    .expect("the same message");
                let effect = harness.reveal.update(reply, harness.now);

                let why = format!("{later}, {name}");
                assert_eq!(format!("{effect:?}"), "None", "{why}");
                let after = (
                    harness.reveal.state,
                    harness.reveal.message.clone(),
                    harness.reveal.delay_until,
                    harness.reveal.rejected_until,
                );
                assert_eq!(before, after, "{why}");
                assert_eq!(harness.reveal.cleanup_cancel, None, "{why}");
            }
        }
    }

    #[tokio::test]
    async fn a_reply_that_overtakes_the_cleanup_cancels_reply_is_still_acted_on() {
        // greetd answers in order, but iced runs each request as its own task
        // and can deliver two replies the other way round. Only the id says
        // which of them belongs to the cancel.
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, State::Delaying).await;
        let cleanup = harness.reveal.newest_request;
        harness.advance(Duration::from_secs(2));
        let effect = harness
            .reveal
            .update(Message::FailureDelayElapsed, harness.now);
        assert!(matches!(effect, Effect::CreateSession(..)), "{effect:?}");

        let prompt = harness.reply(Step::Prompt {
            secret: true,
            text: "Password:".to_string(),
        });
        let effect = harness.reveal.update(prompt, harness.now);
        assert!(matches!(effect, Effect::Focus(_)), "{effect:?}");
        assert_eq!(harness.reveal.state, State::Prompting);

        let late = Message::Step(cleanup, Step::Unavailable("gone".to_string()));
        let effect = harness.reveal.update(late, harness.now);
        assert!(matches!(effect, Effect::None), "{effect:?}");
        assert_eq!(harness.reveal.state, State::Prompting);
        assert_eq!(harness.reveal.message_line(), None);
    }

    #[tokio::test]
    async fn a_cancel_goes_out_for_every_error_reply_and_never_for_a_started_session() {
        for state in [State::Creating, State::Authenticating, State::Starting] {
            for username_field in [false, true] {
                for (name, message) in every_message(newest_request_in(state).await) {
                    let mut harness = Harness::new(password_ok(), &["jordan"]);
                    drive_to(&mut harness, state).await;
                    harness.reveal.username_field_open = username_field;

                    let effect = harness.reveal.update(message, harness.now);

                    let cancels = matches!(effect, Effect::Cancel(_) | Effect::CancelAndFocus(..));
                    let failed = ["Step(Failed)", "Step(Unavailable)"].contains(&name);
                    if failed {
                        assert!(cancels, "{state:?} + {name}: {effect:?}");
                    } else if state == State::Starting && !name.starts_with("Step(") {
                        // Nothing the user or a timer does while the start is
                        // unanswered.
                        assert!(!cancels, "{state:?} + {name}: {effect:?}");
                    } else if name == "Step(Success)" {
                        assert!(!cancels, "{state:?} + {name}: {effect:?}");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn a_failed_typed_username_gets_the_cancel_and_the_focus() {
        let mut harness = Harness::new([], &["jordan"]);
        harness.send(Message::Woke).await;
        harness.send(Message::TileChosen(Choice::NotListed)).await;
        harness
            .send(Message::UsernameChanged("ada".to_string()))
            .await;
        let _ = harness.reveal.update(Message::Submitted, harness.now);

        let effect = harness.reveal.update(
            harness.reply(Step::Unavailable("no".to_string())),
            harness.now,
        );

        match effect {
            Effect::CancelAndFocus(_, field) => assert!(field == username_input_id()),
            other => panic!("expected a cancel and the focus, got {other:?}"),
        }
        assert_eq!(harness.reveal.message_line(), Some("no"));
    }

    #[tokio::test]
    async fn the_failure_delay_tick_runs_only_while_delaying() {
        for state in every_state() {
            let mut harness = Harness::new(password_ok(), &["jordan"]);
            drive_to(&mut harness, state).await;
            assert_eq!(
                harness.reveal.counts_down(),
                state == State::Delaying,
                "{state:?} armed the wrong failure-delay tick"
            );
        }
    }

    // ---- `failure-delay = 0`: no wait (issue #32) --------------------------

    const NO_WAIT_COPY: &str = "Incorrect password.";

    fn no_delay() -> GreeterConfig {
        GreeterConfig {
            failure_delay: 0,
            ..GreeterConfig::default()
        }
    }

    /// The failure line is up, as an error, and names no wait.
    fn assert_says_incorrect(reveal: &Reveal, why: &str) {
        assert_eq!(reveal.message_line(), Some(NO_WAIT_COPY), "{why}");
        assert_eq!(reveal.message_kind(), NoticeKind::Error, "{why}");
    }

    /// A machine with no failure delay that has just taken a wrong password,
    /// with greetd's answer to the cancel still to come.
    async fn wrong_password_with_no_delay() -> Harness {
        let mut harness = Harness::with_config(
            password_ok(),
            &["jordan"],
            no_delay(),
            SavedState::default(),
        );
        drive_to(&mut harness, State::Delaying).await;
        harness
    }

    #[tokio::test]
    async fn with_no_delay_the_field_is_back_as_soon_as_greetd_is_ready() {
        let ask = || Step::Prompt {
            secret: true,
            text: "Password:".to_string(),
        };
        let mut harness = Harness::with_config(
            [
                ask(),
                Step::Failed("no".to_string()),
                Step::Success, // the cancel's own reply
                ask(),
            ],
            &["jordan"],
            no_delay(),
            SavedState::default(),
        );
        harness.choose_first_user().await;

        // No tick is sent and no time passes.
        harness.type_and_submit("wrong").await;

        assert_eq!(harness.reveal.state, State::Prompting);
        assert!(harness.reveal.password.is_empty());
        assert_says_incorrect(&harness.reveal, "at the new prompt");
        assert_eq!(
            harness.calls(),
            vec![
                Call::CreateSession("jordan".to_string()),
                Call::Respond { secret: true },
                Call::CancelSession,
                Call::CreateSession("jordan".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn with_no_delay_the_retry_waits_for_the_answer_to_the_cancel() {
        for answer in [Step::Success, Step::Unavailable("gone".to_string())] {
            let mut harness = wrong_password_with_no_delay().await;
            assert_eq!(harness.reveal.state, State::Delaying);
            assert!(harness.reveal.password.is_empty());
            assert_says_incorrect(&harness.reveal, "before the reply");

            // The field is disabled, so nothing typed now is kept for the
            // next prompt, and nothing is sent.
            for message in [
                Message::Changed(Password::new("early".to_string())),
                Message::Submitted,
            ] {
                let effect = harness.reveal.update(message, harness.now);
                assert!(matches!(effect, Effect::None), "{effect:?}");
            }
            assert!(harness.reveal.password.is_empty());

            let effect = harness.reveal.update(harness.reply(answer), harness.now);
            assert!(matches!(effect, Effect::CreateSession(..)), "{effect:?}");
            assert_eq!(harness.reveal.state, State::Creating);
            assert_says_incorrect(&harness.reveal, "while greetd creates");

            let prompt = harness.reply(Step::Prompt {
                secret: true,
                text: "Password:".to_string(),
            });
            let _ = harness.reveal.update(prompt, harness.now);
            assert_eq!(harness.reveal.state, State::Prompting);
            assert!(harness.reveal.password.is_empty());
            assert_says_incorrect(&harness.reveal, "at the prompt");

            // Typing takes the line down, as it takes down any other.
            let typed = Message::Changed(Password::new(PASSWORD.to_string()));
            let _ = harness.reveal.update(typed, harness.now);
            assert_eq!(harness.reveal.message_line(), None);
            assert_eq!(harness.reveal.rejected_until, None);
        }
    }

    #[tokio::test]
    async fn with_no_delay_escape_before_the_cancel_is_answered_does_not_retry() {
        let mut harness = wrong_password_with_no_delay().await;
        let cleanup = harness.reveal.newest_request;

        let effect = harness.reveal.update(Message::Dismissed, harness.now);
        assert!(matches!(effect, Effect::Cancel(_)), "{effect:?}");

        let late = Message::Step(cleanup, Step::Success);
        let effect = harness.reveal.update(late, harness.now);
        assert!(matches!(effect, Effect::None), "{effect:?}");
        assert_eq!(harness.reveal.state, State::Cancelling);

        let effect = harness
            .reveal
            .update(harness.reply(Step::Success), harness.now);
        assert!(matches!(effect, Effect::None), "{effect:?}");
        assert_eq!(harness.reveal.state, State::Idle);
        assert!(harness.reveal.password.is_empty());
    }

    #[tokio::test]
    async fn with_no_delay_several_failures_in_a_row_never_wait() {
        let mut login = Login::new(instant(Scenario::PasswordOk)).await;
        login.reveal.base_failure_delay = Duration::ZERO;
        login.choose(0).await;

        // Past the point where the multiplier stops growing.
        for failures in 1..=MAX_FAILURE_MULTIPLIER + 2 {
            login.answer("wrong").await;
            assert_eq!(login.reveal.state, State::Prompting, "{failures}");
            assert_eq!(login.reveal.failures, failures);
            assert!(login.reveal.password.is_empty());
            assert_says_incorrect(&login.reveal, "after a failure");
        }
        assert_eq!(failure_delay(Duration::ZERO, u32::MAX), Duration::ZERO);

        login.answer(PASSWORD).await;
        login.assert_logged_in("alice", "after many failures");
    }

    /// greetd is slow with the cancel. The next tick of the delay's timer
    /// queues the retry behind it and the screen says why nothing happens,
    /// as with any other delay.
    #[tokio::test]
    async fn with_no_delay_a_slow_answer_to_the_cancel_is_waited_for_visibly() {
        for cfg in either_cancel_reply(Scenario::PasswordOk) {
            let why = format!("cancel_error: {}", cfg.cancel_error);
            let mut login = Login::new(cfg).await;
            login.reveal.base_failure_delay = Duration::ZERO;
            let cancel = fail_with_the_cancel_unanswered(&mut login).await;
            assert_says_incorrect(&login.reveal, &why);

            login.now += TICK;
            let effect = login.reveal.update(Message::FailureDelayElapsed, login.now);
            let create = send_to_greetd(&login.backend, effect);
            assert_eq!(login.reveal.message_line(), Some(STILL_BUSY_COPY), "{why}");
            assert!(!create.is_finished(), "{why}");

            let reply = login.greetd.answer(cancel).await;
            let effect = login.reveal.update(reply, login.now);
            assert_eq!(format!("{effect:?}"), "None", "{why}");
            assert_says_incorrect(&login.reveal, &why);

            let reply = login.greetd.answer(create).await;
            let _ = login.reveal.update(reply, login.now);
            assert_eq!(login.reveal.state, State::Prompting, "{why}");
            assert_says_incorrect(&login.reveal, &why);
            login.greetd.permits.add_permits(1_000);
            login.answer(PASSWORD).await;
            login.assert_logged_in("alice", &why);
        }
    }

    #[tokio::test]
    async fn with_no_delay_a_cancel_that_is_never_answered_can_still_be_left() {
        for leave in [Message::Dismissed, Message::Tick] {
            let mut login = Login::new(instant(Scenario::PasswordOk)).await;
            login.reveal.base_failure_delay = Duration::ZERO;
            let cancel = fail_with_the_cancel_unanswered(&mut login).await;
            login.now += TICK;
            let effect = login.reveal.update(Message::FailureDelayElapsed, login.now);
            let create = send_to_greetd(&login.backend, effect);

            login.now += IDLE_TIMEOUT;
            let effect = login.reveal.update(leave, login.now);
            assert_eq!(format!("{effect:?}"), "Cancel");
            let second = send_to_greetd(&login.backend, effect);
            login.now += CANCELLING_TIMEOUT;
            let _ = login.reveal.update(Message::Tick, login.now);
            assert_eq!(login.reveal.state, State::Idle);
            assert!(login.reveal.password.is_empty());
            assert!([&cancel, &create, &second].iter().all(|r| !r.is_finished()));
        }
    }

    // ---- The red ring after a wrong password (issue #34) -------------------

    /// What `answer_field` draws: the library shows the ring only on a field
    /// that accepts input, and only `Prompting` does.
    fn ring_shows(reveal: &Reveal) -> bool {
        reveal.state == State::Prompting && reveal.rejected_until.is_some()
    }

    /// A machine that has just taken a wrong password. Its greetd accepts the
    /// next one.
    async fn refused(failure_delay: u64) -> Harness {
        let config = GreeterConfig {
            failure_delay,
            ..GreeterConfig::default()
        };
        let mut harness = Harness::with_config(
            password_ok(),
            &["alice", "bob"],
            config,
            SavedState::default(),
        );
        drive_to(&mut harness, State::Delaying).await;
        harness
    }

    /// Takes a refused machine to `Creating`, one second at a time. The
    /// `create_session` is not answered yet.
    fn end_the_delay(harness: &mut Harness) {
        if harness.reveal.base_failure_delay.is_zero() {
            let reply = harness.reply(Step::Success); // the cancel's own reply
            let _ = harness.reveal.update(reply, harness.now);
        }
        while harness.reveal.state == State::Delaying {
            harness.advance(TICK);
            let _ = harness
                .reveal
                .update(Message::FailureDelayElapsed, harness.now);
        }
        assert_eq!(harness.reveal.state, State::Creating);
    }

    fn answer_with(harness: &mut Harness, step: Step) {
        let reply = harness.reply(step);
        let _ = harness.reveal.update(reply, harness.now);
    }

    fn a_question() -> Step {
        Step::Prompt {
            secret: true,
            text: "Password:".to_string(),
        }
    }

    fn tick_after(harness: &mut Harness, wait: Duration) {
        assert!(harness.reveal.ticks(), "no timer would send this tick");
        harness.advance(wait);
        let _ = harness.reveal.update(Message::Tick, harness.now);
    }

    #[tokio::test]
    async fn the_ring_shows_on_the_new_prompt_and_a_tick_ends_it() {
        for delay in [0, 2, 10] {
            let mut harness = refused(delay).await;
            end_the_delay(&mut harness);
            answer_with(&mut harness, a_question());
            assert!(ring_shows(&harness.reveal), "delay {delay}");

            tick_after(&mut harness, Duration::from_millis(1_000));
            assert!(ring_shows(&harness.reveal), "delay {delay}");

            tick_after(&mut harness, Duration::from_millis(200));
            assert_eq!(harness.reveal.state, State::Prompting);
            assert!(!ring_shows(&harness.reveal), "delay {delay}");
        }
    }

    /// The time counts from the new prompt, not from the refusal or the end of
    /// the delay: greetd can be slow to ask.
    #[tokio::test]
    async fn a_slow_greetd_does_not_use_up_the_rings_time() {
        for delay in [0, 2, 10] {
            let mut harness = refused(delay).await;
            end_the_delay(&mut harness);
            tick_after(&mut harness, Duration::from_secs(5));
            answer_with(&mut harness, a_question());

            tick_after(&mut harness, Duration::from_millis(1_000));
            assert!(ring_shows(&harness.reveal), "delay {delay}");
        }
    }

    /// With no delay, a cancel that greetd is slow to answer leaves the retry
    /// to the delay's timer.
    #[tokio::test]
    async fn the_ring_survives_a_retry_that_a_late_tick_started() {
        let mut harness = refused(0).await;
        harness.advance(Duration::from_secs(5));
        let _ = harness
            .reveal
            .update(Message::FailureDelayElapsed, harness.now);
        assert_eq!(harness.reveal.state, State::Creating);
        answer_with(&mut harness, a_question());
        assert!(ring_shows(&harness.reveal));
    }

    #[tokio::test]
    async fn a_message_before_the_new_prompt_does_not_lose_the_ring() {
        let mut harness = refused(2).await;
        end_the_delay(&mut harness);
        answer_with(&mut harness, Step::Info("Touch the reader.".to_string()));
        answer_with(&mut harness, a_question());
        assert!(ring_shows(&harness.reveal));
    }

    #[tokio::test]
    async fn typing_clears_the_ring() {
        let mut harness = refused(2).await;
        end_the_delay(&mut harness);
        answer_with(&mut harness, a_question());
        let typed = Message::Changed(Password::new("a".to_string()));
        let _ = harness.reveal.update(typed, harness.now);
        assert!(!ring_shows(&harness.reveal));
    }

    #[tokio::test]
    async fn no_ring_after_escape_and_a_new_start() {
        for user in [0, 1] {
            let mut harness = refused(2).await;
            let _ = harness.reveal.update(Message::Dismissed, harness.now);
            answer_with(&mut harness, Step::Success);
            assert_eq!(harness.reveal.state, State::Idle);

            let _ = harness.reveal.update(Message::Woke, harness.now);
            let _ = harness
                .reveal
                .update(Message::TileChosen(Choice::User(user)), harness.now);
            answer_with(&mut harness, a_question());
            assert_eq!(harness.reveal.rejected_until, None, "user {user}");
        }
    }

    /// An error on the retry ends this login. The next one, whoever it is for,
    /// starts with no ring.
    #[tokio::test]
    async fn no_ring_on_the_login_after_an_error_on_the_retry() {
        for step in [
            Step::Failed("Locked.".to_string()),
            Step::Unavailable("gone".to_string()),
        ] {
            let mut harness = refused(2).await;
            end_the_delay(&mut harness);
            answer_with(&mut harness, step);
            assert_eq!(harness.reveal.state, State::Selecting);
            assert_eq!(harness.reveal.rejected_until, None);

            let _ = harness
                .reveal
                .update(Message::TileChosen(Choice::User(1)), harness.now);
            answer_with(&mut harness, a_question());
            assert!(!ring_shows(&harness.reveal));
        }
    }

    /// greetd may accept the retry without a question. The line about the old
    /// password must not sit under "Starting niri…".
    #[tokio::test]
    async fn a_retry_that_needs_no_password_starts_with_no_failure_line() {
        for delay in [0, 2] {
            let mut harness = refused(delay).await;
            end_the_delay(&mut harness);
            answer_with(&mut harness, Step::Success);
            assert_eq!(harness.reveal.state, State::Starting);
            assert_eq!(harness.reveal.message_line(), None, "delay {delay}");
        }
    }

    /// What greetd said on the way to success, such as a password expiry
    /// warning, stays under "Starting niri…".
    #[tokio::test]
    async fn greetds_own_lines_stay_up_at_the_hand_off() {
        const LINE: &str = "Your password will expire in 3 days";
        for (step, kind) in [
            (Step::Info(LINE.to_string()), NoticeKind::Info),
            (Step::Error(LINE.to_string()), NoticeKind::Error),
        ] {
            let mut harness = Harness::new(password_ok(), &["jordan"]);
            drive_to(&mut harness, State::Authenticating).await;
            answer_with(&mut harness, step);
            answer_with(&mut harness, Step::Success);

            assert_eq!(harness.reveal.state, State::Starting);
            assert_eq!(harness.reveal.message_line(), Some(LINE));
            assert_eq!(harness.reveal.message_kind(), kind);
        }
    }

    // ---- Several messages in one login (issue #78) ------------------------

    const LOCKED: &str = "The account is locked due to 3 failed logins.";
    const MINUTES: &str = "(10 minutes left to unlock)";

    /// Every line on the screen, from top to bottom.
    fn lines(reveal: &Reveal) -> Vec<&str> {
        reveal
            .message_lines()
            .into_iter()
            .map(|(_, line)| line)
            .collect()
    }

    fn info(text: &str) -> Step {
        Step::Info(text.to_string())
    }

    fn error(text: &str) -> Step {
        Step::Error(text.to_string())
    }

    /// A login that has sent its password and waits for greetd.
    async fn answering() -> Harness {
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, State::Authenticating).await;
        harness
    }

    #[tokio::test]
    async fn two_messages_in_a_row_are_both_shown_above_the_question() {
        for state in [State::Creating, State::Authenticating] {
            let mut harness = Harness::new(password_ok(), &["jordan"]);
            drive_to(&mut harness, state).await;
            answer_with(&mut harness, info(LOCKED));
            answer_with(&mut harness, info(MINUTES));
            answer_with(&mut harness, a_question());

            assert_eq!(harness.reveal.state, State::Prompting);
            assert_eq!(lines(&harness.reveal), [LOCKED, MINUTES], "{state:?}");
        }
    }

    #[tokio::test]
    async fn an_error_after_a_message_is_added_below_it() {
        let mut harness = answering().await;
        answer_with(&mut harness, info(LOCKED));
        answer_with(&mut harness, error(MINUTES));

        assert_eq!(lines(&harness.reveal), [LOCKED, MINUTES]);
        assert_eq!(harness.reveal.message_kind(), NoticeKind::Error);
    }

    #[tokio::test]
    async fn the_messages_stay_when_the_password_is_refused() {
        let mut harness = answering().await;
        answer_with(&mut harness, info(LOCKED));
        answer_with(&mut harness, info(MINUTES));
        answer_with(&mut harness, Step::Failed("No.".to_string()));
        assert_eq!(
            lines(&harness.reveal),
            [LOCKED, MINUTES, "Incorrect password. Try again in 2 s."]
        );

        // The countdown changes its own line and no other.
        harness.advance(Duration::from_secs(1));
        let _ = harness
            .reveal
            .update(Message::FailureDelayElapsed, harness.now);
        assert_eq!(
            lines(&harness.reveal),
            [LOCKED, MINUTES, "Incorrect password. Try again in 1 s."]
        );
    }

    #[tokio::test]
    async fn the_messages_stay_when_a_login_ends_before_a_question() {
        for step in [
            Step::Failed("Account expired".to_string()),
            Step::Unavailable("Account expired".to_string()),
        ] {
            let mut harness = Harness::new(password_ok(), &["jordan"]);
            drive_to(&mut harness, State::Creating).await;
            answer_with(&mut harness, info(LOCKED));
            answer_with(&mut harness, step);

            assert_eq!(harness.reveal.state, State::Selecting);
            assert_eq!(lines(&harness.reveal), [LOCKED, "Account expired"]);
        }
    }

    #[tokio::test]
    async fn old_messages_are_gone_when_a_new_login_starts() {
        // After the failure delay.
        let mut harness = answering().await;
        answer_with(&mut harness, info(LOCKED));
        answer_with(&mut harness, Step::Failed("No.".to_string()));
        end_the_delay(&mut harness);
        assert_eq!(harness.reveal.message, Notices::default());

        // From the tiles.
        let mut harness = Harness::new(password_ok(), &["jordan"]);
        drive_to(&mut harness, State::Creating).await;
        answer_with(&mut harness, info(LOCKED));
        answer_with(&mut harness, Step::Failed("Account expired".to_string()));
        let _ = harness
            .reveal
            .update(Message::TileChosen(Choice::User(0)), harness.now);
        assert_eq!(harness.reveal.message, Notices::default());
    }

    /// With no failure delay the old lines are still up while the new login
    /// is created. The first thing greetd says to the new login removes them.
    #[tokio::test]
    async fn with_no_delay_the_next_logins_messages_replace_the_old_ones() {
        let mut harness = refused_with_messages_and_no_delay().await;
        assert_eq!(lines(&harness.reveal), [LOCKED, NO_WAIT_COPY]);

        answer_with(&mut harness, info("first"));
        answer_with(&mut harness, info("second"));
        assert_eq!(lines(&harness.reveal), ["first", "second"]);
    }

    #[tokio::test]
    async fn with_no_delay_an_accepted_retry_shows_nothing_of_the_refused_login() {
        let mut harness = refused_with_messages_and_no_delay().await;
        answer_with(&mut harness, Step::Success);
        assert_eq!(harness.reveal.state, State::Starting);
        assert!(lines(&harness.reveal).is_empty());
    }

    /// A login whose password was refused after a message, on a machine with
    /// no failure delay, at the point where the new login is being created.
    async fn refused_with_messages_and_no_delay() -> Harness {
        let mut harness = Harness::with_config(
            password_ok(),
            &["jordan"],
            no_delay(),
            SavedState::default(),
        );
        drive_to(&mut harness, State::Authenticating).await;
        answer_with(&mut harness, info(LOCKED));
        answer_with(&mut harness, Step::Failed("No.".to_string()));
        end_the_delay(&mut harness);
        harness
    }

    #[tokio::test]
    async fn past_the_limit_the_oldest_information_goes_first() {
        let mut harness = answering().await;
        answer_with(&mut harness, error("failed"));
        for text in ["one", "two", "three", "four", "five"] {
            answer_with(&mut harness, info(text));
        }
        assert_eq!(lines(&harness.reveal), ["failed", "three", "four", "five"]);
    }

    #[tokio::test]
    async fn information_never_pushes_out_an_error() {
        let mut harness = answering().await;
        for text in ["a", "b", "c", "d"] {
            answer_with(&mut harness, error(text));
        }
        answer_with(&mut harness, info("hint"));
        assert_eq!(lines(&harness.reveal), ["a", "b", "c", "d"]);

        // Among errors alone, the oldest goes, so that the screen stays
        // bounded and the latest news is shown.
        answer_with(&mut harness, error("e"));
        assert_eq!(lines(&harness.reveal), ["b", "c", "d", "e"]);
    }

    #[tokio::test]
    async fn a_repeated_message_is_shown_once_where_it_came_last() {
        let mut harness = answering().await;
        for text in ["Place your finger", "Try again", "Place your finger"] {
            answer_with(&mut harness, info(text));
        }
        assert_eq!(lines(&harness.reveal), ["Try again", "Place your finger"]);
    }

    #[tokio::test]
    async fn a_very_long_message_is_cut_short() {
        let mut harness = answering().await;
        answer_with(&mut harness, info(&"\u{e9}".repeat(5000)));
        let long = lines(&harness.reveal)[0].to_string();
        assert_eq!(long.chars().count(), 200);
        assert!(long.ends_with('\u{2026}'), "{long}");

        answer_with(&mut harness, info("one\ntwo\nthree\nfour"));
        assert_eq!(lines(&harness.reveal)[1], "one\ntwo three four");
    }

    #[tokio::test]
    async fn an_empty_message_takes_no_line() {
        let mut harness = answering().await;
        answer_with(&mut harness, info(LOCKED));
        answer_with(&mut harness, info(" \n "));
        assert_eq!(lines(&harness.reveal), [LOCKED]);
    }

    // ---- Input routing ---------------------------------------------------

    #[test]
    fn events_route_to_the_right_messages() {
        use iced::keyboard::{key::Named, Event as Keyboard, Key, Location, Modifiers};

        let key = |key: Key, modifiers: Modifiers| {
            iced::Event::Keyboard(Keyboard::KeyPressed {
                key: key.clone(),
                modified_key: key,
                physical_key: iced::keyboard::key::Physical::Unidentified(
                    iced::keyboard::key::NativeCode::Unidentified,
                ),
                location: Location::Standard,
                modifiers,
                text: None,
                repeat: false,
            })
        };
        let plain = |k: Key| key(k, Modifiers::default());

        assert!(matches!(
            event_to_message(&plain(Key::Named(Named::Escape))),
            Some(Message::Dismissed)
        ));
        assert!(matches!(
            event_to_message(&plain(Key::Named(Named::Enter))),
            Some(Message::Submitted)
        ));
        assert!(matches!(
            event_to_message(&plain(Key::Named(Named::Tab))),
            Some(Message::FocusMoved(focus::Move::Next))
        ));
        assert!(matches!(
            event_to_message(&key(Key::Named(Named::Tab), Modifiers::SHIFT)),
            Some(Message::FocusMoved(focus::Move::Previous))
        ));
        assert!(matches!(
            event_to_message(&plain(Key::Named(Named::ArrowLeft))),
            Some(Message::FocusMoved(focus::Move::Left))
        ));
        assert!(matches!(
            event_to_message(&plain(Key::Character("h".into()))),
            Some(Message::Woke)
        ));
        assert!(matches!(
            event_to_message(&iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                iced::mouse::Button::Left
            ))),
            Some(Message::Woke)
        ));
        // Motion must not wake the greeter: a nudged desk would light the
        // screen all night.
        assert!(
            event_to_message(&iced::Event::Mouse(iced::mouse::Event::CursorMoved {
                position: iced::Point::ORIGIN
            }))
            .is_none()
        );
    }

    /// `Woke` must never carry the key that produced it —
    /// `docs/ARCHITECTURE.md`'s security invariants, and the reason the reveal
    /// never seeds the password from the waking keystroke.
    #[test]
    fn the_wake_message_carries_no_key_content() {
        use iced::keyboard::{Event as Keyboard, Key, Location, Modifiers};

        let event = iced::Event::Keyboard(Keyboard::KeyPressed {
            key: Key::Character("s".into()),
            modified_key: Key::Character("s".into()),
            physical_key: iced::keyboard::key::Physical::Unidentified(
                iced::keyboard::key::NativeCode::Unidentified,
            ),
            location: Location::Standard,
            modifiers: Modifiers::default(),
            text: Some("s".into()),
            repeat: false,
        });

        let message = event_to_message(&event);
        assert_eq!(format!("{message:?}"), "Some(Woke)");
    }

    // ---- Message hygiene -------------------------------------------------

    #[test]
    fn message_debug_redacts_the_password() {
        let rendered = format!(
            "{:?}",
            Message::Changed(Password::new(PASSWORD.to_string()))
        );
        assert_eq!(rendered, "Changed(<redacted>)");
        assert!(!rendered.contains(PASSWORD));
    }

    #[test]
    fn effect_debug_redacts_the_password() {
        let rendered = format!(
            "{:?}",
            Effect::Respond(RequestId(1), Some(Password::new(PASSWORD.to_string())))
        );
        assert!(!rendered.contains(PASSWORD), "{rendered}");
        assert!(rendered.contains("redacted"));
        assert_eq!(
            format!("{:?}", Effect::Respond(RequestId(1), None)),
            "Respond(None)"
        );
    }
}
