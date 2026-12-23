//! One command-name table for every repository verb a client can run.
//!
//! Before this table each frontend had its own `match` from a command name
//! to an [`crate::act`] call: the terminal's dispatch and the window's
//! `run_command_from` spelled the same verbs twice, so a guard added to one
//! could be missing from the other. The table keeps the names, the capability
//! each verb needs, its lifecycle/bisect gate and the shared function it
//! calls in one place. Clients own prompts and view movement; everything a
//! verb decides is here.
//!
//! A verb's `run` receives the same `Session` the client passed and fetches
//! the capability it declared; the shared action reads selection and
//! confirmation state through that trait, exactly as it does from a concrete
//! client.

use crate::act;
use crate::session::Session;
use gitten_core::command::{Availability, Usable};
use gitten_core::operation::{Kind, Operation};
use gitten_core::rebase::Rewrite;
use gitten_core::refs::{ResetMode, StashScope, Target};

/// Which kind of client capability a verb needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// Only the repository client itself — no pane selection is read.
    Repo,
    /// The working-tree files pane.
    Files,
    /// The branches pane.
    Branches,
    /// The commits/history pane.
    History,
    /// The stash stack.
    Stashes,
    /// The remotes pane.
    Remotes,
    /// The tags pane.
    Tags,
    /// The worktrees pane.
    Worktrees,
    /// The reflog pane.
    Reflog,
    /// The patch clipboard/builder.
    Patch,
}

/// When a verb is enabled by the repository's standing state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// Always available, subject only to the capability and a repository.
    Always,
    /// Any standing merge/rebase/cherry-pick/revert answers abort/continue.
    AnyOperation,
    /// `operation.skip`, a rebase's alone.
    SkipOperation,
    /// One operation kind's own exits (rebase.* or cherry-pick-*).
    Operation(Kind),
    /// The bisect judgements (`good`, `bad`, `skip`).
    Bisecting,
}

struct Verb {
    name: &'static str,
    needs: Capability,
    gate: Gate,
    /// Sentence used when the capability exists but no repository stands.
    fixture: &'static str,
    run: fn(&mut dyn Session),
}

macro_rules! capability_verb {
    ($run:ident, $accessor:ident, $client:ident, $body:block) => {
        fn $run(session: &mut dyn Session) {
            if let Some($client) = session.$accessor() {
                $body
            }
        }
    };
}

macro_rules! repo_verb {
    ($run:ident, $session:ident, $body:block) => {
        fn $run($session: &mut dyn Session) {
            $body
        }
    };
}

// ------------------------------------------------------------------- files

capability_verb!(stage_or_unstage, as_files, files, {
    act::stage_or_unstage(files);
});
capability_verb!(stage_all, as_files, files, {
    act::stage_all(files);
});
capability_verb!(discard_file, as_files, files, {
    act::discard_file(files);
});
capability_verb!(ignore_file, as_files, files, {
    act::ignore_file(files);
});
repo_verb!(stash_working_tree, session, {
    act::stash_working_tree(session);
});
capability_verb!(stash_menu, as_files, files, {
    act::stash_menu(files);
});
repo_verb!(stash_staged, session, {
    act::stash_scoped(session, None, StashScope::Staged);
});
repo_verb!(stash_unstaged, session, {
    act::stash_scoped(session, None, StashScope::Unstaged);
});
repo_verb!(stash_untracked, session, {
    act::stash_scoped(session, None, StashScope::WithUntracked);
});
capability_verb!(stash_file, as_files, files, {
    let Some(file) = files.selected_file() else {
        act::Client::say(files, "the keyboard is not on a file".into());
        return;
    };
    if file.section == act::FileSection::Conflicts {
        act::Client::say(
            files,
            "a conflicted file's merge has to be resolved, not parked".into(),
        );
        return;
    }
    let scope = StashScope::Path {
        path: file.path.clone(),
        untracked: file.section == act::FileSection::Untracked,
    };
    act::stash_scoped(files, None, scope);
});
capability_verb!(upstream_reset_menu, as_files, files, {
    act::upstream_reset_menu(files);
});
capability_verb!(reset_upstream_soft, as_files, files, {
    act::reset_to_upstream(files, "files.reset-upstream-soft", ResetMode::Soft);
});
capability_verb!(reset_upstream_mixed, as_files, files, {
    act::reset_to_upstream(files, "files.reset-upstream-mixed", ResetMode::Mixed);
});
capability_verb!(reset_upstream_hard, as_files, files, {
    act::reset_to_upstream(files, "files.reset-upstream-hard", ResetMode::Hard);
});
capability_verb!(nuke_worktree, as_files, files, {
    act::nuke_worktree(files);
});
repo_verb!(resolve_ours, session, {
    act::resolve_conflict(session, gitten_core::operation::Side::Ours);
});
repo_verb!(resolve_theirs, session, {
    act::resolve_conflict(session, gitten_core::operation::Side::Theirs);
});
repo_verb!(resolve_both, session, {
    act::resolve_conflict(session, gitten_core::operation::Side::Both);
});
repo_verb!(resolve_keep, session, {
    act::resolve_conflict(session, gitten_core::operation::Side::Keep);
});

