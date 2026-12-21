//! Changes: the desk's uncommitted work. Files on the left, the selected
//! file's diff in the middle, the draft commit on the right.
//!
//! This is the reference screen — the others copy its shape: a `strip`
//! that chains onto [`shell::strip`], a `body` of rails and cards built
//! from [`crate::ui`], every colour and size from [`crate::tokens`], every
//! key stable and readable (`file-unstaged-src/main.rs`) so a headless
//! script can press it.

use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::act;
use gitten_app::panes::files::{Entry, Section};
use gitten_core::commitmsg::Message;
use gitten_core::refs;
use gitten_core::theme::Theme;
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text_input};

use crate::diff;
use crate::shell;
use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button, Tone};

/// Lines drawn per file before the rest folds; a diff past this belongs to
/// the virtualised view, not a card.
const MAX_LINES: usize = 1500;

/// What the Changes screen keeps between frames. The files list and its
/// section folds are the shared model's (`gitten_app::panes::files`); this
/// holds only the Stashes block's fold, because that list is the window's
/// own `Vec` — its fold is the window's too.
pub struct Model {
    stashes_collapsed: bool,
    /// Both side panes: the files rail on the left, the draft-commits
    /// rail on the right. Each keeps its width while closed, and a grip
    /// a drag holds stays drawn, so a drag that collapsed its rail can
    /// open it again in the same gesture.
    panes: ui::SidePanes,
    pub(crate) overrides: gitten_core::differ::Overrides,
    pub(crate) algorithm_menu: bool,
    pub(crate) last_wrap: Option<&'static str>,
    pub(crate) width: f32,
    /// The ✦ generation in flight, if any: its answer lands in [`poll`].
    commit_rx: Option<Receiver<Result<Message, String>>>,
    /// The draft's title and body as they stood when generation started.
    /// The answer fills the fields only while they still hold exactly
    /// this — text typed during the wait is the reader's, and an answer
    /// that arrives over changed text becomes a proposal to accept
    /// instead of an overwrite.
    commit_snapshot: (String, String),
    /// Why the last generation failed, drawn in the draft rail until it
    /// is dismissed or retried.
    commit_error: Option<String>,
    /// A generated message that arrived over text typed meanwhile,
    /// waiting for the reader to use or dismiss it.
    commit_proposal: Option<Message>,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            stashes_collapsed: false,
            panes: ui::SidePanes::new(
                Some(ui::side_pane(
                    t::RAIL_LEFT_W,
                    t::RAIL_LEFT_MIN_W,
                    t::RAIL_LEFT_MAX_W,
                )),
                Some(ui::side_pane(
                    t::RAIL_RIGHT_W,
                    t::RAIL_RIGHT_MIN_W,
                    t::RAIL_RIGHT_MAX_W,
                )),
            ),
            overrides: Default::default(),
            algorithm_menu: false,
            last_wrap: None,
            width: 0.0,
            commit_rx: None,
            commit_snapshot: Default::default(),
            commit_error: None,
            commit_proposal: None,
        }
    }
}

/// Where this screen's panes live in `State`, for the shared drag and
/// toggle handlers in [`crate::ui`].
pub fn panes_of(s: &mut State) -> &mut ui::SidePanes {
    &mut s.changes.panes
}

