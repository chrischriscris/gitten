# Extending

Rule 1 says anything a built-in does, an extension must be able to do too. This
page is the list of what that currently means, with a worked example each.

Every seam is exercised by a test that swaps the implementation. One
implementation and no test is a promise, not a seam — so if you add a seam, add
the test that proves a second implementation fits.

## Where the pieces live

```rust
pub struct Host {
    pub syntax: Highlighters,   // which highlighter each path gets
    pub differ: Differs,        // which algorithm turns two files into a diff
    pub layout: String,         // which diff presentation opens, by name
    pub wrap: Wraps,            // where a line too wide for the window breaks
    pub keys: Keymap,           // which command each key runs, per mode
    pub commands: Commands,     // every command name that exists, and one line each
    pub theme: Theme,           // every colour the app draws
    pub font: Font,             // the face, and the numbers derived from it
}
```

Built once in a client's launch path, before any view exists, and held by
that client.
**If a feature needs a knob that is not on `Host` or one of its fields, that
feature is not extensible yet** — that is the check, and it is cheap to run
against a diff.

Views read it through `config::host(cx)` on the render path rather than capturing
an `Rc` when they are built, and that is not incidental: a captured clone is a
snapshot, and it is what makes `gitten.toml` apply on the next frame instead of the
next launch. A new view that captures the host instead will work, and will quietly
not hot-reload.

Built once in a client's `main` by `gitten_app::Startup`, which reads
`gitten.toml` into it before any view exists.

Not there yet: any way to load an implementation from outside the binary. Today
"an extension" means code compiled in. The seams are shaped so that stops being
true without them changing.

`layout` is a name and `wrap` is a whole registry, and the difference is the
boundary rather than taste: a `Rows` implementation returns UI elements, so its
registry cannot be in `core`; a break point is a property of text, so its registry
can be.

There is now one `Host` and three frontends reading it, and it is the same struct
in all three — which is what makes "not on `Host`" a real failure rather than a
style note. `chrome.selection_bg` exists because the terminal needed a colour for
the row the keyboard is on and a literal in a view is not a seam; no GPUI view
draws *that* yet. `chrome.selected_bg` is the other one — the text a drag
selected, and the commits a drag covered — and it is a whole `Surface`, so a theme
retunes the syntax colours that land on it rather than accepting whatever they
were.

`s` and `w` were the first real key bindings and were deliberately shaped like
every one since — the view owns a focus handle, the binding lives in the shared
map, the handler is a method — which is why dispatch cost them nothing when it
arrived. It has arrived: the window translates its keystrokes, resolves
through this same map, and hands each pane its commands by name. The title-bar pickers remain for registries nothing is bound to yet;
they read the same names `gitten.toml` does, and should collapse into a
settings panel when there is one.

## 1. A language

Data, not code. Nothing about the scanner changes.

```rust
host.syntax.languages().unwrap().register(&["nim", "nims"], Syntax::new()
    .line(&["#"])
    .block(&[("#[", "]#")]).nested_block()
    .strings(&[("\"\"\"", "\"\"\"", false, true), ("\"", "\"", true, false)])
    .keywords(&["proc", "var", "let", "type", "import", "if", "else", "return"])
    .capitalized_types()
    .call_heuristic());
```

Keys are extensions or whole filenames (`Cargo.lock`). A later registration
replaces an earlier one, so a built-in table can be corrected rather than only
added to. `languages()` returns `None` once the fallback has been swapped for
something that is not the scanner — there are no tables to register with then.

Read [syntax-highlighting.md](syntax-highlighting.md) first — particularly the
part about which languages this model cannot do. A wrong table is worse than none.

## 2. A highlighter

When the scanner's model does not fit — markup, anything needing scope or
injections — implement the trait and route the paths to it:

```rust
struct TreeSitter { /* grammars, queries */ }

impl Highlighter for TreeSitter {
    fn highlight(&self, path: &str, lines: &[&str]) -> Vec<Vec<Token>> {
        // one Vec<Token> per line, ranges relative to that line,
        // sorted, non-overlapping, on char boundaries
    }
}

host.syntax.route(&["html", "php", "vue"], TreeSitter::new());
```

Last route wins. `set_fallback` replaces the scanner for everything unrouted.
The crate holding your implementation carries its own dependencies; none of them
reach `core`.

`Markdown` in `core/src/syntax.rs` is exactly this, and is the built-in proof the
route is real.

The contract, in full: ranges index their own line, are sorted, never overlap, and
land on char boundaries. Break the last one and a debug build panics in GPUI's
text layout.

