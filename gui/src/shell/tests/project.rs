use super::*;

fn args(line: &str) -> Vec<String> {
    line.split_whitespace().map(String::from).collect()
}

#[test]
fn a_bare_launch_names_its_view_and_nothing_else() {
    // What `open /Applications/gitten.app` arrives as: no arguments, and no
    // source beyond the default. Only this shape gets the recent-then-picker
    // treatment; everything a user actually typed fails as it always has.
    assert_eq!(bare_launch_view(&args("")), Some(View::Commits));
    assert_eq!(bare_launch_view(&args("commits")), Some(View::Commits));
    assert_eq!(bare_launch_view(&args("diff")), Some(View::Diff));
    assert_eq!(bare_launch_view(&args("diff . HEAD~2..HEAD")), None);
    assert_eq!(bare_launch_view(&args("commits /tmp")), None);
    assert_eq!(bare_launch_view(&args("diff --fixtures")), None);
    assert_eq!(bare_launch_view(&args("diff --patch foo.diff")), None);
    assert_eq!(bare_launch_view(&args("--help")), None);
    assert_eq!(bare_launch_view(&args("config")), None);
    assert_eq!(bare_launch_view(&args("bogus")), None);
}

#[test]
fn no_history_means_no_recent_to_open() {
    assert!(open_recent(View::Commits, &[]).is_none());
}

#[test]
fn stale_recents_open_nothing() {
    assert!(open_recent(View::Commits, &[PathBuf::from("/nonexistent-gitten-repo")]).is_none());
}

#[test]
fn a_bare_launch_returns_the_latest_recent_that_still_opens() {
    // The workspace root is a repository with history — the same assumption
    // `gitten-app`'s own startup test makes — so it stands in for a recent
    // entry that survived, behind one that did not.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the shell lives one level below the workspace root")
        .to_path_buf();
    let stale = PathBuf::from("/nonexistent-gitten-repo");
    let started = open_recent(View::Commits, &[stale, root.clone()])
        .expect("the workspace root is a repository");
    assert_eq!(started.view, View::Commits);
    match started.source {
        Source::Repo { path, .. } => assert_eq!(path, root),
        other => panic!("a repo source opens a repo, got {other:?}"),
    }
    // The requested view rides along — but only a dirty checkout can prove
    // it, because a working-tree `diff` startup rejects a clean tree ("no
    // changes") while `commits` opens anywhere with history. The workspace
    // root is clean on CI and dirty on a developer's machine, so a scratch
    // repository with a real edit is the hermetic stand-in.
    let dirty = scratch_repo("bare-diff", true);
    let started = open_recent(View::Diff, std::slice::from_ref(&dirty))
        .expect("a dirty repository has a diff");
    assert_eq!(started.view, View::Diff);
    match started.source {
        Source::Repo { path, .. } => assert_eq!(path, dirty),
        other => panic!("a repo source opens a repo, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dirty);
}

#[test]
fn a_bare_diff_launch_on_a_clean_checkout_falls_back_to_the_graph() {
    // A clean checkout is still a repository: skipping it would land a
    // bare `diff` relaunch on the picker despite valid history.
    let clean = scratch_repo("bare-diff-clean", false);
    let started = open_recent(View::Diff, std::slice::from_ref(&clean))
        .expect("a clean repository still opens");
    assert_eq!(
        started.view,
        View::Commits,
        "the graph is the honest fallback for an empty working tree"
    );
    let _ = std::fs::remove_dir_all(&clean);
    assert!(open_recent(View::Diff, &[PathBuf::from("/nonexistent-gitten-repo")]).is_none());
}

/// A throwaway repository with one commit — dirty when asked — so a
/// working-tree `diff` has something deterministic to open regardless of
/// whether the enclosing checkout is clean (CI) or dirty (a laptop).
fn scratch_repo(name: &str, dirty: bool) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gitten-gui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temp dir");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "."]);
    git(&["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("f.txt"), "one\n").expect("wrote the file");
    git(&["add", "f.txt"]);
    git(&["commit", "-qm", "x"]);
    if dirty {
        std::fs::write(dir.join("f.txt"), "one\ntwo\n").expect("dirtied the worktree");
    }
    dir
}

/// The design's whole arrangement: stack, diff — two regions side by
#[gpui::test]
fn browsing_from_a_fixture_says_so_and_opens_no_panel(cx: &mut TestAppContext) {
    // No repository behind the view: the file picker is never reached —
    // the refusal below runs before any platform call — so this needs
    // no panel stub and asserts the honest `None`, not the dialog.
    let bare = shell(None, cx);
    bare.update(cx, |shell, cx| shell.run_command("project.browse", cx));
    bare.read_with(cx, |shell, _| {
        assert!(shell.notice.is_some(), "a fixture went unsaid");
        assert!(shell.open.is_none(), "refusing to browse left a menu open");
    });
}
