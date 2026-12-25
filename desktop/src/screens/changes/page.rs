//! The page of Changes: every uncommitted file one under the other, each a
//! card. It is read whole on a worker, and a file that is as it was keeps
//! what was drawn of it.
//!
//! A card's place follows from its path alone, so staging a file never moves
//! the one being read.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use gitten_app::act::HunkSide;
use gitten_app::panes::files::{Files, Section};
use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_app::uncommitted::{self, Body};
use gitten_app::verbs::Write;
use gitten_core::FileDiff;
use gitten_core::conflict::{Answer, Part, Whose};
use gitten_core::host::Host;
use gitten_core::operation::Kind;
use gitten_core::prepared::Prepared;
use gitten_core::refs::StashId;
use gitten_core::source::DiffSource;
use gitten_core::status::PathBytes;
use gitten_git::Repo;
use rune::{Color, El, GrowthSpec, ScrollPos, ScrollSource, Tx, col, el, row};

use super::card::{self, Cards};
use super::{panel, switch};
use crate::diff;
use crate::media::{self, Media, Of};
use crate::notice::run;
use crate::place::{self, Stand, Stands};
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button};

/// How long a frame spends laying out files that are off screen.
const LAY_BUDGET: Duration = Duration::from_millis(3);

/// The versions of the page and its pictures, and of its layouts: what every
/// card's height is good for.
type Heights = (u64, u64);

/// Where each card starts, and the heights they were added up from.
type Tops = (Option<Heights>, Vec<f32>);

pub struct Page {
    cards: Vec<Card>,
    /// What each card draws, in the same order.
    painted: Vec<diff::File>,
    /// Where a file's card is, by the key of its row in the panel.
    at: HashMap<String, usize>,
    /// The cards folded to their heads, by key.
    folded: HashSet<String>,
    /// The stash these are the files of, when they are not the worktree's.
    of: Option<StashId>,
    /// Something it shows moved: it is read again.
    due: bool,
    /// The next read draws everything again, whatever is the same.
    repaint: bool,
    /// Files past the limit were asked for.
    whole: bool,
    read: bool,
    pub error: Option<String>,
    rx: Option<Receiver<Landed>>,
    /// The card to go to once it is there.
    reveal: Option<String>,
    pub width: f32,
    view_h: Cell<f32>,
    scroll_y: Cell<f32>,
    /// Moves when a card comes, goes or folds.
    version: u64,
    /// The newest layout any card has had.
    laid: Cell<u64>,
    pending: Cell<bool>,
    tops: RefCell<Tops>,
    media: Media,
}

impl Default for Page {
    fn default() -> Self {
        Page {
            cards: Vec::new(),
            painted: Vec::new(),
            at: Default::default(),
            folded: Default::default(),
            of: None,
            due: true,
            repaint: false,
            whole: false,
            read: false,
            error: None,
            rx: None,
            reveal: None,
            width: 0.0,
            view_h: Cell::new(0.0),
            scroll_y: Cell::new(0.0),
            version: 0,
            laid: Cell::new(0),
            pending: Cell::new(false),
            tops: Default::default(),
            media: Default::default(),
        }
    }
}

struct Card {
    key: String,
    /// `None` for a stash's file, which is on no side of the index.
    section: Option<Section>,
    path: PathBytes,
    /// The file itself, for a card that shows more than its lines.
    of: Option<Of>,
    diff: Arc<FileDiff>,
    /// Whose each hunk is, when they are a conflict's.
    parts: Vec<Part>,
    /// How tall what stands over each hunk is.
    over: Rc<[f32]>,
    note: Option<Note>,
}

/// Why a card has no diff.
#[derive(Clone)]
enum Note {
    /// Too long to be read unasked: how many lines it has.
    Later(usize),
    Failed(String),
}

/// One file as a worker read it.
struct Sent {
    section: Option<Section>,
    path: PathBytes,
    diff: Arc<FileDiff>,
    parts: Vec<Part>,
    note: Option<Note>,
    fresh: bool,
}

struct Landed {
    of: Option<StashId>,
    read: Result<Vec<Sent>, String>,
    /// The fresh ones, in order, coloured and laid out.
    prepared: Prepared,
    prelaid: diff::Prelaid,
}

