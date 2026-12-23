//! A branch switch on the files card: the old list's rows that the new
//! branch lacks slide out to the left, then the list swaps, the rows both
//! share glide to their new places and the new branch's own rows slide in
//! from the right. Timings are `t::motion::SWITCH_*`.
//!
//! The old list has to stay drawn until the new one lands, which the shared
//! model can't do for us: a desk switch makes `State.files` unavailable at
//! once so no verb acts on the old desk's paths in the new repository. So
//! the card draws a copy of the rows it was showing ([`Ghost`]s), inert,
//! until the new list is in and the leaving rows are gone.
//!
//! Rows are matched by element key, so a row "stays" when both lists draw
//! the same key, and Rune carries it to its new place.

use std::collections::HashSet;

use gitten_app::panes::files::{Entry, Files};
use rune::{Anim, AnimExt, El, Transition, Tx};

use super::page::Page;
use crate::state::State;
use crate::tokens as t;

/// One row the rail was drawing when the switch began, kept to draw again.
pub(crate) struct Ghost {
    pub key: String,
    /// `None` is the "clean" line of an empty tree.
    pub row: Option<Entry>,
    pub current: bool,
    pub counts: Option<(u32, u32)>,
    pub stat: Option<(usize, usize)>,
}

#[derive(Default)]
pub(crate) enum Switch {
    #[default]
    Off,
    /// The new list is on its way; the old one stays drawn, inert.
    Waiting(Vec<Ghost>),
    /// The new list landed. The old one is still drawn, and the rows the
    /// new one lacks are sliding out.
    Leaving {
        ghosts: Vec<Ghost>,
        removed: HashSet<String>,
        swap_at: f64,
    },
    /// The new list is drawn. Keys in `from` were in the old one and
    /// glide; the rest slide in.
    Arriving { from: HashSet<String>, until: f64 },
}

pub(crate) fn file_key(slug: &str, path_text: &str) -> String {
    format!("file-{slug}-{path_text}")
}

pub(crate) fn heading_key(slug: &str) -> String {
    format!("files-heading-{slug}")
}

pub(crate) const CLEAN_KEY: &str = "files-clean";

pub(crate) fn entry_key(entry: &Entry) -> String {
    match entry {
        Entry::Heading { section, .. } => heading_key(section.slug()),
        Entry::File(f) => file_key(f.section.slug(), &f.path_text),
    }
}

/// The rows `files` draws right now, in order.
fn ghosts_of(files: &Files, page: &Page) -> Vec<Ghost> {
    let mut ghosts: Vec<Ghost> = super::panel::order(files)
        .into_iter()
        .filter_map(|shown| {
            let entry = files.row_at(shown)?;
            Some(Ghost {
                key: entry_key(entry),
                current: shown == files.cursor(),
                stat: page.stat(&entry_key(entry)),
                counts: match entry {
                    Entry::File(f) => files.counts().get(f.path.as_bytes()).copied(),
                    Entry::Heading { .. } => None,
                },
                row: Some(entry.clone()),
            })
        })
        .collect();
    if files.available() && ghosts.is_empty() {
        ghosts.push(Ghost {
            key: CLEAN_KEY.into(),
            row: None,
            current: false,
            counts: None,
            stat: None,
        });
    }
    ghosts
}

fn keys_of(files: &Files) -> HashSet<String> {
    let mut keys: HashSet<String> = (0..files.visible_len())
        .filter_map(|shown| files.row_at(shown).map(entry_key))
        .collect();
    if files.available() && keys.is_empty() {
        keys.insert(CLEAN_KEY.into());
    }
    keys
}

impl Switch {
    /// What the rail has on screen, to keep drawing through a switch. A
    /// switch begun mid-switch keeps the rows still showing and drops the
    /// ones already gone.
    pub(crate) fn take_shown(&mut self, files: &Files, page: &Page) -> Vec<Ghost> {
        match std::mem::take(self) {
            Switch::Waiting(ghosts) => ghosts,
            Switch::Leaving {
                ghosts, removed, ..
            } => ghosts
                .into_iter()
                .filter(|g| !removed.contains(&g.key))
                .collect(),
            Switch::Off | Switch::Arriving { .. } => ghosts_of(files, page),
        }
    }

    /// The old rows, while they are the ones drawn.
    pub(crate) fn ghosts(&self) -> Option<&[Ghost]> {
        match self {
            Switch::Waiting(ghosts) | Switch::Leaving { ghosts, .. } => Some(ghosts),
            _ => None,
        }
    }

