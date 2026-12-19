use super::*;

pub(crate) type RefreshValue = Box<dyn std::any::Any + Send>;
pub(crate) type ApplyRefresh = dyn FnOnce(RefreshValue, &Host, &mut App) -> Result<(), String>;

/// The write rails, handed to every pane command: the repository this window
/// opened on, and the one queue every job rides.
///
/// Owned clones rather than borrows — a refcount and a channel sender each —
/// because a command speaks *between* acquiring the rails and aiming the
/// write (the discard that clears its own question from the band), and an
/// extension may want to keep a half past the call. Both copies are cheap by
/// design; nothing here was meant to be held.
///
/// Passed by reference so a command can aim a write without owning either
/// half — which is what makes rule 1 true for verbs rather than merely said:
/// a compiled-in extension pane stages through exactly these two things that
/// `files.stage` does, and a fixture window hands `None`, whose honest answer
/// is the notice a built-in gives. `None` is also all a drawing-only command
/// ever sees of them.
#[derive(Clone)]
pub struct Writes {
    pub(crate) repo: gitten_git::Handle,
    pub(crate) submit: Submitter,
}

impl Writes {
    /// Queues one job. False is the queue rejecting work — the window is
    /// going away — and saying so is the caller's, who knows what was tried.
    pub fn send(&self, job: Box<dyn Job>) -> bool {
        self.submit.submit(job).is_ok()
    }
}

/// A pane-owned refresh split at the thread boundary: pure blocking load, then
/// GPUI apply. The shell schedules both halves without knowing the tenant's data
/// type, which is what lets a files or extension pane refresh without joining a
/// central acquisition enum.
pub struct Refresh {
    pub(crate) generation: Generation,
    pub(crate) load: Box<dyn FnOnce() -> Result<RefreshValue, String> + Send>,
    pub(crate) apply: Box<ApplyRefresh>,
}

impl Refresh {
    pub fn new<T: Send + 'static>(
        generation: Generation,
        load: impl FnOnce() -> Result<T, String> + Send + 'static,
        apply: impl FnOnce(T, &Host, &mut App) -> Result<(), String> + 'static,
    ) -> Self {
        Self {
            generation,
            load: Box::new(move || load().map(|value| Box::new(value) as RefreshValue)),
            apply: Box::new(move |value, host, cx| {
                let value = value
                    .downcast::<T>()
                    .map_err(|_| "pane refresh returned the wrong data type".to_string())?;
                apply(*value, host, cx)
            }),
        }
    }
}

/// One pane tenant, independent of how the shell lays panes out.
///
/// Built-ins and compiled-in extensions enter through the same object-safe
/// seam. Only drawing, local command behavior and optional repository refresh
/// live here; stable naming, placement and focus belong to [`panes::Panes`].
pub trait Pane {
    /// Spelled for out-of-tree panes: no in-tree caller since the keymap
    /// driving went away, but an extension pane implements this seam in a
    /// production build, so it must exist outside `cfg(test)`.
    #[allow(dead_code)]
    fn mode(&self) -> &'static str;

    /// Spelled for tests and out-of-tree panes: no in-tree caller since the
    /// stack deletion, but an extension pane implements this seam in a
    /// production build, so it must exist outside `cfg(test)`.
    #[allow(dead_code)]
    fn label(&self, cx: &App) -> String;

    /// A tenant-owned repository refresh. The load half must contain every
    /// blocking operation; the apply half is the only half allowed to touch a
    /// GPUI entity. A pane not backed by the current repository returns `None`.
    fn refresh(
        &self,
        _generation: Generation,
        _host: &Host,
        _overrides: &Overrides,
        _repo: gitten_git::Handle,
    ) -> Option<Refresh> {
        None
    }

    /// Runs one of this pane's commands. `writes` is [`Writes`] when the
    /// window sits on a repository — the same handle and queue a built-in
    /// verb uses — and the pane answers for itself whether it can act on
    /// them. False is "not one of mine", and the caller says so.
    fn run(&self, _command: &str, _host: &Host, _writes: Option<&Writes>, _cx: &mut App) -> bool {
        false
    }

    fn select(&self, _all: bool, _cx: &mut App) -> bool {
        false
    }

