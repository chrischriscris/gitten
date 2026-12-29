//! The cards of the shown group: one for each file, with its hunks in it.
//!
//! A file with one hunk to show is one bar over its lines. With more, the
//! file's bar says what they share and each hunk has a slimmer one of its own,
//! which sticks under the file's while its lines scroll by.

use std::ops::Range;
use std::rc::Rc;

use super::*;

/// Where a hunk's own bar sticks: under its file's.
const BAR_AT: f32 = MAIN_PT + t::CARD_HEAD_H;

/// One file of the shown group.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct FileCard {
    pub key: Rc<str>,
    /// Its hunks, as positions in the group. They are always neighbours.
    pub items: Range<usize>,
    /// Every hunk it has in the review, shown here or not, and how many of
    /// them are reviewed.
    total: usize,
    done: usize,
    /// Every hunk shown here is reviewed.
    settled: bool,
    added: usize,
    removed: usize,
}

impl FileCard {
    /// One hunk to show: its bar is the file's.
    pub fn solo(&self) -> bool {
        self.items.len() == 1
    }
}

/// The files of the selected group, and what they were gathered from.
#[derive(Default)]
pub(super) struct Cards {
    groups: u64,
    selected: Option<GroupKey>,
    /// Moves whenever `files` does.
    pub version: u64,
    pub files: Vec<FileCard>,
}

/// Where everything in the cards column stands, from the top of the first
/// card.
#[derive(Default)]
pub(super) struct Places {
    version: Option<((u64, u64), u64)>,
    /// Each hunk's own part of its card. In a folded file, the file's top.
    pub tops: Vec<f32>,
    /// Each file's card.
    pub files: Vec<f32>,
    /// The hunks a reader can be on, each with where its bar meets the ones
    /// stuck over it: every hunk of an open file, the first of a folded one.
    stops: Vec<(usize, f32)>,
    /// Under the last card, its gap included.
    pub end: f32,
}

pub(super) fn same_file(a: &HunkId, b: &HunkId) -> bool {
    a.path == b.path && a.commit == b.commit
}

impl Model {
    /// Gathers the shown group's hunks into files again if either changed.
    pub(super) fn sync_cards(&self) {
        {
            let cards = self.cards.borrow();
            if cards.groups == self.groups_version && cards.selected == self.selected {
                return;
            }
        }
        let items = self.group().map_or(&[][..], |g| &g.items);
        let mut files: Vec<FileCard> = Vec::new();
        for (i, item) in items.iter().enumerate() {
            match files.last_mut() {
                Some(file) if same_file(&items[file.items.start].id, &item.id) => {
                    file.items.end = i + 1
                }
                _ => files.push(FileCard {
                    key: match &item.id.commit {
                        Some(sha) => format!("file-{sha}-{}", item.id.path).into(),
                        None => format!("file-{}", item.id.path).into(),
                    },
                    items: i..i + 1,
                    total: 0,
                    done: 0,
                    settled: true,
                    added: 0,
                    removed: 0,
                }),
            }
            let reviewed = self.reviewed.contains(&item.id);
            if let Some(file) = files.last_mut() {
                file.settled &= reviewed;
                file.added += item.added;
                file.removed += item.removed;
            }
        }
        let at: HashMap<_, _> = files
            .iter()
            .enumerate()
            .map(|(i, file)| {
                let id = &items[file.items.start].id;
                ((id.path.as_str(), id.commit.as_deref()), i)
            })
            .collect();
        for item in self.groups.iter().flat_map(|g| &g.items) {
            let id = &item.id;
            if let Some(&i) = at.get(&(id.path.as_str(), id.commit.as_deref())) {
                files[i].total += 1;
                files[i].done += usize::from(self.reviewed.contains(id));
            }
        }
        let mut cards = self.cards.borrow_mut();
        cards.groups = self.groups_version;
        cards.selected = self.selected.clone();
        cards.files = files;
        cards.version += 1;
    }

    /// The card hunk `i` of the shown group is in, and its place.
    fn card_at(&self, i: usize) -> Option<(usize, FileCard)> {
        self.sync_cards();
        let files = &self.cards.borrow().files;
        let at = files.partition_point(|c| c.items.end <= i);
        Some((at, files.get(at)?.clone()))
    }

    fn card_of(&self, i: usize) -> Option<FileCard> {
        self.card_at(i).map(|(_, card)| card)
    }

