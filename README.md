# saola-greeter

saola-greeter is the greetd greeter for Saola, a desktop environment
written in Rust for the niri compositor. saola-greeter draws the login
screen.

The login screen looks like the Saola lock screen. The login screen shows
a wallpaper, a clock, and a date. Below those three, the login screen
shows tiles for each user, and, when turned on, pills for each session.
Every color and size comes from saola-theme, at
https://github.com/JorDunn/saola-theme. saola-greeter sets no color or
size of its own.

A password check does not happen in saola-greeter itself. saola-greeter
sends greetd each password you give it, over greetd's own IPC protocol.
greetd makes its own password check through PAM. On a correct
password, saola-greeter tells greetd to run the chosen session
(niri-session by default). saola-greeter then shows the text "Starting
niri…" and exits with code 0.

Exit code 0 has only one use: it tells you that a session started. Every
other exit code tells you that a session did not start, for any reason —
including a failure in the compositor that runs saola-greeter. saola-greeter
checks that a session start took place before it gives exit code 0.

## Building and testing it

Run each command below. These commands need no root access, and write to
no file outside this repository.

```bash
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
# Done.
```

## Trying it before you install it

Do not run saola-greeter directly against your real login session.
saola-greeter fills the whole screen. saola-greeter replaces whatever
compositor started it. A mistake here can lock you out of your desktop.

Test saola-greeter inside a throwaway, nested niri window instead. This
window talks to a fake greetd server this repository ships for that
reason, `src/bin/fake-greetd.rs`.

1. Build the debug binaries.

   ```bash
   cargo build --bins
   # Done.
   ```

2. Run the fake greetd server in one terminal.

   ```bash
   GREETD_SOCK=/tmp/fake-greetd.sock ./target/debug/fake-greetd --scenario password-ok
   # Done.
   ```

   The flag `--scenario` picks a login story. `password-ok` is the
   default story.

   Other stories are `password-wrong`, `expired-password`,
   `fingerprint-info`, `greetd-error`, and `slow`.

   Add `--password` to give the value `password-ok` checks.

   The socket path must sit directly under `/tmp`. A Unix socket path has
   a length limit. A longer path can pass that limit.

3. Run a nested niri window in a second terminal. This window runs
   against saola-greeter's own dev config.

   ```bash
   PATH="$PWD/target/debug:$PATH" GREETD_SOCK=/tmp/fake-greetd.sock \
     niri -c ./contrib/niri-greeter.kdl
   # Done.
   ```

   Put the same path as step 2 in `$GREETD_SOCK` here.

   Add no `--session` flag. This flag replaces your real login session.

4. Select the nested window. Step through the flow. Order: rest,
   then user tiles, then the password field, then "Starting niri…". The
   nested niri window then quits on its own.

   ```bash
   pkill -f fake-greetd
   # Done.
   ```

   Stop the fake server this way when you finish.

## Installing on Arch

This repository never runs `sudo`. This repository never writes to
`/etc`, `/usr`, or `/var/lib` on its own. Every root-owned file
saola-greeter needs is under `contrib/` in this repository, ready for
you to install by hand. Run each command below yourself, in this order.

Build the release copy of the binary first.

```bash
cargo build --release
# Done.
```

Put the binary where greetd's config, below, expects to find it.

```bash
sudo install -Dm755 target/release/saola-greeter /usr/local/bin/saola-greeter
# Done.
```

This next command creates `/var/lib/saola-greeter` with the right owner
and mode.

```bash
sudo install -Dm644 contrib/tmpfiles.d/saola-greeter.conf /usr/lib/tmpfiles.d/saola-greeter.conf
sudo systemd-tmpfiles --create
# Done.
```

This rule lets `greeter` shut down, reboot, and suspend the machine. No
interactive prompt is needed. This rule gives this control to the
`greeter` user itself, not only to the saola-greeter program. Every
other program that runs as `greeter` gets the same control. On a
default install, no other program runs as `greeter`.

```bash
sudo install -Dm644 contrib/polkit/50-saola-greeter.rules /etc/polkit-1/rules.d/50-saola-greeter.rules
# Done.
```

This next file is the niri config file. greetd runs saola-greeter under
this file.

```bash
sudo install -Dm644 contrib/niri-greeter.kdl /etc/greetd/niri-greeter.kdl
# Done.
```

Put your own wallpaper file at this path. See "The wallpaper note" below.

```bash
sudo install -Dm644 <your-wallpaper-file> /usr/share/saola/wallpaper.png
# Done.
```

The first line below saves a copy of the running greetd config. The
second line points greetd at saola-greeter.

```bash
sudo cp /etc/greetd/config.toml /etc/greetd/config.toml.bak
sudo install -Dm644 contrib/greetd/config.toml.example /etc/greetd/config.toml
# Done.
```

Restart greetd this way to read the new config.

```bash
sudo systemctl restart greetd
# Done.
```

If a step here goes wrong, restore the saved config, then restart greetd
again, this way.

```bash
sudo cp /etc/greetd/config.toml.bak /etc/greetd/config.toml
sudo systemctl restart greetd
# Done.
```

