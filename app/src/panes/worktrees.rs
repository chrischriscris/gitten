//! The repository's worktrees, as one flat list — shared by every client.
//!
//! One row per checkout: the path verbs address it with, what it holds,
//! and the states git would refuse to touch — locked, prunable, or the
//! checkout this client is itself standing in. A path is bytes end to end:
//! verbs aim at the row's bytes exactly as the listing spelled them, and
//! only the drawing decodes lossily.
//!
//! The row's identity across a refresh is the *path*: names are what every
//! verb aims at, so a refresh anchors the cursor by path and an armed
//! removal dies on every refresh — a yes addressed to yesterday's checkout
//! is the accident the double press exists to prevent.
//!
//! Selection is the cursor and deliberately nothing else: the verbs act on
//! one checkout at a time.

use crate::panes::list::{Item, List};
use gitten_core::worktrees::Worktree;
use std::borrow::Cow;

/// One flat row of the pane: one checkout, flattened once per refresh and
/// never per frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Where the checkout lives — the row's identity, and what every verb
    /// addresses it with.
    pub path: Vec<u8>,
    /// The commit its HEAD names, full object id.
    pub head: String,
    /// The branch it holds, without `refs/heads/` — `None` for a detached
    /// checkout and for a bare repository.
    pub branch: Option<Vec<u8>>,
    /// Whether this is the bare repository rather than a checkout.
    pub bare: bool,
    /// The lock reason, when the entry is locked.
    pub lock: Option<String>,
    /// The prune reason, when git considers the entry gone.
    pub prunable: Option<String>,
    /// Whether this is the checkout the client itself stands in — the one
    /// row a removal must never aim at, because git refuses it and the
    /// pane should say so first.
    pub here: bool,
}

/// The worktree list model.
pub type Worktrees = List<Row, (Vec<u8>, bool)>;

impl Item<(Vec<u8>, bool)> for Row {
    type Key = Vec<u8>;

    fn key(&self) -> Option<Vec<u8>> {
        Some(self.path.clone())
    }

    fn has_key(&self, key: &Vec<u8>) -> bool {
        &self.path == key
    }

    fn search_text(&self) -> Cow<'_, str> {
        let mut text = String::from_utf8_lossy(&self.path).into_owned();
        text.push_str("  ");
        match (self.bare, self.branch.as_deref()) {
            (true, _) => text.push_str("(bare)"),
            (false, Some(branch)) => text.push_str(&String::from_utf8_lossy(branch)),
            (false, None) => {
                text.push_str("(detached ");
                text.push_str(&self.head.chars().take(7).collect::<String>());
                text.push(')');
            }
        }
        if let Some(reason) = self.lock.as_deref() {
            text.push_str("  (locked");
            if !reason.is_empty() {
                text.push_str(": ");
                text.push_str(reason);
            }
            text.push(')');
        }
        if let Some(reason) = self.prunable.as_deref() {
            text.push_str("  (prunable");
            if !reason.is_empty() {
                text.push_str(": ");
                text.push_str(reason);
            }
            text.push(')');
        }
        if self.here {
            text.push_str("  (this checkout)");
        }
        Cow::Owned(text)
    }

    fn arm_target(&self, standing: Option<&(Vec<u8>, bool)>) -> Option<(Vec<u8>, bool)> {
        // The comparison keeps the standing arm's own force flag: a press
        // on the armed row answers its question as it was asked — forced
        // or not — and a different row, or attention on nothing, drops it.
        let force = standing.is_some_and(|(_, force)| *force);
        Some((self.path.clone(), force))
    }

    fn arm_survives(armed: &(Vec<u8>, bool), rows: &[Row]) -> bool {
        armed.1 && rows.iter().any(|r| r.path == armed.0)
    }
}

impl List<Row, (Vec<u8>, bool)> {
    /// A successfully read list. An empty vector is one too — but a
    /// repository always lists at least itself, so emptiness here is the
    /// shape a backend that cannot answer takes, and it draws as such.
    pub fn new(worktrees: Vec<Worktree>, here: &[u8]) -> Self {
        Self::from_rows(flatten(worktrees, here))
    }

    /// Swaps in a refreshed list, keeping the keyboard on its checkout by
    /// path. An unforced arm dies here — a refresh is the namespace saying
    /// things moved — but a force upgrade survives while its row does: the
    /// upgrade is stood by a submitted removal, and the refusal that
    /// answers it arrives on this very wave. A removal that landed drops
    /// the row, and the arm with it, so a force is never spent twice.
    pub fn replace(&mut self, worktrees: Vec<Worktree>, here: &[u8]) {
        self.replace_rows(flatten(worktrees, here));
    }

    /// The checkout the keyboard is on, as the verbs address it: the path.
    /// `None` on an empty list — and on an unavailable one, which exposes
    /// no row to act on at all.
    pub fn current(&self) -> Option<Vec<u8>> {
        self.current_row().map(|r| r.path.clone())
    }

    /// Whether the keyboard sits on the checkout this client stands in —
    /// the row a removal must refuse before git does.
    pub fn current_is_here(&self) -> bool {
        self.row_at(self.view.cursor()).is_some_and(|r| r.here)
    }

    /// Arms — or spends — a removal of this exact path. First call stores
    /// `(path, force)` and returns false: ask, don't act. A second call on
    /// the same pair clears the arm and returns true: act. A different
    /// pair re-arms — the force upgrade a dirty refusal offers arrives as
    /// a new question, never as a spent old one — and a refresh disarms
    /// unconditionally.
    pub fn confirm_or_arm_remove(&mut self, path: &[u8], force: bool) -> bool {
        self.confirm_or_arm((path.to_vec(), force))
    }