pub fn strip(s: &State) -> El {
    use crate::screens::preview;
    let files_toggle = ui::pane_toggle(
        &s.changes.panes,
        panes_of,
        ui::Side::Left,
        "toggle-files",
        "Files",
        "Toggle files",
    );
    let mut strip = shell::strip_led(s, false, Some(files_toggle));
    // Mounted before its trigger so an anchored overlay lifts above the body
    // that paints after the strip.
    if let Some(popover) = preview::overlay(s) {
        strip = strip.child(popover);
    }
    // Every item is keyed by what it is, so a different item landing in the
    // strip never inherits another item's slot and morphs in over its text:
    // the upstream fact, the uncommitted count and the loading placeholder
    // each mount and leave as themselves. `GLIDE` carries each one sideways
    // when a neighbour's width changes in a commit an input caused.
    let upstream = s.head_branch().and_then(|b| b.upstream.as_ref());
    if let Some(up) = upstream {
        let remote = up.remote.to_string_lossy().into_owned();
        strip = strip.child(
            ui::fact(&remote, &arrows(up.ahead, up.behind))
                .key("strip-upstream")
                .frame_motion(t::motion::GLIDE),
        );
    }
    let files = s.files.changed();
    let staged = s.files.staged_hunks();
    let mut uncommitted = ui::count(files, "file");
    if staged > 0 {
        uncommitted.push_str(&format!(" · {} staged", ui::count(staged as usize, "hunk")));
    }
    if s.files.available() {
        strip = strip.child(
            ui::fact("uncommitted", &uncommitted)
                .key("strip-uncommitted")
                .frame_motion(t::motion::GLIDE),
        );
    }
    if s.loading > 0 {
        // Delayed: a load that lands inside `LOADING_DELAY` never shows this
        // at all, so a desk switch's brief reload does not flash `loading`
        // over the count it replaces.
        strip = strip.child(
            ui::muted("loading")
                .key("strip-loading")
                .frame_motion(t::motion::GLIDE)
                .enter_delay(t::motion::LOADING_DELAY),
        );
    }
    let ahead = upstream.and_then(|u| u.ahead).unwrap_or(0);
    let behind = upstream.and_then(|u| u.behind).unwrap_or(0);
    let pull = preview::wire(
        Button::new("pull", "Pull")
            .detail(refs::behind_text(behind))
            .halo(preview::is_open(s, preview::Kind::Pull))
            .build()
            .on_press(|s: &mut State, _tx: &mut Tx| preview::start(s, preview::Kind::Pull)),
        preview::Kind::Pull,
    );
    let push = preview::wire(
        Button::new("push", "Push")
            .detail(refs::ahead_text(ahead))
            .keys("⇧⌘P")
            .halo(preview::is_open(s, preview::Kind::Push))
            .build()
            .on_press(|s: &mut State, _tx: &mut Tx| preview::start(s, preview::Kind::Push)),
        preview::Kind::Push,
    );
    let drafts_toggle = ui::pane_toggle(
        &s.changes.panes,
        panes_of,
        ui::Side::Right,
        "toggle-drafts",
        "Draft commits",
        "Toggle drafts",
    );
    strip
        .child(ui::spring().key("strip-spring"))
        .child(diff::controls(s))
        .child(pull)
        .child(push)
        .child(drafts_toggle)
}

pub fn body(s: &State) -> El {
    let body = row()
        .key("changes")
        .on_key(|s: &mut State, ev: &KeyEvent, _: &mut Tx| {
            if crate::keys::command(s, "files", ev) == Some("files.generate-commit-message") {
                start_generate(s);
                return true;
            }
            if diff::key(s, ev) {
                return true;
            }
            if crate::keys::command(s, "diff", ev) == Some("document.flip")
                && let Some(file) = s.diff.as_mut().and_then(|d| d.painted.first_mut())
                && file.markdown()
            {
                let on = !file.hunks.first().is_some_and(|h| h.rendering);
                for h in &mut file.hunks {
                    h.rendering = on;
                }
                return true;
            }
            false
        })
        .w_full()
        .h_full();
    // Each rail sits in its slot, always mounted: the slot is the pane's
    // shown width (0 while closed) and carries the grip on its inner
    // edge, so neither rail nor grip costs the diff any width.
    body.child(files_rail(s))
        .child(diff_pane(s))
        .child(draft_rail(s))
}

// ------------------------------------------------------------------ strip

fn arrows(ahead: Option<u32>, behind: Option<u32>) -> String {
    match (ahead, behind) {
        (None, _) | (_, None) => "gone".into(),
        (Some(a), Some(b)) => refs::drift(a, b).unwrap_or_else(|| "even".into()),
    }
}

