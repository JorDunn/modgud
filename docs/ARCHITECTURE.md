# Architecture

How Modgud is built, and the rules a change must keep. The sections marked
**binding** are requirements: change them only by a decision recorded in this
file. `CLAUDE.md` holds the working rules for this repository.

Modgud is a greetd frontend. greetd owns PAM and the session. Modgud draws the
login screen, relays the login conversation over greetd's IPC socket, and tells
greetd which session to start. It is a sibling of
[saola-lockscreen](https://github.com/MidgardDesktop/gleipnir), which its
state machine, wallpaper, clock and config code were ported from, and of
[saola-panel](https://github.com/MidgardDesktop/hlidskjalf), the source of its battery
code. The lock screen's PAM code is not used here.

## Decisions

Binding. Each row is the current behavior.

| Area | Decision |
|---|---|
| Backend | greetd IPC only, through `greetd_ipc` with its `tokio-codec` feature. No PAM library. |
| Host | greetd runs `niri -c /etc/greetd/niri-greeter.kdl` as the `greeter` user. That config runs `modgud`, then `niri msg action quit --skip-confirmation` once `modgud` ends, whatever its exit code. While a picture is still being read then, `modgud` tells niri itself (see "A file system that never answers"). The config sends what both write to the journal as `modgud` (see "Environment"). |
| Window | One plain iced 0.14 window. Both the window settings and a niri rule on the app ID `io.nodetwo.Midgard.Greeter` make it fullscreen. No session lock, no layer shell. Close requests are ignored. |
| Displays | The window opens on one output, which niri picks. The others show the background color in the greeter's niri config, a dark `#0C0A00` whatever the theme is (see "Recorded deviations"). Scaling is iced's job; the laptop lid is niri's. |
| Sessions | One session by default, from `session-command` (`niri-session`). With `show-sessions = true`, the list comes from `/usr/share/wayland-sessions/*.desktop`, and falls back to `session-command` when that yields nothing. Session pills show only while picking a user, and only when there is more than one session. |
| Session commands | `Exec` follows the quoting, escaping and field code rules of [Desktop Entry Specification 1.5](https://specifications.freedesktop.org/desktop-entry/1.5/exec-variables.html); `session-command` follows the quoting rules only. A file whose `Exec` cannot be parsed is skipped with a warning; such a `session-command` gives way to the default. Each argument is quoted for the shell greetd runs it with. |
| Users | One tile per account with a uid from 1000 to 60000 and a real login shell, minus `hide-users`, system accounts and accounts that AccountsService reports as locked. "Not listed?" opens a username field. `show-user-list = false` (default `true`) hides every tile, and nothing shows whether a typed name has an account: see "A hidden user list". With no tiles to show, for that reason or any other, the username field opens directly. Hiding a user is cosmetic: greetd and PAM decide who can log in. |
| User discovery | AccountsService on the system bus. On any failure, the whole list comes from `/etc/passwd` instead. With `show-user-list = false`, neither is asked. |
| Avatars | The AccountsService icon, then `~/.face`, then an initials disc. JPEG, PNG or WebP. File size, sides and the memory of one decode and of all pictures together are capped, because this reads user-supplied files before login: see "Profile pictures". |
| Reveal | At rest: clock and date in the center, battery and power buttons at the top. A click, a tap or any key except Escape wakes the tiles, with the last user preselected. Moving the pointer does not. Enter or a click on a tile starts the conversation. Escape, or 30 seconds without input, returns to rest. The key that woke the screen is never used as password input. |
| Login conversation | Visible and secret prompts, info and error messages, the expired-password chain, wrong-password feedback, a growing delay after each failure, and a message when greetd cannot be reached. Errors take the theme's danger color, and other messages its accent text color. |
| Keyboard state | "Caps Lock on" is inferred from the case of typed letters. The layout name comes from niri's IPC and shows only when more than one layout is configured. Both show at rest too. There is no control to switch layouts. |
| Power | Shut down, restart and suspend through logind on the system bus, always with `interactive = false`. A polkit rule in `contrib/` allows them for the `greeter` user. Each needs a second activation between 250 ms and 3 s after the first. The theme's focus ring shows on the button that Enter would press, so only while picking a user. |
| Battery | Shown when a battery is present: glyph and percentage, in the accent text color while charging. |
| Temperature | Not shown, as the [style guide](https://github.com/MidgardDesktop/libmidgard/blob/libmidgard-v2.6.0/design/MIDGARD-STYLE-GUIDE.md) asks. Outdoor temperature would need a network call from the login screen. |
| Wallpaper | No image is shipped, and the theme's plain background is the intended default. Index makes it light in light mode; Classic keeps it dark in both modes. To add an image, install it at `/usr/share/midgard/wallpaper.png`, or name another file with `wallpaper` in the config; Modgud paints it. JPEG, PNG or WebP, with limits: see "The machine's wallpaper". Any failure falls back to that background, with a warning, except a missing file at the default path that the config does not name. Over it comes the wallpaper of the selected user, if that user shares one: see "Login wallpapers". The scrim is `LockRest` at rest and `LockAwake` otherwise. A second band lies over it at the top edge (`widget::top_scrim`), at rest and awake, so that the power icons show over any wallpaper. It is under the clock, the rest of the content and the icons, and takes no input. |
| Config | The `[greeter]` table of `midgard/config.toml` in the system config folders (`$XDG_CONFIG_DIRS`, `/etc/xdg` by default), found and parsed by `midgard-config`. The first file that exists is used; files are not merged. A user's own folders are never read. Read once at start. A file that cannot be read or is not valid TOML gives one warning and the default settings; a bad value gives one warning and costs only that setting. Never a failure to start. The older `/etc/xdg/midgard/greeter.toml` is not read, and gives one warning while it is there. |
| State | TOML at `/var/lib/midgard-greeter/state.toml`: `last-user`, `last-session` and `last-session-started-at`. systemd-tmpfiles creates the folder, mode `0750`, owner `greeter`; Modgud never does. The wallpaper cache lives there too, and the marker `loading-pictures` (see "Memory for the pictures"). |
| Handoff | "Starting niri…" shows while greetd starts the session, then the process exits 0. If the last start was under 60 seconds ago, the screen says that the last session ended unexpectedly. |
| Idle | swayidle, started by the greeter's niri config, turns the monitors off after 300 seconds. |
| Accessibility | A complete keyboard path with a visible focus ring. No screen-reader support. |
| Theme | `libmidgard` v2.6.0, without its `live` feature, so the greeter needs no session bus and never writes the system color scheme. The theme and mode come from `midgard/theme.toml` in the system config folders (`$XDG_CONFIG_DIRS`, `/etc/xdg` by default), and themes that are not built in from `midgard/themes/` in the system data folders (`$XDG_DATA_DIRS`). A user's own folders are never read. Read once at start. With no `theme.toml`, the look is the library's default, Index in light mode. A bad file gives that look, and a bad theme gives Index in the selected mode, each with one warning. A theme is also bad if it sets a corner or line that this screen cannot draw well (`undrawable` in `system_theme.rs`). Every color, size and widget style comes from the library; a missing one is added there, not here. The one exception is under "Recorded deviations". |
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
├── wallpaper.rs        # the machine's image: its limits, downscale, cache under the state folder
├── user_wallpaper.rs   # a user's own image: hostile input, opened and decoded with limits;
│                       # its checked decoder serves the profile pictures and the
│                       # machine's image too
├── picture_loads.rs    # whether a picture may be loaded now: the machine's memory, and
│                       # the marker of a start that ended during a load
├── file_threads.rs     # starts the threads that read pictures, and tells niri to quit when
│                       # one of them may keep the process
├── image_sieve.rs      # rebuilds a user's image with the picture only, and adds up the memory
├── vp8l.rs             # the same sum for lossless WebP, from its bit stream
├── backdrop.rs         # which image shows, one load at a time, and the fade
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
    ├── notices.rs      # the lines under the field, and their limit
    └── reveal.rs       # the reveal state machine and its view
contrib/
├── greetd/config.toml.example               # points greetd at niri
├── niri-greeter.kdl                         # niri config for the greeter
├── polkit/50-midgard-greeter.rules          # power actions for the greeter user
├── tmpfiles.d/midgard-greeter.conf          # the state folder, the parent of the login wallpapers
├── systemd/midgard-wallpaper-folder@.service         # creates one user's wallpaper folder
├── systemd/user@.service.d/midgard-wallpaper.conf    # starts that unit at login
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

`Greeter` in `main.rs` holds the theme, config, backdrop, clock, battery,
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
-   After every message that can change the selection, `Greeter` asks
    `Reveal::selected` whose turn it is and tells `Backdrop`. That is a question
    and not an `Effect`, because a click on a tile already has one: it starts
    the login. `Backdrop` is pure too. It returns an `Errand`, and
    `Greeter::run` turns that into work.
-   Images are read and decoded on plain threads, not in tokio's blocking pool.
    A runtime waits for that pool when it ends, so a large image would hold up
    the handoff to the session. Each of these threads starts in
    `file_threads.rs`, which counts them: see "A file system that never answers".
-   The user list, the wallpaper, the greetd connection and the keyboard layouts
    load as separate tasks, so a slow one never blocks the first frame.
-   The user list comes with initials. Each profile picture follows as a
    message of its own, which changes the tile and nothing else.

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
-   **Every message can be read.** PAM can send several before it asks for
    something or ends, such as the two of `pam_faillock`. greetd passes on one
    at a time, and each is acked before the next comes. They are listed under
    the field, the oldest first, each in the color of its kind. An error that
    ends the login, the greeter's own included, goes below them.
    -   *They go* when the user types or sends an answer, when another login is
        chosen, on a return to rest, and when the failure delay is over. With
        `failure-delay = 0` they stay until greetd says something to the new
        login, and then go all at once.
    -   *The limit* is four messages, each of two rows and 200 characters.
        Further line breaks become spaces, and a longer message ends in an
        ellipsis. The field and the buttons come before the messages in the
        layout, so on a small screen with very wide text it is the last message
        that is cut off.
    -   *Over the limit,* the oldest information goes, never an error for it.
        Among errors alone the oldest goes. A message that is on the screen
        already moves to the bottom instead of showing twice, as the repeated
        hints of a fingerprint reader would.
-   **Empty input is not an attempt.** An empty username or password is not
    sent, because each failure can count toward an account lockout.
-   **Failure delay.** `failure-delay` (2 seconds by default, at most 60) times
    the number of failed answers since the greeter started, counting at most
    five. The count survives a return to rest. The field stays visible but
    disabled, with a countdown below any message of PAM's. When it ends, Modgud
    sends `create_session`
    again for the same user.
-   **The red ring.** After a wrong password, the field wears the theme's
    rejected ring when greetd's next question arrives, for 1.2 seconds or until
    the user types. The timer ticks once a second, so it can stay up to one
    second longer. It cannot start earlier, because the library draws no ring
    on a disabled field. A login that ends before that question drops it.
-   **No failure delay.** With `failure-delay = 0` the message says "Incorrect
    password." and names no wait. The field is disabled until greetd has
    answered the cancel and asked its new question. The line stays up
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
-   **One press counts once.** Enter reaches the machine only through the
    window's key listener (`event_to_message`): no text field has an
    `on_submit`, so a field with the keyboard focus cannot deliver a second
    copy. Repeats of a held Enter are dropped. After a power action runs, it
    takes two more presses to run one again.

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

9.  **A user's image is hostile input.** Every rule in the reader's half of
    "Login wallpapers" holds for every file, and every rule in "Profile
    pictures", before anybody has logged in. The machine's own image goes
    through the same decoder, because the config can name a file that a user
    can write.

## A hidden user list

Binding. Whoever sets `show-user-list = false` does not want the login screen to
tell who has an account. So up to the password check, a typed name that has one
looks the same as a name that has none.

-   **No accounts are looked up.** `users::discover` ends before it asks
    AccountsService or reads `/etc/passwd`. So no profile picture is opened or
    decoded, and the marker `loading-pictures` is not written for one.
-   **The name shows as it was typed**, without the spaces around it, and with no
    full name, picture or initials. `Reveal::chosen_user` answers "nobody", also
    if there were a list.
-   **The wallpaper** is the machine's own for everybody (`Reveal::selected`).
-   **The last user** is still written to the state file, but nothing of it shows:
    the username field opens empty. The last session stays preselected. It does
    not depend on the name.
-   **"Not listed?" while the list is shown** gives nothing away either. Only a
    listed user's name brings up a full name and a picture, and those are on the
    tile already. A user in `hide-users` is not in the list, so that name looks
    like one without an account.
-   **What greetd and PAM still tell.** Modgud shows their questions and messages
    as they come, because a login can need them. Seen in a VM with greetd 0.10.3,
    PAM 1.7.4 and Arch's PAM files:
    -   *Before the first wrong passwords, nothing.* Both kinds of name got the
        same question, "Password: ", after 0.1 to 0.3 seconds.
    -   *After three wrong passwords,* `pam_faillock` locks an account and says so
        before the next question, in two messages: "The account is locked due to
        3 failed logins." and "(10 minutes left to unlock)". 10 minutes is only
        the default of `pam_faillock`, its `unlock_time`. A name without an
        account never gets them.
        The option `silent` in `/etc/security/faillock.conf` turns them off, and
        then both look the same. Users then do not learn why their right password
        is refused.
    -   *After a wrong password,* greetd's error has another code for a name
        without an account. Modgud shows "Incorrect password." for both. The
        answer took 1.4 to 2.6 seconds for either, because PAM adds a random
        delay. Many tries could still show a difference in the time.
    -   *Other PAM modules* can differ in more ways, for example one that asks for
        a fingerprint only if the user has stored one. That was not tried.

## The machine's wallpaper

Binding. This is the file that `wallpaper` in the config names, or
`/usr/share/midgard/wallpaper.png`. By default only root can write it, but the
config can name any file, so it is checked as a user's file is.

-   **Opening.** As for a profile picture: a symlink is followed, because
    administrators link to an image, and the owner does not matter. Only a
    regular file of at most 128 MiB is read, so a pipe, a device or a folder is
    refused at once.
-   **Decoding.** The picture goes through `decode_checked` in
    `user_wallpaper.rs`, so everything under "What the reader does" about
    formats, decoding and one file for two readers holds.
-   **Limits.** Sides up to 16384 pixels, and 640 MiB for the whole load,
    checked before a decoder starts. The `image` crate is also told to allow
    320 MiB of decoded pixels, which only counts if the sum is wrong.
    -   *Why 640 MiB.* It takes every 7680 x 4320 JPEG or PNG with 8 bits for
        each channel, even with a file of 128 MiB. A PNG of that size with 16
        bits fits with a file of up to about 60 MiB. The sides are long enough
        for one image across several monitors, such as 11520 x 2160.
    -   *Scaling counts too.* The picture is scaled to at most 3840 pixels with a
        better filter than a user's. For 7680 x 4320 that filter takes 316 MiB
        next to the decoded pixels. `scaling_bytes` works it out from the sides.
    -   *What is refused.* A color image of 7680 x 7680 is over the limit in every
        format. The largest squares are about 6680 pixels as a color JPEG, and
        6270 as a PNG or as a WebP with alpha, with small files. A larger file
        takes away from that. A JPEG or a PNG with 8 bits of 5000 x 5000 fits
        with a file of any size that is read.
    -   *Measured* on x86-64 in a release build, under a limit of 2 GiB without
        swap, as the highest resident memory of a new process less what it had
        before. The command is at `measure_the_memory` in `wallpaper.rs`, and a
        test in the gate does the same with small pictures.

        | File | Sum | Took |
        |---|---|---|
        | JPEG, progressive, 7680 x 4320 | 419 MiB | 374 MiB |
        | PNG of noise, 7680 x 4320, 95 MiB | 545 MiB | 373 MiB |
        | PNG with 16 bits and alpha, 7680 x 4320 | 578 MiB | 571 MiB |
        | JPEG, progressive, 6681 x 6681 | 639 MiB | 563 MiB |
        | PNG with alpha, 6270 x 6270 | 638 MiB | 575 MiB |
        | WebP with alpha, 6277 x 6277 | 639 MiB | 579 MiB |
        | JPEG, progressive, 13000 x 13000, 967 KiB | refused | 3 MiB |

-   **The cache.** The scaled pixels are kept in the state folder, with a key from
    the path, the time stamp and the size of the file that was opened. An
    unchanged file is not decoded again, and not even read.
-   **Refused.** The plain background shows, and the log gets one line with the
    reason. Only a missing file at the default path says nothing.
-   **Time.** The load has a thread of its own, and no login waits for it. A file
    on a file system that never answers costs only this image: see "A file system
    that never answers".

## Profile pictures

Binding. A picture is the account's `IconFile`, else `~/.face`, read before
anybody has logged in.

-   **The same check as a wallpaper.** The picture goes through
    `decode_checked` in `user_wallpaper.rs`, so everything under "What the
    reader does" about formats, decoding and one file for two readers holds. No
    other path leads to a decoder.
-   **Opening.** Unlike a wallpaper, a symlink is followed. The path is opened
    with `O_PATH` first, so that a pipe cannot block and a device is not
    opened. Only a regular file of at most 16 MiB is read.
-   **Whose file.** The file must belong to the user it is shown for, or to
    root. So a link to another user's photo does not work, and a link to the
    user's own photo does.
    -   *Why.* The greeter may read every user's login wallpaper folder, and
        other users may not. Without this rule a link at `~/.face` would show
        another user's wallpaper, also one of a user in `hide-users`.
    -   *On the opened file.* The owner is read with `fstat` from the `O_PATH`
        handle that is then reopened, so swapping the file changes nothing. It
        is read before the type and the size, so the log line says nothing else
        about somebody else's file. The user id is the listed account's own.
    -   *Root.* accounts-daemon stores its copies of the icons as root, under
        `/var/lib/AccountsService/icons`, and uses a file below `/usr/share` in
        place (read in its source at 23.13.9, `src/user.c`, not run).
    -   *A file of root that only the greeter can reach* would still show
        through a link. That takes root: it has to put a picture where the
        greeter may read it and the user may not, for example in another user's
        wallpaper folder, or with the group `greeter` and no access for others.
        Modgud and its package create no such file. A rule on the file's mode
        would not cover the folder case, so there is none.
-   **Limits for one picture.** Sides up to 8192 pixels and 128 MiB for the
    whole load, checked before a decoder starts. The `image` crate is also told
    to allow 64 MiB of decoded pixels, which only counts if the sum is wrong.
    The picture is then scaled to at most 176 pixels.
    -   *Why 128 MiB.* A photo of 4032 x 3024 as a progressive JPEG with full
        color needs a sum of 119 MiB. Larger photos of that kind are refused.
    -   *Measured.* The worst files that are still accepted took 120 MiB (a
        progressive JPEG), and an ordinary 4032 x 3024 one 112 MiB, on x86-64
        in a release build.
-   **All pictures together** take at most 8 MiB once scaled, which is 67
    square ones. They are loaded one after another, so the peak of the pictures
    is one load on top of that. When the next picture does not fit, that user keeps the
    initials, and a later, smaller one may still show.
-   **Next to a wallpaper.** With enough memory the pictures load while the
    wallpaper of the preselected user and the machine's own do, so that a slow
    wallpaper cannot hold the pictures back. In the worst case that is 128 MiB
    for one picture, 560 MiB for the user's wallpaper and 640 MiB for the
    machine's. When memory is short they take turns: see "Memory for the
    pictures".
-   **Refused.** The initials stay, the next of the two files is tried, and the
    log gets one line for the refused one. A missing or closed `~/.face` is the
    usual case and says nothing.
    -   *Also as the `IconFile`.* accounts-daemon names `~/.face` as the icon
        file of an account that has set none, so an `IconFile` with that path
        counts as not named. The paths are compared as they are written, part by
        part, and no link is followed for it. Any other `IconFile` that is
        missing or closed gets its line.
    -   *Another user's file* gets a line when the greeter can reach it, also one
        that it may not read, because the owner is checked first, on a handle
        that needs no permission to read. A `~/.face` in a folder that the
        greeter cannot get through says nothing.
-   **Time.** The users are listed before any picture is read, and the pictures
    load on a thread of their own. No tile and no login waits for them. With
    `show-user-list = false`, there is no list and no picture is read. A file
    that never ends a read, on a file system of its owner, stops only the
    pictures that come after it: see "A file system that never answers".

## Memory for the pictures

Binding. The limits above are for one load each. `picture_loads.rs` looks at the
whole machine, for all three kinds of picture. Without it, one user's files can
end the greeter at every start of a machine with little memory, and then nobody
can log in there.

-   **Room.** Just before a decoder starts, the sum for the file is compared with
    the memory that is available. The picture is left out if less than 512 MiB
    would remain. The memory stays set aside until the picture is scaled.
    -   *What is available.* `MemAvailable` in `/proc/meminfo`, or what is left of
        the limit of a control group (version 2) that the greeter is in, if that
        is less. `memory.max` and `memory.high` count, of the group itself and of
        those around it. Swap does not count.
    -   *Why 512 MiB.* The comparison is only true for a moment, and the first one
        comes before the window is drawn. The reserve has to cover what grows
        after it: the greeter, niri and the graphics driver, the pictures that
        are done and go to the graphics card, a file that another thread reads
        and copies before its own comparison, and other services that still
        start. In a VM with a software renderer and a screen of 1280 x 800, the
        greeter and niri took about 80 MiB more after the first comparison,
        and each large wallpaper on the screen about 130 MiB. That is 340 MiB with
        two. The rest is for larger screens and other services. It is a
        judgement, not a proof.
-   **Taking turns.** While other pictures are being decoded, their sums must fit
    too. If they do not, the picture waits until one of the others is done, and
    is compared again. So with enough memory all load side by side, and with less
    they load one after another. A thread never waits while it holds room, so
    two cannot wait for each other. The wait does not count toward the 10 seconds
    that a login wallpaper has.
-   **The marker.** The empty file `loading-pictures` is in the state folder from
    before the first user's file is opened until no user's file is being loaded.
    A greeter that is killed during that time leaves it behind.
    -   *Just after that time* the marker is gone, although the pictures may still
        be on their way to the graphics card and the screen. A greeter that is
        killed then loads them again at the next start. Only the memory reserve
        above guards that moment.
    -   *The next start* finds it and opens no user's file, whatever the memory
        says. The machine's own wallpaper still loads.
    -   *Trying again.* That start does not delete the marker. Only a login that
        worked does, when the session has started. So the start after the next
        login loads the pictures again, and if they end it too, the one after
        that is without them again. Between two ends that leave the marker there
        is always a login, so they make no loop, and systemd's limit of 5 starts
        in 30 seconds is not used up.
    -   *Harmless cases.* A login while pictures load deletes the marker, so it
        does not count as a crash. Escape does not end the greeter. A signal, a
        power cut or a shutdown during a load leaves the marker, and the users'
        pictures are missing until somebody has logged in. If niri is killed
        instead of Modgud, Modgud ends without a login and the marker stays too.
    -   It is not forced to the disk. A greeter that is killed cannot lose it, but
        a machine that loses power can.
-   **When something cannot be read or written.** The login screen comes up in all
    of these cases.
    -   *The available memory cannot be read:* no picture is decoded. The machine's
        own still comes from its cache.
    -   *The marker cannot be written*, because the state folder is missing, read
        only or full: no user's picture is loaded, because nothing would stop a
        loop.
    -   *The marker cannot be deleted:* the next starts show no users' pictures
        until it can be.
-   **What it looks like.** A profile picture that is left out shows initials, and
    a login wallpaper the machine's own. Each gives one line in the log with the
    reason, and one line stands for all profile pictures when no user's file may
    be opened. No login waits for any of this: only the threads that load do.
-   **Measured** in a VM with greetd 0.10.3 and no swap. The machine had a JPEG of
    6680 x 6680 and each of two users the most expensive wallpaper and profile
    picture. "Before" is without the rules in this section.

    | Memory | Before | Now |
    |---|---|---|
    | 1.3 GB | killed and started again every 14 seconds, 4 times in 45 seconds | the screen comes up in each of 3 starts, without the two large wallpapers |
    | 2 GB | comes up, 421 MiB available at the lowest | comes up with all pictures, 668 MiB at the lowest |
    | 2 GB, with 1000 MiB for the greeter's user | started again 2 times in 28 seconds | comes up, without the two large wallpapers |
    | 4 GB | all pictures | all pictures, side by side |

-   **What remains.** The machine's own wallpaper has no marker. If decoding it
    alone ended the greeter, that would happen at every start; only the comparison
    stands against it. The same goes for a greeter that is killed just after the
    last user's picture is decoded. Another program that takes a great deal of
    memory in the seconds of a load can still end the greeter, once for each
    login.

## A file system that never answers

Binding. A picture can be on a file system that a program provides (FUSE). If that
program takes a read and never answers, nothing can stop the thread that waits,
not even SIGKILL. The process then stays after `main` has returned. The shell in
the greeter's niri config waits for the process, so it would not tell niri to quit,
and greetd would end niri itself after 5 seconds, at every login.

-   **What Modgud does.** `file_threads.rs` starts and counts every thread that
    reads a picture. If one still runs when `main` is about to return, Modgud sends
    niri the request to quit itself, over niri's IPC socket. greetd waits only
    for niri, so the session starts.
    -   *Time limits.* Sending the request and waiting for the answer have a limit
        of 1 second each. Connecting to niri has none. It can only wait if niri
        has stopped taking connections and its queue of them is full, and greetd
        then ends niri after 5 seconds, as it would without this step.
    -   *The log lines* of this step are written so that a log that nobody reads
        any more cannot change the exit code.
    -   *Always as the shell would.* The shell tells niri to quit whatever the exit
        code is, and so does this. It comes after the exit code is settled and has
        no part in it. Exit 0 still means only that a session started.
    -   *Only when it is needed.* Without such a thread, the shell does it as
        before. A picture that is only slow counts as well, because nobody can tell
        the two apart. niri is then told twice, which does no harm.
    -   *Only in the greeter.* `$GREETD_SOCK` must name greetd's own socket.
        Otherwise a try with `fake-greetd` on a desktop could end that desktop.
    -   *An older niri config* in `/etc/greetd` needs no change.
-   **Measured** in a VM with greetd 0.10.3 and niri 26.04, from the moment just
    before `start_session` until the greeter's niri was gone. `~/.face` led to a
    small FUSE program that never answers a read.

    | Picture | Before | Now |
    |---|---|---|
    | on the FUSE file system | 5.05 and 5.06 s | 0.49 and 0.54 s |
    | the same, with the niri config of an older version | not measured | 0.30 s |
    | an ordinary file | 0.95 s | 0.51 s |

    The ordinary file takes the same path before and now, so those two show how
    much one run differs from the next.
-   **What it does not cover.**
    -   *The process stays* until the file system answers or is gone, with its
        memory: 150 to 180 MiB in the VM. The next greeter reads the same picture
        again, so each login can leave one more. They went away as soon as the FUSE
        program ended.
    -   *A greeter that is killed or panics* while a read is stuck does not reach
        the end of `main`, so niri is not told. No session is waiting then, but the
        screen stays without a login until greetd is restarted.
    -   *The state folder.* The greeter reads and writes it on the thread that
        draws: before the first frame, before `start_session`, and in `handed_over`
        in `picture_loads.rs` before it exits. If it never answers, the login screen
        does not come up, or the login stops there. Moving only the last step to a
        thread would not change that. The administrator chooses this folder, no user
        can reach it, and it belongs on the machine's own disk.
    -   *Other file systems* that hang, such as a network home, were not tried. The
        same code runs for them, whatever the reason is that a thread does not end.
-   **Not chosen.** Refusing FUSE would take the picture from everybody whose home
    is on one, would miss other file systems, and the check can block as well. A
    shell that does not wait for the process would need a new niri config on every
    machine. A separate process for the pictures was ruled out in
    [#45](https://github.com/MidgardDesktop/modgud/issues/45).

## Login wallpapers

Binding, and a contract with other programs. A user can share one wallpaper with
the login screen. A program in the user's session writes the file, for example
[vordr](https://github.com/MidgardDesktop/vordr), and Modgud reads it.

### The file

| | |
|---|---|
| Path | `/var/lib/midgard-wallpapers/<uid>/wallpaper`. `<uid>` is the user id in decimal. The name has no extension. |
| Format | JPEG, PNG or WebP, recognized by its content. No animated WebP. No file that is cut off. A JPEG with at most 32 scans; usual programs write 1 to 18. |
| Memory | Decoding must not need more than 560 MiB. Files from usual programs within the other limits are under that, with two exceptions if they are very large: a progressive JPEG with four color components (CMYK), and a lossy WebP with alpha. Up to 7680 x 4320 those fit too. |
| Time | Reading and decoding must take less than 10 seconds, also on a slow machine. The number of pixels counts most, so 3840 or less per side is also the safe choice here. |
| Size | At most 16 MiB (16,777,216 bytes). |
| Dimensions | At most 7680 pixels on each side. Modgud scales anything over 3840 pixels down with a simple filter, so 3840 or less looks best. |
| Color | 8 bits for each channel. With 16 bits, at most as many pixels as 7680 x 4320 has. Write it opaque, and already turned the right way up: Modgud ignores color profiles and orientation tags. |
| Type | A regular file. Not a symlink, also not in place of the folder, and not on a file system mounted over the folder. |
| Owner | The user `<uid>`. |
| Group, mode | Group `greeter`, mode `0640`. |

### The folder

-   `/var/lib/midgard-wallpapers` is `0711 root:root`, from tmpfiles.d. Nobody
    but root can add a folder to it or list it.
-   `/var/lib/midgard-wallpapers/<uid>` is `2750 <uid>:greeter`. The user writes,
    Modgud reads, and other users cannot get in.
    `midgard-wallpaper-folder@<uid>.service` creates it as root, for user ids
    from 1000 to 60000. A drop-in for `user@.service` starts that unit when the
    user's service manager starts, which is at the first login and not at a
    second one next to it. The unit also puts the owner, group and mode back if
    the user has changed them. It touches nothing inside the folder.
-   The unit can never stop or delay a login. The drop-in has `Wants=` and no
    ordering, so the two run side by side. **So the folder may appear a moment
    after the session starts, or not at all.** After Modgud is installed, it
    appears at the user's next login.

### What the writer does

1.  Never create the folder. If it is not there yet, wait a little and look
    again; if it stays away, give up with one warning.
2.  Create a temporary file **in that same folder**, with a name that starts with
    a dot. The folder is setgid, so the file gets the group `greeter`. A file that
    was created elsewhere and moved in keeps its old group, and Modgud cannot read
    it.
3.  Write the image. Set the mode to `0640` with `fchmod`. Do not count on
    the mode it was created with: `mkstemp` gives `0600`, and the umask can take
    the group's right away. A rename keeps the group and the mode. Then call
    `fsync` on the file: without it, a power loss after the rename can leave an
    empty file, which Modgud refuses.
4.  Rename the temporary file to `wallpaper`. Modgud then sees the old image or
    the new one, never half of one.
5.  To stop sharing, delete `wallpaper`.

Modgud reads the file when the user is selected, and does not watch it. A changed
file shows at the next selection or the next start.

### What the reader does

-   **Which image.** At rest, the last user's. Then the user whose tile has the
    focus, and during a login the user who logs in. On a power button or a
    session pill, the last one stays. On "Not listed?" and with
    `show-user-list = false`, the machine's own image: a hidden list must not
    give accounts away.
-   **Fallback.** If the file is missing or refused, the image that `wallpaper` in
    the config names, then the plain background. One line in the log for each
    user says why.
-   **Opening.** One `openat2` lookup that refuses symlinks and other mounts, with
    `O_PATH`, so that a pipe cannot block and a device is not opened. The type,
    the owner and the size are read from that handle, and the same handle is
    reopened for reading, without blocking. The read stops at the size limit.
-   **Decoding.** Only the three formats reach a decoder. The dimensions are
    checked from the header first. The decoder never gets the user's file, but a
    new one that `image_sieve.rs` builds from the parts that make up the picture.
    Color profiles, EXIF, XMP, text, previews, extra pictures and animations are
    not in it, so they cannot be unpacked.
-   **One file, two readers.** `image_sieve.rs` counts and the decoder decodes, so
    both must find the same picture. A decoder can read a part to another end
    than its length says, and then find a second picture inside the next part.
    So a part is not kept only because its length fits in the file.
    -   *JPEG.* The content of every segment that is kept must end exactly where
        the reader in `zune-jpeg` for that kind stops, and a file where it does
        not is refused. Adobe's color segment is written anew. The JFIF segment,
        APP0, is left out: that reader takes one byte too many from a short one,
        and nothing in it changes the picture.
    -   *PNG.* One header, and it comes first. The decoder goes by the length of a
        chunk alone, so the chunks themselves are copied.
    -   *WebP.* The file header, the chunk headers and the canvas are written
        anew. The picture data is copied, and `vp8l.rs` reads the lossless kind
        as the decoder does.
    -   *Checked again.* Before the pixels get their memory, the size and the
        number of bytes that the decoder reports are compared with what was
        counted. If they differ, the file is refused.
    -   *Tested.* The gate puts a whole JPEG behind every kind of short segment,
        and gives 6,000 damaged files to both readers. Random damage alone is a
        weak test here: with the old handling of APP0 put back, it found the
        difference in 2 of 1,000,000 files.
-   **Memory.** One load takes at most 560 MiB, and that is checked before a
    decoder starts. The decoded pixels have a limit of 256 MiB in the `image`
    crate, but the decoders have none for what they need besides. So
    `image_sieve.rs` adds that up from the file: the coefficients of a JPEG that
    is sent in several scans, the planes and the alpha of a lossy WebP, and the
    code tables of a lossless one, for which `vp8l.rs` reads the stream up to the
    pixels. A file with a higher sum is refused.
    -   *Why so much.* A progressive JPEG of 7680 x 7680 with full color needs
        506 MiB for its pixels and coefficients, plus the file twice. A lower
        limit would need a lower limit for the sides.
    -   *Measured.* The worst file that is still accepted took 551 MiB: a
        progressive JPEG with four components, as large as the sum allows. An
        ordinary progressive JPEG of 14 MiB at 7680 x 7680 took 519 MiB. These
        are the highest resident memory of a release build on x86-64, less what
        the process had before. The command is at `measure_the_memory` in
        `image_sieve.rs`. A test in the gate does the same with small pictures.
    -   *On top of that* comes the greeter itself, with the machine's image and
        up to three pictures during a fade, one otherwise. In a VM with a
        software renderer, the whole process reached 996 MB with that 14 MiB
        JPEG. A load of a profile picture can run at the same time (see "Profile
        pictures"), and that figure does not have it. "Memory for the pictures"
        says what happens when the machine does not have that much.
    -   The sums follow the code of the decoders in `Cargo.lock`. After an
        update of `image`, `png`, `zune-jpeg` or `image-webp`, measure again, and
        run `damage_files` in `image_sieve.rs` with a high number of files. The
        sum for the machine's wallpaper also follows `resize` in `image`.
-   **Time.** A load runs on its own thread, and the login never waits for it.
    One load runs at a time. A thread cannot be stopped, so one that takes over
    10 seconds is given up but keeps its place until it has really ended. Its
    picture is not used, and that user's file is not tried again until the next
    start. **Until it ends, no other picture is loaded**: whoever is selected
    then sees the machine's image. If it never ends, that lasts until the next
    start. Passwords, keys and greetd are not affected.
-   **Between two users.** The last user's picture stays for up to half a second
    while the next one loads. If that takes longer, the machine's image comes in
    between, so nobody's picture stays behind another user's name.
-   **No cache on disk.** Only the machine's image has one. A user can set any
    time stamp on their own file, so a cache could show an old image, and one for
    every user would need a limit of its own.
-   **The fade** takes the theme's `motion.wake`. Under reduced motion the theme
    makes that 0, and the image changes at once.

### What this accepts

-   Anybody who can see the login screen can see these images, without a password.
-   A user can fill the disk through their own folder. Nothing limits it.
-   The folder of a deleted account stays. A new account with the same user id
    gets it, with the image in it. Whoever deletes an account deletes the folder.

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
-   niri starts its programs with no standard output or error, so the greeter's
    niri config pipes them to `systemd-cat -t modgud`. `eprintln!` panics when a
    write fails, so the pipe must always have a reader: `cat >/dev/null` takes
    over when `systemd-cat` is missing, cannot reach the journal, or dies. niri
    is told to quit from inside the writing side of the pipe, so the log cannot
    hold the quit back. `tests/niri_config.rs` covers these cases. A journal
    that is running but stops reading would fill the pipe in the end and block
    Modgud; it takes thousands of lines, and Modgud writes a few for each login.
-   **With the journal stopped, a right password starts a session that ends at
    once.** This applies when `systemd-journald.service` and its sockets are all
    stopped. With only the service stopped, its sockets start it again and
    nothing changes.
    -   *What happens.* The password check, greetd and Modgud work as usual, and
        Modgud hands over. The session ends about a second later, and greetd starts
        a new greeter, which rests at the clock. Once somebody wakes it, it says
        "The last session ended unexpectedly.".
    -   *Why.* The user's D-Bus, `dbus-broker-launch --scope user`, connects to
        `/run/systemd/journal/socket` when it starts, and exits with 1 when that
        is refused. After five tries systemd gives up on it and on `dbus.socket`.
        `niri-session` needs that bus for `systemctl --user --wait start
        niri.service`, so niri never starts, and `niri-session` still returns 0.
        `niri-session` on a text console fails in the same way, so nothing here
        can fix it.
    -   *What to do.* A login on a text console still works. As root, run
        `systemctl start systemd-journald.socket systemd-journald-dev-log.socket
        systemd-journald.service`, then log in again. The failed login does not
        go on by itself. If that user is still logged in elsewhere, log out there
        first and wait about 10 seconds. Otherwise the user's old service manager
        stays, with its `dbus.socket` failed, and the next login fails too.
    -   *With lingering turned on* (`loginctl enable-linger`) the user's service
        manager stays also when the user has logged out. Once the journal runs
        again, that user logs in on a text console, runs `systemctl --user
        reset-failed` and then `systemctl --user start dbus.socket`.
    -   *Seen* in a virtual machine with greetd 0.10.3, niri 26.04, systemd 263
        and dbus-broker 37. A session that uses another D-Bus program was not
        tested.

## Open risks

-   **No login on a real machine is on record.** Logins, the power buttons and
    suspend passed in a virtual machine with the real greetd 0.10.3; the results
    are on [#7](https://github.com/MidgardDesktop/modgud/issues/7). The polkit rule is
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

-   **The login pictures have open findings.** The
    [security review](REVIEW-login-pictures.md) of the machine's wallpaper, the login
    wallpapers and the profile pictures found no way past the login. M-1, one
    user's pictures that end the greeter at every start of a small machine, is
    fixed; "Memory for the pictures" says what remains of it. L-2, a link at
    `~/.face` to a picture of another user, is fixed; see "Profile pictures".
    L-3, a typed name that showed whether an account exists, is fixed; "A hidden
    user list" says what greetd and PAM still tell. L-4, a file system that never
    answers and so delayed every login, is fixed; "A file system that never
    answers" says what remains of it. I-1, a log line for a missing `~/.face`, is
    fixed. Still open: one note (I-2), and the crate advisories that no compatible
    release clears (I-3).

## Recorded deviations

-   The style guide's list of what may animate has no change of wallpaper. The
    maintainer decided on the fade in
    [#45](https://github.com/MidgardDesktop/modgud/issues/45). It uses the token for the
    wake of the login screen.
-   The background color in `contrib/niri-greeter.kdl` is a fixed `#0C0A00`, not
    a theme color. niri draws it, and niri cannot read the theme. It shows
    before Modgud draws, after Modgud ends, and on every display that Modgud is
    not on.
-   No screen-reader support.
    [#6](https://github.com/MidgardDesktop/modgud/issues/6) tracks it.
-   The plymouth drop-in is optional and untested.
-   The style guide puts the user tiles below the field. Here they are above the
    username field, and the prompt replaces them once a user is chosen.
