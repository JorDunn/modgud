//! The reveal flow and the greetd conversation it drives. **This is the
//! security core** (PLAN.md's Architecture, "Reveal state machine
//! (binding)").
//!
//! ```text
//! Idle ──any key/click──▶ Selecting ──Enter/click tile──▶ Creating
//! Creating ──Step::Prompt──▶ Prompting ──Enter──▶ Authenticating
//! Authenticating ──Step::Prompt──▶ Prompting              (expired chain, 2FA)
//! Authenticating ──Step::Info/Error──▶ (auto-ack, stays)  Authenticating
//! Authenticating ──Step::Failed──▶ Delaying ──delay elapsed──▶ Creating
//! {Creating,Authenticating} ──Step::Success──▶ Starting ──Step::Success──▶ Exiting
//! {Creating,Prompting,Authenticating,Delaying} ──Escape/30 s idle──▶ Cancelling
//! Cancelling ──any Step──▶ Idle
//! ```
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
//! Three things follow, and Stage 9's audit needs all three:
//!
//! 1. `grep -n 'Effect::Exit' src/` enumerates the crate's whole exit
//!    surface: the enum declaration, the one arm that produces it, and the
//!    one arm in `main.rs` that consumes it.
//! 2. The producing arm is reachable only from `(State::Starting,
//!    Message::Step(Step::Success))` — and greetd only answers `success` to
//!    a `start_session` it actually accepted.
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
//! # Where this module refines the binding diagram, and why
//!
//! Three deliberate refinements, all recorded in this stage's handoff:
//!
//! 1. **`Step::Info`/`Step::Error` in `Authenticating` stay in
//!    `Authenticating`** rather than returning to `Prompting`. The diagram's
//!    intent — show the message, auto-ack with `Respond(None)` — is
//!    preserved; what changes is that the field stays disabled while that
//!    ack is in flight. Returning to `Prompting` would let the user submit a
//!    second response against a conversation that already has one
//!    outstanding, which on a login surface is the wrong risk to take for a
//!    cosmetic gain.
//! 2. **`Creating` also handles `Info`/`Error`/`Success`.** greetd answers
//!    `create_session` with an info message in the fingerprint case (and
//!    with `success` when no authentication is needed at all), so a
//!    `Creating` state that only understood `Prompt` would strand those
//!    conversations.
//! 3. **A failed `start_session` returns to `Selecting`, not
//!    `Prompting`.** The diagram's own parenthetical says "session must be
//!    re-created", and `Selecting` is the only state that leads to a fresh
//!    `create_session`; a `Prompting` field would answer a session that no
//!    longer exists.
//!
//! # The power cluster ignores this machine's own state (Stage 6)
//!
//! §7's power cluster is drawn by [`Reveal::power_view`] *unconditionally*
//! — `main.rs` calls it regardless of [`Reveal::is_awake`], the same as
//! `modules::battery`'s readout, because shutting a machine down cannot
//! require waking the login prompt first. [`Message::PowerFocused`] and
//! [`Message::PowerChosen`] follow that: [`Reveal::update`] handles both as
//! two guarded arms placed *before* the per-state blocks below, reachable
//! from every [`State`] except `Exiting` — the one state where a new power
//! action starting mid-handoff would be a genuine hazard, not just an
//! unusual click. This is the one deliberate exception to "no catch-all
//! across states" (Stage 5's handoff): the cross-product tests
//! ([`tests::exit_is_produced_by_exactly_one_state_and_message`],
//! [`tests::no_state_and_message_pair_panics`]) still walk every (state,
//! message) pair for these variants via [`tests::every_message`], so the
//! coverage the "no catch-all" rule exists to protect is intact — what
//! changed is that nine near-identical per-state arms collapsed into one.
//!
//! Keyboard reach is narrower and unchanged from Stage 5's own choice:
//! [`FocusTarget::Power`] only enters [`Reveal::layout`]'s Tab ring the way
//! tiles do, and [`Reveal::move_focus`]/[`Reveal::activate_focus`] are only
//! called while `Selecting` — so Tab-and-Enter reaches a power button only
//! there, while a mouse click reaches [`Reveal::activate_power`] from
//! anywhere. Both paths end up in the same method, so behaviour agrees
//! regardless of how a button was reached; only *whether keyboard-only
//! navigation can find it yet* differs. See this stage's handoff for the
//! full argument and the scope this leaves for a later stage.
//!
//! # Session selection and the Starting handoff (Stage 7)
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
//! `XDG_CURRENT_DESKTOP=<desktop_names or niri>` — PLAN.md's Stage 7 bullet
//! 2), and deliberately leaves [`Self::message`] untouched: the `Starting`
//! surface is [`Self::starting_view`]'s dedicated 44 px `screen_title`
//! text, not the shared message line every other state uses.
//!
//! # What this module deliberately does not do
//!
//! - **It does not seed the password from the key that woke it** (the
//!   lockscreen's reasoning, verbatim: the copy would live outside
//!   [`Password`]'s zeroizing discipline, and "any key wakes" includes keys
//!   with no text at all).
//! - **It never cancels an in-flight `respond` future.** Escape moves the
//!   machine to `Cancelling` and `main.rs` sends `cancel_session`; the
//!   original response is left to finish and its `Step` is dropped here.
//!   Stage 2's handoff explains why: a dropped `respond` future frees its
//!   `String` copy of the password unzeroed.

use std::time::{Duration, Instant};

use iced::widget::{button, column, mouse_area, row, text, text_input};
use iced::{Center, Element, Length, Subscription};
use saola_theme::convert::{display_font, ui_font, ui_font_regular, ColorExt};
use saola_theme::style;
use saola_theme::{avatar, Surface, Theme};

use crate::backend::{Password, Step};
use crate::config::GreeterConfig;
use crate::modules::focus::{self, FocusTarget};
use crate::modules::power::{self, PowerAction};
use crate::modules::session;
use crate::modules::users::{Roster, User};
use crate::state_file::State as SavedState;

/// How long the revealed surface stays up with no input before folding back
/// to the at-rest clock (Architecture: "Escape and 30 s idle return to
/// rest").
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the idle check and the failure countdown tick. One second is
/// fine granularity for a 30 s timeout, and it is what redraws the
/// "Try again in N s." copy.
const TICK: Duration = Duration::from_secs(1);

/// How long the field keeps its rejected (accent-light ring) styling after
/// a failure — PLAN.md's Stage 5 bullet 3, "rejected style for 1.2 s after
/// `Failed`".
const REJECTED_FOR: Duration = Duration::from_millis(1_200);

/// The failure-delay multiplier's ceiling: `failure_delay × min(failures,
/// 5)` (Architecture's "capped at 5").
const MAX_FAILURE_MULTIPLIER: u32 = 5;

/// How recently the previous session must have started for the greeter to
/// read its own presence as "that session died" (Architecture's handoff
/// row: "If the previous start was < 60 s ago show 'Session ended
/// unexpectedly'").
const SESSION_FAILED_WINDOW_SECS: u64 = 60;

