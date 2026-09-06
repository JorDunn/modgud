# Stage 9 handoff — security review (read-only)

Deliverable: `docs/REVIEW-v0.1.md` (1235 lines). No `src/`, `contrib/`, `Cargo.*`,
`README.md` or `CHANGELOG.md` file was modified. `git status --porcelain` before and after
the review was empty except for the two files this stage writes.

Commit reviewed: `b442116`. No commit was made by this stage.

## Findings

| ID | Severity | Label | file:line | What | Fix sketch |
|---|---|---|---|---|---|
| H-1 | High | **must-fix** | `src/main.rs:193`, `:211`, `:507` (+ `iced_winit-0.14.0/src/lib.rs:449-453`) | `iced` discards winit's `EventLoopError`, so a Wayland-level failure (compositor gone, protocol error) makes `main` return `Ok(())` → **process exit 0** without ever reaching `Effect::Exit`. The binding exit-code invariant is false at the process level. | `fn main() -> ExitCode`; a `static HANDED_OFF: AtomicBool` stored **only** in the `Effect::Exit` arm; `(Ok(()), true)` → 0, everything else non-zero. Update `CLAUDE.md` and `README.md:19`. |
| H-2 | High | **must-fix** | `src/modules/reveal.rs:692-695` (+ `:1002-1010`, `:641`, `:847`) | After a cancel there are **two** outstanding greetd requests; `Cancelling` consumes only the first. The second (e.g. `cancel_session`'s `Success`) can land in `Creating` and push the machine to `Starting` + `Effect::Start` with no authentication performed. Only greetd's own refusal prevents a session start. | Add `in_flight: usize` to `Reveal` (+1 for `CreateSession`/`Respond`/`Cancel`/`Start`, −1 on each `Message::Step`); leave `Cancelling` only when it hits 0. |
| M-1 | Medium | **must-fix** | `src/modules/reveal.rs:1681-1687`, `:1694-1696`, `:1560`, `:626`, `:798`, `:1055-1071` | One Enter press delivers `Message::Submitted` **twice** (global listener + focused `text_input`), documented at `:1683-1687`. With the ring on `FocusTarget::Power`, that arms *and* confirms — a single keypress powers the machine off with no confirmation. | Add `power::MIN_CONFIRM_GAP` (≈250 ms) + `Confirm::is_ripe(now)`; require it in `activate_power`'s match guard. |
| M-2 | Medium | should-fix | `src/modules/reveal.rs:572-574`, `:1041-1045`, `:1406`, `:626`, `:798` | Mouse hover moves the keyboard focus ring onto a power button from any state but `Exiting`, and there is no `on_exit` to move it back; the next Enter arms a shutdown instead of choosing a tile. | Give the cluster its own `hovered: Option<PowerAction>` for the caption and stop `focus_power` writing `self.focus`. |
| M-3 | Medium | should-fix | `src/modules/reveal.rs:896-905` (reached from `:847`, `:866`) | `hand_off`'s two `abandon` returns fire **after** greetd answered `success` and send no `cancel_session`, leaving an authenticated session alive. Every later `create_session` is then refused — the greeter is stuck until restarted. Reachable with `session_command ""`. | Return `Effect::Cancel` instead of `Effect::None` (add a `cancel_with(copy)` helper — `cancel()` clears `message`). Also warn on an empty `session_command` at `src/config.rs:193-195`. |
| M-4 | Medium | should-fix | `src/modules/reveal.rs:1289-1298`, `:717`, `:696` | `Starting` and `Cancelling` are in neither `ticks()` nor `counts_down()`, so no timer is armed and every message is a no-op. A greetd that never replies strands the login forever. | Add both to `ticks()`; `Cancelling` → `return_to_idle()` after ~5 s; `Starting` → a message + `Selecting` after ~30 s. **Never** an exit path. |
| L-1 | Low | should-fix | `src/greetd.rs:202-204` vs `:213-218` | The early `return` on a retired socket happens *before* the password wipe, so a `PostAuthMessageResponse` on that path drops its plain `String` un-zeroed. Not reachable through the current state machine (traced); latent. | Extract `fn wipe(&mut Request)` and call it before the `let Some(stream) = ... else` return. |
| L-2 | Low | should-fix | `src/modules/users.rs:446-463` (+ saola-theme `avatar.rs:97-100`) | Pre-auth decode of user-controlled bytes (`~/.face`, `IconFile`) behind an unbounded `std::fs::read`. Mitigated by `image` 0.25.10's 512 MiB default alloc cap and Arch's `HOME_MODE 0700`, but no width/height cap and no byte cap. | Here: `image::ImageReader` + explicit `Limits` (64 MiB, 8192×8192). Upstream: message the `saola-theme` session — `Avatar::resolve` needs a byte cap or should take a `&Path`. |
| L-3 | Low | should-fix | `src/modules/keyboard.rs:192-201` | `ch.is_alphabetic()` matches caseless scripts (Hebrew, Arabic, CJK, Devanagari), where the formula reduces to `!shift` — "Caps Lock on" appears on the first keystroke and never clears. | Guard on `ch.is_uppercase() \|\| ch.is_lowercase()` instead. Add non-Latin rows to `CAPS_TABLE`. |
| L-4 | Low | **won't-fix** | `src/state_file.rs:118-123`, `src/wallpaper.rs:233-239` | No `sync_all`/dir fsync before the rename, and both files take the process umask. "Atomic" is observer-atomic only. Harmless: `read` degrades to default, and the dir is `0750`. | Narrow the doc comment at `state_file.rs:43-53`; no code change. |
| L-5 | Low | **won't-fix** | `src/bin/fake-greetd.rs:31-41`, `src/fake_server.rs:280`, `:321-324`, `:331-341` | Dev tooling: `--password` visible in `ps`, socket takes the default umask, `is_real_greetd_socket` is a string-prefix test a symlink/relative path evades. | Optional: `canonicalize` the parent before the prefix test. Otherwise document in the README's dev-loop section. |
| D-1 | Info | **won't-fix** | `cargo tree -e normal -d` | 26 duplicated crates, all transitive through `iced`/`winit`/`tiny-skia`. Traced: the user-controlled avatar bytes go through `image 0.25.10` → `png 0.18.1`/`zune-jpeg 0.5.15`, **not** the older `png 0.17.16`/`zune-jpeg 0.4.21` under `tiny-skia`. | None without upgrading iced. |
| D-2 | Info | — | — | **`cargo audit` was NOT run** — not installed, no network, and this stage may install nothing. No advisory database was consulted for any of ~470 crates. | Stage 10 or Jordan: `cargo install cargo-audit --locked && cargo audit && cargo audit --deny warnings`, record the output. |
| I-5 | Info | should-fix (**docs only**) | `src/modules/users.rs:369-383`, `README.md:226-228` | `hide_users`/`show_user_list` are display filters; typing a hidden username still creates a session. Correct behaviour (greetd/PAM is the authority) but the README reads like a security control. | One README sentence: these change what is *shown*, never who may log in. |
| I-6 | Info | should-fix (**docs only**) | `contrib/polkit/50-saola-greeter.rules:21-34`, `contrib/aur/PKGBUILD:76-77` | The rule grants the `greeter` **user** (not this process) six logind actions unconditionally, including `-multiple-sessions`, and the package installs it whether or not saola-greeter is configured as the greeter. Deliberate; record it. | One README line in the install section. |
| I-1..I-4, I-7, I-8 | Info | — | see `docs/REVIEW-v0.1.md` §Info | Exit code has no consumer today (`contrib/niri-greeter.kdl:8` uses `;`); uncontrollable password copies; `iced_debug` compiled out so `Message`'s `Debug` is never called today; provably-safe indexing in `decode_cache`; `.desktop` `Exec` field codes not stripped; `fake-greetd` exits 0 on `--help`. | Record in `CHANGELOG.md`'s "Known limitations". |

**Counts:** 2 High, 4 Medium, 5 Low, 2 dependency notes, 8 Info.
**Labels:** 3 must-fix (H-1, H-2, M-1) · 8 should-fix (M-2, M-3, M-4, L-1, L-2, L-3, and
the docs-only I-5, I-6) · 4 won't-fix (L-4, L-5, D-1, and the remaining Info items).

## Checked and found clean — do not re-audit

- **Exit reachability (state-machine level).** One `iced::exit()` (`main.rs:507`), one
  `Effect::Exit` producer (`reveal.rs:709-712`), one consumer. Four `process::exit` calls,
  all in `src/bin/fake-greetd.rs` (a separate binary; `mod fake_server` is `#[cfg(test)]` at
  `main.rs:179-180`, so the shipped greeter carries no scripted-auth code). Arm ordering in
  `Reveal::update` checked for shadowing; nine `self.state =` sites, all inside the module.
  `exit_on_close_request: false` genuinely closes the `CloseRequested` route
  (`iced_winit .../lib.rs:1084-1088`), and the `WindowEvent::Destroyed` route that bypasses
  it **cannot fire** (winit emits it only from `impl Drop for Window`; nothing closes the
  window). H-1 is the only remaining hole.
- **`Step` handling.** All nine states have an explicit `Message::Step` arm or a documented
  catch-all; `step_while_configuring`/`step_while_answering`/`start_failed` each match all
  six `Step` variants. Duplicate `Success` in `Starting` cannot double-exit. Duplicate
  submissions cannot produce a second `respond` (machine **and** view both refuse). Empty
  password/username never reach greetd. Every index is `.get()`/`<`-guarded. H-2 and M-3 are
  the only holes.
- **Secret hygiene.** `Password` = `Zeroizing<String>`, redacting `Debug`, two `pub(crate)`
  accessors with exactly two non-test call sites. Seven `clear_secret` call sites cover
  every path back to `Idle`, every failure and every new prompt. All 13 `eprintln!`/
  `println!` sites read: none prints a password; three print a username (unavoidable).
  Every `Debug` on a type that can reach a password is hand-written and redacting.
  `Message::Woke` carries no key content. The fake server never prints an answer. L-1 is the
  only hole.
- **Panic surface.** Clippy with `-D clippy::unwrap_used -D clippy::expect_used` is clean;
  all 55 `unwrap`/`expect`/`panic!` hits are inside `#[cfg(test)] mod tests` (the one
  apparent exception, `reveal.rs:1323`, is the word inside a doc comment). **No `as` cast on
  a uid** — `u32::try_from` at `users.rs:254`, `uid.parse::<u32>()` at `:335`, both skipping
  rather than truncating. Five `as` casts total, all widening or test-only. Four indexing
  sites, all in `decode_cache` and provably in range (I-4). No `unsafe`. No unguarded
  integer subtraction. Every degradation path (config, state file, wallpaper, passwd, no
  socket, no D-Bus, no niri) read individually.
- **Privilege surface.** tmpfiles `0750 greeter greeter`; the crate never creates or
  `chmod`s the directory. `state.kdl` written in exactly one place (`main.rs:702` via
  `record_start`, called from the `Effect::Start` arm at `:479`, textually before
  `converse` with no `await` between). No `$HOME`/XDG read anywhere. Three env reads, all
  root-controlled in a real deployment. `render` uses `kdl`'s node API, so a username with a
  quote cannot break out. `power::execute` uses `interactive = false` on the system bus.
  PKGBUILD does not clobber `/etc/greetd/config.toml`.
- **Input edge cases.** Submit-while-authenticating, Escape at `Idle` (does not exit),
  Tab/Enter/arrows at `Idle`, the double-Enter for every non-`Power` focus target, Escape
  during each in-flight state, the idle/failure timers' arming conditions, the escalating
  delay and its cap, mouse motion not waking, and the confirm window's independent timer —
  all verified. M-1 and M-2 are the only holes.
- **One tokio runtime.** `grep -rn 'Runtime::new\|runtime::Builder\|#\[tokio::main\]' src/`
  → one hit, `src/bin/fake-greetd.rs:29` (a separate process).
- **No dev/test code in the shipped binary.** `Cargo.toml` has **no `[features]` section at
  all**; no `#[cfg(any(test, ..))]` anywhere.
- **Blocking on the UI thread.** `Reveal::update` never awaits and never builds a `Task`;
  every I/O call is a `Task::perform`. Only three small synchronous reads in `boot`, each
  with a recorded justification.
- **Style guide.** No hardcoded colours or sizes; the one derived number (`field_padding`)
  is arithmetic over tokens.

## Verification commands Stage 10 must re-run after fixes

```bash
cargo build --release                                     # expect exit 0
cargo clippy --all-targets -- -D warnings                 # CI gate — expect exit 0
cargo clippy --all-targets -- -D warnings \
    -D clippy::unwrap_used -D clippy::expect_used         # expect exit 0
cargo fmt --check                                         # CI gate
cargo test                                                # baseline 250 = 228 + 22
niri validate -c contrib/niri-greeter.kdl                 # expect exit 0
```

**Observed baseline in this stage (all exit 0):** clippy clean under both invocations;
`cargo test` → 228 passed in `saola_greeter` + 22 in `fake-greetd` = **250**, 0 failed —
identical to Stage 8's handoff. Every must-fix and should-fix above adds tests, so the count
should go **up**, never down. If it goes down, a test was deleted rather than fixed.

Additionally, once, with network: `cargo audit` (see D-2). And Stage 10 must re-run the
nested-niri loop for M-1/M-2/M-3 — those are UI-reachability findings and a passing unit
test is not the same as watching the button not fire.

## Gotchas — things a fixer can easily get wrong here

1. **H-1's fix must not create a second exit-0 site.** `HANDED_OFF` is a *guard*, not a
   producer: exactly one `store` (in the `Effect::Exit` arm, immediately before
   `iced::exit()`) and exactly one `load` (in `main`). `grep -c 'HANDED_OFF.store' src/`
   must stay 1, and `grep -c 'iced::exit' src/` must stay 1. Do **not** call `iced::exit()`
   from M-4's `Starting` watchdog.
2. **Do not "fix" H-2 by cancelling the in-flight `respond` future.**
   `src/modules/reveal.rs:133-137` and `src/greetd.rs:39-43` both explain why: a dropped
   `respond` future frees its plain-`String` copy of the password without zeroing it. The
   fix is to *ignore* the stale reply, never to kill the future.
3. **`in_flight` must be incremented for `main.rs::converse`'s no-backend arm too**
   (`main.rs:527-529` delivers a `Step::Unavailable` via `Task::done`) — it is still exactly
   one `Step` per effect, so the accounting works, but a fix that only counts the
   `Some(Ok(_))` branch will desynchronise.
4. **`cancel()` clears `self.message` (`reveal.rs:1006`).** M-3's fix cannot just set
   `message` then call `cancel()`; set it after, or add a `cancel_with(copy)` helper.
5. **M-4's `Starting` watchdog must go to `Selecting`, not `Idle`, and must not send
   `cancel_session`** — greetd's protocol forbids a cancel after `start_session`
   (`reveal.rs:714-716`).
6. **Do not add a second tokio runtime.** iced's `tokio` feature owns the only one
   (`Cargo.toml:41-57`). Tests use `#[tokio::test]`.
7. **No `dev-*` cargo feature.** If M-1/M-2 tempt anyone into a "skip the confirm in dev"
   feature, `CLAUDE.md:114-122` forbids it without the release-build `compile_error!` guard.
8. **L-2's `image::ImageReader` change:** `.decode()` consumes the reader, and `limits()`
   takes `&mut self` — order the builder calls accordingly, and keep `decode_avatar`'s
   existing zero-dimension check, which the tests rely on.
9. **The `unwrap`/`expect` clippy denies are `--all-targets`**, and every test module
   carries an explicit `#![allow(clippy::unwrap_used, clippy::expect_used)]` at its top. New
   test modules need the same allow or the gate fails.
10. **Nothing in this repo may run `sudo`, touch `/etc`, `/usr` or `/var/lib`, or point
    `GREETD_SOCK` at the real greetd.** Stage 10's smoke-test procedure is *printed* for
    Jordan, never executed.
