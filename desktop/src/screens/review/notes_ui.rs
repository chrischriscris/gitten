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
use gitten_app::threads as storage;
use gitten_core::markdown::{Block, ProseRow};
use gitten_core::syntax::{Kind, Token};
use rune::{Cursor, Span, rich_shared};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

/// One message-body row as this window draws it: core's rendered row with
/// its text in the `Rc` rich text adopts by refcount, so drawing a card
/// bumps refcounts and builds spans from tokens — it never re-parses a body
/// or copies its text.
struct MsgRow {
    block: Block,
    text: Rc<str>,
    tokens: Box<[Token]>,
}

impl From<ProseRow> for MsgRow {
    fn from(r: ProseRow) -> Self {
        Self {
            block: r.block,
            text: Rc::from(&*r.line.text),
            tokens: r.line.tokens,
        }
    }
}
/// The composer's estimated height, and its row's name in a windowed hunk.
const COMPOSER_H: f32 = 125.;
/// Above and below a thread's box, and the composer's.
const PANEL_PY: f32 = 8.;
const COMPOSER_ROW: &str = "composer-row";
/// The selection's edges, named so a step can bring one into view.
const FIRST_EDGE: &str = "selection-first";
const LAST_EDGE: &str = "selection-last";

#[derive(Default)]
pub(super) struct Discussion {
    pub threads: Vec<Thread>,
    edit: Vec<TextEdit>,
    /// The lines a comment is being written on.
    selection: Option<Selection>,
    /// The press that is choosing them, while it lasts.
    held: Option<Held>,
    active: Option<usize>,
    pub(super) peek: Option<HunkId>,
    initial: String,
    filter: usize,
    path: Option<PathBuf>,
    jobs: HashMap<usize, Job>,
    errors: HashMap<usize, String>,
    flash: Option<f64>,
    focus: Option<(usize, f64)>,
    order: Vec<usize>,
    /// Who the AI messages are by, resolved once in [`restore`] from the
    /// configured ask command through core's agent registry — the id keys
    /// the avatar's mark, the name heads each AI message. Never resolved
    /// on the draw path.
    agent: gitten_core::agent::Identity,
    enabled: bool,
    /// Message bodies rendered once, by `(thread, message)` index: the rows
    /// [`card`] walks. The body string rides along so [`Discussion::sync`]
    /// can tell a changed body from an unchanged one — bodies are only ever
    /// appended to, but a regenerate re-indexes threads, and an index that
    /// now names a different body must not draw the old one's rows.
    parsed: HashMap<(usize, usize), ParsedBody>,
}

