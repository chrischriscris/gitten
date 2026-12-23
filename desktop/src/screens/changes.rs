//! Changes: the desk's uncommitted work. Files on the left, the selected
//! file's diff in the middle, the draft commit on the right.
//!
//! This is the reference screen — the others copy its shape: a `strip`
//! that chains onto [`shell::strip`], a `body` of rails and cards built
//! from [`crate::ui`], every colour and size from [`crate::tokens`], every
//! key stable and readable (`file-unstaged-src/main.rs`) so a headless
//! script can press it.

use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::act::{self, Client, HunkAsk, HunkSelection, HunkSide};
use gitten_app::jobs::Job;
use gitten_app::panes::files::{Entry, Section};
use gitten_core::commitmsg::Message;
use gitten_core::list::Mark;
use gitten_core::refs::{self, StashId};
use gitten_core::source::DiffSource;
use gitten_core::theme::Theme;
use gitten_core::{Hunk, status::PathBytes};
use rune::{El, GrowthSpec, Key, KeyEvent, TextEdit, Tx, col, el, row, text_input};
use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

use crate::diff;
use crate::notice::run;
use crate::shell;
use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button, Tone};

pub(crate) mod switch;

/// What the Changes screen keeps between frames. The files list and its
/// section folds are the shared model's (`gitten_app::panes::files`); this
/// holds only the Stashes block's fold, because that list is the window's
/// own `Vec` — its fold is the window's too.
pub struct Model {
    stashes_collapsed: bool,
    /// Past the first few, the stashes wait behind a count.
    stashes_all: bool,
    /// The stash whose diff the main pane shows instead of a file's, and the
    /// one its buttons act on.
    pub(crate) stash: Option<StashId>,
    /// The hunk whose button was pressed last: what a hunk verb acts on,
    /// kept while its question stands.
    hunk: Option<(HunkSide, String, Hunk)>,
    /// The last draft committed, given back if that commit is undone.
    pub(crate) committed: (String, String),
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
    /// A branch switch playing on the files rail.
    pub(crate) switch: switch::Switch,
    /// How far down the files rail is scrolled.
    files_at: Rc<Cell<f32>>,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            stashes_collapsed: false,
            stashes_all: false,
            stash: None,
            hunk: None,
            committed: Default::default(),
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
            switch: Default::default(),
            files_at: Default::default(),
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
    // What of it is staged is on the draft card, beside the button it is for.
    let uncommitted = ui::count(files, "file");
    if s.files.available() {
        strip = strip.child(
            ui::fact("uncommitted", &uncommitted)
                .key("strip-uncommitted")
                .frame_motion(t::motion::GLIDE),
        );
    }
    if !s.answered("files") {
        // Only a desk's first read: a refresh keeps what is on screen until
        // its answer lands, and has nothing to say. Delayed: a load that lands inside `LOADING_DELAY` never shows this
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
            .detail(if behind > 0 {
                refs::behind_text(behind)
            } else {
                String::new()
            })
            .halo(preview::is_open(s, preview::Kind::Pull))
            .build()
            .on_press(|s: &mut State, _tx: &mut Tx| preview::start(s, preview::Kind::Pull)),
        preview::Kind::Pull,
    );
    let push = preview::wire(
        Button::new("push", "Push")
            .detail(if ahead > 0 {
                refs::ahead_text(ahead)
            } else {
                String::new()
            })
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

// ------------------------------------------------------------- files rail

/// The longest list drawn whole. Under it every row is an element, so a staged
/// file can fly to its section and a branch switch can slide its rows. Each row
/// costs about a millisecond to lay out, and a refactor changes hundreds of
/// files: past this only the rows near the viewport are built, and they do not
/// travel.
const WHOLE_LIST: usize = 80;

fn files_rail(s: &State) -> El {
    // The 10 pt inset rides inside the scroll viewport, so the viewport
    // spans the rail edge to edge and its bar hugs the pane's border.
    let list = || col().w_full().px(10.0);
    let switch = &s.changes.switch;
    let mut cascade = switch::Cascade::default();
    let shown = s.files.visible_len();
    let list = if let Some(ghosts) = switch.ghosts() {
        // A branch switch: the list that was showing, drawn as it was and
        // inert, until the new one is in and the rows it lacks are gone. A
        // long one is on screen for a moment and only its top is.
        let mut list = list().gap(2.0);
        for (shown, ghost) in ghosts.iter().take(WHOLE_LIST).enumerate() {
            let row = match &ghost.row {
                Some(Entry::Heading { section, count }) => {
                    heading_row(&ghost.key, shown, *section, count, ghost.collapsed, None)
                }
                Some(Entry::File(file)) => {
                    file_row(&ghost.key, file, ghost.current, ghost.counts, false)
                }
                None => clean_row(),
            };
            list = list.child(switch::dress(switch, &ghost.key, row, &mut cascade));
        }
        list
    } else if shown > WHOLE_LIST {
        list()
            .key("files-rows")
            .growth(GrowthSpec::default())
            .virtual_rows::<State>(shown, 34.0, rail_key, rail_row)
            .virtual_overscan(0.5, 0.25)
    } else {
        let mut list = list().gap(2.0);
        for shown in 0..shown {
            let Some(mut row) = live_row(s, shown) else {
                continue;
            };
            if let Some(Entry::File(file)) = s.files.row_at(shown)
                && switch.is_off()
            {
                // Matched by path, so staging flies the row from
                // Unstaged to Staged. A file in both is two rows, and
                // only one of them can hold the path. Not mid-switch: a row the new
                // branch draws under another section is a new row.
                let twice = s
                    .files
                    .counts()
                    .get(file.path.as_bytes())
                    .is_some_and(|(staged, total)| *staged > 0 && staged < total);
                row = row
                    .matched(matched_id(file, twice))
                    .matched_motion(t::motion::MOVE);
            }
            let key = rail_key(s, shown);
            list = list.child(switch::dress(switch, &key, row, &mut cascade));
        }
        if s.files.available() && shown == 0 {
            list = list.child(switch::dress(
                switch,
                switch::CLEAN_KEY,
                clean_row(),
                &mut cascade,
            ));
        }
        list
    };
    let mut rail = ui::rail("files", s.changes.panes.width(ui::Side::Left), true)
        .py(14.0)
        .child(ui::bar(
            col()
                .key(FILES_LIST)
                .w_full()
                .scroll(Default::default())
                .grow(1.0)
                .min_h(0.0)
                .on_scroll_offset({
                    let at = s.changes.files_at.clone();
                    move |pos| at.set(pos.offset[1])
                })
                .child(list),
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
        if !stashes_collapsed {
            let all = s.changes.stashes_all;
            let shown = if all { s.stashes.len() } else { STASHES_SHOWN };
            let mut list = col().key("stash-list").w_full().gap(2.0);
            for stash in s.stashes.iter().take(shown) {
                list = list.child(stash_row(s, stash));
            }
            let more = s.stashes.len().saturating_sub(shown);
            if more > 0 {
                list = list.child(
                    row()
                        .key("stashes-more")
                        .w_full()
                        .h(28.0)
                        .px(8.0)
                        .items_center()
                        .radius(t::RADIUS_ROW)
                        .hover_fill(t::row_hover())
                        .focusable(true)
                        .on_press(|s: &mut State, _tx: &mut Tx| s.changes.stashes_all = true)
                        .child(ui::muted(format!("{more} more"))),
                );
            }
            stashes = stashes.child(ui::bar(list.scroll(Default::default()).max_h(230.0)));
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

/// The files rail's scroll viewport.
const FILES_LIST: &str = "files-list";

/// A new list landed. A long one keeps the reader's row where it was when rows
/// come in above it, which at the top would hide the section a staged file just
/// opened: a list read from its top stays there.
pub(crate) fn files_landed(s: &State, tx: &mut Tx) {
    if s.files.visible_len() > WHOLE_LIST && s.changes.files_at.get() < 1.0 {
        tx.scroll_to(FILES_LIST, 0.0, 0.0);
    }
}

/// Row `shown` of the list as it stands, a heading or a file.
fn live_row(s: &State, shown: usize) -> Option<El> {
    let key = rail_key(s, shown);
    Some(match s.files.row_at(shown)? {
        Entry::Heading { section, count } => heading_row(
            &key,
            shown,
            *section,
            count,
            s.files.section_collapsed(*section),
            Some(&s.files),
        ),
        Entry::File(file) => {
            let counts = s.files.counts().get(file.path.as_bytes()).copied();
            let current = shown == s.files.cursor() && s.changes.stash.is_none();
            file_row(&key, file, current, counts, true)
        }
    })
}

/// The element key of row `shown`, which says what the row is of and not where
/// it sits.
fn rail_key(s: &State, shown: usize) -> Cow<'_, str> {
    match s.files.row_at(shown) {
        Some(Entry::Heading { section, .. }) => switch::heading_key(section.slug()).into(),
        Some(Entry::File(file)) => switch::file_key(file.section.slug(), &file.path_text).into(),
        None => Cow::Borrowed("file-?"),
    }
}

/// Row `shown` of a long list. Virtual rows stack without a gap, so the row
/// brings its own.
fn rail_row(s: &State, shown: usize) -> El {
    let slot = el().w_full().pb(2.0);
    match live_row(s, shown) {
        Some(row) => slot.child(row),
        None => slot.h(34.0),
    }
}

/// Stashes listed before the rest fold into a count.
const STASHES_SHOWN: usize = 5;

/// One stash. Pressing it shows its diff, with what can be done to it above.
fn stash_row(s: &State, stash: &refs::Stash) -> El {
    let id = StashId::of(stash);
    let current = s.changes.stash.as_ref() == Some(&id);
    row()
        .key(format!("stash-{}", stash.commit))
        .fold_glide(t::motion::FOLD)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if current {
            t::row_on()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(if current { t::row_on() } else { t::row_hover() })
        .focusable(true)
        .help(stash.message.clone())
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            s.changes.stash = Some(id.clone());
            s.show_current_file();
        })
        .child(
            ui::words(
                stash.message.clone(),
                t::ui(),
                if current {
                    t::text_strong()
                } else {
                    t::text_soft()
                },
            )
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
        )
        .child(ui::mono_muted(format!("@{{{}}}", stash.index)))
}

/// Moves the pane from a stash back to the files.
fn leave_stash(s: &mut State) {
    s.changes.stash = None;
}

fn clean_row() -> El {
    el().key(switch::CLEAN_KEY)
        .px(8.0)
        .child(ui::muted("clean"))
}

/// A section heading. `live` is the list it heads, for the presses; a
/// heading drawn through a switch has none.
fn heading_row(
    key: &str,
    shown: usize,
    section: Section,
    count: &str,
    collapsed: bool,
    live: Option<&gitten_app::panes::files::Files>,
) -> El {
    let slug = section.slug();
    let mut chevron = ui::disclosure(format!("files-{slug}-toggle"), !collapsed)
        .focusable(true)
        .help(if collapsed { "Expand" } else { "Fold" });
    let mut heading = row()
        .key(key.to_string())
        .w_full()
        .gap(6.0)
        .pt(if shown == 0 { 0.0 } else { 16.0 })
        .px(2.0)
        .pb(6.0)
        .items_center()
        .focusable(true);
    if let Some(files) = live {
        // Pressing the heading lands on the section's first file,
        // opening the section when it is folded — the shared model
        // owns that landing, this row only names the file.
        let first = files.rows().iter().find_map(|row| match row {
            Entry::File(f) if f.section == section => Some(f.path.clone()),
            _ => None,
        });
        chevron = chevron.on_press(move |s: &mut State, _tx: &mut Tx| {
            s.files.toggle_section(section);
            // Folding may have walked the cursor off its file;
            // the diff follows the cursor, as a row press does.
            s.show_current_file();
        });
        heading = heading.on_press(move |s: &mut State, _tx: &mut Tx| {
            if let Some(path) = &first
                && s.files.go_to_file(section, path)
            {
                leave_stash(s);
                s.show_current_file();
            }
        });
    }
    let heading = heading
        .child(chevron)
        .child(ui::section(section.label()))
        .child(ui::spring())
        .child(ui::words(count.to_string(), t::section(), t::label()));
    let (icon, name) = match section {
        Section::Staged => (&ui::ICON_MINUS, "Unstage all"),
        Section::Unstaged | Section::Untracked => (&ui::ICON_PLUS, "Stage all"),
        Section::Conflicts => return heading,
    };
    if live.is_none() {
        return heading;
    }
    heading.pr(5.0).child(
        ui::row_action(format!("files-{slug}-all"), icon, name).on_press(
            move |s: &mut State, _tx: &mut Tx| {
                // The shared verb takes the side the cursor is in.
                if let Some(path) = s.files.paths_in(section).first().cloned()
                    && s.files.go_to_file(section, &path)
                {
                    leave_stash(s);
                    run(s, "files.stage-all");
                }
            },
        ),
    )
}

/// What a file row's buttons do to it: the shared verb, on that row.
fn file_actions(section: Section, path: &PathBytes, key: &str) -> Vec<El> {
    let action = |name: &str, icon, label: &str, command: &'static str| {
        let path = path.clone();
        ui::row_action(format!("{key}-{name}"), icon, label).on_press(
            move |s: &mut State, _tx: &mut Tx| {
                if s.files.go_to_file(section, &path) {
                    leave_stash(s);
                    s.show_current_file();
                    run(s, command);
                }
            },
        )
    };
    match section {
        Section::Staged => vec![action("unstage", &ui::ICON_MINUS, "Unstage", "files.stage")],
        Section::Unstaged | Section::Untracked => vec![
            action("discard", &ui::ICON_DISCARD, "Discard", "files.discard"),
            action("stage", &ui::ICON_PLUS, "Stage", "files.stage"),
        ],
        // Its answers are above its diff, where there is room to name them.
        Section::Conflicts => Vec::new(),
    }
}

/// The element key of a file's row.
pub fn row_key(section: Section, path_text: &str) -> String {
    switch::file_key(section.slug(), path_text)
}

/// The identity a row keeps as its file moves between sections. The staged
/// row of a file that is also unstaged gets one of its own.
fn matched_id(file: &gitten_app::panes::files::FileEntry, twice: bool) -> String {
    if twice && file.section == Section::Staged {
        format!("file-staged:{}", file.path_text)
    } else {
        format!("file:{}", file.path_text)
    }
}

/// One file. `live` in the list as it stands; a row drawn through a switch is
/// there to be seen and not pressed.
fn file_row(
    key: &str,
    file: &gitten_app::panes::files::FileEntry,
    current: bool,
    counts: Option<(u32, u32)>,
    live: bool,
) -> El {
    let (fill, fg) = if current {
        (t::row_on(), t::text_strong())
    } else {
        (rune::Color::TRANSPARENT, t::text())
    };
    let mut r = row()
        .key(key.to_string())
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
        .hover_fill(if current { t::row_on() } else { t::row_hover() })
        .hover_group_pointer()
        .focusable(true)
        .child(name_and_dir(&file.path_text, fg));
    if live {
        let (section, path) = (file.section, file.path.clone());
        r = r.pr(5.0).on_press(move |s: &mut State, _tx: &mut Tx| {
            leave_stash(s);
            s.files.go_to_file(section, &path);
            s.show_current_file();
        });
    }
    match file.section {
        Section::Untracked => r = r.child(ui::tag("new", Tone::Good)),
        Section::Conflicts => r = r.child(ui::tag("conflict", Tone::Bad)),
        _ if file.mark == Mark::Delete => r = r.child(ui::tag("deleted", Tone::Bad)),
        _ if file.mark == Mark::Add => r = r.child(ui::tag("new", Tone::Good)),
        _ => {}
    }
    if file.renamed_from.is_some() {
        r = r.child(ui::tag("renamed", Tone::Info));
    }
    if let Some((staged, total)) = counts {
        r = r.child(
            ui::muted(format!("{staged}/{total}"))
                .key("hunks")
                .shrink_by(0.0)
                .help(format!(
                    "{staged} of {} staged",
                    ui::count(total as usize, "hunk")
                )),
        );
    }
    if live {
        let actions = file_actions(file.section, &file.path, key);
        if !actions.is_empty() {
            r = r.child(ui::row_actions(current, actions).key("actions"));
        }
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
fn files_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // ⌘⌫ is the platform's door to discard, as a menu item's would be.
    if ev.key == Key::Backspace && ev.mods.cmd {
        run(s, "files.discard");
        return true;
    }
    // The names the rail answers, as statics so the borrow of the keymap
    // ends before the state changes.
    const VERBS: [&str; 9] = [
        "files.stage",
        "files.stage-all",
        "files.discard",
        "files.ignore",
        "files.stash",
        "files.resolve-ours",
        "files.resolve-theirs",
        "files.resolve-both",
        "files.resolve-keep",
    ];
    let name = crate::keys::command(s, "files", ev);
    if let Some(verb) = VERBS.into_iter().find(|v| Some(*v) == name) {
        run(s, verb);
        return true;
    }
    match name {
        Some("files.generate-commit-message") => {
            start_generate(s);
            return true;
        }
        Some("view.down") => s.files.down(),
        Some("view.up") => s.files.up(),
        _ => return false,
    }
    leave_stash(s);
    s.show_current_file();
    tx.scroll_into_view(rail_key(s, s.files.cursor()).into_owned());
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
    if let Some(stash) = &s.changes.stash {
        main = main.child(stash_bar(s, stash));
    } else if let Some(file) = s.files.current_file()
        && file.section == Section::Conflicts
    {
        main = main.child(conflict_bar(s, file));
    }
    // Each state keyed by what it is, so one never morphs into another's
    // slot; the loading placeholder is centred like the empty state it
    // stands in for, and delayed (see the strip) so a quick load shows the
    // empty body straight through to its result. `switch_desk` has already
    // cleared the previous desk's diff, so nothing of it is shown here.
    match &s.diff {
        // Nothing showing, not nothing loaded: a clean tree, or every
        // section folded away to its heading.
        None if s.diff_error.is_some() => {
            main = main.child(
                col()
                    .key("changes-diff-error")
                    .gap(4.0)
                    .child(ui::ui("Diff unavailable"))
                    .child(ui::muted(s.diff_error.clone().unwrap_or_default()).wrap_anywhere()),
            );
        }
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
            // A conflict is answered whole, by the bar above it.
            let conflict = s.selected_conflict().is_some();
            let side = hunk_side(&diff.source).filter(|_| !conflict);
            for (i, file) in diff.painted.iter().enumerate() {
                main = main.child(file_card(s, i, file, SHOWN, side));
            }
        }
    }
    ui::bar(main.scroll(Default::default()))
}

/// The bar over a stash's diff: what it is, and what can be done with it.
fn stash_bar(s: &State, id: &StashId) -> El {
    let message = s
        .stashes
        .iter()
        .find(|e| e.commit == id.commit)
        .map(|e| e.message.clone())
        .unwrap_or_default();
    pane_bar("stash-bar", format!("stash@{{{}}}", id.index), message)
        .child(verb("stash-drop", "Drop", "stashes.drop"))
        .child(verb("stash-pop", "Pop", "stashes.pop").help("Apply, then drop"))
        .child(verb("stash-apply", "Apply", "stashes.apply"))
}

/// The bar over a conflicted file: how the sides disagree, and the answers
/// git takes for it.
fn conflict_bar(s: &State, file: &gitten_app::panes::files::FileEntry) -> El {
    let how = match file.letters {
        "UU" => "both modified",
        "AA" => "both added",
        "DD" => "both deleted",
        "AU" => "added by ours",
        "UA" => "added by theirs",
        "DU" => "deleted by ours",
        "UD" => "deleted by theirs",
        _ => "",
    };
    let answer = |key: &str, label: &str, command: &'static str| {
        Button::new(key, label)
            .keys(crate::keys::cap(s, "files", command))
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| run(s, command))
    };
    // A rebase replays your commits onto the other branch, so git's `ours` is
    // that branch and `theirs` is your commit.
    let rebasing = s
        .operation
        .is_some_and(|o| o.kind == gitten_core::operation::Kind::Rebase);
    let (ours, theirs) = if rebasing {
        ("The branch rebased onto", "The commit being replayed")
    } else {
        ("The branch checked out", "The incoming change")
    };
    let mut bar = pane_bar("conflict-bar", "Conflict".into(), how.into())
        .child(answer("resolve-ours", "Ours", "files.resolve-ours").help(ours))
        .child(answer("resolve-theirs", "Theirs", "files.resolve-theirs").help(theirs));
    // Joining them needs both to be there.
    if matches!(file.letters, "UU" | "AA") {
        bar = bar
            .child(answer("resolve-both", "Both", "files.resolve-both").help("Ours, then theirs"));
    }
    bar.child(
        answer("resolve-keep", "Mark resolved", "files.resolve-keep")
            .help("Take the file as it is on disk"),
    )
}

fn pane_bar(key: &str, title: String, detail: String) -> El {
    row()
        .key(key.to_string())
        .w_full()
        .gap(6.0)
        .items_center()
        .child(ui::words(title, t::ui_strong(), t::text_strong()).shrink_by(0.0))
        .child(
            ui::muted(detail.clone())
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(detail),
        )
}

fn verb(key: &str, label: &str, command: &'static str) -> El {
    Button::new(key, label)
        .build()
        .on_press(move |s: &mut State, _tx: &mut Tx| run(s, command))
}

// ------------------------------------------------------------------- hunks

/// Which side of the index a shown diff is, when its hunks can be moved one
/// at a time.
fn hunk_side(source: &DiffSource) -> Option<HunkSide> {
    match source {
        DiffSource::Staged { .. } => Some(HunkSide::Staged),
        DiffSource::Unstaged { .. } => Some(HunkSide::Unstaged),
        _ => None,
    }
}

/// A hunk verb on its way through the queue. Aiming it reads the file again
/// (`act::hunk_job`), so that happens with the write and not on a press.
struct HunkWrite {
    name: String,
    command: &'static str,
    ask: HunkAsk,
    repo: gitten_git::Handle,
    differs: gitten_core::differ::Differs,
    overrides: gitten_core::differ::Overrides,
}

impl Job for HunkWrite {
    fn name(&self) -> &str {
        &self.name
    }

