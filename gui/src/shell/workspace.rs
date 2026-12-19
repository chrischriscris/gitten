use super::*;

impl DevShell {
    /// The draft store's key for this window: the repository path, so
    /// switching repositories restores each one's unsent words rather than
    /// leaking them across. `None` over a fixture, which has no drafts.
    pub(crate) fn draft_key(&self) -> Option<String> {
        self.repo
            .as_ref()
            .map(|(path, _)| path.to_string_lossy().into_owned())
    }

    /// File the inspector fields' current words into the current
    /// repository's draft. Called before every read that crosses a
    /// boundary — opening the dialog, submitting, leaving the workspace,
    /// refilling for another repository — so the store is current wherever
    /// the fields themselves survive. The fields' own `Edited`
    /// subscriptions keep it current between these points; this is the
    /// backstop for transitions.
    pub(crate) fn sync_fields_to_draft(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.draft_key() else {
            return;
        };
        let summary = self
            .workspace
            .summary
            .as_ref()
            .map(|field| field.read(cx).value().to_string());
        let description = self
            .workspace
            .description
            .as_ref()
            .map(|field| field.read(cx).value().to_string());
        if summary.is_none() && description.is_none() {
            return;
        }
        let draft = self.drafts.entry(key).or_default();
        if let Some(text) = summary {
            draft.summary = text;
        }
        if let Some(text) = description {
            draft.description = text;
        }
    }

    /// The inspector's two fields, built once and refilled per repository:
    /// Summary single-line, Description multiline, both mirrored into the
    /// draft store on every edit. Called from the workspace composition, so
    /// a repository switch refills rather than leaks — the leaving words
    /// are filed first, then both fields take the new repository's draft.
    pub(crate) fn ensure_inspector_fields(&mut self, cx: &mut Context<Self>) {
        let key = self.draft_key();
        if self.workspace.summary.is_some() && self.workspace.fields_key == key {
            return;
        }
        self.sync_fields_to_draft(cx);
        let draft = key
            .as_ref()
            .and_then(|key| self.drafts.get(key))
            .cloned()
            .unwrap_or_default();
        if self.workspace.summary.is_none() {
            let summary = cx.new(|cx| {
                let mut field = input::Input::new("", "Commit summary", "", cx);
                field.set_embedded();
                field
            });
            let description = cx.new(|cx| {
                let mut field = input::Input::new("", "Description (optional)", "", cx);
                field.set_multiline(true);
                field.set_embedded();
                field
            });
            let mut subs = Vec::new();
            subs.push(
                cx.subscribe(&summary, |this: &mut Self, _, event: &input::Event, cx| {
                    if let input::Event::Edited(text) = event {
                        if let Some(key) = this.draft_key() {
                            this.drafts.entry(key).or_default().summary = text.clone();
                            cx.notify();
                        }
                    }
                }),
            );
            subs.push(cx.subscribe(
                &description,
                |this: &mut Self, _, event: &input::Event, cx| {
                    if let input::Event::Edited(text) = event {
                        if let Some(key) = this.draft_key() {
                            this.drafts.entry(key).or_default().description = text.clone();
                            cx.notify();
                        }
                    }
                },
            ));
            self.workspace.field_subs = subs;
            self.workspace.summary = Some(summary);
            self.workspace.description = Some(description);
        }
        // `set_text` emits nothing — the draft already holds these words —
        // so refilling never writes back into the store it just read.
        if let Some(field) = self.workspace.summary.clone() {
            field.update(cx, |field, cx| field.set_text(draft.summary.clone(), cx));
        }
        if let Some(field) = self.workspace.description.clone() {
            field.update(cx, |field, cx| {
                field.set_text(draft.description.clone(), cx)
            });
        }
        self.workspace.fields_key = key;
    }