    fn items_of(&self, card: &FileCard) -> &[HunkItem] {
        self.group()
            .and_then(|g| g.items.get(card.items.clone()))
            .unwrap_or_default()
    }

    /// Whether a hunk's lines show, given that its file does.
    pub(super) fn shows(&self, item: &HunkItem) -> bool {
        let open = if self.reviewed.contains(&item.id) {
            self.reopened.contains(&item.id)
        } else {
            !self.folded.contains(&item.id)
        };
        open && (item.kind != Kind::Moved || self.shown.contains(&item.id))
    }

    /// Whether a file shows its hunks. One with nothing left to review does
    /// for as long as one of them was opened again.
    fn file_open(&self, card: &FileCard) -> bool {
        if card.settled {
            let items = self.items_of(card);
            items.iter().any(|item| self.reopened.contains(&item.id))
        } else {
            !self.folded_files.contains(&card.key)
        }
    }

    /// Folds a hunk to its bar, or opens it again. Moved code starts out
    /// folded: it shows once asked for.
    pub(super) fn toggle_card(&mut self, id: &HunkId, moved: bool) {
        let reviewed = self.reviewed.contains(id);
        let open = if reviewed {
            self.reopened.contains(id)
        } else {
            !self.folded.contains(id)
        };
        if open && (!moved || self.shown.contains(id)) {
            if moved {
                self.shown.remove(id);
            }
            if reviewed {
                self.reopened.remove(id);
            } else if !moved {
                self.folded.insert(id.clone());
            }
        } else {
            self.open(id.clone(), moved);
        }
        self.estimates_version = self.estimates_version.wrapping_add(1);
    }

    fn open(&mut self, id: HunkId, moved: bool) {
        self.folded.remove(&id);
        if moved {
            self.shown.insert(id.clone());
        }
        if self.reviewed.contains(&id) {
            self.reopened.insert(id);
        }
    }

    /// Folds a file to its bar, or opens it again. One with nothing left to
    /// review opens onto its code, not onto a list of folded hunks.
    fn toggle_file(&mut self, card: &FileCard) {
        let ids: Vec<_> = self.items_of(card).iter().map(|i| i.id.clone()).collect();
        let open = self.file_open(card);
        if card.settled {
            for id in ids {
                if open {
                    self.reopened.remove(&id);
                } else {
                    self.reopened.insert(id);
                }
            }
        } else if open {
            self.folded_files.insert(card.key.clone());
        } else {
            self.folded_files.remove(&card.key);
        }
        self.estimates_version = self.estimates_version.wrapping_add(1);
    }

    /// Opens the current hunk, and the file it is in.
    pub(super) fn open_current(&mut self) {
        let Some((id, moved)) = self
            .current_item()
            .map(|item| (item.id.clone(), item.kind == Kind::Moved))
        else {
            return;
        };
        if let Some(card) = self.card_of(self.current) {
            self.folded_files.remove(&card.key);
        }
        self.open(id, moved);
        self.estimates_version = self.estimates_version.wrapping_add(1);
    }

    /// The function a hunk is in. Its place in the file is said beside it.
    fn band(&self, item: &HunkItem) -> Option<&str> {
        let &(f, h) = self.painted_at.get(&item.id)?;
        let hunk = &self.painted[f].hunks[h];
        hunk.named.then_some(hunk.band.as_str())
    }

    /// The band over the lines of a hunk alone in its card. One with a bar
    /// of its own says it there.
    fn over(&self, item: &HunkItem, solo: bool) -> Option<&str> {
        (solo && item.kind != Kind::Moved)
            .then(|| self.band(item))
            .flatten()
    }

    /// What a hunk shows under its bar, at the layout it has: its rows, and
    /// the threads among them.
    fn body_height(&self, item: &HunkItem, solo: bool) -> f32 {
        if !self.shows(item) {
            return 0.0;
        }
        if let Some(of) = self.pictures.get(&item.id) {
            return self.media.height(of, self.width);
        }
        let lines = self
            .painted_at
            .get(&item.id)
            .map(|&(f, h)| self.painted[f].hunks[h].height())
            .unwrap_or_else(|| item.lines.len() as f32 * t::LINE_H);
        let band = self.over(item, solo).map_or(0.0, |_| t::BAND_H);
        band + lines + self.notes_height(item)
    }