    /// Stands the force upgrade on this path after the plain removal was
    /// submitted for it: the refusal it comes back with is what the next
    /// press spends. Called only right after this path's unforced arm was
    /// spent, so it sets unconditionally — the spend cleared the arm, and
    /// a refresh or a cursor move still kills the upgrade like any arm.
    pub fn upgrade_to_force(&mut self, path: &[u8]) {
        self.arm((path.to_vec(), true));
    }
}

fn flatten(worktrees: Vec<Worktree>, here: &[u8]) -> Vec<Row> {
    // Exact bytes: the listing spells paths symlink-resolved, so the
    // caller canonicalizes its own root first. Exactness here is what
    // keeps a removal from ever aiming at the wrong checkout.
    worktrees
        .into_iter()
        .map(|w| {
            let here = w.path == here;
            Row {
                path: w.path,
                head: w.head,
                branch: w.branch,
                bare: w.bare,
                lock: w.lock,
                prunable: w.prunable,
                here,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wt(path: &str, branch: Option<&str>, lock: bool) -> Worktree {
        Worktree {
            path: path.as_bytes().to_vec(),
            head: "abcdef0123456789".into(),
            branch: branch.map(|b| b.as_bytes().to_vec()),
            bare: false,
            lock: lock.then(|| "held".into()),
            prunable: None,
        }
    }

    #[test]
    fn loads_raw_rows_and_reads_the_selected_target() {
        let mut v = Worktrees::new(
            vec![
                wt("/repo", Some("main"), false),
                wt("/repo/feature", Some("feature"), false),
                wt("/repo/held", None, true),
            ],
            b"/repo",
        );
        v.set_height(6);
        assert_eq!(v.row_at(0).map(|r| r.here), Some(true));
        assert_eq!(
            v.row_at(0).map(|r| r.branch.clone()),
            Some(Some(b"main".to_vec()))
        );
        assert_eq!(
            v.row_at(2).map(|r| r.lock.clone()),
            Some(Some("held".into()))
        );
        assert_eq!(
            v.row_at(2).map(|r| r.head.clone()),
            Some("abcdef0123456789".into())
        );
        assert!(v.current_is_here());
        v.down();
        assert!(!v.current_is_here());
        assert_eq!(v.current(), Some(b"/repo/feature".to_vec()));

        let empty = Worktrees::new(Vec::new(), b"/repo");
        assert!(empty.is_empty());
        assert_eq!(empty.current(), None);
        let failed = Worktrees::unavailable();
        assert!(!failed.available());
        assert_eq!(failed.current(), None);
    }

    #[test]
    fn the_arm_spends_upgrades_and_a_refresh_disarms() {
        let mut v = Worktrees::new(
            vec![
                wt("/repo", Some("main"), false),
                wt("/repo/feature", Some("feature"), false),
            ],
            b"/repo",
        );
        v.set_height(6);
        v.down();
        assert!(!v.confirm_or_arm_remove(b"/repo/feature", false));
        assert!(v.confirm_or_arm_remove(b"/repo/feature", false));
        assert_eq!(v.armed(), None, "spending clears");
        assert!(!v.confirm_or_arm_remove(b"/repo/feature", false));
        v.upgrade_to_force(b"/repo/feature");
        assert_eq!(
            v.armed(),
            Some((b"/repo/feature".to_vec(), true)),
            "the dirty upgrade"
        );
        assert!(v.confirm_or_arm_remove(b"/repo/feature", true));
        assert_eq!(v.armed(), None, "spending the upgrade clears");
        v.confirm_or_arm_remove(b"/repo/feature", false);
        v.replace(vec![wt("/repo", Some("main"), false)], b"/repo");
        assert_eq!(v.armed(), None, "a refresh disarms");
    }

    #[test]
    fn a_force_upgrade_survives_while_its_row_does_and_dies_when_removed() {
        let mut v = Worktrees::new(
            vec![wt("/repo", Some("main"), false), wt("/wt", None, false)],
            b"/repo",
        );
        v.upgrade_to_force(b"/wt");
        v.replace(
            vec![wt("/repo", Some("main"), false), wt("/wt", None, false)],
            b"/repo",
        );
        assert_eq!(
            v.armed(),
            Some((b"/wt".to_vec(), true)),
            "the upgrade stands on a row that survived the refresh"
        );
        v.replace(vec![wt("/repo", Some("main"), false)], b"/repo");
        assert_eq!(v.armed(), None, "the row left, and the arm with it");
    }

    #[test]
    fn filtering_matches_path_branch_and_state_and_clearing_restores() {
        let mut v = Worktrees::new(
            vec![
                wt("/repo", Some("main"), false),
                wt("/repo/feature", Some("feature"), false),
                wt("/repo/held", None, true),
            ],
            b"/repo",
        );
        v.set_height(6);
        v.apply_query("feature");
        assert_eq!(v.visible_len(), 1);
        assert_eq!(v.filter_note(), Some("1/3".to_string()));
        assert_eq!(v.current(), Some(b"/repo/feature".to_vec()));
        v.apply_query("locked");
        assert_eq!(v.visible_len(), 1);
        assert_eq!(v.current(), Some(b"/repo/held".to_vec()));
        v.apply_query("abcdef0");
        assert_eq!(
            v.visible_len(),
            1,
            "a detached row carries the abbreviated head"
        );
        assert_eq!(v.current(), Some(b"/repo/held".to_vec()));
        v.clear_search();
        assert_eq!(v.query(), None);
        assert_eq!(v.visible_len(), 3);
        assert_eq!(
            v.current(),
            Some(b"/repo/held".to_vec()),
            "clearing leaves the keyboard on the same checkout"
        );
    }
}
