//! The list-pane models both clients share.
//!
//! A pane is more than its drawing: rows flattened from repository data, a
//! cursor that never rests on a heading, a `/` filter over a visible table, a
//! two-press armed confirmation, and the target getter the shared repository
//! verbs ask for. Those are framework-neutral and belong here, so a client
//! formats and draws the same model rather than writing it a second time.
//!
//! Rows are plain data — names, URLs, SHAs, messages, flags — and every
//! client decides how to spell them. Nothing in this module knows about
//! cells, pens, colours or column widths; the shared [`gitten_core::list`]
//! primitives do the list arithmetic.

pub mod branches;
pub mod commits;
pub mod files;
pub mod list;
pub mod reflog;
pub mod remotes;
pub mod stashes;
pub mod tags;
pub mod worktrees;
