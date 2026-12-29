# Modgud

Modgud is the greetd greeter for Midgard, a desktop environment
written in Rust for the niri compositor. Modgud draws the login
screen. Its command and package name is `modgud`; `midgard-greeter` is
an alias for the command.

The login screen looks like the Midgard lock screen. The login screen shows
a clock and a date, on the theme's plain background or on your own wallpaper.
Each user can also share a wallpaper of their own with it.
Unlike the lock screen, it shows no temperature, as the style guide asks.
Below the clock and date, the login screen
shows tiles for each user, and, when turned on, pills for each session.
Every color and size comes from libmidgard, at
https://github.com/MidgardDesktop/libmidgard. Modgud sets no color or
size of its own. The one exception is the background in the niri config it
ships, because niri cannot read the theme.

A password check does not happen in Modgud itself. Modgud
sends greetd each password you give it, over greetd's own IPC protocol.
greetd makes its own password check through PAM. On a correct
password, Modgud tells greetd to run the chosen session
(niri-session by default). Modgud then shows the text "Starting
niri…" and exits with code 0.

Exit code 0 has only one use: it tells you that a session started. Every
other exit code tells you that a session did not start, for any reason —
including a failure in the compositor that runs Modgud. Modgud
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

Do not run Modgud directly against your real login session.
Modgud fills the whole screen. Modgud replaces whatever
compositor started it. A mistake here can lock you out of your desktop.

Test Modgud inside a throwaway, nested niri window instead. This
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

   Add `--cancel-error` to make the server answer the cancel of a failed
   login with an error, as the real greetd can.

   The socket path must sit directly under `/tmp`. A Unix socket path has
   a length limit. A longer path can pass that limit.

3. Run a nested niri window in a second terminal. This window runs
   against Modgud's own dev config.

   ```bash
   PATH="$PWD/target/debug:$PATH" GREETD_SOCK=/tmp/fake-greetd.sock \
     niri -c ./contrib/niri-greeter.kdl
   # Done.
   ```

   Put the same path as step 2 in `$GREETD_SOCK` here.

   Add no `--session` flag. This flag replaces your real login session.

   niri gives Modgud no terminal to write to. Read what it writes in the
   journal, with `journalctl -t modgud`.

4. Select the nested window. Step through the flow. Order: rest,
   then user tiles, then the password field, then "Starting niri…". The
   nested niri window then quits on its own.

   ```bash
   pkill -f fake-greetd
   # Done.
   ```

   Stop the fake server this way when you finish.

### Trying it with other settings

Modgud finds its settings and its theme through `$XDG_CONFIG_DIRS`. To test
with other ones, make a folder with a `midgard` folder inside it, and put
your `config.toml` there. Add a `theme.toml` beside it if you want one.

```bash
mkdir -p /tmp/modgud-test/midgard
cat > /tmp/modgud-test/midgard/config.toml <<'EOF'
[greeter]
show-user-list = false
state-dir = "/tmp/modgud-test"
EOF
# Done.
```

Then name the outer folder in step 3 above.

```bash
PATH="$PWD/target/debug:$PATH" GREETD_SOCK=/tmp/fake-greetd.sock \
  XDG_CONFIG_DIRS=/tmp/modgud-test niri -c ./contrib/niri-greeter.kdl
# Done.
```

## Installing on Arch

This repository never runs `sudo`. This repository never writes to
`/etc`, `/usr`, or `/var/lib` on its own. Every root-owned file
Modgud needs is under `contrib/` in this repository, ready for
you to install by hand. Run each command below yourself, in this order.

Build the release copy of the binary first.

```bash
cargo build --release
# Done.
```

Put the binary where greetd's config, below, expects to find it.

```bash
sudo install -Dm755 target/release/modgud /usr/local/bin/modgud
sudo ln -sfn modgud /usr/local/bin/midgard-greeter
# Done.
```

This next command creates `/var/lib/midgard-greeter` and
`/var/lib/midgard-wallpapers` with the right owner and mode.

```bash
sudo install -Dm644 contrib/tmpfiles.d/midgard-greeter.conf /usr/lib/tmpfiles.d/midgard-greeter.conf
sudo systemd-tmpfiles --create
# Done.
```

These two files create a folder for each user's login wallpaper when that
user logs in. See "Each user's own wallpaper" below. If they fail, or if you
leave them out, every login still works.

