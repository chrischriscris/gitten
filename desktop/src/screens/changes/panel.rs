//! The panel beside the page: where the worktree stands, its files by what
//! the next commit takes of them, and the stashes.

use std::borrow::Cow;
use std::cell::RefCell;

use gitten_app::panes::files::{Entry, FileEntry, Files, Section};
use gitten_core::list::Mark;
use gitten_core::refs::{Stash, StashId};
use rune::{Color, El, GrowthSpec, Tx, col, el, row};

use super::{switch, verb};
use crate::notice::run;
use crate::screens::facts;
use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button, Check, Tone};

/// Stashes listed before the rest fold into a count.
const STASHES_SHOWN: usize = 5;

pub fn view(s: &State) -> El {
    let cards = [Some(facts::card(s, None)), files_card(s), stashes_card(s)];
    let panel = ui::panel_at(
        "changes-panel",
        s.changes.panes.width(ui::Side::Right),
        &s.changes.panel_at,
        cards.into_iter().flatten(),
    );
    ui::side_slot(
        &s.changes.panes,
        super::panes_of,
        ui::Side::Right,
        "changes-panel-slot",
        "changes-panel-grip",
        "Resize the panel",
        panel,
    )
}

// ------------------------------------------------------------------ files

/// The shown rows in the order they are drawn: what blocks a commit first.
pub fn order(files: &Files) -> Vec<usize> {
    let conflict = |shown: &usize| {
        let section = match files.row_at(*shown) {
            Some(Entry::Heading { section, .. }) => *section,
            Some(Entry::File(file)) => file.section,
            None => return false,
        };
        section == Section::Conflicts
    };
    let (mut first, rest): (Vec<usize>, Vec<usize>) = (0..files.visible_len()).partition(conflict);
    first.extend(rest);
    first
}

/// Moves the cursor to the next file as drawn.
pub fn step(files: &mut Files, by: isize) -> bool {
    let rows: Vec<usize> = order(files)
        .into_iter()
        .filter(|&shown| matches!(files.row_at(shown), Some(Entry::File(_))))
        .collect();
    let at = rows.iter().position(|&shown| shown == files.cursor());
    let next = match at {
        Some(at) => at.checked_add_signed(by),
        None => Some(0),
    };
    let Some(&shown) = next.and_then(|next| rows.get(next)) else {
        return false;
    };
    files.go_to(shown);
    true
}

/// Past this many rows only the ones in view are built, and none of them
/// flies between sections or slides in a switch.
pub const LONG: usize = 100;

/// [`order`] as it was last worked out, and the list version it is of.
#[derive(Default)]
pub struct Drawn(RefCell<(u64, Vec<usize>)>);

impl Drawn {
    fn sync(&self, files: &Files) {
        let mut drawn = self.0.borrow_mut();
        if drawn.0 != files.version() {
            *drawn = (files.version(), order(files));
        }
    }

    fn row(&self, at: usize) -> Option<usize> {
        self.0.borrow().1.get(at).copied()
    }
}

/// A new list landed. A long one keeps the row being read where it was when
/// rows come in above it, which at the top would push the first section out of
/// sight: a panel read from its top stays there.
pub fn landed(s: &State, tx: &mut Tx) {
    if s.files.visible_len() > LONG && s.changes.panel_at.get() < 1.0 {
        tx.scroll_to("changes-panel-scroll", 0.0, 0.0);
    }
}

fn files_card(s: &State) -> Option<El> {
    let switch = &s.changes.switch;
    // A worktree switch: the list that was showing, drawn as it was and
    // inert, until the new one is in and the rows it lacks are gone.
    let ghosts = switch.ghosts();
    s.changes.drawn.sync(&s.files);
    let count = ghosts.map_or(s.files.visible_len(), <[_]>::len);
    let list = ui::panel_card("files");
    if count > LONG {
        let version = (ghosts.is_some(), s.files.version());
        return Some(
            list.child(
                col()
                    .key("files-rows")
                    .w_full()
                    .growth(GrowthSpec::default())
                    .virtual_rows::<State>(count, t::PANEL_ROW_H, row_key, |s, at| {
                        row_at(s, at).map_or_else(el, |(_, row)| row)
                    })
                    .virtual_rows_version(version)
                    .virtual_row_heights(row_height)
                    .virtual_row_heights_version(version)
                    .virtual_overscan(0.5, 0.25),
            ),
        );
    }
    let mut cascade = switch::Cascade::default();
    let mut rows = (0..count).filter_map(|at| row_at(s, at)).peekable();
    rows.peek()?;
    Some(list.children(rows.map(|(key, row)| switch::dress(switch, &key, row, &mut cascade))))
}