    pub(crate) fn is_off(&self) -> bool {
        matches!(self, Switch::Off)
    }
}

/// The switch that holds the rail's rows on screen until the next files
/// read lands. Only on the Changes screen: anywhere else the rail isn't
/// drawn, and there is nothing to switch from.
pub(crate) fn hold(s: &mut State) -> Switch {
    if s.screen == crate::state::Screen::Changes {
        Switch::Waiting(s.changes.switch.take_shown(&s.files, &s.changes.page))
    } else {
        Switch::Off
    }
}

/// A files read landed in a commit that animates: if a switch is waiting
/// on it, start the switch. A long list just swaps.
pub(crate) fn landed(s: &mut State, tx: &mut Tx) {
    let Switch::Waiting(ghosts) = std::mem::take(&mut s.changes.switch) else {
        return;
    };
    if ghosts.len().max(s.files.visible_len()) > super::panel::LONG {
        return;
    }
    let now = tx.clock();
    let new = keys_of(&s.files);
    let removed: HashSet<String> = ghosts
        .iter()
        .filter(|g| !new.contains(&g.key))
        .map(|g| g.key.clone())
        .collect();
    s.changes.switch = if removed.is_empty() {
        arrive(ghosts, now, tx)
    } else {
        let swap_at = now + f64::from(t::motion::SWITCH_SWAP_S);
        tx.wake_at(swap_at);
        Switch::Leaving {
            ghosts,
            removed,
            swap_at,
        }
    };
}

fn arrive(ghosts: Vec<Ghost>, now: f64, tx: &mut Tx) -> Switch {
    let until = now + f64::from(t::motion::SWITCH_ARRIVE_S);
    tx.wake_at(until);
    Switch::Arriving {
        from: ghosts.into_iter().map(|g| g.key).collect(),
        until,
    }
}

/// Moves the switch on when its time comes. True when the rail changed.
pub(crate) fn tick(s: &mut State, tx: &mut Tx) -> bool {
    let now = tx.clock();
    match &s.changes.switch {
        Switch::Leaving { swap_at, .. } if now >= *swap_at => {
            let Switch::Leaving { ghosts, .. } = std::mem::take(&mut s.changes.switch) else {
                unreachable!()
            };
            s.changes.switch = arrive(ghosts, now, tx);
            // The swap is the switch the reader asked for; a poll's commit
            // would otherwise land it at once.
            tx.animated();
            true
        }
        Switch::Arriving { until, .. } if now >= *until => {
            s.changes.switch = Switch::Off;
            true
        }
        _ => false,
    }
}

/// Counts the leaving or arriving rows as the card draws them, for the
/// stagger.
#[derive(Default)]
pub(crate) struct Cascade(usize);

impl Cascade {
    fn next(&mut self, cap: usize) -> f32 {
        let n = self.0.min(cap);
        self.0 += 1;
        n as f32
    }
}

/// Puts row `key`'s part of the switch on it.
pub(crate) fn dress(switch: &Switch, key: &str, row: El, cascade: &mut Cascade) -> El {
    match switch {
        Switch::Leaving { removed, .. } if removed.contains(key) => {
            let delay = t::motion::SWITCH_EXIT_DELAY
                + t::motion::SWITCH_EXIT_STAGGER * cascade.next(t::motion::SWITCH_EXIT_CAP);
            row.offset(t::motion::SWITCH_EXIT_X, 0.0)
                .offset_motion(t::motion::SWITCH_EXIT.delay(delay))
                .opacity(0.0)
                .opacity_motion(t::motion::SWITCH_EXIT.delay(delay))
        }
        Switch::Arriving { from, .. } if from.contains(key) => {
            row.frame_motion(t::motion::SWITCH_MOVE)
        }
        Switch::Arriving { .. } => {
            let delay = t::motion::SWITCH_ENTER_DELAY
                + t::motion::SWITCH_ENTER_STAGGER * cascade.next(t::motion::SWITCH_ENTER_CAP);
            row.transition(
                Transition::offset(t::motion::SWITCH_ENTER_X, 0.0).combined(Transition::opacity()),
            )
            .transition_motion(t::motion::SWITCH_ENTER, Anim::INSTANT)
            .enter_delay(delay)
        }
        _ => row,
    }
}