```bash
sudo install -Dm644 contrib/systemd/midgard-wallpaper-folder@.service /etc/systemd/system/midgard-wallpaper-folder@.service
sudo install -Dm644 contrib/systemd/user@.service.d/midgard-wallpaper.conf /etc/systemd/system/user@.service.d/midgard-wallpaper.conf
sudo systemctl daemon-reload
# Done.
```

This rule lets `greeter` shut down, reboot, and suspend the machine. No
interactive prompt is needed. This rule gives this control to the
`greeter` user itself, not only to the `modgud` program. Every
other program that runs as `greeter` gets the same control. On a
default install, no other program runs as `greeter`.

```bash
sudo install -Dm644 contrib/polkit/50-midgard-greeter.rules /etc/polkit-1/rules.d/50-midgard-greeter.rules
# Done.
```

This next file is the niri config file. greetd runs Modgud under
this file.

```bash
sudo install -Dm644 contrib/niri-greeter.kdl /etc/greetd/niri-greeter.kdl
# Done.
```

This step is optional. Modgud ships no wallpaper, and the theme's plain
background is the intended default. To show an image instead, put your own
file at this path. See "The wallpaper note" below.

```bash
sudo install -Dm644 <your-wallpaper-file> /usr/share/midgard/wallpaper.png
# Done.
```

The first line below saves a copy of the running greetd config. The
second line points greetd at Modgud.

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

### Reading the log

The niri config in `contrib/` sends what Modgud writes to the system journal,
under the name `modgud`. It says, for example, why a wallpaper was not used or
why greetd could not be reached. Read the lines of this boot this way.

```bash
sudo journalctl -b -t modgud
# Done.
```

The log holds no password and no answer to a prompt. After each login it ends
with "error communicating with niri". This is expected: niri quits before it
answers the request to quit.

If you edited `/etc/greetd/niri-greeter.kdl` yourself, a package upgrade keeps
your file and writes the new one beside it as `niri-greeter.kdl.pacnew`. Copy
the `spawn-at-startup "sh"` line from the new file into yours.

### Going back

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
Modgud development machine has no plymouth. Arch's own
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
this even if you do not set Modgud as your greeter.

## Setting it up

Modgud reads its settings from the `[greeter]` table of
`/etc/xdg/midgard/config.toml`, once at startup. All Midgard apps share
this file, and each app has its own table in it. Modgud does not watch the
file for later changes, and never reads settings from a user's home folder.
Every setting below is optional. Each setting is one key on one line. A
missing file, a file with no `[greeter]` table, and a table that sets every
value to its default all give one same result.

```toml
[greeter]
wallpaper = "/usr/share/midgard/wallpaper.png"
session-command = "niri-session"
show-sessions = false
hide-users = ["gdm", "sddm"]
# Every other key uses its own default.
```

If the environment variable `$XDG_CONFIG_DIRS` is set, Modgud looks for
`midgard/config.toml` in each folder it names, in place of `/etc/xdg`, and
reads the first one it finds. "Trying it with other settings" above uses
this.

The theme has a file of its own, `/etc/xdg/midgard/theme.toml`. It names
the theme and the mode for the whole machine. A user's own theme does not
change the login screen.

```toml
theme = "classic"
mode = "dark"
# The built-in themes are "index" and "classic". The mode is "light", "dark"
# or "auto", which takes the theme's own default.
```

Classic looks the same in both modes here, because its login screen is always
dark.

Without this file, the login screen shows Index in light mode. Put any other
theme at `/usr/share/midgard/themes/<theme>.toml`. If Modgud cannot use the
file or the theme, it shows Index and writes one warning to its log.

The config key `wallpaper` names the path to the background image. Its
default is `/usr/share/midgard/wallpaper.png`. Modgud ships no image there,
and the theme's plain background is the intended default. To add an image,
install it at that path, or set this key to its path. The `greeter` user must
be able to read the file. See "The wallpaper note" below for the formats and
sizes.

When the file is missing or Modgud cannot use it, Modgud falls back to the plain
background color, never to an error screen. Modgud also writes a warning to its
log, with the reason. A missing file at the default path gives no warning when your config does not
set `wallpaper`.

The config key `session-command` names the command Modgud hands to
greetd. Its default is `niri-session`. Modgud uses this command
when `show-sessions` is off, or when it finds no session file that it can
use.

Spaces separate the arguments. Put quotes around an argument that has a
space in it. TOML has quotes of its own, so the simplest way is to write the
value between single quotes:

```toml
session-command = 'niri --session --config "/etc/greetd/my niri.kdl"'
```

Outside quotes, a backslash makes the next character an ordinary one, so
`my\ file` is one argument.

