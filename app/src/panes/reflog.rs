//! Where HEAD has been, newest first — shared by every client.
//!
//! One row per reflog entry: the commit HEAD pointed at, the selector that
//! addresses the entry back to git (`HEAD@{3}`), and the message naming what
//! moved it. The selector is git's own addressing and the only thing a
//! recovery verb aims at; the message is the human account of *what kind* of
//! move each row was — a commit, a checkout, a reset.
//!
//! The row's identity across a refresh is the commit *and* the message
//! together: selectors renumber (`HEAD@{1}` becomes `HEAD@{2}`) every time
//! anything moves HEAD, so a refresh anchors the cursor on what the entry
//! *was* rather than where it sat. An armed recovery dies on every refresh
//! for the same reason every other arm does — a yes addressed to a
//! renumbered row is the accident the double press exists to prevent — and
//! the arm itself is keyed on the selector *and* the commit, so a row that
//! slid under the cursor cannot spend it.
//!
//! Selection is the cursor and deliberately nothing else: recovery acts on
//! one entry at a time, so a drag moves the cursor or the scrollbar but
//! never builds a range.

use crate::panes::list::{Item, List};
use gitten_core::refs::ReflogEntry;
use std::borrow::Cow;

/// One flat row of the pane: one reflog entry, flattened once per refresh
/// and never per frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The commit HEAD pointed at, abbreviated as git abbreviates it.
    pub commit: String,
    /// The address of this entry, e.g. `HEAD@{3}` — what recovery aims at.
    pub selector: String,
    /// What moved HEAD — `commit: …`, `checkout: …`, `rebase …`.
    pub message: String,
}

/// The reflog list model.
pub type Reflog = List<Row, (String, String)>;

impl Item<(String, String)> for Row {
    type Key = (String, String);

    fn key(&self) -> Option<(String, String)> {
        Some((self.commit.clone(), self.message.clone()))
    }

    fn has_key(&self, key: &(String, String)) -> bool {
        self.commit == key.0 && self.message == key.1
    }

    fn search_text(&self) -> Cow<'_, str> {
        Cow::Owned(format!(
            "{}  {}  {}",
            self.selector, self.commit, self.message
        ))
    }

    fn arm_target(&self, _standing: Option<&(String, String)>) -> Option<(String, String)> {
        Some((self.selector.clone(), self.commit.clone()))
    }
}

impl List<Row, (String, String)> {
    /// A successfully read list. An empty vector is one too — an unborn
    /// branch has no entries, which is a state, not a failure.
    pub fn new(entries: Vec<ReflogEntry>) -> Self {
        Self::from_rows(flatten(entries))
    }

    /// Swaps in a refreshed list, keeping the keyboard on its entry by
    /// commit and message — selectors renumber, so the cursor follows what
    /// the entry *was*. An armed recovery dies here first.
    pub fn replace(&mut self, entries: Vec<ReflogEntry>) {
        self.replace_rows(flatten(entries));
    }

    /// The entry the keyboard is on, whole — selector, commit and message,
    /// the three things recovery needs. `None` on an empty list — and on
    /// an unavailable one, which exposes no row to act on at all.
    pub fn current(&self) -> Option<ReflogEntry> {
        self.current_row().map(|r| ReflogEntry {
            commit: r.commit.clone(),
            selector: r.selector.clone(),
            message: r.message.clone(),
            time: None,
        })
    }

    /// Arms — or confirms — a recovery of the entry under the keyboard.
    /// Both halves must match the standing arm: the selector that was
    /// asked over *and* the commit it named, so a row that slid under the
    /// cursor between the presses cannot spend it. First call stores and
    /// returns false; second call on the same pair clears and returns
    /// true. A refresh disarms unconditionally.
    pub fn confirm_or_arm_recover(&mut self, selector: &str, commit: &str) -> bool {
        self.confirm_or_arm((selector.to_string(), commit.to_string()))
    }

    /// Arms — or confirms — recovery of the selected entry named by
    /// `selector`, the getter the client action trait asks for. A selector
    /// that no longer names the selected row answers false rather than
    /// arming a stale target.
    pub fn confirm_or_arm_reflog(&mut self, selector: &str) -> bool {
        match self.current() {
            Some(entry) if entry.selector == selector => {
                self.confirm_or_arm_recover(&entry.selector, &entry.commit)
            }
            _ => false,
        }
    }
}

