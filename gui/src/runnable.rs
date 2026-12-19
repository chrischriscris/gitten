//! What the window runs, as one strict [`Availability`].
//!
//! The registry is shared and lists everything any client can be asked to
//! do; this is the window's word on which of those names reach a handler
//! here. The palette lists only what this says runs, a disabled row says why
//! where its doc line was, and [`DevShell::run_command`](crate::DevShell)
//! refuses through the same map before its `match` is reached. One word per
//! name, read twice, so the list and the dispatch cannot disagree; the test
//! at the bottom reads the `match` itself to hold them to that.
//!
//! Strict, because the alternative is the palette the window shipped with:
//! every registered name, more than half of them answering "not supported
//! here" when chosen.

use gitten_core::command::{Availability, Usable};

/// Names the shell's dispatch answers whatever the launch had behind it:
/// the window's own chrome, navigation, the panes' focus and the view
/// movement every screen shares.
const ANSWERED: &[&str] = &[
    "message.show",
    "quit",
    "help",
    "commands.palette",
    "settings",
    "back",
    "theme.picker",
    "theme.cycle",
    "input.accept",
    "input.cancel",
    "pane.next",
    "pane.prev",
    "pane.left",
    "pane.right",
    "project.switch",
    "project.open",
    "project.browse",
    "project.next",
    "project.prev",
    "diff.focus",
    "commits.focus",
    "files.focus",
    "stashes.focus",
    "branches.focus",
    "remotes.focus",
    "tags.focus",
    "worktrees.focus",
    "reflog.focus",
    "commits.open-diff",
    "commits.search",
    "files.search",
    "branches.search",
    "stashes.search",
    "remotes.search",
    "tags.search",
    "worktrees.search",
    "reflog.search",
    "workspace.changes",
    "workspace.history",
    "workspace.toggle-sidebar",
    "workspace.toggle-inspector",
    "workspace.toggle-timeline",
    "workspace.preview",
    "workspace.commit-cancel",
    "blob.flip",
    "document.flip",
    "copy.selection",
    "select.all",
    "select.none",
    "view.down",
    "view.up",
    "view.page-down",
    "view.page-up",
    "view.scroll-down",
    "view.scroll-up",
    "view.top",
    "view.bottom",
    "view.left",
    "view.right",
    "diff.next-file",
    "diff.prev-file",
    "diff.cycle-layout",
    "diff.cycle-wrap",
];

const NO_COMMIT: &str = "a fixture has no repository to commit in";
const NO_HUNK: &str = "a fixture has no repository behind it";
const NO_BRANCH: &str = "a fixture has no repository to create branches in";
const NO_TAG: &str = "a fixture has no repository to tag in";
const NO_CHECKOUT: &str = "a fixture has no repository to check out in";

/// Names the dispatch answers only with a repository behind the window,
/// each with the sentence a fixture launch says instead — the same one the
/// verb itself would have reached, so the palette's row and the band agree.
const NEEDS_REPO: &[(&str, &str)] = &[
    ("repo.refresh", "a fixture has nothing to refresh"),
    // The shared acts' own sentences, for the verbs that reach one.
    ("files.commit", NO_COMMIT),
    ("files.amend", "a fixture has no repository to amend in"),
    ("workspace.commit", NO_COMMIT),
    ("workspace.commit-confirm", NO_COMMIT),
    ("diff.stage-hunk", NO_HUNK),
    ("diff.unstage-hunk", NO_HUNK),
    ("diff.discard-hunk", NO_HUNK),
    ("commits.new-tag", NO_TAG),
    ("commits.new-branch", NO_BRANCH),
    ("branches.checkout", NO_CHECKOUT),
    ("branches.new", NO_BRANCH),
    ("branches.rename", "a fixture has no branches to rename"),
    ("branches.new-tag", NO_TAG),
    (
        "remotes.new",
        "a fixture has no repository to add a remote to",
    ),
    ("remotes.edit", "a fixture has no repository to edit in"),
    ("tags.new", NO_TAG),
    ("tags.push", "a fixture has no repository to push from"),
    (
        "worktrees.new",
        "a fixture has no repository to branch a worktree from",
    ),
    (
        "worktrees.switch",
        "a fixture has no repository to switch from",
    ),
];

