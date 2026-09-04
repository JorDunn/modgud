# Stage 5 handoff — reveal state machine and greetd auth flow

For the **Stage 6** subagent (power controls, polkit, caps-lock and layout
indicators).

## Verify command result

```
cargo build && cargo clippy --all-targets -- -D warnings -D clippy::unwrap_used -D clippy::expect_used && cargo test
```

Exit 0. `cargo fmt --check` clean. **164 tests** in the `saola-greeter` test
binary (up from Stage 4's 119), 22 in the `fake-greetd` one — 186 total.
Commit `c4a269a`.

## Files added or changed

| File | What |
|---|---|
| `src/modules/focus.rs` | **new** — `FocusTarget`, `PowerAction`, `Layout`, `Move`, `advance()` — all pure |
| `src/modules/reveal.rs` | **new** — the state machine, the view, `event_to_message` |
| `src/main.rs` | `Greeter.reveal`; `Greeter::apply` (the effect→Task site) and `Greeter::converse`; scrim switch; input listener |
| `src/backend.rs` | `Password::displayable()` added; every `// Stage 5:` dead-code allow removed |
| `src/greetd.rs` | `NOT_CONNECTED` is now `pub(crate)`; every `// Stage 5:` allow removed |
| `src/modules/mod.rs` | declares `focus`, `reveal` |
| `src/{config,state_file,wallpaper,fake_server,modules/users}.rs` | one line each: `#![allow(clippy::unwrap_used, clippy::expect_used)]` inside their `#[cfg(test)]` modules (see "The clippy gate" below) — **no behaviour change** |

## The final enums, as they exist in code

```rust
// modules/focus.rs
pub enum PowerAction { PowerOff, Reboot, Suspend }          // Stage 6 owns this
pub enum FocusTarget { Tile(usize), NotListed, Field, Session(usize), Power(PowerAction) }
pub struct Layout { tiles: usize, not_listed: bool, field: bool,
                    sessions: usize, power: Vec<PowerAction> }
pub enum Move { Next, Previous, Left, Right, Up, Down }
pub fn advance(&Layout, FocusTarget, Move) -> Option<FocusTarget>

// modules/reveal.rs
pub enum Choice { User(usize), NotListed }
pub enum Message {              // Debug is hand-written and redacting
    Woke, Dismissed, Tick, FailureDelayElapsed,
    TileFocused(usize), TileChosen(Choice), UsernameChanged(String),
    Changed(Password), Submitted, SessionChosen(usize),
    Step(Step), FocusMoved(focus::Move),
}
pub enum Effect {               // Debug is hand-written and redacting
    None,
    Focus(iced::advanced::widget::Id),
    CreateSession(String),
    Respond(Option<Password>),
    Cancel,
    Start { username: String, cmd: Vec<String>, env: Vec<String> },
    Exit,                       // THE exit edge
}
pub enum State { Idle, Selecting, Creating, Prompting, Authenticating,
                 Delaying, Cancelling, Starting, Exiting }
```

`Reveal`'s public API: `new(&GreeterConfig, &state_file::State, Instant, u64)`,
`set_users(Roster)`, `is_awake()`, `update(Message, Instant) -> Effect`,
`view(&Theme)`, `subscription()`. Free: `event_to_message(&iced::Event)`,
`password_input_id()`, `username_input_id()`.

### Where this deviates from PLAN.md, and why

Four deliberate refinements. Each is argued at length in `reveal.rs`'s module
doc comment; the summary:

1. **`Effect::Start { username, cmd, env }` is one variant, not PLAN.md's
   `RecordStart(username)` + `Start { cmd, env }` pair.** `update` returns
   exactly one effect per message, and greetd's handoff has no message
   between the two halves. `main.rs`'s single arm performs them in PLAN.md's
   order (**Stage 7** adds the state-file write there — the `TODO(stage 7)`
   is in that arm, and `username` is already carried for it).
2. **`Step::Info`/`Step::Error` while `Authenticating` stay in
   `Authenticating`** (message shown, `Respond(None)` ack sent) rather than
   returning to `Prompting`. Returning would let a second response go out
   while the ack is still in flight.
3. **A failed `start_session` goes to `Selecting`, not `Prompting`** — the
   diagram's own parenthetical says the session must be re-created, and only
   `Selecting` leads to a fresh `create_session`.
4. **`Message::FocusMoved(focus::Move)` is not in PLAN.md's message list.**
   `modules::focus`'s traversal is a Stage 5 deliverable and needed a way in.

Two smaller notes: `Creating` also handles `Info`/`Error`/`Success` (the
fingerprint scenario answers `create_session` with an info message and then
succeeds — verified live); and **Escape at `Idle` does nothing and does not
exit.** `CLAUDE.md` lists "Escape at Idle" among paths that would be
non-zero *if they existed*; PLAN.md's diagram has no such edge, and a
greeter that quits on Escape hands control back to greetd for no reason.

## How `main.rs` translates effects, and where the one exit lives

`Greeter::apply(effect) -> Task<Message>` is the only translation site.

| Effect | Task |
|---|---|
| `None` | `Task::none()` |
| `Focus(id)` | `iced::widget::operation::focus(id)` |
| `CreateSession(u)` | `converse(|b| b.create_session(u))` |
| `Respond(pw)` | `converse(|b| b.respond(pw))` |
| `Cancel` | `converse(|b| b.cancel_session())` |
| `Start { username, cmd, env }` | `converse(|b| b.start_session(cmd, env))` (Stage 7 adds the state-file write first) |
| **`Exit`** | **`iced::exit()` — the only one in the crate** |

`Greeter::converse` wraps every `Backend` call and routes the reply back as
`Message::Reveal(reveal::Message::Step(..))`. With no connected backend it
answers `Step::Unavailable(greetd::NOT_CONNECTED)` instead of doing nothing,
so "no socket" and "socket died" take the same path through the machine.

Two greps that should stay one-line-each forever:

```
$ grep -rn 'iced::exit()' src/ | grep -v '//'      → src/main.rs:414
$ grep -rn 'Effect::Exit$' src/modules/reveal.rs   → the Starting arm only
```

`exit_is_produced_by_exactly_one_state_and_message` asserts the second one
across the whole 9 × 18 cross product.

## Test inventory (`modules::reveal::tests`, 33 new; `modules::focus::tests`, 10 new)

The reveal tests drive a `Harness` — a miniature `main.rs` that performs the
returned effects against a `FakeBackend` and feeds each `Step` back in, so
they exercise the whole loop rather than one `update` call.

- **Happy path**: `the_ok_path_reaches_the_exit_edge`,
  `the_password_buffer_is_empty_after_respond`,
  `an_empty_submission_never_reaches_greetd`.
- **Failure/delay**: `a_wrong_password_delays_then_re_creates_the_session`,
  `the_field_stays_up_and_disabled_while_delaying`,
  `the_failure_delay_escalates_and_is_capped`,
  `a_second_failure_waits_longer_than_the_first`.
- **Conversation shapes**: `the_expired_password_chain_answers_four_prompts`,
  `an_info_message_is_acked_without_a_password`,
  `an_error_message_is_shown_and_acked`,
  `a_greetd_error_shows_its_message_and_returns_to_selecting`,
  `a_failed_start_returns_to_selecting_rather_than_the_prompt`.
- **Races**: `escape_while_authenticating_cancels_and_the_late_step_is_ignored`,
  `the_idle_timeout_during_prompting_cancels_the_session`,
  `typing_pushes_the_idle_timeout_back`,
  `submitting_while_authenticating_is_a_no_op`,
  `a_step_arriving_at_rest_is_ignored`.
- **Invariants**: `exit_is_produced_by_exactly_one_state_and_message`,
  `no_state_and_message_pair_panics`.
- **Selection**: `waking_preselects_the_last_user`,
  `waking_with_an_unknown_last_user_falls_back_to_the_first_tile`,
  `not_listed_opens_a_username_field_that_creates_a_session`,
  `an_empty_username_never_reaches_greetd`,
  `with_no_tiles_the_username_field_opens_straight_away`,
  `tab_walks_the_tiles_while_selecting`, `a_hovered_tile_takes_the_focus_ring`,
  `any_key_wakes_the_surface_but_escape_does_not`,
  `escape_at_the_tile_list_returns_to_rest`.
- **Banner/timers/routing/hygiene**:
  `the_session_failed_banner_only_shows_inside_the_window`,
  `the_idle_tick_runs_only_where_it_can_fire`,
  `the_failure_delay_tick_runs_only_while_delaying`,
  `events_route_to_the_right_messages`,
  `the_wake_message_carries_no_key_content`,
  `message_debug_redacts_the_password`, `effect_debug_redacts_the_password`.

## Nested-niri results — every scenario, driven end to end

All six `fake-greetd` scenarios were **driven end to end**, not just
launched. `GREETD_SOCK=/tmp/saola-greeter-stage5.sock`, a nested
`niri -c <scratchpad>/niri-greeter-dev.kdl` (a copy of
`contrib/niri-greeter.kdl` whose only change is
`echo $? > /tmp/saola-greeter-stage5-exit` between the greeter and the
`niri msg action quit`, so the greeter's **exit code** could be read — the
committed contrib file is untouched).

| Scenario | Driven | Observed |
|---|---|---|
| `password-ok` | wake → Enter → type → Enter | tiles → prompt → `create_session for "jordan"` → `start_session cmd=["niri-session"] env=[]` → **greeter exit 0**, nested niri quit |
| `password-wrong` | same | "Incorrect password. Try again in 1 s.", field kept and disabled, then a **second `create_session`** with no `respond` between — the auto-retry |
| `expired-password` | four prompts answered | info auto-acked, "Current password:" → "New password:" → "Retype new password:" → **exit 0** |
| `fingerprint-info` | wake → Enter, then wait | info shown, acked with no password, `start_session` → **exit 0** (no field ever appeared) |
| `greetd-error` | wake → Enter | `unable to create session: pam_open_session: System error` under the tiles, machine back at `Selecting`, greeter still running |
| `slow` (×2) | happy path; then Escape mid-answer | 5 s replies handled; **Escape during `Authenticating` sent `cancel_session`, the late `success` was dropped, and the surface returned to rest without exiting** — the cancel race, live |

Screenshots per scenario are in this session's scratchpad
(`<scratchpad>/<scenario>/*.png`); they are not committed.

**Input injection, and the guard around it.** There is no `wtype` on this
machine, so keys went through `ydotool`, which injects at the kernel level
and cannot target a window. Every injection was gated on the outer session's
focused-window pid still being the nested niri (`niri msg -j focused-window`),
and the guard fired for real on the first attempt — the focused window was
another Claude session's terminal. **If Stage 6 drives the UI this way,
keep that guard**; the script used is
`/tmp/saola-stage5-drive.sh` (throwaway, not in the repo).

**One bug found live by this run**: Tab did not wake the surface, because
`event_to_message` routes Tab/Enter/arrows to their own messages and `Idle`
only woke on `Woke`. §7 is "click or **any** key reveals". Fixed, with
`any_key_wakes_the_surface_but_escape_does_not`.

**Cleanup**: every `fake-greetd` and nested `niri` started here was killed,
and `/tmp/saola-greeter-stage5{.sock,-exit}` removed (verified with `ps` and
`ls`). The `niri --session` still running is Jordan's real desktop.

## greetd_ipc / iced surprises

- **Nothing new from `greetd_ipc` itself.** The reveal machine never touches
  it; Stage 2's `GreetdBackend` still mediates everything, and its "one
  request in flight, first transport error retires the stream" model held up
  under the cancel race exactly as its handoff described.
- **`iced::exit()` is `iced::runtime::exit`** and returns `Task<T>`. Ending
  the run loop with `Ok(())` is what becomes process exit 0 — which is why
  Stage 3's `exit_on_close_request: false` matters and must stay.
- **`text_input` has no `height` builder** in iced 0.14. `field_lock` (62 px)
  is reached through padding: `((field_lock - launcher_input × 1.3) / 2)`
  vertically, `popover_padding` horizontally, where 1.3 is iced's default
  `LineHeight::Relative` (verified in `iced_core-0.14.0/src/text.rs`). See
  `reveal::field_padding`.
- **`style::text_input::prompt` and `::prompt_rejected` are distinct opaque
  types**, so the choice cannot be an `if`/`else` around the builder. It is
  boxed behind the `FieldStyle` type alias.
- **`button` has no hover message**, so each tile is wrapped in a
  `mouse_area(..).on_enter(Message::TileFocused(i))` to keep the focus ring
  and the pointer in agreement.
- **`Named::NumpadEnter` does not exist** in iced 0.14's `key::Named`.
- iced's `text_input` captures Escape and Enter, so `main.rs`'s
  `event::listen_with` deliberately ignores the event status. Enter
  consequently arrives twice while the field is focused (the listener and the
  field's own `on_submit`); the second lands in `Authenticating`, where every
  message is a no-op.

## Dead-code allows: removed, added, remaining

**Removed** (all of Stage 3's `// Stage 5:` batch): `backend.rs`'s
`Password`, `Step`, `StepFuture`, `Backend`; `greetd.rs`'s `NOT_CONNECTED`,
`TRANSPORT_FAILED`, `socket`, `variant_name`, `log_request`, `error_kind`,
`map_response`, `round_trip`, `request`. Also `main.rs`'s `Greeter.users`
and `Greeter.state` (the fields are gone — they live on `Reveal` now).

**Added**, three, all narrow:

- `focus.rs`: `PowerAction` — `// Stage 6: modules::power is what constructs these`.
- `reveal.rs`: `Message::SessionChosen` — `// Stage 7: the session pills send this`.
- `reveal.rs`: `Reveal.selected_session` — `// Stage 7: session pills read this`.

**Remaining from earlier stages**: `state_file::write` (`// Stage 7`).

## The clippy gate

Stage 5's verify command adds `-D clippy::unwrap_used -D clippy::expect_used`
over `--all-targets`, which reaches **test** code — where the pre-existing
suite uses `expect` freely. Each `#[cfg(test)]` module now opens with

```rust
#![allow(clippy::unwrap_used, clippy::expect_used)]
```

and a comment saying why (a test is not a runtime path). `src/` production
paths remain free of `unwrap`/`expect`/`panic!`/indexing. Stage 2's note
still stands: no `[lints.clippy]` table was added to `Cargo.toml`, so the
lints apply only where a verify command asks for them.

## Gotchas for Stage 6

- **`PowerAction` lives in `modules/focus.rs`** with a note saying Stage 6
  owns it. Move it to `modules/power.rs` and import it back into `focus.rs`;
  nothing in `focus.rs` depends on where it lives, and no power action is
  executed anywhere yet.
- **The focus ring already traverses power buttons.** Fill
  `Reveal::layout()`'s `power: Vec::new()` with the real actions and Tab,
  arrows and the ring all start working — `focus.rs`'s tests already cover
  the traversal. `Reveal::activate_focus` has a
  `FocusTarget::Power(_) => Effect::None` arm waiting for the confirm logic;
  that is where "click again to shut down" belongs, and it will need a new
  `Effect` variant (there is no power effect today).
- **The top-right cluster's empty slot** is still `main.rs::view`'s
  `row![battery, Space::new()]`, unchanged since Stage 3.
- **Caps-lock**: `reveal::event_to_message` is the only place raw key events
  are read, and it deliberately drops the key — `the_wake_message_carries_no_key_content`
  will fail if a keystroke ever reaches `Message::Woke`. The caps heuristic
  needs the `Key` and the `Modifiers`, so it wants its **own**
  `event::listen_with` in `main.rs`'s subscription batch (mapping to
  `Message::Keyboard(..)`), not a widened `reveal::Message`.
- **The message line is `Reveal`'s**, one `Option<String>` shown under the
  field. "Caps Lock on" and the layout name are a *different* line (§7 puts
  them under the field too) — do not reuse `Reveal::message`, which greetd's
  own copy and the failure countdown already share and clear on every
  keystroke.
- **`Reveal::view` returns nothing at `Idle`**; `main.rs` only calls it when
  `is_awake()`. A caps-lock indicator that should show at rest cannot live
  inside it.
- **Nested testing runs power actions as Jordan, not `greeter`** (PLAN.md's
  Stage 6 handoff note): the polkit rule stays unverified until the real
  smoke test. Do **not** call `PowerOff`/`Reboot` for real in a nested run —
  `Suspend` is no safer. Test the confirm window with injected time, the way
  the reveal machine's timeouts are tested.
- `Reveal::update` is `match (self.state, message)` with **no catch-all
  across states**; a new message variant must be added to every state's
  block, and to `every_message()` in the test module or the two cross-product
  sweeps will silently stop covering it.
- The state file is still never written. Stage 7 owns that; the
  `TODO(stage 7)` sits in `main.rs`'s `Effect::Start` arm.
