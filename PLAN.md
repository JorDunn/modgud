---
project_type: rust
max_retries: 1
on_failure: halt
---

# saola-greeter — greetd greeter for the Saola DE (v0.1)

## Context

Jordan is building "Saola", a Linux desktop environment in Rust on the niri
compositor. Every surface is iced 0.14 and consumes `saola-theme`. Siblings to
mirror, not reinvent:

- **saola-theme** (`~/Developer/saola-theme`) — design-system workspace. Latest
  tag `saola-theme-v0.13.0` (crate 0.13.0). `design/SAOLA-STYLE-GUIDE.md` is
  binding. §7 line 401 specs this project: *"Greeter | Wallpaper | Identical to
  lock plus a user list and a session list as ivory pills below the field."*
  Line 198 adds the screen title: *greeter "Starting niri…" — Serif 400 · 44px*.
- **saola-lockscreen** (`~/Developer/saola-lockscreen`) — the closest relative.
  Its `CLAUDE.md:100` scopes the greeter out as "a future binary that reuses
  `auth.rs`/`modules::reveal`". Its `modules/reveal.rs` (Effect-returning state
  machine), `modules/clock.rs`, `wallpaper.rs` and `config.rs` are the ports.
  Its PAM `auth.rs` is **not** reused — greetd owns PAM.
- **saola-panel** (`~/Developer/saola-panel`) — `modules/battery.rs` (UPower
  over zbus) and `modules/niri.rs` (niri-ipc event stream) are the ports.

Today login goes through `tuigreet` (`/etc/greetd/config.toml`:
`command = "tuigreet --cmd niri-session"`, `user = "greeter"`). Goal: replace
it with `saola-greeter`, a greetd frontend that looks like the lock screen,
adds user tiles, a top-right battery + power cluster, and hands off to
`niri-session`.

**Decisions made with the user (binding):**

| Area | Decision |
|---|---|
| Backend | greetd IPC only (`greetd_ipc` 0.10.x, `tokio-codec` feature). No `pam-client2`. |
| Host | greetd runs `niri -c /etc/greetd/niri-greeter.kdl`; that config spawns `sh -c "saola-greeter; niri msg action quit --skip-confirmation"`. |
| UI | Plain iced 0.14 window, fullscreened by a niri window rule (`open-fullscreen true`). Not `iced_sessionlock`, not layer-shell. |
| Displays | Primary output only. Others solid Ink via `layout { background-color "#0C0A00" }`. Scale is iced's job; lid close is niri's. |
| Sessions | Saola only by default: `session_command "niri-session"`. Session pills behind `show_sessions false`; when on, discover `/usr/share/wayland-sessions/*.desktop`. |
| Users | Tiles with avatars by default; `show_user_list false` hides them; a "Not listed?" entry always offers a username prompt. Filter uid 1000..=60000 with a real login shell, plus `hide_users`. |
| Avatars | AccountsService when running; `/etc/passwd` fallback (the live path here — accounts-daemon is inactive). Initials disc fallback. |
| Reveal | At rest: clock + date centred, top-right battery + power cluster. Any key/click reveals tiles, last user preselected so typing goes straight to the prompt. Tile → avatar (88 px) → name → prompt (62 px). Escape and 30 s idle return to rest. |
| Auth UX | Full greetd conversation: visible/secret prompts, info (fingerprint), error, expired-password chain, wrong-password feedback, greeter-side escalating delay, transport-error message. Caps Lock indicator (key heuristic) and XKB layout name (niri-ipc). No layout-switch UI. |
| Power | Shutdown, reboot, suspend via logind D-Bus; polkit rule in `contrib/`; two-step confirm. |
| Battery | Port of the panel module. Always shown when present; glyph + percent; `accent_light` when charging. |
| Temperature | Not included. Deviation from §7, recorded in README. |
| Wallpaper | Greeter paints it (lockscreen `wallpaper.rs` port). `wallpaper "/usr/share/saola/wallpaper.png"`. Scrim via `scrim(ScrimKind::LockRest / LockAwake)`. |
| State | `/var/lib/saola-greeter/state.toml`: `last-user`, `last-session-started-at`. tmpfiles.d creates the dir `0750 greeter greeter`. |
| Handoff | After `start_session` success: title "Starting niri…" then `exit(0)`. If the previous start was < 60 s ago show "Session ended unexpectedly". |
| Idle | `swayidle -w timeout 300 'niri msg action power-off-monitors'` from the greeter kdl. |
| Plymouth | Not installed; Arch's `greetd.service` already has `After=plymouth-quit-wait.service`. Drop-in ships optional and untested. |
| Keyboard | Complete keyboard-only path with the 2 px terracotta focus ring. No other a11y in v0.1; screen-reader gap documented. |
| Config | TOML at `/etc/saola/greeter.toml`, `$SAOLA_GREETER_CONFIG` override. (2026-09-06 amendment: was KDL — see CLAUDE.md.) |
| Dev loop | In-repo scripted fake greetd (`src/bin/fake-greetd.rs`) over a unix socket; nested windowed niri launched as `niri -c contrib/niri-greeter.kdl`. |
| Theme | Pin `saola-theme-v0.13.0`. Use upstream helpers; never re-derive the lockscreen's local `field_style`/`disc_style`/`awake_scrim`. |