/// The window's availability: `repo` is whether a repository stands behind
/// it, and `extensions` the names its registered extension panes answer —
/// a compiled-in pane is as runnable as a built-in, which is rule 1.
#[cfg(test)]
pub(crate) fn window<'a>(
    repo: bool,
    extensions: impl IntoIterator<Item = &'a str>,
) -> Availability {
    window_with(repo, extensions, None, None)
}

/// [`window`] with the standing operation and bisection the shared table
/// gates its lifecycle and bisect verbs on.
pub(crate) fn window_with<'a>(
    repo: bool,
    extensions: impl IntoIterator<Item = &'a str>,
    operation: Option<gitten_core::operation::Operation>,
    bisect: Option<&gitten_core::bisect::BisectState>,
) -> Availability {
    let mut a = Availability::strict();
    a.available(ANSWERED.iter().copied());
    for &(name, reason) in NEEDS_REPO {
        match repo {
            true => a.available([name]),
            false => a.disabled(name, reason),
        };
    }
    a.available(extensions);
    let mut probe = CapabilityProbe {
        operation,
        bisect: bisect.cloned(),
    };
    let table = gitten_app::dispatch::available(&mut probe, repo);
    gitten_app::dispatch::merge(&mut a, &table);
    a
}

/// The read-only capabilities the window answers, for building availability
/// when no `&mut DevShell` is at hand (the palette reads it through `&self`).
struct CapabilityProbe {
    operation: Option<gitten_core::operation::Operation>,
    bisect: Option<gitten_core::bisect::BisectState>,
}

impl gitten_app::act::Client for CapabilityProbe {
    fn say(&mut self, _: String) {}
    fn ask(&mut self, _: String) {}
    fn repo(&self) -> Option<gitten_git::Handle> {
        None
    }
    fn submit(&mut self, _: Box<dyn gitten_app::jobs::Job>) -> bool {
        false
    }
    fn operation(&self) -> Option<gitten_core::operation::Operation> {
        self.operation
    }
    fn bisect(&self) -> Option<gitten_core::bisect::BisectState> {
        self.bisect.clone()
    }
}

impl gitten_app::act::BranchClient for CapabilityProbe {
    fn branch_target(&self) -> Option<gitten_core::refs::Target> {
        None
    }
    fn confirm_or_arm_branch(&mut self, _: &gitten_core::refs::Target) -> bool {
        false
    }
}

impl gitten_app::act::FileClient for CapabilityProbe {
    fn selected_file(&self) -> Option<gitten_app::act::SelectedFile> {
        None
    }
    fn cursor_section(&self) -> Option<gitten_app::act::FileSection> {
        None
    }
    fn paths_in(&self, _: gitten_app::act::FileSection) -> Vec<gitten_core::status::PathBytes> {
        Vec::new()
    }
    fn confirm_or_arm_file(&mut self, _: &gitten_app::act::SelectedFile) -> bool {
        false
    }
}

impl gitten_app::act::HistoryClient for CapabilityProbe {
    fn commit_target(&self) -> Option<gitten_app::act::SelectedCommit> {
        None
    }
    fn confirm_or_arm_commit(&mut self, _: &str, _: &gitten_app::act::SelectedCommit) -> bool {
        false
    }
    fn history_window(&self) -> Option<(&[gitten_core::Commit], usize)> {
        None
    }
    fn clipboard(&mut self) -> &mut gitten_core::clipboard::CherryClipboard {
        unimplemented!("availability never touches the clipboard")
    }
    fn head_sha(&self) -> Option<Vec<u8>> {
        None
    }
    fn mark_rebase_base(&mut self, _: Option<gitten_app::act::SelectedCommit>) {}
}