// ------------------------------------------------------------------ stashes

capability_verb!(apply_stash, as_stashes, stashes, {
    act::apply_stash(stashes);
});
capability_verb!(pop_stash, as_stashes, stashes, {
    act::pop_stash(stashes);
});
capability_verb!(drop_stash, as_stashes, stashes, {
    act::drop_stash(stashes);
});

// ----------------------------------------------------------------- branches

repo_verb!(checkout_previous, session, {
    act::checkout_previous(session);
});
capability_verb!(force_checkout, as_branches, branches, {
    act::force_checkout(branches);
});
capability_verb!(fast_forward, as_branches, branches, {
    act::fast_forward(branches);
});
capability_verb!(set_upstream, as_branches, branches, {
    act::set_upstream(branches);
});
capability_verb!(unset_upstream, as_branches, branches, {
    act::unset_upstream(branches);
});
capability_verb!(delete_branch, as_branches, branches, {
    act::delete_branch(branches);
});
capability_verb!(delete_remote_branch, as_branches, branches, {
    act::delete_remote_branch(branches);
});
capability_verb!(merge_selected_run, as_branches, branches, {
    const COMMAND: &str = "branches.merge";
    match branches.branch_target() {
        Some(Target::Local(name)) => act::merge_selected(branches, name.as_bytes().to_vec(), false),
        Some(Target::Remote { .. }) => act::Client::say(
            branches,
            format!("{COMMAND} merges a local branch; the row the keyboard is on is remote"),
        ),
        Some(Target::Detached) | None => {
            act::Client::say(branches, format!("{COMMAND} has no local branch to merge"))
        }
    }
});
capability_verb!(merge_squash_run, as_branches, branches, {
    const COMMAND: &str = "branches.merge-squash";
    match branches.branch_target() {
        Some(Target::Local(name)) => act::merge_selected(branches, name.as_bytes().to_vec(), true),
        Some(Target::Remote { .. }) => act::Client::say(
            branches,
            format!("{COMMAND} merges a local branch; the row the keyboard is on is remote"),
        ),
        Some(Target::Detached) | None => {
            act::Client::say(branches, format!("{COMMAND} has no local branch to merge"))
        }
    }
});

// ------------------------------------------------------------------ history

capability_verb!(reset_menu, as_history, history, {
    act::reset_menu(history);
});
capability_verb!(reset_soft, as_history, history, {
    act::reset_to(history, "commits.reset-soft", ResetMode::Soft);
});
capability_verb!(reset_mixed, as_history, history, {
    act::reset_to(history, "commits.reset-mixed", ResetMode::Mixed);
});
capability_verb!(reset_hard, as_history, history, {
    act::reset_to(history, "commits.reset-hard", ResetMode::Hard);
});
capability_verb!(revert_commit, as_history, history, {
    act::revert_commit(history);
});
capability_verb!(cherry_pick_single, as_history, history, {
    act::cherry_pick_single(history);
});
capability_verb!(checkout_commit, as_history, history, {
    act::checkout_commit(history);
});
capability_verb!(copy_commits, as_history, history, {
    act::copy_commits(history);
});
capability_verb!(paste_commits, as_history, history, {
    act::paste_commits(history);
});
capability_verb!(clear_copies, as_history, history, {
    act::clear_copies(history);
});
capability_verb!(reset_commit_author, as_history, history, {
    act::reset_commit_author(history);
});
capability_verb!(squash_up, as_history, history, {
    act::rewrite_commit(history, "commits.squash-up", Rewrite::SquashUp);
});
capability_verb!(fixup_up, as_history, history, {
    act::rewrite_commit(history, "commits.fixup-up", Rewrite::FixupUp);
});
capability_verb!(drop_commit, as_history, history, {
    act::rewrite_commit(history, "commits.drop-commit", Rewrite::Drop);
});
capability_verb!(edit_commit, as_history, history, {
    act::edit_commit(history);
});
capability_verb!(apply_fixups, as_history, history, {
    act::apply_fixups(history, "commits.apply-fixups");
});
capability_verb!(mark_rebase_base, as_history, history, {
    act::mark_rebase_base(history);
});
capability_verb!(move_up, as_history, history, {
    act::move_commit(history, "commits.move-up", true);
});
capability_verb!(move_down, as_history, history, {
    act::move_commit(history, "commits.move-down", false);
});
capability_verb!(rebase_onto, as_branches, branches, {
    const COMMAND: &str = "commits.rebase-onto";
    match branches.branch_target() {
        Some(Target::Local(name)) => {
            let shown = name.to_string_lossy().into_owned();
            act::rebase_onto(branches, name.as_bytes().to_vec(), shown);
        }
        Some(Target::Remote { remote, branch }) => {
            let shown = format!("{}/{}", remote.to_string_lossy(), branch.to_string_lossy());
            let mut onto = remote.as_bytes().to_vec();
            onto.push(b'/');
            onto.extend_from_slice(branch.as_bytes());
            act::rebase_onto(branches, onto, shown);
        }
        Some(Target::Detached) | None => {
            act::Client::say(branches, format!("{COMMAND} has no branch to rebase onto"))
        }
    }
});

