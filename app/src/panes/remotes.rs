//! The repository's remotes, as a flat list — shared by every client.
//!
//! One row per remote: the name verbs address it with, then the URL(s) the
//! config holds. A remote may serve several URLs — an explicit push URL is
//! a real configuration — and every one of them is kept in the row, because
//! "what does this remote point at" is the question the row exists to
//! answer; the verbs aim at the [`name`](gitten_core::refs::Remote::name)
//! and let git resolve whatever the config says by then.
//!
//! The row's identity across a refresh is the remote *name*: URLs are
//! editable config, names are what every verb aims at, so a refresh anchors
//! the cursor by name and an armed removal dies on every refresh — a yes
//! addressed to yesterday's configuration is the accident the double press
//! exists to prevent, and a URL edit that moved the row is not one of them.
//!
//! Selection is the cursor and deliberately nothing else: the verbs act on
//! one remote at a time, so a drag moves the cursor or the scrollbar but
//! never builds a range.

use crate::panes::list::{Item, List};
use gitten_core::refs::{RefName, Remote};
use std::borrow::Cow;

/// One flat row of the pane: one remote, flattened once per refresh and
/// never per frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The short name every verb addresses the remote with — the row's
    /// identity across a refresh.
    pub name: RefName,
    /// The URLs the config holds, fetch first, in config order.
    pub urls: Vec<String>,
}

/// The remotes list model.
pub type Remotes = List<Row, RefName>;

impl Item<RefName> for Row {
    type Key = RefName;

    fn key(&self) -> Option<RefName> {
        Some(self.name.clone())
    }

    fn has_key(&self, key: &RefName) -> bool {
        &self.name == key
    }

    fn search_text(&self) -> Cow<'_, str> {
        let mut text = self.name.to_string_lossy().into_owned();
        if self.urls.is_empty() {
            text.push_str("  (no URL)");
        } else {
            for url in &self.urls {
                text.push_str("  ");
                text.push_str(url);
            }
        }
        Cow::Owned(text)
    }

    fn arm_target(&self, _standing: Option<&RefName>) -> Option<RefName> {
        Some(self.name.clone())
    }
}

impl List<Row, RefName> {
    /// A successfully read list. An empty vector is one too — no remotes is
    /// a state, not a failure.
    pub fn new(remotes: Vec<Remote>) -> Self {
        Self::from_rows(flatten(remotes))
    }

    /// Swaps in a refreshed list, keeping the keyboard on its remote by
    /// name. A refresh is also the configuration saying things moved: an
    /// armed removal dies here first.
    pub fn replace(&mut self, remotes: Vec<Remote>) {
        self.replace_rows(flatten(remotes));
    }

    /// The remote the keyboard is on, as the verbs address it: the name.
    /// `None` on an empty list — and on an unavailable one, which exposes no
    /// row to act on at all.
    pub fn current(&self) -> Option<RefName> {
        self.current_row().map(|r| r.name.clone())
    }

    /// The URLs the selected remote holds, for the edit field's prefill —
    /// the fetch URL first, because that is the address a one-URL remote
    /// means.
    pub fn current_urls(&self) -> Vec<String> {
        self.row_at(self.view.cursor())
            .map(|r| r.urls.clone())
            .unwrap_or_default()
    }

    /// Arms — or confirms — a removal of this exact remote name. First call
    /// on a target stores it and returns false: ask, don't act. Second call
    /// on the same target clears the arm and returns true: act. A refresh
    /// disarms unconditionally — the question was about a configuration
    /// that has since moved.
    pub fn confirm_or_arm_remove(&mut self, name: &RefName) -> bool {
        self.confirm_or_arm(name.clone())
    }
}

