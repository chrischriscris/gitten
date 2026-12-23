//! Which cards Review lays out in a frame: the ones near the viewport at
//! once, the rest a few milliseconds at a time over the next frames.

use std::ops::Range;
use std::time::Instant;

use super::*;
use crate::place::{Stand, Stands};

/// How long a frame spends laying out hunks that are off screen.
const LAY_BUDGET: Duration = Duration::from_millis(3);

impl Model {
    /// Lays out the hunks the cards column holds, ahead of anything that
    /// measures them: those within a viewport of the screen now, the rest
    /// for as long as the frame has [`LAY_BUDGET`] left.
    pub(super) fn lay_shown(&self, host: &Host) {
        let start = Instant::now();
        let (hunks, near) = self.lay_order();
        let pending = diff::lay(&self.painted, &hunks, near, Some(start + LAY_BUDGET), host);
        self.pending.set(pending);
        self.note_laid(&hunks);
    }

    /// The shown hunks, the ones near the viewport first, and how many those
    /// are. Placed by the heights as they stand.
    fn lay_order(&self) -> (Vec<(usize, usize)>, usize) {
        self.sync_row_tops();
        let cache = self.row_tops.borrow();
        let tops = &cache.tops;
        // Before the first layout callback: more than any window.
        let view = match self.view_h.get() {
            0. => 2000.,
            h => h,
        };
        let top = self.scroll_y.get() - MAIN_PT;
        let first = tops.partition_point(|&t| t <= top - view).saturating_sub(1);
        let end = tops.partition_point(|&t| t < top + 2. * view);
        let items = self.group().map_or(&[][..], |g| &g.items);
        let first = first.min(items.len());
        let end = end.clamp(first, items.len());
        let at = |item: &HunkItem| self.painted_at.get(&item.id).copied();
        let mut hunks: Vec<_> = items[first..end].iter().filter_map(at).collect();
        let near = hunks.len();
        hunks.extend(items[..first].iter().chain(&items[end..]).filter_map(at));
        (hunks, near)
    }

    fn note_laid(&self, hunks: &[(usize, usize)]) {
        let newest = hunks
            .iter()
            .map(|&(f, h)| self.painted[f].hunks[h].version())
            .max()
            .unwrap_or(0);
        self.laid.set(self.laid.get().max(newest));
    }

    /// Ahead of a jump to the current card: it and everything above it are
    /// laid, so its place is computed from real heights.
    pub(super) fn lay_to_current(&self, host: &Host) {
        let Some(group) = self.group() else {
            return;
        };
        let hunks: Vec<_> = group
            .items
            .iter()
            .take(self.current + 1)
            .filter_map(|item| self.painted_at.get(&item.id).copied())
            .collect();
        diff::lay(&self.painted, &hunks, hunks.len(), None, host);
        self.note_laid(&hunks);
        self.sync_row_tops();
        if let Some(&top) = self.row_tops.borrow().tops.get(self.current) {
            self.scroll_y.set(top + MAIN_PT);
        }
    }

    /// Where the shown cards `of` stand, or the ones near the viewport, laid
    /// out down to the last of them.
    pub fn stands(&self, host: &Host, of: Option<Range<usize>>) -> Option<Stands> {
        let items = &self.group()?.items;
        let (scroll, view) = (self.scroll_y.get() - MAIN_PT, self.view_h.get());
        self.sync_row_tops();
        let of = of.unwrap_or_else(|| {
            let tops = &self.row_tops.borrow().tops;
            let first = tops.partition_point(|&t| t <= scroll).saturating_sub(1);
            first..tops.partition_point(|&t| t < scroll + 1.5 * view)
        });
        let at = |item: &HunkItem| self.painted_at.get(&item.id).copied();
        let hunks: Vec<_> = items.get(..of.end)?.iter().filter_map(at).collect();
        diff::lay(&self.painted, &hunks, hunks.len(), None, host);
        self.note_laid(&hunks);
        self.sync_row_tops();
        let tops = &self.row_tops.borrow().tops;
        let last = items.len().checked_sub(1)?;
        Some(Stands {
            cards: of
                .filter_map(|i| {
                    let item = &items[i];
                    let (f, h) = at(item)?;
                    let shown = self.open(item, self.reviewed.contains(&item.id))
                        && !self.pictures.contains_key(&item.id)
                        && (item.kind != Kind::Moved || self.shown.contains(&item.id));
                    let banded = item.kind != Kind::Moved && self.band(item).is_some();
                    let named = (i, format!("hunk-{}", item.index), tops[i]);
                    let hunks = h..if shown { h + 1 } else { h };
                    Some(Stand::new(named, &self.painted[f], hunks, |_| {
                        if banded { t::BAND_H } else { 0.0 }
                    }))
                })
                .collect(),
            scroll,
            pad: MAIN_PT,
            view,
            end: tops[last] + self.card_height(&items[last]) + t::PAGE_PB,
        })
    }

