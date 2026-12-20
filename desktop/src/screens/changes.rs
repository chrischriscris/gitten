//! Changes: the desk's uncommitted work. Files on the left, the selected
//! file's diff in the middle, the draft commit on the right.
//!
//! This is the reference screen — the others copy its shape: a `strip`
//! that chains onto [`shell::strip`], a `body` of rails and cards built
//! from [`crate::ui`], every colour and size from [`crate::tokens`], every
//! key stable and readable (`file-unstaged-src/main.rs`) so a headless
//! script can press it.

use gitten_app::act;
use gitten_app::panes::files::{Entry, Section};
use gitten_core::LineKind;
use rune::{El, Key, KeyEvent, Tx, col, el, row, text_input};

use crate::shell;
use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button, Line, Tone};

/// Lines drawn per file before the rest folds; a diff past this belongs to
/// the virtualised view, not a card.
const MAX_LINES: usize = 1500;

pub fn strip(s: &State) -> El {
    let mut strip = shell::strip(s, false);
    let upstream = s.head_branch().and_then(|b| b.upstream.as_ref());
    if let Some(up) = upstream {
        let remote = up.remote.to_string_lossy().into_owned();
        strip = strip.child(fact(&remote, &arrows(up.ahead, up.behind)));
    }
    let files = s.files.changed();
    let staged = s.files.staged_hunks();
    let mut uncommitted = count(files, "file");
    if staged > 0 {
        uncommitted.push_str(&format!(" · {} staged", count(staged as usize, "hunk")));
    }
    if s.files.available() {
        strip = strip.child(fact("uncommitted", &uncommitted));
    }
    if s.loading > 0 {
        strip = strip.child(ui::muted("loading"));
    }
    let ahead = upstream.and_then(|u| u.ahead).unwrap_or(0);
    let behind = upstream.and_then(|u| u.behind).unwrap_or(0);
    strip
        .child(ui::spring())
        .child(
            Button::new("pull", "Pull")
                .detail(format!("↓{behind}"))
                .build()
                .on_press(|s: &mut State, _tx: &mut Tx| run(s, "sync.pull")),
        )
        .child(
            Button::new("push", "Push")
                .detail(format!("↑{ahead}"))
                .keys("⇧⌘P")
                .build()
                .on_press(|s: &mut State, _tx: &mut Tx| run(s, "sync.push")),
        )
}

pub fn body(s: &State) -> El {
    row()
        .key("changes")
        .w_full()
        .h_full()
        .child(files_rail(s))
        .child(diff_pane(s))
        .child(draft_rail(s))
}

// ------------------------------------------------------------------ strip

/// `origin ↑2`: a muted name and its value.
fn fact(name: &str, value: &str) -> El {
    row()
        .gap(5.0)
        .child(ui::muted(name.to_string()))
        .child(ui::ui(value.to_string()))
}

fn arrows(ahead: Option<u32>, behind: Option<u32>) -> String {
    match (ahead, behind) {
        (None, _) | (_, None) => "gone".into(),
        (Some(0), Some(0)) => "even".into(),
        (Some(a), Some(0)) => format!("↑{a}"),
        (Some(0), Some(b)) => format!("↓{b}"),
        (Some(a), Some(b)) => format!("↑{a} ↓{b}"),
    }
}

/// `1 file`, `4 files`.
pub fn count(n: usize, noun: &str) -> String {
    match n {
        1 => format!("1 {noun}"),
        n => format!("{n} {noun}s"),
    }
}

/// Runs a shared verb by name, exactly as a key would.
fn run(s: &mut State, command: &str) {
    if gitten_app::dispatch::dispatch(s, command) == gitten_app::dispatch::Dispatched::NotMine {
        s.notice = Some(format!("{command} is not available here"));
    }
}

// ------------------------------------------------------------- files rail