/// The banner copy for that case.
const SESSION_FAILED_COPY: &str = "The last session ended unexpectedly.";

/// What the surface says between `start_session` and process exit —
/// style guide §7's greeter row: `screen_title` (44 px serif) "Starting
/// niri…". Rendered by [`Reveal::starting_view`], not the shared
/// [`Reveal::message`] line: `hand_off` deliberately leaves `message`
/// untouched, so this copy is the *only* thing on screen while `Starting`.
const STARTING_COPY: &str = "Starting niri…";

/// Shown when `session_command` is configured to nothing at all — greetd
/// would refuse an empty command, and a silent refusal on a login surface
/// is worse than a sentence.
const NO_SESSION_COMMAND: &str = "No session command is configured.";

/// **Stage 10, M-4** (docs/REVIEW-v0.1.md): how long `Cancelling` waits for
/// `cancel_session`'s reply before giving up on its own. Short, because
/// nothing about a cancel legitimately takes long — the password is
/// already zeroized (`cancel`'s own job) the moment this state is entered,
/// and H-2's `in_flight` counter makes a reply that shows up after all
/// safe to drop.
const CANCELLING_TIMEOUT: Duration = Duration::from_secs(5);

/// **Stage 10, M-4**: how long `Starting` waits for `start_session`'s reply
/// before giving up. Generous — well above any plausible PAM round trip —
/// because firing early would abandon a handoff that was genuinely still
/// in progress, which [`Reveal::hand_off`]'s "no cancel after
/// `start_session`" rule means this crate cannot walk back cleanly.
const STARTING_TIMEOUT: Duration = Duration::from_secs(30);

/// Shown when [`STARTING_TIMEOUT`] runs out with no reply.
const STARTING_TIMEOUT_COPY: &str = "The login service did not respond. Try again.";

/// The widget id of the answer field, so `main.rs` can focus it. A fixed
/// string rather than `Id::unique()` for the same reason the lockscreen
/// uses one: the id has to be nameable from outside `view`.
pub fn password_input_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("saola-greeter-password")
}

/// The widget id of the "Not listed?" username field. Separate from
/// [`password_input_id`] because both can exist across one another's
/// lifetimes in the same session (type a username, get a password prompt,
/// fail, come back), and iced's focus operation matches on the id.
pub fn username_input_id() -> iced::advanced::widget::Id {
    iced::advanced::widget::Id::new("saola-greeter-username")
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
    /// One reply from greetd, routed back by `main.rs` from whichever
    /// `Backend` call the last effect started.
    Step(Step),
    /// Tab / Shift-Tab / an arrow key. **Not in PLAN.md's message list**:
    /// `modules::focus`'s traversal is a Stage 5 deliverable and needs a
    /// message to reach the machine. See this stage's handoff.
    FocusMoved(focus::Move),
    /// A power button took the mouse's hover (mirrors [`Message::TileFocused`]).
    /// **Stage 6.** Reachable from every state but `Exiting` — see this
    /// module's doc comment, "The power cluster ignores this machine's
    /// own state". **Stage 10, M-2 (docs/REVIEW-v0.1.md):** this moves only
    /// [`Reveal::hovered`], the power cluster's own caption-emphasis field
    /// — never the keyboard focus ring ([`Reveal::focus`]) `Message::
    /// TileFocused`'s counterpart moves. See [`Message::PowerBlurred`] and
    /// this module's doc comment for why the two had to split apart.
    PowerFocused(PowerAction),
    /// The mouse left a power button that [`Message::PowerFocused`] had
    /// entered. **Stage 10, M-2.** Clears [`Reveal::hovered`] so the
    /// caption fades back to plain, the same "look but don't touch the
    /// ring" contract `PowerFocused` now keeps.
    PowerBlurred,
    /// A power button was clicked, or Enter landed on one while
    /// `Selecting`. **Stage 6.** First arms the two-step confirm; a
    /// second one on the same action within [`power::CONFIRM_WINDOW`]
    /// executes it.
    PowerChosen(PowerAction),
    /// One [`TICK`] elapsed while a power confirm is armed — the window's
    /// own countdown, independent of the idle timeout and the failure
    /// delay. **Stage 6.**
    PowerConfirmElapsed,
    /// `modules::power::execute`'s `Task` resolved. `Err` is what reaches
    /// the power cluster's own message line ([`Reveal::power_error`]);
    /// `Ok` needs no acknowledgement — a successful `PowerOff`/`Reboot`
    /// tears this process down from outside, and a successful `Suspend`
    /// simply resumes into whatever was on screen. **Stage 6.**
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
            Message::Step(step) => write!(f, "Step({step:?})"),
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
pub enum Effect {
    /// Nothing beyond the state change that already happened.
    None,
    /// Give this widget iced's keyboard focus.
    Focus(iced::advanced::widget::Id),
    /// `Backend::create_session` for this username.
    CreateSession(String),
    /// `Backend::respond`. `None` is the ack for an `info`/`error` message
    /// that asked nothing.
    Respond(Option<Password>),
    /// `Backend::cancel_session`.
    Cancel,
    /// Record the start and hand off: write `username`/`session_name` to
    /// the state file, then `Backend::start_session(cmd, env)`.
    ///
    /// PLAN.md names these as two effects (`RecordStart(username)` then
    /// `Start { cmd, env }`). They are one variant here because `update`
    /// returns exactly one effect per message and greetd's handoff has no
    /// message between the two halves; `main.rs`'s `Effect::Start` arm
    /// performs them in PLAN.md's order — the state file first (**Stage
    /// 7**: `state_file::write`, via `main.rs`'s `record_start` helper), so
    /// a start that never completes still leaves the timestamp the next
    /// boot's session-failed banner reads.
    Start {
        username: String,
        /// The chosen [`session::Session::name`] — what the state file
        /// remembers as `last-session` (**Stage 7**).
        session_name: String,
        cmd: Vec<String>,
        env: Vec<String>,
    },
    /// Run `modules::power::execute(action)` for real. Produced by
    /// [`Reveal::activate_power`]'s second click/Enter within the confirm
    /// window; `main.rs` routes the result back as
    /// [`Message::PowerCompleted`]. **Stage 6.**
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
            Effect::CreateSession(username) => write!(f, "CreateSession({username:?})"),
            Effect::Respond(Some(_)) => f.write_str("Respond(Some(<redacted>))"),
            Effect::Respond(None) => f.write_str("Respond(None)"),
            Effect::Cancel => f.write_str("Cancel"),
            Effect::Start { .. } => f.write_str("Start { .. }"),
            Effect::Power(action) => write!(f, "Power({action:?})"),
            Effect::Exit => f.write_str("Exit"),
        }
    }
}

