//! The commit, in the box floating over the end of the page: one line until
//! it is written in, then a title and a body.

use gitten_app::panes::files::Section;
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, row, text_input};

use super::{commit_draft, no_commit, panel, start_generate};
use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button};

/// The box, where there is something to commit or a draft of it.
pub fn view(s: &State) -> Option<El> {
    let draft = !s.summary.text.is_empty() || !s.description.text.is_empty();
    // Until the list lands nobody knows; a box that came a moment later
    // would be one more thing moving.
    let clean = s.answered("files") && s.files.changed() == 0;
    if s.changes.stash.is_some() || (clean && !draft) {
        return None;
    }
    let open = s.changes.composing;
    let title = text_input(&s.summary, t::title())
        .key("draft-title")
        .on_edit(|s: &mut State| &mut s.summary)
        .single_line()
        .label_static("Commit title")
        .placeholder("Commit title", t::muted())
        .grow(1.0)
        .min_w(0.0)
        .color(t::text_strong())
        .no_focus_ring()
        .on_focus_change(|s: &mut State, focused, tx: &mut Tx| {
            if focused && !s.changes.composing {
                tx.animated();
                s.changes.composing = true;
            }
        })
        .on_escape(close)
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if draft_key(s, ev, tx) {
                return true;
            }
            if ev.key == Key::Enter {
                tx.focus("draft-body", true);
                return true;
            }
            false
        });
    let mut head = row()
        .key("draft-head")
        .w_full()
        .h(50.0)
        .shrink_by(0.0)
        .pl(18.0)
        .pr(10.0)
        .gap(10.0)
        .items_center()
        .child(title);
    if open {
        head = head.child(
            ui::icon_button("draft-fold", &ui::ICON_CHEVRON, false)
                .help("Fold")
                .label("Fold the commit")
                .on_press(close),
        );
    } else {
        head = head.child(staged(s)).child(commit_button(s));
    }
    let mut card = ui::dock_box("draft").child(head);
    if !open {
        return Some(card);
    }
    card = card.child(
        col()
            .key("draft-open")
            .w_full()
            .px(18.0)
            .child(body_input(s)),
    );
    if let Some(row) = proposal(s) {
        card = card.child(row);
    }
    if let Some(row) = failure(s) {
        card = card.child(row);
    }
    Some(card.child(foot(s)))
}

/// Folds the box; what is written in it stays.
fn close(s: &mut State, tx: &mut Tx) {
    tx.animated();
    tx.blur();
    s.changes.composing = false;
}

/// The keys both fields answer.
fn draft_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if crate::keys::command(s, "files", ev) == Some("files.generate-commit-message") {
        start_generate(s);
        return true;
    }
    if ev.key == Key::Enter && ev.mods.cmd {
        commit_draft(s, tx);
        return true;
    }
    false
}

fn body_input(s: &State) -> El {
    text_input(&s.description, t::ui())
        .key("draft-body")
        .on_edit(|s: &mut State| &mut s.description)
        .return_inserts_newline(true)
        .label_static("Commit body")
        .placeholder("Body", t::muted())
        .w_full()
        .h(52.0)
        .color(t::text())
        .no_focus_ring()
        .on_escape(close)
        .on_input_key(draft_key)
}

/// How many of the changed files the commit takes.
fn staged(s: &State) -> El {
    let text = if s.answered("files") {
        let staged = s.files.count_in(Section::Staged);
        format!("{staged} of {} staged", s.files.changed())
    } else {
        String::new()
    };
    ui::words(text, t::ui(), t::muted())
        .key("draft-staged")
        .shrink_by(0.0)
}

fn commit_button(s: &State) -> El {
    let button = Button::new("commit", "Commit").keys("⌘↵").primary();
    match no_commit(s) {
        Some(why) => button.unavailable(why).build(),
        None => button
            .build()
            .on_press(|s: &mut State, tx: &mut Tx| commit_draft(s, tx)),
    }
}

