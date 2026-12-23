//! The one line of feedback at the foot of the window: a finished write, a
//! refusal, a question.
//!
//! What it says is the shared verbs' text (`app::act`); how long it stays
//! and what can be pressed on it is decided here. A result leaves by itself,
//! a failure stays until it is dismissed, and a question carries the button
//! that answers it: the shared verbs ask by saying "press again to confirm",
//! which is a key's way of answering and not a mouse's.

use rune::{El, TextEdit, Tx, icon, row};

use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button, ICON_CLOSE};

/// How long a notice that needs nothing stays.
const SHOWN_S: f64 = 5.0;

/// How long one with something to press stays.
const OFFERED_S: f64 = 10.0;

/// What the shared verbs end a question with.
const PRESS_AGAIN: &str = "press again to confirm";

/// What a notice's way back does.
type Undo = fn(&mut State);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A write finished.
    Done,
    /// The draft was committed, which can be taken back while this shows.
    Committed,
    /// Branches are gone, and can be made again while this shows. `undo` is
    /// what its button says.
    Deleted { undo: &'static str },
    /// A verb said why it did nothing.
    Said,
    /// A read or a write failed.
    Failed,
    /// A verb wants a second press. `command` is the verb to run again for
    /// a yes; nothing when it was not asked by name.
    Question { command: Option<String> },
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub text: String,
    pub kind: Kind,
    /// When it leaves, on the frame clock. Set by the first poll that sees
    /// it, since the code that says something has no clock.
    until: Option<f64>,
}

impl Notice {
    pub fn new(text: &str, kind: Kind) -> Notice {
        let text = match kind {
            Kind::Question { .. } => question(text),
            Kind::Failed => shorten(reason(text.trim())),
            _ => shorten(text.trim()),
        };
        Notice {
            text: capitalised(&text),
            kind,
            until: None,
        }
    }

    fn stays(&self) -> bool {
        matches!(self.kind, Kind::Failed | Kind::Question { .. })
    }
}

/// What went wrong, without the command line and git's own label before it:
/// `git merge x: error: …` is the part after `error:`.
fn reason(text: &str) -> &str {
    if !text.starts_with("git ") {
        return text;
    }
    let first = text.lines().next().unwrap_or(text);
    ["error: ", "fatal: "]
        .iter()
        .filter_map(|label| first.find(label).map(|at| at + label.len()))
        .min()
        .map_or(text, |at| &text[at..])
}

/// Whether a yes throws something away, which its button says in red.
fn loses_work(command: &str) -> bool {
    ["discard", "drop", "delete", "abort", "remove"]
        .iter()
        .any(|word| command.contains(word))
}

/// The verb a question starts with, for its button: `discard a.rs?` is
/// `Discard`.
fn answer(question: &str) -> &str {
    if question.starts_with("Check out") {
        return "Check out";
    }
    match question.split_once(' ') {
        Some((verb, _)) if verb.chars().all(char::is_alphabetic) => verb,
        _ => "Confirm",
    }
}

/// A question without the key's half of it.
fn question(text: &str) -> String {
    let text = text.trim();
    let text = text.strip_suffix(PRESS_AGAIN).unwrap_or(text);
    shorten(text.trim_end().trim_end_matches(['—', '.', ',']).trim_end())
}

/// Full object ids cut to the length the rest of the window shows them at.
fn shorten(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(rest.len());
        if end == 40 || end == 64 {
            out.push_str(gitten_core::short_sha(&rest[..end]));
        } else {
            out.push_str(&rest[..end]);
        }
        let next = rest[end..].chars().next().map_or(0, char::len_utf8);
        out.push_str(&rest[end..end + next]);
        rest = &rest[end + next..];
    }
    out
}