/// The states of Architecture's diagram, and nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// At rest: clock and date only (§7).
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
    /// `cancel_session` is in flight. Any `Step` at all drops the machine
    /// to `Idle`.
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
    /// The line under the field: greetd's info/error copy, the failure
    /// countdown, or a transport failure.
    message: Option<String>,
    /// Failures **this boot**, for the escalating delay. Deliberately not
    /// reset by a successful attempt or a return to `Idle`: the point is to
    /// slow down a machine being guessed at, not to reward a lucky hit.
    failures: u32,
    /// When the current failure delay runs out.
    delay_until: Option<Instant>,
    /// When the field's rejected styling reverts.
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
    /// (mirrors [`Self::last_user`]/[`Self::preselected_index`]); a click
    /// or Enter on a pill updates it while `Selecting` (**Stage 7**).
    selected_session: usize,
    /// Which power action is armed for the two-step confirm, and since
    /// when. `None` means nothing is armed. Independent of `state` — see
    /// this module's doc comment, "The power cluster ignores this
    /// machine's own state". **Stage 6.**
    power_confirm: Option<power::Confirm>,
    /// Which power button the mouse is over right now, for
    /// [`Self::power_view`]'s caption only. **Stage 10, M-2**
    /// (docs/REVIEW-v0.1.md): split off from [`Self::focus`] because the
    /// power cluster sits outside the centred stack and the pointer
    /// crosses it incidentally — a hover that moved the keyboard focus
    /// ring left Enter arming a shutdown the user never meant to reach.
    /// `None` means the pointer is over none of the three buttons; the
    /// ring itself only ever lands on [`FocusTarget::Power`] via
    /// [`Self::move_focus`] now.
    hovered: Option<PowerAction>,
    /// The power cluster's own message line: the D-Bus failure from the
    /// last attempted action (PLAN.md: "a D-Bus error goes to the message
    /// line"). Kept **separate** from [`Self::message`] rather than
    /// literally reusing that field, because [`Self::power_view`] renders
    /// regardless of [`Self::is_awake`] and [`Self::view`] (which owns
    /// `message`) does not — see this module's doc comment and Stage 5's
    /// handoff, which flags the identical trap for the caps-lock
    /// indicator. **Stage 6.**
    power_error: Option<String>,
    /// How many greetd round trips are outstanding right now. **Stage 10,
    /// H-2 (docs/REVIEW-v0.1.md).** greetd has no message ids, so a reply
    /// belongs to whichever request went out last on the wire — but a
    /// cancel does not stop the request it is cancelling, it merely starts
    /// a *second* one alongside it (see `greetd.rs`'s module doc comment).
    /// `Cancelling` used to fold to `Idle` on the first `Step` it saw,
    /// which is correct only when exactly one request was outstanding. This
    /// counter makes "how many replies am I still owed?" explicit: every
    /// [`Effect`] that starts a round trip (`CreateSession`, `Respond`,
    /// `Cancel`, `Start`) increments it, every `Message::Step` decrements
    /// it, and `Cancelling` refuses to leave until it reaches zero — so a
    /// reply to an *abandoned* request can never be mistaken for an answer
    /// to whatever the machine has moved on to.
    in_flight: usize,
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
            message: None,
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
        }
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

    /// Whether anything beyond the at-rest clock is showing. `main.rs` uses
    /// this to pick the §2 scrim (`LockRest` vs `LockAwake`) and to decide
    /// whether to draw this module's view at all.
    pub fn is_awake(&self) -> bool {
        self.state != State::Idle
    }

    /// The state machine. Every transition in Architecture's diagram lives
    /// in this one function, and nothing outside it changes `self.state`
    /// (the test module aside, which sets it directly to build fixtures).
    ///
    /// `now` is injected rather than read — see this module's doc comment.
    pub fn update(&mut self, message: Message, now: Instant) -> Effect {
        // H-2 (docs/REVIEW-v0.1.md): every `Message::Step` is a reply to
        // some earlier round trip, so it settles one unit of `in_flight`
        // before anything below decides what it means. This has to happen
        // *before* the `Cancelling` arm runs, not after — that arm's whole
        // job is checking whether this was the *last* outstanding reply.
        if matches!(message, Message::Step(_)) {
            self.in_flight = self.in_flight.saturating_sub(1);
        }

        let effect = match (self.state, message) {
            // ---- The power cluster (Stage 6) --------------------------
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
            // §7 is "click or **any** key reveals", and `event_to_message`
            // routes Tab, Enter and the arrows to their own messages before
            // the machine ever sees them — so all three have to wake the
            // surface too, or the greeter would sit at the clock under a
            // user pressing Tab. (Found live in this stage's nested-niri
            // run, where Tab was the first key tried.) Escape is the
            // deliberate exception: at rest there is nothing to dismiss,
            // and it must **not** exit — PLAN.md's diagram has no such edge
            // and a greeter that quits on Escape hands control back to
            // greetd for no reason.
            (State::Idle, Message::Woke)
            | (State::Idle, Message::FocusMoved(_))
            | (State::Idle, Message::Submitted) => self.wake(now),
            (State::Idle, Message::Step(step)) => self.ignore_step(&step),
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
                self.message = None;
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
            (State::Selecting, Message::Step(step)) => self.ignore_step(&step),
            (State::Selecting, _) => Effect::None,

            // ---- Creating --------------------------------------------
            (State::Creating, Message::Step(step)) => self.step_while_configuring(step, now),
            (State::Creating, Message::Dismissed) => self.cancel(now),
            (State::Creating, Message::Tick) => self.check_idle_or_cancel(now),
            (State::Creating, Message::Woke) => self.mark_active(now),
            (State::Creating, _) => Effect::None,

            // ---- Prompting -------------------------------------------
            (State::Prompting, Message::Changed(password)) => {
                // Assigning drops the previous buffer, which zeroizes it.
                self.password = password;
                self.message = None;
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
            // Nothing is in flight in this state, so a `Step` here is a
            // late reply to something already abandoned.
            (State::Prompting, Message::Step(step)) => self.ignore_step(&step),
            (State::Prompting, _) => Effect::None,

            // ---- Authenticating --------------------------------------
            (State::Authenticating, Message::Step(step)) => self.step_while_answering(step, now),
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
            (State::Delaying, Message::Step(step)) => self.ignore_step(&step),
            (State::Delaying, _) => Effect::None,

            // ---- Cancelling ------------------------------------------
            //
            // Architecture: "in `Cancelling` any `Step` is dropped and the
            // machine goes `Idle`" — refined by H-2 (docs/REVIEW-v0.1.md):
            // a cancel does not stop the request it cancels, it starts a
            // *second* one, so up to two replies can still be outstanding
            // here. The first reply to arrive may be the *abandoned*
            // request's rather than the cancel's own — the backend
            // serialises them but has no message ids to tell them apart —
            // so the machine must not fold to `Idle` until `in_flight`
            // (already decremented above, for this very message) says
            // nothing is left to hear back from.
            (State::Cancelling, Message::Step(_)) => {
                if self.in_flight == 0 {
                    self.return_to_idle();
                }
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
            (State::Starting, Message::Step(Step::Success)) => {
                self.state = State::Exiting;
                Effect::Exit
            }
            (State::Starting, Message::Step(step)) => self.start_failed(step, now),
            // M-4: the watchdog. If `start_session`'s reply never shows up
            // at all, `Starting` must not sit on "Starting niri…" forever.
            (State::Starting, Message::Tick) => self.check_starting_timeout(now),
            // No cancel after `start_session`: greetd's protocol allows
            // `cancel_session` only while the session is still under
            // configuration.
            (State::Starting, _) => Effect::None,

            // ---- Exiting ---------------------------------------------
            //
            // Terminal. The process is already on its way out; nothing that
            // arrives in the meantime may change anything.
            (State::Exiting, _) => Effect::None,
        };

        // The other half of H-2's counter: every effect that starts a
        // round trip owes exactly one `Message::Step` back (`main.rs`'s
        // `converse` guarantees this even with no backend connected — its
        // no-backend arm still delivers one `Step::Unavailable`), so this
        // is the complete set of variants that increment.
        if matches!(
            effect,
            Effect::CreateSession(_) | Effect::Respond(_) | Effect::Cancel | Effect::Start { .. }
        ) {
            self.in_flight += 1;
        }

        effect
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
        self.message = None;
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
                self.message = None;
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
        self.message = None;
        self.state = State::Creating;
        self.username = Some(username.clone());
        Effect::CreateSession(username)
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
        self.message = None;
        self.rejected_until = None;
        Effect::Respond(Some(password))
    }

    /// A reply that arrived while the session was still being configured.
    fn step_while_configuring(&mut self, step: Step, now: Instant) -> Effect {
        match step {
            Step::Prompt { secret, text } => self.ask(secret, text, now),
            // greetd sends an info message before the first prompt in the
            // fingerprint case; it asked nothing, so ack it and keep
            // waiting.
            Step::Info(copy) | Step::Error(copy) => {
                self.message = Some(copy);
                Effect::Respond(None)
            }
            Step::Success => self.hand_off(now),
            // No password was ever submitted here, so this is not a wrong
            // guess to slow down — it is an account greetd will not
            // configure (an unknown user, a locked one). Back to the tiles
            // with the reason.
            Step::Failed(copy) | Step::Unavailable(copy) => self.abandon(copy, now),
        }
    }

    /// A reply that arrived while a response was in flight.
    fn step_while_answering(&mut self, step: Step, now: Instant) -> Effect {
        match step {
            Step::Prompt { secret, text } => self.ask(secret, text, now),
            // Shown and acked, and the field stays disabled until the next
            // prompt — see refinement 1 in this module's doc comment.
            Step::Info(copy) | Step::Error(copy) => {
                self.message = Some(copy);
                Effect::Respond(None)
            }
            Step::Success => self.hand_off(now),
            // greetd has destroyed the session; only a fresh
            // `create_session` can continue. The payload is PAM's own
            // wording ("pam_authenticate: Authentication failure") and is
            // deliberately **not** shown: §7's copy for this is the
            // countdown below.
            Step::Failed(_) => self.fail(now),
            Step::Unavailable(copy) => self.abandon(copy, now),
        }
    }

    /// greetd asked a question: show it and let the field take the answer.
    fn ask(&mut self, secret: bool, text: String, now: Instant) -> Effect {
        self.clear_secret();
        self.prompt = Some(Prompt { secret, text });
        self.state = State::Prompting;
        self.focus = FocusTarget::Field;
        self.last_activity = now;
        Effect::Focus(password_input_id())
    }

    /// The session is configured: record the start and hand off to greetd.
    ///
    /// **Deliberately does not touch [`Self::message`].** Unlike every
    /// other transition in this module, the `Starting` surface is not the
    /// message line at all — it is [`Self::starting_view`]'s dedicated
    /// `screen_title` text (style guide §7). Leaving `message` as it was
    /// (cleared, in every real path here — `submit`/`step_while_answering`
    /// already cleared it before `Step::Success` could arrive) keeps the
    /// two rendering paths from ever fighting over the same line.
    fn hand_off(&mut self, now: Instant) -> Effect {
        // An out-of-range `selected_session` (an empty list, or a stale
        // index) reads the same as "nothing configured" — `NO_SESSION_
        // COMMAND` covers both without a second message.
        //
        // **Stage 10, M-3** (docs/REVIEW-v0.1.md): both returns below used
        // to call `self.abandon(..)`, which never sends `cancel_session`.
        // That is wrong *here* specifically — `hand_off` runs only after
        // greetd has already answered `success`, so the session is
        // configured and authenticated, and walking away without
        // cancelling it leaves that session alive while every later
        // `create_session` this greeter tries is refused. `cancel_with`
        // sends the cancel `abandon` skipped.
        let Some(session) = self.sessions.sessions.get(self.selected_session) else {
            return self.cancel_with(now, NO_SESSION_COMMAND.to_string());
        };
        if session.exec.is_empty() {
            return self.cancel_with(now, NO_SESSION_COMMAND.to_string());
        }
        let cmd = session.exec.clone();
        let env = vec![
            "XDG_SESSION_TYPE=wayland".to_string(),
            format!("XDG_CURRENT_DESKTOP={}", session.xdg_current_desktop()),
        ];
        let session_name = session.name.clone();

        self.clear_secret();
        self.prompt = None;
        self.state = State::Starting;
        self.last_activity = now;

        Effect::Start {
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
        self.abandon(copy, now)
    }

    /// A wrong answer: wait out an escalating delay, then re-create.
    fn fail(&mut self, now: Instant) -> Effect {
        self.failures = self.failures.saturating_add(1);
        let delay = failure_delay(self.base_failure_delay, self.failures);

        self.clear_secret();
        // The prompt deliberately **stays**: PLAN.md's failure-delay copy is
        // "field disabled, 'Incorrect password. Try again in N s.'", and a
        // field that vanished for the delay and came back would make the
        // whole stack jump. `answer_field` renders it disabled because only
        // `Prompting` accepts input.
        self.delay_until = Some(now + delay);
        self.rejected_until = Some(now + REJECTED_FOR);
        self.message = Some(countdown_copy(delay));
        self.state = State::Delaying;
        Effect::None
    }

    /// One second of the failure delay. Also the edge that re-creates the
    /// session once it runs out (greetd destroyed the old one on
    /// `auth_error`).
    fn count_down(&mut self, now: Instant) -> Effect {
        self.expire_rejection(now);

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

        if remaining.is_zero() {
            self.delay_until = None;
            self.message = None;
            return match self.username.clone() {
                Some(username) => self.start_conversation(username),
                // No account to retry — nothing sane to do but go back to
                // the tiles.
                None => self.abandon(String::new(), now),
            };
        }

        // Redraw the countdown. `remaining` is rounded up so the copy never
        // says "0 s".
        self.message = Some(countdown_copy(remaining));
        Effect::None
    }

    /// Escape, or the idle timeout, while a session is under
    /// configuration. `now` becomes [`Self::last_activity`] — **Stage 10,
    /// M-4** (docs/REVIEW-v0.1.md) reads it back as the moment `Cancelling`
    /// started, for [`Self::check_cancelling_timeout`]'s watchdog.
    fn cancel(&mut self, now: Instant) -> Effect {
        self.clear_secret();
        self.prompt = None;
        self.message = None;
        self.rejected_until = None;
        self.delay_until = None;
        self.state = State::Cancelling;
        self.last_activity = now;
        Effect::Cancel
    }

    /// Same as [`Self::cancel`], but leaves a message for the `Cancelling`
    /// frame that follows. **Stage 10, M-3** (docs/REVIEW-v0.1.md):
    /// [`Self::cancel`] clears `self.message` as part of its own reset, so
    /// the copy has to be set *after* it runs, not before — hence this
    /// helper rather than two call-site lines that would be easy to get
    /// backwards. [`Self::return_to_idle`] clears `message` again once the
    /// cancel's reply lands, so the copy is visible for one frame only;
    /// that is accepted (see the finding) rather than threading the
    /// message through `Cancelling`/`Idle` for a misconfiguration this
    /// rare.
    fn cancel_with(&mut self, now: Instant, copy: String) -> Effect {
        let effect = self.cancel(now);
        if !copy.is_empty() {
            self.message = Some(copy);
        }
        effect
    }

    /// **Stage 10, M-4.** `Cancelling`'s watchdog: if `cancel_session`'s
    /// reply never arrives at all — the socket wedges, greetd is
    /// SIGSTOPped — the surface must not sit here forever. Safe to fire
    /// unconditionally once the timeout is up: the password is already
    /// zeroized (`cancel`'s own job), and H-2's `in_flight` counter makes a
    /// reply that shows up after all safe to drop wherever it lands next.
    fn check_cancelling_timeout(&mut self, now: Instant) -> Effect {
        if now.duration_since(self.last_activity) >= CANCELLING_TIMEOUT {
            self.return_to_idle();
        }
        Effect::None
    }

    /// **Stage 10, M-4.** `Starting`'s watchdog: if `start_session`'s reply
    /// never arrives, "Starting niri…" must not sit on screen forever with
    /// no key that does anything. Returns to `Selecting`, never `Idle` and
    /// never with a `cancel_session` — greetd's protocol forbids a cancel
    /// once `start_session` has been sent (see [`Self::update`]'s
    /// `Starting` arm). **Never an exit path**: `main.rs`'s `HANDED_OFF`
    /// flag (H-1) must stay false on this route, and nothing here touches
    /// it.
    fn check_starting_timeout(&mut self, now: Instant) -> Effect {
        if now.duration_since(self.last_activity) >= STARTING_TIMEOUT {
            self.abandon(STARTING_TIMEOUT_COPY.to_string(), now)
        } else {
            Effect::None
        }
    }

    /// Back to the tiles with a message: greetd said no, or said nothing
    /// usable, and the conversation has to start over.
    fn abandon(&mut self, copy: String, now: Instant) -> Effect {
        self.clear_secret();
        self.prompt = None;
        self.username = None;
        self.delay_until = None;
        self.message = if copy.is_empty() { None } else { Some(copy) };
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

    // ---- The power cluster (Stage 6) --------------------------------------

    /// A power button took the mouse's hover. **Stage 10, M-2**
    /// (docs/REVIEW-v0.1.md): unlike [`Self::choose`]'s `TileFocused`
    /// counterpart, this moves only [`Self::hovered`] — never [`Self::focus`],
    /// the keyboard ring [`Self::activate_focus`] reads. The power cluster
    /// sits outside the centred stack the ring otherwise lives in, so the
    /// pointer crosses it incidentally; moving the ring there left a
    /// stray hover one Enter away from arming a shutdown the user never
    /// meant to reach. Reachable from every state but `Exiting` (see
    /// [`Self::update`]'s guarded arm).
    fn focus_power(&mut self, action: PowerAction, now: Instant) -> Effect {
        self.last_activity = now;
        self.hovered = Some(action);
        Effect::None
    }

    /// The mouse left a power button. **Stage 10, M-2.** The other half of
    /// [`Self::focus_power`] — without it, [`Self::hovered`] would stick to
    /// whichever button was last entered even after the pointer moved
    /// away.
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
            // M-1 (docs/REVIEW-v0.1.md): `confirm.is_ripe(now)` is the
            // fix. Without it, iced's own double-delivery of one Enter
            // keypress — see `event_to_message`'s doc comment — lets the
            // *second* copy of a single press both arm and confirm, inside
            // one `update` batch the user never sees a frame of. A
            // same-action activation that arrives too soon falls through
            // to the `_` arm below and simply re-arms, which is exactly
            // what a genuine rapid double-click should also do.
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
        self.message = None;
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
        self.expire_rejection(now);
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

    /// A `Step` that arrived in a state with nothing in flight. Logged by
    /// **variant name only** — greetd's own wording may name an account or
    /// a PAM module, and this is a line nobody is reading in context.
    fn ignore_step(&mut self, step: &Step) -> Effect {
        eprintln!(
            "saola-greeter: ignoring a late {} reply while {:?}",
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

    /// What is on screen, for `modules::focus`. Built fresh on every
    /// traversal so it can never disagree with `view`.
    fn layout(&self) -> focus::Layout {
        focus::Layout {
            tiles: self.tile_count(),
            not_listed: self.state == State::Selecting,
            field: self.username_field_open || self.prompt.is_some(),
            sessions: self.session_pill_count(),
            // Always present, matching `Self::power_view` being drawn
            // regardless of `state` — this module's doc comment, "The
            // power cluster ignores this machine's own state". Tab/arrow
            // *reach* is still `Selecting`-only in this stage (only
            // `Self::move_focus` consults this layout at all); a mouse
            // click reaches every button unconditionally via
            // `Self::activate_power`.
            power: power::ALL.to_vec(),
        }
    }

    /// How many tiles are drawn. `show_user_list #false` hides them all;
    /// the "Not listed?" entry is always offered regardless (Architecture's
    /// Users row).
    fn tile_count(&self) -> usize {
        if self.show_user_list {
            self.users.users.len()
        } else {
            0
        }
    }

    /// How many session pills are drawn. Gated three ways: only while
    /// `Selecting` (session choice belongs with the rest of the pre-login
    /// picks — tiles and the username field — not mid-conversation), only
    /// when `show_sessions` is configured, and only when there is more
    /// than one session to choose between (style guide §7: "Session pills
    /// only when configured, and only when more than one session is
    /// installed" — a lone session has nothing to select). **Stage 7.**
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
    fn chosen_user(&self) -> Option<&User> {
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
                // **Stage 10, M-4** (docs/REVIEW-v0.1.md): before this,
                // neither state armed any timer at all, so a greetd that
                // never answered `cancel_session`/`start_session` left the
                // surface stuck forever with no key that did anything. The
                // `Message::Tick` arms these two states route to —
                // `check_cancelling_timeout`/`check_starting_timeout` —
                // are their watchdogs.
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
    /// [`Self::is_awake`] — at rest §7 shows the clock and date and nothing
    /// else.
    pub fn view(&self, t: &Theme) -> Element<'_, Message> {
        let mut stack = column![]
            .align_x(Center)
            .spacing(t.sizes.lock_stack_gap)
            .width(Length::Shrink);

        if self.session_failed {
            stack = stack.push(
                text(SESSION_FAILED_COPY)
                    .font(ui_font_regular(t))
                    .size(t.typography.size.secondary)
                    .color(t.palette.accent_light.into_iced()),
            );
        }

        match self.state {
            // `main.rs` does not call this at rest; an empty column is the
            // total-function answer rather than an `unreachable!`.
            State::Idle => {}
            State::Selecting => {
                if self.tile_count() > 0 {
                    stack = stack.push(self.tiles(t));
                }
                if self.username_field_open {
                    stack = stack.push(self.username_field(t));
                }
                // Style guide §7: "a session list as ivory pills below the
                // field" — drawn last in this column regardless of whether
                // the field itself is open, so the row's position does not
                // jump depending on tile vs. "Not listed?" state.
                if self.session_pill_count() > 0 {
                    stack = stack.push(self.sessions_view(t));
                }
            }
            // **Stage 7.** Neither state renders the greetd conversation —
            // `Starting`'s own screen title is the whole point, and
            // `Exiting` is the same frame held one instant longer while the
            // process is on its way out (see `Self::starting_view`'s doc
            // comment).
            State::Starting | State::Exiting => {
                stack = stack.push(self.starting_view(t));
            }
            _ => {
                stack = stack.push(self.account(t));
                if let Some(prompt) = &self.prompt {
                    stack = stack.push(
                        text(prompt.text.as_str())
                            .font(ui_font_regular(t))
                            .size(t.typography.size.body)
                            .color(t.on_ink.secondary.into_iced()),
                    );
                    stack = stack.push(self.answer_field(t, prompt));
                }
            }
        }

        if let Some(message) = &self.message {
            // §1: accent-light is accent-coloured text on ink — hints and
            // error copy both. Severity is carried by the wording; this
            // design system has no danger colour.
            stack = stack.push(
                text(message.as_str())
                    .font(ui_font_regular(t))
                    .size(t.typography.size.body)
                    .color(t.palette.accent_light.into_iced()),
            );
        }

        stack.into()
    }

    /// The top-right power cluster: three bare-icon buttons (shutdown,
    /// reboot, suspend) plus their shared caption. **Rendered
    /// unconditionally by `main.rs`**, regardless of [`Self::is_awake`] —
    /// see this module's doc comment, "The power cluster ignores this
    /// machine's own state". Each button's "one shared label" (style
    /// guide §7) shows either its plain name (hovered/focused) or
    /// [`PowerAction::confirm_copy`] (armed); a D-Bus failure from the
    /// last attempt renders below the row instead.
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
            let emphasized =
                armed || self.hovered == Some(action) || self.focus == FocusTarget::Power(action);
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
                Some(Message::PowerChosen(action)),
            );
            cluster = cluster.push(
                mouse_area(item)
                    .on_enter(Message::PowerFocused(action))
                    .on_exit(Message::PowerBlurred),
            );
        }

        let mut stack = column![cluster].align_x(Center).spacing(t.sizes.gap_tight);
        if let Some(error) = &self.power_error {
            stack = stack.push(
                text(error.as_str())
                    .font(ui_font_regular(t))
                    .size(t.typography.size.secondary)
                    .color(t.palette.accent_light.into_iced()),
            );
        }
        stack.into()
    }

    /// The §7 tile strip: every listed account, then "Not listed?".
    fn tiles(&self, t: &Theme) -> Element<'_, Message> {
        let mut strip = row![].spacing(t.sizes.lock_stack_gap).align_y(Center);

        for (index, user) in self.users.users.iter().enumerate() {
            let focused = self.focus == FocusTarget::Tile(index);
            let content = column![
                avatar::view(t, &user.avatar, t.sizes.avatar_lock),
                text(user.display_name.clone())
                    .font(ui_font(t))
                    .size(t.typography.size.launcher_input),
            ]
            .align_x(Center)
            .spacing(t.sizes.pill_gap);

            let tile = button(content)
                .padding(t.sizes.popover_padding)
                // §4's "hit target, minimum: 44px (touch and
                // lock/greeter)". The avatar alone is already taller; the
                // floor is stated so a future icon-only tile cannot fall
                // below it.
                .height(Length::Shrink)
                .style(style::button::selection_tile(
                    t,
                    Surface::Ink,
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
        // TODO(saola-theme): PLAN.md's Stage 6 wants a `UserRound` person
        // glyph here in place of an avatar, so this tile lines up with the
        // user tiles. saola-theme commit 90e6b7b (after v0.14.0, pending the
        // next release-plz tag) adds exactly that:
        // `avatar::placeholder(t, t.sizes.avatar_lock)` renders the glyph in
        // the same disc `avatar::view` uses for initials, sized by the new
        // `sizes.avatar_glyph` token. When the pin moves to that tag, put it
        // above the "Not listed?" text in a `column!` mirroring the user
        // tiles above, and delete this note.
        strip = strip.push(
            button(
                text("Not listed?")
                    .font(ui_font(t))
                    .size(t.typography.size.launcher_input),
            )
            .padding(t.sizes.popover_padding)
            .height(t.sizes.hit_target_touch.max(t.sizes.hit_target_bar))
            .style(style::button::selection_tile(
                t,
                Surface::Ink,
                not_listed_focused,
                not_listed_focused,
            ))
            .on_press(Message::TileChosen(Choice::NotListed)),
        );

        strip.into()
    }

    /// **Stage 7.** The session-pill row: style guide §7's "ivory pills
    /// below the field", one per [`Self::sessions`] entry, terracotta when
    /// selected. Only ever reached through [`Self::view`]'s `Selecting`
    /// arm, guarded by [`Self::session_pill_count`] — see that method's
    /// doc comment for the three-way gate.
    ///
    /// `style::button::list_row` rather than `selection_tile`: the tiles
    /// above are square grid tiles at `radii.tile`, but a session pill is a
    /// plain text pill at `radii.pill` — the same distinction the style
    /// guide itself draws between a "grid-view tile" and a "list row".
    fn sessions_view(&self, t: &Theme) -> Element<'_, Message> {
        let mut strip = row![].spacing(t.sizes.pill_gap).align_y(Center);

        for (index, session) in self.sessions.sessions.iter().enumerate() {
            let selected = self.selected_session == index;
            let focused = self.focus == FocusTarget::Session(index);

            let pill = button(
                text(session.name.clone())
                    .font(ui_font(t))
                    .size(t.typography.size.body),
            )
            .padding(t.sizes.popover_padding)
            .height(Length::Fixed(t.sizes.list_row))
            .style(style::button::list_row(t, Surface::Ink, selected, focused))
            .on_press(Message::SessionChosen(index));

            strip = strip.push(pill);
        }

        strip.into()
    }

    /// The account the conversation belongs to: its avatar and display
    /// name when it is a listed one, otherwise just the typed username.
    fn account(&self, t: &Theme) -> Element<'_, Message> {
        let name = self
            .chosen_user()
            .map(|user| user.display_name.clone())
            .or_else(|| self.username.clone())
            .unwrap_or_default();

        let mut stack = column![].align_x(Center).spacing(t.sizes.pill_gap);
        if let Some(user) = self.chosen_user() {
            stack = stack.push(avatar::view(t, &user.avatar, t.sizes.avatar_lock));
        }
        stack = stack.push(
            text(name)
                .font(ui_font(t))
                .size(t.typography.size.launcher_input)
                .color(t.on_ink.primary.into_iced()),
        );
        stack.into()
    }

    /// **Stage 7.** The `Starting`/`Exiting` surface: style guide §7's
    /// screen title — `screen_title` (44 px), the display (serif) face,
    /// centred over the `LockAwake` scrim `main.rs` already draws for every
    /// awake state. Unlike [`Self::account`]'s `launcher_input`-sized text,
    /// this is the same visual weight as [`crate::modules::clock::Clock`]'s
    /// at-rest clock line — the greeter's one other full-size title —
    /// because a handoff in progress deserves the same prominence as the
    /// clock it is about to replace.
    fn starting_view(&self, t: &Theme) -> Element<'_, Message> {
        text(STARTING_COPY)
            .font(display_font(t))
            .size(t.typography.size.screen_title)
            .color(t.on_ink.primary.into_iced())
            .into()
    }

    /// The "Not listed?" username field. Never masked — a username is not a
    /// secret, and typing one blind is a needless way to fail a login.
    fn username_field(&self, t: &Theme) -> Element<'_, Message> {
        let field = text_input("Username", &self.username_input)
            .id(username_input_id())
            .font(ui_font_regular(t))
            .size(t.typography.size.launcher_input)
            .padding(field_padding(t))
            .width(Length::Fixed(t.sizes.popover_width))
            .style(style::text_input::prompt(t, Surface::Ink))
            .on_input(Message::UsernameChanged)
            .on_submit(Message::Submitted);
        field.into()
    }

    /// greetd's answer field. Disabled while a response is in flight, and
    /// wearing the rejected ring for [`REJECTED_FOR`] after a failure.
    fn answer_field(&self, t: &Theme, prompt: &Prompt) -> Element<'_, Message> {
        // Only `Prompting` accepts input: in `Authenticating` a response is
        // already in flight, and in `Delaying` the attempt is being waited
        // out. `on_input`/`on_submit` being `None` is what iced reads as
        // "disabled".
        let accepting = self.state == State::Prompting;

        // The two prompt styles are distinct opaque closure types, so the
        // choice has to be boxed rather than branched around the builder.
        let rejected = self.rejected_until.is_some();
        let styling: FieldStyle = if rejected {
            Box::new(style::text_input::prompt_rejected(t, Surface::Ink))
        } else {
            Box::new(style::text_input::prompt(t, Surface::Ink))
        };

        text_input("", self.password.displayable())
            .id(password_input_id())
            .secure(prompt.secret)
            .font(ui_font_regular(t))
            .size(t.typography.size.launcher_input)
            .padding(field_padding(t))
            .width(Length::Fixed(t.sizes.popover_width))
            .style(move |theme, status| styling(theme, status))
            .on_input_maybe(accepting.then_some(|value: String| {
                // The `String` iced hands over is moved straight into a
                // zeroizing buffer and never copied again on this side.
                Message::Changed(Password::new(value))
            }))
            .on_submit_maybe(accepting.then_some(Message::Submitted))
            .into()
    }
}