// ---------------------------------------------------------------- lifecycle

repo_verb!(operation_abort, session, {
    act::operation_verb(session, "operation.abort");
});
repo_verb!(operation_continue, session, {
    act::operation_verb(session, "operation.continue");
});
repo_verb!(operation_skip, session, {
    act::operation_verb(session, "operation.skip");
});
repo_verb!(rebase_abort, session, {
    act::operation_verb(session, "rebase.abort");
});
repo_verb!(rebase_continue, session, {
    act::operation_verb(session, "rebase.continue");
});
repo_verb!(cherry_pick_abort, session, {
    act::operation_verb(session, "commits.cherry-pick-abort");
});
repo_verb!(cherry_pick_continue, session, {
    act::operation_verb(session, "commits.cherry-pick-continue");
});

// -------------------------------------------------------------------- sync

repo_verb!(sync_push, session, {
    act::sync_push(session);
});
repo_verb!(sync_pull, session, {
    act::sync_pull(session);
});
repo_verb!(sync_fetch, session, {
    act::sync_fetch(session);
});

// ----------------------------------------------------------------- remotes

capability_verb!(remote_fetch, as_remotes, remotes, {
    act::remote_fetch(remotes);
});
capability_verb!(remote_remove, as_remotes, remotes, {
    act::remote_remove(remotes);
});

// -------------------------------------------------------------------- tags

capability_verb!(checkout_tag, as_tags, tags, {
    act::checkout_tag(tags);
});
capability_verb!(delete_tag, as_tags, tags, {
    act::delete_tag(tags);
});

// ------------------------------------------------------------------ reflog

capability_verb!(recover_reflog, as_reflog, reflog, {
    act::recover_reflog(reflog);
});

// ---------------------------------------------------------------- worktrees

capability_verb!(remove_worktree, as_worktrees, worktrees, {
    act::remove_worktree(worktrees);
});

// ------------------------------------------------------------------- bisect

repo_verb!(bisect_good, session, {
    act::bisect_mark(session, act::BisectMark::Good);
});
repo_verb!(bisect_bad, session, {
    act::bisect_mark(session, act::BisectMark::Bad);
});
repo_verb!(bisect_skip, session, {
    act::bisect_mark(session, act::BisectMark::Skip);
});
repo_verb!(bisect_reset, session, {
    act::bisect_reset(session);
});

// ------------------------------------------------------------- undo/redo

repo_verb!(undo_last, session, {
    act::undo_last(session);
});
repo_verb!(redo_last, session, {
    act::redo_last(session);
});

// ------------------------------------------------------------------- table