fn flatten(remotes: Vec<Remote>) -> Vec<Row> {
    remotes
        .into_iter()
        .map(|r| Row {
            name: r.name,
            urls: r.urls,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str, urls: &[&str]) -> Remote {
        Remote {
            name: RefName::from(name),
            urls: urls.iter().map(|u| u.to_string()).collect(),
        }
    }

    #[test]
    fn loads_raw_rows_and_reads_the_selected_target() {
        let mut v = Remotes::new(vec![
            remote("origin", &["git@example.com:x.git", "push-only.example"]),
            remote("upstream", &[]),
        ]);
        v.set_height(6);
        assert_eq!(
            v.row_at(0).map(|r| r.urls.clone()),
            Some(vec![
                "git@example.com:x.git".to_string(),
                "push-only.example".to_string(),
            ])
        );
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"origin".as_slice())
        );
        assert_eq!(
            v.current_urls(),
            vec![
                "git@example.com:x.git".to_string(),
                "push-only.example".to_string()
            ]
        );
        v.down();
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"upstream".as_slice())
        );
        assert!(v.current_urls().is_empty());

        let empty = Remotes::new(Vec::new());
        assert!(empty.is_empty());
        assert_eq!(empty.current(), None);
        let failed = Remotes::unavailable();
        assert!(!failed.available());
        assert_eq!(failed.current(), None);
    }

    #[test]
    fn refresh_anchors_by_name_and_the_arm_dies_with_it() {
        let mut v = Remotes::new(vec![
            remote("origin", &["old.example"]),
            remote("fork", &["fork.example"]),
        ]);
        v.set_height(6);
        v.view.go_to(1);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"fork".as_slice())
        );

        // The selected remote survives the refresh — possibly re-pointed —
        // and the keyboard follows its name, not its row.
        v.replace(vec![
            remote("fork", &["moved.example"]),
            remote("origin", &["old.example"]),
        ]);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"fork".as_slice())
        );
        assert_eq!(v.current_urls(), vec!["moved.example".to_string()]);

        // Gone wholesale: clamp onto what survives.
        v.replace(vec![remote("origin", &["old.example"])]);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"origin".as_slice())
        );

        // The arm: first press asks, second press on the same row acts, a
        // refresh unconditionally disarms, and a keyboard move disarms.
        assert!(!v.confirm_or_arm_remove(&RefName::from("origin")));
        assert_eq!(
            v.armed().as_ref().map(|n| n.as_bytes()),
            Some(b"origin".as_slice())
        );
        assert!(v.confirm_or_arm_remove(&RefName::from("origin")));
        assert_eq!(v.armed(), None);
        assert!(!v.confirm_or_arm_remove(&RefName::from("origin")));
        v.replace(vec![remote("origin", &["old.example"])]);
        assert_eq!(v.armed(), None, "a refresh disarms");
        v.confirm_or_arm_remove(&RefName::from("origin"));
        v.down();
        assert_eq!(v.armed(), None, "a keyboard move disarms");

        // A URL edit is not a refresh-shaped move of identity: the name
        // survives, and so does the cursor.
        let mut v = Remotes::new(vec![remote("origin", &["old.example"])]);
        v.set_height(6);
        v.replace(vec![remote("origin", &["new.example"])]);
        assert_eq!(v.view.cursor(), 0);
        v.press(0);
        assert_eq!(v.view.cursor(), 0, "the press landed on the same row");
    }

    #[test]
    fn filtering_keeps_the_cursor_on_the_remote_and_clearing_restores_the_list() {
        let mut v = Remotes::new(vec![
            remote("origin", &["one.example"]),
            remote("fork", &["two.example"]),
            remote("mirror", &["three.example"]),
        ]);
        v.set_height(6);
        v.view.go_to(2);
        v.apply_query("example");
        assert_eq!(v.filter_note(), Some("3/3".to_string()));
        v.apply_query("fork");
        assert_eq!(v.visible_len(), 1);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"fork".as_slice())
        );
        assert_eq!(v.filter_note(), Some("1/3".to_string()));
        v.next_match(1);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"fork".as_slice())
        );
        v.clear_search();
        assert_eq!(v.query(), None);
        assert_eq!(v.visible_len(), 3);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"fork".as_slice()),
            "clearing leaves the keyboard on the same remote"
        );
    }
}