impl gitten_app::act::StashClient for CapabilityProbe {
    fn selected_stash(&self) -> Option<gitten_core::refs::StashId> {
        None
    }
    fn confirm_or_arm_stash(&mut self, _: &gitten_core::refs::StashId) -> bool {
        false
    }
}

impl gitten_app::act::RemoteClient for CapabilityProbe {
    fn remote_target(&self) -> Option<gitten_core::refs::RefName> {
        None
    }
    fn confirm_or_arm_remote(&mut self, _: &gitten_core::refs::RefName) -> bool {
        false
    }
}

impl gitten_app::act::TagClient for CapabilityProbe {
    fn tag_target(&self) -> Option<gitten_core::refs::RefName> {
        None
    }
    fn confirm_or_arm_tag(&mut self, _: &gitten_core::refs::RefName) -> bool {
        false
    }
}

impl gitten_app::act::WorktreeClient for CapabilityProbe {
    fn worktree_target(&self) -> Option<Vec<u8>> {
        None
    }
    fn confirm_or_arm_worktree(&mut self, _: &[u8], _: bool) -> bool {
        false
    }
    fn upgrade_worktree_force(&mut self, _: &[u8]) {}
    fn worktree_is_here(&self, _: &[u8]) -> bool {
        false
    }
    fn worktree_armed_force(&self, _: &[u8]) -> bool {
        false
    }
}

impl gitten_app::act::ReflogClient for CapabilityProbe {
    fn reflog_target(&self) -> Option<gitten_core::refs::ReflogEntry> {
        None
    }
    fn confirm_or_arm_reflog(&mut self, _: &str) -> bool {
        false
    }
}

impl gitten_app::session::Session for CapabilityProbe {
    fn as_files(&mut self) -> Option<&mut dyn gitten_app::act::FileClient> {
        Some(self)
    }
    fn as_branches(&mut self) -> Option<&mut dyn gitten_app::act::BranchClient> {
        Some(self)
    }
    fn as_history(&mut self) -> Option<&mut dyn gitten_app::act::HistoryClient> {
        Some(self)
    }
    fn as_stashes(&mut self) -> Option<&mut dyn gitten_app::act::StashClient> {
        Some(self)
    }
    fn as_remotes(&mut self) -> Option<&mut dyn gitten_app::act::RemoteClient> {
        Some(self)
    }
    fn as_tags(&mut self) -> Option<&mut dyn gitten_app::act::TagClient> {
        Some(self)
    }
    fn as_worktrees(&mut self) -> Option<&mut dyn gitten_app::act::WorktreeClient> {
        Some(self)
    }
    fn as_reflog(&mut self) -> Option<&mut dyn gitten_app::act::ReflogClient> {
        Some(self)
    }
}

/// The one spelling of "nothing here answers that".
pub(crate) fn unsupported(command: &str) -> String {
    format!("{command} is not supported here")
}

/// What the band says for a name the window turns away, or `None` when it
/// runs.
pub(crate) fn refusal(command: &str, state: &Usable) -> Option<String> {
    match state {
        Usable::Available => None,
        Usable::Disabled(reason) => Some(reason.clone()),
        Usable::Unsupported => Some(unsupported(command)),
    }
}

#[cfg(test)]
mod tests {
    use super::{window, ANSWERED, NEEDS_REPO};
    use gitten_core::command::{Commands, Usable};
    use std::collections::BTreeSet;