// --------------------------------------------------------------- the read

/// The files the page is of, in its order: the conflicts, then every other
/// path, what is staged of it first.
fn order(files: &Files) -> Vec<(Section, PathBytes)> {
    let mut all: Vec<(Section, PathBytes)> = [
        Section::Conflicts,
        Section::Staged,
        Section::Unstaged,
        Section::Untracked,
    ]
    .into_iter()
    .flat_map(|section| {
        files
            .paths_in(section)
            .into_iter()
            .map(move |p| (section, p))
    })
    .collect();
    fn rank((section, path): &(Section, PathBytes)) -> (bool, &[u8]) {
        (*section != Section::Conflicts, path.as_bytes())
    }
    all.sort_by(|a, b| rank(a).cmp(&rank(b)));
    all
}

/// A card's identity, which its file keeps as it moves between the sides of
/// the index. A file on both has two cards.
fn keys(files: &[(Option<Section>, PathBytes)]) -> Vec<String> {
    let mut before: Option<&PathBytes> = None;
    files
        .iter()
        .map(|(_, path)| {
            let twice = before == Some(path);
            before = Some(path);
            let second = if twice { "+" } else { "" };
            format!("card-{}{second}", path.to_string_lossy())
        })
        .collect()
}

fn slug(section: Option<Section>) -> &'static str {
    section.map_or("stash", Section::slug)
}

/// What the page is asked for when nothing else is being read for it.
pub fn ask(s: &mut State) {
    if !s.answered("files") {
        return;
    }
    let page = &mut s.changes.page;
    if !page.due || page.rx.is_some() {
        return;
    }
    page.due = false;
    let repaint = std::mem::take(&mut page.repaint);
    let known: HashMap<(&'static str, PathBytes), Arc<FileDiff>> = page
        .cards
        .iter()
        .filter(|c| !repaint && c.note.is_none())
        .map(|c| ((slug(c.section), c.path.clone()), c.diff.clone()))
        .collect();
    let limit = if page.whole {
        usize::MAX
    } else {
        uncommitted::LINES
    };
    let width = page.width;
    let of = s.changes.stash.clone();
    let files = order(&s.files);
    let host = s.host.clone();
    let over = s.changes.overrides.clone();
    let rx = s.spawn_read(move |repo| {
        let mut read = match &of {
            Some(stash) => read_stash(repo, stash, &host, &over),
            None => uncommitted::read(repo, &host.differ, &over, &files, limit).map(|all| {
                all.into_iter()
                    .map(|c| sent(Some(c.section), c.path, c.body))
                    .collect()
            }),
        };
        let mut fresh = Vec::new();
        for file in read.iter_mut().flatten() {
            let old = known.get(&(slug(file.section), file.path.clone()));
            file.fresh = file.note.is_some() || old.is_none_or(|old| **old != *file.diff);
            if file.fresh {
                fresh.push((*file.diff).clone());
            }
        }
        let prepared = diff::prepare(&fresh, &host);
        let prelaid = diff::prelay(&prepared, &host, width);
        Landed {
            of,
            read,
            prepared,
            prelaid,
        }
    });
    s.changes.page.rx = Some(rx);
}

fn sent(section: Option<Section>, path: PathBytes, body: Body) -> Sent {
    let none = |path: &PathBytes| FileDiff {
        path: path.to_string_lossy().into_owned(),
        hunks: Vec::new(),
    };
    let (diff, parts, note) = match body {
        Body::Diff(diff) => (diff, Vec::new(), None),
        Body::Conflict(diff, parts) => (diff, parts, None),
        Body::Later(lines) => (none(&path), Vec::new(), Some(Note::Later(lines))),
        Body::Failed(why) => (none(&path), Vec::new(), Some(Note::Failed(why))),
    };
    Sent {
        section,
        path,
        diff: Arc::new(diff),
        parts,
        note,
        fresh: true,
    }
}

fn stash_source(stash: &StashId) -> DiffSource {
    DiffSource::Stash {
        index: stash.index,
        commit: stash.commit.clone(),
    }
}

fn read_stash(
    repo: &dyn Repo,
    stash: &StashId,
    host: &Host,
    over: &gitten_core::differ::Overrides,
) -> Result<Vec<Sent>, String> {
    let source = stash_source(stash);
    match refresh::load(&Reload::Diff { source }, repo, host, over)? {
        Reloaded::Diff { files, .. } => Ok(files
            .into_iter()
            .map(|diff| {
                let path = PathBytes::from(diff.path.as_str());
                sent(None, path, Body::Diff(diff))
            })
            .collect()),
        _ => Ok(Vec::new()),
    }
}

/// Folds in a finished read and asks for the next one. True when the page
/// changed, or wants another frame to lay itself out in.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let shown = s.screen == Screen::Changes;
    let pictured = media::poll(s, tx, shelf);
    let landed = land(s);
    if landed && let Some(key) = s.changes.page.reveal.take() {
        go_to(s, key, tx);
    }
    if shown {
        ask(s);
    }
    landed || pictured || (shown && s.changes.page.pending.get())
}

