# gitten-desktop

The desktop window on [Rune](https://github.com/anomalyco/rune), built to the
v3 design ("gitten v3 — a workbench, not a reader").

Its own Cargo workspace with its own `rust-toolchain.toml` (Rune pins a newer
Rust than the root), over the shared crates `core/`, `git/` and `app/` by path.

## Build, run, check

```sh
cd desktop
cargo build                                   # first build ~3 min, then seconds
./target/debug/gitten-desktop --repo .. --screen history   # a real window: ask first
scripts/shot.sh changes                        # headless: shots/changes.png + .json
scripts/shot.sh review --repo ~/Projects/git   # any repository
scripts/shot.sh my-step --script steps.json    # drive it: presses, keys, typing
```

Never open a window to check your work: `scripts/shot.sh` is the check.
`scripts/frames.sh SCREEN [REPO]` times the frames, also headless.
`shots/NAME.json` is the element tree (every keyed element's rect, fill and
text); assert on it. `--script` takes Rune's script format, e.g.

```json
[{"t": 0.05, "type": "tap", "key": "file-unstaged-src/main.rs"},
 {"t": 0.20, "type": "key", "name": " "}]
```

## App icon and bundle

The icon is T7 Orbit, in three committed pieces under `assets/icon/`:
`gitten.svg` (the full-size master), `small.svg` (a simplified master for
16 and 32 px — no ring strokes, no halo, chunkier paw) and the generated
`gitten.icns`. Regenerate the `.icns` with `scripts/icon.sh`; it needs
`rsvg-convert` or node+sharp to rasterise, and says so when neither is
there. The repo itself depends on neither.

A bare binary gets macOS's generic exec icon, so the window normally runs
from inside an `.app`: `scripts/bundle.sh <binary> <bundle> <name>
<bundle-id>` assembles one (binary in `Contents/MacOS`, the `.icns` and an
`Info.plist` in `Contents/`). `./dev app` builds `Gitten Dev.app` beside
the binary and execs the bundle's copy — terminal still attached, icon in
the Dock. `./export` installs `Gitten.app` into `~/Applications`
(`--app-dir` to move it) and the `gitten` dispatcher launches the bundle.
Rune has no app-icon hook; the bundle plist is the icon and the app-menu
name, and `AppSpec`'s title stays `"gitten"`.

Opened from Finder or the Dock, the process has only the system folders on
its `PATH`. `gitten_git::programs` asks the login shell for the user's own,
once and in the background, so `claude`, git hooks and the PDF tools are
found as they are in a terminal. Spawn through it, never `Command::new`.

On Linux the counterpart is a `.desktop` launcher (`assets/gitten.desktop`,
icon name `dev.gitten.desktop`) plus hicolor PNGs rendered from the same
two masters by `scripts/linux-icons.sh` — 16/32 px from `small.svg`, the
rest from `gitten.svg`. `./export` installs both (into
`${XDG_DATA_HOME:-~/.local/share}`); `scripts/package-linux.sh` assembles
the release tarball and `.deb` around built binaries, and CI builds the
window on Linux (`.github/workflows/check.yml`'s `desktop` job) and
publishes those artifacts on version tags
([../docs/releasing.md](../docs/releasing.md)). Off macOS `./dev app` runs
the bare binary; there is no Linux bundle, on purpose.

## How a screen is built

- **`src/tokens.rs` is the only place a colour, size or font is written.**
  A screen never writes `Color::srgb(…)`, a radius or a font size. Missing
  one? Say so in your report and use the nearest token.
- **`src/ui.rs` is the only place a look is defined.** Buttons, tags, chips,
  cards, rails, segmented controls, keycaps, diff lines, popovers. A screen
  composes these. A new kind of element goes in your screen file as a
  private `fn`, and your report names it so it can move into `ui.rs`.
- **`src/screens/changes.rs` is the reference.** Copy its shape: a `strip`
  that chains onto `shell::strip`, the header, a `body` of rails and cards, stable keys
  (`file-unstaged-src/main.rs`, `op-3`, `branch-agent/x`) so a script can
  press them.
- **Each screen owns its state.** `screens/NAME.rs` has a `Model` (held as
  `State.NAME`) and a `poll`. Add fields to your `Model`, never to `State`.
- **The UI thread never waits on git.** Read with `s.spawn_read(|repo| …)`,
  keep the `Receiver` in your `Model`, drain it in your `poll`. The read wakes
  the loop when it lands, so `poll` returns true only when something on screen
  changed. The window opens once what its screen shows is in (`reads_shown` in
  `state.rs`), or after 120 ms without the slow ones: until
  `s.answered("branches")` (or `files`, `commits`…) say `loading`, not that
  there is nothing.
  `gitten_git::Repo` has the reads (`log_at`, `reflog`, `branches`,
  `remote_branches`, `pairs*`, `head`, `status`…); `gitten_app::refresh::load`
  has the prepared ones.
- **Writes go through the shared verbs.** `gitten_app::dispatch::dispatch(s,
  "files.stage")` or `gitten_app::act::*`, as `changes.rs` does. Never spawn
  `git` for a write from a screen.
- **Copy is nouns, states and counts.** `3 commits · 12 files`, `rebase
  stopped 2 of 3`, `unreviewed`. Never a sentence in the chrome, never
  "Oops", never "Looks good!". `1 file`, `2 files`: count the plural.
- **The window is a desktop app.** Mouse first: everything is pressable and
  hoverable; keys are for what you do often and are shown as keycaps.
- **Rune's API**: `~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/080b627/docs/api-index.md`
  lists every `El`, `Cx`, `Tx` and `App` method. Grep it before guessing a
  name. There is no `.p()` or `.m()`: use `.px().py()` and `.mx().my()`.

## Screens and their tasks

Each task is one file (`src/screens/NAME.rs`) plus, when the data is not
there yet, a read in `gitten-app`. The design boards are described in each
task; match them.

| screen | file | state |
|---|---|---|
| Changes | `changes.rs` (+ `changes/`) | every changed file on one page, files and stashes in the panel, conflicts, one draft commit; reference |
| History | `history.rs` | log, the commit and its files in the panel, a file's diff in place of the list |
| Branches | `branches.rs` | a repository's branches and worktrees in one table, by what the nearest long-lived branch does not have; a branch's commits and actions in the panel, several deleted at once with Undo |
| Operations | `operations.rs` | HEAD's reflog, Restore |
| Review | `review/mod.rs` (+ `review/notes_ui.rs`) | task 4 |
| Settings | `settings.rs` | every `gitten.toml` knob (registry in `gitten-app`), Motion, read-only Shortcuts |
| Push / Pull previews | `preview.rs`, hung off the header | task 5 |
| Sidebar | `src/sidebar.rs` | repositories, their worktrees and the state of each; beside every screen |
| Repositories | `src/repos.rs` | what a window outside any repository opens on: the recent ones, and a search that also finds those never opened |

### What every screen shares

- **A view's shape** is `shell::page`: its scroll of cards, a panel of cards
  at the right (`ui::panel`, `ui::panel_card`, led by `facts::card`), and
  floating over the end of the scroll one box for what the page is for
  (`ui::dock_box`: the commit, the review to send). An unfinished merge or
  rebase takes that box's place, and a notice sits above it.
- **A file's diff is a card** (`changes/card.rs`), the same on every view.
  Changes reads its page of them in `changes/page.rs`, newest question wins.
- **Review shows a card per file** (`review/cards.rs`), its hunks in it under
  bars of their own that stick below the file's. A file with one hunk to show
  has the one bar. A file folds once all of it that is shown is reviewed.
  `[review] mark` says whether a mark covers a hunk or a file. By file, `v` and
  the one button mark every hunk the card shows, never one it does not, and
  what is left to review is counted in files.
- **A card's bar folds it** wherever it is pressed but on a button
  (`ui::folding_card_head`), and a bar stuck to the top of the page stays there
  while the card closes up under it (`place::hold_head`).
- **A file with no text** shows what it holds in the same card (`src/media.rs`):
  pictures and PDF pages side by side, anything else in one line, with Open.
  [docs/blobs.md](../docs/blobs.md) has the rules.
- **Nothing being read moves.** A diff, a card, marking one reviewed, folding it
  and jumping to the next all happen at once (`tx.settle()`). So does going from
  one column to two, or to another wrap, and the line at the top of the page
  stays there (`src/place.rs`). Motion is for what is around the code: tabs, the
  sidebar, the panel's lists, popovers.
- **A popover** hangs off the root (`shell.rs`), mounted before what holds its
  anchor. Mounted any deeper it is painted under the cards.
- **The sidebar** (`sidebar.rs`, ⌘B) is how the window moves between
  worktrees and repositories; there are no tabs. What a row says is
  `gitten_core::checkouts`, read by `gitten_app::checkouts` off the UI thread:
  a repository only once it is unfolded, its worktrees in use every ten
  seconds while the window is in front, its idle ones (two days untouched) on
  coming back to it, once a minute at most. Those reads take no git lock,
  since an agent may be writing there.
- **The order of its rows** (`order.rs`) is what was touched last, the name, or
  one laid out by hand, for the repositories and for each one's worktrees; what
  an order is lives in `gitten_core::order`, and `gitten_app::order` keeps it in
  a file beside the recent repositories. Agents change what was touched last
  every few seconds, so a list sorted by it is sorted again only on coming back
  to the window or unfolding it, and never under the pointer. Dragging a row, or
  ⌥↑ and ⌥↓ on it, starts from what is on screen and makes the order manual; a
  worktree the manual order does not know yet goes on top. Trunk's is always
  first and the idle ones stay folded away. A repository in hand is its heading
  alone, since with its rows it would cover the places it could go.
- **Verbs** go through `notice::run(s, "command.name")`. It dispatches the
  shared command, and a question the command asks comes back as a notice with
  a button that says the verb. Never answer a click with "press again".
- **Notices** (`notice.rs`): what finished leaves by itself, a failure and a
  question stay until answered. Staging says nothing, since the row moves.
- **The repository** (`repos.rs`) is `State.project`, and `None` leaves only
  Repositories and Settings to show. Moving to another builds a second `State`,
  reads it out of sight and puts it in the first one's place, so nothing of
  the old repository can land in the new one. What belongs to the window and
  not to the repository has to be carried by `State::become_next`.
- **A draft commit** belongs to its worktree: `State.drafts` keeps the others
  while the window is open. They are not written to disk.
- **Go to** (`palette.rs`, ⌘K): screens, repositories, worktrees, files,
  branches, commits and commands. A command listed there is a name in `COMMANDS`, nothing else.
- **Outside changes** (`live.rs`): the checkout is watched, and read again once
  a burst settles. `State::refresh` is the read, and `s.refreshes` is how a
  screen with data of its own knows to follow.
- **Row actions** (`ui::row_actions`) show on hover and on the current row.
  Anything they do has a key as well.
- **Tabs** are `ui::segmented`, or `ui::Segmented` for a control that fills
  its place or has a choice to refuse. Both take `&s.pills`, which flies the
  pill (`pill.rs`). Never draw a selected
  tab's fill yourself.
- A disabled button carries its reason: `Button::unavailable("Same commit")`.

### Review threads

Press a line number, or the `+` on the hovered line, and drag for more
lines. The number pressed says which side; the `+` takes the new one, or the
old where the drag covers only removed lines. The lines chosen can then be
changed: drag either edge of them, Shift-click, "Whole block" in the comment
box, or ⇧↑ and ⇧↓ while it is empty (with text in it those select the text).
What is typed stays. While a press lasts the box is out of the way and nothing
above the pointer moves. A range is on one side of one hunk. Press `c` for the
whole current hunk. Comment queues a draft, and ⌘↵ asks the configured
command. Use `[` and `]` to visit threads across the review. The Threads
rail filters by kind and resolution. A jump can reveal a reviewed hunk
without changing its mark. Send is still a placeholder.