**Verified environment facts (2026-09-03):** greeter user `uid=966`, groups
`greeter`,`video`, home `/`. `/dev/dri/renderD128` is `0666` (wgpu works without
`render`). niri 26.04 accepts `background-color`, `open-fullscreen`,
`open-on-output`, `power-off-monitors`, `quit`. `swayidle` installed;
`plymouth`, `cage`, `fakegreet` absent. `niri-ipc 26.4.0` cached; `greetd_ipc`
not. Theme v0.13.0 ships `avatar::{Avatar, resolve, initials_from, view}`,
`style::button::selection_tile`, `style::container::{scrim, ScrimKind, disc}`,
`style::text_input::{prompt, prompt_rejected}`, `icon::{battery_icon,
Icon::MarkHorns}`, tokens `screen_title`, `lock_clock`, `lock_date`,
`avatar_lock`, `avatar_initials`, `field_lock`, `lock_stack_gap`,
`hit_target_touch`.

## Architecture

### Module map

```
saola-greeter/
├── Cargo.toml                 # bin crate; iced 0.14 [tokio,svg,image,advanced], saola-theme v0.13.0,
│                              # greetd_ipc [tokio-codec], tokio [net,io-util,time,sync,rt], zbus 5 [tokio],
│                              # niri-ipc =26.4.0, serde_json, toml 0.9, zeroize, chrono, image, libc
├── src/
│   ├── main.rs                # iced app: State/Message, subscription batch, Effect→Task translation, exit
│   ├── config.rs              # /etc/saola/greeter.toml ($SAOLA_GREETER_CONFIG) — lockscreen config.rs port
│   ├── backend.rs             # trait Backend + Step + Password (zeroize) + FakeBackend (cfg(test))
│   ├── greetd.rs              # GreetdBackend: tokio UnixStream at $GREETD_SOCK, one request in flight
│   ├── wallpaper.rs           # lockscreen wallpaper.rs port; cache under state dir
│   ├── state_file.rs          # /var/lib/saola-greeter/state.toml
│   └── modules/
│       ├── clock.rs           # port; lock_clock + lock_date tokens
│       ├── battery.rs         # panel port; glyph + percent; theme icons
│       ├── power.rs           # login1 PowerOff/Reboot/Suspend via zbus; confirm-within-3s
│       ├── users.rs           # AccountsService → passwd fallback; filter; avatars
│       ├── session.rs         # session_command default; wayland-sessions when show_sessions
│       ├── keyboard.rs        # caps-lock heuristic + niri-ipc layout name
│       ├── focus.rs           # FocusTarget enum, Tab/arrow traversal
│       └── reveal.rs          # THE state machine
├── src/bin/fake-greetd.rs     # scripted greetd server for dev/tests
├── contrib/{greetd/config.toml.example, niri-greeter.kdl, polkit/50-saola-greeter.rules,
│            tmpfiles.d/saola-greeter.conf, systemd/greetd.service.d/plymouth.conf, aur/PKGBUILD}
├── docs/SAOLA-STYLE-GUIDE.md  # copy of saola-theme/design/
└── CLAUDE.md, AGENTS.md, PLAN.md, CHANGELOG.md, README.md, LICENSE-MIT, LICENSE-APACHE,
    rust-toolchain.toml, rustfmt.toml, release-plz.toml
```

### Backend trait and Step (binding)

```rust
pub enum Step {
    Prompt { secret: bool, text: String },   // auth_message visible|secret
    Info(String),                            // auth_message info  (UI acks with Respond(None))
    Error(String),                           // auth_message error (UI acks with Respond(None))
    Success,                                 // session ready → start_session
    Failed(String),                          // error_type: auth_error — greetd session is GONE
    Unavailable(String),                     // error_type: error, transport/codec error, no socket
}
pub type StepFuture = Pin<Box<dyn Future<Output = Step> + Send + 'static>>;

pub trait Backend: Send + Sync + 'static {
    fn create_session(&self, username: String) -> StepFuture;
    fn respond(&self, response: Option<Password>) -> StepFuture; // zeroized after write
    fn cancel_session(&self) -> StepFuture;
    fn start_session(&self, cmd: Vec<String>, env: Vec<String>) -> StepFuture;
}
```

`GreetdBackend` holds one `tokio::sync::Mutex<UnixStream>`; each method writes
one `Request`, reads one `Response`, maps it. Info/Error reach the UI, and the
reveal machine immediately returns `Effect::Respond(None)`. The lockscreen's
single-shot `Authenticator` is replaced, not reused.

### App shape (main.rs)