/// Takes what a worker read, if it is in.
pub fn land(s: &mut State) -> bool {
    let answer = match s.changes.page.rx.as_ref().map(|rx| rx.try_recv()) {
        None | Some(Err(TryRecvError::Empty)) => return false,
        Some(Ok(answer)) => Some(answer),
        Some(Err(TryRecvError::Disconnected)) => None,
    };
    let page = &mut s.changes.page;
    page.rx = None;
    let Some(Landed {
        of,
        read,
        prepared,
        prelaid,
    }) = answer
    else {
        page.read = true;
        page.error = Some("the read stopped".into());
        return true;
    };
    if of != s.changes.stash {
        // Of what was picked before. The one on screen is asked for.
        page.due = true;
        return false;
    }
    page.read = true;
    page.of = of;
    match read {
        Ok(files) => {
            page.error = None;
            page.take(files, prepared, prelaid, &s.host);
        }
        Err(why) => page.error = Some(why),
    }
    true
}

impl Page {
    fn take(&mut self, files: Vec<Sent>, prepared: Prepared, prelaid: diff::Prelaid, host: &Host) {
        let mut old: HashMap<(&'static str, PathBytes), diff::File> =
            std::mem::take(&mut self.cards)
                .into_iter()
                .zip(std::mem::take(&mut self.painted))
                .map(|(c, painted)| ((slug(c.section), c.path), painted))
                .collect();
        let mut fresh = diff::adopt(prepared, host, self.width);
        diff::install(&mut fresh, prelaid);
        let mut fresh = fresh.into_iter();
        let named: Vec<_> = files.iter().map(|f| (f.section, f.path.clone())).collect();
        for (file, key) in files.into_iter().zip(keys(&named)) {
            let was = old.remove(&(slug(file.section), file.path.clone()));
            let painted = if file.fresh {
                let Some(mut painted) = fresh.next() else {
                    continue;
                };
                if !file.parts.is_empty() {
                    painted.keep_unified(host);
                } else if let Some(was) = was
                    && was.markdown()
                    && let Some(hunk) = was.hunks.first()
                {
                    painted.render(hunk.rendering);
                }
                painted
            } else {
                match was {
                    Some(was) => was,
                    None => continue,
                }
            };
            let over = if file.parts.is_empty() {
                card::bands(&painted)
            } else {
                over_parts(&file.parts)
            };
            let path = file.path.clone();
            let of = match (file.section, &self.of) {
                _ if file.note.is_some() => None,
                (Some(section), _) => Some(Of::new(section.source(path.clone()), path)),
                (None, stash) => stash
                    .as_ref()
                    .map(|stash| Of::named(stash_source(stash), &path)),
            };
            self.cards.push(Card {
                key,
                of,
                section: file.section,
                path: file.path,
                diff: file.diff,
                parts: file.parts,
                over,
                note: file.note,
            });
            self.painted.push(painted);
        }
        self.at = self
            .cards
            .iter()
            .enumerate()
            .map(|(i, c)| {
                (
                    switch::file_key(slug(c.section), &c.path.to_string_lossy()),
                    i,
                )
            })
            .collect();
        self.media.stale();
        self.version += 1;
    }

    /// What is on screen may no longer be so.
    pub fn stale(&mut self) {
        self.due = true;
    }

    /// Reads and draws everything again, for a setting that changes how.
    pub fn forget(&mut self) {
        self.due = true;
        self.repaint = true;
    }

    /// Nothing it was asked for is still to come.
    pub fn settled(&self) -> bool {
        self.read && self.rx.is_none() && !self.due
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.cards.len()
    }

    pub fn reflow(&mut self, host: &Host) {
        for file in &mut self.painted {
            file.set_width(self.width, host);
        }
        self.version += 1;
    }

    /// Lines added and removed in the file a row of the panel is for, once
    /// they have been read.
    pub fn stat(&self, row: &str) -> Option<(usize, usize)> {
        let i = *self.at.get(row)?;
        let file = &self.painted[i];
        self.cards[i]
            .note
            .is_none()
            .then_some((file.adds, file.dels))
    }

    fn folded(&self, i: usize) -> bool {
        self.folded.contains(&self.cards[i].key)
    }

    fn body_height(&self, i: usize) -> f32 {
        let (card, file) = (&self.cards[i], &self.painted[i]);
        if card.note.is_some() {
            t::NOTE_H
        } else if let Some(of) = card::pictured(&self.media, file, card.of.as_ref()) {
            self.media.height(of, self.width)
        } else {
            card::height(file, &card.over)
        }
    }

    fn card_height(&self, i: usize) -> f32 {
        let body = if self.folded(i) {
            0.0
        } else {
            self.body_height(i)
        };
        t::CARD_HEAD_H + body + t::CARD_GAP
    }

    fn heights_version(&self) -> Heights {
        // Neither ever goes back, so their sum never repeats.
        (self.version + self.media.version(), self.laid.get())
    }

    /// Where each card starts, from the first one's top.
    fn sync_tops(&self) {
        let version = Some(self.heights_version());
        if self.tops.borrow().0 == version {
            return;
        }
        let mut top = 0.0;
        let tops = (0..self.cards.len())
            .map(|i| {
                let at = top;
                top += self.card_height(i);
                at
            })
            .collect();
        *self.tops.borrow_mut() = (version, tops);
    }

    /// Lays the cards near the viewport out, and as many of the rest as the
    /// frame has time for.
    fn lay(&self, host: &Host) {
        let start = Instant::now();
        self.sync_tops();
        let (first, end) = {
            let tops = &self.tops.borrow().1;
            // Before the first layout callback: more than any window.
            let view = match self.view_h.get() {
                0.0 => 2000.0,
                h => h,
            };
            let top = self.scroll_y.get() - t::PAGE_PT;
            let first = tops.partition_point(|&t| t <= top - view).saturating_sub(1);
            let end = tops.partition_point(|&t| t < top + 2.0 * view);
            (first, end.max(first))
        };
        let hunks_of = |cards: &mut dyn Iterator<Item = usize>| -> Vec<(usize, usize)> {
            cards
                .filter(|&i| !self.folded(i))
                .flat_map(|i| (0..self.painted[i].hunks.len()).map(move |h| (i, h)))
                .collect()
        };
        let mut hunks = hunks_of(&mut (first..end));
        let near = hunks.len();
        hunks.extend(hunks_of(&mut (0..first).chain(end..self.cards.len())));
        let left = diff::lay(&self.painted, &hunks, near, Some(start + LAY_BUDGET), host);
        self.pending.set(left);
        self.note_laid(&hunks);
    }

    fn note_laid(&self, hunks: &[(usize, usize)]) {
        let newest = hunks
            .iter()
            .map(|&(f, h)| self.painted[f].hunks[h].version())
            .max()
            .unwrap_or(0);
        self.laid.set(self.laid.get().max(newest));
    }

    /// Where the cards `of` stand, or the ones near the viewport, laid out
    /// down to the last of them.
    pub fn stands(&self, host: &Host, of: Option<Range<usize>>) -> Option<Stands> {
        let bar = self.of.as_ref().map_or(0.0, |_| panel::STASH_BAR_H);
        let pad = t::PAGE_PT + bar;
        let (scroll, view) = (self.scroll_y.get() - pad, self.view_h.get());
        self.sync_tops();
        let of = of.unwrap_or_else(|| {
            let tops = &self.tops.borrow().1;
            let first = tops.partition_point(|&t| t <= scroll).saturating_sub(1);
            first..tops.partition_point(|&t| t < scroll + 1.5 * view)
        });
        self.lay_down_to(of.end, host);
        let tops = &self.tops.borrow().1;
        let last = self.cards.len().checked_sub(1)?;
        Some(Stands {
            cards: of
                .map(|i| {
                    let card = &self.cards[i];
                    let shown = !self.folded(i)
                        && card.note.is_none()
                        && card::pictured(&self.media, &self.painted[i], card.of.as_ref())
                            .is_none();
                    let hunks = 0..if shown {
                        self.painted[i].hunks.len()
                    } else {
                        0
                    };
                    let named = (i, card.key.clone(), tops[i]);
                    Stand::new(named, &self.painted[i], hunks, |h| card.over[h])
                })
                .collect(),
            scroll,
            pad,
            view,
            end: tops[last] + self.card_height(last) + t::PAGE_PB,
        })
    }

    /// Lays out every card before `end`, so their places are real.
    fn lay_down_to(&self, end: usize, host: &Host) {
        let hunks: Vec<_> = (0..end)
            .filter(|&i| !self.folded(i))
            .flat_map(|i| (0..self.painted[i].hunks.len()).map(move |h| (i, h)))
            .collect();
        diff::lay(&self.painted, &hunks, hunks.len(), None, host);
        self.note_laid(&hunks);
        self.sync_tops();
    }

    /// The card at the top of the viewport.
    fn in_view(&self, offset: f32) -> Option<usize> {
        self.sync_tops();
        let tops = &self.tops.borrow().1;
        let probe = offset + t::CARD_HEAD_H - t::PAGE_PT;
        tops.partition_point(|&top| top <= probe).checked_sub(1)
    }

    fn toggle_fold(&mut self, i: usize) {
        let Some(card) = self.cards.get(i) else {
            return;
        };
        if !self.folded.remove(&card.key) {
            self.folded.insert(card.key.clone());
        }
        self.version += 1;
    }

    /// The painted file of the panel's row, for a verb on what is selected.
    pub fn file_mut(&mut self, row: &str) -> Option<&mut diff::File> {
        let i = *self.at.get(row)?;
        self.painted.get_mut(i)
    }
}

// ----------------------------------------------------------- moving about

/// Brings the file a row of the panel is for to the top of the page, open,
/// and its row into view.
pub fn reveal(s: &mut State, section: Section, path: &str, tx: &mut Tx) {
    let row = switch::file_key(section.slug(), path);
    tx.scroll_into_view(row.clone());
    go_to(s, row, tx);
}

fn go_to(s: &mut State, row: String, tx: &mut Tx) {
    let page = &mut s.changes.page;
    let Some(&i) = page.at.get(&row) else {
        // Its card is on its way with the read that follows the list.
        page.reveal = Some(row);
        return;
    };
    page.reveal = None;
    if page.folded(i) {
        page.toggle_fold(i);
    }
    // It and everything above it, so its place comes from real heights.
    page.lay_down_to(i + 1, &s.host);
    let top = page.tops.borrow().1[i];
    page.scroll_y.set(top + t::PAGE_PT);
    let key = page.cards[i].key.clone();
    tx.settle();
    tx.scroll_key_to(key, t::PAGE_PT);
}

/// A scroll by hand moves the panel's cursor to the card on top, so a key
/// acts on what is being read. One the window made leaves it alone.
fn scrolled(s: &mut State, pos: ScrollPos, tx: &mut Tx) {
    s.changes.page.scroll_y.set(pos.offset[1]);
    let by_hand = matches!(pos.source, ScrollSource::Direct | ScrollSource::Momentum);
    // While a question stands, what it is about stays selected.
    let moved = by_hand && !s.asking() && follow(s, pos.offset[1], tx);
    if !moved {
        tx.live_only();
    }
}

fn follow(s: &mut State, offset: f32, tx: &mut Tx) -> bool {
    let page = &s.changes.page;
    let Some(card) = page.in_view(offset).and_then(|i| page.cards.get(i)) else {
        return false;
    };
    let Some(section) = card.section else {
        return false;
    };
    let on = s
        .files
        .current_file()
        .is_some_and(|f| f.section == section && f.path == card.path);
    // Going to a row of a folded section would open it.
    if on || s.files.section_collapsed(section) {
        return false;
    }
    let path = card.path.clone();
    if !s.files.go_to_file(section, &path) {
        return false;
    }
    tx.scroll_into_view(switch::file_key(section.slug(), &path.to_string_lossy()));
    true
}

// --------------------------------------------------------------- the look

/// How a card's rows find their file again.
const CARDS: Cards = Cards {
    key: "page",
    get: |s, i| s.changes.page.painted.get(i),
    get_mut: |s, i| s.changes.page.painted.get_mut(i),
    over: over_hunk,
    wash,
    shelf,
};

fn shelf(s: &State) -> &Media {
    &s.changes.page.media
}

/// The page as a scroll viewport.
pub fn view(s: &State) -> El {
    let page = &s.changes.page;
    let mut main = col()
        .key("page-cards")
        .on_layout(|s: &mut State, r| {
            let page = &mut s.changes.page;
            page.view_h.set(r[3]);
            let width = r[2] - t::DIFF_INSET;
            if width != page.width {
                page.width = width;
                page.reflow(&s.host);
            }
        })
        .w_full()
        .h_full()
        .pl(t::PAGE_PL)
        .pr(t::PAGE_PR)
        .pt(t::PAGE_PT)
        .pb(if s.changes.composing {
            t::PAGE_PB_TALL
        } else {
            t::PAGE_PB
        });
    // Only laying cards out leaves some behind: with none, asking for frames
    // would never end.
    page.pending.set(false);
    if let Some(stash) = &s.changes.stash {
        main = main.child(panel::stash_bar(s, stash));
    }
    let nothing = |main: El, key: &str, text: String| {
        main.items_center()
            .justify_center()
            .child(ui::muted(text).key(key.to_string()))
    };
    if page.of != s.changes.stash || !page.read {
        main = main.items_center().justify_center().child(
            ui::muted("loading")
                .key("changes-loading")
                .enter_delay(t::motion::LOADING_DELAY),
        );
    } else if let Some(why) = page.error.as_ref().filter(|_| page.cards.is_empty()) {
        main = nothing(main, "changes-error", why.clone());
    } else if page.cards.is_empty() {
        main = nothing(main, "changes-empty", "No uncommitted changes".into());
    } else {
        page.lay(&s.host);
        main = main.child(
            col()
                .key("cards")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows_key_with::<State>(
                    page.cards.len(),
                    200.0,
                    |s: &State, i, emit| {
                        if let Some(card) = s.changes.page.cards.get(i) {
                            emit(&card.key);
                        }
                    },
                    card_row,
                )
                .virtual_row_estimates(|s: &State, i| {
                    let page = &s.changes.page;
                    if i < page.cards.len() {
                        page.card_height(i)
                    } else {
                        0.0
                    }
                })
                .virtual_row_estimates_version(page.heights_version())
                .virtual_rows_version(page.version)
                .virtual_overscan(0.5, 0.25),
        );
    }
    ui::bar(
        main.scroll(Default::default())
            .on_scroll_offset_state(scrolled),
    )
}

/// Row `i`: a file's card.
fn card_row(s: &State, i: usize) -> El {
    let page = &s.changes.page;
    let Some(card) = page.cards.get(i) else {
        return el();
    };
    ui::card_row(file_card(s, i, card))
}

fn file_card(s: &State, i: usize, card: &Card) -> El {
    let page = &s.changes.page;
    let file = &page.painted[i];
    let folded = page.folded(i);
    let shown = card::pictured(&page.media, file, card.of.as_ref()).filter(|_| !folded);
    let fold = move |s: &mut State, tx: &mut Tx| {
        tx.settle();
        if let Some(card) = s.changes.page.cards.get(i) {
            let card = format!("{}-card", card.key);
            place::hold_head(tx, "page-cards", card, t::PAGE_PT, |s| {
                &s.changes.page.scroll_y
            });
        }
        s.changes.page.toggle_fold(i);
    };
    let head = ui::folding_card_head(fold)
        .child(
            ui::disclosure(format!("{}-fold", card.key), !folded)
                .focusable(true)
                .help(if folded { "Expand" } else { "Fold" })
                .on_press(fold),
        )
        .child(ui::path(&file.path))
        .child(ui::spring())
        .children(
            (!folded)
                .then(|| card::document(s, i, file, card.of.as_ref(), CARDS))
                .flatten(),
        )
        .child(card::stats(file.adds, file.dels, file.moved))
        .children(shown.and_then(|of| media::open_button(s, shelf, &card.key, of)))
        .children(card.section.map(|section| side_button(card, section)));
    let body = match &card.note {
        _ if folded => el(),
        Some(note) => note_row(card, note),
        None => match shown {
            Some(of) => page.media.view(s, shelf, &card.key, of, page.width),
            None => card::rows(s, i, file, card.over.clone(), CARDS),
        },
    };
    ui::card(format!("{}-card", card.key))
        .hover_group()
        .child(head)
        .child(col().key(format!("{}-body", card.key)).w_full().child(body))
}

/// The button that moves a file to the other side of the index, or says a
/// conflict is dealt with.
fn side_button(card: &Card, section: Section) -> El {
    let (label, help, command) = match section {
        Section::Staged => ("Staged", "Unstage", "files.stage"),
        Section::Unstaged | Section::Untracked => ("Stage", "Stage", "files.stage"),
        Section::Conflicts => (
            "Mark resolved",
            "Take the file as it is on disk",
            "files.resolve-keep",
        ),
    };
    let path = card.path.clone();
    let mut button = Button::new(format!("{}-side", card.key), label)
        .medium()
        .ghost();
    if section == Section::Staged {
        button = button.icon(&ui::ICON_TICK, t::accent());
    }
    button
        .build()
        .help(help)
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            if s.files.go_to_file(section, &path) {
                run(s, command);
            }
        })
}