    fn run(self: Box<Self>) -> Result<(), String> {
        act::hunk_job(
            self.command,
            self.ask,
            &self.repo,
            &self.differs,
            &self.overrides,
        )?
        .run()
    }
}

/// The hunk verbs, by the shared names. They are not in the shared dispatch
/// table because only a client knows which hunk it means; here it is the one
/// whose button was pressed. False for any other command.
pub fn hunk_verb(s: &mut State, command: &str) -> bool {
    let (command, what) = match command {
        "diff.stage-hunk" => ("diff.stage-hunk", "stage"),
        "diff.unstage-hunk" => ("diff.unstage-hunk", "unstage"),
        "diff.discard-hunk" => ("diff.discard-hunk", "discard"),
        _ => return false,
    };
    let Some((side, path, hunk)) = s.changes.hunk.clone() else {
        return true;
    };
    if command == "diff.discard-hunk" {
        let aim = format!("{path}\0{}", hunk.header);
        if !s.confirm_or_arm(command, aim.as_bytes()) {
            s.ask(format!("discard this hunk of {path}?"));
            return true;
        }
    }
    let job = HunkWrite {
        name: format!("{what} hunk of {path}"),
        command,
        ask: HunkAsk {
            path,
            side,
            selection: HunkSelection::Whole(hunk),
        },
        repo: s.repo.clone(),
        differs: s.host.differ.clone(),
        overrides: s.changes.overrides.clone(),
    };
    s.submit(Box::new(job));
    true
}

/// A hunk's header, with its buttons when its side has any.
fn hunk_head(file: &diff::File, i: usize, h: usize, theme: &Theme, side: Option<HunkSide>) -> El {
    let head = diff::fold(&file.hunks[h].header, theme).key(format!("hunk-{i}-{h}"));
    let Some(side) = side else {
        return head;
    };
    let action = |name: &str, label: &str, command: &'static str| {
        Button::new(format!("hunk-{i}-{h}-{name}"), label)
            .small()
            .ghost()
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                s.changes.hunk = s.diff.as_ref().and_then(|d| {
                    let file = d.files.get(i)?;
                    Some((side, file.path.clone(), file.hunks.get(h)?.clone()))
                });
                run(s, command);
            })
    };
    match side {
        HunkSide::Staged => head.child(action("unstage", "Unstage hunk", "diff.unstage-hunk")),
        _ => head
            .child(action("discard", "Discard hunk", "diff.discard-hunk"))
            .child(action("stage", "Stage hunk", "diff.stage-hunk")),
    }
}

