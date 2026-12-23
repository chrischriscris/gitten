//! One module per screen of the design. Each answers two questions for the
//! shell: what the header carries for it, and its body. A screen draws from `State` and the shared models only; what it
//! needs to compute that a second client would also need belongs in
//! `gitten-app` or `gitten-core`, not here.

use rune::{El, Tx};

use crate::state::{Screen, State};

pub mod changes;
pub mod facts;
pub mod history;
pub mod map;
pub mod operations;
pub mod preview;
pub mod review;
pub mod settings;
pub mod worktrees;

/// Every frame, each screen folds in its own background answers. True when
/// one of them changed what it shows.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if s.project.is_none() {
        return settings::poll(s);
    }
    let a = history::poll(s, tx);
    let b = review::poll(s, tx);
    let c = map::poll(s, tx);
    let d = operations::poll(s);
    let e = preview::poll(s);
    let f = settings::poll(s);
    let g = changes::poll(s, tx);
    let h = changes::switch::tick(s, tx);
    a || b || c || d || e || f || g || h
}

pub fn strip(s: &State) -> El {
    match s.screen {
        Screen::Changes => changes::strip(s),
        Screen::Review => review::strip(s),
        Screen::History => history::strip(s),
        Screen::Map
        | Screen::Operations
        | Screen::Settings
        | Screen::Repositories
        | Screen::Worktrees => crate::shell::strip(s),
    }
}

pub fn body(s: &State) -> El {
    match s.screen {
        Screen::Changes => changes::body(s),
        Screen::Review => review::body(s),
        Screen::History => history::body(s),
        Screen::Map => map::body(s),
        Screen::Operations => operations::body(s),
        Screen::Settings => settings::body(s),
        Screen::Repositories => crate::repos::body(s),
        Screen::Worktrees => worktrees::body(s),
    }
}
