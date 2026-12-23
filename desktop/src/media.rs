//! What stands in a file's card when there is no text to compare: the
//! pictures or PDF pages it was and is, or the size of what it holds.
//!
//! A card asks for its file as it is drawn ([`Media::view`]), so only what is
//! near the viewport is ever read. The bytes come through the repository on a
//! worker and are decoded there too; the frame that shows them only draws.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::blobs::Rasterizer;
use gitten_core::blob::{self, Blob, Kind};
use gitten_core::source::DiffSource;
use gitten_core::status::PathBytes;
use gitten_git::Repo;
use rune::{El, Image, ImageCache, PdfPreview, Pixels, Tx, col, el, row};

use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button};

/// The largest file read to be shown; past it a card says how big it is.
const CAP: u64 = 64 << 20;
/// Files being read at one time, and waiting to be. A fast scroll asks for
/// more than anyone will look at, and the oldest of those are let go.
const AT_ONCE: usize = 4;
const WAITING: usize = 32;
/// Files whose pictures are kept once nothing on screen draws them.
const KEPT: usize = 48;
/// The longest side a picture is decoded to, in points at two pixels each.
const DECODED: f32 = 800.0;
/// The same for a PDF's page, in pixels.
const PAGE_PX: u32 = 1800;

/// One file, on the two sides of one change.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Of {
    source: DiffSource,
    path: PathBytes,
}

impl Of {
    pub fn new(source: DiffSource, path: PathBytes) -> Of {
        // A stash is its commit. Its place on the stack moves.
        let source = match source {
            DiffSource::Stash { commit, .. } => DiffSource::Stash { index: 0, commit },
            other => other,
        };
        Of { source, path }
    }

    /// The file a diff of many names, a renamed one by what it is called now.
    pub fn named(source: DiffSource, label: &PathBytes) -> Of {
        let path = match label.to_string_lossy() {
            Cow::Borrowed(text) => gitten_core::review::split_rename_path(text)
                .map_or_else(|| label.clone(), |(_, new)| PathBytes::from(new)),
            // Bytes that are no text are no label either.
            Cow::Owned(_) => label.clone(),
        };
        Of::new(source, path)
    }

    /// Whether what it holds can change under the same name.
    fn moves(&self) -> bool {
        !matches!(
            self.source,
            DiffSource::Commit { .. } | DiffSource::Stash { .. }
        )
    }

    /// Whether the file on disk is the newer side.
    fn on_disk(&self) -> bool {
        matches!(
            self.source,
            DiffSource::Staged { .. }
                | DiffSource::Unstaged { .. }
                | DiffSource::Untracked { .. }
                | DiffSource::Conflict { .. }
        )
    }
}

/// Whether a file with a text diff can be looked at too.
pub fn drawable(path: &str) -> bool {
    Kind::claimed(path) == Some(Kind::Svg)
}

/// A picture, and the points it takes where there is width for it.
struct Picture {
    /// `None` once it was let go to make room.
    image: Option<Image>,
    natural: [f32; 2],
    /// Its size in pixels, for one that has them.
    pixels: Option<[u32; 2]>,
}

/// One side of a file.
struct Side {
    size: u64,
    /// `None` for one too large to have been read.
    kind: Option<Kind>,
    picture: Option<Picture>,
    pages: usize,
}

/// A file as it was read.
#[derive(Default)]
struct Seen {
    old: Option<Side>,
    new: Option<Side>,
    same: bool,
    error: Option<String>,
}

impl Seen {
    fn sides(&self) -> impl Iterator<Item = &Side> {
        self.old.iter().chain(&self.new)
    }

    /// The sides to draw: one, where there is only one or both are alike.
    fn drawn(&self) -> Vec<&Side> {
        match self.same {
            true => self.new.iter().collect(),
            false => self.sides().collect(),
        }
    }

    fn pages(&self) -> usize {
        self.sides().map(|s| s.pages).max().unwrap_or(0)
    }

    fn is_picture(&self) -> bool {
        self.sides().any(|s| s.picture.is_some() || s.pages > 0)
    }

    /// What its height comes from.
    fn shape(&self) -> Vec<Option<[f32; 2]>> {
        if !self.is_picture() {
            return Vec::new();
        }
        let mut shape: Vec<_> = self
            .drawn()
            .iter()
            .map(|s| s.picture.as_ref().map(|p| p.natural))
            .collect();
        if self.pages() > 1 {
            shape.push(None);
        }
        shape
    }