    /// The status bar's fixed leading segments — sync recency, remote,
    /// staging count — spelled from loaded state, never a git call. The
    /// memo holds the inputs beside the spelling: stamps, staged total,
    /// remote, branch label. Anything moves and the three re-spell;
    /// otherwise the frame clones three refcounts.
    pub(crate) fn status_leading(&self, cx: &mut Context<Self>) -> Vec<SharedString> {
        let staged: u32 = match self.panes.get("files") {
            Some(Screen::Files { view, .. }) => view
                .read(cx)
                .counts()
                .values()
                .map(|(staged, _)| staged)
                .sum(),
            _ => 0,
        };
        let head = self.panes.get("branches").and_then(|screen| {
            let Screen::Branches { view, .. } = screen else {
                return None;
            };
            view.read(cx).head_info()
        });
        // No upstream, no remote to name: the em-dash says unknowable,
        // the way the Push button's does. A remotes read per frame is
        // what a second git call would cost, and the bar is not worth one.
        let remote = head
            .as_ref()
            .and_then(|info| info.remote.clone())
            .unwrap_or_else(|| "\u{2014}".into());
        let branch = head.as_ref().map(|info| info.label.clone());
        let key = (
            self.last_fetch,
            self.last_push,
            staged,
            remote.clone(),
            branch.clone(),
        );
        if let Some((ref memo_key, ref spelled)) = *self.status_memo.borrow() {
            if *memo_key == key {
                return spelled.clone();
            }
        }
        let spelled = vec![
            sync_text(self.last_fetch, self.last_push, Instant::now()),
            remote,
            staging_text(staged),
        ];
        *self.status_memo.borrow_mut() = Some((key, spelled.clone()));
        spelled
    }

    /// The inspector's staged truth, straight off the files pane's refresh:
    /// staged files with their `(staged, total)` hunk counts, plus the
    /// staged-hunk total the Commit gate reads. No side is re-read here —
    /// the composition calls this once per frame and the numbers arrive
    /// spelled per refresh.
    pub(crate) fn files_staged(
        &self,
        cx: &mut Context<Self>,
    ) -> (Vec<views::files::StagedFile>, u32) {
        let Some(screen) = self.panes.get("files").cloned() else {
            return (Vec::new(), 0);
        };
        let Screen::Files { view, .. } = screen else {
            return (Vec::new(), 0);
        };
        let view = view.read(cx);
        (view.staged_summary(), view.staged_hunks())
    }

    /// Who HEAD is, for the confirm dialog's branch line: the branches
    /// pane's own spelling — a branch name or `detached · <sha>` — or an
    /// honest absence when the pane never loaded, which the dialog says as
    /// "no branch loaded" rather than inventing one.
    pub(crate) fn head_label(&self, cx: &mut Context<Self>) -> Option<SharedString> {
        let screen = self.panes.get("branches").cloned()?;
        let Screen::Branches { view, .. } = screen else {
            return None;
        };
        view.read(cx).head_info().map(|info| info.label)
    }