/// Runs a shared verb by name, exactly as a key would.
pub(super) fn run(s: &mut State, command: &str) {
    if gitten_app::dispatch::dispatch(s, command) == gitten_app::dispatch::Dispatched::NotMine {
        s.notice = Some(format!("{command} is not available here"));
    }
}

// ------------------------------------------------------------- files rail

fn files_rail(s: &State) -> El {
    // The 10 pt inset rides inside the scroll viewport, so the viewport
    // spans the rail edge to edge and its bar hugs the pane's border.
    let mut list = col().w_full().gap(2.0).px(10.0);
    for shown in 0..s.files.visible_len() {
        list = match s.files.row_at(shown) {
            Some(Entry::Heading { section, count }) => {
                let section = *section;
                let slug = section.slug();
                let collapsed = s.files.section_collapsed(section);
                // Pressing the heading lands on the section's first file,
                // opening the section when it is folded — the shared model
                // owns that landing, this row only names the file.
                let first = s.files.rows().iter().find_map(|row| match row {
                    Entry::File(f) if f.section == section => Some(f.path.clone()),
                    _ => None,
                });
                let chevron = ui::disclosure(format!("files-{slug}-toggle"), !collapsed)
                    .focusable(true)
                    .help(if collapsed { "Expand" } else { "Fold" })
                    .on_press(move |s: &mut State, _tx: &mut Tx| {
                        s.files.toggle_section(section);
                        // Folding may have walked the cursor off its file;
                        // the diff follows the cursor, as a row press does.
                        s.show_current_file();
                    });
                list.child(
                    row()
                        .key(format!("files-heading-{slug}"))
                        .w_full()
                        .gap(6.0)
                        .pt(if shown == 0 { 0.0 } else { 16.0 })
                        .px(2.0)
                        .pb(6.0)
                        .items_center()
                        .focusable(true)
                        .on_press(move |s: &mut State, _tx: &mut Tx| {
                            if let Some(path) = &first
                                && s.files.go_to_file(section, path)
                            {
                                s.show_current_file();
                            }
                        })
                        .child(chevron)
                        .child(ui::section(section.label()))
                        .child(ui::spring())
                        .child(ui::words(count.clone(), t::section(), t::label())),
                )
            }
            Some(Entry::File(file)) => list.child(file_row(s, shown, file)),
            None => list,
        };
    }
    if s.files.available() && s.files.visible_len() == 0 {
        list = list.child(el().px(8.0).child(ui::muted("clean")));
    }
    let mut rail = ui::rail("files", s.changes.panes.width(ui::Side::Left), true)
        .py(14.0)
        .child(ui::bar(
            list.scroll(Default::default()).grow(1.0).min_h(0.0),
        ));
    if !s.stashes.is_empty() {
        let stashes_collapsed = s.changes.stashes_collapsed;
        let mut stashes = col().w_full().gap(2.0).pt(16.0).child(
            row()
                .w_full()
                .gap(6.0)
                .px(2.0)
                .pb(6.0)
                .items_center()
                .child(
                    ui::disclosure("files-stashes-toggle", !stashes_collapsed)
                        .focusable(true)
                        .help(if stashes_collapsed { "Expand" } else { "Fold" })
                        .on_press(|s: &mut State, _tx: &mut Tx| {
                            s.changes.stashes_collapsed = !s.changes.stashes_collapsed;
                        }),
                )
                .child(ui::section("Stashes")),
        );
        for stash in s.stashes.iter().take(5).filter(|_| !stashes_collapsed) {
            stashes = stashes.child(
                row()
                    .fold_glide(t::motion::FOLD)
                    .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
                    .px(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .child(
                        ui::words(stash.message.clone(), t::ui(), t::text_soft())
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(ui::mono_muted(format!("@{{{}}}", stash.index))),
            );
        }
        rail = rail.child(el().w_full().px(10.0).child(stashes));
    }
    ui::side_slot(
        &s.changes.panes,
        panes_of,
        ui::Side::Left,
        "files-slot",
        "files-grip",
        "Resize files",
        rail.on_key(files_key),
    )
}

fn file_row(s: &State, shown: usize, file: &gitten_app::panes::files::FileEntry) -> El {
    let current = shown == s.files.cursor();
    let (fill, fg) = if current {
        (t::row_on(), t::text_strong())
    } else {
        (rune::Color::TRANSPARENT, t::text())
    };
    let mut r = row()
        .key(format!("file-{}-{}", file.section.slug(), file.path_text))
        // Matched by path, so staging flies the row from Unstaged to Staged.
        .matched(format!("file:{}", file.path_text))
        .matched_motion(t::motion::MOVE)
        // Folding the section closes the row's space on the fold spring.
        .fold_glide(t::motion::FOLD)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(fill)
        .hover_fill(t::row_on())
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            s.files.go_to(shown);
            s.show_current_file();
        })
        .child(name_and_dir(&file.path_text, fg));
    match file.section {
        Section::Untracked => r = r.child(ui::tag("new", Tone::Good)),
        Section::Conflicts => r = r.child(ui::tag("conflict", Tone::Bad)),
        _ => {}
    }
    if let Some(from) = &file.renamed_from {
        let _ = from;
        r = r.child(ui::tag("renamed", Tone::Info));
    }
    if let Some((staged, total)) = s.files.counts().get(file.path.as_bytes()) {
        r = r.child(ui::muted(format!("{staged}/{total}")).shrink_by(0.0));
    }
    r
}

