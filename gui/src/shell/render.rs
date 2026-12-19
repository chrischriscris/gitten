use super::*;

/// One rail's presence in the destination header: which edge of the window
/// it stands on, whether it is drawn, and the command that toggles it. The
/// header owns the button; the command owns the act — the same shape every
/// other mouse control in the strip keeps.
pub(crate) struct RailToggle {
    /// `true` for a rail on the window's left (the branch timeline),
    /// `false` for one on the right (the inspector).
    left: bool,
    /// Whether the rail is hidden right now — the glyph names the verb the
    /// button performs, so it flips with the state.
    collapsed: bool,
    /// The named command a click dispatches — `run_command`'s table owns
    /// what it does.
    command: &'static str,
}

impl RailToggle {
    /// The library's panel glyph, read as the verb the button performs:
    /// `close` while the rail stands, `open` once it is hidden.
    pub(crate) fn icon(&self) -> &'static str {
        match (self.left, self.collapsed) {
            (true, false) => "icons/panel-left-close.svg",
            (true, true) => "icons/panel-left-open.svg",
            (false, false) => "icons/panel-right-close.svg",
            (false, true) => "icons/panel-right-open.svg",
        }
    }
}

impl DevShell {
    /// The workspace middle region: 76px destination header over a
    /// sidebar + center-diff + inspector row. Widths are fixed px per
    /// the spec (255/266, 280/295 past 1550px), read from the viewport once
    /// here at composition time — never from inside a view.
    /// The 76px destination band: a 19px title over dim counts on the left,
    /// the working-copy sentence on the right. One function because Changes
    /// and History differ only in what they name, and two copies would drift.
    pub(crate) fn destination_header(
        &self,
        host: &Host,
        title: &'static str,
        sub: SharedString,
        rail: Option<RailToggle>,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = host.theme.chrome;
        div()
            .flex_none()
            .h(px(views::workspace::HEADER_H))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(22.0))
            .border_b_1()
            .border_color(rgb(c.border))
            .bg(rgb(c.title_bg))
            .font_family(host.chrome_family.clone())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_y(px(4.0))
                    .child(
                        div()
                            .text_size(px(19.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(c.fg))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px((host.font.size * chrome::TOPBAR_TEXT_SCALE).round()))
                            .text_color(rgb(host.theme.dim_on(theme::Surface::Title)))
                            .child(sub),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(chrome::gap_s(&host.font))
                    .text_size(px((host.font.size * chrome::TOPBAR_TEXT_SCALE).round()))
                    .text_color(rgb(host.theme.dim_on(theme::Surface::Title)))
                    .child(
                        div()
                            .flex_none()
                            .w(px(5.0))
                            .h(px(5.0))
                            .rounded_full()
                            .bg(rgb(c.accent)),
                    )
                    .child("Working copy")
                    // The rail's own mouse door, inside the header that spans
                    // the column it belongs to. The button names the command;
                    // the command does the hiding, so the door, the key and
                    // the menu item cannot disagree.
                    .children(rail.map(|rail| {
                        div()
                            .id("rail-toggle")
                            .debug_selector(|| "rail-toggle".to_string())
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(CHIP_H))
                            .ml(chrome::gap_m(&host.font))
                            .rounded(px(chrome::RADIUS))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(c.raised)))
                            .on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.run_command(rail.command, cx)
                                }),
                            )
                            .child(chrome::icon(
                                rail.icon(),
                                15.0,
                                host.theme.dim_on(theme::Surface::Title),
                            ))
                            .into_any_element()
                    })),
            )
    }

    /// The History destination: the branch timeline beside the selected
    /// commit's diff. The sidebar is already built by the caller with its
    /// CURRENT BRANCH note — a collapsed rail is a 0px spring stub, not an
    /// absent child — and this owns the header and the two-pane centre.
    pub(crate) fn history_body(
        &mut self,
        host: &Host,
        sidebar: impl IntoElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dim = host.theme.dim_on(theme::Surface::Context);
        let Some(commits) = self.column_commits() else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(dim))
                .child("no commit history in this view")
                .into_any_element();
        };
        let Screen::Diff {
            view: diff_view, ..
        } = &self.main
        else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(dim))
                .child("no commit diff in this view")
                .into_any_element();
        };
        let diff_view = diff_view.clone();
        // The timeline follows the commits cursor: when it moves — a key, a
        // click, a refresh re-anchor — park one scroll on the timeline's own
        // handle. `usize::MAX` is "never scrolled", so the first render lands
        // on the cursor rather than at row zero.
        let cursor = commits.read(cx).cursor();
        if self.workspace.history_cursor.get() != cursor {
            self.workspace.history_cursor.set(cursor);
            self.workspace
                .history_scroll
                .scroll_to_item(cursor, ScrollStrategy::Nearest);
        }
        let branch = self
            .head_label(cx)
            .unwrap_or_else(|| SharedString::from("detached HEAD"));

        // A timeline click is two named steps, the same pair a keyboard move
        // leaves through: move the commits cursor, then re-aim the one diff.
        let me = cx.entity().downgrade();
        let select: views::history::Select = Rc::new(move |row, cx| {
            if let Some(shell) = me.upgrade() {
                shell.update(cx, |this, cx| {
                    if let Some(commits) = this.column_commits() {
                        let host = config::host(cx);
                        commits.update(cx, |v, cx| {
                            v.select_row(row, &host);
                            cx.notify();
                        });
                    }
                    this.sync_main_diff(cx);
                    cx.notify();
                });
            }
        });
        let me_changes = cx.entity().downgrade();
        let changes: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            if let Some(shell) = me_changes.upgrade() {
                shell.update(cx, |this, cx| this.run_command("workspace.changes", cx));
            }
        });
        let changed = self
            .panes
            .get("files")
            .and_then(|screen| match screen {
                Screen::Files { view, .. } => Some(view.read(cx).changed()),
                _ => None,
            })
            .unwrap_or(0);
        let deps = views::history::HistoryDeps {
            commits: commits.clone(),
            diff: diff_view,
            scroll: self.workspace.history_scroll.clone(),
            select,
            changes,
            changed,
            branch: branch.clone(),
            collapsed: self.workspace.timeline_collapsed,
            timeline_w: views::workspace::timeline_draw_width(
                f32::from(window.viewport_size().width),
                self.workspace.timeline_w,
            ),
        };
        let history = views::history::render_history(&deps, cx);
        let total = commits.read(cx).total();
        let header = self.destination_header(
            host,
            "History",
            SharedString::from(format!("{branch} \u{00b7} {total} recent commits")),
            // The timeline is the rail this destination owns; the header
            // spans exactly the columns below it, so its toggle reads as
            // theirs and not the strip's sidebar.
            Some(RailToggle {
                left: true,
                collapsed: self.workspace.timeline_collapsed,
                command: "workspace.toggle-timeline",
            }),
            cx,
        );

        div()
            .min_h_0()
            .flex_grow(1.0)
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(sidebar)
            .child(
                div()
                    .min_w_0()
                    .min_h_0()
                    .flex_grow(1.0)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(header)
                    .child(
                        div()
                            .min_h_0()
                            .flex_grow(1.0)
                            .overflow_hidden()
                            .child(history),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn workspace_body(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = config::host(cx);
        let c = host.theme.chrome;
        let viewport_w = f32::from(window.viewport_size().width);
        let side_w = views::workspace::sidebar_draw_width(viewport_w, self.workspace.sidebar_w);
        let insp_w = views::workspace::inspector_draw_width(viewport_w, self.workspace.inspector_w);

        let Some(files_screen) = self.panes.get("files").cloned() else {
            // A launch with no working tree still owns its diff:
            // `--fixtures` and `--patch` loaded rows into the launch view,
            // and the middle is where the window shows them. The sentence
            // stands only for a launch view that is genuinely empty —
            // `commits --fixtures` — where there is nothing to draw at all.
            if let Screen::Diff { view, .. } = &self.main {
                if view.read(cx).total.get() > 0 {
                    let view = view.clone();
                    return div()
                        .id("workspace-center")
                        .debug_selector(|| "workspace-center".to_string())
                        .size_full()
                        .min_h_0()
                        .overflow_hidden()
                        // Pointing at the diff is the keyboard coming to it —
                        // the same capture the real centre pane runs.
                        .capture_any_mouse_down(
                            cx.listener(|this, _, _, cx| this.set_spot(Spot::Main, cx)),
                        )
                        .child(view)
                        .into_any_element();
                }
            }
            // A fixture has no working tree and therefore no sidebar to
            // group: the workspace is a repository layout, said plainly.
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(host.theme.dim_on(theme::Surface::Context)))
                .child("the workspace needs a repository \u{2014} this view has none")
                .into_any_element();
        };
        let Screen::Files {
            view: files_view, ..
        } = files_screen
        else {
            unreachable!("panes are named")
        };

        let (changed, filter_note, cursor_file) = {
            let v = files_view.read(cx);
            (
                v.changed(),
                v.filter_note(),
                v.current_file().map(|f| {
                    (
                        f.section,
                        f.path_text.clone(),
                        f.dir.clone(),
                        f.name.clone(),
                    )
                }),
            )
        };
        let mut status_line = format!("{changed} files changed");
        if let Some(note) = &filter_note {
            status_line = format!("{status_line} \u{00b7} {note}");
        }
        let title: SharedString = match &self.repo {
            Some((path, _)) => path
                .file_name()
                .map(|n| SharedString::from(n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| SharedString::from("repository")),
            None => SharedString::from("no repository"),
        };
        // Every sidebar control resolves through the named dispatch — the
        // same names the keyboard resolves to, so a button is an adapter
        // and not a second path.
        let me = cx.entity().downgrade();
        let dispatch: views::sidebar::Dispatch = Rc::new(move |command, cx| {
            if let Some(shell) = me.upgrade() {
                shell.update(cx, |this, cx| this.run_command(command, cx));
            }
        });
        let deps = views::sidebar::SidebarDeps {
            files: files_view.clone(),
            dispatch: dispatch.clone(),
            title,
            subtitle: SharedString::from(
                self.repo
                    .as_ref()
                    .map(|(path, _)| {
                        let (dir, name) = repo_title(path, home());
                        format!("{dir}{name}")
                    })
                    .unwrap_or_default(),
            ),
            changed,
            filter_note: filter_note.clone().map(SharedString::from),
            destination: self.workspace.destination,
            history_note: (self.workspace.destination == views::workspace::Destination::History)
                .then(|| {
                    self.head_label(cx)
                        .unwrap_or_else(|| SharedString::from("detached HEAD"))
                }),
            scroll: self.workspace.sidebar_scroll.clone(),
            // The smallest rung drops labels and the heading's verb — the
            // rail is sized here, so the flag is spelled here too.
            compact: side_w <= views::workspace::SIDEBAR_SMALLEST_W,
        };
        // The rail never leaves the tree: collapsed is a spring target of
        // zero width, not an absent child. Staying mounted is what lets a
        // re-opened rail keep the spring's velocity — a mid-flight reversal
        // is continuous instead of restarting — and a first mount starts at
        // the target, so launch draws no slide. The settled stub is a 0px
        // flex item that paints and hit-tests nothing; the flag still
        // decides what *counts* as drawn (focus, wheel, `pane_drawn`) — this
        // element is only the slide.
        let sidebar = div()
            .id("workspace-sidebar")
            .debug_selector(|| "workspace-sidebar".to_string())
            .flex_none()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            // The column pins its content to the receding edge, so a closing
            // rail slides left with its border instead of squashing its rows.
            .items_end()
            // A click anywhere here is the keyboard coming back to the
            // pane this destination reads: the files cursor in Changes,
            // the commits cursor in History. Capture phase, so the row's
            // own handler still stages the row the keyboard is already on.
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                // Mid-slide the rail is dead UI — a glance meant for it
                // belongs to the centre it is uncovering.
                if this.workspace.sidebar_collapsed {
                    return;
                }
                let pane = match this.workspace.destination {
                    views::workspace::Destination::Changes => "files",
                    views::workspace::Destination::History => "commits",
                };
                this.focus_named(pane, cx);
            }))
            // The column's contents keep their full width and are clipped
            // at the animated edge — a rail's rows slide, they never wrap.
            // The border rides the inner edge: pinned to the receding side
            // it sweeps with the slide, and at a settled zero the clip takes
            // it — no hairline left standing at the window's edge.
            .child(
                div()
                    .w(px(side_w))
                    .min_h_0()
                    .flex_grow(1.0)
                    .border_r_1()
                    .border_color(rgb(c.border))
                    .child(views::sidebar::render_sidebar(&deps, cx)),
            )
            // The drag strip: a few pixels of the rail's own edge painted
            // over the border so the cursor names the gesture. The probe
            // owns the drag itself — this only holds the hitbox and the
            // resize cursor, and it dies with the flag like the rest of the
            // rail.
            .child(
                div()
                    .id("sidebar-edge")
                    .debug_selector(|| "sidebar-edge".to_string())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(views::workspace::RAIL_GRAB_W))
                    .when(!self.workspace.sidebar_collapsed, |d| d.cursor_col_resize()),
            )
            .with_spring(
                "workspace-sidebar-w",
                views::workspace::rail_spring(self.workspace.sidebar_collapsed),
                move |d, v| d.w(px(side_w * v.max(0.0))),
            );

        // The History destination is a different centre — a timeline beside
        // the commit's diff — so it leaves through its own assembly before
        // any of the working-tree pieces are built.
        if self.workspace.destination == views::workspace::Destination::History {
            return self.history_body(&host, sidebar, window, cx);
        }

        // The center: breadcrumb, Unified/Split toggle, status and totals
        // over the shared diff view, fed one file's rows per selection.
        let center = self.workspace_center(cx);
        // While the launch hold stands the centre is the launch screen's own
        // view — the parked preview entity is not what is drawn, so nothing
        // the header or the body reads may come off it.
        let holding = self.workspace.launch.held();
        let center = match (holding, &self.main) {
            (true, Screen::Diff { view, .. }) => view.clone(),
            _ => center,
        };
        let summary = center.read(cx).file_summary();
        // What the registry holds and which entry is loaded: the toggle is a
        // pure function of the two, and the same one History draws over the
        // commit's diff.
        let (layout_names, layout_index) = {
            let v = center.read(cx);
            (v.layout_names(), v.layout_index())
        };
        // The launch's own name for what is on screen — the revspec the
        // command line gave, or the acquisition's label for anything else
        // that can hold the centre — because the header must not borrow the
        // files cursor's file for rows it never picked.
        let launch_name: Option<SharedString> = holding.then(|| match &self.main {
            Screen::Diff { source, label, .. } => match source.borrow().as_ref() {
                Some(Source::Repo { arg, .. }) if !arg.is_empty() => {
                    SharedString::from(arg.clone())
                }
                _ => SharedString::from(label.borrow().clone()),
            },
            _ => SharedString::default(),
        });
        let status_word: SharedString = match &launch_name {
            Some(name) => name.clone(),
            None => match cursor_file.as_ref().map(|(s, _, _, _)| s) {
                Some(views::files::Section::Staged) => "Staged".into(),
                Some(views::files::Section::Untracked) => "New file".into(),
                Some(views::files::Section::Conflicts) => "Conflict".into(),
                _ => "Modified".into(),
            },
        };
        let breadcrumb: AnyElement = match (&launch_name, &cursor_file, &summary) {
            // The launch diff's breadcrumb names the file under *its*
            // keyboard — `]`/`[` move it between files — and falls back to
            // the launch's label before the first rows land.
            (Some(_), _, Some(s)) => {
                let (dir, name) = gitten_core::path::split_dir_name(&s.path);
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .child(chrome::icon(
                        "gitten/file.svg",
                        14.0,
                        host.theme.dim_on(theme::Surface::Title),
                    ))
                    .child(chrome::path_spans(
                        &host,
                        SharedString::from(dir.to_string()),
                        SharedString::from(name.to_string()),
                        c.fg,
                        theme::Surface::Title,
                        false,
                    ))
                    .into_any_element()
            }
            (Some(name), _, None) => div()
                .text_color(rgb(host.theme.dim_on(theme::Surface::Title)))
                .min_w_0()
                .overflow_hidden()
                .child(name.clone())
                .into_any_element(),
            (None, Some((_, _, dir, name)), _) => div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .child(chrome::icon(
                    "gitten/file.svg",
                    14.0,
                    host.theme.dim_on(theme::Surface::Title),
                ))
                .child(chrome::path_spans(
                    &host,
                    dir.clone(),
                    name.clone(),
                    c.fg,
                    theme::Surface::Title,
                    false,
                ))
                .into_any_element(),
            (None, None, _) => div()
                .text_color(rgb(host.theme.dim_on(theme::Surface::Title)))
                .child("No file selected")
                .into_any_element(),
        };
        // Totals name the diff on screen, not the selection: a load still
        // in flight must not print the new file's name over the old file's
        // numbers.
        let totals: Option<AnyElement> = match (&summary, &cursor_file) {
            (Some(s), Some((_, path_text, _, _))) if s.path.as_str() == path_text.as_ref() => Some(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(chrome::gap_m(&host.font))
                    .child(
                        div()
                            .text_color(rgb(host.theme.diff.adds_fg))
                            .child(SharedString::from(format!("+{}", s.adds))),
                    )
                    .child(
                        div()
                            .text_color(rgb(host.theme.diff.dels_fg))
                            .child(SharedString::from(format!("\u{2212}{}", s.dels))),
                    )
                    .into_any_element(),
            ),
            _ => None,
        };
        let toggle = views::diff::layout_toggle(
            &center,
            layout_names,
            layout_index,
            &host,
            theme::Surface::Title,
        );
        // A blob has no layouts to cycle — a picture is drawn one way — so the
        // picker steps aside for the pane's own strip, which is where the
        // controls that do apply (which side, and what kind) live. The header
        // is otherwise the same one: a picture still sits under the path it
        // belongs to.
        let showing_blob = self
            .workspace
            .blob
            .clone()
            .is_some_and(|blob| blob.read(cx).is_showing());
        let toggle = (!showing_blob).then_some(toggle);
        // The center header: breadcrumb left, status + totals + the
        // Unified/Split segmented control right — the reference's 48px
        // diff-toolbar, chosen segment on the surface over the rail tint.
        let center_header = div()
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(host.theme.chrome.title_bg))
            .font_family(host.chrome_family.clone())
            .text_size(px(11.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(18.0))
                    .h(px(48.0))
                    .border_b_1()
                    .border_color(rgb(c.border))
                    .child(div().min_w_0().flex_shrink(1.0).child(breadcrumb))
                    .children(toggle),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(18.0))
                    .h(px(38.0))
                    .border_b_1()
                    .border_color(rgb(c.border))
                    .child(div().flex().gap(px(8.0)).child(status_word).children(
                        // "in working tree" names where *working-tree*
                        // rows live; a held launch diff is a revspec's
                        // rows, and the tail would be a lie beside it.
                        (launch_name.is_none()).then(|| {
                            div()
                                .text_color(rgb(host.theme.dim_on(theme::Surface::Title)))
                                .child("in working tree")
                        }),
                    ))
                    .children(totals),
            );
        let staged_side = matches!(
            self.workspace.last,
            Some((views::files::Section::Staged, _, _))
        );
        center.update(cx, |view, _| {
            view.hunk_action_label = if staged_side {
                "− Unstage hunk"
            } else {
                "+ Stage hunk"
            }
        });
        // One slot, three bodies: the blob pane when the selection is a file
        // with no lines to show, the rendered document when the reader asked
        // for one and the file has one to draw, the diff's rows otherwise.
        // The choice is made here rather than inside the diff view, because
        // it is the *selection* that decides and the shell is what owns the
        // selection — and each pane stands itself down when it is handed a
        // file it cannot draw.
        let blob = self
            .workspace
            .blob
            .clone()
            .filter(|blob| blob.read(cx).is_showing());
        let document = self
            .workspace
            .document
            .clone()
            .filter(|pane| pane.read(cx).is_showing());
        // The split's rule is a drag edge too: the strip over it paints the
        // resize cursor while the probe owns the drag. It stands only while
        // the diff — not a blob or a document — is the body, and only while
        // the layout is the two-column one.
        let split_edge = (blob.is_none() && document.is_none())
            .then(|| center.read(cx).divider())
            .flatten();
        let center_pane = div()
            .id("workspace-center")
            .debug_selector(|| "workspace-center".to_string())
            .flex_grow(1.0)
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.set_spot(Spot::Main, cx)))
            .child(center_header)
            .child(
                div()
                    .min_h_0()
                    .flex_grow(1.0)
                    .relative()
                    .overflow_hidden()
                    .child(match blob {
                        Some(blob) => blob.into_any_element(),
                        None => match document {
                            Some(pane) => pane.into_any_element(),
                            None => center.clone().into_any_element(),
                        },
                    })
                    .when_some(split_edge, |d, x| {
                        d.child(
                            div()
                                .id("split-edge")
                                .debug_selector(|| "split-edge".to_string())
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(px(x - views::workspace::RAIL_GRAB_W * 0.5))
                                .w(px(views::workspace::RAIL_GRAB_W))
                                .cursor_col_resize(),
                        )
                    }),
            );

        // The inspector's rail: staged summary, drafts and commit, drawn
        // from the files pane's refresh and the shell's draft store — never
        // a second read of the repository. The fields exist from
        // `ensure_inspector_fields` above; the gate reads the draft they
        // mirror on every edit.
        self.ensure_inspector_fields(cx);
        let me_inspector = cx.entity().downgrade();
        let inspect_dispatch: views::inspector::Dispatch = Rc::new(move |command, cx| {
            if let Some(shell) = me_inspector.upgrade() {
                shell.update(cx, |this, cx| this.run_command(command, cx));
            }
        });
        let (staged_files, staged_total) = self.files_staged(cx);
        let draft_has_message = self
            .draft_key()
            .as_ref()
            .and_then(|key| self.drafts.get(key))
            .is_some_and(CommitDraft::has_message);
        let (can_commit, commit_note) = match (staged_total > 0, draft_has_message) {
            (false, _) => (false, SharedString::from("No staged changes")),
            (true, false) => (
                false,
                SharedString::from("Write a summary to enable commit"),
            ),
            (true, true) => (true, SharedString::from("")),
        };
        let inspector_deps = views::inspector::InspectorDeps {
            summary: self.workspace.summary.clone(),
            description: self.workspace.description.clone(),
            staged: staged_files,
            staged_hunks: staged_total,
            can_commit,
            commit_note,
            dispatch: inspect_dispatch,
        };
        // Same contract as the rail: the flag is a spring target, not an
        // absent child. The fields and the draft outlive the slide — they
        // are what makes re-opening a reveal rather than a rebuild. The
        // inner column pins to the *moving* left edge (default `items_start`),
        // so this rail slides right, off its side of the window — its border
        // on that edge, clipped away with the rest of it at zero.
        let inspector = div()
            .id("workspace-inspector")
            .debug_selector(|| "workspace-inspector".to_string())
            .flex_none()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .w(px(insp_w))
                    .min_h_0()
                    .flex_grow(1.0)
                    .border_l_1()
                    .border_color(rgb(c.border))
                    .child(views::inspector::render_inspector(&inspector_deps, cx)),
            )
            // The rail's edge strip — same contract as the sidebar's: the
            // probe owns the drag, this holds the cursor, and the moving
            // left edge is the side it rides.
            .child(
                div()
                    .id("inspector-edge")
                    .debug_selector(|| "inspector-edge".to_string())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(views::workspace::RAIL_GRAB_W))
                    .when(!self.workspace.inspector_collapsed, |d| {
                        d.cursor_col_resize()
                    }),
            )
            .with_spring(
                "workspace-inspector-w",
                views::workspace::rail_spring(self.workspace.inspector_collapsed),
                move |d, v| d.w(px(insp_w * v.max(0.0))),
            );

        // The destination header: the reference's 76px band, shared with the
        // History destination so the two cannot drift.
        let header = self.destination_header(
            &host,
            match self.workspace.destination {
                views::workspace::Destination::Changes => "Changes",
                views::workspace::Destination::History => "History",
            },
            SharedString::from(status_line.clone()),
            // The inspector is the rail this destination owns — right edge,
            // so the header's toggle glyph faces it.
            Some(RailToggle {
                left: false,
                collapsed: self.workspace.inspector_collapsed,
                command: "workspace.toggle-inspector",
            }),
            cx,
        );

        // The confirmation standing over the workspace: branch, message and
        // staged counts as they stand now — the submit re-gates, so a dialog
        // left standing across a staging change cannot commit what it
        // previewed. Rendered through the shared centered panel; Esc and
        // Cancel dismiss with the draft untouched (see `on_key`).
        let staged_len = inspector_deps.staged.len();
        let dialog = self.commit_confirm.then(|| {
            let key = self.draft_key();
            let draft = key
                .as_ref()
                .and_then(|key| self.drafts.get(key))
                .cloned()
                .unwrap_or_default();
            let branch = self
                .head_label(cx)
                .unwrap_or_else(|| SharedString::from("no branch loaded"));
            let dim = rgb(host.theme.dim_on(theme::Surface::Context));
            let weak = cx.entity().downgrade();
            let cancel = weak.clone();
            let close = weak.clone();
            let button = |id: &'static str, label: &'static str, lit: bool| {
                div()
                    .id(id)
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(28.0))
                    .px(chrome::gap_l(&host.font))
                    .rounded(px(chrome::RADIUS))
                    .cursor_pointer()
                    .bg(rgb(match lit {
                        true => c.accent,
                        false => c.raised,
                    }))
                    .text_color(rgb(match lit {
                        true => c.status_bg,
                        false => c.fg,
                    }))
                    .child(label)
            };
            let mut message: Vec<AnyElement> = vec![div()
                .text_size(px(13.0))
                .text_color(rgb(c.fg))
                .child(SharedString::from(draft.summary.clone()))
                .into_any_element()];
            if !draft.description.trim().is_empty() {
                message.push(
                    div()
                        .text_color(dim)
                        .child(SharedString::from(draft.description.clone()))
                        .into_any_element(),
                );
            }
            message.push(
                div()
                    .text_size(px(11.0))
                    .text_color(dim)
                    .child(SharedString::from(format!(
                        "{staged_len} {} \u{00b7} {staged_total} {} staged",
                        match staged_len {
                            1 => "file",
                            _ => "files",
                        },
                        match staged_total {
                            1 => "hunk",
                            _ => "hunks",
                        },
                    )))
                    .into_any_element(),
            );
            let close = modal::close_button(&host, "ws-commit-close")
                .on_click(move |_, _, cx| {
                    _ = close.update(cx, |this, cx| this.cancel_commit_confirm(cx));
                })
                .into_any_element();
            modal::centered(
                &host,
                modal::Width::Max(560.0),
                vec![
                    modal::heading(&host, "Commit staged changes", Some(close)).into_any_element(),
                    div()
                        .flex()
                        .gap(chrome::gap_s(&host.font))
                        .mb(px(16.0))
                        .text_color(dim)
                        .child("Branch:")
                        .child(div().text_color(rgb(c.fg)).child(branch))
                        .into_any_element(),
                    modal::preview(&host, message),
                    div()
                        .flex()
                        .justify_end()
                        .gap(chrome::gap_m(&host.font))
                        .mt(px(20.0))
                        .child(button("ws-commit-cancel", "Cancel", false).on_click(
                            move |_, _, cx| {
                                _ = cancel.update(cx, |this, cx| this.cancel_commit_confirm(cx));
                            },
                        ))
                        .child(button("ws-commit-confirm", "Commit", true).on_click(
                            move |_, _, cx| {
                                _ = weak.update(cx, |this, cx| this.confirm_commit(cx));
                            },
                        ))
                        .into_any_element(),
                ],
            )
        });
        let body = div()
            .min_h_0()
            .flex_grow(1.0)
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(sidebar)
            .child(
                div()
                    .min_w_0()
                    .min_h_0()
                    .flex_grow(1.0)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(header)
                    .child(
                        div()
                            .min_h_0()
                            .flex_grow(1.0)
                            .flex()
                            .overflow_hidden()
                            .child(center_pane)
                            .child(inspector),
                    ),
            );
        match dialog {
            Some(dialog) => div()
                .size_full()
                .child(body)
                .child(dialog)
                .into_any_element(),
            None => body.into_any_element(),
        }
    }
}

