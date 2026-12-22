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
use rune::{Span, Transition, rich_shared};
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
const COMPOSER_H: f32 = 134.;
const COMPOSER_ROW: &str = "composer-row";

#[derive(Default)]
pub(super) struct Discussion {
    pub threads: Vec<Thread>,
    edit: Vec<TextEdit>,
    selection: Option<Anchor>,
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

/// One parsed body: the string it came from, and the rows it made.
struct ParsedBody {
    body: String,
    rows: Rc<[MsgRow]>,
}

impl Discussion {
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
        let mut height = if d.selection.as_ref().is_some_and(|a| here(a, i)) {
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
    let mut landed = false;
    d.jobs.retain(|&k, j| {
        match j.rx.try_recv() {
            Ok(Ok(body)) => {
                d.threads[k].messages.push(Message {
                    author: Author::Ai,
                    body,
                });
                landed = true;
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
    if landed {
        // A poll commit nothing in the window prompted mounts at once;
        // the answer landing is the one arrival the reader is watching
        // for, so it means its entrance.
        tx.animated();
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
    finalize_leaving(s, tx, false);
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
    let a = Anchor {
        path: i.id.path.clone(),
        side,
        start,
        end: ns.next_back().unwrap_or(start),
    };
    let id = i.id.clone();
    // In a windowed hunk the input is not built until its row is near.
    let windowed = m
        .painted_at
        .get(&id)
        .is_some_and(|&(f, h)| m.painted[f].hunks[h].len() > diff::VIRTUAL_ABOVE);
    m.discussion.peek = Some(id.clone());
    m.shown.insert(id);
    m.discussion.selection = Some(a);
    m.resize();
    if windowed {
        tx.scroll_center_in_instant("review-main", COMPOSER_ROW);
        tx.focus_when_shown("review-comment", true)
    } else {
        tx.scroll_center_in_instant("review-main", "review-comment");
        tx.focus("review-comment", true)
    }
}
fn submit(s: &mut State, query: bool) {
    let m = &mut s.review;
    let body = m.comment.text.trim().to_owned();
    if body.is_empty() || query && s.host.ask.is_empty() {
        return;
    }
    let Some(a) = m.discussion.selection.take() else {
        return;
    };
    let mut t = Thread::new(a, Origin::You, body, &m.files);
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
    col().w_full().pl(106.).pr(14.).py(6.).child(
        inner
            .w_full()
            .min_w(0.)
            .px(12.)
            .py(9.)
            .gap(7.)
            .radius(10.)
            .fill(t::card_head())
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
fn composer(m: &Model, a: &Anchor) -> El {
    let mut actions = row()
        .w_full()
        .items_center()
        .gap(6.)
        .child(ui::mono_muted(range(a)))
        .child(ui::spring())
        .child(
            button("cancel-comment".into(), "Cancel").on_press(|s: &mut State, _: &mut Tx| {
                s.review.discussion.selection = None;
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
                    .on_input_key(|s: &mut State, e: &KeyEvent, _: &mut Tx| {
                        if e.key == Key::Enter && e.mods.cmd {
                            submit(s, true);
                            true
                        } else {
                            false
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
        // One keyed element per message, so Rune can tell the arrival from
        // everything already on screen: this is the element that rises and
        // fades in. Its exit is instant — a message leaves only with its
        // card, and instant presence is what keeps a collapse from painting
        // a fading ghost over the summary.
        box_ = box_.child(
            el().key(format!("msg-{k}-{i}"))
                .w_full()
                .min_w(0.)
                .transition(
                    Transition::offset(0.0, t::motion::MESSAGE_ENTER_Y)
                        .combined(Transition::opacity()),
                )
                .transition_motion(t::motion::MESSAGE_ENTER, Anim::INSTANT)
                .transition_opacity_motion(t::motion::MESSAGE_ENTER_OPACITY, Anim::INSTANT)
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
        // Keyed, and instant both ways: when the answer lands this row is
        // gone the same frame the message rises, never fading underneath it.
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
    inert: bool,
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
            Err(what) => {
                let inserted = match (what, &self.selection) {
                    (Some(k), _) if k < m.discussion.threads.len() => card(&m.discussion, k),
                    (None, Some(a)) => composer(m, a),
                    _ => el(),
                };
                if self.inert {
                    inserted.inert()
                } else {
                    inserted
                }
            }
        }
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
        let selected = self.selection.as_ref().is_some_and(hit);
        let r = file.row(h, idx, theme);
        let mut line = diff::line(&r, theme, selected).hover_group_pointer();
        if let Some(color) = if selected {
            Some(t::selected_bar())
        } else {
            self.marks.iter().find(|(a, _)| hit(a)).map(|m| m.1)
        } {
            line = line.child(el().absolute(0., 0.).w(3.).h(t::LINE_H).fill(color))
        }
        if !self.inert {
            for (j, n) in nums.into_iter().enumerate() {
                let Some(n) = n else { continue };
                let side = if j == 0 { Face::Old } else { Face::New };
                let x = if j == 1 && matches!(*r, diff::Row::Unified(_)) {
                    44.
                } else {
                    0.
                };
                let gutter = el()
                    .w(44.)
                    .h(t::LINE_H)
                    .items_center()
                    .child(ui::words("+", t::ui_strong(), t::accent()).group_opacity(0., 1.))
                    .on_drag(move |s: &mut State, e: &mut rune::Drag, tx: &mut Tx| {
                        let m = &mut s.review;
                        let hunk = &m.painted[f].hunks[h];
                        let to = idx
                            .saturating_add_signed((e.dy / t::LINE_H).round() as isize)
                            .min(hunk.len() - 1);
                        let end = (0..=to)
                            .rev()
                            .find_map(|i| hunk.number(i, side == Face::Old))
                            .unwrap_or(n);
                        let path = m.painted[f].path.clone();
                        let start = m
                            .discussion
                            .selection
                            .as_ref()
                            .filter(|a| tx.mods().shift && a.path == path && a.side == side)
                            .map_or(n, |a| a.start);
                        m.discussion.selection = Some(Anchor {
                            path,
                            side,
                            start: start.min(end),
                            end: start.max(end),
                        });
                        if matches!(e.phase, rune::Phase::Up) {
                            m.resize();
                            tx.focus("review-comment", true)
                        }
                    });
                line = line.child(if j == 1 && matches!(*r, diff::Row::Split(_)) {
                    gutter.absolute_frac(0.5, 0.)
                } else {
                    gutter.absolute(x, 0.)
                })
            }
        }
        line
    }
}

/// The hunk's lines with its threads between them: every one of them, or for
/// a long hunk a list that builds those near the viewport.
pub(super) fn painted_lines(m: &Model, item: &HunkItem, theme: &Theme, inert: bool) -> Vec<El> {
    let Some(&(f, h)) = m.painted_at.get(&item.id) else {
        return vec![];
    };
    let hunk = &m.painted[f].hunks[h];
    let rows = hunk.len();
    let d = &m.discussion;
    let selection = d.selection.as_ref().filter(|a| !inert && here(a, item));
    let notes: Vec<_> = m.visible(item).collect();
    let mut inserts: Vec<_> = notes
        .iter()
        .map(|(k, t)| (&t.anchor, Some(*k)))
        .chain(selection.map(|a| (a, None)))
        .map(|(a, k)| {
            let old = a.side == Face::Old;
            (
                (0..rows)
                    .find(|&i| hunk.number(i, old).is_some_and(|n| n > a.end))
                    .unwrap_or(rows),
                k,
            )
        })
        .collect();
    inserts.sort_by_key(|p| p.0);
    let lines = Lines {
        f,
        h,
        rows,
        inserts,
        marks: notes
            .iter()
            .map(|(_, t)| (t.anchor.clone(), label(t).1.fg()))
            .collect(),
        selection: selection.cloned(),
        inert,
    };
    if rows <= diff::VIRTUAL_ABOVE {
        return (0..lines.len()).map(|n| lines.build(m, theme, n)).collect();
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
pub(super) fn rail(s: &State) -> El {
    let m = &s.review;
    let d = &m.discussion;
    let mut head = row()
        .w_full()
        .items_center()
        .child(ui::section("Threads"))
        .child(ui::spring());
    if m.notes_rx.is_some() {
        head = head.child(ui::muted("✦ generating…"))
    } else if !s.host.notes.is_empty() {
        let force = m.notes_at.is_some() || !d.threads.is_empty();
        head = head.child(
            Button::new(
                "review-notes-run",
                if m.notes_error.is_some() {
                    "Retry"
                } else if force {
                    "✦ Regenerate"
                } else {
                    "✦ Notes"
                },
            )
            .small()
            .ai()
            .build()
            .on_press(move |s: &mut State, _: &mut Tx| start_notes(s, force)),
        )
    }
    let mut panel = col()
        .w_full()
        .min_w(0.)
        .min_h(0.)
        .grow(1.)
        .gap(6.)
        .pb(10.)
        .child(head);
    if let Some(e) = &m.notes_error {
        panel = panel.child(
            ui::words(e.clone(), t::caption(), t::bad())
                .w_full()
                .truncate()
                .help(e.clone()),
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
    if d.threads.is_empty() {
        panel = panel.child(ui::muted("no threads"))
    }
    let rows = if d.threads.is_empty() {
        &[][..]
    } else {
        &counts
    };
    for (n, group) in rows.chunks(3).enumerate() {
        let mut chips = row().key(format!("filters-{n}")).w_full().gap(4.);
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
    let mut list = col().key("thread-list").w_full().min_w(0.).gap(3.);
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
                    .pt(7.)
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
                .px(7.)
                .py(6.)
                .radius(7.)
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
    panel.child(ui::bar(list.scroll(Default::default()).grow(1.).min_h(0.)))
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
            inert: false,
        };
        let all: Vec<_> = (0..lines.len()).map(|n| lines.at(n)).collect();
        assert_eq!(all, [Ok(0), Err(Some(0)), Ok(1), Ok(2), Err(None)]);
    }
}
