//! The line being read stays where it is when the diffs change shape: one
//! column to two, or another wrap.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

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
    /// How much of the page's top is covered when its own head sticks there,
    /// besides that head.
    pub under: f32,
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
            under: 0.0,
            lines,
        }
    }

    /// For a card whose head sticks under another.
    pub fn under(self, under: f32) -> Stand {
        Stand { under, ..self }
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

/// Keeps the head of `card` where it is when the card folds or opens with that
/// head stuck `at` below the top of `page`: what is under it closes up, and the
/// reader is not left somewhere further down. `scroll` is the page's note of how far
/// it is scrolled, which picks the cards to lay out.
pub fn hold_head(tx: &mut Tx, page: &str, card: String, at: f32, scroll: fn(&State) -> &Cell<f32>) {
    let top = Rc::new(Cell::new(None));
    let page_top = top.clone();
    tx.read_presented(page, move |_: &mut State, drawn, _| {
        page_top.set(drawn.map(|([_, y, ..], _)| y));
    });
    tx.read_presented(card.clone(), move |s: &mut State, drawn, tx| {
        let (Some(page), Some(([_, y, ..], _))) = (top.get(), drawn) else {
            return;
        };
        let past = page + at - y;
        if past > 0.5 {
            let scroll = scroll(s);
            scroll.set(scroll.get() - past);
            tx.scroll_key_to(card, at);
        }
    });
}

/// Makes `change` to how the diffs are laid out, around the first line under
/// the head stuck to the top of the page.
pub fn hold(s: &mut State, tx: &mut Tx, change: impl FnOnce(&mut State)) {
    let before = stands(s, None);
    change(s);
    let Some(before) = before else { return };
    let line = |card: &Stand| card.line_at((before.scroll + card.under - card.top).max(0.0));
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