    /// Under the last line of a card, when that is what it ends in.
    fn foot(&self, last: Option<&HunkItem>) -> f32 {
        match last {
            Some(item) if self.shows(item) && !self.pictures.contains_key(&item.id) => t::CARD_PB,
            _ => 0.0,
        }
    }

    /// A file's settled height, and the gap under it. The same painted rows
    /// supply both this and the mounted layout.
    pub(super) fn file_height(&self, card: &FileCard) -> f32 {
        let items = self.items_of(card);
        if !card.solo() && !self.file_open(card) {
            return t::CARD_HEAD_H + t::CARD_GAP;
        }
        let bar = if card.solo() { 0.0 } else { t::HUNK_BAR_H };
        let hunk = |item| bar + self.body_height(item, card.solo());
        let body: f32 = items.iter().map(hunk).sum();
        t::CARD_HEAD_H + body + self.foot(items.last()) + t::CARD_GAP
    }

    /// Works out [`Places`] again if a height or the shown files moved.
    pub(super) fn sync_places(&self) {
        self.sync_cards();
        let cards = self.cards.borrow();
        let version = Some((self.heights_version(), cards.version));
        if self.places.borrow().version == version {
            return;
        }
        let mut places = Places {
            version,
            ..Default::default()
        };
        let mut top = 0.0;
        for card in &cards.files {
            places.files.push(top);
            // Handed over a bar early: once only that much of a hunk is left
            // above the fold, the bar the reader sees is the next one's.
            places.stops.push((card.items.start, top - t::CARD_HEAD_H));
            if card.solo() || !self.file_open(card) {
                places.tops.extend(card.items.clone().map(|_| top));
            } else {
                let mut at = top + t::CARD_HEAD_H;
                for (i, item) in card.items.clone().zip(self.items_of(card)) {
                    if i > card.items.start {
                        places.stops.push((i, at - t::CARD_HEAD_H - t::HUNK_BAR_H));
                    }
                    places.tops.push(at);
                    at += t::HUNK_BAR_H + self.body_height(item, false);
                }
            }
            top += self.file_height(card);
        }
        places.end = top;
        drop(cards);
        *self.places.borrow_mut() = places;
    }

    /// The shown group's hunk at a cards-viewport offset: the one whose bar
    /// is stuck at the top, or about to be. The offset clamps into the last
    /// one, so at the bottom of the scroll the current hunk is still the one
    /// at the top, never one that has only just peeked in at the bottom.
    pub(super) fn in_view_pos(&self, offset_y: f32) -> Option<usize> {
        self.sync_places();
        let stops = &self.places.borrow().stops;
        let at = offset_y - MAIN_PT;
        let past = stops.partition_point(|&(_, stop)| stop <= at);
        stops.get(past.max(1) - 1).map(|&(i, _)| i)
    }

    /// The hunk `step` stops from the current one. A folded file is one.
    pub(super) fn stop_from(&self, step: isize) -> Option<usize> {
        self.sync_places();
        let stops = &self.places.borrow().stops;
        let at = stops.partition_point(|&(i, _)| i <= self.current).max(1) - 1;
        let to = at.saturating_add_signed(step.signum());
        stops
            .get(to.min(stops.len().checked_sub(1)?))
            .map(|&(i, _)| i)
    }

    /// Where the current hunk goes to be read: what is put at the top, how
    /// far below the page's edge, and the scroll that does it. The first
    /// hunk of a file brings the file's bar; another goes right under it.
    pub(super) fn landing(&self) -> Option<(String, f32, f32)> {
        let item = self.current_item()?;
        let (at, card) = self.card_at(self.current)?;
        self.sync_places();
        let places = self.places.borrow();
        if self.current == card.items.start || !self.file_open(&card) {
            let top = *places.files.get(at)?;
            return Some((card.key.to_string(), MAIN_PT, top + MAIN_PT));
        }
        let top = *places.tops.get(self.current)?;
        Some((hunk_key(item), BAR_AT, top + MAIN_PT - BAR_AT))
    }

    /// What scrolling the current hunk into view brings into it.
    pub(super) fn sight(&self) -> Option<String> {
        let card = self.card_of(self.current)?;
        Some(if card.solo() || !self.file_open(&card) {
            card.key.to_string()
        } else {
            hunk_key(self.current_item()?)
        })
    }

