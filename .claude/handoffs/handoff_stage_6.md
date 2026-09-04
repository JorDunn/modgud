# Stage 6 handoff — power controls, polkit, caps-lock and layout indicators

For the **Stage 7** subagent (sessions, "Starting niri…" handoff,
session-failed return).

## Verify command result

```
cargo build && cargo clippy --all-targets -- -D warnings && cargo test
```

Exit 0. Also re-ran the Stage 5 stricter form —
`cargo clippy --all-targets -- -D warnings -D clippy::unwrap_used -D
clippy::expect_used` — exit 0. `cargo fmt --check` clean (after one
`cargo fmt` pass; see "Deviations" below). **198 tests** in the
`saola-greeter` test binary (up from Stage 5's 164), 22 in `fake-greetd` —
**220 total**. Commit `2c11656`.

## Files added or changed

| File | What |
|---|---|
| `src/modules/power.rs` | **new** — `PowerAction` (moved from `focus.rs`), `Confirm`/`CONFIRM_WINDOW`, the `Login1Manager` zbus proxy + `execute`, `LocalIcon`/`local_icon`, `cluster_item` (the bare-icon-menu widget) |
| `src/modules/keyboard.rs` | **new** — `Keyboard`, the caps heuristic (`next_caps`), `fetch_layouts` (one-shot `Request::KeyboardLayouts`), `layout_stream` (the niri-ipc event-stream subscription) |
| `src/modules/reveal.rs` | `power_confirm`/`power_error` fields; `Message::{PowerFocused,PowerChosen,PowerConfirmElapsed,PowerCompleted}`; `Effect::Power`; four new global `update` arms (see below); `focus_power`/`activate_power`/`count_down_power_confirm`/`power_completed`; `layout()` now always lists `power::ALL`; `subscription()` batches a confirm-countdown timer; `power_view()` (new, always-rendered); `activate_focus`'s `FocusTarget::Power` arm now calls `activate_power`; `Harness::send`'s effect match gained an `Effect::Power(_) => return` arm; one Stage-5 test (`tab_walks_the_tiles_while_selecting`) updated for the now-always-present power row |
| `src/modules/focus.rs` | `PowerAction` definition **removed**, replaced with `use crate::modules::power::PowerAction;` — nothing else changed |
| `src/modules/mod.rs` | declares `power`, `keyboard` |
| `src/main.rs` | `Greeter.keyboard: Keyboard`; `Message::Keyboard`; `boot()` adds `layouts_task`; `update()` routes `Message::Keyboard`; `apply()` gains the `Effect::Power` arm; `view()` fills the cluster's `Space::new()` with `power_view()` and always appends `keyboard.view()`; `subscription()` adds the layout-event subscription and a **second**, independent `event::listen_with` mapped to `Message::Keyboard` |
| `assets/icons/{power,rotate-cw,moon}.svg` | **new** — local Lucide assets, `stroke-width="2.75"`/`fill="none"`/24×24, each with a `TODO(saola-theme)` header comment |
| `contrib/polkit/50-saola-greeter.rules` | **new** — never installed; see "The polkit rule" below |

## The final enums/APIs, as they exist in code

```rust
// modules/power.rs
pub enum PowerAction { PowerOff, Reboot, Suspend }   // moved from modules::focus
pub const ALL: [PowerAction; 3] = [PowerOff, Reboot, Suspend];
impl PowerAction {
    pub fn label(self) -> &'static str;          // "Shut down" / "Restart" / "Suspend"
    pub fn confirm_copy(self) -> &'static str;    // "Click again to shut down" / ...
    fn verb(self) -> &'static str;                // "shut down" / "restart" / "suspend"
    fn glyph(self) -> LocalIcon;
}
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(3);
pub struct Confirm { pub action: PowerAction, armed_at: Instant }
impl Confirm {
    pub fn arm(action: PowerAction, now: Instant) -> Self;
    pub fn is_expired(&self, now: Instant) -> bool;   // `>=`, boundary counts as expired
}
pub async fn execute(action: PowerAction) -> Result<(), String>;   // real login1 call
pub fn cluster_item<'a, M: Clone + 'a>(t: &Theme, action: PowerAction, caption: &'a str,
    emphasized: bool, on_press: Option<M>) -> Element<'a, M>;

// modules/keyboard.rs
pub struct Keyboard { caps: bool, layouts: Option<niri_ipc::KeyboardLayouts> }
pub enum Message {
    KeyEvent { key: iced::keyboard::Key, modifiers: iced::keyboard::Modifiers },  // Debug redacted
    LayoutsLoaded(Option<KeyboardLayouts>),
    LayoutsChanged(KeyboardLayouts),
    LayoutSwitched(u8),
}
impl Keyboard {
    pub fn update(&mut self, message: Message);
    fn layout_name(&self) -> Option<&str>;   // None unless >1 layout configured
    pub fn view<'a, M: 'a>(&self, t: &Theme) -> Element<'a, M>;  // always renders (Space when empty)
    pub fn subscription(&self) -> Subscription<Message>;
}
pub async fn fetch_layouts() -> Option<KeyboardLayouts>;   // one-shot Request::KeyboardLayouts

// modules/reveal.rs — additions only (Stage 5's shapes otherwise unchanged)
pub enum Message {
    ...,
    PowerFocused(PowerAction), PowerChosen(PowerAction),
    PowerConfirmElapsed, PowerCompleted(Result<(), String>),
}
pub enum Effect { ..., Power(PowerAction), Exit }
pub fn power_view(&self, t: &Theme) -> Element<'_, Message>;   // NEW, always-rendered
```

`Reveal`'s two new private fields: `power_confirm: Option<power::Confirm>`,
`power_error: Option<String>`.

## The `update` match's four new arms — placement matters

They sit **before** the per-state blocks, as guarded wildcards over
`self.state`:

```rust
match (self.state, message) {
    (state, Message::PowerFocused(action)) if state != State::Exiting => self.focus_power(action, now),
    (state, Message::PowerChosen(action))  if state != State::Exiting => self.activate_power(action, now),
    (state, Message::PowerConfirmElapsed)  if state != State::Exiting => self.count_down_power_confirm(now),
    (state, Message::PowerCompleted(result)) if state != State::Exiting => self.power_completed(result, now),
    // ---- Idle ------------------------------------------------
    ...
```

This is a **deliberate exception** to Stage 5's "no catch-all across
states" rule — reasoned through in `reveal.rs`'s module doc comment ("The
power cluster ignores this machine's own state"). The cross-product tests
(`exit_is_produced_by_exactly_one_state_and_message`,
`no_state_and_message_pair_panics`) still walk every `(state, message)`
pair for these four variants via `every_message()`, so the coverage the
original rule protects is intact; what changed is nine near-identical
per-state arms collapsed into one. `Exiting` is excluded so a click landing
mid-handoff cannot start a second, unrelated async operation.

**Keyboard reach is narrower than mouse reach, on purpose.** `layout()`
always lists `power::ALL`, but `move_focus`/`activate_focus` are only ever
called from `(State::Selecting, Message::FocusMoved(_))` /
`(State::Selecting, Message::Submitted)` — unchanged from Stage 5. So
Tab/Shift-Tab/arrows/Enter reach a power button **only while `Selecting`**;
a mouse click reaches `activate_power` from **every** state but `Exiting`
(via the guarded arms above). Both paths call the same
`activate_power`/`focus_power` methods, so behaviour agrees once reached —
only *whether keyboard alone can find the button yet* differs. This is a
real, documented scope narrowing versus "shutdown always reachable by
keyboard too"; widening it (letting `FocusMoved`/`Submitted` reach power
buttons from every state) is a plausible Stage 7+ follow-up and would touch
only `move_focus`'s and `activate_focus`'s own call sites, not this stage's
new methods.

