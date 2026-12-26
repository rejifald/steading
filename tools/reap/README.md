# git-reap

Run as `git reap`.

Removes the git worktrees whose work has merged. You list your main clones; reap finds
their linked worktrees, shows each one with its pull request and CI, and removes a worktree
once its work has merged, its tree is clean and nothing runs inside it, after a grace period
(24 h by default) with a notification and a *Keep* button. An abandoned worktree whose commits
are all pushed goes the same way, with its branch kept
([ADR 0003](docs/adr/0003-pushed-stale-worktrees-are-removed.md)). A merged worktree with
uncommitted changes goes too, once nothing in it has changed for a week: its changes are saved
as one commit under `refs/reap/salvage/` in the main clone first, checked, and kept for 30 days
([ADR dirty-merged-worktrees-are-salvaged](docs/adr/0004-dirty-merged-worktrees-are-salvaged.md)).
It never touches a main clone's checkout or a remote, and never removes a worktree that is
locked, in use, mid-merge or mid-rebase, or holds commits only it has.

The spec is [ADR 0001](docs/adr/0001-reap-sweeps-merged-worktrees.md); rule numbers in the
code and docs refer to it. It is a companion to
[git-tether](../tether/README.md), which keeps listed clones on their
branch tip, and has the same shape: one binary that is a macOS menu-bar app without a
subcommand and the CLI with one.

**Status:** sweeps. A pass fetches what moved, runs the grace clocks, and removes merged
worktrees with git's own guards (rules 2 to 13); `git reap status` and the menu-bar app show
every worktree with its pull request and reap state. The popover's design is a first cut.

| Path | What |
|---|---|
| `core/` | `reap-core`: config, merge detection, the report and the `git-reap` CLI. No UI deps. |
| `app/` | `reap-app`: the Tauri tray shell; `app/ui/` is the React popover ([styleguide](docs/styleguide.md)). |
| `install.sh` | Build, install to `~/Applications`, link the CLI as `git-reap`, login item; `--uninstall` removes them. The steps are the repo's [`scripts/install-app.sh`](../../scripts/install-app.sh). |
| `docs/adr/` | Decisions; [0001](docs/adr/0001-reap-sweeps-merged-worktrees.md) is the spec. |
| [`../../scripts/check-sensitive.sh`](../../scripts/check-sensitive.sh) | The repo's gate that keeps local paths, secrets and identities out of commits ([root CLAUDE.md](../../CLAUDE.md) § Commits). |

## Quickstart

Needs a Rust toolchain (1.90 or newer) and git; `lefthook` for the hooks
(`brew install lefthook`).

```bash
lefthook install
```

```bash
cargo test --workspace --locked
```

Run the CLI against your own clones. `status` and `sweep --dry-run` only read them; `add`
writes `~/.config/reap/repos.toml`; a `sweep` without `--dry-run` removes worktrees whose grace
period has passed:

```bash
cargo run -q -p reap-core -- add ~/Development/app
```

```bash
cargo run -q -p reap-core -- status
```

```bash
cargo run -q -p reap-core -- sweep --dry-run
```

Run the menu-bar app (needs Node for the popover):

```bash
npm --prefix ../.. ci && npm --prefix app/ui run build && cargo run -p reap-app
```

Install it (rule 16): build, show `git reap status` and the first `sweep --dry-run`, ask, then
copy to `~/Applications/reap.app`, link `~/.local/bin/git-reap`, and register and start the login
item `~/Library/LaunchAgents/io.github.rejifald.reap.plist`. Answering no installs nothing.

```bash
./install.sh --dry-run
```

```bash
./install.sh
```