    fn height(&self, width: f32) -> f32 {
        if !self.is_picture() {
            return t::NOTE_H;
        }
        let drawn = self.drawn();
        let tallest = drawn
            .iter()
            .filter_map(|s| s.picture.as_ref())
            .map(|p| fitted(p.natural, room(width, drawn.len()))[1])
            .fold(t::PICTURE_MIN_H, f32::max);
        let pager = if self.pages() > 1 { t::PAGER_H } else { 0.0 };
        t::PICTURE_PAD + tallest + t::PICTURE_NAME_H + pager + t::CARD_PB
    }

    /// The file in one line, when that is all there is to show of it.
    fn line(&self) -> String {
        if let Some(error) = &self.error {
            return error.clone();
        }
        let kind = match (&self.new, &self.old) {
            (Some(new), _) => new.kind,
            (None, Some(old)) => old.kind,
            (None, None) => return "No text changes".into(),
        };
        if self.same || kind == Some(Kind::Text) {
            let empty = self.sides().all(|s| s.size == 0);
            return if empty {
                "Empty file"
            } else {
                "No text changes"
            }
            .into();
        }
        let name = match kind {
            Some(Kind::Opaque) | None => "Binary file".into(),
            Some(kind) => kind.name().to_uppercase(),
        };
        let sizes: Vec<_> = self.sides().map(|s| blob::size_text(s.size)).collect();
        format!("{name} · {}", sizes.join(" → "))
    }
}

#[derive(Default)]
struct Entry {
    seen: Option<Seen>,
    /// How often the live files had moved when this was read.
    at: u64,
    /// The page shown, and the one asked for.
    page: usize,
    wanted: usize,
    asked: bool,
    used: u64,
}

impl Entry {
    fn owed(&self, of: &Of, now: u64) -> bool {
        let Some(seen) = &self.seen else {
            return true;
        };
        self.page != self.wanted
            || (of.moves() && self.at != now)
            || seen
                .sides()
                .any(|s| s.picture.as_ref().is_some_and(|p| p.image.is_none()))
    }
}

struct Running {
    of: Of,
    at: u64,
    page: usize,
    rx: Receiver<Seen>,
}

/// What one screen's cards show, read as they come on screen.
pub struct Media {
    cache: Arc<ImageCache>,
    entries: RefCell<HashMap<Of, Entry>>,
    waiting: RefCell<Vec<Of>>,
    running: RefCell<Vec<Running>>,
    /// Files on their way out of a commit, to be opened.
    opening: RefCell<Vec<Receiver<Result<PathBuf, String>>>>,
    /// Text files shown as what they draw.
    rendered: RefCell<HashSet<Of>>,
    /// Counts the times a file on disk or in the index may have moved.
    moved: Cell<u64>,
    clock: Cell<u64>,
    version: Cell<u64>,
    /// The squares behind a picture, so what is clear in it can be told from
    /// what is dark.
    checker: Pixels,
}

/// Where a card finds its screen's pictures again.
pub type Shelf = fn(&State) -> &Media;

impl Default for Media {
    fn default() -> Media {
        Media {
            // Nothing waits for it to wake: a worker sees each picture
            // decoded before it answers.
            cache: Arc::new(ImageCache::new(Arc::new(|| {}))),
            entries: Default::default(),
            waiting: Default::default(),
            running: Default::default(),
            opening: Default::default(),
            rendered: Default::default(),
            moved: Cell::new(0),
            clock: Cell::new(0),
            version: Cell::new(0),
            checker: checker(),
        }
    }
}

impl Media {
    /// Moves when a height given out before may be another one now.
    pub fn version(&self) -> u64 {
        self.version.get()
    }

    /// The working tree or the index changed. What is on screen is read
    /// again, and stays there until the answer lands.
    pub fn stale(&self) {
        self.moved.set(self.moved.get() + 1);
    }

    fn bump(&self) {
        self.version.set(self.version.get() + 1);
    }

    pub fn rendered(&self, of: &Of) -> bool {
        self.rendered.borrow().contains(of)
    }