    /// How much is stuck over a hunk's own bar when its lines are at the top.
    pub(super) fn stuck_over(&self, i: usize) -> f32 {
        match self.card_of(i) {
            Some(card) if !card.solo() => t::CARD_HEAD_H,
            _ => 0.0,
        }
    }

    /// What a hunk's part of the page is keyed by, and where it starts.
    pub(super) fn part(&self, i: usize, item: &HunkItem) -> Option<(String, f32)> {
        let card = self.card_of(i)?;
        self.sync_places();
        let top = *self.places.borrow().tops.get(i)?;
        Some(if card.solo() || !self.file_open(&card) {
            (card.key.to_string(), top)
        } else {
            (hunk_key(item), top)
        })
    }

    /// The band between a hunk's bar and its lines.
    pub(super) fn band_height(&self, i: usize, item: &HunkItem) -> f32 {
        let solo = self.card_of(i).is_some_and(|card| card.solo());
        self.over(item, solo).map_or(0.0, |_| t::BAND_H)
    }

    /// Whether hunk `i`'s lines are on the page.
    pub(super) fn lines_show(&self, i: usize, item: &HunkItem) -> bool {
        let file = |card: FileCard| card.solo() || self.file_open(&card);
        self.shows(item)
            && !self.pictures.contains_key(&item.id)
            && self.card_of(i).is_some_and(file)
    }
}

fn hunk_key(item: &HunkItem) -> String {
    format!("hunk-{}", item.index)
}

// ---------------------------------------------------------------- marking

/// Marks the file `key` names reviewed, or the current one: every hunk its
/// card shows, and no other. The next file's bar takes its place. One with
/// nothing left to mark is reopened instead.
pub(super) fn mark_file(s: &mut State, tx: &mut Tx, key: Option<&str>) {
    let m = &mut s.review;
    m.sync_cards();
    let card = match key {
        Some(key) => {
            let cards = m.cards.borrow();
            cards.files.iter().find(|c| &*c.key == key).cloned()
        }
        None => m.card_of(m.current),
    };
    let Some(card) = card else { return };
    let Some(group) = m.group() else { return };
    let was = group.key.clone();
    let id = |i: usize| group.items.get(i).map(|item| item.id.clone());
    let (first, next) = (id(card.items.start), id(card.items.end));
    let ids: Vec<_> = card.items.clone().filter_map(id).collect();
    m.mark(&ids, !card.settled);
    let to = if card.settled { first } else { next };
    if m.selected.as_ref() == Some(&was)
        && let Some(group) = m.group()
    {
        let at = |id: &HunkId| group.items.iter().position(|item| &item.id == id);
        let last = group.items.len().saturating_sub(1);
        m.current = to.as_ref().and_then(at).unwrap_or(if card.settled {
            m.current.min(last)
        } else {
            last
        });
    }
    tx.settle();
    // Reopened by hand, it is under the pointer already.
    if !card.settled || key.is_none() {
        scroll_current(s, tx, true);
    }
}

// ---------------------------------------------------------------- drawing

/// The files of the shown group. One virtual row each: only the cards near
/// the viewport are built, laid out and shaped, however many the branch
/// carries. The gap between two rides inside the row, since virtual rows
/// stack without one.
pub(super) fn list(s: &State) -> El {
    let m = &s.review;
    m.sync_places();
    let cards = m.cards.borrow();
    col()
        .key("review-cards")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_key_with::<State>(
            cards.files.len(),
            180.0,
            |s: &State, i, emit| match s.review.cards.borrow().files.get(i) {
                Some(card) => emit(&card.key),
                None => emit("file-?"),
            },
            |s: &State, i| {
                let card = s.review.cards.borrow().files.get(i).cloned();
                card.map_or_else(el, |card| ui::card_row(file_card(s, &card)))
            },
        )
        // What a card will measure, before it mounts. Its own measurement
        // takes over; this only has to be close for the scrollbar, and for a
        // jump to land near it.
        .virtual_row_estimates(|s: &State, i| {
            let m = &s.review;
            let cards = m.cards.borrow();
            cards.files.get(i).map(|card| m.file_height(card))
        })
        .virtual_row_estimates_version((m.heights_version(), cards.version))
        .virtual_rows_version((m.rows_version, cards.version, s.host.review_mark))
        .virtual_overscan(0.5, 0.25)
}