const VERBS: &[Verb] = &[
    Verb {
        name: "files.stage",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to stage in",
        run: stage_or_unstage,
    },
    Verb {
        name: "files.stage-all",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to act on",
        run: stage_all,
    },
    Verb {
        name: "files.discard",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to discard from",
        run: discard_file,
    },
    Verb {
        name: "files.ignore",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no repository to ignore in",
        run: ignore_file,
    },
    Verb {
        name: "files.stash",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to park",
        run: stash_working_tree,
    },
    Verb {
        name: "files.stash-menu",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to park",
        run: stash_menu,
    },
    Verb {
        name: "files.stash-staged",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to park",
        run: stash_staged,
    },
    Verb {
        name: "files.stash-unstaged",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to park",
        run: stash_unstaged,
    },
    Verb {
        name: "files.stash-untracked",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to park",
        run: stash_untracked,
    },
    Verb {
        name: "files.stash-file",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to park",
        run: stash_file,
    },
    Verb {
        name: "files.reset-menu",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no repository to reset",
        run: upstream_reset_menu,
    },
    Verb {
        name: "files.reset-upstream-soft",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no repository to reset",
        run: reset_upstream_soft,
    },
    Verb {
        name: "files.reset-upstream-mixed",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no repository to reset",
        run: reset_upstream_mixed,
    },
    Verb {
        name: "files.reset-upstream-hard",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no repository to reset",
        run: reset_upstream_hard,
    },
    Verb {
        name: "files.nuke",
        needs: Capability::Files,
        gate: Gate::Always,
        fixture: "a fixture has no working tree to nuke",
        run: nuke_worktree,
    },
    Verb {
        name: "files.resolve-ours",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no repository to resolve in",
        run: resolve_ours,
    },
    Verb {
        name: "files.resolve-theirs",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no repository to resolve in",
        run: resolve_theirs,
    },
    Verb {
        name: "files.resolve-both",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no repository to resolve in",
        run: resolve_both,
    },
    Verb {
        name: "files.resolve-keep",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no repository to resolve in",
        run: resolve_keep,
    },
    Verb {
        name: "stashes.apply",
        needs: Capability::Stashes,
        gate: Gate::Always,
        fixture: "a fixture has no stash stack to act on",
        run: apply_stash,
    },
    Verb {
        name: "stashes.pop",
        needs: Capability::Stashes,
        gate: Gate::Always,
        fixture: "a fixture has no stash stack to act on",
        run: pop_stash,
    },
    Verb {
        name: "stashes.drop",
        needs: Capability::Stashes,
        gate: Gate::Always,
        fixture: "a fixture has no stash stack to act on",
        run: drop_stash,
    },
    Verb {
        name: "branches.checkout-previous",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no repository to check out in",
        run: checkout_previous,
    },
    Verb {
        name: "branches.force-checkout",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no repository to check out in",
        run: force_checkout,
    },
    Verb {
        name: "branches.fast-forward",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no repository to fast-forward in",
        run: fast_forward,
    },
    Verb {
        name: "branches.set-upstream",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no repository to track in",
        run: set_upstream,
    },
    Verb {
        name: "branches.unset-upstream",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no repository to untrack in",
        run: unset_upstream,
    },
    Verb {
        name: "branches.delete",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no branches to delete",
        run: delete_branch,
    },
    Verb {
        name: "branches.delete-remote",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no repository to delete from",
        run: delete_remote_branch,
    },
    Verb {
        name: "branches.merge",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no repository to merge into",
        run: merge_selected_run,
    },
    Verb {
        name: "branches.merge-squash",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no repository to merge into",
        run: merge_squash_run,
    },
    Verb {
        name: "commits.reset-menu",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to reset in",
        run: reset_menu,
    },
    Verb {
        name: "commits.reset-soft",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to reset in",
        run: reset_soft,
    },
    Verb {
        name: "commits.reset-mixed",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to reset in",
        run: reset_mixed,
    },
    Verb {
        name: "commits.reset-hard",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to reset in",
        run: reset_hard,
    },
    Verb {
        name: "commits.revert",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to revert in",
        run: revert_commit,
    },
    Verb {
        name: "commits.cherry-pick",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to cherry-pick in",
        run: cherry_pick_single,
    },
    Verb {
        name: "commits.checkout",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to check out in",
        run: checkout_commit,
    },
    Verb {
        name: "commits.copy",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to cherry-pick from",
        run: copy_commits,
    },
    Verb {
        name: "commits.paste",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to cherry-pick into",
        run: paste_commits,
    },
    Verb {
        name: "commits.clear-copies",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to cherry-pick from",
        run: clear_copies,
    },
    Verb {
        name: "commits.reset-author",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite in",
        run: reset_commit_author,
    },
    Verb {
        name: "commits.squash-up",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite",
        run: squash_up,
    },
    Verb {
        name: "commits.fixup-up",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite",
        run: fixup_up,
    },
    Verb {
        name: "commits.drop-commit",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite",
        run: drop_commit,
    },
    Verb {
        name: "commits.edit-commit",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite in",
        run: edit_commit,
    },
    Verb {
        name: "commits.apply-fixups",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite in",
        run: apply_fixups,
    },
    Verb {
        name: "commits.mark-base",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite in",
        run: mark_rebase_base,
    },
    Verb {
        name: "commits.move-up",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite in",
        run: move_up,
    },
    Verb {
        name: "commits.move-down",
        needs: Capability::History,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rewrite in",
        run: move_down,
    },
    Verb {
        name: "commits.rebase-onto",
        needs: Capability::Branches,
        gate: Gate::Always,
        fixture: "a fixture has no repository to rebase in",
        run: rebase_onto,
    },
    Verb {
        name: "operation.abort",
        needs: Capability::Repo,
        gate: Gate::AnyOperation,
        fixture: "a fixture has no repository to operate on",
        run: operation_abort,
    },
    Verb {
        name: "operation.continue",
        needs: Capability::Repo,
        gate: Gate::AnyOperation,
        fixture: "a fixture has no repository to operate on",
        run: operation_continue,
    },
    Verb {
        name: "operation.skip",
        needs: Capability::Repo,
        gate: Gate::SkipOperation,
        fixture: "a fixture has no repository to operate on",
        run: operation_skip,
    },
    Verb {
        name: "rebase.abort",
        needs: Capability::Repo,
        gate: Gate::Operation(Kind::Rebase),
        fixture: "a fixture has no repository to abort in",
        run: rebase_abort,
    },
    Verb {
        name: "rebase.continue",
        needs: Capability::Repo,
        gate: Gate::Operation(Kind::Rebase),
        fixture: "a fixture has no repository to continue in",
        run: rebase_continue,
    },
    Verb {
        name: "commits.cherry-pick-abort",
        needs: Capability::Repo,
        gate: Gate::Operation(Kind::CherryPick),
        fixture: "a fixture has no repository to abort in",
        run: cherry_pick_abort,
    },
    Verb {
        name: "commits.cherry-pick-continue",
        needs: Capability::Repo,
        gate: Gate::Operation(Kind::CherryPick),
        fixture: "a fixture has no repository to continue in",
        run: cherry_pick_continue,
    },
    Verb {
        name: "repo.push",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no repository to sync",
        run: sync_push,
    },
    Verb {
        name: "repo.pull",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no repository to sync",
        run: sync_pull,
    },
    Verb {
        name: "repo.fetch",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no repository to sync",
        run: sync_fetch,
    },
    Verb {
        name: "remotes.fetch",
        needs: Capability::Remotes,
        gate: Gate::Always,
        fixture: "a fixture has no repository to fetch into",
        run: remote_fetch,
    },
    Verb {
        name: "remotes.remove",
        needs: Capability::Remotes,
        gate: Gate::Always,
        fixture: "a fixture has no repository to remove a remote from",
        run: remote_remove,
    },
    Verb {
        name: "tags.checkout",
        needs: Capability::Tags,
        gate: Gate::Always,
        fixture: "a fixture has no repository to check out in",
        run: checkout_tag,
    },
    Verb {
        name: "tags.delete",
        needs: Capability::Tags,
        gate: Gate::Always,
        fixture: "a fixture has no repository to delete tags from",
        run: delete_tag,
    },
    Verb {
        name: "reflog.recover",
        needs: Capability::Reflog,
        gate: Gate::Always,
        fixture: "a fixture has no repository to recover in",
        run: recover_reflog,
    },
    Verb {
        name: "worktrees.remove",
        needs: Capability::Worktrees,
        gate: Gate::Always,
        fixture: "a fixture has no worktrees to remove",
        run: remove_worktree,
    },
    Verb {
        name: "commits.bisect-good",
        needs: Capability::Repo,
        gate: Gate::Bisecting,
        fixture: "a fixture has no history to bisect",
        run: bisect_good,
    },
    Verb {
        name: "commits.bisect-bad",
        needs: Capability::Repo,
        gate: Gate::Bisecting,
        fixture: "a fixture has no history to bisect",
        run: bisect_bad,
    },
    Verb {
        name: "commits.bisect-skip",
        needs: Capability::Repo,
        gate: Gate::Bisecting,
        fixture: "a fixture has no history to bisect",
        run: bisect_skip,
    },
    Verb {
        name: "commits.bisect-reset",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no history to bisect",
        run: bisect_reset,
    },
    Verb {
        name: "history.undo",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no history to undo",
        run: undo_last,
    },
    Verb {
        name: "history.redo",
        needs: Capability::Repo,
        gate: Gate::Always,
        fixture: "a fixture has no history to redo",
        run: redo_last,
    },
];

