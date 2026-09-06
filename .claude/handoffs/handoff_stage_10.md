# Stage 10 handoff — fixes and release prep

Version stays `0.1.0-dev` in `Cargo.toml`. release-plz bumps it after the real-greetd
smoke test (below) passes.

## Fixed vs deferred vs won't-fix, by finding ID

| ID | Status | Fix location | Test |
|---|---|---|---|
| H-1 | **fixed** | `src/main.rs`: `static HANDED_OFF: AtomicBool` (l.~215), stored once in `Greeter::apply`'s `Effect::Exit` arm (l.~564), read once in `exit_code` (l.~240), which `main` (l.~217) now returns via `std::process::ExitCode` | `tests::a_completed_handoff_exits_zero`, `tests::an_ok_result_with_no_handoff_is_not_exit_zero`, `tests::an_iced_error_is_never_exit_zero_even_with_a_stale_handoff_flag` (`src/main.rs`) |
| H-2 | **fixed** | `src/modules/reveal.rs`: `Reveal::in_flight: usize` field; decremented at the top of `update()` on every `Message::Step`, incremented at the bottom for `CreateSession`/`Respond`/`Cancel`/`Start`; `Cancelling`'s `Step` arm only calls `return_to_idle()` once it reaches 0 | `tests::a_reply_to_an_abandoned_request_cannot_be_mistaken_for_an_answer_to_a_new_session` (the six-step scenario), extended `tests::escape_while_authenticating_cancels_and_the_late_step_is_ignored` |
| M-1 | **fixed** | `src/modules/power.rs`: `MIN_CONFIRM_GAP` (250 ms) + `Confirm::is_ripe`; required in `src/modules/reveal.rs`'s `activate_power` match guard | `tests::m1_one_enters_double_delivery_cannot_both_arm_and_confirm_a_power_action` (`reveal.rs`), `power::tests` ripeness table |
| M-2 | **fixed** | `src/modules/reveal.rs`: new `hovered: Option<PowerAction>` field; `Message::PowerFocused`/new `Message::PowerBlurred` write only that field; `focus_power`/new `blur_power` never touch `self.focus`; `power_view`'s `emphasized` reads `hovered` in addition to `focus`/`armed`; `mouse_area(..).on_exit(Message::PowerBlurred)` added | `tests::m2_hovering_a_power_button_does_not_move_the_keyboard_focus_ring` |
| M-3 | **fixed** | `src/modules/reveal.rs`: new `cancel_with(now, copy)` helper; `hand_off`'s two failure returns call it instead of `abandon`. `src/config.rs`: new `read_session_command` warns and falls back to the default when `session_command` is empty/whitespace | `tests::an_out_of_range_selected_session_cancels_the_session_rather_than_starting`; `config::tests::an_empty_session_command_falls_back_to_the_default_and_warns`, `a_whitespace_only_session_command_falls_back_to_the_default` |
| M-4 | **fixed** | `src/modules/reveal.rs`: `Reveal::ticks()` now includes `Starting`/`Cancelling`; new `CANCELLING_TIMEOUT` (5 s) → `check_cancelling_timeout` → `return_to_idle()`; new `STARTING_TIMEOUT` (30 s) → `check_starting_timeout` → `abandon(STARTING_TIMEOUT_COPY, now)` (never a cancel, never touches `HANDED_OFF`). `cancel()` now takes `now: Instant` and sets `last_activity`, so `Cancelling`'s watchdog has a real start time | `tests::cancelling_times_out_and_returns_to_idle_if_no_reply_ever_arrives`, `tests::starting_times_out_and_returns_to_selecting_never_exiting`, extended `tests::the_idle_tick_runs_only_where_it_can_fire` |
| L-1 | **fixed** | `src/greetd.rs`: new `fn wipe(&mut Request)`, called from both the early-return arm on a retired socket and the original post-write site | `tests::wipe_clears_a_post_auth_message_responses_password_copy`, `tests::wipe_leaves_every_other_request_untouched`, `tests::a_response_to_a_retired_socket_is_reported_unavailable_without_panicking` |
| L-2 | **fixed (greeter half); upstream deferred** | `src/modules/users.rs`: `decode_avatar` now goes through `image::ImageReader` with explicit `Limits` (`AVATAR_DECODE_MAX_DIMENSION` = 8192, `AVATAR_DECODE_MAX_ALLOC_BYTES` = 64 MiB) | `tests::an_avatar_wider_than_the_decode_dimension_cap_is_rejected`, `tests::an_avatar_over_the_decode_allocation_cap_is_rejected` |
| L-3 | **fixed** | `src/modules/keyboard.rs`: `next_caps` now guards on `ch.is_uppercase() \|\| ch.is_lowercase()` instead of `ch.is_alphabetic()` | `tests::a_hebrew_letter_leaves_the_guess_exactly_as_it_was`, `tests::a_han_character_leaves_the_guess_exactly_as_it_was` |
| I-5 | **fixed (docs only)** | `README.md`'s `hide_users` paragraph | — |
| I-6 | **fixed (docs only)** | `README.md`'s polkit-install and AUR-PKGBUILD paragraphs | — |
| L-4, L-5, D-1, I-1, I-2, I-3, I-4, I-7, I-8 | **won't-fix, recorded** | `CHANGELOG.md` → "Known limitations"; one-line status marker added at each finding in `docs/REVIEW-v0.1.md` | — |
| D-2 | **run** | `cargo install cargo-audit --locked` (network was reachable) then `cargo audit` / `cargo audit --deny warnings` — see below | — |