```rust
struct Greeter { theme, config, wallpaper: Option<Handle>, clock, battery, power, keyboard,
                 users: users::Roster, sessions: session::List, reveal: reveal::Reveal,
                 backend: Arc<dyn Backend>, state_file: state_file::Handle }
enum Message { Clock(..), Battery(..), Power(..), Keyboard(..), UsersLoaded(Roster),
               WallpaperLoaded(Option<Handle>), WallpaperWarmed, Reveal(reveal::Message), Exit }
impl Debug for Message  // hand-written; delegates to reveal::Message's redacting Debug
```

`reveal::Message = { Woke, Dismissed, Tick, TileFocused(usize), TileChosen(UserId | NotListed),
UsernameChanged(String), Changed(Password), Submitted, SessionChosen(usize), Step(Step),
FailureDelayElapsed }`
`reveal::Effect = { None, Focus(widget::Id), CreateSession(String), Respond(Option<Password>),
Cancel, Start{cmd, env}, RecordStart(username), Exit }`
`main.rs` is the only place that turns effects into `Task`s.

### Reveal state machine (binding)

```
Idle ──any key/click──▶ Selecting (tiles; last_user preselected, or NotListed username field)
Selecting ──Enter/click tile──▶ Creating (Effect::CreateSession) ──Step::Prompt──▶ Prompting
Prompting ──Enter──▶ Authenticating (Effect::Respond(Some(pw)); field disabled)
Authenticating ──Step::Prompt──▶ Prompting            (expired-password chain, 2FA)
Authenticating ──Step::Info/Error──▶ Prompting + message + Effect::Respond(None)
Authenticating ──Step::Failed──▶ Delaying(n) ──FailureDelayElapsed──▶ Creating (same user)
Authenticating ──Step::Success──▶ Starting (Effect::RecordStart, then Effect::Start{cmd, env})
Starting ──Step::Success──▶ Exiting (Effect::Exit → iced::exit(), process exit 0)
Starting ──Step::Unavailable──▶ Prompting + message  (session must be re-created)
{Creating, Prompting, Authenticating, Delaying} ──Escape or 30 s idle──▶ Cancelling
        (Effect::Cancel) ──any Step──▶ Idle
Selecting ──Escape / 30 s idle──▶ Idle
```

- **Cancel races**: in `Cancelling` any `Step` is dropped and the machine goes
  `Idle`. A `Step` in `Idle`/`Selecting` is ignored with a content-free
  warning. Password buffer zeroized on every exit path.
- **Failure delay**: `failure_delay` (default 2 s) × failures this boot, capped
  at 5. Field disabled, "Incorrect password. Try again in N s.", 1 s tick. On
  elapse, re-create the session (greetd destroyed it on `auth_error`).
- **State file**: read once in `boot()`; written in exactly one place, the
  `Effect::RecordStart` arm, atomically (tmp + rename).
- **Security invariants** (Stage 9 audits them): `Password(Zeroizing<String>)`
  with redacted `Debug`; `Changed` and `Respond` have hand-written `Debug`;
  `greetd.rs` logs request variant names only; prompt text may be logged,
  responses never; `iced::exit()` constructed in exactly one arm, reachable
  only from `Starting` after `Success`; every other exit is non-zero; clippy
  `-D clippy::unwrap_used -D clippy::expect_used`; `Woke` carries no key
  content.

### Repo rules (carried into CLAUDE.md)

- **Sudo rule**: no stage ever runs `sudo` or touches `/etc`, `/usr`,
  `/var/lib`. Root-owned files live under `contrib/`; the stage prints the exact
  `install` commands for Jordan.
- **Nested-niri rule**: live UI testing happens only inside a throwaway
  windowed niri (`niri -c ./contrib/niri-greeter.kdl`, never `--session`) with
  `GREETD_SOCK` pointed at `fake-greetd`. The real greetd is touched only by
  Jordan, after Stage 9.
- No `unwrap`/`expect`/`panic!`/indexing on runtime paths. Async runtime is
  tokio via iced's feature; tests use `#[tokio::test]`.
- Conventional Commits, one per stage. Handoff files at
  `.claude/handoffs/handoff_stage_N.md`.

## Stage 1 — Crate skeleton, deps, contrib scaffolding

```yaml
model: sonnet
effort: low
tools: [Read, Write, Edit, Bash, Glob, Grep]
verify:
  files:
    - Cargo.toml
    - rust-toolchain.toml
    - rustfmt.toml
    - release-plz.toml
    - CLAUDE.md
    - AGENTS.md
    - CHANGELOG.md
    - LICENSE-MIT
    - LICENSE-APACHE
    - docs/SAOLA-STYLE-GUIDE.md
    - src/main.rs
    - src/modules/mod.rs
    - contrib/niri-greeter.kdl
    - contrib/greetd/config.toml.example
  command: cargo build && cargo clippy --all-targets -- -D warnings && niri validate -c contrib/niri-greeter.kdl
```