/// A file's basename first, its parent directory muted after it. The
/// directory gives up width first, and gives it up from the start: it
/// keeps its end (`…/testing/fakes`), the part that tells two folders
/// apart, rather than a head stub (`modules…`) every file in a package
/// shares. The basename truncates only once the directory is gone.
/// Display only: the full path rides on the tooltip.
fn name_and_dir(path: &str, fg: rune::Color) -> El {
    let (dir, name) = match path.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, path),
    };
    let mut group = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .items_center()
        .help(path.to_string());
    group = group.child(
        ui::words(name.to_string(), t::mono_small(), fg)
            .min_w(0.0)
            .shrink_by(0.01)
            .truncate(),
    );
    if let Some(dir) = dir {
        group = group.child(
            ui::mono_muted(dir.to_string())
                .grow(1.0)
                .min_w(0.0)
                .shrink_by(1.0)
                .truncate_head(),
        );
    }
    group
}

/// Whether any file row is showing — the first file row ends the search,
/// so this never walks past the headings at the top of the rail.
fn any_file_showing(s: &State) -> bool {
    (0..s.files.visible_len()).any(|shown| matches!(s.files.row_at(shown), Some(Entry::File(_))))
}

/// Keys while the files rail has focus: the shared verbs by name.
fn files_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    // ⌘⌫ is the platform's door to discard, as a menu item's would be.
    if ev.key == Key::Backspace && ev.mods.cmd {
        run(s, "files.discard");
        return true;
    }
    // The names the rail answers, as statics so the borrow of the keymap
    // ends before the state changes.
    let command = match crate::keys::command(s, "files", ev) {
        Some("view.down") => "view.down",
        Some("view.up") => "view.up",
        Some("files.stage") => "files.stage",
        Some("files.stage-all") => "files.stage-all",
        Some("files.generate-commit-message") => "files.generate-commit-message",
        _ => return false,
    };
    if command == "files.generate-commit-message" {
        start_generate(s);
        return true;
    }
    match command {
        "view.down" => s.files.down(),
        "view.up" => s.files.up(),
        verb => {
            run(s, verb);
            return true;
        }
    }
    s.show_current_file();
    true
}

// --------------------------------------------------------------- diff pane

