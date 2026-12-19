//! The stash stack, as a flat list — shared by every client.
//!
//! One row per entry: the stack position verbs address it with, the
//! `stash@{n}` spelling of that position, what the entry says about itself,
//! and the commit it hangs on. The commit is the row's identity across a
//! refresh: a drop or a pop renumbers every entry above it, so an index
//! cannot anchor the cursor, while the commit under an entry does not
//! change. An armed drop dies on every refresh for the same reason — a yes
//! addressed to yesterday's numbering is the accident the double press
//! exists to prevent — and the arm itself holds the whole [`StashId`], commit
//! included, so a row that slid under the keyboard cannot spend it.
//!
//! Selection is the cursor and deliberately nothing else: the verbs act on
//! one stash at a time, so a drag may move the cursor or the scrollbar but
//! never builds a range.

use crate::panes::list::{Item, List};
use gitten_core::list;
use gitten_core::refs::{Stash, StashId};
use std::borrow::Cow;

/// Spells the address the way git does, once, at flatten.
pub fn title(index: usize) -> String {
    format!("stash@{{{index}}}")
}

/// One flat row of the pane: one entry of the stack, flattened once per
/// refresh and never per frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The position on the stack — the `n` of `stash@{n}`, and how every
    /// verb addresses this entry back to git.
    pub index: usize,
    /// The commit the stash hangs on, kept as this row's identity across a
    /// refresh: indices renumber under a drop, the commits do not.
    pub commit: String,
    /// `stash@{n}`, spelled once at flatten.
    pub title: String,
    /// What the entry says about itself.
    pub message: String,
}

/// The stash list model.
pub type Stashes = List<Row, StashId>;

impl Item<StashId> for Row {
    type Key = String;

    fn key(&self) -> Option<String> {
        Some(self.commit.clone())
    }

    fn has_key(&self, key: &String) -> bool {
        &self.commit == key
    }

    fn search_text(&self) -> Cow<'_, str> {
        // The union of what both clients searched before the share: the
        // terminal always matched the address beside the message, the
        // window matched the message alone.
        Cow::Owned(format!("{} {}", self.title, self.message))
    }

    fn arm_target(&self, _standing: Option<&StashId>) -> Option<StashId> {
        Some(StashId {
            index: self.index,
            commit: self.commit.clone(),
        })
    }
}

impl List<Row, StashId> {
    /// A successfully read stack. An empty vector is one too — nothing
    /// parked is a state, not a failure.
    pub fn new(stashes: Vec<Stash>) -> Self {
        Self::from_rows(flatten(stashes))
    }

    /// Swaps in a refreshed stack, keeping the keyboard on its entry by
    /// commit. An index cannot anchor — dropping any entry renumbers every
    /// later one — but the commit under an entry is stable. A refresh is
    /// also the repository saying things moved: an armed drop dies here.
    pub fn replace(&mut self, stashes: Vec<Stash>) {
        self.replace_rows(flatten(stashes));
    }

    /// The entry the keyboard is on, as both its identities: the commit that
    /// survives a drop, and the place on the stack it was at — what every
    /// verb on this pane is aimed with, and what a preview is anchored by.
    /// See [`StashId`] for why both travel. `None` on an empty stack — and
    /// on an unavailable one, which exposes no row to act on at all.
    pub fn current(&self) -> Option<StashId> {
        self.current_row().map(|r| StashId {
            index: r.index,
            commit: r.commit.clone(),
        })
    }

    /// What a stash entry says about itself, by its commit — the display
    /// half of a preview's label, addressed by the identity that does not
    /// renumber.
    pub fn message_of(&self, commit: &str) -> Option<&str> {
        self.rows()
            .iter()
            .find(|row| row.commit == commit)
            .map(|row| row.message.as_str())
    }

    /// Arms — or confirms — a drop of this exact entry. First call on a
    /// target stores it and returns false: ask, don't act. Second call on
    /// the same target clears the arm and returns true: act. Anything else
    /// re-arms onto the new target and returns false again. A refresh
    /// disarms unconditionally as well — belt and braces on the one
    /// question that destroys work.
    pub fn confirm_or_arm_drop(&mut self, id: &StashId) -> bool {
        self.confirm_or_arm(id.clone())
    }