Modgud expands nothing: `$HOME`, `~`, `*`, `|` and `>` reach the program as
they are written. For those, ask for a shell:
`session-command = 'sh -c "exec niri-session > /tmp/niri.log"'`.

The program's name and path have more rules, so that a command that cannot
start is found before you type your password. The program cannot start with
`-` or `~`. It cannot have a `$`, a backtick or an `=` anywhere, or a `*`, `?`
or `[` outside quotes. Write the path out, set variables with
`env NAME=value program`, or use `sh -c`. The arguments have no such rules.
If Modgud cannot use a command (a quote is not closed, say), it writes a warning with
the reason to its log and uses the default.

The config key `show-sessions` turns the row of session pills on or off.
Its default is `false`. When on, Modgud reads
`/usr/share/wayland-sessions/*.desktop` for the session list. It reads each
`Exec` line by the quoting and escaping rules of the
[Desktop Entry Specification](https://specifications.freedesktop.org/desktop-entry/1.5/exec-variables.html)
and removes field codes such as `%U`. It skips a file whose `Exec` line it
cannot use, for the reasons above among others, and writes a warning to its
log.

The config key `show-user-list` turns the row of user tiles on or off. Its
default is `true`. A "Not listed?" entry always follows the tiles. You can
always give a username by hand.

With `show-user-list = false`, the username field opens at once and is empty.
Modgud then shows a typed name as it is, with no full name and no picture, so
the screen does not tell whether the account exists. PAM still can: on Arch, an
account that is locked after three wrong passwords shows "The account is locked
due to 3 failed logins." and "(10 minutes left to unlock)". 10 minutes is only
the default of `pam_faillock`, which `unlock_time` in
`/etc/security/faillock.conf` changes. The option `silent` in that file turns
both messages off.

The config key `hide-users` names usernames to leave off the tile list.
Give a list of names. Its default names none. This config key adds to
Modgud's own filter, a real login shell and a user ID between
1000 and 60000. `hide-users` and `show-user-list` control the tile list
only, not who can log in. A hidden user can still type their own
username into the "Not listed?" field to log in. greetd and PAM, not
Modgud, control who can log in.

The config key `failure-delay` names, in seconds, how long
Modgud waits after a wrong password. Its default is `2`.
Modgud waits longer with each further failure in one startup,
up to five times the base value. The largest value is `60`, which
gives a wait of at most five minutes. Modgud reduces a larger value
to `60` and writes a warning to its log.
A value of `0` means no wait: you can type again as soon as greetd
is ready.

The config key `state-dir` names where Modgud keeps its own state
file and cached wallpaper. Its default is `/var/lib/midgard-greeter`.

The config key `user-wallpaper-dir` names the folder that holds each user's
own wallpaper. Its default is `/var/lib/midgard-wallpapers`. The programs that
write there know only the default, so change this key only for a test.

A bad file, or one bad setting inside a good file, never stops
Modgud from starting. Each message below is one line in Modgud's log.

With no config file at all, or no `[greeter]` table in it, Modgud uses its
own defaults, and shows no message.

With a file that Modgud cannot read, or that is not valid TOML, Modgud
shows one message. This message names the file and the reason. Modgud then
uses its defaults for every setting. The `greeter` user must be able to
read the file.

With one setting's value in the wrong type, Modgud shows one
message that names that setting. Only that setting falls back to its
default. The rest of the table still applies.

Earlier versions read their settings from `/etc/xdg/midgard/greeter.toml`,
and before that from a `greeter.kdl`. Modgud no longer reads either file,
and does not change them. While one is still there, Modgud shows one
message that names it. Move each setting into the `[greeter]` table of
`config.toml`, with the key names above, then delete the old file. Modgud
reads nothing from `/etc/saola/`, the folder of the versions named
saola-greeter. The variable `$MIDGARD_GREETER_CONFIG` has no effect any
more.

## Known limits

Modgud has no screen-reader support yet. Modgud supports a
full keyboard-only path, with a visible focus ring on every control.
Modgud does not yet speak to a screen reader. Adding
screen-reader support is future work, not a v0.1 goal.

The plymouth drop-in is untested. See "Installing on Arch" above.

## Profile pictures

A user's picture is the icon that accounts-daemon has for the account, or else
`~/.face`. Modgud must be able to read it. It may be a link to a photo, but only
to a photo that belongs to that user or to root. A link to another user's photo
does not work: the tile shows the initials.

Modgud runs as the `greeter` user, so it can read a picture in your home folder
only if other users can get through that folder, and through every folder below
it on the way to the picture, and can read the file. `useradd` on Arch makes a
home folder that only its owner can get into. If you open your home folder for
this, for example with `chmod o+x ~`, you let every other user of the machine
through as well: they can then open any file in it whose own permissions let them.

## The wallpaper note

The lock screen and Modgud should show the same picture. Matching
wallpapers make the two screens feel like one surface at each sign-in
and each lock.

Put your image file's path in `wallpaper`, in the `[greeter]` table of
`config.toml`. Put that same file's path in the matching setting, in the lock
screen's own config.

The image is a JPEG, PNG or WebP file. Other formats, such as GIF, BMP and TIFF,
do not work. The limits are:

- The file is at most 128 MiB.
- Each side is at most 16384 pixels.
- Loading it takes at most 640 MiB of memory. Any JPEG or PNG of 7680 x 4320
  pixels with 8 bits for each color fits, and so does a square one of 5000 x 5000.
  A color image of 7680 x 7680 does not.

The path may be a link to the image, but not a pipe, a device or a folder.

On a machine with little memory Modgud leaves out a picture that would not fit,
also one within these limits. A smaller image needs less.

Only root should be able to write this file and the folder it is in. If you name
a file that an ordinary user can write, that user chooses what everybody sees on
the login screen.

### Each user's own wallpaper

The login screen can show the wallpaper of the selected user. When it starts,
that is the user who logged in last. When you select another user, the new
image fades in.

A home folder is usually closed to Modgud (see "Profile pictures"), so a
program in the user's session puts a copy at
`/var/lib/midgard-wallpapers/<user id>/wallpaper`. The user's folder there
appears at their first login after you install Modgud. You can also copy an
image by hand, as yourself and without `sudo`:

```bash
cd /var/lib/midgard-wallpapers/$(id -u)
cp <your-wallpaper-file> .new && chmod 640 .new && mv .new wallpaper
# Done.
```

Delete the file to stop.

The image is a JPEG, PNG or WebP file of at most 16 MiB, and at most 7680
pixels on each side. A few very large files are refused because decoding them
would take too much memory, for example a progressive CMYK photo of 7680 x 7680.
Modgud ignores orientation tags and color profiles. A photo from a phone can
show sideways, and an image with a special color profile can look different. If
so, turn or convert it in an image editor first and save it that way.
If there is no file, or Modgud cannot use it, you see the image that the config
names, or else the plain background.

Know this before you use it:

- Anyone who can see the login screen can see the image, without a password.
  Other users of the machine cannot open the file itself.
- With `show-user-list = false`, Modgud shows no user's image.
- A user can fill the disk through their own folder. Modgud sets no limit.
- If you delete an account, delete its folder too. Otherwise the next account
  with the same user ID gets the old image.

If the login screen is killed while it loads users' pictures, for example because
the machine runs out of memory, it comes back without them. They load again
after the next login. A shutdown while pictures load also hides users' pictures
until the next login, and a power cut can.

Modgud writes one line to its log when it does not use a file. See "Reading
the log" above.

`docs/ARCHITECTURE.md`, "Login wallpapers", has every rule for a program that
writes this file.

## Docs

The [Midgard style guide](https://github.com/MidgardDesktop/libmidgard/blob/libmidgard-v2.6.0/design/MIDGARD-STYLE-GUIDE.md)
is the source for every color, size, and layout rule Modgud follows. The
"Greeter" row of section 7, "Surface inventory", covers this screen. Its
companion, [TOUCH.md](https://github.com/MidgardDesktop/libmidgard/blob/libmidgard-v2.6.0/design/TOUCH.md),
covers touch. Both links point at the libmidgard release Modgud builds
against.

The file `docs/ARCHITECTURE.md` describes how Modgud is built, and the
rules a change must keep.

## Credits

libmidgard, at https://github.com/MidgardDesktop/libmidgard, is the design
system Modgud takes every color, size, and font choice from.

saola-lockscreen, at https://github.com/MidgardDesktop/gleipnir, is the
closest sibling project. Modgud's state machine, wallpaper code,
and clock all started as ports of that project's own code.

saola-panel, at https://github.com/MidgardDesktop/hlidskjalf, is the Midgard
status bar. Modgud's battery code comes from here.

## Contributing

Your changes follow both licenses below, unless you say otherwise in
writing.

## License

Two files hold the license terms.

The file `LICENSE-APACHE` holds the Apache License, Version 2.0.

The file `LICENSE-MIT` holds the MIT license.

Pick the one you want to use.