/// A press on a line number, a `+` or an edge of the selection.
struct Held {
    /// The row it started on, which keeps the element the drag belongs to.
    row: usize,
    /// The edge it took hold of: the first line's, or the last's.
    edge: Option<Edge>,
    /// Where the composer was. It stays there, so that nothing moves under
    /// the pointer, until the drag needs the lines it stands in front of.
    composer: Option<Anchor>,
    /// What a cancelled drag goes back to.
    before: Option<Selection>,
    /// The threads on screen and how tall each is, since a drag past one
    /// has to know and [`Model::thread_height`] only guesses.
    heights: Vec<(usize, f32)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge {
    First,
    Last,
}

/// One parsed body: the string it came from, and the rows it made.
struct ParsedBody {
    body: String,
    rows: Rc<[MsgRow]>,
}

impl Discussion {
    /// The lines the composer is under, while it shows.
    fn composer(&self) -> Option<&Anchor> {
        match &self.held {
            Some(held) => held.composer.as_ref(),
            None => self.selection.as_ref().map(Selection::anchor),
        }
    }
    /// Lets the selection go, and the composer with it.
    fn deselect(&mut self) -> Option<Selection> {
        self.held = None;
        self.selection.take()
    }
    /// Brings [`Discussion::parsed`] up to date with the threads: parse the
    /// bodies that are new or changed, keep the rest, drop what is gone.
    /// Called on every save and on restore — the same moments the threads
    /// themselves change — so the draw path only ever walks prepared rows.
    fn sync(&mut self) {
        let mut old = std::mem::take(&mut self.parsed);
        let mut next = HashMap::with_capacity(old.len() + 4);
        for (k, t) in self.threads.iter().enumerate() {
            for (i, m) in t.messages.iter().enumerate() {
                let hit = old.remove(&(k, i)).filter(|p| p.body == m.body);
                let entry = hit.unwrap_or_else(|| ParsedBody {
                    body: m.body.clone(),
                    rows: gitten_core::markdown::prose(&m.body)
                        .into_iter()
                        .map(MsgRow::from)
                        .collect::<Vec<_>>()
                        .into(),
                });
                next.insert((k, i), entry);
            }
        }
        self.parsed = next;
    }
}
struct Job {
    stop: Arc<AtomicBool>,
    rx: Receiver<Result<String, String>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed)
    }
}
fn here(a: &Anchor, i: &HunkItem) -> bool {
    a.path == i.id.path && i.lines.iter().any(|l| a.side.number(l) == Some(a.end))
}
impl Model {
    /// The hunk `a` is in: the shown group's, before any other's.
    fn item_with(&self, a: &Anchor) -> Option<&HunkItem> {
        let shown = self.group().into_iter().flat_map(|g| &g.items);
        let all = self.groups.iter().flat_map(|g| &g.items);
        shown.chain(all).find(|i| here(a, i))
    }
    pub(super) fn peek(&self, i: &HunkItem) -> bool {
        self.discussion.peek.as_ref() == Some(&i.id)
    }
    fn resize(&mut self) {
        self.estimates_version = self.estimates_version.wrapping_add(1);
        self.rows_version = self.rows_version.wrapping_add(1)
    }
    fn save(&mut self) {
        self.resize();
        self.discussion.sync();
        self.discussion.order = order(self);
        let d = &mut self.discussion;
        d.edit.resize_with(d.threads.len(), Default::default);
        if let Some(p) = &d.path
            && let Err(e) = storage::save(p, &d.threads)
        {
            self.notes_error = Some(e.to_string())
        }
    }
    /// A regenerated answer replaces the notes nobody touched and keeps
    /// every thread the reader engaged with (`threads::regenerate`). A
    /// thread with an ask running or a reply half typed counts as touched.
    /// Job, error, draft and focus state is kept by index, so it moves
    /// with its thread.
    pub(super) fn merge_notes(&mut self, notes: Vec<Note>) {
        let fresh = notes
            .into_iter()
            .map(|n| Thread::from_note(n, &self.files))
            .collect();
        let d = &mut self.discussion;
        let busy = |i: usize| {
            d.jobs.contains_key(&i) || d.edit.get(i).is_some_and(|e| !e.text.trim().is_empty())
        };
        let moved = gitten_core::threads::regenerate(&mut d.threads, fresh, busy);
        let to = |i: usize| moved.get(i).copied().flatten();
        d.jobs = std::mem::take(&mut d.jobs)
            .into_iter()
            .filter_map(|(i, j)| Some((to(i)?, j)))
            .collect();
        d.errors = std::mem::take(&mut d.errors)
            .into_iter()
            .filter_map(|(i, e)| Some((to(i)?, e)))
            .collect();
        let mut edit: Vec<TextEdit> = Vec::with_capacity(d.threads.len());
        for (i, e) in std::mem::take(&mut d.edit).into_iter().enumerate() {
            if to(i).is_some() {
                edit.push(e);
            }
        }
        d.edit = edit;
        d.active = d.active.and_then(to);
        d.focus = d.focus.and_then(|(i, when)| Some((to(i)?, when)));
        self.save()
    }
    fn visible<'a>(&'a self, i: &'a HunkItem) -> impl Iterator<Item = (usize, &'a Thread)> {
        self.discussion
            .threads
            .iter()
            .enumerate()
            .filter(move |(_, t)| {
                here(&t.anchor, i)
                    || (t.outdated
                        && t.anchor.path == i.id.path
                        && t.anchor.hunk(&self.files).is_none()
                        && self
                            .files
                            .iter()
                            .find(|f| f.path == i.id.path)
                            .and_then(|f| f.hunks.first())
                            .is_some_and(|h| h.header == i.header))
            })
    }
    pub(super) fn notes_height(&self, i: &HunkItem) -> f32 {
        let d = &self.discussion;
        let mut height = if d.composer().is_some_and(|a| here(a, i)) {
            COMPOSER_H
        } else {
            0.
        };
        for (k, _) in self.visible(i) {
            height += self.thread_height(k);
        }
        height
    }

    /// Characters a thread message wraps at, roughly.
    pub(super) fn notes_measure(&self) -> usize {
        ((self.width - 200.) / 7.).max(32.) as usize
    }

    /// What thread `k`'s card will measure, before it is built.
    fn thread_height(&self, k: usize) -> f32 {
        let d = &self.discussion;
        let Some(t) = d.threads.get(k) else {
            return 0.;
        };
        let width = self.notes_measure();
        if t.state == Status::Resolved && d.active != Some(k) {
            48.
        } else {
            90. + t
                .messages
                .iter()
                .enumerate()
                .map(|(i, m)| match d.parsed.get(&(k, i)) {
                    // The rendered rows, wrapped at the same rough
                    // measure, with a fence's well padding on its run.
                    Some(p) => {
                        let rows = &p.rows;
                        let mut h = 34. + 2. * rows.len() as f32;
                        let mut code = false;
                        for r in rows.iter() {
                            match r.block {
                                Block::Blank => h += t::MSG_BLANK_H,
                                Block::Fence => {
                                    if !code {
                                        h += 2. * t::MSG_CODE_PAD_Y;
                                    }
                                }
                                Block::Code => {
                                    code = true;
                                    h += 17. * r.text.chars().count().div_ceil(width).max(1) as f32;
                                }
                                _ => {
                                    code = false;
                                    h += 17. * r.text.chars().count().div_ceil(width).max(1) as f32;
                                }
                            }
                        }
                        h
                    }
                    None => {
                        34. + 17.
                            * m.body
                                .lines()
                                .map(|l| l.chars().count().div_ceil(width).max(1))
                                .sum::<usize>() as f32
                    }
                })
                .sum::<f32>()
        }
    }
}
pub(super) struct Stored {
    path: Option<PathBuf>,
    threads: Vec<Thread>,
    initial: String,
}
pub(super) fn load(root: &std::path::Path, branch: &[u8], base: &str) -> Stored {
    let path = storage::path(root, branch, base);
    let threads = path.as_deref().map(storage::load).unwrap_or_default();
    let initial = std::env::var("GIT_AUTHOR_NAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .and_then(|s| s.trim().chars().next())
        .unwrap_or('Y')
        .to_uppercase()
        .collect();
    Stored {
        path,
        threads,
        initial,
    }
}
pub(super) fn restore(s: &mut State, stored: Stored) {
    let m = &mut s.review;
    let Stored {
        path,
        threads,
        initial,
    } = stored;
    if path != m.discussion.path {
        m.notes_rx = None;
        m.discussion = Discussion {
            threads,
            path,
            ..Default::default()
        };
        m.comment.clear();
        m.notes_at = None;
    }
    let d = &mut m.discussion;
    d.initial = initial;
    d.enabled = !s.host.ask.is_empty();
    let command: &[String] = if s.host.ask.is_empty() {
        &s.host.notes
    } else {
        &s.host.ask
    };
    let mut agent = s.host.agents.resolve(command);
    if agent.name.is_empty() {
        // Neither command configured: the shipped default's author, which
        // is what the generic mark-and-name pair said before identities
        // were resolved.
        agent = s.host.agents.resolve_name("claude");
    }
    d.agent = agent;
    for t in &mut d.threads {
        t.reanchor(&m.files)
    }
    d.sync();
    d.edit.resize_with(d.threads.len(), Default::default);
    m.discussion.order = order(m);
}
fn ask(s: &mut State, k: usize) {
    let argv = s.host.ask.clone();
    if argv.is_empty() {
        return;
    }
    let root = s.repo_path.clone();
    let t = &s.review.discussion.threads[k];
    let prompt = gitten_core::threads::reply_prompt(t, &s.review.files);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let rx = s.spawn_read(move |_| {
        gitten_app::topics::spawn_cancelable(
            &argv,
            &prompt,
            &gitten_app::topics::worktree(&root),
            Duration::from_secs(120),
            "Ask",
            &flag,
        )
        .and_then(|x| {
            if x.trim().is_empty() {
                Err("Empty answer".into())
            } else {
                Ok(x.trim().into())
            }
        })
    });
    let d = &mut s.review.discussion;
    d.errors.remove(&k);
    d.jobs.insert(k, Job { stop, rx });
}
pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let m = &mut s.review;
    let d = &mut m.discussion;
    let mut changed = false;
    if let Some((k, when)) = d.focus
        && tx.clock() >= when
    {
        d.focus = None;
        tx.scroll_center_in_instant("review-main", format!("thread-{k}"));
        if d.enabled {
            tx.focus(format!("reply-{k}"), true);
        }
        changed = true
    }
    if d.flash.is_some_and(|f| tx.clock() >= f) {
        d.flash = None;
        changed = true
    }
    if d.jobs.is_empty() {
        return changed;
    }
    let mut done = false;
    d.jobs.retain(|&k, j| {
        match j.rx.try_recv() {
            Ok(Ok(body)) => {
                d.threads[k].messages.push(Message {
                    author: Author::Ai,
                    body,
                });
            }
            Err(TryRecvError::Empty) => return true,
            Ok(Err(e)) => {
                d.errors.insert(k, e);
            }
            _ => {
                d.errors.insert(k, "Ask stopped".into());
            }
        }
        done = true;
        false
    });
    if done {
        m.save()
    }
    changed || done
}
pub(super) fn follow(m: &mut Model, tx: &mut Tx) {
    let active = m.current_item().and_then(|i| {
        m.visible(i)
            .find(|(_, t)| matches_filter(t, m.discussion.filter))
            .map(|(k, _)| k)
    });
    if let Some(k) = active {
        tx.scroll_into_view(format!("jump-{k}"))
    }
    m.discussion.active = active;
}
fn jump(s: &mut State, k: usize, tx: &mut Tx) {
    let m = &mut s.review;
    if m.by == By::Commit
        && !m
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .any(|i| here(&m.discussion.threads[k].anchor, i))
    {
        m.group_by(By::File);
    }
    let target = m.groups.iter().find_map(|g| {
        g.items
            .iter()
            .find(|i| m.visible(i).any(|(j, _)| j == k))
            .map(|i| (g.key.clone(), i.id.clone()))
    });
    let Some((key, id)) = target else {
        m.discussion.active = Some(k);
        return;
    };
    m.select_item(key, &id);
    m.shown.insert(id.clone());
    let d = &mut m.discussion;
    d.peek = Some(id);
    if !matches_filter(&d.threads[k], d.filter) {
        d.filter = if d.threads[k].state == Status::Resolved {
            6
        } else {
            0
        }
    }
    tx.scroll_into_view(format!("jump-{k}"));
    d.active = Some(k);
    // Re-centre after Rune mounts and measures a previously folded virtual card.
    d.focus = Some((k, tx.clock() + 0.32));
    d.flash = Some(tx.clock() + 0.8);
    m.resize();
    tx.settle();
    scroll_current(s, tx, false);
    tx.scroll_center_in_instant("review-main", format!("thread-{k}"));
    if s.review.discussion.enabled {
        tx.focus_when_shown(format!("reply-{k}"), true);
    }
    tx.wake_after_key(WakeKey::new(883822), Duration::from_millis(800));
    tx.wake_after_key(WakeKey::new(883821), Duration::from_millis(325));
}
fn order(m: &Model) -> Vec<usize> {
    let mut ids: Vec<_> = (0..m.discussion.threads.len()).collect();
    ids.sort_by_key(|&k| {
        let a = &m.discussion.threads[k].anchor;
        (
            m.files.iter().position(|f| f.path == a.path),
            &a.path,
            a.start,
        )
    });
    ids
}
pub(super) fn step(s: &mut State, tx: &mut Tx, next: bool) {
    let ids = &s.review.discussion.order;
    let n = ids.len();
    if n == 0 {
        return;
    }
    let pos = ids
        .iter()
        .position(|k| Some(*k) == s.review.discussion.active);
    let k = if next {
        pos.map_or(0, |p| (p + 1) % n)
    } else {
        pos.map_or(n - 1, |p| (p + n - 1) % n)
    };
    jump(s, ids[k], tx)
}
pub(super) fn compose(s: &mut State, tx: &mut Tx) {
    let m = &mut s.review;
    let Some(i) = m.current_item() else { return };
    let side = if i.lines.iter().any(|l| l.new_no.is_some()) {
        Face::New
    } else {
        Face::Old
    };
    let mut ns = i.lines.iter().filter_map(|l| side.number(l));
    let Some(start) = ns.next() else { return };
    let end = ns.next_back().unwrap_or(start);
    let selection = Selection::range(i.id.path.clone(), side, start, end);
    let id = i.id.clone();
    // In a windowed hunk the input is not built until its row is near.
    let windowed = m
        .painted_at
        .get(&id)
        .is_some_and(|&(f, h)| m.painted[f].hunks[h].len() > diff::VIRTUAL_ABOVE);
    m.discussion.peek = Some(id.clone());
    m.shown.insert(id);
    m.discussion.held = None;
    m.discussion.selection = Some(selection);
    m.resize();
    if windowed {
        tx.scroll_center_in_instant("review-main", COMPOSER_ROW);
        tx.focus_when_shown("review-comment", true)
    } else {
        tx.scroll_center_in_instant("review-main", "review-comment");
        tx.focus("review-comment", true)
    }
}
/// The commands that change which lines are being commented on. False with
/// none chosen, or none to add.
pub(super) fn select(s: &mut State, tx: &mut Tx, command: &str) -> bool {
    let m = &mut s.review;
    let Some(old) = &m.discussion.selection else {
        return false;
    };
    let Some(item) = m.item_with(old.anchor()) else {
        return false;
    };
    let mut selection = old.clone();
    let changed = match command {
        "review.extend-down" => selection.step(&item.lines, true),
        "review.extend-up" => selection.step(&item.lines, false),
        "review.select-block" => match selection.block(&item.lines) {
            Some(block) => {
                selection = block;
                true
            }
            None => false,
        },
        _ => return false,
    };
    if changed {
        let up = selection.to() < old.to();
        m.discussion.selection = Some(selection);
        m.resize();
        tx.settle();
        tx.scroll_into_view(if up { FIRST_EDGE } else { "review-comment" });
    }
    tx.focus("review-comment", true);
    true
}
fn submit(s: &mut State, query: bool) {
    let m = &mut s.review;
    let body = m.comment.text.trim().to_owned();
    if body.is_empty() || query && s.host.ask.is_empty() {
        return;
    }
    let Some(selection) = m.discussion.deselect() else {
        return;
    };
    let mut t = Thread::new(selection.into_anchor(), Origin::You, body, &m.files);
    t.pending = !query;
    let k = m.discussion.threads.len();
    m.discussion.threads.push(t);
    m.discussion.active = Some(k);
    m.comment.clear();
    m.save();
    if query {
        ask(s, k)
    }
}
fn reply(s: &mut State, k: usize) {
    let m = &mut s.review;
    let d = &mut m.discussion;
    let body = d.edit[k].text.trim().to_owned();
    if body.is_empty() || s.host.ask.is_empty() {
        return;
    }
    d.edit[k].clear();
    d.threads[k].messages.push(Message {
        author: Author::You,
        body,
    });
    d.threads[k].state = Status::Open;
    d.active = Some(k);
    m.save();
    ask(s, k)
}
fn label(t: &Thread) -> (&'static str, Tone) {
    match t.origin {
        Origin::You => ("You", Tone::Info),
        Origin::Ai(k) => (k.short(), note_tone(k)),
    }
}
fn range(a: &Anchor) -> String {
    let side = if a.side == Face::Old { "old " } else { "" };
    if a.start == a.end {
        format!("{side}line {}", a.start)
    } else {
        format!("{side}lines {}–{}", a.start, a.end)
    }
}
fn button(key: String, label: &str) -> El {
    Button::new(key, label).small().ghost().build()
}
fn panel(inner: El, flash: bool) -> El {
    col()
        .w_full()
        .pl(t::CODE_X - 6.)
        .pr(14.)
        .py(PANEL_PY)
        .child(
            inner
                .w_full()
                .min_w(0.)
                .px(12.)
                .py(9.)
                .gap(7.)
                .radius(t::RADIUS_CARD)
                .fill(t::control())
                .border(
                    1.,
                    if flash {
                        t::selected_bar()
                    } else {
                        t::line_card()
                    },
                ),
        )
}
fn composer(m: &Model, a: &Anchor, block: bool) -> El {
    let mut actions = row()
        .w_full()
        .items_center()
        .gap(6.)
        .child(ui::mono_muted(range(a)))
        .children(block.then(|| {
            button("select-block".into(), "Whole block").on_press(|s: &mut State, tx: &mut Tx| {
                select(s, tx, "review.select-block");
            })
        }))
        .child(ui::spring())
        .child(
            button("cancel-comment".into(), "Cancel").on_press(|s: &mut State, _: &mut Tx| {
                s.review.discussion.deselect();
                s.review.comment.clear();
                s.review.resize()
            }),
        )
        .child(
            button("add-comment".into(), "Comment")
                .on_press(|s: &mut State, _: &mut Tx| submit(s, false)),
        );
    if m.discussion.enabled {
        actions = actions.child(
            Button::new("ask-comment", "✦ Ask  ⌘↵")
                .small()
                .ai()
                .build()
                .on_press(|s: &mut State, _: &mut Tx| submit(s, true)),
        )
    }
    panel(
        col()
            .child(
                text_input(&m.comment, t::ui())
                    .key("review-comment")
                    .label("Review comment")
                    .on_edit(|s: &mut State| &mut s.review.comment)
                    .placeholder("Write a comment or ask a question…", t::muted())
                    .w_full()
                    .h(62.)
                    .color(t::text_strong())
                    .on_input_key(|s: &mut State, e: &KeyEvent, tx: &mut Tx| {
                        if e.key == Key::Enter && e.mods.cmd {
                            submit(s, true);
                            return true;
                        }
                        // With nothing typed there is no text for these to
                        // select, so they are the lines'.
                        if !s.review.comment.text.is_empty() {
                            return false;
                        }
                        match crate::keys::command(s, "review", e) {
                            Some("review.extend-down") => select(s, tx, "review.extend-down"),
                            Some("review.extend-up") => select(s, tx, "review.extend-up"),
                            _ => false,
                        }
                    }),
            )
            .child(actions),
        true,
    )
}
/// The styled ranges of one body row, from its tokens: strong and emphasis
/// change weight and slant, a code span goes mono on its well, a link is
/// its text in the accent. Everything else — a heading's own tokens, a list
/// marker's — is already cut or already the element's base style.
fn body_spans(r: &MsgRow) -> Vec<Span> {
    let mut out = Vec::new();
    for tok in &r.tokens {
        let span = Span::new(tok.start as usize, tok.end as usize);
        let span = match tok.kind {
            Kind::Strong => span.bold(),
            Kind::Emphasis => span.italic(),
            Kind::Str => span.mono().bg(t::msg_code_bg(), t::MSG_CODE_SPAN_PAD),
            Kind::Link => span.color(t::accent_text()).underline(t::accent_text()),
            _ => continue,
        };
        out.push(span);
    }
    out
}