fn files_rail(s: &State) -> El {
    let mut list = col().w_full().gap(2.0);
    for shown in 0..s.files.visible_len() {
        list = match s.files.row_at(shown) {
            Some(Entry::Heading { section, count }) => list.child(
                el().pt(if shown == 0 { 0.0 } else { 16.0 })
                    .px(8.0)
                    .pb(6.0)
                    .child(ui::section_row(section.label(), count.clone())),
            ),
            Some(Entry::File(file)) => list.child(file_row(s, shown, file)),
            None => list,
        };
    }
    if s.files.available() && s.files.visible_len() == 0 {
        list = list.child(el().px(8.0).child(ui::muted("clean")));
    }
    let mut rail = ui::rail("files", t::RAIL_LEFT_W, true)
        .px(10.0)
        .py(14.0)
        .child(list.scroll(Default::default()).grow(1.0).min_h(0.0));
    if !s.stashes.is_empty() {
        let mut stashes = col()
            .w_full()
            .gap(2.0)
            .pt(16.0)
            .child(el().px(8.0).pb(6.0).child(ui::section("Stashes")));
        for stash in s.stashes.iter().take(5) {
            stashes = stashes.child(
                row()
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
        rail = rail.child(stashes);
    }
    rail.on_key(files_key)
}

fn file_row(s: &State, shown: usize, file: &gitten_app::panes::files::FileEntry) -> El {
    let current = shown == s.files.cursor();
    let (fill, fg) = if current {
        (t::row_on(), t::text_strong())
    } else {
        (rune::Color::TRANSPARENT, t::text())
    };
    let mut r = row()
        .key(format!(
            "file-{}-{}",
            section_slug(file.section),
            file.path_text
        ))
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
        .child(
            ui::words(file.path_text.clone(), t::mono_small(), fg)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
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
        r = r.child(ui::muted(format!("{staged}/{total}")));
    }
    r
}

/// A section as a key fragment: `file-unstaged-src/main.rs`.
fn section_slug(section: Section) -> &'static str {
    match section {
        Section::Staged => "staged",
        Section::Unstaged => "unstaged",
        Section::Untracked => "untracked",
        Section::Conflicts => "conflicts",
    }
}

/// Keys while the files rail has focus: the shared verbs by name.
fn files_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    let moved = match ev.key {
        Key::Down => {
            s.files.down();
            true
        }
        Key::Up => {
            s.files.up();
            true
        }
        _ => false,
    };
    if moved {
        s.show_current_file();
        return true;
    }
    let command = match &ev.key {
        Key::Text(t) if t == " " => "files.stage",
        Key::Text(t) if t == "a" && !ev.mods.cmd => "files.stage-all",
        Key::Backspace if ev.mods.cmd => "files.discard",
        _ => return false,
    };
    run(s, command);
    true
}

// --------------------------------------------------------------- diff pane

fn diff_pane(s: &State) -> El {
    let mut main = col()
        .key("diff")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .px(20.0)
        .py(16.0)
        .gap(12.0);
    match &s.diff {
        None if s.files.available() && s.files.visible_len() == 0 => {
            main = main
                .items_center()
                .justify_center()
                .child(ui::muted("no uncommitted changes"));
        }
        None => main = main.child(ui::muted("loading")),
        Some(diff) if diff.files.is_empty() => {
            main = main.child(ui::muted(format!("{} · no changes", diff.label)))
        }
        Some(diff) => {
            for (i, file) in diff.files.iter().enumerate() {
                main = main.child(file_card(i, file));
            }
        }
    }
    main.scroll(Default::default())
}

fn file_card(i: usize, file: &gitten_core::FileDiff) -> El {
    let (mut added, mut removed, mut moved) = (0, 0, 0);
    for line in file.hunks.iter().flat_map(|h| &h.lines) {
        match line.kind {
            LineKind::Added => added += 1,
            LineKind::Removed => removed += 1,
            LineKind::Context => {}
        }
        if line.moved {
            moved += 1;
        }
    }
    let mut stats = row()
        .gap(4.0)
        .child(ui::words(format!("+{added}"), t::caption(), t::good()))
        .child(ui::words(format!("−{removed}"), t::caption(), t::bad()));
    if moved > 0 {
        stats = stats.child(ui::words(
            format!("· {moved} moved"),
            t::caption(),
            t::muted(),
        ));
    }
    let mut card = ui::card(format!("diff-file-{i}")).child(
        ui::card_head()
            .child(ui::path(&file.path))
            .child(ui::spring())
            .child(stats),
    );
    let mut drawn = 0;
    for (h, hunk) in file.hunks.iter().enumerate() {
        if h > 0 {
            card = card.child(ui::diff_line(
                None,
                None,
                Line::Fold,
                &format!("  {}", hunk.header),
                false,
            ));
        }
        for line in &hunk.lines {
            if drawn == MAX_LINES {
                break;
            }
            let kind = match line.kind {
                LineKind::Context => Line::Context,
                LineKind::Added => Line::Added,
                LineKind::Removed => Line::Removed,
            };
            card = card.child(ui::diff_line(
                line.old_no,
                line.new_no,
                kind,
                &line.text,
                false,
            ));
            drawn += 1;
        }
    }
    let total: usize = file.hunks.iter().map(|h| h.lines.len()).sum();
    if total > drawn {
        card = card.child(ui::diff_line(
            None,
            None,
            Line::Fold,
            &format!("  ⋯ {} more lines", total - drawn),
            false,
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
        .on_input_key(|_s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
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
        .no_focus_ring();
    let draft = col()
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
                .child(title.grow(1.0)),
        )
        .child(body)
        .child(row().gap(4.0).pl(18.0).child(ui::chip(
            format!("{} staged", changes_count(staged, "hunk")),
            false,
        )));
    let ready = !s.summary.text.trim().is_empty() && staged > 0;
    let commit = Button::new("commit", "Commit").keys("⌘↵");
    let commit = if ready { commit.primary() } else { commit };
    ui::rail("drafts", t::RAIL_RIGHT_W, false)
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
        )
}

fn changes_count(n: usize, noun: &str) -> String {
    count(n, noun)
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
