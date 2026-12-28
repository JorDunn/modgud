# Dispatch

Repo-specific settings for the GitHub issue-and-PR workflow. The loop itself
lives in the `github-orchestrator` skill; keep only this repo's facts here.

## Board

-   Owner: MidgardDesktop
-   Project: 1
-   Repo: MidgardDesktop/modgud
-   Promotion: epic
-   Waiting: #2

<!-- Optional: once the launch sign-off issue exists, name it as a list
item here, `Launch: #<n>`. Every placeholder issue (content or a value a
merged task left as a marked placeholder) is then linked so it blocks that
issue. -->

## Branches

-   Integration: dev
-   Release: main
-   Release merge: confirm

## Gate

-   Read first: CLAUDE.md

<!-- The gate below is the light local gate: the static checks and the fast
tests every task runs before every push. The heavy suites run in CI on the
push to the integration branch after each merge, and a task PR runs only
the light checks. Keep a suite here until CI runs it (in
`.github/workflows/local-checks.yml` when it is not in the managed
ci.yml); then trim it from this block. -->

<!-- Optional: list the ignored files the gate builds, which the worktree
sweep may delete with a finished worktree, as a list item under this
section, for example `Regenerable: static/js/app.js, dist/` (comma-separated,
relative to the repo root). Without it only caches, venvs and build
directories count as rebuildable. -->

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
cargo test --workspace
```

## Labels

None

## Needs human

<!-- What only the maintainer can do or give, one bullet each, or `None`.
Start a bullet with `content:` for content or values the code only needs a
slot for (legal text, prices, a policy version): agents build those with a
marked placeholder and never park on them. Any other bullet (or one
starting `action:`) is an action or approval, such as credentials, a vendor
approval, a legal review or a real-device check, and parks a task that
cannot proceed without it. The two house categories below park in every
repo whatever this list says; they are written here so the list is
complete. -->

-   action: anything that needs root, or that touches the real greetd, `/etc`, `/usr` or `/var/lib`, outside a throwaway VM (`CLAUDE.md` says what counts as one);
-   action: the login test on a real machine;
-   action: any change to the exit-code rule or a new `dev-*` cargo feature;
-   action: recurring automation (CI workflows, cron jobs, hooks, scheduled tasks);
-   action: outward-facing actions beyond the task's own branch and PR (releases, publishing, messages, production changes).

## Procedures

### One task in flight

Board runs in this repo keep at most one task in flight, from claim to
merge: run the ready queue with `--slots 1`
(`ready_queue.py --json --slots 1`) for every queue read, and spawn one
implement agent at a time. Review and fix agents ride inside that task's
slot as usual.

### Live checks

Live checks of the interface run only in a nested niri with `GREETD_SOCK`
pointed at the in-repo `fake-greetd` server, or in a throwaway VM, where the
real greetd may be used. `CLAUDE.md` has both rules in full.

## Sibling repos

| Repo                 | Path                      | Worked by     |
| -------------------- | ------------------------- | ------------- |
| `MidgardDesktop/libmidgard` | `~/Developer/saola-theme` | `saola-theme` |

## Release notes

-   **Releases are held until the move to libmidgard (#1) is done.** Until
    then, open no `dev` to `main` release PR.
-   release-plz runs only on `main`, and skips every version with a `-dev`
    suffix. Jordan decides when the suffix comes off. Never bump the version
    or edit `CHANGELOG.md` by hand.
-   Jordan merges the `dev` to `main` release PR with a merge commit, and
    then the `chore: release` PR. Level `dev` with `main` once the tag
    exists.