fn diff_pane(s: &State) -> El {
    let mut main = col()
        .key("diff")
        .on_layout(|s: &mut State, r| {
            let width = r[2] - t::DIFF_INSET;
            if width != s.changes.width {
                s.changes.width = width;
                if let Some(d) = &mut s.diff {
                    for file in &mut d.painted {
                        file.reflow(width, &s.host);
                    }
                }
            }
        })
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .px(20.0)
        .py(16.0)
        .gap(12.0);
    // Each state keyed by what it is, so one never morphs into another's
    // slot; the loading placeholder is centred like the empty state it
    // stands in for, and delayed (see the strip) so a quick load shows the
    // empty body straight through to its result. `switch_desk` has already
    // cleared the previous desk's diff, so nothing of it is shown here.
    match &s.diff {
        // Nothing showing, not nothing loaded: a clean tree, or every
        // section folded away to its heading.
        None if s.files.available() && !any_file_showing(s) => {
            main = main
                .items_center()
                .justify_center()
                .child(ui::muted("no uncommitted changes").key("changes-empty"));
        }
        None => {
            main = main.items_center().justify_center().child(
                ui::muted("loading")
                    .key("changes-loading")
                    .enter_delay(t::motion::LOADING_DELAY),
            );
        }
        Some(diff) if diff.files.is_empty() => {
            main = main
                .child(ui::muted(format!("{} · no changes", diff.label)).key("changes-diff-empty"))
        }
        Some(diff) => {
            for (i, file) in diff.painted.iter().enumerate() {
                main = main.child(file_card(i, file, &s.host.theme));
            }
        }
    }
    ui::bar(main.scroll(Default::default()))
}

fn file_card(i: usize, file: &diff::File, theme: &Theme) -> El {
    // The counts never shrink: the path beside them is what gives.
    let mut stats = row()
        .shrink_by(0.0)
        .gap(4.0)
        .child(ui::words(
            format!("+{}", file.adds),
            t::caption(),
            t::good(),
        ))
        .child(ui::words(format!("−{}", file.dels), t::caption(), t::bad()));
    if file.moved > 0 {
        stats = stats.child(ui::words(
            format!("· {} moved", file.moved),
            t::caption(),
            t::muted(),
        ));
    }
    let mut card = ui::card(format!("diff-file-{i}")).child(
        ui::card_head()
            .child(ui::path(&file.path))
            .child(ui::spring())
            .children(file.markdown().then(|| {
                ui::document_switch(
                    &format!("diff-document-{i}"),
                    file.hunks.first().is_some_and(|h| h.rendering),
                    true,
                    move |s, on| {
                        if let Some(file) = s.diff.as_mut().and_then(|d| d.painted.get_mut(i)) {
                            for h in &mut file.hunks {
                                h.rendering = on;
                            }
                        }
                    },
                )
            }))
            .child(stats),
    );
    let mut drawn = 0;
    for (h, hunk) in file.hunks.iter().enumerate() {
        if h > 0 {
            card = card.child(diff::fold(&hunk.header, theme));
        }
        for line in hunk.lines() {
            if drawn == MAX_LINES {
                break;
            }
            card = card.child(diff::line(line, theme, false));
            drawn += 1;
        }
    }
    let total: usize = file.hunks.iter().map(|h| h.lines().len()).sum();
    if total > drawn {
        card = card.child(diff::fold(
            &format!("⋯ {} more lines", total - drawn),
            theme,
        ));
    }
    card
}

// -------------------------------------------------------------- draft rail