    /// Whether the cards are still catching up and on screen to do it: a
    /// hidden screen lays nothing, so asking would redraw for ever.
    pub(super) fn wants_frame(&self, screen: Screen) -> bool {
        screen == Screen::Review && self.pending.get()
    }

    /// What every card height, and anything derived from them, is good for.
    /// Threads wrap by the pane's width, whatever the code does.
    pub(super) fn heights_version(&self) -> (u64, u64) {
        let notes = if self.discussion.threads.is_empty() {
            0
        } else {
            self.notes_measure() as u64
        };
        (
            // Neither ever goes back, so their sum never repeats.
            self.estimates_version.wrapping_add(self.media.version()),
            self.laid.get() << 16 | notes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A branch of one-hunk files with lines that wrap at a narrow pane,
    /// loaded and grouped at `width`.
    fn loaded(width: f32, host: &Host) -> Model {
        let diff: String = (0..400)
            .map(|i| {
                let long = "word ".repeat(10 + i % 30);
                let ext = if i % 7 == 0 { "md" } else { "rs" };
                format!("diff --git a/f{i}.{ext} b/f{i}.{ext}\n@@ -0,0 +1,2 @@\n+{long}\n+short\n")
            })
            .collect();
        let files = gitten_core::parse_unified_diff(&diff);
        let prepared = diff::prepare(&files, host);
        let mut m = Model {
            width,
            ..Default::default()
        };
        m.append_paint(&files, prepared, None, host);
        m.files = Arc::new(files);
        m.view_h.set(600.);
        m.rebuild();
        m
    }

    fn settle(m: &Model, host: &Host) {
        m.lay_shown(host);
        for _ in 0..1000 {
            if !m.pending.get() {
                return;
            }
            m.lay_shown(host);
        }
        panic!("layout never finished");
    }

    fn heights(m: &Model) -> Vec<f32> {
        let items = &m.group().unwrap().items;
        items.iter().map(|i| m.card_height(i)).collect()
    }

    #[test]
    fn heights_match_a_full_layout_once_nothing_is_pending() {
        let host = Host::new();
        let mut m = loaded(900., &host);
        settle(&m, &host);
        m.width = 380.;
        m.reflow(&host);
        settle(&m, &host);
        let mut full = loaded(380., &host);
        for file in &mut full.painted {
            file.reflow(380., &host);
        }
        assert_eq!(heights(&m), heights(&full));
        assert!(heights(&m) != heights(&loaded(900., &host)));
    }

    #[test]
    fn cards_in_view_are_final_in_the_first_pass() {
        let host = Host::new();
        let mut m = loaded(900., &host);
        settle(&m, &host);
        m.sync_row_tops();
        m.scroll_y.set(m.row_tops.borrow().tops[200] + MAIN_PT);
        m.width = 380.;
        m.reflow(&host);
        let (order, near) = m.lay_order();
        let items = &m.group().unwrap().items;
        assert_eq!(order.len(), items.len());
        assert!(items.len() > 300);
        assert!(order[..near].contains(&m.painted_at[&items[200].id]));
        assert!(near < order.len() / 2);
        m.lay_shown(&host);
        // The top card and its neighbours do not change under the reader
        // while the rest settle.
        let around = |m: &Model| heights(m)[198..210].to_vec();
        let first = around(&m);
        settle(&m, &host);
        assert_eq!(around(&m), first);
    }

    #[test]
    fn nothing_asks_for_a_frame_at_rest() {
        let host = Host::new();
        let m = loaded(900., &host);
        assert!(!m.wants_frame(Screen::Review));
        settle(&m, &host);
        assert!(!m.wants_frame(Screen::Review));
        m.pending.set(true);
        assert!(m.wants_frame(Screen::Review));
        assert!(!m.wants_frame(Screen::Changes));
    }
}