Read the Architecture section of `PLAN.md`, then
`~/Developer/saola-lockscreen/{CLAUDE.md,Cargo.toml,rust-toolchain.toml,rustfmt.toml,release-plz.toml,AGENTS.md}`
and the zbus / niri-ipc / tokio lines of `~/Developer/saola-panel/Cargo.toml`.

1. `git init` and `cargo init --name saola-greeter` (binary crate, no
   workspace). Copy the lockscreen's toolchain, rustfmt, release-plz and
   dual-license files verbatim. Copy
   `~/Developer/saola-theme/design/SAOLA-STYLE-GUIDE.md` to `docs/`.
2. Dependencies per the module map. `saola-theme = { git =
   "https://github.com/JorDunn/saola-theme", tag = "saola-theme-v0.13.0",
   version = "0.13.0" }` with the sibling's pinning comment. `greetd_ipc` with
   `tokio-codec`; `niri-ipc = "=26.4.0"`; `zbus` 5 with the `tokio` feature and
   no libdbus. Confirm every theme API named under "Verified environment facts"
   exists at that tag.
3. `src/main.rs` prints the version and exits 1 (no window yet). Empty
   `modules/mod.rs`; stub `config.rs`, `backend.rs`, `greetd.rs`,
   `wallpaper.rs`, `state_file.rs` with doc comments stating their roles.
4. `CLAUDE.md` derived from the lockscreen's, plus the Repo rules above and the
   exit-code invariant. State explicitly: "no `dev-*` feature; `fake-greetd` is
   the bypass. If one is ever added, copy the `compile_error!` release guard
   from `saola-lockscreen/src/main.rs:344-358`."
5. `contrib/niri-greeter.kdl`: `spawn-at-startup "sh" "-c" "saola-greeter; niri
   msg action quit --skip-confirmation"`; `spawn-at-startup "swayidle" "-w"
   "timeout" "300" "niri msg action power-off-monitors"`; `layout {
   background-color "#0C0A00" }`; `window-rule { match app-id="saola-greeter";
   open-fullscreen true }`; `hotkey-overlay { skip-at-startup }`; `input {
   keyboard { xkb { } } }` with a commented `options "grp:alt_shift_toggle"`
   example. Must pass `niri validate`.
6. `contrib/greetd/config.toml.example`: `[terminal] vt = 1`,
   `[default_session] command = "niri -c /etc/greetd/niri-greeter.kdl"`,
   `user = "greeter"`.
7. `CHANGELOG.md` with an `[Unreleased]` section; `AGENTS.md` mirroring the
   sibling. Commit `chore: crate skeleton and contrib scaffolding`.