/// One body row as text, with the furniture core described in front of it:
/// a bullet's reserved slot (the glyph on this row, the slot on every
/// wrapped segment — the text is inside one element, so Rune's own wrap
/// keeps continuations under the text), a list's depth, a quote's bar.
fn body_row(r: &MsgRow) -> El {
    let f = r.block.furniture();
    let (style, color) = match f.heading {
        Some(level) => (t::msg_heading(level), t::text_strong()),
        None => (t::ui(), t::text_soft()),
    };
    let text = rich_shared(r.text.clone(), body_spans(r).into())
        .font(style)
        .color(color)
        .min_w(0.)
        .grow(1.)
        .wrap_anywhere();
    let bar_w = t::MSG_STEP * f32::from(f.depth);
    if matches!(r.block, Block::Quote(_)) {
        return row()
            .w_full()
            .min_w(0.)
            .gap(8.)
            .pl(bar_w)
            .child(el().w(2.).h_full().fill(t::muted()))
            .child(text);
    }
    let slot = t::MSG_STEP * (f32::from(f.depth) + f32::from(f.bullet));
    if slot > 0. {
        let glyph = if f.bullet {
            ui::words("•", t::ui(), t::muted())
        } else {
            ui::words("", t::ui(), t::muted())
        };
        return row()
            .w_full()
            .min_w(0.)
            .child(el().w(slot).items_start().child(glyph))
            .child(text);
    }
    text
}

