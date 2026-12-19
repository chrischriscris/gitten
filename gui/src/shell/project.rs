use super::*;

/// The repository as the title strip spells it: `(parent, name)` with the
/// parent under `~` when it is under home and ending in `/`, so the two halves
/// concatenate back into the path — `("~/src/", "plait")`. A path with no name
/// to give (the filesystem root) puts everything in the bright half rather
/// than drawing nothing.
pub(crate) fn repo_title(
    path: &std::path::Path,
    home: Option<&std::path::Path>,
) -> (String, String) {
    let shown = match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    };
    // Drop a trailing slash so the cut lands on the name — unless the slash
    // *is* the path, which is the root and the one name it has.
    let trimmed = shown.trim_end_matches('/');
    let shown = match trimmed.is_empty() {
        true => shown.as_str(),
        false => trimmed,
    };
    let (dir, name) = gitten_core::path::split_dir_name(shown);
    match name.is_empty() {
        true => (String::new(), format!("{dir}{name}")),
        false => (dir.to_string(), name.to_string()),
    }
}

/// `$HOME`, read once for the process: the title strip asks every frame and an
/// environment lookup is not a per-frame cost worth paying for a string that
/// does not change.
pub(crate) fn home() -> Option<&'static std::path::Path> {
    static HOME: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    HOME.get_or_init(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
        .as_deref()
}

/// Two repository paths naming the same checkout: equal once canonicalised,
/// or equal as written when one of them cannot be. The recent file and the
/// window meet through this rather than through strings, because one side
/// may have recorded a path whose symlink has since moved.
pub(crate) fn same_project_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// What the path field's text means: trimmed, `~`-expanded, and resolved
/// against the current repository's parent when relative — projects live
/// beside each other far more often than under the launch directory — with
/// the launch directory behind that when there is no parent to join.
pub(crate) fn expand_project_path(text: &str, current: &std::path::Path) -> std::path::PathBuf {
    let trimmed = text.trim();
    let expanded = match trimmed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => match home() {
            Some(dir) => dir.join(rest.trim_start_matches('/')),
            None => std::path::PathBuf::from(trimmed),
        },
        _ => std::path::PathBuf::from(trimmed),
    };
    if expanded.is_relative() {
        let base = current
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| current.to_path_buf()));
        base.join(expanded)
    } else {
        expanded
    }
}

impl DevShell {
    /// `project.switch`. Opens the recent-repositories menu off the title —
    /// or closes it, when it is what is open. The rows are loaded here and
    /// read while the menu stands, never per frame: reading them is file
    /// I/O, and the render path does none.
    pub(crate) fn toggle_project_menu(&mut self, cx: &mut Context<Self>) {
        if self.open == Some(Open::Project) {
            self.open = None;
            cx.notify();
            return;
        }
        let Some((current, _)) = self.repo.clone() else {
            self.set_notice("this view has no repository to switch from");
            return;
        };
        // Current first: the menu reads most-recent-first, and the window
        // just touched this one. The file names what was opened; the window
        // names where it is — a record that failed still gets its tick in
        // its own menu.
        let mut listed = vec![current];
        for found in gitten_app::projects::load() {
            if !listed.iter().any(|at| same_project_path(at, &found)) {
                listed.push(found);
            }
        }
        self.projects = listed;
        self.open = Some(Open::Project);
        cx.notify();
    }

    /// `project.open`, and the project menu's `Open other…` row. A path
    /// field over the window, starting from the current repository so a
    /// sibling is a filename away; accepting switches, cancelling keeps.
    pub(crate) fn begin_project_path(&mut self, cx: &mut Context<Self>) {
        let Some((path, _)) = self.repo.clone() else {
            self.set_notice("this view has no repository to switch from");
            return;
        };
        self.open = None;
        let start = path.to_string_lossy().to_string();
        let input = cx.new(|cx| input::Input::new("project", "repository path", start, cx));
        self.open_input(input, cx);
        // After `open_input`, which may have cancelled a previous prompt.
        self.prompt = Some(Prompt::ProjectPath);
    }