**`Highlighter` is `Sync`, so a cache needs a lock.** `prepare` highlights files
on every core it can find and shares one `&dyn Highlighter` between them, which
is where the bound comes from — it bought 6.3× on `md.diff`
([measurements](measurements.md#prepare-across-cores)) and it is the one thing
this trait asks of you that the others do not. `&self` was always the signature,
so an implementation that is a pure function of its arguments — which a grammar
and a query set are — satisfies it with no change. One that wants to memoize
across calls needs a `Mutex` or a `RwLock` around the cache and not a `Cell`.
Note what that means for a *blob* cache in particular: contention on one lock,
ten workers deep, can cost more than the highlighting it saves. Measure it before
keeping it.

## 3. A diff algorithm

Which lines correspond is a judgement, so it is a trait. An implementation returns
only the edit script — line numbers, context and hunk headers are
`differ::hunks`, shared by all of them, because that bookkeeping is identical and
a second copy of it is a hunk header that quietly disagrees with its lines.

```rust
struct TreeSitterDiff { /* parsers, a blob cache */ }

impl Differ for TreeSitterDiff {
    fn name(&self) -> &'static str { "tree-sitter" }

    fn diff(&self, path: &str, old: &[&str], new: &[&str]) -> Vec<Edit> {
        // sorted by old_start, non-overlapping, none empty, none adjacent
    }
}

host.differ.register(TreeSitterDiff::new());
host.differ.select("tree-sitter");            // for everything…
host.differ.route(&["json", "lock"], "myers"); // …or all but these
host.differ.context = 6;
```

Selection is by **name**, not by value, and that is the whole point: `[diff]
algorithm = "tree-sitter"` in `gitten.toml` reaches a registered implementation the
day it exists, and an unknown name reports the ones that do — from the registry,
so the message cannot go stale. `route` matches extensions or whole filenames the
way `Highlighters::route` does, and a later route wins.

`path` is in the signature for exactly this: a language-aware differ needs to know
what it is looking at. If you need the *blob* rather than the split lines,
acquisition is what would have to change; see
[decisions/0013](decisions/0013-differs-in-core-not-a-dependency.md).

The contract, in full: edits are sorted by `old_start`, never overlap, are never
empty, and no two are adjacent — two touching edits describe one change and must
be one. `verify` in `differ.rs`'s tests checks every clause of that and every
built-in is run through it. If your implementation is meant to be *minimal*, check
it against `git diff --minimal` with `git/examples/diffcheck.rs`; a minimal script
has exactly one length, so that is a real test and not a comparison.

**Four things you do not implement**, because they are shared and would compose
wrongly if they were not:

| | |
|---|---|
| `Whitespace` | how much whitespace must match. Normalised before your `diff` is called, per line and length-preserving, so you never see it |
| `differ::compact` | git's indent heuristic, sliding each change to a readable boundary |
| `differ::hunks` | context, line numbers, `@@` headers, the function-name suffix |
| `differ::moves` | blocks deleted here and added there, flagged on the line |

All four are knobs on `Differs` (`whitespace`, `indent_heuristic`, `context`,
`min_moved`) and all four apply to your implementation the day it is registered.
That is the shape to preserve: a `Differ` decides which lines correspond, and
nothing else.

## 4. A theme

```rust
let mut theme = Theme::dark();               // or light, or slate
theme.name = "solarized-ish".into();
theme.set_syntax(Kind::Comment, Style::fg(0x93a1a1).italic());
theme.diff.added_bg = 0x073642;
theme.min_contrast = 4.5;
theme.rebuild();                             // required after touching fields directly

host.themes.register(theme);                 // in the title-bar picker, and in `T`
host.select_theme("solarized-ish");          // and on screen now
```

Plain `0xRRGGBB` throughout, so the ANSI painter and the GPUI window read the same
one. Register and select are separate because they are different claims — adding
an option is usually what an extension meant, and it is the half that shows up in
the menu.

The registry is the only one on `Host` that holds no selection of its own: a
theme is data the config file *edits*, so `host.theme` is the answer and
`host.themes` is the catalogue. `gitten.toml` reaches both — `[theme] name` picks
the base, everything under it is applied on top, and the result is registered
under that name. Details, the contrast machinery and the ratios a second palette
has to hit: [theming.md](theming.md).

## 5. A font

```rust
host.font = Font {
    family: "Iosevka Term".into(),
    size: 15.0,
    monospaced: true,
    advance: 0.5,          // as a fraction of `size`
};
```

Type as data, the same way colour is: a family name the platform can match, and
three numbers. On macOS the family is the *typographic* one — what Font Book
groups under, so `JetBrainsMono Nerd Font Mono` rather than the `NFM` in its name
table.

Two fields are not decoration, and this is the reason the font is on `Host` rather
than a `const` in the window's startup code, where it was:

- **`monospaced`** decides whether Markdown tables get padded into a grid.
  Setting it true for a proportional face misaligns every table by a fraction of a
  glyph per cell; setting it false is a supported answer and leaves tables as
  their source.
- **`advance`** is one character's width as a fraction of `size`, used to guess
  which commit row is widest — `uniform_list` measures exactly one row to decide
  its scrollable width. A fraction rather than a pixel count so changing `size`
  cannot leave a stale width behind it, which is what happened before: an `8.4`
  with a comment naming the font it had been measured on.

Everything else derived from the face is derived, not restated:
`markdown::Metrics::for_font` builds the heading scale relative to `size` and caps
it at `ROW_H / 1.2`, so a larger body size gives up the top of the scale instead
of drawing outside its row.

## 6. How a file's diff is presented

```rust
pub trait Rows {
    fn claims(&self, path: &str) -> bool;
    fn len(&self) -> usize;
    fn build(&mut self, file: prepared::File);
    fn render(
        &self,
        index: usize,
        seg: usize,
        host: &Host,
        sel: Option<Selected>,
        state: RowState,
        shift: f32,
    ) -> AnyElement;
    fn width(&self, index: usize, seg: usize) -> usize;

    // Wrapping. Both default, so an implementation that ignores them is exactly
    // as long as it was — see 8.
    fn rows(&self, index: usize) -> usize { 1 }
    fn reflow(&mut self, width: f32, host: &Host, wrap: &dyn Wrap) -> bool { false }

    // Scrolling sideways. Defaults to "nothing hangs over the edge", which is
    // true of any presentation that wraps — see 8.
    fn overflow(&self, index: usize, seg: usize, width: f32, host: &Host) -> f32 { 0.0 }

    // Selection. Both default too: `hit` to `None`, which means "not
    // selectable" — see 11.
    fn hit(&self, index: usize, seg: usize, x: f32, host: &Host, shift: f32) -> Option<Hit> { None }
    fn selectable(&self, index: usize, part: u16) -> Option<&str> { None }

    fn report(&self) -> String { String::new() }
}
```

**`len` counts lines; `seg` says which row of one.** A wrapped line is *n* rows of
`ROW_H` and still one entry in `len`, so the two indices are not the same thing.
`seg` is 0 for everything that fits, which is nearly everything.

**`shift` is what makes a gutter stay put.** A row is always exactly as wide as
the viewport, so a line wider than the window is not scrolled *to* — it is drawn
`shift` pixels to the left inside the row, and clipped there. Draw the furniture
first and put the text in `scrolled(shift, …)`; ignore the argument and your
presentation simply does not scroll sideways, which is the right answer for one
that wraps. `overflow` is the other half: how far past the right edge your widest
row reaches, which is what the view bounds the offset by. The same two numbers the
terminal passes to `Pen::scroll`, for the same reason — see
[decisions/0023](decisions/0023-the-gutter-does-not-scroll.md).

**`state` is what the keyboard already knows about the row.** Whether it is the
row the cursor is on, whether the pane holding it holds the keyboard, whether
an armed question stands over its hunk, and whether the row is inside the hunk
the cursor is on — the extent a hunk verb acts on, which the view marks in the
gutter. One argument and not four bools, because
this trait is an extension's seam and a signature is not something a presentation
after the next should have to change twice.

```rust
Diff::with_renderers(files, host, vec![
    Box::new(TextRows::default()),       // [0] is the fallback; must claim everything
    Box::new(MarkdownRows::default()),   // the second built-in; claims *.md
    Box::new(ImageRows::new()),          // claims *.png, wins over both
]);
```

That pins one presentation with nothing to cycle to. The general form is a
[layout](#7-a-whole-diff-presentation), and `Layouts::builtin` builds the two
shipped ones through it, so the shipped configuration goes through the seam rather
than around it.

`MarkdownRows` is the worked example: it draws `.md` as the document instead of the
source, and it does it with no new trait, no new argument and no edit to
`TextRows` — which is the only test of a seam that counts. Read it before writing
a second one; the interesting parts are `Metrics`, and how little of it is
markdown. `SplitRows` is the second, and it is the one to read for a presentation
of the whole diff rather than of one kind of file.

**This is the one seam whose registry is not on `Host`,** and the reason is
structural rather than an oversight: a `Rows` implementation returns an
`AnyElement`, `Host` lives in `core`, and `core` never knows a UI exists. So the
registry is shell-side and `Host` carries only the *name* of the entry to open,
which is data. Panes are now the second shell-side registry: `panes::Panes`
registers a tenant under a stable name, replaces it in place under that name and
tracks logical focus. A compiled-in extension implements the object-safe `Pane`
adapter and enters through the same `register_pane` path as a built-in. The
registry stays out of `Host` because its values are GPUI views, while the focus
commands and bindings remain shared data.

A repository-backed pane also implements `Pane::refresh`. It returns two erased
closures: a `Send` load that owns every blocking read and a foreground apply that
owns the pane's GPUI entity. The payload between them is tenant-defined, not an
entry in `app::acquire::Data`; files, branches and third-party panes therefore do
not add cases to shell dispatch. Applies carry the target generation, so an old
load finishing late cannot replace newer data. Differ, highlighter and wrap
implementations are `Send + Sync` and their registries are cheap clones for this
reason: the configured extension implementation, not a rebuilt built-in
substitute, runs on the background load.

What arrives in `build` is already clipped, intraline-diffed and highlighted — see
[diff-pipeline.md](diff-pipeline.md). An implementation draws; it does not redo any
of that. It keeps its own row storage and answers `render`/`width` by index, which
is how the list holds 8 bytes per row instead of a box.

**The constraint to design around:** row height is fixed for the whole list,
because `uniform_list` is the only reason a 714k-row diff scrolls at all. You may
draw anything within `ROW_H`, but you cannot ask for more. A presentation that
genuinely needs variable height — a reflowed Markdown *preview*, a side-by-side
image diff — wants a pane of its own rather than a `Rows` implementation. That
plug point is `panes::Panes`; the tenant owns its layout while the registry owns
placement and focus.

What you *can* have is more rows. That is what wrapping is: a line too wide for
the window is drawn on several rows of `ROW_H` rather than on one tall one, which
is why it needed no change to this constraint. See [8](#8-where-a-line-breaks).

More fits inside `ROW_H` than it looks like. What `MarkdownRows` found:

- **Font size is a row property, not a run property.** GPUI's `HighlightStyle`
  carries colour, weight, slant, background, underline, strikethrough and fade,
  and is documented as *"a single font, uniformly sized and spaced text."* There
  is no size on a run. So a heading scales by `.text_size()` on the row and never
  within one — and the ceiling is `ROW_H / 1.2`, past which it clips into its
  neighbour.
- **Leave the row background alone.** In a diff it means added or removed, and
  that is the one thing a presentation may not spend. Group rows with a bar down
  their left edge instead.
- **Punctuation you draw yourself is furniture, not text.** A bullet glyph as part
  of the string becomes a run in the merge and takes the text's colour; as its own
  `div` it carries its own. It also keeps every text rewrite a pure deletion,
  which is what lets the range remapping stay one-directional.
- **Row count is not yours to change — within a column.** The gutter shows both
  line numbers and they have to keep adding up, so a blank line still costs a
  whole row. A test asserts `MarkdownRows` and `TextRows` produce the same count
  for the same file. A *second column* is a different claim, and `SplitRows` is
  the presentation that makes it: a removal and the addition that replaced it
  share a row, so it has strictly fewer rows than unified for the same diff.
- **Anything spanning rows is measured, not laid out.** A table's columns have to
  line up with the rows above and below, which no per-row API can express. Padding
  the text in a monospaced face gets it for free and keeps one `StyledText` per
  row; an element per cell would have cost the render path. If you need this,
  measure across the run first and rewrite each row exactly once — see the
  warning on `syntax::for_each_side` about why "exactly once" is load-bearing.

## 7. A whole-diff presentation

A [`Rows`](#6-how-a-files-diff-is-presented) implementation presents one kind of
file. A `Layout` is a named set of them: one way of presenting the whole diff, and
what `s` cycles.

```rust
let mut layouts = Layouts::builtin();          // unified, split
layouts.register("inline-words", |host| {
    vec![Box::new(InlineWordRows::new(&host.font))]
});

// and then, in gitten.toml:  [diff] layout = "inline-words"
```

`build` is a closure and not a `Vec`, because a layout has to be *rebuildable*:
switching re-runs the pipeline from stage 3 and hands each implementation its
files again, and a `Vec` that has already been consumed cannot be handed anything.
It takes the `Host` because a presentation is entitled to depend on the font —
`MarkdownRows` derives its whole heading scale from it.

`renderers[0]` is the fallback for that layout and must claim every path. `split`
has exactly one entry for that reason: `SplitRows` claims everything, because it
is a presentation of the diff rather than of `.md`.

Registering a name twice replaces it, so `unified` can be corrected rather than
only added to. An unknown `[diff] layout` opens the first entry and says so —
falling back rather than failing, because the file is live-reloaded and a typo must
not leave you with no diff.

**A registered layout appears in the settings window with no further work**, and
so does a registered algorithm. That is the property to preserve: the settings
rows are built from the registries and the current index, so a
seam with a registry gets a row for free. If a new seam needs a row written for
it by hand, the seam is the wrong shape — see
[decisions/0015](decisions/0015-title-bar-controls-are-hand-rolled.md).

Two things to know before writing one:

- **The alignment is `core`'s, not yours.** `align::align` decides which removal
  sits opposite which addition, and it is the same function `replace_pairs` is
  built on. Pair differently and you will draw a removal beside an addition whose
  changed words were computed against another line — highlighted fragments
  corresponding to nothing on screen.
- **Switching costs a `prepare`.** 8 ms typically, 247 ms on the pathological
  fixture. That is the price of a keystroke and it is paid to keep the memory
  cost off the load path; see
  [decisions/0014](decisions/0014-layouts-are-a-registry.md).

## 8. Where a line breaks

```rust
pub trait Wrap {
    fn name(&self) -> &'static str;
    fn breaks_lines(&self) -> bool { true }
    fn breaks(&self, text: &str, cols: usize, out: &mut Vec<Break>);
}
```

```rust
host.wrap.register(Sentence);       // and then: [diff] wrap = "sentence"
host.wrap.select("sentence");       // or pick it in the title bar, or press `w`
```

Three built-ins: `word` (selected), `char`, and `off` — which is an *entry in the
registry* and not a flag beside it, because the pickers are a pure function of a
registry and that is what puts it in the menu for free.

An implementation is a pure function of one line and a column budget. No theme, no
font, no view: a break point is a property of the text, the frontend has already
turned pixels into columns by the time this is called, and that is what lets the
same three serve the window, the ANSI `paint` example and a test.

**Everything except the break points is shared.** `wrap::Wrapped` turns them into
the range partition, validates them, holds them flat and answers by index — so an
implementation cannot produce a range that points past its line, and its bugs are
counted and reported on the overlay rather than crashing the app.

Two obvious ones that do not exist yet and should: a code-aware wrap that breaks
after `,` and `(` the way a formatter does, and one that keeps a continuation
aligned under the opening bracket. Both are `breaks` and nothing else.

### What a presentation owes it

The two `Rows` methods in [6](#6-how-a-files-diff-is-presented), and they are six
lines. `TextRows` is the whole of it:

```rust
fn rows(&self, index: usize) -> usize {
    self.wrapped.rows(index)
}

fn reflow(&mut self, width: f32, host: &Host, wrap: &dyn Wrap) -> bool {
    let cols = columns(width, TEXT_CHROME, host.font.size, host);
    if cols == self.cols && wrap.name() == self.wrap {
        return false;      // a resize that crossed no character boundary
    }
    self.cols = cols;
    self.wrap = wrap.name();
    if !wrap.breaks_lines() {
        let broken = self.wrapped.total() > self.wrapped.lines();
        self.wrapped = Wrapped::default();
        return broken;     // nothing to scan: an unbroken table is the empty one
    }
    self.wrapped = Wrapped::build(self.rows.iter().map(|r| (wrappable(r), cols)), wrap);
    true
}
```

**You are told the width even when the wrap breaks nothing**, and the cheap path
is yours. It has to be: with wrapping off the width is still what decides how wide
a side-by-side column is, how long a Markdown rule is and how far there is to
scroll, and a presentation the view stopped calling answers all three from the
window it had two resizes ago.

Three things about that are the whole design:

- **You own the pixels-to-columns conversion**, because you own what is drawn
  around the text. `TEXT_CHROME` is two gutters, a sign column and the padding;
  `SplitRows` halves what is left because it has two columns; `MarkdownRows`
  computes a budget *per row*, because a bullet, three levels of indent and an
  18px heading all cost characters. That is why `Wrapped::build` takes the budget
  per line rather than once.
- **Return whether the row count moved.** This runs on every frame of a resize
  drag, and `false` is what makes all but one of those frames a float comparison.
- **A budget of 0 means "never break this line."** What a Markdown table row
  asks for: its grid lines up character by character with the rows above and
  below, and a break shears it.

Then `render` and `width` are handed `seg` and ask `Wrapped` for the byte range.
`runs` takes that range and clips the tokens and spans into it, so nothing is
re-derived and nothing extra is allocated per frame.

**Ignoring all of this is a supported answer**, and there is a test asserting it:
an implementation written before wrapping existed keeps one row per line and
behaves identically. It is also the weakest point of the seam — see
[decisions/0017](decisions/0017-wrapping-is-more-rows-not-taller-ones.md) for why
wrapping cannot happen before `build` and hand it to everybody free.

## 9. The same presentation, in the terminal

`gitten-tui` has the same two registries — a `Rows` trait claimed per path and a
`Layouts` that `s` cycles — and the split between them and `core` is where the
extension story got sharper.

The half of a presentation that has nothing to do with a UI is now a trait in
`core`:

```rust
pub trait Present {          // gitten_core::rows
    fn claims(&self, path: &str) -> bool;
    fn len(&self) -> usize;
    fn build(&mut self, file: prepared::File);
    fn rows(&self, index: usize) -> usize;              // defaulted to 1
    fn width(&self, index: usize, seg: usize) -> usize; // defaulted to 0
    fn files(&self) -> &[Entry];                        // defaulted to none
}
```

A frontend's trait is that plus a `render`, and `render`'s return type is the only
reason the frontend's trait exists at all — an `AnyElement`, a row of cells, a
JSON payload. So the whole of the terminal's built-in unified presentation is:

```rust
#[derive(Default)]
pub struct TextRows { flat: Flat, digits: usize }

impl Present for TextRows {
    fn claims(&self, _: &str) -> bool { true }
    fn len(&self) -> usize { self.flat.len() }
    fn build(&mut self, f: File) { self.flat.push(f); /* …widest number */ }
    fn rows(&self, i: usize) -> usize { self.flat.visual_rows(i) }
    fn width(&self, i: usize, seg: usize) -> usize { screen::width(self.flat.piece(i, seg)) }
    fn files(&self) -> &[Entry] { self.flat.files() }
}

impl Rows for TextRows {
    fn reflow(&mut self, cols: usize, _: &Host, w: &dyn Wrap) -> bool {
        self.flat.reflow(self.budget(cols), w)      // the whole of what it owes wrapping
    }
    fn render(&self, i: usize, seg: usize, at: &Frame, pen: &mut Pen, out: &mut Vec<Run>) { … }
}
```

`Flat` is doing the work: the rows, the wrap index, the reflow early-out, the
`n moved · k invalid breaks` report. A presentation that holds one gets all of it,
which is what makes an extension's `render` the only thing it has to think about.

Two differences from the window's seam, and only two. `reflow` takes **columns**,
because a terminal has no pixels — the implementation still owns the conversion to
a text budget, because it owns the furniture it draws around the text. And
`render` is handed a `&mut Vec<Run>` scratch buffer it must not allocate,
because a frame is 50 rows and a scroll is a frame per keypress.

### The graph's alphabet

`commits::Glyphs` is a struct of `char`s, not literals in a `match`:

```rust
Commits::with_glyphs(commits, Glyphs::ascii())   // git --graph's own set
```

Nine characters — the vertical, the two dots, the crossing, the run and the four
corners. A terminal without box drawing, a Nerd Font set and a
one-column-per-lane experiment are all constructors, and none of them touch
`paint`.

## 10. A key, and a command

`core::command`, and the shape is the whole point: **a key is data and a command
is a name.** Nothing in the chain is a function pointer, which is what lets
`gitten.toml` hold it and a settings panel rewrite it.

```rust
host.commands.register("blame.toggle", "show blame beside the diff");
host.keys.bind("diff", "b", "blame.toggle")?;
```

Two lines, and: `b` works in a diff, `?` lists it with its description, and
`gitten config` writes it back out. A client that does not know what
`blame.toggle` is treats it as an unbound key, which is the honest answer.

The registry is validated *against itself* — `apply_keys` refuses a binding whose
command is not registered — so a typo is named and a key is never silently bound
to nothing. That is the same trick `[diff] algorithm` plays against `Differs`.

Two things it will not do, both because the alternative needs a clock `core` does
not have:

- **A prefix is refused.** Binding `g g` when `g` exists, or the other way round,
  is an error and the binding is not added — so the map is never in a state that
  cannot resolve without a timeout.
- **Shift on a character is dropped.** Every platform reports `Shift-a` as `A`; a
  binding on `shift-a` would never fire and one written both ways would fire
  twice. `Key::new` enforces it, so no client can get it wrong.

What a client writes is a translation from its own platform's event to
`command::Key` — `gitten-tui`'s is `term.rs`, the only file in that crate
that imports `crossterm`; a window's is its own translation over its platform's
keystrokes. See [clients.md](clients.md).

**A name is also how a command reaches the repository.** The window's dispatch
hands each command to its panes together with `Writes` — the retained `Handle`
and the same job submitter a built-in verb uses. An extension registers a
name, binds a key, and stages through exactly what `files.stage` does: an
`app::verbs::Write` job, a generation bump, the re-acquire wave. A test drives
an extension command through that slot; if a built-in verb cannot be reached
that way, the seam is broken.

### One executor for repository verbs

`gitten_app::session::Session` is the client seam for every repository verb.
It extends `act::Client` (what is selected, how a sentence reaches the reader,
how a job is queued, the standing operation and bisection) and adds one
capability accessor per pane — `as_files`, `as_branches`, `as_history`,
`as_stashes`, `as_remotes`, `as_tags`, `as_worktrees`, `as_reflog`,
`as_patch`. A client returns `Some(self)` for the panes it has, whether or not
the keyboard is on them; `None` leaves that pane's verbs absent from its
availability.

`gitten_app::dispatch` owns the one table, `VERBS`: command name, capability,
lifecycle/bisect `Gate`, fixture refusal sentence and the shared `act`
function each verb runs. `dispatch(session, name)` returns `Dispatched::Ran`
for a table verb (or `NotMine`), after checking the capability and calling the
same function every client calls. `available(session, has_repo)` builds the
table slice of a client's `Availability` from the same rows and gates;
clients merge it with their own chrome via `dispatch::merge`. The window and
terminal both implement `Session`, so a command resolves to one
implementation and one guard order — a standing rebase refuses a reset from
the shared `history_repo` sentence, not a copy of it.

Prompt commands stay in the client because the field is client UI: accepting
`files.commit` or `branches.new` calls the shared `act` verb with the typed
text. A new client implements `Session` (and `Client`) and gets the keyed
repository verbs — `files.stage`, `commits.reset-hard`, `stashes.apply`,
`operation.abort` and the rest — with the same gates and sentences as the
window and terminal; it supplies only its own focus check, selection getters
and prompts.

## 11. A selection your presentation takes part in

```rust
/// Where a click landed inside a row. `core::select`, because two doors ask it.
pub struct Hit { pub part: u16, pub off: usize }

// the window, in pixels:
fn hit(&self, index: usize, seg: usize, x: f32, host: &Host, shift: f32) -> Option<Hit>;
// gitten-tui, in columns:
fn hit(&self, index: usize, seg: usize, col: usize, shift: usize) -> Option<Hit>;

fn selectable(&self, index: usize, part: u16) -> Option<&str>;
```

Two signatures and one seam: the unit is the client's — a pixel there, a cell here
— and everything the answer feeds is shared. `x` is measured from the left edge of
the *window* in both, and `shift` is how far the text has been scrolled under the
furniture, so the arithmetic is the same sentence twice:
`(x - chrome).max(0) + shift`. The `max` before the shift and not after, or a
click on a line number lands on a byte that scrolled out of the window.

Two methods, and everything else about a selection is `core::select`: which rows
lie between two carets, which bytes of each, what survives a reflow, where a word
ends for a double-click, and what the whole thing is as a string. See
[decisions/0018](decisions/0018-selection-is-a-model-not-a-text-element.md).

**`off` is a byte offset into the *logical* row's text**, not the visual row's, so
a caret on the third row of a wrapped line is the same kind of thing as one on a
line that fits. Rebase it: `wrapped.range(index, seg, text).start + column_at(..)`.
Getting this wrong selects from the start of the line every time somebody clicks a
wrapped one.

**`part` is which of the row's texts.** Almost always one, so almost always 0.
`SplitRows` has two — the old side and the new — and a selection is fixed to the
one its anchor landed in, so a drag never crosses the divider. Parts are laid out
left to right, which is the only thing the view assumes about them.

**`None` from `selectable` is a hole, not an empty line.** A copy skips the row
entirely, which is what makes dragging down one column of a two-column diff paste
that file with the gaps closed rather than a blank line per lone change.

**`hit` returning `None` means the whole presentation is not selectable**, and that
is the default — so an implementation written before any of this compiles and
behaves exactly as it did. Opting in is the two methods above and reading `sel` in
`render`; all three built-ins do it in about fifteen lines each, and
`MarkdownRows` is the one to read because its text starts at a different x on
every row.

Painting it is one more layer in the run merge, not an overlay:

```rust
StyledText::new(piece).with_highlights(runs(
    at, tokens, spans, theme, kind, moved,
    selected(sel, /* part */ 0, text.len()),   // <- the byte range, clamped
))
```

`column_at`, `header_hit` and `selected` are shared helpers in `views::diff`, for
the same reason `file_header` is: a header's text starts at the page padding
whoever owns the lines beneath it, and three presentations working that out
separately is three places for the caret to be a gutter's width off. The terminal
has the same three under the same names in `gitten_tui::rows`, measured in columns
— `col_at`, `header_hit`, `selected_text` — and its painting is a background on a
run rather than a highlight on a `StyledText`:

```rust
text_run(line, span, theme, row_ink, at.shift, at.part(0), pen, out);
```

## 12. A settings row

The settings screen is a client of a registry, not a list written into
one: `gitten_app::settings::Registry` holds a definition per knob —
where it sits, its label and one-line description, how to read and
write its value on the `Host`, and where in `gitten.toml` it is saved.
`build` spells the rows from the live host, and `apply` validates a new
value against the row's own kind (a choice must be a registered name, a
number inside its band), writes the host, and saves the key back through
`config::save_setting`, in place. Choosing is doing, and the file is the
new default.

```rust
registry.register(Def {
    section: "general", section_title: "General", section_desc: "how the window behaves",
    id: "example_toggle", label: "Example toggle", desc: "a knob an extension brought",
    kind: |_, _| Kind::Toggle,
    get: |h| Value::Bool(h.my_flag),
    set: |h, v| { h.my_flag = v.as_bool().ok_or("want a bool")?; Ok(()) },
    save: ("view", "my_flag"),
    off: None,   // Some(reason) draws the row dimmed, with its reason stated
});
```

Registering an `id` that exists replaces its definition, as everywhere
here; naming a new section opens it after the built-ins. Two things a
contributed row gets for free, and should not reimplement: its choices
may come from a registry read at build time (a differ's names, a theme
catalogue), so an extension that registers an *implementation* gets its
settings row with no second registration; and a row that cannot be
touched in this client carries its reason (`off`), stated in the panel
rather than hidden — a layout row in a window with one presentation,
a terminal-only copy row in a window. The swap test is in
`app/src/settings.rs`: a knob no built-in knows, registered from
outside `Registry::builtin`, appears in `build` and rides the same
apply-and-persist path to `gitten.toml`.

This is a compiled-in seam like the others on this page: the registry
lives in `gitten-app`, a client builds it in its launch path and holds
it beside the `Host`, and the desktop's Settings screen is its first
drawing. A client with no settings screen never builds it.

## 13. A reading guide for Review

Choosing ✦ Topic sends a prompt and the branch diff to a command on stdin.
The command runs in the working tree. It sees paths and counts for every file,
plus up to about 60 KB of hunk headers and changed lines. Generated files
contribute counts only. Choose a command you trust with this source.

```toml
[review]
topics = ["claude", "-p", "--model", "sonnet"]
```

The list is an executable and its arguments. Try `["codex", "exec", "-"]`,
`["pi", "-p"]` or `["sh", "/path/to/guide.sh"]`. An empty list disables Topic.
Print one block per idea on stdout, in reading order.

```text
## File search
why: Let readers find a file by part of its name.
src/search.rs
tests/search.rs
```

The first block naming a file gets all its hunks. Unlisted files follow in
“Not in a topic”. Successful answers live under `<git-dir>/gitten/topics/`,
keyed by the diff. Remove the matching answer to rerun a different command
on the same diff.

### AI notes in Review

The guide above only groups hunks. The notes command goes further: it
leaves short notes anchored to a file and a new-side line range in the
branch diff, each with a kind — `clarify` (needs the author's answer),
`explain` (context the diff does not carry), `decision` (a choice was
made here) or `finding` (a possible bug). Each note opens an inline thread after the
last wrapped row of its range. Prefix the path with `old:` for removed
lines, for example `## finding old:core/src/notes.rs:41-44`. Unqualified ranges
use new lines, with an old-side fallback for pure deletions.

```toml
[review]
notes = ["claude", "-p", "--model", "sonnet"]
ask = ["claude", "-p", "--model", "sonnet"]
```

Each Ask or reply starts a fresh process. It reads the anchor, source,
surrounding hunk and complete conversation from stdin and answers the last
message in Markdown on stdout. Set `ask = []` to disable replies independently.
Conversations live under `<git-dir>/gitten/threads/` by branch and base.
On reload, matching source lines move the anchor. Missing lines leave
the conversation marked Outdated.

An empty list disables notes. The command reads one prompt on stdin —
the diff with new-side line numbers — and prints one block per note:

```text
## finding src/auth.rs:41-44
The token is checked before the expiry is, so an expired token still
reaches the handler.
```

Answers are cached under `<git-dir>/gitten/notes/`, keyed by the same
diff fingerprint as Topics; the rail's Regenerate asks again instead of
reading the cache. A new answer replaces the notes nobody touched and
keeps every thread the reader engaged with: one with a reply, resolved,
added to the review, or with an ask running or a reply half typed. A
fresh note that repeats a kept thread (same file, side and kind,
overlapping lines) is dropped, so regenerating never stacks a second copy
of a note beside the one being discussed. A block that does not parse — an unknown kind, an
anchor with no line, no body — is dropped and the rest kept, and an
answer that parses to nothing is not cached, because malformed prose is
not a verdict that the diff has nothing to say.

Notes have their **own command** rather than sharing Topics', and the
split is deliberate. The two prompts ask different questions in
different formats, they are triggered differently (choosing Topic asks
for a guide; the ✦ Notes button asks for notes), and their caches live
and die apart — a regenerated guide must not invalidate notes, nor the
reverse. Separate keys also let a reader pin a cheap or fast command to
one job and a thorough one to the other without either knowing about the
other. What they share is the runner: both go through the one
spawn/timeout/error path in `gitten-app`, and both prompts are pure
functions in `core` (`topics`, `notes`).

### AI commit messages on Changes

The draft rail's ✦ asks a command for a message for the staged side:

```toml
[commit]
generate = ["claude", "-p", "--model", "sonnet"]
```

An empty list disables it, and the button then draws dimmed with that
reason stated. The prompt carries the staged diff and the repository's
recent subjects as style examples, and its default follows this
repository's own style — a lowercase `area: sentence` subject. The
command answers:

```text
title: review: group hunks by topic
body: Readers had to scan one pile; the topic view groups it by intent.
```

The title fills the draft's title field and the body its body field —
unless text was typed while the command ran, in which case the answer
waits beside the draft as a suggestion to Use or Dismiss, because a
generated message never overwrites typing it did not see. A failure is
shown in the draft rail with a Retry, never swallowed. There is no
cache: the index moves under the reader's hands, and a cached answer
would describe a staging that no longer exists. The keyboard door is
`files.generate-commit-message` (`ctrl-g` in the files mode, chosen
because the draft fields hold the keyboard while being typed in).

## 14. A forge

A forge is what a remote's host is called and what it publishes: whether
it recognises a remote URL, what its pull/merge request links look like,
the noun for such a request there, and where the request's head can be
fetched from. The seam is a trait in `core::forge`:

```rust
pub trait Forge: Send + Sync {
    fn name(&self) -> &'static str;                 // "GitHub"
    fn recognizes(&self, url: &str) -> bool;        // ssh and https alike
    fn repo_of(&self, url: &str) -> Option<(String, String)>;  // owner, repo
    fn parse_link(&self, link: &str) -> Option<Ref>;            // owner/repo + number
    fn noun(&self) -> &'static str;                 // "pull request"
    fn head_ref(&self, number: u32) -> Option<String>;         // None: publishes none
}

let mut host = Host::new();
host.forges.register(MyForge);   // beside GitHub, GitLab and Bitbucket
```

The registry is on `Host` (`host.forges`), and registering under a
built-in's name replaces it. Matching a picker filter to a request — `#123` against the first recognised remote (`origin` preferred), or a
pasted link against the remote naming the same owner/repo — is
`Forges::pull_request` in core, shared by every client; fetching the
head ref is `fetch_refspec` in `gitten-git`, force-updating it into
`pr/N`. `repo_of`'s default and the `split_url`/`owner_repo` helpers in
the module cover the URL spellings every forge shares.

The worked example is the swap test in `core/src/forge.rs`: a Gitea-like
forge nobody built in registers over a custom host and answers
`#3` and its `/pulls/N` links like a built-in. Bitbucket is the other
example that matters: it parses links but its `head_ref` is `None`, so
its row draws disabled with `no_head_reason` — "Bitbucket publishes no
pull request refs — open its branch" — instead of failing after a click.

## 15. An agent

An agent is what an AI message's author resolves to: a stable `id`, the
display `name`, and the executable names that identify it — data, in
`core/src/agent.rs`:

```rust
pub struct Agent {
    pub id: String,
    pub name: String,
    pub executables: Vec<String>,
}

let mut host = Host::new();
host.agents.register(Agent::new("aider", "Aider", &["aider"]));
let who = host.agents.resolve(&host.ask);   // an Identity: id + name
```

The registry is on `Host` (`host.agents`), registering under an id
replaces it, and `resolve` matches the *file name* of the command's first
word, case aside — `/opt/homebrew/bin/claude` is Claude — looking through
a generic launcher (`sh`, `env`, `npx`, …: data beside the built-ins, not
a match arm) for the first word naming a known agent. An unknown command
resolves to itself: its file name as the name, an empty id, which is how
a client knows to draw its generic mark. The mark itself is the client's
— core hands over the id, the window maps id to logo — because a logo is
drawing, and drawing is what a client is. `codex` and `chatgpt` are two
entries, not one with two names: they are different commands a reader
chose between, and registering one must not replace the other; the window
draws the OpenAI mark for both ids.

`gitten.toml` reaches the registry the way it reaches the other data
seams, one table per agent:

```toml
[[agents]]
id = "aider"
name = "Aider"
executables = ["aider"]   # optional; defaults to the id
```

A table under a built-in's id corrects it. The worked example is the swap
test in `core/src/agent.rs`: an agent nobody built in registers and
resolves, launcher and all, like a built-in, and registering under its
own id again corrects it rather than doubling it.

## What a new seam owes

If you are adding one, match what the existing four do:

1. **A trait or a data structure, not a match arm.** The test is whether a second
   implementation can exist without editing the first.
2. **A registration point on `Host`**, or on something reachable from it.
3. **A default that claims everything**, so behaviour with nothing registered is
   the shipped behaviour.
4. **A test that swaps it.** `Highlighters` has one per routing rule; `Rows` has
   two; `Differs` has `an_algorithm_can_be_added_selected_and_routed` and a config
   test that reaches a registered one by name; `Layouts` has
   `a_registered_presentation_is_cycled_to_like_a_built_in`; `Theme` has the
   field-by-field rewrite. Counts go stale, so grep for the swap rather than
   trusting this line.
5. **A line in `AGENTS.md`** if it changes the philosophy, and a page here if it
   does not.
6. **Reachable from a client's `main` without that client being special.**
   `gitten_app::Startup` hands back the `Host`; if a seam needs something else,
   it is not a seam three clients can use.
