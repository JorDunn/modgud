# Stage 2 handoff — greetd backend, Backend trait, scripted fake server

For the **Stage 3** subagent (window, wallpaper, clock, battery), which wires
`GreetdBackend` into the iced app's `boot()`.

## Verify command result

```
cargo build --bins && cargo clippy --all-targets -- -D warnings && cargo test
```

Exit 0. `cargo fmt --check` clean. 71 tests pass (49 in the `saola-greeter`
test binary, 22 in the `fake-greetd` one — see "Tests run twice" below).

## Files added or changed

| File | What |
|---|---|
| `src/backend.rs` | `Password`, `Step`, `StepFuture`, `Backend`, `FakeBackend` (`cfg(test)`) |
| `src/greetd.rs` | `GreetdBackend` — the real backend over `$GREETD_SOCK` |
| `src/fake_server.rs` | **new** — the scripted server, shared by the bin and the tests |
| `src/bin/fake-greetd.rs` | **new** — CLI wrapper around `fake_server` |
| `src/main.rs` | `#[cfg(test)] mod fake_server;`; narrowed dead-code allows |
| `Cargo.toml` | tokio gains `rt` + `macros` |
| `Cargo.lock` | one new entry, `tokio-macros`. `tinyvec` is still pinned at 1.12.0 — Stage 1's warning stands: never run a broad `cargo update` |

## Step mapping table, as implemented

`greetd.rs::map_response` (unit-tested exhaustively by
`every_response_variant_maps_to_its_step`):

| greetd `Response` | `backend::Step` |
|---|---|
| `auth_message` / `visible` | `Prompt { secret: false, text: auth_message }` |
| `auth_message` / `secret` | `Prompt { secret: true, text: auth_message }` |
| `auth_message` / `info` | `Info(auth_message)` |
| `auth_message` / `error` | `Error(auth_message)` |
| `success` | `Success` |
| `error` / `auth_error` | `Failed(description)` — **the greetd session is gone** |
| `error` / `error` | `Unavailable(description)` — greetd's own wording is kept |
| codec `Serialization` / `Io` / `Eof` | `Unavailable(TRANSPORT_FAILED)` + the stream is retired |
| socket already retired, or never connected | `Unavailable(NOT_CONNECTED)` |

The two fixed sentences are module constants in `greetd.rs`:

- `TRANSPORT_FAILED` = `"Lost contact with the login service."`
- `NOT_CONNECTED` = `"The login service is no longer reachable. Restart the greeter."`

They are user-facing copy, so Stage 5 can render `Step::Unavailable(_)`
directly without composing its own sentence. They carry no part of the codec
error's payload, by design.

### `Failed` is terminal for the session, and the backend does not track it

`GreetdBackend` is deliberately stateless about the conversation: it maps and
forwards, nothing more. After a `Step::Failed` the *reveal machine* must issue
`create_session` again — a `respond` sent instead comes back as
`Unavailable("no active session")` from greetd. Both halves of this are pinned
by `the_password_wrong_scenario_always_fails_and_needs_a_fresh_session`.

## How `Backend` is meant to be held

`Arc<dyn Backend>`, exactly as PLAN.md's `struct Greeter` says. The trait is
dyn-compatible because its methods return a boxed `StepFuture` rather than
being `async fn` — `a_fake_backend_is_usable_behind_arc_dyn_backend` fails to
compile if that is ever broken.

Every method takes `&self`, so no `Mutex<GreetdBackend>` is needed at the app
level. `GreetdBackend` serialises itself internally.

Construction in Stage 3's `boot()`:

```rust
let backend: Arc<dyn Backend> = match GreetdBackend::connect().await {
    Ok(backend) => Arc::new(backend),
    Err(message) => /* show the message; every exit from here is non-zero */,
};
```

`connect()` is `async` (PLAN.md wrote it without the keyword;
`UnixStream::connect` is async, so it had to be). It returns
`Result<Self, String>` where the `String` is already user-readable. It reads
`$GREETD_SOCK` through the private `socket_path(Option<OsString>)`, which
rejects a missing *and* an empty value — split out that way so it is testable
without mutating the process environment, which is racy under a parallel test
runner. `connect_at(&Path)` is the test entry point.

`GreetdBackend` has a hand-written `Debug` that prints only
`"GreetdBackend"`: a derived one would put the `UnixStream`'s file descriptor
and peer address into any log line that formats app state.

## Concurrency and failure model

One `Arc<tokio::sync::Mutex<Option<UnixStream>>>`, locked across the write
*and* the read of each exchange. Consequences Stage 3+ can rely on:

- **Exactly one request is in flight.** greetd's protocol has no message ids,
  so a reply belongs to whichever request went out last; the lock is what
  makes that assumption true.
- **A cancel racing a pending respond is serialised, not interleaved.** The
  30 s idle timeout firing `cancel_session` during a `respond` makes the
  cancel wait its turn. Neither reply is paired with the wrong request
  (`a_cancel_racing_a_pending_respond_is_serialised_not_interleaved`). The
  reveal machine's `Cancelling` state is still what discards the now-stale
  `Step` the `respond` produces — the backend does not drop it.
- **The first transport error retires the stream.** `Option` becomes `None`,
  and every later call returns `Unavailable(NOT_CONNECTED)` without touching
  the socket. Continuing on a stream whose framing is untrustworthy would
  silently pair replies with the wrong requests, which on a login surface is
  the worst class of bug available. There is no reconnect: greetd hands the
  greeter one socket and a lost one means the greeter is finished.
- **An unsolicited response cannot be observed.** Nothing reads the socket
  outside a round trip, so a spurious frame would be mis-read as the *next*
  exchange's reply. greetd does not send unsolicited frames; if that ever
  changes, this is where it breaks.

## Codec error variants observed

`greetd_ipc::codec::Error` has exactly three variants, all seen in practice:

| Variant | When it appeared |
|---|---|
| `Eof` | the peer closed the connection — the normal client-hangup case in `fake_server`, and the mid-read close in `a_socket_closed_mid_conversation_…` |
| `Io(String)` | a broken pipe on write after the peer went away |
| `Serialization(String)` | a well-framed length with a body that is not valid JSON (`a_malformed_frame_drops_that_connection_and_no_more`) |

Both `greetd.rs` and `fake_server.rs` have an `error_kind()` that renders the
variant name only. **Never log the payload**: `Io`'s and `Serialization`'s
strings are derived from wire data.

`greetd_ipc`'s decoder allocates `vec![0; len]` from an attacker-controlled
`u32` length prefix, so a hostile peer can ask for a 4 GiB allocation. That
matters for the *fake server* (which accepts connections), not for the client
(which only ever reads from greetd). It is not fixed here — it is upstream
behaviour — and the malformed-input test deliberately uses a small length so
it stays a parsing test rather than an out-of-memory test.

## `Password` — construction, exposure, zeroing

- `Password::new(String)` moves the buffer into a `Zeroizing<String>`; drop
  wipes it. `Password::default()` is the empty buffer a cleared field resets
  to. `is_empty()` exists for the reveal machine's refusal to spend an
  attempt on an empty submission.
- `Debug` is hand-written and renders exactly `Password(<redacted>)` — not
  even the length. Two tests guard it, including one on a *derived* `Debug`
  of an enclosing struct, which is the realistic leak path.
- `PartialEq` compares content, for tests asserting the buffer was cleared.
- `pub(crate) fn expose(&self) -> &str` is the only read-back accessor, and
  `greetd.rs`'s `respond` is its only caller. Stage 5 will need a second one
  for `text_input` — add `displayable()` alongside it (the lockscreen's
  naming) rather than widening `expose`.
- **Zeroing on the write path**: `Request::PostAuthMessageResponse` owns a
  plain `String`, so `respond` copies the password out to build the request.
  `round_trip` zeroizes that copy immediately after `write_to` returns, on
  every path including the error path, before it inspects the result. The
  uncontrolled copies that remain are listed in `greetd.rs`'s module doc
  comment — read it before the Stage 9 audit rather than re-deriving the
  list. One of them is Stage 3's business: a `StepFuture` dropped before it
  completes frees its `String` unzeroed, so **never cancel a `respond` task**;
  let it finish and discard the `Step`.

## `FakeBackend` (`cfg(test)`, in `backend.rs`)

`FakeBackend::new([Step, …])` replays a `VecDeque<Step>`; an exhausted script
yields `Step::Unavailable("fake backend: script exhausted")` rather than
panicking inside an executor. `calls()` returns a `Vec<Call>` recording what
was asked — and `Call::Respond { secret: bool }` records *whether* a password
was supplied, never the password. Stage 5's reveal-machine tests drive this,
not a socket.

## The fake server

### CLI

```
fake-greetd [--scenario NAME] [--password PW]
            [--reply-delay-ms N] [--info-delay-ms N] [-h|--help]
```

`--flag value` and `--flag=value` both parse. Hand-rolled, no clap. Exit
codes: `0` for `--help`, `2` for a bad command line / missing `$GREETD_SOCK` /
a refusal, `1` for a bind failure. There is no success exit — it serves until
killed, one client at a time.