    /// The accepted path-field text: expanded against the current
    /// repository and switched onto, or a sentence when it opens nothing.
    pub(crate) fn project_path_entered(&mut self, text: String, cx: &mut Context<Self>) {
        let Some((current, _)) = self.repo.clone() else {
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        self.switch_repo(expand_project_path(&text, &current), cx);
    }

    /// `project.browse`: the system file picker aimed at a repository. The
    /// panel is the platform's own — `NSOpenPanel` on macOS, whatever GPUI
    /// sits on elsewhere — so no dependency and no `cfg` buys it, and the
    /// typed path stays on `project.open` for the keyboard. A choice lands
    /// in [`DevShell::switch_repo`], which validates before it moves
    /// anything; cancelling lands nowhere.
    pub(crate) fn browse_for_project(&mut self, cx: &mut Context<Self>) {
        if self.repo.is_none() {
            self.set_notice("this view has no repository to browse from");
            return;
        }
        self.open = None;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a repository".into()),
        });
        cx.spawn(async move |shell, cx| {
            // Cancelled, or the platform refused: the first is silence, the
            // second a sentence — a picker that cannot open says so once.
            let chosen = match picked.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(problem)) => {
                    _ = shell.update(cx, |shell, cx| {
                        shell.set_notice(format!("the file picker failed: {problem}"));
                        cx.notify();
                    });
                    None
                }
            };
            if let Some(path) = chosen {
                _ = shell.update(cx, |shell, cx| shell.switch_repo(path, cx));
            }
        })
        .detach();
        cx.notify();
    }

    /// A pick in the project menu. Repository rows switch; the two footer
    /// rows leave the menu for the path field and the system picker.
    pub(crate) fn pick_project(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.projects.len() {
            // The footers, in order: the typed path first, then the file
            // manager. Both close the menu on their way through.
            if index == self.projects.len() {
                self.begin_project_path(cx);
            } else {
                self.browse_for_project(cx);
            }
            return;
        }
        let next = self.projects[index].clone();
        self.open = None;
        self.switch_repo(next, cx);
    }

    /// `project.next` / `project.prev`. Steps through the recent file from
    /// the current repository, wrapping; a file naming only this window
    /// says so instead of switching in place.
    pub(crate) fn cycle_project(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some((current, _)) = self.repo.clone() else {
            self.set_notice("this view has no repository to switch from");
            return;
        };
        let listed = gitten_app::projects::load();
        if listed.is_empty() {
            self.set_notice("no recent projects");
            return;
        }
        let count = listed.len();
        // From the current repository when it is listed, else from outside
        // the file on the side being left — an unlisted window cycles the
        // file from its head either way.
        let mut at = match listed.iter().position(|p| same_project_path(p, &current)) {
            Some(i) => i as isize,
            None => {
                if by > 0 {
                    -1
                } else {
                    count as isize
                }
            }
        };
        for _ in 0..count {
            at = (at + by).rem_euclid(count as isize);
            if !same_project_path(&listed[at as usize], &current) {
                let next = listed[at as usize].clone();
                self.switch_repo(next, cx);
                return;
            }
        }
        self.set_notice("no other recent project");
    }

    /// Moves the whole window onto another repository, in place.
    ///
    /// The entities stay: each screen is re-aimed at the new path and the
    /// next refresh wave re-acquires every row through the same
    /// generation-guarded rails a write's finish rides. What cannot ride
    /// along is named and reset: the main view's rows (a commits window's
    /// diff has no source of its own), the pending diff request, the memos
    /// keyed on the old path, and the session key. A path that opens no
    /// repository costs a sentence in the band — the old repository stands
    /// untouched — and drops out of the recent file.
    pub(crate) fn switch_repo(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        let Some((old_path, _)) = self.repo.clone() else {
            self.set_notice("this view has no repository to switch from");
            return;
        };
        // A prompt or menu may still stand over the old repository; both
        // decide about rows that are about to be somebody else's.
        if self.input.is_some() {
            self.close_input(false, cx);
        }
        self.open = None;
        let path = path.canonicalize().unwrap_or(path);
        if same_project_path(&path, &old_path) {
            gitten_app::projects::record(&path);
            let (dir, name) = repo_title(&path, home());
            self.set_notice(format!("already in {dir}{name}"));
            cx.notify();
            return;
        }
        let handle = gitten_git::open(&path);
        if let Err(problem) = handle.status() {
            gitten_app::projects::remove(&path);
            self.set_notice(format!("cannot open {}: {problem}", path.display()));
            cx.notify();
            return;
        }
        // The old position is saved under the old key before anything moves.
        if let Some(top) = self.session_top(cx) {
            session::save(
                &session::Session {
                    key: self.session_key.clone(),
                    top,
                    sidebar_w: self.workspace.sidebar_w,
                    inspector_w: self.workspace.inspector_w,
                    timeline_w: self.workspace.timeline_w,
                    split: Some(self.workspace.split_fraction),
                },
                &self.session_path,
            );
        }
        // A new epoch: in-flight batches from the old repository fail both
        // guards — `refresh_id` here, the generation in their apply halves —
        // and every screen below the new target re-acquires.
        self.generation = self.generation.advance();
        self.invalidate_refresh();
        self.repo = Some((path.clone(), handle.clone()));
        let for_diff = handle.clone();
        self.rediff = Some(Rc::new(
            move |host: &Host, over: &Overrides, revision: &str| {
                gitten_git::diff(for_diff.as_ref(), revision, &host.differ, over)
            },
        ));
        for screen in self.panes.iter_mut() {
            screen.retarget(&path);
        }
        self.main.retarget(&path);
        // The main view's rows belong to the old repository, and a commits
        // window's diff carries no source to re-acquire from — it loads off
        // the cursor — so it is rebuilt empty. The wave below ends in
        // `finish_refresh`, which schedules the new HEAD's diff through the
        // ordinary rails; scheduling here would aim at the old cursor.
        if self.has_column {
            let host = config::host(cx);
            let view = cx.new(|cx| views::diff::Diff::new(Vec::new(), host.clone(), cx));
            // A rebuilt entity opens in the middle; the workspace's
            // remembered fraction is what it should stand at — the same
            // carry-over the rail widths get on a switch.
            let split = self.workspace.split_fraction;
            view.update(cx, |v, cx| v.set_divider(split, &host, cx));
            self.main = Screen::diff(view, None, self.generation, "");
        }
        *self.head.borrow_mut() = None;
        self.request.set(self.request.get().saturating_add(1));
        self.loading.set(false);
        self.error = None;
        self.error_is_load = false;
        self.title_memo.borrow_mut().take();
        // The scroll the new repository file remembers, applied once the
        // wave lands — scrolling an empty list first would clamp it away.
        let view = View::parse(self.which).unwrap_or(View::Commits);
        let source = match self.panes.get("commits") {
            Some(Screen::Commits { source, .. }) => Some(source.clone()),
            _ => match &self.main {
                Screen::Diff { source, .. } => source.borrow().clone(),
                _ => None,
            },
        };
        let key = source
            .as_ref()
            .map(|s| s.key(view))
            .unwrap_or_else(|| format!("{}:{}:", self.which, path.to_string_lossy()));
        self.session_key = key.clone();
        if let Some(session) = session::restore(&key, &self.session_path) {
            self.pending_restore = Some(session.top);
            // The remembered rail widths belong to the session as much as
            // the row does — a repository that has one gets its layout back
            // whole, not just its scroll position.
            self.workspace.sidebar_w = session.sidebar_w;
            self.workspace.inspector_w = session.inspector_w;
            self.workspace.timeline_w = session.timeline_w;
            self.set_split(session.split.unwrap_or(views::split::SPLIT_HALF), cx);
        }
        gitten_app::projects::record(&path);
        self.refresh_stale(cx);
        let (dir, name) = repo_title(&path, home());
        self.set_notice(format!("switched to {dir}{name}"));
        cx.notify();
    }

    /// The first visible row of whichever view the session file tracks: the
    /// commit list's, when the window has one, else the main diff's — the
    /// same two places startup restores from.
    pub(crate) fn session_top(&self, cx: &App) -> Option<usize> {
        if let Some(Screen::Commits { view, .. }) = self.panes.get("commits") {
            return Some(view.read(cx).top.get());
        }
        if let Screen::Diff { view, .. } = &self.main {
            return Some(view.read(cx).top.get());
        }
        None
    }

    /// Scrolls the session-tracked view back to a saved row: the commit
    /// list's cursor and viewport, or the main diff's. Runs after a switch's
    /// refresh wave, when new rows are standing to be scrolled through.
    pub(crate) fn restore_session_top(&mut self, top: usize, cx: &mut Context<Self>) {
        let host = config::host(cx);
        if let Some(Screen::Commits { view, .. }) = self.panes.get("commits") {
            let view = view.clone();
            view.update(cx, |held, _| {
                held.scroll_to(top, &host);
                held.go_to(top, &host);
            });
        } else if let Screen::Diff { view, .. } = &self.main {
            let view = view.clone();
            let held = view.read(cx);
            held.scroll_to(top, &host);
            held.go_to(top, &host);
        }
        cx.notify();
    }

    /// The project menu's floating list: the recent repositories under the
    /// title that opened it, plus an `Open other…` row that trades the menu
    /// for the path field and a `Browse…` row that trades it for the system
    /// file picker. Hung below the strip at the title's own inset and
    /// clamped to the window, like the context menu; deferred past the
    /// regions and occluding, for the same reasons. The rows come from
    /// [`DevShell::projects`], loaded when the menu opened — building them
    /// reads no file.
    pub(crate) fn project_menu(
        &self,
        host: &Host,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &host.theme.chrome;
        let f = &host.font;
        let me = cx.entity().downgrade();
        let listed = self.projects.len();
        let mut labels: Vec<String> = self
            .projects
            .iter()
            .map(|path| {
                let (dir, name) = repo_title(path, home());
                format!("{dir}{name}")
            })
            .collect();
        labels.push("Open other…".to_string());
        labels.push("Browse…".to_string());
        // Wide enough for the longest row, from the font rather than a
        // constant — the same reason `font.advance` exists at all.
        let widest = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        let w = (widest as f32 + 4.0) * f.advance * f.size + 16.0;
        let h = labels.len() as f32 * menu::ROW_H + 2.0 * 4.0 + 2.0;
        let at = crate::menu::clamped(
            point(px(LIGHTS_W), px(TITLE_H)),
            window.viewport_size(),
            w,
            h,
        );
        let list = div()
            .id("project-menu")
            .absolute()
            .top(at.y)
            .left(at.x)
            .w(px(w))
            .py_1()
            .bg(rgb(c.title_bg))
            .border_1()
            .border_color(rgb(c.faint))
            .rounded(px(chrome::RADIUS))
            .text_size(px(f.size))
            .font_family(f.family.clone())
            // Without this the menu is drawn but the rows beneath it get the
            // clicks: hit-testing is paint order, and an absolutely
            // positioned child claims nothing it covers on its own.
            .occlude()
            // A menu that only closes by choosing something is a menu you
            // cannot change your mind about; the backdrop above already
            // stands for any open menu.
            .on_mouse_down_out({
                let me = me.clone();
                move |_, _, cx| {
                    _ = me.update(cx, |this, cx| {
                        this.open = None;
                        cx.notify();
                    });
                }
            })
            .children(labels.iter().enumerate().map(|(i, label)| {
                let me = me.clone();
                // Row zero is the window's own repository — the menu opens
                // with it first — and carries the tick.
                let here = i == 0 && listed > 0;
                div()
                    .id(("project-row", i))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(menu::ROW_H))
                    .px_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(c.status_bg)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(if here { c.accent } else { c.fg }))
                            .child(label.clone()),
                    )
                    .children(here.then(|| {
                        Icon::new(IconName::Check)
                            .size(px(14.0))
                            .text_color(rgb(c.accent))
                    }))
                    .on_click(move |_, _, cx| {
                        _ = me.update(cx, |this, cx| {
                            this.pick_project(i, cx);
                        });
                    })
            }));
        deferred(list).with_priority(1).into_any_element()
    }
}