/// A file's card. Its bar sticks while the card scrolls through the viewport,
/// opaque so lines pass under it, until the card's bottom pushes it off.
fn file_card(s: &State, card: &FileCard) -> El {
    let m = &s.review;
    let items = m.items_of(card);
    let out = ui::card(card.key.to_string());
    if let (true, [item]) = (card.solo(), items) {
        return out
            .child(if item.kind == Kind::Moved {
                moved_head(s, card, item)
            } else {
                hunk_head(s, card, item)
            })
            .children(hunk_body(s, item, true).map(|body| body.pb(m.foot(Some(item)))));
    }
    let open = m.file_open(card);
    let out = out.child(file_head(s, card, items, open));
    if !open {
        return out;
    }
    out.child(
        col()
            .key(format!("{}-hunks", card.key))
            .w_full()
            .pb(m.foot(items.last()))
            .children(hunks(s, card, items)),
    )
}

/// The path, its directory giving way first.
fn path_label(item: &HunkItem) -> El {
    let (dir, name) = ui::path_parts(&item.path);
    row()
        .shrink()
        .min_w(0.0)
        .items_center()
        .child(dir)
        .child(name)
}

/// Words after a path, which give way before the file's name does.
fn aside(words: El) -> El {
    words.truncate().shrink_by(1000.0).ml(10.0)
}

fn file_head(s: &State, card: &FileCard, items: &[HunkItem], open: bool) -> El {
    let fold = {
        let key = card.key.clone();
        move |s: &mut State, tx: &mut Tx| {
            let m = &mut s.review;
            let card = {
                let cards = m.cards.borrow();
                cards.files.iter().find(|c| c.key == key).cloned()
            };
            let Some(card) = card else { return };
            tx.settle();
            hold(tx, card.key.to_string(), MAIN_PT);
            m.toggle_file(&card);
        }
    };
    let key = card.key.clone();
    let help = if card.settled {
        "Not reviewed after all".to_string()
    } else {
        format!("Mark {} reviewed", ui::count(items.len(), "hunk"))
    };
    let mut mark = mark_button(format!("{key}-reviewed"), card.settled).medium();
    if s.host.review_mark == Unit::File {
        mark = with_key(s, mark);
    }
    let mark = mark
        .build()
        .help(help)
        .on_press(move |s: &mut State, tx: &mut Tx| mark_file(s, tx, Some(&key)));
    // Marked whole, a file is only part done when some of it is elsewhere.
    let whole = card.done == 0 || card.done == card.total;
    let said = if s.host.review_mark == Unit::File && whole {
        ui::count(card.total, "hunk")
    } else {
        format!("{} of {} reviewed", card.done, card.total)
    };
    ui::folding_card_head(fold.clone())
        .child(disclosure(format!("{}-fold", card.key), open).on_press(fold))
        .children(
            items
                .first()
                .map(|item| path_label(item).child(aside(ui::muted(said)))),
        )
        .child(ui::spring())
        .children(items.first().and_then(|item| presentation(s, item)))
        .child(stats(card.added, card.removed, 0))
        .child(mark)
}

/// The hunks of a file, each under its own bar: all of them, or for a long
/// file a list that builds those near the viewport.
fn hunks(s: &State, card: &FileCard, items: &[HunkItem]) -> Vec<El> {
    let m = &s.review;
    let rows = |item: &HunkItem| match m.painted_at.get(&item.id) {
        Some(&(f, h)) if m.shows(item) => m.painted[f].hunks[h].len() + 1,
        _ => 1,
    };
    if items.iter().map(rows).sum::<usize>() <= diff::VIRTUAL_ABOVE {
        return items.iter().map(|item| hunk_part(s, item)).collect();
    }
    let first = card.items.start;
    let at = move |s: &State, i: usize| s.review.group()?.items.get(first + i).cloned();
    let version = m.cards.borrow().version;
    vec![
        col()
            .key(format!("{}-list", card.key))
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows_key_with::<State>(
                items.len(),
                180.0,
                move |s: &State, i, emit| {
                    let item = s.review.group().and_then(|g| g.items.get(first + i));
                    diff::numbered("hunk-", item.map_or(usize::MAX, |i| i.index), emit)
                },
                move |s: &State, i| {
                    at(s, i).map_or_else(el, |item| {
                        // It arrives as part of its card, never on its own.
                        hunk_part(s, &item)
                            .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
                    })
                },
            )
            .virtual_row_estimates(move |s: &State, i| {
                let m = &s.review;
                let item = m.group()?.items.get(first + i)?;
                Some(t::HUNK_BAR_H + m.body_height(item, false))
            })
            .virtual_row_estimates_version((m.heights_version(), version))
            .virtual_rows_version((m.rows_version, version, s.host.review_mark))
            .virtual_overscan(0.5, 0.25),
    ]
}

