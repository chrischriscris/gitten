//! The line being read stays where it is when the diffs change shape: one
//! column to two, or another wrap.

use std::ops::Range;

use rune::Tx;

use crate::diff;
use crate::state::{Screen, State};

/// One card of a page, and where its lines stand.
pub struct Stand {
    /// Its place on the page.
    pub at: usize,
    pub key: String,
    /// Its top, from the first card's.
    pub top: f32,
    /// Each hunk's lines, from the end of the card's head. `NAN` is a line
    /// that has no place yet.
    lines: Vec<Vec<f32>>,
}

impl Stand {
    /// The card with `hunks` of `painted` in it, each with `over` above it.
    pub fn new(
        (at, key, top): (usize, String, f32),
        painted: &diff::File,
        hunks: Range<usize>,
        over: impl Fn(usize) -> f32,
    ) -> Stand {
        let mut y = 0.0;
        let lines = hunks
            .map(|h| {
                y += over(h);
                let lines = painted.hunks[h].places(y);
                y += painted.hunks[h].height();
                lines
            })
            .collect();
        Stand {
            at,
            key,
            top,
            lines,
        }
    }

    /// The first line at `y` or under it, as its hunk and its place there.
    fn line_at(&self, y: f32) -> Option<(usize, usize)> {
        self.lines.iter().enumerate().find_map(|(h, lines)| {
            let l = lines.iter().position(|&line| line >= y - 0.5)?;
            Some((h, l))
        })
    }
}

/// A page of cards as it stands.
pub struct Stands {
    pub cards: Vec<Stand>,
    pub scroll: f32,
    /// What stands over the first card, so how far below none it scrolls.
    pub pad: f32,
    pub view: f32,
    /// How tall all of it is.
    pub end: f32,
}

fn stands(s: &State, of: Option<Range<usize>>) -> Option<Stands> {
    match s.screen {
        Screen::Changes => s.changes.page.stands(&s.host, of),
        Screen::Review => s.review.stands(&s.host, of),
        Screen::History => s.history.stands(),
        _ => None,
    }
}

/// Makes `change` to how the diffs are laid out, around the first line under
/// the head stuck to the top of the page.
pub fn hold(s: &mut State, tx: &mut Tx, change: impl FnOnce(&mut State)) {
    let before = stands(s, None);
    change(s);
    let Some(before) = before else { return };
    let line = |card: &Stand| card.line_at((before.scroll - card.top).max(0.0));
    let Some((was, (h, l))) = (before.cards.iter()).find_map(|card| Some((card, line(card)?)))
    else {
        return;
    };
    let Some(after) = stands(s, Some(was.at..was.at + 1)) else {
        return;
    };
    let Some(is) = after.cards.first() else {
        return;
    };
    let slid = was.lines[h][l] - is.lines[h][l];
    if slid.is_nan() {
        return;
    }
    let furthest = (after.end - after.view).max(-after.pad);
    let scroll = (is.top - (was.top - before.scroll + slid)).clamp(-after.pad, furthest);
    tx.settle();
    tx.scroll_key_to(is.key.clone(), is.top - scroll);
}