    pub fn render(&self, of: &Of, on: bool) {
        let mut rendered = self.rendered.borrow_mut();
        match on {
            true => rendered.insert(of.clone()),
            false => rendered.remove(of),
        };
        drop(rendered);
        self.bump();
    }

    /// How tall [`Media::view`] is at `width`. A file not read yet is taken
    /// at its name's word.
    pub fn height(&self, of: &Of, width: f32) -> f32 {
        let entries = self.entries.borrow();
        match entries.get(of).and_then(|e| e.seen.as_ref()) {
            Some(seen) => seen.height(width),
            None => guessed(of),
        }
    }

    /// What `of` holds, as the body of its card.
    pub fn view(&self, s: &State, shelf: Shelf, key: &str, of: &Of, width: f32) -> El {
        self.ask(s, of);
        let entries = self.entries.borrow();
        let Some(seen) = entries.get(of).and_then(|e| e.seen.as_ref()) else {
            return el().w_full().h(guessed(of));
        };
        if !seen.is_picture() {
            return line(seen.line());
        }
        let drawn = seen.drawn();
        let named = drawn.len() > 1;
        let gone = seen.new.is_none();
        let room = room(width, drawn.len());
        let mut sides = row().w_full().gap(t::PICTURE_GAP).items_center();
        for (n, side) in drawn.iter().enumerate() {
            let name = match (named, n) {
                (true, 0) => Some("Before"),
                (true, _) => Some("After"),
                (false, _) => gone.then_some("Deleted"),
            };
            sides = sides.child(self.figure(side, name, room));
        }
        let mut body = col()
            .w_full()
            .h(seen.height(width))
            .px(t::PICTURE_PAD)
            .pt(t::PICTURE_PAD)
            .child(sides);
        if seen.pages() > 1 {
            let page = entries.get(of).map_or(0, |e| e.wanted);
            body = body.child(pager(shelf, key, of, page, seen.pages()));
        }
        body
    }

    fn figure(&self, side: &Side, name: Option<&str>, room: f32) -> El {
        let mut about: Vec<String> = name.map(str::to_owned).into_iter().collect();
        let picture = match &side.picture {
            Some(picture) => {
                let [w, h] = fitted(picture.natural, room);
                let frame = el()
                    .size(w, h)
                    .shrink_by(0.0)
                    .radius(t::RADIUS_KEY)
                    .fill(t::well())
                    .pixels_tile(&self.checker, [t::CHECKER; 2]);
                frame.children(
                    picture
                        .image
                        .as_ref()
                        .map(|image| el().size(w, h).radius(t::RADIUS_KEY).pixels(image.pixels())),
                )
            }
            None => ui::muted(if side.pages > 0 {
                "No such page"
            } else {
                "Not shown"
            }),
        };
        let pixels = side.picture.as_ref().and_then(|p| p.pixels);
        about.extend(pixels.map(|[w, h]| format!("{w} × {h}")));
        if side.pages > 0 {
            about.push(ui::count(side.pages, "page"));
        }
        about.push(blob::size_text(side.size));
        col()
            .grow(1.0)
            .flex_basis(0.0)
            .min_w(0.0)
            .items_center()
            .child(picture)
            .child(row().h(t::PICTURE_NAME_H).items_center().child(ui::words(
                about.join(" · "),
                t::caption(),
                t::muted(),
            )))
    }

    /// Asks for `of` where what is held of it is missing or old.
    fn ask(&self, s: &State, of: &Of) {
        self.clock.set(self.clock.get() + 1);
        let mut entries = self.entries.borrow_mut();
        if !entries.contains_key(of) {
            entries.insert(of.clone(), Entry::default());
        }
        let entry = entries.get_mut(of).expect("just put there");
        entry.used = self.clock.get();
        if entry.asked || !entry.owed(of, self.moved.get()) {
            return;
        }
        entry.asked = true;
        let mut waiting = self.waiting.borrow_mut();
        waiting.push(of.clone());
        if waiting.len() > WAITING {
            // It asks again if it is ever drawn again.
            let dropped = waiting.remove(0);
            if let Some(entry) = entries.get_mut(&dropped) {
                entry.asked = false;
            }
        }
        drop((entries, waiting));
        self.start(s);
    }

