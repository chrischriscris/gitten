//! The capabilities a client offers a shared repository verb.
//!
//! [`Session`] is the seam between a client and [`crate::dispatch`]: the
//! client says which panes it has and how the keyboard's selection reaches a
//! verb, and `dispatch` owns the command-name table, the lifecycle and
//! bisect gates, and the call into [`crate::act`]. A new client — a second
//! window, a terminal, an extension's own frontend — implements this one
//! trait and gets every repository verb in the table, with the same
//! sentences and guards as every other client.
//!
//! Each accessor answers whether the *client* has that pane at all, not
//! whether the pane is focused: availability is per client, not per cursor.
//! A verb run from the wrong pane is refused by the selection getter
//! returning `None` (or by the client's own focus check before it falls
//! through to dispatch).

use crate::act::{
    BranchClient, Client, FileClient, HistoryClient, ReflogClient, RemoteClient, StashClient,
    TagClient, WorktreeClient,
};

/// A client that can answer the shared repository verbs.
///
/// Every accessor defaults to `None`: a client that has only some panes
/// gets only their verbs, and the rest are absent from its availability
/// rather than advertised as dead keys. `Repo`-capability verbs need only
/// [`Client`] and are always answered by a `Session`.
pub trait Session: Client {
    /// The working-tree (files) pane's selection and confirmation state.
    fn as_files(&mut self) -> Option<&mut dyn FileClient> {
        None
    }

    /// The branches pane's selection and confirmation state.
    fn as_branches(&mut self) -> Option<&mut dyn BranchClient> {
        None
    }

    /// The commits/history pane's window, clipboard and confirmation state.
    fn as_history(&mut self) -> Option<&mut dyn HistoryClient> {
        None
    }

    /// The stash stack's selection and confirmation state.
    fn as_stashes(&mut self) -> Option<&mut dyn StashClient> {
        None
    }

    /// The remotes pane's selection and confirmation state.
    fn as_remotes(&mut self) -> Option<&mut dyn RemoteClient> {
        None
    }

    /// The tags pane's selection and confirmation state.
    fn as_tags(&mut self) -> Option<&mut dyn TagClient> {
        None
    }

    /// The worktrees pane's selection and confirmation state.
    fn as_worktrees(&mut self) -> Option<&mut dyn WorktreeClient> {
        None
    }

    /// The reflog pane's selection and confirmation state.
    fn as_reflog(&mut self) -> Option<&mut dyn ReflogClient> {
        None
    }

    /// The patch clipboard/builder state, for the patchwork verbs.
    fn as_patch(&mut self) -> Option<&mut dyn crate::patchwork::PatchClient> {
        None
    }
}
