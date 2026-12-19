use super::*;

/// A binary file in the rail gives the centre the blob pane, through the
/// real wiring: the preview lane's own job, the shell's own choice of
/// body, and the pane's own store. A text file keeps the rows.
#[gpui::test]
fn a_binary_file_gives_the_centre_a_blob_pane(cx: &mut TestAppContext) {
    use gitten_core::blob::{Blob, Pair as BlobPair, Side};

    // A PNG's opening bytes: binary to every read in acquisition, and a
    // kind the pane can draw.
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&[0u8; 64]);

    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: gitten_core::status::PathBytes::from("pic.png"),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    // A real window, because half of this test is what the *centre* draws:
    // the shell's choice of body, not the pane's own state.
    let (shell, repo, mut cx) = rail_window(cx, tree);
    // The read the preview makes — one binary file, which is the shape a
    // diff cannot draw.
    *repo.unstaged.lock().unwrap() = vec![Pair {
        path: "pic.png".into(),
        old_path: None,
        status: 'M',
        old: Vec::new(),
        new: Vec::new(),
        old_oid: None,
        new_oid: Some("beef".into()),
        old_final_newline: true,
        new_final_newline: true,
        binary: true,
    }];
    // And the bytes behind it.
    *repo.blob.lock().unwrap() = BlobPair {
        old: Side::Absent,
        new: Side::Held(Blob::new(None, png.clone().into())),
    };

    shell.update(&mut cx, |shell, cx| shell.sync_workspace_preview(cx));
    cx.run_until_parked();

    assert!(
        shell.read_with(&cx, |shell, cx| shell
            .workspace
            .blob
            .as_ref()
            .is_some_and(|blob| blob.read(cx).is_showing())),
        "a binary file's preview did not reach the blob pane"
    );
    assert!(
        cx.debug_bounds("blob-pane").is_some(),
        "the pane was built and never drawn in the centre"
    );

    // A text file is a diff, and the blob pane steps out of the way.
    *repo.unstaged.lock().unwrap() = vec![Pair {
        path: "pic.png".into(),
        old_path: None,
        status: 'M',
        old: vec!["one".into()],
        new: vec!["two".into()],
        old_oid: None,
        new_oid: None,
        old_final_newline: true,
        new_final_newline: true,
        binary: false,
    }];
    shell.update(&mut cx, |shell, cx| {
        // A new key, so the preview schedules rather than comparing equal.
        shell.workspace.last = None;
        shell.sync_workspace_preview(cx);
    });
    cx.run_until_parked();
    assert!(
        shell.read_with(&cx, |shell, cx| shell
            .workspace
            .blob
            .as_ref()
            .is_none_or(|blob| !blob.read(cx).is_showing())),
        "a text diff still drew the blob pane"
    );
    assert!(
        cx.debug_bounds("blob-pane").is_none(),
        "the blob pane is still in the centre over a text diff"
    );
}

/// A `.md` file reaching the workspace centre goes through the *rendered*
/// presentation and not the built-in: the markers are off the text the rows
/// copy, a link is down to its text, and a table is a grid. The one thing a
/// screenshot cannot answer — a diff that is the source with the prose
/// colours on looks like a rendered one at a glance, and the two are told
/// apart by the bytes and not by the picture.
#[gpui::test]
fn a_markdown_file_reaches_the_centre_as_a_rendered_document(cx: &mut TestAppContext) {
    const OLD: &str = "\
# gitten

A paragraph with **bold** and [a link](https://example.com/x).

- a bullet
- second bullet

| stage | cost |
|---|---|
| parse | 466 ms |
";
    const NEW: &str = "\
# gitten

A paragraph with **bolder** and [a link](https://example.com/y).

- a bullet
- second bullet, edited

| stage | cost |
|---|---|
| parse | 466 ms |
";

    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: gitten_core::status::PathBytes::from("README.md"),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, repo, mut cx) = rail_window(cx, tree);
    *repo.unstaged.lock().unwrap() = vec![Pair {
        path: "README.md".into(),
        old_path: None,
        status: 'M',
        old: OLD.lines().map(Arc::<str>::from).collect(),
        new: NEW.lines().map(Arc::<str>::from).collect(),
        old_oid: None,
        new_oid: None,
        old_final_newline: true,
        new_final_newline: true,
        binary: false,
    }];

    shell.update(&mut cx, |shell, cx| shell.sync_workspace_preview(cx));
    cx.run_until_parked();

    let (load, text) = shell.update(&mut cx, |shell, cx| {
        let center = shell.workspace.center.clone().expect("the centre exists");
        let load = center.read(cx).load.clone();
        let text = center.update(cx, |d, cx| {
            d.select_all(cx);
            d.selection()
        });
        (load, text)
    });

    assert!(
        load.contains("markdown"),
        "the centre did not lay the file out as markdown: {load:?}"
    );
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines.contains(&"gitten"),
        "the heading's hashes were not removed: {lines:?}"
    );
    assert!(
        !text.contains("## ") && !text.contains("# "),
        "a heading marker survived: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.trim_start().starts_with("a bullet")),
        "the bullet's marker was not removed: {lines:?}"
    );
    assert!(!text.contains("https://"), "a link kept its url: {lines:?}");
    assert!(
        text.contains('│'),
        "the table is still pipes and dashes: {lines:?}"
    );
}