    /// Starts what waits, the newest first, as far as there is room for it.
    fn start(&self, s: &State) {
        let mut running = self.running.borrow_mut();
        while running.len() < AT_ONCE {
            let Some(of) = self.waiting.borrow_mut().pop() else {
                return;
            };
            let page = self.entries.borrow().get(&of).map_or(0, |e| e.wanted);
            let (cache, file) = (self.cache.clone(), of.clone());
            running.push(Running {
                at: self.moved.get(),
                page,
                rx: s.spawn_read(move |repo| read(repo, &cache, &file, page)),
                of,
            });
        }
    }

    /// Folds in what was read. True when a card has something new to draw.
    fn land(&self) -> bool {
        let mut changed = false;
        self.running.borrow_mut().retain(|job| {
            let seen = match job.rx.try_recv() {
                Err(TryRecvError::Empty) => return true,
                Ok(seen) => seen,
                Err(TryRecvError::Disconnected) => Seen {
                    error: Some("Not readable".into()),
                    ..Default::default()
                },
            };
            changed = true;
            let mut entries = self.entries.borrow_mut();
            let entry = entries.entry(job.of.clone()).or_default();
            let was = entry.seen.as_ref().map(Seen::shape);
            let guessed_right = was.is_none() && !seen.is_picture() && guess(&job.of).is_none();
            if !guessed_right && was != Some(seen.shape()) {
                self.bump();
            }
            entry.seen = Some(seen);
            entry.at = job.at;
            entry.page = job.page;
            entry.asked = false;
            false
        });
        if changed {
            self.trim();
        }
        changed
    }

    /// Lets the pictures drawn longest ago go. What they measured stays, so
    /// no card changes its height for it.
    fn trim(&self) {
        let mut entries = self.entries.borrow_mut();
        let held = |e: &Entry| {
            let sides = e.seen.iter().flat_map(Seen::sides);
            sides
                .filter_map(|s| s.picture.as_ref())
                .any(|p| p.image.is_some())
        };
        let mut used: Vec<u64> = entries
            .values()
            .filter(|e| held(e))
            .map(|e| e.used)
            .collect();
        if used.len() <= KEPT {
            return;
        }
        used.sort_unstable();
        let keep = used[used.len() - KEPT];
        for entry in entries.values_mut().filter(|e| e.used < keep) {
            if let Some(seen) = &mut entry.seen {
                for side in seen.old.iter_mut().chain(&mut seen.new) {
                    if let Some(picture) = &mut side.picture {
                        picture.image = None;
                    }
                }
            }
        }
    }

    fn turn(&self, of: &Of, by: isize) {
        if let Some(entry) = self.entries.borrow_mut().get_mut(of) {
            let last = entry.seen.as_ref().map_or(1, Seen::pages).max(1) - 1;
            entry.wanted = entry.wanted.saturating_add_signed(by).min(last);
        }
    }
}

/// Folds in what `shelf` was waiting for. True when a card changed.
pub fn poll(s: &mut State, tx: &mut Tx, shelf: Shelf) -> bool {
    let changed = shelf(s).land();
    shelf(s).start(s);
    let mut opening = std::mem::take(&mut *shelf(s).opening.borrow_mut());
    opening.retain(|rx| {
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return true,
            Ok(Ok(path)) => {
                if let Err(why) = tx.open_path(path) {
                    s.say_failed(&why.to_string());
                }
            }
            Ok(Err(why)) => s.say_failed(&why),
            Err(TryRecvError::Disconnected) => {}
        }
        false
    });
    *shelf(s).opening.borrow_mut() = opening;
    changed
}

/// The switch of a drawing between its text and what it draws.
pub fn switch(s: &State, shelf: Shelf, key: &str, of: &Of) -> El {
    let on = shelf(s).rendered(of);
    let of = of.clone();
    ui::document_switch(&s.pills, key, on, true, move |s, on| {
        shelf(s).render(&of, on)
    })
}