fn draft_rail(s: &State) -> El {
    let staged = s.files.staged_hunks() as usize;
    let title = text_input(&s.summary, t::ui_strong())
        .key("draft-title")
        .on_edit(|s: &mut State| &mut s.summary)
        .single_line()
        .placeholder("Title", t::muted())
        .w_full()
        .color(t::text_strong())
        .no_focus_ring()
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if crate::keys::command(s, "files", ev) == Some("files.generate-commit-message") {
                start_generate(s);
                return true;
            }
            if ev.key == Key::Enter && !ev.mods.cmd {
                tx.focus("draft-body", true);
                return true;
            }
            false
        });
    let body = text_input(&s.description, t::ui())
        .key("draft-body")
        .on_edit(|s: &mut State| &mut s.description)
        .return_inserts_newline(true)
        .placeholder("Body", t::muted())
        .w_full()
        .h(96.0)
        .color(t::text_soft())
        .no_focus_ring()
        .on_input_key(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
            if crate::keys::command(s, "files", ev) == Some("files.generate-commit-message") {
                start_generate(s);
                return true;
            }
            false
        });
    // ✦ beside the title: the mouse's door to the same command the
    // keymap names. Dimmed with its reason stated when there is nothing
    // for it to read, no command configured, or a generation already in
    // flight — a control that cannot act says so rather than waiting
    // silently for a click.
    let busy = s.changes.commit_rx.is_some();
    let gen_why = if busy {
        Some("Generating…")
    } else if s.host.commit_generate.is_empty() {
        Some("No commit command in gitten.toml")
    } else if staged == 0 {
        Some("Nothing staged")
    } else {
        None
    };
    let cap = crate::keys::cap(s, "files", "files.generate-commit-message");
    let mut gen_btn = Button::new("draft-generate", if busy { "✦ …" } else { "✦" })
        .small()
        .ai();
    if !cap.is_empty() {
        gen_btn = gen_btn.keys(cap);
    }
    if let Some(why) = gen_why {
        gen_btn = gen_btn.unavailable(why);
    }
    let gen_btn = gen_btn.build();
    let gen_btn = if gen_why.is_none() {
        gen_btn
            .on_press(|s: &mut State, _tx: &mut Tx| start_generate(s))
            .help("Generate a commit message from the staged changes")
    } else {
        gen_btn
    };
    let mut draft = col()
        .key("draft-1")
        .mx(12.0)
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(t::accent_well())
        .border(1.0, t::accent_line())
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(ui::words("1", t::mono(), t::accent_text()))
                .child(title.grow(1.0).min_w(0.0))
                .child(gen_btn),
        )
        .child(body)
        .child(
            row()
                .gap(4.0)
                .pl(18.0)
                .items_center()
                .child(ui::chip(
                    format!("{} staged", ui::count(staged, "hunk")),
                    false,
                ))
                .children(busy.then(|| ui::words("✦ generating", t::caption(), t::ai()).ml(6.0))),
        );
    if let Some(proposal) = &s.changes.commit_proposal {
        draft = draft
            .child(
                row()
                    .gap(6.0)
                    .items_center()
                    .child(ui::words("✦ suggested", t::caption(), t::ai()).shrink_by(0.0))
                    .child(
                        ui::words(proposal.title.clone(), t::ui(), t::text_soft())
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .help(proposal.title.clone()),
                    ),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        Button::new("draft-generate-use", "Use")
                            .small()
                            .ai()
                            .build()
                            .on_press(|s: &mut State, _tx: &mut Tx| {
                                if let Some(message) = s.changes.commit_proposal.take() {
                                    s.summary = TextEdit::new(message.title);
                                    s.description = TextEdit::new(message.body);
                                }
                            }),
                    )
                    .child(
                        Button::new("draft-generate-dismiss", "Dismiss")
                            .small()
                            .build()
                            .on_press(|s: &mut State, _tx: &mut Tx| {
                                s.changes.commit_proposal = None;
                            }),
                    ),
            );
    }
    if let Some(error) = &s.changes.commit_error {
        draft = draft
            .child(
                ui::words(error.clone(), t::caption(), t::bad())
                    .w_full()
                    .wrap_anywhere(),
            )
            .child(
                row()
                    .gap(6.0)
                    .child(
                        Button::new("draft-generate-retry", "Retry")
                            .small()
                            .build()
                            .on_press(|s: &mut State, _tx: &mut Tx| start_generate(s)),
                    )
                    .child(
                        Button::new("draft-generate-error-dismiss", "Dismiss")
                            .small()
                            .build()
                            .on_press(|s: &mut State, _tx: &mut Tx| {
                                s.changes.commit_error = None;
                            }),
                    ),
            );
    }
    let ready = !s.summary.text.trim().is_empty() && staged > 0;
    let commit = Button::new("commit", "Commit").keys("⌘↵");
    let commit = if ready { commit.primary() } else { commit };
    let rail = ui::rail("drafts", s.changes.panes.width(ui::Side::Right), false)
        .child(
            row()
                .px(16.0)
                .pt(14.0)
                .pb(8.0)
                .items_center()
                .child(ui::section("Draft commits"))
                .child(ui::spring()),
        )
        .child(draft)
        .child(ui::spring())
        .child(
            col()
                .mx(12.0)
                .my(12.0)
                .gap(6.0)
                .px(12.0)
                .py(12.0)
                .radius(10.0)
                .fill(t::strip())
                .child(
                    row()
                        .child(ui::muted("git, on commit"))
                        .child(ui::spring())
                        .child(ui::kbd("⌘`")),
                )
                .child(ui::words(
                    "git commit -F msg.txt",
                    t::mono_small(),
                    t::text_soft(),
                )),
        )
        .child(
            row().px(12.0).pb(14.0).child(
                commit
                    .build()
                    .grow(1.0)
                    .on_press(|s: &mut State, _tx: &mut Tx| commit_draft(s)),
            ),
        );
    ui::side_slot(
        &s.changes.panes,
        panes_of,
        ui::Side::Right,
        "drafts-slot",
        "drafts-grip",
        "Resize drafts",
        rail,
    )
}