It binds the path in `$GREETD_SOCK`, removing a stale file there **only if
that file is a socket** (a regular file is left alone and the bind fails).
It **refuses to bind `/run/greetd.sock` or `/run/greetd-*.sock`** and exits 2.
Note `is_real_greetd_socket` does a string-prefix test, not
`Path::starts_with` — that method compares whole path components, so
`Path::new("/run/greetd-9.sock").starts_with("/run/greetd")` is `false` and
the first version of the guard silently never fired.

### Where the scripts live

`src/fake_server.rs`, one file, pulled in from two places:

- `src/bin/fake-greetd.rs` via `#[path = "../fake_server.rs"] mod fake_server;`
- `src/main.rs` via `#[cfg(test)] mod fake_server;`

No `src/lib.rs` was added: a library target purely to share a dev fixture is a
bigger change than the problem, and the `#[cfg(test)]` declaration has a real
security benefit — **the shipped greeter binary contains no scripted-auth code
at all**.

`script(&Config) -> Vec<Beat>` compiles a `Scenario` into the replies it
sends, in order. `Beat { delay, reply }` makes timing *data*, which is what
lets the tests run `slow` and `fingerprint-info` in milliseconds. Scenarios:

| `--scenario` | Script |
|---|---|
| `password-ok` (default) | secret `"Password:"` → `success` if the answer matches `--password` (default `hunter2`), else `auth_error` |
| `password-wrong` | secret `"Password:"` → `auth_error "pam_authenticate: Authentication failure"` always |
| `expired-password` | secret `"Password:"` → info → secret `"Current password:"` → secret `"New password:"` → secret `"Retype new password:"` → `success` (no password checking anywhere in this chain) |
| `fingerprint-info` | info `"Place your finger on the reader"` → `success` after `info_delay` (3 s) |
| `greetd-error` | `error` on `create_session` |
| `slow` | `password-ok`, with `reply_delay` (5 s) before **every** reply |

`create_session` restarts the script mid-connection, which is exactly what a
greeter does after an `auth_error`. Once a session has ended — an error, a
cancel, or the script running out — every `post_auth_message_response` gets
`error` / `error` with description `"no active session"`, greetd's own
wording. `start_session` always answers `success`, prints `cmd`/`env` to
stdout, and (when `Config::start_tx` is set, which only tests do) sends a
`StartRequest` down a channel. A malformed frame is logged by kind and the
connection is dropped; the listener keeps serving.

### Socket path convention used by tests

`fake_server::testing::temp_socket_path()` →
`std::env::temp_dir()/saola-greeter-<pid>-<counter>.sock`. The pid and an
atomic counter make it unique per test so the suite runs in parallel.
`testing::start(cfg)` returns a `FakeServer` guard that aborts its task and
removes the socket file on drop. `testing::instant(scenario)` is a `Config`
with every delay zeroed.

Keep these paths short: `sun_path` is about 107 bytes, and the scratchpad
directory this stage was given is already too long to hold a unix socket —
manual smoke tests have to use `/tmp` directly.

## Tests run twice

`fake_server.rs`'s own 22 unit tests are compiled into both test binaries
(once through `main.rs`, once through `src/bin/fake-greetd.rs`), so they run
twice and the total test count is 71 for 49 distinct tests. Harmless; the
alternative was a library target.

## Dead-code allows — Stage 3 deletes these

Stage 1's crate-level `#![allow(dead_code)]` is **gone**. It was replaced by
two narrow ones in `src/main.rs`:

```rust
#[allow(dead_code)]
mod backend;
#[allow(dead_code)]
mod greetd;
```

They exist only because `main.rs` is still the Stage 1 placeholder, so nothing
in the *non-test* build constructs a `GreetdBackend` or a `Password` yet.
**Delete both the moment `boot()` builds the `Arc<dyn Backend>`** and fix
whatever they were hiding. The other stub modules need no allow.

## Not done here, on purpose

- Nothing in `main.rs` changed beyond the module declarations — no window, no
  iced application, no `Arc<dyn Backend>`. The greeter binary still prints its
  version and exits 1.
- `[lints.clippy]` was **not** added to `Cargo.toml`. CLAUDE.md names
  `-D clippy::unwrap_used -D clippy::expect_used` as binding, but the stage
  verify command is only `-D warnings`, and adding the lint table would change
  the gate for every later stage. The `src/` production paths are already free
  of `unwrap`/`expect`/`panic!`/`todo!` (checked); a later stage should make
  that enforced rather than merely true.
- No nested-niri run: there is no UI yet to run.
