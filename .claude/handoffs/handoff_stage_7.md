# Stage 7 handoff — sessions, "Starting niri…" handoff, session-failed return

For the **Stage 8** subagent (contrib finalisation, README in ASD-STE100,
packaging).

## Verify command result

```
cargo build && cargo clippy --all-targets -- -D warnings && cargo test
```

Exit 0. Also re-ran the stricter form —
`cargo clippy --all-targets -- -D warnings -D clippy::unwrap_used -D
clippy::expect_used` — exit 0. `cargo fmt --check` clean (one `cargo fmt`
pass was needed after writing the new code, same as Stage 6; no behaviour
changed). **228 tests** in the `saola-greeter` test binary (up from Stage
6's 198), 22 in `fake-greetd` — **250 total**. Commit `33adc17`.

## Files added or changed

| File | What |
|---|---|
| `src/modules/session.rs` | **new** — `Session { name, exec, desktop_names }`, `List { sessions }`, `List::discover`/`index_of`, `default_list`, `discover_dir`, `parse_desktop` |
| `src/modules/reveal.rs` | `Reveal.sessions: session::List`, `Reveal.show_sessions: bool` (replacing the `session_command: String` field); `selected_session`'s dead-code allow removed; `Reveal::new` resolves `sessions` via `session::List::discover` and preselects `selected_session` from `state.last_session`; `hand_off` rewritten to read the selected session's `exec`/`xdg_current_desktop()` instead of splitting a raw string, and no longer touches `Self::message`; new `session_pill_count`/`sessions_view`/`starting_view` methods; `layout()`'s `sessions` field now real; `activate_focus`'s `FocusTarget::Session` arm now selects instead of no-op; the `(State::Selecting, Message::SessionChosen)` arm now bounds-checks and sets focus; `view()`'s `Selecting` arm renders session pills, and a new `State::Starting \| State::Exiting` arm renders `starting_view` instead of the generic prompt/message layout; `Effect::Start` gained a `session_name: String` field; `STARTING_COPY` changed from the Stage 3/5 placeholder to `"Starting niri…"`; `Message::SessionChosen`'s dead-code allow removed |
| `src/main.rs` | `Greeter.config`'s dead-code allow removed (finally read); `Effect::Start`'s arm now computes `now_unix` and calls the new `record_start` free function *before* `self.converse(..)`; new `record_start(state_dir, username, session_name, now_unix) -> std::io::Result<()>` (thin wrapper over `state_file::write`, pulled out so it has its own unit tests); new `#[cfg(test)] mod tests` (3 tests) |
| `src/modules/mod.rs` | declares `session` |
| `src/state_file.rs` | `write`'s dead-code allow removed (finally has a real caller); doc-comment updates only, no schema/logic change |

## The final enums/APIs, as they exist in code

```rust
// modules/session.rs
pub struct Session {
    pub name: String,            // pill label / .desktop "Name"
    pub exec: Vec<String>,       // Backend::start_session's cmd
    pub desktop_names: Vec<String>, // .desktop "DesktopNames", already split on ';'
}
impl Session {
    pub fn xdg_current_desktop(&self) -> String; // desktop_names.join(":") or "niri"
}

pub struct List { pub sessions: Vec<Session> }
impl List {
    pub fn discover(config: &GreeterConfig) -> Self;   // sync — see "Read synchronously" below
    pub fn index_of(&self, name: &str) -> Option<usize>;
}
// private: default_list(session_command: &str) -> List
// private: discover_dir(dir: &Path) -> List
// private: parse_desktop(contents: &str) -> Option<Session>

// modules/reveal.rs — additions/changes only
pub enum Message {
    ...,
    SessionChosen(usize), // dead-code allow removed — sessions_view constructs this now
}
pub enum Effect {
    ...,
    Start { username: String, session_name: String, cmd: Vec<String>, env: Vec<String> },
}
// Reveal's new/changed private fields:
//   show_sessions: bool
//   sessions: session::List
//   selected_session: usize   (allow removed)
// Reveal's new private methods: session_pill_count, sessions_view, starting_view

// main.rs
fn record_start(state_dir: &Path, username: &str, session_name: &str, now_unix: u64)
    -> std::io::Result<()>;
```

## The exact `cmd`/`env` sent, and the observed exit code (nested-niri, `password-ok`)

Ran end to end, driven with `ydotool` gated on the outer session's
focused-window PID (Stage 5's precedent — see that stage's handoff for why
`ydotool` and not `wtype`, which isn't installed here). Scratch files under
this session's scratchpad; the socket had to live directly under `/tmp`
(`/tmp/saola-greeter-stage7.sock`) because the scratchpad's own path is too
long for `AF_UNIX`'s `SUN_LEN` limit.

```
fake-greetd: scenario password-ok (2 beats) on /tmp/saola-greeter-stage7.sock
fake-greetd: create_session for "jordan"
fake-greetd: start_session cmd=["niri-session"] env=["XDG_SESSION_TYPE=wayland", "XDG_CURRENT_DESKTOP=niri"]
```

`greeter-exit-code` file (captured by a scratch copy of the niri kdl, `sh -c
"saola-greeter; echo $? > <scratch>/greeter-exit-code; niri msg action quit
--skip-confirmation"`, never the committed `contrib/niri-greeter.kdl`):

```
0
```

`state.kdl` written under the scratch `state_dir` (a config override via
`$SAOLA_GREETER_CONFIG`, never `/var/lib` — the sudo rule):

```kdl
state{
last-user jordan
last-session-started-at 1788587792
last-session niri-session
}
```

The nested niri's own process exited 0 and the outer (real) niri session
(`wayland-1`) was confirmed unaffected before and after (`niri msg -j
focused-window` against its own IPC socket). Every scratch process
(`fake-greetd`, the nested `niri`) was killed and the scratch socket
removed; verified with `ps`/`ls` afterward. Driven scenario: wake (Enter) →
select the preselected tile (Enter) → type `hunter2` → submit (Enter) — the
same sequence Stage 5's handoff used for `password-ok`.

**Not re-run live**: the multi-session (`show_sessions #true`) picker and
the session-failed banner's actual on-screen appearance. Both are covered
by `reveal.rs`'s `Harness` tests instead (see below) — only the single-
session default path was exercised live, matching the task's literal ask
("Nested-niri run against `fake-greetd --scenario password-ok`").

## State-file format and the single write site

Unchanged schema (Stage 4 designed it with `last-session` already in
place):

```kdl
state {
    last-user "jordan"
    last-session-started-at 1725350000
    last-session "niri-session"
}
```

**The only write site**: `main.rs`'s `record_start`, called from exactly
one place — `Greeter::apply`'s `Effect::Start` arm, *before*
`self.converse(..)` (no `await` between them for a scheduler to reorder;
this ordering claim is verified by code reading plus the nested-niri run
above, not a dedicated ordering unit test — see `record_start`'s own doc
comment for why that mirrors how `Effect::Exit`'s single-producer claim is
verified). A write failure is silent (`let _ = record_start(..)`), matching
`wallpaper.rs`'s cache-write precedent: this is best-effort record-keeping
for a *future* boot, not something the handoff in front of the user right
now should stall on.

## Dead-code allows: added, removed, remaining

**Removed** (all three Stage-7-tagged markers from Stage 6's handoff):

- `state_file.rs`'s `write` — `record_start` is now a real caller.
- `reveal.rs`'s `Message::SessionChosen` and `Reveal.selected_session` —
  `sessions_view` constructs the message; `hand_off`/`sessions_view`/
  `session_pill_count` all read the field.
- `main.rs`'s `Greeter.config` — `Effect::Start`'s arm now reads
  `self.config.state_dir`.

**Added**: none. Every new type/function in `session.rs` is reachable from
`Reveal::new`/`Reveal::hand_off`'s runtime paths.

**Remaining, unchanged, not this stage's job**: `users.rs`'s one Stage-5
marker on `User.avatar` (Stage 6's handoff already listed this as
remaining and untouched — it appears stale since `Reveal::tiles` does read
`avatar` via `avatar::view`, but clippy is not currently complaining about
it either way, so nothing forces the question; flagging again rather than
touching it, since it's outside this stage's actual scope).

## Deviations from the task as written, and why

1. **Session discovery is synchronous, not a `boot()` `Task`.** PLAN.md's
   module map doesn't specify sync vs. async; Architecture's prospective
   `struct Greeter` sketch lists `sessions: session::List` as a top-level
   field (written before Stage 4/5 moved the equivalent `users: Roster`
   *into* `Reveal` for the same "everything a transition needs must be
   reachable from `self`" reason). This stage follows that established
   precedent rather than the stale sketch: `session::List::discover` runs
   inside `Reveal::new`, exactly where `Reveal` already owns `users`. Doing
   it as a `Task` would reopen a real race `modules::session`'s own doc
   comment argues against: a login submitted before the `Task` resolved
   would abandon a session greetd was otherwise ready to start. The common
   case (`show_sessions #false`) is a zero-I/O string split; even the
   discovery path only reads a handful of small files under one directory —
   the same "not worth a `Task`" reasoning `state_file.rs` already gives for
   reading `state.kdl` synchronously.
2. **`STARTING_COPY` is not session-name-aware.** PLAN.md's Stage 7 bullet 3
   literally specifies the text `"Starting niri…"`, unconditionally — this
   is followed verbatim even though, in principle, a `show_sessions #true`
   configuration could have the user pick a non-niri session (GNOME, sway,
   …) and still see "Starting niri…". Not fixed, because PLAN.md's own
   wording hardcodes this exact copy; surfacing it here as a known rough
   edge for Jordan to decide on, not a bug introduced this stage.
3. **`hand_off` no longer sets `Self::message`.** The Stage 3/5 code path
   used the shared message line for the "Starting…" copy; this stage's
   `starting_view` is a dedicated `screen_title`-sized text instead (style
   guide §7's explicit ask), so `hand_off` leaves `message` as whatever it
   already was (always `None` on every real path into it — `submit`/
   `step_while_answering` clear it before `Step::Success` can arrive). A
   new test (`reaching_starting_leaves_the_message_line_untouched`) pins
   this so a future edit can't silently reintroduce a doubled-up "Starting"
   line.
4. **Session pills are gated `Selecting`-only**, deliberately narrower than
   the power cluster's Stage 6 "every state but `Exiting`" reach — argued
   in `reveal.rs`'s new module-doc section ("Session selection and the
   Starting handoff"). This directly follows Stage 6's own handoff, which
   flagged this exact design question ("worth deciding explicitly rather
   than copying this stage's 'always visible' choice by reflex") and
   pointed at the style guide's wording ("Session pills only when
   configured...") as the stronger read. Tab/arrow reach and mouse-click
   reach are both `Selecting`-only for sessions (unlike power, where mouse
   reach is unconditional) — there is no `Message::SessionFocused` mirroring
   `PowerFocused`; PLAN.md's own message list only ever names
   `SessionChosen`, so no hover-tracks-focus behaviour was added for pills.
5. **`style::button::list_row` was used for pills, not `selection_tile`.**
   The tiles above are square grid tiles at `radii.tile`; PLAN.md's own
   wording for sessions is "ivory pills below the field" — a plain pill at
   `radii.pill`, which is exactly `list_row`'s recipe (`selection_tile` is
   documented in `saola-theme` as `list_row`'s "exact recipe... at
   `radii.tile` instead of `radii.pill`", for grid tiles specifically).
6. **`cargo fmt` needed one pass** after writing the new code (mostly
   argument-wrapping in `session.rs`'s test fixtures and one `reveal.rs`
   assertion). Ran `cargo fmt` once, confirmed `cargo fmt --check` clean
   before the final verify run and the commit; no behaviour changed —
   same as Stage 6's identical note.

Everything else matches PLAN.md's Stage 7 bullets as written.

## What was NOT done, or is uncertain

- **The multi-session picker was never driven live.** `show_sessions #true`
  against a real `/usr/share/wayland-sessions/niri.desktop` is covered only
  by `modules::session::tests::parses_niris_own_shipped_desktop_file` (a
  pure parse of that exact file's contents, copied verbatim into the test)
  and by `reveal.rs`'s `Harness`-driven pill tests (which construct a
  fixture `session::List` directly rather than touching the filesystem, for
  hermeticity — see `modules::session`'s own doc comment on why discovery
  isn't async, and this file's "Deviations" #1). Nobody has seen the
  ivory/terracotta pill row actually rendered on screen. If Stage 8 or a
  later stage wants that: set `show_sessions #true` in a scratch config, add
  a second fake `.desktop` file to a scratch `wayland-sessions`-shaped
  directory (`WAYLAND_SESSIONS_DIR` is a hardcoded const, not yet
  overridable by config or env — see next bullet), and drive Tab into the
  pill row.
- **`WAYLAND_SESSIONS_DIR` is not configurable.** It's a `const` pointing at
  the real `/usr/share/wayland-sessions`, matching `modules::users::
  PASSWD_PATH`'s existing pattern (a real system path, with the
  *parsing* functions taking a path parameter for tests, not the constant
  itself). This is consistent with the crate's existing convention, not a
  gap introduced here, but it does mean `List::discover` itself can't be
  pointed at a test fixture directory without also flipping
  `config.show_sessions` and living with the real filesystem's actual
  `/usr/share/wayland-sessions` contents — which is exactly why the tests
  above call `discover_dir` directly instead.
- **No `Message::SessionFocused`.** See Deviation 4 — mouse hover over a
  session pill does not move the focus ring the way `TileFocused` does for
  tiles. This is a real (if minor) UX asymmetry between the two pill rows;
  PLAN.md's message list doesn't ask for it, so it was left out rather than
  added speculatively.
- **`selected_session`'s persistence across a roster/session-list reload
  never happens** in this stage, because there is no post-construction
  reload at all (unlike `users`, which gets `set_users` from an async
  `Task`) — see Deviation 1. If a future stage ever does make session
  discovery async, it will need the same "focus may be pointing at
  something the new list doesn't have" re-clamping `Reveal::set_users`
  already does for tiles.

## Upstream needs for saola-theme

None new this stage. `style::button::list_row` and `saola_theme::convert::
display_font`/`typography.size.screen_title` all already exist at the
pinned `saola-theme-v0.13.0` tag and were used as-is — no local
`TODO(saola-theme)` workaround was needed for anything Stage 7 touched.

## Gotchas for Stage 8 (contrib finalisation, README, packaging)

- **`contrib/niri-greeter.kdl` is unchanged by this stage** — the live run
  used a scratch copy with one line changed (capturing the greeter's exit
  code), never the committed file. Nothing here should surprise Stage 8.
- **The session-failed banner is now truly live**, not just rendered code:
  `record_start` actually writes `last-session-started-at` on every real
  start, so a *second* real run within 60s of a first would show "The last
  session ended unexpectedly." — worth knowing if Stage 8's own testing
  restarts the greeter against the same `state_dir` twice in quick
  succession and sees that banner; it is correct, not a bug.
- **`Effect::Start`'s field order is `{ username, session_name, cmd, env
  }`.** If Stage 8 touches `main.rs`'s `apply` or `reveal.rs`'s `hand_off`
  for any reason, keep the destructuring in sync — nothing enforces the
  order beyond the struct definition itself (it's not a tuple).
  `Harness::send`'s test-only destructure already uses `Effect::Start {
  cmd, env, .. }`, so it won't need touching for any *further* field
  additions either.
- **`STARTING_COPY` and the screen title's exact styling
  (`display_font`/`screen_title`/`on_ink.primary`) live in `reveal.rs`'s
  `starting_view`**, not in any config or theme override — if the README's
  "screen-reader gap" or "temperature deviation" sections (both already
  flagged in earlier stages per PLAN.md) need a similar "known deviation"
  callout for the session-name-agnostic title (this handoff's Deviation
  2), that's the natural place to add it in Stage 8's README pass.
- **No new `contrib/` files, no new root-owned paths, no new `install`
  command for Jordan.** This stage touched only `src/` — nothing changes
  in what Stage 8's packaging pass needs to print or ship.