## Icon names used, and where they came from

| Icon | Source |
|---|---|
| `Power` (shutdown) | **local** — `assets/icons/power.svg`, `modules::power::LocalIcon::Power` |
| `RotateCw` (reboot) | **local** — `assets/icons/rotate-cw.svg`, `LocalIcon::RotateCw` |
| `Moon` (suspend) | **local** — `assets/icons/moon.svg`, `LocalIcon::Moon` |
| `UserRound` ("Not listed?" tile) | **not embedded, not wired** — see "Deviations" below |

Checked the pinned tag's `crates/saola-theme/src/icon.rs` (commit
`e0a2911ed013b3d0e731adb74d693a191f4df2c2`, the exact `saola-theme-v0.13.0`
checkout under `~/.cargo/git/checkouts/saola-theme-06b50159913c6ff7/`):
its `Icon` enum has 76 variants, none named `Power`/`RotateCw`/`Moon`/
`UserRound`. `saola_theme::widget::bare_icon_item` (same tag) already
implements the exact "bare-icon menu" recipe style guide §6 describes, but
its `kind: Icon` parameter is the theme's closed enum — it cannot be handed
a foreign icon. `modules::power::cluster_item` reimplements that function's
body verbatim (same `role`/`Emphasis` tint logic, same `icon_bare`/
`gap_tight`/`grid_tile_label` tokens, same "no pill, no fill" `style::
button::bare_icon` style) over a local `Svg` instead. `LocalIcon`,
`local_icon`, `cluster_item`, and the three asset files are all marked
`TODO(saola-theme)` — once `Icon::Power`/`RotateCw`/`Moon` ship, delete all
four and call `saola_theme::icon::icon` from inside `cluster_item` (or
switch back to calling `bare_icon_item` directly, if `UserRound` also ships
and nothing else about the recipe needs to differ).

