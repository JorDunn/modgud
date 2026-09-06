# Stage 8 handoff — contrib finalisation, README (ASD-STE100), packaging

Commit: `0a1be47` — `docs: README, packaging and contrib files`. Files changed: `.ste-glossary.yml` (new), `README.md` (new), `contrib/aur/PKGBUILD` (new), `contrib/systemd/greetd.service.d/plymouth.conf` (new), `contrib/tmpfiles.d/saola-greeter.conf` (new), `CHANGELOG.md` (Unreleased section filled in for stages 1–8). No `src/` changes.

## Verify evidence

- `niri validate -c contrib/niri-greeter.kdl` — exit 0 ("config is valid"). `contrib/niri-greeter.kdl` itself is unchanged from Stage 1/7.
- `cargo build --release` — exit 0, clean build (~1m43s cold).
- `cargo clippy --all-targets -- -D warnings` — exit 0, no warnings.
- `cargo fmt --check` — exit 0.
- `cargo test` — exit 0, 228 passed in the `saola_greeter` binary + 22 in `fake-greetd` = 250 total, same count as Stage 7's handoff (no regressions).
- `ste100 check --text-type description --glossary .ste-glossary.yml README.md` — **exit 0** (`compliant: true`, 0 errors, 19 warnings left — all `STE-POS-MISMATCH`/`STE-PRONOUN-AMBIG`, non-blocking by the tool's own severity rules). Invocation matches `~/.claude/CLAUDE.md`'s Style Guide Links entry exactly.

## Root command list for Jordan (from README's "Installing on Arch", in order)

```bash
cargo build --release
sudo install -Dm755 target/release/saola-greeter /usr/local/bin/saola-greeter
sudo install -Dm644 contrib/tmpfiles.d/saola-greeter.conf /usr/lib/tmpfiles.d/saola-greeter.conf
sudo systemd-tmpfiles --create
sudo install -Dm644 contrib/polkit/50-saola-greeter.rules /etc/polkit-1/rules.d/50-saola-greeter.rules
sudo install -Dm644 contrib/niri-greeter.kdl /etc/greetd/niri-greeter.kdl
sudo install -Dm644 <your-wallpaper-file> /usr/share/saola/wallpaper.png
sudo cp /etc/greetd/config.toml /etc/greetd/config.toml.bak
sudo install -Dm644 contrib/greetd/config.toml.example /etc/greetd/config.toml
sudo systemctl restart greetd
```

Rollback (if a step goes wrong): `sudo cp /etc/greetd/config.toml.bak /etc/greetd/config.toml && sudo systemctl restart greetd`.

Optional, untested (only if the target machine runs plymouth):
```bash
sudo install -Dm644 contrib/systemd/greetd.service.d/plymouth.conf /etc/systemd/system/greetd.service.d/plymouth.conf
sudo systemctl daemon-reload
```

No agent ever ran any of the above — verified `sudo`/`/etc`/`/usr`/`/var/lib` were never touched this stage (only `contrib/`, `README.md`, `CHANGELOG.md`, `.ste-glossary.yml` were written).

## contrib/ file inventory (what each does)

| File | Purpose | Status |
|---|---|---|
| `contrib/niri-greeter.kdl` | niri config greetd runs saola-greeter under; also the nested-dev config | Unchanged since Stage 1/7 |
| `contrib/greetd/config.toml.example` | Example `/etc/greetd/config.toml` pointing at the niri-greeter.kdl session | Unchanged since Stage 1 |
| `contrib/polkit/50-saola-greeter.rules` | Grants `greeter` user power-off/reboot/suspend (+ `-multiple-sessions` variants) with no interactive prompt | Unchanged since Stage 6 |
| `contrib/tmpfiles.d/saola-greeter.conf` | **New this stage.** `d /var/lib/saola-greeter 0750 greeter greeter -`; commented `m greeter render` line for a `0660` render node | New |
| `contrib/systemd/greetd.service.d/plymouth.conf` | **New this stage.** Optional drop-in: `After=plymouth-quit-wait.service` + `ExecStartPre=-/usr/bin/plymouth quit --retain-splash`. Untested — no plymouth on the dev machine | New |
| `contrib/aur/PKGBUILD` | **New this stage.** Arch package template, `@PKGVER@`/`SKIP` filled by CI (not wired yet). `depends=('gcc-libs' 'glibc' 'libxkbcommon' 'wayland' 'vulkan-icd-loader' 'greetd' 'niri' 'swayidle')` — no `pam` (greetd owns PAM, this crate never links it). `package()` installs the binary, the tmpfiles config, the polkit rule, and `/etc/greetd/niri-greeter.kdl` (marked `backup=`). `config.toml.example` and `plymouth.conf` ship as docs under `/usr/share/doc/saola-greeter/`, not installed live (installing them would silently repoint or restart a working display manager on upgrade) | New |

## Gotchas for the Stage 9 security reviewer

- **Where `exit(0)` lives**: unchanged by this stage — still exactly the `Starting` state after `Step::Success`, per `src/main.rs` and `src/modules/reveal.rs` (see PLAN.md's "Reveal state machine" and CLAUDE.md's "exit-code invariant"). This stage touched no `src/` file; nothing here should shift that reachability analysis. Re-verify anyway per your own read-only mandate, but the diff for this stage is `docs`-only.
- **Where the password is zeroized**: unchanged — `backend::Password` (`Zeroizing<String>`), zeroized after every write in `greetd.rs`. Not touched this stage.
- **The polkit rule's scope** (`contrib/polkit/50-saola-greeter.rules`, unchanged since Stage 6): grants `subject.user == "greeter"` the three `org.freedesktop.login1.{power-off,reboot,suspend}` actions plus their `-multiple-sessions` variants, unconditionally (`polkit.Result.YES`), no additional check. This rule is uninstalled and unverified against a real `greeter`-user session — nested-niri dev/test runs exercise `modules::power::execute` as Jordan, not `greeter` (flagged in the rule's own comment and in PLAN.md's Stage 10 smoke-test plan).
- **tmpfiles permissions**: `d /var/lib/saola-greeter 0750 greeter greeter -` — directory only readable/writable by `greeter` (owner) and unreadable to other non-root users; the commented `m greeter render` line is opt-in, not applied by default (this machine's render node is `0666` per PLAN.md's verified facts, so no group membership is needed here — flag if the review environment differs).
- **PKGBUILD build/check honesty**: `check()` runs `cargo test --frozen --release` — this exercises `FakeBackend`/`fake-greetd` only (CLAUDE.md's nested-niri rule), never a real greetd or PAM stack, so a green package build proves nothing about the real-greetd path. Same caveat as the lockscreen's own PKGBUILD.
- **No `dev-*` cargo feature exists anywhere in this crate or its new packaging** — the PKGBUILD's `build()` comment notes this explicitly (no compile-time guard needed, unlike the lockscreen's `dev-unlock`).
- **`ste100` compliance is prose-only tooling risk, not a runtime risk** — noted here only because it consumed most of this stage's effort: the checker has no markdown awareness (code fences, headings, and tables are checked as raw prose), so the README's actual sentence structure is unusually choppy in a few spots (e.g. "A password check does not happen in saola-greeter itself" instead of "saola-greeter does not check passwords") to satisfy the STE dictionary's restricted verb list (`start`, `check`, `set`, `point`, `click`, `test`, `type` are approved as *nouns only* in the base STE dictionary; a project glossary cannot override a word's approved part of speech once it already exists in the base dictionary — glossary entries only fill gaps for words absent from it entirely). This does not affect any runtime behavior; flagging only so a reviewer isn't surprised by the prose style if they read README.md closely.
- **`.ste-glossary.yml` is new and large** (~300 technical-noun entries) — it exists purely to make `ste100 check` pass on README.md; it has no runtime effect and nothing in it should be treated as a security-relevant claim (e.g. entries like `sudo`, `root`, `polkit` just define the word for the STE checker, they are not a policy statement).
- **Nothing in this stage changes the "no `sudo`" contract**: `README.md`'s install commands are printed text, never executed by any command this stage ran. Verify with `git log -p` / `git show 0a1be47` if you want the literal diff — it touches only `CHANGELOG.md`, `README.md`, `.ste-glossary.yml`, and three new files under `contrib/`.

## Deviations / left undone

- None from the Stage 8 task list. All five numbered items in PLAN.md's Stage 8 section are done: tmpfiles.d config, plymouth drop-in, PKGBUILD, README (ste100-clean), CHANGELOG Unreleased section.
- The README's prose reads more tersely/repetitively than idiomatic English in a handful of spots (see the `ste100` note above) — a deliberate trade for STE compliance, not an oversight. If Jordan wants smoother prose at the cost of re-fighting the checker, that's a product call for a later stage, not a Stage 9 finding.
- `docs/REVIEW-v0.1.md` does not exist yet — that's Stage 9's own deliverable, not this stage's.