// -------------------------------------------------------------- file cards

/// Where a card's rows find their file again: the windowed list builds them
/// from the state, long after the card was.
#[derive(Clone, Copy)]
pub struct Cards {
    pub key: &'static str,
    pub get: fn(&State, usize) -> Option<&diff::File>,
    pub get_mut: fn(&mut State, usize) -> Option<&mut diff::File>,
}

/// The files of the diff this screen shows.
const SHOWN: Cards = Cards {
    key: "diff",
    get: |s, i| s.diff.as_ref()?.painted.get(i),
    get_mut: |s, i| s.diff.as_mut()?.painted.get_mut(i),
};

/// One file's diff as a card. `side` offers the hunk verbs of that side.
pub fn file_card(
    s: &State,
    i: usize,
    file: &diff::File,
    cards: Cards,
    side: Option<HunkSide>,
) -> El {
    let theme = &s.host.theme;
    let key = cards.key;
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
    let card = ui::card(format!("{key}-file-{i}")).child(
        ui::card_head()
            .child(ui::path(&file.path))
            .child(ui::spring())
            .children(file.markdown().then(|| {
                ui::document_switch(
                    &s.pills,
                    &format!("{key}-document-{i}"),
                    file.hunks.first().is_some_and(|h| h.rendering),
                    true,
                    move |s, on| {
                        if let Some(file) = (cards.get_mut)(s, i) {
                            for h in &mut file.hunks {
                                h.rendering = on;
                            }
                        }
                    },
                )
            }))
            .child(stats),
    );
    let rows = Rows::of(file, side.is_some());
    let total = rows.total;
    if total <= diff::VIRTUAL_ABOVE {
        return card.children((0..total).map(|n| diff_row(file, i, &rows, theme, side, n)));
    }
    let laid = file.hunks.iter().map(|h| h.version()).max().unwrap_or(0);
    let rendered = file.hunks.first().is_some_and(|h| h.rendering);
    let version = laid << 1 | u64::from(rendered);
    let heights = rows.clone();
    card.child(diff::windowed(
        format!("{key}-rows-{i}-{}", file.path),
        total,
        version,
        |n, emit| diff::numbered("diff-row-", n, emit),
        move |s: &State, n| {
            let file = (cards.get)(s, i)?;
            let (h, row) = heights.at(n);
            match row {
                Some(row) => file.hunks.get(h)?.row_height(row),
                None => Some(t::LINE_H),
            }
        },
        move |s: &State, n| match (cards.get)(s, i) {
            Some(file) => diff_row(file, i, &rows, &s.host.theme, side, n),
            None => el(),
        },
    ))
}