    /// Keeps the platform's titlebar level with what the window is showing.
    ///
    /// A title is handed to the platform once, when the window opens, and a
    /// deferred launch opens before it knows what it is looking at —
    /// [`STARTUP_LOADING`] is the honest word at that moment and a
    /// permanent lie from the wave's landing onwards. So the window
    /// re-spells its own title from the repository and HEAD, which is what
    /// a window list is being asked when several of these are open.
    ///
    /// A launch with no repository behind it — a `.diff` fixture, a patch —
    /// keeps the title it opened with: the path is the only thing this
    /// could say, and there is none.
    pub(crate) fn sync_window_title(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, _)) = self.repo.as_ref() else {
            return;
        };
        let head = self.head_label(cx);
        if self
            .os_title
            .borrow()
            .as_ref()
            .is_some_and(|(p, h)| p == path && *h == head)
        {
            return;
        }
        let (_, name) = repo_title(path, home());
        let label = match &head {
            Some(head) => format!("{name} \u{00b7} {head}"),
            None => name,
        };
        let view = View::parse(self.which).unwrap_or(View::Commits);
        window.set_window_title(&started_title(view, &label));
        *self.os_title.borrow_mut() = Some((path.clone(), head));
    }

    /// Which inspector field holds the keyboard, if one does: `false` for
    /// Summary, `true` for Description. The prompt path keeps its promise
    /// about where the keyboard is by slot; the embedded fields keep it by
    /// focus, compared here against the window's focused handle.
    pub(crate) fn workspace_field_focused(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let focused = window.focused(cx)?;
        for (entity, is_description) in [
            (&self.workspace.summary, false),
            (&self.workspace.description, true),
        ] {
            if let Some(field) = entity {
                if field.read(cx).focus_handle() == focused {
                    return Some(is_description);
                }
            }
        }
        None
    }

    pub(crate) fn enter_workspace(&mut self, cx: &mut Context<Self>) {
        self.workspace.destination = views::workspace::Destination::Changes;
        self.workspace_center(cx);
        // A launch whose centre is its own diff keeps the keyboard on it:
        // `diff <repo> <revspec>` made its pick on the command line, so the
        // files pane has not chosen what the centre shows.
        if self.panes.position("files").is_some() && !self.workspace.launch.held() {
            // The rail is the files pane's home — collapsed, the centre is
            // the honest place to land: the pane is still one `files.focus`
            // away, where it stands as the panel over a destination that has
            // no slot for it.
            if self.workspace.sidebar_collapsed {
                self.set_spot(Spot::Main, cx);
            } else {
                self.focus_named("files", cx);
            }
        }
        self.sync_workspace_preview(cx);
    }

    /// `workspace.history`: the History destination — the branch timeline
    /// beside the selected commit's diff, inside the same workspace. The
    /// commits pane takes the keyboard and the one diff view is re-aimed at
    /// the commit under its cursor, so the timeline and the detail cannot
    /// disagree about which commit is selected.
    pub(crate) fn enter_history(&mut self, cx: &mut Context<Self>) {
        self.workspace.destination = views::workspace::Destination::History;
        if self.panes.position("commits").is_some() {
            // The timeline is the commits pane's home — collapsed, the
            // detail keeps the keyboard rather than stranding it on a list
            // no rail draws.
            if self.workspace.timeline_collapsed {
                self.set_spot(Spot::Main, cx);
            } else {
                self.focus_named("commits", cx);
            }
        }
        self.sync_main_diff(cx);
        cx.notify();
    }

    /// `workspace.toggle-sidebar`: the left rail's one flag, shared by both
    /// destinations — a reader who wants it gone wants it gone, not once per
    /// view. The title strip keeps the button that brings it back, so the
    /// rail is the only thing hiding it costs.
    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let was_drawn = self.pane_drawn(self.panes.focused_name());
        self.workspace.sidebar_collapsed = !self.workspace.sidebar_collapsed;
        self.settle_rail_focus(was_drawn, cx);
    }

    /// `workspace.toggle-inspector`: the Changes rail the composer lives in.
    /// History never draws it, so the flag applies on the next entry — a
    /// toggle there is a preference, not an error.
    pub(crate) fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        let was_drawn = self.pane_drawn(self.panes.focused_name());
        self.workspace.inspector_collapsed = !self.workspace.inspector_collapsed;
        if self.workspace.inspector_collapsed {
            // The composer fields stay mounted for the slide — clipped, not
            // gone — so a field holding the keyboard still holds a live
            // handle in the tree. Clear the record: a field in a rail nobody
            // sees must not keep the keystrokes.
            self.reclaim_focus();
        }
        self.settle_rail_focus(was_drawn, cx);
    }

    /// `workspace.toggle-timeline`: the branch timeline — the commits pane's
    /// projection in History — gone, so the commit's detail takes the whole
    /// width. Changes never draws it; the flag applies on the next entry.
    pub(crate) fn toggle_timeline(&mut self, cx: &mut Context<Self>) {
        let was_drawn = self.pane_drawn(self.panes.focused_name());
        self.workspace.timeline_collapsed = !self.workspace.timeline_collapsed;
        self.settle_rail_focus(was_drawn, cx);
    }

    /// The rail toggles' shared tail: the keyboard cannot stay on a pane
    /// whose draw slot just left, so it lands on the diff — the one region
    /// every destination paints. Only a pane the rail was drawing a moment
    /// ago is stranded: a panel already standing is the panel's business,
    /// and expanding a rail never moves the keyboard at all — the pane's own
    /// click or `focus` command is the way back in.
    pub(crate) fn settle_rail_focus(&mut self, was_drawn: bool, cx: &mut Context<Self>) {
        if was_drawn && self.spot == Spot::List && !self.pane_drawn(self.panes.focused_name()) {
            self.set_spot(Spot::Main, cx);
        }
        cx.notify();
    }

    /// The workspace's center diff, built once on first entry and re-aimed
    /// per selection — never rebuilt, which is what keeps its scroll state
    /// and presentation across files, the same promise the main view keeps
    /// across commits.
    pub(crate) fn workspace_center(&mut self, cx: &mut Context<Self>) -> Entity<views::diff::Diff> {
        if let Some(center) = self.workspace.center.clone() {
            return center;
        }
        let host = config::host(cx);
        let center = cx.new(|cx| views::diff::Diff::new(Vec::new(), host.clone(), cx));
        let weak = cx.entity().downgrade();
        let split = self.workspace.split_fraction;
        center.update(cx, |v, cx| {
            v.set_divider(split, &host, cx);
            v.set_focused(self.spot == Spot::Main);
            v.hunk_action = Some(Rc::new(move |row, cx| {
                _ = weak.update(cx, |this, cx| {
                    let address = this
                        .workspace
                        .center
                        .as_ref()
                        .and_then(|center| center.read(cx).hunk_for_row(row));
                    if let Some((path, hunk)) = address {
                        this.workspace_stage_hunk(path, hunk, cx);
                    }
                });
            }));
        });
        self.workspace.center = Some(center.clone());
        center
    }

    /// `blob.flip`: the other side of the picture the centre is showing.
    ///
    /// A no-op with nothing to flip — a text diff, or a file that was only
    /// added — because a pane that swapped to an empty side would be a key
    /// that made the window worse.
    pub(crate) fn flip_blob(&mut self, cx: &mut Context<Self>) {
        let Some(blob) = self.workspace.blob.clone() else {
            return;
        };
        blob.update(cx, |blob, cx| {
            if blob.flip() {
                cx.notify();
            }
        });
    }

    /// `document.flip`: the centre between the file's diff and the file's
    /// rendered document.
    ///
    /// The choice is the reader's, so it survives a file the pane cannot draw —
    /// a `.rs`, a patch, a selection that vanished. Asking for a document for
    /// one of those is a sentence in the band rather than a mode that quietly
    /// did nothing, which is the difference between a key that did not work and
    /// a key that should not have.
    pub(crate) fn flip_document(&mut self, cx: &mut Context<Self>) {
        let wanted = !self.workspace.document_wanted;
        if wanted && !self.cursor_is_markdown(cx) {
            self.set_notice("no document to show for this file".to_string());
            return;
        }
        self.workspace.document_wanted = wanted;
        match wanted {
            // A new key, so the preview re-runs rather than comparing equal:
            // the document is read by the same job the diff is, on the same
            // thread, and the diff is already in hand.
            true => {
                self.workspace.last = None;
                self.sync_workspace_preview(cx);
            }
            // Standing down is immediate: the rows are already loaded, and a
            // pane left holding the last file's document would draw it over
            // the selection that replaced it.
            false => {
                if let Some(pane) = self.workspace.document.clone() {
                    pane.update(cx, |pane, cx| {
                        pane.clear();
                        cx.notify();
                    });
                }
            }
        }
        cx.notify();
    }

    /// Whether the file under the files pane's cursor is one a document pane
    /// can draw — asked of the presentation that would render it, so the two
    /// cannot disagree about which files are markdown.
    pub(crate) fn cursor_is_markdown(&self, cx: &Context<Self>) -> bool {
        let Some(Screen::Files { view, .. }) = self.panes.get("files") else {
            return false;
        };
        view.read(cx)
            .current_file()
            .is_some_and(|f| views::markdown::claims(&f.path_text))
    }

    /// `workspace.preview`: re-aim the center at the files cursor — the
    /// workspace's answer to [`DevShell::sync_main_diff`], called from the
    /// same two places: the tail of every command and the landing of every
    /// refresh wave. The no-op path is one read of the current row plus a
    /// key compare; a schedule is one side read plus one prepare on the
    /// executor, landing through the request guard.
    ///
    /// The key names section, path *and* the files pane's refresh
    /// generation: a staging write's wave re-lands the same selection with
    /// a newer generation, which counts as new — the preview follows the
    /// side that just moved without another keystroke.
    ///
    /// A write queued by the command this is the tail of takes that
    /// re-aiming away from the keyboard's own move: see
    /// [`DevShell::queued_write`]. The sidebar's stage box moves the
    /// keyboard onto the row before it stages, so the selection names the
    /// side the write is about to empty — loading it produced "nothing
    /// unstaged for f.txt" over a file that had just been staged
    /// successfully.
    pub(crate) fn sync_workspace_preview(&mut self, cx: &mut Context<Self>) {
        // Spent here and not below the destination check: a History tail
        // has no preview to aim, and a record left standing would suppress
        // the next schedule Changes asks for.
        let queued_write = self.queued_write.take();
        // Only Changes has a preview to aim; History reads the commits pane
        // and the one diff view instead, and re-aiming the hidden file
        // center there would be a load nobody sees.
        if self.workspace.destination != views::workspace::Destination::Changes {
            return;
        }
        let Some(Screen::Files {
            view: files_view,
            generation,
            ..
        }) = self.panes.get("files")
        else {
            return;
        };
        let gen = generation.get().get();
        let (cursor, current) = {
            let v = files_view.read(cx);
            (
                v.cursor_visible(),
                v.current_file()
                    .map(|f| (f.section, f.path.clone(), f.path_text.clone())),
            )
        };
        let Some((section, path, _)) = current.clone() else {
            // An empty tree is not a selection: keep the last rows
            // standing, but drop the key so the next file schedules.
            self.workspace.last = None;
            return;
        };
        // The launch's own diff stands in the centre while its hold does —
        // `diff <repo> <revspec>` asked for those rows by name, so the files
        // cursor did not put them there. `Armed` captures the baseline the
        // first time a file sits under the cursor (a skeleton's tree arrives
        // with its wave, so there is no position to read at launch); while
        // the cursor still names that file the launch rows stand, and naming
        // another spends it. Section and path only, never the preview key's
        // generation: a wave re-lands the same selection under a newer one,
        // and a wave is not a pick.
        match &self.workspace.launch {
            views::workspace::LaunchHold::Armed => {
                self.workspace.launch =
                    views::workspace::LaunchHold::Holding(section, path.clone());
                return;
            }
            views::workspace::LaunchHold::Holding(held_section, held_path)
                if *held_section == section && *held_path == path =>
            {
                return;
            }
            views::workspace::LaunchHold::Holding(..) => {
                self.workspace.launch = views::workspace::LaunchHold::Off;
            }
            views::workspace::LaunchHold::Off => {}
        }
        // The path as raw bytes, for the blob read's `--raw` pathspec: the
        // bytes every other read of this file addresses it with, because a
        // display-decoded path names a file nobody has.
        let path_bytes = path.clone();
        let key = (section, path.clone(), gen);
        if self.workspace.last.as_ref() == Some(&key) {
            return;
        }
        // The sidebar follows the keyboard even when there is nothing new
        // to load: grouped space pans on its own handle, minimally.
        if let Some(row) = files_view.read(cx).grouped().cursor_row(cursor) {
            self.workspace
                .sidebar_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        // The write's own wave arrives with a newer generation, so the key
        // it lands under is new again and the preview aims then — at the
        // side the file is on rather than the one it left. Suppressing only
        // an aim under the *queued* generation is what keeps a record that
        // survived to that wave — a write sent outside a dispatch, with no
        // command tail to spend it — from vetoing the re-aim it was waiting
        // for. The rail above still follows the keyboard: the box moved it,
        // and a row the window will not scroll to is a row nobody staged.
        if queued_write == Some(gen) {
            self.workspace.last = Some(key);
            return;
        }
        // Conflicts render through their own markers presentation, not a
        // diff — Phase 2 leaves the center on the last file.
        let source = match section {
            views::files::Section::Staged => {
                gitten_core::source::DiffSource::Staged { path: path.clone() }
            }
            views::files::Section::Unstaged => {
                gitten_core::source::DiffSource::Unstaged { path: path.clone() }
            }
            views::files::Section::Untracked => {
                gitten_core::source::DiffSource::Untracked { path: path.clone() }
            }
            views::files::Section::Conflicts => return,
        };
        let Some((_, repo)) = self.repo.clone() else {
            return;
        };
        self.workspace.last = Some(key);
        let req = self.workspace.request + 1;
        self.workspace.request = req;
        let over = self.over.clone();
        // The document, when the reader asked for one, is read by this same job
        // and on this same thread: a whole file is I/O, and the render path
        // does none. `None` here is the ordinary case — a diff and no document.
        let document_path = match self.workspace.document_wanted {
            true => Some(String::from_utf8_lossy(path.as_bytes()).into_owned()),
            false => None,
        };
        cx.spawn(async move |shell, cx| {
            let mut job = None;
            let live = shell
                .update(cx, |shell, cx| {
                    if shell.workspace.request != req {
                        return false;
                    }
                    // An owned host crosses the thread boundary — the same
                    // copy a pane refresh carries into its load half.
                    let host = (*config::host(cx)).clone();
                    let repo = repo.clone();
                    job = Some(cx.background_spawn(async move {
                        let loaded = gitten_app::acquire::diff_source(
                            &source,
                            &host.differ,
                            &over,
                            repo.as_ref(),
                            false,
                        )?;
                        let Data::Diff(files) = loaded.data else {
                            return Err("preview returned no diff".to_string());
                        };
                        let prepared = views::diff::prepare_files(&files, &host);
                        // One file with no hunks is the one shape a diff
                        // cannot draw and a viewer might: a *binary* side has
                        // no lines to compare. The blob read runs on this
                        // thread — the same one the diff just ran on — and
                        // only for that shape, so a text diff pays nothing for
                        // this door being open. A no-hunks diff that is really
                        // text — a mode-only change, a pure rename — keeps the
                        // rows: hex of a shell script is not a picture of it.
                        // (Git's binary test and `Kind::Text` are the same NUL
                        // byte, so nothing git called binary is lost this way.)
                        let blob = (files.len() == 1 && files[0].hunks.is_empty())
                            .then(|| {
                                gitten_app::blobs::load(
                                    &source,
                                    path_bytes.as_bytes(),
                                    repo.as_ref(),
                                    views::blob::BUDGET as u64,
                                )
                                .ok()
                                .filter(|loaded| {
                                    !loaded.pair.is_empty()
                                        && loaded
                                            .pair
                                            .blobs()
                                            .any(|b| b.kind != gitten_core::blob::Kind::Text)
                                })
                            })
                            .flatten();
                        // The rendered document, for a reader who asked for
                        // one: the whole file, off the same source the diff
                        // came from, capped — and laid out here rather than on
                        // the render path, which reads nothing and parses
                        // nothing.
                        let document = match &document_path {
                            Some(path) => {
                                let lines = repo.file_lines(
                                    &source,
                                    path.as_bytes(),
                                    views::document::CAP,
                                )?;
                                // The file's other side, for the removals. A
                                // refusal — an untracked file, a patch — is not
                                // an error here: it means there is nothing
                                // before this, and the document is all addition.
                                let old = match source.other_side() {
                                    Some(other) => repo.file_lines(
                                        &other,
                                        path.as_bytes(),
                                        views::document::CAP,
                                    )?,
                                    None => Vec::new(),
                                };
                                // Which lines the diff touched, from the rows
                                // this load just prepared. The markdown
                                // presentation has already taken the markers
                                // off them, so only the numbering is read from
                                // here; the text of a removal comes from the
                                // file's own before, whole.
                                let changed: Vec<gitten_core::prepared::Line> = prepared
                                    .files
                                    .iter()
                                    .find(|file| file.path.as_bytes() == path.as_bytes())
                                    .map(|file| {
                                        file.hunks
                                            .iter()
                                            .flat_map(|hunk| hunk.lines.iter().cloned())
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let (lines, kinds) =
                                    gitten_core::document::redline(&lines, &old, &changed);
                                let text = lines.join("\n");
                                Some((
                                    path.clone(),
                                    gitten_core::document::Document::new(&text, path, &host.syntax),
                                    kinds,
                                ))
                            }
                            None => None,
                        };
                        Ok((files, prepared, blob, document))
                    }));
                    true
                })
                .unwrap_or(false);
            let Some(job) = job.filter(|_| live) else {
                return;
            };
            let outcome = job.await;
            // Apply half, guarded once more: a newer request wins, and a
            // window that went away updates nothing.
            _ = shell.update(cx, move |shell, cx| {
                if shell.workspace.request != req {
                    return;
                }
                match outcome {
                    Ok((files, prepared, blob, document)) => {
                        if let Some(center) = shell.workspace.center.clone() {
                            let host = config::host(cx);
                            center
                                .update(cx, |d, cx| d.replace_prepared(files, prepared, &host, cx));
                        }
                        // The blob is the centre's other body. The pane is
                        // built once and kept — a second picture must not cost
                        // a second view — and an empty pair is how the body
                        // goes back to the rows.
                        match blob {
                            Some(loaded) => {
                                let blob = shell
                                    .workspace
                                    .blob
                                    .get_or_insert_with(|| cx.new(|_| views::blob::Blob::new()))
                                    .clone();
                                blob.update(cx, |b, cx| {
                                    b.show(&loaded);
                                    cx.notify();
                                });
                            }
                            None => {
                                if let Some(blob) = shell.workspace.blob.clone() {
                                    blob.update(cx, |b, cx| {
                                        b.clear();
                                        cx.notify();
                                    });
                                }
                            }
                        }
                        // One slot, two bodies: the document pane when the
                        // reader asked for one and the file has a document to
                        // draw, the diff's rows otherwise. The pane is built
                        // once and kept — a second file must not cost a second
                        // view — and an absent document is how the body goes
                        // back to the rows.
                        match document {
                            Some((path, doc, kinds)) => {
                                let pane = shell
                                    .workspace
                                    .document
                                    .get_or_insert_with(|| {
                                        cx.new(|_| views::document::DocumentPane::new())
                                    })
                                    .clone();
                                let host = config::host(cx);
                                pane.update(cx, |pane, cx| {
                                    pane.show(&path, doc, kinds, &host.font);
                                    cx.notify();
                                });
                            }
                            None => {
                                if let Some(pane) = shell.workspace.document.clone() {
                                    pane.update(cx, |pane, cx| {
                                        pane.clear();
                                        cx.notify();
                                    });
                                }
                            }
                        }
                        cx.notify();
                    }
                    // A side that vanished under the selection — staged the
                    // last hunk, deleted the file — is not a crash: one
                    // sentence in the band, and the center emptied under the
                    // header that already names the new file. Keeping the
                    // last rows standing was worse than an empty pane: the
                    // header, the status letters and the band all named one
                    // file while the body was still somebody else's diff.
                    Err(e) => {
                        if let Some(center) = shell.workspace.center.clone() {
                            let host = config::host(cx);
                            center.update(cx, |d, cx| d.replace(Vec::new(), &host, cx));
                        }
                        // The centre's other body goes too: a stale picture
                        // under the new file's header is the same lie the
                        // emptied rows just stopped telling.
                        if let Some(blob) = shell.workspace.blob.clone() {
                            blob.update(cx, |b, cx| {
                                b.clear();
                                cx.notify();
                            });
                        }
                        shell.set_notice(e);
                    }
                }
            });
        })
        .detach();
    }

    /// Aims the main view at `commit`.
    ///
    /// **Load at once, by request guard.** Every schedule bumps
    /// [`DevShell::request`] and starts loading immediately; a starting
    /// load proceeds only if its request is still the newest, so a fast
    /// cursor run leaves one live load — the latest row's — and the dead
    /// ones cost a compare each. The acquisition then runs on the
    /// background executor behind a second copy of the same guard, so an
    /// older load can never land over a newer one.
    ///
    /// The header is written *now*, not on arrival: the strip naming the
    /// commit whose diff is coming is what makes the load visible in frame
    /// one instead of an empty right half. An earlier failure stays on the
    /// error band until the new rows replace them — a refusal to load does
    /// not unname what is on screen.
    pub(crate) fn schedule_main_diff(
        &mut self,
        commit: Commit,
        immediate: bool,
        cx: &mut Context<Self>,
    ) {
        let shown = self
            .head
            .borrow()
            .as_ref()
            .is_some_and(|h| h.sha == commit.sha);
        // Already on screen and resting: nothing to schedule. Shown and still
        // loading: only a flush (enter) escalates the pending load to now.
        if shown && !(immediate && self.loading.get()) {
            return;
        }
        let Some((path, repo)) = self.repo.clone() else {
            return;
        };
        let req = self.request.get() + 1;
        self.request.set(req);
        self.loading.set(true);
        *self.head.borrow_mut() = Some(commit.clone());
        let source = Source::Repo {
            path,
            arg: commit.sha.clone(),
        };
        if let Screen::Diff {
            source: aim, label, ..
        } = &self.main
        {
            *aim.borrow_mut() = Some(source.clone());
            // The title names what is *coming*, the same promise the strip
            // makes — and the same shape `open_diff` labelled its pane with.
            label.replace(format!(
                "{} {}",
                &commit.sha[..commit.sha.len().min(8)],
                commit.subject
            ));
        }
        cx.spawn(async move |shell, cx| {
            // Load half, on the executor: one acquisition plus one prepare.
            // Built inside the guard so a superseded request never spawns it.
            let mut job = None;
            let live = shell
                .update(cx, |shell, cx| {
                    if shell.request.get() != req {
                        return false;
                    }
                    // An owned host crosses the thread boundary — the same
                    // copy a pane refresh carries into its load half.
                    let host = (*config::host(cx)).clone();
                    let repo = repo.clone();
                    let source = source.clone();
                    job = Some(cx.background_spawn(async move {
                        let loaded = gitten_app::acquire::reacquire(
                            View::Diff,
                            &source,
                            &host,
                            Some(repo.as_ref()),
                            &Overrides::default(),
                        )?;
                        let Data::Diff(files) = &loaded.data else {
                            let e: String = "acquisition returned the wrong view".into();
                            return Err(e);
                        };
                        let prepared = views::diff::prepare_files(files, &host);
                        Ok((loaded.data, prepared, loaded.label))
                    }));
                    true
                })
                .unwrap_or(false);
            let Some(job) = job.filter(|_| live) else {
                return;
            };
            let outcome = job.await;
            // Apply half, guarded twice more: a newer request wins, and a
            // window that went away updates nothing.
            _ = shell.update(cx, move |shell, cx| {
                if shell.request.get() != req {
                    return;
                }
                shell.loading.set(false);
                match outcome {
                    Ok((Data::Diff(files), prepared, label)) => {
                        let Screen::Diff {
                            view, generation, ..
                        } = &shell.main
                        else {
                            return;
                        };
                        let host = config::host(cx);
                        view.update(cx, |d, cx| d.replace_prepared(files, prepared, &host, cx));
                        generation.set(shell.generation);
                        // The rows were acquired with the file's own settings,
                        // so the picks say so too — a stale override would be a
                        // strip describing an algorithm that did not produce
                        // this diff.
                        shell.over = Overrides::default();
                        // A success clears a previous *load's* failure — newer
                        // rows replaced it. A write's refusal survives: it
                        // names work git left behind, not rows that moved.
                        if shell.error_is_load {
                            shell.error = None;
                            shell.error_is_load = false;
                        }
                        if let Screen::Diff { label: cell, .. } = &shell.main {
                            cell.replace(label);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        shell.error = Some(GitError::new(e));
                        shell.error_is_load = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `copy.selection`: the mouse's selection, or the keyboard's row. The
    /// clipboard is the window system's here — [`Context::write_to_clipboard`]
    /// — which is why this lives beside dispatch and not in a view.
    pub(crate) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(input) = self.input.as_ref() {
            if let Some(text) = input.read(cx).selected_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.set_notice("copied");
            }
            return;
        }
        let host = config::host(cx);
        match self.active() {
            Some(Screen::Diff { view, .. }) => {
                let view = view.clone();
                // The row the copy falls back to is the cursor's, so the drag
                // has to be met where it left the list first.
                view.update(cx, |d, _| d.reconcile(&host));
                view.update(cx, |d, cx| d.copy(cx));
            }
            Some(Screen::Commits { view, .. }) => {
                let view = view.clone();
                view.update(cx, |v, _| v.reconcile(&host));
                let text = view.read(cx).cursor_text();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_notice("copied");
                }
            }
            Some(Screen::Files { view, .. }) => {
                let view = view.clone();
                view.update(cx, |f, _| f.reconcile(&host));
                let text = view.read(cx).cursor_text();
                if !text.is_empty() {
                    // Letters first, then the path — the spelling git itself
                    // prints, so it pastes into a shell usefully.
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_notice("copied");
                }
            }
            Some(Screen::Stashes { view, .. }) => {
                let view = view.clone();
                view.update(cx, |s, _| s.reconcile(&host));
                let text = view.read(cx).cursor_text();
                if !text.is_empty() {
                    // The address first, then the message — same rule.
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_notice("copied");
                }
            }
            Some(Screen::Branches { view, .. }) => {
                let view = view.clone();
                view.update(cx, |b, _| b.reconcile(&host));
                // The bare refname — the spelling every git command takes.
                let text = view.read(cx).cursor_text();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_notice("copied");
                }
            }
            Some(Screen::Remotes { view, .. }) => {
                let view = view.clone();
                view.update(cx, |r, _| r.reconcile(&host));
                let text = view.read(cx).cursor_text();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_notice("copied");
                }
            }
            Some(Screen::Tags { view, .. }) => {
                let view = view.clone();
                view.update(cx, |t, _| t.reconcile(&host));
                let text = view.read(cx).cursor_text();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_notice("copied");
                }
            }
            Some(Screen::Worktrees { view, .. }) => {
                let view = view.clone();
                view.update(cx, |w, _| w.reconcile(&host));
                let text = view.read(cx).cursor_text();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_notice("copied");
                }
            }
            Some(Screen::Reflog { view, .. }) => {
                let view = view.clone();
                view.update(cx, |r, _| r.reconcile(&host));
                let text = view.read(cx).cursor_text();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.set_notice("copied");
                }
            }
            Some(Screen::Custom(pane)) => {
                let writes = self.writes();
                pane.run("copy.selection", &host, writes.as_ref(), cx);
            }
            None => {}
        }
    }
}
