# Blobs: seeing what has no lines

A file in a diff is two lists of lines. A PNG, a PDF and a tarball have none —
git calls them binary and stops — so a viewer that only knows how to diff has
nothing to draw. This is the road those bytes take instead.

```
  1  classify   core::blob::Kind::of          what the first 8000 bytes are
  2  acquire    Repo::blob_pair               one raw record + one cat-file --batch
                 a cap is checked from the header's size, before any body
  3  decode     rune::ImageCache, PdfPreview  on the worker that read the bytes
                 app::blobs::Rasterizer       a PDF where Rune draws none
  4  draw       desktop/src/media.rs          pictures side by side, or one line
```

Stages 1–3 run on a read thread, and only for a card on screen whose file came
back with **no hunks**. A text diff pays nothing: no process, no lookup, no
branch on the render path.

## 1. What the bytes are

`Kind::of` reads magic bytes: PNG, JPEG, GIF, WebP (the `RIFF`/`WEBP` pair, not
the `RIFF`), BMP, ICO, TIFF, PDF (a scan for `%PDF-`, because the format allows
a prologue), SVG (the *root element* — an HTML page with an inline `<svg>` is a
page), text (no NUL and valid UTF-8) and `Opaque` for the rest.

The extension is not consulted to say what a file *is*. `logo.png` holding a JPEG is what renaming a
`.gif` produces, and a viewer that trusts the name draws nothing where it could
have drawn a picture. The classification is a pure function of the bytes, which
is why it is in `core` and not in the window: the terminal will want to say the
same thing about the same file. `Kind::claimed` does guess from the name, for
one thing: how tall a card is until its file has been read.

## 2. The read, and its cap

`Repo::blob_pair(source, path, cap)` runs the same record the line-shaped
reads use, per source: a bare revision (`Commit`, `Stash`, a revspec naming
one) is `git show` so a merge answers and a commit's sides are parent →
commit — never the worktree the file may have moved on to — a range is `git
diff`, the aggregate is `HEAD` → worktree, and a rename, an unborn branch,
an untracked file and a conflict are all the same problem they are
everywhere else. Bodies come through **one** `cat-file --batch`. One process
for the pair, whatever the pair is, for the reason the diff reader gives: a
fork per file is a second before any work happens.

Three things about the cap, and all of them are the point of it:

- **It is spent before the body is read.** `cat-file --batch` reports each
  object's size in its header, so a 2 GB video is refused from twelve bytes of
  answer. What that costs is a *drain* — git is already writing the body into
  the pipe, and closing our end mid-body is a git killed by `SIGPIPE` reported
  as a failure for a file that is merely large — so the bytes are read and
  thrown away in 64 KB chunks, on the one path where somebody asked for a file
  they were about to be warned about.
- **A working-tree side is a regular file or it is nothing.** `metadata`
  follows links, so a symlink to a device (`len` 0, a read that never ends)
  or a fifo (a read that never starts) is `Absent`, not a hang of the one job
  thread every later write shares. A link to an ordinary file still reads the
  file it names.
- **The read is capped too, not just the stat.** A file that grows past the
  limit between the two is refused, not loaded whole — and the refusal's size
  is re-stat'ed on the open descriptor, so the number reported is the file
  that is.

`TooBig` is a distinct answer from `Absent`, and it carries the size. Conflating
them says *the file was added* about a video.

## 3. A PDF's page

On a Mac the page is the system's own, through Rune's `PdfPreview`: any page, and
how many there are, with no process at all. Everywhere else it comes out of
whichever tool the machine has, because `pdfium`, `mupdf` and `poppler` are C or
C++ and the dependency rule is not worth a document viewer:

| tool | shape | why this one |
|---|---|---|
| `pdftoppm` | prefix output | poppler's own; the reference page |
| `mutool` | stdin → stdout | mupdf; same quality, one pipe |
| `gs` | stdin → stdout | everywhere, slower |
| `qlmanage` | directory thumbnail | every Mac has it; a *thumbnail*, so the page is fitted into a square at the width asked for |

Found **by name on the user's `PATH`** (`gitten_git::programs`), never by `cfg(target_os)` — plans/003's rule for
external tools, and the reason a Mac with poppler installed gets poppler's page
rather than Quick Look's. The probe runs once per process and caches its answer.
No tool at all is not a failure: the card says what the file is and how big.

That raster is made **once per document per page, at a fixed width** (`PAGE_PX`,
1400) — and **once per side**. A raster that depended on the
pane's width would be re-made on every resize, and a resize is a frame; a fixed
one is re-sampled by the platform instead, which is free.