/// Which hunk each row of a file's card falls in. A header stands between
/// two hunks, and over the first one only where it has buttons to carry.
#[derive(Clone)]
struct Rows {
    starts: Rc<[usize]>,
    total: usize,
    first: bool,
}

impl Rows {
    fn of(file: &diff::File, first: bool) -> Rows {
        let mut total = 0;
        let starts = file
            .hunks
            .iter()
            .enumerate()
            .map(|(h, hunk)| {
                let start = total;
                total += hunk.len() + usize::from(first || h > 0);
                start
            })
            .collect();
        Rows {
            starts,
            total,
            first,
        }
    }

    /// The hunk row `n` falls in, and its row there; `None` is the header.
    fn at(&self, n: usize) -> (usize, Option<usize>) {
        let h = self.starts.partition_point(|&start| start <= n) - 1;
        let head = usize::from(self.first || h > 0);
        (h, (n - self.starts[h]).checked_sub(head))
    }
}

fn diff_row(
    file: &diff::File,
    i: usize,
    rows: &Rows,
    theme: &Theme,
    side: Option<HunkSide>,
    n: usize,
) -> El {
    let (h, row) = rows.at(n);
    match row {
        Some(row) if row < file.hunks[h].len() => {
            diff::line(&file.row(h, row, theme), theme, false)
        }
        Some(_) => el(),
        None => hunk_head(file, i, h, theme, side),
    }
}

