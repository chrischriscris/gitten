<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/lockup-dark.svg">
    <img src="docs/brand/lockup-light.svg" alt="gitten: the git client for the age of AI" width="420">
  </picture>
</p>

<p align="center">
  A desktop app for reviewing, shaping and undoing changes, yours and your agents'.
</p>

<p align="center">
  <a href="#what-it-does">What it does</a> ·
  <a href="#building">Building</a> ·
  <a href="#for-agents">For agents</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="#contributing">Contributing</a>
</p>

<p align="center">
  <a href="docs/images/promo.mp4">
    <img src="docs/images/promo.webp" alt="A 30-second tour: marking hunks reviewed, every branch on the Map, staging and writing a commit, and an agent driving gitten over JSON" width="900">
  </a>
  <br>
  <sub><a href="docs/images/promo.mp4">Full quality, as an mp4</a></sub>
</p>

gitten is a native window written in Rust on [Rune](https://github.com/anomalyco/rune),
with a terminal client and a JSON door for agents over the same core. It is
built for the part of the day where code arrives faster than you can read it:
a branch an agent pushed, a stack you need to land, a rebase you want to take
back.

> **Pre-release.** macOS and Linux, built from source; Linux artifacts are
> published by CI on version tags. Expect the config format to move before
> 0.1. [Status](#status) has the details.

## What it does

| Screen | |
|---|---|
| **Changes** | Uncommitted work: files, the selected file's diff, and a draft commit. Stage by hunk, write the message, commit. Pull and push from the header, with a preview of what moves. |
| **Sidebar** | Your repositories and every worktree in them, yours and your agents': what each has changed, which is stopped on a conflict, and the idle ones folded away. |
| **Review** | A branch against the base it is nearest, grouped by kind, file, commit or topic. Mark each hunk reviewed and the next one rises into its place; comment as you go. |
| **History** | The commit graph in topo order, one colour per branch, with the cursor commit's files and diff beside it. |
| **Branches** | Every branch and worktree, by what trunk does not have yet: unmerged commits, uncommitted files, or nothing at all, squash merges included. Review, merge or rebase one; delete the finished ones together, with Undo. |
| **Operations** | Every change to HEAD, from the reflog, so you can see what just happened and where you were before it. |

<p align="center">
  <img src="docs/images/review.png" alt="Review: a branch's hunks grouped by kind, each marked reviewed as you go" width="100%">
  <img src="docs/images/history.png" alt="History: the commit graph with the selected commit's files" width="49%">
  <img src="docs/images/changes.png" alt="Changes: uncommitted files, a rendered Markdown diff and the draft commit" width="49%">
</p>

Underneath:

- **Diffs are ours, not git's.** Histogram, patience and Myers are written from
  scratch in `core` and checked hunk by hunk against git's own answer. git
  supplies the content, two processes per diff however many files.
- **Unified or split, wrapped or not, switched live.** Word-level intraline
  highlighting, moved blocks flagged, syntax colour for twenty-odd languages,
  and Markdown diffs rendered as the document they describe.
- **Writes go through the `git` binary**, so hooks, credential helpers, SSH
  agents and your `.gitconfig` behave exactly as they do in your terminal.
- **One config file.** `gitten.toml` holds colours, font, diff settings and
  every key binding, and reloads on the next frame.
- **Fast on real history.** git/git's 82k commits and a 714k-line pull request
  are fixtures, not stress tests. Numbers below.

## Building

You need macOS or Linux, [rustup](https://rustup.rs) (the toolchains are
pinned) and `git` on your `PATH`. On Linux the window also loads your
desktop's Wayland/X11, Vulkan and fontconfig libraries at runtime — the
usual packages (`libwayland-client0`, `libxkbcommon0`, `libvulkan1`,
`libfontconfig1` on Debian/Ubuntu; a desktop install has them already).
The first desktop build compiles Rune, about three minutes, once.

```sh
git clone https://github.com/chrischriscris/gitten && cd gitten
./dev app                      # the window, on this repository
./dev app ~/src/somerepo       # or on another one
./export                       # install the `gitten` command, Gitten.app on
                               # macOS, a .desktop launcher on Linux
```

On Linux you can skip building: a version tag publishes a tarball and a
`.deb` per architecture (x86_64, aarch64) — see
[docs/installing.md](docs/installing.md) for tarball, `.deb`, Arch and
Fedora instructions, and
[docs/releasing.md](docs/releasing.md) for checksums and the runtime list.

`./dev` is the one way in. Run it bare for the full list; the ones you will
reach for:

```sh
./dev app --watch              # rebuild and relaunch the window on save
./dev tui diff . HEAD~2..HEAD  # the terminal client
./dev check                    # everything headless: tests and benchmarks
./dev lint                     # the repository's rules that a grep can hold
./dev config > gitten.toml     # a complete, correct starting config
```

Debug builds are the default and their frame timings mean nothing. Use
`./dev --release …` for honest numbers.

## For agents

gitten is written by coding agents and built to be driven by them. Two
separate things live here.

### Working in this repository

| Read | Why |
|---|---|
| [AGENTS.md](AGENTS.md) (also `CLAUDE.md`) | The constitution: three rules in priority order, the one architectural boundary, what not to do. Read it first. |
| [docs/README.md](docs/README.md) | Index of every system doc and [decision record](docs/decisions/). |
| [docs/features.md](docs/features.md) | Every command, its keys, and the file in each client that answers it. Generated by `./dev features`. |
| [desktop/README.md](desktop/README.md) | How a screen is built, before touching anything in `desktop/`. |

The habits that save the most rework:

- **`core/` never knows a UI exists** and has no dependencies. Anything two
  clients need goes there.
- **Never open a window to check your work.** `./dev shot NAME` renders a
  screen headless to a PNG plus an element tree you can assert on.
- **Narrow checks while iterating:** `cargo test -p gitten-core` runs in under
  a second. `./dev check` and `./dev lint` before a commit.
- **Numbers come with the command that measured them**, from a release build.
  [docs/measurements.md](docs/measurements.md) has every one.

### Using gitten from an agent

The same pipeline the window draws from, as data:

```sh
alias gitten='cargo run -q -p gitten --'    # the agent door, from a checkout

gitten inspect rows . HEAD~3..HEAD --json   # a diff as rows, one JSON object on stdout
gitten inspect graph . 200 --json           # commits with lanes, hues and merges
gitten dispatch --run down,down --json      # step named commands through a headless view
python3 tools/mcp/server.py                 # the same, as a stdio MCP server
./dev web diff .                            # or a loopback HTTP API
```

Stdout is one JSON object and nothing else. Failures are `{error, code, hint}`
on stderr with a nonzero exit. References:
[inspect and dispatch](docs/agent-inspect.md) ·
[`--json` contract](docs/agent-json.md) ·
[MCP server](docs/agent-mcp.md) ·
[web API](docs/agent-web.md) ·
[perf gate](docs/agent-perf.md).

## How it fits together

One core, several doors. `core` holds everything that is not drawing or I/O,
`git` is the only crate that touches a repository, and each client is drawing
and input, nothing else. Anything two clients need is a bug until it lives in
`core`.

| Path | Crate | |
|---|---|---|
| `core/` | `gitten-core` | Everything that is not drawing or I/O. Compiles in a second, tests need no window. |
| `git/` | `gitten-git` | The `Repo` trait: reads and writes, through the `git` binary today. |
| `app/` | `gitten-app` | Config, the command line, acquisition, the shared panes and verbs. |
| `desktop/` | `gitten-desktop` | **The product.** The Rune window, in its own workspace. |
| `tui/` | `gitten-tui` | The keyboard-first terminal client. |
| `cli/` | `gitten` | `inspect` and `dispatch`, the agent door. |
| `web/` | `gitten-web` | A loopback JSON API over the same pipeline. |
| `docs/` | | Systems, decisions, measurements. Start at [docs/README.md](docs/README.md). |

## Numbers

Release build, Apple M1 Pro. Each is reproduced by a command in
[docs/measurements.md](docs/measurements.md).

| | |
|---|---|
| Frame cost, independent of diff size | 15 µs a frame at 740k rows (terminal client) |
| git/git, 82k commits, loaded | 156 ms |
| Our histogram vs spawning `git diff --histogram` | 3.2 ms vs 31 ms, same input |

## Status

- **macOS first, Linux never ruled out.** The source is kept portable on
  purpose (no `cfg(target_os)`, no macOS-only crate, OSC 52 clipboard) and
  the window now builds, tests (clippy included) and renders headless on
  Linux in CI. Nobody develops there day-to-day yet, and no real Linux
  desktop session has opened the window — see
  [docs/releasing.md](docs/releasing.md#verified-and-not) for exactly what
  was exercised and what wasn't.
- **Linux releases from tags; macOS from source.** A `v*` tag publishes
  Linux tarballs and `.deb`s with checksums. On macOS, `./export` is still
  the install.
- **Not built yet:** loading extensions from outside the binary, undo from the
  Operations screen, `gix` reads in place of the `git` binary. The full list is
  kept current in [docs/architecture.md](docs/architecture.md#not-built-yet).

## How this was built

**gitten is fully AI-written**: every line of Rust, every decision record, this
README. A human sets direction, reviews, and deletes what does not survive;
coding agents do the writing. Two claims follow from that, and both can be
checked:

- **The reasoning is written down.** Every design choice has a record in
  [docs/decisions/](docs/decisions/): what was tried, what the numbers said,
  what it would take to revisit.
- **The output is checked, not trusted.** The differs are compared against git
  itself, the themes are asserted legible by tests, and the pipeline is
  benchmarked at synthetic scale and on pathological real fixtures.

## Contributing

Issues are open and read. Before a pull request:

- Read [AGENTS.md](AGENTS.md). It is short.
- If a [decision record](docs/decisions/) covers what you are changing, the
  record wins until you have numbers that beat it.
- `core/` stays free of dependencies and UI.
- Performance claims arrive with the command that measured them, and
  `./dev check` passes.

AI-assisted contributions are welcome and expected. Unreviewed output is not:
a pull request is read the same way whoever did the typing.

## Licence

Dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your
option. Unless a contribution says otherwise, it is licensed under both, per
Apache-2.0 §5.