/// One hunk of a file with others: its bar, and its lines.
fn hunk_part(s: &State, item: &HunkItem) -> El {
    let m = &s.review;
    let reviewed = m.reviewed.contains(&item.id);
    let moved = item.kind == Kind::Moved;
    let fold = fold(item, hunk_key(item), BAR_AT);
    let mut label = row().shrink().min_w(0.0).items_center().gap(10.0);
    if moved {
        label = label.child(icon(&ui::ICON_MOVED, 14.0).color(t::info()).shrink_by(0.0));
    }
    // Where moved code went says which lines it is.
    let went = item.detail.as_deref().filter(|_| moved);
    let name = went.or_else(|| m.band(item));
    let range = range_text(item).filter(|_| went.is_none());
    label = label
        .children(name.map(|name| {
            ui::words(name.to_string(), t::mono_small(), t::muted())
                .min_w(0.0)
                .truncate()
        }))
        .children(range.map(|text| ui::muted(text).shrink_by(0.0)))
        .children(moved.then(|| ui::muted(moved_text(item)).shrink_by(0.0)));
    // Its button says it is reviewed.
    let tag = (!moved && !matches!(item.kind, Kind::Unreviewed | Kind::Reviewed))
        .then(|| ui::tag(item.kind.tag(), tone(item.kind)));
    let bar = ui::folding_part_head(BAR_AT, fold.clone())
        .child(disclosure(format!("hunk-{}-fold", item.index), m.shows(item)).on_press(fold))
        .child(label)
        .children(tag)
        .child(ui::spring())
        .children((!moved).then(|| stats(item.added, item.removed, 0)))
        .child(match (s.host.review_mark, reviewed) {
            (Unit::Hunk, _) => reviewed_button(s, item, reviewed, true),
            // The file's button marks it. It can be reviewed when others of
            // the file are not: marked while hunks were, or in another group.
            (Unit::File, true) => marker(Kind::Reviewed),
            (Unit::File, false) => el(),
        });
    col()
        .key(hunk_key(item))
        .w_full()
        .child(bar)
        .children(hunk_body(s, item, false))
}

/// What a hunk shows under its bar: its lines and the threads among them, or
/// what a file with no lines holds.
fn hunk_body(s: &State, item: &HunkItem, solo: bool) -> Option<El> {
    let m = &s.review;
    if !m.shows(item) {
        return None;
    }
    if let Some(of) = m.pictures.get(&item.id) {
        return Some(m.media.view(s, shelf, &hunk_key(item), of, m.width));
    }
    Some(
        col()
            .key(format!("hunk-{}-body", item.index))
            .w_full()
            .children(m.over(item, solo).map(diff::band))
            .children(painted_lines(m, item, &s.host.theme)),
    )
}

/// The bar of a file with one hunk to show. The directory truncates first,
/// then the range, and the file name only once it alone is wider than the
/// room left. The tag and the Reviewed button never shrink.
fn hunk_head(s: &State, card: &FileCard, item: &HunkItem) -> El {
    let m = &s.review;
    let open = m.shows(item);
    let fold = fold(item, card.key.to_string(), MAIN_PT);
    let picture = m.pictures.get(&item.id).filter(|_| open);
    ui::folding_card_head(fold.clone())
        .child(disclosure(format!("hunk-{}-fold", item.index), open).on_press(fold))
        .child(path_label(item).children(range_text(item).map(|text| aside(ui::muted(text)))))
        .children(
            (item.kind != Kind::Unreviewed).then(|| ui::tag(item.kind.tag(), tone(item.kind))),
        )
        .child(ui::spring())
        .children(presentation(s, item))
        .children(picture.and_then(|of| media::open_button(s, shelf, &hunk_key(item), of)))
        .child(stats(item.added, item.removed, 0))
        .child(reviewed_button(
            s,
            item,
            m.reviewed.contains(&item.id),
            false,
        ))
}