fn note_row(card: &Card, note: &Note) -> El {
    match note {
        Note::Failed(why) => media::line(why.clone()),
        Note::Later(lines) => media::line(ui::count(*lines, "line")).child(
            Button::new(format!("{}-show", card.key), "Show")
                .medium()
                .build()
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.changes.page.whole = true;
                    s.changes.page.due = true;
                    tx.request_poll();
                }),
        ),
    }
}

// -------------------------------------------------------- over the hunks

/// Whether the answers to conflict `n` stand over part `at`: over the lines
/// that lead up to it, or its first side where none do.
fn opens(parts: &[Part], at: usize) -> bool {
    let region = parts[at].region;
    region.is_some() && (at == 0 || parts[at - 1].region != region)
}

fn over_parts(parts: &[Part]) -> Rc<[f32]> {
    (0..parts.len())
        .map(|at| {
            let answers = if opens(parts, at) { t::CHOICE_H } else { 0.0 };
            let side = match parts[at].whose {
                Whose::Shared => 0.0,
                Whose::Ours | Whose::Theirs => t::BAND_H,
            };
            answers + side
        })
        .collect()
}

fn wash(s: &State, i: usize, h: usize) -> Option<Color> {
    match s.changes.page.cards.get(i)?.parts.get(h)?.whose {
        Whose::Shared => None,
        Whose::Ours => Some(t::ours()),
        Whose::Theirs => Some(t::theirs()),
    }
}