/// A fenced block: its lines in one well, the language tag hidden (the
/// fence row's text is only the tag, and it is skipped), long lines
/// wrapping inside the well rather than pushing the card wide.
fn code_block(lines: &[Rc<str>]) -> El {
    row()
        .w_full()
        .min_w(0.)
        .radius(t::MSG_CODE_RADIUS)
        .fill(t::well())
        .px(t::MSG_CODE_PAD_X)
        .py(t::MSG_CODE_PAD_Y)
        .child(col().w_full().min_w(0.).children(lines.iter().map(|l| {
            rune::text(l.clone())
                .font(t::mono_small())
                .color(t::text_soft())
                .min_w(0.)
                .grow(1.)
                .wrap_anywhere()
        })))
}

/// A message body rendered: core's rows walked once, fences gathered into
/// wells, blanks as paragraph breath. Falls back to the raw body only if
/// the cache somehow missed — drawing never parses.
fn message_body(d: &Discussion, k: usize, i: usize, msg: &Message) -> El {
    let Some(rows) = d.parsed.get(&(k, i)).map(|p| &p.rows) else {
        return ui::words(msg.body.clone(), t::ui(), t::text_soft())
            .w_full()
            .pl(t::MSG_INSET)
            .wrap_anywhere();
    };
    let mut out = col().w_full().min_w(0.).pl(t::MSG_INSET).gap(2.);
    let mut j = 0;
    while j < rows.len() {
        match rows[j].block {
            Block::Fence | Block::Code => {
                let mut lines = Vec::new();
                if rows[j].block == Block::Fence {
                    j += 1;
                }
                while j < rows.len() && rows[j].block == Block::Code {
                    lines.push(rows[j].text.clone());
                    j += 1;
                }
                if j < rows.len() && rows[j].block == Block::Fence {
                    j += 1;
                }
                if !lines.is_empty() {
                    out = out.child(code_block(&lines));
                }
            }
            Block::Blank => {
                out = out.child(el().w_full().h(t::MSG_BLANK_H));
                j += 1;
            }
            Block::Rule => {
                out = out.child(
                    row()
                        .w_full()
                        .py(4.)
                        .child(el().w_full().h(1.).fill(t::line())),
                );
                j += 1;
            }
            _ => {
                out = out.child(body_row(&rows[j]));
                j += 1;
            }
        }
    }
    out
}

