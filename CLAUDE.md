# Modgud — agent instructions

A greetd frontend for Midgard, a Linux desktop environment built in Rust. Closest
sibling and convention source: [saola-lockscreen](https://github.com/MidgardDesktop/gleipnir)
(this file is derived from its `CLAUDE.md`); [saola-panel](https://github.com/MidgardDesktop/hlidskjalf)
is the convention source behind that. Themed from
[libmidgard](https://github.com/MidgardDesktop/libmidgard). Target compositor: **niri**,
run as the greetd session compositor (`niri -c /etc/greetd/niri-greeter.kdl`), never
`ext-session-lock-v1` — this crate is a plain fullscreened window, not a locker.
Stack: stable iced 0.14, `greetd_ipc` (greetd's own IPC protocol; no PAM — greetd owns
that).

The crate, command and package are `modgud`; the package also installs
`midgard-greeter` as an alias for the command.

The design source of truth is libmidgard's
[Midgard style guide](https://github.com/MidgardDesktop/libmidgard/blob/libmidgard-v2.6.0/design/MIDGARD-STYLE-GUIDE.md)
at the pinned tag, and the "Greeter" row of its §7 especially, with
[TOUCH.md](https://github.com/MidgardDesktop/libmidgard/blob/libmidgard-v2.6.0/design/TOUCH.md)
for touch. This repo keeps no copy. When the pin moves, move
every link to the tag: the ones here, in `README.md` and in `docs/ARCHITECTURE.md`.

**Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) before making changes.** It holds the
design decisions, the module map, the backend contract, the reveal state machine and the
security invariants. The sections it marks binding are binding. The old build plan,
`PLAN.md`, is retired and ignored by git: do not work from a leftover copy.

## Workflow

Work is planned as GitHub issues on the project board, one task per issue.
[docs/DISPATCH.md](docs/DISPATCH.md) names the board, the branches, the gate and what
needs Jordan.

- Cut a branch `task/<issue number>-<slug>` from `dev`, and open a pull request into
  `dev`. Never target `main` with a task.
- Run the gate in `docs/DISPATCH.md` before every push.
- A task pull request is squash merged, so its title is the commit on `dev` and must be a
  Conventional Commit.
- Record assumptions and anything the next task needs in the pull request. There are no
  handoff files.

## Commands

```bash
cargo build
cargo test
cargo clippy --all-targets -- -D warnings   # CI gate — keep it green
cargo fmt --check                           # CI gate
```

The full gate, with the `unwrap`/`expect` lints, is in `docs/DISPATCH.md`.

There is no windowed `cargo run` worth reaching for directly: see the nested-niri
testing rule below for how live UI testing actually works (a throwaway niri instance
plus the in-repo fake greetd server, `src/bin/fake-greetd.rs`).

## Architecture

Single binary crate: an app, not a library, and no workspace. The module map and the
contracts are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Read its "Reveal state
machine" and "Security invariants" sections before touching `src/modules/reveal.rs`,
`src/greetd.rs` or `src/backend.rs`.

Config and state files are TOML with hyphenated keys, matching saola-capture and
saola-files. `contrib/niri-greeter.kdl` is niri's own config and stays KDL.

The security rules in short:

- The password buffer (`Password`, a `zeroize::Zeroizing<String>` with a hand-written,
  redacting `Debug`) is zeroized on every exit path.
- `greetd.rs` logs request *variant names* only; prompt text may be logged, responses
  never.
- `iced::exit()` is constructed in exactly one arm — `Starting` after `Step::Success` —
  reachable from nowhere else.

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
true of the process too (`docs/REVIEW-v0.1.md` H-1).** `iced` 0.14 discards
winit's own `EventLoopError` on a Wayland-level failure (niri itself crashing, the
Wayland connection breaking), so `.run()` alone can return `Ok(())` with no
`Effect::Exit` ever having fired. `HANDED_OFF` is a `static AtomicBool`, stored **only**
in `Effect::Exit`'s arm — immediately before the crate's one `iced::exit()` call — and
read **only** by `main`'s `exit_code` function, which is the sole place that decides the
process's real exit code: `(Ok(()), true)` is 0, everything else is not. CI's
`exit-guard` job checks that there is still exactly one `HANDED_OFF.store` in `src/`, the
same one-producer property `iced::exit` itself has.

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

**No agent working in this repo ever runs `sudo`, or any command that needs
root.** The one exception is inside a throwaway VM, under its own rule below.
System-level files (greetd's config, the niri config it launches, polkit rules,
tmpfiles.d) are written under `contrib/` in this repo and never installed on the host.
When such a file is ready, print the exact `install`/`cp` command for Jordan to run and
verify himself, e.g.:

```bash
sudo install -Dm644 contrib/greetd/config.toml.example /etc/greetd/config.toml
```

Never touch the host's `/etc`, `/usr`, or `/var/lib` from an agent session.

## The nested-niri testing rule (binding)

This crate's whole job is running as the compositor a real login goes through.
**On the host, live UI testing happens only inside a nested niri instance** — `niri -c
./contrib/niri-greeter.kdl` (never `--session`, never pointed at the real greetd socket)
with `GREETD_SOCK` pointed at the in-repo `fake-greetd` server. The real greetd on
a real machine is touched only by Jordan; the security review that had to come first is
done (`docs/REVIEW-v0.1.md`).

## The throwaway VM rule (binding)

**An agent may use root and the real greetd inside a throwaway virtual machine, and
nowhere else.** The rules for Jordan's own machine do not change.

A VM counts as throwaway only when all of these are true:

- An agent created it for testing, and nothing in it is needed afterwards.
- It runs under the normal user account. Starting it needs no `sudo` on the host.
- It shares no host folder, device or credential. Its accounts, passwords and SSH keys
  are made up for the test.
- Its network ports are open on `127.0.0.1` only. That includes forwarded ports, remote
  screens and any QEMU control port.
- It is never on a bridged or tap network, so no other machine can reach it.
- The guest does not use services on the host, except name lookups through QEMU's own
  network. That network also lets a guest reach the host's loopback address through
  `10.0.2.2`: do not use it.

When you use one:

- Run root commands over SSH, and check inside the guest that it is the guest first
  (`systemd-detect-virt` and the host name). This matters most for `systemctl suspend`,
  `reboot` and `poweroff`.
- Type into it and take screenshots through QEMU's own control socket. Never use a tool
  that types into the host's desktop.
- Boot from a copy-on-write disk. Never write to a base image that another session uses.
- Say in the result that the test ran in a VM. A VM does not prove real graphics
  hardware, several monitors, a fingerprint reader or a real machine's login settings.

## Other binding rules

- No `unwrap`/`expect`/`panic!`/indexing on any runtime path (clippy-enforced:
  `-D clippy::unwrap_used -D clippy::expect_used`). This is a login surface — a crash
  here can strand a real login, not just glitch a status bar.
- The async runtime is tokio, constructed once via iced's own `tokio` feature — no
  crate in this tree spins up a second `Runtime`. Tests use `#[tokio::test]`.
- Zero hardcoded colors or sizes. Every value comes from the resolved
  `midgard::Theme` and every widget style from `midgard::style` helpers, pinned at
  `libmidgard-v2.6.0`. If a needed style doesn't exist, add it to libmidgard (its
  own `CLAUDE.md` governs that repo) — don't restyle locally.
- Jordan is newer to Rust: comment the non-obvious (async ownership, the greetd
  conversation's framing, the reveal machine's effect plumbing) as teaching notes;
  prefer explicit code over clever abstraction.
- **Conventional Commits**, one logical change per commit.

## Releases

`release-plz.toml` + `CHANGELOG.md` follow the lockscreen's and panel's setup (Keep a
Changelog, GitHub release + `v{version}` tags, prerelease gate on a
`-dev` version suffix). `.github/workflows/release-plz.yml` runs release-plz on every push
to `main`, and does nothing while the version ends in `-dev`. Jordan decides when that
suffix comes off. Never bump the version or edit `CHANGELOG.md` by hand. The release
notes in `docs/DISPATCH.md` have the rest.