**Upstream note for the `saola-theme` session** (L-2's other half): `saola-theme`'s
`Avatar::resolve` does an unbounded `std::fs::read` before handing bytes to the caller's
decoder closure. This repo's `decode_avatar` now caps the *decode*, but the *read* itself
is still unbounded and lives in `saola-theme`. `saola-lockscreen` has the identical
exposure through the same function. Per this repo's convention ("Upstream needs go to the
saola-theme session"), message that session with: `Avatar::resolve` should either take a
byte cap and `stat` the candidate file before reading it, or accept a `&Path` and let the
caller do the bounded read. I did not send this message myself — I have no channel to
that session from inside this stage; the orchestrator or Jordan should relay it.

## Verification (all commands run in the foreground, exit 0 unless noted)

```
cargo build --release                                          # exit 0
cargo clippy --all-targets -- -D warnings                       # exit 0, clean
cargo clippy --all-targets -- -D warnings \
    -D clippy::unwrap_used -D clippy::expect_used                # exit 0, clean
cargo fmt --check                                                # exit 0, clean
cargo test
  # fake-greetd:     22 passed, 0 failed
  # saola_greeter:  249 passed, 0 failed
  # total:          271 (baseline was 250 = 228 + 22 — up by 21, none deleted)
niri validate -c contrib/niri-greeter.kdl                        # exit 0, "config is valid"
grep -n '^\s*iced::exit()' src/main.rs | wc -l                   # 1 (the one real call site)
grep -c 'HANDED_OFF.store' src/main.rs                           # 1
```

**Note on the naive `grep -c 'iced::exit' src/main.rs` count**: it is **8**, not 1 — but
this was already true before Stage 10 (**5** on the pre-Stage-10 commit), because the
module's own doc comments *talk about* `iced::exit()` in prose (e.g. "grep -n 'iced::exit'
src/ should return exactly one line, forever" — a self-referential line that breaks its own
claim). The real invariant — exactly one line of *code* that calls `iced::exit()` — holds
and is checked above with a pattern that excludes comments. I reworded the one doc comment
I added near `HANDED_OFF` to *describe* the grep rather than spell out the literal string,
so `grep -c 'HANDED_OFF.store' src/main.rs` is a clean 1; I left the pre-existing
`iced::exit` doc comments alone (out of scope, not something Stage 10 broke).

**`cargo audit`** (D-2): installed clean (`cargo install cargo-audit --locked`, network
was reachable). `cargo audit` scanned 513 crate dependencies against 1239 RustSec
advisories and found **no vulnerability**. `cargo audit --deny warnings` flags four
warnings, all transitive through `iced`'s own rendering/text stack, none on the
avatar/wallpaper decode path:

| Crate | Kind | Reached via |
|---|---|---|
| `paste` 1.0.15 | unmaintained (RUSTSEC-2024-0436) | `image` → `exr` → `pulp` |
| `rustybuzz` 0.20.1 | unmaintained (RUSTSEC-2026-0206) | `iced_tiny_skia`/`resvg` → `usvg` |
| `ttf-parser` 0.25.1 | unmaintained (RUSTSEC-2026-0192) | `iced_wgpu` → `cosmic-text` → `fontdb` |
| `lru` 0.16.4 | unsound: `LruCache::pop()` lacks panic safety (RUSTSEC-2026-0253) | `iced_wgpu` → `cryoglyph` |

Full detail and the same table live in `docs/REVIEW-v0.1.md`'s D-2 status note and in
`CHANGELOG.md`'s "Known limitations".

## Nested-niri check for M-1/M-2/M-3

**Partially run, then deliberately stopped.** `cargo build --bins` succeeded;
`fake-greetd --scenario password-ok` was started against a scratch socket
(`/run/user/1000/fake-greetd-stage10.sock`); a nested niri instance was launched with
`niri -c ./contrib/niri-greeter.kdl` (never `--session`, never the real greetd socket),
inside the real, already-running outer niri session on this machine (this machine has a
live desktop, not a headless CI box). `niri msg windows` confirmed `saola-greeter`
launched, fullscreen, and focused, inside the nested compositor — so the build boots and
talks to `fake-greetd` correctly end to end. The scenario ran to completion and the nested
niri quit itself cleanly via its own `spawn-at-startup "sh" "-c" "saola-greeter; niri msg
action quit --skip-confirmation"` line, exactly as designed.

