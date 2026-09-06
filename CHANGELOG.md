# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Security

- The login screen used to exit with code 0 after some failures that were
  not a login. saola-greeter checks that a session really started before it
  uses exit code 0. (H-1)
- A late reply from greetd could, in one rare case, start a session with no
  password check. saola-greeter waits for every reply it is owed before it
  moves on. (H-2)
- One press of the Enter key could arm and confirm a shutdown, restart, or
  suspend together, with no second press. saola-greeter waits a short time
  between the two presses. (M-1)
- Moving the mouse near the power buttons could move the keyboard focus
  ring there too, so the next Enter press could arm a shutdown by mistake.
  saola-greeter keeps mouse hover and keyboard focus apart for the power
  buttons. (M-2)
- A session error late in login could leave a live, signed-in session open
  with greetd, and every later login attempt would then fail. saola-greeter
  closes that session before it shows the tile list again. (M-3)
- The login screen could stop responding forever if greetd never answered a
  cancel or a session start. saola-greeter gives up after a short wait, in
  both cases. (M-4)
- A rare code path could skip a needed password wipe from memory.
  saola-greeter wipes the password copy on every path. (L-1)
- Avatar photo loading had no size cap. saola-greeter rejects an avatar
  photo file that is too large, or too wide, or too tall. (L-2)
- The Caps Lock indicator showed the wrong state for scripts with no upper
  or lower case, such as Hebrew or Chinese. saola-greeter ignores those
  characters for this indicator. (L-3)

### Added

- The crate skeleton, `Cargo.toml` dependencies, and the first `contrib/`
  packaging files: the example greetd config, the niri config for the
  greeter session, and the polkit rule for power actions.
- A greetd backend (`src/greetd.rs`) that speaks the real greetd IPC
  protocol, and a scripted fake greetd server (`src/bin/fake-greetd.rs`)
  for local development and tests.
- The login window itself: wallpaper, clock, date, and a battery
  reading, all styled from `saola-theme`.
- User discovery (AccountsService, with a `/etc/passwd` fallback), user
  avatars, and the on-disk state file at `state.kdl`.
- The reveal state machine (`src/modules/reveal.rs`), the login screen's
  main logic: user tiles, the password field, and the full greetd login
  flow (wrong password, expired password, info and error messages).
- Power controls (shutdown, reboot, suspend) with a two-step confirm and
  a polkit rule for the `greeter` user, plus a caps-lock indicator and
  the active keyboard layout name.
- Session selection (session pills, shown when more than one session is
  installed), the "Starting niri…" handoff screen, and a message shown
  when the last session ended too soon.
- `README.md`, this file, the AUR packaging template
  (`contrib/aur/PKGBUILD`), the `systemd-tmpfiles` config for
  `/var/lib/saola-greeter`, and an optional, untested plymouth drop-in.

### Known limitations

- No temperature reading on the login screen (the style guide's greeter
  screen calls for one; see the README's "Known differences" section).
- No screen-reader support yet.
- The plymouth systemd drop-in is untested; no plymouth install exists
  on the development machine.

The items below come from the Stage 9 security review
(`docs/REVIEW-v0.1.md`). Each one is a choice not to make a change, with
the reason on record.

- The state file and the wallpaper cache file are not power-loss safe.
  A sudden power loss can leave a rename done with no matching flush to
  disk first. A read after that still works; it just falls back to a
  fresh, empty state. (L-4)
- The `fake-greetd` test tool shows its test password in the process
  list, and its test socket takes the default file mode. This tool is
  for local development and tests only. It never ships inside
  saola-greeter. (L-5)
- Some library versions repeat more than once in the dependency tree
  (`cargo tree -e normal -d`). Each one was checked by hand in the
  security review; none of them sits on a path that reads
  user-controlled data before login. (D-1)
- `cargo audit` (with the RustSec advisory list) finds no known
  vulnerability in this project's dependencies. It flags four crates as
  a lower-grade warning: `paste`, `rustybuzz`, and `ttf-parser` as
  unmaintained, and `lru` for one unsound method. All four come in
  through the `iced` graphical toolkit, not through this project's own
  dependency list, and none sits on the path that reads a password or
  an avatar file. (D-2)
- The login screen's own exit code has no reader yet
  (`contrib/niri-greeter.kdl` ignores it today). The code stays correct
  and ready for a later use. (I-1)
- A few short-lived copies of a typed password exist outside this
  project's own code, inside library code this project depends on.
  None of them reaches a log file or the disk. (I-2)
- A debug feature that could print program messages to a remote client
  is off in this build. Every message type in this project already
  hides its own password field from that feature, in case a later
  build turns it on. (I-3)
- The wallpaper cache reader uses a few fixed-size reads. Each one was
  checked by hand to stay in the range of the data it reads. (I-4)
- A session file's command line can carry placeholder text, such as
  `%f`, that this project passes on to greetd as-is. This is a small
  correctness gap, not a security gap, and it only matters when the
  `show_sessions` config key is on. (I-7)
- The `fake-greetd` test tool gives exit code 0 for its own `--help`
  text. This tool is not part of the shipped login screen. (I-8)
