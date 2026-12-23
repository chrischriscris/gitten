//! Syntax highlighting, as a scanner plus a table.
//!
//! The scanner knows nothing about any language: comments, strings, numbers and
//! words are all it understands. Everything language-specific — which byte
//! sequence opens a comment, whether block comments nest, which words are
//! keywords — is data in a [`Syntax`], and a [`Syntax`] can be built at runtime.
//! That is the point: registering a language is not a code change, so an
//! extension adds one exactly the way the built-ins do.
//!
//! Why not a real parser: a diff hands you fragments, and a parser's fast path
//! assumes a whole parseable file. Measured over 85 files of Zed's `gpui`,
//! tree-sitter runs at 7.1 MB/s on whole files but 2.6 MB/s on hunk-shaped
//! fragments, and loses a fifth of its spans to error recovery on the way. This
//! scanner runs at 104–262 MB/s depending on the language and does not care
//! that its input has holes in it, because it never had parse context to lose.
//! It colours 40–67% of bytes where tree-sitter colours 66–89%.
//!
//! What it costs: no semantic classes. A call is a name followed by `(`, a type
//! is a capitalised word. And markup defeats it — HTML with inline `<script>`,
//! PHP's `<?php` islands and Markdown all need injections, which means a real
//! parser. Those languages get no table rather than a wrong one; a second
//! [`Highlighter`] implementation can cover them without this one changing.

use crate::LineKind;
use std::ops::Range;
use std::sync::Arc;

/// What a token is, coarsely. Deliberately small: these are the classes a
/// scanner can identify without a parse, and a dense diff should not be
/// wearing more colours than this anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Comment,
    Str,
    Number,
    Keyword,
    Type,
    Constant,
    Func,
    Property,
    /// The classes below exist for prose. A scanner over code never emits them;
    /// the Markdown highlighter emits little else. They are here rather than in
    /// that highlighter because a theme has to be able to style them, and a
    /// theme cannot depend on which highlighter happened to run.
    Heading,
    Strong,
    Emphasis,
    Link,
}

impl Kind {
    pub const ALL: [Kind; 12] = [
        Kind::Comment,
        Kind::Str,
        Kind::Number,
        Kind::Keyword,
        Kind::Type,
        Kind::Constant,
        Kind::Func,
        Kind::Property,
        Kind::Heading,
        Kind::Strong,
        Kind::Emphasis,
        Kind::Link,
    ];
    pub const COUNT: usize = Self::ALL.len();

    /// Position in [`Kind::ALL`], so a theme can be an array rather than a match.
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// A classified byte range within one line.
///
/// Offsets are `u32`: they index *clipped* text, whose length the frontend
/// budgets by window width — always far below `u32::MAX`. 12 bytes a token
/// keeps a 700k-row diff's tokens in cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub start: u32,
    pub end: u32,
    pub kind: Kind,
}

impl Token {
    pub fn range(&self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

/// One kind of string literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrRule {
    pub open: String,
    pub close: String,
    /// `\` escapes the closing delimiter.
    pub escape: bool,
    /// May contain newlines. When false, an unterminated string ends at the end
    /// of its line — which is what stops one stray quote from painting the rest
    /// of the file, and matters far more in a diff than in an editor because a
    /// hunk boundary cuts literals in half all the time.
    pub multiline: bool,
}

/// A set of words that answers without comparing strings.
///
/// Nearly every word of a file is looked up and most are not keywords, so this
/// is the scanner's hottest question. A binary search asked it with half a dozen
/// string compares, each through a pointer. Here a word of up to sixteen bytes
/// is two integers, and one probe of a sparse table settles almost all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Words {
    /// By first byte, the lengths the words have, as bits: 31 is that and longer.
    /// Most words that are not keywords stop here, before they are read.
    lengths: [u32; 256],
    /// Open addressing, a quarter full at most, so a probe always meets an empty
    /// slot (`len` zero). A power of two long, or empty.
    slots: Vec<Word>,
    /// Too long to pack. No built-in table has one.
    long: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Word {
    bytes: (u64, u64),
    len: usize,
}

impl Word {
    /// `None` for a word that does not fit. For one length no two words pack
    /// alike: the reads overlap, and between them they cover every byte.
    #[inline]
    fn pack(w: &[u8]) -> Option<Self> {
        let eight = |at: usize| u64::from_le_bytes(w[at..at + 8].try_into().expect("eight"));
        let four = |at: usize| u32::from_le_bytes(w[at..at + 4].try_into().expect("four"));
        let bytes = match w.len() {
            0 | 17.. => return None,
            n @ 1..=3 => (
                u64::from(w[0]) | u64::from(w[n / 2]) << 8 | u64::from(w[n - 1]) << 16,
                0,
            ),
            n @ 4..=7 => (u64::from(four(0)), u64::from(four(n - 4))),
            n => (eight(0), eight(n - 8)),
        };
        Some(Self {
            bytes,
            len: w.len(),
        })
    }

    #[inline]
    fn hash(self) -> usize {
        let h = (self.bytes.0 ^ self.bytes.1.rotate_left(29) ^ self.len as u64)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (h >> 32) as usize
    }
}

impl Default for Words {
    fn default() -> Self {
        Self {
            lengths: [0; 256],
            slots: Vec::new(),
            long: Vec::new(),
        }
    }
}

impl Words {
    fn new(words: &[String]) -> Self {
        let mut out = Self {
            lengths: [0; 256],
            slots: vec![Word::default(); (words.len() * 4).next_power_of_two()],
            long: Vec::new(),
        };
        for w in words {
            if let Some(&c) = w.as_bytes().first() {
                out.lengths[c as usize] |= 1 << w.len().min(31);
            }
            match Word::pack(w.as_bytes()) {
                Some(word) => {
                    let mut at = word.hash() & (out.slots.len() - 1);
                    while out.slots[at].len != 0 {
                        at = (at + 1) & (out.slots.len() - 1);
                    }
                    out.slots[at] = word;
                }
                None => out.long.push(w.clone()),
            }
        }
        out
    }

    #[inline]
    fn contains(&self, w: &[u8]) -> bool {
        let first = w.first().map_or(0, |&c| self.lengths[c as usize]);
        if first & 1 << w.len().min(31) == 0 {
            return false;
        }
        let Some(word) = Word::pack(w) else {
            return self.long.iter().any(|l| l.as_bytes() == w);
        };
        let mut at = word.hash() & (self.slots.len() - 1);
        while self.slots[at].len != 0 {
            if self.slots[at] == word {
                return true;
            }
            at = (at + 1) & (self.slots.len() - 1);
        }
        false
    }
}

/// Everything the scanner needs to know about one language.
///
/// Build with [`Syntax::new`] and the setters; they sort the keyword list and
/// precompute the lookups, so nothing derived is recomputed per file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Syntax {
    line: Vec<String>,
    block: Vec<(String, String)>,
    nested_block: bool,
    strings: Vec<StrRule>,
    keywords: Vec<String>,
    capitalized_types: bool,
    call_heuristic: bool,
    line_needs_boundary: bool,
    quote_after_eq: bool,
    /// What each byte could be here: part of a word, a digit, or the start of a
    /// comment or a string, as bits. One load says all of it, and the many bytes
    /// that are none of these — spaces, brackets, operators — are skipped as a
    /// run. The openers are a bit per category because a rule walk is worth
    /// skipping whole: an identifier would otherwise fail a compare per rule.
    class: [u8; 256],
    /// The keywords again, as the scanner asks for them.
    words: Words,
}

impl Default for Syntax {
    fn default() -> Self {
        Self::new()
    }
}

/// Marks a pattern's first byte as opening `what`. An empty opener matches at any
/// byte, so the degenerate config marks every byte — the table stays exact and
/// the scanner stays correct, just without its fast path, which no real table
/// forfeits.
fn mark(class: &mut [u8; 256], what: u8, pat: &str) {
    match pat.as_bytes().first() {
        Some(&b) => class[b as usize] |= what,
        None => class.iter_mut().for_each(|c| *c |= what),
    }
}

impl Syntax {
    pub fn new() -> Self {
        Self {
            line: Vec::new(),
            block: Vec::new(),
            nested_block: false,
            strings: Vec::new(),
            keywords: Vec::new(),
            capitalized_types: false,
            call_heuristic: false,
            line_needs_boundary: false,
            quote_after_eq: false,
            class: WORDS,
            words: Words::default(),
        }
    }

    /// Comment markers that run to the end of the line: `//`, `#`, `--`.
    pub fn line(mut self, pats: &[&str]) -> Self {
        for p in pats {
            mark(&mut self.class, LINE, p);
            self.line.push((*p).to_string());
        }
        self
    }