    /// What `copy.selection` copies here: the row the keyboard is on, as git
    /// would spell it — the address, then the message. Empty on an empty or
    /// unavailable stack.
    pub fn cursor_text(&self) -> String {
        match self.current_row() {
            Some(row) => format!("{} {}", row.title, row.message),
            None => String::new(),
        }
    }

    /// What an armed drop asks, once, in the notice band. The address is the
    /// honest name here: dropping `stash@{0}` means *the top*, whatever it
    /// says about itself.
    pub fn drop_question(shown: &str) -> String {
        list::question(&format!("drop {shown}"))
    }
}

fn flatten(stashes: Vec<Stash>) -> Vec<Row> {
    stashes
        .into_iter()
        .map(|s| Row {
            index: s.index,
            commit: s.commit,
            title: title(s.index),
            message: s.message,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stash(index: usize, commit: &str, message: &str) -> Stash {
        Stash {
            index,
            commit: commit.into(),
            message: message.into(),
        }
    }

    fn sample() -> Vec<Stash> {
        vec![
            stash(0, "c0ffee0", "On main: hand written"),
            stash(1, "c0ffee1", "WIP on main: abc1234 seed"),
        ]
    }

    fn id(index: usize, commit: &str) -> StashId {
        StashId {
            index,
            commit: commit.into(),
        }
    }

    #[test]
    fn rows_are_the_addresses_git_counts_newest_first() {
        let v = Stashes::new(sample());
        assert_eq!(
            v.rows()
                .iter()
                .map(|r| format!("{} {}", r.title, r.message))
                .collect::<Vec<_>>(),
            vec![
                "stash@{0} On main: hand written",
                "stash@{1} WIP on main: abc1234 seed",
            ],
            "the read's order is the stack's order"
        );
        assert_eq!(title(0), "stash@{0}");
        assert_eq!(title(12), "stash@{12}");
        assert_eq!(
            Stashes::drop_question("stash@{0}"),
            "drop stash@{0}? press again to confirm"
        );
    }

    #[test]
    fn loads_rows_and_reads_the_selected_identity() {
        let mut v = Stashes::new(sample());
        v.set_height(6);
        assert_eq!(v.current(), Some(id(0, "c0ffee0")));
        assert_eq!(v.message_of("c0ffee1"), Some("WIP on main: abc1234 seed"));
        assert_eq!(v.message_of("missing"), None);
        assert_eq!(v.cursor_text(), "stash@{0} On main: hand written");
        v.down();
        assert_eq!(v.current(), Some(id(1, "c0ffee1")));
        assert_eq!(v.cursor_text(), "stash@{1} WIP on main: abc1234 seed");

        let empty = Stashes::new(Vec::new());
        assert!(empty.is_empty());
        assert_eq!(empty.current(), None);
        assert_eq!(empty.cursor_text(), "");
        let failed = Stashes::unavailable();
        assert!(!failed.available());
        assert_eq!(failed.current(), None);
        assert_eq!(failed.cursor_text(), "");
    }

    #[test]
    fn refresh_anchors_by_commit_not_number_and_the_arm_dies_with_it() {
        let mut v = Stashes::new(sample());
        v.set_height(4);
        v.view.go_to(1);
        assert_eq!(v.current(), Some(id(1, "c0ffee1")));

        // The top entry leaves: the former stash@{1} is stash@{0} now, and
        // the keyboard follows the entry it was on, not the slot.
        v.replace(vec![stash(0, "c0ffee1", "WIP on main: abc1234 seed")]);
        assert_eq!(v.view.cursor(), 0, "the same commit, at its new row");
        assert_eq!(v.current(), Some(id(0, "c0ffee1")));
        assert_eq!(v.row_at(0).map(|r| r.title.as_str()), Some("stash@{0}"));

        // The selected commit itself is gone: clamp onto what survives.
        v.replace(vec![stash(0, "c0ffee0", "On main: hand written")]);
        assert_eq!(v.view.cursor(), 0);
        assert_eq!(v.current(), Some(id(0, "c0ffee0")));

        // Emptied wholesale: cursor and viewport both at the top.
        v.replace(Vec::new());
        assert!(v.is_empty());
        assert_eq!((v.view.cursor(), v.view.top()), (0, 0));
        assert_eq!(v.current(), None);

        // Back again from the top.
        v.replace(sample());
        assert_eq!(v.view.cursor(), 0);
    }

    #[test]
    fn a_drop_arm_needs_both_identities_and_dies_on_attention_or_refresh() {
        let mut v = Stashes::new(sample());
        v.set_height(1);

        assert!(
            !v.confirm_or_arm_drop(&id(0, "c0ffee0")),
            "first press asks"
        );
        assert_eq!(v.armed(), Some(id(0, "c0ffee0")));
        assert!(
            v.confirm_or_arm_drop(&id(0, "c0ffee0")),
            "second press spends"
        );
        assert_eq!(v.armed(), None, "no latched yes");

        // A different row moves the question rather than confirming it.
        assert!(!v.confirm_or_arm_drop(&id(1, "c0ffee1")));
        assert_eq!(v.armed(), Some(id(1, "c0ffee1")));
        assert!(!v.confirm_or_arm_drop(&id(0, "c0ffee0")));

        // The same number under a different commit is a different entry.
        let inherited = id(0, "somebody-elses");
        assert!(
            !v.confirm_or_arm_drop(&inherited),
            "a stale yes was not spent on the entry that inherited the number"
        );
        assert_eq!(v.armed(), Some(inherited));

        // A keyboard move, a moving wheel and a mouse row change disarm.
        v.confirm_or_arm_drop(&id(0, "c0ffee0"));
        v.down();
        assert_eq!(v.armed(), None, "a keyboard move disarms");
        v.to_top();
        v.confirm_or_arm_drop(&id(0, "c0ffee0"));
        v.scroll_y(1);
        assert_eq!(v.armed(), None, "a moving scroll disarms");
        v.set_height(2);
        v.confirm_or_arm_drop(&id(0, "c0ffee0"));
        v.press(1);
        assert_eq!(v.armed(), None, "a mouse row change disarms");
        // A click on the armed row itself is neither an answer nor a re-ask.
        v.confirm_or_arm_drop(&id(0, "c0ffee0"));
        v.press(0);
        assert_eq!(v.armed(), Some(id(0, "c0ffee0")));
        // A refresh unconditionally disarms.
        v.replace(sample());
        assert_eq!(v.armed(), None, "a refresh disarms");
    }

    #[test]
    fn filtering_matches_the_address_or_the_message_and_keeps_the_cursor() {
        let mut v = Stashes::new(sample());
        v.set_height(4);
        let anchored = v.current().expect("a row under the keyboard");
        assert_eq!(anchored, id(0, "c0ffee0"));

        // Folded, trimmed, and matching either half of the row's text.
        v.apply_query("  hand  ");
        assert_eq!(v.visible_len(), 1);
        assert_eq!(v.filter_note(), Some("1/2".to_string()));
        assert_eq!(v.query(), Some("hand"));
        assert_eq!(v.current(), Some(id(0, "c0ffee0")));

        v.apply_query("stash@{1}");
        assert_eq!(v.visible_len(), 1);
        assert_eq!(v.current(), Some(id(1, "c0ffee1")));

        // A changed filter disarms the drop.
        assert!(!v.confirm_or_arm_drop(&id(0, "c0ffee0")));
        v.apply_query("nothing matches this");
        assert_eq!(v.visible_len(), 0);
        assert_eq!(v.filter_note(), Some("0/2".to_string()));
        assert!(v.current().is_none());
        assert_eq!(v.armed(), None, "a changed query disarmed");

        // Clearing restores the list under the same entry.
        v.clear_search();
        assert_eq!(v.query(), None);
        assert_eq!(v.visible_len(), 2);
        assert_eq!(v.current(), Some(anchored));
        assert_eq!(v.filter_note(), None);
    }
}