fn card(d: &Discussion, k: usize) -> El {
    let th = &d.threads[k];
    let (kind, tone) = label(th);
    // `mount_whole`: a card that mounts — the screen opening, a group
    // switch, a virtual row remounting on scroll, a thread expanded from
    // its summary — shows its messages whole, however old they are.
    // Messages added later, inside a card already on screen, are the only
    // arrivals, and theirs is the entrance below.
    let mut box_ = col().key(format!("thread-{k}")).mount_whole();
    if th.state == Status::Resolved && d.active != Some(k) {
        return panel(
            box_.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(6.)
                    .child(ui::ui("✓"))
                    .child(ui::tag(kind, tone))
                    .child(ui::muted(th.summary()).min_w(0.).truncate().grow(1.))
                    .child(
                        button(format!("show-{k}"), "Show")
                            .on_press(move |s: &mut State, tx: &mut Tx| jump(s, k, tx)),
                    ),
            ),
            false,
        );
    }
    for (i, msg) in th.messages.iter().enumerate() {
        let ai = msg.author == Author::Ai;
        let avatar = el()
            .w(22.)
            .h(22.)
            .items_center()
            .justify_center()
            .radius(11.)
            .fill(if ai { t::ai_well() } else { t::selected() })
            .child(if ai {
                ui::agent_mark(&d.agent.id, 13.0, t::ai())
            } else {
                ui::words(&d.initial, t::caption(), t::selected_text())
            });
        let mut head = row()
            .w_full()
            .min_w(0.)
            .gap(6.)
            .items_center()
            .child(avatar)
            .child(
                ui::ui(if ai { d.agent.name.as_str() } else { "You" })
                    .min_w(0.)
                    .truncate(),
            );
        if i == 0 {
            head = head
                .child(ui::tag(kind, tone))
                .child(ui::mono_muted(range(&th.anchor)).min_w(0.).truncate());
            if th.outdated {
                head = head.child(ui::tag("Outdated", Tone::Warn))
            }
            head = head
                .child(ui::spring())
                .child(button(format!("resolve-{k}"), "Resolve").on_press(
                    move |s: &mut State, _: &mut Tx| {
                        let m = &mut s.review;
                        m.discussion.threads[k].state = Status::Resolved;
                        m.discussion.active = None;
                        m.save()
                    },
                ))
                .child(
                    button(
                        format!("pending-{k}"),
                        if th.pending {
                            "✓ Pending"
                        } else {
                            "Add to review"
                        },
                    )
                    .on_press(move |s: &mut State, _: &mut Tx| {
                        let m = &mut s.review;
                        m.discussion.threads[k].pending ^= true;
                        m.save()
                    }),
                )
        }
        box_ = box_.child(
            el().key(format!("msg-{k}-{i}"))
                .w_full()
                .min_w(0.)
                .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
                .child(
                    col()
                        .w_full()
                        .min_w(0.)
                        .gap(4.)
                        .child(head)
                        .child(message_body(d, k, i, msg)),
                ),
        )
    }
    if d.jobs.contains_key(&k) {
        box_ = box_.child(
            row()
                .key(format!("thinking-{k}"))
                .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
                .items_center()
                .gap(6.)
                .child(ui::agent_mark(&d.agent.id, 12.0, t::ai()))
                .child(
                    ui::muted(format!("{} is thinking…", d.agent.name))
                        .truncate()
                        .min_w(0.),
                )
                .child(button(format!("stop-{k}"), "Stop").on_press(
                    move |s: &mut State, _: &mut Tx| {
                        s.review.discussion.jobs.remove(&k);
                    },
                )),
        )
    } else if d.enabled {
        if let Some(e) = d.errors.get(&k) {
            box_ = box_.child(
                row()
                    .w_full()
                    .child(
                        ui::words(e.clone(), t::caption(), t::bad())
                            .min_w(0.)
                            .grow(1.)
                            .wrap_anywhere(),
                    )
                    .child(
                        button(format!("retry-{k}"), "Retry")
                            .on_press(move |s: &mut State, _: &mut Tx| ask(s, k)),
                    ),
            )
        }
        box_ = box_.child(
            row()
                .w_full()
                .fill(t::well())
                .radius(6.)
                .px(9.)
                .py(6.)
                .child(
                    text_input(&d.edit[k], t::ui())
                        .key(format!("reply-{k}"))
                        .label("Reply")
                        .on_focus_change(move |s: &mut State, on: bool, _: &mut Tx| {
                            if on {
                                s.review.discussion.active = Some(k)
                            }
                        })
                        .on_edit(move |s: &mut State| &mut s.review.discussion.edit[k])
                        .single_line()
                        .placeholder(format!("Reply to {}…", d.agent.name), t::muted())
                        .w_full()
                        .color(t::text_strong())
                        .on_input_key(move |s: &mut State, e: &KeyEvent, _: &mut Tx| {
                            if e.key == Key::Enter {
                                reply(s, k);
                                true
                            } else {
                                false
                            }
                        }),
                ),
        )
    }
    panel(box_, d.flash.is_some() && d.active == Some(k))
}
/// What a hunk's lines are built from besides the painted rows: taken once
/// per card, so a row can be built on its own.
struct Lines {
    f: usize,
    h: usize,
    rows: usize,
    /// Threads (`Some`) and the composer (`None`), each with the row it
    /// comes before, in order.
    inserts: Vec<(usize, Option<usize>)>,
    marks: Vec<(Anchor, rune::Color)>,
    selection: Option<Anchor>,
    /// A run of changes goes on past the selection.
    block: bool,
    /// The selection's first and last rows.
    edges: Option<(usize, usize)>,
    /// The row and the edge a drag holds. `Some(None)` when it holds a line.
    held: Option<Option<(usize, Edge)>>,
}

impl Lines {
    fn len(&self) -> usize {
        self.rows + self.inserts.len()
    }

    /// Entry `n` of the card: a row, or what sits between two.
    fn at(&self, n: usize) -> Result<usize, Option<usize>> {
        let mut before = 0;
        for (k, &(row, what)) in self.inserts.iter().enumerate() {
            match (row + k).cmp(&n) {
                std::cmp::Ordering::Less => before += 1,
                std::cmp::Ordering::Equal => return Err(what),
                std::cmp::Ordering::Greater => break,
            }
        }
        Ok(n - before)
    }

    fn build(&self, m: &Model, theme: &Theme, n: usize) -> El {
        match self.at(n) {
            Ok(row) => self.line(m, theme, row),
            Err(Some(k)) if k < m.discussion.threads.len() => card(&m.discussion, k),
            Err(None) => match &m.discussion.selection {
                Some(selection) => composer(m, selection.anchor(), self.block),
                None => el(),
            },
            Err(_) => el(),
        }
    }

    /// The row the composer comes before.
    fn composer_row(&self) -> Option<usize> {
        self.inserts.iter().find(|i| i.1.is_none()).map(|i| i.0)
    }

    /// The row `y` below the top of `row`. A thread belongs to the row above
    /// it, and a composer further down takes no room: a drag that way is
    /// about to put it aside.
    fn row_at(&self, m: &Model, row: usize, mut y: f32) -> usize {
        let height = |n| {
            let held = m.discussion.held.as_ref();
            match self.at(n) {
                Err(Some(k)) => held.and_then(|h| h.heights.iter().find(|t| t.0 == k)),
                _ => None,
            }
            .map(|t| t.1)
            .or_else(|| self.height(m, n))
            .unwrap_or(t::LINE_H)
        };
        let mut n = row + self.inserts.iter().filter(|i| i.0 <= row).count();
        let down = y >= 0.;
        while y < 0. && n > 0 {
            n -= 1;
            y += height(n);
        }
        // Going up ends inside an entry already.
        while down && n + 1 < self.len() {
            let below = match self.at(n) {
                Err(None) => 0.,
                _ => height(n),
            };
            if y < below {
                break;
            }
            y -= below;
            n += 1;
        }
        (0..=n).rev().find_map(|n| self.at(n).ok()).unwrap_or(0)
    }

    fn height(&self, m: &Model, n: usize) -> Option<f32> {
        match self.at(n) {
            Ok(row) => m.painted.get(self.f)?.hunks.get(self.h)?.row_height(row),
            Err(Some(k)) => Some(m.thread_height(k)),
            Err(None) => Some(COMPOSER_H),
        }
    }

