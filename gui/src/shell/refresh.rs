use super::*;

/// Milliseconds since the epoch, for the watcher's flag — its callback runs
/// on notify's thread, where an `Instant` cannot be stamped atomically.
pub(crate) fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `repo.refresh`: the queue's own finish does the re-acquire wave after
/// every write — the generation bump is what turns every pane stale — and
/// this job is that finish with no write in front of it. lazygit's `R`,
/// refreshed: the band says so, because unlike a write nothing on screen
/// changed to prove it ran.
pub(crate) struct RefreshAll;

impl Job for RefreshAll {
    fn name(&self) -> &str {
        "refresh"
    }

    fn confirmation(&self) -> Option<String> {
        Some("refreshed".into())
    }

    fn run(self: Box<Self>) -> Result<(), String> {
        Ok(())
    }
}

/// One pane's shared reload plus the owned context its background load
/// carries: the window's repository handle, the configured host and the
/// current diff overrides.
pub(crate) struct RefreshLoad {
    pub(crate) reload: gitten_app::refresh::Reload,
    pub(crate) repo: gitten_git::Handle,
    pub(crate) host: Host,
    pub(crate) overrides: Overrides,
}

/// The refresh every repository-backed built-in speaks: the same two erased
/// halves [`Pane::refresh`] hands an extension — blocking load on the
/// background executor, GPUI apply on the main thread. The shared load half
/// (`gitten_app::refresh::load`) runs on the executor, then `prepare` adds
/// whatever drawing cache this pane's view owns; the generation guard, the
/// label write and the `Prepared` swap are the parts no screen spells twice.
///
/// `prepare` returns the window's prepared view data for the reloaded pane.
/// `replace` decides the pane's own notify — the diff's `replace_prepared`
/// already knows when a swap is worth a redraw.
pub(crate) fn pane_refresh<V: 'static, P: Send + 'static>(
    target: Generation,
    view: &Entity<V>,
    generation: &Rc<Cell<Generation>>,
    label: &Rc<RefCell<String>>,
    inputs: RefreshLoad,
    prepare: impl FnOnce(gitten_app::refresh::Reloaded, &Host) -> Result<P, String> + Send + 'static,
    replace: impl FnOnce(&mut V, P, &Host, &mut Context<V>) + 'static,
) -> Option<Refresh> {
    if !gitten_app::refresh::stale(generation.get(), target) {
        return None;
    }
    let view = view.clone();
    let generation = generation.clone();
    let label = label.clone();
    let load = move || {
        let RefreshLoad {
            reload,
            repo,
            host,
            overrides,
        } = inputs;
        let loaded = gitten_app::refresh::load(&reload, repo.as_ref(), &host, &overrides)?;
        let next_label = loaded.label().map(str::to_string);
        let prepared = prepare(loaded, &host)?;
        Ok((next_label, prepared))
    };
    Some(Refresh::new(
        target,
        load,
        move |(next_label, prepared), host, cx| {
            if !gitten_app::refresh::stale(generation.get(), target) {
                return Ok(());
            }
            view.update(cx, |v, cx| replace(v, prepared, host, cx));
            if let Some(next_label) = next_label {
                label.replace(next_label);
            }
            generation.set(target);
            Ok(())
        },
    ))
}

impl DevShell {
    /// The one queue future built-ins and compiled-in extensions share.
    #[allow(dead_code)]
    pub(crate) fn submit(&self, job: Box<dyn Job>) -> Result<(), Box<dyn Job>> {
        self.submitter.submit(job)
    }

