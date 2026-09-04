# Stage 3 handoff — window, wallpaper, clock, battery cluster

For the **Stage 4** subagent (users module, avatars, state file).

## Verify command result

```
cargo build && cargo clippy --all-targets -- -D warnings && cargo test
```

Exit 0. `cargo fmt --check` clean. 83 tests pass in the `saola-greeter` test
binary (up from Stage 2's 49), 22 in the `fake-greetd` one (unchanged) — 105
total, 71 distinct.

## The three items this stage was explicitly asked to answer

- **`fullscreen: true` vs. the niri window rule**: both kept, nothing
  observed fighting them. `window::Settings.fullscreen = true` plus
  `contrib/niri-greeter.kdl`'s `open-fullscreen true` window rule together
  produced a window that filled the whole nested-niri output at both scale 1
  and scale 1.5 (`niri msg windows` showed `Is floating: no`, tile size
  equal to the output's logical size, in both runs). If a future stage finds
  a conflict, `window::Settings.fullscreen` is the one to drop — the niri
  rule is what actually matters in production (greetd never runs a bare
  winit backend).
- **Scale 1.5 result**: clean. `niri msg output "Smithay Winit Unknown"
  scale 1.5` resized the output to 825×971 logical and the window followed
  exactly (`Window size: 825 x 971`); a screenshot (`grim`) showed the clock,
  date, and battery cluster all still correctly laid out and legible, no
  clipping, no misplaced cluster. See the nested-niri section below for the
  exact repro.
- **Unwritable/nonexistent `state_dir` behaviour**: silent, no crash, no
  degraded wallpaper. Live-verified (not just unit-tested): pointed
  `$SAOLA_GREETER_CONFIG` at a KDL file naming a `state_dir` two directories
  deep that did not exist at all
  (`/tmp/saola-greeter-stage3-unwritable-parent/nonexistent-child`). The
  greeter still rendered the configured wallpaper (a solid-blue test PNG)
  correctly for the full 20s run, and `ls
  /tmp/saola-greeter-stage3-unwritable-parent` afterward confirmed **the
  greeter never created it** — `wallpaper::write_cache`'s failure is
  swallowed with no `eprintln!` (deliberate — see `wallpaper.rs`'s module
  doc comment), and nothing else in this crate calls `create_dir_all` on
  `state_dir` (tmpfiles.d's job, per PLAN.md). `wallpaper::tests::
  an_unwritable_state_dir_still_loads_the_wallpaper` pins the same behaviour
  as a unit test.

## Files added or changed

| File | What |
|---|---|
| `src/config.rs` | **rewritten** — `GreeterConfig`, `/etc/saola/greeter.kdl` / `$SAOLA_GREETER_CONFIG`, no `$HOME`/XDG anywhere |
| `src/wallpaper.rs` | **rewritten** — `load(path, state_dir)`, `load_task`, cache under `state_dir` (not XDG) |
| `src/modules/clock.rs` | **new** — port of the lockscreen's clock module, `lock_date` token |
| `src/modules/battery.rs` | **new** — trimmed port of the panel's battery module, glyph + `NN%` |
| `src/modules/mod.rs` | declares `battery`, `clock` |
| `src/main.rs` | **rewritten** — real `iced::application`, `Greeter` state, `boot()` connects greetd |
| `src/backend.rs` | narrow `#[allow(dead_code)]`s added (see below) — no behavioral change |
| `src/greetd.rs` | narrow `#[allow(dead_code)]`s added (see below) — no behavioral change |

No `Cargo.toml`/`Cargo.lock` changes — Stage 1/2's dependency set already
covered everything this stage needed (`iced`'s `image`/`svg` features,
`zbus`, `chrono`, `kdl`, `image`).

## Config schema, as implemented (`src/config.rs`)

```kdl
greeter {
    wallpaper "/usr/share/saola/wallpaper.png"
    session_command "niri-session"
    show_sessions #false
    show_user_list #true
    hide_users "gdm" "sddm"
    failure_delay 2
    state_dir "/var/lib/saola-greeter"
}
```

`GreeterConfig` fields are plain values (`PathBuf`/`String`/`bool`/`u64`/
`Vec<String>`), not `Option`s — every knob has a concrete default, unlike
the lockscreen's `Option`-everywhere `LockscreenConfig`. `GreeterConfig::
load()` reads `$SAOLA_GREETER_CONFIG` (a **full file path**, not a
directory) or falls back to `/etc/saola/greeter.kdl` — `resolve_path`'s
whole chain is two rungs, deliberately: **no `$HOME`, no `$XDG_*` anywhere
in this file** (the greeter's home is `/`; this was explicitly checked
against grep before this stage's commit). Resilience rules mirror the
lockscreen's: missing file → defaults silently; unparseable KDL → warn once,
full defaults; one bad-typed knob → warn, default just that knob, keep the
rest.

`hide_users` reads every positional string argument off the node via
`KdlDocument::iter_args` (not `get_arg`, which only reads the first). Only
this stage's own knobs exist; Stage 4 does not need to touch `config.rs` to
read `hide_users`/`show_user_list` — both are already typed fields on
`GreeterConfig`, just currently unread outside tests (see the dead-code note
below).

## `wallpaper.rs`, as implemented

Same shape as the lockscreen's, with two deliberate differences:

1. **Cache location.** `<state_dir>/wallpaper.rgba`, where `state_dir` comes
   from `GreeterConfig` — never `$XDG_CACHE_HOME`/`~/.cache`. `load(path,
   state_dir)` and `load_task(path, state_dir)` both take it as a plain
   argument now (lockscreen's equivalents take no such argument — its cache
   dir is resolved internally from env vars this crate must not read).
2. **Cache-write failures are silent** (no `eprintln!`), by explicit Stage 3
   instruction — unlike every *decode* failure (unreadable file, undecodable
   bytes, zero dimensions), which still warns once. The reasoning is in the
   module doc comment: an unwritable `state_dir` is a boot-ordering/perms
   condition this module already tolerates indefinitely (next boot just
   re-decodes), not a wallpaper problem worth an `eprintln!` every single
   boot.

`decode`/`handle_from_dynamic_image` (the lockscreen's separately-testable
helpers, later reused by its avatar loader) were **not** carried over as
standalone functions — nothing in this crate calls them yet (no avatar
module exists until Stage 4), and a private helper with zero production
callers is dead code under `-D warnings`. `load()`'s slow path inlines the
same decode-then-check-dimensions logic instead. **If Stage 4's avatar
loading wants to share decode logic with the wallpaper path** (the way the
lockscreen's `modules::reveal::load_avatar` reuses its own
`wallpaper::decode`), reintroduce `pub(crate) fn decode(bytes: &[u8]) ->
Option<Handle>` at that point — the lockscreen's version is a clean
copy-paste, and it will have a real caller by then so no `#[allow]` will be
needed. Until then, avatar decoding can also just call `image::
load_from_memory` directly and roll its own zero-dimension check if that
reads more clearly for a 176px-cap use case (avatars don't need the 3840px
wallpaper cap or its RGBA disk cache).

The cache magic changed from the lockscreen's `SAOLAWP1` to `SAOLAWG1` (W-G
for "wallpaper, greeter") purely so the two crates' cache files can never be
mistaken for each other if a `state_dir` and an `$XDG_CACHE_HOME` ever
somehow pointed at the same path — the header layout and every other byte is
identical.

## `modules/clock.rs`, as implemented

Direct port. One real change from the lockscreen's copy: the date line uses
the new `theme.typography.size.lock_date` token (22px) instead of
`panel_heading` — `saola-theme` v0.13.0 added `lock_date` specifically so
the lockscreen and this greeter would agree on the number instead of each
picking one independently (see that token's own doc comment in
`saola-tokens`). **If a later saola-theme bump also migrates the lockscreen
onto `lock_date`, no action needed here — this crate already uses the
canonical token.**

`format_clock`/`format_date` are pure functions of an injected
`DateTime<Local>`, unit-tested without touching the wall clock — same
pattern as the lockscreen. `duration_until_next_minute` (real-time-only,
calls `Local::now()` internally) is **not** unit-tested, matching the
lockscreen's own choice — there's no injection seam for it without a bigger
refactor than this stage's scope.

## `modules/battery.rs`, as implemented

Trimmed port of the panel's. **Rendering differs from the panel on purpose**
(PLAN.md's binding decision): glyph *and* `NN%` render inline, always
together — the panel is icon-only with the percentage in a popover this
crate doesn't have. The zbus proxy trait here only declares `percentage`,
`state`, `is_present` (the panel's also tracks `time_to_empty`/
`time_to_full`/`energy_rate` for its popover's duration/wattage labels,
which this module has nowhere to show — including them would just be dead
fields). `Battery::is_present()` was written, found to have no caller, and
**deleted** rather than `#[allow(dead_code)]`'d — `view()`'s own early
return already handles hiding, so the accessor was pure surface area. If
Stage 6 (power cluster) needs to know battery presence to adjust spacing,
re-add it then with a real caller.

Icon: `theme.sizes.icon_bar` (16px), same as the panel's bar. Text:
`ui_font_regular(theme)` at `theme.typography.size.bar` (13px) — per
`convert::display_font`'s own doc comment ("use this face for
clocks/percentages too — IBM Plex's figures are already tabular"), though
note that comment is actually on `ui_font`, and this module uses
`ui_font_regular` (weight.regular, not weight.medium) since a resting status
readout shouldn't out-weight the clock. Icon+text gap: `theme.sizes.
pill_gap` (8px, "the icon↔label gap in a pill" per its own doc comment) —
picked over `lock_stack_gap` (20px, vertical rhythm between *lock-screen
stack* elements — the wrong axis and scale for a bare icon+label pair).

## `main.rs` — interfaces Stage 4 will touch

```rust
struct Greeter {
    theme: Theme,
    config: GreeterConfig,               // #[allow(dead_code)] on most fields — see below
    wallpaper: Option<image::Handle>,
    wallpaper_warmup: u8,
    clock: Clock,
    battery: Battery,
    backend: Option<Result<Arc<dyn Backend>, String>>,
}

enum Message {
    Clock(modules::clock::Message),
    Battery(modules::battery::Message),
    WallpaperLoaded(Option<image::Handle>),
    WallpaperWarmed,
    BackendConnected(Result<Arc<dyn Backend>, String>),
}
```

- `boot() -> (Self, Task<Message>)` loads config, kicks off the wallpaper
  decode and the greetd connect as two parallel `Task`s
  (`Task::batch([wallpaper_task, backend_task])`), and returns a `Greeter`
  with `wallpaper: None`, `backend: None` — both fill in via their
  respective `Message` variants once the tasks resolve. **Stage 4's roster
  load should follow this exact pattern**: build a third `Task::perform` in
  `boot`, add it to the same `Task::batch`, and add a `UsersLoaded(Roster)`
  message (PLAN.md's Architecture section already names this variant).
- `update`/`view`/`subscription`/`theme` are inherent methods on `Greeter`
  (not free functions) — `iced::application(Greeter::boot, Greeter::update,
  Greeter::view)` uses them as fn-pointers, which is why they all take
  `&self`/`&mut self` rather than a bare `State` parameter.
- **`backend: Option<Result<Arc<dyn Backend>, String>>`**: `None` while
  connecting, `Some(Err(_))` renders under the clock (see `view`), `Some(Ok(
  _))` is **not consumed by anything yet** — it is exactly the field Stage
  5's reveal machine needs (PLAN.md's Architecture: `struct Greeter {
  backend: Arc<dyn Backend>, .. }`). Stage 5 will want to unwrap this into a
  non-`Option` `Arc<dyn Backend>` once the reveal machine can actually
  render/retry a connect failure instead of just displaying it — that
  `Option`/`Result` nesting is this stage's placeholder, not a permanent
  shape to preserve.
- **The top-right cluster's empty power-button slot**: `main.rs::view`,
  the `cluster` `row!` — `row![self.battery.view(&self.theme).map(Message::
  Battery), Space::new()]`. The bare `Space::new()` is the second element;
  Stage 6 replaces it with the three power icon buttons (PLAN.md: "three
  icon buttons after the battery"). The row's spacing token is `theme.sizes.
  lock_stack_gap` (20px) and it sits in a `container` with `.align_right(Fill)
  .align_top(Fill)` and `theme.sizes.popover_padding` padding, layered as the
  topmost `stack!` entry in `view`.
- **Message::Debug is hand-written**, not derived — `BackendConnected`'s
  `Ok` arm holds `Arc<dyn Backend>`, which has no `Debug` impl (`Backend`
  doesn't require one — see `backend.rs`). The hand-written impl renders
  `BackendConnected(Ok(..))`/`BackendConnected(Err({err:?}))` and delegates
  `Clock`/`Battery` to their own derived `Debug`s. **When Stage 5 adds a
  `Reveal(reveal::Message)` variant carrying a `Password`, this hand-written
  impl is exactly where that arm needs its own redaction** — do not switch
  back to `#[derive(Debug)]` even if it would compile.
- **`exit_on_close_request: false`** on the window (a finding from reading
  iced's own source while wiring the window, not something PLAN.md called
  out explicitly): iced's default (`true`) lets a stray
  `WindowEvent::CloseRequested` end the run loop with `Ok(())`, which
  `iced::Result`'s `Termination` impl turns into **process exit 0** — the
  exact outcome the exit-code invariant exists to prevent, for a window with
  no close affordance and no legitimate reason to receive that event. Worth
  keeping in mind for Stage 9's audit: this is one more site (alongside the
  one true `exit(0)` arm Stage 5 will add) where "exit 0" could otherwise
  leak in from a place that isn't the reveal machine.

## Dead-code allows added this stage (all narrow, all named to Stage 5)

Per the orchestrator's stage-specific note, Stage 2's two module-level
`#[allow(dead_code)]` on `mod backend;`/`mod greetd;` in `main.rs` are
**gone**. `boot()` now calls `GreetdBackend::connect()`, which makes
`GreetdBackend`, `connect`/`connect_at`, and `socket_path` genuinely live —
but nothing in this stage's non-test build ever *calls* a `Backend` trait
method (`create_session`/`respond`/`cancel_session`/`start_session`), so
rustc's dead-code analysis flags the **trait's own method declarations**
(not the `impl Backend for GreetdBackend` block itself, which isn't
separately warned) as unreachable, and by extension every private helper
`GreetdBackend`'s impl chain calls: `NOT_CONNECTED`/`TRANSPORT_FAILED`,
`GreetdBackend::socket` (the field), `variant_name`, `log_request`,
`error_kind`, `map_response`, `round_trip`, `GreetdBackend::request`. Each
got its own `#[allow(dead_code)]` with a one-line `// Stage 5: ...` comment
naming why. **Delete every one of these the moment Stage 5's reveal machine
calls its first `Backend` method** — that single change should make the
whole chain live again and every allow removable in one pass; if any
survive removal, something in that chain is genuinely still unreached and
worth a second look rather than re-adding the allow.

Same treatment for `backend.rs`'s `Password` (struct + inherent `impl`
block), `Step` (enum), `StepFuture` (type alias), and the `Backend` trait
declaration itself — none are constructed/matched/named outside
`#[cfg(test)]` yet. `Greeter.config` (the field, not the type) also got a
narrow allow — `wallpaper`/`state_dir` are read out of it at boot before it
moves into the struct, but `hide_users`/`failure_delay`/`session_command`/
`show_sessions` have no reader yet (Stages 4/5/7 respectively).

## `saola-theme` v0.13.0 tokens confirmed present and used this stage

Beyond Stage 1's confirmed list: `typography.size.lock_clock` (168.0),
`typography.size.lock_date` (22.0, **new since Stage 1's check** — added to
`saola-tokens` specifically for this crate, per its own doc comment),
`sizes.lock_stack_gap` (20.0), `sizes.pill_gap` (8.0), `sizes.icon_bar`
(16.0), `sizes.popover_padding` (20.0), `typography.size.bar` (13.0),
`typography.size.secondary` (12.5, used for the connect-failure message),
`icon::{icon, battery_icon}`, `style::container::{ink_surface, scrim,
ScrimKind}`, `convert::{display_font, ui_font_regular, ColorExt}`,
`Theme::saola()`, `to_iced_theme`. All confirmed against the actual pinned
checkout under `~/.cargo/git/checkouts/saola-theme-*/`, not guessed.

## Nested-niri run (all three, foreground, `timeout 20`/`25`)

Environment had a live `WAYLAND_DISPLAY` and `niri 26.04` installed, so all
three ran for real (not just attempted):

1. **Baseline** (`fake-greetd --scenario password-ok`, default config — no
   `/usr/share/saola/wallpaper.png` on this machine): `niri msg windows`
   showed `App ID: "saola-greeter"`, `Is floating: no`, filling the
   1238×1457 winit output exactly. `grim` screenshot: solid ink background
   (correct fallback — no wallpaper file exists here), 168px serif clock
   "21:47", 22px date "Thu 03 Sep" below it, top-right cluster showing the
   real machine's battery via UPower ("75%", ivory, not charging) with no
   error text under the clock — confirming `GreetdBackend::connect()`
   **succeeded** against the fake server.
2. **Scale 1.5** (`niri msg output "Smithay Winit Unknown" scale 1.5`):
   output became 825×971 logical, window followed exactly, screenshot showed
   the same layout correctly scaled — no clipping, cluster still pinned
   top-right, clock still centred.
3. **Wallpaper + unwritable state_dir** (`$SAOLA_GREETER_CONFIG` pointing at
   a real PNG plus a two-levels-deep nonexistent `state_dir`): screenshot
   showed the wallpaper rendering correctly (cover-fit, `LockRest` gradient
   scrim visible at the edges), battery reading changed live between runs
   (75%→74%, confirming the D-Bus subscription updates), clock ticked
   21:47→21:48 between screenshots (confirming the minute-tick
   subscription), and the configured `state_dir` was **not** created by the
   greeter (`ls` failed afterward) — matching `wallpaper.rs`'s "tmpfiles.d's
   job, not this crate's" contract.

All three runs used a fixed short socket path (`/tmp/saola-greeter-
stage3.sock` — the scratchpad path is too long for `sun_path`, exactly as
this stage's orchestrator note warned) and were killed by their own
`timeout` after producing evidence; `fake-greetd` was killed alongside each.
No leftover niri/fake-greetd processes and no leftover `/tmp` files remain
from this stage's testing (verified with `ps aux` and `ls` after cleanup) —
the three processes still running under `ps aux | grep niri` afterward
(`niri --session`, `niri msg -j event-stream`, `xwayland-satellite`) are
Jordan's **real, outer** desktop session, not anything this stage started,
and were left untouched.

## Not done here, on purpose

- No live-reload, no `colors {}` config override (Stage 7's job on the
  lockscreen's own timeline; not asked for here).
- No click/keypress wake listener — Stage 5's reveal machine owns that
  subscription. Nothing wakes this stage's window early; it only redraws on
  the clock's minute tick, the battery's D-Bus pushes, and the wallpaper
  warm-up burst.
- No `Backend` method is ever called. `Some(Ok(backend))` just sits in
  `Greeter.backend`, unread by `view` (only the `Err` arm renders).
- No session-failed banner, no state file read — Stage 4 adds `state_file.
  rs`'s reader; this stage's `boot()` does not touch it at all.

(End of Stage 3 handoff.)
