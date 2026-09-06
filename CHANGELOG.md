# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
