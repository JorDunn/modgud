# saola-greeter v0.1 — adversarial security review (Stage 9)

**Date:** 2026-09-06 · **Commit reviewed:** `b442116` (`chore: promote stage 8 handoff`), working tree clean.
**Scope:** the whole crate at `src/` (`main.rs`, `backend.rs`, `greetd.rs`, `config.rs`,
`state_file.rs`, `wallpaper.rs`, `fake_server.rs`, `bin/fake-greetd.rs`,
`modules/{mod,clock,battery,power,users,session,keyboard,focus,reveal}.rs`), every file
under `contrib/`, `Cargo.toml`, `Cargo.lock`, and the runtime behaviour of
`iced 0.14.0` / `iced_winit 0.14.0` / `winit 0.30.13` / `image 0.25.10` /
`saola-theme 0.13.0` where this crate's invariants depend on it.
**Method:** read-only. No source file was modified. Findings are for Stage 10 to fix.

A greeter's failure modes, in the order of severity this review uses:

1. **Session started without authentication** — greetd hands a real session to someone who
   did not authenticate, or the greeter claims a handoff that did not happen.
2. **Credential disclosure** — a password reaches a log, a file, or another process.
3. **User locked out** — the greeter is up but nobody can log in, or the login surface is
   stranded with no key that does anything.
4. **Unconfirmed destructive action** — the machine powers off or reboots without the
   two-step confirm §7 specifies, taking other users' sessions with it.

Everything below is ranked against that ordering, not against generic CVSS.

---

## Verification status — read this before trusting any "live" claim

- **The real greetd has never been touched.** `CLAUDE.md`'s nested-niri rule forbids it and
  PLAN.md defers it to Stage 10's printed smoke test. Every statement in this document
  about `GreetdBackend`'s behaviour against a real greetd is derived from reading
  `src/greetd.rs`, `greetd_ipc` 0.10's wire types, and `man 7 greetd-ipc`'s semantics as
  recorded in Stage 2's handoff — never from an observed login.
- **The polkit rule has never been installed or exercised.**
  `contrib/polkit/50-saola-greeter.rules` is unverified: nested-niri runs execute
  `modules::power::execute` as `jordan`, not as `greeter`, so a call that succeeded there
  proves nothing. Stage 6's handoff says the same.
- **No `greeter`-user run has ever happened.** Every file-permission claim below
  (`state.kdl`, `wallpaper.rgba`, `/var/lib/saola-greeter`) is derived from the tmpfiles
  line and from `std::fs::write`'s documented mode, not from an `ls -l` on a real
  installation. `/var/lib/saola-greeter` does not exist on this machine.
- **AccountsService is inactive here**, so `modules::users`' D-Bus discovery path
  (`src/modules/users.rs:238-287`) has never run against a live accounts-daemon. Only the
  `/etc/passwd` path is exercised, which means `Row::icon_file` is always `None` in every
  observation to date — see L-2.
- **`cargo audit` was not run.** `cargo-audit` is not installed on this machine and this
  stage may not install anything or reach the network. **No advisory database was
  consulted for any of the 470-odd crates in `Cargo.lock`.** D-2 records what a `cargo
  tree` reading can and cannot tell you; treat the dependency section as advisory only.
- Every live claim in Stages 1–8's handoffs (the nested-niri runs, the observed exit code
  0, the `cmd`/`env` the fake server printed) is taken as reported; this review did not
  re-run them.

## Evidence run for this review

