# Stage 4 handoff — users module, avatars, state file

For the **Stage 5** subagent (reveal state machine and full auth UX).

## Verify command result

```
cargo build && cargo clippy --all-targets -- -D warnings && cargo test
```

Exit 0. `cargo fmt --check` clean. 119 tests pass in the `saola-greeter` test
binary (up from Stage 3's 83), 22 in the `fake-greetd` one (unchanged) — 141
total. Also ran `cargo clean -p saola-greeter` and re-checked from a cold
build of just this crate (dependencies stayed cached) to rule out a stale
clippy cache — 0 warnings either way.

## The live discovery path on this machine

**`/etc/passwd`.** `systemctl is-active accounts-daemon` → `inactive`
(re-verified this stage). `modules::users::discover_via_accounts_service`
exists and is exercised by nothing except its own zbus proxy definitions
compiling — it has never actually run against a live bus on this machine.
If Stage 5's nested-niri testing ever runs somewhere `accounts-daemon` is
active, that's the first real exercise of the D-Bus path; watch for it
silently winning over the passwd path in a way this stage couldn't test.

## `modules/users.rs` — the API Stage 5 consumes

```rust
pub struct User {
    pub name: String,           // login username — what create_session wants
    pub display_name: String,   // RealName/GECOS field 0, or `name` if empty
    pub uid: u32,
    pub avatar: saola_theme::avatar::Avatar,  // Photo(Handle) | Initials(String)
}
// Debug is hand-written: name/display_name/uid only, avatar omitted
// entirely (Avatar has no Debug impl at all — see avatar.rs).

pub struct Roster {
    pub users: Vec<User>,
}
// Debug is hand-written too: a list of names only.

pub async fn discover(config: &GreeterConfig) -> Roster;
```

`discover` tries AccountsService, and on **any** error (no bus, no
accounts-daemon, a bad property read partway through the list) falls back
to a **whole** passwd parse — never a per-row mix of the two sources.

Filtering, in order: uid `1000..=60000`, not `SystemAccount`, not `Locked`
(added beyond PLAN's literal filter-criteria wording — see `users.rs`'s
module doc comment for why: PLAN's property list to *read* includes
`Locked` but its filter-criteria bullet doesn't mention it, and a locked
account can't authenticate anyway, so it gets the same treatment as a
`nologin` shell), shell not ending in `nologin`/`false`, not in
`config.hide_users`.

## `Greeter` struct — what Stage 4 added (`main.rs`)

```rust
struct Greeter {
    // ...unchanged Stage 3 fields...
    #[allow(dead_code)] // Stage 5: reveal machine renders tiles from this
    users: users::Roster,
    #[allow(dead_code)] // Stages 5/7: preselection and session-failed banner
    state: state_file::State,
}
```

`boot()` reads `state_file::read(&config.state_dir)` synchronously (one
small file, not worth a `Task`) and adds a third parallel `Task` alongside
the wallpaper decode and the greetd connect:

```rust
let users_config = config.clone();
let users_task = Task::perform(
    async move { modules::users::discover(&users_config).await },
    Message::UsersLoaded,
);
```

`config` is cloned rather than borrowed into the async block because the
`Task`'s future must be `'static` — it outlives `boot`'s stack frame — while
`discover`'s own signature stays `&GreeterConfig` per PLAN.md's literal
wording. `Message::UsersLoaded(Roster)` replaces `self.users` wholesale, no
partial update, same shape as `WallpaperLoaded`/`BackendConnected`.

**Stage 5 will want to**: read `self.state.last_user` for tile
preselection, drop the `users`/`state` field allows once `view`/the reveal
machine actually reads them, and likely move `users: Roster` /
`state: state_file::State` off `Greeter` and onto the `Reveal` struct per
PLAN.md's Architecture (`Reveal` owns `users`/`sessions` per the `struct
Greeter` sketch — this stage kept them directly on `Greeter` since `Reveal`
doesn't exist yet).

## `state_file.rs` — API and schema

```rust
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    pub last_user: Option<String>,
    pub last_session_started_at: Option<u64>,
    pub last_session: Option<String>,
}