/// Asks the configured command for a message for the staged side: the
/// staged diff and the repository's recent subjects go to it on stdin
/// from a worker thread, and the answer lands in [`poll`]. The draft as
/// it stands is snapshotted first — see `commit_snapshot` — so the
/// answer can tell typing done before the ask (which pressing ✦ already
/// agreed to replace) apart from typing done while it was in flight
/// (which it must not).
fn start_generate(s: &mut State) {
    if s.changes.commit_rx.is_some() {
        return;
    }
    if s.host.commit_generate.is_empty() {
        s.changes.commit_error =
            Some("No commit command — [commit] generate in gitten.toml".into());
        return;
    }
    if s.files.staged_hunks() == 0 {
        s.changes.commit_error = Some("Nothing staged".into());
        return;
    }
    s.changes.commit_error = None;
    s.changes.commit_proposal = None;
    s.changes.commit_snapshot = (s.summary.text.clone(), s.description.text.clone());
    let argv = s.host.commit_generate.clone();
    let root = s.repo_path.clone();
    let host = s.host.clone();
    let overrides = s.changes.overrides.clone();
    s.changes.commit_rx = Some(s.spawn_read(move |repo| {
        let pairs = repo.pairs_staged(None)?;
        let files = gitten_git::diff_pairs(&pairs, &host.differ, &overrides);
        let recent: Vec<String> = repo
            .log(12)
            .map(|commits| commits.iter().map(|c| c.subject.clone()).collect())
            .unwrap_or_default();
        gitten_app::commitmsg::generate(
            &root,
            &argv,
            &gitten_core::commitmsg::prompt(&files, &recent),
        )
    }));
}

/// Folds in a finished generation. True while one is in flight.
pub fn poll(s: &mut State) -> bool {
    let answer = match &s.changes.commit_rx {
        Some(rx) => match rx.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("Commit command stopped".into())),
        },
        None => None,
    };
    let Some(answer) = answer else {
        return s.changes.commit_rx.is_some();
    };
    s.changes.commit_rx = None;
    match answer {
        Ok(message) => {
            let current = (s.summary.text.clone(), s.description.text.clone());
            if current == s.changes.commit_snapshot {
                s.summary = TextEdit::new(message.title);
                s.description = TextEdit::new(message.body);
            } else {
                // Typed over meanwhile: the answer waits as a proposal
                // beside the draft rather than replacing the typing.
                s.changes.commit_proposal = Some(message);
            }
        }
        Err(error) => {
            s.changes.commit_error = Some(error.clone());
            s.notice = Some(format!("✦ {error}"));
        }
    }
    true
}

/// The draft's title and body as one message, through the shared verb.
fn commit_draft(s: &mut State) {
    let title = s.summary.text.trim().to_string();
    if title.is_empty() {
        s.notice = Some("a commit needs a title".into());
        return;
    }
    let body = s.description.text.trim();
    let message = if body.is_empty() {
        title
    } else {
        format!("{title}\n\n{body}")
    };
    act::commit_message(s, message);
}
