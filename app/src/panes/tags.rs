//! The repository's tags, as a flat list — shared by every client.
//!
//! One row per tag: the name verbs address it with, the commit it names,
//! and the annotated message's subject when it carries one. A lightweight
//! tag says so — a bare ref is a real configuration, and the honest answer
//! to it — because "annotated or not" is the question the row exists to
//! answer beside the name; the verbs aim at the
//! [`name`](gitten_core::refs::Tag::name) either way and let git resolve
//! whatever the ref says by then.
//!
//! The row's identity across a refresh is the tag *name*: names are what
//! every verb aims at, so a refresh anchors the cursor by name and an armed
//! deletion dies on every refresh — a yes addressed to yesterday's ref is
//! the accident the double press exists to prevent.
//!
//! Selection is the cursor and deliberately nothing else: the verbs act on
//! one tag at a time, so a drag moves the cursor or the scrollbar but never
//! builds a range.

use crate::panes::list::{Item, List};
use gitten_core::refs::{RefName, Tag};
use std::borrow::Cow;

/// One flat row of the pane: one tag, flattened once per refresh and never
/// per frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The short name every verb addresses the tag with — the row's
    /// identity across a refresh.
    pub name: RefName,
    /// The commit the tag ultimately names, full object id. Verbs aim at
    /// the *name*; this rides along so a client can say where it points.
    pub commit: String,
    /// Whether git stored a tag object (`-a`), rather than a bare ref.
    pub annotated: bool,
    /// The tag message's subject line, when it carries one.
    pub subject: Option<String>,
}

/// The tags list model.
pub type Tags = List<Row, RefName>;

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
        text.push_str("  ");
        text.push_str(&self.commit.chars().take(7).collect::<String>());
        text.push_str("  ");
        // An annotated tag with an empty message is still annotated — only
        // a bare ref is lightweight, and the row must not confuse the two.
        match (self.annotated, self.subject.as_deref()) {
            (_, Some(subject)) => text.push_str(subject),
            (true, None) => text.push_str("(annotated, no message)"),
            (false, None) => text.push_str("(lightweight)"),
        }
        Cow::Owned(text)
    }

    fn arm_target(&self, _standing: Option<&RefName>) -> Option<RefName> {
        Some(self.name.clone())
    }
}

impl List<Row, RefName> {
    /// A successfully read list. An empty vector is one too — no tags is a
    /// state, not a failure.
    pub fn new(tags: Vec<Tag>) -> Self {
        Self::from_rows(flatten(tags))
    }

    /// Swaps in a refreshed list, keeping the keyboard on its tag by name.
    /// A refresh is also the ref namespace saying things moved: an armed
    /// deletion dies here first.
    pub fn replace(&mut self, tags: Vec<Tag>) {
        self.replace_rows(flatten(tags));
    }

    /// The tag the keyboard is on, as the verbs address it: the name.
    /// `None` on an empty list — and on an unavailable one, which exposes
    /// no row to act on at all.
    pub fn current(&self) -> Option<RefName> {
        self.current_row().map(|r| r.name.clone())
    }

    /// The commit the selected tag names, full object id — for the rare
    /// caller that needs the target rather than the name.
    pub fn current_commit(&self) -> Option<String> {
        self.row_at(self.view.cursor()).map(|r| r.commit.clone())
    }

    /// Arms — or confirms — a deletion of this exact tag name. First call
    /// on a target stores it and returns false: ask, don't act. Second call
    /// on the same target clears the arm and returns true: act. A refresh
    /// disarms unconditionally — the question was about a ref namespace
    /// that has since moved.
    pub fn confirm_or_arm_delete(&mut self, name: &RefName) -> bool {
        self.confirm_or_arm(name.clone())
    }
}

fn flatten(tags: Vec<Tag>) -> Vec<Row> {
    tags.into_iter()
        .map(|t| Row {
            name: t.name,
            commit: t.commit,
            annotated: t.annotated,
            subject: t.subject,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str, commit: &str, annotated: bool, subject: Option<&str>) -> Tag {
        Tag {
            name: RefName::from(name),
            commit: commit.into(),
            annotated,
            subject: subject.map(str::to_string),
        }
    }

    #[test]
    fn loads_raw_rows_and_reads_the_selected_target() {
        let mut v = Tags::new(vec![
            tag("v2.0", "aaa111bbb222", true, Some("release two")),
            tag("v1", "ccc333ddd444", false, None),
        ]);
        v.set_height(6);
        assert_eq!(
            v.row_at(0).map(|r| r.subject.as_deref()),
            Some(Some("release two"))
        );
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v2.0".as_slice())
        );
        assert_eq!(v.current_commit(), Some("aaa111bbb222".to_string()));
        v.down();
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v1".as_slice())
        );
        assert_eq!(v.current_commit(), Some("ccc333ddd444".to_string()));
        assert!(v
            .row_at(1)
            .is_some_and(|r| !r.annotated && r.subject.is_none()));

        let empty = Tags::new(Vec::new());
        assert!(empty.is_empty());
        assert_eq!(empty.current(), None);
        let failed = Tags::unavailable();
        assert!(!failed.available());
        assert_eq!(failed.current(), None);
    }

    #[test]
    fn refresh_anchors_by_name_and_the_arm_dies_with_it() {
        let mut v = Tags::new(vec![
            tag("v1", "aaa111bbb222", false, None),
            tag("v2", "ccc333ddd444", true, Some("two")),
        ]);
        v.set_height(6);
        v.view.go_to(1);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v2".as_slice())
        );

        v.replace(vec![
            tag("v2", "ccc333ddd444", true, Some("two")),
            tag("v1", "aaa111bbb222", false, None),
        ]);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v2".as_slice())
        );

        v.replace(vec![tag("v1", "aaa111bbb222", false, None)]);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v1".as_slice())
        );

        assert!(!v.confirm_or_arm_delete(&RefName::from("v1")));
        assert!(v.confirm_or_arm_delete(&RefName::from("v1")));
        assert_eq!(v.armed(), None);
        assert!(!v.confirm_or_arm_delete(&RefName::from("v1")));
        v.replace(vec![tag("v1", "aaa111bbb222", false, None)]);
        assert_eq!(v.armed(), None, "a refresh disarms");
        v.confirm_or_arm_delete(&RefName::from("v1"));
        v.down();
        assert_eq!(v.armed(), None, "a keyboard move disarms");
    }

    #[test]
    fn filtering_matches_name_commit_and_subject_and_clearing_restores() {
        let mut v = Tags::new(vec![
            tag("v2.0", "aaa111bbb222", true, Some("release two")),
            tag("v1", "ccc333ddd444", false, None),
        ]);
        v.set_height(6);
        v.apply_query("release");
        assert_eq!(v.visible_len(), 1);
        assert_eq!(v.filter_note(), Some("1/2".to_string()));
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v2.0".as_slice())
        );
        v.apply_query("aaa111b");
        assert_eq!(v.visible_len(), 1);
        v.apply_query("lightweight");
        assert_eq!(v.visible_len(), 1);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v1".as_slice())
        );
        v.clear_search();
        assert_eq!(v.query(), None);
        assert_eq!(v.visible_len(), 2);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v1".as_slice()),
            "clearing leaves the keyboard on the same tag"
        );
    }
}