/// [`hunk_head`] for code that only moved.
fn moved_head(s: &State, card: &FileCard, item: &HunkItem) -> El {
    let m = &s.review;
    let fold = fold(item, card.key.to_string(), MAIN_PT);
    let detail = item
        .detail
        .as_ref()
        .map(|detail| aside(ui::words(detail.clone(), t::mono_small(), t::text())));
    ui::folding_card_head(fold.clone())
        .child(icon(&ui::ICON_MOVED, 14.0).color(t::info()).shrink_by(0.0))
        .child(
            path_label(item)
                .children(detail)
                .child(aside(ui::muted(moved_text(item)))),
        )
        .child(ui::spring())
        .children(presentation(s, item))
        .child(
            Button::new(
                format!("hunk-{}-show", item.index),
                if m.shows(item) { "Hide" } else { "Show" },
            )
            .medium()
            .ghost()
            .build()
            .on_press(fold),
        )
        .child(reviewed_button(
            s,
            item,
            m.reviewed.contains(&item.id),
            false,
        ))
}

fn moved_text(item: &HunkItem) -> String {
    format!("moved, unchanged · {}", ui::count(item.lines.len(), "line"))
}

fn disclosure(key: String, open: bool) -> El {
    ui::disclosure(key, open)
        .focusable(true)
        .help(if open { "Fold" } else { "Expand" })
}

/// Keeps the bar `key` starts with where it is while what is under it folds.
fn hold(tx: &mut Tx, key: String, at: f32) {
    place::hold_head(tx, "review-main", key, at, |s| &s.review.scroll_y);
}

/// What pressing a hunk's bar, or the button in it for that, does. The bar is
/// the top of what `key` names, and sticks at `at`.
fn fold(item: &HunkItem, key: String, at: f32) -> impl Fn(&mut State, &mut Tx) + Clone + 'static {
    let (id, moved) = (item.id.clone(), item.kind == Kind::Moved);
    move |s, tx| {
        tx.settle();
        hold(tx, key.clone(), at);
        s.review.toggle_card(&id, moved);
    }
}

fn mark_button(key: String, reviewed: bool) -> Button {
    let button = Button::new(key, "Reviewed");
    if reviewed {
        button.ghost().icon(&ui::ICON_TICK, t::accent())
    } else {
        button
    }
}

/// The key for a mark, on the button that does what it does.
fn with_key(s: &State, button: Button) -> Button {
    let key = crate::keys::cap(s, "review", "review.mark");
    if key.is_empty() {
        button
    } else {
        button.keys(key)
    }
}

fn reviewed_button(s: &State, item: &HunkItem, reviewed: bool, small: bool) -> El {
    let id = item.id.clone();
    let mut button = mark_button(format!("hunk-{}-reviewed", item.index), reviewed);
    button = if small {
        button.small()
    } else {
        button.medium()
    };
    with_key(s, button)
        .build()
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if s.review.reviewed.contains(&id) {
                tx.settle();
                s.review.toggle(id.clone());
            } else {
                mark_reviewed(s, tx, id.clone());
            }
        })
}

/// Shows a whole Markdown file as it reads, or as it is written.
pub(super) fn set_document(m: &mut Model, f: usize, rendered: bool) {
    m.painted[f].render(rendered);
    m.estimates_version = m.estimates_version.wrapping_add(1);
    m.rows_version = m.rows_version.wrapping_add(1);
}

fn presentation(s: &State, item: &HunkItem) -> Option<El> {
    let m = &s.review;
    let &(f, h) = m.painted_at.get(&item.id)?;
    let file = &m.painted[f];
    file.markdown().then(|| {
        ui::document_switch(
            &s.pills,
            &format!("document-{f}"),
            file.hunks[h].rendering,
            true,
            move |s, on| set_document(&mut s.review, f, on),
        )
    })
}