## The two-step confirm

`modules::power::Confirm { action, armed_at }`; `is_expired` uses `>=` so
the boundary itself already reads as expired (mirrors
`modules::reveal`'s failure-delay countdown). `Reveal::activate_power`:
first click/Enter on an action arms it (clearing any stale
`power_error`); a second one on the **same** action inside
`CONFIRM_WINDOW` (3 s) disarms and returns `Effect::Power(action)`; a
click on a **different** action while one is armed re-arms for the new
one rather than confirming the old one; a second click **after** the
window re-arms rather than silently doing nothing. A dedicated
`Message::PowerConfirmElapsed` tick (armed only while `power_confirm.
is_some()`, via `Reveal::subscription`'s new `confirm_timer`, independent
of the idle-tick/failure-delay timers) disarms an unconfirmed button once
the window passes, so the "Click again to…" caption reverts even with no
further clicks — this matters because the cluster is drawn at `Idle` too,
where no other timer would otherwise be running.

## Where the D-Bus error surfaces (and why it is not `Reveal::message`)

PLAN.md says "a D-Bus error goes to the message line" — but `Reveal::
message` (the field the greetd conversation and the failure countdown
share) is only ever rendered inside `Reveal::view`, which `main.rs` calls
only when `is_awake()`. Since the power cluster is drawn regardless of
`is_awake`, reusing `message` would make a power failure invisible at
`Idle` — the exact trap Stage 5's handoff already flagged for the
caps-lock indicator. So there is a **separate** field, `power_error:
Option<String>`, rendered by `power_view` itself below the icon row.
Cleared on the next `activate_power` call (a fresh attempt supersedes the
last one's report); a successful `PowerCompleted(Ok(()))` deliberately
does **not** clear it (see `power_completed`'s doc comment and
`tests::success_clears_nothing_and_sets_no_message` — success has nothing
to report and no reason to erase a message about a *different*, earlier
failure that the user hasn't acted on yet).

## Layout event wiring (the niri-ipc subscription shape)

Two separate calls, exactly as PLAN.md specifies (not relying on niri-ipc's
own `EventStream` "full state up-front" guarantee):

1. `modules::keyboard::fetch_layouts()` — one `UnixStream` connect,
   `Request::KeyboardLayouts`, one reply line, `Response::
   KeyboardLayouts(_)`. Run once from `main.rs::boot` as `layouts_task`,
   feeding `Message::Keyboard(Message::LayoutsLoaded(Option<
   KeyboardLayouts>))`.
2. `modules::keyboard::layout_stream()` — `Subscription::run`, an
   `iced::stream::channel` worker that connects, writes
   `Request::EventStream`, half-closes the write side (same reasoning
   saola-panel's `modules::niri` gives — niri needs the shutdown to know
   no more requests are coming), reads the one handshake `Reply::Ok(
   Response::Handled)` line, then loops reading `Event` lines, forwarding
   only `KeyboardLayoutsChanged`/`KeyboardLayoutSwitched` (everything else
   is `continue`d past). On any niri-side failure — refused connection,
   EOF, an unparsable line — the outer loop in `layout_stream` waits a
   **fixed** `RECONNECT_DELAY` (5 s) and retries forever; only the iced
   channel itself closing (the subscription dropped) ends the worker. No
   `$NIRI_SOCKET` at all ends it immediately with nothing to retry.

Deliberately **simpler** than saola-panel's `modules::niri` (the pattern
this stage was pointed at, `~/Developer/saola-panel/src/modules/niri.rs:
440-475`): one consumer, one derived value, no shared-bridge dedupe
machinery, and a fixed reconnect delay instead of an exponential ladder —
reasoned through in `keyboard.rs`'s module doc comment (this crate's niri
instance *is* the compositor; if it's gone there's no session to reconnect
to).

## The polkit rule — exact install command

```bash
sudo install -Dm644 contrib/polkit/50-saola-greeter.rules \
  /etc/polkit-1/rules.d/50-saola-greeter.rules
```

**Not installed by this session** (`CLAUDE.md`'s sudo rule; `sudo` was
never run). Grants `subject.user == "greeter"` unconditional `YES` on
`org.freedesktop.login1.{power-off,reboot,suspend}` and their
`-multiple-sessions` variants.

**This rule is unverified.** Nested-niri testing (not run live this
stage — see "What was NOT done" below) would in any case exercise
`modules::power::execute` as Jordan, not `greeter` — real user, real
session, real polkit agent — which tells you nothing about whether the
rule actually authorizes the `greeter` user's non-interactive request.
The rule's behaviour is confirmed **only** by PLAN.md's Stage 10
real-greetd smoke test, run by Jordan.

## Dead-code allows: added, removed, remaining

**Removed**: `focus.rs`'s `#[allow(dead_code)] // Stage 6: modules::power
is what constructs these` on `PowerAction` — the type moved to
`modules::power` and is now used everywhere (the enum itself carries no
allow in its new home either, since `execute`/`cluster_item`/`Confirm`
all construct/match it for real).

**Added**: none. Every new type and function in `power.rs`/`keyboard.rs`
is reachable from `main.rs`'s runtime paths (`apply`'s `Effect::Power`
arm, `boot`'s `layouts_task`, `subscription`'s two new entries), so
nothing needed a placeholder allow.

**Remaining from earlier stages** (unchanged by this one):
`state_file::write` (`// Stage 7`), `reveal.rs`'s `Message::SessionChosen`
and `Reveal.selected_session` (`// Stage 7`), `users.rs`'s one Stage-5
marker, `main.rs`'s `Greeter.config` (`// Stages 4/5/7`).

## Deviations from the task as written, and why

1. **The confirm's "click again" caption line is not literally
   `Reveal::message`.** See "Where the D-Bus error surfaces" above — the
   same reasoning applies to the confirm caption, which lives in
   `power_view`'s own per-button caption slot (via `cluster_item`), never
   in the shared `message` field.
2. **Keyboard-only reach to the power cluster is `Selecting`-only**, while
   mouse reach is unconditional. Argued in full above ("The `update`
   match's four new arms"). This is the one place this stage's design is
   *narrower* than "always fully usable"; flagged rather than silently
   shipped.
3. **`UserRound` was not embedded or wired into the "Not listed?" tile.**
   PLAN.md's Stage 6 bullet 1 names it alongside `Power`/`RotateCw`/`Moon`
   as requested upstream, but the binding task checklist (bullets 1–4) is
   power controls, polkit, caps-lock, and layout indicators — the tile's
   own rendering is Stage 5's code and untouched here. Adding an icon
   there would touch `Reveal::tiles` and its existing tests for a purely
   cosmetic change outside this stage's actual deliverables, so it was
   left alone. **Surfacing this, not fixing it**: a future stage (or a
   direct request from Jordan) can add `UserRound` as a fourth local icon
   in `modules::power`'s pattern (or wait for the same upstream ship this
   stage's `TODO(saola-theme)`s already wait for) and wire it into
   `Reveal::tiles`'s "Not listed?" button.
4. **`cargo fmt` needed one pass** after writing the new code (six
   diffs — mostly `rustfmt`'s array/call-argument wrapping and one
   struct-literal wrap). Ran `cargo fmt` once, then confirmed `cargo fmt
   --check` clean before the final verify run and the commit; no
   behaviour changed.
5. **`Reveal::layout()`'s `not_listed`/`field` gating is unchanged** (still
   `self.state == State::Selecting` / `username_field_open ||
   prompt.is_some()`) — only the `power` field became unconditional. Tiles
   and the field still only exist in the Tab ring while they are actually
   on screen; the power cluster is the one row that is *always* on screen
   (per §7 and `main.rs`'s own layering), so it is the one row whose
   `layout()` entry does not track `state`.

Everything else matches PLAN.md's Stage 6 bullets as written.

## What was NOT done, or is uncertain

- **No nested-niri live run this stage.** The task explicitly marks this
  optional ("Live nested-niri UI testing is optional for this stage").
  Given the size of this stage's change (four new message variants, a
  second global event listener, a state-independent render path) a live
  run would have been good belt-and-braces, but was skipped to stay
  inside the stage's actual scope and because every new code path already
  has direct unit coverage (the `Harness`-driven power tests exercise the
  exact `update`/`Effect` sequence a live click would produce; only the
  *rendering* — `power_view`'s/`Keyboard::view`'s actual on-screen
  layout — is unverified visually). **If Stage 7 or a later stage does a
  live run, check**: the three power buttons render top-right after the
  battery at every state including `Idle`; hovering shows the plain
  label, a first click shows "Click again to…", a second click within 3 s
  is not verified end-to-end against a real `login1` (never call it for
  real — see `CLAUDE.md`'s nested-niri rule and `modules::power`'s own
  module doc comment); the caps-lock/layout line shows under the clock at
  rest.
- **No real D-Bus call was ever made, anywhere, by this session** — not
  in a test, not in a manual check. `execute` was only reasoned about via
  `dbus_failure`'s pure formatting (tested directly against a
  hand-built `zbus::Error::Failure`, never a live connection).