fn foot(s: &State) -> El {
    let rest = [Section::Unstaged, Section::Untracked]
        .into_iter()
        .find(|&section| s.files.count_in(section) > 0);
    let push = Button::new("commit-push", "Commit and push");
    let push = match no_commit(s).or_else(|| s.head_branch().is_none().then_some("No branch")) {
        Some(why) => push.unavailable(why).build(),
        None => push.build().on_press(|s: &mut State, tx: &mut Tx| {
            commit_draft(s, tx);
            s.changes.push_after = s.pending_commit.clone();
        }),
    };
    row()
        .key("draft-foot")
        .w_full()
        .h(50.0)
        .shrink_by(0.0)
        .pl(9.0)
        .pr(10.0)
        .gap(8.0)
        .items_center()
        .child(generate_button(s))
        .child(staged(s).ml(4.0))
        .children(rest.map(|section| {
            Button::new("draft-stage-all", "Stage all")
                .ghost()
                .build()
                .ml(-6.0)
                .on_press(move |s: &mut State, _tx: &mut Tx| panel::all(s, section))
        }))
        .child(ui::spring())
        .child(push)
        .child(commit_button(s))
}

/// The mouse's door to the command that writes a message. Dimmed with its
/// reason when it has nothing to read, no command to run, or one running.
fn generate_button(s: &State) -> El {
    let busy = s.changes.commit_rx.is_some();
    let why = if busy {
        Some("Writing the message")
    } else if s.host.commit_generate.is_empty() {
        Some("No commit command in gitten.toml")
    } else if !s.answered("files") {
        Some("Loading")
    } else if s.files.staged_hunks() == 0 {
        Some("Nothing staged")
    } else {
        None
    };
    let label = if busy { "Drafting…" } else { "Draft" };
    let button = Button::new("draft-generate", label)
        .ghost()
        .icon(&ui::ICON_SPARK, t::ai());
    match why {
        Some(why) => button.unavailable(why).build(),
        None => button
            .build()
            .help("Write a commit message from the staged changes")
            .help_keys([crate::keys::cap(
                s,
                "files",
                "files.generate-commit-message",
            )])
            .on_press(|s: &mut State, _tx: &mut Tx| start_generate(s)),
    }
}

fn aside(key: &str) -> El {
    row()
        .key(key.to_string())
        .w_full()
        .px(18.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
}

/// A message that arrived over text typed meanwhile.
fn proposal(s: &State) -> Option<El> {
    let message = s.changes.commit_proposal.as_ref()?;
    Some(
        aside("draft-proposal")
            .child(rune::icon(&ui::ICON_SPARK, 14.0).color(t::ai()))
            .child(
                ui::words(message.title.clone(), t::ui(), t::text_soft())
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(message.title.clone()),
            )
            .child(
                Button::new("draft-generate-dismiss", "Dismiss")
                    .medium()
                    .ghost()
                    .build()
                    .on_press(|s: &mut State, _tx: &mut Tx| s.changes.commit_proposal = None),
            )
            .child(
                Button::new("draft-generate-use", "Use")
                    .medium()
                    .build()
                    .on_press(|s: &mut State, _tx: &mut Tx| {
                        if let Some(message) = s.changes.commit_proposal.take() {
                            s.summary = TextEdit::new(message.title);
                            s.description = TextEdit::new(message.body);
                        }
                    }),
            ),
    )
}

/// Why the last one could not be written.
fn failure(s: &State) -> Option<El> {
    let why = s.changes.commit_error.as_ref()?;
    Some(
        aside("draft-error")
            .child(
                ui::words(why.clone(), t::caption(), t::bad())
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
            .child(
                Button::new("draft-generate-error-dismiss", "Dismiss")
                    .medium()
                    .ghost()
                    .build()
                    .on_press(|s: &mut State, _tx: &mut Tx| s.changes.commit_error = None),
            )
            .child(
                Button::new("draft-generate-retry", "Retry")
                    .medium()
                    .build()
                    .on_press(|s: &mut State, _tx: &mut Tx| start_generate(s)),
            ),
    )
}