/// Opens the file with the system's application for it, or shows it in its
/// folder when that would run it. `None` where there is no file to open.
pub fn open_button(s: &State, shelf: Shelf, key: &str, of: &Of) -> Option<El> {
    let entries = shelf(s).entries.borrow();
    entries.get(of)?.seen.as_ref()?.new.as_ref()?;
    let document = blob::opens_as_document(&of.path.to_string_lossy());
    let (label, help) = match (document, of.on_disk()) {
        (true, _) => ("Open", "Open in its application"),
        (false, true) => ("Open folder", "Show the file in its folder"),
        (false, false) => return None,
    };
    let of = of.clone();
    let button = Button::new(format!("{key}-open"), label).medium().ghost();
    Some(
        button
            .build()
            .help(help)
            .on_press(move |s: &mut State, tx: &mut Tx| open(s, tx, shelf, &of, document)),
    )
}

fn open(s: &mut State, tx: &mut Tx, shelf: Shelf, of: &Of, document: bool) {
    if !of.on_disk() {
        let file = of.clone();
        let copy = s.spawn_read(move |repo| copied_out(repo, &file));
        shelf(s).opening.borrow_mut().push(copy);
        return;
    }
    let path = s.file_path(&of.path);
    // A link opens what it points at, whatever its own name says.
    let plain = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file());
    let done = match document && plain {
        true => tx.open_path(&path),
        false => tx.reveal_path(&path),
    };
    if let Err(why) = done {
        s.say_failed(&why.to_string());
    }
}

/// Writes a commit's file where an application can read it.
fn copied_out(repo: &dyn Repo, of: &Of) -> Result<PathBuf, String> {
    let pair = repo.blob_pair(&of.source, of.path.as_bytes(), CAP)?;
    let blob = pair.new.blob().ok_or("The file could not be read")?;
    let name = of.path.to_string_lossy();
    let name = Path::new(&*name)
        .file_name()
        .ok_or("The file has no name")?;
    // One directory a file, made here and by nobody before.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("gitten-{}-{stamp}", std::process::id()));
    let failed = |why: std::io::Error| why.to_string();
    std::fs::create_dir(&dir).map_err(failed)?;
    let path = dir.join(name);
    std::fs::write(&path, &blob.bytes).map_err(failed)?;
    // An edit would go nowhere, so the application says so.
    let mut only_read = std::fs::metadata(&path).map_err(failed)?.permissions();
    only_read.set_readonly(true);
    std::fs::set_permissions(&path, only_read).map_err(failed)?;
    Ok(path)
}

// ---------------------------------------------------------------- the read

fn read(repo: &dyn Repo, cache: &ImageCache, of: &Of, page: usize) -> Seen {
    let pair = match repo.blob_pair(&of.source, of.path.as_bytes(), CAP) {
        Ok(pair) => pair,
        Err(error) => {
            return Seen {
                error: Some(error),
                ..Default::default()
            };
        }
    };
    let same = matches!(
        (pair.old.blob(), pair.new.blob()),
        (Some(old), Some(new)) if old.bytes == new.bytes
    );
    let side = |side: &blob::Side| match side {
        blob::Side::Absent => None,
        blob::Side::TooBig { size, .. } => Some(Side {
            size: *size,
            kind: None,
            picture: None,
            pages: 0,
        }),
        blob::Side::Held(blob) => Some(drawn(cache, blob, page)),
    };
    Seen {
        old: side(&pair.old),
        new: side(&pair.new),
        same,
        error: None,
    }
}

fn drawn(cache: &ImageCache, blob: &Blob, page: usize) -> Side {
    let (mut picture, mut pages) = (None, 0);
    if blob.kind.is_picture() {
        let image = cache.load_scaled(blob.bytes.clone(), DECODED, 2.0);
        picture = image.wait().is_ok().then(|| {
            let size = image.intrinsic_size().unwrap_or([1.0, 1.0]);
            let pixels = rune::probe_raster(&blob.bytes, Default::default())
                .map(|info| info.upright_size.unwrap_or(info.encoded_size))
                .unwrap_or(size.map(|side| side.round() as u32));
            Picture {
                natural: match blob.kind {
                    // It has no pixels of its own to be true to.
                    Kind::Svg => vector(size),
                    _ => no_taller(pixels.map(|side| side as f32), t::PICTURE_H),
                },
                pixels: Some(pixels),
                image: Some(image),
            }
        });
    } else if blob.kind == Kind::Pdf {
        (picture, pages) = pdf(cache, blob, page);
    }
    Side {
        size: blob.bytes.len() as u64,
        kind: Some(blob.kind),
        picture,
        pages,
    }
}