/// The document pane through the **real** path: the files cursor's file,
/// the preview lane's own job, and the shell's own choice of body.
///
/// A `.md` file nobody asked about is a diff — the rows are what a diff
/// pane is for — and the key swaps the centre for the file laid out as a
/// document, reading it on the same thread the diff came in on. The key
/// again gives the centre back to the rows.
#[gpui::test]
fn a_markdown_file_gives_the_centre_a_document_when_it_is_asked_for(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: gitten_core::status::PathBytes::from("README.md"),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, repo, _handle) = tree_shell(cx, tree);
    // The diff read and the whole-file read answer from the same fake, so
    // the document is laid out from the file the diff was taken of.
    *repo.unstaged.lock().unwrap() = vec![Pair {
        path: "README.md".into(),
        old_path: None,
        status: 'M',
        old: vec![Arc::from("# Title")],
        new: vec![Arc::from("# Title"), Arc::from(""), Arc::from("- a bullet")],
        old_oid: None,
        new_oid: None,
        old_final_newline: true,
        new_final_newline: true,
        binary: false,
    }];
    *repo.lines.lock().unwrap() =
        vec![Arc::from("# Title"), Arc::from(""), Arc::from("- a bullet")];

    // The centre is the diff until somebody asks for the document.
    shell.update(cx, |shell, cx| shell.sync_workspace_preview(cx));
    cx.run_until_parked();
    assert!(
        shell.read_with(cx, |shell, cx| shell
            .workspace
            .document
            .as_ref()
            .is_none_or(|pane| !pane.read(cx).is_showing())),
        "the centre opened on a document nobody asked for"
    );

    // `m`, through the door the keyboard reaches — and the load the key
    // schedules is the preview lane's, not a second one.
    shell.update(cx, |shell, cx| shell.run_command("document.flip", cx));
    cx.run_until_parked();
    assert!(
        shell.read_with(cx, |shell, cx| shell
            .workspace
            .document
            .as_ref()
            .is_some_and(|pane| pane.read(cx).is_showing())),
        "flipping a markdown file did not reach the document pane"
    );
    assert!(
        shell.read_with(cx, |shell, _| shell.workspace.document_wanted),
        "the pane is showing and the choice was not recorded"
    );
    // And the key again, which stands the pane down immediately rather
    // than waiting for a load nobody needs.
    shell.update(cx, |shell, cx| shell.run_command("document.flip", cx));
    cx.run_until_parked();
    assert!(
        shell.read_with(cx, |shell, cx| shell
            .workspace
            .document
            .as_ref()
            .is_none_or(|pane| !pane.read(cx).is_showing())),
        "the document stayed in the centre"
    );
}

/// A file with no document to draw is a sentence and not a mode: the key
/// says so and changes nothing, which is the difference between a key that
/// did not work and a key that should not have.
#[gpui::test]
fn flipping_a_file_with_no_document_says_so(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: gitten_core::status::PathBytes::from("one.rs"),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, _handle) = tree_shell(cx, tree);
    shell.update(cx, |shell, cx| shell.run_command("document.flip", cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(
            shell.notice.is_some(),
            "a file with no document flipped in silence"
        );
        assert!(
            !shell.workspace.document_wanted,
            "the centre was given to a document that does not exist"
        );
    });
}