Handoff: resolved dependency versions, feature-unification surprises (iced's
tokio vs zbus's), theme v0.13.0 API names confirmed present.

## Stage 2 — Fake greetd server, Backend trait, greetd client (no UI)

```yaml
model: opus
effort: high
skill: test-driven-development
tools: [Read, Write, Edit, Bash, Glob, Grep]
depends_on: [1]
verify:
  files:
    - src/backend.rs
    - src/greetd.rs
    - src/bin/fake-greetd.rs
  command: cargo build --bins && cargo clippy --all-targets -- -D warnings && cargo test
```

Read Architecture "Backend trait and Step", `man 7 greetd-ipc`, and
`~/Developer/saola-lockscreen/src/auth.rs` (the `Password` newtype, redacted
`Debug`, boxed-future shape). Stage 1 handoff.

1. `backend.rs`: `Step`, `StepFuture`, `Backend`, `Password(Zeroizing<String>)`
   with a redacting `Debug`, and `FakeBackend` (`cfg(test)`) driven by a
   scripted `VecDeque<Step>`.
2. `greetd.rs`: `GreetdBackend::connect() -> Result<Self, String>` from
   `$GREETD_SOCK`; one `tokio::sync::Mutex<UnixStream>`; `Request::write_to` /
   `Response::read_from` from the tokio codec; map `AuthMessage` types to
   `Step::Prompt{secret}` / `Info` / `Error`, `Error{auth_error}` to
   `Failed`, `Error{error}` and codec errors to `Unavailable`. Log request
   variant names only, never bodies.
3. `src/bin/fake-greetd.rs`: binds the path in `$GREETD_SOCK` (removing a stale
   socket file), serves one client at a time, `--scenario {password-ok,
   password-wrong, expired-password, fingerprint-info, greetd-error, slow}`,
   `--password` (default `hunter2`). Scripts: password-ok = secret "Password:"
   → success; password-wrong = `auth_error` "pam_authenticate: Authentication
   failure", after which a fresh `create_session` is required; expired-password
   = secret → info "You are required to change your password immediately" →
   secret "Current password:" → secret "New password:" → secret "Retype new
   password:" → success; fingerprint-info = info "Place your finger on the
   reader" → 3 s → success; greetd-error = `error` on `create_session`; slow =
   5 s before each reply. `start_session` always answers success and the fake
   prints the received `cmd`/`env` to stdout.
4. Tests (`#[tokio::test]`): spawn the fake listener in-process on a socket
   under `std::env::temp_dir()` and drive `GreetdBackend` through every
   scenario asserting the exact `Step` sequence; a redaction test that
   `format!("{:?}", ..)` of a `Password`-bearing value contains no password
   bytes; a `FakeBackend` sanity test.
5. Commit `feat: greetd backend and scripted fake server`.

Handoff: Step mapping table as implemented, fake-server CLI, codec error
variants observed, the socket path convention used by tests.

## Stage 3 — Window and visuals: wallpaper, clock, date, battery cluster

```yaml
model: sonnet
effort: medium
skill: test-driven-development
tools: [Read, Write, Edit, Bash, Glob, Grep]
depends_on: [2]
verify:
  files:
    - src/main.rs
    - src/config.rs
    - src/wallpaper.rs
    - src/modules/clock.rs
    - src/modules/battery.rs
  command: cargo build && cargo clippy --all-targets -- -D warnings && cargo test
```

Read `~/Developer/saola-lockscreen/src/main.rs` (boot, wallpaper warm-up ticks,
subscription batch at lines 693-754, redacting `Debug` at 825-842),
`wallpaper.rs`, `config.rs`, `modules/clock.rs`; and
`~/Developer/saola-panel/src/modules/battery.rs`. Stage 2 handoff.

1. `config.rs`: `/etc/saola/greeter.toml` or `$SAOLA_GREETER_CONFIG`, bare
   top-level keys `wallpaper`, `session-command`, `show-sessions`,
   `show-user-list`, `hide-users = ["a", "b"]`, `failure-delay`, `state-dir`.
   Defaults: `/usr/share/saola/wallpaper.png`, `niri-session`, false, true,
   empty, 2, `/var/lib/saola-greeter`. Missing file → defaults; bad values →
   warning + default. Never touch `$HOME` or XDG dirs (greeter's home is `/`).
2. `main.rs`: `iced::application(...)` with `window::Settings { fullscreen:
   true, decorations: false, platform_specific: { application_id:
   "saola-greeter" } }`, theme from `saola_theme`, `boot()` returning tasks for
   wallpaper decode. Hand-written `Debug` on `Message`.
3. `wallpaper.rs` port: decode, downscale to 3840, `Handle::from_rgba`, cache
   at `<state_dir>/wallpaper.rgba` (write failure silent), solid Ink fallback.
   `ScrimKind::LockRest` over it at rest.
4. `modules/clock.rs` port: `lock_clock` (168) serif tabular, date at
   `lock_date` (22), format `"%a %d %b"`.
5. `modules/battery.rs` port using `saola_theme::icon::{icon, battery_icon}`:
   glyph + `NN%`, `accent_light` while charging, hidden when no battery; placed
   in a top-right `row` with `lock_stack_gap` spacing and an empty slot for
   Stage 6's power buttons.
6. Tests: config fixtures (missing file, each knob, bad values); clock and date
   formatting from injected timestamps; wallpaper cache key round-trip.
7. Run once inside nested niri (`niri -c ./contrib/niri-greeter.kdl` with
   `PATH=$PWD/target/debug:$PATH` and `GREETD_SOCK` at a running
   `fake-greetd`), at scale 1.5 too. Commit `feat: window, wallpaper, clock and
   battery cluster`.

Handoff: whether `fullscreen: true` and the niri rule coexist or the rule alone
is kept; scale-1.5 result; behaviour when the cache dir is unwritable.

## Stage 4 — Users module, avatars, state file

```yaml
model: sonnet
effort: medium
skill: test-driven-development
tools: [Read, Write, Edit, Bash, Glob, Grep]
depends_on: [3]
verify:
  files:
    - src/modules/users.rs
    - src/state_file.rs
  command: cargo build && cargo clippy --all-targets -- -D warnings && cargo test
```

Read Architecture, Stage 3 handoff, `~/Developer/saola-theme` at tag v0.13.0:
`crates/saola-theme/src/avatar.rs`.

1. `modules/users.rs`: `User { name, display_name, uid, avatar:
   saola_theme::avatar::Avatar }`, `Roster`. `async fn discover(&Config) ->
   Roster` tries `org.freedesktop.Accounts` on the system bus via
   `#[zbus::proxy]` (`ListCachedUsers`, then `UserName`, `RealName`,
   `IconFile`, `SystemAccount`, `Locked`) and on any error parses
   `/etc/passwd` directly (GECOS field 0 as display name).
2. Pure `filter(rows, &Config) -> Vec<User>`: uid 1000..=60000, shell not
   ending in `nologin` or `false`, not in `hide_users`, not `SystemAccount`.
   Unit-tested with fixture rows.
3. Avatars via `Avatar::resolve` (icon file → decoded and downscaled to 176 px
   → else initials from `initials_from`).
4. `state_file.rs`: TOML `last-user = "jordan"`, `last-session-started-at =
   1725350000`, `last-session = "niri"`; `read(dir)` (missing or garbage →
   default) and atomic `write(dir, &State)` (tmp + rename). Tests in a temp
   dir.
5. Roster loads as a `Task` from `boot()`; `UsersLoaded` stores it. Idle needs
   no roster. Commit `feat: user discovery, avatars and state file`.

Handoff: which discovery path is live on this machine (passwd), avatar sizes,
state-file schema.

## Stage 5 — Reveal state machine and full auth UX

```yaml
model: opus
effort: high
skill: test-driven-development
tools: [Read, Write, Edit, Bash, Glob, Grep]
depends_on: [4]
verify:
  files:
    - src/modules/reveal.rs
    - src/modules/focus.rs
    - src/main.rs
  command: cargo build && cargo clippy --all-targets -- -D warnings -D clippy::unwrap_used -D clippy::expect_used && cargo test
```

Read Architecture "Reveal state machine" (binding),
`~/Developer/saola-lockscreen/src/modules/reveal.rs` in full, and the Stage 2
and 4 handoffs.

1. `modules/focus.rs`: `FocusTarget { Tile(usize), NotListed, Field,
   Session(usize), Power(PowerAction) }` with Tab / Shift-Tab / arrow traversal
   as pure functions, unit-tested.
2. `modules/reveal.rs`: the states, messages, effects and transitions from
   Architecture. `update(&mut self, Message, Instant) -> Effect` stays pure;
   `main.rs` translates effects to `Task`s with exactly one `Effect::Exit` arm
   calling `iced::exit()`.
3. View: `ScrimKind::LockAwake` when not Idle; tiles via
   `button::selection_tile` wrapping `avatar::view(t, avatar,
   sizes.avatar_lock)` + name, `hit_target_touch` minimum; prompt via
   `text_input::prompt` / `prompt_rejected` (rejected style for 1.2 s after
   `Failed`), `secure(secret)`, height `field_lock`, `password_input_id()`;
   message line under the field; "Not listed?" tile opens a visible username
   field; session-failed banner from the state file when the last start was
   < 60 s ago; 30 s idle `Tick` as in the lockscreen; global
   `event::listen_with` mapping key/click to `Woke`/`Dismissed`.
4. Tests with `FakeBackend`: ok path; wrong → Delaying → auto re-create with
   escalating delay; expired chain of four prompts; info auto-ack; greetd-error
   → message and back to Selecting; Escape during Authenticating → Cancel →
   late Step ignored; idle timeout during Prompting → Cancel; Submitted while
   Authenticating is a no-op; `Exit` only reachable from Starting + Success
   (mirror the lockscreen's `unlock_is_produced_by_exactly_one_state_and_message`
   test); password buffer empty after `Respond`.
5. Nested-niri run through every fake scenario. Commit `feat: reveal state
   machine and greetd auth flow`.

Handoff: final Message/Effect/State enums, test inventory, greetd_ipc
surprises under iced's runtime.

## Stage 6 — Power controls, polkit, caps-lock and layout indicators

```yaml
model: sonnet
effort: medium
skill: test-driven-development
tools: [Read, Write, Edit, Bash, Glob, Grep]
depends_on: [5]
verify:
  files:
    - src/modules/power.rs
    - src/modules/keyboard.rs
    - contrib/polkit/50-saola-greeter.rules
  command: cargo build && cargo clippy --all-targets -- -D warnings && cargo test
```

Read Stage 5 handoff and `~/Developer/saola-panel/src/modules/niri.rs:440-475`
(niri-ipc event-stream subscription pattern).

1. `modules/power.rs`: `#[zbus::proxy]` on `org.freedesktop.login1.Manager`
   with `power_off`, `reboot`, `suspend` (`interactive = false`); three icon
   buttons after the battery in the top-right cluster, following §7 "Power
   menu: bare icons, one shared label". Icons `Power`, `RotateCw` (reboot),
   `Moon` (suspend) and `UserRound` (the "Not listed?" tile) were requested
   upstream in `saola-theme` on 2026-09-03; if the pinned tag lacks them, embed
   the Lucide SVGs locally under `assets/icons/` with a `TODO(saola-theme)`
   and swap to `saola_theme::icon::Icon` when a tag ships them. `Confirm { action,
   armed_at }` executes on a second click or Enter within 3 s and shows "Click
   again to shut down" (etc.); D-Bus error → message line.
2. `contrib/polkit/50-saola-greeter.rules`: `subject.user == "greeter"` and
   `action.id` in `org.freedesktop.login1.{power-off,reboot,suspend}` plus the
   `-multiple-sessions` variants → `polkit.Result.YES`.
3. `modules/keyboard.rs`: caps-lock heuristic — on `KeyPressed` with an
   alphabetic `Key::Character`, `caps = c.is_uppercase() != modifiers.shift()`;
   toggle on `Named::CapsLock`; shown as "Caps Lock on" under the field.
   Layout name via niri-ipc `Request::KeyboardLayouts` once, then an event
   stream mapping `KeyboardLayoutSwitched` / `KeyboardLayoutsChanged`; shown
   only when more than one layout is configured.
4. Tests: caps heuristic table; confirm-window expiry; keyboard events never
   carry key content into `reveal::Message::Woke`.
5. Commit `feat: power controls, caps-lock and layout indicators`.

Handoff: icon names used, layout event wiring, note that nested tests exercise
login1 as Jordan (not `greeter`) so the polkit rule is unverified until the
real smoke test.

## Stage 7 — Sessions, "Starting niri…" handoff, session-failed return

```yaml
model: sonnet
effort: medium
skill: test-driven-development
tools: [Read, Write, Edit, Bash, Glob, Grep]
depends_on: [6]
verify:
  files:
    - src/modules/session.rs
    - src/modules/reveal.rs
    - src/main.rs
  command: cargo build && cargo clippy --all-targets -- -D warnings && cargo test
```

Read Stage 6 handoff and `/usr/share/wayland-sessions/niri.desktop`.

1. `modules/session.rs`: `Session { name, exec: Vec<String>, desktop_names }`.
   Default list is one entry from `session_command` (whitespace split; document
   the quoting limitation). With `show_sessions true`, parse
   `/usr/share/wayland-sessions/*.desktop` (`Name`, `Exec`, `DesktopNames`),
   sorted; ivory pills below the field, terracotta when selected; remembered as
   `last-session` in the state file.
2. `Effect::Start { cmd, env }` with `env = ["XDG_SESSION_TYPE=wayland",
   "XDG_CURRENT_DESKTOP=<desktop_names or niri>"]`. `Effect::RecordStart`
   writes the state file first.
3. Starting view: `screen_title` (44 px serif) "Starting niri…" centred over
   the `LockAwake` scrim; on `Step::Success` → `Effect::Exit` → exit 0.
4. Session-failed banner wiring end-to-end.
5. Nested-niri run against `fake-greetd --scenario password-ok` must show the
   title, then the nested niri quits; `echo $?` of the greeter is 0 and the
   fake prints the expected `cmd`/`env`. Commit `feat: session selection and
   start handoff`.

Handoff: exact `cmd`/`env` sent, observed exit code.

## Stage 8 — contrib finalisation, README (ASD-STE100), packaging

```yaml
model: sonnet
effort: medium
tools: [Read, Write, Edit, Bash, Glob, Grep]
depends_on: [7]
verify:
  files:
    - contrib/niri-greeter.kdl
    - contrib/greetd/config.toml.example
    - contrib/tmpfiles.d/saola-greeter.conf
    - contrib/systemd/greetd.service.d/plymouth.conf
    - contrib/polkit/50-saola-greeter.rules
    - contrib/aur/PKGBUILD
    - README.md
    - .ste-glossary.yml
  command: niri validate -c contrib/niri-greeter.kdl && cargo build --release && cargo clippy --all-targets -- -D warnings
```

Read-only first: `systemctl cat greetd.service`, `pacman -Ql greetd`,
`~/Developer/saola-lockscreen/contrib/aur/PKGBUILD` and `README.md`,
`~/.claude/CLAUDE.md` "Style Guide Links" for the `ste100 check` invocation.

1. `contrib/tmpfiles.d/saola-greeter.conf`: `d /var/lib/saola-greeter 0750
   greeter greeter -`. A commented sysusers line `m greeter render` for
   machines whose render node is `0660`.
2. `contrib/systemd/greetd.service.d/plymouth.conf` (`[Unit]
   After=plymouth-quit-wait.service`, `[Service] ExecStartPre=-/usr/bin/plymouth
   quit --retain-splash`) marked optional and untested — plymouth is absent
   here and the stock unit already orders after `plymouth-quit-wait`.
3. `contrib/aur/PKGBUILD` from the lockscreen template: `depends` minus `pam`,
   plus `greetd`, `niri`, `swayidle`; installs the binary, contrib files,
   tmpfiles, polkit rule, `/etc/greetd/niri-greeter.kdl` as `backup=`.
4. `README.md` in ASD-STE100: purpose, install commands (printed for Jordan,
   never run), config reference, dev loop with `fake-greetd`, the temperature
   deviation from §7, the screen-reader gap, wallpaper continuity note (the
   lockscreen must point at the same image). Technical Names in
   `.ste-glossary.yml`; `ste100 check --text-type description --glossary
   .ste-glossary.yml README.md` exits 0.
5. `CHANGELOG.md` `[Unreleased]` reflects every stage. Commit `docs: README,
   packaging and contrib files`.

Handoff: the exact root command list for the human.

## Stage 9 — Security review (read-only)

```yaml
model: opus
effort: high
tools: [Read, Grep, Glob, Bash]
depends_on: [8]
verify:
  files:
    - docs/REVIEW-v0.1.md
```

Adversarial review; no source edits. Read Architecture "Security invariants"
and every handoff. Mirror `~/Developer/saola-lockscreen/docs/REVIEW-v0.1.md`
in shape.

Audit: (1) exit reachability — every `iced::exit` / `process::exit` site,
prove exit 0 only from `Starting` + `Success`; (2) `Step` handling in every
state incl. cancel races and duplicate responses; (3) secret hygiene —
`Password` lifetime, zeroize on Escape/idle/Failed paths, every `Debug` impl,
every log line, fake-server output; (4) panic surface (`unwrap`, `expect`,
indexing, `as` casts on uid); (5) privilege surface (polkit rule scope, state
dir perms, wallpaper cache written as `greeter`, `hide_users` bypass); (6)
input edge cases (submit while Authenticating, Enter on power buttons, caps
heuristic misfire); (7) `cargo tree` for duplicates and unmaintained crates.
Findings ordered by severity with file:line and fix sketches; state what was
checked and found clean.

Handoff: the findings list with must-fix / should-fix / won't-fix labels.

## Stage 10 — Fixes and release prep

```yaml
model: sonnet
effort: medium
skill: test-driven-development
tools: [Read, Write, Edit, Bash, Glob, Grep]
depends_on: [9]
verify:
  files:
    - CHANGELOG.md
    - docs/REVIEW-v0.1.md
  command: cargo build --release && cargo clippy --all-targets -- -D warnings && cargo test
```

Read Stage 9 handoff and `docs/REVIEW-v0.1.md`.

1. Fix every must-fix, test-first; document won't-fix items in
   `CHANGELOG.md` and mark them in the review doc.
2. Version stays `0.1.0-dev` in `Cargo.toml` until the real-greetd smoke test
   passes; release-plz handles the bump after.
3. Print the smoke-test procedure for Jordan (from a second VT or SSH; never
   run by the agent):

   ```
   sudo install -Dm755 target/release/saola-greeter /usr/local/bin/saola-greeter
   sudo install -Dm644 contrib/niri-greeter.kdl /etc/greetd/niri-greeter.kdl
   sudo install -Dm644 contrib/tmpfiles.d/saola-greeter.conf /usr/lib/tmpfiles.d/saola-greeter.conf && sudo systemd-tmpfiles --create
   sudo install -Dm644 contrib/polkit/50-saola-greeter.rules /etc/polkit-1/rules.d/50-saola-greeter.rules
   sudo install -Dm644 <wallpaper> /usr/share/saola/wallpaper.png
   sudo cp /etc/greetd/config.toml /etc/greetd/config.toml.bak && sudo cp contrib/greetd/config.toml.example /etc/greetd/config.toml
   sudo systemctl restart greetd
   ```

   Checks: greeter on VT1; wrong password gives terracotta feedback; correct
   password starts `niri-session`; `journalctl -u greetd -b` shows no secrets;
   `/var/lib/saola-greeter/state.toml` updated; shutdown asks to confirm then
   powers off. Roll back with the `.bak`.
4. Commit `fix: security review follow-ups`.

Handoff: fixed vs deferred list, smoke-test sequence as printed.

## Verification (whole plan)

- **Unit tests** (`cargo test`, no network, no real greetd): reveal transitions
  per scenario via `FakeBackend`; cancel, late-Step and idle races; `Exit`
  reachability; config fixtures; user filter table; state-file round-trip;
  caps-lock table; focus traversal; `Debug` redaction; greetd client against
  the in-process fake for all six scenarios.
- **Nested niri + fake greetd** (agent may run):
  1. `cargo build --bins`
  2. `GREETD_SOCK=/run/user/$(id -u)/fake-greetd.sock ./target/debug/fake-greetd --scenario password-ok &`
  3. `PATH=$PWD/target/debug:$PATH GREETD_SOCK=/run/user/$(id -u)/fake-greetd.sock niri -c ./contrib/niri-greeter.kdl &`
     (never `--session`); note the printed `wayland-N` and IPC socket.
  4. `NIRI_SOCKET=<nested> niri msg output winit scale 1.5`; `niri msg windows`
     shows `saola-greeter` fullscreen.
  5. Click into the nested window: at-rest → tiles → password → "Starting
     niri…" → nested niri quits. Repeat per scenario.
  6. `pkill -f fake-greetd`.
- **Real greetd smoke test**: Stage 10's printed procedure, run by Jordan only.

## Risks and open questions

- `window::Settings.fullscreen` may fight the niri rule; Stage 3 keeps one.
- greeter's home is `/`: every writable path goes through `state_dir`.
- AccountsService absent here: the passwd path is what gets exercised.
- `/usr/share/saola/wallpaper.png` does not exist yet; the lockscreen reads a
  `~/`-relative path, so continuity needs both pointing at one image.
- Info/Error auto-ack must still be sent while a Cancel is pending, or greetd
  stalls.
- Power actions in nested testing run as Jordan; polkit is exercised only in
  the real smoke test.
- The greeter's niri instance quits before `niri-session` draws, so a brief VT
  blank at that hop is unavoidable.
- Session `Exec` parsing is whitespace-split only in v0.1.
- Recorded deviations: no temperature module; no screen-reader support;
  plymouth drop-in untested.
