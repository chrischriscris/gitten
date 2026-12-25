//! A file's diff as a card, for every page that shows one: the head is the
//! caller's, the rows under it are these. Each hunk stands under what the
//! caller draws over it, and a long file is windowed.

use std::rc::Rc;

use rune::{Color, El, col, el, row};

use crate::diff;
use crate::media::{self, Of, Shelf};
use crate::state::State;
use crate::tokens as t;
use crate::ui;

/// Where a card's rows find their file again: the windowed list builds them
/// from the state, long after the card was.
#[derive(Clone, Copy)]
pub struct Cards {
    pub key: &'static str,
    pub get: fn(&State, usize) -> Option<&diff::File>,
    pub get_mut: fn(&mut State, usize) -> Option<&mut diff::File>,
    /// What stands over hunk `h` of file `i`. Drawn only where [`Rows`] keeps
    /// a height for it.
    pub over: fn(&State, usize, usize) -> El,
    /// What hunk `h`'s lines are washed with, when it is not theirs to say.
    pub wash: fn(&State, usize, usize) -> Option<Color>,
    /// The pictures of the screen the cards are on.
    pub shelf: Shelf,
}

/// Which hunk each row of a file's card falls in, and how tall what stands
/// over each hunk is. A zero is a hunk with nothing over it.
#[derive(Clone)]
pub struct Rows {
    starts: Rc<[usize]>,
    over: Rc<[f32]>,
    total: usize,
}

impl Rows {
    pub fn of(file: &diff::File, over: Rc<[f32]>) -> Rows {
        Rows::new(file.hunks.iter().map(|h| h.len()), over)
    }

    fn new(lens: impl Iterator<Item = usize>, over: Rc<[f32]>) -> Rows {
        let mut total = 0;
        let starts = lens
            .zip(over.iter())
            .map(|(len, &over)| {
                let start = total;
                total += len + usize::from(over > 0.0);
                start
            })
            .collect();
        Rows {
            starts,
            over,
            total,
        }
    }

    /// The hunk row `n` falls in, and its row there; `None` is what stands
    /// over it.
    fn at(&self, n: usize) -> (usize, Option<usize>) {
        let h = self.starts.partition_point(|&start| start <= n) - 1;
        let head = usize::from(self.over[h] > 0.0);
        (h, (n - self.starts[h]).checked_sub(head))
    }
}

/// The bands of a file: one over each hunk, or none where the file is one
/// hunk and there is nothing to say about where it is.
pub fn bands(file: &diff::File) -> Rc<[f32]> {
    let one = file.hunks.len() == 1 && !file.hunks[0].named && file.hunks[0].at_the_top();
    let over = if one { 0.0 } else { t::BAND_H };
    file.hunks.iter().map(|_| over).collect()
}

/// How tall the rows of a file are, at the layout it has.
pub fn height(file: &diff::File, over: &[f32]) -> f32 {
    let hunks: f32 = file.hunks.iter().map(|h| h.height()).sum();
    hunks + over.iter().sum::<f32>() + t::CARD_PB
}

/// The picture of a file that is shown for its text: all there is of one
/// with no text, or a drawing somebody asked to see drawn.
pub fn pictured<'a>(shelf: &media::Media, file: &diff::File, of: Option<&'a Of>) -> Option<&'a Of> {
    of.filter(|of| file.hunks.is_empty() || shelf.rendered(of))
}

/// The rows of file `i`.
pub fn rows(s: &State, i: usize, file: &diff::File, over: Rc<[f32]>, cards: Cards) -> El {
    let rows = Rows::of(file, over);
    let total = rows.total;
    let body = col().w_full().pb(t::CARD_PB);
    if total <= diff::VIRTUAL_ABOVE {
        return body.children((0..total).map(|n| diff_row(s, file, i, &rows, cards, n)));
    }
    let laid = file.hunks.iter().map(|h| h.version()).max().unwrap_or(0);
    let rendered = file.hunks.first().is_some_and(|h| h.rendering);
    let version = laid << 1 | u64::from(rendered);
    let heights = rows.clone();
    body.child(diff::windowed(
        format!("{}-rows-{i}-{}", cards.key, file.path),
        total,
        version,
        |n, emit| diff::numbered("diff-row-", n, emit),
        move |s: &State, n| {
            let file = (cards.get)(s, i)?;
            let (h, row) = heights.at(n);
            match row {
                Some(row) => file.hunks.get(h)?.row_height(row),
                None => heights.over.get(h).copied(),
            }
        },
        move |s: &State, n| match (cards.get)(s, i) {
            Some(file) => diff_row(s, file, i, &rows, cards, n),
            None => el(),
        },
    ))
}

fn diff_row(s: &State, file: &diff::File, i: usize, rows: &Rows, cards: Cards, n: usize) -> El {
    let (h, row) = rows.at(n);
    match row {
        Some(row) if file.hunks.get(h).is_some_and(|hunk| row < hunk.len()) => {
            let theme = &s.host.theme;
            let line = diff::line(&file.row(h, row, theme), theme, [false; 2]);
            match (cards.wash)(s, i, h) {
                Some(wash) => line.fill(wash),
                None => line,
            }
        }
        Some(_) => el(),
        None => (cards.over)(s, i, h),
    }
}

/// How much of a file was added, removed and moved. Never shrinks: the path
/// beside it is what gives.
pub fn stats(adds: usize, dels: usize, moved: usize) -> El {
    let mut stats = row().shrink_by(0.0).gap(4.0);
    if adds > 0 {
        stats = stats.child(ui::words(format!("+{adds}"), t::caption(), t::good()));
    }
    if dels > 0 {
        stats = stats.child(ui::words(format!("−{dels}"), t::caption(), t::bad()));
    }
    if moved > 0 {
        stats = stats.child(ui::words(
            format!("{moved} moved"),
            t::caption(),
            t::muted(),
        ));
    }
    stats
}

/// The switch of a file that can be seen as more than its text: a Markdown
/// file between how it reads and how it is written, a drawing between what
/// it draws and what it says.
pub fn document(
    s: &State,
    i: usize,
    file: &diff::File,
    of: Option<&Of>,
    cards: Cards,
) -> Option<El> {
    let key = format!("{}-document-{i}", cards.key);
    if let Some(of) = of.filter(|_| !file.hunks.is_empty() && media::drawable(&file.path)) {
        return Some(media::switch(s, cards.shelf, &key, of));
    }
    file.markdown().then(|| {
        ui::document_switch(
            &s.pills,
            &key,
            file.hunks.first().is_some_and(|h| h.rendering),
            true,
            move |s, on| {
                if let Some(file) = (cards.get_mut)(s, i) {
                    file.render(on);
                }
            },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_files_rows_run_through_what_stands_over_its_hunks() {
        let at = |lens: &[usize], over: &[f32]| -> Vec<_> {
            let rows = Rows::new(lens.iter().copied(), over.into());
            (0..rows.total).map(|n| rows.at(n)).collect()
        };
        assert_eq!(
            at(&[2, 1], &[0.0, 28.0]),
            [(0, Some(0)), (0, Some(1)), (1, None), (1, Some(0))]
        );
        // A hunk with no lines of its own still stands under its band.
        assert_eq!(
            at(&[0, 2], &[28.0, 28.0]),
            [(0, None), (1, None), (1, Some(0)), (1, Some(1))]
        );
    }
}