| Command | Result |
|---|---|
| `cargo clippy --all-targets -- -D warnings` | exit 0, clean |
| `cargo clippy --all-targets -- -D warnings -D clippy::unwrap_used -D clippy::expect_used` | exit 0, clean |
| `cargo test` | exit 0 — 228 passed in `saola_greeter`, 22 in `fake-greetd`, **250 total**, 0 failed (matches Stage 8's baseline exactly) |
| `cargo tree -e normal -d` | 26 duplicated crates — see D-1 |
| `cargo audit` | **not run** — `cargo-audit` is not installed; see the verification note above |
| `git status --porcelain` before and after | empty both times — no file was modified |

`cargo fmt` was deliberately not run: it writes.

Green gates are the *start* of this review, not its conclusion. Six of the eleven findings
below (H-1, H-2, M-1, M-2, M-3, M-4) are invisible to clippy and to all 250 tests.

---

## Findings

Severity scale: **Critical** (a session starts without authentication, now) · **High** (a
binding, security-critical invariant is factually false, or a session could start
unauthenticated under a reachable condition) · **Medium** (a real failure with a narrower
trigger — a stranded login, an unconfirmed power action) · **Low** (bounded, latent, or
defence-in-depth) · **Info** (recorded so a future reader does not have to re-derive it).

### Summary

| # | Severity | Label | Title |
|---|---|---|---|
| H-1 | High | **must-fix** | The exit-code invariant is false: `iced` 0.14 swallows winit's `EventLoopError`, so a Wayland-level failure exits **0** without ever reaching `Effect::Exit` |
| H-2 | High | **must-fix** | A reply to an *abandoned* request can be consumed by a later state as if it answered the current one — `Creating` can be pushed to `Starting` with no authentication performed |
| M-1 | Medium | **must-fix** | One Enter keypress both arms *and* confirms a power action: the two-step confirm is defeated by the crate's own documented double-delivery of Enter |
| M-2 | Medium | should-fix | Mouse hover moves the keyboard focus ring onto a power button from any state, so the next Enter arms a shutdown instead of doing what the user meant |
| M-3 | Medium | should-fix | `hand_off`'s two failure returns abandon an **authenticated** greetd session without cancelling it, and the greeter cannot recover without a restart |
| M-4 | Medium | should-fix | `Starting` and `Cancelling` have no timer and no key that does anything: a greetd that never replies strands the login permanently |
| L-1 | Low | should-fix | `round_trip`'s early return on a retired socket skips the password wipe |
| L-2 | Low | should-fix | Pre-auth image decode of user-controlled bytes, behind an unbounded `std::fs::read` |
| L-3 | Low | should-fix | The caps-lock heuristic misfires for caseless alphabetic scripts and never clears |
| L-4 | Low | won't-fix | `state.kdl`/`wallpaper.rgba` are written with the process umask and never `fsync`ed — "atomic" means observer-atomic only |
| L-5 | Low | won't-fix | `fake-greetd`: `--password` is visible in `ps`, the socket takes default permissions, and the real-socket guard is a string-prefix test |
| D-1 | Info | won't-fix | 26 duplicated crates, all transitive through `iced`/`winit`/`tiny-skia` |
| D-2 | Info | — | No advisory database was consulted; `cargo audit` could not run |
| I-1..I-8 | Info | — | Exit code has no consumer today; uncontrollable password copies; `iced_debug` compiled out; runtime indexing in `decode_cache`; `hide_users` is a display filter; polkit scope; `.desktop` field codes; `fake-greetd` exits 0 on `--help` |

---

### H-1 — the exit-code invariant is false: a Wayland-level failure exits 0 without reaching `Effect::Exit`

**must-fix**

> **Stage 10 status: fixed.** `HANDED_OFF` (`src/main.rs`) is a `static AtomicBool`, stored
> only in the `Effect::Exit` arm and read only by the new `exit_code` function, which
> `main` now returns via `std::process::ExitCode`. Covered by
> `tests::a_completed_handoff_exits_zero`,
> `tests::an_ok_result_with_no_handoff_is_not_exit_zero`, and
> `tests::an_iced_error_is_never_exit_zero_even_with_a_stale_handoff_flag`
> (`src/main.rs`). `CLAUDE.md` and `README.md` updated to name the flag.

**Where:** `src/main.rs:193` (`fn main() -> iced::Result`), `src/main.rs:211` (`.run()`),
`src/main.rs:507` (`Effect::Exit => iced::exit()`).
**Dependency evidence (read, not assumed):**

- `iced_winit-0.14.0/src/lib.rs:449-453`:
  ```rust
  let mut runner = runner;
  let _ = event_loop.run_app(&mut runner);

  runner.error.map(Err).unwrap_or(Ok(()))
  ```
  The `Result<(), EventLoopError>` from `run_app` is **discarded**. `runner.error` is set
  only by `Control::Crash` (`:421-423`), which is iced's own compositor/renderer failure
  path — not winit's.
- `winit-0.30.13/src/platform_impl/linux/wayland/event_loop/mod.rs:284-286` — a failed
  `connection.flush()` calls `self.set_exit_code(1)` and returns.
- ibid. `:292-300` — a failed `loop_dispatch` (which is where a Wayland protocol error or
  a compositor that went away lands) calls `self.set_exit_code(error.raw_os_error()
  .unwrap_or(1))` and returns. The comment there says so explicitly: *"we set the exit code
  to the error's OS error code, or to 1 if not possible."*
- ibid. `:185-200` — `run_on_demand` turns that into
  `break Err(EventLoopError::ExitFailure(code))`.

So the chain is: **niri (the greeter's own compositor) dies or the Wayland connection
breaks → winit sets exit code 1 → winit returns `Err(ExitFailure(1))` → `iced_winit`
throws it away → `main` returns `Ok(())` → `Termination for Result<(), E>` gives
`ExitCode::SUCCESS` → the greeter's process exit code is 0.**

`CLAUDE.md` states the invariant in bold: *"`exit(0)` happens in exactly one place: the
`Starting` state, after `Step::Success` … Every other exit path in this crate — a config
error, a transport error, a panic recovered at the top of `main`, Escape at `Idle`, a
signal — is non-zero."* That claim is true of the *state machine* and false of the
*process*. `main.rs:92` goes further and promises `grep -n 'iced::exit' src/` is the whole
exit surface; it is the whole `Effect::Exit` surface, which is a different thing.

`README.md:19` tells the reader "The exit code is 0" for the success path, so a downstream
reader is being told to trust exactly the signal that is not trustworthy.

A second, related route: `iced_winit-0.14.0/src/lib.rs:438-441`
(`task::Poll::Ready(_) => { event_loop.exit(); break; }`) also ends the loop with
`runner.error == None`, i.e. `Ok(())`, if the iced instance future ever completes for a
reason other than `Action::Exit`.

**What I checked and found *not* reachable**, so the fix does not need to cover it:

- `iced_winit-0.14.0/src/lib.rs:1043-1055` sends `Control::Exit` — and therefore `Ok(())`
  — when a non-daemon app receives `WindowEvent::Destroyed` with an empty window manager,
  bypassing `exit_on_close_request` entirely. `is_daemon` is `window_settings.is_none()`
  (`:106`) and `main.rs:197` passes `window::Settings`, so this crate is not a daemon and
  the arm is live. But `winit-0.30.13/src/platform_impl/linux/wayland/window/mod.rs:718-722`
  shows `Destroyed` is emitted only from `impl Drop for Window`, and
  `grep -rn 'window::close' src/` returns nothing while `main.rs:204` sets
  `exit_on_close_request: false`. Nothing in this crate ever drops the window, so this arm
  cannot fire. **`exit_on_close_request: false` is doing exactly the job its comment claims
  and should stay.**
- A panic anywhere (this crate's code or a dependency's `.expect("Send event")` /
  `.expect("Create window")` in `iced_winit`) unwinds out of `main` and gives exit 101,
  which is non-zero and therefore fine.
- `Control::Crash` → `runner.error = Some(_)` → `Err` → `Termination` prints and gives
  exit 1. Fine.

**Failure scenario (concrete):** greetd runs `niri -c /etc/greetd/niri-greeter.kdl`; that
niri spawns `sh -c "saola-greeter; niri msg action quit --skip-confirmation"`. niri
crashes, or is killed, or the machine's GPU driver resets and the Wayland connection is
torn down. `saola-greeter` exits **0** having authenticated nobody. Today the `;` in
`contrib/niri-greeter.kdl:8` discards the status, so nothing acts on the lie (see I-1) —
but the invariant exists precisely so that systemd, greetd, or a future `&&` *can* act on
it, and the CHANGELOG/README are about to ship a promise the binary does not keep.

**Fix sketch for Stage 10.** Do **not** add a second `iced::exit()` — the single-producer
property is worth keeping. Add a one-way flag that the sole `Effect::Exit` arm sets, and
make `main` the place that translates it:

```rust
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set in exactly one place: `Greeter::apply`'s `Effect::Exit` arm, immediately
/// before the crate's only `iced::exit()`. Read in exactly one place: `main`.
/// This is a *guard* on exit 0, never a producer of it.
static HANDED_OFF: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    let result = iced::application(..).window(..).run();
    match (result, HANDED_OFF.load(Ordering::SeqCst)) {
        (Ok(()), true) => ExitCode::SUCCESS,
        // Ok(()) without a handoff is iced/winit ending the loop for a reason
        // this crate did not ask for — see docs/REVIEW-v0.1.md H-1.
        (Ok(()), false) => ExitCode::from(3),
        (Err(err), _) => {
            eprintln!("saola-greeter: {err}");
            ExitCode::from(1)
        }
    }
}
```

and in `Greeter::apply`:

```rust
Effect::Exit => {
    HANDED_OFF.store(true, Ordering::SeqCst);
    iced::exit()
}
```

Add a unit test that `HANDED_OFF` has exactly one `store` site
(`grep -c 'HANDED_OFF.store' src/` is the CI-checkable version), update `CLAUDE.md`'s
exit-code invariant to name the flag as the second half of the mechanism, and correct
`README.md:19` to say exit 0 means "a session started" rather than describing only the
happy path.

---

### H-2 — a reply to an abandoned request can be consumed by a later state as if it answered the current one

**must-fix**

> **Stage 10 status: fixed.** `Reveal::in_flight` (`src/modules/reveal.rs`) counts
> outstanding round trips; `Cancelling` only returns to `Idle` once it reaches zero.
> Covered by
> `tests::a_reply_to_an_abandoned_request_cannot_be_mistaken_for_an_answer_to_a_new_session`
> (the six-step scenario from this finding, traced exactly) and the extended
> `tests::escape_while_authenticating_cancels_and_the_late_step_is_ignored`
> (`src/modules/reveal.rs`).

**Where:** `src/modules/reveal.rs:692-695` (the `Cancelling` arm), `:1002-1010` (`cancel`),
`:641` (`(State::Creating, Message::Step(step)) => self.step_while_configuring(..)`),
`:847` (`Step::Success => self.hand_off(now)`), `src/main.rs:519-531` (`converse`),
`src/greetd.rs:196-237` (`round_trip`).

The design correctly recognises that greetd has no message ids and that a cancel can race
an in-flight `respond`. `src/greetd.rs:8-18` and `src/modules/reveal.rs:686-691` both say
so, and the `Cancelling` arm drops *the first* `Step` that arrives and goes `Idle`.

The gap: **after a cancel there are two outstanding requests, and `Cancelling` only
consumes one of them.** The second reply is delivered to whatever state the machine has
reached by then, and `Reveal::update` treats it as an answer to *that* state's own request.

**Failure scenario (concrete), every step traced through the code:**

1. `Prompting` → Enter → `submit` (`:821-834`) → `State::Authenticating`,
   `Effect::Respond(Some(pw))`. `main.rs:457` starts round trip **R1**.
2. Escape → `(State::Authenticating, Message::Dismissed) => self.cancel()` (`:669`) →
   `State::Cancelling`, `Effect::Cancel`. `main.rs:459` starts round trip **R2**.
   `src/modules/reveal.rs:133-137` is explicit that R1 is *not* cancelled — it is left to
   finish so its `String` copy of the password is not freed unzeroed.
3. R1's reply lands. `(State::Cancelling, Message::Step(_))` (`:692`) → `return_to_idle()`
   → `State::Idle`. **R2 is still outstanding.**
4. The user presses a key and clicks a tile: `wake` (`:732`) → `Selecting`;
   `choose`/`start_conversation` (`:813-818`) → `State::Creating`,
   `Effect::CreateSession` → round trip **R3**.
5. **R2's reply now lands** — `cancel_session` answers `Response::Success`
   (`map_response`, `src/greetd.rs:177`) → `Step::Success`. The machine is in `Creating`,
   so `:641` routes it to `step_while_configuring`, whose `Step::Success` arm (`:847`) is
   `self.hand_off(now)`.
6. `hand_off` (`:896-927`) sets `State::Starting` and returns `Effect::Start { .. }`.
   `main.rs:479` **writes `state.kdl` recording a login that has not happened**, then
   `main.rs:480` sends `start_session` to greetd for a session on which this greeter
   performed **no authentication at all**.

The only thing standing between step 6 and a session starting is greetd's own refusal to
honour `start_session` on a session that is still under configuration. That may well hold —
but this crate's whole `Cancelling` design exists so that the greeter does not have to
depend on the peer's state machine to stay honest, and here it does. It is also
**silent**: `Reveal` never notices, and the user sees "Starting niri…" (`:1345-1347`)
before the stale `create_session` reply arrives in `Starting`, gets treated as a refusal
by `start_failed` (`:932-943`), and dumps them back at the tiles with `"Password:"` as the
error message.

Escape is not the only entry: the idle timeout takes the same path
(`check_idle_or_cancel`, `:1135-1140` → `cancel()`), and so does `count_down`'s
belt-and-braces branch (`:974-976`).

**Not covered by any test.** `tests::escape_while_authenticating_cancels_and_the_late_step_is_ignored`
(`:2220-2252`) stops at step 3 — it asserts `Cancelling` → `Idle` and never delivers a
second outstanding reply. `tests::the_idle_timeout_during_prompting_cancels_the_session`
(`:2254-2286`) scripts `Step::Success` as "the cancel's own reply" and has the harness
consume it inside the same `send`, so the two-outstanding-replies shape never occurs.

**Fix sketch for Stage 10.** Make "how many replies am I still owed?" explicit state, and
refuse to leave `Cancelling` until it reaches zero. Exactly four `Effect` variants start a
round trip and each produces exactly one `Message::Step` — `CreateSession`, `Respond`,
`Cancel`, `Start` (`main.rs:448-481`; `converse`'s no-backend arm at `:527-529` still
delivers one `Step`) — so the count can live inside `Reveal` with no change to the
`update(&mut self, Message, Instant) -> Effect` signature:

```rust
// in Reveal
in_flight: usize,

// at the end of update(), before returning:
//   in_flight += 1 for CreateSession | Respond | Cancel | Start
//   in_flight  = in_flight.saturating_sub(1) on every Message::Step

// the Cancelling arm becomes:
(State::Cancelling, Message::Step(_)) => {
    if self.in_flight == 0 {
        self.return_to_idle();
    }
    Effect::None
}
```

Test it with the six-step scenario above, asserting the machine is still `Cancelling`
after R1's reply and only reaches `Idle` after R2's. A generation/epoch tag on
`Message::Step` is the more general fix (and would also cover a hypothetical
future where more than one request can be in flight deliberately), but it needs
`main.rs::converse` to thread the tag through and is more change than v0.1 needs.

**Gotcha for the fixer:** do not "fix" this by cancelling the in-flight `respond` future.
`src/modules/reveal.rs:133-137` and `src/greetd.rs:39-43` both explain why that is worse: a
dropped `respond` future frees its plain-`String` copy of the password without zeroing it.

---

### M-1 — one Enter keypress both arms and confirms a power action

**must-fix**

> **Stage 10 status: fixed.** `power::Confirm::is_ripe`/`MIN_CONFIRM_GAP` (250 ms,
> `src/modules/power.rs`) gate `Reveal::activate_power`'s confirming arm
> (`src/modules/reveal.rs`). Covered by
> `tests::m1_one_enters_double_delivery_cannot_both_arm_and_confirm_a_power_action`
> (`src/modules/reveal.rs`) and the `power::tests` ripeness table
> (`src/modules/power.rs`).

**Where:** `src/modules/reveal.rs:1681-1687` (the doc comment that states the mechanism),
`:1694-1696` (`event_to_message` maps `Named::Enter` to `Message::Submitted`), `:1560`
(`username_field`'s `.on_submit(Message::Submitted)`), `:626`
(`(State::Selecting, Message::Submitted) => self.activate_focus(now)`), `:798`
(`FocusTarget::Power(action) => self.activate_power(action, now)`), `:1055-1071`
(`activate_power`).

The crate documents its own double-delivery, at `:1683-1687`:

> *"iced's `text_input` captures both, so `main.rs`'s listener deliberately ignores the
> event status … Enter therefore arrives twice while the field is focused (once here, once
> from the field's own `on_submit`); the second one lands in `Authenticating`, where every
> message is a no-op."*

That reasoning is correct for the password field and wrong for every other focus target
that can be reached while a text field still holds iced's focus. `Reveal` keeps two
independent notions of focus: its own ring (`self.focus`) and iced's widget focus.
`move_focus` (`:1160-1178`) hands iced's focus **to** the field when the ring lands on
`FocusTarget::Field`, but nothing ever takes it away — there is no `unfocus` operation
anywhere in the crate (`grep -rn 'operation::focus' src/` → one site, `main.rs:446`; there
is no `unfocus` site at all).

**Failure scenario (concrete):**

1. The greeter wakes with no tiles — `show_user_list #false`, or discovery has not resolved
   yet, or the user clicked "Not listed?". `wake` (`:747-754`) or `choose(Choice::NotListed)`
   (`:771-776`) opens the username field, sets `self.focus = FocusTarget::Field`, and
   returns `Effect::Focus(username_input_id())`. **iced's focus is now on that
   `text_input`, and stays there.**
2. The user presses Tab a few times. `move_focus` walks the ring
   `Field → Session(..) → Power(PowerOff)` (`focus::Layout::rows`,
   `src/modules/focus.rs:110-134`; the power row is always present per
   `reveal.rs:1188-1195`). Only the `Field` arm emits `Effect::Focus`, so **iced's focus is
   still on the username field.**
3. The user presses Enter **once**. Two messages are produced:
   - the global listener's `Message::Submitted` (`event_to_message`, `:1696`), and
   - the still-focused `text_input`'s `Message::Submitted` (`:1560`).
4. Both land in `(State::Selecting, Message::Submitted)` → `activate_focus` → `:798` →
   `activate_power(PowerOff, now)`, twice.
   - First call: `self.power_confirm` is `None`, so the `_` arm (`:1066-1069`) arms it.
   - Second call: `Some(confirm) if confirm.action == action && !confirm.is_expired(now)`
     (`:1062`) matches — the two `Instant::now()` values `main.rs:429` reads are
     microseconds apart, nowhere near `CONFIRM_WINDOW`'s 3 s — so it returns
     `Effect::Power(PowerOff)`.
5. `main.rs:489` runs `modules::power::execute(PowerOff)`. **The machine powers off with
   one keypress and no confirmation**, and with
   `contrib/polkit/50-saola-greeter.rules:24` granting
   `org.freedesktop.login1.power-off-multiple-sessions`, it takes any other user's logged-in
   session down with it.

The "Click again to shut down" caption (`:1393-1397`) does render for the intervening
frame, but the two messages are processed inside the same `update` batch — the user never
sees it.

None of the six power tests (`:2378-2564`) exercise this: every one of them delivers
`Message::PowerChosen` directly, never `Message::Submitted`, so the double-delivery path is
untested.

**Fix sketch for Stage 10.** A minimum gap between arming and confirming kills the
double-delivery without touching the deliberate two-click UX:

```rust
// src/modules/power.rs
/// The shortest gap between arming and confirming that counts as two
/// deliberate acts. Enter reaches `Reveal::update` twice for one keypress
/// (see modules::reveal's `event_to_message` doc comment), microseconds
/// apart; a human's second press is tens of milliseconds at the very least.
pub const MIN_CONFIRM_GAP: Duration = Duration::from_millis(250);

impl Confirm {
    pub fn is_ripe(&self, now: Instant) -> bool {
        now.duration_since(self.armed_at) >= MIN_CONFIRM_GAP
    }
}
```

then in `activate_power` (`reveal.rs:1062`):

```rust
Some(confirm)
    if confirm.action == action
        && confirm.is_ripe(now)
        && !confirm.is_expired(now) => { .. }
```

Test the exact scenario above: `Selecting` with `username_field_open`, ring on
`FocusTarget::Power(PowerOff)`, two `Message::Submitted` at the same `Instant`, assert
`Effect::None` both times and that `power_confirm` is still armed. Fix M-2 at the same
time; they share a root.

---

### M-2 — hover moves the keyboard focus ring onto a power button from any state

should-fix (do it with M-1)

> **Stage 10 status: fixed**, option (b) from the fix sketch. `Reveal::hovered:
> Option<PowerAction>` (`src/modules/reveal.rs`) now carries the caption-emphasis hover;
> `Message::PowerFocused`/`Message::PowerBlurred` write only that field, never
> `Self::focus`. Covered by
> `tests::m2_hovering_a_power_button_does_not_move_the_keyboard_focus_ring`
> (`src/modules/reveal.rs`).

**Where:** `src/modules/reveal.rs:572-574` (the `PowerFocused` arm, guarded only by
`state != State::Exiting`), `:1041-1045` (`focus_power` sets `self.focus` unconditionally),
`:1406` (`mouse_area(item).on_enter(Message::PowerFocused(action))`), `:626`, `:798`.

`focus_power` is documented as mirroring `Message::TileFocused` — "the pointer moves the
focus ring too, so the ring always agrees with what a click would do" (`:1451-1453`). For
tiles that is right, because the tile row is where the ring already is. For the power
cluster it is not: the cluster is drawn top-right, outside the centred stack, and the
pointer crosses it incidentally.

**Failure scenario:** the surface is `Selecting` with tiles up and the ring on the
preselected tile. The user moves the mouse toward the top of the screen (to reach the
battery readout, or just resting the hand) and the pointer crosses a power button:
`mouse_area::on_enter` fires → `PowerFocused` → `self.focus = FocusTarget::Power(..)`. The
pointer moves away; nothing moves the ring back — there is no `on_exit` handler. The user
looks back at the screen, presses Enter expecting to log in as the preselected user, and
instead arms a shutdown. A second Enter (the natural "that did nothing, try again")
executes it. Even without M-1's double-delivery, that is two keypresses to an unintended
power-off.

Note the guard on `:572-574` is `state != State::Exiting`, so this reaches the ring in
`Prompting`, `Authenticating`, `Delaying` and `Starting` too. In those states
`Message::Submitted` does not route through `activate_focus`, so the ring is merely wrong
rather than dangerous — but it also means the ring is left pointing at a power button when
the machine returns to `Selecting` via `abandon` (`:1023-1025` only reassigns `focus` when
tiles are drawn *and* the username field is closed).

**Fix sketch:** either (a) make `focus_power` only move the ring when the ring is already
in the power row, or when nothing else is focusable; or (b) keep hover for the *caption*
(`emphasized`, `:1392`) but stop it writing `self.focus`, giving the cluster a separate
`hovered: Option<PowerAction>` field; or (c) restrict `activate_focus`'s
`FocusTarget::Power` arm to a ring that arrived by `move_focus`. (b) is the smallest change
that preserves the visual behaviour §7 asks for.

---

### M-3 — `hand_off`'s failure returns abandon an authenticated greetd session without cancelling it

should-fix

> **Stage 10 status: fixed**, both parts. `hand_off`'s two failure returns now call
> `Reveal::cancel_with` (`src/modules/reveal.rs`) instead of `abandon`, so a
> `cancel_session` goes out. `GreeterConfig::parse` also warns and falls back to the
> default `session_command` when it is empty or all-whitespace
> (`read_session_command`, `src/config.rs`). Covered by
> `tests::an_out_of_range_selected_session_cancels_the_session_rather_than_starting`
> (`src/modules/reveal.rs`) and
> `config::tests::an_empty_session_command_falls_back_to_the_default_and_warns` /
> `a_whitespace_only_session_command_falls_back_to_the_default` (`src/config.rs`).

**Where:** `src/modules/reveal.rs:896-905`:

```rust
fn hand_off(&mut self, now: Instant) -> Effect {
    let Some(session) = self.sessions.sessions.get(self.selected_session) else {
        return self.abandon(NO_SESSION_COMMAND.to_string(), now);
    };
    if session.exec.is_empty() {
        return self.abandon(NO_SESSION_COMMAND.to_string(), now);
    }
```

Reached from `step_while_configuring` (`:847`) and `step_while_answering` (`:866`), i.e.
**after greetd has answered `success`** — the session is configured and authenticated.
`abandon` (`:1014-1034`) clears the local state and returns to `Selecting`, and returns
`Effect::None`: **no `cancel_session` is sent.** greetd is left holding a live, authenticated
session while the greeter behaves as if there is none.

The next thing the user does is pick a tile, which issues `create_session` on a connection
that already has a session under configuration. greetd answers that with
`ErrorType::Error` (`map_response`, `src/greetd.rs:187-190` → `Step::Unavailable`) →
`step_while_configuring`'s last arm (`:852`) → `abandon` again. **The greeter is stuck in
that loop until the process is restarted** — the "user locked out" failure mode.

**Reachability:** `selected_session` is clamped at construction (`:506-510`) and by the
`SessionChosen` guard (`:631`), so the first `else` is defensive. The second is live:
`greeter { session_command "" }`, or any all-whitespace value, makes
`session::default_list` return `List::default()` (`src/modules/session.rs:123-138`), so
`self.sessions.sessions` is empty and `hand_off` takes the first `else` on **every** login.
A config typo therefore produces a greeter where the *first* login authenticates
successfully, shows "No session command is configured.", and then refuses every subsequent
attempt with the same message for a different reason.

`tests::an_out_of_range_selected_session_abandons_rather_than_starting` (`:2636-2656`)
pins the transition but not the uncancelled session behind it.

**Fix sketch:** make both returns cancel. The cheapest shape that keeps `Effect` honest is a
message-carrying cancel:

```rust
Effect::Cancel,   // unchanged; `Cancelling` already routes any Step to Idle
```

with `hand_off` doing `self.message = Some(NO_SESSION_COMMAND.to_string()); return self.cancel();`
— except `cancel()` (`:1002-1010`) clears `self.message`, so either reorder it (set
`message` after `cancel()` returns) or add a `cancel_with(copy)` helper. Then have
`return_to_idle` preserve a message set this way, or accept that the copy shows for the
`Cancelling` frame only and surface the misconfiguration through the existing
backend-error line in `main.rs:566-573` instead. Either way the load-bearing change is
**one `Effect::Cancel` instead of `Effect::None`.**

Belt and braces: validate `session_command` at config-load time
(`src/config.rs:193-195`) and warn there, the way every other bad knob already does.

---

### M-4 — `Starting` and `Cancelling` are unbounded: a greetd that never replies strands the login

should-fix (or won't-fix with an explicit note in the README)

> **Stage 10 status: fixed.** Both states now tick (`Reveal::ticks`,
> `src/modules/reveal.rs`): `Cancelling` gives up after `CANCELLING_TIMEOUT` (5 s) and
> returns to `Idle`; `Starting` gives up after `STARTING_TIMEOUT` (30 s) and returns to
> `Selecting` with a message, never sending `cancel_session` and never touching
> `HANDED_OFF`. Covered by
> `tests::cancelling_times_out_and_returns_to_idle_if_no_reply_ever_arrives` and
> `tests::starting_times_out_and_returns_to_selecting_never_exiting`
> (`src/modules/reveal.rs`).

**Where:** `src/modules/reveal.rs:1289-1298`:

```rust
fn ticks(&self) -> bool {
    matches!(self.state,
        State::Selecting | State::Creating | State::Prompting | State::Authenticating)
}
fn counts_down(&self) -> bool { self.state == State::Delaying }
```

`Starting` and `Cancelling` are in neither set, so `Reveal::subscription` (`:1265-1284`)
arms no timer in either. Combined with:

- `(State::Starting, _) => Effect::None` (`:717`) — Escape is a deliberate no-op, correctly,
  because greetd's protocol forbids `cancel_session` after `start_session`;
- `(State::Cancelling, _) => Effect::None` (`:696`);
- `is_awake()` returning `true` for both (`:554-556`), so `main.rs` never folds back to the
  at-rest clock;

the result is that if greetd never answers a `start_session` or a `cancel_session`, the
greeter sits on "Starting niri…" (or on the account name with no field) **forever**, with no
key that does anything and no timeout. The clock keeps ticking so it does not look frozen;
it is simply inert. This is the same shape as saola-lockscreen's M-3, and the recovery is
the same: another VT plus `pkill`.

`Cancelling` is the more reachable of the two, because H-2 shows the machine leaves it on
the wrong reply — but a `cancel_session` sent on a socket that has gone quiet (no error, no
reply, TCP-style half-open on a unix socket after greetd is SIGSTOPped or wedged in PAM)
never comes back at all.

Note this is genuinely narrower than the lockscreen's version: `respond` is the call that
can block for minutes on a network PAM module, and `Authenticating` **is** in `ticks()`, so
that case is covered by `check_idle_or_cancel` (`:670`).

**Fix sketch:** add `Starting` and `Cancelling` to `ticks()` and give each a bounded
watchdog:

- `Cancelling` — after, say, 5 s with no reply, `return_to_idle()` anyway. The password is
  already zeroized by `cancel()` (`:1003`), and H-2's `in_flight` counter makes the late
  replies safe to drop.
- `Starting` — after, say, 30 s, set `self.message` to a "the login service did not
  respond" line and go to `Selecting` (**not** `Idle`, and **not** with a `cancel_session`,
  which the protocol forbids). Do not add an exit path here: H-1's `HANDED_OFF` flag must
  stay false on this route.

Whichever way Stage 10 goes, record the decision — the current silence is the part worth
fixing.

---

### L-1 — `round_trip`'s early return on a retired socket skips the password wipe

should-fix (three lines, and it removes a latent trap)

> **Stage 10 status: fixed.** `wipe` (`src/greetd.rs`) is now a named function called from
> both the early-return arm and the original post-write site. Covered by
> `tests::wipe_clears_a_post_auth_message_responses_password_copy`,
> `tests::wipe_leaves_every_other_request_untouched`, and
> `tests::a_response_to_a_retired_socket_is_reported_unavailable_without_panicking`
> (`src/greetd.rs`).

**Where:** `src/greetd.rs:196-219`:

```rust
async fn round_trip(socket: &Mutex<Option<UnixStream>>, mut request: Request) -> Step {
    let name = variant_name(&request);
    let mut guard = socket.lock().await;

    let Some(stream) = guard.as_mut() else {
        return Step::Unavailable(NOT_CONNECTED.to_string());   // <-- request dropped un-wiped
    };

    log_request(name);
    let written = request.write_to(stream).await;

    if let Request::PostAuthMessageResponse { response: Some(secret) } = &mut request {
        secret.zeroize();
    }
```

The comment above the `zeroize` is right about what it protects — *"This runs on the error
path too, which is the point: an early `return` must not be able to skip it"* — but the
early `return` at `:203` is **before** it, so a `PostAuthMessageResponse` that finds the
stream already retired drops its plain `String` copy of the password without wiping it.

**Reachability:** I traced it and could not reach it through the current state machine.
`*guard = None` is set only at `:225` and `:233`, i.e. after a transport error, which the
reveal machine turns into `Step::Unavailable` → `abandon` → `Selecting` (`:852`, `:873`).
From `Selecting` the only next backend call is `create_session`, which carries no password,
and it will itself hit the `None` guard and abandon again. So a password-bearing `respond`
after retirement is not currently reachable. It becomes reachable the moment anything else
retires the stream, or the `Selecting` recovery path changes.

**Fix sketch:** wipe before the guard, not after the write.

```rust
async fn round_trip(socket: &Mutex<Option<UnixStream>>, mut request: Request) -> Step {
    let name = variant_name(&request);
    let mut guard = socket.lock().await;

    let Some(stream) = guard.as_mut() else {
        wipe(&mut request);
        return Step::Unavailable(NOT_CONNECTED.to_string());
    };
    ...
```

with a tiny `fn wipe(request: &mut Request)` holding the existing `if let`, so there is one
named place doing it and both call sites are greppable. A unit test can assert it by
calling `round_trip` against a `Mutex::new(None)` — the behaviour is not observable from
outside, so the test is really a regression guard on the shape.

---

### L-2 — pre-auth image decode of user-controlled bytes, behind an unbounded `std::fs::read`

should-fix (the cap belongs here; the read belongs upstream)

> **Stage 10 status: fixed (greeter half); upstream half deferred.** `decode_avatar`
> (`src/modules/users.rs`) now decodes through `image::ImageReader` with explicit
> `Limits` (`AVATAR_DECODE_MAX_DIMENSION` = 8192 px,
> `AVATAR_DECODE_MAX_ALLOC_BYTES` = 64 MiB), keeping the existing zero-dimension check.
> Covered by `tests::an_avatar_wider_than_the_decode_dimension_cap_is_rejected` and
> `tests::an_avatar_over_the_decode_allocation_cap_is_rejected` (`src/modules/users.rs`).
> The upstream half — `saola-theme`'s `Avatar::resolve` doing an unbounded
> `std::fs::read` — is **not fixed here**: this repo cannot change `saola-theme`. Message
> the `saola-theme` session with this finding (it affects saola-lockscreen too).

**Where:** `src/modules/users.rs:405-411` (`to_user` → `Avatar::resolve`), `:446-463`
(`decode_avatar`), and `saola-theme-v0.13.0`'s
`crates/saola-theme/src/avatar.rs:97-100`:

```rust
for candidate in avatar_candidates(configured, home) {
    let handle = std::fs::read(&candidate).ok().and_then(|bytes| decode(&bytes));
```

The candidates are the AccountsService `IconFile` and `<home>/.face`
(`avatar.rs:129-138`). Both are, in the general case, **bytes an unprivileged user chose**,
read and decoded by the greeter **before anyone authenticates**. `std::fs::read` has no
size cap, so a large `~/.face` is read into the greeter's address space in full before the
decoder ever sees it.

**Mitigations I verified rather than assumed** — they are why this is Low and not High:

- `image::load_from_memory` (`image-0.25.10/src/images/dynimage.rs:1676-1680`) goes through
  `ImageReader::new`, which uses `Limits::default()`, and
  `image-0.25.10/src/io/limits.rs:49-57` sets `max_alloc: Some(512 * 1024 * 1024)`. A
  decompression bomb therefore *errors* rather than allocating unbounded — but 512 MiB per
  avatar, times one per listed account, is still a generous budget on a login screen, and
  `max_image_width`/`max_image_height` are both `None`.
- `/etc/login.defs` on this machine sets `HOME_MODE 0700`, and `/home/jordan` is
  `drwx------`. The `greeter` user therefore cannot read `~/.face` at all on a stock Arch
  install; `std::fs::read` fails and the candidate is skipped. The exposure needs a user who
  has widened their home directory's mode — common enough (shared hosts, `~/public_html`)
  to be worth closing.
- accounts-daemon is inactive here, so `Row::icon_file` is always `None` on the live path
  (`parse_passwd_line`, `:353-362`) and `~/.face` is the only candidate today.
- Every decoder in the tree is pure Rust (`image`, `png`, `zune-jpeg`, `gif`,
  `tiny-skia`/`resvg`) and `grep -rn 'unsafe' src/` returns nothing in this crate, so the
  failure mode is resource exhaustion or a panic, not memory corruption.

A panic inside the decoder would be the worse outcome: `discover` runs as a `Task` on iced's
executor (`main.rs:305-308`), and a panicking task strands or kills the greeter — which
`contrib/niri-greeter.kdl:8`'s `sh -c "saola-greeter; niri msg action quit"` turns into a
greetd session restart loop.

**Fix sketch for Stage 10 (greeter half):** stop using `image::load_from_memory` and set
explicit limits in `decode_avatar`:

```rust
fn decode_avatar(bytes: &[u8]) -> Option<Handle> {
    // A login surface decodes bytes an unprivileged user chose, before
    // anyone has authenticated — cap the decode explicitly rather than
    // inheriting image's 512 MiB default. See docs/REVIEW-v0.1.md L-2.
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);

    let image = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format().ok()?;
    let mut image = image;
    image.limits(limits);
    let image = image.decode().ok()?;
    ...
```

**Upstream half:** the unbounded `std::fs::read` is in `saola-theme`'s `Avatar::resolve`
and cannot be fixed from here. Per this repo's convention, message the `saola-theme`
session: `resolve` should either take a byte cap and `stat` the candidate first, or hand the
decoder a `&Path` and let the consumer do the bounded read. saola-lockscreen has the same
exposure through the same function; note that when you file it.

---

### L-3 — the caps-lock heuristic misfires for caseless alphabetic scripts and never clears

should-fix (one line)

> **Stage 10 status: fixed.** `next_caps` (`src/modules/keyboard.rs`) now requires
> `ch.is_uppercase() || ch.is_lowercase()` instead of `ch.is_alphabetic()`. Covered by
> `tests::a_hebrew_letter_leaves_the_guess_exactly_as_it_was` and
> `tests::a_han_character_leaves_the_guess_exactly_as_it_was` (`src/modules/keyboard.rs`).

**Where:** `src/modules/keyboard.rs:192-201`:

```rust
Key::Character(text) => match text.chars().next() {
    Some(ch) if ch.is_alphabetic() => ch.is_uppercase() != modifiers.shift(),
    _ => current,
},
```

PLAN.md's Stage 6 bullet 3 specifies exactly this formula, and it is right for cased
scripts. It is wrong for `char`s that are alphabetic but have no case — Hebrew, Arabic,
Devanagari, Thai, Han, Hiragana/Katakana. For those, `ch.is_uppercase()` is always `false`,
so the expression reduces to `!modifiers.shift()`:

- typing without Shift → `caps = true`. **"Caps Lock on" appears the instant the user types
  their first character**, on any of those layouts.
- typing with Shift → `caps = false`.

And because only a cased character or a physical `CapsLock` press can change the guess back
(`:193-199`), the wrong indicator persists for the whole login. On a login surface, an
indicator that lies about the keyboard is worse than no indicator: it invites the user to
press Caps Lock, which then actually is on.

The four-case table in `tests::CAPS_TABLE` covers only ASCII letters, so nothing catches it.

**Fix sketch:** require the character to be *cased*, not merely alphabetic:

```rust
Some(ch) if ch.is_uppercase() || ch.is_lowercase() => ch.is_uppercase() != modifiers.shift(),
_ => current,
```

`char::is_uppercase`/`is_lowercase` are the Unicode `Uppercase`/`Lowercase` properties, so
a caseless letter now falls through to `current` — the same "nothing to learn from this
event" answer digits and function keys already get. Add rows to `CAPS_TABLE` for a Hebrew
and a Han character with and without Shift.

---

### L-4 — the state file's "atomic" write is observer-atomic only

won't-fix (record it; the claim in the doc comment should be narrowed)

> **Stage 10 status: won't-fix, recorded.** See `CHANGELOG.md`'s "Known limitations".

**Where:** `src/state_file.rs:118-123` and `src/wallpaper.rs:233-239`.

```rust
std::fs::write(&tmp, render(state))?;
std::fs::rename(&tmp, &path)
```

Two narrow inaccuracies in `state_file.rs:43-53`'s "Why `write` is atomic" section:

- There is no `File::sync_all` before the rename and no directory `fsync` after it, so on a
  power loss the rename can be durable while the data is not — the classic ext4/`data=writeback`
  shape. The claim "`state.kdl` itself is never observed half-written" is true for a
  concurrent *reader* and not for a crash. Since `read` degrades to `State::default()` for
  anything unparseable (`:83-88`), the consequence is one boot with no memory of the last
  session — exactly the "self-healing condition" the module already tolerates. Not worth
  the two `sync_all` calls; worth two words in the doc comment.
- Both files are created by `std::fs::write` with mode `0o666 & !umask`, i.e. `0644` under
  greetd's default umask. That is fine only because
  `contrib/tmpfiles.d/saola-greeter.conf:19` makes the containing directory `0750
  greeter greeter`. If `state_dir` is ever pointed somewhere world-readable by config, the
  wallpaper cache and `last-user` become world-readable with it. Neither is a secret;
  recorded so the coupling is visible.

---

### L-5 — `fake-greetd`'s dev-tooling edges

won't-fix (dev tooling, never shipped — but say so in the README's dev-loop section)

> **Stage 10 status: won't-fix, recorded.** See `CHANGELOG.md`'s "Known limitations".

**Where:** `src/bin/fake-greetd.rs:31-41`, `src/fake_server.rs:280` (`--password`),
`:321-324` (`is_real_greetd_socket`), `:331-341` (`bind`).

- `--password PW` is an argv entry, so the fixture password is visible in `ps` to every
  user on the machine for the life of the fake server. Fine for `hunter2`; a trap if anyone
  ever passes a real password to it.
- `bind` creates the unix socket with the process umask (`0755` typically), so any local
  user can connect to a running `fake-greetd` and drive its scripted conversation. It is
  scripted output only — it holds no secret and grants nothing — but it is an open door
  during a dev session.
- `is_real_greetd_socket` (`:321-324`) is a string-prefix test on
  `path.to_string_lossy()`, deliberately (the doc comment explains why `Path::starts_with`
  would not work). It therefore does not canonicalise: `GREETD_SOCK=/run/../run/greetd.sock`,
  a relative path, or a symlink pointing at the real socket all evade the guard. The
  subsequent `bind` would fail with `EADDRINUSE` against a live greetd, so the worst case
  is a confusing error rather than a hijacked socket — but the guard is advertised as the
  thing standing between a developer and "the single worst mistake available here".
  `std::fs::canonicalize(path.parent())` before the comparison would close it.

Verified clean alongside these: **the fake server never logs or prints an answer.**
`serve_connection`'s `PostAuthMessageResponse` arm (`:385`) passes `response.as_deref()`
straight to `session.advance` with no `eprintln!`, and the comment at `:382-384` states the
rule. `start_session`'s `println!` (`:387`) prints `cmd`/`env` only. The only other
user-derived thing printed anywhere is the username in `create_session` (`:378`).

---

### D-1 — 26 duplicated crates, all transitive

won't-fix

> **Stage 10 status: won't-fix, recorded.** See `CHANGELOG.md`'s "Known limitations".

`cargo tree -e normal -d --depth 0` reports 26 crates present at two (or three) versions:
`bitflags` 1.3.2/2.13.1, `calloop` 0.13/0.14.4, `calloop-wayland-source` 0.3/0.4.1,
`foldhash`, `font-types`, `gif` 0.13/0.14.2, `hashbrown` 0.15/0.16/0.17, `indexmap`,
`kurbo`, `linux-raw-sys`, `miniz_oxide`, `png` 0.17.16/0.18.1, `read-fonts`, `rustc-hash`,
`rustix` 0.38.44/1.1.4, `skrifa`, `smithay-client-toolkit` 0.19.2/0.20.0, `syn` 2/3,
`thiserror` 1.0.69/2.0.20, `toml_datetime`, `toml_parser`, `unicode-width`, `winnow`,
`zune-core`, `zune-jpeg` 0.4.21/0.5.15.

I traced every one that matters to this crate's threat model:

- **`png` 0.17.16 and `zune-jpeg` 0.4.21** are the older halves of the two image decoders,
  reached only through `tiny-skia 0.11.4` ← `iced_tiny_skia`/`resvg`/`sctk-adwaita`. The
  *avatar and wallpaper* decode path goes through `image 0.25.10`, which uses the newer
  `png 0.18.1`/`zune-jpeg 0.5.15`. So L-2's user-controlled bytes do **not** reach the older
  decoders; `tiny-skia`'s copies are for the software-rendering fallback and window
  decorations.
- **`bitflags 1.3.2`, `rustix 0.38.44`, `thiserror 1.0.69`** are legacy-major transitives
  under `png 0.17` / `calloop 0.13` / assorted; none is under this crate's direct control.
- Nothing in `saola-greeter`'s own `[dependencies]` pins an old major.

There is nothing actionable here without upgrading `iced`, which is out of scope for v0.1.
Recorded so the next reviewer does not re-derive it.

### D-2 — no advisory database was consulted

**This is a gap in the review, not a finding.** `cargo-audit` is not installed
(`cargo audit --version` → *"no such command: audit"*), this stage may not install anything,
and it has no network. `cargo tree` tells you which versions are present; it cannot tell you
whether any of them is subject to a RUSTSEC advisory.

**Stage 10 (or Jordan) should run, once, with network:**

```bash
cargo install cargo-audit --locked   # or: pacman -S cargo-audit
cargo audit
cargo audit --deny warnings          # unmaintained crates as well as vulns
```

and record the output. Two candidates I would expect it to flag as *unmaintained* rather
than vulnerable, from knowledge rather than measurement: `bitflags 1.x` (superseded,
maintained only for compatibility) and `rustc-hash 1.1.0`. Both are transitive; treat that
expectation as advisory until the tool actually runs.

> **Stage 10 status: run.** `cargo install cargo-audit --locked` succeeded (network was
> available); `cargo audit` scanned 513 crate dependencies against the RustSec advisory
> database (1239 advisories loaded) and found **no vulnerability**. `cargo audit --deny
> warnings` reports four warnings, none matching this review's guesses:
>
> | Crate | Version | Kind | Reached via |
> |---|---|---|---|
> | `paste` | 1.0.15 | unmaintained (RUSTSEC-2024-0436) | `image` → `exr` → `pulp` |
> | `rustybuzz` | 0.20.1 | unmaintained (RUSTSEC-2026-0206) | `iced_tiny_skia`/`resvg` → `usvg` |
> | `ttf-parser` | 0.25.1 | unmaintained (RUSTSEC-2026-0192) | `iced_wgpu` → `cosmic-text` → `fontdb` |
> | `lru` | 0.16.4 | unsound: `LruCache::pop()` lacks panic safety (RUSTSEC-2026-0253) | `iced_wgpu` → `cryoglyph` |
>
> All four are transitive through `iced`'s own rendering/text stack, not through this
> crate's own `[dependencies]`, and none sits on the avatar/wallpaper decode path L-2
> covers. Recorded in `CHANGELOG.md`'s "Known limitations".

---

### Info

**I-1 — the exit code has no consumer today.** `contrib/niri-greeter.kdl:8` is
`spawn-at-startup "sh" "-c" "saola-greeter; niri msg action quit --skip-confirmation"`. The
`;` means the quit runs regardless of the greeter's status, and nothing reads `$?`. That is
why H-1 has no *live* consequence yet — and it is also why H-1 is worth fixing now, before
anything starts reading it. A second consequence of the same line: any non-zero exit
(a wgpu init failure, a panic) also quits niri, which ends the greetd session, which greetd
restarts — a fast crash loop with a black screen and no message. If Stage 10 changes the `;`
to `&&`, it must fix H-1 first.

**I-2 — uncontrollable password copies.** Four, three of them already documented at
`src/greetd.rs:29-44`:

1. `iced_widget::text_input` builds a `Value` (a `Vec<char>`) from
   `self.password.displayable()` (`reveal.rs:1582`) on every frame; that vector is not
   zeroized when it is dropped.
2. `modules::keyboard::Message::KeyEvent` carries the raw `iced::keyboard::Key` for **every**
   keystroke including password characters (`keyboard.rs:88-91`, and `main.rs:659-668`'s
   second listener). `Key::Character` holds a `SmolStr`; it is not zeroized. The `Debug` impl
   redacts it (`keyboard.rs:104-113`), which is the part that matters, but the bytes exist.
3. `serde_json::to_vec`'s buffer inside `greetd_ipc`'s `Request::write_to`.
4. The kernel's socket buffer, which is greetd's and the kernel's problem.

None is fixable without forking a dependency. Recorded, not actionable.

**I-3 — `iced_debug`'s message formatting is compiled out in this build.** The redacting
`Debug` impls on `main::Message` (`main.rs:758-779`), `reveal::Message` (`:288-312`),
`reveal::Effect` (`:363-377`), `keyboard::Message` (`keyboard.rs:104-113`),
`backend::Password` (`backend.rs:87-92`), `users::User`/`Roster` (`users.rs:93-121`) and
`GreetdBackend` (`greetd.rs:91-95`) are all correct, and I checked whether anything actually
calls them: `iced_debug-0.14.0/src/lib.rs:129` gates the real `internal` module (whose
`update(message: &impl Debug)` at `:198` does `format!("{message:?}")` and ships it to a
beacon client) behind `#[cfg(all(feature = "enable", not(target_arch = "wasm32")))]`. That
feature is **not** in this build's enabled set — `cargo tree -e normal -i iced_beacon`
reports the package is not in the graph at all. So no `Message` is formatted at runtime
today. **Keep every one of those impls anyway**: they are what makes `iced`'s `debug`
feature safe to turn on for troubleshooting, which is exactly when someone will turn it on.

**I-4 — indexing on a runtime path in `decode_cache`.** `src/wallpaper.rs:206, 209, 213,
214` index `header[..8]`, `header[8..16]`, `header[16..20]`, `header[20..24]`.
`CLAUDE.md` bans indexing on runtime paths. These are provably in range: `header` comes from
`bytes.get(..CACHE_HEADER_LEN)?` at `:205`, so it is exactly 24 bytes long or the function
has already returned. `bytes.len() - CACHE_HEADER_LEN` at `:221` cannot underflow for the
same reason. Left alone deliberately; naming it here so the next reader does not have to
re-derive the proof. (Nothing else in the crate indexes on a runtime path — see "Checked and
found clean".)

> **Stage 10 status (I-1, I-2, I-3, I-4): won't-fix, recorded.** See `CHANGELOG.md`'s
> "Known limitations".

**I-5 — `hide_users` is a display filter, not access control.** `passes`
(`src/modules/users.rs:369-383`) removes hidden accounts from the tile strip, and the
uid/shell/`SystemAccount`/`Locked` filter does the same. None of it constrains what
`Reveal::start_conversation` will send: typing any username into the "Not listed?" field
(`activate_focus`, `:786-797`) sends it straight to `create_session`, hidden or not, out of
uid range or not, `nologin` shell or not. **This is correct** — greetd and PAM are the
authority on who may log in, and a greeter that second-guesses them would only produce
lockouts it cannot explain. But `README.md:226-228` describes `hide_users` as "usernames to
leave off the tile list" without saying that a hidden user can still log in by typing their
name, and someone will read it as a security control. **Stage 10 should add one sentence to
the README** saying `hide_users` and `show_user_list` change what is shown, never who may
log in. That is the only change this item wants.

> **Stage 10 status: fixed (docs only).** `README.md`'s `hide_users` paragraph now says
> `hide_users`/`show_user_list` control the tile list only, and that a hidden user can
> still log in through the "Not listed?" field.

**I-6 — the polkit rule's scope.** `contrib/polkit/50-saola-greeter.rules:21-34` grants
`subject.user == "greeter"` six `org.freedesktop.login1` actions —
`{power-off,reboot,suspend}` and their `-multiple-sessions` variants — as an unconditional
`polkit.Result.YES`, with no `subject.local`, `subject.active` or session check. Two
consequences worth recording:

1. The grant is to the **user**, not to this process. Any process running as `greeter`
   inherits it. On a stock greetd install nothing else runs as `greeter`, so the practical
   scope is this greeter — but that is a property of the deployment, not of the rule.
2. `-multiple-sessions` means someone at the greeter can power off a machine with other
   users' sessions (and unsaved work) running. That is deliberate — it is what a physical
   console button does, and what the stock `org.freedesktop.login1` policy allows an active
   local user anyway — and it is what M-1 turns into a one-keypress action.

Tightening it with `subject.active` is possible but would need testing against a real
greetd session, which nothing in this repo may do. Leave it; make sure M-1 is fixed.

The rule is installed by `contrib/aur/PKGBUILD:76-77`, so installing the package grants
those actions to `greeter` whether or not saola-greeter is ever configured as the greeter.
Worth one line in the README's install section.

> **Stage 10 status: fixed (docs only).** `README.md`'s polkit-install paragraph now says
> the rule grants control to the `greeter` user itself, and its AUR-packaging paragraph
> now says the package installs that rule regardless of whether saola-greeter is
> configured as the greeter.

**I-7 — `.desktop` `Exec` field codes are not stripped.** `parse_desktop`
(`src/modules/session.rs:214-219`) whitespace-splits `Exec` and passes every token to
`Effect::Start`'s `cmd`, so a `wayland-sessions` entry containing `%U`, `%f` or `%k` hands
that literal to greetd as an argv element. The limitation is documented at `:180-186` and
only applies with `show_sessions #true` (default `false`), and the files live in
root-owned `/usr/share/wayland-sessions`, so this is a functional gap rather than a
security one. Recorded; a one-line `.filter(|t| !t.starts_with('%'))` would close it if
Stage 10 has the appetite.

> **Stage 10 status: won't-fix, recorded.** See `CHANGELOG.md`'s "Known limitations".

**I-8 — `fake-greetd` exits 0 on `--help`.** `src/bin/fake-greetd.rs:33-36` returns from
`main` after printing usage, which is exit 0. It is a separate binary, it is dev tooling,
and it is **not** compiled into the greeter: `src/main.rs:179-180` gates
`mod fake_server` behind `#[cfg(test)]`, and `src/bin/fake-greetd.rs:22-23` pulls the same
file in via `#[path]` for its own binary only. The shipped greeter carries no scripted-auth
code. The `fake-greetd` binary also has its own `#[tokio::main(flavor = "current_thread")]`
runtime (`:29`) — that is a second *process*, not a second runtime inside the greeter, so
`CLAUDE.md`'s one-runtime rule is intact.

> **Stage 10 status: won't-fix, recorded.** See `CHANGELOG.md`'s "Known limitations".

---

## Checked and found clean

Absence of a finding below means the item was actually examined, with the evidence named.

**Exit reachability (audit item 1) — clean as a state-machine property; see H-1 for the
process-level hole.**

- `grep -rn 'iced::exit\|process::exit\|ExitCode\|process::abort' src/` → **one**
  `iced::exit()` in the greeter (`src/main.rs:507`) and four `std::process::exit` calls, all
  in `src/bin/fake-greetd.rs` (`:39`, `:46`, `:56` → 2; `:63` → 1), which is a separate
  binary that never ships in the greeter (I-8).
- `grep -rn 'Effect::Exit' src/` → three code sites: the enum declaration
  (`reveal.rs:356`), **one** producer (`reveal.rs:709-712`, the
  `(State::Starting, Message::Step(Step::Success))` arm), and **one** consumer
  (`main.rs:507`). The rest are the `Debug` arm (`:374`), the test harness's early return
  (`:1808`) and the cross-product test (`:2814`). No other arm constructs it.
- The producer is reachable only from `State::Starting`, which is set in exactly one place
  (`hand_off`, `reveal.rs:915`), which is reached only from `step_while_configuring`
  (`:847`) and `step_while_answering` (`:866`) on a `Step::Success` — i.e. only after greetd
  answered `success` to a `create_session`/`respond`. H-2 is the one way to reach it on a
  reply that belonged to something else; nothing else does.
- `tests::exit_is_produced_by_exactly_one_state_and_message` (`reveal.rs:2799-2827`) is not
  a name I trusted — I read it. It walks `every_state()` × `every_message()` (`:2841-2905`),
  collects every pair that yields `Effect::Exit`, and asserts the set is exactly
  `Starting + Step(Success)`. `tests::no_state_and_message_pair_panics` (`:2828`) walks the
  same cross product.
- `Reveal::update`'s match arms were checked for order-shadowing: the four guarded power
  arms (`:572-583`) sit first and each carries `if state != State::Exiting`, so they cannot
  swallow the `Starting`/`Exiting` arms below; `(State::Starting, Message::Step(Step::Success))`
  (`:709`) sits **before** `(State::Starting, Message::Step(step))` (`:713`) and
  `(State::Starting, _)` (`:717`), so the exit edge cannot be shadowed; `(State::Exiting, _)`
  (`:723`) is terminal.
- `grep -n 'self.state =' src/modules/reveal.rs` → nine assignments, all inside `update` or
  its own transition helpers in the same file. Nothing outside the module can move the
  machine.
- `exit_on_close_request: false` (`main.rs:204`) genuinely closes the
  `CloseRequested → window::Action::Close → Ok(())` route: verified at
  `iced_winit-0.14.0/src/lib.rs:1084-1088`, which guards the whole thing on
  `window.exit_on_close_request`. And the `WindowEvent::Destroyed` route that *bypasses*
  that flag (`:1043-1055`) cannot fire, because winit emits `Destroyed` only from
  `impl Drop for Window` (`winit .../wayland/window/mod.rs:718-722`) and
  `grep -rn 'window::close' src/` is empty.

**`Step` handling in every state (audit item 2) — clean apart from H-2 and M-3.**

- Every state has an explicit `Message::Step` arm or a documented catch-all: `Idle` →
  `ignore_step` (`:600`), `Selecting` → `ignore_step` (`:637`), `Creating` →
  `step_while_configuring` (`:641`), `Prompting` → `ignore_step` (`:664`, correct: nothing
  is in flight there), `Authenticating` → `step_while_answering` (`:668`), `Delaying` →
  `ignore_step` (`:682`), `Cancelling` → drop-and-idle (`:692`), `Starting` → the exit edge
  then `start_failed` (`:709`, `:713`), `Exiting` → `Effect::None` (`:723`).
- `step_while_configuring` (`:837-854`) and `step_while_answering` (`:857-875`) each match
  all six `Step` variants exhaustively. `start_failed` (`:932-943`) matches all six and
  treats a `Prompt` as a refusal, which is the safe reading.
- **Duplicate `Step::Success` in `Starting` cannot double-exit**: the first one sets
  `State::Exiting` (`:710`) and every later message hits `(State::Exiting, _)`.
- **Duplicate submissions cannot produce a second `respond`**: `submit` (`:821-834`) is
  reachable only from `(State::Prompting, Message::Submitted)` (`:655`) and its first act is
  to move to `Authenticating`, where `(State::Authenticating, _) => Effect::None` (`:676`)
  refuses everything. `answer_field` (`:1566-1597`) also disables the widget via
  `on_input_maybe`/`on_submit_maybe`, so the guarantee holds in both the machine and the
  view — `tests::submitting_while_authenticating_is_a_no_op` (`:2302`) pins the former.
- `Effect::Respond(Some(..))` has exactly one producer (`submit`, `:833`) and it uses
  `std::mem::take` (`:829`), so the struct genuinely holds no secret while a response is in
  flight — `tests::the_password_buffer_is_empty_after_respond` (`:1882`) asserts it.
- Empty submissions never reach greetd: `submit` returns early on
  `self.password.is_empty()` (`:823-826`) and `activate_focus` does the same for an empty
  username (`:787-795`), both with the `pam_faillock`-budget reasoning spelled out. Tests at
  `:1913` and `:3024`.
- Stale indices cannot address the wrong account: `TileFocused` (`:611-619`), `TileChosen`
  → `choose`'s `users.get(index)` (`:761-770`), `SessionChosen` (`:627-636`),
  `activate_focus`'s `Session` arm (`:803-808`) and `hand_off`'s
  `sessions.get(selected_session)` (`:900`) are all bounds-checked with `get`/`<`, never
  indexed.

**Secret hygiene (audit item 3) — clean apart from L-1.**

- `Password` is `Zeroizing<String>` (`backend.rs:42`) with a hand-written `Debug` that
  prints `Password(<redacted>)` and deliberately not even the length (`:87-92`). Two
  accessors, `expose()` and `displayable()` (`:62-74`), both `pub(crate)`;
  `grep -rn '\.expose()\|\.displayable()' src/` → exactly two non-test call sites,
  `greetd.rs:249` (build the wire request) and `reveal.rs:1582` (the masked field).
- Every replacement of the buffer zeroizes the old one by dropping it: `clear_secret`
  (`:1116-1118`) is called from `wake` (`:733`), `ask` (`:879`), `hand_off` (`:913`),
  `fail` (`:950`), `cancel` (`:1003`), `abandon` (`:1015`) and `return_to_idle` (`:1100`);
  the `Prompting`/`Changed` arm assigns over it (`:650`). I walked every path back to `Idle`
  and every failure path — Escape (`:605`, `:642`, `:657`, `:669`, `:680`), the idle
  timeout (`:1126-1140`), `Step::Failed` (`:872`), `Step::Unavailable` (`:873`), a failed
  start (`:932`) — and each one lands in one of those seven helpers.
- `greetd.rs` logs request **variant names** only: `log_request` (`:146-148`) takes the
  `&'static str` from `variant_name` (`:137-144`), and the two error lines (`:222`, `:232`)
  print `error_kind` (`:151-157`), which is also a `&'static str` with no payload. There is
  no other `eprintln!` in that file. `reveal.rs`'s only log line (`ignore_step`, `:1151-1158`)
  prints `step_kind` plus the state — no payload either.
- `grep -n 'eprintln!\|println!' src/*.rs src/modules/*.rs` → 13 non-doc-comment sites, and
  I read every one. None prints a password. Three print a username (`users.rs:255`, `:414`,
  and the fake server's `:378`), which is unavoidable for a login service and is what greetd
  itself logs anyway. The rest print file paths and error kinds.
- `main::Message`'s `Debug` (`:758-779`) is hand-written and delegates to
  `reveal::Message`'s (`:288-312`) and `keyboard::Message`'s (`keyboard.rs:104-113`), both of
  which redact. `Effect`'s (`:363-377`) redacts `Respond(Some(_))`.
  `Message::UsernameChanged(_)` prints only `"UsernameChanged(..)"` — user input, not a
  secret, kept out of the journal anyway (`:299-300`).
- Nothing else in the tree can carry a password: `Step` derives `Debug` and every string in
  it comes from greetd (`backend.rs:107-115` states it; `map_response`, `greetd.rs:160-192`,
  confirms every payload originates in a `Response`).
- The test-only `FakeBackend::Call::Respond { secret: bool }` (`backend.rs:200-206`) records
  only whether a password was supplied, and
  `tests::fake_backend_records_calls_without_the_password` (`:398`) asserts the call log
  contains no password bytes. `tests::password_debug_is_redacted` (`:291`) and
  `tests::debug_of_a_derived_type_holding_a_password_is_redacted` (`:298`) cover the derive
  trap.
- The fake server never prints an answer — see L-5's closing paragraph.
- `Message::Woke` carries no key content: `event_to_message`'s catch-all (`reveal.rs:1708`)
  drops the key, and `tests::the_wake_message_carries_no_key_content` (`:3205`) pins it.
  The caps-lock listener that *does* see key content is a separate message type with its own
  redacting `Debug` (I-2, point 2).

**Panic surface (audit item 4) — clean.**

- `cargo clippy --all-targets -- -D warnings -D clippy::unwrap_used -D clippy::expect_used`
  exits 0.
- A per-file scan for `.unwrap()`, `.expect(`, `panic!`, `unreachable!`, `todo!`,
  `unimplemented!` across `src/*.rs`, `src/modules/*.rs`, `src/bin/*.rs` gives 55 hits, and I
  checked every one against its file's `mod tests` line number: **all 55 are inside a
  `#[cfg(test)] mod tests`** except `reveal.rs:1323`, which is the word `unreachable!`
  appearing inside a doc comment ("an empty column is the total-function answer rather than
  an `unreachable!`"), not a macro call.
- `as` casts: five in the whole tree (`clock.rs:89` `second() as u64` — widening;
  `wallpaper.rs:218-219` `u32 as usize` — widening on any supported target and guarded by
  `checked_mul` immediately after; `fake_server.rs:929` and `reveal.rs:1746` — both test
  code). **No `as` cast on a uid anywhere.** `users.rs:254` uses `u32::try_from(user.uid())`
  and *skips* the row on failure, with the reasoning in the proxy's doc comment
  (`:204-208`); `parse_passwd_line` parses the uid with `uid.parse::<u32>().ok()?`
  (`:335`), skipping malformed lines rather than defaulting them into range.
- Indexing on runtime paths: four sites, all in `decode_cache` and all provably in range —
  see I-4. Everything else uses `.get()`.
- `grep -rn 'unsafe' src/` → nothing.
- Integer arithmetic: `failures.saturating_add(1)` (`:947`), `wallpaper_warmup.saturating_sub(1)`
  (`main.rs:391`), `deadline.saturating_duration_since(now)` (`:979`),
  `now_unix.checked_sub(started)` (`:1655`), `(width as usize).checked_mul(..)?` twice
  (`wallpaper.rs:218-220`), `(index + len - 1) % len` with the underflow comment
  (`focus.rs:187-192`). No unguarded subtraction on a runtime path.
- Degradation paths I read individually: a missing/unreadable/unparseable config →
  defaults with one warning (`config.rs:151-170`); a missing/garbage state file →
  `State::default()` silently (`state_file.rs:83-109`); an unreadable/undecodable/
  zero-dimension wallpaper → `None` → ink (`wallpaper.rs:104-166`); an unreadable
  `/etc/passwd` → empty roster (`users.rs:302-310`); a malformed passwd line → skipped
  (`:326-363`); no `$GREETD_SOCK` → an `Err` rendered under the clock, never an exit
  (`main.rs:24-35`, `greetd.rs:123-133`); no `$NIRI_SOCKET` → the layout indicator stays
  hidden (`keyboard.rs:207-210`, `:235-239`); an absent D-Bus → the passwd fallback
  (`users.rs:160-174`) and a silent battery (`battery.rs`).
- No recursion anywhere. The two unbounded reads are the wallpaper (root-configured) and
  the avatar (L-2).

**Privilege surface (audit item 5) — clean apart from L-2 and L-4, with I-5/I-6 recorded.**

- `contrib/tmpfiles.d/saola-greeter.conf:19` is `d /var/lib/saola-greeter 0750 greeter
  greeter -`. `d` re-enforces mode and ownership on every `systemd-tmpfiles --create`, so a
  stray `chmod` self-heals. The crate never creates the directory itself
  (`grep -rn 'create_dir' src/` → test helpers only) and never `chmod`s anything.
- The wallpaper cache is written **inside** that directory (`wallpaper.rs:120`,
  `state_dir.join("wallpaper.rgba")`), by the greeter, as `greeter`. A failed write is
  silent by design (`:228-239`) and costs only a re-decode next boot.
- **No path in the crate touches `$HOME` or any XDG variable.** `grep -rn 'HOME\|XDG_'
  src/` → three hits, all of them the `XDG_SESSION_TYPE`/`XDG_CURRENT_DESKTOP` strings this
  crate *sends to greetd* (`reveal.rs:907-910`) plus `session.rs`'s doc comment.
  `config.rs:218-232` explicitly has no `$HOME`/XDG rung and says why. This matters: the
  greeter's home is `/`.
- Environment reads: `GREETD_SOCK` (`greetd.rs:100`), `SAOLA_GREETER_CONFIG`
  (`config.rs:147`), `NIRI_SOCKET` (`keyboard.rs:208`, `:235`). All three come from the
  root-owned greetd/niri configuration in a real deployment; none is user-influenced
  pre-auth.
- `state.kdl` is written in exactly one place, as PLAN.md requires:
  `grep -n 'state_file::write' src/` → `main.rs:702` inside `record_start`, whose only
  caller is `Greeter::apply`'s `Effect::Start` arm (`main.rs:479`). The write happens
  textually before `self.converse(..)` with no `await` between them, so the ordering claim
  holds. A write failure is swallowed (`let _ =`), deliberately, so a read-only `state_dir`
  cannot block a login.
- `render` (`state_file.rs:134-157`) builds the document through `kdl`'s node/entry API
  rather than formatting a string, so a username containing a quote or a newline cannot
  break out of the value — I checked, because `last-user` is the one attacker-influenced
  string that reaches a file.
- `modules::power::execute` (`power.rs:197-211`) calls all three logind methods with
  `interactive = false`, on the **system** bus, opening and dropping a fresh connection each
  time. Its error strings are zbus's/logind's own wording and contain nothing the user typed
  (`dbus_failure`, `:213-215`).
- `contrib/greetd/config.toml.example` runs `niri -c /etc/greetd/niri-greeter.kdl` as
  `user = "greeter"` — no `vt` other than 1, no elevated user.
- `contrib/aur/PKGBUILD` installs the binary `0755`, the tmpfiles and polkit files `0644`,
  and marks `/etc/greetd/niri-greeter.kdl` `backup=`. It deliberately does **not** install
  `config.toml.example` over a working `/etc/greetd/config.toml` (`:86-93`), which is the
  right call. `sha256sums=('SKIP')` is a template placeholder that CI substitutes (`:5-8`);
  anyone building the template as-is gets no integrity check — worth a glance when the
  release workflow lands.

**Input edge cases (audit item 6) — clean apart from M-1 and M-2.**

- Submit while `Authenticating`: refused in both the machine (`:676`) and the view
  (`:1571`, `:1590-1595`). Tested at `:2302`.
- Escape at `Idle` does **not** exit and does not even wake: `(State::Idle, _) =>
  Effect::None` (`:601`), with the reasoning at `:592-596` and
  `tests::any_key_wakes_the_surface_but_escape_does_not` (`:2341`).
- Tab/Enter/arrows at `Idle` all wake (`:597-599`) — a real bug found live in Stage 5's
  nested-niri run and fixed there.
- The double-delivery of Enter is *safe* for every focus target except `Power`: `Tile` and
  `NotListed` move to `Creating`, where `(State::Creating, _) => Effect::None` (`:645`)
  absorbs the second; `Field` with an empty username returns `Effect::None` twice;
  `Session` sets the same index twice. Only `Power` is stateful across the two — that is
  M-1.
- Escape while `Authenticating`/`Delaying`/`Creating`/`Prompting` cancels rather than
  exiting (`:642`, `:657`, `:669`, `:680`), and the password is zeroized on the way
  (`cancel` → `clear_secret`, `:1003`).
- The 30 s idle timeout fires only where it can (`ticks()`, `:1289-1294`), and the failure
  countdown only while `Delaying` (`counts_down()`, `:1296-1298`). Tests at `:3111` and
  `:3128`. `count_down` (`:966-998`) also carries a belt-and-braces idle check for a
  `failure_delay` configured longer than the timeout.
- The escalating delay is `base × min(failures, 5)` (`failure_delay`, `:1636-1638`) and
  `failures` deliberately survives a success and a return to `Idle` (`:438-441`,
  `:1109`) — correct for a machine being guessed at.
- Mouse motion does **not** wake the surface (`event_to_message`'s final `_ => None`,
  `:1710-1715`, with the "a nudged desk would light the screen all night" reasoning).
- The confirm window expires on its own timer, which is armed independently of the state
  timer so it works at `Idle` too (`:1277-1281`), and
  `count_down_power_confirm` (`:1076-1084`) disarms it. Tests at `:2408`, `:2449`.

**Blocking on the UI thread — clean.** `Reveal::update` is a pure state transition
returning an `Effect`; it never awaits and never constructs an `iced::Task` (that is the
whole mechanism behind the exit invariant, `reveal.rs:16-37`). Every I/O call is a
`Task::perform`: the wallpaper decode goes through `spawn_blocking`
(`wallpaper::load_task`), the greetd round trips through `Greeter::converse`
(`main.rs:519-531`), user discovery and the layout snapshot through `boot`'s task batch
(`main.rs:284-344`), and the power action through `main.rs:489`. The only synchronous I/O in
`boot` is `GreeterConfig::load` (one small file), `state_file::read` (one small file) and
`session::List::discover` (a whitespace split in the default configuration), each with its
reasoning recorded in the relevant module's doc comment.

**One tokio runtime — clean.** `Cargo.toml` gives `iced` the `tokio` feature and `zbus`
`default-features = false, features = ["tokio"]`, with the unification comments at
`:41-57`. `grep -rn 'Runtime::new\|runtime::Builder\|#\[tokio::main\]' src/` → one hit,
`src/bin/fake-greetd.rs:29`, which is a different process (I-8). Tests use
`#[tokio::test]` throughout.

**No test-only or dev-only code in the shipped binary — clean.** `Cargo.toml` has **no
`[features]` section at all**, so there is no `dev-*` feature to guard (and
`contrib/aur/PKGBUILD:50-52` says so). `src/main.rs:179-180` gates `mod fake_server` behind
`#[cfg(test)]`; `backend::FakeBackend` and `Call` are behind `#[cfg(test)]`
(`backend.rs:187-191`); `Reveal::prompt_text` is `#[cfg(test)]` (`reveal.rs:1253`). There is
no `#[cfg(any(test, ..))]` anywhere and no `pub` test helper.

**Style-guide compliance (not security, checked in passing) — clean.** No hardcoded colours
or sizes: every value in `view`/`power_view`/`tiles`/`sessions_view`/`account`/
`starting_view`/`answer_field` comes from `t.sizes`, `t.typography`, `t.palette`, `t.on_ink`
or a `saola_theme::style` helper. The one derived number, `field_padding`
(`reveal.rs:1623-1632`), is arithmetic over tokens plus iced's own documented
`LineHeight::Relative(1.3)`, with the derivation spelled out.

---

## What Stage 10 must do

**Blocking (must-fix before the real-greetd smoke test):**

1. **H-1** — make `main` return `ExitCode` gated on a `HANDED_OFF` flag set only in the
   sole `Effect::Exit` arm, so a swallowed `EventLoopError` cannot exit 0. Update
   `CLAUDE.md`'s exit-code invariant and `README.md:19` to match.
2. **H-2** — count outstanding greetd requests and stay in `Cancelling` until the count
   reaches zero, so a reply to an abandoned request can never push `Creating` into
   `Starting`. Test the six-step scenario in that finding.
3. **M-1** — add `MIN_CONFIRM_GAP` to `power::Confirm` so one Enter cannot both arm and
   confirm a power action.

**Should-fix (change the code unless you write down why not):** M-2 (do it with M-1), M-3
(one `Effect::Cancel`, plus a config-load warning for an empty `session_command`), M-4
(bound `Starting` and `Cancelling`), L-1 (wipe before the guard), L-2 (explicit
`image::Limits` here, plus a message to the `saola-theme` session about the unbounded
`std::fs::read` in `Avatar::resolve`), L-3 (require a *cased* character in the caps
heuristic), and the README sentences called for by I-5 and I-6.

**Won't-fix (documented, no change):** L-4, L-5, D-1, and the Info items other than I-5 and
I-6. Record them in `CHANGELOG.md`'s "Known limitations" section, which already has the
right shape for it.

**And before tagging 0.1.0:**

- Run `cargo audit` once, with network, and record the result (D-2). Nothing in this review
  consulted an advisory database.
- Jordan's real-greetd smoke test, from a second VT or over SSH, per PLAN.md's Stage 10
  procedure — including the two things this repository structurally cannot verify: that
  `contrib/polkit/50-saola-greeter.rules` actually authorises the `greeter` user's power
  actions, and that `journalctl -u greetd -b` contains no secrets after a real login.