    pub(crate) fn drain_jobs(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        while let Some(event) = self.jobs.try_next() {
            changed = true;
            match event {
                JobEvent::Started { name } => {
                    self.running = Some((format!("running {name}"), Instant::now()));
                    self.error = None;
                    self.error_is_load = false;
                    // The seconds will not tick by themselves — GPUI draws
                    // nothing at rest — so a job that runs longer than a
                    // heartbeat needs a notifier of its own. It dies with the
                    // job: one tick past `running` going `None` at most.
                    cx.spawn(async move |shell, cx| loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let live = shell.update(cx, |shell, cx| {
                            if shell.running.is_some() {
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        });
                        if !live.unwrap_or(false) {
                            break;
                        }
                    })
                    .detach();
                }
                JobEvent::Finished {
                    outcome: Err(error),
                    generation,
                    name,
                    ..
                } => {
                    self.running = None;
                    // A refused commit keeps its draft standing: the words
                    // stay filed for the retry beside git's verbatim error,
                    // but the dialog must not stand over a finished job.
                    if name == "commit" {
                        self.pending_commit_key = None;
                        self.commit_confirm = false;
                    }
                    self.error = Some(GitError::new(error));
                    self.error_is_load = false;
                    // A refusal is not proof the repository stood still: git
                    // can answer nonzero with work already left behind, and
                    // the conflicted revert is the case that proves it — its
                    // unmerged paths sit in the index waiting for a human,
                    // who cannot resolve what no pane shows. Nothing on this
                    // queue reads, so every finish schedules the same
                    // re-acquire wave a success does.
                    if generation > self.generation {
                        self.generation = generation;
                        self.refresh_stale(cx);
                    }
                }
                JobEvent::Finished {
                    outcome: Ok(()),
                    generation,
                    done,
                    name,
                    ..
                } => {
                    self.running = None;
                    // A clean commit finish spends its draft: exactly the
                    // repository the job ran for, never the current one by
                    // accident. The fields refill empty — `set_text` emits
                    // nothing, so the refill never writes back into the
                    // store it just cleared.
                    if name == "commit" {
                        let key = self.pending_commit_key.take().or_else(|| self.draft_key());
                        if let Some(key) = key {
                            self.drafts.remove(&key);
                        }
                        self.commit_confirm = false;
                        if let Some(field) = self.workspace.summary.clone() {
                            field.update(cx, |field, cx| field.set_text(String::new(), cx));
                        }
                        if let Some(field) = self.workspace.description.clone() {
                            field.update(cx, |field, cx| field.set_text(String::new(), cx));
                        }
                    }
                    // Sync recency for the status bar's leading segments: a
                    // clean finish only. A refusal leaves the previous
                    // recency standing beside the band's verbatim error —
                    // stamping it would claim a push happened that did
                    // not. `pull` fetches before it merges, so it stamps
                    // the fetch side; `push …` names carry their remote
                    // and branch, matched by prefix.
                    if name == "pull" || name.starts_with("fetch") {
                        self.last_fetch = Some(Instant::now());
                    } else if name.starts_with("push ") {
                        self.last_push = Some(Instant::now());
                    }
                    if generation > self.generation {
                        self.generation = generation;
                        self.refresh_stale(cx);
                    }
                    // A job that named its finish gets its sentence in this
                    // band — the sync verbs' pushed/pulled/fetched. Said
                    // once, beside the facts the refresh above puts back on
                    // screen; the next key clears it like any other notice.
                    if let Some(done) = done {
                        // A write's finish is the band's own sentence: said
                        // once, beside the facts the refresh puts back on
                        // screen, and cleared by the next key like any other.
                        self.notice = Some(Notice::Info(done));
                    }
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn refresh_stale(&mut self, cx: &mut Context<Self>) {
        let Some((path, repo)) = self.repo.as_ref().cloned() else {
            return;
        };
        self.sync_operation();
        self.invalidate_refresh();
        self.refresh_since = self.repo_changed.load(Ordering::Relaxed);
        let refresh_id = self.refresh_id;
        let host = config::host(cx);
        let target = self.generation;
        let refreshes: Vec<Refresh> = self
            .panes
            .iter()
            // The diff main view rides the same wave: a working-tree revspec
            // in the main view is exactly as stale as any pane's after a
            // write. Commit-sha sources pay one cheap no-op re-acquire.
            .chain(std::iter::once(&self.main))
            .filter_map(|screen| screen.refresh(target, &host, &self.over, repo.clone(), &path))
            .collect();
        if refreshes.is_empty() {
            return;
        }

        self.refresh_pending = refreshes.len();
        self.refresh_error = None;
        for refresh in refreshes {
            let Refresh {
                generation,
                load,
                apply,
            } = refresh;
            let loaded = cx.background_spawn(async move { load() });
            cx.spawn(async move |shell, cx: &mut AsyncApp| {
                let result = loaded.await;
                _ = shell.update(cx, move |shell, cx| {
                    let result = if refresh_id != shell.refresh_id
                        || gitten_app::refresh::stale(generation, shell.generation)
                    {
                        Ok(())
                    } else {
                        result.and_then(|value| {
                            let host = config::host(cx);
                            apply(value, &host, cx)
                        })
                    };
                    shell.finish_refresh(refresh_id, result, cx);
                });
            })
            .detach();
        }
    }

    pub(crate) fn finish_refresh(
        &mut self,
        refresh_id: u64,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if refresh_id != self.refresh_id {
            return;
        }
        if let Err(error) = result {
            self.refresh_error.get_or_insert(error);
        }
        self.refresh_pending = self.refresh_pending.saturating_sub(1);
        if self.refresh_pending == 0 {
            // The wave read the repository as of when it began: stamps older
            // than that boundary are answered by it, newer ones stay owed.
            self.repo_seen = self.repo_seen.max(self.refresh_since);
            if self.error.is_none() {
                self.error = self.refresh_error.take().map(GitError::new);
                self.error_is_load = self.error.is_some();
            } else {
                self.refresh_error = None;
            }
            // A repository switch saved its session row for this moment: the
            // wave has landed, new rows are standing, and the cursor still
            // sits where the old repository left it. Restored before the
            // schedule below, so the main view loads the restored commit
            // rather than row zero's.
            if let Some(top) = self.pending_restore.take() {
                self.restore_session_top(top, cx);
            }
            // The wave is a fresh load, and the overlay was built on the
            // skeleton's: an empty list's "0 commits" and a zero total,
            // which nothing else ever replaces — `reloaded` rides the
            // rediff and layout paths, and neither runs here. The last
            // apply has landed by now, so the refreshed view's own
            // numbers are the ones the overlay should carry.
            if let Some(Screen::Commits { view, .. }) = self.panes.get("commits") {
                let v = view.read(cx);
                let (load, total) = (v.load.clone(), v.total());
                if let Some(stats) = &mut self.stats {
                    stats.reloaded(load);
                    stats.total_rows.set(total);
                }
            }
            // A degraded read is a warning, not an error: the branches pane
            // holds its `head` failure until the whole wave has landed, and
            // the notice band says it once.
            if let Some(Screen::Branches { view, .. }) = self.panes.get("branches") {
                if let Some(warning) = view.read(cx).take_warning() {
                    self.set_notice(warning);
                }
            }
            // A QA door that needed the wave's rows fires now that it has
            // them — the same named command it would have run on frame one,
            // run where the rows it reads actually exist.
            for command in std::mem::take(&mut self.qa_deferred) {
                self.run_command(command, cx);
            }
        }
        // A refresh may have re-anchored the commits cursor — the list it was
        // on changed under it — which is a selection change as far as the
        // main view is concerned.
        self.sync_main_diff(cx);
        // And a refresh re-lands the files cursor the same way: a staging
        // write's wave carries the side that just moved, and the preview
        // follows it without another keystroke.
        self.sync_workspace_preview(cx);
        cx.notify();
    }

    pub(crate) fn invalidate_refresh(&mut self) {
        self.refresh_id = self.refresh_id.saturating_add(1);
        self.refresh_pending = 0;
        self.refresh_error = None;
    }

    /// Re-reads the operation and bisection standing in the repository — and
    /// the availability that gates on them. Called where the panes re-read
    /// (the wave entry), never a render: it runs git.
    pub(crate) fn sync_operation(&mut self) {
        let operation = self
            .repo
            .as_ref()
            .and_then(|(_, repo)| repo.as_ref().operation());
        let bisect = self
            .repo
            .as_ref()
            .and_then(|(_, repo)| repo.as_ref().bisect_state());
        if self.operation != operation || self.bisect != bisect {
            self.operation = operation;
            self.bisect = bisect;
            *self.availability.borrow_mut() = None;
        }
    }

    /// The watcher pump's tick: keep the watch pointed at the repository the
    /// window is on, then turn a settled, unsuppressed flag into the same
    /// wave `repo.refresh` and a finished write raise.
    ///
    /// The flag is consumed only when a wave actually leaves: every early
    /// return below leaves `repo_changed` unread for the next tick, so a
    /// burst that arrived during a write — ours or the wave one already
    /// raised — is still owed a read when it finishes.
    pub(crate) fn note_repo_event(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.repo.as_ref().map(|(p, _)| p.clone()) else {
            // A fixture has no repository behind it: nothing to watch, no
            // wave to raise — and nothing the flag could owe later, since a
            // switch consumes whatever was stamped by then.
            return;
        };
        if self.repo_watch_path.as_ref() != Some(&path) {
            self.repo_watch_path = Some(path.clone());
            self.repo_watch = {
                let flag = self.repo_changed.clone();
                match gitten_app::watch::repo(&path, move || {
                    flag.store(epoch_ms(), Ordering::Relaxed)
                }) {
                    Ok(watch) => Some(watch),
                    Err(e) => {
                        eprintln!(
                            "gitten: cannot watch {}: {e}; auto-refresh is off",
                            path.display()
                        );
                        None
                    }
                }
            };
            // The repository just changed under the window; the switch's own
            // wave read it already, and a stamp the last repository earned
            // must not read this one twice.
            self.repo_seen = self.repo_changed.load(Ordering::Relaxed);
            return;
        }
        let stamp = self.repo_changed.load(Ordering::Relaxed);
        if stamp <= self.repo_seen {
            return;
        }
        // Still landing: a burst of events means the write is mid-flight and
        // the wave reads truer after it stops.
        if epoch_ms().saturating_sub(stamp) < 250 {
            return;
        }
        // A write of ours, or the wave it already raised, re-reads everything
        // at its own finish; the flag stays set for whatever meanwhile came
        // from outside.
        if self.running.is_some() || self.refresh_pending > 0 {
            return;
        }
        // The floor under a stream of changes — a build's worth of `target/`
        // writes — is lazygit's own external-change cadence: one wave per
        // two seconds while the tree will not sit still.
        if self.repo_wave_at.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.repo_seen = stamp;
        self.repo_wave_at = Instant::now();
        // The same epoch a finished write opens: everything on screen
        // predates the newest stamp, so every pane is stale.
        self.generation = self.generation.advance();
        self.refresh_stale(cx);
    }
}