    /// The command names [`run`](Self::run) answers. The window's
    /// availability is strict, so a name not declared here is refused
    /// before the pane is asked — and one declared is listed in the palette
    /// beside the built-ins, which is what makes an extension's verb as
    /// reachable as a shipped one.
    fn commands(&self) -> &[&'static str] {
        &[]
    }
}

/// Which of the window's two regions the keyboard is in.
///
/// Two targets, because the design has two: the lists — the left stack's
/// four panes, all on screen at once — and the diff filling the rest. The focused region carries the accent edge, and
/// [`Modes`] is rebuilt from this — a list's keys move that list, the diff's
/// keys scroll the diff — which is why there is no third state to forget to
/// route.
///
/// Which *list* has the keyboard is not a spot of its own: it is
/// [`panes::Panes`]' focused tenant, the same registry that decides what the
/// stack's commit section draws when an extension pane takes it over. One
/// section and another differ in where they draw, never in what the keyboard
/// means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    /// Some list — a stack section, an extension pane standing in for the
    /// commit list — holds the keyboard.
    List,
    /// The diff main view.
    Main,
}

/// One pane tenant. Built-ins keep repository metadata beside their typed GPUI
/// view; extensions enter through [`Screen::Custom`].
///
/// **This is the typed adapter between dispatch and drawing.** [`Modes`] name
/// what is live, [`Keymap::resolve`] names what a key meant, and the match on
/// that name lives in exactly one place — [`DevShell::run_command`]. What lands
/// here is everything a *screen* can be asked to do, as methods, so no command
/// decision ever has to reach into drawing code to find out what is showing.
#[derive(Clone)]
pub(crate) enum Screen {
    Commits {
        view: Entity<views::commits::Commits>,
        source: Source,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    /// The diff main view. The one tenant that is not a stack list: it fills
    /// the right side of the window whatever the stack shows.
    ///
    /// Its revspec lives behind a cell because it *changes* while the tenant
    /// does not — every selection change re-aims the same view at another
    /// commit, so the screen is built once with `None` (nothing loaded yet)
    /// and re-aimed from [`DevShell::schedule_main_diff`]. A fixture or patch
    /// launch builds it once with its own source and nothing ever rewrites it.
    Diff {
        view: Entity<views::diff::Diff>,
        source: Rc<RefCell<Option<Source>>>,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    /// The working tree. No `Source`: it is always about the repository the
    /// window opened on, and a fixture — which has no working tree at all —
    /// simply never gets one registered.
    Files {
        view: Entity<views::files::Files>,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    /// The stash stack. Same story as [`Screen::Files`]: always about this
    /// window's repository, so no `Source`, and a fixture gets none.
    Stashes {
        view: Entity<views::stashes::Stashes>,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    /// The branches. Same story as [`Screen::Files`]: repository-shaped, so
    /// a fixture never gets one.
    Branches {
        view: Entity<views::branches::Branches>,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    /// The repository's remotes. Repository-shaped, like branches.
    Remotes {
        view: Entity<views::remotes::Remotes>,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    /// The repository's tags. Repository-shaped, like branches.
    Tags {
        view: Entity<views::tags::Tags>,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    /// The repository's worktrees. Repository-shaped, like branches.
    Worktrees {
        view: Entity<views::worktrees::Worktrees>,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    /// Where HEAD has been. Repository-shaped, like branches.
    Reflog {
        view: Entity<views::reflog::Reflog>,
        generation: Rc<Cell<Generation>>,
        label: Rc<RefCell<String>>,
    },
    Custom(Rc<dyn Pane>),
}

impl Screen {
    pub(crate) fn commits(
        view: Entity<views::commits::Commits>,
        source: Source,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Commits {
            view,
            source,
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    pub(crate) fn diff(
        view: Entity<views::diff::Diff>,
        source: Option<Source>,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Diff {
            view,
            source: Rc::new(RefCell::new(source)),
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    pub(crate) fn files(
        view: Entity<views::files::Files>,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Files {
            view,
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    pub(crate) fn stashes(
        view: Entity<views::stashes::Stashes>,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Stashes {
            view,
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    pub(crate) fn branches(
        view: Entity<views::branches::Branches>,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Branches {
            view,
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    pub(crate) fn remotes(
        view: Entity<views::remotes::Remotes>,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Remotes {
            view,
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    pub(crate) fn tags(
        view: Entity<views::tags::Tags>,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Tags {
            view,
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    pub(crate) fn worktrees(
        view: Entity<views::worktrees::Worktrees>,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Worktrees {
            view,
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    pub(crate) fn reflog(
        view: Entity<views::reflog::Reflog>,
        generation: Generation,
        label: impl Into<String>,
    ) -> Self {
        Self::Reflog {
            view,
            generation: Rc::new(Cell::new(generation)),
            label: Rc::new(RefCell::new(label.into())),
        }
    }

    /// Which mode's bindings were live. Test-only since the keymap driving
    /// went away; the workspace destinations name themselves. A verify run
    /// reports it too.
    #[cfg(any(test, feature = "verify"))]
    pub(crate) fn mode(&self) -> &'static str {
        match self {
            Screen::Commits { .. } => "commits",
            Screen::Diff { .. } => "diff",
            Screen::Files { .. } => "files",
            Screen::Stashes { .. } => "stashes",
            Screen::Branches { .. } => "branches",
            Screen::Remotes { .. } => "remotes",
            Screen::Tags { .. } => "tags",
            Screen::Worktrees { .. } => "worktrees",
            Screen::Reflog { .. } => "reflog",
            Screen::Custom(pane) => pane.mode(),
        }
    }

    /// Spelled for tests only: the old stack's pane headers read this, and
    /// nothing in the workspace does — the destinations name themselves.
    /// Kept (not deleted) because the filter-count and extension-label tests
    /// pin real pane logic through it, and a verify run reports it.
    #[cfg(any(test, feature = "verify"))]
    pub(crate) fn label(&self, cx: &App) -> String {
        match self {
            Screen::Commits { view, label, .. } => {
                let base = label.borrow().clone();
                // The filter's count rides on the acquisition label rather
                // than replacing it — the same shape the working tree uses for
                // "0 changed" — and the pane cell keeps holding only what the
                // repository named, so a refresh has nothing to recompose.
                match view.read(cx).filter_note() {
                    Some(note) => format!("{base} · {note}"),
                    None => base,
                }
            }
            Screen::Diff { label, .. } => label.borrow().clone(),
            Screen::Files { view, label, .. } => {
                let base = label.borrow().clone();
                // The filter's count rides on the acquisition label rather
                // than replacing it — the same shape the commits pane runs,
                // and the pane cell keeps holding only what the repository
                // named, so a refresh has nothing to recompose.
                match view.read(cx).filter_note() {
                    Some(note) => format!("{base} · {note}"),
                    None => base,
                }
            }
            Screen::Branches { view, label, .. } => {
                let base = label.borrow().clone();
                match view.read(cx).filter_note() {
                    Some(note) => format!("{base} · {note}"),
                    None => base,
                }
            }
            Screen::Stashes { view, label, .. } => {
                let base = label.borrow().clone();
                match view.read(cx).filter_note() {
                    Some(note) => format!("{base} · {note}"),
                    None => base,
                }
            }
            Screen::Remotes { view, label, .. } => {
                let base = label.borrow().clone();
                match view.read(cx).filter_note() {
                    Some(note) => format!("{base} · {note}"),
                    None => base,
                }
            }
            Screen::Tags { view, label, .. } => {
                let base = label.borrow().clone();
                match view.read(cx).filter_note() {
                    Some(note) => format!("{base} · {note}"),
                    None => base,
                }
            }
            Screen::Worktrees { view, label, .. } => {
                let base = label.borrow().clone();
                match view.read(cx).filter_note() {
                    Some(note) => format!("{base} · {note}"),
                    None => base,
                }
            }
            Screen::Reflog { view, label, .. } => {
                let base = label.borrow().clone();
                match view.read(cx).filter_note() {
                    Some(note) => format!("{base} · {note}"),
                    None => base,
                }
            }
            Screen::Custom(pane) => pane.label(cx),
        }
    }
    /// Re-aims a screen at another repository, keeping its entity — and with
    /// it the keyboard, the scroll and the focus — while the next refresh
    /// wave re-acquires its rows. True when the screen is repository-bound
    /// and now aims at `path`: lists without a source always are; a commits
    /// or diff screen holding a patch or fixture source is not, and keeps
    /// pointing where it was.
    pub(crate) fn retarget(&mut self, path: &std::path::Path) -> bool {
        match self {
            Screen::Commits { source, .. } => match source {
                Source::Repo { path: at, .. } => {
                    *at = path.to_path_buf();
                    true
                }
                _ => false,
            },
            Screen::Diff { source, .. } => match source.borrow_mut().as_mut() {
                Some(Source::Repo { path: at, .. }) => {
                    *at = path.to_path_buf();
                    true
                }
                _ => false,
            },
            Screen::Files { .. }
            | Screen::Stashes { .. }
            | Screen::Branches { .. }
            | Screen::Remotes { .. }
            | Screen::Tags { .. }
            | Screen::Worktrees { .. }
            | Screen::Reflog { .. } => true,
            Screen::Custom(_) => false,
        }
    }

    /// The screen's half of a refresh wave, when it is owed one. Every
    /// repository-backed built-in goes through [`pane_refresh`], the same
    /// erased load/apply an extension's [`Pane::refresh`] speaks: what the
    /// match adds per variant is which loader runs and which `Prepared` the
    /// apply hands the pane.
    pub(crate) fn refresh(
        &self,
        target: Generation,
        host: &Host,
        overrides: &Overrides,
        repo: gitten_git::Handle,
        root: &std::path::Path,
    ) -> Option<Refresh> {
        match self {
            Screen::Commits {
                view,
                source,
                generation,
                label,
            } => {
                if matches!(source, Source::Fixtures) {
                    return None;
                }
                let source = source.clone();
                let load_host = host.clone();
                pane_refresh(
                    target,
                    view,
                    generation,
                    label,
                    move || {
                        let loaded = gitten_app::acquire::reacquire(
                            View::Commits,
                            &source,
                            &load_host,
                            Some(repo.as_ref()),
                            &Overrides::default(),
                        )?;
                        let Data::Commits(commits) = loaded.data else {
                            return Err("re-acquisition returned the wrong view".into());
                        };
                        Ok((loaded.label, views::commits::prepare(commits, &load_host)))
                    },
                    |v, prepared, host, cx| {
                        v.replace_prepared(prepared, host);
                        cx.notify();
                    },
                )
            }
            Screen::Diff {
                view,
                source,
                generation,
                label,
            } => {
                // `None` is "nothing loaded yet" — a window that opened on a
                // list before its first selection scheduled a diff — and a
                // `.diff` fixture was never acquired from a repository at
                // all. Anything else re-acquires its own revspec, exactly as
                // the stacked pane did.
                let source = source.borrow().clone()?;
                if matches!(source, Source::Fixtures) {
                    return None;
                }
                let load_host = host.clone();
                let over = overrides.clone();
                pane_refresh(
                    target,
                    view,
                    generation,
                    label,
                    move || {
                        let loaded = gitten_app::acquire::reacquire(
                            View::Diff,
                            &source,
                            &load_host,
                            Some(repo.as_ref()),
                            &over,
                        )?;
                        let Data::Diff(files) = loaded.data else {
                            return Err("re-acquisition returned the wrong view".into());
                        };
                        let prepared = views::diff::prepare_files(&files, &load_host);
                        Ok((loaded.label, (files, prepared)))
                    },
                    |v, (files, prepared), host, cx| v.replace_prepared(files, prepared, host, cx),
                )
            }
            Screen::Files {
                view,
                generation,
                label,
            } => {
                // The hunk counts' inputs, cloned on the main thread: the
                // blocking half diffs staged sides through the host's own
                // registry (a clone shares its answer cache), so a refresh
                // after an unrelated write re-diffs nothing it already knew.
                let differs = host.differ.clone();
                let over = overrides.clone();
                pane_refresh(
                    target,
                    view,
                    generation,
                    label,
                    move || {
                        // One `git status` beside the describe, the loader's
                        // own overlap; the staged paths' `n/m` counts stay
                        // the pane's add, which `acquire::files` deliberately
                        // does not pay.
                        let loaded = gitten_app::acquire::files(repo.as_ref())?;
                        let counts = gitten_app::acquire::side_hunk_counts(
                            repo.as_ref(),
                            &differs,
                            &over,
                            &loaded.status,
                        );
                        let prepared = views::files::prepare(&loaded.status, &loaded.label, counts);
                        Ok((prepared.label.clone(), prepared))
                    },
                    |v, prepared, host, cx| {
                        v.replace_prepared(prepared, host);
                        cx.notify();
                    },
                )
            }
            Screen::Stashes {
                view,
                generation,
                label,
            } => {
                pane_refresh(
                    target,
                    view,
                    generation,
                    label,
                    move || {
                        // One `git stash list` beside the describe the label
                        // keeps naming — the loader's own overlap.
                        let loaded = gitten_app::acquire::stashes(repo.as_ref())?;
                        let prepared = views::stashes::prepare(&loaded.stashes, &loaded.label);
                        Ok((prepared.label.clone(), prepared))
                    },
                    |v, prepared, host, cx| {
                        v.replace_prepared(prepared, host);
                        cx.notify();
                    },
                )
            }
            Screen::Branches {
                view,
                generation,
                label,
            } => {
                // The theme rides along because the dots are coloured at
                // flatten, once, and not per frame.
                let theme = host.theme.clone();
                pane_refresh(
                    target,
                    view,
                    generation,
                    label,
                    move || {
                        // The two listings, HEAD's state, the worktree
                        // checkouts and the describe — the loader's five
                        // processes, one spawn floor. A failed `head` degrades
                        // to `warning` instead of taking the listing down;
                        // the pane carries it to the notice band.
                        let loaded = gitten_app::acquire::branches(repo.as_ref())?;
                        let mut prepared = views::branches::prepare(
                            loaded.local,
                            loaded.remotes,
                            loaded.head,
                            loaded.worktree_branches,
                            &theme,
                            &loaded.label,
                        );
                        prepared.warning = loaded.warning;
                        Ok((prepared.label.clone(), prepared))
                    },
                    |v, prepared, host, cx| {
                        v.replace_prepared(prepared, host);
                        cx.notify();
                    },
                )
            }
            Screen::Remotes {
                view,
                generation,
                label,
            } => pane_refresh(
                target,
                view,
                generation,
                label,
                move || {
                    let loaded = gitten_app::acquire::remotes(repo.as_ref())?;
                    let label = views::remotes::label(&loaded.label, loaded.remotes.len());
                    Ok((label, loaded.remotes))
                },
                |v, remotes, host, cx| {
                    v.replace(remotes, host);
                    cx.notify();
                },
            ),
            Screen::Tags {
                view,
                generation,
                label,
            } => pane_refresh(
                target,
                view,
                generation,
                label,
                move || {
                    let loaded = gitten_app::acquire::tags(repo.as_ref())?;
                    let label = views::tags::label(&loaded.label, loaded.tags.len());
                    Ok((label, loaded.tags))
                },
                |v, tags, host, cx| {
                    v.replace(tags, host);
                    cx.notify();
                },
            ),
            Screen::Worktrees {
                view,
                generation,
                label,
            } => {
                // The listing spells every path resolved, so the row guard
                // compares against the canonicalized root — an uncanonicalized
                // one would match nothing and the guard would fail open.
                let root = root.to_path_buf();
                pane_refresh(
                    target,
                    view,
                    generation,
                    label,
                    move || {
                        let here = std::fs::canonicalize(&root).unwrap_or(root);
                        let here = here.as_os_str().as_encoded_bytes().to_vec();
                        let loaded = gitten_app::acquire::worktrees(repo.as_ref())?;
                        let label = views::worktrees::label(&loaded.label, loaded.worktrees.len());
                        Ok((label, (here, loaded.worktrees)))
                    },
                    |v, (here, worktrees), host, cx| {
                        v.replace(worktrees, &here, host);
                        cx.notify();
                    },
                )
            }
            Screen::Reflog {
                view,
                generation,
                label,
            } => pane_refresh(
                target,
                view,
                generation,
                label,
                move || {
                    let loaded =
                        gitten_app::acquire::reflog(repo.as_ref(), views::reflog::REFLOG_ENTRIES)?;
                    let label = views::reflog::label(&loaded.label, loaded.entries.len());
                    Ok((label, loaded.entries))
                },
                |v, entries, host, cx| {
                    v.replace(entries, host);
                    cx.notify();
                },
            ),
            Screen::Custom(pane) => pane.refresh(target, host, overrides, repo),
        }
    }

    /// Runs one of the commands a screen owns: the `view.*` family both share
    /// and each screen's own additions. False is "not one of mine", and the
    /// caller says so — an unknown command that resolved is worth naming rather
    /// than swallowing.
    pub(crate) fn run(
        &self,
        command: &str,
        host: &Host,
        writes: Option<&Writes>,
        cx: &mut App,
    ) -> bool {
        match self {
            Screen::Commits { view, .. } => view.update(cx, |v, c| {
                let known = v.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Diff { view, .. } => view.update(cx, |d, c| {
                let known = d.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Files { view, .. } => view.update(cx, |f, c| {
                let known = f.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Stashes { view, .. } => view.update(cx, |s, c| {
                let known = s.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Branches { view, .. } => view.update(cx, |b, c| {
                let known = b.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Remotes { view, .. } => view.update(cx, |r, c| {
                let known = r.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Tags { view, .. } => view.update(cx, |t, c| {
                let known = t.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Worktrees { view, .. } => view.update(cx, |w, c| {
                let known = w.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Reflog { view, .. } => view.update(cx, |r, c| {
                let known = r.run_view(command, host);
                if known {
                    c.notify();
                }
                known
            }),
            Screen::Custom(pane) => pane.run(command, host, writes, cx),
        }
    }

    /// `select.all` / `select.none`, answered by whichever screen is up. A
    /// commit graph has no selection yet and answers no; a command nothing
    /// handles there is inert — the same answer an unbound key gives.
    pub(crate) fn select(&self, all: bool, cx: &mut App) -> bool {
        match self {
            Screen::Commits { view, .. } => view.update(cx, |v, _| match all {
                true => v.select_all(),
                false => v.select_none(),
            }),
            Screen::Diff { view, .. } => view.update(cx, |d, cx| match all {
                true => {
                    d.select_all(cx);
                    true
                }
                false => d.select_none(cx),
            }),
            Screen::Files { view, .. } => view.update(cx, |f, _| match all {
                true => f.select_all(),
                false => f.select_none(),
            }),
            Screen::Stashes { view, .. } => view.update(cx, |s, _| match all {
                true => s.select_all(),
                false => s.select_none(),
            }),
            Screen::Branches { view, .. } => view.update(cx, |b, _| match all {
                true => b.select_all(),
                false => b.select_none(),
            }),
            Screen::Remotes { view, .. } => view.update(cx, |r, _| match all {
                true => r.select_all(),
                false => r.select_none(),
            }),
            Screen::Tags { view, .. } => view.update(cx, |t, _| match all {
                true => t.select_all(),
                false => t.select_none(),
            }),
            Screen::Worktrees { view, .. } => view.update(cx, |w, _| match all {
                true => w.select_all(),
                false => w.select_none(),
            }),
            Screen::Reflog { view, .. } => view.update(cx, |r, _| match all {
                true => r.select_all(),
                false => r.select_none(),
            }),
            Screen::Custom(pane) => pane.select(all, cx),
        }
    }

    /// What an extension tenant declared it answers; a built-in's names are
    /// the shell's own and listed in `runnable.rs`.
    pub(crate) fn commands(&self) -> &[&'static str] {
        match self {
            Screen::Custom(pane) => pane.commands(),
            _ => &[],
        }
    }

    pub(crate) fn custom(pane: impl Pane + 'static) -> Self {
        Self::Custom(Rc::new(pane))
    }
}

impl DevShell {
    /// The one registration path built-ins and compiled-in extensions share.
    #[allow(dead_code)]
    pub fn register_pane(
        &mut self,
        name: impl Into<String>,
        pane: impl Pane + 'static,
        cx: &mut Context<Self>,
    ) {
        self.panes.register(name, Screen::custom(pane));
        cx.notify();
    }
}
