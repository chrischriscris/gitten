//! The operations screen. Not built yet: see desktop/README.md for its task.

use rune::{El, el};

use crate::state::State;
use crate::tokens as t;
use crate::ui;

/// What this screen keeps between frames. Its loads and selection live
/// here, not in `State`.
#[derive(Default)]
pub struct Model {}

/// Folds in this screen's background answers; true while one is pending.
pub fn poll(_s: &mut State) -> bool {
    false
}

pub fn body(_s: &State) -> El {
    el().w_full()
        .h_full()
        .items_center()
        .justify_center()
        .child(ui::words("operations", t::body(), t::muted()))
}
