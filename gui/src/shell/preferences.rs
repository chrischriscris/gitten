use super::*;

impl DevShell {
    /// Re-acquires the diff under `next` and swaps it in.
    ///
    /// The whole cost is one acquisition plus one `prepare` — 40–120 ms and
    /// 8–250 ms respectively, on a click. Cheap enough not to need a spinner and
    /// not cheap enough to do on a keystroke repeat, which is why these are menus
    /// and only the layout is bound to a key.
    ///
    /// The main view is the only diff there is, so this reads its revspec off
    /// [`DevShell::main`] directly rather than off whatever holds the
    /// keyboard: the settings panel acts on what the diff view describes.
    pub(crate) fn set_overrides(&mut self, next: Overrides, cx: &mut Context<Self>) {
        if next == self.over {
            return;
        }
        if self.rediff_with(&next, cx) {
            self.over = next;
        }
    }

    /// Re-acquires the diff under the current overrides — what a context,
    /// move-floor or indent-heuristic change runs after patching the live
    /// host, where [`DevShell::set_overrides`] would early-return on an
    /// unchanged `over`.
    pub(crate) fn rediff_current(&mut self, cx: &mut Context<Self>) {
        let over = self.over.clone();
        self.rediff_with(&over, cx);
    }

    /// Re-acquires the diff under `over` and swaps it in. True when the new
    /// rows are on screen — the caller stores the overrides it just applied.
    pub(crate) fn rediff_with(&mut self, over: &Overrides, cx: &mut Context<Self>) -> bool {
        let Some(rediff) = self.rediff.clone() else {
            return false;
        };
        let Some(revision) = (match &self.main {
            Screen::Diff { source, .. } => match source.borrow().as_ref() {
                Some(Source::Repo { arg, .. }) => Some(arg.clone()),
                _ => None,
            },
            _ => None,
        }) else {
            return false;
        };
        let host = config::host(cx);
        match rediff(&host, over, &revision) {
            Ok(files) => {
                self.invalidate_refresh();
                self.error = None;
                self.error_is_load = false;
                let Screen::Diff { view, .. } = &self.main else {
                    return false;
                };
                let view = view.clone();
                view.update(cx, |d, cx| d.replace(files, &host, cx));
                let load = view.read(cx).load.clone();
                if let Some(stats) = &mut self.stats {
                    stats.reloaded(load);
                }
                cx.notify();
                true
            }
            // The old rows stay on screen, which is the right failure: they are
            // still a true diff, just not the one that was asked for.
            Err(e) => {
                self.error = Some(GitError::new(e));
                self.error_is_load = true;
                cx.notify();
                false
            }
        }
    }

    /// Costs no re-diff and no `prepare` — only where the lines break moves —
    /// which is why this one needs none of `set_overrides`' machinery.
    pub(crate) fn set_wrap(&mut self, index: usize, cx: &mut Context<Self>) {
        let Screen::Diff { view, .. } = &self.main else {
            return;
        };
        let view = view.clone();
        let host = config::host(cx);
        view.update(cx, |d, cx| d.set_wrap(index, &host, cx));
        cx.notify();
    }

    pub(crate) fn set_layout(&mut self, index: usize, cx: &mut Context<Self>) {
        let Screen::Diff { view, .. } = &self.main else {
            return;
        };
        let view = view.clone();
        // A layout change is a fresh look at the same diff, so a message about
        // an algorithm that failed to load is no longer describing the screen.
        self.error = None;
        self.error_is_load = false;
        let host = config::host(cx);
        view.update(cx, |d, cx| d.set_layout(index, &host, cx));
        let load = view.read(cx).load.clone();
        if let Some(stats) = &mut self.stats {
            stats.reloaded(load);
        }
        cx.notify();
    }

    /// Swaps the whole palette, by name.
    ///
    /// Through [`config::reload`] and not by editing the host in place, because
    /// there is no host to edit: it is an `Rc` every view is holding, replaced
    /// wholesale precisely so nobody can see half a theme. So a pick is a
    /// rebuild from the file with the pick applied on top — which is also what
    /// makes it survive the next save, and what makes a colour in `gitten.toml`
    /// still count after one.
    pub(crate) fn set_theme(&mut self, name: String, cx: &mut Context<Self>) {
        cx.set_global(config::Chosen(Some(name)));
        for w in config::reload(&self.config, cx) {
            eprintln!("gitten: {w}");
        }
        cx.notify();
    }

