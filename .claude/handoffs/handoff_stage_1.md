# Stage 1 handoff — crate skeleton, deps, contrib scaffolding

## Verify command result

```
cargo build && cargo clippy --all-targets -- -D warnings && niri validate -c contrib/niri-greeter.kdl
```
Exit 0. `cargo fmt --check` also passes clean. `cargo run` prints
`saola-greeter 0.1.0-dev` to stderr and exits 1 (no zero-exit path exists yet — see
CLAUDE.md's exit-code invariant).

## Resolved dependency versions (from Cargo.lock)

| Crate | Version | Source |
|---|---|---|
| iced | 0.14.0 | crates.io (plain registry, no git rev, no `[patch]` — matches lockscreen's/panel's `Cargo.lock`) |
| saola-theme | 0.13.0 | git, tag `saola-theme-v0.13.0`, rev `e0a2911e` |
| saola-tokens | 0.7.0 | same git/tag (saola-theme's own dependency; re-exported as `saola_theme::tokens`) |
| greetd_ipc | 0.10.3 | crates.io, `tokio-codec` feature |
| tokio | 1.53.1 | crates.io, features `net,io-util,time,sync` (no `rt`/`rt-multi-thread` requested directly — iced's own `tokio` feature builds the one runtime; Cargo feature-unifies onto it) |
| zbus | 5.19.0 | crates.io, `default-features = false`, feature `tokio` |
| niri-ipc | 26.4.0 | crates.io, exact-pinned `=26.4.0` |
| serde_json | 1.0.151 | crates.io |
| kdl | 6.7.1 | crates.io |
| zeroize | 1.9.0 | crates.io |
| chrono | 0.4.45 | crates.io |
| image | 0.25.10 | crates.io |
| libc | 0.2.189 | crates.io |

## Feature-unification / dependency-resolution surprises

- **`tinyvec` 1.13.0 fails to build on this toolchain** (rustc 1.97.1 stable): `error:
  cannot find macro 'vec' in this scope` inside `tinyvec-1.13.0/src/tinyvec.rs`, pulled
  in transitively via `iced`'s `svg`/text stack (`fontdb` → `cosmic-text` →
  `cryoglyph` → `iced_wgpu`). Both saola-lockscreen's and saola-panel's `Cargo.lock`
  pin `tinyvec 1.12.0`, confirming this is a known-bad release, not a config mistake
  here. Fixed with `cargo update -p tinyvec --precise 1.12.0`. **If a future
  `cargo update` (broad, unpinned) re-pulls 1.13.0+, the same build error will
  reappear** — re-run the precise pin, or check upstream `tinyvec` for a fixed patch
  release before assuming it's safe to let float again.
- No other surprises: `zbus`'s `tokio` feature and iced's `tokio` feature both landed
  on the same `tokio 1.53.1` resolution with no duplicate-runtime pulls (`cargo tree
  -e features -i tinyvec` and general `cargo tree` inspection showed one coherent
  graph; nothing appeared twice at different versions besides the tinyvec case above).
- `saola-theme`'s `Cargo.toml` itself is pinned at `saola-theme = "0.12.0"` package /
  `saola-tokens = "0.6.0"` in its own manifest, but the **tag** `saola-theme-v0.13.0`
  resolves the actual published crate versions to `saola-theme 0.13.0` /
  `saola-tokens 0.7.0` (git tag vs. in-tree `Cargo.toml` version can differ across a
  release-prep window; the tag is authoritative — this matches the PLAN.md pin).

## Theme v0.13.0 API names — confirmed present

All PLAN.md-listed names were found via `git show saola-theme-v0.13.0:<path>` /
`git grep <name> saola-theme-v0.13.0 -- crates/saola-theme/src` (and, for the sizing
tokens, `crates/saola-tokens/src/tokens.rs` — a separate crate in the same workspace,
re-exported by `saola-theme`'s `lib.rs` as `pub use saola_tokens as tokens;` and
`pub use saola_tokens::{Chrome, Surface, Theme};`):

- `avatar::{Avatar, resolve, initials_from, view}` — `crates/saola-theme/src/avatar.rs`
  (`resolve` is `Avatar::resolve`, an inherent method, not a free fn — check the call
  shape when Stage 2/6 wires `modules/users.rs`).
- `style::button::selection_tile` — `crates/saola-theme/src/style/button.rs:233`.
- `style::container::{scrim, ScrimKind, disc}` — `scrim`/`ScrimKind` live in
  `canvas.rs` (`ScrimKind` is actually defined in `style/container.rs` and
  re-exported by `canvas.rs` via `pub use crate::style::container::ScrimKind;`); `disc`
  referenced in `avatar.rs`'s doc comments pointing at
  `style::container.rs` — confirm the exact fn name when Stage 2 writes
  `wallpaper.rs`/avatar rendering, since only doc-comment references were grepped, not
  a `pub fn disc` definition itself (recheck with `git grep "pub fn disc"
  saola-theme-v0.13.0 -- crates/saola-theme/src/style/container.rs` before relying on
  it).
- `style::text_input::{prompt, prompt_rejected}` — `crates/saola-theme/src/style/text_input.rs`.
- `icon::{battery_icon, Icon::MarkHorns}` — `crates/saola-theme/src/icon.rs:366` and `:138`.
- Tokens (all in `crates/saola-tokens/src/tokens.rs`): `screen_title` (44.0),
  `lock_clock` (168.0), `lock_date` (22.0), `avatar_lock` (88.0), `avatar_initials`
  (22.0, a font-size token — don't confuse with `avatar_lock`'s pixel diameter),
  `field_lock` (62.0), `lock_stack_gap` (20.0), `hit_target_touch` (44.0). None of
  these live under `saola-theme/src` directly — they're in the sibling
  `saola-tokens` crate, so a plain `git grep ... -- crates/saola-theme/src` (only) will
  report them as **not found**; search `crates/saola-tokens/src` too.

Nothing from PLAN.md's list was actually missing — the earlier "not found" hits were
a search-path miss (wrong crate directory), not an absent API.

## Module stubs and declared paths

All declared in `src/main.rs` via `mod` statements, doc-comment-only bodies (no
`#[allow]` needed beyond the crate-level `#![allow(dead_code)]` in `main.rs`):

- `src/config.rs`
- `src/backend.rs`
- `src/greetd.rs`
- `src/wallpaper.rs`
- `src/state_file.rs`
- `src/modules/mod.rs` (empty; doc comment only — no submodules declared yet, since
  none of `clock`/`battery`/`power`/`users`/`session`/`keyboard`/`focus`/`reveal`
  exist as files yet)

## Clippy allows added

Only `#![allow(dead_code)]`, crate-level in `src/main.rs`. Nothing per-module. **A
later stage must remove this** once real code uses the stub modules — it currently
suppresses "unused struct/fn" warnings that don't exist yet (the stubs are doc
comments only, no items), so it's a placeholder for when Stage 2+ adds real
(temporarily unused) items. If Stage 2 lands enough wiring that everything is used,
delete the allow rather than carrying it forward.

## Gotchas

- `niri validate` accepted every listed node on the first try — no syntax
  adjustments were needed. `ScrimKind`/`background-color`/`open-fullscreen`/
  `hotkey-overlay { skip-at-startup }`/`input { keyboard { xkb { } } }` all validated
  clean against niri 26.04 at `/usr/bin/niri`.
- `cargo init` defaults to `edition = "2024"` on this toolchain (cargo 1.97.1) — had to
  override to `edition = "2021"` by hand to match both siblings' `Cargo.toml`.
- `git init` defaulted to branch `master` (this machine's git has no
  `init.defaultBranch` override set); left as-is, no instruction said otherwise.
- `.gitignore` is exactly `/target` per the stage instructions — it does **not**
  exclude `PLAN.md` or `.claude/` the way saola-lockscreen's `.gitignore` does (that
  repo treats `PLAN.md` as a local-only planning artifact; this repo's orchestrator
  workflow tracks both `PLAN.md` and `.claude/handoffs/` in git deliberately, so they
  were left trackable).
