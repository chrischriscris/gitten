//! One module per screen of the design. Each answers two questions for the
//! shell: what its strip carries (`None` for a screen with no strip), and
//! its body. A screen draws from `State` and the shared models only; what it
//! needs to compute that a second client would also need belongs in
//! `gitten-app` or `gitten-core`, not here.

use rune::{El, Tx};

use crate::state::{Screen, State};

pub mod changes;
pub mod history;
pub mod map;
pub mod operations;
pub mod preview;
pub mod review;
pub mod settings;

/// Every frame, each screen folds in its own background answers. True when
/// one of them changed what it shows.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if s.project.is_none() {
        return settings::poll(s);
    }
    let a = history::poll(s);
    let b = review::poll(s, tx);
    let c = map::poll(s, tx);
    let d = operations::poll(s);
    let e = preview::poll(s);
    let f = settings::poll(s);
    let g = changes::poll(s);
    let h = changes::switch::tick(s, tx);
    a || b || c || d || e || f || g || h
}

pub fn strip(s: &State) -> Option<El> {
    match s.screen {
        Screen::Changes => Some(changes::strip(s)),
        Screen::Review => Some(review::strip(s)),
        Screen::History => Some(history::strip(s)),
        Screen::Map => None,
        Screen::Operations => None,
        Screen::Settings | Screen::Repositories => None,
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
    }
}