- **The polkit rule's actual authorization behaviour** — see "The polkit
  rule" above; unverified until Stage 10's real smoke test.
- **`UserRound`** — see deviation 3.
- **Whether keyboard-only reach to the power cluster should widen beyond
  `Selecting`** — a design question, not a bug; left for Jordan or a
  later stage to decide (see deviation 2).

## Gotchas for Stage 7 (sessions, "Starting niri…" handoff, session-failed return)

- **The state file is still never written.** `main.rs`'s `Effect::Start`
  arm still carries the `TODO(stage 7)` from Stage 5, untouched by this
  stage. `state_file::write` still carries its `// Stage 7` dead-code
  allow.
- **`Reveal.selected_session: usize` and `Message::SessionChosen(usize)`**
  are still unused outside tests (both still carry their Stage 5
  `#[allow(dead_code)] // Stage 7` markers) — this stage did not touch
  either.
- **`Reveal::layout()`'s `sessions: 0`** is still hardcoded — Stage 7's
  job, mirroring exactly how this stage filled in `power`. Follow the
  same pattern: an unconditional (or state-gated, your call, argued in
  this handoff's "Deviations" #5) `sessions: self.session_count()`-style
  field, plus a session-pill `_view` method if pills should render
  outside `Reveal::view`'s awake gate — though PLAN.md's own wording
  ("Session pills only when configured, and only when more than one
  session is installed") suggests pills genuinely *should* stay inside
  the awake-gated `view`, unlike power/caps-lock, since they only make
  sense once a login is already underway. Worth deciding explicitly
  rather than copying this stage's "always visible" choice by reflex.
- **`STARTING_COPY` in `reveal.rs`** is still the Stage 3/5 placeholder
  `"Starting session…"`; its own doc comment already says "Stage 7
  replaces this line with §7's 44 px 'Starting niri…' screen title" —
  unchanged by this stage.
- **The `Effect::Power` precedent**: if Stage 7 needs an effect that,
  like `Power`, does not belong to the greetd conversation, `Greeter::
  apply`'s `Effect::Power` arm (a plain `Task::perform` that never goes
  through `Greeter::converse`) is the pattern to copy — `converse`'s "no
  backend connected" fallback only makes sense for effects that *are*
  greetd calls.
- **The `(state, Message::X) if state != State::Exiting` global-arm
  pattern** now exists once in `reveal.rs`'s `update`. If session
  selection needs to work from more than one state the way the power
  cluster does, that pattern is available — but per this stage's
  deviation #2, session pills more plausibly belong *inside* the
  `Selecting`-gated flow than beside it; don't reach for the global-arm
  pattern by default.
- **Two independent top-level key listeners now exist in `main.rs`**
  (`input`, mapped to `reveal::Message`, and `caps_input`, mapped to
  `keyboard::Message`). If Stage 7 needs raw key content for anything
  session-related, prefer a **third** independent listener over widening
  either existing one — both existing ones have redaction guarantees
  pinned by tests (`the_wake_message_carries_no_key_content` in
  `reveal.rs`, `key_event_debug_never_carries_the_key` in `keyboard.rs`)
  that a shared/widened message type would put at risk.