fn flatten(entries: Vec<ReflogEntry>) -> Vec<Row> {
    entries
        .into_iter()
        .map(
            |ReflogEntry {
                 commit,
                 selector,
                 message,
                 ..
             }| Row {
                commit,
                selector,
                message,
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(commit: &str, selector: &str, message: &str) -> ReflogEntry {
        ReflogEntry {
            commit: commit.into(),
            selector: selector.into(),
            message: message.into(),
            time: None,
        }
    }

    #[test]
    fn loads_raw_rows_and_reads_the_selected_target() {
        let mut v = Reflog::new(vec![
            entry("bbb222", "HEAD@{0}", "commit: third"),
            entry(
                "aaa111",
                "HEAD@{1}",
                "checkout: moving from main to feature",
            ),
        ]);
        v.set_height(6);
        assert_eq!(
            v.row_at(0),
            Some(&Row {
                commit: "bbb222".into(),
                selector: "HEAD@{0}".into(),
                message: "commit: third".into(),
            })
        );
        assert_eq!(
            v.current().as_ref().map(|e| e.selector.clone()),
            Some("HEAD@{0}".to_string())
        );
        v.down();
        assert_eq!(
            v.current().as_ref().map(|e| e.commit.clone()),
            Some("aaa111".to_string())
        );

        let empty = Reflog::new(Vec::new());
        assert!(empty.is_empty());
        assert_eq!(empty.current(), None);
        let failed = Reflog::unavailable();
        assert!(!failed.available());
        assert_eq!(failed.current(), None);
    }

    #[test]
    fn refresh_anchors_by_commit_and_message_and_the_arm_needs_both() {
        let mut v = Reflog::new(vec![
            entry("bbb222", "HEAD@{0}", "commit: third"),
            entry("aaa111", "HEAD@{1}", "commit: second"),
        ]);
        v.set_height(6);
        v.view.go_to(1);
        assert_eq!(
            v.current().as_ref().map(|e| e.commit.clone()),
            Some("aaa111".to_string())
        );

        // A new move renumbers every selector; the keyboard follows what
        // the entry was, not where it sat.
        v.replace(vec![
            entry("ccc333", "HEAD@{0}", "commit: fourth"),
            entry("bbb222", "HEAD@{1}", "commit: third"),
            entry("aaa111", "HEAD@{2}", "commit: second"),
        ]);
        assert_eq!(
            v.current().as_ref().map(|e| e.selector.clone()),
            Some("HEAD@{2}".to_string())
        );

        // The arm needs both halves: the selector alone is not enough once
        // rows slide.
        assert!(!v.confirm_or_arm_recover("HEAD@{2}", "aaa111"));
        assert!(v.confirm_or_arm_recover("HEAD@{2}", "aaa111"));
        assert_eq!(v.armed(), None);
        // A pair that matches nothing standing re-arms and asks again —
        // it can never spend: only the exact standing pair confirms.
        assert!(!v.confirm_or_arm_recover("HEAD@{2}", "bbb222"));
        assert_eq!(
            v.armed(),
            Some(("HEAD@{2}".to_string(), "bbb222".to_string())),
            "a moved row re-arms, never spends"
        );
        assert!(v.confirm_or_arm_recover("HEAD@{2}", "bbb222"));
        v.replace(vec![entry("aaa111", "HEAD@{0}", "commit: second")]);
        assert_eq!(v.armed(), None, "a refresh disarms");
        v.confirm_or_arm_recover("HEAD@{0}", "aaa111");
        v.down();
        assert_eq!(v.armed(), None, "a keyboard move disarms");
    }

    #[test]
    fn the_action_getter_arms_only_the_selected_selector() {
        let mut v = Reflog::new(vec![
            entry("bbb222", "HEAD@{0}", "commit: third"),
            entry("aaa111", "HEAD@{1}", "commit: second"),
        ]);
        assert!(!v.confirm_or_arm_reflog("HEAD@{0}"));
        assert_eq!(
            v.armed(),
            Some(("HEAD@{0}".to_string(), "bbb222".to_string()))
        );
        assert!(v.confirm_or_arm_reflog("HEAD@{0}"));
        assert_eq!(v.armed(), None);
        assert!(!v.confirm_or_arm_reflog("HEAD@{9}"));
        assert_eq!(v.armed(), None, "a stale selector never arms");
    }

    #[test]
    fn filtering_matches_selector_commit_and_message_and_clearing_restores() {
        let mut v = Reflog::new(vec![
            entry("bbb222", "HEAD@{0}", "commit: third"),
            entry(
                "aaa111",
                "HEAD@{1}",
                "checkout: moving from main to feature",
            ),
        ]);
        v.set_height(6);
        v.apply_query("feature");
        assert_eq!(v.visible_len(), 1);
        assert_eq!(v.filter_note(), Some("1/2".to_string()));
        assert_eq!(
            v.current().as_ref().map(|e| e.selector.clone()),
            Some("HEAD@{1}".to_string())
        );
        v.apply_query("bbb222");
        assert_eq!(
            v.current().as_ref().map(|e| e.selector.clone()),
            Some("HEAD@{0}".to_string())
        );
        v.clear_search();
        assert_eq!(v.query(), None);
        assert_eq!(v.visible_len(), 2);
        assert_eq!(
            v.current().as_ref().map(|e| e.selector.clone()),
            Some("HEAD@{0}".to_string()),
            "clearing leaves the keyboard on the same entry"
        );
    }
}