/// The entry row `at` of the card draws.
fn entry_at(s: &State, at: usize) -> Option<&Entry> {
    match s.changes.switch.ghosts() {
        Some(ghosts) => ghosts.get(at)?.row.as_ref(),
        None => s.files.row_at(s.changes.drawn.row(at)?),
    }
}

fn row_key(s: &State, at: usize) -> Cow<'_, str> {
    entry_at(s, at).map_or(Cow::Borrowed(""), |entry| switch::entry_key(entry).into())
}

fn row_height(s: &State, at: usize) -> f32 {
    match entry_at(s, at) {
        Some(Entry::Heading { .. }) => t::PANEL_ROW_H + heading_gap(at),
        Some(Entry::File(_)) => t::PANEL_ROW_H,
        None => 0.0,
    }
}

fn heading_gap(at: usize) -> f32 {
    if at == 0 { 0.0 } else { 6.0 }
}

/// Row `at` of the card, and its key.
fn row_at(s: &State, at: usize) -> Option<(String, El)> {
    if let Some(ghosts) = s.changes.switch.ghosts() {
        let ghost = ghosts.get(at)?;
        let row = match ghost.row.as_ref()? {
            Entry::Heading { section, count } => heading_row(&ghost.key, at, *section, count, None),
            Entry::File(file) => {
                let look = Look {
                    current: ghost.current,
                    counts: ghost.counts,
                    stat: ghost.stat,
                };
                file_row(&ghost.key, file, look, false)
            }
        };
        return Some((ghost.key.clone(), row));
    }
    let shown = s.changes.drawn.row(at)?;
    let entry = s.files.row_at(shown)?;
    let key = switch::entry_key(entry);
    let row = match entry {
        Entry::Heading { section, count } => heading_row(&key, at, *section, count, Some(&s.files)),
        Entry::File(file) => {
            let look = Look {
                current: shown == s.files.cursor() && s.changes.stash.is_none(),
                counts: s.files.counts().get(file.path.as_bytes()).copied(),
                stat: s.changes.page.stat(&key),
            };
            let part = look.part();
            let row = file_row(&key, file, look, true);
            if s.changes.switch.is_off() && s.files.visible_len() <= LONG {
                // Matched by path, so staging flies the row from Unstaged to
                // Staged. A file in both is two rows, and only one of them
                // can hold the path. Not mid-switch: a row the new branch
                // draws under another section is a new row.
                row.matched(matched_id(file, part))
                    .matched_motion(t::motion::MOVE)
            } else {
                row
            }
        }
    };
    Some((key, row))
}

/// The identity a row keeps as its file moves between sections. The staged
/// row of a file that is also unstaged gets one of its own.
fn matched_id(file: &FileEntry, twice: bool) -> String {
    if twice && file.section == Section::Staged {
        format!("file-staged:{}", file.path_text)
    } else {
        format!("file:{}", file.path_text)
    }
}

fn title(section: Section) -> &'static str {
    match section {
        Section::Staged => "Staged",
        Section::Unstaged => "Unstaged",
        Section::Untracked => "Untracked",
        Section::Conflicts => "Conflicts",
    }
}