/// The capability a table verb needs, if `name` is a table verb.
///
/// Clients use this to refuse a verb off the pane its capability needs
/// before falling through to [`dispatch`].
pub fn capability(name: &str) -> Option<Capability> {
    VERBS
        .iter()
        .find(|verb| verb.name == name)
        .map(|verb| verb.needs)
}

/// Whether `session` has the capability a verb needs.
fn holds(session: &mut dyn Session, needs: Capability) -> bool {
    match needs {
        Capability::Repo => true,
        Capability::Files => session.as_files().is_some(),
        Capability::Branches => session.as_branches().is_some(),
        Capability::History => session.as_history().is_some(),
        Capability::Stashes => session.as_stashes().is_some(),
        Capability::Remotes => session.as_remotes().is_some(),
        Capability::Tags => session.as_tags().is_some(),
        Capability::Worktrees => session.as_worktrees().is_some(),
        Capability::Reflog => session.as_reflog().is_some(),
        Capability::Patch => session.as_patch().is_some(),
    }
}

/// What a dispatch did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dispatched {
    /// The name was in the table and its verb ran (or refused).
    Ran,
    /// The name is not a repository verb in the shared table.
    NotMine,
}

/// Runs a shared repository verb by command name, if the table owns it.
pub fn dispatch(session: &mut dyn Session, name: &str) -> Dispatched {
    let Some(verb) = VERBS.iter().find(|verb| verb.name == name) else {
        return Dispatched::NotMine;
    };
    if !holds(session, verb.needs) {
        session.say(format!("{name} is not supported here"));
        return Dispatched::Ran;
    }
    (verb.run)(session);
    Dispatched::Ran
}