    fn line(&self, m: &Model, theme: &Theme, idx: usize) -> El {
        let (f, h) = (self.f, self.h);
        let Some(file) = m.painted.get(f) else {
            return el();
        };
        let Some(hunk) = file.hunks.get(h).filter(|hunk| idx < hunk.len()) else {
            return el();
        };
        let numbers = |i| [hunk.number(i, true), hunk.number(i, false)];
        let nums = numbers(idx);
        // Continuations have no numbers: they belong to the line above.
        let last = (0..=idx)
            .rev()
            .map(numbers)
            .find(|n| *n != [None, None])
            .unwrap_or_default();
        let hit =
            |a: &Anchor| last[usize::from(a.side == Face::New)].is_some_and(|n| a.contains(n));
        let r = file.row(h, idx, theme);
        let split = matches!(*r, diff::Row::Split(_));
        let selection = self.selection.as_ref().filter(|a| hit(a));
        let selected = [Face::Old, Face::New].map(|f| selection.is_some_and(|a| a.side == f));
        // A split row's sides are apart, and so is what is drawn over each.
        let pane = |side: Face| match (split, side) {
            (false, _) => el().absolute(0., 0.).w_full().h_full(),
            (true, Face::Old) => el().absolute(0., 0.).w_frac(0.5).h_full(),
            (true, Face::New) => el().absolute_frac(0.5, 0.).w_frac(0.5).h_full(),
        };
        // Each is keyed: they come and go with the selection, and the drag
        // choosing it belongs to one of them.
        let mut line = diff::line(&r, theme, selected);
        if let Some((side, color)) = match selection {
            Some(a) => Some((a.side, t::selected_bar())),
            None => self
                .marks
                .iter()
                .find(|(a, _)| hit(a))
                .map(|(a, color)| (a.side, *color)),
        } {
            line = line.child(pane(side).key("bar").child(el().w(3.).h_full().fill(color)))
        }
        let at = At { f, h, row: idx };
        match nums {
            [None, None] => {}
            [old, new] if split => {
                if old.is_some() {
                    line = line.child(gutter(pane(Face::Old), at, Some(Face::Old)).key("old"))
                }
                if new.is_some() {
                    line = line.child(gutter(pane(Face::New), at, Some(Face::New)).key("new"))
                }
            }
            _ => line = line.child(gutter(pane(Face::New), at, None).key("both")),
        }
        for edge in [Edge::First, Edge::Last] {
            let shown = self.edges.is_some_and(|(first, last)| match edge {
                Edge::First => first == idx,
                Edge::Last => last == idx,
            });
            let held = match self.held {
                Some(held) => held == Some((idx, edge)),
                None => shown,
            };
            let Some(a) = self.selection.as_ref().filter(|_| shown || held) else {
                continue;
            };
            let key = match edge {
                Edge::First => "first",
                Edge::Last => "last",
            };
            let mark = shown.then(|| edge_mark(edge, split));
            let hit = held.then(|| edge_hit(edge, at));
            // Over the rows on both sides of it.
            line = line
                .paint_order(1)
                .child(pane(a.side).key(key).children(mark).children(hit))
        }
        line
    }
}

/// A row of a hunk, by its file's and its hunk's place in the painted diff.
#[derive(Clone, Copy)]
struct At {
    f: usize,
    h: usize,
    row: usize,
}

/// What starts a comment on a row: its line numbers, which take the side
/// pressed, and a `+` on hover, which takes the side that has the change.
/// `side` is a split pane's own; a unified row is both.
fn gutter(pane: El, at: At, side: Option<Face>) -> El {
    let numbers = match side {
        Some(_) => t::NUMBER_W,
        None => 2. * t::NUMBER_W,
    };
    let pressed = move |x: f32| {
        side.unwrap_or(if x < t::NUMBER_W {
            Face::Old
        } else {
            Face::New
        })
    };
    pane.hover_group_pointer()
        .child(
            el().absolute(0., 0.)
                .w(numbers + t::SIGN_W)
                .h_full()
                .on_drag(move |s: &mut State, e: &mut rune::Drag, tx: &mut Tx| {
                    pull(s, tx, e, at, Some(pressed(e.start_x)), 0.)
                }),
        )
        .child(
            el().absolute(t::PLUS_X, (t::LINE_H - t::PLUS_W) / 2.)
                .w(t::PLUS_W)
                .h(t::PLUS_W)
                .radius(t::RADIUS_KEY)
                .items_center()
                .justify_center()
                .fill(t::accent())
                .hover_fill(t::accent_text())
                .group_opacity(0., 1.)
                .cursor(Cursor::Pointer)
                .help("Comment · drag for more lines")
                .child(icon(&ui::ICON_PLUS, 11.).color(t::accent_ink()))
                .on_drag(move |s: &mut State, e: &mut rune::Drag, tx: &mut Tx| {
                    pull(s, tx, e, at, side, (t::LINE_H - t::PLUS_W) / 2.)
                }),
        )
}

/// The selection's edge: a line across it, and a grip among the numbers.
fn edge_mark(edge: Edge, split: bool) -> El {
    let numbers = if split { t::NUMBER_W } else { 2. * t::NUMBER_W };
    let over = |h: f32| Some(-h / 2.);
    let pin = |e: El, left: f32, right: Option<f32>, h: f32| match edge {
        Edge::First => e.pin(Some(left), over(h), right, None),
        Edge::Last => e.pin(Some(left), None, right, over(h)),
    };
    el().absolute(0., 0.)
        .w_full()
        .h_full()
        .child(pin(el().h(1.).fill(t::selected_bar()), 0., Some(0.), 1.))
        .child(pin(
            el().w(t::EDGE_GRIP_W)
                .h(t::EDGE_GRIP_H)
                .radius(t::EDGE_GRIP_H / 2.)
                .fill(t::selected_bar()),
            (numbers - t::EDGE_GRIP_W) / 2.,
            None,
            t::EDGE_GRIP_H,
        ))
}

/// What takes hold of the selection's edge, along all of it.
fn edge_hit(edge: Edge, at: At) -> El {
    let over = Some(-t::EDGE_HIT_H / 2.);
    let hit = el().h(t::EDGE_HIT_H).cursor(Cursor::ResizeRow).on_drag(
        move |s: &mut State, e: &mut rune::Drag, tx: &mut Tx| {
            let m = &mut s.review;
            match e.phase {
                rune::Phase::Down => {
                    let Some(mut selection) = m.discussion.selection.clone() else {
                        return;
                    };
                    m.discussion.hold(tx, at.row, Some(edge));
                    selection.grab(edge == Edge::First);
                    m.discussion.selection = Some(selection);
                }
                // From the middle of its row, so the edge moves once the
                // pointer is half a line away.
                rune::Phase::Move => m.pull_to(at, t::LINE_H / 2. + e.y - e.start_y, false),
                rune::Phase::Up => release(s, tx, e),
            }
        },
    );
    match edge {
        Edge::First => hit.key(FIRST_EDGE).pin(Some(0.), over, Some(0.), None),
        Edge::Last => hit.key(LAST_EDGE).pin(Some(0.), None, Some(0.), over),
    }
}

/// A press on row `at`, `top` below the row's own top, and the drag after
/// it. Without a `side` it is the one with the changes the drag covers.
fn pull(s: &mut State, tx: &mut Tx, e: &rune::Drag, at: At, side: Option<Face>, top: f32) {
    let m = &mut s.review;
    match e.phase {
        rune::Phase::Down => {
            let Some(file) = m.painted.get(at.f) else {
                return;
            };
            let Some(hunk) = file.hunks.get(at.h) else {
                return;
            };
            let number = |side: Face| hunk.number(at.row, side == Face::Old);
            let extended = m
                .discussion
                .selection
                .as_ref()
                .filter(|sel| tx.mods().shift && sel.anchor().path == file.path)
                .filter(|sel| {
                    m.item_with(sel.anchor())
                        .is_some_and(|i| m.painted_at.get(&i.id) == Some(&(at.f, at.h)))
                })
                .and_then(|sel| {
                    let mut sel = sel.clone();
                    sel.reach(number(sel.anchor().side)?);
                    Some(sel)
                });
            let fresh = || {
                let side = side.unwrap_or(Face::New);
                let other = if side == Face::New {
                    Face::Old
                } else {
                    Face::New
                };
                let (side, n) = number(side)
                    .map(|n| (side, n))
                    .or_else(|| Some((other, number(other)?)))?;
                Some(Selection::new(file.path.clone(), side, n))
            };
            let Some(selection) = extended.or_else(fresh) else {
                return;
            };
            m.discussion.hold(tx, at.row, None);
            m.discussion.selection = Some(selection);
        }
        rune::Phase::Move => {
            let auto = side.is_none() && !tx.mods().shift;
            m.pull_to(at, e.y + top, auto)
        }
        rune::Phase::Up => release(s, tx, e),
    }
}

