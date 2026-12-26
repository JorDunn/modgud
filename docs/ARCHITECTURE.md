# Architecture

How Modgud is built, and the rules a change must keep. The sections marked
**binding** are requirements: change them only by a decision recorded in this
file. `CLAUDE.md` holds the working rules for this repository.

Modgud is a greetd frontend. greetd owns PAM and the session. Modgud draws the
login screen, relays the login conversation over greetd's IPC socket, and tells
greetd which session to start. It is a sibling of
[saola-lockscreen](https://github.com/JorDunn/saola-lockscreen), which its
state machine, wallpaper, clock and config code were ported from, and of
[saola-panel](https://github.com/JorDunn/saola-panel), the source of its battery
code. The lock screen's PAM code is not used here.

## Decisions

Binding. Each row is the current behavior.

| Area | Decision |
|---|---|
| Backend | greetd IPC only, through `greetd_ipc` with its `tokio-codec` feature. No PAM library. |
| Host | greetd runs `niri -c /etc/greetd/niri-greeter.kdl` as the `greeter` user. That config runs `modgud`, then `niri msg action quit --skip-confirmation` once `modgud` ends, whatever its exit code. |
| Window | One plain iced 0.14 window. Both the window settings and a niri rule on the app ID `io.nodetwo.Midgard.Greeter` make it fullscreen. No session lock, no layer shell. Close requests are ignored. |
| Displays | The window opens on one output, which niri picks. The others show the background color in the greeter's niri config, a dark `#0C0A00` whatever the theme is (see "Recorded deviations"). Scaling is iced's job; the laptop lid is niri's. |
| Sessions | One session by default, from `session-command` (`niri-session`). With `show-sessions = true`, the list comes from `/usr/share/wayland-sessions/*.desktop`, and falls back to `session-command` when that yields nothing. Session pills show only while picking a user, and only when there is more than one session. |
| Session commands | `Exec` follows the quoting, escaping and field code rules of [Desktop Entry Specification 1.5](https://specifications.freedesktop.org/desktop-entry/1.5/exec-variables.html); `session-command` follows the quoting rules only. A file whose `Exec` cannot be parsed is skipped with a warning; such a `session-command` gives way to the default. Each argument is quoted for the shell greetd runs it with. |
| Users | One tile per account with a uid from 1000 to 60000 and a real login shell, minus `hide-users`, system accounts and accounts that AccountsService reports as locked. "Not listed?" opens a username field. `show-user-list = false` (default `true`) hides every tile. With no tiles to show, for that reason or any other, the username field opens directly. Hiding a user is cosmetic: greetd and PAM decide who can log in. |
| User discovery | AccountsService on the system bus. On any failure, the whole list comes from `/etc/passwd` instead. |
| Avatars | The AccountsService icon, then `~/.face`, then an initials disc. File size, decoded dimensions and decoder memory are all capped, because this reads user-supplied files before login. |
| Reveal | At rest: clock and date in the center, battery and power buttons at the top. A click, a tap or any key except Escape wakes the tiles, with the last user preselected. Moving the pointer does not. Enter or a click on a tile starts the conversation. Escape, or 30 seconds without input, returns to rest. The key that woke the screen is never used as password input. |
| Login conversation | Visible and secret prompts, info and error messages, the expired-password chain, wrong-password feedback, a growing delay after each failure, and a message when greetd cannot be reached. Errors take the theme's danger color, and other messages its accent text color. |
| Keyboard state | "Caps Lock on" is inferred from the case of typed letters. The layout name comes from niri's IPC and shows only when more than one layout is configured. Both show at rest too. There is no control to switch layouts. |
| Power | Shut down, restart and suspend through logind on the system bus, always with `interactive = false`. A polkit rule in `contrib/` allows them for the `greeter` user. Each needs a second activation between 250 ms and 3 s after the first. The theme's focus ring shows on the button that Enter would press, so only while picking a user. |
| Battery | Shown when a battery is present: glyph and percentage, in the accent text color while charging. |
| Temperature | Not shown, as the [style guide](https://github.com/JorDunn/libmidgard/blob/libmidgard-v2.4.1/design/MIDGARD-STYLE-GUIDE.md) asks. Outdoor temperature would need a network call from the login screen. |
| Wallpaper | No image is shipped, and the theme's plain background is the intended default. Index makes it light in light mode; Classic keeps it dark in both modes. To add an image, install it at `/usr/share/midgard/wallpaper.png`, or name another file with `wallpaper` in the config; Modgud paints it. Any failure falls back to that background, with a warning, except a missing file at the default path that the config does not name. The scrim is `LockRest` at rest and `LockAwake` otherwise. |
| Config | The `[greeter]` table of `midgard/config.toml` in the system config folders (`$XDG_CONFIG_DIRS`, `/etc/xdg` by default), found and parsed by `midgard-config`. The first file that exists is used; files are not merged. A user's own folders are never read. Read once at start. A file that cannot be read or is not valid TOML gives one warning and the default settings; a bad value gives one warning and costs only that setting. Never a failure to start. The older `/etc/xdg/midgard/greeter.toml` is not read, and gives one warning while it is there. |
| State | TOML at `/var/lib/midgard-greeter/state.toml`: `last-user`, `last-session` and `last-session-started-at`. systemd-tmpfiles creates the folder, mode `0750`, owner `greeter`; Modgud never does. The wallpaper cache lives there too. |
| Handoff | "Starting niri…" shows while greetd starts the session, then the process exits 0. If the last start was under 60 seconds ago, the screen says that the last session ended unexpectedly. |
| Idle | swayidle, started by the greeter's niri config, turns the monitors off after 300 seconds. |
| Accessibility | A complete keyboard path with a visible focus ring. No screen-reader support. |
| Theme | `libmidgard` v2.4.1, without its `live` feature, so the greeter needs no session bus and never writes the system color scheme. The theme and mode come from `midgard/theme.toml` in the system config folders (`$XDG_CONFIG_DIRS`, `/etc/xdg` by default), and themes that are not built in from `midgard/themes/` in the system data folders (`$XDG_DATA_DIRS`). A user's own folders are never read. Read once at start. With no `theme.toml`, the look is the library's default, Index in light mode. A bad file gives that look, and a bad theme gives Index in the selected mode, each with one warning. A theme is also bad if it sets a corner or line that this screen cannot draw well (`undrawable` in `system_theme.rs`). Every color, size and widget style comes from the library; a missing one is added there, not here. The one exception is under "Recorded deviations". |
| Development | A scripted greetd server, `src/bin/fake-greetd.rs`, and a nested niri. No cargo feature bypasses the login. |

## Module map

One binary crate, not a library and not a workspace. `fake-greetd` is a second,
development-only binary in the same crate.

```
src/
├── main.rs             # iced app: state, messages, subscriptions, view layering,
│                       # Effect → Task translation, the exit code
├── config.rs           # [greeter] in config.toml → GreeterConfig
├── backend.rs          # Backend trait, Step, Password; FakeBackend for tests
├── greetd.rs           # GreetdBackend: the socket at $GREETD_SOCK
├── wallpaper.rs        # decode, downscale, cache under the state folder
├── state_file.rs       # state.toml, read and atomic write
├── system_theme.rs     # theme.toml and theme files → the Midgard Theme
├── screen_tests.rs     # tests that draw every screen without a display
├── fake_server.rs      # the scripted greetd server, shared by the tests and fake-greetd
├── bin/fake-greetd.rs  # command line around fake_server.rs
└── modules/
    ├── clock.rs        # clock and date
    ├── battery.rs      # UPower over D-Bus
    ├── power.rs        # logind over D-Bus, the two-step confirm
    ├── users.rs        # AccountsService or /etc/passwd, filter, avatars
    ├── session.rs      # session-command, or wayland-sessions
    ├── keyboard.rs     # Caps Lock inference, layout name from niri
    ├── focus.rs        # Tab and arrow traversal, as pure functions
    └── reveal.rs       # the reveal state machine and its view
contrib/
├── greetd/config.toml.example               # points greetd at niri
├── niri-greeter.kdl                         # niri config for the greeter
├── polkit/50-midgard-greeter.rules          # power actions for the greeter user
├── tmpfiles.d/midgard-greeter.conf          # the state folder
├── systemd/greetd.service.d/plymouth.conf   # optional, untested
└── aur/PKGBUILD                             # package template, filled in by CI
```

The shipped `modgud` binary contains no scripted-login code: `main.rs` includes
`fake_server.rs` only under `cfg(test)`.

## Backend contract

Binding. `src/backend.rs` defines it.

```rust
pub enum Step {
    Prompt { secret: bool, text: String },   // auth_message visible|secret
    Info(String),                            // auth_message info
    Error(String),                           // auth_message error
    Success,                                 // the request succeeded
    Failed(String),                          // auth_error: authentication failed
    Unavailable(String),                     // any other error, or no usable socket
}
pub type StepFuture = Pin<Box<dyn Future<Output = Step> + Send + 'static>>;

pub trait Backend: Send + Sync + 'static {
    fn create_session(&self, username: String) -> StepFuture;
    fn respond(&self, response: Option<Password>) -> StepFuture;
    fn cancel_session(&self) -> StepFuture;
    fn start_session(&self, cmd: Vec<String>, env: Vec<String>) -> StepFuture;
}
```

-   `GreetdBackend` holds one `tokio::sync::Mutex<Option<UnixStream>>`. Each
    method writes one request and reads one response while holding the lock, so
    exactly one request is in flight. greetd's protocol has no message IDs;
    order is the only thing that pairs a reply with its request. Other requests
    wait, and go out in the order in which the methods were called, whatever
    order iced polls their tasks in.
-   Modgud never reconnects to get past a slow greetd. In greetd 0.10.3 the
    session being configured belongs to greetd, not to the connection, and stays
    locked while PAM works. A second connection would wait just the same, and
    closing the first does not cancel its session.
-   After a transport or codec error the stream is dropped, and every later call
    returns `Unavailable`. A stream with broken framing is never used again.
-   After an error the session cannot continue, but greetd 0.10.3 keeps
    holding it. That goes for `auth_error` and for any other error, while
    creating a session or answering a prompt. Until it gets a `cancel_session`,
    greetd refuses every new `create_session` with a general error, "a session
    is already being configured", which arrives here as `Unavailable`. A refused
    `start_session` does not hold it: greetd lets go of the session first.
-   So a `cancel_session` follows every error that ends a login. Its own reply
    may be an error too, because greetd's process for that session has usually
    ended by then. greetd has released the session all the same.
-   `Info` and `Error` ask nothing. The state machine shows the text and answers
    with `Respond(None)`.
-   The methods take a place in the queue for the socket at once, and do
    nothing else until the future is polled. They are called from iced's
    synchronous `update` and must not block it.

## App shape

`Greeter` in `main.rs` holds the theme, config, wallpaper, clock, battery,
keyboard state, the greetd connection and one `Reveal`. The connection is
`Option<Result<Arc<dyn Backend>, String>>`: not resolved yet, connected, or
failed. `Reveal` owns everything a transition needs, including the users, the
sessions, the saved state and the power confirmation.

-   `Reveal::update(&mut self, Message, Instant) -> Effect` is pure. It never
    creates an iced `Task`, and it takes the time as an argument so that every
    timeout can be tested without waiting.
-   `Greeter::apply` is the only place that turns an `Effect` into work.
-   Every greetd reply comes back as `reveal::Message::Step`, with the
    `RequestId` of the request it answers. The id is part of the `Effect` that
    asks for the request, so it cannot be mixed up with a newer one. A call made
    with no connection gets `Step::Unavailable`, so the machine is always
    answered.
-   The power buttons and the keyboard state are drawn in every state. All other
    `Reveal` content is drawn only when awake.
-   Two key listeners run side by side. The one that feeds `Reveal` drops the
    content of every key. The other feeds only the Caps Lock inference.
-   The user list, the wallpaper, the greetd connection and the keyboard layouts
    load as separate tasks, so a slow one never blocks the first frame.

## Reveal state machine

Binding, and the security core of the app. It lives in `src/modules/reveal.rs`.

```
Idle ──click, tap or key──▶ Selecting
Selecting ──Enter or click on a user──▶ Creating          (CreateSession)
Selecting ──Escape or 30 s idle──▶ Idle

Creating, Authenticating:
    Step::Prompt ─────────▶ Prompting
    Step::Info, Error ────▶ same state, text shown        (Respond(None))
    Step::Success ────────▶ Starting                      (Start)
    Step::Unavailable ────▶ Selecting, text shown         (Cancel)
Creating ──Step::Failed──▶ Selecting, text shown          (Cancel)
Authenticating ──Step::Failed──▶ Delaying                 (Cancel)

Prompting ──Enter──▶ Authenticating                       (Respond(password))
Delaying ──delay over──▶ Creating, same user              (CreateSession)
Delaying, failure-delay 0 ──reply to the cancel, or a tick──▶ Creating,
    same user                                             (CreateSession)

Creating, Prompting, Authenticating, Delaying
    ──Escape or 30 s idle──▶ Cancelling                   (Cancel)
Cancelling ──reply to the cancel, or 5 s──▶ Idle

Starting ──Step::Success──▶ Exiting                       (Exit, process exit 0)
Starting ──any other Step──▶ Selecting, text shown        (Cancel)
Starting ──30 s──▶ Selecting, text shown
```

Where a `(Cancel)` leads to `Selecting` and the username field is open, the
effect is `CancelAndFocus`, which also puts the keyboard in that field.

-   **The field is disabled while a response is in flight.** `Info` and `Error`
    keep the machine in `Authenticating`, so a second answer cannot be sent.
-   **Empty input is not an attempt.** An empty username or password is not
    sent, because each failure can count toward an account lockout.
-   **Failure delay.** `failure-delay` (2 seconds by default, at most 60) times
    the number of failed answers since the greeter started, counting at most
    five. The count survives a return to rest. The field stays visible but
    disabled, with a countdown. When it ends, Modgud sends `create_session`
    again for the same user.
-   **The red ring.** After a wrong password, the field wears the theme's
    rejected ring when greetd's next question arrives, for 1.2 seconds or until
    the user types. The timer ticks once a second, so it can stay up to one
    second longer. It cannot start earlier, because the library draws no ring
    on a disabled field. A login that ends before that question drops it.
-   **No failure delay.** With `failure-delay = 0` the message says "Incorrect
    password." and names no wait. The field is disabled until greetd has
    answered the cancel and asked its new question. The message stays up
    until the user types, unless greetd sends an info or error message before
    the new question, which replaces it, or accepts the retry without a
    question, which clears it. If greetd has not answered the cancel by the
    next timer tick, the `create_session` queues behind it, and the screen says
    that the login service is busy.
-   **A failed login is cancelled at once.** The update that takes the error
    also asks for the `cancel_session`, so it is in the queue ahead of the next
    `create_session`, whatever the user does next. No state waits for its reply.
    `update` drops that reply before any state sees it, with no warning, also
    when it is an error. It does not change the message or the failure delay.
    The one exception is `failure-delay = 0`: the arrival of the reply, whatever
    it says, moves `Delaying` on to the retry.
-   **Late replies.** Only the reply to the newest request can change anything.
    `update` drops a reply to an older one before any state sees it. A reply to
    the newest request that arrives in `Idle`, `Selecting`, `Prompting` or
    `Delaying` is ignored too. Both give a warning that names the kind of reply
    and the state but never the content. Only the reply to the cancel of a
    failed login gives no warning.
-   **Cancelling.** A cancel does not stop the request before it; it adds a
    second one. The reply to the first is stale by then and is dropped, so an
    `Info` that arrives here is not answered. The reply to the cancel ends the
    state.
-   **A greetd that is slow or never answers.** The 5-second and 30-second
    limits leave with replies still owed. The next login then waits behind them
    and says "The login service is still busy with an earlier login. Please
    wait." If greetd recovers, the waiting login goes on by itself. If not,
    Escape and the idle limit still work, and so do the power buttons.
-   **An abandoned login leaves nothing for the next user.** greetd may accept
    the old password after the user has left. The cancel is already in the queue
    ahead of the next `create_session`, so that session is gone before the next
    login begins, and greetd refuses a `create_session` while it holds one.
-   **A cancel does not undo `start_session`.** A cancel reaches only a session
    that is still being configured. greetd accepts a later one, and it does
    nothing, so Modgud sends none while a start is unanswered. A start that
    greetd accepts after the 30-second limit cannot be taken back: greetd
    refuses new logins, ends the greeter about five seconds later, and starts
    the session of the user who logged in. If there is no session command to
    start, the authenticated session is cancelled, not left behind.
-   **State file.** Read once at boot. Written in one place, `record_start`,
    called from the `Effect::Start` arm before `start_session` is sent, through
    a temporary file and a rename. A write failure does not block the login.
-   **Power actions** ignore the login state and work everywhere except
    `Exiting`. Hovering a power button never moves the keyboard focus.

## Security invariants

Binding. A change that breaks one of these is a security defect.

1.  **Exit 0 means that greetd accepted `start_session`.** `Effect::Exit` is
    produced in one arm only: `Starting` on `Step::Success`. It is consumed in
    one arm only, which sets `HANDED_OFF` and then makes the crate's one
    `iced::exit()` call. `exit_code` in `main.rs` returns 0 only when iced
    returned `Ok` and `HANDED_OFF` is set. Every other exit is non-zero. The
    flag is needed because iced returns `Ok` even when the Wayland connection
    breaks. CI's `exit-guard` job counts the call sites.
2.  **A reply is only ever used for the request it answers.** Every request has
    a `RequestId` that comes back with its reply, and `Reveal::update` drops
    every reply but the one to the newest request.
3.  **Passwords are zeroized.** The buffer is a `Password`, a
    `Zeroizing<String>`. It is moved out on submit and replaced with an empty
    one on every failure, cancel, new prompt and return to rest. The plain copy
    that the wire type needs is wiped on every path. A `respond` future is never
    dropped early, because that would free its copy unwiped.
4.  **Nothing prints a password.** `Password`, `Effect` and every message type
    that can carry a password or a key have hand-written, redacting `Debug`
    impls.
5.  **Logs carry names, not content.** `greetd.rs` logs request variant names
    and error kinds. Prompt text may be logged; responses never.
6.  **`Woke` carries no key content.**
7.  **No panic on a runtime path**: no `unwrap`, `expect`, `panic!` or
    indexing. Clippy enforces the first two. The one accepted exception is the
    wallpaper cache header, whose length is checked before it is sliced.
8.  **No `dev-*` cargo feature.** `fake-greetd` is the development bypass, and it
    refuses to bind the real greetd's socket.

## Environment

-   The `greeter` user's home is `/`. Every writable path is under `state-dir`,
    and no path comes from `$HOME`, `$MIDGARD_CONFIG_DIR` or a user's XDG
    variable, such as `$XDG_CONFIG_HOME`. The two system ones, `$XDG_CONFIG_DIRS`
    and `$XDG_DATA_DIRS`, are read to find files, never to write any.
-   greetd names its socket `/run/greetd.sock` or `/run/greetd-<pid>.sock`.
-   The GPU render node must be open to the `greeter` user. Where it is mode
    `0660`, enable the `render` group line in the tmpfiles config.
-   `niri-ipc` is pinned to the exact version of the installed niri, because its
    types can change between patch releases.
-   Arch's `greetd.service` already starts after `plymouth-quit-wait.service`.

## Open risks

-   **No login on a real machine is on record.** Logins, the power buttons and
    suspend passed in a virtual machine with the real greetd 0.10.3; the results
    are on [#7](https://github.com/JorDunn/modgud/issues/7). The polkit rule is
    not proven to be needed: logind allowed the same actions without it, because
    the greeter is the active local session.
-   **A wallpaper is set twice.** The lock screen must be pointed at the same
    image for the two screens to match.
-   **AccountsService is not running on the development machine**, so only the
    `/etc/passwd` path is exercised there. That path cannot see locked accounts.
-   **greetd runs the session command through `sh -c`.** It joins the argument
    list with spaces, so `session::Session::start_command` quotes each argument.
    A greetd that runs the list directly would pass those quotes on to the
    program.
-   **Some password copies are out of reach**: iced's text field and the
    serializer inside `greetd_ipc` free theirs without wiping them.
-   **Nothing reads the exit code yet.** The niri config quits either way.
-   **The screen goes blank briefly** between the greeter's niri quitting and the
    user's session drawing. This cannot be avoided with this design.

## Recorded deviations

-   The background color in `contrib/niri-greeter.kdl` is a fixed `#0C0A00`, not
    a theme color. niri draws it, and niri cannot read the theme. It shows
    before Modgud draws, after Modgud ends, and on every display that Modgud is
    not on.
-   No screen-reader support.
    [#6](https://github.com/JorDunn/modgud/issues/6) tracks it.
-   The plymouth drop-in is optional and untested.
-   The style guide puts the user tiles below the field. Here they are above the
    username field, and the prompt replaces them once a user is chosen.