The answer is bounded the way the document was (`OUT_CAP`, 64 MB): the pipe is
drained to the end so the child can always exit, but only the cap is kept — a
page-sized answer that overflows it is a document attacking its reader, refused
rather than held. And the path-shaped half writes to a name nobody could have
planted: a per-process counter behind the pid, created with `create_new`, so a
shared `/tmp` cannot turn a scratch write into a write through somebody's link.

**Every tool runs under a deadline** (`PAGE_TIMEOUT`, 20 s), and it is not a
performance budget — it is liveness. These are system services and command-line
tools invoked on a client's job thread, and a job queue is single-threaded: a
renderer that does not return takes every later write in the process with it.
This is not hypothetical. Quick Look on a document it cannot parse **does not
exit**, measured on the development machine — the first version of this code sat
in `qlmanage` until the test suite was killed by hand. A renderer past its
deadline is killed and the failure says so, which is a different sentence from a
renderer that answered with nothing.

## 4. The store, and the identity everything is keyed on

A blob never changes, so its identity is its content: the OID where git gave one
and a fast hash of the bytes where it did not (a working-tree side is nowhere
but disk). Two things fall out of that, and both are wanted:

- the same picture at two revisions is one entry, one decode and one texture;
- a file rewritten between two loads **cannot** be served from the previous
  answer — the key it was stored under no longer exists. A path-keyed cache gets
  this wrong and shows a stale picture, which is the kind of bug that looks like
  the app forgetting to refresh.

The store is bounded in **bytes** (64 MB), not entries: one video and one favicon
are not the same memory. Eviction is insertion order, because a viewer's working
set is the file under the cursor and the one it came from — the interesting
question is whether the *last* few are here, and an LRU's bookkeeping costs more
than it saves on a list this short.

A key contains **no colon**. A frontend hands it to a renderer's asset system as
a path, and every such system treats a string with a scheme as a URL — `blob:abc`
is not a blob, it is a fetch. `blob-<oid>` and `content-<hash>-<len>` say the same
thing and mean nothing to a URI parser.

The desktop does not hold bytes at all: it keeps the decoded pictures of the 48
files drawn last (`media::KEPT`) and, for the rest, only the shape they had, so
no card changes height when its picture is let go.

## 5. Drawing them, in the window

Every screen that shows a file's card owns a `media::Media`: Changes and its
stashes, History, Review. A card asks for its file **as it is drawn**, so what is
never scrolled to is never read. Four files are read at a time, newest request
first, and a fast scroll drops the oldest of what waits.

- **Both sides at once**, Before and After, each with its size in pixels and in
  bytes. One picture where only one side exists or the two are the same bytes.
- **A picture is never drawn above its own size**, and never taller than
  `PICTURE_H`. A small SVG is the exception: it has no pixels to be true to, and
  a 24-point icon cannot be judged at 24 points.
- **The squares behind it** are half-clear ink over the card, so what is
  transparent can be told from what is dark on any theme.
- **An SVG is text**, so it opens as a diff with the Source / Rendered switch
  Markdown has. In Review it stays source: a card there is one hunk, not a file.
- **A PDF turns both sides together.** A page only one side has says so.
- **Anything else is one line**: what it is and its two sizes.

A source whose content can move under the same name (the index, the disk, a range
ending at `HEAD`) is read again when the screen reloads. The old picture stays up
until the new one lands.

### Open

`Open` hands the file to the system's application for it. The file came out of a
repository, and for a script or an installer "open" means *run*, so only the
extensions in `core::blob::opens_as_document` get it. Any other file on disk gets
`Open folder`, which shows it and runs nothing; any other file in a commit gets no
button. A commit's file is copied to a fresh private directory first, read-only,
because saving over the copy would change nothing.

## What this costs

Measured on the development machine, release, against a scratch repository with
a modified file in it — the shape a selection makes:

| | |
|---|---|
| a 200 KB PNG, `blob_pair` | **14.5 ms** |
| a 5 MB binary, `blob_pair` | **19.2 ms** |
| a PDF's first page, Quick Look | **166 ms** |

The two reads are that close because the cost is **git's two process spawns** —
one `git diff --raw` for the object ids, one `cat-file --batch` for the bodies —
and not the bytes: twenty-five times the content costs a third more time. A
*second* visit to a picture still held is no process at all.

Reproduce: `git/examples/blobtime.rs` (release) over a scratch repository with a
binary file modified on disk, or `time qlmanage -t -s 1600 -o DIR FILE.pdf`.

A blob over the cap is refused with a number.

## Gaps, named

- **No video and no Office documents.** They are one line and an Open button.
- **TIFF is named and not drawn**: nothing in Rune decodes it.
- **The binary *test* is still the whole-file read.** A large binary selected
  for the first time is read by the diff read before this one sees it; git's own
  `core.bigFileThreshold` rule is the fix, and it belongs to acquisition.
- **No zoom, no swipe, no onion skin.** Side by side is the honest first cut.