// ---------------------------------------------------------------------------
// Free functions
// ---------------------------------------------------------------------------

/// One of `saola_theme`'s two prompt-field styles, chosen at render time.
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

/// Vertical padding that makes a `launcher_input`-sized field exactly
/// `field_lock` (62 px) tall, with `popover_padding` either side. Every
/// number comes from a token; the arithmetic is the derivation, spelled out
/// here rather than as a constant.
fn field_padding(t: &Theme) -> iced::Padding {
    let content = t.typography.size.launcher_input * DEFAULT_LINE_HEIGHT;
    let vertical = ((t.sizes.field_lock - content) / 2.0).max(0.0);
    iced::Padding {
        top: vertical,
        right: t.sizes.popover_padding,
        bottom: vertical,
        left: t.sizes.popover_padding,
    }
}

/// `failure_delay × min(failures, 5)` — Architecture's escalating,
/// greeter-side delay.
fn failure_delay(base: Duration, failures: u32) -> Duration {
    base * failures.min(MAX_FAILURE_MULTIPLIER)
}

/// §7's wrong-password copy. Rounded **up** so the last second still reads
/// "1 s" rather than "0 s".
fn countdown_copy(remaining: Duration) -> String {
    let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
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
/// Note on Escape and Enter: iced's `text_input` *captures* both, so
/// `main.rs`'s listener deliberately ignores the event status — a
/// status-filtered listener would never see the Escape that dismisses the
/// prompt. Enter therefore arrives twice while the field is focused (once
/// here, once from the field's own `on_submit`); the second one lands in
/// `Authenticating`, where every message is a no-op, which is exactly what
/// [`tests::submitting_while_authenticating_is_a_no_op`] pins.
pub fn event_to_message(event: &iced::Event) -> Option<Message> {
    use iced::keyboard::{key::Named, Event as Keyboard, Key};
    use iced::mouse::Event as Mouse;
    use iced::touch::Event as Touch;

    match event {
        iced::Event::Keyboard(Keyboard::KeyPressed { key, modifiers, .. }) => match key {
            Key::Named(Named::Escape) => Some(Message::Dismissed),
            Key::Named(Named::Enter) => Some(Message::Submitted),
            Key::Named(Named::Tab) => Some(Message::FocusMoved(if modifiers.shift() {
                focus::Move::Previous
            } else {
                focus::Move::Next
            })),
            Key::Named(Named::ArrowLeft) => Some(Message::FocusMoved(focus::Move::Left)),
            Key::Named(Named::ArrowRight) => Some(Message::FocusMoved(focus::Move::Right)),
            Key::Named(Named::ArrowUp) => Some(Message::FocusMoved(focus::Move::Up)),
            Key::Named(Named::ArrowDown) => Some(Message::FocusMoved(focus::Move::Down)),
            // Any other key at all — §7's "click or any key reveals". The
            // key itself is dropped here and never reaches the machine.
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
    // (`CLAUDE.md`), and Stage 5's verify command enforces that with
    // `-D clippy::unwrap_used -D clippy::expect_used` over `--all-targets`.
    // A test is not a runtime path: a failed `expect` here is how a test
    // reports a broken fixture, and rewriting each one as a match would
    // make the failures harder to read, not the greeter safer.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::backend::{Backend, Call, FakeBackend};
    use crate::modules::session::{self, Session};
    use crate::modules::users::{Roster, User};
    use saola_theme::avatar::Avatar;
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
                    Effect::CreateSession(username) => self.backend.create_session(username).await,
                    Effect::Respond(response) => self.backend.respond(response).await,
                    Effect::Cancel => self.backend.cancel_session().await,
                    Effect::Start { cmd, env, .. } => self.backend.start_session(cmd, env).await,
                };
                effect = self.reveal.update(Message::Step(step), self.now);
            }
            panic!("the effect chain did not settle");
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
        assert!(matches!(effect, Effect::Respond(Some(_))));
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
            .message
            .as_deref()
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
                // greetd destroyed the session on auth_error, so the retry
                // is a fresh `create_session`, never another `respond`.
                Call::CreateSession("jordan".to_string()),
            ]
        );
    }

    /// The field stays on screen for the delay, disabled — PLAN.md's
    /// wording, and no layout jump.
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

    #[tokio::test]
    async fn a_second_failure_waits_longer_than_the_first() {
        let mut harness = Harness::new(
            vec![
                Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                },
                Step::Failed("no".to_string()),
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

        assert_eq!(harness.reveal.message.as_deref(), Some("Account expired"));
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
            harness.reveal.message.as_deref(),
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
            harness.reveal.message.as_deref(),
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
        assert!(matches!(effect, Effect::Respond(Some(_))));
        assert_eq!(harness.reveal.state, State::Authenticating);

        let effect = harness.reveal.update(Message::Dismissed, harness.now);
        assert!(matches!(effect, Effect::Cancel));
        assert_eq!(harness.reveal.state, State::Cancelling);

        // The in-flight response now lands. It must be dropped — but this
        // is only *one* of the two round trips still outstanding (the
        // `respond` from `submit` and the `cancel_session` `Dismissed` just
        // sent), so `Cancelling` must not fold to `Idle` yet — see H-2
        // (docs/REVIEW-v0.1.md). Before the `in_flight` fix, this single
        // reply ended the cancel outright, leaving the *second* reply
        // (the cancel's own) to land wherever the machine went next.
        let effect = harness
            .reveal
            .update(Message::Step(Step::Success), harness.now);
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
            .update(Message::Step(Step::Success), harness.now);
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
        assert!(matches!(effect, Effect::Respond(Some(_))));

        // R2: Escape cancels while R1 is still outstanding.
        let effect = harness.reveal.update(Message::Dismissed, harness.now);
        assert!(matches!(effect, Effect::Cancel));
        assert_eq!(harness.reveal.state, State::Cancelling);

        // R1's reply lands. R2 is still outstanding, so the machine must
        // stay in `Cancelling` — never `Idle`, which is what would let the
        // next tile click start a fresh `Creating` for R2's reply to land
        // in.
        let effect = harness
            .reveal
            .update(Message::Step(Step::Success), harness.now);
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
            .update(Message::Step(Step::Success), harness.now);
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
            .update(Message::Step(Step::Success), harness.now);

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

    // ---- The power cluster (Stage 6) --------------------------------------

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
        // actual repeat click, not iced's own double-delivery of one Enter.
        harness.advance(power::MIN_CONFIRM_GAP);
        let effect = harness
            .reveal
            .update(Message::PowerChosen(PowerAction::Reboot), harness.now);

        assert!(matches!(effect, Effect::Power(PowerAction::Reboot)));
        assert!(harness.reveal.power_confirm.is_none(), "should disarm");
    }

    #[tokio::test]
    async fn m1_one_enters_double_delivery_cannot_both_arm_and_confirm_a_power_action() {
        // docs/REVIEW-v0.1.md M-1, traced exactly: iced delivers one Enter
        // keypress as two `Message::Submitted`s at the same `Instant` while
        // a text field still holds iced's own focus (see
        // `event_to_message`'s doc comment). With the ring on
        // `FocusTarget::Power`, both land in `activate_power` — before this
        // fix, the first armed and the second, arriving microseconds
        // later, read as "already ripe" and executed immediately, with no
        // confirmation the user ever saw.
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

    /// The whole point of Stage 6's design ("The power cluster ignores
    /// this machine's own state"): a click reaches [`Effect::Power`] from
    /// states that have nothing to do with the login flow at all —
    /// `Idle` included, and mid-conversation states like `Prompting` and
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

    // ---- Sessions and the Starting handoff (Stage 7) ----------------------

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
    fn the_starting_copy_matches_the_style_guide() {
        // Style guide §7's literal wording for the greeter row's screen
        // title. Pinned as its own assertion so a future edit to the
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
        let Effect::Respond(response) = effect else {
            panic!("expected Respond, got {effect:?}");
        };
        let step = harness.backend.respond(response).await;

        let start_effect = harness.reveal.update(Message::Step(step), harness.now);

        assert_eq!(harness.reveal.state, State::Starting);
        assert_eq!(harness.reveal.message, None);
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
            for (name, message) in every_message() {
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
            for (_, message) in every_message() {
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

    fn every_message() -> Vec<(&'static str, Message)> {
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
            ("Step(Success)", Message::Step(Step::Success)),
            (
                "Step(Prompt)",
                Message::Step(Step::Prompt {
                    secret: true,
                    text: "Password:".to_string(),
                }),
            ),
            ("Step(Info)", Message::Step(Step::Info("i".to_string()))),
            ("Step(Error)", Message::Step(Step::Error("e".to_string()))),
            ("Step(Failed)", Message::Step(Step::Failed("f".to_string()))),
            (
                "Step(Unavailable)",
                Message::Step(Step::Unavailable("u".to_string())),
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
                    .update(Message::Step(Step::Failed("no".to_string())), harness.now);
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
                    .update(Message::Step(Step::Success), harness.now);
            }
            State::Exiting => {
                harness.choose_first_user().await;
                harness
                    .send(Message::Changed(Password::new(PASSWORD.to_string())))
                    .await;
                let _ = harness.reveal.update(Message::Submitted, harness.now);
                let _ = harness
                    .reveal
                    .update(Message::Step(Step::Success), harness.now);
                let _ = harness
                    .reveal
                    .update(Message::Step(Step::Success), harness.now);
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

        // Stage 6: the power cluster is now part of the same ring — see
        // `Reveal::layout`'s doc comment — so Tab continues into it before
        // wrapping back to the first tile, rather than wrapping straight
        // from "Not listed?".
        for action in power::ALL {
            harness.send(Message::FocusMoved(focus::Move::Next)).await;
            assert_eq!(harness.reveal.focus, focus::FocusTarget::Power(action));
        }
        harness.send(Message::FocusMoved(focus::Move::Next)).await;
        assert_eq!(harness.reveal.focus, focus::FocusTarget::Tile(0));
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
        assert!(harness.reveal.message.is_some());
        // greetd's protocol forbids `cancel_session` once `start_session`
        // has been sent — the watchdog must not have tried it.
        assert!(
            !harness
                .calls()
                .iter()
                .any(|call| matches!(call, Call::CancelSession)),
            "a stuck Starting must never send cancel_session"
        );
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

    /// `Woke` must never carry the key that produced it — PLAN.md's
    /// security invariants, and the reason the reveal never seeds the
    /// password from the waking keystroke.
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
            Effect::Respond(Some(Password::new(PASSWORD.to_string())))
        );
        assert!(!rendered.contains(PASSWORD), "{rendered}");
        assert!(rendered.contains("redacted"));
        assert_eq!(format!("{:?}", Effect::Respond(None)), "Respond(None)");
    }
}