I did **not** go on to drive the interactive parts of M-1/M-2/M-3 (double-Enter landing on
a power button, mouse hover crossing the power cluster) inside that nested window. This
stage's tool set is Bash-only — no screenshot/vision capability, so I cannot see what is
on screen — and the only input-injection tool on this machine (`ydotool`, backed by a
running `ydotoold`) injects synthetic keyboard/mouse events at the kernel (uinput) level
into whatever the **outer**, real desktop currently has focused. Jordan's outer niri
session was live and in use for this whole stage; sending synthetic global input without
being able to see where it lands risked disrupting his actual session (keystrokes or
clicks landing in an unrelated window) for a check whose behavioural guarantee is already
covered, including a manual regression check, by the unit tests below. I judged that not
worth the risk and stopped, per this stage's instruction to defer rather than force it.
`pkill`-style cleanup ran afterward; `ps aux | grep niri` confirms only the pre-existing
outer `niri --session` (PID 1945) remains, and `fake-greetd` is gone.

As a substitute for the visual check, I ran a manual before/after regression check on the
two UI-reachability fixes by temporarily reverting each one's code (not committed) and
re-running its unit test to confirm it fails for the intended reason, then restoring the
fix:

- **M-2**: reverting `focus_power` to write `self.focus` again made
  `m2_hovering_a_power_button_does_not_move_the_keyboard_focus_ring` fail with
  `left: Power(PowerOff), right: Tile(1)` — confirms the test actually exercises the bug
  the finding describes, not just the new code path in isolation.
- The unit tests for M-1 and H-2 were written and confirmed red *before* the fix, as the
  TDD skill requires (shown in-session); I did not need a separate revert-check for those.

## Real-greetd smoke test — for Jordan, from a second VT or SSH, never run by this stage

Nothing below was executed by this session. No `sudo` was run at any point in this stage.

```bash
sudo install -Dm755 target/release/saola-greeter /usr/local/bin/saola-greeter
sudo install -Dm644 contrib/niri-greeter.kdl /etc/greetd/niri-greeter.kdl
sudo install -Dm644 contrib/tmpfiles.d/saola-greeter.conf /usr/lib/tmpfiles.d/saola-greeter.conf && sudo systemd-tmpfiles --create
sudo install -Dm644 contrib/polkit/50-saola-greeter.rules /etc/polkit-1/rules.d/50-saola-greeter.rules
sudo install -Dm644 <wallpaper> /usr/share/saola/wallpaper.png
sudo cp /etc/greetd/config.toml /etc/greetd/config.toml.bak && sudo cp contrib/greetd/config.toml.example /etc/greetd/config.toml
sudo systemctl restart greetd
```

Checks:

- greeter on VT1
- wrong password gives terracotta feedback
- correct password starts `niri-session`
- `journalctl -u greetd -b` shows no secrets
- `/var/lib/saola-greeter/state.kdl` updated
- shutdown asks to confirm then powers off (M-1's fix is specifically what this stage
  could not verify with a real second keypress against a real polkit-authorised
  `greeter` user — this is the one check in the whole review that this repository
  structurally cannot do itself, per `docs/REVIEW-v0.1.md`'s closing section)

Roll back with the `.bak`: `sudo cp /etc/greetd/config.toml.bak /etc/greetd/config.toml`.

## What the release step needs to know

- `Cargo.toml` version is still `0.1.0-dev` — untouched this stage, as required.
  release-plz handles the bump once Jordan's real-greetd smoke test above passes.
- `docs/REVIEW-v0.1.md` now carries a `> **Stage 10 status: ...**` blockquote under every
  finding's heading; the body of the review (the analysis itself) was not rewritten, per
  the task's instruction.
- `CHANGELOG.md`'s `[Unreleased]` section gained a `### Security` block (the nine
  fixes above, in ASD-STE100-flavoured prose) ahead of the existing `### Added`, and its
  `### Known limitations` section grew the won't-fix items plus the `cargo audit` result.
- `CLAUDE.md`'s exit-code invariant section now names `HANDED_OFF` as the mechanism that
  makes the state-machine claim true of the process too.
- `README.md`: the exit-code paragraph, the `hide_users` paragraph, the polkit-install
  paragraph, and the AUR-PKGBUILD paragraph were all edited (I-5, I-6, H-1). I ran the
  ASD-STE100 checker (`uvx ... ste100 check --glossary .ste-glossary.yml`) against both
  `README.md` and the new `CHANGELOG.md` prose. It is a genuinely narrow controlled
  vocabulary (comparable to real ASD-STE100) and flags a large number of ordinary
  software/domain words this project's `.ste-glossary.yml` does not yet cover (`power`,
  `program`, `now`, `avatar`, `photo`, `mouse`, `hover`, `Caps Lock`, `Hebrew`, `Chinese`,
  and more) — most flags are pre-existing in text I did not write, and closing the rest
  would need a substantial glossary expansion I judged out of scope for a security-fix
  stage. I wrote the new prose carefully (short sentences, active voice, plain words) but
  did **not** chase full compliance; a future docs-focused pass should expand
  `.ste-glossary.yml` for this domain's vocabulary and re-run the checker.
- No dependency version changed; `Cargo.lock` is untouched (verified via `git status`).
  `cargo-audit` was installed into `~/.cargo/bin`, outside this repository.