/// The shared verbs write a lower-case clause; here it stands alone. A path
/// or a command at the front keeps its case.
fn capitalised(text: &str) -> String {
    let first = text.split_whitespace().next().unwrap_or("");
    if !first.chars().all(|c| c.is_ascii_lowercase()) {
        return text.to_string();
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Asks before running `command`, for a verb the shared layer runs at once.
pub fn ask(s: &mut State, question: &str, command: &str) {
    s.notice = Some(Notice::new(
        question,
        Kind::Question {
            command: Some(command.to_string()),
        },
    ));
}

impl State {
    pub fn say_done(&mut self, text: &str) {
        self.notice = Some(Notice::new(text, Kind::Done));
    }

    pub fn say_plain(&mut self, text: &str) {
        self.notice = Some(Notice::new(text, Kind::Said));
    }

    pub fn say_failed(&mut self, text: &str) {
        self.notice = Some(Notice::new(text, Kind::Failed));
    }

    /// Whether a verb waits for its answer.
    pub fn asking(&self) -> bool {
        self.notice
            .as_ref()
            .is_some_and(|n| matches!(n.kind, Kind::Question { .. }))
    }

    /// Takes a question down when what it asked about is no longer what is
    /// selected.
    pub fn drop_question(&mut self) {
        if self.asking() {
            self.notice = None;
        }
    }

    /// Takes down a notice whose button acts on the desk the window is
    /// leaving.
    pub fn drop_offer(&mut self) {
        self.drop_question();
        if self
            .notice
            .as_ref()
            .is_some_and(|n| n.kind == Kind::Committed)
        {
            self.notice = None;
        }
    }
}

/// Runs a shared verb by name, exactly as a key would. A question it asks
/// is answered by running it again.
pub fn run(s: &mut State, command: &str) {
    s.drop_question();
    let mine = crate::screens::changes::hunk_verb(s, command)
        || crate::screens::facts::verb(s, command)
        || crate::screens::branches::verb(s, command);
    if !mine
        && gitten_app::dispatch::dispatch(s, command) == gitten_app::dispatch::Dispatched::NotMine
    {
        s.say_failed(&format!("{command} is not available here"));
        return;
    }
    if let Some(Notice {
        kind: Kind::Question { command: asked },
        ..
    }) = &mut s.notice
    {
        *asked = Some(command.to_string());
    }
}

/// Takes the commit just made back: its changes are staged again, and its
/// message is the draft again unless another was begun.
fn undo_commit(s: &mut State) {
    s.notice = None;
    run(s, "history.undo");
    if s.summary.text.is_empty() && s.description.text.is_empty() {
        let (title, body) = s.changes.committed.clone();
        s.summary = TextEdit::new(title);
        s.description = TextEdit::new(body);
    }
}

/// Retires a notice whose time is up. True when one left.
pub fn tick(s: &mut State, tx: &mut Tx) -> bool {
    let now = tx.clock();
    let Some(notice) = &mut s.notice else {
        return false;
    };
    if notice.stays() {
        return false;
    }
    match notice.until {
        None => {
            let shown = match notice.kind {
                Kind::Committed | Kind::Deleted { .. } => OFFERED_S,
                _ => SHOWN_S,
            };
            notice.until = Some(now + shown);
            tx.wake_at(now + shown);
            false
        }
        Some(until) if now >= until => {
            s.notice = None;
            tx.animated();
            true
        }
        Some(until) => {
            tx.wake_at(until);
            false
        }
    }
}

pub fn view(notice: &Notice) -> El {
    let mark = match notice.kind {
        Kind::Done | Kind::Committed | Kind::Deleted { .. } => Some(t::good()),
        Kind::Failed => Some(t::bad()),
        Kind::Question { .. } => Some(t::warn()),
        Kind::Said => None,
    };
    let mut line = row()
        .key("notice-line")
        .gap(9.0)
        .items_center()
        .children(mark.map(|c| ui::dot(c, 7.0).shrink_by(0.0)))
        .child(
            ui::ui(notice.text.clone())
                .key("notice-text")
                .min_w(0.0)
                .max_w(620.0)
                .wrap_anywhere(),
        );
    let undo: Option<(&str, Undo)> = match notice.kind {
        Kind::Committed => Some(("Undo", undo_commit)),
        Kind::Deleted { undo } => Some((undo, crate::screens::branches::restore)),
        _ => None,
    };
    if let Some((label, undo)) = undo {
        line = line.child(
            Button::new("notice-undo", label)
                .small()
                .build()
                .ml(8.0)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.animated();
                    undo(s);
                }),
        );
    }
    match &notice.kind {
        Kind::Question { command } => {
            line = line.child(
                Button::new("notice-cancel", "Cancel")
                    .small()
                    .build()
                    .ml(8.0)
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        tx.animated();
                        s.arm = None;
                        s.notice = None;
                    }),
            );
            if let Some(command) = command.clone() {
                let confirm = Button::new("notice-confirm", answer(&notice.text))
                    .small()
                    .primary()
                    .build();
                let confirm = if loses_work(&command) {
                    confirm
                        .fill(t::bad())
                        .hover_fill(t::bad().mix(t::text_strong(), 0.2))
                } else {
                    confirm
                };
                line = line.child(confirm.on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.animated();
                    run(s, &command);
                }));
            }
        }
        _ => {
            line = line.child(
                rune::el()
                    .key("notice-close")
                    .label_static("Dismiss")
                    .size(20.0, 20.0)
                    .shrink_by(0.0)
                    .items_center()
                    .justify_center()
                    .radius(t::RADIUS_KEY)
                    .hover_fill(t::row_on())
                    .focusable(true)
                    .focus_ring(2.0, -2.0, t::accent())
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        tx.animated();
                        s.notice = None;
                    })
                    .child(icon(&ICON_CLOSE, 10.0).color(t::muted())),
            );
        }
    }
    ui::floating("notice")
        .pl(14.0)
        .pr(10.0)
        .py(8.0)
        .on_escape(|s: &mut State, tx: &mut Tx| {
            tx.animated();
            s.arm = None;
            s.notice = None;
        })
        .child(line)
}