/// Why a gate is closed, or `None` when it is open.
fn gate_reason(
    gate: Gate,
    operation: Option<Operation>,
    bisect: Option<&gitten_core::bisect::BisectState>,
) -> Option<String> {
    match gate {
        Gate::Always => None,
        Gate::AnyOperation => match operation {
            Some(_) => None,
            None => Some("no merge, rebase, cherry-pick or revert is in progress".into()),
        },
        Gate::SkipOperation => match operation {
            Some(op) if op.can_skip() => None,
            Some(op) => Some(format!(
                "skip belongs to a rebase; a {} is in progress",
                op.kind.word()
            )),
            None => Some("skip belongs to a rebase; none is in progress".into()),
        },
        Gate::Operation(kind) => match operation {
            Some(op) if op.kind == kind => None,
            Some(op) => Some(format!(
                "a {} is in progress, not a {}",
                op.kind.word(),
                kind.word()
            )),
            None => Some(format!("no {} is in progress", kind.word())),
        },
        Gate::Bisecting => match bisect {
            Some(_) => None,
            None => Some("no bisect is in progress".into()),
        },
    }
}

/// The shared-table slice of a client's [`Availability`].
///
/// A verb whose capability the client lacks is left out (unsupported in a
/// strict availability); one whose capability exists but has no repository
/// behind it — or whose gate is closed — is disabled with the sentence the
/// client's palette and press will both show.
pub fn available(session: &mut dyn Session, has_repo: bool) -> Availability {
    let mut a = Availability::strict();
    let operation = session.operation();
    let bisect = session.bisect();
    for verb in VERBS {
        if !holds(session, verb.needs) {
            continue;
        }
        if !has_repo {
            a.disabled(verb.name, verb.fixture);
            continue;
        }
        match gate_reason(verb.gate, operation, bisect.as_ref()) {
            Some(reason) => {
                a.disabled(verb.name, reason);
            }
            None => {
                a.available([verb.name]);
            }
        }
    }
    a
}