// The `Screen` adapter above takes plain arguments so it reads as one thing;
// what follows is the shell itself.
impl Render for DevShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // One-shot: the first render of the shell is the first frame being
        // assembled, which is the end of what a startup measurement covers.
        if !self.first_render.replace(true) {
            start::mark("first render");
        }
        // The platform's titlebar, which is written from here because this
        // is where the `Window` is. A memo compare per frame, a call only
        // when the repository or HEAD moved.
        self.sync_window_title(window, cx);
        let overlay = self.stats.as_mut().map(|s| {
            s.tick();
            (s.frames(), s.rows(), s.heap(), s.load.clone())
        });
        if overlay.is_some() {
            window.request_animation_frame();
        }

        // The live host, read per frame, not the one captured when this was
        // built. It was the captured one, which meant the window chrome and the
        // font for the whole window silently did not hot-reload while every view
        // inside it did — the exact trap `docs/extending.md` warns about, in the
        // one place nobody looked.
        let host = config::host(cx);
        let c = host.theme.chrome;
        let f = &host.font;
        // The reference's narrow tier: under 1150px the branch chip drops
        // its `from <base>` suffix (the 850px composer move stays a browser
        // reference — the desktop keeps its inspector and scrolls instead
        // of shearing the grid). Read here at composition, never in a view.
        let narrow = f32::from(window.viewport_size().width) < 1150.0;

        let ch = host.font.char_width();

        let me = cx.entity().downgrade();
        // The branch chip. One small struct per frame, no second git call
        // anywhere. Filled with `raised`, the quiet chip surface — the status
        // badge keeps the accent fill to itself, so the two never compete.
        // Detached HEAD names its abbreviated commit; a fixture with no
        // branch pane draws nothing.
        let head_chip = self.panes.get("branches").and_then(|screen| {
            let Screen::Branches { view, .. } = screen else {
                return None;
            };
            view.read(cx).head_info()
        });

        // Themes: the picker's mouse door, the reference's `.theme-toggle` — a
        // square palette glyph to the left of Commands. One name —
        // `theme.picker` — for this button, the command list and whatever key
        // a config binds, so the doors cannot drift.
        let theme_button = {
            let me = me.clone();
            let ink = host.theme.dim_on(theme::Surface::Title);
            div()
                .id("theme-button")
                .debug_selector(|| "theme-button".to_string())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(28.0))
                .rounded(px(chrome::RADIUS))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(c.raised)))
                .on_click(move |_, _, cx| {
                    _ = me.update(cx, |this, cx| this.run_command("theme.picker", cx));
                })
                .child(chrome::icon("gitten/palette.svg", 15.0, ink))
                .into_any_element()
        };

        // Commands: the palette's mouse door. One name —
        // `commands.palette` — for this button, the menu adapter and
        // `cmd-k`, so the three cannot drift into three behaviors. The
        // reference draws it as plain muted text with a magnifier, not a
        // bordered control: the only button in the strip is Push.
        let commands_button = {
            let me = me.clone();
            let ink = host.theme.dim_on(theme::Surface::Title);
            div()
                .id("commands-button")
                .debug_selector(|| "commands-button".to_string())
                .flex_none()
                .flex()
                .items_center()
                .gap(px((ch * 0.7).round()))
                .text_size(px((f.size * chrome::TOPBAR_TEXT_SCALE).round()))
                .font_family(host.chrome_family.clone())
                .text_color(rgb(ink))
                .cursor_pointer()
                .hover(|s| s.text_color(rgb(c.fg)))
                .on_click(move |_, _, cx| {
                    _ = me.update(cx, |this, cx| this.run_command("commands.palette", cx));
                })
                .child(chrome::icon("gitten/search.svg", 15.0, ink))
                .child("Commands")
                .child(div().flex_none().child("\u{2318}K"))
                .into_any_element()
        };

        // Push: `repo.push`'s mouse door, labeled from the loaded upstream
        // distance — never a fresh read. `None` is unknowable and keeps
        // its em-dash; `Some(0)` is published and goes inert, because a
        // button that sent nothing would be the lie. Anything else sends
        // through the keyboard verb, whose refusals land verbatim in the
        // band — detached HEAD included, which is why it stays live.
        let push_button = self
            .panes
            .get("branches")
            .and_then(|screen| {
                let Screen::Branches { view, .. } = screen else {
                    return None;
                };
                view.read(cx).head_info()
            })
            .map(|info| {
                let live = !(info.branch && info.ahead == Some(0));
                let mut button = div()
                    .id("push-button")
                    .debug_selector(|| "push-button".to_string())
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(px(CHIP_H))
                    .px(chrome::gap_l(&host.font))
                    .bg(rgb(c.raised))
                    .border_1()
                    .border_color(rgb(c.border))
                    .rounded(px(chrome::RADIUS))
                    .text_size(px((f.size * chrome::TOPBAR_TEXT_SCALE).round()))
                    .font_family(host.chrome_family.clone());
                button = match live {
                    true => {
                        let me = me.clone();
                        button
                            .text_color(rgb(c.fg))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(c.keycap)).border_color(rgb(c.faint)))
                            .on_click(move |_, _, cx| {
                                _ = me.update(cx, |this, cx| this.run_command("repo.push", cx));
                            })
                    }
                    false => button.text_color(rgb(host.theme.dim_on(theme::Surface::Title))),
                };
                button.child(push_label(info.ahead)).into_any_element()
            });

        let error = self.error.as_ref().map(|e| e.summary.clone());
        let notice = self.notice.clone();
        let running = self.running.as_ref().map(|(label, at)| {
            // Whole seconds, and only once there is one to say: a job that
            // answers inside its first second reads as if it never ran.
            match at.elapsed().as_secs() {
                0 => SharedString::from(label.as_str()),
                s => SharedString::from(format!("{label} · {s}s")),
            }
        });
        let running = running
            .or_else(|| (self.refresh_pending > 0).then(|| "refreshing repository".into()))
            // The main view's own load, which does not ride the job queue:
            // said here rather than invented for it, because the band is the
            // one place a background something is spoken of.
            .or_else(|| self.loading.get().then(|| "loading diff".into()));
        let input = self.input.clone();

        // The one focusable element in the window, and where key dispatch enters
        // it: a capture-phase listener on the root, so a keystroke is translated
        // and resolved *before* anything nested can give it a private meaning.
        // Taking focus on the first frame is what puts this element on the
        // dispatch path at all.
        let desired_focus = input
            .as_ref()
            .map(|input| input.read(cx).focus_handle())
            .unwrap_or_else(|| self.focus.clone());
        if self.focused.as_ref() != Some(&desired_focus) {
            window.focus(&desired_focus, cx);
            self.focused = Some(desired_focus);
        }
        let mut root = div()
            .id("shell")
            .size_full()
            .v_flex()
            .bg(rgb(c.bg))
            .text_color(rgb(c.fg))
            // From the host, not a constant: `text_sm` was `rems(0.875)` — 14px —
            // and the family was hardcoded here while three other things
            // depended on which font it was.
            .text_size(px(f.size))
            .font_family(f.family.clone())
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::on_key))
            // The menu's four adapters. Each calls the same named dispatch a
            // key resolves to — see the note on the `actions!` above.
            .on_action(cx.listener(|this, _: &Quit, _, cx| this.native("quit", cx)))
            .on_action(
                cx.listener(|this, _: &CopySelection, _, cx| this.native("copy.selection", cx)),
            )
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.native("select.all", cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.native("settings", cx)))
            .on_action(
                cx.listener(|this, _: &ShowCommands, _, cx| this.native("commands.palette", cx)),
            )
            .on_action(
                cx.listener(|this, _: &CommitStaged, _, cx| this.native("workspace.commit", cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.native("workspace.toggle-sidebar", cx)
            }))
            // The destination's second rail, one chord for whichever stands:
            // the inspector in Changes, the branch timeline in History.
            .on_action(cx.listener(|this, _: &ToggleSecondary, _, cx| {
                this.native(
                    match this.workspace.destination {
                        views::workspace::Destination::Changes => "workspace.toggle-inspector",
                        views::workspace::Destination::History => "workspace.toggle-timeline",
                    },
                    cx,
                )
            }));

        // The wheel, heard first: capture phase on a paint-time probe, the same
        // trick the diff view's old one used, moved up to where the mode stack
        // and the keymap live. The rail-edge drag rides the same probe — a
        // pointer grabbed on a border outruns the strip the moment it moves,
        // so press, move and release are all heard here rather than on the
        // handle element, which only carries the cursor.
        {
            let me = cx.entity().downgrade();
            root = root.child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        // A live drag keeps its cursor wherever the pointer
                        // strays — a window-wide request outranks the hitbox
                        // styles anything under it asks for.
                        if me
                            .update(cx, |this, _| this.rail_drag.is_some())
                            .unwrap_or(false)
                        {
                            window.set_window_cursor_style(CursorStyle::ResizeColumn);
                        }
                        let wheel = me.clone();
                        window.on_mouse_event(move |ev: &ScrollWheelEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                _ = wheel.update(cx, |this, cx| this.on_wheel(ev, window, cx));
                            }
                        });
                        let press = me.clone();
                        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                _ = press.update(cx, |this, cx| this.on_rail_press(ev, window, cx));
                            }
                        });
                        let drag = me.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                _ = drag.update(cx, |this, cx| this.on_rail_drag(ev, window, cx));
                            }
                        });
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                _ = me.update(cx, |this, cx| this.on_rail_release(ev, cx));
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .h(px(0.)),
            );
        }

        // The strip's left inset is the rail's drawn width — read here, at
        // composition, the same place the rail's own width is read, drag
        // override included.
        let strip_rail_w = views::workspace::sidebar_draw_width(
            f32::from(window.viewport_size().width),
            self.workspace.sidebar_w,
        );
        root = root
            .child(
                div()
                    .flex_none()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(chrome::gap_l(&host.font))
                    .h(px(TITLE_H))
                    // The window has no titlebar of its own any more, so the
                    // traffic lights are drawn *into* this strip and the title
                    // has to start after them. The padding is the rail's
                    // drawn width because the title aligns with the content
                    // column — it rides the sidebar's own spring below, so the
                    // title tracks the sliding edge instead of jumping to the
                    // end state. A settled collapsed rail leaves the strip's
                    // toggle as the thing to clear instead.
                    // (Set by `.with_spring` at the end of the chain.)
                    .pr(px((ch * 1.7).round()))
                    .bg(rgb(c.title_bg))
                    .border_b_1()
                    .border_color(rgb(c.border))
                    .text_size(px((f.size * chrome::TITLE_TEXT_SCALE).round()))
                    // The strip names the repository and is read; raw dim is
                    // under the text floor here (3.37), so it resolves against
                    // the strip it is drawn on.
                    .text_color(rgb(host.theme.dim_on(theme::Surface::Title)))
                    // The one thing in the strip that is allowed to shrink, and
                    // everything else is `flex_none`. A repository is the part of
                    // a title a reader can reconstruct; a button pushed off the
                    // right edge — which is what a strip of `flex_none`
                    // children and no `min_w_0` did — is a control that no
                    // longer exists.
                    .child(
                        // The left rail's mouse door, and the only sidebar
                        // control that survives the rail itself: absolute,
                        // after the lights, because the strip's flow padding
                        // is the rail's width — which is gone when the rail
                        // is. `cmd-b`, the View menu item and this button all
                        // name `workspace.toggle-sidebar`; the command is the
                        // one place the act lives.
                        div()
                            .id("sidebar-toggle")
                            .debug_selector(|| "sidebar-toggle".to_string())
                            .absolute()
                            .left(px(LIGHTS_W + 8.0))
                            .top(px((TITLE_H - CHIP_H) / 2.0))
                            .size(px(CHIP_H))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(chrome::RADIUS))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(c.raised)))
                            .on_click({
                                let me = me.clone();
                                move |_, _, cx| {
                                    _ = me.update(cx, |this, cx| {
                                        this.run_command("workspace.toggle-sidebar", cx)
                                    });
                                }
                            })
                            .child(chrome::icon(
                                if self.workspace.sidebar_collapsed {
                                    "icons/panel-left-open.svg"
                                } else {
                                    "icons/panel-left-close.svg"
                                },
                                15.0,
                                host.theme.dim_on(theme::Surface::Title),
                            )),
                    )
                    .child(
                        div()
                            .id("project-title")
                            .flex_shrink(1.0)
                            .min_w_0()
                            .mr(chrome::gap_m(&host.font))
                            .overflow_hidden()
                            // Start-ellipsis — the truncation call the
                            // no-repo fallback uses too: the *name*, the
                            // last segment, is the part being scanned; the
                            // parent is the part to sacrifice.
                            .whitespace_nowrap()
                            .text_ellipsis_start(),
                    )
                    // The branch control: HEAD's branch glyph, then the name
                    // the head read above the strip spelled. The reference
                    // draws this as plain text in the strip — no chip, no
                    // border — so the name is the only thing with weight and
                    // the `from <base>` beside it is the strip's dim.
                    .children(head_chip.map(|info| {
                        let me = me.clone();
                        // The base half's ink, spelled once here for the
                        // control and the `from` below it.
                        let dim = rgb(host.theme.dim_on(theme::Surface::Title));
                        div()
                            .id("branch-control")
                            .debug_selector(|| "branch-control".to_string())
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px((ch * 0.7).round()))
                            .text_size(px((f.size * chrome::TOPBAR_TEXT_SCALE).round()))
                            .font_family(host.chrome_family.clone())
                            .whitespace_nowrap()
                            // The control focuses the branches pane through
                            // the same name the `3` key resolves to.
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(c.fg)))
                            .on_click(move |_, _, cx| {
                                _ = me
                                    .update(cx, |this, cx| this.run_command("branches.focus", cx));
                            })
                            // The branch glyph, tinted like the strip's
                            // secondary text. A real SVG in the asset source,
                            // never a codepoint the configured face may not
                            // carry.
                            .child(chrome::icon(
                                "gitten/branch.svg",
                                15.0,
                                host.theme.dim_on(theme::Surface::Title),
                            ))
                            .child(div().flex_none().text_color(rgb(c.fg)).child(info.chip))
                            // The base the branch reads as `from`: spelled
                            // halves, no per-frame format — the name above
                            // and these two ride the same dim the strip
                            // resolves its secondary text in. Hidden on
                            // narrow windows per the reference's 1150px tier.
                            .children(info.base.filter(|_| !narrow).map(|base| {
                                // A row, not a stack: without `.flex` the two
                                // halves lay out as blocks and `from` sits on
                                // its own line under nothing.
                                div()
                                    .flex_none()
                                    .flex()
                                    .text_color(dim)
                                    .child(" from ")
                                    .child(base)
                            }))
                            .children(info.drift.map(|drift| {
                                // Each arrow in its own ink — ↑ outgoing in the
                                // staged green, ↓ incoming in the unstaged red —
                                // so the direction reads before the number
                                // does. Both clear the text floor raw on the
                                // strip. The ` · ` opener and the spaces ride
                                // in dim, where the ink is invisible either
                                // way, so the spelled width is exactly what
                                // the budget above costed.
                                let dim = rgb(host.theme.dim_on(theme::Surface::Title));
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .child(div().flex_none().text_color(dim).child(" · "))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(rgb(host.theme.diff.adds_fg))
                                            .child(drift.up),
                                    )
                                    .child(div().flex_none().text_color(dim).child(" "))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(rgb(host.theme.diff.dels_fg))
                                            .child(drift.down),
                                    )
                            }))
                    }))
                    // Pushes the right-edge controls off the title and takes the
                    // clicks that land between them, so a stray click on the
                    // title bar does not fall through to whatever is under it.
                    .child(div().flex_grow(1.0))
                    .child(theme_button)
                    .child(commands_button)
                    .children(push_button)
                    // The strip's left inset is the rail's drawn width: same
                    // spring, same target, so the two step in lockstep and the
                    // title never leaves the column it names. The collapsed end
                    // is the toggle's width — the control the rail leaves
                    // behind is the thing the title must clear.
                    .with_spring(
                        "title-strip-inset",
                        views::workspace::rail_spring(self.workspace.sidebar_collapsed),
                        move |d, v| {
                            let collapsed = LIGHTS_W + CHIP_H + 16.0;
                            d.pl(px(collapsed + (strip_rail_w - collapsed) * v.max(0.0)))
                        },
                    ),
            )
            // The middle is the workspace — header, grouped sidebar,
            // file diff, inspector slot — composed once here at the viewport
            // the window handed over.
            .child(self.workspace_body(window, cx))
            .children(input)
            // The menu itself is deferred at priority 1. Its transparent
            // priority-0 backdrop blocks the rest of the window without
            // covering the menu, so capture can leave overlay wheel ownership
            // alone without exposing the native list scroller underneath.
            .children(self.open.is_some().then(menu::backdrop))
            // The project menu, off the title that opened it: the recent
            // repositories and the `Open other…` row.
            .children(
                (self.open == Some(Open::Project)).then(|| self.project_menu(&host, window, cx)),
            )
            // The focused pane's panel: derived, so it is up exactly while
            // the keyboard sits on a pane this destination cannot draw —
            // `3` for branches, `5` for stashes — carrying its own scrim.
            .children(self.panel(&host, window, cx))
            // The status bar: where the keyboard is, and what the nearest
            // keys do. A sentence owed to the user — an error, a job's own
            // finish, an armed question — takes the hints' place rather than
            // a band of its own: it is the one strip already being read, and
            // an armed question competing with key hints for a row is two
            // things saying "look at me" where one will do. An error wins
            // over a notice: it describes what failed, the notice describes
            // what was tried since. A prompt empties the hints honestly —
            // its field owns the keyboard and speaks for itself.
            .child({
                // The question's answers, when the sentence on screen is a
                // question and not an error: one button per answer plus
                // Cancel. Clicking runs the same names the palette would —
                // the arm/execute logic, disarm, and errors are the
                // command's own — and Cancel runs back, the Esc path.
                // Read before `message` below moves `error`.
                let answers: &[Answer] = match (&error, &notice) {
                    (None, Some(Notice::Question { answers, .. })) => answers,
                    _ => &[],
                };
                let questioning =
                    error.is_none() && matches!(notice, Some(Notice::Question { .. }));
                let message = error
                    .map(|e| (e, c.error))
                    // A question takes the error's ink and not this: quiet is
                    // what hid the arm, and the one sentence a second press
                    // spends is the one being read.
                    .or_else(|| {
                        notice.as_ref().map(|n| match n {
                            Notice::Info(text) => (
                                text.as_str().into(),
                                host.theme.dim_on(theme::Surface::Status),
                            ),
                            Notice::Question { text, .. } => (text.as_str().into(), c.error),
                        })
                    })
                    .or_else(|| running.map(|n| (n, host.theme.dim_on(theme::Surface::Status))));
                // The bar's fixed left-half segments, spelled from loaded
                // state and memoized on their inputs: the hints shrink by
                // exactly what they spend, and the bar reads the same
                // spelling. Computed for both branches — the memo makes an
                // unneeded spelling a key comparison and three refcounts.
                let leading = self.status_leading(cx);
                // An error says how to leave, where it stands: `esc` dismisses,
                // the message key opens the full text.
                let exits = self
                    .error
                    .as_ref()
                    .map(|_| SharedString::from("· esc dismiss · ` full text"));
                match message {
                    Some((text, ink)) => div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(chrome::gap_l(&host.font))
                        .h(px(chrome::STATUS_H))
                        .px(chrome::gap_l(&host.font))
                        .bg(rgb(c.status_bg))
                        .border_t_1()
                        .border_color(rgb(c.border))
                        .text_color(rgb(host.theme.dim_on(theme::Surface::Status)))
                        .text_size(px((host.font.size * chrome::STATUS_TEXT_SCALE).round()))
                        .child(div().min_w_0().truncate().text_color(rgb(ink)).child(text))
                        // The answers, when the sentence is a question: action
                        // ink for the doing, furniture ink for the leaving.
                        // Each id names its row so a second answer never
                        // steals the first one's clicks.
                        .children(answers.iter().enumerate().map(|(i, answer)| {
                            let command = answer.command;
                            div()
                                .id(SharedString::from(format!("band-answer-{i}")))
                                .flex_none()
                                .cursor_pointer()
                                .text_color(rgb(c.accent))
                                .child(answer.label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_command(command, cx);
                                }))
                        }))
                        .children(questioning.then(|| {
                            div()
                                .id("band-cancel")
                                .flex_none()
                                .cursor_pointer()
                                .text_color(rgb(host.theme.quiet_on(c.status_bg)))
                                .child("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.run_command("back", cx);
                                }))
                        }))
                        // An error says how to leave, in the faint ink of
                        // furniture: the summary is the sentence, this is the
                        // small print. No live key, no piece — the help
                        // overlay's rule.
                        .children(exits.map(|e| {
                            div()
                                .flex_none()
                                .text_color(rgb(host.theme.quiet_on(c.status_bg)))
                                .child(e)
                        }))
                        .into_any_element(),
                    None => div()
                        .id("statusbar")
                        .debug_selector(|| "statusbar".to_string())
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(chrome::STATUS_H))
                        .px(px(14.0))
                        .border_t_1()
                        .border_color(rgb(c.border))
                        .bg(rgb(c.title_bg))
                        .font_family(host.chrome_family.clone())
                        .text_size(px(10.0))
                        .text_color(rgb(host.theme.dim_on(theme::Surface::Title)))
                        .child(
                            div()
                                .flex()
                                .gap(px(10.0))
                                .children(leading.iter().cloned().map(|text| div().child(text))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(14.0))
                                // The mouse's refresh: the wave `R` raises,
                                // reachable without the keyboard, and absent
                                // over a fixture — there is nothing behind
                                // the rows to re-read.
                                .when(self.repo.is_some(), |d| {
                                    d.child(
                                        div()
                                            .id("statusbar-refresh")
                                            .cursor_pointer()
                                            .child(
                                                match host.keys.keys_for("repo.refresh").first() {
                                                    Some(key) => SharedString::from(format!(
                                                        "Refresh  {key}"
                                                    )),
                                                    None => SharedString::from("Refresh"),
                                                },
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.run_command("repo.refresh", cx)
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .id("workspace-commands")
                                        .cursor_pointer()
                                        .child("Commands  ⌘K")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.run_command("commands.palette", cx)
                                        })),
                                ),
                        )
                        .into_any_element(),
                }
            })
            .children(overlay.map(|(frames, rows, heap, load)| {
                div()
                    .flex_none()
                    .v_flex()
                    .px(chrome::gap_xl(&host.font))
                    .py(chrome::gap_m(&host.font))
                    .gap(chrome::gap_s(&host.font))
                    .bg(rgb(c.status_bg))
                    .border_t_1()
                    .border_color(rgb(c.border))
                    .text_color(rgb(host.theme.dim_on(theme::Surface::Status)))
                    .child(
                        div()
                            .flex()
                            .gap(chrome::gap_xxl(&host.font))
                            .child(div().text_color(rgb(c.accent)).child(frames))
                            .child(rows)
                            .child(heap),
                    )
                    // Read — it is the load number — so through `quiet_on`.
                    .child(
                        div()
                            .text_color(rgb(host.theme.quiet_on(c.status_bg)))
                            .child(load),
                    )
            }))
            // The Commands palette over everything but the message: the
            // same deferred, occluding centered-panel shape as the commit
            // dialog. It lists runnable named commands, not keys.
            .children(
                self.theme_picker_open
                    .then(|| self.render_theme_picker(window, cx)),
            )
            .children(self.palette_open.then(|| self.render_palette(window, cx)))
            // The message overlay, over even the palette: it exists because the
            // band's one truncated line was not the whole of git's answer, so
            // the whole of the answer is the one thing it must show.
            .children(
                self.show_message
                    .then_some(self.error.as_ref())
                    .flatten()
                    .map(|error| {
                        let me = cx.entity().downgrade();
                        let close = modal::close_button(&host, "message-close")
                            .on_click(move |_, _, cx| {
                                _ = me.update(cx, |this, cx| {
                                    this.show_message = false;
                                    cx.notify();
                                });
                            })
                            .into_any_element();
                        message_overlay(error, &host, Some(close))
                    }),
            );
        root
    }
}

/// The error's whole answer, word-wrapped, over everything. The heading names
/// the panel; the glance is git's own first line in the error's ink, and the
/// body is everything git said, argv prefix included — the band's one truncated
/// line is the glance, this is the reading. No `whitespace_nowrap`: a long
/// answer wraps, because a panel that clips its tail is the band with more
/// room.
pub(crate) fn message_overlay(
    error: &GitError,
    host: &Host,
    close: Option<AnyElement>,
) -> AnyElement {
    // The box around the answer — scrim, border, paint order — is the shared
    // centered panel's, the way the help panel's is. What is here is only the
    // glance and the record.
    modal::centered(
        host,
        modal::Width::Max(720.0),
        vec![
            modal::heading(host, "Message", close).into_any_element(),
            div()
                .flex_none()
                .text_size(px(13.0))
                .text_color(rgb(host.theme.chrome.error))
                .child(error.summary.clone())
                .into_any_element(),
            div()
                .min_h_0()
                .overflow_hidden()
                .child(error.full.clone())
                .into_any_element(),
            modal::hint(host, "esc dismiss"),
        ],
    )
}