    /// Delimited comments: `("/*", "*/")`, `("<!--", "-->")`.
    pub fn block(mut self, pairs: &[(&str, &str)]) -> Self {
        for (o, c) in pairs {
            mark(&mut self.class, BLOCK, o);
            self.block.push(((*o).to_string(), (*c).to_string()));
        }
        self
    }

    /// Block comments nest, the way they do in Rust, Swift and Kotlin but not C.
    pub fn nested_block(mut self) -> Self {
        self.nested_block = true;
        self
    }

    /// String rules, longest opener first: `"""` must be tried before `"`.
    pub fn strings(mut self, rules: &[(&str, &str, bool, bool)]) -> Self {
        for (open, close, escape, multiline) in rules {
            mark(&mut self.class, STRING, open);
            self.strings.push(StrRule {
                open: (*open).to_string(),
                close: (*close).to_string(),
                escape: *escape,
                multiline: *multiline,
            });
        }
        self
    }

    /// Keywords, in any order.
    pub fn keywords(mut self, words: &[&str]) -> Self {
        self.keywords.extend(words.iter().map(|w| (*w).to_string()));
        self.keywords.sort_unstable();
        self.keywords.dedup();
        self.words = Words::new(&self.keywords);
        self
    }

    /// A capitalised word is a type, unless it has no lowercase letter at all,
    /// which makes it a constant — `MaybeUninit` against `LIBUS_RECV_BUFFER`.
    /// Two characters or fewer stay types so `T`, `E` and `IO` read correctly.
    ///
    /// Off for C and Lua, where the convention collides: nearly every
    /// capitalised word there is a macro and the file would light up.
    pub fn capitalized_types(mut self) -> Self {
        self.capitalized_types = true;
        self
    }

    /// A word followed by `(` or `!` is a call; a word after `.` is a field.
    /// Two heuristics, and between them most of what a parser would add here:
    /// they lift coverage on Rust from 29% to 45% of bytes for 12 MB/s.
    pub fn call_heuristic(mut self) -> Self {
        self.call_heuristic = true;
        self
    }

    /// A line-comment marker only counts at line start or after whitespace.
    /// Without this every `$#` and `${x#y}` paints the rest of a shell line —
    /// measured at ~1% of all bytes in a shell corpus before the rule, and it
    /// is the single worst failure this scanner had.
    pub fn line_needs_boundary(mut self) -> Self {
        self.line_needs_boundary = true;
        self
    }

    /// A quote only opens a string directly after `=`, i.e. inside a tag.
    /// Markup is prose, prose is full of apostrophes, and none of them are
    /// strings. Cuts stray colouring in an HTML corpus from 6.2% to 2.5%.
    pub fn quote_after_eq(mut self) -> Self {
        self.quote_after_eq = true;
        self
    }
}

/// Which [`Syntax`] a path gets. Extensions register here the same way the
/// built-ins do, and a later registration wins, so a table can be replaced.
#[derive(Debug, Clone, Default)]
pub struct Languages {
    by_ext: Vec<(String, Syntax)>,
}

impl Languages {
    pub fn empty() -> Self {
        Self { by_ext: Vec::new() }
    }

    pub fn register(&mut self, exts: &[&str], syntax: Syntax) {
        for ext in exts {
            let ext = ext.to_ascii_lowercase();
            match self.by_ext.iter_mut().find(|(e, _)| *e == ext) {
                Some(slot) => slot.1 = syntax.clone(),
                None => self.by_ext.push((ext, syntax.clone())),
            }
        }
    }

    /// `None` means no table, which means no highlighting — the honest answer
    /// for a language nobody has described yet, and for the ones a scanner
    /// cannot do at all.
    ///
    /// The whole filename is tried before the extension, which is how a name
    /// with no useful extension — `Cargo.lock` — reaches a table at all.
    ///
    /// This runs per hunk side, not per file, so it must not allocate: keys are
    /// stored lowercased by [`Languages::register`], and comparing with
    /// `eq_ignore_ascii_case` is that same lowercase match without building one.
    pub fn for_path(&self, path: &str) -> Option<&Syntax> {
        let name = path.rsplit(['/', '\\']).next()?;
        let find = |key: &str| {
            self.by_ext
                .iter()
                .find(|(e, _)| e.eq_ignore_ascii_case(key))
                .map(|(_, s)| s)
        };
        find(name).or_else(|| find(name.rsplit_once('.')?.1))
    }
}

// ------------------------------------------------------------------ the trait

/// One side of a hunk in, one token list per line out.
///
/// Lines, not a file, because that is what a diff has. Implementations that
/// want a whole file (a tree-sitter one, say) can still stitch these together
/// or fetch the blob themselves; the frontend never learns which happened.
/// A highlighter turns one line of one language into styled spans.
///
/// # Why `Sync` (and `Send`)
///
/// [`prepare`](crate::prepared::prepare) highlights files in parallel, and one
/// `&dyn Highlighter` is shared by every worker — which needs this bound and
/// nothing else. It is a real constraint on an implementation and it is worth
/// naming rather than discovering: a highlighter may not keep mutable state
/// behind a `Cell`, and one that wants a cache needs a lock or one instance per
/// call.
///
/// `Send` is the pane's addition: a repository pane's background refresh takes
/// the configured implementation across a thread boundary, so the whole host
/// must be movable. Both bounds are free for anything already written as a pure
/// function of its input, which is what `highlight(&self, …)` already looks
/// like. Both built-ins satisfy them without a line changing.
pub trait Highlighter: Send + Sync {
    fn highlight(&self, path: &str, lines: &[&str]) -> Vec<Vec<Token>>;
}

/// The built-in [`Highlighter`]: the scanner plus a table registry.
#[derive(Debug, Clone, Default)]
pub struct Lexer {
    pub languages: Languages,
}

impl Lexer {
    /// Every language described below.
    pub fn builtin() -> Self {
        Self {
            languages: builtin_languages(),
        }
    }
}

impl Highlighter for Lexer {
    fn highlight(&self, path: &str, lines: &[&str]) -> Vec<Vec<Token>> {
        match self.languages.for_path(path) {
            Some(syn) => lex_lines(lines, syn),
            None => vec![Vec::new(); lines.len()],
        }
    }
}

/// Routes each path to a [`Highlighter`], so implementations are chosen per
/// language rather than for the whole app.
///
/// This is the seam that matters: the scanner cannot do Markdown, HTML or PHP,
/// and rather than teach it to guess, those paths go somewhere else. A
/// tree-sitter highlighter — its own crate, its own dependencies, none of them
/// reaching `core` — registers here exactly the way [`Markdown`] does below.
#[derive(Clone)]
pub struct Highlighters {
    routes: Vec<(Vec<String>, Arc<dyn Highlighter>)>,
    fallback: Fallback,
}

/// The fallback is kept concrete while it is still the scanner, so that
/// registering a language — much the most common extension there is — does not
/// mean rebuilding it.
#[derive(Clone)]
enum Fallback {
    Scanner(Lexer),
    Custom(Arc<dyn Highlighter>),
}

impl Fallback {
    fn as_highlighter(&self) -> &dyn Highlighter {
        match self {
            Fallback::Scanner(l) => l,
            Fallback::Custom(h) => h.as_ref(),
        }
    }
}

impl Default for Highlighters {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Highlighters {
    /// The scanner for everything, with Markdown routed away from it.
    pub fn builtin() -> Self {
        let mut h = Self {
            routes: Vec::new(),
            fallback: Fallback::Scanner(Lexer::builtin()),
        };
        h.route(&["md", "markdown", "mdx"], Markdown);
        h
    }

    pub fn with_fallback(fallback: impl Highlighter + 'static) -> Self {
        Self {
            routes: Vec::new(),
            fallback: Fallback::Custom(Arc::new(fallback)),
        }
    }

    /// The scanner's language tables, for adding or replacing one:
    ///
    /// ```ignore
    /// host.syntax.languages().unwrap().register(&["nim"], syntax);
    /// ```
    ///
    /// `None` once the fallback has been replaced by something that is not the
    /// scanner — there are no tables to register with then.
    pub fn languages(&mut self) -> Option<&mut Languages> {
        match &mut self.fallback {
            Fallback::Scanner(lexer) => Some(&mut lexer.languages),
            Fallback::Custom(_) => None,
        }
    }

    /// Keys are extensions or whole filenames, matched the way
    /// [`Languages::for_path`] matches them. A later route wins, so a built-in
    /// can be replaced rather than only added to.
    pub fn route(&mut self, keys: &[&str], hl: impl Highlighter + 'static) {
        let keys: Vec<String> = keys.iter().map(|k| k.to_ascii_lowercase()).collect();
        self.routes.push((keys, Arc::new(hl)));
    }

    pub fn set_fallback(&mut self, hl: impl Highlighter + 'static) {
        self.fallback = Fallback::Custom(Arc::new(hl));
    }

