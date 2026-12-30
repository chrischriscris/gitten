# gitten

The git client for the age of AI: a desktop app for reviewing, shaping and
undoing changes, yours and your agents'. Rust, Rune.

## Three rules, in priority order

1. **Extensible.** Anything a built-in does, an extension must be able to do too.
   Catch yourself hardcoding something a user might want to swap — make it a trait first.
2. **Beautiful and usable.** The window is a desktop app: mouse first, keys for what you do often,
   room to read. The terminal client is the keyboard-first one. Not done until it looks like it belongs.
3. **Blazingly fast.** Nothing on the render path allocates per frame or recomputes what a cache could hold.

They conflict sometimes. That order breaks the tie.

This file is what every task needs. How a system works, what was decided and the
numbers behind it live in `docs/` (start at [docs/README.md](docs/README.md));
anything about one feature goes there or into a doc comment, not here.

## The one architectural rule

`core/` never knows a UI exists. No Rune, no rendering, no terminal, no I/O, and
no dependencies: it compiles in a second and its tests need no window.

**A client is drawing and input, and nothing else.** `gitten-git` acquires,
`gitten-app` holds `gitten.toml`, the command line and the write verbs, `core`
holds the rest. Anything two clients need is a bug until it is in a shared crate.

**The desktop app is the product. A feature asked for without a client named
means the desktop window** (`desktop/`, on Rune) — build it there, and stop. The
terminal comes after it; the loopback agent API is a door, not a plan.

- Put the *seam* in `core` in the same pass as the feature, and the
  *implementation* only where it was asked for. A second client's implementation,
  unasked, is scope nobody wanted; a hardcoded constant that makes the second
  client impossible is a bug.
- **A shared seam is never worth a worse window.** If the abstraction makes the
  desktop slower or uglier, the desktop wins and the seam waits.

**A key is data and a command is a name.** `core::command` resolves a keypress to
a command *name*; a client turns that name into a method call. Nothing in the
chain is a function pointer, which is what lets a config file hold it, a help
screen list it and an extension add one. If a keystroke can trigger a command,
`cli/` and an extension reach it through the same path. A `match` on keypresses
inside a client is a keymap that client owns alone.

## macOS first, Linux never ruled out

Develop and measure on the Mac, and fix a Mac-only bug first, but write nothing
that makes Linux impossible: no `cfg(target_os)`, no macOS-only crate in a
manifest. When the portable mechanism costs nothing, take it (the terminal's
clipboard is OSC 52, not `pbcopy`). When it costs a worse window, the Mac wins
and Linux waits, as a decision and never by accident. The traffic lights and the
application menu are the exceptions, not a pattern. Windows is not a target.

## Git

`gitten-git` is the only crate that talks to a repository. Everything enters
through one object-safe trait, `Repo`, held behind a `Handle`, so a client never
learns which path ran and a fake stands in for the binary in tests.

- **Reads and writes both spawn the `git` binary.** Writes stay there: hooks,
  credential helpers, SSH agents and `.gitconfig` behave as they do in the user's
  terminal, so don't reimplement any of it. Reads are meant to move to `gix`
  later; there is no `gix` dependency today, so write nothing that assumes one.
- **It acquires content, not diffs.** Two lists of lines per changed file, and
  `core` decides which lines correspond. Let git produce the diff and `trait
  Differ` is decoration. Two processes for a whole diff however many files: one
  `git diff --raw`, one `git cat-file --batch`.
- **Untracked files are `git status`, never `git diff`,** which cannot see them.
  Get this wrong and "show me my uncommitted work" silently omits every file you
  just created.
- **Never `read_to_string` anything from git.** Real history carries Latin-1
  author names. Read bytes and `String::from_utf8_lossy`; never fail to show a
  repo over one bad byte.
- **Always log with `--topo-order`.** Lane assignment assumes it, and without it
  the graph is simply wrong.

## Read before you touch it

Each of these has already cost a day once. Read the row before the change, not after.

| touching | read first |
|---|---|
| anything in `desktop/` | [desktop/README.md](desktop/README.md), then check it with a headless shot (`desktop/scripts/shot.sh`) |
| a differ, `align`, wrapping, a layout, a diff view | [docs/diff-rules.md](docs/diff-rules.md) |
| how a diff is acquired | [docs/diff-pipeline.md](docs/diff-pipeline.md) |
| the commit graph | [docs/commit-graph.md](docs/commit-graph.md) — the gutter is capped at 12 lanes, hard |
| a command or a key | [docs/features.md](docs/features.md): every command, its keys, and the file in each client that answers it |
| colour, a surface, contrast | [docs/theming.md](docs/theming.md) |
| a new seam | [docs/extending.md](docs/extending.md) |
| speed, or a number you will quote | [docs/agent-perf.md](docs/agent-perf.md), and the fixtures in [docs/measurements.md](docs/measurements.md#fixtures) |

## Building and checking

**`./dev` is the way in**; run it bare for every command and flag.

```sh
cargo test -p gitten-core    just correctness, sub-second
./dev shot NAME [REPO]       the window, headless: a PNG and its element tree
./dev dump commits . 600     one terminal frame on stdout
./dev lint                   the rules here that a grep can hold; runs before every commit
./dev features               regenerate docs/features.md after changing a command or a key
./dev check                  everything headless
cargo run -q -p gitten-git --example diffcheck --release [REPO] [REVSPEC]
                             the differs against git's own answer
```

**Never launch a client unless asked**, `./dev baseline bench` included: a window
appearing, or a terminal taken over, interrupts whoever is at the keyboard. Say
it's ready and hand over the command. `./dev shot` and `./dev dump` interrupt
nobody.

**A desktop change is not done when it compiles; it is done when a headless shot
of it says so.** What a shot cannot tell you — timing, IME, the platform's own
chrome — say so rather than claiming it.

**When a change to the app is done and committed, run `./export`**, without being
asked: it installs the release build, which is the one in daily use. It opens no
window, and one already open keeps the old build until it is relaunched.

**Never judge performance on a debug build**, which is what `./dev` makes by
default: its frame timings are meaningless. Use `./dev --release`.

The GPUI window is a pinned baseline (tag `gpui-baseline`), kept only to measure
against. Nothing is fixed or added there.

## Don't

Don't build what the framework already has. A hand-rolled list cost a day; read
Rune's API index ([desktop/README.md](desktop/README.md) says where) before
writing a widget.

Don't let an AI feature bypass the extension API. The built-ins are extensions;
that's the proof the API is worth using.