pub fn read(dir: &Path) -> State;                      // missing/garbage → default, silent
pub fn write(dir: &Path, state: &State) -> std::io::Result<()>;  // tmp + rename
```

Schema:

```kdl
state {
    last-user "jordan"
    last-session-started-at 1725350000
    last-session "niri"
}
```

Every field independently optional, same resilience shape as
`config.rs`'s `greeter { }` node. **Unlike `config.rs`'s loader, a garbage
`state.kdl` warns nowhere** (deliberate — see the module doc comment: a
corrupted state file is self-healing on the next `RecordStart`, not a
misconfiguration worth an `eprintln!` on every boot). `write` is built
through `kdl`'s own `KdlNode`/`KdlEntry` API (not hand-formatted strings) so
a username containing a quote still round-trips — tested
(`a_username_with_a_quote_round_trips_safely`).

`write` carries `#[allow(dead_code)] // Stage 7: Effect::RecordStart is the
sole writer` — **no production caller exists yet, by design**. `read` is
called exactly once, from `boot()`.

## Avatar sizes

- **Decode cap**: `users.rs::AVATAR_MAX_DIMENSION = 176` px — the longest
  side any decoded avatar photo is downscaled to (`CatmullRom` filter, same
  as `wallpaper.rs`'s cap logic, but a separate, smaller function —
  `decode_avatar` — rather than a shared helper; see below).
- **Display token**: `saola_theme::tokens::avatar_lock` = 88 px (the disc
  diameter `avatar::view` draws at). 176 is exactly 2x that — HiDPI
  headroom, not a coincidence.
- **Initials text size**: `typography.size.avatar_initials` = 22 px (theme
  token, unchanged by this stage — `avatar::view` reads it directly).

## Decode function: chose "roll a separate one in `users.rs`," not
## "reintroduce `wallpaper::decode`"

`wallpaper.rs`'s module doc comment explicitly left this choice open. I
wrote `users.rs::decode_avatar(bytes: &[u8]) -> Option<Handle>` directly
(via `image::load_from_memory` + a downscale-if-oversized step + a
zero-dimension check) rather than reintroducing `wallpaper::decode` and
layering a resize on top of it. Reasoning: `wallpaper::decode` (as the
lockscreen has it) returns a `Handle` post-decode with no downscale at all —
reusing it would mean decoding once, discarding the `DynamicImage`, then
having nowhere to apply the 176px cap without decoding again or
duplicating `handle_from_dynamic_image`'s guts anyway. A dedicated function
reads more clearly for a "downscale on every decode, not just oversized
ones worth caching" use case (avatars have no persistent cache the way the
wallpaper does — one roster, once per boot, not worth building the
`SAOLAWG1` cache format for). `wallpaper.rs` itself is untouched this
stage.

## Row → User pipeline shape (for anyone touching `users.rs` later)

`Row` (private, `#[derive(Debug, Clone, PartialEq)]`) is the common shape
both discovery paths produce — no D-Bus/filesystem type in it, so
`passes(&Row, &GreeterConfig) -> bool` and `to_user(Row) -> User` are both
unit-tested against plain fixtures. `filter(rows, &config) -> Vec<User>`
composes the two: `passes` is the pure uid/shell/hide/lock predicate,
`to_user` is where `Avatar::resolve` runs (real, but deterministic,
filesystem I/O — icon file / `~/.face` reads). PLAN.md's Stage 4 bullet 2
calls `filter` "pure" even though `to_user` touches disk; that's the sense
meant here too (no config globals beyond the `&GreeterConfig` argument, no
network, no D-Bus) — flagging this since a stricter reading of "pure" would
object.

## `libc` dependency: still unused after this stage

`Cargo.toml`'s comment on the `libc` dependency names
`modules/users.rs`'s `/etc/passwd` fallback path as a consumer, expecting
`getpwuid_r`/`getpwnam_r`. This stage parses `/etc/passwd` as plain text
instead (`std::fs::read_to_string` + manual `:`-split), per PLAN.md's Stage
4 bullet 1's literal wording ("parses `/etc/passwd` directly"). Reasoning:
text parsing needs no `unsafe` FFI and no reentrant-buffer sizing, and NSS
awareness (what `getpwnam_r` would add) isn't in scope for a local greeter
reading a local file. **`libc` remains an unused direct dependency** after
this stage — not touched, since Cargo.toml changes are out of this stage's
scope (`hide_users`/`filter` needed no FFI, and Stage 6's `power.rs`/
`keyboard.rs` are more likely candidates to actually need it, or not). If
nothing ever calls it, that's worth a one-line note in a later stage's
handoff, not a Cargo.toml edit now.

## Dead-code allows added this stage (all narrow, all Stage-labeled)

- `main.rs`: `Greeter.users` (`// Stage 5: reveal machine renders tiles
  from this`), `Greeter.state` (`// Stages 5/7: preselection and
  session-failed banner`).
- `users.rs`: `User.avatar` (`// Stage 5: tile view renders this`) — `name`/
  `display_name`/`uid` need no allow, since the hand-written `Debug` reads
  them.
- `state_file.rs`: `write` (`// Stage 7: Effect::RecordStart is the sole
  writer`).

No module-level allows anywhere; every one is on the specific
field/function that lacks a reader.

## Gotchas for Stage 5

- **`Avatar` has no `Debug`, `Clone`, or `PartialEq`** (confirmed by reading
  `saola-theme-v0.13.0`'s `avatar.rs` directly — it's a bare `pub enum` with
  no derives at all). Any new type that holds one needs a hand-written
  `Debug` the way `User`'s does, and can't derive `PartialEq` either if a
  future test wants to compare `User`s directly — the existing tests all
  compare individual fields (`users[0].name`, etc.) instead, not whole
  `User`/`Roster` values.
- **`AccountsUserProxy::builder(&connection).path(path)?.build().await?`**
  is the pattern for a per-object-path zbus proxy (no `default_path` on
  that trait, unlike `battery.rs`'s `UPowerDevice`). If Stage 6's
  `power.rs` or `keyboard.rs` needs a similar per-instance proxy, this is
  the confirmed-working shape (zbus 5.19.0, checked against
  `zbus_macros-5.19.0/src/proxy.rs`'s generated `builder`/`path`/`build`
  methods directly, not just inferred from the docs).
- **uid casts**: `AccountsUser::uid()` returns `u64` (D-Bus `t`) and is
  converted with `u32::try_from(..).ok()`, never `as` — a row whose uid
  doesn't fit is skipped with an `eprintln!`, not truncated. CLAUDE.md's
  Stage 9 audit criteria explicitly calls out "`as` casts on uid" as a
  panic-surface concern; this is already clean, nothing to fix later.
- **The `users_task` is one of three `Task`s in `Task::batch` from `boot()`**
  now (wallpaper, backend, users) — if Stage 5 adds a fourth (e.g. sessions,
  though PLAN.md puts that at Stage 7), keep the same "clone what the async
  block needs, don't borrow across the await" pattern.
- **Zero live exercise of the AccountsService path** (see "live discovery
  path" above) — every zbus-proxy line in `users.rs` compiles and is
  type-checked but has run against nothing but its own trait definitions.
  Stage 9's security review should treat that path as unverified, not
  merely "less tested."
