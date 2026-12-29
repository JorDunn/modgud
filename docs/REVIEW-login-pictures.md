# Security review of the login pictures

**Date:** 2026-12-28 · **Commit reviewed:** `d3234fc` · **Issue:**
[#60](https://github.com/MidgardDesktop/modgud/issues/60)

**Scope:** every picture that the login screen loads: the machine's wallpaper,
each user's login wallpaper and the profile pictures. That is
`src/wallpaper.rs`, `src/user_wallpaper.rs`, `src/image_sieve.rs`, `src/vp8l.rs`
and `src/modules/users.rs`, their callers in `src/main.rs`, `src/backdrop.rs` and
`src/modules/reveal.rs`, the files in `contrib/` that create or open the folders,
and the decoders at the versions in `Cargo.lock`.

**Method:** the code was read as a hostile local user would read it, and crafted
files were given to it. Nothing in the source was changed. Findings are written
down here, not fixed.

## Result

Nothing was found that lets anybody log in without a password, read a password, or
run code as the greeter. The checks on opening and decoding a user's file held
against everything that was tried.

There are 8 findings: one Medium, four Low, three Info. **M-1 had to be fixed
before the first release, and is.** On a machine with about 2 GB of memory or less, one
user's files could end the greeter each time it started, and then nobody could log in on
that screen. The others can wait.

| # | Severity | Label | Title | Confirmed by |
|---|---|---|---|---|
| M-1 | Medium | **fixed** ([#64](https://github.com/MidgardDesktop/modgud/issues/64)) | One user's pictures can use up the memory of a small machine and end the login screen each time | run in part, rest read |
| L-1 | Low | **fixed** ([#63](https://github.com/MidgardDesktop/modgud/issues/63)) | The machine's wallpaper is loaded without the limits that users' pictures have | run |
| L-2 | Low | **fixed** ([#65](https://github.com/MidgardDesktop/modgud/issues/65)) | A link at `~/.face` shows a picture that only the greeter may read | run |
| L-3 | Low | **fixed** ([#66](https://github.com/MidgardDesktop/modgud/issues/66)) | With the user list hidden, a typed name still shows whether the account exists | run |
| L-4 | Low | **fixed** ([#68](https://github.com/MidgardDesktop/modgud/issues/68)) | A profile picture on a file system that never answers keeps the greeter from ending | run in part, rest read |
| I-1 | Info | **fixed** ([#69](https://github.com/MidgardDesktop/modgud/issues/69)) | A missing `~/.face` that is also the `IconFile` is logged; the documents are wrong about this and about home folders | run |
| I-2 | Info | won't-fix | A slow file can hold up the other users' pictures for seconds | run |
| I-3 | Info | **fixed** in part ([#67](https://github.com/MidgardDesktop/modgud/issues/67)) | Known advisories for other crates in `Cargo.lock`, none for a picture decoder | advisory database |

## Severity

What matters on a login screen, worst first: a session without a password, a
password that leaks, users who cannot log in, and what one user learns about
another.

-   **Critical**: a session starts without a password, a password leaks, or a user
    runs code as the greeter.
-   **High**: one user can keep everybody out on an ordinary machine with the
    default settings.
-   **Medium**: the same, but only under a condition that some machines meet.
-   **Low**: a limited effect, a small leak, or a setup that is not the default.
-   **Info**: written down so that nobody has to work it out again.

## Who can write what

| Path | Created by | Who writes | Who reads |
|---|---|---|---|
| `/usr/share/midgard/wallpaper.png`, or the file that `wallpaper` names | the administrator | root by default; whoever owns the named file otherwise | the greeter |
| `/var/lib/midgard-greeter`, with the cache `wallpaper.rgba` | tmpfiles.d, `0750 greeter:greeter` | the greeter | the greeter |
| `/var/lib/midgard-wallpapers` | tmpfiles.d, or the unit, `0711 root:root` | root | nobody can list it; everybody can pass through |
| `/var/lib/midgard-wallpapers/<uid>` | `midgard-wallpaper-folder@<uid>.service`, `2750 <uid>:greeter` | that user | that user and the greeter |
| `~/.face` | the user | the user | the greeter, only if the home folder lets it through (`useradd` makes homes `0700` on Arch) |
| the `IconFile` | accounts-daemon, which copies the user's file | the user, through the daemon | everybody |

A file from `~/.face` or accounts-daemon needs no login wallpaper folder, so a
user has two separate ways to put a picture in front of the greeter. In
accounts-daemon 23.13.9, `SetIconFile` takes a file of up to 1 MiB, which is enough
for every crafted JPEG below that is under that size (read in its source, not run).

## Findings

### M-1: one user's pictures can use up the memory of a small machine

**Medium. Fixed** in [#64](https://github.com/MidgardDesktop/modgud/issues/64).
`src/picture_loads.rs` compares the sum of each file with the memory that is available,
keeps 512 MiB free, and lets the loads take turns when memory is short. A marker in the
state folder keeps users' pictures out of the start after one that ended during a load,
until somebody has logged in. `docs/ARCHITECTURE.md`, "Memory for the pictures", has the
rules and the reasons.

The failure was reproduced first, in a VM with 1.3 GB of memory, no swap and greetd
0.10.3: with the code before the fix, the kernel killed the greeter and systemd started
it again every 14 seconds, for the 45 seconds that it was watched. So points 1 and 2 under
"What happens then" were seen, for slow rounds. With the fix and the same files the login screen came up at each of
several starts, also after a greeter that was killed during a load.

*What remains:* the marker does not cover the machine's own wallpaper, and another program
that takes a great deal of memory during a load can still end the greeter, but not twice
without a login in between. The marker is also gone once the last picture is decoded, so a
greeter that is killed just after that loads the pictures again, and only the memory
reserve guards that moment. Real graphics hardware was not tried. The rest of this section
describes the code at the reviewed commit, and is kept as history.

**Where:** `src/user_wallpaper.rs:75` (`MAX_MEMORY`, 560 MiB),
`src/modules/users.rs:82` (`PICTURE`, 128 MiB), `src/main.rs:319-343` (the machine's
wallpaper and the pictures start together at boot; the last user's wallpaper follows
when the list arrives).

Each load stays under its own limit, but nothing looks at how much memory the machine
has, and the loads run side by side. A 400 KB file is enough for the highest value.

Measured, as the highest resident memory less what the process had before. "The
users' files" are the most expensive wallpaper and five of the most expensive profile
pictures:

| Loaded | Alone, or no machine's wallpaper | Next to the users' files, all started together | Highest seen with other starting times | Upper bound |
|---|---|---|---|---|
| The wallpaper (progressive CMYK JPEG, 7248 x 7248, 401 KB) | 553 MiB | | | 560 MiB, checked |
| A profile picture (progressive JPEG, 3648 x 3648) | 120 MiB | | | 128 MiB, checked |
| The users' files | 634 MiB (5 of 5 runs) | | | 688 MiB |
| Machine's wallpaper, 7680 x 4320 JPEG, not cached | 383 MiB | 757 to 864 MiB (17 runs) | 1016 MiB (6 runs) | 1071 MiB |
| Machine's wallpaper, 7680 x 7680 JPEG, not cached | 662 MiB | 966 to 1140 MiB (10 runs) | **1296 MiB** (12 runs) | 1350 MiB |
| Machine's wallpaper, 7680 x 7680 PNG, not cached | 752 MiB | 876 to 1001 MiB (4 runs) | not tried | 1440 MiB |
| Machine's wallpaper, cached | 32 MiB | 635 MiB (1 run) | not tried | 720 MiB; 744 MiB for a 7680 x 7680 image |

**The bounds for the machine's wallpaper hold only for the files that were measured**
(corrected on 2026-12-28). Each is what that one file took alone, plus the 688 MiB. A
larger file with the same sides takes more: a 7680 x 7680 JPEG of 125 MB peaked at
1414 MiB next to the users' files, above the 1350 given. The 720 MiB for a cached image
are for 7680 x 4320. A cached 7680 x 7680 image is 3840 x 3840 pixels, which take 56 MiB.

**The peak depends on how the loads overlap.** The machine's wallpaper needs the most
near its end, when it is scaled, and a user's wallpaper while it is decoded. When the
users' files started 0.5 to 5 seconds later, the two came closer together, and the
result was between 635 and 1296 MiB. For the measured files, the upper bound is the
machine's wallpaper alone plus the 688 MiB that the two limits for users' files allow; at most 8 MiB of finished
pictures can come on top. It was not reached.

*Since the fix for L-1*, the machine's wallpaper takes at most 640 MiB, so the bound for
every machine is 1328 MiB: that and the 688 MiB. A 7680 x 7680 color image of the
machine's own is refused, so its rows no longer happen. The paragraph below was true at the reviewed
commit.

**There is no bound for every machine**, because the machine's wallpaper has no limit
(L-1): one file of 990 KB takes 1454 MiB alone. The 688 MiB in `docs/ARCHITECTURE.md`
for a wallpaper and a picture is correct for those two, but it leaves that image out.
Modgud ships none, so with the default settings the 688 MiB hold.

The greeter itself, niri and the graphics driver come on top. An earlier test in a VM
with a software renderer had the whole greeter at 996 MB with one wallpaper that takes
519 MiB to load ([#48](https://github.com/MidgardDesktop/modgud/pull/48)), so about
430 MiB for everything else.

**What happens then.** With a limit of 600 MiB on the test process, the kernel's
out-of-memory killer ended it. Points 1 to 3 were read, not run; point 4 was run:

1.  In greetd 0.10.3, a greeter that ends without a login makes greetd itself end
    with an error (`context.rs`, "greeter exited without creating a session").
2.  Arch's `greetd.service` has `Restart=always`, `RestartSec=1` and a limit of 5
    starts in 30 seconds. If each round takes under about 6 seconds, the second of
    waiting included, systemd then stops trying. If the rounds are slower, the greeter
    starts and ends without end. Nobody can log in there in either case.
3.  The files are still there at the next start of the machine, the last user is in
    `state.toml`, and every listed user's profile picture is loaded each time. So a
    restart does not help.
4.  The cache of the machine's wallpaper does not help either if the greeter ends too
    early. `wallpaper::load` writes it as its last step (`src/wallpaper.rs:168`). Run
    three times in a row with one state folder and the 600 MiB limit: the process was
    killed each time, and no cache was left. If the image is finished before the
    greeter is killed, the next start has the cache and needs less.

Somebody then has to log in on another console or over SSH and delete the file. The
kernel may also choose another process than the greeter.

**Why not High:** by the scale above, High needs an ordinary machine with the default
settings. With those there is no machine's wallpaper, and the greeter needs up to about
1.1 GiB: 688 MiB and the 430 MiB from above. With a 7680 x 7680 image of the machine's
own, it is about 1.7 GiB at the first start. These two are sums, not measurements of
the whole greeter. A machine with 2 GB of memory can fall short; one with 4 GB or more
that shows only the login screen normally does not. So it stays Medium.

**Whose files count.** The wallpaper that loads at rest is the last user's. If there is
no last user, or that user is not listed, it is the one of the first user in the list
(`preselected_index`, `src/modules/reveal.rs:1669`). Another user's loads when somebody
selects them. The profile pictures of all listed users load at every start.

**What fixing means.** One or more of:

-   Look at `MemAvailable` before a load, and refuse a file whose sum does not leave
    a reserve. `Sifted::memory` already has the sum.
-   Do not run the loads side by side when memory is short.
-   Remember in the state folder that a load has begun, and skip users' pictures at
    the next start if it never ended. This also covers crashes that nobody thought of.
-   Decode in a separate process with a memory limit, so that only that process dies.
    [#45](https://github.com/MidgardDesktop/modgud/issues/45) ruled a second process
    out, so this one needs a new decision.

### L-1: the machine's wallpaper is loaded without limits

**Low. Fixed** in [#63](https://github.com/MidgardDesktop/modgud/issues/63). The file
is now opened as a profile picture is and decoded with `decode_checked`, with limits of
its own: 128 MiB for the file, 16384 pixels for a side, and 640 MiB for the whole load.
The 13000 x 13000 JPEG below is refused after 3 MiB, and a pipe at once. The `image`
crate is built with three formats. `docs/ARCHITECTURE.md`, "The machine's wallpaper", has
the rules. There is still no time limit, because the load holds nothing up. The rest of
this section describes the code at the reviewed commit.

**Where:** `src/wallpaper.rs:112` (`metadata`), `:137` (`read`), `:148`
(`load_from_memory`), `:265` (`resize`); `Cargo.toml:109` (`image` with its default
formats).

This file goes straight to the decoder. There is no limit for its size, no check that
it is a regular file, no check by `image_sieve.rs`, and no time limit. All default
formats of the `image` crate can reach a decoder here, among them GIF, TIFF, EXR, HDR,
PNM, ICO and QOI, and not only the three that users' files may have. (Not TGA: the
format is guessed from the first bytes, and TGA has no signature.) The crate's
own limit of 512 MiB does not count what the JPEG decoder collects.

Run against the real `wallpaper::load`:

-   A progressive JPEG of 13000 x 13000 and 990 KB was accepted and took 1454 MiB.
-   With a pipe at the path, the load was still waiting after 5 seconds. Such a
    thread never ends by itself. The login is not affected, but the machine's
    wallpaper never shows.

**Why Low:** by default the path belongs to root. An ordinary user reaches it only if
the config names a file that the user can write, or that is in a folder they can
write. The README tells people to name the same file as in the lock screen's config,
so that is a likely mistake.

**What fixing means:** open it as `read_picture` in `src/modules/users.rs` does and
decode it with `decode_checked`, with limits that suit it, and say in the README that
only root should be able to write the file. This also lets the `image` crate be built
with three formats, if nothing else in the tree asks for more.

### L-2: a link at `~/.face` shows a picture that only the greeter may read

**Low. Fixed** in [#65](https://github.com/MidgardDesktop/modgud/issues/65). A profile
picture is now used only when the opened file belongs to the user it is shown for, or to
root. `docs/ARCHITECTURE.md`, "Profile pictures", has the rule. The rest of this section
describes the code at the reviewed commit.

**Where:** `src/modules/users.rs:571-583` (`read_picture` follows links and does not
check the owner).

The greeter reads with its own rights. It may read every user's folder under
`/var/lib/midgard-wallpapers`; other users may not. The path is known, because it is
only the user id.

Run with three separate user ids in a user namespace: user 1000 got "Permission
denied" for `/var/lib/midgard-wallpapers/1001/wallpaper`. With a link to it at
1000's `~/.face`, the greeter loaded that picture for 1000's tile.

A shared wallpaper is meant to be seen on the login screen, so in the usual case
little is lost. It matters where the owner is not shown there: `hide-users` keeps a
user's tile and wallpaper off the screen, and this puts the picture back, 176 pixels
wide, under another name.

The same link also tells whether a file exists that the user cannot see, but only to
somebody who can read the log: a missing target says nothing, others give a line. The
content of a file that is not a picture never got into the log.

**What fixing means:** refuse a profile picture that belongs neither to the user nor
to root. The owner is already in the `fstat` result. Links to the user's own photos
still work. A link to another user's photo stops working.

### L-3: with the user list hidden, a typed name still shows whether the account exists

**Low. Fixed** in [#66](https://github.com/MidgardDesktop/modgud/issues/66). With the
list hidden, a typed name now shows as typed, the accounts are not looked up, and no
profile picture is read. `docs/ARCHITECTURE.md`, "A hidden user list", has the rule and
what greetd and PAM still tell. The rest of this section describes the code at the
reviewed commit.

**Where:** `src/modules/reveal.rs:1683` (`chosen_user`) and `:2028` (`account`);
`src/main.rs:340` (`discover` runs whatever `show-user-list` says).

`docs/ARCHITECTURE.md` says that "a hidden list must not give accounts away", and
`Reveal::selected` (`:788`) keeps the wallpaper back for that reason. The header of
the login conversation does not. It looks the typed name up in the full list, and
shows the account's full name and picture if there is one.

Run in a copy of the module's tests, with `show_user_list: false`: for the name of an
account, the header had the full name and the photo. For a name that nobody has, it had
neither. Anybody at the keyboard can try names this way, without a password. That
`view` draws this header while the login runs was read, not run.

The pictures are also read and decoded when they are not meant to show, which gives
crafted files a way in for nothing.

**What fixing means:** with `show-user-list = false`, show the typed name only, and do
not load any profile picture. The list itself is then not needed either.

### L-4: a picture on a file system that never answers keeps the greeter from ending

**Low. Fixed** in [#68](https://github.com/MidgardDesktop/modgud/issues/68). Modgud
now tells niri to quit itself when a picture is still being read at its end.
`docs/ARCHITECTURE.md`, "A file system that never answers", has the rule, the times and
what is not covered. The rest of this section describes the code at the reviewed
commit.

**Where:** `src/modules/users.rs:571-583` (links and other file systems are followed),
`src/modules/users.rs:229-232` and `src/wallpaper.rs` (`on_a_thread`), whose comments
say that a plain thread "does not hold up the exit" and "simply ends with the
process".

That is not true for a read that a FUSE file system has taken and does not answer.
The kernel lets nothing interrupt it, not even SIGKILL.

Run in a user namespace, with a small FUSE program that never answers a read of
`.face`, and the picture thread running as another user id:

-   The main thread returned, but the process stayed. The picture thread was in
    `request_wait_answer`.
-   SIGKILL changed nothing.
-   A shell that waited for the program, as the one in `contrib/niri-greeter.kdl`
    does, did not go on.
-   The process went away when the FUSE program ended.
-   Without the mount option `allow_other`, the kernel refused the other user at
    once, and nothing waited.

By reading: the shell then never tells niri to quit, so greetd waits 5 seconds before
it ends the greeter. **Every login on that screen takes at least 5 seconds longer**, but
it still starts.

**Why Low:** `allow_other` is off for ordinary users unless root turns on
`user_allow_other` in `/etc/fuse.conf`. The user's program must also be running while
the login screen shows. A file system that root mounted and that hangs, for example a
network home, can do the same without any bad intent; that was not tried. The login
wallpapers are not affected: `openat2` refuses other mounts there.

**What fixing means:** a mount check for `~/.face` is not enough, because homes may be
mounts of their own. `fstatfs` on the `O_PATH` handle can refuse FUSE, but a home on
FUSE then loses its picture, and `fstatfs` can wait as well. The other way is not to
wait for the process: let `modgud` tell niri to quit itself after a successful login.
In both cases, correct the two comments.

### I-1: a missing `~/.face` is logged, and two statements in the documents are wrong

**Info. Fixed** in [#69](https://github.com/MidgardDesktop/modgud/issues/69). An
`IconFile` that is the user's own `~/.face` now counts as not named, and the README says
when Modgud can read a picture in a home folder. The rest of this section describes the
code and the documents at the reviewed commit.

**Where:** `src/modules/users.rs:498-526`, `docs/ARCHITECTURE.md`, "Profile pictures",
`README.md`, "Each user's own wallpaper".

-   accounts-daemon gives `~/.face` as the `IconFile` of an account that has set none
    (read in its source). `load_picture` treats it as configured, so a missing or closed
    file gives one line for each such user at every start. The document says that this
    case "says nothing". Run with a missing `IconFile`: one line. Fix: treat an
    `IconFile` that equals `~/.face` as the unnamed one.
-   The README says "Modgud cannot read a home folder". It can, if the folder lets
    others through, and `~/.face` works only then. Nothing tells users about this, or
    that opening a home for the sake of a picture lets every other user through too.

### I-2: a slow file can hold up the other users' pictures

**Info. Won't-fix is reasonable.**

**Where:** `src/image_sieve.rs:35` (`MAX_SCANS`), `:327` (`code_table`; the number of
tables has no limit), `src/user_wallpaper.rs:83` (`TIME_LIMIT`).

Processor time of the slowest files that were found and are accepted:

| File | As a wallpaper | As a profile picture |
|---|---|---|
| Progressive JPEG with 32 scans, 7680 x 7680 | 4.9 s | refused |
| JPEG with 16 MiB of code tables | 2.3 s | 2.2 s |
| 32 empty scans and the rest code tables | 3.8 s | 2.8 s |

The first took 9.4 seconds of real time while the machine was busy with other work, so
a machine that is half as fast passes the 10-second limit. The results are the known
ones: until the file ends, others see the machine's wallpaper, and later profile
pictures wait. Every selection of the user decodes the file again until it has once
been overdue. The login did not depend on it anywhere in the code. A limit on the
number of code tables would be cheap, if somebody works there anyway.

### I-3: advisories

**Info. Fixed in part** in [#67](https://github.com/MidgardDesktop/modgud/issues/67).
`zbus` is now 5.19.1, `rustix` 1.1.6, `tokio` 1.53.3 and `serde_json` 1.0.157. That
clears every entry that a compatible release fixes. A second look on 2026-12-28, at the
450 registry crates then in `Cargo.lock`, gave nine entries:

| Crate | Entry | Brought in by | Does Modgud reach it? | What would remove it |
|---|---|---|---|---|
| `lru` 0.16.4 | -0253, unsound | `cryoglyph`, for `iced_wgpu` | No. The fault is in `pop()`. `cryoglyph` calls only `pop_lru()`, and its key has no destructor that could panic. | an `iced` whose `cryoglyph` takes `lru` 0.18.2 or later |
| `chrono` 0.4.45 | -0543, unmaintained | Modgud itself | Yes, for the clock and `state.toml` | a move to `jiff` or `time` |
| `ttf-parser` 0.25.1 | -0192, unmaintained | `iced`, through its font and window crates | Yes, as far as inferred: it reads the installed fonts | an `iced` that no longer uses it |
| `rustybuzz` 0.20.1 | -0206, unmaintained | `iced`, through `resvg` | Built, but it shapes text in SVG files, and no icon that Modgud draws has any | an `iced` with a newer `resvg` |
| `zvariant`, `zvariant_derive` 5.15.0, `zbus_names` 4.3.4 | -0370, -0372, -0371, unmaintained | `zbus` 5 | Yes, for D-Bus | `zbus` 6. `mundy` 0.2.3, which `iced` uses, still asks for `zbus` 5 |
| `paste` 1.0.15 | RUSTSEC-2024-0436, unmaintained | `metal`, for macOS | No. It is not in the Linux build. | an `iced` with a newer `wgpu` |
| `pin-utils` 0.1.0 | -0441, unmaintained | `wasmtimer`, for WebAssembly | No. It is not in the Linux build. | an `iced` with a newer `wasmtimer` |

A number that starts with `-` is in the RUSTSEC-2026 series. **There is still no entry
for `image`, `png`, `zune-jpeg`, `image-webp` or their decompressors.**

## Checked and found sound

"Run" means tried for this review. "Read" means read in the code only.

**Paths and links**

-   *Run.* A symlink at a login wallpaper is refused, here one to another user's file.
    *Read:* `openat2` gets `BENEATH`, `NO_SYMLINKS` and `NO_XDEV`, so this also holds
    in the middle of the path and for mounts. The owner is checked, so a user cannot
    use a hard link to somebody else's file.
-   *Read.* Everything is checked through one `O_PATH` handle, and the same file is
    opened again through `/proc/self/fd`. A swap in between changes nothing.
-   *Read.* Modgud does not call libmidgard's `Avatar::resolve`, so
    [libmidgard#322](https://github.com/MidgardDesktop/libmidgard/issues/322) does not
    affect it. Its own code checks the type before it opens the file.

**Files that are not regular files**

-   *Run.* As a profile picture: a folder, `/dev/zero` and `/proc/self/fd/0` are "not a
    regular file". `/proc/self/mem` and `/proc/self/environ` count as regular, and gave
    a read error and "not a JPEG, PNG or WebP image". None of them blocked.
-   *Read.* The second open has `O_NONBLOCK`, so a file lease cannot make it wait. The
    gate's own tests cover a pipe in both places.

**Files that change while they are read**

-   *Run.* A program wrote, cut and grew one file without a pause, up to 40 MiB, while
    it was loaded 200 times as a wallpaper and 200 times as a picture. Each load gave
    the good picture or one refusal. The highest memory was 18 MiB.
-   *Read.* The file is not mapped into memory, so cutting it cannot raise SIGBUS. The
    decoder works on a copy.

**Limits and decoders**

-   *Run.* No accepted user file went over its limit: 553 MiB of 560 for wallpapers, 120
    of 128 for profile pictures. The repo's own measurement gave 551 MiB again.
-   *Run.* 2,000,000 damaged files, with numbers that earlier runs did not use, went
    through `damage_files`: the sieve and the decoder never disagreed, the sieve never
    panicked, no file took more than its sum, and the slowest took 60 ms.
-   *Read.* Only JPEG, PNG and WebP from a user reach a decoder, and only through
    `decode_checked`. Profiles, EXIF, text and animations are left out before that.
-   *Read.* A decoder that panics costs one picture. The panic text stays out of the log.
-   *Read.* `png` and `image-webp` forbid unsafe code. `zune-jpeg` uses it for its vector
    code, so it is the one decoder where a bug could be worse than a panic.

**The folders in `contrib/`**

-   *Run*, with `systemd-tmpfiles` and the two lines of the unit in a user namespace:
    the folders get `0711` and `2750`. The user cannot rename their folder, put a link
    next to it, or list the parent. Another user cannot list the folder or read a file.
-   *Run.* **The setgid folder does not give a user the greeter's group.** Files there
    get the group `greeter`, but the kernel (Linux 7.3.9) removed the setgid bit from
    every executable file: with `open`, `mknod`, `chmod`, an access control list, a
    subfolder, and a copied program, which ran with the user's own group.
-   *Read.* The unit starts for user ids from 1000 to 60000 only, touches nothing in the
    folder, and only root owns what is above it. So root follows no path that a user
    controls. The drop-in has `Wants=` and no order, so it cannot stop a login.
-   *Read.* The polkit rule, the greetd example and the niri config give no access to
    these files. The PKGBUILD installs them with the paths and modes described here.
-   *Read.* The cache of the machine's wallpaper is in a folder that only the greeter
    can write. No user's picture is written to it.

**What one user can do to another, and the log**

-   *Read.* A picture belongs to a user name, and a wallpaper to a user id, so neither
    lands on another user's tile. At most one wallpaper loads at a time.
-   *Read.* The log goes to the system journal, which ordinary users cannot read; on
    Arch, members of `wheel`, `adm` and `systemd-journal` can.
-   *Run.* The lines have the path, the user name or id, and a reason. A line break in a
    path became a space, so no line can be forged. Paths and reasons end at 200
    characters. Marks that change the reading direction of text are not removed, so a
    path could look odd in a terminal. Only accounts-daemon could pass one on.
-   *Read.* The number of lines is limited: two for each user's profile pictures at each
    start, and one for each user's wallpaper.

**Accepted, and still true**

-   A user can fill the disk through their own folder. The same user can usually do so
    in `/var/tmp`.
-   A new account with an old user id gets the old folder, and the image in it passes the
    owner check.
-   A user chooses what others see on the login screen. The last user's wallpaper covers
    it at rest, and may show text that looks like a message from the machine. The
    documents say that the image is public, but not this.
-   A user who is logged in elsewhere can notice when the greeter reads their file, for
    example with inotify, and so learn that somebody selected them (reasoned, not run).

## Not checked

-   **The real login screen.** Nothing here ran against greetd, niri or a real display,
    and no VM was used. What greetd and systemd do in M-1 and L-4 was read in the source
    of greetd 0.10.3 and in Arch's unit file. (For M-1 it was run later, in a VM, with the
    fix.)
-   **Memory on the graphics side**, and the whole greeter's memory in the worst case of
    M-1. The figures are for the loading code alone, and the totals for the whole greeter
    are sums.
-   **AccountsService.** It is not installed on the test machine. Its source at 23.13.9
    was read for `IconFile` only.
-   **Slow hardware, network homes, automounts and encrypted homes.**
-   **The unsafe code in `zune-jpeg`**, and the graphics driver that gets the pixels.
-   **The decoders that only the machine's wallpaper can reach**, such as TIFF and EXR.
-   **Kernels older than the one here**, for the setgid result. It depends on the kernel.
-   **The lock screen**, which has its own code for the same pictures.

## How it was run

The modules were copied unchanged, except that some private functions were made public,
into a program outside the repository, built in release mode on x86-64 with the same
`Cargo.lock`. Crafted files were decoded under a memory limit of 2 GiB without swap.
Their builders are the ones in `src/hostile_images.rs`, with new ones for code tables,
empty scans and refinement scans. The runs with several users used a user namespace, so
no root rights on the host. The machine was busy with other work, so processor time is
given where time matters. It also changes how the loads in M-1 overlap, so those peaks
are a range and not one number. No crafted file is in the repository.