fn over_hunk(s: &State, i: usize, h: usize) -> El {
    let page = &s.changes.page;
    let (Some(card), Some(file)) = (page.cards.get(i), page.painted.get(i)) else {
        return el();
    };
    if let Some(part) = card.parts.get(h) {
        let mut over = col().key(format!("over-{i}-{h}")).w_full();
        if let Some(region) = part.region.filter(|_| opens(&card.parts, h)) {
            over = over.child(choices(s, card, i, region));
        }
        return match part.whose {
            Whose::Shared => over,
            whose => over.child(diff::band(&side_name(s, whose, &part.hunk.header))),
        };
    }
    let Some(hunk) = file.hunks.get(h) else {
        return el();
    };
    let band = diff::band(&hunk.band).key(format!("hunk-{i}-{h}"));
    let side = match card.section {
        Some(Section::Staged) => HunkSide::Staged,
        Some(Section::Unstaged) => HunkSide::Unstaged,
        _ => return band,
    };
    let action = |name: &str, label: &str, command: &'static str| {
        Button::new(format!("hunk-{i}-{h}-{name}"), label)
            .small()
            .ghost()
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                let hunk = s.changes.page.cards.get(i).and_then(|card| {
                    let hunk = card.diff.hunks.get(h)?.clone();
                    Some((side, card.diff.path.clone(), hunk))
                });
                s.changes.hunk = hunk;
                run(s, command);
            })
    };
    let actions = row().gap(2.0).shrink_by(0.0).group_opacity(0.0, 1.0);
    band.child(match side {
        HunkSide::Staged => actions.child(action("unstage", "Unstage hunk", "diff.unstage-hunk")),
        _ => actions
            .child(action("discard", "Discard hunk", "diff.discard-hunk"))
            .child(action("stage", "Stage hunk", "diff.stage-hunk")),
    })
}