/// The notice at the foot of a screen with no box to stand on.
pub fn placed(notice: &Notice) -> El {
    // Held by the bottom edge, so a long error grows up into the window.
    row()
        .key("notice-place")
        .pin(Some(24.0), None, Some(24.0), Some(20.0))
        .justify_center()
        // Over the pane grips, which are raised themselves.
        .raise()
        .child(view(notice))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_says_gits_reason_and_not_the_command_line() {
        let said = |text| Notice::new(text, Kind::Failed).text;
        assert_eq!(
            said("git merge --no-edit x: error: Your local changes\n  a.rs"),
            "Your local changes\n  a.rs"
        );
        assert_eq!(said("git push: rejected"), "Git push: rejected");
        assert_eq!(said("no HEAD to redo"), "No HEAD to redo");
    }

    fn asked(text: &str) -> Notice {
        Notice::new(text, Kind::Question { command: None })
    }

    #[test]
    fn a_question_keeps_its_question_and_names_its_answer() {
        let n = asked("discard src/a.rs? press again to confirm");
        assert_eq!(n.text, "Discard src/a.rs?");
        assert_eq!(answer(&n.text), "Discard");
        let sha = "a".repeat(40);
        let n = asked(&format!(
            "move main from {sha} onto {sha} (commit: x)? index and worktree untouched — press again to confirm"
        ));
        let short = gitten_core::short_sha(&sha);
        assert_eq!(
            n.text,
            format!(
                "Move main from {short} onto {short} (commit: x)? index and worktree untouched"
            )
        );
        assert_eq!(answer("Check out abc?"), "Check out");
        assert_eq!(answer("stash@{0}?"), "Confirm");
    }

    #[test]
    fn a_path_at_the_front_keeps_its_case() {
        assert_eq!(capitalised("src/a.rs moved"), "src/a.rs moved");
        assert_eq!(capitalised("nothing staged"), "Nothing staged");
        assert_eq!(shorten("é deadbeef x"), "é deadbeef x");
    }
}