/// A section's heading. `live` is the list it heads, for the presses; one
/// drawn through a switch has none.
fn heading_row(key: &str, at: usize, section: Section, count: &str, live: Option<&Files>) -> El {
    let mut heading = ui::panel_head(title(section), count)
        .key(key.to_string())
        .mt(heading_gap(at))
        .radius(t::RADIUS_ROW);
    let Some(files) = live else {
        return heading;
    };
    let folded = files.section_collapsed(section);
    heading = heading
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .help(if folded { "Expand" } else { "Fold" })
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.animated();
            s.files.toggle_section(section);
        })
        .children(folded.then(|| ui::disclosure(format!("{key}-folded"), false)))
        .child(ui::spring());
    let label = match section {
        Section::Staged => "Unstage all",
        Section::Unstaged | Section::Untracked => "Stage all",
        Section::Conflicts => return heading,
    };
    heading.child(
        Button::new(format!("files-{}-all", section.slug()), label)
            .medium()
            .ghost()
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| all(s, section)),
    )
}

/// Moves every file of `section`'s side of the index to the other.
pub fn all(s: &mut State, section: Section) {
    // The shared verb takes the side the cursor is in.
    let first = s.files.paths_in(section).first().cloned();
    if let Some(path) = first
        && s.files.go_to_file(section, &path)
    {
        super::leave_stash(s);
        run(s, "files.stage-all");
    }
}

/// What a file's row shows beside its name.
struct Look {
    current: bool,
    /// Hunks staged, of how many.
    counts: Option<(u32, u32)>,
    /// Lines added and removed.
    stat: Option<(usize, usize)>,
}

impl Look {
    /// Some of the file is staged and some is not.
    fn part(&self) -> bool {
        self.counts
            .is_some_and(|(staged, total)| staged > 0 && staged < total)
    }
}

/// One file. `live` in the list as it stands; a row drawn through a switch is
/// there to be seen and not pressed.
fn file_row(key: &str, file: &FileEntry, look: Look, live: bool) -> El {
    let (section, current) = (file.section, look.current);
    let (fill, hover) = if current {
        (t::row_on(), t::row_on())
    } else {
        (Color::TRANSPARENT, t::row_hover())
    };
    let mut r = row()
        .key(key.to_string())
        // Folding the section closes the row's space on the fold spring.
        .fold_glide(t::motion::FOLD)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .w_full()
        .h(t::PANEL_ROW_H)
        .shrink_by(0.0)
        .px(10.0)
        .gap(9.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(fill)
        .hover_fill(hover)
        .hover_group_pointer()
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent());
    if live {
        // By path: the row may be another file's by the time it is pressed.
        let path = file.path.clone();
        r = r.on_press(move |s: &mut State, tx: &mut Tx| super::go_to(s, section, &path, tx));
    }
    if section != Section::Conflicts {
        let (check, name) = match section {
            Section::Staged => (Check::On, "Unstage"),
            _ if look.part() => (Check::Part, "Stage the rest"),
            _ => (Check::Off, "Stage"),
        };
        let mut check = ui::checkbox(format!("{key}-stage"), check, name);
        if live {
            check = check.on_press(on_file(file, "files.stage"));
        }
        r = r.child(check);
    }
    r = r.child(ui::name_and_dir(&file.path_text, current));
    if section != Section::Conflicts && file.mark == Mark::Delete {
        r = r.child(ui::tag("deleted", Tone::Bad));
    }
    if file.renamed_from.is_some() {
        r = r.child(ui::tag("renamed", Tone::Info));
    }
    let discards = live && matches!(section, Section::Unstaged | Section::Untracked);
    if let Some((adds, dels)) = look.stat {
        let stat = super::card::stats(adds, dels, 0).key("stat");
        r = r.child(match discards {
            true => stat.group_opacity(1.0, 0.0),
            false => stat,
        });
    }
    if discards {
        let discard = ui::row_action(format!("{key}-discard"), &ui::ICON_DISCARD, "Discard")
            .on_press(on_file(file, "files.discard"));
        r = r.child(ui::row_actions(hover, [discard]).key("actions"));
    }
    r
}

/// A press that runs a shared verb on `file`.
fn on_file(
    file: &FileEntry,
    command: &'static str,
) -> impl Fn(&mut State, &mut Tx) + 'static + use<> {
    let (section, path) = (file.section, file.path.clone());
    move |s: &mut State, _tx: &mut Tx| {
        if s.files.go_to_file(section, &path) {
            super::leave_stash(s);
            run(s, command);
        }
    }
}