    pub fn for_path(&self, path: &str) -> &dyn Highlighter {
        // Allocation-free on purpose: this runs per hunk side, and the
        // lowercase copies it used to build were real memory traffic in the
        // prepare profile. Route keys are lowercased by [`Self::route`], so
        // `eq_ignore_ascii_case` is the same match without the String.
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let ext = name.rsplit_once('.').map(|(_, e)| e);
        for (keys, hl) in self.routes.iter().rev() {
            let hit = keys.iter().any(|k| {
                k.eq_ignore_ascii_case(name) || ext.is_some_and(|e| k.eq_ignore_ascii_case(e))
            });
            if hit {
                return hl.as_ref();
            }
        }
        self.fallback.as_highlighter()
    }
}

impl Highlighter for Highlighters {
    fn highlight(&self, path: &str, lines: &[&str]) -> Vec<Vec<Token>> {
        self.for_path(path).highlight(path, lines)
    }
}

// ---------------------------------------------------------------- the scanner

/// The bits of [`Syntax`]'s byte classes.
const WORD: u8 = 1;
const DIGIT: u8 = 2;
const LINE: u8 = 4;
const BLOCK: u8 = 8;
const STRING: u8 = 16;

/// The classes every language starts from. No byte above ASCII has one, so a
/// multi-byte character is skipped like any other byte that opens nothing.
const WORDS: [u8; 256] = {
    let mut t = [0; 256];
    let mut c = 0;
    while c < 256 {
        let b = c as u8;
        if b.is_ascii_alphanumeric() || b == b'_' {
            t[c] = WORD;
        }
        if b.is_ascii_digit() {
            t[c] |= DIGIT;
        }
        c += 1;
    }
    t
};

#[inline]
fn at(b: &[u8], i: usize, p: &[u8]) -> bool {
    i + p.len() <= b.len() && &b[i..i + p.len()] == p
}

/// The first byte at or after `from` that is one of `any`, or the end. Eight
/// bytes at a time: a byte equal to `c` is the lowest that borrows once `c` is
/// taken out of all of them.
#[inline]
fn find_any<const N: usize>(b: &[u8], from: usize, any: [u8; N]) -> usize {
    const LOW: u64 = 0x0101_0101_0101_0101;
    let mut i = from;
    while let Some(eight) = b.get(i..i + 8) {
        let x = u64::from_le_bytes(eight.try_into().expect("eight"));
        let mut hit = 0;
        for c in any {
            let y = x ^ (LOW * u64::from(c));
            hit |= y.wrapping_sub(LOW) & !y;
        }
        hit &= LOW << 7;
        if hit != 0 {
            return i + (hit.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < b.len() && !any.contains(&b[i]) {
        i += 1;
    }
    i
}

/// Could pattern `p` start at byte `c`? The first-byte test in front of every
/// [`at`] keeps the memcmp off the hot path: rules are few and short, so a
/// plain compare beats a call. An empty opener matches anywhere.
#[inline]
fn may_open(p: &[u8], c: u8) -> bool {
    p.first().is_none_or(|&f| f == c)
}

/// Scans `src` once, appending tokens in order. Ranges never overlap.
pub fn lex(src: &str, syn: &Syntax, out: &mut Vec<Token>) {
    let b = src.as_bytes();
    let mut i = 0;
    // Offsets stay `usize` through the scan and narrow at the boundary; a line
    // is clipped text far below `u32::MAX` — see [`Token`].
    let mut push = |start: usize, end: usize, kind: Kind| {
        out.push(Token {
            start: start as u32,
            end: end as u32,
            kind,
        })
    };

    'scan: while i < b.len() {
        let c = b[i];

        // The common case by a wide margin: bytes that cannot open anything.
        let class = syn.class[c as usize];
        if class == 0 {
            i += 1;
            while i < b.len() && syn.class[b[i] as usize] == 0 {
                i += 1;
            }
            continue;
        }

        // Each category is gated on its own bit before any rule
        // in it is walked, so an identifier — most of the bytes of code —
        // reaches the word branch without a single failing compare.

        if class & LINE != 0 {
            // The boundary test does not depend on the pattern; computing it
            // once keeps a `#`-after-whitespace language from re-deriving it
            // per marker.
            let boundary_ok = !syn.line_needs_boundary || i == 0 || b[i - 1].is_ascii_whitespace();
            if boundary_ok {
                for pat in &syn.line {
                    let p = pat.as_bytes();
                    if may_open(p, c) && at(b, i, p) {
                        let start = i;
                        i = find_any(b, i, *b"\n");
                        push(start, i, Kind::Comment);
                        continue 'scan;
                    }
                }
            }
        }

        if class & BLOCK != 0 {
            for (open, close) in &syn.block {
                let o = open.as_bytes();
                if may_open(o, c) && at(b, i, o) {
                    let cl = close.as_bytes();
                    let nested = syn.nested_block;
                    let start = i;
                    i += o.len();
                    let mut depth = 1usize;
                    while i < b.len() && depth > 0 {
                        if let (Some(&x), Some(&y)) = (cl.first(), o.first()) {
                            i = find_any(b, i, [x, if nested { y } else { x }]);
                            if i == b.len() {
                                break;
                            }
                        }
                        let d = b[i];
                        if may_open(cl, d) && at(b, i, cl) {
                            depth -= 1;
                            i += cl.len();
                        } else if nested && may_open(o, d) && at(b, i, o) {
                            depth += 1;
                            i += o.len();
                        } else {
                            i += 1;
                        }
                    }
                    push(start, i, Kind::Comment);
                    continue 'scan;
                }
            }
        }

        if class & STRING != 0 {
            for r in &syn.strings {
                let op = r.open.as_bytes();
                if !(may_open(op, c) && at(b, i, op)) {
                    continue;
                }
                if syn.quote_after_eq && matches!(r.open.as_str(), "\"" | "'") {
                    let prev = b[..i].iter().rfind(|c| !c.is_ascii_whitespace()).copied();
                    if prev != Some(b'=') {
                        continue;
                    }
                }
                let cl = r.close.as_bytes();
                let (escape, multiline) = (r.escape, r.multiline);
                let start = i;
                i += op.len();
                while i < b.len() {
                    if let Some(&q) = cl.first() {
                        let slash = if escape { b'\\' } else { q };
                        let line = if multiline { q } else { b'\n' };
                        i = find_any(b, i, [q, slash, line]);
                        if i == b.len() {
                            break;
                        }
                    }
                    let d = b[i];
                    if escape && d == b'\\' {
                        i += 2;
                        continue;
                    }
                    if !multiline && d == b'\n' {
                        break;
                    }
                    if may_open(cl, d) && at(b, i, cl) {
                        i += cl.len();
                        break;
                    }
                    i += 1;
                }
                push(start, i.min(b.len()), Kind::Str);
                continue 'scan;
            }
        }

        if class & DIGIT != 0 {
            let start = i;
            // Suffixes and separators stay inside the literal: 0xFF, 1_000, 3.5,
            // 10ms. A `.` only continues a number if a digit follows, so `x.0.1`
            // and a range `0..n` do not swallow the operator.
            while i < b.len()
                && (syn.class[b[i] as usize] & WORD != 0
                    || (b[i] == b'.' && matches!(b.get(i + 1), Some(d) if d.is_ascii_digit())))
            {
                i += 1;
            }
            push(start, i, Kind::Number);
            continue;
        }

        if class & WORD != 0 {
            let start = i;
            while i < b.len() && syn.class[b[i] as usize] & WORD != 0 {
                i += 1;
            }
            let word = &src[start..i];
            if syn.words.contains(word.as_bytes()) {
                push(start, i, Kind::Keyword);
            } else if syn.capitalized_types && c.is_ascii_uppercase() {
                let shouty = word.len() > 2 && !word.bytes().any(|b| b.is_ascii_lowercase());
                push(start, i, if shouty { Kind::Constant } else { Kind::Type });
            } else if syn.call_heuristic {
                let next = b[i..].iter().find(|c| !c.is_ascii_whitespace()).copied();
                if matches!(next, Some(b'(') | Some(b'!')) {
                    push(start, i, Kind::Func);
                } else if let Some(dot) = b[..start]
                    .iter()
                    .rposition(|c| !c.is_ascii_whitespace())
                    .filter(|&p| b[p] == b'.')
                {
                    // `x.y` is a field, but `0..n` and `a..b` are ranges: the
                    // dot before this one makes it an operator, which is the
                    // check `!trim_end().ends_with("..")` used to do — here
                    // from the index the backward scan already found.
                    if !dotted_pair(b, dot) {
                        push(start, i, Kind::Property);
                    }
                }
            }
            continue;
        }

        // A byte that could have opened something but did not: an apostrophe in
        // HTML prose, a `#` inside `${x#y}`, the `/` that closed a comment.
        // Stepping over it here is what keeps the scan finite.
        i += 1;
        while i < b.len() && (b[i] & 0xC0) == 0x80 {
            i += 1;
        }
    }
}

/// Is the byte immediately before `dot` another dot? True when the word just
/// scanned follows a `..` range operator rather than a field access — the same
/// answer `trim_end().ends_with("..")` gave, which required the pair to be
/// adjacent once trailing whitespace was gone. Byte-level is safe here: neither
/// `.` nor any multi-byte sequence ends in a byte this compare could confuse.
#[inline]
fn dotted_pair(b: &[u8], dot: usize) -> bool {
    dot > 0 && b[dot - 1] == b'.'
}

/// Scans `lines` as one text and returns tokens per line, with ranges relative
/// to their own line.
///
/// Joining first is the whole point: a doc comment or a multi-line string is
/// several rows in a diff, and lexing each row alone would lose it. Pass one
/// side of a hunk — old lines or new lines, never both — because interleaving
/// them produces text that was never valid in any language.
pub fn lex_lines(lines: &[&str], syn: &Syntax) -> Vec<Vec<Token>> {
    let mut joined = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    let mut starts = Vec::with_capacity(lines.len());
    for l in lines {
        starts.push(joined.len());
        joined.push_str(l);
        joined.push('\n');
    }

    // Real code measures about one token per fifteen bytes, so a sixteenth of
    // the byte count keeps the common hunk off the doubling chain without
    // committing much on the sparse ones; the scan grows past it if it must.
    let mut flat = Vec::with_capacity(joined.len() / 16 + 4);
    lex(&joined, syn, &mut flat);

    // Each row is allocated once, at its size. Tokens come out in order, so the
    // ones a row needs are a run that starts no earlier than the last row's did.
    let mut first = 0;
    lines
        .iter()
        .zip(&starts)
        .map(|(line, &base)| {
            let end = base + line.len();
            while flat.get(first).is_some_and(|t| t.end as usize <= base) {
                first += 1;
            }
            let mut last = first;
            // A blank row inside a multi-line token has nothing to colour.
            while base < end && flat.get(last).is_some_and(|t| (t.start as usize) < end) {
                last += 1;
            }
            // A block comment or a multi-line string covers several rows; clip it
            // into each one so a row's spans always index its own text.
            flat[first..last]
                .iter()
                .map(|t| Token {
                    start: (t.start as usize).saturating_sub(base) as u32,
                    end: ((t.end as usize).min(end) - base) as u32,
                    kind: t.kind,
                })
                .collect()
        })
        .collect()
}

/// Tokens for every line of a hunk, one side at a time.
///
/// The old and new lines of a hunk are two different texts that happen to be
/// printed interleaved. Lexing them as one would splice a removed line into an
/// added one and produce something that was never valid in any language, so each
/// side is scanned separately and context lines — which belong to both — are
/// scanned twice. That is the only redundancy here and it buys correctness.
///
/// `texts` must already be clipped the way the view will render them, so a token
/// range can never point past what is on screen.
pub fn highlight_hunk(
    hl: &dyn Highlighter,
    path: &str,
    texts: &[&str],
    kinds: &[LineKind],
) -> Vec<Vec<Token>> {
    let mut out = vec![Vec::new(); texts.len()];
    for_each_side(kinds, |rows| {
        let lines: Vec<&str> = rows.iter().map(|&i| texts[i]).collect();
        for (row, tokens) in rows.iter().zip(hl.highlight(path, &lines)) {
            out[*row] = tokens;
        }
    });
    out
}

/// Calls `f` once per side of a hunk with the row indices that side is made of.
///
/// Anything carrying state from one line to the next — a lexer's open string, a
/// Markdown fence, a block classifier — has to run this way rather than over the
/// interleaved rows, or a removed line splices into an added one and the state is
/// nonsense. Context rows belong to both sides and so appear in both calls; the
/// later call wins wherever the caller writes per row, which makes the *added*
/// side authoritative for them.
///
/// One implementation because there is one rule. [`highlight_hunk`] and
/// `markdown::lay_out` are both callers and neither may drift from the other:
/// if the block pass split a hunk differently from the token pass, a fence would
/// open on one and not the other and the two would disagree about the same line.
///
/// **A context row is visited twice, so `f` must be idempotent per row.**
/// Assigning `out[row]` is fine — the second assignment writes the same thing.
/// *Mutating* the row is not, and this is a real bug that has been written once
/// already: the Markdown table pass padded a context row on the removed side and
/// then padded the already-padded row again on the added side. If a caller needs
/// to mutate, it has to measure across both calls and mutate once afterwards, the
/// way `markdown::align_tables` does.
pub fn for_each_side(kinds: &[LineKind], mut f: impl FnMut(&[usize])) {
    // A hunk with no added lines has nothing for the added pass to see that the
    // removed pass has not already covered, and pure-deletion diffs are common
    // enough to be worth the check: it halves the work on them.
    let has = |k: LineKind| kinds.contains(&k);
    let sides: &[LineKind] = match (has(LineKind::Removed), has(LineKind::Added)) {
        (true, true) => &[LineKind::Removed, LineKind::Added],
        (true, false) => &[LineKind::Removed],
        // All context selects every line whichever side is asked for.
        _ => &[LineKind::Added],
    };
    let mut rows: Vec<usize> = Vec::with_capacity(kinds.len());
    // Removed first, then added, so a context line ends up carrying the new
    // side's tokens. The text is identical either way; this is just definite.
    for &side in sides {
        rows.clear();
        rows.extend(
            (0..kinds.len()).filter(|&i| kinds[i] == side || kinds[i] == LineKind::Context),
        );
        if !rows.is_empty() {
            f(&rows);
        }
    }
}

// ----------------------------------------------------------------- markdown

/// Markdown, as a second [`Highlighter`] rather than another table.
///
/// The scanner's model does not fit here at all: prose has no keywords, an
/// apostrophe is not a string, and the thing worth colouring is structure —
/// headings, code fences, emphasis, links. Measured against tree-sitter the
/// table-driven attempt mis-coloured a fifth of every file, which is what a
/// wrong model looks like from the outside.
///
/// So it is not a table. It is 100 lines that walk lines instead of bytes,
/// registered in [`Highlighters`] for `md`. Nothing about the scanner changed to
/// make room for it, and nothing about it would have to change if a tree-sitter
/// implementation took the same route later.
pub struct Markdown;

impl Highlighter for Markdown {
    fn highlight(&self, _path: &str, lines: &[&str]) -> Vec<Vec<Token>> {
        let mut out = Vec::with_capacity(lines.len());
        // A fence is the one piece of state that crosses lines. It is also why
        // this cannot be done per row: a diff shows the middle of a code block
        // constantly, and only the hunk knows the block opened.
        let mut fence: Option<&'static str> = None;

        for line in lines {
            let mut toks = Vec::new();
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let whole = |toks: &mut Vec<Token>, kind| {
                if !line.is_empty() {
                    toks.push(Token {
                        start: 0,
                        end: line.len() as u32,
                        kind,
                    });
                }
            };

            match (fence, fence_marker(trimmed)) {
                // Closing fence: the same marker, nothing else required.
                (Some(open), Some(found)) if open == found => {
                    fence = None;
                    whole(&mut toks, Kind::Str);
                }
                // Inside a block, everything is code — including a stray ``` of
                // the other flavour.
                (Some(_), _) => whole(&mut toks, Kind::Str),
                (None, Some(found)) => {
                    fence = Some(found);
                    whole(&mut toks, Kind::Str);
                }
                (None, None) => {
                    if heading_level(line).is_some() || trimmed.starts_with('>') {
                        // Inline tokens own their bytes. Fill only the gaps with
                        // the enclosing style so marker cuts stay unambiguous.
                        let kind = if trimmed.starts_with('>') {
                            Kind::Comment
                        } else {
                            Kind::Heading
                        };
                        inline(line, indent, &mut toks);
                        let mut start = 0;
                        for token in std::mem::take(&mut toks) {
                            if start < token.start {
                                toks.push(Token {
                                    start,
                                    end: token.start,
                                    kind,
                                });
                            }
                            start = token.end;
                            toks.push(token);
                        }
                        if start < line.len() as u32 {
                            toks.push(Token {
                                start,
                                end: line.len() as u32,
                                kind,
                            });
                        }
                    } else if is_setext(trimmed) {
                        whole(&mut toks, Kind::Heading);
                    } else if is_break(trimmed) {
                        whole(&mut toks, Kind::Keyword);
                    } else {
                        // A list marker is not emphasis, and `* item` would
                        // otherwise open one that never closes.
                        let marker = list_marker(trimmed);
                        if marker > 0 {
                            toks.push(Token {
                                start: indent as u32,
                                end: (indent + marker) as u32,
                                kind: Kind::Keyword,
                            });
                        }
                        inline(line, indent + marker, &mut toks);
                    }
                }
            }
            out.push(toks);
        }
        out
    }
}

/// How far a construct may be indented and still be one, in columns.
///
/// CommonMark's number, and it is not pedantry: at four columns a line is an
/// *indented code block*, and this repository's own `AGENTS.md` has a block of
/// shell commands with trailing `# comments` in it. Testing the fully trimmed
/// line made every one of those an `<h1>` — a wall of bold text where a command
/// list should be, which is what caught it.
pub(crate) const MAX_MARKUP_INDENT: usize = 3;

/// Leading whitespace in columns, counting a tab as four. Bytes would do for
/// spaces and be wrong for the files that use tabs.
pub(crate) fn column_indent(line: &str) -> usize {
    let mut n = 0;
    for b in line.bytes() {
        match b {
            b' ' => n += 1,
            b'\t' => n += 4,
            _ => break,
        }
    }
    n
}

/// The level of the ATX heading this line opens, if it opens one.
///
/// Takes the *whole* line, not the trimmed one, because the indentation is half
/// the rule — see [`MAX_MARKUP_INDENT`]. One function so the block pass and the
/// token pass cannot disagree about what a heading is, the same argument as
/// [`for_each_side`] for what a hunk side is.
pub(crate) fn heading_level(line: &str) -> Option<u8> {
    if column_indent(line) > MAX_MARKUP_INDENT {
        return None;
    }
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
    let closed = matches!(trimmed.as_bytes().get(hashes), None | Some(b' '));
    ((1..=6).contains(&hashes) && closed).then_some(hashes as u8)
}

pub(crate) fn fence_marker(trimmed: &str) -> Option<&'static str> {
    ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(m))
}

/// `====` or `----` under a line of text. Cheap to spot, and without it every
/// underlined heading in an old README reads as body text.
pub(crate) fn is_setext(trimmed: &str) -> bool {
    let t = trimmed.trim_end();
    t.len() >= 2 && (t.bytes().all(|b| b == b'=') || t.bytes().all(|b| b == b'-'))
}

pub(crate) fn is_break(trimmed: &str) -> bool {
    let t = trimmed.trim_end();
    t.len() >= 3 && (t.bytes().all(|b| b == b'*') || t.bytes().all(|b| b == b'_'))
}

/// Length of a leading `- `, `* `, `+ ` or `12. `, or 0 if there is none.
pub(crate) fn list_marker(trimmed: &str) -> usize {
    let b = trimmed.as_bytes();
    if matches!(b.first(), Some(b'-' | b'*' | b'+')) && b.get(1) == Some(&b' ') {
        return 2;
    }
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && matches!(b.get(digits), Some(b'.' | b')')) && b.get(digits + 1) == Some(&b' ')
    {
        return digits + 2;
    }
    0
}

/// Code spans, emphasis and links, left to right. Unclosed delimiters are left
/// as text rather than run to the end of the line — in a diff a line often *is*
/// half a construct, and an unmatched `*` is far more likely to be a bullet or a
/// footnote than the start of emphasis.
fn inline(line: &str, from: usize, out: &mut Vec<Token>) {
    let b = line.as_bytes();
    let mut i = from;
    while i < b.len() {
        match b[i] {
            b'`' => {
                let run = b[i..].iter().take_while(|c| **c == b'`').count();
                match close_run(b, i + run, b'`', run) {
                    Some(end) => {
                        out.push(Token {
                            start: i as u32,
                            end: (end + run) as u32,
                            kind: Kind::Str,
                        });
                        i = end + run;
                    }
                    None => i += run,
                }
            }
            c @ (b'*' | b'_') => {
                let run = if b.get(i + 1) == Some(&c) { 2 } else { 1 };
                match close_run(b, i + run, c, run) {
                    Some(end) => {
                        let kind = if run == 2 {
                            Kind::Strong
                        } else {
                            Kind::Emphasis
                        };
                        out.push(Token {
                            start: i as u32,
                            end: (end + run) as u32,
                            kind,
                        });
                        i = end + run;
                    }
                    None => i += run,
                }
            }
            b'[' => match link_end(b, i) {
                Some(end) => {
                    out.push(Token {
                        start: i as u32,
                        end: end as u32,
                        kind: Kind::Link,
                    });
                    i = end;
                }
                None => i += 1,
            },
            _ => {
                i = find_any(b, i + 1, *b"`*_[");
            }
        }
    }
}

/// Start of the next run of exactly `len` `delim` bytes at or after `from`.
fn close_run(b: &[u8], from: usize, delim: u8, len: usize) -> Option<usize> {
    let mut i = from;
    while i < b.len() {
        i = find_any(b, i, [delim]);
        if i == b.len() {
            break;
        }
        let run = b[i..].iter().take_while(|c| **c == delim).count();
        if run >= len {
            return Some(i);
        }
        i += run;
    }
    None
}

/// End of a `[text](url)`, or `None` if this bracket does not open one.
fn link_end(b: &[u8], open: usize) -> Option<usize> {
    let close = b[open..].iter().position(|c| *c == b']')? + open;
    if b.get(close + 1) != Some(&b'(') {
        return None;
    }
    let paren = b[close + 2..].iter().position(|c| *c == b')')? + close + 2;
    Some(paren + 1)
}

// -------------------------------------------------------------- the languages
//
// Data, not code. Every entry here is something an extension could register
// itself, which is the only way to know the seam is real.

fn builtin_languages() -> Languages {
    let mut l = Languages::empty();

    const C_BLOCK: &[(&str, &str)] = &[("/*", "*/")];
    const DQ: (&str, &str, bool, bool) = ("\"", "\"", true, false);
    const SQ: (&str, &str, bool, bool) = ("'", "'", true, false);

    l.register(
        &["rs"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .nested_block()
            // A raw string can hold a bare `"`, so it has to be tried first.
            .strings(&[("r#\"", "\"#", false, true), ("\"", "\"", true, true)])
            .keywords(&[
                "Self", "as", "async", "await", "break", "const", "continue", "crate", "dyn",
                "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop",
                "match", "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct",
                "super", "trait", "true", "type", "union", "unsafe", "use", "where", "while",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    l.register(
        &["go"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .strings(&[("`", "`", false, true), DQ, SQ])
            .keywords(&[
                "break",
                "case",
                "chan",
                "const",
                "continue",
                "default",
                "defer",
                "else",
                "fallthrough",
                "for",
                "func",
                "go",
                "goto",
                "if",
                "import",
                "interface",
                "map",
                "package",
                "range",
                "return",
                "select",
                "struct",
                "switch",
                "type",
                "var",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    l.register(
        &["py", "pyi"],
        Syntax::new()
            .line(&["#"])
            .line_needs_boundary()
            .strings(&[
                ("\"\"\"", "\"\"\"", false, true),
                ("'''", "'''", false, true),
                DQ,
                SQ,
            ])
            .keywords(&[
                "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
                "continue", "def", "del", "elif", "else", "except", "finally", "for", "from",
                "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass",
                "raise", "return", "try", "while", "with", "yield",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    l.register(
        &["java"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .strings(&[("\"\"\"", "\"\"\"", true, true), DQ, SQ])
            .keywords(&[
                "abstract",
                "assert",
                "boolean",
                "break",
                "byte",
                "case",
                "catch",
                "char",
                "class",
                "const",
                "continue",
                "default",
                "do",
                "double",
                "else",
                "enum",
                "extends",
                "final",
                "finally",
                "float",
                "for",
                "if",
                "implements",
                "import",
                "instanceof",
                "int",
                "interface",
                "long",
                "native",
                "new",
                "package",
                "private",
                "protected",
                "public",
                "record",
                "return",
                "short",
                "static",
                "super",
                "switch",
                "synchronized",
                "this",
                "throw",
                "throws",
                "transient",
                "try",
                "var",
                "void",
                "volatile",
                "while",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    l.register(
        &["kt", "kts"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .nested_block()
            .strings(&[("\"\"\"", "\"\"\"", false, true), DQ, SQ])
            .keywords(&[
                "as",
                "break",
                "by",
                "class",
                "companion",
                "const",
                "continue",
                "data",
                "do",
                "else",
                "enum",
                "false",
                "for",
                "fun",
                "if",
                "import",
                "in",
                "interface",
                "internal",
                "is",
                "null",
                "object",
                "open",
                "override",
                "package",
                "private",
                "protected",
                "public",
                "return",
                "sealed",
                "super",
                "suspend",
                "this",
                "throw",
                "true",
                "try",
                "typealias",
                "val",
                "var",
                "when",
                "while",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    l.register(
        &["swift"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .nested_block()
            .strings(&[("\"\"\"", "\"\"\"", true, true), DQ])
            .keywords(&[
                "as",
                "associatedtype",
                "break",
                "case",
                "catch",
                "class",
                "continue",
                "default",
                "defer",
                "deinit",
                "do",
                "else",
                "enum",
                "extension",
                "fallthrough",
                "false",
                "fileprivate",
                "for",
                "func",
                "guard",
                "if",
                "import",
                "in",
                "init",
                "inout",
                "internal",
                "is",
                "let",
                "nil",
                "open",
                "operator",
                "private",
                "protocol",
                "public",
                "repeat",
                "return",
                "self",
                "static",
                "struct",
                "subscript",
                "super",
                "switch",
                "throw",
                "throws",
                "true",
                "try",
                "typealias",
                "var",
                "where",
                "while",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    l.register(
        &["ts", "tsx", "js", "jsx", "mjs", "cjs"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .strings(&[("`", "`", true, true), DQ, SQ])
            .keywords(&[
                "abstract",
                "any",
                "as",
                "async",
                "await",
                "boolean",
                "break",
                "case",
                "catch",
                "class",
                "const",
                "constructor",
                "continue",
                "declare",
                "default",
                "delete",
                "do",
                "else",
                "enum",
                "export",
                "extends",
                "false",
                "finally",
                "for",
                "from",
                "function",
                "get",
                "if",
                "implements",
                "import",
                "in",
                "instanceof",
                "interface",
                "let",
                "namespace",
                "new",
                "null",
                "number",
                "of",
                "private",
                "protected",
                "public",
                "readonly",
                "return",
                "set",
                "static",
                "string",
                "super",
                "switch",
                "this",
                "throw",
                "true",
                "try",
                "type",
                "typeof",
                "undefined",
                "var",
                "void",
                "while",
                "yield",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    // No capitalised types: C spells its constants in capitals and would light
    // up like a christmas tree.
    l.register(
        &["c", "h"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .strings(&[DQ, SQ])
            .keywords(&[
                "auto", "break", "case", "char", "const", "continue", "default", "do", "double",
                "else", "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long",
                "register", "restrict", "return", "short", "signed", "sizeof", "static", "struct",
                "switch", "typedef", "union", "unsigned", "void", "volatile", "while",
            ])
            .call_heuristic(),
    );

    l.register(
        &["cpp", "cc", "cxx", "hpp", "hh"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .strings(&[DQ, SQ])
            .keywords(&[
                "auto",
                "bool",
                "break",
                "case",
                "catch",
                "char",
                "class",
                "const",
                "constexpr",
                "continue",
                "default",
                "delete",
                "do",
                "double",
                "else",
                "enum",
                "explicit",
                "export",
                "extern",
                "false",
                "float",
                "for",
                "friend",
                "goto",
                "if",
                "inline",
                "int",
                "long",
                "mutable",
                "namespace",
                "new",
                "noexcept",
                "nullptr",
                "operator",
                "private",
                "protected",
                "public",
                "return",
                "short",
                "signed",
                "sizeof",
                "static",
                "struct",
                "switch",
                "template",
                "this",
                "throw",
                "true",
                "try",
                "typedef",
                "typename",
                "union",
                "unsigned",
                "using",
                "virtual",
                "void",
                "volatile",
                "while",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    l.register(
        &["zig"],
        Syntax::new()
            .line(&["//"])
            .strings(&[DQ, SQ])
            .keywords(&[
                "align",
                "allowzero",
                "and",
                "anyframe",
                "anytype",
                "asm",
                "async",
                "await",
                "break",
                "catch",
                "comptime",
                "const",
                "continue",
                "defer",
                "else",
                "enum",
                "errdefer",
                "error",
                "export",
                "extern",
                "fn",
                "for",
                "if",
                "inline",
                "noalias",
                "nosuspend",
                "opaque",
                "or",
                "orelse",
                "packed",
                "pub",
                "resume",
                "return",
                "struct",
                "suspend",
                "switch",
                "test",
                "threadlocal",
                "try",
                "union",
                "unreachable",
                "usingnamespace",
                "var",
                "volatile",
                "while",
            ])
            .capitalized_types()
            .call_heuristic(),
    );

    l.register(
        &["lua"],
        Syntax::new()
            .line(&["--"])
            .line_needs_boundary()
            .block(&[("--[[", "]]")])
            .strings(&[("[[", "]]", false, true), DQ, SQ])
            .keywords(&[
                "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto",
                "if", "in", "local", "nil", "not", "or", "repeat", "return", "then", "true",
                "until", "while",
            ])
            .call_heuristic(),
    );

    l.register(
        &["sh", "bash", "zsh", "fish"],
        Syntax::new()
            .line(&["#"])
            .line_needs_boundary()
            .strings(&[("\"", "\"", true, true), ("'", "'", false, true)])
            .keywords(&[
                "case", "do", "done", "elif", "else", "esac", "exit", "export", "fi", "for",
                "function", "if", "in", "local", "readonly", "return", "select", "then", "until",
                "while",
            ]),
    );

    l.register(
        &["yaml", "yml"],
        Syntax::new()
            .line(&["#"])
            .line_needs_boundary()
            .strings(&[DQ, SQ])
            .keywords(&["false", "no", "null", "true", "yes"]),
    );

    l.register(
        &["toml", "Cargo.lock"],
        Syntax::new()
            .line(&["#"])
            .line_needs_boundary()
            .strings(&[
                ("\"\"\"", "\"\"\"", false, true),
                ("'''", "'''", false, true),
                DQ,
                ("'", "'", false, false),
            ])
            .keywords(&["false", "true"]),
    );

    l.register(
        &["json", "jsonc"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .strings(&[DQ])
            .keywords(&["false", "null", "true"]),
    );

    l.register(
        &["css", "scss", "less"],
        Syntax::new()
            .line(&["//"])
            .block(C_BLOCK)
            .strings(&[DQ, SQ])
            .keywords(&["and", "from", "important", "not", "to"])
            .call_heuristic(),
    );

    l.register(
        &["sql"],
        Syntax::new()
            .line(&["--"])
            .line_needs_boundary()
            .block(C_BLOCK)
            .strings(&[("'", "'", false, false), ("\"", "\"", false, false)])
            .keywords(&[
                "and", "as", "asc", "by", "case", "create", "delete", "desc", "distinct", "drop",
                "else", "end", "from", "group", "having", "in", "inner", "insert", "into", "join",
                "left", "limit", "not", "null", "on", "or", "order", "outer", "select", "set",
                "table", "then", "union", "update", "values", "when", "where",
            ]),
    );

    // Markup gets comments and attribute values only. Tags, entities and
    // anything injected — a `<script>` body, a `<?php` island, a fenced code
    // block — need a parser, and guessing produced the worst mis-colouring of
    // any language measured. Better dim than wrong.
    l.register(
        &["html", "htm", "xml", "svg", "vue", "svelte"],
        Syntax::new()
            .block(&[("<!--", "-->")])
            .strings(&[DQ, SQ])
            .quote_after_eq(),
    );

    l
}

// ---------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(path: &str, src: &str) -> Vec<(Kind, String)> {
        let lexer = Lexer::builtin();
        let syn = lexer.languages.for_path(path).expect("no table for path");
        let mut out = Vec::new();
        lex(src, syn, &mut out);
        out.iter()
            .map(|t| (t.kind, src[t.range()].to_string()))
            .collect()
    }

    #[test]
    fn finds_the_obvious_things() {
        let got = tokens("a.rs", "let n = 42; // why");
        assert_eq!(
            got,
            vec![
                (Kind::Keyword, "let".into()),
                (Kind::Number, "42".into()),
                (Kind::Comment, "// why".into()),
            ]
        );
    }

    #[test]
    fn ranges_never_overlap_and_stay_in_order() {
        let src = "/* c */ \"s\" 1 if Foo bar() x.y";
        let lexer = Lexer::builtin();
        let syn = lexer.languages.for_path("a.rs").unwrap();
        let mut out = Vec::new();
        lex(src, syn, &mut out);
        assert!(out.windows(2).all(|w| w[0].end <= w[1].start), "{out:?}");
        assert!(out
            .iter()
            .all(|t| t.start < t.end && t.end as usize <= src.len()));
    }

    #[test]
    fn a_stray_quote_stops_at_the_end_of_its_line() {
        // A hunk boundary cuts literals in half constantly. Bleeding past the
        // line is the failure that makes a diff unreadable, so a language whose
        // strings are single-line must recover on the next row.
        let got = tokens("a.c", "printf(\"unterminated\nint x = 1;");
        assert_eq!(got[1], (Kind::Str, "\"unterminated".into()));
        assert!(got.iter().any(|(k, s)| *k == Kind::Keyword && s == "int"));
    }

    #[test]
    fn an_unterminated_multiline_string_cannot_escape_its_hunk() {
        // Rust strings legitimately span lines, so an opening quote cut off by a
        // hunk boundary does run on — but only to the end of the text it was
        // given, which is one side of one hunk. The next hunk starts clean.
        let lexer = Lexer::builtin();
        let got = lexer.highlight("a.rs", &["let s = \"open", "still inside", "\";"]);
        assert_eq!(
            got[1],
            vec![Token {
                start: 0,
                end: 12,
                kind: Kind::Str
            }]
        );
        let next = lexer.highlight("a.rs", &["fn clean() {}"]);
        assert!(next[0].iter().all(|t| t.kind != Kind::Str));
    }

    #[test]
    fn rust_raw_strings_may_contain_quotes() {
        let got = tokens("a.rs", "let s = r#\"say \"hi\"\"#;");
        assert!(
            got.contains(&(Kind::Str, "r#\"say \"hi\"\"#".into())),
            "{got:?}"
        );
    }

    #[test]
    fn block_comments_nest_in_rust_but_not_in_c() {
        let rust = tokens("a.rs", "/* a /* b */ c */ let");
        assert_eq!(rust[0], (Kind::Comment, "/* a /* b */ c */".into()));
        let c = tokens("a.c", "/* a /* b */ c */ int");
        assert_eq!(c[0], (Kind::Comment, "/* a /* b */".into()));
    }

    #[test]
    fn shell_hash_needs_a_word_boundary() {
        // `$#` and `${x#y}` are not comments, and treating them as ones paints
        // the rest of the line in nearly every real script.
        let got = tokens("x.sh", "echo $# ${x#y} # real");
        assert_eq!(got.iter().filter(|(k, _)| *k == Kind::Comment).count(), 1);
        assert_eq!(got.last().unwrap(), &(Kind::Comment, "# real".into()));
    }

    #[test]
    fn markup_quotes_only_count_inside_a_tag() {
        let got = tokens("i.html", "<p class=\"x\">don't</p>");
        assert_eq!(got, vec![(Kind::Str, "\"x\"".into())]);
    }

    #[test]
    fn numbers_do_not_swallow_operators() {
        let got = tokens("a.rs", "for i in 0..10 { x = 1.5 }");
        let nums: Vec<_> = got
            .iter()
            .filter(|(k, _)| *k == Kind::Number)
            .map(|(_, s)| s.as_str())
            .collect();
        assert_eq!(nums, vec!["0", "10", "1.5"]);
    }

    #[test]
    fn calls_and_fields_come_from_the_two_heuristics() {
        let got = tokens("a.rs", "self.pool.submit(ev)");
        assert!(got.contains(&(Kind::Property, "pool".into())), "{got:?}");
        assert!(got.contains(&(Kind::Func, "submit".into())), "{got:?}");
    }

    #[test]
    fn a_doc_comment_spanning_rows_colours_every_row() {
        let lexer = Lexer::builtin();
        let lines = ["/* one", " * two", " */ let x = 1;"];
        let got = lexer.highlight("a.rs", &lines);
        assert_eq!(
            got[0],
            vec![Token {
                start: 0,
                end: 6,
                kind: Kind::Comment
            }]
        );
        assert_eq!(
            got[1],
            vec![Token {
                start: 0,
                end: 6,
                kind: Kind::Comment
            }]
        );
        assert_eq!(
            got[2][0],
            Token {
                start: 0,
                end: 3,
                kind: Kind::Comment
            }
        );
        assert!(got[2].iter().any(|t| t.kind == Kind::Keyword));
    }

    #[test]
    fn a_blank_row_inside_a_comment_carries_no_token() {
        let lexer = Lexer::builtin();
        let rows = lexer.highlight("a.rs", &["/* one", "", "two */ x", ""]);
        let kinds: Vec<usize> = rows.iter().map(Vec::len).collect();
        assert_eq!(kinds, [1, 0, 1, 0], "{rows:?}");
    }

    #[test]
    fn per_line_ranges_index_their_own_line() {
        let lexer = Lexer::builtin();
        let lines = ["fn a() {}", "let s = \"hello\";"];
        let got = lexer.highlight("a.rs", &lines);
        for (line, toks) in lines.iter().zip(&got) {
            for t in toks {
                assert!(t.end as usize <= line.len(), "{t:?} outside {line:?}");
            }
        }
        assert_eq!(&lines[1][got[1].last().unwrap().range()], "\"hello\"");
    }

    #[test]
    fn an_unknown_language_gets_no_tokens_rather_than_wrong_ones() {
        let lexer = Lexer::builtin();
        assert!(lexer.languages.for_path("a.wat").is_none());
        assert_eq!(lexer.highlight("a.wat", &["(module)"]), vec![Vec::new()]);
        assert_eq!(lexer.highlight("Makefile", &["all:"]), vec![Vec::new()]);
    }

    #[test]
    fn a_registered_table_replaces_a_built_in_one() {
        // The extension seam: if this test can do it, so can an extension.
        let mut lexer = Lexer::builtin();
        lexer
            .languages
            .register(&["rs"], Syntax::new().line(&[";;"]).keywords(&["fn"]));
        let got = lexer.highlight("a.rs", &["fn x() {} ;; note"]);
        assert_eq!(got[0].first().unwrap().kind, Kind::Keyword);
        assert_eq!(got[0].last().unwrap().kind, Kind::Comment);
    }

    #[test]
    fn each_side_of_a_hunk_is_scanned_on_its_own() {
        // The removed line opens a string that the added line closes. Lexed
        // together they would cancel out; lexed apart each one runs to its own
        // end of line, which is what the reader sees.
        let lexer = Lexer::builtin();
        let texts = ["let a = 1;", "let s = \"x;", "let s = \"y\";", "done();"];
        let kinds = [
            LineKind::Context,
            LineKind::Removed,
            LineKind::Added,
            LineKind::Context,
        ];
        let got = highlight_hunk(&lexer, "a.rs", &texts, &kinds);
        assert_eq!(got.len(), 4);
        assert_eq!(got[1].last().unwrap().kind, Kind::Str);
        assert_eq!(&texts[2][got[2].last().unwrap().range()], "\"y\"");
        // The trailing context line is still code on both sides.
        assert_eq!(got[3].first().unwrap().kind, Kind::Func);
    }

    #[test]
    fn shouty_names_are_constants_and_short_ones_are_types() {
        let got = tokens("a.rs", "const MAX: usize = 1; let x: Vec<T> = IO::new();");
        assert!(got.contains(&(Kind::Constant, "MAX".into())), "{got:?}");
        assert!(got.contains(&(Kind::Type, "Vec".into())), "{got:?}");
        assert!(got.contains(&(Kind::Type, "T".into())), "{got:?}");
        assert!(got.contains(&(Kind::Type, "IO".into())), "{got:?}");
    }

    #[test]
    fn a_name_with_no_useful_extension_can_still_have_a_table() {
        let lexer = Lexer::builtin();
        assert!(lexer.languages.for_path("Cargo.lock").is_some());
        assert!(lexer.languages.for_path("deps/Cargo.lock").is_some());
        assert!(lexer.languages.for_path("Gemfile.lock").is_none());
    }

    #[test]
    fn token_edges_always_land_on_char_boundaries() {
        // The renderer indexes the line by these numbers. Landing mid-character
        // is a panic in a debug build and mojibake in a release one, and escape
        // handling is the place it would happen.
        let lexer = Lexer::builtin();
        let syn = lexer.languages.for_path("a.rs").unwrap();
        for src in [
            "let s = \"caf\u{e9} \u{1f600}\";",
            "// \u{e9}migr\u{e9}",
            "let s = \"\\\u{e9}",
            "let \u{e9}t\u{e9} = 1;",
            "/* \u{1f600} */ x",
        ] {
            let mut out = Vec::new();
            lex(src, syn, &mut out);
            for t in &out {
                assert!(src.is_char_boundary(t.start as usize), "{t:?} in {src:?}");
                assert!(src.is_char_boundary(t.end as usize), "{t:?} in {src:?}");
            }
        }
    }

    // ---------------------------------------------------------- routing

    /// The smallest possible foreign highlighter: what an extension ships.
    struct EverythingIsAComment;
    impl Highlighter for EverythingIsAComment {
        fn highlight(&self, _path: &str, lines: &[&str]) -> Vec<Vec<Token>> {
            lines
                .iter()
                .map(|l| {
                    vec![Token {
                        start: 0,
                        end: l.len() as u32,
                        kind: Kind::Comment,
                    }]
                })
                .collect()
        }
    }

    #[test]
    fn a_route_takes_precedence_over_the_fallback() {
        let mut hl = Highlighters::builtin();
        hl.route(&["rs"], EverythingIsAComment);
        assert_eq!(hl.highlight("a.rs", &["let x = 1;"])[0].len(), 1);
        assert_eq!(
            hl.highlight("a.rs", &["let x = 1;"])[0][0].kind,
            Kind::Comment
        );
        // Everything else still goes to the scanner.
        assert!(hl.highlight("a.go", &["func main() {}"])[0].len() > 1);
    }

    #[test]
    fn the_last_route_registered_wins() {
        let mut hl = Highlighters::builtin();
        hl.route(&["rs"], EverythingIsAComment);
        hl.route(&["rs"], Markdown);
        let got = hl.highlight("a.rs", &["# not rust at all"]);
        assert_eq!(got[0][0].kind, Kind::Heading);
    }

    #[test]
    fn routes_match_whole_filenames_too() {
        let mut hl = Highlighters::builtin();
        hl.route(&["Makefile"], EverythingIsAComment);
        assert_eq!(
            hl.highlight("deps/Makefile", &["all:"])[0][0].kind,
            Kind::Comment
        );
        assert!(hl.highlight("makefile.rs", &["let x = 1;"])[0][0].kind != Kind::Comment);
    }

    #[test]
    fn a_language_can_be_added_without_rebuilding_the_fallback() {
        // The most common extension there is, and it should not cost more than
        // this: one call, no reconstruction of the scanner.
        let mut hl = Highlighters::builtin();
        hl.languages()
            .expect("the scanner is still the fallback")
            .register(&["nim"], Syntax::new().line(&["#"]).keywords(&["proc"]));
        let got = hl.highlight("x.nim", &["proc main() # note"]);
        assert_eq!(got[0][0].kind, Kind::Keyword);
        assert_eq!(got[0][1].kind, Kind::Comment);
    }

    #[test]
    fn there_are_no_tables_to_register_once_the_scanner_is_gone() {
        let mut hl = Highlighters::with_fallback(EverythingIsAComment);
        assert!(hl.languages().is_none());
    }

    #[test]
    fn the_fallback_itself_is_replaceable() {
        // An extension that wants to own every language it was not asked about.
        let mut hl = Highlighters::with_fallback(EverythingIsAComment);
        hl.route(&["md"], Markdown);
        assert_eq!(
            hl.highlight("whatever.xyz", &["hello"])[0][0].kind,
            Kind::Comment
        );
        assert_eq!(hl.highlight("r.md", &["# h"])[0][0].kind, Kind::Heading);
    }

    #[test]
    fn a_hash_past_three_columns_is_not_a_heading() {
        // CommonMark's rule, and the bug it exists to prevent: a block of shell
        // commands indented four spaces, with `# comments` trailing them, came
        // out as a wall of bold headings. Both passes share `heading_level`, so
        // this pins the token side and `markdown.rs` pins the block side.
        assert_eq!(heading_level("# one"), Some(1));
        assert_eq!(heading_level("###### six"), Some(6));
        assert_eq!(heading_level("   # three columns"), Some(1));
        assert_eq!(heading_level("    # four columns"), None);
        assert_eq!(heading_level("\t# a tab is four"), None);
        assert_eq!(heading_level("####### seven hashes"), None);
        assert_eq!(heading_level("#no space"), None);

        let hl = Highlighters::builtin();
        let indented = "    ./check.sh        # everything headless";
        assert!(
            hl.highlight("a.md", &[indented])[0]
                .iter()
                .all(|t| t.kind != Kind::Heading),
            "an indented command with a trailing comment was highlighted as a heading"
        );
    }

    #[test]
    fn markdown_is_routed_away_from_the_scanner_by_default() {
        let hl = Highlighters::builtin();
        let got = hl.highlight("README.md", &["# Title"]);
        assert_eq!(
            got[0],
            vec![Token {
                start: 0,
                end: 7,
                kind: Kind::Heading
            }]
        );
    }

    // --------------------------------------------------------- markdown

    fn md(lines: &[&str]) -> Vec<Vec<(Kind, String)>> {
        Markdown
            .highlight("r.md", lines)
            .iter()
            .zip(lines)
            .map(|(toks, line)| {
                toks.iter()
                    .map(|t| (t.kind, line[t.range()].to_string()))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn markdown_colours_structure_not_keywords() {
        let got = md(&[
            "## Building",
            "",
            "Run `check.sh` before **every** commit, see [docs](x.md).",
            "- a bullet",
        ]);
        assert_eq!(got[0], vec![(Kind::Heading, "## Building".into())]);
        assert!(got[1].is_empty());
        assert_eq!(
            got[2],
            vec![
                (Kind::Str, "`check.sh`".into()),
                (Kind::Strong, "**every**".into()),
                (Kind::Link, "[docs](x.md)".into()),
            ]
        );
        assert_eq!(got[3], vec![(Kind::Keyword, "- ".into())]);
    }

    #[test]
    fn a_fenced_block_survives_starting_mid_hunk() {
        // The common diff shape: the fence opened in a line the hunk shows, and
        // the language inside it is not markdown at all.
        let got = md(&["```rust", "let x = **not emphasis**;", "```", "*after*"]);
        assert_eq!(got[0][0].0, Kind::Str);
        assert_eq!(
            got[1],
            vec![(Kind::Str, "let x = **not emphasis**;".into())]
        );
        assert_eq!(got[2][0].0, Kind::Str);
        assert_eq!(got[3], vec![(Kind::Emphasis, "*after*".into())]);
    }

    #[test]
    fn an_unclosed_delimiter_is_left_as_text() {
        // A hunk boundary cuts constructs in half; guessing is worse than not.
        let got = md(&["a * b * c", "an unclosed `code", "2 * 3 = 6"]);
        assert_eq!(got[0], vec![(Kind::Emphasis, "* b *".into())]);
        assert!(got[1].is_empty(), "{:?}", got[1]);
        assert!(got[2].is_empty(), "{:?}", got[2]);
    }

    #[test]
    fn markdown_tokens_are_ordered_and_disjoint() {
        let lines = [
            "# `code` in a heading",
            "> quoted **bold** text",
            "1. numbered *item* with `code` and [link](url)",
            "---",
            "Setext",
            "======",
        ];
        for (toks, line) in Markdown.highlight("r.md", &lines).iter().zip(lines) {
            assert!(toks.windows(2).all(|w| w[0].end <= w[1].start), "{toks:?}");
            for t in toks {
                assert!(
                    t.start < t.end && t.end as usize <= line.len(),
                    "{t:?} in {line:?}"
                );
                assert!(
                    line.is_char_boundary(t.start as usize)
                        && line.is_char_boundary(t.end as usize)
                );
            }
        }
    }

    #[test]
    fn markdown_handles_multi_byte_prose() {
        let got = md(&["caf\u{e9} **cr\u{e8}me** \u{1f600} `caf\u{e9}`"]);
        assert_eq!(got[0][0], (Kind::Strong, "**cr\u{e8}me**".into()));
        assert_eq!(got[0][1], (Kind::Str, "`caf\u{e9}`".into()));
    }

    #[test]
    fn the_first_of_several_bytes_is_found_wherever_it_is() {
        // Every offset in and past a group of eight, among the neighbours a
        // borrow could be mistaken for, and among bytes above ASCII.
        for filler in [b'a', b'"' - 1, b'"' + 1, 0, 0x80, 0xa2, 0xff] {
            for len in 0..20 {
                let blank = vec![filler; len];
                assert_eq!(find_any(&blank, 0, *b"\"\\"), len);
                for hit in 0..len {
                    let mut b = blank.clone();
                    b[hit..].fill(b'"');
                    b[len - 1] = b'\\';
                    for from in 0..=len {
                        let want = from.max(hit);
                        assert_eq!(find_any(&b, from, *b"\"\\"), want, "{b:?} from {from}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_keyword_is_found_and_its_near_misses_are_not() {
        for (ext, syn) in &builtin_languages().by_ext {
            for word in &syn.keywords {
                assert!(syn.words.contains(word.as_bytes()), "{ext}: {word}");
            }
        }
        // Every length that packs a different way, and one too long to pack.
        let words: Vec<String> = (1..=18)
            .map(|n| "abcdefghijklmnopqr"[..n].to_string())
            .collect();
        let set = Words::new(&words);
        for word in &words {
            assert!(set.contains(word.as_bytes()), "{word}");
            for at in 0..word.len() {
                let mut near = word.clone().into_bytes();
                near[at] = b'_';
                assert!(!set.contains(&near), "{word}, byte {at}");
            }
        }
        assert!(!set.contains(b"abcdefghijklmnopqrs"));
        assert!(!Words::default().contains(b"a"));
    }

    #[test]
    fn tables_cover_the_extensions_we_claim() {
        let lexer = Lexer::builtin();
        for ext in [
            "rs", "go", "py", "java", "kt", "swift", "ts", "tsx", "js", "c", "h", "cpp", "zig",
            "lua", "sh", "yaml", "yml", "toml", "json", "css", "sql", "html",
        ] {
            assert!(
                lexer.languages.for_path(&format!("f.{ext}")).is_some(),
                "{ext}"
            );
        }
    }
}