/// What git's two sides are called here. A rebase replays the branch's
/// commits onto the other one, so its `ours` is that one.
fn side_name(s: &State, whose: Whose, label: &str) -> String {
    let rebasing = s.operation.is_some_and(|o| o.kind == Kind::Rebase);
    match (whose, rebasing) {
        (Whose::Theirs, _) => label.to_string(),
        (_, true) => "Base".into(),
        _ => crate::sidebar::here_name(s).to_string(),
    }
}

/// The band that answers one conflict.
fn choices(s: &State, card: &Card, i: usize, region: usize) -> El {
    let regions = card
        .parts
        .iter()
        .filter_map(|p| p.region)
        .max()
        .unwrap_or(0)
        + 1;
    let title = if regions > 1 {
        format!("Conflict {} of {regions}", region + 1)
    } else {
        "Conflict".into()
    };
    let rebasing = s.operation.is_some_and(|o| o.kind == Kind::Rebase);
    let (ours, theirs) = if rebasing {
        ("Base", "Commit")
    } else {
        ("Current", "Incoming")
    };
    let answer = |name: &str, label: &str, command: &'static str, answer: Answer| {
        let path = card.path.clone();
        Button::new(format!("conflict-{i}-{region}-{name}"), label)
            .medium()
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                if !s.files.go_to_file(Section::Conflicts, &path) {
                    return;
                }
                if regions == 1 {
                    run(s, command);
                    return;
                }
                let job =
                    Write::resolve_hunks(&s.repo, path.as_bytes().to_vec(), vec![(region, answer)]);
                s.drop_question();
                gitten_app::act::Client::submit(s, Box::new(job));
            })
    };
    row()
        .w_full()
        .h(t::CHOICE_H)
        .pl(14.0)
        .pr(12.0)
        .gap(8.0)
        .items_center()
        .fill(t::warn_well())
        .child(ui::words(title, t::ui(), t::warn()).grow(1.0))
        .child(answer("ours", ours, "files.resolve-ours", Answer::Ours))
        .child(answer(
            "theirs",
            theirs,
            "files.resolve-theirs",
            Answer::Theirs,
        ))
        .child(answer("both", "Both", "files.resolve-both", Answer::Both))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_on_both_sides_has_two_cards_and_keeps_the_first_when_it_leaves_one() {
        let path = |p: &str| PathBytes::from(p);
        let both = [
            (Some(Section::Staged), path("a")),
            (Some(Section::Unstaged), path("a")),
            (Some(Section::Untracked), path("b")),
        ];
        assert_eq!(keys(&both), ["card-a", "card-a+", "card-b"]);
        assert_eq!(keys(&both[1..]), ["card-a", "card-b"]);
    }

    #[test]
    fn each_conflict_is_answered_once_over_what_leads_up_to_it() {
        let part = |whose, region| Part {
            whose,
            region,
            hunk: gitten_core::Hunk {
                header: String::new(),
                lines: Vec::new(),
            },
        };
        let parts = [
            part(Whose::Shared, Some(0)),
            part(Whose::Ours, Some(0)),
            part(Whose::Theirs, Some(0)),
            // Right after it, with nothing between.
            part(Whose::Ours, Some(1)),
            part(Whose::Theirs, Some(1)),
            part(Whose::Shared, None),
        ];
        let (band, choice) = (t::BAND_H, t::CHOICE_H);
        assert_eq!(
            *over_parts(&parts),
            [choice, band, band, choice + band, band, 0.0]
        );
    }
}