/// Copies every table verb's state from `from` into `into`.
///
/// Clients build their own availability for their own chrome and prompt
/// commands, then merge the shared table's states over it; names the table
/// does not own are untouched.
pub fn merge(into: &mut Availability, from: &Availability) {
    for verb in VERBS {
        match from.state(verb.name).clone() {
            Usable::Available => {
                into.available([verb.name]);
            }
            Usable::Disabled(reason) => {
                into.disabled(verb.name, reason);
            }
            Usable::Unsupported => {
                into.unsupported([verb.name]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::{
        BranchClient, Client, FileClient, HistoryClient, ReflogClient, RemoteClient, StashClient,
        TagClient, WorktreeClient,
    };
    use crate::jobs::Job;
    use gitten_core::clipboard::CherryClipboard;
    use gitten_core::refs::{RefName, ReflogEntry, StashId};
    use gitten_core::status::{PathBytes, Status};
    use gitten_core::Commit;
    use gitten_git::{Handle, Pair, Repo};
    use std::sync::Arc;

    struct Empty;
    impl Repo for Empty {
        fn log(&self, _: usize) -> gitten_git::Result<Vec<Commit>> {
            Ok(Vec::new())
        }
        fn pairs(&self, _: &str) -> gitten_git::Result<Vec<Pair>> {
            Ok(Vec::new())
        }
        fn status(&self) -> gitten_git::Result<Status> {
            Ok(Status::default())
        }
        fn describe(&self) -> String {
            "empty".into()
        }
    }

    struct Fake {
        repo: Option<Handle>,
        standing: Option<Operation>,
        bisect: Option<gitten_core::bisect::BisectState>,
        files: bool,
        branches: bool,
        history: bool,
        stashes: bool,
        target: Option<Target>,
        commit: Option<act::SelectedCommit>,
        said: Vec<String>,
        asked: Vec<String>,
        submitted: Vec<String>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                repo: Some(Arc::new(Empty)),
                standing: None,
                bisect: None,
                files: false,
                branches: false,
                history: false,
                stashes: false,
                target: None,
                commit: None,
                said: Vec::new(),
                asked: Vec::new(),
                submitted: Vec::new(),
            }
        }

        fn history(mut self) -> Self {
            self.history = true;
            self.commit = Some(act::SelectedCommit {
                sha: vec![b'a'; 40],
                short: "aaaaaaa".into(),
            });
            self
        }
    }

    impl Client for Fake {
        fn say(&mut self, message: String) {
            self.said.push(message);
        }
        fn ask(&mut self, question: String) {
            self.asked.push(question);
        }
        fn repo(&self) -> Option<Handle> {
            self.repo.clone()
        }
        fn submit(&mut self, job: Box<dyn Job>) -> bool {
            self.submitted.push(job.name().to_string());
            true
        }
        fn operation(&self) -> Option<Operation> {
            self.standing
        }
        fn bisect(&self) -> Option<gitten_core::bisect::BisectState> {
            self.bisect.clone()
        }
    }

    impl BranchClient for Fake {
        fn branch_target(&self) -> Option<Target> {
            self.target.clone()
        }
        fn confirm_or_arm_branch(&mut self, _: &Target) -> bool {
            false
        }
    }

    impl FileClient for Fake {
        fn selected_file(&self) -> Option<act::SelectedFile> {
            None
        }
        fn cursor_section(&self) -> Option<act::FileSection> {
            None
        }
        fn paths_in(&self, _: act::FileSection) -> Vec<PathBytes> {
            Vec::new()
        }
        fn confirm_or_arm_file(&mut self, _: &act::SelectedFile) -> bool {
            false
        }
    }

    impl StashClient for Fake {
        fn selected_stash(&self) -> Option<StashId> {
            None
        }
        fn confirm_or_arm_stash(&mut self, _: &StashId) -> bool {
            false
        }
    }

    impl RemoteClient for Fake {
        fn remote_target(&self) -> Option<RefName> {
            None
        }
        fn confirm_or_arm_remote(&mut self, _: &RefName) -> bool {
            false
        }
    }

    impl TagClient for Fake {
        fn tag_target(&self) -> Option<RefName> {
            None
        }
        fn confirm_or_arm_tag(&mut self, _: &RefName) -> bool {
            false
        }
    }

    impl WorktreeClient for Fake {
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

    impl ReflogClient for Fake {
        fn reflog_target(&self) -> Option<ReflogEntry> {
            None
        }
        fn confirm_or_arm_reflog(&mut self, _: &str) -> bool {
            false
        }
    }

    impl HistoryClient for Fake {
        fn commit_target(&self) -> Option<act::SelectedCommit> {
            self.commit.clone()
        }
        fn confirm_or_arm_commit(&mut self, _: &str, _: &act::SelectedCommit) -> bool {
            false
        }
        fn history_window(&self) -> Option<(&[Commit], usize)> {
            None
        }
        fn clipboard(&mut self) -> &mut CherryClipboard {
            unimplemented!("the dispatch test never copies")
        }
        fn head_sha(&self) -> Option<Vec<u8>> {
            None
        }
        fn mark_rebase_base(&mut self, _: Option<act::SelectedCommit>) {}
    }

    impl Session for Fake {
        fn as_files(&mut self) -> Option<&mut dyn FileClient> {
            self.files.then_some(self)
        }
        fn as_branches(&mut self) -> Option<&mut dyn BranchClient> {
            self.branches.then_some(self)
        }
        fn as_history(&mut self) -> Option<&mut dyn HistoryClient> {
            self.history.then_some(self)
        }
        fn as_stashes(&mut self) -> Option<&mut dyn StashClient> {
            self.stashes.then_some(self)
        }
    }

    #[test]
    fn dispatch_routes_a_name_to_its_shared_action() {
        let mut fake = Fake::new().history();
        assert_eq!(dispatch(&mut fake, "commits.reset-soft"), Dispatched::Ran);
        assert!(
            fake.asked.iter().any(|q| q.contains("reset --soft")),
            "{:?}",
            fake.asked
        );
        assert_eq!(dispatch(&mut fake, "not.a.command"), Dispatched::NotMine);
    }

    #[test]
    fn a_client_without_a_capability_has_the_verbs_absent() {
        let mut fake = Fake::new();
        fake.files = true;
        let a = available(&mut fake, true);
        assert_eq!(
            a.state("files.stage"),
            &Usable::Available,
            "the files capability makes files.stage runnable"
        );
        assert_eq!(
            a.state("commits.reset-soft"),
            &Usable::Unsupported,
            "history verbs are absent without the history capability"
        );
    }

    #[test]
    fn a_fixture_disables_a_present_capability_with_its_reason() {
        let mut fake = Fake::new().history();
        let a = available(&mut fake, false);
        assert_eq!(
            a.state("commits.revert"),
            &Usable::Disabled("a fixture has no repository to revert in".into())
        );
    }

    #[test]
    fn a_standing_rebase_refuses_reset_through_history_repo() {
        let mut fake = Fake::new().history();
        fake.standing = Some(Operation {
            kind: Kind::Rebase,
            conflicts: 0,
            steps: None,
        });
        assert_eq!(dispatch(&mut fake, "commits.reset-hard"), Dispatched::Ran);
        assert!(
            fake.said
                .iter()
                .any(|s| s
                    == "commits.reset-hard waits for the standing rebase — abort it or finish it first"),
            "{:?}",
            fake.said
        );
        assert!(fake.submitted.is_empty());
    }

    #[test]
    fn the_lifecycle_and_bisect_gates_name_the_standing_state() {
        let mut fake = Fake::new();
        let a = available(&mut fake, true);
        assert_eq!(
            a.state("operation.abort"),
            &Usable::Disabled("no merge, rebase, cherry-pick or revert is in progress".into())
        );
        assert_eq!(
            a.state("operation.skip"),
            &Usable::Disabled("skip belongs to a rebase; none is in progress".into())
        );
        assert_eq!(
            a.state("rebase.abort"),
            &Usable::Disabled("no rebase is in progress".into())
        );
        assert_eq!(
            a.state("commits.bisect-good"),
            &Usable::Disabled("no bisect is in progress".into())
        );

        fake.standing = Some(Operation {
            kind: Kind::Merge,
            conflicts: 1,
            steps: None,
        });
        let a = available(&mut fake, true);
        assert_eq!(a.state("operation.abort"), &Usable::Available);
        assert_eq!(
            a.state("operation.skip"),
            &Usable::Disabled("skip belongs to a rebase; a merge is in progress".into())
        );
        assert_eq!(
            a.state("rebase.continue"),
            &Usable::Disabled("a merge is in progress, not a rebase".into())
        );
        assert_eq!(
            a.state("commits.cherry-pick-abort"),
            &Usable::Disabled("a merge is in progress, not a cherry-pick".into())
        );

        fake.standing = None;
        fake.bisect = Some(gitten_core::bisect::BisectState {
            current: "abc".into(),
            original: "main".into(),
            goods: Vec::new(),
        });
        let a = available(&mut fake, true);
        assert_eq!(a.state("commits.bisect-good"), &Usable::Available);
        assert_eq!(a.state("commits.bisect-reset"), &Usable::Available);
    }

    #[test]
    fn every_table_name_is_a_registered_command() {
        let registry = gitten_core::command::Commands::builtin();
        for verb in VERBS {
            assert!(
                registry.get(verb.name).is_some(),
                "{} is in the dispatch table but not the command registry",
                verb.name
            );
        }
    }
}