/// One page of a PDF, and how many there are. Drawn by the window's own
/// renderer where it has one, else by whichever tool this machine has, which
/// can say nothing of the other pages.
fn pdf(cache: &ImageCache, blob: &Blob, page: usize) -> (Option<Picture>, usize) {
    let (image, pages) = if PdfPreview::is_supported() {
        let Ok(document) = PdfPreview::open(blob.bytes.clone()) else {
            return (None, 0);
        };
        let image = document
            .rasterize(page, PAGE_PX)
            .map(|p| cache.rgba(p.width, p.height, p.rgba));
        (image.ok(), document.page_count())
    } else {
        let png = Rasterizer::found().and_then(|r| r.page(&blob.bytes, blob.key(), page).ok());
        let image = png.map(|png| cache.load_scaled(png, DECODED, 2.0));
        let pages = usize::from(image.is_some());
        (image, pages)
    };
    let picture = image.filter(|image| image.wait().is_ok()).map(|image| {
        let size = image.intrinsic_size().unwrap_or([1.0, 1.0]);
        // A page fills the height it is given, whatever it was drawn at.
        let grow = t::PAGE_H / size[1].max(1.0);
        Picture {
            natural: size.map(|side| side * grow),
            pixels: None,
            image: Some(image),
        }
    });
    (picture, pages)
}

// ---------------------------------------------------------------- the look

fn guess(of: &Of) -> Option<Kind> {
    Kind::claimed(&of.path.to_string_lossy())
}

fn guessed(of: &Of) -> f32 {
    let picture = match guess(of) {
        None => return t::NOTE_H,
        Some(Kind::Pdf) => t::PAGE_H,
        Some(_) => t::PICTURE_H,
    };
    t::PICTURE_PAD + picture + t::PICTURE_NAME_H + t::CARD_PB
}

/// The width each of `sides` pictures has in a card `width` wide.
fn room(width: f32, sides: usize) -> f32 {
    let n = sides.max(1) as f32;
    let across = width - 2.0 * t::PICTURE_PAD - (n - 1.0) * t::PICTURE_GAP;
    (across / n).max(1.0)
}

/// A picture's size on screen: its own, or as much of it as `room` is wide.
fn fitted([w, h]: [f32; 2], room: f32) -> [f32; 2] {
    let scale = (room / w.max(1.0)).min(1.0);
    [(w * scale).max(1.0), (h * scale).max(1.0)]
}

fn no_taller(size: [f32; 2], most: f32) -> [f32; 2] {
    let scale = (most / size[1].max(1.0)).min(1.0);
    size.map(|side| side * scale)
}

/// A drawing's size: an icon is made large enough to be looked at.
fn vector(size: [f32; 2]) -> [f32; 2] {
    let grow = (t::PICTURE_VECTOR / size[0].max(size[1]).max(1.0)).max(1.0);
    no_taller(size.map(|side| side * grow), t::PICTURE_H)
}

fn checker() -> Pixels {
    let pixels = (0..16 * 16)
        .flat_map(|n| match (n % 16 / 8 + n / 16 / 8) % 2 {
            0 => t::CHECKER_INK,
            _ => [0; 4],
        })
        .collect();
    Pixels::from_rgba(16, 16, pixels)
}

fn pager(shelf: Shelf, key: &str, of: &Of, page: usize, pages: usize) -> El {
    let step = |name: &str, label: &str, by: isize, there: bool| {
        let button = Button::new(format!("{key}-{name}-page"), label)
            .medium()
            .ghost();
        if !there {
            return button.unavailable("No more pages").build();
        }
        let of = of.clone();
        button
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| shelf(s).turn(&of, by))
    };
    row()
        .w_full()
        .h(t::PAGER_H)
        .gap(8.0)
        .items_center()
        .justify_center()
        .child(step("previous", "Previous", -1, page > 0))
        .child(ui::words(
            format!("Page {} of {pages}", page + 1),
            t::caption(),
            t::muted(),
        ))
        .child(step("next", "Next", 1, page + 1 < pages))
}