fn release(s: &mut State, tx: &mut Tx, e: &rune::Drag) {
    let d = &mut s.review.discussion;
    let Some(held) = d.held.take() else { return };
    if e.cancelled() {
        d.selection = held.before;
    }
    s.review.resize();
    tx.settle();
    if s.review.discussion.selection.is_some() {
        tx.focus("review-comment", true)
    }
}

impl Discussion {
    fn hold(&mut self, tx: &mut Tx, row: usize, edge: Option<Edge>) {
        self.held = Some(Held {
            row,
            edge,
            composer: self.composer().cloned(),
            before: self.selection.clone(),
            heights: Vec::new(),
        });
        for k in 0..self.threads.len() {
            tx.read_layout(format!("thread-{k}"), move |s: &mut State, rect, _| {
                if let (Some(rect), Some(held)) = (rect, &mut s.review.discussion.held) {
                    held.heights.push((k, rect[3] + 2. * PANEL_PY))
                }
            })
        }
    }
}

impl Model {
    /// Takes the selection's free end to the row `y` below the top of `at`.
    /// `auto`: to the old side when only removed lines are covered.
    fn pull_to(&mut self, at: At, y: f32, auto: bool) {
        let Some(item) = self
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .find(|i| self.painted_at.get(&i.id) == Some(&(at.f, at.h)))
        else {
            return;
        };
        let Some(lines) = self.lines(item) else {
            return;
        };
        let to = lines.row_at(self, at.row, y);
        let hunk = &self.painted[at.f].hunks[at.h];
        let Some(selection) = &self.discussion.selection else {
            return;
        };
        let mut selection = selection.clone();
        if auto
            && let Some(old) = hunk.number(at.row, true)
            && let Some(new) = hunk.number(at.row, false)
        {
            let mut only = [false; 2];
            for i in at.row.min(to)..=at.row.max(to) {
                match (hunk.number(i, true), hunk.number(i, false)) {
                    (Some(_), None) => only[0] = true,
                    (None, Some(_)) => only[1] = true,
                    _ => {}
                }
            }
            let (side, n) = if only == [true, false] {
                (Face::Old, old)
            } else {
                (Face::New, new)
            };
            if selection.anchor().side != side {
                selection = Selection::new(selection.into_anchor().path, side, n)
            }
        }
        // The line at that row, or the nearest one on the way back.
        let old = selection.anchor().side == Face::Old;
        let line = if to >= at.row {
            (0..=to).rev().find_map(|i| hunk.number(i, old))
        } else {
            (to..=at.row).find_map(|i| hunk.number(i, old))
        };
        let Some(line) = line else { return };
        selection.reach(line);
        // The composer below gives way to the lines behind it.
        let way = to != at.row && lines.composer_row().is_some_and(|row| row > at.row);
        self.discussion.selection = Some(selection);
        if way && let Some(held) = &mut self.discussion.held {
            held.composer = None;
            self.resize()
        }
    }

    /// `None` for a hunk that is not painted.
    fn lines(&self, item: &HunkItem) -> Option<Lines> {
        let &(f, h) = self.painted_at.get(&item.id)?;
        let hunk = self.painted.get(f)?.hunks.get(h)?;
        let rows = hunk.len();
        let d = &self.discussion;
        let notes: Vec<_> = self.visible(item).collect();
        let composer = d.composer().filter(|a| here(a, item));
        let selection = d.selection.as_ref().filter(|s| here(s.anchor(), item));
        let on = |a: &Anchor, i: usize| {
            hunk.number(i, a.side == Face::Old)
                .is_some_and(|n| a.contains(n))
        };
        // Right under the last line it is about, and what that wraps to.
        let after = |a: &Anchor| {
            let last = (0..rows).rev().find(|&i| on(a, i))?;
            let next = (last + 1..rows)
                .find(|&i| hunk.number(i, true).or(hunk.number(i, false)).is_some());
            Some(next.unwrap_or(rows))
        };
        let mut inserts: Vec<_> = notes
            .iter()
            .map(|(k, t)| (&t.anchor, Some(*k)))
            .chain(composer.map(|a| (a, None)))
            .map(|(a, k)| (after(a).unwrap_or(rows), k))
            .collect();
        inserts.sort_by_key(|p| p.0);
        Some(Lines {
            f,
            h,
            rows,
            inserts,
            marks: notes
                .iter()
                .map(|(_, t)| (t.anchor.clone(), label(t).1.fg()))
                .collect(),
            block: composer.is_some() && selection.is_some_and(|s| s.block(&item.lines).is_some()),
            edges: selection.and_then(|s| {
                let a = s.anchor();
                Some(((0..rows).find(|&i| on(a, i))?, after(a)? - 1))
            }),
            held: d.held.as_ref().map(|held| Some((held.row, held.edge?))),
            selection: selection.map(|s| s.anchor().clone()),
        })
    }
}

/// The hunk's lines with its threads between them: every one of them, or for
/// a long hunk a list that builds those near the viewport.
pub(super) fn painted_lines(m: &Model, item: &HunkItem, theme: &Theme) -> Vec<El> {
    let Some(lines) = m.lines(item) else {
        return vec![];
    };
    let rows = lines.rows;
    let hunk = &m.painted[lines.f].hunks[lines.h];
    if rows <= diff::VIRTUAL_ABOVE {
        // What comes between rows is keyed, so the rows after it stay the
        // elements they were as it comes and goes.
        return (0..lines.len())
            .map(|n| {
                let el = lines.build(m, theme, n);
                match lines.at(n) {
                    Ok(_) => el,
                    Err(Some(k)) => el.key(format!("thread-row-{k}")),
                    Err(None) => el.key(COMPOSER_ROW),
                }
            })
            .collect();
    }
    let mut version = std::hash::DefaultHasher::new();
    (
        hunk.version(),
        hunk.rendering,
        m.estimates_version,
        &lines.inserts,
        (!lines.inserts.is_empty()).then(|| m.notes_measure()),
    )
        .hash(&mut version);
    let count = lines.len();
    let lines = Rc::new(lines);
    let (names, heights) = (lines.clone(), lines.clone());
    vec![diff::windowed(
        format!("hunk-{}-lines", item.index),
        count,
        version.finish(),
        move |n, emit| match names.at(n) {
            Ok(row) => diff::numbered("line-", row, emit),
            // The thread's own key, so a jump reaches it before it is built.
            Err(Some(k)) => diff::numbered("thread-", k, emit),
            Err(None) => emit(COMPOSER_ROW),
        },
        move |s: &State, n| heights.height(&s.review, n),
        move |s: &State, n| lines.build(&s.review, &s.host.theme, n),
    )]
}
const FILTERS: [&str; 7] = [
    "Open", "Finding", "Clarify", "Explain", "Decision", "You", "Resolved",
];
fn matches_filter(t: &Thread, f: usize) -> bool {
    match f {
        6 => t.state == Status::Resolved,
        0 => t.state == Status::Open,
        _ => t.state == Status::Open && label(t).0.eq_ignore_ascii_case(FILTERS[f]),
    }
}
/// The button that has the notes command read the branch, where there is one.
pub(super) fn notes_button(s: &State) -> Option<El> {
    let m = &s.review;
    if s.host.notes.is_empty() {
        return None;
    }
    let force = m.notes_at.is_some() || !m.discussion.threads.is_empty();
    let (label, help) = match (&m.notes_error, force) {
        _ if m.notes_rx.is_some() => ("Writing notes…", ""),
        (Some(_), _) => ("Retry notes", "Notes failed"),
        (None, true) => ("Notes", "Write the notes again"),
        (None, false) => ("Notes", "Write notes on what is worth a look"),
    };
    let button = Button::new("review-notes-run", label)
        .ghost()
        .icon(&ui::ICON_SPARK, t::ai());
    if m.notes_rx.is_some() {
        return Some(button.unavailable("Writing notes").build());
    }
    Some(
        button
            .build()
            .help(help)
            .help_keys([crate::keys::cap(s, "review", "review.notes")])
            .on_press(move |s: &mut State, _: &mut Tx| start_notes(s, force)),
    )
}