// ---------------------------------------------------------------- stashes

fn stashes_card(s: &State) -> Option<El> {
    if s.stashes.is_empty() {
        return None;
    }
    let folded = s.changes.stashes_collapsed;
    let mut card = ui::panel_card("stashes").child(
        ui::panel_head("Stashes", s.stashes.len().to_string())
            .key("files-stashes-toggle")
            .radius(t::RADIUS_ROW)
            .focusable(true)
            .focus_ring(2.0, -2.0, t::accent())
            .help(if folded { "Expand" } else { "Fold" })
            .on_press(|s: &mut State, tx: &mut Tx| {
                tx.animated();
                s.changes.stashes_collapsed = !s.changes.stashes_collapsed;
            })
            .children(folded.then(|| ui::disclosure("stashes-folded", false))),
    );
    if folded {
        return Some(card);
    }
    let shown = if s.changes.stashes_all {
        s.stashes.len()
    } else {
        STASHES_SHOWN
    };
    let mut list = col().key("stash-list").w_full();
    for stash in s.stashes.iter().take(shown) {
        list = list.child(stash_row(s, stash));
    }
    let more = s.stashes.len().saturating_sub(shown);
    if more > 0 {
        list = list.child(
            row()
                .key("stashes-more")
                .w_full()
                .h(t::PANEL_ROW_H)
                .px(10.0)
                .items_center()
                .radius(t::RADIUS_ROW)
                .hover_fill(t::row_hover())
                .focusable(true)
                .on_press(|s: &mut State, _tx: &mut Tx| s.changes.stashes_all = true)
                .child(ui::muted(format!("{more} more"))),
        );
    }
    card = card.child(list);
    Some(card)
}

/// One stash. Pressing it shows what is in it, with what can be done to it
/// above.
fn stash_row(s: &State, stash: &Stash) -> El {
    let id = StashId::of(stash);
    let current = s.changes.stash.as_ref() == Some(&id);
    let (fill, hover, fg) = if current {
        (t::row_on(), t::row_on(), t::text_strong())
    } else {
        (Color::TRANSPARENT, t::row_hover(), t::text())
    };
    row()
        .key(format!("stash-{}", stash.commit))
        .fold_glide(t::motion::FOLD)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .w_full()
        .h(t::PANEL_ROW_H)
        .shrink_by(0.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(fill)
        .hover_fill(hover)
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .help(stash.message.clone())
        .on_press(move |s: &mut State, tx: &mut Tx| {
            // Pressed again, it gives the page back to the files.
            let shown = s.changes.stash.as_ref() == Some(&id);
            s.changes.stash = (!shown).then(|| id.clone());
            s.drop_question();
            s.changes.page.stale();
            tx.request_poll();
        })
        .child(
            ui::words(stash.message.clone(), t::ui(), fg)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(ui::mono_muted(format!("@{{{}}}", stash.index)))
}

pub const STASH_BAR_H: f32 = 44.0;

/// The bar over a stash's files: what it is, and what can be done with it.
pub fn stash_bar(s: &State, id: &StashId) -> El {
    let message = s
        .stashes
        .iter()
        .find(|e| e.commit == id.commit)
        .map(|e| e.message.clone())
        .unwrap_or_default();
    row()
        .key("stash-bar")
        .w_full()
        .h(STASH_BAR_H)
        .shrink_by(0.0)
        .gap(8.0)
        .items_center()
        .child(
            ui::words(
                format!("stash@{{{}}}", id.index),
                t::ui_strong(),
                t::text_strong(),
            )
            .shrink_by(0.0),
        )
        .child(
            ui::muted(message.clone())
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .help(message),
        )
        .child(verb("stash-drop", "Drop", "stashes.drop"))
        .child(verb("stash-pop", "Pop", "stashes.pop").help("Apply, then drop"))
        .child(verb("stash-apply", "Apply", "stashes.apply"))
}