The file `contrib/systemd/greetd.service.d/plymouth.conf` is an optional
drop-in. Install this drop-in only on a machine that boots with the
plymouth splash screen turned on. This drop-in is untested. The
saola-greeter development machine has no plymouth. Arch's own
`greetd.service` already orders itself after plymouth's own quit step.

```bash
sudo install -Dm644 contrib/systemd/greetd.service.d/plymouth.conf /etc/systemd/system/greetd.service.d/plymouth.conf
sudo systemctl daemon-reload
# Done.
```

Install this drop-in and reload systemd only if you run plymouth and
want to try it yourself.

The file `contrib/aur/PKGBUILD` is a template for an Arch package build
script. A release build fills in the version number and the source
checksum. This repository does not send this file to the AUR. This
package puts in place the polkit rule from the last section. It does
this even if you do not set saola-greeter as your greeter.

## Setting it up

saola-greeter reads `/etc/saola/greeter.toml` once at startup.
saola-greeter does not watch this file for later changes. Put a
different file path in the environment variable
`$SAOLA_GREETER_CONFIG` instead. Every setting below is optional. Each
setting is one key on one line. A missing file, an empty
file, and a file that sets every value to its default all give one same
result.

```toml
wallpaper = "/usr/share/saola/wallpaper.png"
session-command = "niri-session"
show-sessions = false
hide-users = ["gdm", "sddm"]
# Every other key uses its own default.
```

The config key `wallpaper` names the path to the background image. Its
default is `/usr/share/saola/wallpaper.png`. On a missing or unreadable
file, saola-greeter falls back to a plain background color, never to an
error screen.

The config key `session-command` names the command saola-greeter hands to
greetd. Its default is `niri-session`. saola-greeter uses this command
when `show-sessions` is off, or when a session names no command of its
own.

The config key `show-sessions` turns the row of session pills on or off.
Its default is `false`. When on, saola-greeter reads
`/usr/share/wayland-sessions/*.desktop` for the session list.

The config key `show-user-list` turns the row of user tiles on or off. Its
default is `true`. A "Not listed?" entry is always present. You can
always give a username by hand.

The config key `hide-users` names usernames to leave off the tile list.
Give a list of names. Its default names none. This config key adds to
saola-greeter's own filter, a real login shell and a user ID between
1000 and 60000. `hide-users` and `show-user-list` control the tile list
only, not who can log in. A hidden user can still type their own
username into the "Not listed?" field to log in. greetd and PAM, not
saola-greeter, control who can log in.

The config key `failure-delay` names, in seconds, how long
saola-greeter waits after a wrong password. Its default is `2`.
saola-greeter waits longer with each further failure in one startup,
up to five times the base value.

The config key `state-dir` names where saola-greeter keeps its own state
file and cached wallpaper. Its default is `/var/lib/saola-greeter`.

A bad file, or one bad setting inside a good file, never stops
saola-greeter from starting.

With no config file at all, saola-greeter uses its own defaults, and
shows no message.

With a file present but not valid TOML, saola-greeter shows one
message. This message names the file and the parse error. saola-greeter
then falls back to its defaults for every setting.

With one setting's value in the wrong type, saola-greeter shows one
message that names that setting. Only that setting falls back to its
default. The rest of the file still applies.

An earlier version of saola-greeter used `/etc/saola/greeter.kdl`. With
a `greeter.kdl` in place of the `greeter.toml`, saola-greeter shows one
message that names both files. saola-greeter does not read
`greeter.kdl`. Put each setting into `greeter.toml` with the key names
above.

## Known differences from the style guide

saola-greeter shows no temperature reading. The style guide's greeter
screen calls for a temperature line under the clock. The lock screen
shows this line; saola-greeter does not. Reading outdoor temperature
needs a live network call. The login screen is not the place to add
that dependency.

saola-greeter has no screen-reader support yet. saola-greeter supports a
full keyboard-only path, with a visible focus ring on every control.
saola-greeter does not yet speak to a screen reader. Adding
screen-reader support is future work, not a v0.1 goal.

The plymouth drop-in is untested. See "Installing on Arch" above.

## The wallpaper note

The lock screen and saola-greeter should show the same picture. Matching
wallpapers make the two screens feel like one surface at each sign-in
and each lock.

Put your image file's path in `wallpaper`, in saola-greeter's own
config. Put that same file's path in the matching setting, in the lock
screen's own config.

## Docs

The file `docs/SAOLA-STYLE-GUIDE.md` is the Saola design system's own
style guide. This file is the source for every color, size, and layout
rule saola-greeter follows. Section 7 of that file, named "Greeter",
names saola-greeter directly.

## Credits

saola-theme, at https://github.com/JorDunn/saola-theme, is the design
system saola-greeter takes every color, size, and font choice from.

saola-lockscreen, at https://github.com/JorDunn/saola-lockscreen, is the
closest sibling project. saola-greeter's state machine, wallpaper code,
and clock all started as ports of that project's own code.

saola-panel, at https://github.com/JorDunn/saola-panel, is the Saola
status bar. saola-greeter's battery code comes from here.

## Contributing

Your changes follow both licenses below, unless you say otherwise in
writing.

## License

Two files hold the license terms.

The file `LICENSE-APACHE` holds the Apache License, Version 2.0.

The file `LICENSE-MIT` holds the MIT license.

Pick the one you want to use.