/// Every thread, by file, where there is one.
pub(super) fn comments_card(s: &State) -> Option<El> {
    let m = &s.review;
    let d = &m.discussion;
    if d.threads.is_empty() && m.notes_error.is_none() {
        return None;
    }
    let open = d.threads.iter().filter(|t| t.state == Status::Open).count();
    let mut panel = ui::panel_card("comments").child(
        ui::panel_head("Comments", "")
            .pr(10.)
            .child(ui::spring())
            .child(ui::muted(format!("{open} open"))),
    );
    if let Some(e) = &m.notes_error {
        panel = panel.child(
            ui::words(e.clone(), t::caption(), t::bad())
                .w_full()
                .px(10.)
                .pb(6.)
                .wrap_anywhere(),
        )
    }
    // Only the filters with something behind them, and the one that is on.
    let counts: Vec<(usize, usize)> = (0..FILTERS.len())
        .map(|f| {
            let count = d.threads.iter().filter(|t| matches_filter(t, f)).count();
            (f, count)
        })
        .filter(|&(f, count)| count > 0 || f == d.filter)
        .collect();
    // One kind of thread needs no picking between.
    let rows = if counts.len() < 2 { &[][..] } else { &counts };
    for (n, group) in rows.chunks(3).enumerate() {
        let mut chips = row()
            .key(format!("filters-{n}"))
            .w_full()
            .px(8.)
            .pb(4.)
            .gap(4.);
        for &(f, count) in group {
            chips = chips.child(
                row()
                    .key(format!("filter-{f}"))
                    .min_w(0.)
                    .shrink()
                    .radius(9.)
                    .px(7.)
                    .py(3.)
                    .fill(if d.filter == f {
                        t::selected()
                    } else {
                        t::well()
                    })
                    .hover_fill(t::row_on())
                    .child(
                        ui::words(
                            format!("{} {count}", FILTERS[f]),
                            t::caption(),
                            t::text_soft(),
                        )
                        .min_w(0.)
                        .truncate(),
                    )
                    .on_press(move |s: &mut State, _: &mut Tx| s.review.discussion.filter = f),
            )
        }
        panel = panel.child(chips)
    }
    let mut list = col().key("thread-list").w_full().min_w(0.);
    let current = m.current_item().and_then(|i| {
        m.visible(i)
            .map(|(k, _)| k)
            .min_by_key(|&k| Some(k) != d.active)
    });
    let mut path = None;
    for &k in &d.order {
        let th = &d.threads[k];
        if !matches_filter(th, d.filter) {
            continue;
        }
        let a = &th.anchor;
        if path != Some(&a.path) {
            path = Some(&a.path);
            list = list.child(
                ui::words(a.path.clone(), t::mono_small(), t::text_soft())
                    .w_full()
                    .min_w(0.)
                    .px(10.)
                    .pt(6.)
                    .pb(2.)
                    .truncate()
                    .help(a.path.clone()),
            )
        }
        if th.outdated && !m.files.iter().any(|f| f.path == a.path) && d.active == Some(k) {
            for msg in &th.messages {
                list = list.child(
                    ui::words(msg.body.clone(), t::caption(), t::text_soft())
                        .min_w(0.)
                        .w_full()
                        .wrap_anywhere(),
                )
            }
        }
        let status = if d.jobs.contains_key(&k) {
            "✦ answering".into()
        } else if th.outdated {
            "Outdated".into()
        } else {
            ui::count(th.messages.len() - 1, "reply")
        };
        list = list.child(
            row()
                .key(format!("jump-{k}"))
                .focusable(true)
                .w_full()
                .min_w(0.)
                .gap(7.)
                .px(10.)
                .py(7.)
                .radius(t::RADIUS_ROW)
                .fill(if current == Some(k) {
                    t::selected()
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover_fill(if current == Some(k) {
                    t::selected()
                } else {
                    t::row_on()
                })
                .child(ui::dot(label(th).1.fg(), 7.))
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
                        .gap(3.)
                        .child(
                            row()
                                .w_full()
                                .min_w(0.)
                                .child(ui::mono_muted(range(a)).min_w(0.).truncate())
                                .child(ui::spring())
                                .child(ui::words(status, t::caption(), t::muted())),
                        )
                        .child(ui::ui(th.summary()).w_full().min_w(0.).truncate()),
                )
                .on_press(move |s: &mut State, tx: &mut Tx| jump(s, k, tx)),
        )
    }
    Some(panel.child(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hunks_entries_are_its_rows_with_the_inserts_between() {
        let lines = Lines {
            f: 0,
            h: 0,
            rows: 3,
            inserts: vec![(1, Some(0)), (3, None)],
            marks: Vec::new(),
            selection: None,
            block: false,
            edges: None,
            held: None,
        };
        let all: Vec<_> = (0..lines.len()).map(|n| lines.at(n)).collect();
        assert_eq!(all, [Ok(0), Err(Some(0)), Ok(1), Ok(2), Err(None)]);
    }

    #[test]
    fn a_drag_finds_its_row_past_what_sits_between() {
        let lines = |inserts| Lines {
            f: 0,
            h: 0,
            rows: 6,
            inserts,
            marks: Vec::new(),
            selection: None,
            block: false,
            edges: None,
            held: None,
        };
        let line = t::LINE_H;
        let mut m = Model::default();
        m.discussion.held = Some(Held {
            row: 0,
            edge: None,
            composer: None,
            before: None,
            heights: vec![(0, 100.)],
        });

        let thread = lines(vec![(2, Some(0))]);
        assert_eq!(thread.row_at(&m, 1, line * 0.5), 1);
        assert_eq!(thread.row_at(&m, 1, line + 50.), 1, "over the thread");
        assert_eq!(thread.row_at(&m, 1, line + 101.), 2);
        assert_eq!(thread.row_at(&m, 3, -line - 50.), 1, "over it, going up");
        assert_eq!(thread.row_at(&m, 3, -line - 101.), 1);
        assert_eq!(thread.row_at(&m, 3, -9999.), 0);
        assert_eq!(thread.row_at(&m, 3, 9999.), 5);

        let composer = lines(vec![(2, None)]);
        assert_eq!(composer.row_at(&m, 1, line * 1.5), 2, "below, it gives way");
        assert_eq!(composer.row_at(&m, 2, -50.), 1, "above, it stays");
        assert_eq!(composer.row_at(&m, 2, -COMPOSER_H - line * 1.5), 0);
    }
}