/// A card's body when one line says it all.
pub fn line(text: String) -> El {
    row()
        .w_full()
        .h(t::NOTE_H)
        .px(14.0)
        .gap(8.0)
        .items_center()
        .child(ui::muted(text).min_w(0.0).truncate())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(size: u64, kind: Kind, natural: Option<[f32; 2]>) -> Side {
        Side {
            size,
            kind: Some(kind),
            picture: natural.map(|natural| Picture {
                image: None,
                natural,
                pixels: None,
            }),
            pages: 0,
        }
    }

    #[test]
    fn a_picture_shrinks_to_its_room_and_never_grows() {
        assert_eq!(fitted([100.0, 50.0], 400.0), [100.0, 50.0]);
        assert_eq!(fitted([800.0, 200.0], 400.0), [400.0, 100.0]);
        // An icon drawn at 24 points is grown, a tall one kept in the card.
        assert_eq!(vector([24.0, 12.0])[0], t::PICTURE_VECTOR);
        assert_eq!(vector([100.0, 9000.0])[1], t::PICTURE_H);
    }

    #[test]
    fn a_file_with_nothing_to_draw_says_what_changed_in_one_line() {
        let seen = |old, new, same| Seen {
            old,
            new,
            same,
            error: None,
        };
        let binary = |size| Some(side(size, Kind::Opaque, None));
        assert_eq!(
            seen(binary(1024), binary(2048), false).line(),
            "Binary file · 1.0 KB → 2.0 KB"
        );
        assert_eq!(
            seen(None, binary(1024), false).line(),
            "Binary file · 1.0 KB"
        );
        assert_eq!(
            seen(binary(1024), binary(1024), true).line(),
            "No text changes"
        );
        let empty = Some(side(0, Kind::Text, None));
        assert_eq!(seen(None, empty, false).line(), "Empty file");
    }

    #[test]
    fn a_card_is_as_tall_as_the_tallest_of_its_pictures() {
        let picture = |size| Some(side(1, Kind::Png, Some(size)));
        let both = Seen {
            old: picture([100.0, 200.0]),
            new: picture([100.0, 300.0]),
            ..Default::default()
        };
        let around = t::PICTURE_PAD + t::PICTURE_NAME_H + t::CARD_PB;
        assert_eq!(both.height(900.0), around + 300.0);
        // One picture where nothing but its mode or its name changed.
        let same = Seen { same: true, ..both };
        assert_eq!(same.drawn().len(), 1);
    }

    #[test]
    fn a_renamed_file_is_read_by_its_new_name() {
        let source = DiffSource::Commit { sha: "a".into() };
        let of = Of::named(source, &PathBytes::from("old.png → new.png"));
        assert_eq!(of.path, PathBytes::from("new.png"));
        assert!(!of.moves() && !of.on_disk());
    }

    /// A commit's file is read from the commit, drawn, and copied out for an
    /// application that cannot save over it.
    #[test]
    fn a_commits_picture_is_drawn_and_opened_from_the_commit() {
        let dir = std::env::temp_dir().join(format!("gitten-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q", "-b", "main"]);
        let drawing = |side: u32| {
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}"/>"#)
        };
        for side in [200, 300] {
            std::fs::write(dir.join("a.svg"), drawing(side)).unwrap();
            std::fs::write(dir.join("a.bin"), vec![0; side as usize]).unwrap();
            git(&["add", "-A"]);
            git(&["commit", "-qm", "one"]);
        }
        let sha = git(&["rev-parse", "HEAD"]);
        std::fs::remove_file(dir.join("a.svg")).unwrap();

        let repo = gitten_app::Opener::open(&gitten_app::GitOpener, &dir);
        let of = |path: &str| {
            let source = DiffSource::Commit { sha: sha.clone() };
            Of::named(source, &PathBytes::from(path))
        };
        let media = Media::default();
        let seen = read(&*repo, &media.cache, &of("a.svg"), 0);
        let sides: Vec<_> = seen
            .sides()
            .map(|s| s.picture.as_ref().unwrap().natural)
            .collect();
        assert_eq!(sides, [[200.0; 2], [300.0; 2]]);
        let seen = read(&*repo, &media.cache, &of("a.bin"), 0);
        assert_eq!(seen.line(), "Binary file · 200 bytes → 300 bytes");

        let copy = copied_out(&*repo, &of("a.svg")).unwrap();
        assert!(!copy.starts_with(&dir));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), drawing(300));
        assert!(std::fs::metadata(&copy).unwrap().permissions().readonly());
        std::fs::remove_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