    /// Every quoted name in the patterns of `DevShell::run_command_from`'s
    /// `match`: the lines that start an arm or continue one, up to the `=>`
    /// or the guard. Read off the source because the `match` is the thing
    /// being held to account and nothing else spells it.
    fn dispatched() -> BTreeSet<String> {
        let src = include_str!("shell/dispatch.rs");
        let start = src
            .find("    fn run_command_from(")
            .expect("shell/dispatch.rs still has run_command_from");
        let body = &src[start..];
        let end = body
            .find("\n            _ => {")
            .expect("run_command_from still ends in a fallback arm");
        let mut names = BTreeSet::new();
        for line in body[..end].lines() {
            let t = line.trim_start();
            let t = t.strip_prefix("| ").unwrap_or(t);
            if !t.starts_with('"') {
                continue;
            }
            let pattern = t.split("=>").next().unwrap_or("");
            let pattern = pattern.split(" if ").next().unwrap_or("");
            for piece in pattern.split('|') {
                let piece = piece.trim();
                if let Some(name) = piece.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
                    names.insert(name.to_string());
                }
            }
        }
        names
    }

    #[test]
    fn the_parse_finds_the_dispatch() {
        let names = dispatched();
        // A few from different shapes of arm: a lone one, an alternation,
        // a multi-line guarded alternation.
        for name in ["quit", "commands.palette", "view.right", "diff.cycle-wrap"] {
            assert!(names.contains(name), "{name} not parsed from {names:?}");
        }
        assert!(names.len() > 60, "suspiciously few arms: {}", names.len());
    }

    /// Both directions: what the `match` answers is runnable with a
    /// repository, and what this says runs is a name the `match` answers.
    /// Adding an arm without listing it, or listing a name nothing answers,
    /// fails here rather than in the palette.
    #[test]
    fn the_list_and_the_match_cannot_drift() {
        let a = window(true, []);
        let matched = dispatched();
        for name in &matched {
            assert_eq!(
                a.state(name),
                &Usable::Available,
                "{name} is dispatched but the palette would not list it"
            );
        }
        let listed: BTreeSet<String> = ANSWERED
            .iter()
            .copied()
            .chain(NEEDS_REPO.iter().map(|(n, _)| *n))
            .map(String::from)
            .collect();
        let unmatched: Vec<_> = listed.difference(&matched).collect();
        assert!(
            unmatched.is_empty(),
            "listed as runnable, answered by no arm: {unmatched:?}"
        );
    }

    #[test]
    fn a_fixture_turns_the_writes_away_with_the_verbs_own_reason() {
        let a = window(false, []);
        assert_eq!(
            a.state("commits.revert"),
            &Usable::Disabled("a fixture has no repository to revert in".into())
        );
        assert_eq!(
            a.state("repo.push"),
            &Usable::Disabled("a fixture has no repository to sync".into())
        );
        assert!(a.runnable("view.down"));
        assert!(a.runnable("commands.palette"));
        // A capability the window has is disabled over a fixture with the
        // verb's own reason, and enabled with a repository.
        assert_eq!(
            a.state("remotes.fetch"),
            &Usable::Disabled("a fixture has no repository to fetch into".into())
        );
        assert_eq!(window(true, []).state("remotes.fetch"), &Usable::Available);
        // Strict: a registered name nothing here answers is unsupported in
        // both kinds of launch.
        assert_eq!(a.state("patch.menu"), &Usable::Unsupported);
    }

    #[test]
    fn an_extension_panes_names_run_like_a_builtins() {
        let a = window(false, ["extension.toggle"]);
        assert!(a.runnable("extension.toggle"));
    }

    /// The registry and the list agree on spelling: a name listed here that
    /// the registry has never heard of is a typo, unless it is one of the
    /// window's own names that no other client has.
    #[test]
    fn every_listed_name_is_registered_or_the_windows_own() {
        let registry = Commands::builtin();
        let own = [
            "message.show",
            "workspace.commit",
            "workspace.commit-confirm",
            "workspace.commit-cancel",
        ];
        for name in ANSWERED
            .iter()
            .copied()
            .chain(NEEDS_REPO.iter().map(|(n, _)| *n))
        {
            assert!(
                registry.get(name).is_some() || own.contains(&name),
                "{name} is listed but not registered"
            );
        }
    }
}