`--uninstall` removes the login item, the CLI link and the app; `~/.config/reap` and the listed
clones stay as they are. To keep it updated from this clone, see the
[repository README](../../README.md#updates).

Preview the popover in a browser against fake data: `npm --prefix app/ui run dev` (the
`reap-ui` entry in `.claude/launch.json`), at 360 px wide.

## Commands

| What | Command |
|---|---|
| Test | `cargo test --workspace --locked` |
| Lint | `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| Format check | `cargo fmt --all --check` |
| Sensitive-info check | `scripts/check-sensitive.sh --all`, at the repository root |
| UI typecheck / tests / build | `npm --prefix app/ui run typecheck`, `npm --prefix app/ui test -- --run`, `npm --prefix app/ui run build` |
| Render icons from `app/icons/src/*.svg` | `scripts/render-icons.sh` |

The repository's git hooks (`lefthook.yml`) run the Rust and sensitive-info checks; CI
(`.github/workflows/ci.yml`) runs those and the UI ones.

## Configuration

`~/.config/reap/repos.toml` lists the main clones (rule 1): `path`, optional `remote`
(default `origin`) and `base` (default the remote's default branch), and `interval` (default
`5m`), `policy`, `grace` and `stale_after` (default `14d`) globally and per repo (rules 7, 10,
13). Three more settings, also global and per repo, govern merged worktrees with uncommitted
changes: `dirty_grace` (default `7d`, how long nothing in it may change before its changes are
saved), `salvage_max_untracked` (default `100MB`, the most untracked data a save copies) and
`salvage_max_age` (default `30d`, when a sweep deletes a save). `low_disk` (default `10%`, or a
size such as `20GB`, or `off`; global and per repo) is the free space below which a volume is
low and its removable worktrees go largest first without waiting out their grace, until it has
1.5 times that free ([ADR low-disk-skips-the-grace](docs/adr/0005-low-disk-skips-the-grace.md)).
`~/.config/reap/state.json` holds the grace clocks, *Keep*s and refused removals, and the
low-disk episodes already announced; a *Pause* file lives beside both.

`git reap discover [--json]` looks in the folders of `scan` (default: whichever of `~/Development`,
`~/Code`, `~/Projects`, `~/src`, `~/dev` and `~/work` exist; `scan = []` turns it off) and prints
the unlisted clones that have linked worktrees, most first. It only suggests: listing one is
`git reap add`. `git reap skip <path>` (and `remove`) adds a clone to `skip`; `git reap unskip`
takes it out. The last scan is kept in `discovery.json` beside `state.json`
([ADR 0004](../../docs/adr/0004-each-tool-suggests-the-clones-it-finds.md)).

## Salvaged changes

A merged worktree with uncommitted changes is saved before it is removed: `git add -A` into a
copy of its index, `write-tree`, `commit-tree -p HEAD`, then a ref
`refs/reap/salvage/<folder>/<YYYYMMDD-HHMMSS>` in the main clone. reap removes the worktree
with `--force` only after checking that the commit holds every change and untracked file
(ignored files are dropped, as in any removal). It holds the worktree instead when a merge,
rebase, cherry-pick or revert is under way, paths are unmerged, an untracked folder is a
repository of its own, or the untracked files are over `salvage_max_untracked`; its row says
which.

`git reap salvaged` lists the saves (`--json` too), and `git reap status` and the popover show
them under each repo. Each one comes with the commands that restore it, for example:

```bash
git -C ~/Development/app worktree add ~/Development/app-feat refs/reap/salvage/app-feat/20261103-231018 && git -C ~/Development/app-feat reset HEAD~1
```

The worktree comes back detached at the saved commit; `reset HEAD~1` undoes that commit, so
the changes are uncommitted again (all unstaged: the staged/unstaged split is not kept).

| Variable | What |
|---|---|
| `REAP_CONFIG_DIR` | the config folder instead of `~/.config/reap` |
| `REAP_GIT` | the `git` binary instead of `git` on `PATH` |
| `REAP_GH` | the `gh` binary instead of `gh` on `PATH`; tests point it at a fake |

## Dev servers

A *server* is a process of yours whose current directory is inside a listed clone's linked
worktree and whose process group listens on a TCP port, such as a forgotten `npm run dev`
([ADR 0005](docs/adr/0005-a-worktrees-leftovers-are-reaped-with-it.md) rule 3). Every pass lists
them; reap never stops one by itself.

- `git reap ps [--json]` lists them: name, ports, pid, uptime, worktree and command line.
- `git reap stop <pid> [--started-at <time>] [--dry-run] [--json]` stops one, on your request
  only. It checks the pid again first and refuses, signalling nothing, unless the pid is still
  yours, is still the process that `--started-at` names (the `started_at` that `ps --json`
  printed), is still inside a listed clone's linked worktree, its group still listens, and every
  process in that group is yours and inside the same worktree. Then it sends `SIGTERM` to the
  group and waits up to 10 s. If the group exits, an idle launching shell left in the worktree
  gets `SIGHUP`, as closing its terminal tab would. reap never sends `SIGKILL`: a group still
  running is reported, and `stop` exits 1. `--dry-run` prints the signals as `would run:`.

`git reap status --json` and the popover's report carry them as `servers` on each repo, beside
`worktrees` (`pid`, `pgid`, `name`, `command`, `ports`, `started_at`, `worktree`, and `shell`
when it has an idle launching shell). Each row also has `other_processes`, the names of the
processes inside it that reap will not stop, and the report has `servers_error` when the
processes could not be read.

## Architecture

ADR 0001 rules 14 to 18: a Rust core crate, a Tauri v2 tray shell with a React popover, and
the CLI in the same binary, linked as `git-reap`. The shell is copied from git-tether: one
worker thread runs git and sweeps every interval and when the popover opens, the event loop
never runs git, and the popover receives the same JSON that `git reap status --json` prints.

The menu-bar icon is the mark, four cubes with the back one lifted out, in one of three
states: *tidy* is the mark, *removal pending* is the mark in outline, *needs you* is the mark
in orange. The first two are template images, so macOS tints them for the menu bar.
`scripts/generate-mark.mjs` draws every icon from one geometry, and `scripts/render-icons.sh`
renders them; [docs/brand](docs/brand/README.md) has the meaning, geometry and colours.