    /// `theme.cycle`. On the shell and not on a screen, because a palette is the
    /// window's — the commit graph is drawn out of the same one.
    pub(crate) fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        let host = config::host(cx);
        let Some(next) = host.themes.after(&host.theme.name).map(|t| t.name.clone()) else {
            return;
        };
        drop(host);
        self.set_theme(next, cx);
    }

    /// The settings window's rows, spelled from the live state: the view's own
    /// layout and wrap lists with their current indices, the *effective*
    /// algorithm and whitespace — the live override where there is one, the
    /// configured default otherwise — and everything else off the host. The
    /// panel must agree with what is on screen rather than with the file.
    pub(crate) fn settings_sections(&self, cx: &App) -> Vec<settings::Section> {
        let host = config::host(cx);
        // Both lists hand out `&'static str` — registry names, not borrows —
        // so the rows can hold them without holding the view.
        let (layouts, layout, wraps, wrap, from_repo) = match &self.main {
            Screen::Diff { view, source, .. } => {
                let cell = view.read(cx);
                let out = (
                    cell.layout_names(),
                    cell.layout_index(),
                    cell.wrap_names(&host),
                    cell.wrap_index(),
                );
                let repo = self.rediff.is_some()
                    && matches!(source.borrow().as_ref(), Some(Source::Repo { .. }));
                (out.0, out.1, out.2, out.3, repo)
            }
            _ => (Vec::new(), 0, Vec::new(), 0, false),
        };
        let algorithm = self
            .over
            .algorithm
            .as_deref()
            .unwrap_or(host.differ.selected());
        let whitespace = self.over.whitespace.unwrap_or(host.differ.whitespace);
        settings::build(
            &host, &layouts, layout, &wraps, wrap, algorithm, whitespace, from_repo,
        )
    }

    /// One knob, turned. Every arm ends in the same two halves: the live
    /// change through the route the old strip controls took, and the file
    /// write that makes it the default — [`DevShell::save_default`]. The
    /// settings window calls this per row, so the selection lives there and
    /// the knob logic lives here, once.
    pub(crate) fn settings_apply(
        &mut self,
        setting: settings::Setting,
        dir: i32,
        cx: &mut Context<Self>,
    ) {
        use settings::Setting as S;
        let host = config::host(cx);
        match setting {
            S::Layout => {
                let Screen::Diff { view, .. } = &self.main else {
                    return;
                };
                let view = view.clone();
                let (names, index) = (view.read(cx).layout_names(), view.read(cx).layout_index());
                let next = settings::cycle(names.len(), index, dir);
                let name = names.get(next).map(|s| s.to_string());
                self.set_layout(next, cx);
                if let Some(name) = name {
                    self.save_default("diff", "layout", format!("{name:?}"), cx);
                }
            }
            S::Wrap => {
                let Screen::Diff { view, .. } = &self.main else {
                    return;
                };
                let view = view.clone();
                let (names, index) = (view.read(cx).wrap_names(&host), view.read(cx).wrap_index());
                let next = settings::cycle(names.len(), index, dir);
                let name = names.get(next).map(|s| s.to_string());
                self.set_wrap(next, cx);
                if let Some(name) = name {
                    self.save_default("diff", "wrap", format!("{name:?}"), cx);
                }
            }
            S::Algorithm => {
                let names = host.differ.names();
                let current = self
                    .over
                    .algorithm
                    .as_deref()
                    .unwrap_or(host.differ.selected());
                let at = names.iter().position(|n| *n == current).unwrap_or(0);
                let name = names
                    .get(settings::cycle(names.len(), at, dir))
                    .map(|s| s.to_string());
                if let Some(name) = name {
                    let next = Overrides {
                        algorithm: Some(name.clone()),
                        ..self.over.clone()
                    };
                    self.set_overrides(next, cx);
                    self.save_default("diff", "algorithm", format!("{name:?}"), cx);
                }
            }
            S::Whitespace => {
                let at = Whitespace::ALL
                    .iter()
                    .position(|w| *w == self.over.whitespace.unwrap_or(host.differ.whitespace))
                    .unwrap_or(0);
                let next = Whitespace::ALL[settings::cycle(Whitespace::ALL.len(), at, dir)];
                self.set_overrides(
                    Overrides {
                        whitespace: Some(next),
                        ..self.over.clone()
                    },
                    cx,
                );
                self.save_default("diff", "whitespace", format!("{:?}", next.name()), cx);
            }
            S::Context => {
                let next = (host.differ.context as i32 + dir).clamp(0, 100) as usize;
                self.save_live("diff", "context", next.to_string(), cx, |live| {
                    live.differ.context = next;
                });
                self.rediff_current(cx);
            }
            S::Moves => {
                let next = (host.differ.min_moved as i32 + dir).clamp(0, 1000) as usize;
                self.save_live("diff", "moves", next.to_string(), cx, |live| {
                    live.differ.min_moved = next;
                });
                self.rediff_current(cx);
            }
            S::IndentHeuristic => {
                let next = !host.differ.indent_heuristic;
                self.save_live("diff", "indent_heuristic", next.to_string(), cx, |live| {
                    live.differ.indent_heuristic = next;
                });
                self.rediff_current(cx);
            }
            S::Theme => {
                let names = host.themes.names();
                let at = names
                    .iter()
                    .position(|n| *n == host.theme.name)
                    .unwrap_or(0);
                let name = names
                    .get(settings::cycle(names.len(), at, dir))
                    .map(|s| s.to_string());
                if let Some(name) = name {
                    self.set_theme(name.clone(), cx);
                    self.save_default("theme", "name", format!("{name:?}"), cx);
                }
            }
            S::FontSize => {
                let next = (host.font.size + dir as f32).clamp(4.0, 96.0);
                let spelled = format!("{next}");
                self.save_live("font", "size", spelled, cx, |live| {
                    live.font.size = next;
                });
            }
            S::FontFamily => {
                let mut families = vec![host.font.family.clone()];
                for known in ["JetBrainsMono Nerd Font Mono", "Menlo"] {
                    if !families.iter().any(|f| f == known) {
                        families.push(known.to_string());
                    }
                }
                let at = 0;
                let next = families[settings::cycle(families.len(), at, dir)].clone();
                if next != host.font.family {
                    self.save_live("font", "family", format!("{next:?}"), cx, |live| {
                        live.font.family = next.clone();
                    });
                }
            }
            S::Scroll => {
                let next = (host.view.rows as i32 + dir).clamp(1, 100) as usize;
                self.save_live("view", "scroll", next.to_string(), cx, |live| {
                    live.view.rows = next;
                });
            }
            S::Scrolloff => {
                let next = (host.view.scrolloff as i32 + dir).clamp(0, 50) as usize;
                self.save_live("view", "scrolloff", next.to_string(), cx, |live| {
                    live.view.scrolloff = next;
                });
            }
            S::Scrollbar => {
                let next = !host.view.scrollbar;
                self.save_live("view", "scrollbar", next.to_string(), cx, |live| {
                    live.view.scrollbar = next;
                });
            }
            S::Sidebar => {
                let next = (host.sidebar_share + dir as f32 * 0.01).clamp(
                    gitten_core::host::SIDEBAR_MIN,
                    gitten_core::host::SIDEBAR_MAX,
                );
                self.save_live("view", "sidebar", format!("{next}"), cx, |live| {
                    live.sidebar_share = next;
                });
                // The workspace lays out at fixed px widths, so this takes
                // effect on the next window, not the one sitting behind
                // the panel.
            }
            S::CopyOnSelect => {
                let next = !host.mouse.copy_on_select;
                self.save_live("mouse", "copy_on_select", next.to_string(), cx, |live| {
                    live.mouse.copy_on_select = next;
                });
            }
        }
        cx.notify();
    }

    /// Writes one panel change back to `gitten.toml` as the new default.
    /// Best effort, the way [`gitten_app::config::load`] reads: a change that
    /// cannot be saved still applies to the window behind the panel, and says
    /// so once in the band rather than failing.
    pub(crate) fn save_default(
        &mut self,
        section: &str,
        key: &str,
        value: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(warning) = gitten_app::config::save_setting(&self.config, section, key, &value)
        {
            self.set_notice(warning);
            cx.notify();
        }
    }

    /// Opens `gitten.toml` in `$EDITOR`, detached — the settings window's
    /// file-fallback row. Portable on purpose: no platform branch, just the
    /// environment the shell already inherits. `$EDITOR` unset is a sentence
    /// for the window's footer, not a guess about which editor was meant.
    pub(crate) fn open_config_in_editor(&self) -> std::io::Result<()> {
        let editor = std::env::var("EDITOR").map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "$EDITOR is not set — nothing to open gitten.toml with",
            )
        })?;
        std::process::Command::new(editor)
            .arg(&self.config)
            .spawn()
            .map(|_| ())
    }

    /// [`DevShell::save_default`] plus a live-host patch for a knob whose
    /// route *is* the host: the file carries the default, the patched global
    /// carries tonight. `tune` must set the same value that was spelled —
    /// the file and the window must not disagree about what was chosen.
    pub(crate) fn save_live(
        &mut self,
        section: &str,
        key: &str,
        value: String,
        cx: &mut Context<Self>,
        tune: impl FnOnce(&mut Host),
    ) {
        self.save_default(section, key, value, cx);
        config::patch(cx, tune);
    }
}