// -------------------------------------------------------------- draft rail

fn draft_rail(s: &State) -> El {
    let staged = s.files.staged_hunks() as usize;
    let title = text_input(&s.summary, t::ui_strong())
        .key("draft-title")
        .on_edit(|s: &mut State| &mut s.summary)
        .single_line()
        .label_static("Commit title")
        .placeholder("Title", t::muted())
        .w_full()
        .color(t::text_strong())
        .no_focus_ring()
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if crate::keys::command(s, "files", ev) == Some("files.generate-commit-message") {
                start_generate(s);
                return true;
            }
            if ev.key == Key::Enter {
                if ev.mods.cmd {
                    commit_draft(s, tx);
                } else {
                    tx.focus("draft-body", true);
                }
                return true;
            }
            false
        });
    let body = text_input(&s.description, t::ui())
        .key("draft-body")
        .on_edit(|s: &mut State| &mut s.description)
        .return_inserts_newline(true)
        .label_static("Commit body")
        .placeholder("Body", t::muted())
        .w_full()
        .h(96.0)
        .color(t::text_soft())
        .no_focus_ring()
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if crate::keys::command(s, "files", ev) == Some("files.generate-commit-message") {
                start_generate(s);
                return true;
            }
            if ev.key == Key::Enter && ev.mods.cmd {
                commit_draft(s, tx);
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
    let listed = s.answered("files");
    let gen_why = if busy {
        Some("Generating…")
    } else if s.host.commit_generate.is_empty() {
        Some("No commit command in gitten.toml")
    } else if !listed {
        Some("loading")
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
                .items_center()
                .child(ui::chip(
                    match staged {
                        _ if !listed => "loading".to_string(),
                        0 => "nothing staged".to_string(),
                        n => format!("{} staged", ui::count(n, "hunk")),
                    },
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
    let commit = Button::new("commit", "Commit").keys("⌘↵").primary();
    let commit = match no_commit(s) {
        Some(why) => commit.unavailable(why).build(),
        None => commit
            .build()
            .on_press(|s: &mut State, tx: &mut Tx| commit_draft(s, tx)),
    };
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
                .child(ui::muted("git, on commit"))
                .child(ui::words(
                    "git commit -F msg.txt",
                    t::mono_small(),
                    t::text_soft(),
                )),
        )
        .child(row().px(12.0).pb(14.0).child(commit.grow(1.0)));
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
pub fn start_generate(s: &mut State) {
    if s.changes.commit_rx.is_some() || !s.answered("files") {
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
            // The draft rail shows it, with Retry beside it.
            s.changes.commit_error = Some(error);
        }
    }
    true
}

/// Why the draft cannot be committed, when it cannot.
fn no_commit(s: &State) -> Option<&'static str> {
    if s.pending_commit.is_some() {
        Some("Committing")
    } else if !s.answered("files") {
        Some("Loading")
    } else if !s.files.paths_in(Section::Conflicts).is_empty() {
        Some("Unresolved conflicts")
    } else if s.files.paths_in(Section::Staged).is_empty() {
        Some("Nothing staged")
    } else if s.summary.text.trim().is_empty() {
        Some("No title")
    } else {
        None
    }
}

/// The draft's title and body as one message, through the shared verb.
pub fn commit_draft(s: &mut State, tx: &mut Tx) {
    if let Some(why) = no_commit(s) {
        s.say_plain(why);
        if s.summary.text.trim().is_empty() {
            tx.focus("draft-title", true);
        }
        return;
    }
    let title = s.summary.text.trim().to_string();
    let body = s.description.text.trim().to_string();
    let message = if body.is_empty() {
        title.clone()
    } else {
        format!("{title}\n\n{body}")
    };
    s.changes.committed = (title, body);
    act::commit_message(s, message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_files_rows_run_through_its_hunk_headers() {
        // Two rows, then a header and one row.
        let rows = Rows {
            starts: [0, 2].into(),
            total: 4,
            first: false,
        };
        let all: Vec<_> = (0..4).map(|n| rows.at(n)).collect();
        assert_eq!(all, [(0, Some(0)), (0, Some(1)), (1, None), (1, Some(0))]);
        // A header over the first hunk too, where it has buttons.
        let rows = Rows {
            starts: [0, 3].into(),
            total: 5,
            first: true,
        };
        let all: Vec<_> = (0..5).map(|n| rows.at(n)).collect();
        assert_eq!(
            all,
            [
                (0, None),
                (0, Some(0)),
                (0, Some(1)),
                (1, None),
                (1, Some(0))
            ]
        );
    }
}