- `docs/SAOLA-STYLE-GUIDE.md` was copied as a point-in-time snapshot (554 lines,
  2026-09-03). It will drift from the live `~/Developer/saola-theme/design/` file;
  no sync mechanism exists yet.

## Not yet done (Stage 2's scope, not touched here)

- No real `Backend`/`Step`/`Password` types — `backend.rs` is doc-comment only.
- No `GreetdBackend`, no `fake-greetd` binary (`src/bin/` doesn't exist yet).
- No `modules/` submodules exist as files.
- No `README.md` was written — not in this stage's file list; PLAN.md's module map
  mentions it but Stage 1's instructions never listed it as a deliverable, so it was
  deliberately skipped rather than guessed at.

## Orchestrator addendum (verified after Stage 1 acceptance)

- `style::container::{scrim, ScrimKind, disc}` are all defined in
  `crates/saola-theme/src/style/container.rs` at tag `saola-theme-v0.13.0`:
  `pub enum ScrimKind` (line 382), `pub fn scrim(t: &Theme, kind: ScrimKind)`
  (line 418), `pub fn disc(t: &Theme, s: Surface)` (line 445). The `disc`
  uncertainty above is resolved — no recheck needed.
- `Cargo.toml` declares tokio with `net, io-util, time, sync` only. PLAN.md's
  module map also lists `rt`. Stage 2's `#[tokio::test]` needs `rt` and
  `macros` — add them (dev-dependency or main features) when writing the first
  test rather than relying on iced's feature unification.
