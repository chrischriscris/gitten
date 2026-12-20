//! The ✦ notes' drawing: the inline row a note takes in its hunk card
//! and the In view block that lists them. Split out of `review` when the
//! screen passed 3,000 lines — a descendant of the screen module, so it
//! reads the Model's private state the way the screen itself does.

use super::*;

/// The tone a note's tag and bar are drawn in, by kind: a question is a
/// warning the reader owes, an explanation is information, a decision is
/// the AI hue's own claim, and a possible bug is the bad tone's urgency.
fn note_tone(kind: NoteKind) -> Tone {
    match kind {
        NoteKind::Clarify => Tone::Warn,
        NoteKind::Explain => Tone::Info,
        NoteKind::Decision => Tone::Ai,
        NoteKind::Finding => Tone::Bad,
    }
}

/// One AI note inline in its card: a kind-coloured bar down its left
/// edge, the kind's tag and its anchor over a short body, and a dismiss
/// ×. It sits at the anchored lines (see `painted_lines`), inside the
/// body that folds when the hunk is marked reviewed, so marking a hunk
/// read folds its notes with it.
pub(super) fn note_row(gi: usize, note: &Note, inert: bool) -> El {
    let tone = note_tone(note.kind);
    let mut dismiss = Button::new(format!("note-dismiss-{gi}"), "×")
        .small()
        .ghost()
        .build();
    if inert {
        dismiss = dismiss.focusable(false);
    } else {
        let key = Model::note_key(note);
        dismiss = dismiss.on_press(move |s: &mut State, _tx: &mut Tx| {
            s.review.dismiss_note(key.clone());
        });
    }
    row()
        .key(format!("note-{gi}"))
        .w_full()
        .pl(106.0)
        .pr(14.0)
        .py(5.0)
        .gap(8.0)
        .items_center()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .pl(10.0)
                .border_sides([0.0, 0.0, 0.0, 3.0], tone.fg())
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .child(ui::words("✦", t::caption(), t::ai()))
                        .child(ui::tag(note.kind.short(), tone))
                        .child(ui::mono_muted(note.place())),
                )
                .child(
                    ui::words(note.body.clone(), t::ui(), t::text_soft())
                        .w_full()
                        .wrap(),
                ),
        )
        .child(dismiss)
}

/// One of the current hunk's notes as the In view rail lists it: its
/// kind and anchor over its body, the anchor pressable to land on the
/// hunk, and a dismiss × of its own. The inline card carries the same
/// note at its lines; this is the skimmable list beside them.
fn note_summary_row(gi: usize, note: &Note, target: Option<(GroupKey, HunkId)>) -> El {
    let tone = note_tone(note.kind);
    let mut place = row()
        .gap(6.0)
        .items_center()
        .child(ui::words("✦", t::caption(), t::ai()))
        .child(ui::tag(note.kind.short(), tone));
    match target {
        Some((key, id)) => {
            place = place.child(
                Button::new(format!("review-note-open-{gi}"), note.place())
                    .small()
                    .ghost()
                    .build()
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        finalize_leaving(s, tx, false);
                        s.review.select_item(key.clone(), &id);
                        scroll_current(s, tx, false);
                    }),
            );
        }
        None => place = place.child(ui::mono_muted(note.place())),
    }
    let key = Model::note_key(note);
    let dismiss = Button::new(format!("review-note-dismiss-{gi}"), "×")
        .small()
        .ghost()
        .build()
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            s.review.dismiss_note(key.clone());
        });
    row()
        .key(format!("review-note-{gi}"))
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .border(1.0, t::line_card())
        .child(
            col().grow(1.0).min_w(0.0).gap(3.0).child(place).child(
                ui::words(note.body.clone(), t::ui(), t::text_soft())
                    .w_full()
                    .wrap(),
            ),
        )
        .child(dismiss)
}

/// The AI summary the In view block has reserved room for: the notes'
/// state (asked, asking, failed, answered), a count by kind when there
/// are notes, and the current hunk's notes as a skimmable list. The
/// button that asks is here rather than in a strip because the answers
/// are read here — beside the hunk they anchor to, above the comments.
pub(super) fn inview_block(s: &State) -> El {
    let m = &s.review;
    let mut block = col().key("review-inview").w_full().pt(10.0).gap(6.0);
    let run_button = |key: &str, label: &str, force: bool| {
        Button::new(key, label)
            .small()
            .ai()
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| start_notes(s, force))
    };
    if m.notes_rx.is_some() {
        block = block.child(ui::words("✦ generating notes", t::caption(), t::ai()));
    } else if let Some(error) = &m.notes_error {
        block = block
            .child(ui::words(error.clone(), t::caption(), t::bad()).wrap_anywhere())
            .child(row().child(run_button("review-notes-run", "Retry", false)));
    } else if m.notes_at == Some(m.fingerprint) {
        let total = m.visible_note_count();
        if total == 0 {
            block = block.child(ui::words("no notes", t::ui(), t::muted()));
        } else {
            let mut kinds: Vec<String> = Vec::new();
            for kind in [
                NoteKind::Clarify,
                NoteKind::Explain,
                NoteKind::Decision,
                NoteKind::Finding,
            ] {
                let n = m
                    .notes
                    .iter()
                    .filter(|note| {
                        note.kind == kind && !m.notes_dismissed.contains(&Model::note_key(note))
                    })
                    .count();
                if n > 0 {
                    let noun = match (kind, n) {
                        (NoteKind::Clarify, 1) => "question",
                        (NoteKind::Clarify, _) => "questions",
                        (NoteKind::Explain, 1) => "explanation",
                        (NoteKind::Explain, _) => "explanations",
                        (NoteKind::Decision, 1) => "decision",
                        (NoteKind::Decision, _) => "decisions",
                        (NoteKind::Finding, 1) => "finding",
                        (NoteKind::Finding, _) => "findings",
                    };
                    kinds.push(format!("{n} {noun}"));
                }
            }
            block = block.child(
                row()
                    .gap(6.0)
                    .items_center()
                    .child(ui::words("✦", t::caption(), t::ai()))
                    .child(ui::words(
                        format!("{} · {}", ui::count(total, "note"), kinds.join(" · ")),
                        t::caption(),
                        t::muted(),
                    )),
            );
        }
        block = block.child(row().child(run_button("review-notes-run", "Regenerate notes", true)));
    } else if s.host.notes.is_empty() {
        block = block.child(ui::words("no notes command", t::ui(), t::muted()));
    } else {
        block = block
            .child(ui::words("no notes", t::ui(), t::muted()))
            .child(row().child(run_button("review-notes-run", "✦ Notes", false)));
    }
    if let Some(item) = m.current_item() {
        let target = m.group().map(|g| (g.key.clone(), item.id.clone()));
        let here = m.visible_notes(item);
        let here_count = here.len();
        for (gi, note) in here {
            block = block.child(note_summary_row(gi, note, target.clone()));
        }
        let elsewhere = m.visible_note_count().saturating_sub(here_count);
        if here_count == 0 && elsewhere > 0 {
            block = block.child(ui::words(
                format!("{} elsewhere", ui::count(elsewhere, "note")),
                t::caption(),
                t::muted(),
            ));
        }
    }
    block
}