fn range_text(item: &HunkItem) -> Option<String> {
    if item.line_start == 0 {
        return None;
    }
    if item.line_end <= item.line_start {
        Some(format!("line {}", item.line_start))
    } else {
        Some(format!("lines {}–{}", item.line_start, item.line_end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A branch where `a.rs` has three hunks, `b.rs` one and `c.rs` two, all
    /// of them with one line.
    fn model(by: By) -> Model {
        let hunks = |path: &str, n: usize| {
            let head = format!("diff --git a/{path} b/{path}\n");
            (0..n).fold(head, |out, i| {
                let at = i * 50 + 1;
                format!("{out}@@ -{at},0 +{at},1 @@\n+{path} {i}\n")
            })
        };
        let diff = hunks("a.rs", 3) + &hunks("b.rs", 1) + &hunks("c.rs", 2);
        let mut m = Model {
            by,
            files: Arc::new(gitten_core::parse_unified_diff(&diff)),
            ..Default::default()
        };
        m.rebuild();
        m
    }

    fn cards(m: &Model) -> Vec<(String, Range<usize>, usize, usize, bool)> {
        m.sync_cards();
        let cards = m.cards.borrow();
        cards
            .files
            .iter()
            .map(|c| {
                let open = m.file_open(c);
                (c.key.to_string(), c.items.clone(), c.done, c.total, open)
            })
            .collect()
    }

    fn mark(m: &mut Model, i: usize) {
        let id = m.group().unwrap().items[i].id.clone();
        m.toggle(id);
    }

    #[test]
    fn a_file_is_one_card_and_counts_what_left_it() {
        let mut m = model(By::Kind);
        assert_eq!(
            cards(&m),
            [
                ("file-a.rs".into(), 0..3, 0, 3, true),
                ("file-b.rs".into(), 3..4, 0, 1, true),
                ("file-c.rs".into(), 4..6, 0, 2, true),
            ]
        );
        // By kind a reviewed hunk moves away, and still counts.
        mark(&mut m, 0);
        assert_eq!(cards(&m)[0], ("file-a.rs".into(), 0..2, 1, 3, true));
    }

    #[test]
    fn a_file_folds_with_its_last_hunk_and_opens_onto_its_code() {
        let mut m = model(By::File);
        for i in 0..2 {
            mark(&mut m, i);
            assert!(cards(&m)[0].4);
        }
        mark(&mut m, 2);
        assert_eq!(cards(&m), [("file-a.rs".into(), 0..3, 3, 3, false)]);
        let card = m.card_of(0).unwrap();
        m.toggle_file(&card);
        assert!(m.file_open(&card));
        assert!(m.items_of(&card).iter().all(|item| m.shows(item)));
        m.toggle_file(&card);
        assert!(!m.file_open(&card));
    }

    #[test]
    fn a_folded_file_is_one_stop() {
        let mut m = model(By::Kind);
        assert_eq!(m.stop_from(1), Some(1));
        let card = m.card_of(0).unwrap();
        m.toggle_file(&card);
        assert_eq!(m.stop_from(1), Some(3));
        m.current = 3;
        assert_eq!(m.stop_from(-1), Some(0));
        // From a hunk inside it, as after folding around the reader.
        m.current = 2;
        assert_eq!(m.stop_from(1), Some(3));
        m.current = 5;
        assert_eq!(m.stop_from(1), Some(5));
    }

    #[test]
    fn a_scroll_reads_the_hunk_under_the_files_bar() {
        let m = model(By::Kind);
        m.sync_places();
        let hunk = t::HUNK_BAR_H + t::LINE_H;
        let tops: Vec<f32> = m.places.borrow().tops.clone();
        assert_eq!(tops[0], t::CARD_HEAD_H);
        assert_eq!(tops[1], tops[0] + hunk);
        // A file's height is where the next one starts.
        assert_eq!(tops[3], tops[2] + hunk + t::CARD_PB + t::CARD_GAP);
        for (i, id) in m.group().unwrap().items.iter().enumerate() {
            let mut at = model(By::Kind);
            at.current = i;
            let (key, _, scroll) = at.landing().unwrap();
            assert_eq!(at.in_view_pos(scroll), Some(i), "{key} {id:?}");
        }
    }

    #[test]
    fn going_to_a_hunk_opens_what_hides_it() {
        let mut m = model(By::Kind);
        let card = m.card_of(0).unwrap();
        m.toggle_file(&card);
        m.current = 1;
        let id = m.current_item().unwrap().id.clone();
        m.toggle_card(&id, false);
        m.open_current();
        assert!(m.file_open(&card));
        assert!(m.shows(m.current_item().unwrap()));
        assert_eq!(m.landing().unwrap().0, "hunk-1");
    }
}
