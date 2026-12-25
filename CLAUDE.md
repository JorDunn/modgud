# Modgud — agent instructions

A greetd frontend for Midgard, a Linux desktop environment built in Rust. Closest
sibling and convention source: [saola-lockscreen](https://github.com/JorDunn/saola-lockscreen)
(this file is derived from its `CLAUDE.md`); [saola-panel](https://github.com/JorDunn/saola-panel)
is the convention source behind that. Themed from
[saola-theme](https://github.com/JorDunn/libmidgard). Target compositor: **niri**,
run as the greetd session compositor (`niri -c /etc/greetd/niri-greeter.kdl`), never
`ext-session-lock-v1` — this crate is a plain fullscreened window, not a locker.
Stack: stable iced 0.14, `greetd_ipc` (greetd's own IPC protocol; no PAM — greetd owns
that).

The crate, command and package are `modgud`; the package also installs
`midgard-greeter` as an alias for the command.

The design source of truth is `~/Developer/saola-theme/design/SAOLA-STYLE-GUIDE.md`
(copied into this repo at `docs/SAOLA-STYLE-GUIDE.md`), §7 "Greeter" especially:
"Wallpaper | Identical to lock plus a user list and a session list as ivory pills below
the field." Full context and the decisions behind this crate live in this repo's
`PLAN.md` — its **Architecture** section is binding and every stage subagent must read
it before making changes; this file is the second required read.

## Commands

```bash
cargo build
cargo test
cargo clippy --all-targets -- -D warnings   # CI gate — keep it green
cargo fmt --check                           # CI gate
```

There is no windowed `cargo run` worth reaching for directly: see the nested-niri
testing rule below for how live UI testing actually works (a throwaway niri instance
plus the in-repo fake greetd server, `src/bin/fake-greetd.rs`).

## Architecture

**2026-09-06 amendment (decided with Jordan):** config and state files migrated KDL →
TOML (`greeter.toml`, `state.toml`), hyphenated keys, matching saola-capture and
saola-files. PLAN.md's Stage 1/3 text predates this. `contrib/niri-greeter.kdl` is
niri's own config and stays KDL.

Single binary crate (an app, not a library — no workspace), mirroring saola-lockscreen's
and saola-panel's layout:

```
src/
├── main.rs                 # iced app: State/Message, subscription batch,
│                            # Effect→Task translation, exit
├── config.rs                # /etc/xdg/midgard/greeter.toml ($MIDGARD_GREETER_CONFIG) —
│                            # lockscreen config.rs port
├── backend.rs                # trait Backend + Step + Password (zeroize) + FakeBackend (cfg(test))
├── greetd.rs                 # GreetdBackend: tokio UnixStream at $GREETD_SOCK, one
│                            # request in flight
├── wallpaper.rs               # lockscreen wallpaper.rs port; cache under state dir
├── state_file.rs              # /var/lib/midgard-greeter/state.toml
└── modules/
    ├── clock.rs               # port; lock_clock + lock_date tokens
    ├── battery.rs              # panel port; glyph + percent; theme icons
    ├── power.rs                # login1 PowerOff/Reboot/Suspend via zbus; confirm-within-3s
    ├── users.rs                # AccountsService → passwd fallback; filter; avatars
    ├── session.rs              # session_command default; wayland-sessions when show_sessions
    ├── keyboard.rs             # caps-lock heuristic + niri-ipc layout name
    ├── focus.rs                # FocusTarget enum, Tab/arrow traversal
    └── reveal.rs               # THE state machine
```

`src/bin/fake-greetd.rs` is a scripted greetd server for dev/tests, over a unix socket.
See `PLAN.md`'s module map for the full picture including `contrib/`.

### Backend trait and Step (binding — see PLAN.md's "Backend trait and Step" section)

```rust
pub enum Step {
    Prompt { secret: bool, text: String },   // auth_message visible|secret
    Info(String),                            // auth_message info  (UI acks with Respond(None))
    Error(String),                           // auth_message error (UI acks with Respond(None))
    Success,                                 // session ready → start_session
    Failed(String),                          // error_type: auth_error — greetd session is GONE
    Unavailable(String),                     // error_type: error, transport/codec error, no socket
}

pub trait Backend: Send + Sync + 'static {
    fn create_session(&self, username: String) -> StepFuture;
    fn respond(&self, response: Option<Password>) -> StepFuture; // zeroized after write
    fn cancel_session(&self) -> StepFuture;
    fn start_session(&self, cmd: Vec<String>, env: Vec<String>) -> StepFuture;
}
```

`GreetdBackend` holds one `tokio::sync::Mutex<UnixStream>`; each method writes one
`Request`, reads one `Response`, maps it. Info/Error reach the UI, and the reveal
machine immediately returns `Effect::Respond(None)`.

### Reveal state machine (the security core — binding, see PLAN.md's full diagram)

```
Idle ──any key/click──▶ Selecting ──Enter/click tile──▶ Creating ──Step::Prompt──▶ Prompting
Prompting ──Enter──▶ Authenticating ──Step::Success──▶ Starting ──Step::Success──▶ Exiting (exit 0)
```

- Password buffer (`Password`, a `zeroize::Zeroizing<String>` with a hand-written,
  redacting `Debug`) is zeroized on every exit path.
- `greetd.rs` logs request *variant names* only; prompt text may be logged, responses
  never.
- `iced::exit()` is constructed in exactly one arm — `Starting` after `Step::Success` —
  reachable from nowhere else. See "The exit-code invariant" below.
- Failure delay, cancel races, and the state file's single write site are all specified
  in `PLAN.md`; read it before touching `modules/reveal.rs`.

## The exit-code invariant (binding, security-critical)

**`exit(0)` happens in exactly one place: the `Starting` state, after `Step::Success`,
when greetd's `start_session` has handed off to the real session.** Every other exit
path in this crate — a config error, a transport error, a panic recovered at the top of
`main`, Escape at `Idle`, a signal — is non-zero. A greeter that exits 0 after a failed
or abandoned login would hand control back to `niri msg action quit
--skip-confirmation` (see `contrib/niri-greeter.kdl`) looking like a clean handoff when
it is not; downstream tooling (systemd, greetd itself) must be able to trust exit 0 as
"a session actually started."

**That claim is about the state machine; `main.rs`'s `HANDED_OFF` flag is what makes it
true of the process too (Stage 10, `docs/REVIEW-v0.1.md` H-1).** `iced` 0.14 discards
winit's own `EventLoopError` on a Wayland-level failure (niri itself crashing, the
Wayland connection breaking), so `.run()` alone can return `Ok(())` with no
`Effect::Exit` ever having fired. `HANDED_OFF` is a `static AtomicBool`, stored **only**
in `Effect::Exit`'s arm — immediately before the crate's one `iced::exit()` call — and
read **only** by `main`'s `exit_code` function, which is the sole place that decides the
process's real exit code: `(Ok(()), true)` is 0, everything else is not. `grep -c
'HANDED_OFF.store' src/` must stay 1, the same one-producer property `iced::exit` itself
has.

**No `dev-*` cargo feature exists in this crate, and none should be added casually.**
The lockscreen's `dev-unlock` feature has no equivalent here: nested-niri dev testing
uses the in-repo scripted `fake-greetd` server (`src/bin/fake-greetd.rs`) as the
bypass — a real greetd conversation running against a fake backend, not a compiled-in
shortcut past auth. If a `dev-*` feature is ever added to this crate, copy the
release-build compile-time guard from `saola-lockscreen/src/main.rs:344-358`
(`#[cfg(all(feature = "dev-unlock", not(debug_assertions)))] compile_error!(...)`) —
adapted to the new feature name — so a release build with that feature enabled fails to
compile rather than shipping a bypass.

## The sudo rule (binding)

**No stage or agent working in this repo ever runs `sudo`, or any command that needs
root.** System-level files (greetd's config, the niri config it launches, polkit rules,
tmpfiles.d) are written under `contrib/` in this repo and never installed directly. When
such a file is ready, print the exact `install`/`cp` command for Jordan to run and
verify himself, e.g.:

```bash
sudo install -Dm644 contrib/greetd/config.toml.example /etc/greetd/config.toml
```

Never touch `/etc`, `/usr`, or `/var/lib` directly from an agent session.

## The nested-niri testing rule (binding)

This crate's whole job is running as the compositor a real login goes through.
**Live UI testing happens only inside a nested niri instance** — `niri -c
./contrib/niri-greeter.kdl` (never `--session`, never pointed at the real greetd socket)
with `GREETD_SOCK` pointed at the in-repo `fake-greetd` server. The real greetd is
touched only by Jordan, and only after Stage 9's security review.

## Other binding rules

- No `unwrap`/`expect`/`panic!`/indexing on any runtime path (clippy-enforced:
  `-D clippy::unwrap_used -D clippy::expect_used`). This is a login surface — a crash
  here can strand a real login, not just glitch a status bar.
- The async runtime is tokio, constructed once via iced's own `tokio` feature — no
  crate in this tree spins up a second `Runtime`. Tests use `#[tokio::test]`.
- Zero hardcoded colors or sizes. Every value comes from `saola_theme::tokens` and
  every widget style from `saola_theme::style` helpers, pinned at
  `saola-theme-v0.13.0`. If a needed style doesn't exist, add it to saola-theme (its
  own `CLAUDE.md` governs that repo) — don't restyle locally.
- Jordan is newer to Rust: comment the non-obvious (async ownership, the greetd
  conversation's framing, the reveal machine's effect plumbing) as teaching notes;
  prefer explicit code over clever abstraction.
- **Conventional Commits, one per stage.** Handoff files at
  `.claude/handoffs/handoff_stage_N.md`.

## Releases

`release-plz.toml` + `CHANGELOG.md` follow the lockscreen's and panel's setup (Keep a
Changelog, per-crate GitHub release + `{package}-v{version}` tags, prerelease gate on a
`-dev` version suffix). Not wired to CI until a later stage.
