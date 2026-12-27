//! Getting data out of a real repository.
//!
//! `core` is pure and does no I/O; this crate is the layer that actually talks
//! to git. Today it shells out to the `git` binary for everything. Reads will
//! move to `gix` later for speed — see AGENTS.md — but writes stay here
//! permanently, because shelling out is what gets hooks, credential helpers and
//! `.gitconfig` semantics exactly right.
//!
//! # One surface: [`Repo`]
//!
//! Free functions grew here first because there was nothing to hide behind.
//! Now every read goes through the [`Repo`] trait, held as a shared
//! [`Handle`], and the binary-backed implementation is private: an
//! implementation may be this subprocess, gix later, or a test's fake, and no
//! caller can tell which ran. That is also what makes the reads swappable per
//! repository rather than per process — one handle each, opened once, kept for
//! the life of a client.
//!
//! Diff *assembly* is deliberately not on the trait. [`diff`] turns whatever
//! any implementation's `pairs` into `FileDiff`s through the configured
//! differ registry, and no `Repo` may substitute its own algorithm — see that
//! function for why.
//!
//! # Why this fetches file contents rather than a diff
//!
//! `git diff` will happily hand over a finished unified diff, and this crate
//! used to parse exactly that. It no longer does, because then *git* chooses the
//! algorithm and `gitten_core::differ` is decoration: a semantic or
//! language-aware differ could never be reached, and rule 1 says a built-in may
//! not do anything an extension cannot.
//!
//! So acquisition is two lists of lines per changed file, and which lines
//! correspond is decided in `core` afterwards. `parse_unified_diff` stays for
//! reading `.diff` fixtures off disk, which is a different job.
//!
//! # Two processes, whatever the diff size
//!
//! `git diff --raw` names every changed path and both blob OIDs; `git cat-file
//! --batch` streams every one of those blobs in a single process. A `git show`
//! per file would be a process per file, which on a thousand-file diff is a
//! second of `fork` before any work happens.
//!
//! The OIDs are the reason to want it this way round anyway: a blob's content
//! never changes, so a diff keyed on the pair of them is cacheable forever.

pub mod programs;

use gitten_core::blob::{Blob, Pair as BlobPair, Side as BlobSide};
use gitten_core::branchlist::{Own, COMMITS_NAMED};
use gitten_core::checkouts::Uncommitted;
use gitten_core::differ::{Differs, Overrides};
use gitten_core::operation::{Operation, Side};
use gitten_core::refs::{
    Branch, HeadState, ReflogEntry, Remote, RemoteBranch, ResetMode, Stash, StashId, StashScope,
    Tag, Upstream,
};
use gitten_core::source::DiffSource;
use gitten_core::status::{
    Change, ConflictEntry, ConflictKind, Kind, PathBytes, StagedEntry, Status, Submodule,
    UnstagedEntry, UntrackedEntry,
};
use gitten_core::{parse_log, Commit, FileDiff};

/// The interactive-rebase plans, re-exported because they appear on the
/// [`Repo`] trait: an implementor should not need to know which crate
/// spelled them. [`TodoScript`] is git's file as bytes; [`Plan`] is the
/// editable model a todo UI holds, and the one that can carry a reworded
/// message down to the layer with a filesystem to put it in.
pub use gitten_core::rebase::{FixupKind, Plan, TodoScript};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

pub type Result<T> = std::result::Result<T, String>;

/// Must match `gitten_core::parse_log`.
const LOG_FORMAT: &str = "%H%x1f%h%x1f%P%x1f%an%x1f%at%x1f%s%x1e";

/// [`RAW`](Self::pairs)'s argument list, spelled in bytes for the side reads
/// whose pathspec is a raw name. Keep the two lists the same: one spell of
/// `--raw -z -M --abbrev=64 --no-ext-diff`, whatever calls it.
const RAW_B: [&[u8]; 5] = [b"--raw", b"-z", b"-M", b"--abbrev=64", b"--no-ext-diff"];

/// An OID of all zeros is git's "not in the object database", which on the new
/// side of a `git diff` means "look in the working tree".
///
/// Tested by shape rather than against a constant because the width is the
/// repository's hash length — 40 for SHA-1, 64 for SHA-256 — and `--raw`
/// abbreviates by default, so the same absence arrives as `0000000` or as forty
/// zeros depending on flags nobody should have to keep in sync with this.
fn is_null_oid(oid: &str) -> bool {
    !oid.is_empty() && oid.bytes().all(|b| b == b'0')
}

fn run(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = programs::command("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git {}: {}", args.join(" "), err.trim()));
    }
    Ok(out.stdout)
}

/// [`run`] for arguments that are names rather than text.
///
/// A branch name may carry bytes no UTF-8 string can hold, and handing git
/// their decoded near-misses would read somebody else's ref — the same
/// reason [`join_raw`] exists for paths. Same process shape, byte arguments.
fn run_bytes(repo: &Path, args: &[&[u8]]) -> Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    let out = programs::command("git")
        .arg("-C")
        .arg(repo)
        .args(args.iter().map(|a| std::ffi::OsStr::from_bytes(a)))
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        let err = args
            .iter()
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        return Err(format!(
            "git {err}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

/// [`run_bytes`] for the reads where a non-zero exit is itself an answer:
/// returns git's code plus stdout and stderr as bytes.
fn run_bytes_status(repo: &Path, args: &[&[u8]]) -> Result<(Option<i32>, Vec<u8>, Vec<u8>)> {
    use std::os::unix::ffi::OsStrExt;
    let out = programs::command("git")
        .arg("-C")
        .arg(repo)
        .args(args.iter().map(|a| std::ffi::OsStr::from_bytes(a)))
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    Ok((out.status.code(), out.stdout, out.stderr))
}

/// The NUL-separated names of a `-z` listing, empty fields dropped, each
/// decoded lossily for display and for matching against the status rows.
fn nul_paths(out: &[u8]) -> impl Iterator<Item = String> + '_ {
    out.split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
}

/// [`run_bytes`] with one argument's worth of bytes riding **stdin**.
///
/// A patch is arbitrary text — newlines, quotes, whatever encoding the diff
/// carried — and argv is none of those things. The same transport
/// [`Binary::commit_via`] uses for commit messages, generalized: write the
/// payload, close the pipe (EOF is its end), and let git's exit status tell
/// the story. A write failure here — a child that quit before reading — is
/// reported through that status with better words than ours would be.
fn run_stdin(repo: &Path, args: &[&[u8]], input: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    let mut child = programs::command("git")
        .arg("-C")
        .arg(repo)
        .args(args.iter().map(|a| std::ffi::OsStr::from_bytes(a)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run git: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let _ = stdin.write_all(input);
    drop(stdin);
    let out = child
        .wait_with_output()
        .map_err(|e| format!("git {}: {e}", display_args(args)))?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            display_args(args),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// The arguments as a person reads them in an error line — flags and names,
/// never the stdin payload, which is prose's job to quote or not.
fn display_args(args: &[&[u8]]) -> String {
    args.iter()
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// [`run_bytes`] with environment set for the one process.
///
/// The rebase verbs are its only callers tonight, and for a reason worth
/// keeping rare: environment is process-wide state by another name, and the
/// one legitimate use here is pointing git's *editor* at something that
/// answers without a human — never at changing what git itself reads.
fn run_env(repo: &Path, args: &[&[u8]], env: &[(&str, &str)]) -> Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    let mut command = programs::command("git");
    command.arg("-C").arg(repo);
    for (key, value) in env {
        command.env(key, value);
    }
    let out = command
        .args(args.iter().map(|a| std::ffi::OsStr::from_bytes(a)))
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            display_args(args),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

/// Writes bytes to one freshly created temp file and names it.
///
/// Three properties, because these files carry commit subjects and messages
/// and live in a directory other users may be able to write:
///
/// **`create_new`** — the create fails if anything already sits at the
/// path, so a pre-planted file or symlink cannot be clobbered with a plan
/// it did not hold (CWE-377's classic shape); we simply pick another name.
///
/// **An unguessable name** — process id, clock nanoseconds and a sequence
/// counter together, so nobody can win the race by predicting where the
/// next plan will land.
///
/// **`0600`** — the owner reads it, and nobody else, whatever the umask or
/// the platform default for new files would have said.
///
/// The file exists only for the length of the rebase process; uniqueness
/// is per call rather than per process, because two rebases queued behind
/// each other on the job thread must not share a plan — and one rebase's
/// own reworded messages are one file each, for the same reason.
fn write_private_tmpfile(kind: &str, contents: Vec<u8>) -> Result<PathBuf> {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.subsec_nanos())
        .unwrap_or(0);
    for attempt in 0..4 {
        let mut at = std::env::temp_dir();
        at.push(format!(
            "gitten-{kind}-{}-{:x}-{:x}-{:x}",
            std::process::id(),
            nanos,
            attempt,
            SEQ.fetch_add(1, Ordering::Relaxed),
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&at)
        {
            Ok(file) => {
                // Private before the first byte lands, not after.
                file.set_permissions(std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| format!("could not lock down {}: {e}", at.display()))?;
                (&file)
                    .write_all(&contents)
                    .map_err(|e| format!("could not write {}: {e}", at.display()))?;
                return Ok(at);
            }
            // Somebody (or something) got there first: another name, not a
            // fight over theirs.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("could not create {}: {e}", at.display())),
        }
    }
    Err(format!(
        "could not create a private {kind} tempfile after four attempts"
    ))
}

/// A path as one shell word. Temp directories do not usually need the
/// quotes; a machine whose `$TMPDIR` has a space in it does, and quoting a
/// path that did not need it costs nothing.
///
/// The single-quote form cannot represent an embedded quote itself, so those
/// are spelled the standard way: close, an escaped literal quote, reopen.
fn shell_quote(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The repository's top level. `--raw` and `--porcelain` paths are relative to
/// it, while the `repo` a caller passes may be any subdirectory (the CLI default
/// is the cwd), so working-tree reads must join onto this, not onto `repo`.
fn top_level(repo: &Path) -> PathBuf {
    match run(repo, &["rev-parse", "--show-toplevel"]) {
        Ok(bytes) => {
            let s = String::from_utf8_lossy(&bytes);
            let trimmed = s.trim();
            if trimmed.is_empty() {
                repo.to_path_buf()
            } else {
                PathBuf::from(trimmed)
            }
        }
        Err(_) => repo.to_path_buf(),
    }
}

/// Joins a raw pathname onto the repository root, byte for byte.
///
/// Unix keeps pathnames as opaque bytes and macOS and Linux agree on that, so
/// the bytes go straight into an [`std::ffi::OsStr`] and through to the
/// filesystem. Decoding lossily first — the obvious `root.join(path.to_string_lossy())`
/// — stats a *different* file than git named whenever a name carries a byte
/// that is not UTF-8: the read misses, and the diff silently shows nothing
/// where somebody's file is. Display is the only place a decode belongs; this
/// is the addressing form.
fn join_raw(root: &Path, path: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    root.join(std::ffi::OsStr::from_bytes(path))
}

/// The byte budget of paths one bulk-write process is handed, counted after
/// the fixed head of its argv.
///
/// Bulk exists for the huge case — stage-all on a fresh tree — which is
/// exactly where a single argv overflows `E2BIG`. Past the budget the
/// remainder simply becomes the next process: rare, sequential, and invisible
/// next to the fork cost it saves.
const ARGV_BUDGET: usize = 100 * 1024;

/// The exclusive end of one process's worth of `paths`, starting at `at`.
///
/// Always at least one path — a single name larger than the budget still
/// travels, because progress beats deadlock — then every neighbour that fits
/// under [`ARGV_BUDGET`] beside it.
fn chunk_end(paths: &[&[u8]], at: usize) -> usize {
    let mut bytes = 0;
    let mut end = at;
    while end < paths.len() {
        bytes += paths[end].len();
        if end > at && bytes > ARGV_BUDGET {
            break;
        }
        end += 1;
    }
    end
}

// ------------------------------------------------------------------- the seam

/// One local branch's relation to each base it was measured against, in their
/// order: commits on the branch not on the base, and the other way round. And
/// its tip's commit time in unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchActivity {
    pub name: Vec<u8>,
    pub counts: Vec<(u32, u32)>,
    pub when: i64,
}

/// Parses what [`Repo::branch_activity`] asks for: NUL-separated fields per
/// line, the name, the time, then each base's `ahead behind`. A malformed line is skipped rather than failing the listing.
fn parse_branch_activity(raw: &[u8]) -> Vec<BranchActivity> {
    let read = |line: &[u8]| {
        let mut fields = line.split(|&b| b == 0);
        let name = fields.next().filter(|name| !name.is_empty())?;
        let when = String::from_utf8_lossy(fields.next()?)
            .trim()
            .parse()
            .ok()?;
        let counts = fields.map(|pair| {
            let pair = String::from_utf8_lossy(pair);
            let (ahead, behind) = pair.trim().split_once(' ')?;
            Some((ahead.parse().ok()?, behind.parse().ok()?))
        });
        Some(BranchActivity {
            name: name.to_vec(),
            when,
            counts: counts.collect::<Option<Vec<_>>>()?,
        })
    };
    raw.split(|&b| b == b'\n').filter_map(read).collect()
}

/// One repository, as everything behind a client sees it.
///
/// Reads only, for now — writes become verbs on this same trait when they
/// exist, which is the point of having it. Nothing here hands out a path or a
/// process, so an implementation can be this crate's subprocess, gix, or a
/// test's fake, and no frontend is ever the wiser.
///
/// Object-safe on purpose, and never generic over its implementation: callers
/// hold a [`Handle`] — a reference — so one opened repository serves every
/// view, reload and re-acquire a client makes without threading a concrete
/// type through all of them.
pub trait Repo: Send + Sync {
    /// The whole of one side of a file, as lines.
    ///
    /// The line-shaped reads answer "what changed"; this answers "what is
    /// there", which is what a viewer that draws the file as a document needs.
    /// A hunk is the wrong shape for that twice over: it is the middle of a
    /// document with everything around it missing, and a fence opened in one
    /// hunk and closed in another is not a fence at all.
    ///
    /// **Bounded before the body is read**, because the caller is a pane that
    /// cannot use a 400 MB file and reading one to find that out is the whole
    /// cost. A working-tree side is `stat`ed; an object-database side is asked
    /// its length with `cat-file -s` before the body is fetched. A refusal is
    /// an error and never an empty document: "too large" and "not there" are
    /// different sentences on screen.
    ///
    /// The default refuses, so an implementation that serves diffs and nothing
    /// else stays usable — a document pane is a second body, not a
    /// requirement of the trait.
    fn file_lines(&self, _source: &DiffSource, _path: &[u8], _cap: u64) -> Result<Vec<Arc<str>>> {
        Err(unserved("whole-file content"))
    }

    /// Commit history, newest first.
    ///
    /// `--topo-order` is not optional: lane assignment assumes it, and without
    /// it branches interleave and the graph is drawn wrong.
    fn log(&self, limit: usize) -> Result<Vec<Commit>>;

    /// The same history, streamed.
    ///
    /// The progressive log's door: the list draws off the first records while
    /// git is still emitting the tail, which is sound because lane assignment
    /// is prefix-stable (pinned in `core`). The default hands the whole log
    /// over as one already-complete batch — correct for an implementation
    /// that cannot stream, and costing it exactly the one [`Self::log`] it
    /// always paid. A caller that never drains the tail drops the stream,
    /// which takes the process with it.
    fn log_stream(&self, limit: usize) -> Result<LogStream> {
        Ok(LogStream::finished(self.log(limit)?))
    }

    /// Every changed file for `revspec`, as the two versions of its content.
    ///
    /// `revspec` is anything git accepts — `HEAD~50..HEAD`, a single sha,
    /// `main..feature`. Empty means the working tree against HEAD, with
    /// untracked files included; a revspec compares two commits, and neither
    /// has untracked files in it.
    fn pairs(&self, revspec: &str) -> Result<Vec<Pair>>;

    /// `HEAD`'s tree → the index: the staged side, for one path or the
    /// whole side.
    ///
    /// The path is raw bytes, matched byte for byte — a lossy decode here
    /// would rename somebody's file on the way to the answer. A rename
    /// record names either of its two paths. A repository with no commits
    /// yet is not a failure: the index reads against the empty tree, which
    /// is what every staged file on an unborn branch actually is.
    fn pairs_staged(&self, _path: Option<&[u8]>) -> Result<Vec<Pair>> {
        Err(unserved("the staged side"))
    }

    /// The index → the working tree: the unstaged side, for one path or the
    /// whole side. Untracked files are not here — they are in no tree and
    /// no index, and [`Self::pair_untracked`] is their door.
    fn pairs_unstaged(&self, _path: Option<&[u8]>) -> Result<Vec<Pair>> {
        Err(unserved("the unstaged side"))
    }

    /// One untracked file's contents, as a pair with nothing opposite it.
    ///
    /// `None` is an honest answer, not an error: an unreadable file — a
    /// broken symlink, a file deleted between the status read and this
    /// one — has no contents to show.
    fn pair_untracked(&self, _path: &[u8]) -> Result<Option<Pair>> {
        Err(unserved("the untracked file"))
    }

    /// The untracked files one stash parked, as pairs with nothing opposite
    /// them. `git stash push -u` keeps them in a third parent commit; a
    /// stash without one answers empty, which is the ordinary case.
    fn pairs_stash_untracked(&self, _commit: &str) -> Result<Vec<Pair>> {
        Err(unserved("a stash's untracked files"))
    }

    /// Both sides' bytes for one path — the read a viewer that draws content
    /// rather than lines asks for.
    ///
    /// The same sources [`Self::pairs_staged`] and its neighbours name, and
    /// the same raw reads underneath: a PNG's diff is a pair with no lines on
    /// either side, so the viewer that wants to *show* one has to ask for the
    /// bytes by name. `path` is raw bytes and it is required — the sources that
    /// name a whole tree (`Commit`, `Stash`, `Revspec`) answer for the one path
    /// asked about and not for an arbitrary first record.
    ///
    /// `cap` is the caller's limit in bytes, and it is enforced **before any
    /// body is read**: `cat-file --batch` reports each object's size in its
    /// header, so a file over the limit costs a stat-sized drain rather than a
    /// gigabyte in this process. A side over it comes back
    /// [`gitten_core::blob::Side::TooBig`] with the size, which is a different
    /// sentence from [`gitten_core::blob::Side::Absent`] and has to stay one.
    fn blob_pair(&self, _source: &DiffSource, _path: &[u8], _cap: u64) -> Result<BlobPair> {
        Err(unserved("a blob"))
    }

    /// One commit's whole message, subject and body. The log carries subjects
    /// alone, because a body on every row is a read nobody asked for.
    fn commit_message(&self, _sha: &str) -> Result<String> {
        Err(unserved("a commit's message"))
    }

    /// Commit history from a ref other than HEAD, newest first — a branch
    /// drilldown's read. Same [`Self::log`] rules: `--topo-order`, newest
    /// first, and the revspec is raw bytes, because branch names carry no
    /// encoding guarantee.
    fn log_at(&self, _revspec: &[u8], _limit: usize) -> Result<Vec<Commit>> {
        Err(unserved("a ref's log"))
    }

    /// The paths a merge of `theirs` into `ours` would conflict on, without
    /// touching the index or working tree (`git merge-tree --write-tree`).
    ///
    /// The default refuses rather than answering none: "no conflicts" from a
    /// backend that never looked is the one answer a pull preview must not
    /// give.
    fn merge_tree_conflicts(&self, _ours: &[u8], _theirs: &[u8]) -> Result<Vec<String>> {
        Err(unserved("a merge preview"))
    }

    /// The paths a revspec's diff touches, names only and no content
    /// (`git diff --name-only`). A rename is both of its paths. What a pull
    /// preview checks the working tree against: git refuses a merge, a
    /// fast-forward included, that would overwrite a file with local changes.
    fn changed_paths(&self, _revspec: &[u8]) -> Result<Vec<String>> {
        Err(unserved("changed paths"))
    }

    /// The working tree against HEAD and the index: staged, unstaged,
    /// untracked and conflicted, each list its own answer. See
    /// [`gitten_core::status`] for the model and why the four are separate.
    fn status(&self) -> Result<Status>;

    /// How much of the working tree is not committed: its files, its lines,
    /// and when the newest of them changed. Takes no lock, since the checkout
    /// asked about may be one an agent is writing to.
    fn uncommitted(&self) -> Result<Uncommitted> {
        Err(unserved("uncommitted totals"))
    }

    /// What is in the working tree and ignored, from its root: files, and
    /// directories ending in `/` where everything in one is.
    fn ignored(&self) -> Result<Vec<Vec<u8>>> {
        Err(unserved("ignored files"))
    }

    /// Which commit a standing rebase is on, of how many.
    fn rebase_steps(&self) -> Option<(u32, u32)> {
        None
    }

    /// The branch a rebase stopped here is moving. HEAD is detached until it
    /// ends, so a listing says only a sha.
    fn rebased_branch(&self) -> Option<Vec<u8>> {
        None
    }

    /// The local branches, most recently committed first; the checked-out
    /// branch first of all — plus HEAD's position and each branch's upstream
    /// counts. See [`gitten_core::refs`] for the model.
    fn branches(&self) -> Result<Vec<Branch>> {
        Err(unserved("branches"))
    }

    /// Every local branch's `(ahead, behind)` against each of `bases` and its
    /// tip's commit time, from one `for-each-ref` run. The default answers empty so
    /// fakes that do not serve it keep compiling.
    fn branch_activity(&self, _bases: &[&[u8]]) -> Result<Vec<BranchActivity>> {
        Ok(Vec::new())
    }

    /// What `tip` holds that `base` does not have in any form: see
    /// [`gitten_core::branchlist::Own`].
    fn own(&self, _base: &[u8], _tip: &[u8]) -> Result<Own> {
        Err(unserved("what a branch holds"))
    }

    /// The branches as the remotes hold them, as of the last fetch. See
    /// [`gitten_core::refs`].
    fn remote_branches(&self) -> Result<Vec<RemoteBranch>> {
        Err(unserved("remote branches"))
    }

    /// How far `tip` has moved from `base` and `base` from `tip`, as
    /// `(ahead, behind)`: commits on `tip` not on `base`, and the other way.
    /// Exact, one `rev-list --left-right --count`, however far apart.
    fn ahead_behind(&self, _base: &[u8], _tip: &[u8]) -> Result<(u32, u32)> {
        Err(unserved("ahead and behind"))
    }

    /// The branch `origin/HEAD` names (`main`), or the first remote's when
    /// there is no `origin`; `None` when no remote has the alias. A clone
    /// writes it, so it is the remote's own word for trunk.
    fn remote_head(&self) -> Result<Option<String>> {
        Err(unserved("the remote's HEAD"))
    }

    /// The local branches checked out in a **worktree other than this one** —
    /// the branches a checkout here would be refused for. A display garnish,
    /// so it is not fallible: a backend that cannot say (an old git, a
    /// missing one) answers empty, the same posture as an upstream's
    /// `(gone)` — the rows stay true, one word of honesty is lost.
    fn worktree_branches(&self) -> Vec<String> {
        Vec::new()
    }

    /// Every checkout of this repository, this one included, as porcelain reports it.
    ///
    /// The main worktree is always first — git's own ordering — so a caller
    /// that wants "the others" skips one row rather than comparing paths.
    fn worktrees(&self) -> Result<Vec<gitten_core::worktrees::Worktree>> {
        Err(unserved("worktrees"))
    }

    /// Checks out `base` into a new worktree at `path`: `git worktree add`.
    ///
    /// `base` names what the new checkout holds — a branch, a commit, any
    /// revspec — and `branch` names a *new* branch to create there instead
    /// of checking the base out detached. An empty base checks out HEAD's
    /// branch in the new tree, which git refuses when this tree already
    /// holds it — the refusal arrives in git's own words. Paths and revs
    /// ride argv as bytes; a path beginning with `-` is refused first.
    fn worktree_add(&self, _path: &[u8], _base: &[u8], _branch: Option<&[u8]>) -> Result<()> {
        Err(unserved("adding a worktree"))
    }

    /// Forgets the worktree at `path`: `git worktree remove`.
    ///
    /// A dirty tree or a lock refuses without `force` — git's own words —
    /// and a prunable entry removes the metadata. `force` is the second
    /// press's spelling, never the first's.
    fn worktree_remove(&self, _path: &[u8], _force: bool) -> Result<()> {
        Err(unserved("removing a worktree"))
    }

    /// Where `HEAD` points — a branch, or a commit it detached onto, or
    /// nothing at all in a repository with no commits yet. Detached is a
    /// state here and never an error; see [`HeadState`].
    fn head(&self) -> Result<HeadState> {
        Err(unserved("HEAD"))
    }

    /// The stash stack, newest first.
    fn stashes(&self) -> Result<Vec<Stash>> {
        Err(unserved("stashes"))
    }

    /// The remotes this repository knows by name, with their URLs.
    fn remotes(&self) -> Result<Vec<Remote>> {
        Err(unserved("remotes"))
    }

    /// The tags, each resolved to the commit it names.
    fn tags(&self) -> Result<Vec<Tag>> {
        Err(unserved("tags"))
    }

    /// Where HEAD has been: up to `limit` entries, newest first. Zero asks
    /// for none.
    fn reflog(&self, _limit: usize) -> Result<Vec<ReflogEntry>> {
        Err(unserved("the reflog"))
    }

    // --------------------------------------------------------------- the verbs

    /// Stages one path: `git add --`.
    ///
    /// One word for everything the working tree can be doing to a file —
    /// untracked, modified, deleted — because that is git's own answer: `add`
    /// records a path's current state in the index whatever state it is. The
    /// path is bytes, exactly as [`status`](Self::status) named it.
    fn stage(&self, _path: &[u8]) -> Result<()> {
        Err(unserved("staging"))
    }

    /// Unstages one path: `git reset` against HEAD.
    ///
    /// The change returns to wherever it came from — a staged modification
    /// back to unstaged, a newly added file back to untracked — and the
    /// working tree is never touched. Nothing staged for the path is not an
    /// error: git answers a no-op, and so does this.
    fn unstage(&self, _path: &[u8]) -> Result<()> {
        Err(unserved("unstaging"))
    }

    /// Checks out one path's working-tree state away —
    /// `git checkout -- <path>`.
    ///
    /// The destructive half of staging's opposite: the working tree returns
    /// to whatever the *index* holds, which is why a staged modification
    /// survives and an unstaged one does not. Nothing staged is touched, so
    /// this is one verb short of lazygit's whole-file discard — unstage first
    /// when the index has to lose it too. Bytes throughout, exactly as
    /// [`status`](Self::status) named the path.
    fn discard(&self, _path: &[u8]) -> Result<()> {
        Err(unserved("discarding"))
    }

    /// Restores one path to the version a commit holds —
    /// `git checkout <sha> -- <path>`, worktree and index together.
    ///
    /// [`discard`](Self::discard)'s older sibling: same mechanics, an
    /// older source. The sha rides argv as bytes behind [`refuse_dashes`],
    /// the path behind the `--` that stops a leading dash reading as a
    /// flag — the two guards face opposite directions and both stand.
    /// Worktree and index both move, which is git's semantic and is said
    /// as such wherever this is offered: staged work on this path is
    /// replaced, not kept.
    fn checkout_file_from(&self, _sha: &[u8], _path: &[u8]) -> Result<()> {
        Err(unserved("checking out a file from a commit"))
    }

    /// Deletes one untracked file from the working tree.
    ///
    /// A separate word and not a branch of [`discard`](Self::discard)
    /// because it is a different destruction with no git plumbing behind it:
    /// an untracked file is in no commit and no index, so there is nothing
    /// to check out — the file simply stops existing. The caller knows which
    /// kind it holds from [`status`](Self::status) and aims accordingly;
    /// folding both under one name would hide "this press deletes the file"
    /// inside a verb whose usual mechanics are reversible.
    fn remove_untracked(&self, _path: &[u8]) -> Result<()> {
        Err(unserved("untracked removal"))
    }

    /// Appends one path to the repository's root `.gitignore`, creating the
    /// file when it does not exist.
    ///
    /// The line is anchored (`/name`) so it matches from the root rather
    /// than at any depth, escaped where git would otherwise read pattern
    /// syntax into it, and written only once — ignoring twice leaves the
    /// file byte-identical. A name holding a line break is refused in
    /// words rather than answered with a pattern that cannot match
    /// anything. Nothing else happens here: the entry stays on disk,
    /// untracked but now ignored, and disappears from
    /// [`status`](Self::status)'s untracked list on the next read because
    /// git stops listing ignored files on its own.
    fn ignore(&self, _path: &[u8]) -> Result<()> {
        Err(unserved("ignoring"))
    }

    /// Stages every path in one call.
    ///
    /// Bulk spelling of [`stage`](Self::stage), for the stage-everything
    /// command: the binary-backed implementation answers it with `add`
    /// processes over the whole list instead of one process per path, and a
    /// backend that does not need the distinction gets the loop free through
    /// this default. Empty is a quiet no-op.
    fn stage_many(&self, paths: &[&[u8]]) -> Result<()> {
        for path in paths {
            self.stage(path)?;
        }
        Ok(())
    }

    /// Unstages every path in one call — the bulk spelling of
    /// [`unstage`](Self::unstage), on the same terms as
    /// [`stage_many`](Self::stage_many).
    fn unstage_many(&self, paths: &[&[u8]]) -> Result<()> {
        for path in paths {
            self.unstage(path)?;
        }
        Ok(())
    }

    /// Stages exactly what `patch` describes onto the index:
    /// `git apply --cached`.
    ///
    /// The patch arrives as bytes and rides **stdin**, never argv — a patch
    /// is arbitrary text with its own newlines, quoting rules and encodings,
    /// which is argv's idea of nothing. Synthesis lives in
    /// [`gitten_core::patch`](gitten_core::patch); this verb only aims the
    /// result, so whatever produced it — built-in hunks, an extension's
    /// selection, a patch pasted by hand — goes through the same door.
    ///
    /// An empty patch is refused here rather than spawned: git would answer
    /// it with a usage error that says nothing about why nothing happened.
    /// A patch whose context has drifted — the usual case being an index
    /// that moved since the diff was drawn — fails with git's own sentence,
    /// verbatim, because "patch does not apply" is advice only the person
    /// holding both sides can act on.
    ///
    /// A patch of pure additions — staging a brand-new file hunk-wise — is
    /// not served: `git apply --cached` creates the entry only from a patch
    /// carrying its file mode, and the line model does not carry one. The
    /// caller that knows it is looking at an untracked file refuses before
    /// here; the backend's own answer to such a patch is git's, and it says
    /// the missing side plainly. Whole-file staging of untracked work stays
    /// with [`stage`](Self::stage), which takes the mode from disk.
    fn stage_patch(&self, _patch: &[u8]) -> Result<()> {
        Err(unserved("patch staging"))
    }

    /// Removes exactly what `patch` describes from the index:
    /// `git apply --cached --reverse`.
    ///
    /// Unstaging at hunk granularity is the same text run backwards against
    /// the same target — the index — so it shares
    /// [`stage_patch`](Self::stage_patch)'s transport, refusals and honesty
    /// about drifted context. The working tree is never touched.
    fn unstage_patch(&self, _patch: &[u8]) -> Result<()> {
        Err(unserved("patch unstaging"))
    }

    /// Removes exactly what `patch` describes from the working tree:
    /// `git apply --reverse` without `--cached`.
    ///
    /// DESTRUCTIVE — the discarded lines end nowhere recoverable unless a
    /// copy sits staged or committed elsewhere, which is why callers confirm
    /// before this job is ever built. The index is not touched, so work
    /// staged earlier survives: discarding aims at the working tree and says
    /// so, the same line [`discard`](Self::discard) holds for whole files.
    fn discard_patch(&self, _patch: &[u8]) -> Result<()> {
        Err(unserved("patch discarding"))
    }

    /// Writes exactly what `patch` describes into the working tree:
    /// `git apply` without `--cached` and without `--reverse`.
    ///
    /// The fourth corner the other three patch verbs leave open: stage and
    /// unstage aim at the index, discard runs the worktree backwards, and
    /// this one runs it forwards — what a patch picked from anywhere lands
    /// through. The index is not touched, so staged work stands still while
    /// the worktree takes the patch; context that drifted since the patch
    /// was built fails with git's own sentence, verbatim, because "patch
    /// does not apply" is advice only the person holding both sides can
    /// act on. The same stdin transport as its siblings, for the same
    /// reason: a patch is arbitrary text and never argv.
    fn apply_patch(&self, _patch: &[u8]) -> Result<()> {
        Err(unserved("patch applying"))
    }

    /// The files one commit touched, in the order git names them: each
    /// entry is the status letter git's own `diff-tree` reports (`A`, `M`,
    /// `D`, `R` with the similarity score, `T` for a type change) beside
    /// the path as the reader will see it. Renames report the new path —
    /// the name the worktree holds now — with the old one folded into the
    /// status letter's score, because a verb aims at what exists.
    ///
    /// `git diff-tree --no-commit-id --name-status -r -z`, so raw-byte
    /// paths survive whole and empty commits answer empty rather than
    /// erroring: a commit that changed nothing has no files, which is a
    /// fact and not a failure. `-M` so a rename reports once, under its
    /// new name, rather than as a delete plus an add that no verb could
    /// aim at together. The sha rides argv as bytes and passes
    /// [`refuse_dashes`] first, like every other rev that travels there.
    fn commit_files(&self, _sha: &[u8]) -> Result<Vec<(char, Vec<u8>)>> {
        Err(unserved("a commit's files"))
    }

    /// The blob OID the index holds for one path — the stage-0 entry — or
    /// `None` when the index has no entry under that name. The write-time
    /// half of partial staging's staleness contract: a patch is built
    /// against a read, and this is how the write checks the read still
    /// holds before `git apply` aims it anywhere.
    fn index_blob_oid(&self, _path: &[u8]) -> Result<Option<String>> {
        Err(unserved("the index's blob"))
    }

    /// The blob OID `HEAD`'s tree holds for one path, under the same
    /// contract as [`Self::index_blob_oid`]. An unborn HEAD, and a path
    /// HEAD never carried, answer `None` — which is exactly the identity a
    /// patch built against "nothing" revalidates against.
    fn head_blob_oid(&self, _path: &[u8]) -> Result<Option<String>> {
        Err(unserved("HEAD's blob"))
    }

    /// Commits what the index holds with `message`, returning the new
    /// commit's OID.
    ///
    /// Hooks run, untouched — that is WHY this shells out rather than writing
    /// an object through a library. An empty or whitespace-only message is
    /// refused here, because git's own answer to one ("nothing to commit")
    /// names the wrong failure.
    fn commit(&self, _message: &str) -> Result<String> {
        Err(unserved("committing"))
    }

    /// Commits what the index holds as a fixup for `sha`, returning the new
    /// commit's OID — `git commit --fixup[=amend:|=reword:]<sha>`, so the
    /// message is git's marker, never a prompt. `--fixup` never opens an
    /// editor, which is why this rides [`run_bytes`] instead of the
    /// message-piping road [`commit`](Self::commit) takes. The sha rides
    /// argv as bytes behind [`refuse_dashes`], like every other rev that
    /// travels there.
    fn commit_fixup(&self, _sha: &[u8], _kind: FixupKind) -> Result<String> {
        Err(unserved("a fixup commit"))
    }

    /// Moves HEAD onto the named local branch: `git checkout -q`.
    ///
    /// The name travels as bytes and lands in argv as bytes — the same
    /// discipline as every verb above, so the branch checked out is the one
    /// [`branches`](Self::branches) named. A working tree whose changes would
    /// be lost is git's refusal, not ours: its own sentence comes back
    /// verbatim, because "commit your changes or stash them" is advice only
    /// the person reading it can act on.
    ///
    /// Deliberately **not** spelled behind `--`. Everything after that
    /// separator is a *pathspec*, and `git checkout -q -- main` would quietly
    /// restore paths matching `main` instead of moving HEAD — the one way
    /// this verb could run while doing nothing it said. What makes the bare
    /// form safe instead is a check here, not a property of refnames: git's
    /// *porcelain* refuses to create refs beginning with `-`, but its
    /// plumbing does not (`git update-ref refs/heads/--detach HEAD`
    /// succeeds on any repository), and a name like that handed to argv
    /// arrives as a **flag** — `git checkout -q --detach` detaches HEAD
    /// rather than checking out a branch somebody spelled. Names beginning
    /// with `-` are refused before the process runs; see [`refuse_dashes`].
    fn checkout(&self, _name: &[u8]) -> Result<()> {
        Err(unserved("checkout"))
    }

    /// Creates a local branch at `start`, or at HEAD when `start` is `None`.
    ///
    /// Creating never checks anything out — HEAD stays where it was, which is
    /// what makes this safe to offer beside [`checkout`](Self::checkout)
    /// without a confirmation dance between them. Only emptiness is refused
    /// here (`git branch ""` answers "not a valid branch name", which is
    /// true but says nothing a panel can repeat); every other rule of
    /// ref spelling is git's, and its error comes back quoted.
    fn create_branch(&self, _name: &[u8], _start: Option<&[u8]>) -> Result<()> {
        Err(unserved("branch creation"))
    }

    /// Deletes a local branch — merged work only, unless `force`.
    ///
    /// `-d` is git's own safety: a branch holding commits nowhere else is
    /// refused in words ("not fully merged") that come back verbatim, and
    /// `force` is the reader's explicit answer to exactly that sentence.
    /// Deleting the checked-out branch is likewise git's refusal, taken as
    /// the truth rather than re-implemented ahead of the call.
    fn delete_branch(&self, _name: &[u8], _force: bool) -> Result<()> {
        Err(unserved("branch deletion"))
    }

    /// Renames a local branch.
    ///
    /// Git's `-m` moves the ref, its configuration and its upstream link
    /// together, which is several facts a hand-rolled delete-plus-create
    /// would drop. The new name gets the same emptiness check as
    /// [`create_branch`](Self::create_branch); everything else is git's.
    fn rename_branch(&self, _from: &[u8], _to: &[u8]) -> Result<()> {
        Err(unserved("branch rename"))
    }

    /// Parks the tracked changes of the working tree on the stash stack —
    /// `git stash push` — returning the new entry's index, which is always
    /// `0`: a push puts its entry at the top.
    ///
    /// `message` names the entry; without one git writes its own `WIP on …`.
    /// Untracked files are deliberately out tonight: plain `push`, no `-u`,
    /// because parking *tracked* work is the verb the files pane asks for and
    /// `-u` quietly widens what a keypress takes away. It arrives when
    /// something asks for it by name.
    fn stash_push(&self, _message: Option<&str>) -> Result<usize> {
        Err(unserved("stashing"))
    }

    /// Restores stash `index` into the working tree, keeping the entry on the
    /// stack.
    fn stash_apply(&self, _index: usize) -> Result<()> {
        Err(unserved("applying a stash"))
    }

    /// Restores stash `index` into the working tree and drops the entry —
    /// but only when the restore was clean, which git itself decides: on a
    /// conflict it refuses, keeps the entry and says so, and those are its
    /// words surfaced verbatim, not ours. Nothing here drops as a separate
    /// step, so nothing here can lose a stash whose apply half failed.
    fn stash_pop(&self, _index: usize) -> Result<()> {
        Err(unserved("popping a stash"))
    }

    /// Deletes stash `index` off the stack. Destructive and final — the
    /// entry's commits survive in the object database until they age out,
    /// but no ref names them any more. Every index after it shifts down one,
    /// which is why callers re-read [`Self::stashes`] rather than holding
    /// positions across any of these verbs.
    fn stash_drop(&self, _index: usize) -> Result<()> {
        Err(unserved("dropping a stash"))
    }

    /// Parks a *chosen part* of the working tree — [`StashScope`] says which,
    /// and just as bindingly which part must be left exactly where it is.
    ///
    /// [`Self::stash_push`] is this with [`StashScope::Tracked`], kept as its
    /// own verb because it is the one a bare "stash" means and every client
    /// already asks for it by that name.
    ///
    /// The same "did the stack move" test as the plain push, and one more
    /// thing said when it moved *and* git failed: `--staged` writes its entry
    /// before it tries to take the change back out of the index, and a path
    /// with changes on both sides is a reversal git cannot perform. The entry
    /// stands, nothing was taken away, and both halves of that reach the
    /// reader — the alternative is dropping a stash git just made, which is
    /// the one thing this family may never do behind somebody's back.
    fn stash_push_scoped(&self, _message: Option<&str>, _scope: &StashScope) -> Result<usize> {
        Err(unserved("stashing"))
    }

    /// [`Self::stash_apply`], aimed by the entry's own commit instead of by a
    /// position that renumbers.
    ///
    /// The resolution happens here, against a stack read immediately before
    /// the write, which is the whole difference: a push or a drop between the
    /// keypress and the queue's turn moves the entry, and the number captured
    /// at the keypress then names somebody else's work. See
    /// [`StashId`](gitten_core::refs::StashId) for the rule, and
    /// [`StashAt`](gitten_core::refs::StashAt) for the two answers that are
    /// refusals rather than positions.
    fn stash_apply_id(&self, _id: &StashId) -> Result<()> {
        Err(unserved("applying a stash"))
    }

    /// [`Self::stash_pop`], aimed by commit — see [`Self::stash_apply_id`].
    /// A conflicted restore is git's own refusal with the entry kept, which
    /// is why nothing here drops as a separate step.
    fn stash_pop_id(&self, _id: &StashId) -> Result<()> {
        Err(unserved("popping a stash"))
    }

    /// [`Self::stash_drop`], aimed by commit — see [`Self::stash_apply_id`].
    /// The verb this identity matters most for: a drop aimed at a stale
    /// number destroys work nobody chose.
    fn stash_drop_id(&self, _id: &StashId) -> Result<()> {
        Err(unserved("dropping a stash"))
    }

    /// Gives a stash entry a new message, keeping its commit.
    ///
    /// **A rename re-files the entry at the top of the stack**, and that is
    /// git's shape rather than a choice: the stash is a reflog, `git stash
    /// store` appends, and no verb rewrites an entry's message in place. So
    /// the commit is stored again under the new message and the old entry is
    /// dropped — in that order, so the commit is named twice in the middle
    /// and never zero times.
    fn stash_rename(&self, _id: &StashId, _message: &str) -> Result<()> {
        Err(unserved("renaming a stash"))
    }

    /// Starts a branch from a stash entry: `git stash branch`.
    ///
    /// Three things in one verb, which is why it is git's and not a checkout
    /// plus an apply assembled here — the branch starts at the commit the
    /// stash was *made on*, the entry is applied with its index intact so
    /// what was staged is staged again, and the entry is dropped only if
    /// that apply was clean. A dirty tree that the checkout would overwrite
    /// is git's refusal, surfaced verbatim, with the stash untouched.
    fn stash_branch(&self, _id: &StashId, _name: &[u8]) -> Result<()> {
        Err(unserved("a branch from a stash"))
    }

    /// Moves the branch HEAD names onto `target` — `git reset -q --<mode>`.
    ///
    /// The mode says how much follows the pointer: [`ResetMode::Soft`] moves
    /// the branch alone, [`ResetMode::Mixed`] takes the index with it, and
    /// [`ResetMode::Hard`] sweeps the working tree too, which is why that one
    /// strength is the caller's to confirm before this is ever reached — the
    /// trait runs what it was asked for and asks nothing itself. Soft and
    /// mixed destroy nothing: every abandoned commit stays reachable through
    /// the reflog.
    ///
    /// `target` is a revspec in git's own language — a sha from
    /// [`log`](Self::log), `HEAD~1`, a branch name — and rides argv guarded
    /// by [`refuse_dashes`] like every name-shaped word here, because a rev
    /// never begins with `-` any more than a refname does.
    fn reset(&self, _mode: ResetMode, _target: &[u8]) -> Result<()> {
        Err(unserved("resetting"))
    }

    /// Undoes one commit by applying its inverse — `git revert --no-edit`.
    ///
    /// History grows; nothing moves. A new commit lands on HEAD carrying the
    /// opposite of `commit`'s change, so this needs no confirmation anywhere:
    /// dropping the result undoes the undo. A commit whose inverse does not
    /// apply cleanly (it touches lines later commits rewrote) refuses, leaves
    /// the conflict in the working tree where a human resolves it, and its
    /// refusal comes back verbatim — "your local changes would be
    /// overwritten" or git's conflict summary, never a paraphrase, because
    /// which paths conflicted is the useful half of the sentence.
    fn revert(&self, _commit: &[u8]) -> Result<()> {
        Err(unserved("reverting"))
    }

    /// Rewrites HEAD to hold the same tree plus whatever the index has now,
    /// under `message`, returning the replacement commit's OID.
    ///
    /// `git commit --amend` over the same stdin transport
    /// [`commit`](Self::commit) uses, so hooks run exactly as they would for
    /// a fresh commit and the message arrives byte-for-byte. An empty
    /// message is refused on the same terms as [`commit`](Self::commit); an
    /// unborn branch is refused *before any process runs*, because there is
    /// nothing yet to amend and git's own answer to it ("bad default
    /// revision") names nothing a person can act on.
    ///
    /// Amending a commit some remote already holds rewrites shared history —
    /// the next push will refuse it until forced. Nothing here tracks push
    /// state, so that decision stays entirely the caller's tonight; the
    /// guard arrives when the ahead/behind read can be asked honestly.
    fn amend(&self, _message: &str) -> Result<String> {
        Err(unserved("amending"))
    }

    /// Rewrites HEAD keeping tree, message, author and date exactly as
    /// they are — `git commit --amend --no-edit -q` — returning the
    /// replacement commit's OID.
    ///
    /// The verb a graft ends with: the worktree was already aimed at the
    /// commit being rewritten (detached), the patch applied and staged, so
    /// what remains is to fold it in without touching a word of the
    /// message. `--no-edit` is load-bearing — without it git opens an
    /// editor, or with one configured silently rewords — and there is no
    /// `--only` here because the staged patch is exactly what must land.
    /// An unborn branch is refused before any process runs, like
    /// [`amend`](Self::amend)'s own guard.
    fn amend_no_edit(&self) -> Result<String> {
        Err(unserved("amending without rewording"))
    }

    /// Whether folding the current index into `sha` would leave it empty —
    /// the staged tree byte-identical to the commit's first-parent tree.
    /// The graft's guard against amending a commit into nothing: lifting a
    /// commit's only change does not rewrite it, it deletes it, and the
    /// drop door owns that. Compared as trees, not as patches, so a commit
    /// that changed two files and loses one still stands.
    fn graft_empties(&self, _sha: &[u8]) -> Result<bool> {
        Err(unserved("an emptiness check"))
    }

    /// Resets HEAD's author to the current user —
    /// `git commit --amend --no-edit --reset-author`. The tree and the
    /// message stand exactly still; only the authorship moves, which is
    /// what makes this the narrow sibling of [`amend`](Self::amend) rather
    /// than a second spelling of it. The standing tree is left alone —
    /// staged work stays staged and unstaged work stays unstaged, which
    /// takes git's `--only` and is the whole reason this is not spelled
    /// `amend` with an empty message: a bare `--amend` folds the index into
    /// the commit it rewrites, so a keypress meant to fix a name would
    /// quietly commit whatever happened to be staged. An unborn branch is
    /// refused before any process runs — there is no commit to re-author.
    /// HEAD only: a deeper commit's author is a rebase, and the todo UI for
    /// one is a later slice, so the caller aims this at HEAD and says so.
    fn reset_author(&self) -> Result<()> {
        Err(unserved("resetting the author"))
    }

    /// Replaces HEAD's message and nothing else —
    /// `git commit --amend --only --file=-`.
    ///
    /// The narrow sibling of [`amend`](Self::amend), and narrow on purpose:
    /// `--only` with no pathspec keeps the index exactly where it is, so a
    /// keypress that said *reword* cannot commit somebody's staged work in
    /// progress. Deeper than HEAD the same move is a rebase, and
    /// [`rebase_plan`](Self::rebase_plan) carries it.
    fn reword_head(&self, _message: &str) -> Result<()> {
        Err(unserved("rewording"))
    }

    /// Rewrites history by handing git a plan: `git rebase -i <upstream>`
    /// with the sequencer editor replaced by a command that installs
    /// [`script`](gitten_core::rebase::TodoScript).
    ///
    /// Interactive rebase is git's own machinery for rewriting a stretch of
    /// history — reorder, squash, fixup, drop, run shell commands between
    /// picks — and the *only* honest way to drive it is to let git keep that
    /// machinery and script the one human moment in it. Git generates its
    /// plan into `.git/rebase-merge/git-rebase-todo` and opens it with
    /// `$GIT_SEQUENCE_EDITOR <todo>`; this verb points that variable at
    /// `cp <our file>`, which overwrites git's plan with ours and exits 0.
    /// No editor runs, no reentry happens, hooks and `.gitconfig` behave as
    /// they would at a terminal — because it is one. (`GIT_EDITOR` is set to
    /// `true`: a `squash` opens it on a message git has already assembled,
    /// and accepting that text is what keeps git's own concatenation rule
    /// while nothing waits on a prompt.)
    ///
    /// The script travels through [`gitten_core::rebase`], which refuses
    /// anything that would need a *human* editor mid-rebase (`reword`,
    /// `edit`) before any process runs; a hung background job waiting on an
    /// invisible prompt is the failure this ordering exists to prevent.
    ///
    /// No autostash, deliberately: a dirty tree is git's refusal ("you have
    /// unstaged changes"), surfaced verbatim, because stashing work behind a
    /// keypress that said *rebase* hides exactly the state the reader should
    /// decide about. A conflict mid-rewrite exits nonzero with
    /// `.git/rebase-merge/` left standing — also verbatim — and the tree in
    /// whatever state git stopped it at; [`rebase_in_progress`](Self::rebase_in_progress)
    /// detects that state and [`rebase_abort`](Self::rebase_abort) undoes it,
    /// which keeps the human in charge of the one part of a rebase no client
    /// should automate.
    fn rebase_todo(&self, _upstream: &[u8], _script: &TodoScript) -> Result<()> {
        Err(unserved("interactive rebase"))
    }

    /// Rewrites history from an editable [`Plan`] — the same
    /// `git rebase -i` machinery as [`rebase_todo`](Self::rebase_todo), with
    /// the two things a plan carries that a bare script cannot.
    ///
    /// A **reworded** message is bytes somebody typed, and git's own
    /// `reword` would ask for them again through an editor nothing here can
    /// answer. So the plan's reword reaches git as a `pick` followed by an
    /// `exec` of `git commit --amend -F <file>`, the file being one private
    /// temp file per message, removed once the rebase is over. That is the
    /// whole reason this verb exists beside its sibling: the message needs a
    /// filesystem, and [`gitten_core::rebase`] has none.
    ///
    /// An **amendment** is the same trick without the file —
    /// `--reset-author` is the one today — which is what lets a commit
    /// deeper than HEAD be re-authored at all.
    ///
    /// Everything else is [`rebase_todo`](Self::rebase_todo)'s story
    /// verbatim, refusals included: an invalid plan refuses before any
    /// process runs, a dirty tree is git's own sentence, and a conflict or
    /// an `edit` stop leaves rebase state standing for the lifecycle to
    /// carry on from.
    fn rebase_plan(&self, _plan: &Plan) -> Result<()> {
        Err(unserved("interactive rebase"))
    }

    /// Moves the current branch onto `upstream`, replaying its own commits:
    /// plain `git rebase -q <upstream>`, no plan involved.
    ///
    /// The non-interactive sibling of [`rebase_todo`](Self::rebase_todo) on
    /// purpose — same refusals (a dirty tree is git's sentence), same
    /// conflict story (nonzero exit, state left standing, the human drives),
    /// no force anywhere: commits already pushed come back refused when the
    /// upstream has them, which is git deciding rather than us.
    fn rebase_onto(&self, _upstream: &[u8]) -> Result<()> {
        Err(unserved("rebasing"))
    }

    /// Replays everything after `base` onto `onto` —
    /// `git rebase --onto <onto> <base>`, git's own three-argument form
    /// with HEAD as the implicit third.
    ///
    /// `base` is **exclusive**: the commit marked stays where it is and its
    /// children are what move. That is what makes marking a base worth a
    /// key — it is the only way to say "not from where the branches
    /// diverged, from *here*" — and it is also the sharp edge, because a
    /// base that is not an ancestor of HEAD replays a range nobody meant.
    /// Both names are bytes and both pass [`refuse_dashes`] first.
    fn rebase_onto_base(&self, _onto: &[u8], _base: &[u8]) -> Result<()> {
        Err(unserved("rebasing onto a base"))
    }

    /// Throws the whole working tree away: `git reset --hard HEAD` and then
    /// `git clean -fd`.
    ///
    /// DESTRUCTIVE, and the most destructive verb in this trait — every
    /// uncommitted byte goes, tracked and untracked alike, with no stash and
    /// no reflog to walk back through. The caller confirms; nothing here
    /// does.
    ///
    /// Two deliberate limits. Ignored files **stay**: `clean` runs without
    /// `-x`, because a build directory is not somebody's work and deleting
    /// half an hour of compilation is not what the key said. And an unborn
    /// branch skips the reset — there is no HEAD to reset to — and cleans
    /// alone, rather than failing at the first process and leaving the
    /// second undone.
    fn nuke_worktree(&self) -> Result<()> {
        Err(unserved("nuking the working tree"))
    }

    /// Abandons an in-progress rebase and puts everything back:
    /// `git rebase --abort`. The branch, index and working tree return to
    /// where they were when it started — git's own guarantee, not ours.
    fn rebase_abort(&self) -> Result<()> {
        Err(unserved("aborting a rebase"))
    }

    /// Continues an in-progress rebase after a human has resolved whatever
    /// stopped it: `git rebase --continue`. Both editors are answered with
    /// `true` — the sequencer todo stands as git wrote it and commit messages
    /// keep their generated text — because continuing from a client means
    /// "carry on with what is here", never "open another window".
    fn rebase_continue(&self) -> Result<()> {
        Err(unserved("continuing a rebase"))
    }

    /// Whether a rebase is mid-flight right now, read from the repository's
    /// own state directories (`rebase-merge` / `rebase-apply`, resolved
    /// through `--git-path` so linked worktrees answer for themselves).
    ///
    /// An implementation that cannot see it answers `false` — the same
    /// posture as a read answering an empty list — and every verb here asks
    /// before it starts rather than trusting a stale answer.
    fn rebase_in_progress(&self) -> bool {
        false
    }

    /// Applies one commit onto the current branch as a new commit —
    /// `git cherry-pick <sha>`.
    ///
    /// History grows and nothing existing moves, which is why this takes no
    /// confirmation anywhere: dropping the copy undoes the pick, and the
    /// original stays exactly where it was. A conflict refuses with git's own
    /// summary verbatim and leaves its question standing in the working tree
    /// — unmerged paths in the index, `CHERRY_PICK_HEAD` on disk — which
    /// [`cherry_pick_in_progress`](Self::cherry_pick_in_progress) finds and
    /// [`cherry_pick_abort`](Self::cherry_pick_abort) undoes or
    /// [`cherry_pick_continue`](Self::cherry_pick_continue) drives onward.
    /// A pick already mid-flight refuses before any process runs: one index,
    /// one sequencer, and git's own answer to a second start names a state
    /// rather than the reason.
    fn cherry_pick(&self, _sha: &[u8]) -> Result<()> {
        Err(unserved("cherry-picking"))
    }

    /// Replays several commits onto the current branch in order — one
    /// `git cherry-pick` over the clipboard's shas, oldest first as the
    /// caller arranged them. One invocation rather than one per commit, so
    /// a conflict stops the sequence exactly where git stopped it and the
    /// lifecycle finds the whole remainder standing, not half a paste
    /// scattered across jobs. An empty list is refused here: git would read
    /// a bare `cherry-pick` as "continue the standing one", which is a
    /// different verb wearing this one's argv.
    fn cherry_pick_range(&self, _shas: &[Vec<u8>]) -> Result<()> {
        Err(unserved("cherry-picking a range"))
    }

    /// Abandons an in-progress cherry-pick and puts everything back:
    /// `git cherry-pick --abort`. The branch, index and working tree return
    /// to where they were when the pick started — git's own guarantee, not
    /// ours.
    fn cherry_pick_abort(&self) -> Result<()> {
        Err(unserved("aborting a cherry-pick"))
    }

    /// Continues an in-progress cherry-pick after a human has resolved
    /// whatever stopped it: `git cherry-pick --continue`, with the commit
    /// message editor answered by `true` — continuing from a client means
    /// "carry on with what is here", never "open another window". A further
    /// conflict comes back refused verbatim with the state still standing.
    fn cherry_pick_continue(&self) -> Result<()> {
        Err(unserved("continuing a cherry-pick"))
    }

    /// Whether a cherry-pick is mid-flight right now, read from the
    /// repository's own sequencing state — `CHERRY_PICK_HEAD` for a single
    /// stopped pick, the `sequencer` directory for a ranged one — resolved
    /// through `--git-path` so linked worktrees answer for themselves.
    ///
    /// The same posture as [`rebase_in_progress`](Self::rebase_in_progress):
    /// an implementation that cannot see it answers `false`, and every verb
    /// here asks before it starts rather than trusting a stale answer.
    fn cherry_pick_in_progress(&self) -> bool {
        false
    }

    /// Merges `target` into the current branch: `git merge --no-edit <target>`
    /// for a regular merge (fast-forward when git can take it), `git merge
    /// --squash --no-edit <target>` for the squash shape — the collision
    /// staged and nothing committed, which is why a squash has no
    /// [`merge_continue`](Self::merge_continue) to reach.
    ///
    /// No strategy choices, no message invention: git's own merge machinery
    /// and, when it stops, its own conflict question standing in the tree —
    /// which [`operation`](Self::operation) reports and only a human answers.
    /// An operation already standing refuses before any process runs.
    fn merge(&self, _target: &[u8], _squash: bool) -> Result<()> {
        Err(unserved("merging"))
    }

    /// Abandons an in-progress merge: `git merge --abort`. The tree and index
    /// return to where the merge found them — git's own guarantee.
    fn merge_abort(&self) -> Result<()> {
        Err(unserved("aborting a merge"))
    }

    /// Finishes an in-progress regular merge after the conflicts are
    /// resolved: `git merge --continue`, the message editor answered `true`.
    /// A squash merge leaves no merge state to continue, so nothing offers
    /// this for one; the commit a squash still needs is
    /// [`commit`](Self::commit)'s ordinary work.
    fn merge_continue(&self) -> Result<()> {
        Err(unserved("continuing a merge"))
    }

    /// Whether a merge is mid-flight right now — `MERGE_HEAD` on disk,
    /// resolved through `--git-path` so linked worktrees answer for
    /// themselves. The same posture as
    /// [`rebase_in_progress`](Self::rebase_in_progress).
    fn merge_in_progress(&self) -> bool {
        false
    }

    /// Steps over the commit a rebase stopped on: `git rebase --skip`. That
    /// commit's changes leave the branch — the one lifecycle answer that
    /// destroys work rather than restoring it, which is why only a rebase
    /// ever offers it.
    fn rebase_skip(&self) -> Result<()> {
        Err(unserved("skipping a rebase commit"))
    }

    /// Abandons an in-progress revert: `git revert --abort`.
    fn revert_abort(&self) -> Result<()> {
        Err(unserved("aborting a revert"))
    }

    /// Finishes an in-progress revert after conflicts are resolved:
    /// `git revert --continue`, the message editor answered `true`.
    fn revert_continue(&self) -> Result<()> {
        Err(unserved("continuing a revert"))
    }

    /// Whether a revert is mid-flight right now — `REVERT_HEAD` on disk,
    /// resolved through `--git-path`.
    fn revert_in_progress(&self) -> bool {
        false
    }

    /// The unmerged stages git still holds for one path, as `git ls-files
    /// -u` spells them: mode, object id and stage number. What a merging
    /// view reads to say *which kind* of conflict stands (a missing stage 2
    /// is a delete-by-us, and its hunk view is whole-file answers only), and
    /// what an undo restores the index from — the entries go back through
    /// `update-index --index-info` exactly as they were read.
    fn unmerged(&self, _path: &[u8]) -> Result<Vec<UnmergedStage>> {
        Err(unserved("reading a path's unmerged stages"))
    }

    /// The conflicted file itself: the working-tree bytes on disk, parsed
    /// into regions by [`gitten_core::conflict`]. A file that has left the
    /// working tree is an error naming that, not an empty parse — the
    /// caller's message can then say what actually happened.
    fn conflict_file(&self, _path: &[u8]) -> Result<gitten_core::conflict::ConflictFile> {
        Err(unserved("reading a conflicted file"))
    }

    /// Applies region answers to the conflicted file as it stands **now** —
    /// re-read, re-parsed and re-validated against `choices` before a byte
    /// is written — then stages it. Unchosen regions keep their markers, so
    /// a half-answered file stays unmerged in git's own eyes.
    fn resolve_hunks(
        &self,
        _path: &[u8],
        _choices: &[(usize, gitten_core::conflict::Answer)],
    ) -> Result<()> {
        Err(unserved("applying region answers"))
    }

    /// Puts a conflicted path back the way a snapshot found it — the undo
    /// of this session's region answers. `git checkout -m` recreates the
    /// conflict from the same inputs the merge read, with the conflict
    /// flags every reader agrees on; the snapshot's bytes go over it, so
    /// the worktree is byte-for-byte what the session answered from. Where
    /// no merge can be re-run, the captured stages go back by id through
    /// `update-index --index-info` — read from [`Repo::unmerged`] *before*
    /// the choice they undo, their object ids unchanged by any resolution.
    fn restore_conflict(
        &self,
        _path: &[u8],
        _bytes: Vec<u8>,
        _stages: &[UnmergedStage],
    ) -> Result<()> {
        Err(unserved("undoing region answers"))
    }

    /// Records one conflicted path as resolved, taking `side`'s answer.
    ///
    /// [`Side::Ours`]/[`Side::Theirs`]: `git checkout --ours|--theirs --` the
    /// path, then `git add` — and when that side's stage does not exist
    /// (ours of an added-by-them conflict, theirs of a deleted-by-them one),
    /// the side's answer *is* the deletion, so `git rm -f` records it.
    /// [`Side::Both`]: stage 2's bytes followed by stage 3's, one newline
    /// boundary between them, written and staged — a text-only answer git's
    /// stage read refuses on a binary path, which is the honest fallback.
    /// [`Side::Keep`]: `git add` alone, recording the working tree as it
    /// stands — including a deletion, which is what resolves a
    /// both-deleted conflict. Undo of a *recorded* resolution is not offered:
    /// `git add` collapsed the stages, and claiming an undo that cannot
    /// reconstruct them would be a lie.
    fn resolve(&self, _path: &[u8], _side: Side) -> Result<()> {
        Err(unserved("resolving a conflict"))
    }

    /// The operation standing right now, if any — the four state reads plus
    /// the unmerged count from [`Repo::status`]. The priority order matters
    /// only while a sequencer drives a rebase: rebase first, then the three
    /// single-write kinds. `None` is a clean repository.
    fn operation(&self) -> Option<Operation> {
        standing_operation(self)
    }

    /// A bisection standing right now, if any — read from git's own state
    /// files (`BISECT_LOG` standing means standing), resolved through
    /// `--git-path` so linked worktrees answer for themselves. `None` is
    /// no bisection, the same posture as [`operation`](Self::operation).
    fn bisect_state(&self) -> Option<gitten_core::bisect::BisectState> {
        None
    }

    /// Starts a bisection: `git bisect start <bad> <goods...>`. The bad
    /// revision is where the bug is; the goods are where it is not. git
    /// refuses a nonsense pair in its own words, and a standing bisection
    /// refuses before any process runs — one question at a time.
    fn bisect_start(&self, _bad: &[u8], _goods: &[Vec<u8>]) -> Result<()> {
        Err(unserved("starting a bisect"))
    }

    /// Marks the checked-out commit good and checks out the next one to
    /// judge: `git bisect good`. `rev` names a commit other than HEAD when
    /// given; empty judges the checkout. Refuses outside a bisection in
    /// git's own words.
    fn bisect_good(&self, _rev: &[u8]) -> Result<()> {
        Err(unserved("marking a bisect good"))
    }

    /// Marks the checked-out commit bad and checks out the next one:
    /// `git bisect bad`. Same shape as [`bisect_good`](Self::bisect_good).
    fn bisect_bad(&self, _rev: &[u8]) -> Result<()> {
        Err(unserved("marking a bisect bad"))
    }

    /// Skips the checked-out commit — untestable, not good, not bad:
    /// `git bisect skip`. Same shape as [`bisect_good`](Self::bisect_good).
    fn bisect_skip(&self, _rev: &[u8]) -> Result<()> {
        Err(unserved("skipping a bisect commit"))
    }

    /// Ends the bisection and returns to where it started:
    /// `git bisect reset`. Outside a bisection git answers a quiet no-op,
    /// and so does this.
    fn bisect_reset(&self) -> Result<()> {
        Err(unserved("resetting a bisect"))
    }

    /// Names `target` with a tag: annotated (`-a`) carrying `message` when
    /// one is given, lightweight otherwise.
    ///
    /// An annotated tag's message rides **stdin** (`--file=-`), never argv —
    /// prose travels byte-for-byte over the same transport
    /// [`commit`](Self::commit) uses. Emptiness of the name is refused here,
    /// because git's answer to it ("not a valid tag name") says nothing a
    /// field that just closed can act on; dashes are refused before any
    /// process runs like every name-shaped word; everything else — a
    /// duplicate above all — is git's sentence, quoted verbatim, because
    /// "tag 'v1' already exists" is advice the reader acts on.
    fn create_tag(&self, _name: &[u8], _target: &[u8], _message: Option<&str>) -> Result<()> {
        Err(unserved("tag creation"))
    }

    /// Deletes one tag off `name`.
    ///
    /// Lighter than it looks: a tag is a name and not a home, so every
    /// commit it pointed at survives untouched. Nothing built-in aims this
    /// tonight — no tags pane exists yet to aim it from — so the method sits
    /// here defaulted for the pane that asks for it by name (a future wave)
    /// and for any extension that reaches the same trait first.
    #[allow(dead_code)]
    fn delete_tag(&self, _name: &[u8]) -> Result<()> {
        Err(unserved("tag deletion"))
    }

    /// Sends `branch` to `remote`: `git push -q`, plus `--set-upstream`
    /// exactly when the branch tracks nothing yet.
    ///
    /// The upstream decision is *read*, not remembered:
    /// [`branches`](Self::branches) answers whether this branch is configured
    /// against a remote-tracking ref today, and only absence adds the flag —
    /// a branch that already tracks one pushes bare, because rewriting
    /// somebody's tracking configuration is not what "push" said.
    ///
    /// Deliberately **no force tonight**, as no flag anywhere in the call: a
    /// refused non-fast-forward comes back verbatim in git's own words,
    /// because the history it would discard is the reader's to decide about,
    /// and a key that says only *push* must not decide it for them. Force
    /// arrives when something asks for it by name, like stash's `-u` did.
    ///
    /// Both names are bytes and both are guarded by [`refuse_dashes`] before
    /// any process runs — a remote spelled `--upload-pack=…` is exactly the
    /// accident that guard exists for.
    fn push(&self, _remote: &[u8], _branch: &[u8]) -> Result<()> {
        Err(unserved("pushing"))
    }

    /// Fast-forwards the current branch onto its upstream:
    /// `git pull --ff-only`.
    ///
    /// No arguments on purpose — which branch pulls from where is the
    /// repository's own configuration, so every way that can be missing is
    /// git's to refuse and its sentence comes back verbatim: no branch under
    /// HEAD ("not currently on a branch"), no tracking pair ("no tracking
    /// information"), a divergence (`--ff-only`'s whole point). The tree is
    /// untouched behind every one of those refusals, which a test holds this
    /// to. No auto-rebase hides here either: untangling history is a
    /// deliberate act, never a side effect of a sync key.
    fn pull(&self) -> Result<()> {
        Err(unserved("pulling"))
    }

    /// Pushes one tag to the named remote — `git push <remote> tag <name>`.
    fn push_tag(&self, _remote: &[u8], _name: &[u8]) -> Result<()> {
        Err(unserved("pushing a tag"))
    }

    /// Deletes the branch from the named remote — `git push <remote>
    /// --delete <branch>`. The local branch of the same name survives.
    fn delete_remote_branch(&self, _remote: &[u8], _branch: &[u8]) -> Result<()> {
        Err(unserved("deleting a remote branch"))
    }

    /// Points HEAD's ref at `target` — a sha or a reflog selector — with
    /// `message` as the reflog sentence. The index and the working tree do
    /// not move; see the implementation for why this is undo's verb.
    fn move_head(&self, _target: &[u8], _message: &str) -> Result<()> {
        Err(unserved("moving HEAD"))
    }

    /// Updates remote-tracking refs — the one remote named, or every remote
    /// this repository knows when `None`. Nothing else moves: a fetch never
    /// touches local branches, HEAD or the working tree, which is what makes
    /// it safe behind a single unconfirmed key.
    fn fetch(&self, _remote: Option<&[u8]>) -> Result<()> {
        Err(unserved("fetching"))
    }

    /// Fetches one refspec source into a local branch, force-updating
    /// it: `git fetch <remote> +<src>:refs/heads/<dst>`. The source is
    /// whatever a forge publishes a head at (`refs/pull/N/head` and
    /// kin); `dst` is a branch name relative to `refs/heads`. Force is
    /// the point — re-opening fetches the request's current head over
    /// the last one — and git refuses the fetch itself when `dst` is
    /// checked out in a worktree, in its own words.
    fn fetch_refspec(&self, _remote: &[u8], _src: &[u8], _dst: &[u8]) -> Result<()> {
        Err(unserved("fetching a ref"))
    }

    /// Checks out the remote-tracking ref `remote/branch` as a local branch
    /// that tracks it — `git checkout --track`. The local branch takes the
    /// branch's own name; one already existing comes back refused in git's
    /// own words, never overwritten here.
    fn checkout_tracking(&self, _remote: &[u8], _branch: &[u8]) -> Result<()> {
        Err(unserved("tracking checkouts"))
    }

    /// Checks out HEAD's previous branch — git's own `-`, resolved from the
    /// reflog, so no name travels argv at all.
    fn checkout_previous(&self) -> Result<()> {
        Err(unserved("previous-branch checkouts"))
    }

    /// Checks out `name` over any local changes — `git checkout -f`. This
    /// destroys unstaged work, which is why the caller confirms before this
    /// job is ever built.
    fn checkout_force(&self, _name: &[u8]) -> Result<()> {
        Err(unserved("forced checkouts"))
    }

    /// Makes local branch `local` track `remote/branch` —
    /// `git branch --set-upstream-to`. Nothing is fetched or merged by it;
    /// only the tracking link moves.
    fn set_upstream(&self, _local: &[u8], _remote: &[u8], _branch: &[u8]) -> Result<()> {
        Err(unserved("upstream setting"))
    }

    /// Severs local branch `local`'s tracking link —
    /// `git branch --unset-upstream`. Nothing else moves.
    fn unset_upstream(&self, _local: &[u8]) -> Result<()> {
        Err(unserved("upstream unsetting"))
    }

    /// Fast-forwards local branch `local` onto `remote/branch`, never
    /// sideways: the checked-out branch merges `--ff-only` from the
    /// remote-tracking ref, and every other branch is updated by
    /// `git fetch <remote> <branch>:<local>`, which refuses a non-fast-forward
    /// on its own. Which shape runs is decided here, fresh from HEAD — the
    /// same read the branches pane draws HEAD's mark from — so a caller
    /// cannot aim the wrong verb at a moving HEAD.
    fn fast_forward(&self, _local: &[u8], _remote: &[u8], _branch: &[u8]) -> Result<()> {
        Err(unserved("fast-forwards"))
    }

    /// Introduces a remote by name and URL — `git remote add`.
    fn add_remote(&self, _name: &[u8], _url: &[u8]) -> Result<()> {
        Err(unserved("remote creation"))
    }

    /// Points remote `name` at a new URL — `git remote set-url`. The old
    /// URL is git's own config, and this verb never reads it back; the
    /// pane does, on the next refresh.
    fn set_remote_url(&self, _name: &[u8], _url: &[u8]) -> Result<()> {
        Err(unserved("remote editing"))
    }

    /// Forgets remote `name` — `git remote remove`. The remote-tracking
    /// branches under it go with it, which is why the caller confirms
    /// before this job is ever built.
    fn remove_remote(&self, _name: &[u8]) -> Result<()> {
        Err(unserved("remote removal"))
    }

    /// A short label for the window title.
    ///
    /// Infallible: a repository whose branch cannot be read still has a name.
    fn describe(&self) -> String;
}

/// A file's bytes split into lines, lossily, without their newlines.
///
/// Lossy because a file that is not UTF-8 must still be shown: one Latin-1
/// author name in a README is not a reason to refuse a repository, and this is
/// the rule every other read here follows — read bytes, and never hand a body
/// git gave back to `String::from_utf8`.
///
/// **One trailing newline is dropped, not kept.** `"a\nb\n"` is two lines, not
/// three, because that is what an editor shows and what `str::lines` — which is
/// what the document pass itself runs on — makes of the same text. Keeping the
/// newline in the element instead would make every consumer responsible for
/// joining with the right separator, and one of them would eventually join with
/// `\n` and double-space the whole document.
fn split_lines(bytes: &[u8]) -> Vec<Arc<str>> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_suffix('\n').unwrap_or(&text);
    match text.is_empty() {
        true => Vec::new(),
        false => text.split('\n').map(Arc::from).collect(),
    }
}

/// One file's lines off the disk, refused by its length before it is read.
///
/// `top` is the repository's *top level* and not the directory the handle was
/// opened at: every path a read here is handed is repository-relative, and
/// joining one onto a subdirectory is how a read ends up looking for
/// `src/src/main.rs`. Same rule as every other working-tree read.
fn worktree_lines(top: &Path, path: &[u8], cap: u64) -> Result<Vec<Arc<str>>> {
    let name = String::from_utf8_lossy(path).into_owned();
    let file = join_raw(top, path);
    let meta = std::fs::metadata(&file).map_err(|e| format!("document: {name}: {e}"))?;
    if meta.len() > cap {
        return Err(format!("file is larger than the {cap} byte limit: {name}"));
    }
    if !meta.is_file() {
        return Err(format!("document: {name} is not a regular file"));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(&file)
        .and_then(|f| f.take(cap + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("document: {name}: {e}"))?;
    Ok(split_lines(&bytes))
}

/// One file's lines out of the object database, sized before it is fetched.
///
/// `revision` is empty for the index — `cat-file -s :path` — and a revision
/// otherwise. The size is asked of the *same* `<rev>:<path>` the body is, so
/// the refusal and the read can never be talking about two different blobs, and
/// the empty revision is not a special case anywhere but here.
fn object_lines(root: &Path, revision: &[u8], path: &[u8], cap: u64) -> Result<Vec<Arc<str>>> {
    let name = String::from_utf8_lossy(path).into_owned();
    let mut spec = revision.to_vec();
    spec.push(b':');
    spec.extend_from_slice(path);
    let size = run_bytes(root, &[b"cat-file", b"-s", &spec])
        .map_err(|_| format!("document: {name} is not in this revision"))?;
    let size: u64 = String::from_utf8_lossy(&size)
        .trim()
        .parse()
        .map_err(|_| format!("document: {name} has no readable size"))?;
    if size > cap {
        return Err(format!("file is larger than the {cap} byte limit: {name}"));
    }
    let bytes = run_bytes(root, &[b"cat-file", b"blob", &spec])?;
    Ok(split_lines(&bytes))
}

/// The error a read answers when an implementation does not serve it.
///
/// The new reads default rather than being required, so an implementation
/// serves *what it serves* without stubbing out the rest — the same shape
/// as `core::rows::Present`'s defaulted methods, and for the same reason:
/// a partial backend is a real thing (a gix port lands read by read; a test
/// fake stands in for one view). An empty list would be a lie — a repository
/// with no stashes and one whose backend cannot read stashes would look
/// identical — so the default is an error that names what was not served,
/// visible wherever errors are shown.
fn unserved(what: &str) -> String {
    format!("this repository does not serve {what}")
}

/// A shared handle to one opened repository.
///
/// What callers actually hold. Cheap to clone — a refcount bump — and usable
/// from any thread, which is what lets acquisition overlap its own pieces
/// internally while a client treats the whole thing as one value.
pub type Handle = Arc<dyn Repo>;

/// Opens a repository through this crate's binary-backed implementation.
///
/// Infallible on purpose: opening runs nothing, so a directory that is not a
/// repository fails at the first read, in the same words it always failed
/// there. An eager check would put another process on the road to the first
/// frame to learn something the first read says anyway.
pub fn open(root: &Path) -> Handle {
    Arc::new(Binary {
        root: root.to_path_buf(),
        top: Default::default(),
        state_paths: Default::default(),
        ref_run: Default::default(),
    })
}

/// The three roots a repository watcher has to hold, because git does not
/// keep them together.
///
/// The worktree is where file edits land — `None` for a bare repository,
/// which has none. The gitdir holds this checkout's own state: the index,
/// HEAD, the sequencing files a merge or rebase writes. The commondir is
/// what every worktree of the repository shares — refs, packed-refs, the
/// logs — and it is why the gitdir alone is not enough: a linked worktree's
/// gitdir lives under `commondir/worktrees/`, and a commit made in a sibling
/// worktree moves the common refs, not this one's.
pub struct WatchTargets {
    /// The checked-out tree, to be watched for edits. `None` when bare.
    pub worktree: Option<PathBuf>,
    /// This checkout's own state directory.
    pub gitdir: PathBuf,
    /// The directory every worktree of this repository shares. Equals
    /// `gitdir` when there is only one worktree.
    pub commondir: PathBuf,
}

/// Resolves [`WatchTargets`] for `root`, or `None` when git cannot answer —
/// `root` is not a repository.
///
/// `rev-parse` follows the indirections itself, so a `.git` *file* — a
/// submodule's, a linked worktree's — is resolved rather than parsed here.
/// One process, which matters because a window asks before it can draw. A bare
/// repository refuses `--show-toplevel` and the rest of the question with it, and
/// still has state worth watching, so it is asked again without.
pub fn watch_targets(root: &Path) -> Option<WatchTargets> {
    const LAYOUT: [&str; 5] = [
        "rev-parse",
        "--path-format=absolute",
        "--absolute-git-dir",
        "--git-common-dir",
        "--show-toplevel",
    ];
    let layout = run(root, &LAYOUT)
        .or_else(|_| run(root, &LAYOUT[..4]))
        .ok()?;
    let mut lines = layout
        .split(|b| *b == b'\n')
        .map(trimmed)
        .filter(|l| !l.is_empty());
    let gitdir = join_raw(root, lines.next()?);
    let commondir = join_raw(root, lines.next()?);
    let worktree = lines.next().map(|at| join_raw(root, at));
    Some(WatchTargets {
        worktree,
        gitdir,
        commondir,
    })
}

/// [`Repo::operation`], asked state by state.
fn standing_operation<R: Repo + ?Sized>(repo: &R) -> Option<Operation> {
    use gitten_core::operation::Kind;
    let kind = if repo.rebase_in_progress() {
        Kind::Rebase
    } else if repo.merge_in_progress() {
        Kind::Merge
    } else if repo.cherry_pick_in_progress() {
        Kind::CherryPick
    } else if repo.revert_in_progress() {
        Kind::Revert
    } else {
        return None;
    };
    let conflicts = repo.status().map(|s| s.conflicts.len()).unwrap_or(0);
    let steps = (kind == Kind::Rebase)
        .then(|| repo.rebase_steps())
        .flatten();
    Some(Operation {
        kind,
        conflicts,
        steps,
    })
}

/// The state files whose existence says an operation is standing.
const STATE_FILES: [&str; 7] = [
    "rebase-merge",
    "rebase-apply",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "sequencer",
    "REVERT_HEAD",
    "BISECT_LOG",
];

/// The git directory of the checkout whose top is `root`, read off its `.git`
/// with no process; `None` when `root` is not the top of one.
fn own_gitdir(root: &Path) -> Option<PathBuf> {
    let at = root.join(".git");
    if at.is_dir() {
        return Some(at);
    }
    let text = std::fs::read(&at).ok()?;
    let dir = trimmed(text.strip_prefix(b"gitdir: ")?);
    Some(join_raw(root, dir))
}

fn modified(path: &Path) -> Option<i64> {
    let at = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
    let at = at.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(at.as_secs() as i64)
}

/// When the repository `root` is a checkout of was last fetched, from any of
/// its checkouts: each keeps a `FETCH_HEAD` of its own.
pub fn fetched_at(root: &Path) -> Option<i64> {
    let common = watch_targets(root)?.commondir;
    let linked = std::fs::read_dir(common.join("worktrees"))
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()));
    std::iter::once(common.clone())
        .chain(linked)
        .filter_map(|dir| modified(&dir.join("FETCH_HEAD")))
        .max()
}

/// How many untracked files [`Repo::uncommitted`] counts the lines of, and how
/// large each may be: a total is not worth reading a build directory for.
const UNTRACKED_COUNTED: usize = 200;
const UNTRACKED_MAX_BYTES: u64 = 1 << 20;

/// How many changed files are asked when they changed.
const TOUCHED_ASKED: usize = 500;

/// The lines of the file at `path`; none for one that is not text, not a
/// file, or too large to count.
fn lines_in(path: &Path) -> usize {
    let regular = std::fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.len() <= UNTRACKED_MAX_BYTES);
    let Some(bytes) = regular.then(|| std::fs::read(path).ok()).flatten() else {
        return 0;
    };
    if bytes.is_empty() || bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return 0;
    }
    bytes.iter().filter(|&&b| b == b'\n').count() + usize::from(!bytes.ends_with(b"\n"))
}

/// The shipped implementation: the `git` binary.
///
/// Private on purpose. It is *an* answer to [`Repo`], not the surface; the day
/// gix takes over the reads, this type dies or shrinks and nothing outside the
/// crate notices.
struct Binary {
    root: PathBuf,
    /// The repository's top level, resolved on the first working-tree read.
    ///
    /// `--raw` and `--porcelain` paths are relative to it, while `root` may be
    /// any subdirectory of it — so every working-tree read joins onto this,
    /// never onto `root` itself. The answer cannot move for the life of a
    /// handle (the same argument `state_paths` below makes), and one `git`
    /// process per diff to re-learn it is a spawn floor on every acquisition
    /// — including the first, where it sat between `diff --raw` and
    /// `cat-file --batch`, three floors in a row. Resolved once, lazily: the
    /// first read pays it, the rest do not.
    top: std::sync::OnceLock<PathBuf>,
    /// Where each of git's sequencing state files *would* be, resolved once.
    ///
    /// `rev-parse --git-path` answers a question about the repository's layout,
    /// which does not move for the life of a handle — a linked worktree's own
    /// state directory is still its own an hour later. Whether the file is
    /// *there* is the question the callers actually ask, and that is a `stat`
    /// on every call, below. Resolving both together meant a process spawn to
    /// re-learn something that could not have changed.
    ///
    /// A `Mutex<Vec<..>>` and not a map: the whole domain is a handful of static
    /// names, so a linear scan is cheaper than hashing one.
    state_paths: std::sync::Mutex<Vec<(String, Option<PathBuf>)>>,
    /// The ref listing one read is running *right now*, so the read beside it
    /// joins rather than spawns a second identical process.
    ///
    /// `branches()` and `remote_branches()` answer from one `for-each-ref`
    /// run over both namespaces, and every client reads them **beside each
    /// other** — spawned together inside a refresh's `thread::scope`. The
    /// first of the two to arrive installs its cell here and runs the listing;
    /// the second finds the cell and waits on it. Nothing persists: the cell
    /// is empty for the next call whatever happens (the runner clears it when
    /// it publishes, and a waiter that finds the answer already there clears
    /// it too), so a run is never reused across waves and every answer is as
    /// fresh as its caller's own spawn would have been.
    ref_run: std::sync::Mutex<Option<RefRead>>,
}

impl Repo for Binary {
    fn file_lines(&self, source: &DiffSource, path: &[u8], cap: u64) -> Result<Vec<Arc<str>>> {
        match source {
            // The new side of a working-tree diff, an untracked file and a
            // conflict's working-tree half are all the same file in the same
            // place, and that place is the disk.
            DiffSource::Unstaged { .. }
            | DiffSource::Untracked { .. }
            | DiffSource::Conflict { .. } => {
                let top = self.top.get_or_init(|| top_level(&self.root));
                worktree_lines(top, path, cap)
            }
            // A side git is holding. `cat-file -s` before the body, for the
            // same reason the working tree is `stat`ed first: an object's
            // length is a dozen bytes of answer, and `cat-file blob` of a 2 GB
            // one is two gigabytes of pipe read to discover it should have been
            // refused. One extra spawn, once, per file somebody opens.
            DiffSource::Staged { .. } => object_lines(&self.root, b"", path, cap),
            DiffSource::Commit { sha } => object_lines(&self.root, sha.as_bytes(), path, cap),
            DiffSource::Stash { commit, .. } => {
                object_lines(&self.root, commit.as_bytes(), path, cap)
            }
            DiffSource::Revspec { arg } if !arg.is_empty() => {
                object_lines(&self.root, arg.as_bytes(), path, cap)
            }
            // None of the rest names one file's one side: a patch is text with
            // no repository behind it, a fixture is content with no repository
            // at all, and an empty revspec is the aggregate read of `HEAD`
            // against the working tree. The default's refusal, said here so
            // that `Binary` is not the implementation that quietly answers
            // something else.
            DiffSource::Revspec { .. } | DiffSource::Fixture | DiffSource::Patch => {
                Err(unserved("whole-file content"))
            }
        }
    }

    fn log(&self, limit: usize) -> Result<Vec<Commit>> {
        let n = limit.to_string();
        let read = run(
            &self.root,
            &[
                "log",
                "--topo-order",
                "-n",
                &n,
                &format!("--format={LOG_FORMAT}"),
            ],
        );
        // git refuses to log a branch with no commits yet. That is every
        // fresh `git init`, and its history is empty, not broken.
        let bytes = match read {
            Err(_) if matches!(self.head(), Ok(HeadState::Branch { commit: None, .. })) => {
                return Ok(Vec::new());
            }
            read => read?,
        };
        Ok(parse_log(&String::from_utf8_lossy(&bytes)))
    }

    fn log_stream(&self, limit: usize) -> Result<LogStream> {
        LogStream::spawn(&self.root, limit)
    }

    fn pairs(&self, revspec: &str) -> Result<Vec<Pair>> {
        let raw = self.raw_for(revspec)?;
        if !revspec.is_empty() {
            let top = self.top.get_or_init(|| top_level(&self.root));
            return self.assemble(parse_raw(&raw), top, false);
        }
        // The aggregate read is the one that wants untracked files in it, and
        // untracked files come from the status pass — so the status read runs
        // beside the whole blob-and-assembly road, not behind it: an open of
        // uncommitted work pays one spawn floor, not two. The untracked pairs
        // go first, so they read as new before the modifications — `git
        // status` lists them last and that is the wrong way round for a diff,
        // where the thing you just created is the thing you are looking for.
        let top = self.top.get_or_init(|| top_level(&self.root));
        let changes = parse_raw(&raw);
        std::thread::scope(|s| {
            let loose = s.spawn(|| self.status());
            let built = self.assemble(changes, top, true);
            let loose = loose
                .join()
                .unwrap_or_else(|p| std::panic::resume_unwind(p))?;
            let built = built?;
            let mut out = Vec::with_capacity(built.len() + loose.untracked.len());
            out.extend(loose.untracked.iter().filter_map(|e| loose_pair(e, top)));
            out.extend(built);
            Ok(out)
        })
    }

    fn pairs_staged(&self, path: Option<&[u8]>) -> Result<Vec<Pair>> {
        // `HEAD`'s tree against the index. On an unborn branch there is no
        // tree to name, and the honest answer is the empty tree: everything
        // in the index is an addition, which is what `git init` + `add` +
        // nothing else actually means. The empty tree's own oid — computed
        // here, once per call, because the hash length is this repository's
        // and not sha-1's — keeps the same `--raw` shape every other read
        // below parses.
        let raw = match self.head_commit()? {
            Some(_) => {
                let mut args: Vec<&[u8]> = vec![b"diff", b"--cached"];
                args.extend(RAW_B);
                self.side_raw(args, path)?
            }
            None => {
                let empty = run(&self.root, &["hash-object", "-t", "tree", "/dev/null"])?;
                let empty = String::from_utf8_lossy(&empty).trim_end().to_string();
                let mut args: Vec<&[u8]> = vec![b"diff", b"--cached"];
                args.extend(RAW_B);
                args.push(b"--end-of-options");
                args.push(empty.as_bytes());
                self.side_raw(args, path)?
            }
        };
        self.side_pairs(raw, path, false)
    }

    fn pairs_unstaged(&self, path: Option<&[u8]>) -> Result<Vec<Pair>> {
        // Index against the working tree, with no tree named: the index is
        // always there, so an unborn branch costs this read nothing.
        let mut args: Vec<&[u8]> = vec![b"diff"];
        args.extend(RAW_B);
        let raw = self.side_raw(args, path)?;
        self.side_pairs(raw, path, true)
    }

    fn pair_untracked(&self, path: &[u8]) -> Result<Option<Pair>> {
        // The same door the aggregate read sources its untracked pairs
        // through: the file read off the top level, bytes in, `None` for an
        // unreadable one. The entry is built, not read — the caller names
        // the file, so no status pass pays for it.
        let top = self.top.get_or_init(|| top_level(&self.root));
        let entry = UntrackedEntry {
            path: PathBytes::from_bytes(path),
        };
        Ok(loose_pair(&entry, top))
    }

    fn blob_pair(&self, source: &DiffSource, path: &[u8], cap: u64) -> Result<BlobPair> {
        let top = self.top.get_or_init(|| top_level(&self.root));
        // The sources whose content is on disk and nowhere else, plus the two
        // with no repository behind them. A conflict is here for the same
        // reason as an untracked file: the *working tree* is what a merging
        // view shows, markers and all.
        match source {
            DiffSource::Untracked { .. } | DiffSource::Conflict { .. } => {
                return Ok(BlobPair {
                    old: BlobSide::Absent,
                    new: worktree_side(top, path, cap),
                })
            }
            DiffSource::Fixture | DiffSource::Patch => return Ok(BlobPair::default()),
            _ => {}
        }
        // The same reads the line-shaped pairs make (`raw_for`), aimed at one
        // path — and they matter here for the reason they matter there: a bare
        // revision is `git show` so a merge answers instead of silently giving
        // nothing, and a commit's sides are parent → commit, never the
        // worktree the file may have moved on to. `--end-of-options` stands in
        // front of anything a caller could have typed, exactly as it does
        // there.
        let (verb, tail): (&[u8], Vec<&[u8]>) = match source {
            // `HEAD`'s tree against the index. An unborn branch costs this
            // read nothing: `git diff --cached` against no HEAD answers the
            // index against the empty tree, and the old side arrives as the
            // null OID, which is the absent side.
            DiffSource::Staged { .. } => (b"diff", vec![b"--cached"]),
            DiffSource::Commit { sha } | DiffSource::Stash { commit: sha, .. } => (
                b"show",
                vec![
                    b"--format=",
                    b"--diff-merges=first-parent",
                    b"--end-of-options",
                    sha.as_bytes(),
                ],
            ),
            // The aggregate read is `HEAD` → worktree; an empty revspec is
            // that read and no other.
            DiffSource::Revspec { arg } if arg.is_empty() => (b"diff", vec![b"HEAD"]),
            DiffSource::Revspec { arg } if arg.contains("..") => {
                (b"diff", vec![b"--end-of-options", arg.as_bytes()])
            }
            DiffSource::Revspec { arg } => (
                b"show",
                vec![
                    b"--format=",
                    b"--diff-merges=first-parent",
                    b"--end-of-options",
                    arg.as_bytes(),
                ],
            ),
            // Index → worktree names no revision.
            DiffSource::Unstaged { .. } => (b"diff", Vec::new()),
            // Answered above. A match that cannot be reached is a match.
            DiffSource::Untracked { .. }
            | DiffSource::Conflict { .. }
            | DiffSource::Fixture
            | DiffSource::Patch => unreachable!("answered above"),
        };
        // The new side is on disk only for the two sources whose right half
        // the working tree is: index → worktree, and HEAD → worktree. Every
        // revision-named read's new side is an object.
        let worktree = match source {
            DiffSource::Unstaged { .. } => true,
            DiffSource::Revspec { arg } => arg.is_empty(),
            _ => false,
        };
        let mut args: Vec<&[u8]> = vec![verb];
        args.extend(RAW_B);
        args.extend(tail);
        let raw = self.side_raw(args, Some(path))?;
        let Some(change) = parse_raw(&raw).pop() else {
            if let DiffSource::Stash { commit, .. } = source {
                // `git stash push -u` parks untracked files in a third
                // parent, a root commit of their own. Most stashes have none.
                let parked = DiffSource::Commit {
                    sha: format!("{commit}^3"),
                };
                return Ok(self.blob_pair(&parked, path, cap).unwrap_or_default());
            }
            // Nothing changed for that path in that range, so there is no side
            // to draw — an honest empty pair rather than an error, the same
            // answer the text read gives by returning no pairs at all.
            return Ok(BlobPair::default());
        };
        self.blob_pair_of(&change, top, worktree, cap)
    }

    fn pairs_stash_untracked(&self, commit: &str) -> Result<Vec<Pair>> {
        // `git stash push -u` parks untracked files in a third parent. A
        // stash without one — the ordinary case — answers empty here: the
        // `--verify --quiet` read refuses and that is the whole story, not
        // an error to surface. The expression is our own oid; a corrupt
        // object answers the same empty and is found on the next read.
        let third = match run(
            &self.root,
            &["rev-parse", "--verify", "--quiet", &format!("{commit}^3")],
        ) {
            Ok(bytes) if !bytes.iter().all(|b| b.is_ascii_whitespace()) => {
                String::from_utf8_lossy(&bytes).trim().to_string()
            }
            _ => return Ok(Vec::new()),
        };
        // `ls-tree -rz` answers `<mode> <type> <oid>\t<path>\0` per entry,
        // NUL-framed like every other read here. Only blobs are content:
        // a gitlink parked by `-u` is a borrowed commit with nothing to
        // read, and it is skipped rather than shown as empty text.
        let listed = run(&self.root, &["ls-tree", "-rz", &third])?;
        let mut wanted: Vec<&str> = Vec::new();
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        for record in listed.split(|b| *b == 0) {
            if record.is_empty() {
                continue;
            }
            // `<mode> <type> <oid>\t<path>` — the tab is the one separator
            // the path itself cannot contain, because `ls-tree -z` NUL-frames
            // the records. (`slice::split_once` is still unstable; the find is
            // the same answer.)
            let Some(at) = record.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let (meta, path) = (&record[..at], &record[at + 1..]);
            let mut fields = meta.split(|b| *b == b' ').filter(|f| !f.is_empty());
            let (Some(mode), Some(kind), Some(oid)) = (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            if kind != b"blob" || mode == GITLINK.as_bytes() {
                continue;
            }
            wanted.push(std::str::from_utf8(oid).unwrap_or_default());
            entries.push((String::from_utf8_lossy(oid).into_owned(), path.to_vec()));
        }
        let mut blobs = BlobStream::start(&self.root, &wanted)?;
        let mut out = Vec::with_capacity(entries.len());
        for (oid, path) in entries {
            // The parked blob is the whole of the new side; there is no old
            // side to fall back to and none to invent — an untracked file
            // existed nowhere before the stash took it.
            let content = blobs.answer()?;
            let binary = content.as_ref().is_some_and(|b| is_binary(b));
            out.push(Pair {
                path: String::from_utf8_lossy(&path).into_owned(),
                old_path: None,
                status: 'A',
                old: Vec::new(),
                new: match (&content, binary) {
                    (Some(bytes), false) => lines(bytes),
                    _ => Vec::new(),
                },
                old_oid: None,
                new_oid: Some(oid),
                old_final_newline: true,
                new_final_newline: content.as_ref().is_some_and(|b| b.ends_with(b"\n")),
                binary,
            });
        }
        blobs.finish()?;
        Ok(out)
    }

    fn commit_message(&self, sha: &str) -> Result<String> {
        let bytes = run(
            &self.root,
            &["log", "-1", "--format=%B", "--end-of-options", sha],
        )?;
        Ok(String::from_utf8_lossy(&bytes).trim_end().to_string())
    }

    fn log_at(&self, revspec: &[u8], limit: usize) -> Result<Vec<Commit>> {
        // The same read [`Self::log`] makes, aimed at a named ref: the same
        // `--topo-order` lane assignment assumes, the same format, the rev
        // as raw bytes behind `--end-of-options`.
        let n = limit.to_string();
        let format = format!("--format={LOG_FORMAT}");
        let bytes = run_bytes(
            &self.root,
            &[
                b"log",
                b"--topo-order",
                b"-n",
                n.as_bytes(),
                format.as_bytes(),
                b"--end-of-options",
                revspec,
            ],
        )?;
        Ok(parse_log(&String::from_utf8_lossy(&bytes)))
    }

    fn merge_tree_conflicts(&self, ours: &[u8], theirs: &[u8]) -> Result<Vec<String>> {
        // `merge-tree --write-tree` is git's own in-memory merge: exit 0 means
        // the merge is clean; exit 1 means conflicts and stdout is the tree id
        // followed by one conflicted path each. `--no-messages` keeps the
        // prose off stdout, and `-z` keeps the paths raw: without it a name
        // with a space or an accent arrives C-quoted and matches nothing.
        let (code, stdout, stderr) = run_bytes_status(
            &self.root,
            &[
                b"merge-tree",
                b"--write-tree",
                b"--name-only",
                b"--no-messages",
                b"-z",
                b"--end-of-options",
                ours,
                theirs,
            ],
        )?;
        match code {
            Some(0) => Ok(Vec::new()),
            Some(1) => Ok(nul_paths(&stdout).skip(1).collect()),
            _ => Err(format!(
                "git merge-tree: {}",
                String::from_utf8_lossy(&stderr).trim()
            )),
        }
    }

    fn changed_paths(&self, revspec: &[u8]) -> Result<Vec<String>> {
        // `--no-renames` so a rename names both sides: either one being
        // dirty here blocks the merge. `-z` for the same reason as above.
        let out = run_bytes(
            &self.root,
            &[
                b"diff",
                b"--name-only",
                b"--no-renames",
                b"-z",
                b"--end-of-options",
                revspec,
            ],
        )?;
        Ok(nul_paths(&out).collect())
    }

    fn status(&self) -> Result<Status> {
        // `--porcelain=v2` and not v1: v2 gives each side of the index/worktree
        // split its own letter, renames carrying their old name, conflicts as
        // records of their own, and a mode per column — which is what tells a
        // symlink from a submodule without statting anything. v1 folded all of
        // that into two letters and lost it.
        //
        // `-z` for NUL-separated records, for the reason `--raw -z` has it: a
        // path may contain anything a filesystem allows — spaces, quotes,
        // newlines — and git otherwise quotes and escapes it.
        //
        // `--untracked-files=all` expands an untracked directory into the files
        // inside it, which is what both a diff and a panel want; a directory is
        // not something to show a line of text for. It respects `.gitignore`,
        // and ignored files stay unrequested — `target/` alone would arrive as
        // forty thousand entries nobody reads. `!` records are still parsed if
        // git sends them, so a caller that asks git itself pays nothing extra.
        //
        // `--renames` keeps this model stable when a user's `status.renames`
        // config disables detection: callers need one rename with both paths,
        // not an unrelated deletion and addition.
        //
        // Bytes throughout: paths carry no encoding guarantee and the model
        // keeps them raw, so there is no decode here to get wrong.
        let raw = run(
            &self.root,
            &[
                "status",
                "--porcelain=v2",
                "-z",
                "--untracked-files=all",
                "--renames",
            ],
        )?;
        Ok(parse_status(&raw))
    }

    fn operation(&self) -> Option<Operation> {
        // A list of checkouts asks each of them, and nearly all say no.
        if let Some(dir) = own_gitdir(&self.root) {
            if !STATE_FILES.iter().any(|name| dir.join(name).exists()) {
                return None;
            }
        }
        standing_operation(self)
    }

    fn rebase_steps(&self) -> Option<(u32, u32)> {
        let read = |name: &str| -> Option<u32> {
            let raw = std::fs::read(self.git_state_path(name)?).ok()?;
            std::str::from_utf8(trimmed(&raw)).ok()?.parse().ok()
        };
        let pair = |at, of| Some((read(at)?, read(of)?));
        pair("rebase-merge/msgnum", "rebase-merge/end")
            .or_else(|| pair("rebase-apply/next", "rebase-apply/last"))
    }

    fn rebased_branch(&self) -> Option<Vec<u8>> {
        ["rebase-merge/head-name", "rebase-apply/head-name"]
            .iter()
            .find_map(|name| std::fs::read(self.git_state_path(name)?).ok())
            .and_then(|raw| Some(trimmed(&raw).strip_prefix(b"refs/heads/")?.to_vec()))
    }

    fn ignored(&self) -> Result<Vec<Vec<u8>>> {
        let raw = run(
            &self.root,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "--no-empty-directory",
                "-z",
            ],
        )?;
        let paths = raw.split(|&b| b == 0).filter(|p| !p.is_empty());
        Ok(paths.map(<[u8]>::to_vec).collect())
    }

    fn uncommitted(&self) -> Result<Uncommitted> {
        // A linked worktree's `.git` is a file, written when it was made.
        let dot_git = self.root.join(".git");
        let made = dot_git.is_file().then(|| modified(&dot_git)).flatten();
        let status = parse_status(&run(
            &self.root,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "-z",
                "--untracked-files=all",
            ],
        )?);
        let paths = status.paths();
        if paths.is_empty() {
            return Ok(Uncommitted {
                touched: made,
                ..Default::default()
            });
        }
        let (mut added, removed) = self
            .numstat(&["HEAD"])
            // Nothing committed yet: everything tracked is in the index.
            .or_else(|_| self.numstat(&["--cached"]))
            .unwrap_or_default();
        for entry in status.untracked.iter().take(UNTRACKED_COUNTED) {
            added += lines_in(&join_raw(&self.root, entry.path.as_bytes()));
        }
        let touched = paths
            .iter()
            .take(TOUCHED_ASKED)
            .filter_map(|path| modified(&join_raw(&self.root, path.as_bytes())))
            .chain(made)
            .max();
        Ok(Uncommitted {
            files: paths.len(),
            added,
            removed,
            touched,
        })
    }

    fn describe(&self) -> String {
        // Canonicalised first: `file_name()` of `.` is `None`, and `.` is what every
        // client is given by default — so without this the commonest invocation of
        // all produces a label with the repository's name missing from it.
        let named = self
            .root
            .canonicalize()
            .unwrap_or_else(|_| self.root.clone());
        let name = named
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let branch = run(&self.root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .ok()
            .map(|b| String::from_utf8_lossy(&b).trim().to_string())
            .unwrap_or_default();
        // `name (branch)` and not `name · branch`: a client puts this after its own
        // name and view, so a third middle dot in one line of chrome reads as four
        // things of equal weight when it is one repository on one branch.
        if branch.is_empty() {
            name
        } else {
            format!("{name} ({branch})")
        }
    }

    fn branches(&self) -> Result<Vec<Branch>> {
        // The local half of the one ref listing both branch reads answer
        // from — see [`Binary::ref_tables`] for the process and what shares
        // it. One run names every local branch, points at its commit and
        // reports its tracking pair: `%(upstream:remotename)` and
        // `%(upstream:remoteref)` are the two halves *as the configuration
        // holds them* — joining a refname by hand to get them would misread a
        // remote whose name contains a slash, and there is no other place the
        // pair is said unambiguously.
        //
        // `%(upstream:track)` rides along for two words only: "" (in sync)
        // and "[gone]". Both retire a process — an in-sync branch needs no
        // counts measured, and a gone one has none to measure — so the
        // rev-list below runs once per actually-diverged branch and never on
        // a plain open.
        let mut raw_branches = self.ref_tables()?.heads;
        let mut out = Vec::new();
        // Pin the checked-out branch to index 0, stable: the recency order
        // git handed back for everything else is untouched. Detached HEAD
        // marks no branch, so nothing pins.
        raw_branches.sort_by_key(|b| !b.head);
        // One `rev-list` each, so the diverged ones are counted side by side,
        // in the order the loop below takes them.
        let diverged: Vec<_> = raw_branches
            .iter()
            .filter_map(|b| match &b.upstream {
                Some(u) if matches!(u.track, Track::Diverged) => {
                    Some((&u.tracking_ref, &b.refname))
                }
                _ => None,
            })
            .collect();
        let mut counted = gitten_core::par::map(&diverged, 8, |(upstream, local)| {
            self.counts(upstream.as_bytes(), local.as_bytes())
        })
        .into_iter();
        for b in raw_branches {
            let upstream = b.upstream.map(|u| {
                let (ahead, behind) = match u.track {
                    Track::Synced => (Some(0), Some(0)),
                    Track::Gone => (None, None),
                    Track::Diverged => counted.next().unwrap_or((None, None)),
                };
                Upstream {
                    remote: u.remote,
                    branch: PathBytes::from_bytes(short(u.upstream_ref.as_bytes(), HEADS_PREFIX)),
                    ahead,
                    behind,
                }
            });
            out.push(Branch {
                name: PathBytes::from_bytes(short(b.refname.as_bytes(), HEADS_PREFIX)),
                commit: b.commit,
                upstream,
                head: b.head,
            });
        }
        Ok(out)
    }

    fn branch_activity(&self, bases: &[&[u8]]) -> Result<Vec<BranchActivity>> {
        let mut format = b"--format=%(refname:lstrip=2)%00%(committerdate:unix)".to_vec();
        for base in bases {
            format.extend_from_slice(b"%00%(ahead-behind:");
            format.extend_from_slice(base);
            format.push(b')');
        }
        let raw = run_bytes(&self.root, &[b"for-each-ref", &format, b"refs/heads"])?;
        Ok(parse_branch_activity(&raw))
    }

    fn worktree_branches(&self) -> Vec<String> {
        // One process, `--porcelain`: machine-readable, stable across git
        // versions that have the subcommand at all (2.7, January 2016). A
        // missing or older git fails the run, and a garnish read turning a
        // failure into an empty answer is the whole point of the trait
        // default's posture — the pane keeps every row, this one word is
        // simply not said.
        //
        // The root is resolved before the comparison because porcelain prints
        // absolute, symlink-resolved paths (`/private/var` on macOS), and the
        // opened root may be neither.
        let root = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        parse_worktree_branches(
            &run(&self.root, &["worktree", "list", "--porcelain"]).unwrap_or_default(),
            &root,
        )
    }

    fn worktrees(&self) -> Result<Vec<gitten_core::worktrees::Worktree>> {
        // One process, `--porcelain`: the stable machine spelling, and the
        // same single-list read every other pane does. The parse lives in
        // core beside the model, so a second client never re-derives it.
        let raw = run(&self.root, &["worktree", "list", "--porcelain"])?;
        Ok(gitten_core::worktrees::parse_worktrees(&raw))
    }

    fn worktree_add(&self, path: &[u8], base: &[u8], branch: Option<&[u8]>) -> Result<()> {
        refuse_dashes(path)?;
        // `add <path>`: no rev means HEAD's branch in the new tree — which
        // git refuses when this tree holds it — so an empty base stays
        // empty and git's own sentence does the explaining.
        let mut argv: Vec<&[u8]> = vec![b"worktree", b"add"];
        let mut held: Vec<Vec<u8>> = Vec::new();
        if let Some(name) = branch {
            refuse_dashes(name)?;
            // A new branch started from a remote-tracking ref tracks it
            // explicitly. Git does this by default
            // (`branch.autoSetupMerge`), but that is a user setting a
            // reader who asked for `origin/x` in a new worktree should
            // not have to know about: `--track` against a local base
            // would track the local branch instead, so it is spelled
            // only when the base resolves under `refs/remotes/`.
            if !base.is_empty() {
                let mut tracking = b"refs/remotes/".to_vec();
                tracking.extend_from_slice(base);
                if run_bytes(&self.root, &[b"rev-parse", b"-q", b"--verify", &tracking]).is_ok() {
                    argv.push(b"--track");
                }
            }
            argv.push(b"-b");
            held.push(name.to_vec());
            argv.push(&held[0]);
        }
        argv.push(path);
        if !base.is_empty() {
            refuse_dashes(base)?;
            argv.push(base);
        }
        run_bytes(&self.root, &argv).map(|_| ())
    }

    fn worktree_remove(&self, path: &[u8], force: bool) -> Result<()> {
        refuse_dashes(path)?;
        // `remove` refuses a dirty tree, untracked files, and locks; the
        // force spelling is the second press's, and only ever that.
        if force {
            run_bytes(&self.root, &[b"worktree", b"remove", b"--force", path]).map(|_| ())
        } else {
            run_bytes(&self.root, &[b"worktree", b"remove", path]).map(|_| ())
        }
    }

    fn bisect_state(&self) -> Option<gitten_core::bisect::BisectState> {
        // The log's existence is the bisection: git writes BISECT_LOG on
        // `start` and deletes it on `reset`. The revs degrade to empty
        // words when a file is missing rather than failing the read.
        let log = self.git_state_path("BISECT_LOG")?;
        let present = log.exists();
        let read = |name: &str| {
            self.git_state_path(name)
                .and_then(|at| std::fs::read(at).ok())
        };
        let expected = read("BISECT_EXPECTED_REV");
        let start = read("BISECT_START");
        let goods = read("BISECT_ANCESTORS_OK");
        gitten_core::bisect::parse_bisect_state(
            present,
            expected.as_deref(),
            start.as_deref(),
            goods.as_deref(),
        )
    }

    fn bisect_start(&self, bad: &[u8], goods: &[Vec<u8>]) -> Result<()> {
        if self.bisect_state().is_some() {
            return Err("a bisect is already in progress — reset it first".into());
        }
        refuse_dashes(bad)?;
        let mut argv: Vec<&[u8]> = vec![b"bisect", b"start", bad];
        for good in goods {
            refuse_dashes(good)?;
            argv.push(good);
        }
        run_bytes(&self.root, &argv).map(|_| ())
    }

    fn bisect_good(&self, rev: &[u8]) -> Result<()> {
        // Empty judges the checkout — git's own default — so a caller
        // passes what the keyboard named or nothing at all.
        if rev.is_empty() {
            run_bytes(&self.root, &[b"bisect", b"good"]).map(|_| ())
        } else {
            refuse_dashes(rev)?;
            run_bytes(&self.root, &[b"bisect", b"good", rev]).map(|_| ())
        }
    }

    fn bisect_bad(&self, rev: &[u8]) -> Result<()> {
        if rev.is_empty() {
            run_bytes(&self.root, &[b"bisect", b"bad"]).map(|_| ())
        } else {
            refuse_dashes(rev)?;
            run_bytes(&self.root, &[b"bisect", b"bad", rev]).map(|_| ())
        }
    }

    fn bisect_skip(&self, rev: &[u8]) -> Result<()> {
        if rev.is_empty() {
            run_bytes(&self.root, &[b"bisect", b"skip"]).map(|_| ())
        } else {
            refuse_dashes(rev)?;
            run_bytes(&self.root, &[b"bisect", b"skip", rev]).map(|_| ())
        }
    }

    fn bisect_reset(&self) -> Result<()> {
        // Outside a bisection this is git's quiet no-op, and ours too —
        // ending nothing is not an error.
        run_bytes(&self.root, &[b"bisect", b"reset"]).map(|_| ())
    }

    fn ahead_behind(&self, base: &[u8], tip: &[u8]) -> Result<(u32, u32)> {
        match self.counts(base, tip) {
            (Some(ahead), Some(behind)) => Ok((ahead, behind)),
            _ => Err(format!(
                "cannot compare {} with {}",
                String::from_utf8_lossy(tip),
                String::from_utf8_lossy(base)
            )),
        }
    }

    fn remote_head(&self) -> Result<Option<String>> {
        // The third thing the one ref listing says; asked beside `branches`
        // and `remote_branches`, it shares their process.
        let tables = self.ref_tables()?;
        let pick = tables
            .remote_heads
            .iter()
            .find(|(remote, _)| remote == b"origin")
            .or_else(|| tables.remote_heads.first());
        Ok(pick.map(|(_, branch)| lossy(branch)))
    }

    fn own(&self, base: &[u8], tip: &[u8]) -> Result<Own> {
        let range = [base, b"...", tip].concat();
        // `--cherry-pick` leaves out what `base` has under another id. A
        // merge commit is never left out: it can hold a change of its own.
        let raw = run_bytes(
            &self.root,
            &[
                b"log",
                b"--topo-order",
                b"--right-only",
                b"--cherry-pick",
                b"--format=%h%x00%s",
                b"--end-of-options",
                &range,
                b"--",
            ],
        )?;
        let mut own = Own::default();
        for line in raw.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            if own.count < COMMITS_NAMED {
                let mut parts = line.splitn(2, |&b| b == 0).map(lossy);
                own.commits.push((
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                ));
            }
            own.count += 1;
        }
        // Several commits squashed into one match none of them, but merging
        // them again changes nothing.
        if own.count > 0 && self.adds_nothing(base, tip) {
            own = Own::default();
        }
        if own.count > 0 {
            let range = String::from_utf8_lossy(&range).into_owned();
            (own.added, own.removed) = self.numstat(&[&range])?;
        }
        Ok(own)
    }

    fn remote_branches(&self) -> Result<Vec<RemoteBranch>> {
        // The other half of the same ref listing — see
        // [`Binary::ref_tables`] for the process and what shares it. Same
        // framing as the local half, and the same record shape; the refname
        // is what says which half a record belongs to. The symbolic
        // `refs/remotes/<remote>/HEAD` alias a clone writes is not a branch
        // and reads as one nowhere.
        Ok(self.ref_tables()?.remotes)
    }

    fn head(&self) -> Result<HeadState> {
        // `symbolic-ref -q` succeeds exactly when HEAD names a branch — an
        // *unborn* one included, which every fresh repository has — and fails
        // exactly when HEAD is detached. Its exit status is the state; the
        // commit under it is a second question.
        match run(&self.root, &["symbolic-ref", "-q", "HEAD"]) {
            Ok(name) => {
                // A fresh repository resolves HEAD to nothing: the branch is
                // a name and nothing else yet, and that is what `None` says.
                let commit = run(&self.root, &["rev-parse", "HEAD"])
                    .ok()
                    .map(|c| lossy(trimmed(&c)));
                Ok(HeadState::Branch {
                    name: PathBytes::from_bytes(short(trimmed(&name), HEADS_PREFIX)),
                    commit,
                })
            }
            // Detached HEAD must still resolve to a commit. Failing here is a
            // broken repository worth reporting, not a state worth inventing.
            Err(_) => {
                let commit = run(&self.root, &["rev-parse", "HEAD"])?;
                Ok(HeadState::Detached {
                    commit: lossy(trimmed(&commit)),
                })
            }
        }
    }

    fn stashes(&self) -> Result<Vec<Stash>> {
        // `-z` ends each entry with NUL instead of a newline, because a stash
        // message may contain anything a commit message may — everything but
        // NUL. Two fields per entry: the message runs to the entry's NUL,
        // newlines and all.
        let raw = run(&self.root, &["stash", "list", "-z", "--format=%H%x00%gs"])?;
        Ok(parse_stashes(&raw))
    }

    fn remotes(&self) -> Result<Vec<Remote>> {
        // Lines, not NUL records: neither a remote name nor a URL can carry a
        // raw newline (a config value cannot hold one), so nothing here needs
        // the stronger frame.
        let raw = run(&self.root, &["remote", "-v"])?;
        Ok(parse_remotes(&raw))
    }

    fn tags(&self) -> Result<Vec<Tag>> {
        // One process, and `%(*objectname)` is why: an annotated tag points
        // at a tag object which points at the commit, and peeling it here
        // costs nothing extra. A lightweight tag's own object already *is*
        // the commit, which the parser picks apart positionally.
        let raw = run(
            &self.root,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(*objectname)%00%(objectname)%00%(objecttype)%00%(contents:subject)",
                "refs/tags",
            ],
        )?;
        Ok(parse_tags(&raw))
    }

    fn reflog(&self, limit: usize) -> Result<Vec<ReflogEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let n = limit.to_string();
        let raw = match run(
            &self.root,
            &[
                "reflog",
                "show",
                "-n",
                &n,
                "--date=unix",
                "--format=%h%x00%gd%x00%gs",
            ],
        ) {
            Ok(raw) => raw,
            // An unborn branch has no reflog — every fresh repository — and
            // that is emptiness, not breakage. Which case this is comes from
            // the head model rather than from parsing stderr for a phrase
            // another locale spells differently: unborn says empty, anything
            // else passes the original error on.
            Err(e) => match self.head() {
                Ok(HeadState::Branch { commit: None, .. }) => return Ok(Vec::new()),
                _ => return Err(e),
            },
        };
        Ok(parse_reflog(&raw))
    }

    fn stage(&self, path: &[u8]) -> Result<()> {
        // `add --`, not bare `add`: a path may begin with `-`. Bytes through
        // [`run_bytes`] — the same discipline the reads keep, so the file
        // staged is the one status named, whatever its bytes are.
        run_bytes(&self.root, &[b"add", b"--", path]).map(|_| ())
    }

    fn unstage(&self, path: &[u8]) -> Result<()> {
        // `-q` because a quiet no-op is the answer this verb owes "nothing was
        // staged"; git exits zero there and for an unmatched path both. On an
        // unborn branch — every fresh repository, where HEAD names a branch
        // that does not exist yet — modern git resolves HEAD to the empty tree
        // and still unstages; that is tested, not assumed, and an older git's
        // failure surfaces as the error it is rather than being guessed around.
        run_bytes(&self.root, &[b"reset", b"-q", b"HEAD", b"--", path]).map(|_| ())
    }

    fn discard(&self, path: &[u8]) -> Result<()> {
        // `checkout --`, not bare `checkout`: the `--` is what stops a path
        // that begins with `-` reading as a flag, and [`run_bytes`] keeps
        // the name byte-exact — the file restored is the one status named.
        // The index is the source, so a staged version survives; see the
        // trait method for where that line sits.
        run_bytes(&self.root, &[b"checkout", b"--", path]).map(|_| ())
    }

    fn checkout_file_from(&self, sha: &[u8], path: &[u8]) -> Result<()> {
        refuse_dashes(sha)?;
        run_bytes(&self.root, &[b"checkout", sha, b"--", path]).map(|_| ())
    }

    fn remove_untracked(&self, path: &[u8]) -> Result<()> {
        // A filesystem deletion and deliberately not a git command: nothing
        // about an untracked file lives in git's object database. Bytes
        // through [`join_raw`], or the read would stat a decoded near-miss
        // of somebody's real filename; the message decodes lossily because
        // it is human text and never aimed back at anything.
        //
        // The one verb that touches the filesystem directly is also the one
        // that fences where it may touch it. `join` treats an absolute path
        // as a replacement for the root, so the guard sits on the JOINED
        // result — the thing about to be unlinked — and `..` is refused in
        // the raw bytes, which a lexical prefix check cannot see through.
        if path.starts_with(b"/") || path.split(|b| *b == b'/').any(|c| c == b"..") {
            return Err(format!(
                "not inside this repository: {}",
                String::from_utf8_lossy(path)
            ));
        }
        let at = join_raw(&self.root, path);
        if !at.starts_with(&self.root) {
            return Err(format!(
                "not inside this repository: {}",
                String::from_utf8_lossy(path)
            ));
        }
        std::fs::remove_file(&at).map_err(|e| format!("could not delete {}: {e}", at.display()))
    }

    fn ignore(&self, path: &[u8]) -> Result<()> {
        let Some(line) = ignore_line(path) else {
            // No spelling exists, so nothing honest can be written: said,
            // where errors are shown, instead of a line that ignores
            // nothing. The name decodes lossily because it is prose in an
            // error message and never aimed back at the filesystem.
            return Err(format!(
                "gitignore matches a line at a time; a name with a line \
                 break cannot be ignored ({})",
                String::from_utf8_lossy(path)
            ));
        };
        let at = join_raw(&self.root, b".gitignore");
        // Absent and unreadable are the same answer here: an empty file to
        // append to. A .gitignore this process cannot read it can hardly
        // have written, and refusing to ignore over it would be noise.
        let mut next = std::fs::read(&at).unwrap_or_default();
        if next.split(|b| *b == b'\n').any(|existing| existing == line) {
            return Ok(());
        }
        // Whatever the file ended with, the new line starts on its own: a
        // missing final newline is the ordinary state of a hand-edited one,
        // and gluing onto it would silently extend somebody's last pattern.
        if !next.is_empty() && !next.ends_with(b"\n") {
            next.push(b'\n');
        }
        next.extend_from_slice(&line);
        next.push(b'\n');
        std::fs::write(&at, next).map_err(|e| format!("could not write {}: {e}", at.display()))
    }

    fn stage_many(&self, paths: &[&[u8]]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        self.run_chunked(&[b"add", b"--"], paths)
    }

    fn unstage_many(&self, paths: &[&[u8]]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        self.run_chunked(&[b"reset", b"-q", b"HEAD", b"--"], paths)
    }

    fn stage_patch(&self, patch: &[u8]) -> Result<()> {
        if patch.is_empty() {
            return Err("an empty patch stages nothing".into());
        }
        // `--whitespace=nowarn` because a synthesized patch's whitespace is
        // exactly what the diff showed — a warning about it would be git
        // relitigating a decision already on screen.
        run_stdin(
            &self.root,
            &[b"apply", b"--cached", b"--whitespace=nowarn", b"-"],
            patch,
        )
    }

    fn unstage_patch(&self, patch: &[u8]) -> Result<()> {
        if patch.is_empty() {
            return Err("an empty patch unstages nothing".into());
        }
        run_stdin(
            &self.root,
            &[
                b"apply",
                b"--cached",
                b"--reverse",
                b"--whitespace=nowarn",
                b"-",
            ],
            patch,
        )
    }

    fn discard_patch(&self, patch: &[u8]) -> Result<()> {
        if patch.is_empty() {
            return Err("an empty patch discards nothing".into());
        }
        // The worktree half of the same text: `--reverse` with no
        // `--cached`, so the index stands still while the working tree gives
        // the hunk's lines back. See the trait method for where destruction
        // is confirmed.
        run_stdin(
            &self.root,
            &[b"apply", b"--reverse", b"--whitespace=nowarn", b"-"],
            patch,
        )
    }

    fn apply_patch(&self, patch: &[u8]) -> Result<()> {
        if patch.is_empty() {
            return Err("an empty patch applies nothing".into());
        }
        run_stdin(&self.root, &[b"apply", b"--whitespace=nowarn", b"-"], patch)
    }

    fn commit_files(&self, sha: &[u8]) -> Result<Vec<(char, Vec<u8>)>> {
        refuse_dashes(sha)?;
        let out = run_bytes(
            &self.root,
            &[
                b"diff-tree",
                b"--no-commit-id",
                b"--name-status",
                b"-r",
                b"-M",
                b"-z",
                sha,
            ],
        )?;
        // `-z` NUL-separates every field: a status letter, then its paths
        // — one path, or two when the letter is a rename (`R100`, old,
        // new). Bytes throughout, because a path is not text until drawn.
        let mut fields = out.split(|b| *b == 0);
        let mut files = Vec::new();
        while let Some(status) = fields.next() {
            if status.is_empty() {
                continue;
            }
            let letter = status[0] as char;
            let first = fields.next().unwrap_or_default();
            let path = if letter == 'R' {
                fields.next().unwrap_or_default()
            } else {
                first
            };
            if path.is_empty() {
                continue;
            }
            files.push((letter, path.to_vec()));
        }
        Ok(files)
    }

    fn index_blob_oid(&self, path: &[u8]) -> Result<Option<String>> {
        tree_blob_oid(&self.root, b":0", path)
    }

    fn head_blob_oid(&self, path: &[u8]) -> Result<Option<String>> {
        tree_blob_oid(&self.root, b"HEAD", path)
    }

    fn checkout(&self, name: &[u8]) -> Result<()> {
        // `-q` keeps git's "Switched to branch" off our error band's road;
        // the name rides bare — see the trait method for why no `--` sits in
        // front of it, and [`refuse_dashes`] for what does stand guard.
        refuse_dashes(name)?;
        run_bytes(&self.root, &[b"checkout", b"-q", name]).map(|_| ())
    }

    fn create_branch(&self, name: &[u8], start: Option<&[u8]>) -> Result<()> {
        if !nameable(name) {
            return Err("a branch needs a name".into());
        }
        refuse_dashes(name)?;
        // The start point is a revspec and rides argv too; a rev never
        // begins with `-` any more than a refname does.
        if let Some(start) = start {
            refuse_dashes(start)?;
        }
        match start {
            Some(start) => run_bytes(&self.root, &[b"branch", name, start]),
            None => run_bytes(&self.root, &[b"branch", name]),
        }
        .map(|_| ())
    }

    fn delete_branch(&self, name: &[u8], force: bool) -> Result<()> {
        let flag: &[u8] = match force {
            true => b"-D",
            false => b"-d",
        };
        refuse_dashes(name)?;
        run_bytes(&self.root, &[b"branch", flag, name]).map(|_| ())
    }

    fn rename_branch(&self, from: &[u8], to: &[u8]) -> Result<()> {
        if !nameable(to) {
            return Err("a branch needs a name".into());
        }
        refuse_dashes(from)?;
        refuse_dashes(to)?;
        run_bytes(&self.root, &[b"branch", b"-m", from, to]).map(|_| ())
    }

    fn commit(&self, message: &str) -> Result<String> {
        self.commit_via(&[b"commit", b"--file=-"], message)
    }

    fn commit_fixup(&self, sha: &[u8], kind: FixupKind) -> Result<String> {
        refuse_dashes(sha)?;
        let flag = [kind.flag().as_bytes(), sha].concat();
        run_bytes(&self.root, &[b"commit", &flag])?;
        let out = run(&self.root, &["rev-parse", "HEAD"])?;
        Ok(lossy(trimmed(&out)))
    }

    fn stash_push(&self, message: Option<&str>) -> Result<usize> {
        self.stash_push_scoped(message, &StashScope::Tracked)
    }

    fn stash_push_scoped(&self, message: Option<&str>, scope: &StashScope) -> Result<usize> {
        // What `stash@{0}` resolves to before the push. Git answers "nothing
        // to stash" with exit 0 and one localized sentence on stdout — no
        // flag makes it machine-readable — so the only honest test of whether
        // a stash was created is whether the top of the stack moved. Two
        // cheap rev-parses around a rare write, and no prose parsing to go
        // wrong in another locale.
        let before = self.stash_head();
        let mut args: Vec<&[u8]> = vec![b"stash", b"push"];
        args.extend(scope.flags().iter().map(|flag| flag.as_bytes()));
        if let Some(m) = message {
            args.push(b"-m");
            args.push(m.as_bytes());
        }
        // The pathspec goes last, behind `--`, which is also what makes a
        // path beginning with `-` safe here without a refusal of its own:
        // everything after the separator is a path to git, whatever it looks
        // like.
        if let Some(path) = scope.path() {
            args.push(b"--");
            args.push(path.as_bytes());
        }
        let ran = run_bytes(&self.root, &args);
        let moved = self.stash_head() != before;
        match (ran, moved) {
            (Ok(_), true) => Ok(0),
            (Ok(_), false) => Err(format!(
                "nothing to stash: {} has no changes",
                scope.label()
            )),
            // Git failed *after* writing the entry — `--staged` against a
            // path with changes on both sides is the way in. Nothing was
            // taken out of the index or the working tree, and the entry it
            // wrote is on the stack: both facts, behind git's own words.
            (Err(e), true) => Err(format!(
                "{e} — the entry was recorded, and the index and working tree are untouched"
            )),
            (Err(e), false) => Err(e),
        }
    }

    fn stash_apply(&self, index: usize) -> Result<()> {
        run_bytes(
            &self.root,
            &[b"stash", b"apply", stash_ref(index).as_slice()],
        )
        .map(|_| ())
    }

    fn stash_pop(&self, index: usize) -> Result<()> {
        run_bytes(&self.root, &[b"stash", b"pop", stash_ref(index).as_slice()]).map(|_| ())
    }

    fn stash_drop(&self, index: usize) -> Result<()> {
        run_bytes(
            &self.root,
            &[b"stash", b"drop", stash_ref(index).as_slice()],
        )
        .map(|_| ())
    }

    fn stash_apply_id(&self, id: &StashId) -> Result<()> {
        self.stash_apply(self.stash_position(id)?)
    }

    fn stash_pop_id(&self, id: &StashId) -> Result<()> {
        self.stash_pop(self.stash_position(id)?)
    }

    fn stash_drop_id(&self, id: &StashId) -> Result<()> {
        self.stash_drop(self.stash_position(id)?)
    }

    fn stash_rename(&self, id: &StashId, message: &str) -> Result<()> {
        if message.trim().is_empty() {
            return Err("a stash needs a message".into());
        }
        let at = self.stash_position(id)?;
        // Store first, drop second, and never the other way round: between
        // the two the commit is named by two reflog entries, so a failure in
        // the middle leaves the stash listed twice rather than not at all.
        // The store lands on top, which shifts every entry under it — this
        // one included — up by one, so the drop aims at `at + 1`.
        run(&self.root, &["stash", "store", "-m", message, &id.commit])?;
        self.stash_drop(at + 1)
    }

    fn stash_branch(&self, id: &StashId, name: &[u8]) -> Result<()> {
        if !nameable(name) {
            return Err("a branch needs a name".into());
        }
        refuse_dashes(name)?;
        // Addressed by `stash@{n}` rather than by the commit for the third
        // of the three things this verb does: handed a raw object id git
        // makes the branch and applies the entry, then leaves it standing,
        // because there is no reflog entry it could delete.
        let at = self.stash_position(id)?;
        run_bytes(
            &self.root,
            &[b"stash", b"branch", name, stash_ref(at).as_slice()],
        )
        .map(|_| ())
    }

    fn reset(&self, mode: ResetMode, target: &[u8]) -> Result<()> {
        // Mixed is git's default when the flag is left off; spelled anyway,
        // for the same reason an argument-less fetch is `--all` — what the
        // verb means is said, never inherited from a default that could
        // drift. `-q` keeps git's position summary off the error band's road.
        refuse_dashes(target)?;
        // The flag comes from [`ResetMode::flag`] itself — the spelling
        // lives in `core` beside the type, and this is not a second table
        // to keep in step with it.
        run_bytes(
            &self.root,
            &[b"reset", b"-q", mode.flag().as_bytes(), target],
        )
        .map(|_| ())
    }

    fn revert(&self, commit: &[u8]) -> Result<()> {
        // `--no-edit` because the inverse commit gets git's own summary of
        // what it undoes — composing a message is a prompt this verb has no
        // field for, and "Revert \"<original subject>\"" says more than an
        // empty one would. A conflict refuses below with git's own words and
        // leaves its question in the working tree.
        refuse_dashes(commit)?;
        run_bytes(&self.root, &[b"revert", b"--no-edit", commit]).map(|_| ())
    }

    fn amend(&self, message: &str) -> Result<String> {
        // The same two refusals commit makes, said before anything runs: an
        // empty message names the wrong failure only after a process, and an
        // unborn branch has nothing to rewrite — git's answer there ("fatal:
        // bad default revision" or worse) describes no state the reader
        // recognises.
        if message.trim().is_empty() {
            return Err("a commit needs a message".into());
        }
        if let HeadState::Branch { commit: None, .. } = self.head()? {
            return Err("nothing to amend: this branch has no commits yet".into());
        }
        self.commit_via(&[b"commit", b"--amend", b"-q", b"--file=-"], message)
    }

    fn amend_no_edit(&self) -> Result<String> {
        if let HeadState::Branch { commit: None, .. } = self.head()? {
            return Err("nothing to amend: this branch has no commits yet".into());
        }
        run_bytes(&self.root, &[b"commit", b"--amend", b"--no-edit", b"-q"])
            .map_err(|e| format!("git commit --amend --no-edit: {e}"))?;
        let sha = run(&self.root, &["rev-parse", "HEAD"])?;
        Ok(lossy(trimmed(&sha)))
    }

    fn graft_empties(&self, sha: &[u8]) -> Result<bool> {
        refuse_dashes(sha)?;
        // `write-tree` reads the index as staged — no commit, no hook,
        // no movement — and the parent's tree is what the amend would
        // collapse onto. Equal trees mean the commit's every change just
        // left through the graft. A root commit has no parent: its
        // emptiness is the empty tree's hash, asked of git itself rather
        // than canned here.
        let staged = run(&self.root, &["write-tree"])?;
        let parent_rev = [sha.to_vec(), b"^^{tree}".to_vec()].concat();
        let parent = match run_bytes(&self.root, &[b"rev-parse", &parent_rev]) {
            Ok(tree) => tree,
            Err(_) => run(&self.root, &["hash-object", "-t", "tree", "/dev/null"])?,
        };
        Ok(trimmed(&staged) == trimmed(&parent))
    }

    fn reset_author(&self) -> Result<()> {
        // The amend's own guard, minus the message: an unborn branch has no
        // commit to re-author, and git's answer there names nothing a person
        // can act on. `--no-edit` keeps the message byte-identical.
        //
        // `--only` is load-bearing and was measured, not reasoned: a bare
        // `--amend` takes the index with it, so re-authoring with a file
        // staged folded that file into HEAD — a keypress that fixes a name
        // silently committing somebody's work in progress. With `--only`
        // and no pathspec the staged path stays staged and HEAD keeps
        // exactly the tree it had.
        if let HeadState::Branch { commit: None, .. } = self.head()? {
            return Err("nothing to re-author: this branch has no commits yet".into());
        }
        run_bytes(
            &self.root,
            &[
                b"commit",
                b"--amend",
                b"-q",
                b"--no-edit",
                b"--reset-author",
                b"--only",
            ],
        )
        .map(|_| ())
    }

    fn reword_head(&self, message: &str) -> Result<()> {
        if message.trim().is_empty() {
            return Err("a commit needs a message".into());
        }
        if let HeadState::Branch { commit: None, .. } = self.head()? {
            return Err("nothing to reword: this branch has no commits yet".into());
        }
        self.commit_via(
            &[b"commit", b"--amend", b"-q", b"--only", b"--file=-"],
            message,
        )
        .map(|_| ())
    }

    fn rebase_todo(&self, upstream: &[u8], script: &TodoScript) -> Result<()> {
        // The plan is checked before anything runs: a refusal that names the
        // action beats a background job hung on an editor nobody can see.
        script.validate()?;
        self.run_todo(upstream, script)
    }

    fn rebase_plan(&self, plan: &Plan) -> Result<()> {
        plan.validate()?;
        // `fixup -C` is the one spelling in this vocabulary a git older than
        // 2.32 does not know, and its answer to one is to leave the rebase
        // standing on an unparseable todo — a state the reader then has to
        // clean up after a keypress that only meant "keep this message".
        // One `git --version` before anything starts turns that into a
        // sentence, and it runs only for a plan that actually asks.
        if plan.keeps_a_message() && !self.git_at_least(2, 32) {
            return Err(
                "keeping the folded commit's message needs git 2.32 or newer                  (it is git's `fixup -C`); squash keeps both messages here"
                    .into(),
            );
        }
        // The message files outlive the script and die with the rebase: git
        // reads each one when its `exec` line runs, which is somewhere in
        // the middle of the process below.
        let mut scratch: Vec<PathBuf> = Vec::new();
        let script = plan.script(&mut |entry| {
            let mut out = Vec::new();
            if let Some(message) = &entry.message {
                use std::os::unix::ffi::OsStrExt;
                let at = write_private_tmpfile("message", message.clone())?;
                let quoted = shell_quote(at.as_os_str().as_bytes());
                scratch.push(at);
                // `--only` for the same measured reason
                // [`reset_author`](Self::reset_author) takes it: a bare
                // `--amend` folds the index into the commit, and a keypress
                // that said *reword* must not commit anything.
                out.push(format!("git commit --amend --quiet --only -F {quoted}").into_bytes());
            }
            if entry.amend == Some(gitten_core::rebase::Amend::ResetAuthor) {
                out.push(b"git commit --amend --quiet --only --no-edit --reset-author".to_vec());
            }
            Ok(out)
        });
        let ran = script.and_then(|script| self.run_todo(plan.upstream(), &script));
        for at in scratch {
            let _ = std::fs::remove_file(at);
        }
        ran
    }

    fn rebase_onto_base(&self, onto: &[u8], base: &[u8]) -> Result<()> {
        refuse_dashes(onto)?;
        refuse_dashes(base)?;
        run_bytes(&self.root, &[b"rebase", b"-q", b"--onto", onto, base]).map(|_| ())
    }

    fn nuke_worktree(&self) -> Result<()> {
        // An unborn branch has no HEAD to reset to, and git's own answer
        // there ("fatal: ambiguous argument 'HEAD'") names nothing a person
        // can act on. The clean still runs: an untracked file is exactly
        // what an unborn branch's working tree is made of.
        if !matches!(self.head()?, HeadState::Branch { commit: None, .. }) {
            run_bytes(&self.root, &[b"reset", b"-q", b"--hard", b"HEAD"])?;
        }
        run_bytes(&self.root, &[b"clean", b"-q", b"-f", b"-d"]).map(|_| ())
    }
    fn rebase_onto(&self, upstream: &[u8]) -> Result<()> {
        refuse_dashes(upstream)?;
        run_bytes(&self.root, &[b"rebase", b"-q", upstream]).map(|_| ())
    }

    fn rebase_abort(&self) -> Result<()> {
        run_env(
            &self.root,
            &[b"rebase", b"--abort"],
            &[("GIT_SEQUENCE_EDITOR", "true")],
        )
        .map(|_| ())
    }

    fn rebase_continue(&self) -> Result<()> {
        run_env(
            &self.root,
            &[b"rebase", b"--continue"],
            &[("GIT_SEQUENCE_EDITOR", "true"), ("GIT_EDITOR", "true")],
        )
        .map(|_| ())
    }

    fn rebase_in_progress(&self) -> bool {
        ["rebase-merge", "rebase-apply"]
            .iter()
            .any(|state| self.git_state_exists(state))
    }

    fn cherry_pick(&self, sha: &[u8]) -> Result<()> {
        // One index and one sequencer: a second start cannot share them with
        // the first, and refusing before any process runs says so in words
        // that name the way out — finish or abort — where git's own answer
        // to a second start arrives only after disturbing the first.
        if self.cherry_pick_in_progress() {
            return Err("a cherry-pick is already in progress; finish or abort it \
                 before starting another"
                .into());
        }
        // The sha is a revspec and rides argv like every name-shaped word;
        // see [`refuse_dashes`] for what stands guard.
        refuse_dashes(sha)?;
        run_bytes(&self.root, &[b"cherry-pick", sha]).map(|_| ())
    }

    fn cherry_pick_range(&self, shas: &[Vec<u8>]) -> Result<()> {
        // The single pick's guard, then every sha's: a second start inside
        // a standing pick would disturb the first, and a bare `cherry-pick`
        // with no shas means "continue" in git's argv — a different verb
        // wearing this one's shape, refused here rather than run by
        // accident. Each sha is a revspec under the same dash guard.
        if self.cherry_pick_in_progress() {
            return Err("a cherry-pick is already in progress; finish or abort it \
                 before starting another"
                .into());
        }
        if shas.is_empty() {
            return Err("nothing copied to cherry-pick".into());
        }
        for sha in shas {
            refuse_dashes(sha)?;
        }
        let mut argv: Vec<&[u8]> = Vec::with_capacity(shas.len() + 1);
        argv.push(b"cherry-pick");
        argv.extend(shas.iter().map(Vec::as_slice));
        run_bytes(&self.root, &argv).map(|_| ())
    }

    fn cherry_pick_abort(&self) -> Result<()> {
        run_bytes(&self.root, &[b"cherry-pick", b"--abort"]).map(|_| ())
    }

    fn cherry_pick_continue(&self) -> Result<()> {
        run_env(
            &self.root,
            &[b"cherry-pick", b"--continue"],
            &[("GIT_EDITOR", "true")],
        )
        .map(|_| ())
    }

    fn cherry_pick_in_progress(&self) -> bool {
        ["CHERRY_PICK_HEAD", "sequencer"]
            .iter()
            .any(|state| self.git_state_exists(state))
    }

    fn merge(&self, target: &[u8], squash: bool) -> Result<()> {
        if let Some(operation) = self.operation() {
            return Err(format!(
                "a {} is in progress; finish or abort it before starting another",
                operation.kind.word()
            ));
        }
        refuse_dashes(target)?;
        // --no-edit: a client merge carries its own words ("Merge branch
        // 'x'") and never opens an editor; the flag is a no-op where git
        // would not prompt and the difference between an invisible hang and
        // a finished write where it would.
        let mut args: Vec<&[u8]> = vec![b"merge", b"--no-edit"];
        if squash {
            args.insert(1, b"--squash");
        }
        args.push(target);
        run_bytes(&self.root, &args).map(|_| ())
    }

    fn merge_abort(&self) -> Result<()> {
        run_bytes(&self.root, &[b"merge", b"--abort"]).map(|_| ())
    }

    fn merge_continue(&self) -> Result<()> {
        run_env(
            &self.root,
            &[b"merge", b"--continue"],
            &[("GIT_EDITOR", "true")],
        )
        .map(|_| ())
    }

    fn merge_in_progress(&self) -> bool {
        self.git_state_exists("MERGE_HEAD")
    }

    fn rebase_skip(&self) -> Result<()> {
        run_env(
            &self.root,
            &[b"rebase", b"--skip"],
            &[("GIT_SEQUENCE_EDITOR", "true"), ("GIT_EDITOR", "true")],
        )
        .map(|_| ())
    }

    fn revert_abort(&self) -> Result<()> {
        run_bytes(&self.root, &[b"revert", b"--abort"]).map(|_| ())
    }

    fn revert_continue(&self) -> Result<()> {
        run_env(
            &self.root,
            &[b"revert", b"--continue"],
            &[("GIT_EDITOR", "true")],
        )
        .map(|_| ())
    }

    fn revert_in_progress(&self) -> bool {
        self.git_state_exists("REVERT_HEAD")
    }

    fn resolve(&self, path: &[u8], side: Side) -> Result<()> {
        // A path rides argv like every name-shaped word; the stage readers
        // below take it through git's own revspec spelling.
        refuse_dashes(path)?;
        match side {
            Side::Keep => run_bytes(&self.root, &[b"add", b"--", path]).map(|_| ()),
            Side::Both => {
                // Stage revspecs are bytes too — ":2:" + the path, never a
                // lossy string. git's own answer when a stage is absent (a
                // delete/modify pair) names the missing stage verbatim.
                let stage = |n: u8| {
                    let mut rev: Vec<u8> = format!(":{n}:").into_bytes();
                    rev.extend_from_slice(path);
                    run_bytes(&self.root, &[b"show", &rev])
                };
                let ours = stage(2)?;
                let theirs = stage(3)?;
                let mut text = ours;
                if !text.ends_with(b"\n") {
                    text.push(b'\n');
                }
                text.extend_from_slice(&theirs);
                // The working tree carries the answer before the index
                // records it, so what the reader sees is what got staged.
                let at = join_raw(&self.root, path);
                std::fs::write(&at, &text)
                    .map_err(|e| format!("could not write {}: {e}", at.display()))?;
                run_bytes(&self.root, &[b"add", b"--", path]).map(|_| ())
            }
            Side::Ours | Side::Theirs => {
                let which: &[u8] = match side {
                    Side::Ours => b"--ours",
                    _ => b"--theirs",
                };
                let want = match side {
                    Side::Ours => 2,
                    _ => 3,
                };
                // The stage decides the verb, before anything runs. A stage
                // that exists: its content becomes the answer, checkout
                // then add — and a checkout that fails anyway comes back as
                // the error it is. One that does not: that side's answer
                // *is* the deletion, and only that case reaches `git rm
                // -f` — because "the working tree refused" silently turning
                // into "the file was deleted" is how a resolution eats a
                // file nobody asked to remove.
                let have = self
                    .unmerged(path)
                    .is_ok_and(|stages| stages.iter().any(|stage| stage.stage == want));
                if !have {
                    run_bytes(&self.root, &[b"rm", b"-f", b"--", path]).map(|_| ())
                } else {
                    run_bytes(&self.root, &[b"checkout", which, b"--", path])
                        .and_then(|_| run_bytes(&self.root, &[b"add", b"--", path]))
                        .map(|_| ())
                }
            }
        }
    }

    fn unmerged(&self, path: &[u8]) -> Result<Vec<UnmergedStage>> {
        refuse_dashes(path)?;
        // `-z` because a path may hold anything but NUL; the record shape is
        // `mode SP oid SP stage TAB path NUL`, and the path on the record is
        // the one asked for — checked, not trusted, because a pathspec that
        // matched more than one name would quietly answer with somebody
        // else's stages.
        let raw = run_bytes(&self.root, &[b"ls-files", b"-u", b"-z", b"--", path])?;
        let mut stages = Vec::new();
        for record in raw.split(|&b| b == 0) {
            if record.is_empty() {
                continue;
            }
            let Some(tab) = record.iter().position(|&b| b == b'\t') else {
                return Err("git ls-files -u answered a record without a path".into());
            };
            let head = String::from_utf8_lossy(&record[..tab]).into_owned();
            let mut fields = head.split(' ');
            let (Some(mode), Some(oid), Some(stage), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(format!(
                    "git ls-files -u answered a record that is not mode, oid, stage: {head:?}"
                ));
            };
            let stage: u8 = stage
                .parse()
                .map_err(|_| format!("stage {stage:?} is not a number"))?;
            stages.push(UnmergedStage {
                mode: mode.to_string(),
                oid: oid.to_string(),
                stage,
            });
        }
        stages.sort_by_key(|s| s.stage);
        Ok(stages)
    }

    fn conflict_file(&self, path: &[u8]) -> Result<gitten_core::conflict::ConflictFile> {
        refuse_dashes(path)?;
        let at = join_raw(&self.root, path);
        let bytes =
            std::fs::read(&at).map_err(|e| format!("could not read {}: {}", at.display(), e))?;
        Ok(gitten_core::conflict::ConflictFile::parse(
            gitten_core::status::PathBytes::from_bytes(path),
            bytes,
        ))
    }

    fn resolve_hunks(
        &self,
        path: &[u8],
        choices: &[(usize, gitten_core::conflict::Answer)],
    ) -> Result<()> {
        refuse_dashes(path)?;
        let at = join_raw(&self.root, path);
        let bytes =
            std::fs::read(&at).map_err(|e| format!("could not read {}: {e}", at.display()))?;
        // The parse is the freshness check: the answers were composed
        // against a snapshot of this file, and a file whose regions moved —
        // resolved elsewhere, re-merged, edited by hand — refuses here
        // rather than applying a choice to the wrong region.
        let file = gitten_core::conflict::ConflictFile::parse(
            gitten_core::status::PathBytes::from_bytes(path),
            bytes,
        );
        if !file.is_conflicted() {
            return Err(
                "the file carries no conflict markers now — resolve it whole with the file-level answers".into(),
            );
        }
        if file.is_nested() {
            // A region inside another has no disjoint span to splice —
            // refused with the same remedy as the unmarked file, because
            // the remedy is the same: the file-level answers.
            return Err(
                "the file's conflicts nest — resolve it whole with the file-level answers".into(),
            );
        }
        if choices.iter().any(|(i, _)| *i >= file.regions.len()) {
            return Err(
                "the conflict moved under the keyboard — reopen the file and answer again".into(),
            );
        }
        let combined = gitten_core::conflict::apply(&file.bytes, &file.regions, choices)?;
        // The working tree carries the answer before the index records it,
        // so what the reader sees is what got staged.
        std::fs::write(&at, &combined)
            .map_err(|e| format!("could not write {}: {e}", at.display()))?;
        run_bytes(&self.root, &[b"add", b"--", path]).map(|_| ())
    }

    fn restore_conflict(
        &self,
        path: &[u8],
        bytes: Vec<u8>,
        stages: &[UnmergedStage],
    ) -> Result<()> {
        refuse_dashes(path)?;
        let at = join_raw(&self.root, path);
        // git's own machinery first: `checkout -m` recreates the conflict
        // from the same inputs the original merge read, with the conflict
        // flags every reader agrees on — `ls-files -u` alone is not that,
        // and a restore that left status spelling the path as merely
        // modified would drop it from the conflict list it is supposed to
        // rejoin.
        if run_bytes(&self.root, &[b"checkout", b"-m", b"--", path]).is_ok() {
            // The recreated conflict should be the snapshot byte for byte —
            // same stages, same inputs — and the snapshot is what the
            // session answered from, so it is what the worktree shows.
            std::fs::write(&at, &bytes)
                .map_err(|e| format!("could not write {}: {e}", at.display()))?;
            return Ok(());
        }
        // No merge to re-run (the operation's refs are gone, or the
        // conflict outlived them): the captured stages are the fallback —
        // written by id, the contents never having moved. The index is
        // exactly as it was; only status's spelling of it is coarser.
        std::fs::write(&at, &bytes)
            .map_err(|e| format!("could not write {}: {e}", at.display()))?;
        if stages.is_empty() {
            return Ok(());
        }
        let mut input = Vec::new();
        for stage in stages {
            input.extend_from_slice(stage.mode.as_bytes());
            input.push(b' ');
            input.extend_from_slice(stage.oid.as_bytes());
            input.push(b' ');
            input.extend_from_slice(stage.stage.to_string().as_bytes());
            input.push(b'\t');
            input.extend_from_slice(path);
            input.push(b'\n');
        }
        run_stdin(&self.root, &[b"update-index", b"--index-info"], &input)
    }

    fn create_tag(&self, name: &[u8], target: &[u8], message: Option<&str>) -> Result<()> {
        if !nameable(name) {
            return Err("a tag needs a name".into());
        }
        refuse_dashes(name)?;
        // The target is a revspec and rides argv too; a rev never begins
        // with `-` any more than a refname does.
        refuse_dashes(target)?;
        match message {
            // `-a --file=-` is `-m`'s stdin spelling: same annotated tag,
            // prose byte-for-byte instead of an argv-escaping exercise.
            Some(message) => run_stdin(
                &self.root,
                &[b"tag", b"-a", b"--file=-", name, target],
                message.as_bytes(),
            ),
            None => run_bytes(&self.root, &[b"tag", name, target]).map(|_| ()),
        }
    }

    fn delete_tag(&self, name: &[u8]) -> Result<()> {
        refuse_dashes(name)?;
        run_bytes(&self.root, &[b"tag", b"-d", name]).map(|_| ())
    }

    fn push(&self, remote: &[u8], branch: &[u8]) -> Result<()> {
        refuse_dashes(remote)?;
        refuse_dashes(branch)?;
        // The flag rides only when the branches read proves absence — the
        // same read the branches panel draws its tracking pairs from, so a
        // verb and a pane cannot disagree about what tracks what. A read
        // that failed proves nothing either way, and pushing bare rewrites
        // nothing, so absence of proof means absence of the flag.
        let tracked = self
            .branches()
            .ok()
            .and_then(|all| {
                all.iter()
                    .find(|b| b.name.as_bytes() == branch)
                    .map(|b| b.upstream.is_some())
            })
            .unwrap_or(false);
        let argv: &[&[u8]] = match tracked {
            true => &[b"push", b"-q", remote, branch],
            false => &[b"push", b"-q", b"--set-upstream", remote, branch],
        };
        run_bytes(&self.root, argv).map(|_| ())
    }

    fn push_tag(&self, remote: &[u8], name: &[u8]) -> Result<()> {
        refuse_dashes(remote)?;
        refuse_dashes(name)?;
        // `push <remote> tag <name>`: the `tag` word is what keeps a tag
        // named like a branch from pushing the branch instead. Bytes end
        // to end, like every other push-shaped verb.
        run_bytes(&self.root, &[b"push", remote, b"tag", name]).map(|_| ())
    }

    fn delete_remote_branch(&self, remote: &[u8], branch: &[u8]) -> Result<()> {
        refuse_dashes(remote)?;
        refuse_dashes(branch)?;
        // `--delete` names the remote-tracking branch's *source*, never a
        // local ref: the local branch of the same name survives, which is
        // what makes this the remote half of branch deletion rather than
        // the whole of it.
        run_bytes(&self.root, &[b"push", remote, b"--delete", branch]).map(|_| ())
    }

    fn move_head(&self, target: &[u8], message: &str) -> Result<()> {
        if target.first() == Some(&b'-') {
            return Err("a revision never begins with `-`".into());
        }
        // `update-ref -m`, not a reset flag: pointing HEAD's ref at the
        // target moves neither the index nor the working tree, which is
        // the whole of undo's promise — the reader's uncommitted work is
        // exactly where they left it. The message rides `-m` as one argv,
        // so our own undo/redo sentences are exact strings the reflog can
        // later be asked for, not substrings of git's own prose.
        run_bytes(
            &self.root,
            &[b"update-ref", b"-m", message.as_bytes(), b"HEAD", target],
        )
        .map(|_| ())
    }

    fn pull(&self) -> Result<()> {
        // Everything specific — which branch, which upstream, what a
        // divergence means — is git's to resolve from the repository's own
        // configuration, which is also why there is no name here to guard:
        // nothing we chose rides argv. `--ff-only` is the one word added,
        // because moving a branch sideways without being asked is exactly
        // what a client must never do quietly; git's refusal to move at all
        // is surfaced verbatim by [`run_bytes`], tree intact.
        let argv: Vec<&[u8]> = gitten_core::sync::PULL_ARGS
            .iter()
            .map(|a| a.as_bytes())
            .collect();
        run_bytes(&self.root, &argv).map(|_| ())
    }

    fn fetch(&self, remote: Option<&[u8]>) -> Result<()> {
        match remote {
            Some(remote) => {
                refuse_dashes(remote)?;
                run_bytes(&self.root, &[b"fetch", b"-q", remote]).map(|_| ())
            }
            // Spelled `--all` rather than left off: what an argument-less
            // fetch covers has drifted across git versions and depends on
            // config besides, and "every remote this repository knows"
            // should be said, not inherited.
            None => run_bytes(&self.root, &[b"fetch", b"-q", b"--all"]).map(|_| ()),
        }
    }

    fn fetch_refspec(&self, remote: &[u8], src: &[u8], dst: &[u8]) -> Result<()> {
        refuse_dashes(remote)?;
        refuse_dashes(src)?;
        refuse_dashes(dst)?;
        // One argv token, `+src:refs/heads/dst`, joined here: the `+`
        // is the force-update, and the destination is spelled as the
        // branch the caller named, never as a bare ref a caller could
        // aim at `HEAD` or a remote-tracking ref instead.
        let mut spec = b"+".to_vec();
        spec.extend_from_slice(src);
        spec.extend_from_slice(b":refs/heads/");
        spec.extend_from_slice(dst);
        run_bytes(&self.root, &[b"fetch", b"-q", remote, &spec]).map(|_| ())
    }

    fn checkout_tracking(&self, remote: &[u8], branch: &[u8]) -> Result<()> {
        refuse_dashes(remote)?;
        refuse_dashes(branch)?;
        // One argv token, `remote/branch`, joined here rather than in a
        // shell: the two halves are the model's because a remote name may
        // carry a slash, and the joined spelling is what git resolves.
        let mut full = remote.to_vec();
        full.push(b'/');
        full.extend_from_slice(branch);
        // `--track` creates the local branch of the same name and the
        // tracking link in one move; a local branch of that name already
        // existing is git's own refusal, surfaced verbatim.
        run_bytes(&self.root, &[b"checkout", b"-q", b"--track", &full]).map(|_| ())
    }

    fn checkout_previous(&self) -> Result<()> {
        // The `-` is a literal argv token — git's own spelling of "wherever
        // HEAD was before this", resolved from the reflog — and not a name
        // of ours, so [`refuse_dashes`] has nothing to guard here.
        run_bytes(&self.root, &[b"checkout", b"-q", b"-"]).map(|_| ())
    }

    fn checkout_force(&self, name: &[u8]) -> Result<()> {
        refuse_dashes(name)?;
        run_bytes(&self.root, &[b"checkout", b"-q", b"-f", name]).map(|_| ())
    }

    fn set_upstream(&self, local: &[u8], remote: &[u8], branch: &[u8]) -> Result<()> {
        refuse_dashes(local)?;
        refuse_dashes(remote)?;
        refuse_dashes(branch)?;
        let mut full = remote.to_vec();
        full.push(b'/');
        full.extend_from_slice(branch);
        run_bytes(&self.root, &[b"branch", b"--set-upstream-to", &full, local]).map(|_| ())
    }

    fn unset_upstream(&self, local: &[u8]) -> Result<()> {
        refuse_dashes(local)?;
        run_bytes(&self.root, &[b"branch", b"--unset-upstream", local]).map(|_| ())
    }

    fn fast_forward(&self, local: &[u8], remote: &[u8], branch: &[u8]) -> Result<()> {
        refuse_dashes(local)?;
        refuse_dashes(remote)?;
        refuse_dashes(branch)?;
        let mut full = remote.to_vec();
        full.push(b'/');
        full.extend_from_slice(branch);
        // The shape is HEAD's own: a checked-out branch cannot be updated
        // through a fetch refspec (git refuses to fetch into it), so it
        // merges; every other branch takes the fetch spelling, which is
        // fast-forward-only by construction — a refspec without `+` refuses
        // to move a branch sideways. HEAD is read here, fresh, rather than
        // remembered by the caller: the pane's row was drawn a moment ago,
        // and the branch HEAD sits on is exactly the thing sync keys move.
        let head_branch = match self.head()? {
            HeadState::Branch { name, .. } => Some(name.as_bytes().to_vec()),
            HeadState::Detached { .. } => None,
        };
        match head_branch.as_deref() == Some(local) {
            true => run_bytes(&self.root, &[b"merge", b"--ff-only", &full]).map(|_| ()),
            false => {
                let mut spec = branch.to_vec();
                spec.push(b':');
                spec.extend_from_slice(local);
                run_bytes(&self.root, &[b"fetch", b"-q", remote, &spec]).map(|_| ())
            }
        }
    }

    fn add_remote(&self, name: &[u8], url: &[u8]) -> Result<()> {
        if !nameable(name) {
            return Err("a remote needs a name".into());
        }
        refuse_dashes(name)?;
        if !nameable(url) {
            return Err("a remote needs a URL".into());
        }
        // The URL is one argv token, guarded like every name: a value
        // beginning with `-` is an option to git, whatever it says about
        // itself. Nothing here inspects the scheme — a file path, an ssh
        // spelling and a `git://` URL are all one word to `remote add`.
        refuse_dashes(url)?;
        run_bytes(&self.root, &[b"remote", b"add", name, url]).map(|_| ())
    }

    fn set_remote_url(&self, name: &[u8], url: &[u8]) -> Result<()> {
        refuse_dashes(name)?;
        if !nameable(url) {
            return Err("a remote needs a URL".into());
        }
        refuse_dashes(url)?;
        run_bytes(&self.root, &[b"remote", b"set-url", name, url]).map(|_| ())
    }

    fn remove_remote(&self, name: &[u8]) -> Result<()> {
        refuse_dashes(name)?;
        run_bytes(&self.root, &[b"remote", b"remove", name]).map(|_| ())
    }
}

impl Binary {
    /// Whether merging `tip` into `base` leaves `base` as it is. False where
    /// that cannot be told, a conflict included.
    fn adds_nothing(&self, base: &[u8], tip: &[u8]) -> bool {
        let tree = [base, b"^{tree}"].concat();
        let merged = run_bytes(
            &self.root,
            &[
                b"merge-tree",
                b"--write-tree",
                b"--no-messages",
                b"--end-of-options",
                base,
                tip,
            ],
        );
        let before = run_bytes(
            &self.root,
            &[b"rev-parse", b"--verify", b"--end-of-options", &tree],
        );
        match (merged, before) {
            (Ok(merged), Ok(before)) => {
                let (merged, before) = (trimmed(&merged), trimmed(&before));
                !merged.is_empty() && merged == before
            }
            _ => false,
        }
    }

    /// The lines added and removed against `side`, over every tracked file.
    fn numstat(&self, side: &[&str]) -> Result<(usize, usize)> {
        let mut args = vec!["--no-optional-locks", "diff", "--numstat", "-z"];
        args.extend(["--no-renames", "--no-ext-diff", "--no-textconv"]);
        args.extend(side);
        let raw = run(&self.root, &args)?;
        // `added TAB removed TAB path`; a binary file's counts are `-`.
        let count = |field: Option<&[u8]>| -> usize {
            field
                .and_then(|f| std::str::from_utf8(f).ok()?.parse().ok())
                .unwrap_or(0)
        };
        Ok(raw.split(|&b| b == 0).fold((0, 0), |(a, r), record| {
            let mut fields = record.splitn(3, |&b| b == b'\t');
            (a + count(fields.next()), r + count(fields.next()))
        }))
    }

    /// Whether the `git` on this machine is at least `major.minor`.
    ///
    /// Asked, never remembered: a binary can be upgraded under a running
    /// process, and this costs one process on the rare plan that needs it.
    /// A version string this cannot parse answers `true` — every git that
    /// prints something unexpected is likelier to be newer than older, and
    /// refusing a rewrite over an unreadable version string would be
    /// refusing it for the wrong reason.
    fn git_at_least(&self, major: u32, minor: u32) -> bool {
        let Ok(out) = run(&self.root, &["--version"]) else {
            return true;
        };
        let text = String::from_utf8_lossy(&out);
        let Some(rest) = text.split_whitespace().nth(2) else {
            return true;
        };
        let mut parts = rest.split('.').map(str::parse::<u32>);
        match (parts.next(), parts.next()) {
            (Some(Ok(found_major)), Some(Ok(found_minor))) => {
                (found_major, found_minor) >= (major, minor)
            }
            _ => true,
        }
    }

    // The one process every scripted rebase runs, shared by the two verbs
    // above so a plan and a script cannot drift into two different
    // invocations. Everything it does is documented on
    // [`Repo::rebase_todo`]; the checks it does not make — a script's
    // validation, a plan's — belong to the caller, because their words
    // differ and the refusal is what a reader sees.
    fn run_todo(&self, upstream: &[u8], script: &TodoScript) -> Result<()> {
        if self.rebase_in_progress() {
            return Err(
                "a rebase is already in progress; finish or abort it before \
                 starting another"
                    .into(),
            );
        }
        refuse_dashes(upstream)?;
        let todo = write_private_tmpfile("todo", script.emit())?;
        // git runs the sequencer editor as `$EDITOR <todo>`, through the
        // shell. `cp <ours>` takes the todo path as its second argument,
        // overwrites it with our plan and exits 0 — an editor that always
        // agrees with us. The temp path rides as bytes: a `$TMPDIR` with an
        // odd byte in it is unusual, not impossible.
        //
        // `GIT_EDITOR=true` answers the *second* editor: a `squash` opens it
        // on a message template git already filled in, and `true` accepts
        // that text untouched — which is precisely what keeps git's own
        // message-concatenation rule while nothing blocks on a prompt.
        let editor = {
            use std::os::unix::ffi::OsStrExt;
            format!("cp {}", shell_quote(todo.as_os_str().as_bytes()))
        };
        let result = run_env(
            &self.root,
            &[b"rebase", b"-i", upstream],
            &[("GIT_SEQUENCE_EDITOR", &editor[..]), ("GIT_EDITOR", "true")],
        );
        let _ = std::fs::remove_file(&todo);
        result.map(|_| ())
    }

    /// Whether `HEAD` names a commit, and which.
    ///
    /// `--verify --quiet` answers empty and nonzero when it does not — the
    /// unborn branch every fresh `git init` produces, and a repository whose
    /// HEAD is broken read the same way. Both are, for the readers below,
    /// the same state: there is no tree here to compare anything against.
    fn head_commit(&self) -> Result<Option<String>> {
        let text = match run(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).trim().to_string(),
            // The nonzero answer is the point of `--quiet`: no commit to name.
            Err(_) => String::new(),
        };
        Ok((!text.is_empty()).then_some(text))
    }

    /// The three `git` invocations behind [`Self::pairs`], split only so the
    /// side reads below can share the argument shape.
    fn raw_for(&self, revspec: &str) -> Result<Vec<u8>> {
        // `-z` for NUL-separated paths, because a path may contain anything a
        // filesystem allows and git otherwise quotes and escapes it. `-M` so a
        // rename arrives as one file with two names instead of a delete and an
        // add of an identical blob.
        //
        // `--abbrev=64` is load-bearing and looks like a no-op: `--raw` abbreviates
        // OIDs by default, and `cat-file --batch` echoes back the *full* OID in its
        // response header, so an abbreviated request cannot be matched to its
        // answer. 64 is clamped to whatever the repository's hash length actually
        // is, which makes this right for SHA-256 repositories too.
        const RAW: [&str; 5] = ["--raw", "-z", "-M", "--abbrev=64", "--no-ext-diff"];
        if revspec.is_empty() {
            run(&self.root, &[&["diff"], &RAW[..], &["HEAD"]].concat())
        } else if revspec.contains("..") {
            run(
                &self.root,
                &[&["diff"], &RAW[..], &["--end-of-options", revspec]].concat(),
            )
        } else {
            // A bare revision means "what did this commit change".
            //
            // Merges included. Modern git emits no diff at all for a merge unless
            // asked — `git show --raw` prints zero records for one — so a merge
            // commit selected in the log would render as an empty diff, silently.
            // First-parent asks for the ordinary single-old/single-new records
            // this parser already handles. Nothing else reaches this parser: the
            // refusal of two-colon combined records in `parse_raw` below is
            // belt-and-braces against future or unknown shapes, not a
            // currently-reachable input. The flag needs git >= 2.31 (March 2021);
            // older gits reject it and every bare-revision open fails wholesale
            // rather than silently.
            run(
                &self.root,
                &[
                    &["show"],
                    &RAW[..],
                    &[
                        "--format=",
                        "--diff-merges=first-parent",
                        "--end-of-options",
                        revspec,
                    ],
                ]
                .concat(),
            )
        }
    }

    /// One diff's blob road: the batch fetch and the per-file assembly, from
    /// the records `parse_raw` produced. Shared by the aggregate read and
    /// both side reads; `worktree` is whether the *new* side may hold
    /// content that lives on disk and nowhere else.
    ///
    /// Every blob the whole diff needs, fetched by one `cat-file --batch` —
    /// but held one file at a time. The batch answers strictly in request
    /// order (it reads one OID and writes one answer before reading the
    /// next), and requests go out in pair order, old side then new, so the
    /// answers can be pulled back per file as each [`Pair`] is built instead
    /// of parking every old+new blob of the diff in a map until the last one.
    /// On a thousand-file diff that map was tens of MB of pure peak overlap.
    /// A duplicate OID costs a second read rather than a second copy, which is
    /// the trade the map made implicitly.
    fn assemble(
        &self,
        changes: Vec<RawChange>,
        top: &std::path::Path,
        worktree: bool,
    ) -> Result<Vec<Pair>> {
        let mut wanted: Vec<&str> = Vec::with_capacity(changes.len() * 2);
        for c in &changes {
            for (mode, oid) in [(&c.old_mode, &c.old_oid), (&c.new_mode, &c.new_oid)] {
                if fetchable(mode, oid) {
                    wanted.push(oid);
                }
            }
        }
        let mut blobs = BlobStream::start(&self.root, &wanted)?;

        let mut out = Vec::with_capacity(changes.len());
        for c in changes {
            // Both sides pull in request order — old, then new — which is what
            // keeps this loop aligned with the stream.
            //
            // The two sides also read a null OID differently, and conflating them
            // is a silent, plausible-looking bug: an added file whose old side
            // falls back to the working tree diffs against itself and shows no
            // change at all. The old side has no fallback: a null OID there means
            // the file did not exist, and reading the tree for it would diff an
            // added file against itself. On the new side a null OID is the
            // ordinary case of a working-tree diff — what the file says now is on
            // disk and nowhere else.
            let fetched_old = if fetchable(&c.old_mode, &c.old_oid) {
                blobs.answer()?
            } else {
                None
            };
            let fetched_new = if fetchable(&c.new_mode, &c.new_oid) {
                blobs.answer()?
            } else {
                None
            };
            let old = RawChange::synthetic(&c.old_mode, &c.old_oid).or(fetched_old);
            let new = RawChange::synthetic(&c.new_mode, &c.new_oid)
                .or(fetched_new)
                .or_else(|| {
                    // Only a diff whose *new* side is the working tree can have
                    // content outside the object database — the aggregate
                    // HEAD→worktree read and the index→worktree side both. A
                    // historical deletion has the same null new OID, but reading
                    // a later recreation from disk would put bytes into a
                    // revision where the file did not exist.
                    worktree
                        .then(|| new_side(&c.new_oid, top, c.path.as_bytes()))
                        .flatten()
                });
            let binary = old.as_ref().is_some_and(|b| is_binary(b))
                || new.as_ref().is_some_and(|b| is_binary(b));
            // The lossy decode happens here and only here: everything above —
            // the record, the batch alignment, the working-tree read — went
            // through the raw bytes, so what reaches a frontend is the display
            // form of the path git actually named.
            //
            // The OIDs ride along under exactly [`fetchable`]'s rule, which is
            // also how they were chosen for the request list: a side with no
            // blob behind it has no identity worth keying anything on.
            out.push(Pair {
                path: c.path.to_string_lossy().into_owned(),
                old_path: c
                    .old_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                status: c.status,
                old: if binary {
                    Vec::new()
                } else {
                    lines(old.as_deref().unwrap_or_default())
                },
                new: if binary {
                    Vec::new()
                } else {
                    lines(new.as_deref().unwrap_or_default())
                },
                old_oid: fetchable(&c.old_mode, &c.old_oid).then(|| c.old_oid.clone()),
                new_oid: fetchable(&c.new_mode, &c.new_oid).then(|| c.new_oid.clone()),
                // A side with no content has no final line, so the marker
                // question never arises for it — `true` says so.
                old_final_newline: old.as_ref().is_none_or(|b| b.ends_with(b"\n")),
                new_final_newline: new.as_ref().is_none_or(|b| b.ends_with(b"\n")),
                binary,
            });
        }
        blobs.finish()?;
        Ok(out)
    }

    /// One record's two sides, through one `cat-file --batch` — the same
    /// single-process shape [`Self::assemble`] has, for the same reason.
    ///
    /// A gitlink is absent rather than synthesised: a submodule is a commit in
    /// another repository, and the one thing a viewer of *bytes* can honestly
    /// say about it is that there are none here.
    fn blob_pair_of(
        &self,
        c: &RawChange,
        top: &std::path::Path,
        worktree: bool,
        cap: u64,
    ) -> Result<BlobPair> {
        let mut wanted: Vec<&str> = Vec::with_capacity(2);
        for (mode, oid) in [(&c.old_mode, &c.old_oid), (&c.new_mode, &c.new_oid)] {
            if fetchable(mode, oid) {
                wanted.push(oid);
            }
        }
        let mut blobs = BlobStream::start(&self.root, &wanted)?;
        // Both sides pull in request order — old, then new — which is what
        // keeps this loop aligned with the stream.
        let old = if fetchable(&c.old_mode, &c.old_oid) {
            side_of(blobs.answer_within(cap)?, &c.old_oid)
        } else {
            // No fallback on the old side, the same trap `assemble` documents:
            // a null OID there means the file did not exist, and reading the
            // tree for it would put today's bytes into a revision where the
            // file was not.
            BlobSide::Absent
        };
        let new = if fetchable(&c.new_mode, &c.new_oid) {
            side_of(blobs.answer_within(cap)?, &c.new_oid)
        } else if worktree {
            // A null new OID is the ordinary case of a working-tree diff: what
            // the file says now is on disk and nowhere else.
            worktree_side(top, c.path.as_bytes(), cap)
        } else {
            BlobSide::Absent
        };
        blobs.finish()?;
        Ok(BlobPair { old, new })
    }

    /// One `git diff` read for a side: the arguments above, plus the
    /// pathspec when one was asked for. The path travels as raw bytes —
    /// [`run_bytes`], never a lossy spelling — and git does the matching,
    /// which keeps rename records (whose record names either of its two
    /// paths) and non-UTF-8 names exact.
    fn side_raw(&self, args: Vec<&[u8]>, path: Option<&[u8]>) -> Result<Vec<u8>> {
        match path {
            None => run_bytes(&self.root, &args),
            Some(p) => {
                let mut args = args;
                args.push(b"--");
                args.push(p);
                run_bytes(&self.root, &args)
            }
        }
    }

    /// A side read's records, narrowed to the path asked for when there was
    /// one, then assembled. The narrowing is byte-exact on both names — a
    /// rename's record matches either — so nothing is fetched for a file
    /// nobody is looking at.
    fn side_pairs(&self, raw: Vec<u8>, path: Option<&[u8]>, worktree: bool) -> Result<Vec<Pair>> {
        let changes = parse_raw(&raw);
        let changes = match path {
            None => changes,
            Some(p) => changes
                .into_iter()
                .filter(|c| {
                    c.path.as_bytes() == p || c.old_path.as_ref().is_some_and(|o| o.as_bytes() == p)
                })
                .collect(),
        };
        let top = self.top.get_or_init(|| top_level(&self.root));
        self.assemble(changes, top, worktree)
    }

    /// Runs `head ++ paths` through [`run_bytes`], in as many processes as
    /// [`ARGV_BUDGET`] demands — one for every list a person actually
    /// stages, several only for the fresh-repository trees bulk exists for.
    fn run_chunked(&self, head: &[&[u8]], paths: &[&[u8]]) -> Result<()> {
        let mut at = 0;
        while at < paths.len() {
            let end = chunk_end(paths, at);
            let mut args: Vec<&[u8]> = head.to_vec();
            args.extend(paths[at..end].iter().copied());
            run_bytes(&self.root, &args).map(|_| ())?;
            at = end;
        }
        Ok(())
    }

    /// One commit-shaped write — a fresh one or an amend — with `message`
    /// riding stdin under whatever argv `head` spells.
    ///
    /// The message rides stdin (`--file=-`), never an argv word: quotes,
    /// newlines and non-ASCII arrive byte-for-byte instead of surviving an
    /// escaping exercise here. Hooks see exactly what they would from a
    /// terminal commit. The returned OID is asked for afterwards rather than
    /// parsed out of git's prose: hook output shares the stream with git's
    /// own summary, and the answer is one cheap rev-parse away.
    fn commit_via(&self, head: &[&[u8]], message: &str) -> Result<String> {
        use std::os::unix::ffi::OsStrExt;
        let mut child = programs::command("git")
            .arg("-C")
            .arg(&self.root)
            .args(head.iter().map(|a| std::ffi::OsStr::from_bytes(a)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run git commit: {e}"))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        // A write failure (a hook that quit before reading) is git's story to
        // tell through the exit status; ours would only be noise in front of it.
        let _ = stdin.write_all(message.as_bytes());
        drop(stdin); // EOF is the message's end
        let out = child
            .wait_with_output()
            .map_err(|e| format!("git commit: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git commit: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let sha = run(&self.root, &["rev-parse", "HEAD"])?;
        Ok(lossy(trimmed(&sha)))
    }

    /// What `stash@{0}` resolves to right now, when a stack exists at all.
    ///
    /// The question [`Repo::stash_push`] asks twice — around the push — and
    /// nothing else asks. `-q --verify` so an empty stack is `None` rather
    /// than a stderr of its own.
    fn stash_head(&self) -> Option<String> {
        run(&self.root, &["rev-parse", "-q", "--verify", "stash@{0}"])
            .ok()
            .map(|oid| lossy(trimmed(&oid)))
    }

    /// Turns a stash entry's identity back into the position git's own verbs
    /// address — the `n` of `stash@{n}` — against the stack as it is *right
    /// now*.
    ///
    /// Not a convenience: `git stash pop` and `git stash drop` take only a
    /// `stash@{n}` reference and answer a raw object id with "is not a stash
    /// reference", so this is the only road an identity has to those two
    /// verbs. Read immediately before the write, so a push or a drop between
    /// the keypress and the queue's turn is seen rather than assumed away —
    /// and answered by [`StashAt`](gitten_core::refs::StashAt) with a
    /// refusal when the entry is gone or doubled.
    fn stash_position(&self, id: &StashId) -> Result<usize> {
        id.resolve(&self.stashes()?).position()
    }

    /// Where git would keep the state file called `name`, resolved once per
    /// handle and remembered. `None` when this repository cannot answer.
    ///
    /// The first question asks for every [`STATE_FILES`] name with it. Whether
    /// anything is standing takes six of them, and a process each, one after
    /// another, was most of what that question cost.
    fn git_state_path(&self, name: &str) -> Option<PathBuf> {
        let mut memo = self
            .state_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, at)) = memo.iter().find(|(key, _)| key == name) {
            return at.clone();
        }

        if STATE_FILES.contains(&name) {
            // All or nothing: a path with a newline in it makes the lines
            // ambiguous, and then each name is asked for by itself.
            if let Some(paths) = self.resolve_git_paths(&STATE_FILES) {
                for (key, at) in STATE_FILES.iter().zip(paths) {
                    if !memo.iter().any(|(known, _)| known == key) {
                        memo.push((key.to_string(), Some(at)));
                    }
                }
                if let Some((_, at)) = memo.iter().find(|(key, _)| key == name) {
                    return at.clone();
                }
            }
        }
        let at = self
            .resolve_git_paths(&[name])
            .and_then(|paths| paths.into_iter().next());
        memo.push((name.to_string(), at.clone()));
        at
    }

    /// `rev-parse --git-path` for each of `names`, in one process. `None` unless
    /// git answered every one of them on a line of its own.
    fn resolve_git_paths(&self, names: &[&str]) -> Option<Vec<PathBuf>> {
        use std::os::unix::ffi::OsStrExt;
        let mut args = vec!["rev-parse"];
        for name in names {
            args.extend(["--git-path", name]);
        }
        let raw = run(&self.root, &args).ok()?;
        let paths: Vec<PathBuf> = trimmed(&raw)
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            // A relative answer is relative to where git was pointed, and an
            // absolute one replaces the root it is joined to.
            .map(|line| self.root.join(std::ffi::OsStr::from_bytes(line)))
            .collect();
        (paths.len() == names.len()).then_some(paths)
    }

    /// Whether one of git's sequencing state directories exists —
    /// `rebase-merge` for the modern interactive rebase, `rebase-apply` for
    /// `am`-shaped ones and older git's fallback.
    fn git_state_exists(&self, name: &str) -> bool {
        // The path cannot move; whether anything is at it is the question, and
        // that is asked afresh every time — a rebase that started a moment ago
        // must be visible to the very next call.
        self.git_state_path(name).is_some_and(|at| at.exists())
    }

    /// Ahead and behind between a branch and its upstream: one process, both
    /// numbers.
    ///
    /// The symmetric difference is written upstream-first — `upstream...local`,
    /// the direction the question is asked from ("what would a pull bring?")
    /// — so `--left-right` counts the *left* side as behind and the right as
    /// ahead. The swap happens here, at the only place the argument order is
    /// knowable, and never downstream.
    ///
    /// Bytes end to end: these names address git, and handing over their
    /// lossy spelling would count a different branch's commits.
    fn counts(&self, upstream: &[u8], local: &[u8]) -> (Option<u32>, Option<u32>) {
        let mut range = Vec::with_capacity(upstream.len() + 3 + local.len());
        range.extend_from_slice(upstream);
        range.extend_from_slice(b"...");
        range.extend_from_slice(local);
        let raw = match run_bytes(
            &self.root,
            &[b"rev-list", b"--left-right", b"--count", &range],
        ) {
            Ok(raw) => raw,
            // One unreadable branch must not take the whole answer down:
            // a rebase moving the upstream mid-read, or a shallow clone
            // missing one side, fails this one call — and the model already
            // has a word, `None`, for "cannot be compared".
            Err(_) => return (None, None),
        };
        let text = String::from_utf8_lossy(&raw);
        let mut sides = text.split_whitespace();
        match (
            sides.next().and_then(|s| s.parse().ok()),
            sides.next().and_then(|s| s.parse().ok()),
        ) {
            (Some(behind), Some(ahead)) => (Some(ahead), Some(behind)),
            _ => (None, None),
        }
    }

    /// Both branch listings, from one `for-each-ref refs/heads refs/remotes`
    /// run — shared with a sibling read when one is in flight.
    ///
    /// `branches()` and `remote_branches()` answer from the same process, and
    /// every client spawns them together: a refresh wave runs the two reads
    /// beside each other in a `thread::scope`, and before that they ran two
    /// spawns that differed in one pattern and one format string. One run
    /// over both namespaces costs the same list twice over — a few hundred
    /// records — and retires the second spawn from every refresh wave and
    /// every pre-frame read.
    ///
    /// The sharing is the wave, never the answer. The first caller to arrive
    /// installs its cell in [`Binary::ref_run`] and runs the listing. A
    /// caller arriving while it runs **takes** the cell and waits on it
    /// instead of spawning — and the take is how the cell comes down for the
    /// waiter too, since taking it empties it; the runner's own removal
    /// covers the case where nobody else arrived. So nothing persists past
    /// the run that produced it: whatever a caller leaves in the cell is
    /// gone by the time the next wave looks, and every answer is as fresh as
    /// its own spawn would have been. A persistent memo would be a lie — the
    /// pane's whole contract is that the next refresh asks git again.
    ///
    /// The cell must never stay unfilled — a waiter parked on it would hang
    /// forever — so a panic mid-run is published into it as the failed read
    /// it is, and the panic resumes where it belongs. Publishing and taking
    /// the cell down are straight-line pointer work with no panic between
    /// them, which is what makes "the cell is empty, or it fills" true by
    /// construction rather than by hope.
    ///
    /// The two mutex regions hold only pointer work; the process runs
    /// unlocked, so no lock is ever held across a spawn and nothing here can
    /// deadlock against another read.
    fn ref_tables(&self) -> Result<RefTables> {
        let slot: RefRead = Default::default();
        let mut cell = self
            .ref_run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let running = match cell.take() {
            // Someone is running it — or has just finished it and not yet
            // taken the cell down; either way one wait beats one spawn. And
            // the take empties the cell either way, which is what leaves it
            // free for the next wave whatever happens here.
            Some(other) => Some(other),
            None => {
                *cell = Some(slot.clone());
                None
            }
        };
        drop(cell);
        if let Some(other) = running {
            return other.wait().clone();
        }
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.run_ref_tables()
        })) {
            Ok(outcome) => outcome,
            Err(panic) => {
                let _ = slot.set(Err("the ref listing run failed".into()));
                self.remove_ref_cell(&slot);
                std::panic::resume_unwind(panic);
            }
        };
        let _ = slot.set(outcome.clone());
        self.remove_ref_cell(&slot);
        outcome
    }

    /// [`Binary::ref_run`] without this run's own slot, if it is still there.
    ///
    /// A waiter's take has usually emptied the cell already; this is the
    /// runner's own removal, and the one that counts when nobody arrived
    /// beside it. A later wave's slot, if one has been installed in the
    /// meantime, is left alone — it belongs to someone else's run.
    fn remove_ref_cell(&self, slot: &RefRead) {
        let mut cell = self
            .ref_run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cell
            .as_ref()
            .is_some_and(|mine| std::sync::Arc::ptr_eq(mine, slot))
        {
            *cell = None;
        }
    }

    /// The process [`Self::ref_tables`] runs when no sibling has: one
    /// `for-each-ref` over both namespaces, sorted once, split after.
    fn run_ref_tables(&self) -> Result<RefTables> {
        // Most recently committed first: the pane's whole question for the
        // local half is "which branch do I want next", and the two best
        // answers are the branch just left and the branch on now. Git owns
        // the sort — its comparator is a total order, refname order the final
        // tiebreak — so the local half of this one listing is exactly what
        // listing `refs/heads` alone would have handed back. See
        // [`parse_ref_tables`] for what that costs the remote half.
        let raw = run(
            &self.root,
            &[
                "for-each-ref",
                &format!("--format={BRANCH_FORMAT}"),
                "--sort=-committerdate",
                "refs/heads",
                "refs/remotes",
            ],
        )?;
        Ok(parse_ref_tables(&raw))
    }
}

/// The `.gitignore` spelling of one path: anchored at the repository root,
/// with every character git would otherwise read as pattern syntax made
/// literal — or [`None`] for a name no `.gitignore` line can match.
///
/// Three layers, because `.gitignore` is a pattern language and a filename
/// is not:
///
/// - **A leading `/`** pins the name to the root — without it, `log.txt`
///   would match at any depth and hide files nobody meant to ignore. It also
///   takes `#` and `!` out of their special first positions for free.
/// - **Glob characters** (`*`, `?`, `[`, `]`) and the name's own backslashes
///   are backslash-escaped wherever they occur; `weird[name].txt` is a name,
///   not a class. Quotes and tabs need nothing — mid-line they are ordinary
///   bytes to git, checked against the binary rather than assumed.
/// - **Trailing spaces** are trimmed from every line unless escaped, so each
///   one rides behind a backslash.
///
/// What has no spelling is a line break: patterns are read one line at a
/// time, so a name holding a newline can be matched by nothing this file can
/// hold — checked, not argued. `None` there is what keeps the verb from
/// writing a line that looks done and ignores nothing.
fn ignore_line(path: &[u8]) -> Option<Vec<u8>> {
    if path.iter().any(|b| matches!(b, b'\n' | b'\r')) {
        return None;
    }
    let mut body = Vec::with_capacity(path.len() + 1);
    body.push(b'/');
    for &b in path {
        if matches!(b, b'*' | b'?' | b'[' | b']' | b'\\') {
            body.push(b'\\');
        }
        body.push(b);
    }
    // Everything from the last non-space onwards is trailing space to git;
    // escape each rather than only the run's head, which is what keeps two
    // trailing blanks both. The leading `/` is a non-space, so the position
    // below is always found.
    let keep = body.iter().rposition(|b| *b != b' ').unwrap_or(0) + 1;
    if keep < body.len() {
        let spaces = body.len() - keep;
        body.truncate(keep);
        for _ in 0..spaces {
            body.extend_from_slice(b"\\ ");
        }
    }
    Some(body)
}

/// Whether a name is worth handing to git at all.
///
/// The one rule checked before git sees it: emptiness, whitespace only or
/// not there at all. Git's own answer to `git branch ""` is "not a valid
/// branch name" — true, and useless beside a field that just closed — so
/// the refusal here says what the reader can act on instead. Every other
/// rule of ref spelling (`..`, trailing `.lock`) stays git's, because its
/// error quotes the offending name back.
fn nameable(name: &[u8]) -> bool {
    !name.is_empty() && name.iter().any(|b| !b.is_ascii_whitespace())
}

/// Refuses any name-shaped argument whose first byte is `-`.
///
/// Not paranoia about names git would never hold: plumbing holds them.
/// `git update-ref refs/heads/--detach HEAD` succeeds where
/// `git branch --detach` refuses, and the ref then sits in
/// [`branches`](Repo::branches) spelled exactly like an option. Handed back
/// through argv bare — which is how every verb here addresses a name — it
/// *is* an option: `git checkout -q --detach` detaches HEAD instead of
/// erroring, and worse spellings are one release of git away from meaning
/// something else. So the refusal is ours and it is up front, in words
/// that name the rule rather than git's usage dump; the panel still shows
/// the branch, because showing is not aiming.
fn refuse_dashes(name: &[u8]) -> Result<()> {
    if name.first() == Some(&b'-') {
        return Err(format!(
            "names beginning with '-' are refused ({})",
            String::from_utf8_lossy(name)
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------- the pair

/// One unmerged stage git still holds for a conflicted path, exactly as
/// `git ls-files -u` spells it. The object id is the undo's anchor: a
/// resolution `git add`s a new blob over the stages, and restoring the
/// entries by id — the contents never moved — is how the stages come back
/// without anybody re-reading their bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmergedStage {
    /// The tree entry's mode, as git spells it (`100644`, `100755`,
    /// `120000`, `160000`).
    pub mode: String,
    /// The blob (or gitlink) object id, full.
    pub oid: String,
    /// 1 base, 2 ours, 3 theirs.
    pub stage: u8,
}

/// One changed file, as the two versions of its text.
///
/// `Vec<Arc<str>>` and not `&str` into one buffer because the two sides come
/// from different blobs and a rename means the paths differ too. Splitting into
/// lines here rather than in `core` keeps the lossy UTF-8 decode — which is I/O's
/// problem — on this side of the boundary. Handles and not owned strings because
/// every changed line flows into a `DiffLine` verbatim: one allocation per line,
/// shared from here to the screen, never copied.
///
/// The two OIDs are why acquisition runs `--abbrev=64` at all: they are what
/// makes a re-diff of an unchanged file skippable, so [`Pair`] carries them
/// beside the content rather than letting them die in [`RawChange`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    /// The path as it is now, which is what the diff is labelled with.
    pub path: String,
    /// The path it had before, when it is not `path`.
    pub old_path: Option<String>,
    /// git's `--raw` status letter: `A`, `M`, `D`, `R`, `C`, `T`.
    pub status: char,
    pub old: Vec<Arc<str>>,
    pub new: Vec<Arc<str>>,
    /// The blob the old side came from, or `None` when there is none: a null
    /// OID (`added`, `deleted`) and a gitlink have no blob in *this*
    /// repository's object database, and neither does anything read off the
    /// working tree. Exactly [`fetchable`]'s predicate — one definition of
    /// "this side is a real blob", not two.
    ///
    /// A blob's content never changes, so `(old_oid, new_oid)` names the pair
    /// of texts above completely; that is what the diff cache keys on.
    pub old_oid: Option<String>,
    /// The new side's blob, under the same rule as [`Pair::old_oid`]. An
    /// untracked file's contents live nowhere but disk, so its new side is
    /// `None` even though its text is right there in `new`.
    pub new_oid: Option<String>,
    /// Whether each side's final line is newline-terminated.
    ///
    /// The terminator went with the raw bytes and [`lines`] throws it away,
    /// so these ride beside the content rather than being re-derived by
    /// whoever emits a patch: they are the facts a `\ No newline at end of
    /// file` marker needs, and a side with no content at all reads `true` —
    /// no final line, so no marker can ever attach to it.
    pub old_final_newline: bool,
    pub new_final_newline: bool,
    /// Either side contains a NUL byte. Nothing here can usefully diff it, and
    /// the frontend needs to say so rather than draw mojibake.
    pub binary: bool,
}

impl Pair {
    /// How the file is labelled, which for a rename is both names.
    pub fn label(&self) -> String {
        match &self.old_path {
            Some(old) => format!(
                "{old}{}{}",
                gitten_core::review::RENAME_SEPARATOR,
                self.path
            ),
            None => self.path.clone(),
        }
    }

    /// Both OIDs, when both sides are real blobs. Anything else — an added or
    /// deleted file, a gitlink, an untracked file — is `None`, and a caller
    /// keying a cache must treat it as *always compute* rather than inventing
    /// a key from partial identity: one known OID says nothing about the text
    /// on the other side.
    pub fn blobs(&self) -> Option<(&str, &str)> {
        Some((self.old_oid.as_deref()?, self.new_oid.as_deref()?))
    }
}

///
/// The frontend never learns which implementation ran, and never learns whether
/// the content came from the object database or the working tree.
pub fn diff(
    repo: &dyn Repo,
    revspec: &str,
    differs: &Differs,
    over: &Overrides,
) -> Result<Vec<FileDiff>> {
    Ok(diff_pairs(&repo.pairs(revspec)?, differs, over))
}

/// The differ pipeline over already-acquired pairs — [`diff`]'s second half,
/// for the caller that acquired its pairs some other way: a single side, a
/// file, a stash's untracked half.
pub fn diff_pairs(pairs: &[Pair], differs: &Differs, over: &Overrides) -> Vec<FileDiff> {
    pairs
        .iter()
        .map(|p| match p.binary {
            // Modelled as a file with no hunks rather than skipped: the diff
            // still has to say the file changed, and "binary" is the honest
            // thing for it to say.
            true => FileDiff {
                path: p.label(),
                hunks: Vec::new(),
            },
            // The OIDs go with the text, so a re-diff of an unchanged file —
            // every refresh after every unrelated write — is remembered work.
            // A pair without both OIDs computes as always; see
            // [`Differs::file_using`] for what that covers.
            false => FileDiff {
                path: p.label(),
                ..differs.file_using(over, &p.path, &p.old, &p.new, p.blobs())
            },
        })
        .collect()
}

// -------------------------------------------------------------------- status

/// `git status --porcelain=v2 -z`, parsed into the model in
/// [`gitten_core::status`](gitten_core::status).
///
/// The grammar, as git emits it under `-z`: records separated by NUL, fixed
/// fields separated by spaces, and the path — which may contain spaces,
/// quotes and newlines — ending at the record's NUL. Renames carry their old
/// name as one more NUL-delimited field after the path:
///
/// ```text
/// 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>\0
/// 2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<origPath>\0
/// u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>\0
/// ? <path>\0          ! <path>\0
/// ```
///
/// One ordinary record can feed **two** lists — edited, staged and edited
/// again is `1 MM`, staged *and* unstaged for the same path — and a conflicted
/// path feeds neither, because its truth lives in three index stages no single
/// X or Y could name.
///
/// Empty fields are preserved, not filtered: the field after a type-2 record
/// is its old name *by position*, and an empty one is a real answer ("no old
/// name arrived") rather than noise. Filtering empties would slide every later
/// record into that slot and swallow it.
fn parse_status(raw: &[u8]) -> Status {
    let mut out = Status::default();
    let mut records = raw.split(|b| *b == 0);
    while let Some(rec) = records.next() {
        // A trailing or doubled NUL makes an empty piece; nothing to read.
        if rec.is_empty() {
            continue;
        }
        if rec.starts_with(b"1 ") {
            ordinary(rec, &mut out);
        } else if rec.starts_with(b"2 ") {
            // The old name is the next field, taken whether this record parses
            // or not — empty included, because *that* is what an empty field
            // is for. Skipping a broken one must not leave the cursor sitting
            // on somebody else's path, or one bad record corrupts two.
            let old = records.next();
            renamed(rec, old, &mut out);
        } else if rec.starts_with(b"u ") {
            unmerged(rec, &mut out);
        } else if rec.starts_with(b"?") || rec.starts_with(b"!") {
            loose(rec, &mut out);
        }
        // Anything else — a truncated tail, a header from a flag nobody asked
        // for — is skipped rather than guessed at, the same rule `parse_raw`
        // sets for `--raw`.
    }
    out
}

/// The fixed fields of one record and the path that ends it.
///
/// Everything before the path is space-separated and none of it contains a
/// space — two-letter codes, octal modes, hex hashes, a score glued to its
/// letter — so splitting exactly `fixed` times leaves the whole path as the
/// final piece, spaces and newlines intact. Fewer fields than that is a
/// malformed record: `None`, skip it.
fn fields(rec: &[u8], fixed: usize) -> Option<(Vec<&[u8]>, &[u8])> {
    let mut parts = rec.splitn(fixed, |b| *b == b' ');
    let head: Vec<&[u8]> = (&mut parts).take(fixed - 1).collect();
    let path = parts.next()?;
    if head.len() != fixed - 1 || path.is_empty() {
        return None;
    }
    Some((head, path))
}

/// One letter of an `XY` pair: `None` when that side is unchanged, a
/// [`Change`] when it names one, and no third shape — an unrecognised letter
/// makes the record malformed rather than guessed at.
fn change(letter: u8) -> Option<Option<Change>> {
    Some(match letter {
        b'.' => None,
        b'A' => Some(Change::Added),
        b'M' => Some(Change::Modified),
        b'D' => Some(Change::Deleted),
        b'T' => Some(Change::TypeChanged),
        b'R' => Some(Change::Renamed),
        b'C' => Some(Change::Copied),
        _ => return None,
    })
}

/// Both letters of an `XY` field, or nothing when either is unreadable.
fn xy(field: &[u8]) -> Option<(Option<Change>, Option<Change>)> {
    if field.len() != 2 {
        return None;
    }
    Some((change(field[0])?, change(field[1])?))
}

/// The mode bytes as mode text, for [`Kind::from_git_mode`].
fn mode(field: &[u8]) -> Kind {
    Kind::from_git_mode(std::str::from_utf8(field).unwrap_or(""))
}

/// The mode column of a side that does not exist. Porcelain v2 prints six
/// zeros wherever a mode is called for and the thing is gone.
const ABSENT_MODE: &[u8] = b"000000";

fn exists(field: &[u8]) -> bool {
    field != ABSENT_MODE
}

/// The kind of one side of a record: from its own column's mode when that
/// side exists, else from a column that did.
///
/// A destination that does not exist prints [`ABSENT_MODE`] — nothing in the
/// index for a staged deletion, nothing in the working tree for an unstaged
/// one, nothing anywhere for a conflict resolved away — and `000000` parses
/// as a plain file, which would quietly relabel every deleted symlink and
/// every deleted submodule as something to read or stage as text. The
/// fallbacks are the columns of the sides that *did* exist, most local first:
/// what a path was is knowable from its own record even when where it ended
/// up is not. Nothing anywhere is guessed low — [`Kind::File`] — exactly as
/// [`Kind::from_git_mode`] guesses on a malformed mode.
fn kind_of(primary: &[u8], fallbacks: &[&[u8]]) -> Kind {
    if exists(primary) {
        return mode(primary);
    }
    match fallbacks.iter().find(|f| exists(f)) {
        Some(f) => mode(f),
        None => Kind::File,
    }
}

/// The submodule state field, as bytes: `N...` when the entry is not a
/// submodule, else `S<C><M><U>` with each flag a letter or a dot.
///
/// What the flags *mean* is a working-tree question and lives on
/// [`Submodule`] in `core` — including why they never ride on a staged
/// entry. Anything shorter or stranger parses as "no flags claimed" — a state
/// nobody has seen yet is not a reason to drop the entry, and [`Kind`]
/// still says whether the path is a submodule from its mode.
fn submodule_state(field: &[u8]) -> Submodule {
    if field.first() != Some(&b'S') || field.len() < 4 {
        return Submodule::default();
    }
    Submodule {
        commit_changed: field[1] == b'C',
        modified: field[2] == b'M',
        untracked: field[3] == b'U',
    }
}

/// An ordinary (`1`) record: one path, one X, one Y.
fn ordinary(rec: &[u8], out: &mut Status) {
    // tag XY sub mH mI mW hH hI path — eight fields, then the path.
    let Some((f, path)) = fields(rec, 9) else {
        return;
    };
    let Some((x, y)) = xy(f[1]) else { return };
    let sub = submodule_state(f[2]);
    if let Some(c) = x {
        out.staged.push(StagedEntry {
            path: PathBytes::from_bytes(path),
            change: c,
            old_path: None,
            kind: kind_of(f[4], &[f[3]]), // mI; a staged deletion falls back to mH
            // The submodule state field describes the working tree, and a
            // staged entry describes the index — see [`Submodule`].
            submodule: Submodule::default(),
        });
    }
    if let Some(c) = y {
        out.unstaged.push(UnstagedEntry {
            path: PathBytes::from_bytes(path),
            change: c,
            kind: kind_of(f[5], &[f[4]]), // mW; an unstaged deletion falls back to mI
            submodule: sub,
        });
    }
}

/// A rename/copy (`2`) record, whose old name arrived as its own field.
fn renamed(rec: &[u8], old: Option<&[u8]>, out: &mut Status) {
    // tag XY sub mH mI mW hH hI <X><score> path — nine fields, then the path.
    let Some((f, path)) = fields(rec, 10) else {
        return;
    };
    let Some((x, y)) = xy(f[1]) else { return };
    let sub = submodule_state(f[2]);
    // Whether an old name exists is decided by what X says, and a record
    // without its second field still shows — labelled by the new name only,
    // which is more honest than dropping a change that happened.
    let old_path = match x {
        Some(Change::Renamed | Change::Copied) => old.map(PathBytes::from_bytes),
        _ => None,
    };
    if let Some(c) = x {
        out.staged.push(StagedEntry {
            path: PathBytes::from_bytes(path),
            change: c,
            old_path,
            kind: kind_of(f[4], &[f[3]]),
            submodule: Submodule::default(),
        });
    }
    if let Some(c) = y {
        out.unstaged.push(UnstagedEntry {
            path: PathBytes::from_bytes(path),
            change: c,
            kind: kind_of(f[5], &[f[4]]),
            submodule: sub,
        });
    }
}

/// An unmerged (`u`) record: a merge left all three stages behind.
fn unmerged(rec: &[u8], out: &mut Status) {
    // tag XY sub m1 m2 m3 mW h1 h2 h3 path — ten fields, then the path.
    let Some((f, path)) = fields(rec, 11) else {
        return;
    };
    let Some(state) = conflict_kind(f[1]) else {
        return;
    };
    out.conflicts.push(ConflictEntry {
        path: PathBytes::from_bytes(path),
        state,
        // mW is what the working tree holds right now. A conflict can resolve
        // the worktree side away (a file removed mid-merge, both sides having
        // deleted it) while the stages still say what existed — fall back
        // through those, base then ours then theirs.
        kind: kind_of(f[6], &[f[3], f[4], f[5]]),
        submodule: submodule_state(f[2]),
    });
}

/// The seven disagreements a merge can leave, keyed by the XY git prints.
fn conflict_kind(xy: &[u8]) -> Option<ConflictKind> {
    Some(match xy {
        b"DD" => ConflictKind::BothDeleted,
        b"AU" => ConflictKind::AddedByUs,
        b"UD" => ConflictKind::DeletedByThem,
        b"UA" => ConflictKind::AddedByThem,
        b"DU" => ConflictKind::DeletedByUs,
        b"AA" => ConflictKind::BothAdded,
        b"UU" => ConflictKind::BothModified,
        _ => return None,
    })
}

/// A `?` untracked or `!` ignored record: tag glued to the path.
fn loose(rec: &[u8], out: &mut Status) {
    let path = &rec[1..];
    // Exactly one space separates tag from path, and only one is trimmed: the
    // path may begin with a space itself, and trimming twice renames it.
    let path = match path.strip_prefix(b" ") {
        Some(rest) => rest,
        None => path,
    };
    if path.is_empty() {
        return;
    }
    if rec[0] == b'?' {
        out.untracked.push(UntrackedEntry {
            path: PathBytes::from_bytes(path),
        });
    } else {
        out.ignored.push(PathBytes::from_bytes(path));
    }
}

/// One untracked entry as a [`Pair`] with nothing opposite it.
///
/// **`git diff` cannot see these and never will** — see [`Status::untracked`]
/// in `core` for why the status pass is what sources them.
///
/// The read goes through the entry's raw bytes, not their lossy spelling:
/// a name git reported is a name on disk, and joining through a decode would
/// look for a file that is not there. An unreadable file skips rather than
/// fails — a broken symlink, a socket and a file deleted between the two git
/// calls are all untracked, and none of them is worth refusing to show the
/// rest of the diff over.
fn loose_pair(entry: &UntrackedEntry, root: &Path) -> Option<Pair> {
    let mut file = std::fs::File::open(join_raw(root, entry.path.as_bytes())).ok()?;
    let mut content = Vec::new();
    let head = BINARY_PROBE as u64;
    (&file).take(head).read_to_end(&mut content).ok()?;
    let binary = is_binary(&content);
    // A build folder nobody ignored is gigabytes with no line to show.
    if !binary {
        file.read_to_end(&mut content).ok()?;
    }
    Some(Pair {
        // The one decode on this path: the pair's paths are display forms, and
        // everything that addressed the filesystem above was bytes.
        path: entry.path.to_string_lossy().into_owned(),
        old_path: None,
        // The same letter `git diff --raw` uses for a file that was added, so
        // nothing downstream has to learn that untracked is a category.
        status: 'A',
        old: Vec::new(),
        new: if binary { Vec::new() } else { lines(&content) },
        // Nothing on either side is in the object database: an untracked file
        // is on disk and nowhere else, so there is no OID pair to remember it
        // by — every diff of it is computed, never cached.
        old_oid: None,
        new_oid: None,
        old_final_newline: true,
        new_final_newline: binary || content.ends_with(b"\n"),
        binary,
    })
}

/// One `rev-parse --verify --quiet <rev>:<path>`, raw bytes end to end: the
/// spec is built from the path git itself named, so a non-UTF-8 name looks
/// up the entry that is actually there. `--quiet` makes "no such entry" a
/// nonzero exit with nothing on the streams — which is a `None`, the
/// ordinary answer for an unstaged or never-committed path, and not a
/// failure; the same reading [`Repo::head_commit`] takes.
fn tree_blob_oid(root: &Path, rev: &[u8], path: &[u8]) -> Result<Option<String>> {
    let mut spec = Vec::with_capacity(rev.len() + 1 + path.len());
    spec.extend_from_slice(rev);
    spec.push(b':');
    spec.extend_from_slice(path);
    match run_bytes(root, &[b"rev-parse", b"--verify", b"--quiet", &spec]) {
        Ok(bytes) => Ok(Some(lossy(trimmed(&bytes)))),
        Err(_) => Ok(None),
    }
}

// ----------------------------------------------------------------------- refs

/// The `for-each-ref` format for one ref listing run over **both** branch
/// namespaces at once — `refs/heads` and `refs/remotes` — because the two
/// answers come from one process: full name, commit, the remote-tracking ref
/// the upstream resolves to, the two configured halves of the upstream, its
/// track state, and HEAD's marker.
///
/// Three atoms describe one upstream because they answer different
/// questions: `%(upstream)` names the local ref a fetch updates — the only
/// safe thing to *count* against, since `%(upstream:remoteref)` resolves in
/// the remote's own namespace and means nothing here — while the remotename
/// and remoteref pair is what the configuration literally says, which is
/// what the model carries.
///
/// Over `refs/remotes` every upstream atom resolves to empty — git fills
/// them only for refs under `refs/heads/` (`branch.<name>.*` is a branch's
/// configuration, however it is spelled) — and `%(HEAD)` marks only the
/// checked-out ref, so a remote record carries its name and its commit and
/// five empty fields the parser never reads. The atoms ride along because
/// the alternative is a second format and a second process, and the empty
/// fields cost nothing.
const BRANCH_FORMAT: &str = concat!(
    "%(refname)%00%(objectname)%00%(upstream)",
    "%00%(upstream:remotename)%00%(upstream:remoteref)",
    "%00%(upstream:track)%00%(HEAD)%00%(symref)"
);

/// Fields per [`BRANCH_FORMAT`] record.
const BRANCH_ARITY: usize = 8;

/// A full local ref starts here; whatever follows is the branch's own name.
const HEADS_PREFIX: &[u8] = b"refs/heads/";

/// A full remote-tracking ref starts here, for the same reason — this is
/// what splits the one listing into its two halves.
const REMOTES_PREFIX: &[u8] = b"refs/remotes/";

/// A full tag ref starts here, for the same reason.
const TAGS_PREFIX: &[u8] = b"refs/tags/";

/// The name under a namespace: everything after `refs/heads/`, or all of it
/// when the prefix is not there — an honest echo of what git said beats a
/// guess at what it meant.
fn short<'a>(refname: &'a [u8], namespace: &[u8]) -> &'a [u8] {
    refname.strip_prefix(namespace).unwrap_or(refname)
}

/// Output up to its one trailing newline.
fn trimmed(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(b"\n").unwrap_or(bytes)
}

/// The display form of bytes git emitted.
///
/// Where this lands in a *model field*, the field is human text — a stash
/// message, a reflog subject — and the comment there says why decoding
/// becomes right at that point. Names never come through here; they stay
/// [`PathBytes`] end to end because verbs aim them back at git.
fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// One `for-each-ref` record over local branches, before counts run.
///
/// Clones because one run of the listing serves the two reads that ask for
/// it beside each other — see [`Binary::ref_tables`] for what is shared and
/// what is not.
#[derive(Clone, Debug)]
struct RawBranch {
    /// The full ref, `refs/heads/main` — kept whole because this is what
    /// addresses git; the short name is cut only when the model is built.
    refname: PathBytes,
    commit: String,
    head: bool,
    upstream: Option<RawUpstream>,
}

/// The tracking pair as configuration holds it, plus whether comparing
/// against it is even possible.
#[derive(Clone, Debug)]
struct RawUpstream {
    remote: PathBytes,
    /// The merge ref on the remote side, e.g. `refs/heads/main`.
    upstream_ref: PathBytes,
    /// The local ref a fetch updates for this pair, e.g.
    /// `refs/remotes/origin/main` — what counts are measured against, and
    /// not derivable from the two halves above without guessing where the
    /// remote's name ends.
    tracking_ref: PathBytes,
    track: Track,
}

/// Whether a branch can be compared against its upstream at all.
///
/// `%(upstream:track)` answers two cases outright — "" (equal) and "[gone]"
/// (the upstream's ref no longer exists locally) — and both retire the
/// rev-list that measures everything else. Its remaining values carry the
/// counts in prose, which are never parsed: they are re-measured exactly by
/// `rev-list --left-right --count`, where the numbers are numbers.
#[derive(Clone)]
enum Track {
    Synced,
    Gone,
    Diverged,
}

impl std::fmt::Debug for Track {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Track::Synced => "synced",
            Track::Gone => "gone",
            Track::Diverged => "diverged",
        })
    }
}

fn track(field: &[u8]) -> Track {
    match field {
        b"" => Track::Synced,
        b"[gone]" => Track::Gone,
        _ => Track::Diverged,
    }
}

/// One run of the ref listing, split into the two halves the reads take.
///
/// The unit one `for-each-ref refs/heads refs/remotes` process answers with,
/// held only while that run is in flight — see [`Binary::ref_tables`] for
/// what may and may not outlive it. `Clone` because a read that joined a
/// sibling's in-flight run copies its own halves out of the shared answer.
#[derive(Clone, Debug)]
struct RefTables {
    /// The local branches, in git's recency order; the checked-out branch
    /// is pinned to the front only when [`Repo::branches`] builds the model.
    heads: Vec<RawBranch>,
    /// The branches as the remotes hold them, in git's default refname order.
    remotes: Vec<RemoteBranch>,
    /// Each remote's `<remote>/HEAD` alias, as `(remote, branch)`: the
    /// branch a clone checked out first, which is the remote's own answer
    /// to "which branch is trunk". Read off the same listing for free.
    remote_heads: Vec<(Vec<u8>, Vec<u8>)>,
}

/// The cell one in-flight ref listing runs against, shared by the reads that
/// arrived beside each other.
type RefRead = std::sync::Arc<std::sync::OnceLock<Result<RefTables>>>;

/// Both ref listings out of one [`BRANCH_FORMAT`] run: the local branches in
/// the order git handed back — most recently committed first, git's own
/// refname order breaking the ties — and the remote branches in git's
/// default listing order.
///
/// Empty fields are preserved, not filtered — "no upstream configured"
/// arrives as two empty pieces between NULs, and filtering empties would
/// slide every later field into their slots. A line that does not split into
/// exactly [`BRANCH_ARITY`] pieces is skipped whole: git prefixes warning
/// lines to this output, and one malformed record must not shift another's
/// fields.
///
/// The two halves come out of one run sorted by one sort —
/// `--sort=-committerdate` is global, a `for-each-ref` cannot sort its two
/// patterns differently — and the local half keeps that order as it stands,
/// because git's comparator is a total order (its own final tiebreak is
/// refname order, so no two records ever compare equal) and the restriction
/// of a total order to the refs under `refs/heads` is exactly the order
/// asking for `refs/heads` alone gets. The remote half cannot keep it: asked
/// alone, `refs/remotes` comes back in git's default order, which is
/// refname order — so the records that survived the split are re-sorted by
/// refname here, which is byte-for-byte what the alone run hands back.
fn parse_ref_tables(raw: &[u8]) -> RefTables {
    let mut heads = Vec::new();
    let mut remotes = Vec::new();
    let mut remote_heads = Vec::new();
    for line in raw.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&[u8]> = line.split(|b| *b == 0).collect();
        if f.len() != BRANCH_ARITY {
            continue;
        }
        // One record shape for both namespaces; the refname says which half
        // a line belongs to, and a ref under neither pattern (none is asked
        // for, but nothing here guesses) is dropped rather than filed.
        if f[0].starts_with(HEADS_PREFIX) {
            heads.push(branch_record(&f));
        } else if let Some(r) = remote_record(&f) {
            remotes.push(r);
        } else if let Some(head) = remote_head_record(&f) {
            remote_heads.push(head);
        }
    }
    remotes.sort_unstable_by(|a, b| {
        a.remote
            .as_bytes()
            .cmp(b.remote.as_bytes())
            .then_with(|| a.branch.as_bytes().cmp(b.branch.as_bytes()))
    });
    RefTables {
        heads,
        remotes,
        remote_heads,
    }
}

/// The `<remote>/HEAD` alias out of one record: `(remote, branch)` when the
/// refname is `refs/remotes/<remote>/HEAD` and its symref target sits under
/// the same remote. A target elsewhere names no branch of that remote and is
/// dropped rather than guessed at.
fn remote_head_record(f: &[&[u8]]) -> Option<(Vec<u8>, Vec<u8>)> {
    let remote = f[0].strip_prefix(REMOTES_PREFIX)?.strip_suffix(b"/HEAD")?;
    let target = f[7].strip_prefix(REMOTES_PREFIX)?;
    let branch = target.strip_prefix(remote)?.strip_prefix(b"/")?;
    (!remote.is_empty() && !branch.is_empty()).then(|| (remote.to_vec(), branch.to_vec()))
}

/// One [`BRANCH_FORMAT`] record over a local branch, fields already split.
///
/// Positional throughout: see [`parse_ref_tables`] for the framing and the
/// reason a malformed line never gets here.
fn branch_record(f: &[&[u8]]) -> RawBranch {
    let upstream = match (f[2].is_empty(), f[3].is_empty(), f[4].is_empty()) {
        // All three atoms or nothing: half a pair names no upstream, so
        // none is claimed rather than one guessed from partial words.
        (false, false, false) => Some(RawUpstream {
            tracking_ref: PathBytes::from_bytes(f[2]),
            remote: PathBytes::from_bytes(f[3]),
            upstream_ref: PathBytes::from_bytes(f[4]),
            track: track(f[5]),
        }),
        _ => None,
    };
    RawBranch {
        refname: PathBytes::from_bytes(f[0]),
        commit: lossy(f[1]),
        head: f[6].first() == Some(&b'*'),
        upstream,
    }
}

/// One [`BRANCH_FORMAT`] record over a remote-tracking ref, fields already
/// split: `refs/remotes/<remote>/<branch>` and the commit.
///
/// The first slash after the namespace divides remote from branch — the same
/// convention every git reader applies, because a slash *inside* a remote
/// name is unreadable through any flat ref listing, this one included. The
/// symbolic `<remote>/HEAD` alias a clone writes beside the real branches is
/// not a branch and is dropped.
fn remote_record(f: &[&[u8]]) -> Option<RemoteBranch> {
    let rest = f[0].strip_prefix(REMOTES_PREFIX)?;
    let mut halves = rest.splitn(2, |b| *b == b'/');
    let (remote, branch) = match (halves.next(), halves.next()) {
        (Some(r), Some(b)) if !b.is_empty() => (r, b),
        _ => return None,
    };
    if branch == b"HEAD" {
        return None;
    }
    Some(RemoteBranch {
        remote: PathBytes::from_bytes(remote),
        branch: PathBytes::from_bytes(branch),
        commit: lossy(f[1]),
    })
}

/// `git worktree list --porcelain` in: blank-line-separated blocks, each
/// opening `worktree <path>`, a branch-holding one carrying
/// `branch refs/heads/<name>` beside its `HEAD <oid>`. Yields the branch
/// names checked out anywhere **but** `root` — the block whose worktree is
/// the repository's own toplevel is HEAD's, already marked as the checkout,
/// and a detached worktree carries no `branch` line at all, so the same
/// lookup that finds a branch skips it.
///
/// Lossy UTF-8 throughout, per house rules: git's output is bytes, and a
/// ref's near-miss decode is a display word, never an address.
fn parse_worktree_branches(raw: &[u8], root: &Path) -> Vec<String> {
    let text = String::from_utf8_lossy(raw);
    let mut out = Vec::new();
    for block in text.split("\n\n") {
        let mut path = None;
        let mut branch = None;
        for line in block.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = Some(p);
            } else if let Some(b) = line.strip_prefix("branch refs/heads/") {
                branch = Some(b.to_string());
            }
        }
        if let (Some(p), Some(b)) = (path, branch) {
            // Component-wise, not textual: a trailing slash on the opened
            // root is the same directory, and must not un-exclude its block.
            if Path::new(p).components().ne(root.components()) {
                out.push(b);
            }
        }
    }
    out
}

/// The name stash `index` answers to: `stash@{n}`, bytes because it is an
/// address and not text.
///
/// Derived fresh at every verb, never stored: a drop renumbers everything
/// above it — the former `stash@{1}` *is* `stash@{0}` afterwards — and git's
/// numbering is the only truth there is. Re-deriving per call is what keeps a
/// held index from quietly aiming at whatever moved into its slot.
fn stash_ref(index: usize) -> Vec<u8> {
    format!("stash@{{{index}}}").into_bytes()
}

/// `git stash list -z --format=%H%x00%gs`, parsed.
///
/// `-z` ends every entry with NUL instead of a newline — the message inside
/// may hold any character a commit message may, newlines included — so the
/// stream splits into fixed pairs of fields with no line anywhere in it.
///
/// The index is the position: the list **is** the stash reflog read
/// newest-first, so entry `i` *is* `stash@{i}`, which is why `%gd` is not
/// asked for and re-derived from nothing.
///
/// The message decodes lossily, deliberately, exactly here: it is human text
/// shown to a person, and no verb ever aims at it — stashes are addressed by
/// [`Stash::index`] — so the raw bytes have nowhere further to travel and a
/// bad byte becomes U+FFFD instead of failing the whole stack.
fn parse_stashes(raw: &[u8]) -> Vec<Stash> {
    let fields: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    fields
        .chunks(2)
        .enumerate()
        .filter_map(|(index, rec)| match rec {
            [commit, message] => Some(Stash {
                index,
                commit: lossy(commit),
                message: String::from_utf8_lossy(message).into_owned(),
            }),
            _ => None,
        })
        .collect()
}

/// `git remote -v`: one line per URL as `<name>\t<url> (fetch)` or
/// `(push)`.
///
/// Neither half of a line can contain a newline — remote names are ref
/// components and config values cannot hold a raw one — so lines frame
/// records without a stronger separator. The same URL serving both
/// directions is listed once; an explicit distinct push URL is kept beside
/// the fetch URL, in the order git reported them.
fn parse_remotes(raw: &[u8]) -> Vec<Remote> {
    let mut out: Vec<Remote> = Vec::new();
    for line in raw.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Some(tab) = line.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let body = &line[tab + 1..];
        let url = match body
            .strip_suffix(b" (fetch)")
            .or_else(|| body.strip_suffix(b" (push)"))
        {
            Some(url) => url,
            None => continue,
        };
        let name = PathBytes::from_bytes(&line[..tab]);
        // URLs display and are never aimed at anything — verbs address the
        // remote by name — so this decode loses nothing that gets used.
        let url = String::from_utf8_lossy(url).into_owned();
        match out.iter_mut().find(|r| r.name == name) {
            Some(remote) => {
                if !remote.urls.contains(&url) {
                    remote.urls.push(url);
                }
            }
            None => out.push(Remote {
                name,
                urls: vec![url],
            }),
        }
    }
    out
}

/// `for-each-ref` over `refs/tags`: refname, peeled commit, object itself.
///
/// `%(*objectname)` peels an annotated tag to the commit it names and comes
/// back empty for a lightweight tag, whose own object already *is* the
/// commit — so the model carries the commit either way, positionally.
fn parse_tags(raw: &[u8]) -> Vec<Tag> {
    let mut out = Vec::new();
    for line in raw.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&[u8]> = line.split(|b| *b == 0).collect();
        let [refname, peeled, object, kind, subject] = f[..] else {
            continue;
        };
        out.push(Tag {
            name: PathBytes::from_bytes(short(refname, TAGS_PREFIX)),
            commit: lossy(if peeled.is_empty() { object } else { peeled }),
            annotated: kind == b"tag",
            // `contents:subject` on a lightweight tag is the *commit's*
            // subject, not a tag message — only an annotated tag carries one.
            subject: (kind == b"tag" && !subject.is_empty()).then(|| lossy(subject)),
        });
    }
    out
}

/// `git reflog show --date=unix --format=%h%x00%gd%x00%gs`, newest first.
///
/// Under `--date=unix` the selector carries the entry's own date
/// (`HEAD@{1797736776}`), not its ordinal. The ordinal is what the recovery
/// verbs address, and it is the entry's position: `reflog show` lists
/// `@{0}, @{1}, …` in order with no gaps. So one read gives both, and no
/// second read can be paired with a reflog that moved in between.
///
/// Lines frame records because a reflog subject is single-line by
/// construction — git folds newlines away when it writes an entry — and NULs
/// split the three fields inside one.
///
/// Both text fields decode lossily, deliberately, at this boundary: the
/// subject is history shown to a person and the selector (`HEAD@{3}`) is
/// ASCII git itself generated. Neither addresses an object the way a branch
/// name does, so there is no verb these bytes have to survive.
fn parse_reflog(raw: &[u8]) -> Vec<ReflogEntry> {
    let mut out = Vec::new();
    for line in raw.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&[u8]> = line.split(|b| *b == 0).collect();
        let [commit, selector, message] = f[..] else {
            continue;
        };
        out.push(ReflogEntry {
            commit: lossy(commit),
            selector: ordinal_selector(selector, out.len()),
            message: String::from_utf8_lossy(message).into_owned(),
            time: reflog_time(selector),
        });
    }
    out
}

/// `HEAD@{1797736776}` as `HEAD@{3}` for the entry at position 3.
fn ordinal_selector(dated: &[u8], index: usize) -> String {
    let name = match dated.windows(2).position(|w| w == b"@{") {
        Some(at) => &dated[..at],
        None => dated,
    };
    format!("{}@{{{index}}}", String::from_utf8_lossy(name))
}

/// The unix timestamp git prints in `%gd` under `--date=unix`, e.g.
/// `HEAD@{1797736776}`. A git too old to honour `--date` here prints the
/// ordinal instead (`HEAD@{0}`); read as a date that would be 1970, so only
/// plausible unix seconds count.
fn reflog_time(selector: &[u8]) -> Option<i64> {
    let start = selector.windows(2).position(|w| w == b"@{")? + 2;
    let end = selector[start..].iter().position(|b| *b == b'}')? + start;
    let secs: i64 = std::str::from_utf8(&selector[start..end])
        .ok()?
        .parse()
        .ok()?;
    (secs >= 1_000_000_000).then_some(secs)
}

// ------------------------------------------------------------------- internals

/// A gitlink: `--raw`'s mode for a submodule.
///
/// The OID in that record is a *commit* in another repository, not a blob in
/// this one, so there is nothing to fetch and nothing to diff. git prints a
/// one-line synthetic file instead, and matching it byte for byte is what makes
/// a submodule bump read as a submodule bump rather than as an empty diff.
const GITLINK: &str = "160000";

/// One `--raw` record, before its blobs have been fetched.
///
/// The paths are [`PathBytes`] — raw, undecoded — because the working-tree
/// read on the new side of a null-OID record addresses the filesystem with
/// them, and a decode there would look for a file git never named. The modes
/// and OIDs are ASCII by git's own grammar.
#[derive(Debug, PartialEq, Eq)]
struct RawChange {
    path: PathBytes,
    old_path: Option<PathBytes>,
    status: char,
    old_mode: String,
    new_mode: String,
    old_oid: String,
    new_oid: String,
}

impl RawChange {
    /// What one side's content is, when it is not a blob to be fetched.
    fn synthetic(mode: &str, oid: &str) -> Option<Vec<u8>> {
        if mode != GITLINK {
            return None;
        }
        if is_null_oid(oid) {
            return Some(Vec::new());
        }
        Some(format!("Subproject commit {oid}\n").into_bytes())
    }
}

/// `git diff --raw -z` output.
///
/// ```text
/// :100644 100644 a1b2c3… d4e5f6… M\0src/main.rs\0
/// :100644 100644 a1b2c3… d4e5f6… R096\0old/name\0new/name\0
/// ```
///
/// Everything up to the status letter is space-separated; the paths after it are
/// NUL-terminated, and a rename or copy carries two of them. Exactly one leading
/// colon is consumed — the rest of the record has no colons. Anything that does
/// not start with `:` is skipped rather than guessed at — `git show` prefixes a
/// commit header that `--format=` does not always suppress.
///
/// Bytes end to end, with the same framing discipline as the porcelain v2
/// parser: every path slot is consumed exactly once, present or not, so one
/// malformed record can never shift the stream and rename somebody else's
/// file. A path is whatever bytes git emitted — no decode happens until a
/// [`Pair`] is built for display.
///
/// A record starting with *two* colons is a combined diff (`::100644 100644
/// 100644 … MM`): git only emits one for a merge when asked, and it carries N
/// modes, N OIDs and an N-letter status. Decoding that into this parser's five
/// positional slots fabricates data — mode in place of OID, a hex digit in place
/// of a status — so such a record is refused, not guessed at. The show path
/// passes `--diff-merges=first-parent`, which keeps git from sending any.
fn parse_raw(raw: &[u8]) -> Vec<RawChange> {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut out = Vec::new();
    let mut fields = raw.split(|b| *b == 0);
    while let Some(meta) = fields.next() {
        // The record proper starts after the last line break in this piece:
        // `git show` prefixes a newline (or more) before the first record.
        let Some(meta) = meta
            .rsplit(|b| *b == b'\n')
            .next()
            .and_then(|m| m.strip_prefix(b":"))
        else {
            continue;
        };
        // A second leading colon marks a combined record: N modes, N oids and an
        // N-letter status that this fixed-slot parser would read as garbage. With
        // --diff-merges=first-parent git cannot send one; refuse rather than decode.
        if meta.first() == Some(&b':') {
            continue;
        }
        let parts: Vec<&[u8]> = meta
            .split(|b| *b == b' ')
            .filter(|p| !p.is_empty())
            .collect();
        // mode_old mode_new oid_old oid_new status
        if parts.len() < 5 {
            continue;
        }
        let status = parts[4].first().copied().unwrap_or(b'M') as char;
        // One path field per record, consumed whether it parses or not; an
        // empty field is an absent path, and the record behind it is skipped —
        // but never left for the next record to trip over.
        let Some(first) = fields.next().filter(|p| !p.is_empty()) else {
            continue;
        };
        // R and C are the only statuses with a second path, and it is the one
        // the file is called now.
        let (old_path, path) = match status {
            'R' | 'C' => match fields.next().filter(|p| !p.is_empty()) {
                Some(second) => (
                    Some(PathBytes::from_bytes(first)),
                    PathBytes::from_bytes(second),
                ),
                None => (None, PathBytes::from_bytes(first)),
            },
            _ => (None, PathBytes::from_bytes(first)),
        };
        // An unmerged path comes twice from a working-tree diff: a `U` record
        // with no content on either side, then the diff against our stage.
        // The first says nothing the second does not, and drawn as a pair it
        // is the whole file added.
        if out
            .last()
            .is_some_and(|last: &RawChange| last.status == 'U' && last.path == path)
        {
            out.pop();
        }
        out.push(RawChange {
            path,
            old_path,
            status,
            old_mode: text(parts[0].strip_prefix(b":").unwrap_or(parts[0])),
            new_mode: text(parts[1]),
            old_oid: text(parts[2]),
            new_oid: text(parts[3]),
        });
    }
    out
}

/// Whether one side of a [`RawChange`] has a blob on the wire: not a gitlink,
/// whose OID is a *commit* in another repository and gets "missing" back, and
/// not a null OID, which means "not in the object database". The exact
/// predicate that builds the request list, asked again while consuming so the
/// answers stay paired with their file.
fn fetchable(mode: &str, oid: &str) -> bool {
    !is_null_oid(oid) && mode != GITLINK
}

/// One `git cat-file --batch`, answered in request order.
///
/// Writing the request list has to happen on another thread. `cat-file` answers
/// as it reads, so a large enough request fills the pipe git is writing into
/// while this process is still filling the pipe git is reading from, and both
/// sides block forever. It is not a rare shape — a thousand-file diff is two
/// thousand OIDs.
///
/// Reading stays incremental rather than slurping the whole output: each
/// answer is parsed and handed over as it arrives, so a file's blobs can be
/// dropped before the next file's are read.
struct BlobStream {
    child: Option<Child>,
    reader: Option<BufReader<ChildStdout>>,
    stderr: Option<JoinHandle<Vec<u8>>>,
    writer: Option<JoinHandle<()>>,
}

impl BlobStream {
    /// Starts the batch. Nothing was asked for, nothing is started — a clean
    /// working tree takes no process at all.
    fn start(repo: &Path, oids: &[&str]) -> Result<Self> {
        if oids.is_empty() {
            return Ok(Self {
                child: None,
                reader: None,
                stderr: None,
                writer: None,
            });
        }
        let mut child = programs::command("git")
            .arg("-C")
            .arg(repo)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run git cat-file: {e}"))?;

        // One buffer for the whole request: a `[oid, b"\n"].concat()` per OID
        // was an allocation each, for bytes written once and never read again.
        let mut request = Vec::with_capacity(oids.iter().map(|o| o.len() + 1).sum::<usize>());
        for o in oids {
            request.extend_from_slice(o.as_bytes());
            request.push(b'\n');
        }
        let mut stdin = child.stdin.take().expect("piped");
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&request);
            // Dropping it closes the pipe, which is what tells `cat-file` to exit.
        });

        let stderr = child.stderr.take().expect("piped");
        // Drained concurrently: an error long enough to fill the pipe must not
        // be able to block git while nobody is reading its answer stream yet.
        let stderr = std::thread::spawn(move || {
            let mut err = Vec::new();
            let mut stderr = stderr;
            let _ = stderr.read_to_end(&mut err);
            err
        });
        let stdout = child.stdout.take().expect("piped");
        Ok(Self {
            child: Some(child),
            reader: Some(BufReader::new(stdout)),
            stderr: Some(stderr),
            writer: Some(writer),
        })
    }

    /// The next answer in request order.
    ///
    /// `<oid> SP <type> SP <size> LF <size bytes> LF`, or `<oid> SP missing LF`
    /// for a blob a shallow or partial clone does not have. Bytes throughout:
    /// a blob is not text and the header's size is authoritative, so this
    /// never has to guess where a record ends.
    fn answer(&mut self) -> Result<Option<Vec<u8>>> {
        match self.answer_within(u64::MAX)? {
            Fetched::Body(bytes) => Ok(Some(bytes)),
            // Unreachable by construction: every object is within `u64::MAX`,
            // so a refusal here would mean this file grew a limit it never
            // passed in.
            Fetched::TooBig(_) => unreachable!("no limit was asked for"),
            Fetched::Missing => Ok(None),
        }
    }

    /// The next answer in request order, refused when the object is over
    /// `cap` bytes.
    ///
    /// The size is in the header, which is the whole point: a viewer that may
    /// not hold a two-gigabyte blob learns that from twelve bytes of answer
    /// and never allocates the body. What it does cost is the *drain* — git is
    /// already writing those bytes into the pipe, and closing this end mid-body
    /// is a git killed by `SIGPIPE` reported as a failure for a file that is
    /// merely large. So the body is read and thrown away, in fixed-size chunks,
    /// and only on the path where somebody asked for a file they were warned
    /// about.
    fn answer_within(&mut self, cap: u64) -> Result<Fetched> {
        let Some(stream) = self.reader.as_mut() else {
            return Ok(Fetched::Missing);
        };
        let mut header = Vec::new();
        let read = stream
            .read_until(b'\n', &mut header)
            .map_err(|e| format!("git cat-file: {e}"))?;
        if read == 0 {
            // Every requested answer was written before any of this could run;
            // ending early is a broken protocol, not an empty diff.
            return Err("git cat-file: unexpected end of output".into());
        }
        let header = String::from_utf8_lossy(&header).into_owned();
        let parts: Vec<&str> = header.split_whitespace().collect();
        // "<oid> missing" — treated as absent rather than as an error: a
        // blobless clone of git/git is a supported fixture, and one unreachable
        // side is still a diff worth showing.
        let Some(size) = parts.get(2).and_then(|s| s.parse::<u64>().ok()) else {
            return Ok(Fetched::Missing);
        };
        if size > cap {
            let mut left = size;
            let mut sink = [0u8; 64 * 1024];
            while left > 0 {
                let want = (left as usize).min(sink.len());
                stream
                    .read_exact(&mut sink[..want])
                    .map_err(|e| format!("git cat-file: {e}"))?;
                left -= want as u64;
            }
            let mut terminator = [0; 1];
            stream
                .read_exact(&mut terminator)
                .map_err(|e| format!("git cat-file: {e}"))?;
            return Ok(Fetched::TooBig(size));
        }
        let mut content = vec![0; size as usize];
        stream
            .read_exact(&mut content)
            .map_err(|e| format!("git cat-file: {e}"))?;
        let mut terminator = [0; 1];
        stream
            .read_exact(&mut terminator)
            .map_err(|e| format!("git cat-file: {e}"))?;
        Ok(Fetched::Body(content))
    }

    /// Waits for git to exit and reports failure the way a slurped run did:
    /// closing our end of the pipe first, so git cannot block on answers
    /// nobody will read.
    fn finish(mut self) -> Result<()> {
        self.close()?;
        Ok(())
    }

    /// Shared by `finish` and `Drop`, because an early error leaves the same
    /// three things behind as a completed run does.
    fn close(&mut self) -> Result<()> {
        drop(self.reader.take()); // EOF for git, and no pipe left to block on
        let err = self
            .stderr
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if let Some(mut child) = self.child.take() {
            let status = child.wait().map_err(|e| format!("git cat-file: {e}"))?;
            let _ = self.writer.take().and_then(|h| h.join().ok());
            if !status.success() {
                return Err(format!(
                    "git cat-file: {}",
                    String::from_utf8_lossy(&err).trim()
                ));
            }
        }
        Ok(())
    }
}

impl Drop for BlobStream {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// The new side's content when the object database had nothing: from the
/// working tree.
///
/// A null OID here means "not in the object database", which for the new side of
/// a working-tree diff is the ordinary case — the file has been edited and not
/// staged, so what it says now is on disk and nowhere else.
///
/// The old side has no equivalent. A null OID there means the file did not
/// exist, and reading the working tree for it would diff an added file against
/// itself and report that nothing changed.
fn new_side(oid: &str, repo: &Path, path: &[u8]) -> Option<Vec<u8>> {
    // Reached only when the fetch had nothing for the new side. The ordinary
    // case is a null OID: the content is the working tree's and nowhere else.
    // The extraordinary case is newer git hashing worktree content for a
    // rename record (an R068 carrying a real OID for a blob that was never
    // written to the object database) — the fetch answers "missing", and the
    // worktree is still the remaining truth. The old side has no equivalent
    // of either: a null OID there means the file did not exist, and reading
    // the working tree for it would diff an added file against itself and
    // report that nothing changed.
    let _ = oid;
    let full = join_raw(repo, path);
    // The same door `worktree_side` holds: a path that is not a regular file
    // (a symlink to a device, a fifo) is a read that can never end, so it is
    // refused before it can hang the read.
    if !std::fs::metadata(&full).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let mut file = worktree_file(&full)?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes).ok()?;
    Some(bytes)
}

/// What one `cat-file --batch` answer was.
///
/// Three answers and not two, because "too big to hold" and "not in the object
/// database" are different sentences — the first has an object id and a size
/// the reader can print, the second has nothing at all.
#[derive(Debug)]
enum Fetched {
    Body(Vec<u8>),
    TooBig(u64),
    Missing,
}

/// A fetched answer as a side of a blob pair, keeping the object id the fetch
/// was addressed with — which is what a cache keys on, and the same string the
/// answer's own header carried.
fn side_of(fetched: Fetched, oid: &str) -> BlobSide {
    match fetched {
        Fetched::Body(bytes) => BlobSide::Held(Blob::new(Some(oid.to_string()), bytes.into())),
        Fetched::TooBig(size) => BlobSide::TooBig {
            oid: Some(oid.to_string()),
            size,
        },
        Fetched::Missing => BlobSide::Absent,
    }
}

/// A working-tree side: the file on disk, under the same cap the object
/// database's answer is bounded by.
///
/// Stat first, read after — a file over the limit is refused by its size rather
/// than read into memory to find out, and the read is capped too: one that
/// grows past the limit between the two is refused, not loaded whole. A file
/// that shrinks mid-read is simply the smaller file, which is what it is.
fn worktree_side(root: &Path, path: &[u8], cap: u64) -> BlobSide {
    let full = join_raw(root, path);
    let Ok(meta) = std::fs::metadata(&full) else {
        // Unreadable — a broken symlink, a file deleted between the list and
        // this read — is nothing to show, not an error.
        return BlobSide::Absent;
    };
    // Only a regular file is a side. `metadata` follows links, so this is
    // also the door a symlink is held to: one to a device reports a length
    // of 0 and a read that never ends, one to a fifo a read that never
    // starts — and either hangs the one job thread every later write shares.
    if !meta.is_file() {
        return BlobSide::Absent;
    }
    if meta.len() > cap {
        return BlobSide::TooBig {
            oid: None,
            size: meta.len(),
        };
    }
    let Some(mut file) = worktree_file(&full) else {
        return BlobSide::Absent;
    };
    // The read itself is capped, not just the stat: a file that grows past
    // the limit between the two is refused, not loaded whole. The size in the
    // refusal is re-stat'ed on the descriptor, so the number reported is the
    // file that is, not the file that was.
    let mut bytes = Vec::with_capacity((meta.len()).min(cap) as usize);
    match std::io::Read::take(&mut file, cap + 1).read_to_end(&mut bytes) {
        Err(_) => BlobSide::Absent,
        Ok(_) if bytes.len() as u64 > cap => BlobSide::TooBig {
            oid: None,
            size: file.metadata().map(|m| m.len()).unwrap_or(cap + 1),
        },
        Ok(_) => BlobSide::Held(Blob::new(None, bytes.into())),
    }
}

/// A worktree file opened and re-verified on its descriptor: a regular file,
/// or nothing.
///
/// The pre-open `metadata` check is what refuses the link targets that cannot
/// be read (devices, fifos); this re-check is the swap race — the file that
/// was statted is the file that was opened only when the descriptor says so.
fn worktree_file(full: &Path) -> Option<std::fs::File> {
    let file = std::fs::File::open(full).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

/// How much of a file says whether it is binary.
const BINARY_PROBE: usize = 8000;

/// A NUL byte in the first 8 KB, which is git's own test. A real text file does
/// not contain one and every binary format does.
fn is_binary(content: &[u8]) -> bool {
    content.iter().take(BINARY_PROBE).any(|b| *b == 0)
}

/// Content into lines, one shared handle each.
///
/// **Never `read_to_string`.** Git guarantees no encoding, real history carries
/// Latin-1 author names and `git/git` has commits that are not valid UTF-8 at
/// all. Never fail to show a repo over one bad byte.
///
/// A trailing newline terminates the last line rather than starting an empty
/// one. A file that ends without one is indistinguishable here, which loses
/// git's `\ No newline at end of file` — a gap, and the same one
/// `parse_unified_diff` has.
///
/// **The carriage return of a CRLF line stays in the line.** Stripping it here
/// is the plausible-looking bug: `\r` is *content*, git diffs it, and acquisition
/// is not the layer that gets to decide it does not count. A commit that
/// converts a file's endings then arrived as a file with no changes in it — git
/// reporting three insertions and three deletions where this reported `+0 -0`,
/// which reads exactly like a binary file and is the one shape a diff viewer must
/// never produce. It also disagreed with [`crate::parse_unified_diff`], which
/// keeps the byte: the same commit read one way from a repository and another
/// from a `.diff` of itself.
///
/// Which leaves the presentation of a control character to a presentation, where
/// it belongs — the terminal already substitutes `·` for one. And it puts the
/// *choice* where the rule says it goes: ignoring a `\r` is
/// [`Whitespace`](gitten_core::differ::Whitespace)'s to make, and every mode
/// above `Exact` trims it for free because `\r` is whitespace.
fn lines(content: &[u8]) -> Vec<Arc<str>> {
    let text = String::from_utf8_lossy(content);
    let text = text.strip_suffix('\n').unwrap_or(&text);
    if text.is_empty() && content.is_empty() {
        return Vec::new();
    }
    text.split('\n').map(Arc::from).collect()
}

// ------------------------------------------------------------------ the stream

/// `git log` as it arrives, not after it finishes.
///
/// One reader thread consumes the child's stdout into
/// [`gitten_core::LogParser`], which holds every complete record; the owner
/// drains what has arrived so far at its own pace and decides when the list
/// is full enough to draw. The first records land while git is still working
/// through the tail — for a 5,000-commit history, the first screenful costs
/// git's startup and one buffer, not the whole walk — and the final answer
/// is byte-for-byte the one [`Repo::log`] returns, from the same invocation
/// parsed by the same record rules.
///
/// Dropping the stream takes the process with it: the child is killed so the
/// reader's blocking read unblocks, and the reader then marks the state done
/// so nothing waits on a gate that will never open. An implementation that
/// cannot stream never sees any of this — [`Repo::log_stream`]'s default
/// wraps a plain [`Repo::log`] as one finished batch.
pub struct LogStream {
    /// What the reader thread and the owner share: commits parsed since the
    /// last drain, the reader's error, and whether stdout has ended.
    shared: Arc<StreamShared>,
    /// The process and its threads — `None` on the not-streamed path, where
    /// everything is already in `shared`.
    live: Option<Live>,
}

struct StreamShared {
    state: Mutex<StreamState>,
    gate: Condvar,
}

struct StreamState {
    ready: Vec<Commit>,
    /// The reader's own failure — a read error, or git exiting nonzero.
    /// `None` is a clean stream; an empty history is a clean stream that
    /// simply produced nothing, and the caller says that part.
    error: Option<String>,
    done: bool,
}

/// The live pieces. The child sits behind the mutex because both the reader
/// thread (at EOF, to reap it) and the drop (to kill a stream abandoned
/// mid-flight) want it, and neither wants to race the other. The stderr
/// reader belongs to the log reader, which joins it on every path out.
struct Live {
    child: Arc<Mutex<Child>>,
    reader: Option<JoinHandle<()>>,
}

impl LogStream {
    /// The not-streamed path: every commit already in hand, the stream done.
    fn finished(commits: Vec<Commit>) -> Self {
        Self {
            shared: Arc::new(StreamShared {
                state: Mutex::new(StreamState {
                    ready: commits,
                    error: None,
                    done: true,
                }),
                gate: Condvar::new(),
            }),
            live: None,
        }
    }

    /// Spawns `git log` and its reader.
    fn spawn(root: &Path, limit: usize) -> Result<Self> {
        let mut child = programs::command("git")
            .arg("-C")
            .arg(root)
            .args(["log", "--topo-order", "-n", &limit.to_string()])
            .arg(format!("--format={LOG_FORMAT}"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run git log: {e}"))?;
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        // The stderr handle belongs to the reader thread, which joins it on
        // every path out — its own EOF, a read error, or a kill from below —
        // so dropping the stream joins one thread and gets both.
        let stderr = std::thread::spawn(move || {
            let mut stderr = stderr;
            let mut err = Vec::new();
            let _ = stderr.read_to_end(&mut err);
            err
        });
        let child = Arc::new(Mutex::new(child));
        let shared = Arc::new(StreamShared {
            state: Mutex::new(StreamState {
                ready: Vec::new(),
                error: None,
                done: false,
            }),
            gate: Condvar::new(),
        });
        let reader_shared = Arc::clone(&shared);
        let reader_child = Arc::clone(&child);
        // The same sentence `run` produces on a nonzero exit, built here
        // where the argument list is in one piece and carried into the
        // reader, which is where the exit is seen.
        let argv = format!("git log --topo-order -n {limit} --format={LOG_FORMAT}");
        let reader = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut parser = gitten_core::LogParser::new();
            let mut chunk = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        parser.push(&chunk[..n]);
                        let mut parsed = Vec::new();
                        parser.drain(&mut parsed);
                        if parsed.is_empty() {
                            continue;
                        }
                        let mut state = reader_shared.state.lock().expect("log stream state");
                        state.ready.extend(parsed);
                        drop(state);
                        reader_shared.gate.notify_all();
                    }
                    Err(e) => {
                        let mut state = reader_shared.state.lock().expect("log stream state");
                        state.error = Some(format!("reading git log: {e}"));
                        break;
                    }
                }
            }
            // Reap the child now that its stdout has ended, and say its
            // stderr if it failed — the same sentence `run` would produce.
            let status = reader_child.lock().expect("log stream child").wait();
            let failed = !status.map(|s| s.success()).unwrap_or(false);
            if failed {
                let raw = stderr.join().unwrap_or_default();
                let err = String::from_utf8_lossy(&raw);
                let mut state = reader_shared.state.lock().expect("log stream state");
                state.error = Some(format!("{argv}: {}", err.trim()));
            }
            let mut state = reader_shared.state.lock().expect("log stream state");
            state.done = true;
            drop(state);
            reader_shared.gate.notify_all();
            let _ = stderr;
        });
        Ok(Self {
            shared,
            live: Some(Live {
                child,
                reader: Some(reader),
            }),
        })
    }

    /// Blocks until at least one commit has arrived or the stream has ended —
    /// the first batch, for the launch that wants rows before its frame.
    /// Empty and `Ok` is a clean history that holds nothing; the caller says
    /// that part, exactly as `log`'s caller does. A stream that failed before
    /// producing anything is `Err` — the same shape `log` has.
    pub fn first(&mut self) -> Result<Vec<Commit>> {
        let mut state = self.shared.state.lock().expect("log stream state");
        while state.ready.is_empty() && !state.done {
            state = self.shared.gate.wait(state).expect("log stream state");
        }
        if let Some(error) = state.error.take() {
            if state.ready.is_empty() {
                return Err(error);
            }
            // A failure that arrived mid-stream leaves the records it
            // delivered as data; the tail's failure rides `error` below.
            state.error = Some(error);
        }
        Ok(std::mem::take(&mut state.ready))
    }

    /// Everything parsed since the last call, without waiting — what the
    /// loop between frames pulls. Empty means nothing new; [`Self::live`]
    /// says whether more can still arrive.
    pub fn drain(&mut self) -> Vec<Commit> {
        let mut state = self.shared.state.lock().expect("log stream state");
        std::mem::take(&mut state.ready)
    }

    /// Whether more commits can still arrive.
    pub fn live(&self) -> bool {
        !self.shared.state.lock().expect("log stream state").done
    }

    /// The reader's failure, if the stream ended with one. Read once
    /// [`Self::live`] is false; a failure that arrived mid-flight rides here
    /// while the records it did deliver ride [`Self::drain`].
    pub fn error(&self) -> Option<String> {
        self.shared
            .state
            .lock()
            .expect("log stream state")
            .error
            .clone()
    }
}

impl Drop for LogStream {
    fn drop(&mut self) {
        let Some(live) = self.live.take() else {
            return;
        };
        // Kill first: the reader's blocking read unblocks, its thread runs
        // to its own end — joining the stderr reader on the way, marking the
        // state done — and the join below waits only for that. A stream
        // already exhausted needs nothing: the reader reaped the child on
        // its way out.
        let done = self.shared.state.lock().expect("log stream state").done;
        if !done {
            let _ = live.child.lock().expect("log stream child").kill();
        }
        if let Some(reader) = live.reader {
            let _ = reader.join();
        }
        // A child killed above is reaped here; a child the reader already
        // waited on is gone, and `wait` on it is a harmless nothing.
        let _ = live.child.lock().map(|mut child| child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::differ::Whitespace;
    use gitten_core::refs::RefName;
    use std::process::Command;

    /// A throwaway repository, because untracked files and conflicts are the
    /// things that cannot be tested against a canned string: they exist only
    /// relative to a real working tree.
    ///
    /// Every repository is initialized on `main` explicitly, so no test can
    /// inherit whatever a machine's `init.defaultBranch` says; every command
    /// pins identity and signing off, so nothing leaks in from a global or
    /// system config either.
    struct Scratch(std::path::PathBuf);

    /// The flags every scratch command runs under, so a test sees only what it
    /// set up itself: identity (no ambient user), signing off (a machine with
    /// `commit.gpgsign` must not fail these), and the local-file protocol
    /// (submodules over a path, which modern git disables by default).
    const SCRATCH_CONFIG: [&str; 10] = [
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "status.renames=true",
        // A machine without a global default names unborn branches `master`,
        // and a bare repository's HEAD then dangles on it: clones are born on
        // a branch no push ever named, and `push origin main` cannot resolve.
        // The tests' branch names are spelled; so is the default.
        "-c",
        "init.defaultBranch=main",
    ];

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("gitten-git-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a temp dir");
            let me = Scratch(dir);
            me.git(&["init", "-q", "-b", "main", "."]);
            // Repo-local identity: a commit needs an author, and a machine
            // without a global one — a fresh CI runner, a container — refuses
            // every commit with "Author identity unknown". The tests must not
            // care whose machine they run on.
            me.git(&["config", "user.name", "gitten-test"]);
            me.git(&["config", "user.email", "test@gitten.local"]);
            me
        }

        /// A scratch repository acting as a remote: bare, because nothing ever
        /// checks it out.
        fn bare(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("gitten-git-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a temp dir");
            let me = Scratch(dir);
            me.git(&["init", "-q", "--bare", "."]);
            me
        }

        /// A clone of an existing repository at its own path, standing in for
        /// the second machine a real divergence between two branches needs.
        fn cloned(from: &std::path::Path, name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("gitten-git-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let mut cmd = Command::new("git");
            cmd.arg("-C").arg(std::env::temp_dir());
            cmd.args(SCRATCH_CONFIG);
            cmd.args(["clone", "-q"]).arg(from).arg(&dir);
            let out = cmd.output().expect("git clone runs");
            assert!(
                out.status.success(),
                "clone: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            Scratch(dir)
        }

        fn git(&self, args: &[&str]) {
            self.git_os(
                &args
                    .iter()
                    .map(|a| std::ffi::OsStr::new(*a).to_owned())
                    .collect::<Vec<_>>(),
            );
        }

        /// Every scratch command runs under [`SCRATCH_CONFIG`] plus the local-
        /// file protocol allowance; this is where the two are attached.
        fn cmd(&self, args: &[std::ffi::OsString]) -> Command {
            let mut cmd = Command::new("git");
            cmd.arg("-C").arg(&self.0);
            cmd.args(SCRATCH_CONFIG);
            cmd.args(["-c", "protocol.file.allow=always"]);
            cmd.args(args);
            cmd
        }

        /// The same, for arguments that are paths rather than text: git takes
        /// filenames as bytes on Unix, and a non-UTF-8 name is exactly what
        /// some of these tests are about.
        fn git_os(&self, args: &[std::ffi::OsString]) {
            let out = self.cmd(args).output().expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        /// For the calls whose *failure* is the point — a conflicted merge
        /// exits nonzero and leaves the state the test wants.
        fn git_failing(&self, args: &[&str]) {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&self.0)
                .args(SCRATCH_CONFIG)
                .args(args)
                .output()
                .expect("git runs");
        }

        /// The full object id of whatever `rev` resolves to, so assertions
        /// compare against git's own answer rather than a canned constant.
        fn rev_parse(&self, rev: &str) -> String {
            String::from_utf8(self.git_os_out(&["rev-parse".into(), rev.into()]))
                .unwrap()
                .trim()
                .to_string()
        }

        fn write(&self, path: &str, content: &[u8]) {
            self.write_bytes(path.as_bytes(), content);
        }

        /// A file whose *name* is bytes, not text — the shape a non-UTF-8
        /// pathname actually has on disk.
        ///
        /// False where the volume refuses the name outright. A filesystem that
        /// validates UTF-8 — macOS's APFS — answers `EILSEQ` for any name that
        /// is not text, which is a property of the volume and not of this
        /// code; byte-preserving Unix filesystems take the bytes as they come.
        /// Where it refuses there is nothing on disk to read, and the test
        /// falls back to what the machine makes possible.
        fn plant_raw(&self, path: &[u8], content: &[u8]) -> bool {
            let at = join_raw(&self.0, path);
            if let Some(parent) = at.parent() {
                std::fs::create_dir_all(parent).expect("a parent");
            }
            match std::fs::write(at, content) {
                Ok(()) => true,
                Err(e) if refused_name(&e) => false,
                Err(e) => panic!("a file: {e}"),
            }
        }

        fn write_bytes(&self, path: &[u8], content: &[u8]) {
            assert!(self.plant_raw(path, content), "the name was refused");
        }

        /// git with byte arguments, tolerating failure: true when it ran
        /// clean. A `git mv` *onto* a non-UTF-8 name fails the same way
        /// creating one does on a UTF-8-validating volume, and the caller has
        /// the same fallback.
        fn git_os_try(&self, args: &[std::ffi::OsString]) -> bool {
            self.cmd(args).output().expect("git runs").status.success()
        }

        /// git with byte arguments, output captured: for the plumbing calls
        /// that answer a question (`hash-object`).
        fn git_os_out(&self, args: &[std::ffi::OsString]) -> Vec<u8> {
            let out = self.cmd(args).output().expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        }

        fn open(&self) -> Handle {
            open(&self.0)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn paths(pairs: &[Pair]) -> Vec<&str> {
        pairs.iter().map(|p| p.path.as_str()).collect()
    }

    /// `EILSEQ`, the errno a UTF-8-validating filesystem answers when asked
    /// for a pathname that is not valid UTF-8 — 92 on the BSD lineage (macOS),
    /// 84 on Linux. Two integers nobody renumbers, and not worth a libc
    /// dependency to spell.
    const EILSEQ_BSD: i32 = 92;
    const EILSEQ_LINUX: i32 = 84;

    /// Whether the volume itself refused a pathname. APFS validates UTF-8 and
    /// there is nowhere for such bytes to go; a byte-preserving filesystem
    /// never answers this.
    fn refused_name(e: &std::io::Error) -> bool {
        matches!(e.raw_os_error(), Some(EILSEQ_BSD | EILSEQ_LINUX))
    }

    /// The lines as plain slices, for assertions.
    fn strs(lines: &[Arc<str>]) -> Vec<&str> {
        lines.iter().map(|l| l.as_ref()).collect()
    }

    /// A repository with a real remote — a bare scratch repository reached
    /// over its local path, no network — with one commit pushed under `-u`,
    /// so `main` tracks `origin/main` and the remote-tracking ref exists.
    /// That is the least state ahead/behind and gone-ness mean anything in.
    fn upstream_fixture(name: &str) -> (Scratch, Scratch) {
        let origin = Scratch::bare(&format!("{name}-origin"));
        let r = Scratch::new(name);
        r.write("seed.txt", b"seed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "seed"]);
        r.git(&[
            "remote",
            "add",
            "origin",
            &format!("{}", origin.0.display()),
        ]);
        r.git(&["push", "-q", "-u", "origin", "main"]);
        (r, origin)
    }

    fn branch<'a>(branches: &'a [Branch], name: &str) -> &'a Branch {
        branches
            .iter()
            .find(|b| b.name.as_bytes() == name.as_bytes())
            .unwrap_or_else(|| panic!("no branch {name} among {branches:?}"))
    }

    #[test]
    fn an_untracked_file_is_a_pair_with_nothing_opposite_it() {
        // The whole point: `git diff` cannot see these, so without the separate
        // `git status` pass "show me my uncommitted work" omits every file you
        // just created.
        let r = Scratch::new("untracked");
        r.write("tracked.txt", b"one\ntwo\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("tracked.txt", b"one\nCHANGED\n");
        r.write("new.txt", b"brand new\nsecond\n");

        let got = r.open().pairs("").expect("a working tree diff");
        assert_eq!(
            paths(&got),
            vec!["new.txt", "tracked.txt"],
            "untracked comes first"
        );
        let new = &got[0];
        assert_eq!(
            new.status, 'A',
            "an untracked file is an addition like any other"
        );
        assert!(new.old.is_empty(), "it has no old side");
        assert_eq!(strs(&new.new), ["brand new", "second"]);
        assert!(!new.binary);
    }

    #[test]
    fn a_working_tree_diff_is_correct_from_a_subdirectory() {
        // `--raw` and `--porcelain` paths are relative to the repo top level, but
        // the `repo` a caller passes is the cwd by default — a subdirectory. Join
        // a root-relative path onto that subdirectory and the on-disk read fails:
        // a modification reads as a full deletion (empty new side) and an
        // untracked file is skipped entirely. Both look like plausible output.
        let r = Scratch::new("subdir");
        r.write("sub/a.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("sub/a.txt", b"two\n");
        r.write("sub/new.txt", b"fresh\n");

        // Pass the subdirectory as `repo`, the way the cwd default does.
        let got = open(&r.0.join("sub"))
            .pairs("")
            .expect("a working tree diff");

        let names = paths(&got);
        assert!(
            names.contains(&"sub/new.txt"),
            "the untracked file must appear, not be silently skipped: {names:?}"
        );
        let modified = got
            .iter()
            .find(|p| p.path == "sub/a.txt")
            .expect("the modified file is in the diff");
        assert_eq!(
            strs(&modified.new),
            ["two"],
            "the modification keeps its new side rather than reading as a deletion"
        );
    }

    #[test]
    fn an_ignored_file_stays_out() {
        // `--untracked-files=all` respects `.gitignore`, which is what stops
        // `target/` arriving as forty thousand additions.
        let r = Scratch::new("ignored");
        r.write(".gitignore", b"skip/\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("skip/junk.txt", b"noise\n");
        r.write("kept.txt", b"yes\n");

        assert_eq!(paths(&r.open().pairs("").unwrap()), vec!["kept.txt"]);
    }

    #[test]
    fn an_untracked_directory_is_expanded_into_its_files() {
        // `git status` collapses one to `dir/` by default, and a diff of a
        // directory is not a thing. `--untracked-files=all` is what asks for
        // the files inside it.
        let r = Scratch::new("deep");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("a/b/c.txt", b"buried\n");

        assert_eq!(paths(&r.open().pairs("").unwrap()), vec!["a/b/c.txt"]);
    }

    #[test]
    fn a_path_with_a_space_survives_because_the_records_are_nul_separated() {
        // `git status` *quotes* such a path without `-z`. With it the pair is
        // named exactly, and the file read succeeds.
        let r = Scratch::new("spaced");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("has space.txt", b"spaced\n");

        let got = r.open().pairs("").unwrap();
        assert_eq!(paths(&got), vec!["has space.txt"]);
        assert_eq!(strs(&got[0].new), ["spaced"]);
    }

    #[test]
    fn a_named_ref_log_reads_that_ref_and_nothing_else() {
        // `log_at` once passed the format bare, so git took it for a
        // revision and every branch drilldown failed.
        let r = Scratch::new("log-at");
        r.write("a.txt", b"a\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["switch", "-qc", "topic"]);
        r.write("b.txt", b"b\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "on topic"]);
        r.git(&["switch", "-q", "main"]);

        let commits = open(&r.0).log_at(b"topic", 10).expect("a ref's log");
        let subjects: Vec<_> = commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["on topic", "base"]);
        let ahead = open(&r.0)
            .log_at(b"main..topic", 10)
            .expect("a range's log");
        assert_eq!(ahead.len(), 1);
    }

    #[test]
    fn merge_tree_reports_the_paths_that_conflict() {
        let r = Scratch::new("merge-tree-conflict");
        r.write("same.txt", b"one\ntwo\n");
        r.write("other.txt", b"alpha\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["switch", "-qc", "side"]);
        r.write("same.txt", b"one\ntheirs\n");
        r.git(&["commit", "-qam", "side"]);
        r.git(&["switch", "-q", "main"]);
        r.write("same.txt", b"one\nours\n");
        r.git(&["commit", "-qam", "main"]);

        let repo = open(&r.0);
        let conflicts = repo
            .merge_tree_conflicts(b"main", b"side")
            .expect("merge-tree answers");
        assert_eq!(conflicts, vec!["same.txt".to_string()]);
    }

    #[test]
    fn merge_tree_is_clean_when_branches_edit_different_files() {
        let r = Scratch::new("merge-tree-clean");
        r.write("a.txt", b"one\n");
        r.write("b.txt", b"alpha\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["switch", "-qc", "side"]);
        r.write("b.txt", b"beta\n");
        r.git(&["commit", "-qam", "side"]);
        r.git(&["switch", "-q", "main"]);
        r.write("a.txt", b"two\n");
        r.git(&["commit", "-qam", "main"]);

        let repo = open(&r.0);
        let conflicts = repo
            .merge_tree_conflicts(b"main", b"side")
            .expect("merge-tree answers");
        assert!(
            conflicts.is_empty(),
            "different files do not conflict: {conflicts:?}"
        );
    }

    #[test]
    fn merge_tree_and_changed_paths_name_an_unusual_path_as_it_is() {
        // Without `-z` git C-quotes this name, and the quoted form matches no
        // row in the status list.
        let r = Scratch::new("merge-tree-quoted");
        let name = "sp ace é.txt";
        r.write(name, b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["switch", "-qc", "side"]);
        r.write(name, b"theirs\n");
        r.git(&["commit", "-qam", "side"]);
        r.git(&["switch", "-q", "main"]);
        r.write(name, b"ours\n");
        r.git(&["commit", "-qam", "main"]);

        let repo = open(&r.0);
        let conflicts = repo.merge_tree_conflicts(b"main", b"side").unwrap();
        assert_eq!(conflicts, vec![name.to_string()]);
        let touched = repo.changed_paths(b"main...side").unwrap();
        assert_eq!(touched, vec![name.to_string()]);
    }

    #[test]
    fn a_revspec_cannot_smuggle_an_option_to_git() {
        // A revspec beginning with `-` would be parsed by git as an option
        // without `--end-of-options`, and `--output=<path>` would make
        // `git diff` write to an arbitrary file. The separator must turn it
        // back into a (nonexistent) revision, so the file is never written.
        let r = Scratch::new("smuggle");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        let target = r.0.join("PWNED");
        let hostile = format!("--output={}", target.display());

        // The `..` (diff) arm.
        let _ = open(&r.0).pairs(&format!("{hostile}..HEAD"));
        assert!(
            !target.exists(),
            "a revspec must not be able to make git write a file"
        );

        // The bare-revision (show) arm.
        let _ = open(&r.0).pairs(&hostile);
        assert!(
            !target.exists(),
            "the bare-revision arm must guard the separator too"
        );
    }

    #[test]
    fn an_untracked_binary_says_so_rather_than_becoming_nul_soup() {
        let r = Scratch::new("binary");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("blob.png", b"\x89PNG\x00\x00rest");

        let got = r.open().pairs("").unwrap();
        assert_eq!(paths(&got), vec!["blob.png"]);
        assert!(got[0].binary);
        assert!(got[0].new.is_empty(), "a binary carries no lines");
    }

    #[test]
    fn an_untracked_text_file_longer_than_the_binary_probe_is_read_whole() {
        let r = Scratch::new("long-untracked");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("long.txt", "line\n".repeat(BINARY_PROBE).as_bytes());

        let got = r.open().pairs("").unwrap();
        assert!(!got[0].binary);
        assert_eq!(got[0].new.len(), BINARY_PROBE);
        assert!(got[0].new.iter().all(|l| &**l == "line"));
        assert!(got[0].new_final_newline);
    }

    #[test]
    fn a_non_utf8_untracked_file_is_found_and_read_through_its_real_name() {
        // Latin-1 é in an on-disk name. If the working-tree read joined
        // through the lossy spelling it would stat `caf\u{FFFD}.txt` — a file
        // nobody ever created — miss, and drop the file from the diff
        // entirely. Its presence below IS the proof of byte-exact addressing,
        // and its contents are the proof of a successful read.
        let r = Scratch::new("raw-untracked");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        if !r.plant_raw(b"nouveau caf\xe9.txt", b"from disk\n") {
            // This volume validates UTF-8 (APFS) and refused the name; the
            // assertions below need the file to exist somewhere. The pipeline
            // itself is still proven byte-exact by the plumbed test and the
            // parser tests.
            return;
        }

        let got = r.open().pairs("").unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].status, 'A');
        assert_eq!(
            got[0].path, "nouveau caf\u{FFFD}.txt",
            "display decodes lossily"
        );
        assert_eq!(
            strs(&got[0].new),
            ["from disk"],
            "read through the name git reported, not a decoded near-miss"
        );
    }

    #[test]
    fn a_non_utf8_tracked_modification_reads_both_sides() {
        let r = Scratch::new("raw-tracked");
        if !r.plant_raw(b"caf\xe9.txt", b"before\n") {
            // Refused by this volume; see the untracked test. The tracked
            // path through the object database is proven everywhere by
            // `a_non_utf8_path_in_history_arrives_whole`.
            return;
        }
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.plant_raw(b"caf\xe9.txt", b"after\n");

        let got = r.open().pairs("").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].status, 'M');
        assert_eq!(got[0].path, "caf\u{FFFD}.txt");
        assert_eq!(strs(&got[0].old), ["before"], "blob fetch keyed on the OID");
        assert_eq!(
            strs(&got[0].new),
            ["after"],
            "the null-OID side was read off disk by its real bytes"
        );
    }

    #[test]
    fn a_non_utf8_path_in_history_arrives_whole_from_the_object_database() {
        // The one shape every filesystem can produce: git's index and trees
        // carry pathnames as bytes regardless of what the working volume
        // accepts, so plumbing can record a path here that no `creat` on this
        // volume would. From there it is the whole acquisition pipeline under
        // test — raw parse, batch alignment, pair labelling — with no
        // filesystem read in the way.
        use std::os::unix::ffi::OsStrExt;
        let r = Scratch::new("raw-plumbed");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        // Hash the blob from an ordinary file, then attach that OID to the
        // raw-byte pathname in the index; the value argument is built as
        // bytes so the path rides inside it verbatim.
        r.write("content.tmp", b"planted\n");
        let oid = String::from_utf8(r.git_os_out(&[
            "hash-object".into(),
            "-w".into(),
            "content.tmp".into(),
        ]))
        .unwrap();
        let mut value: Vec<u8> = format!("100644,{},", oid.trim()).into_bytes();
        value.extend_from_slice(b"caf\xe9.txt");
        let add = [
            std::ffi::OsStr::new("update-index").to_owned(),
            std::ffi::OsStr::new("--add").to_owned(),
            std::ffi::OsStr::new("--cacheinfo").to_owned(),
            std::ffi::OsStr::from_bytes(&value).to_owned(),
        ];
        r.git_os(&add);
        r.git(&["commit", "-qm", "planted"]);

        let got = r.open().pairs("HEAD~1..HEAD").unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].status, 'A');
        assert_eq!(
            got[0].path, "caf\u{FFFD}.txt",
            "display decodes lossily, once, at the pair"
        );
        assert_eq!(
            strs(&got[0].new),
            ["planted"],
            "the blob landed on the file whose bytes named it"
        );
    }

    /// The cache's end-to-end contract, over real git output: an unchanged
    /// blob pair is diffed once and remembered; a side with no OID — the
    /// untracked file here — computes every time, because it has no identity
    /// to be remembered under.
    #[test]
    fn a_second_diff_of_the_same_tree_is_remembered_not_recomputed() {
        use gitten_core::differ::{Differ, Edit};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Counting(Arc<AtomicUsize>);
        impl Differ for Counting {
            fn name(&self) -> &'static str {
                "counting"
            }
            fn diff(&self, _p: &str, old: &[Arc<str>], new: &[Arc<str>]) -> Vec<Edit> {
                self.0.fetch_add(1, Ordering::Relaxed);
                vec![Edit {
                    old_start: 0,
                    old_end: old.len() as u32,
                    new_start: 0,
                    new_end: new.len() as u32,
                }]
            }
        }

        let r = Scratch::new("cache-e2e");
        r.write("f.txt", b"one\ntwo\nthree\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);
        r.write("f.txt", b"one\nTWO\nthree\nfour\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "two"]);
        // One more edit, staged but not committed. A clean worktree would leave
        // the `""` pass holding only the untracked file; a staged one puts in it
        // a pair whose *both* sides are blobs — old from commit two, new from
        // the index — which is what gives the worktree pass something to hit.
        r.write("f.txt", b"one\nTWO\nthree\nfour\nfive\n");
        r.git(&["add", "-A"]);
        // Untracked: in no commit and no index, so no OID on either side.
        r.write("loose.txt", b"untracked\n");

        let calls = Arc::new(AtomicUsize::new(0));
        let mut differs = Differs::builtin();
        differs.register(Counting(Arc::clone(&calls)));
        assert!(differs.select("counting"));

        let g = r.open();
        let first = diff(g.as_ref(), "", &differs, &Overrides::default()).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2, "cold pass: both files");

        let second = diff(g.as_ref(), "", &differs, &Overrides::default()).unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            3,
            "the committed pair hit (no new call); untracked computed again"
        );
        assert_eq!(first, second, "a hit is byte-identical to what a miss said");

        // And a range with nothing loose in it settles completely: the second
        // pass adds no computation at all.
        let a = diff(g.as_ref(), "HEAD~1..HEAD", &differs, &Overrides::default()).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 4);
        let b = diff(g.as_ref(), "HEAD~1..HEAD", &differs, &Overrides::default()).unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            4,
            "same tree twice is one computation"
        );
        assert_eq!(a, b);
    }

    #[test]
    fn a_rename_to_a_non_utf8_name_keeps_identity_through_the_read() {
        // Renamed in the index, then edited outside it: the raw record is an
        // R carrying both names, the new side's OID is null, and reading it
        // means addressing the filesystem with the new name's exact bytes.
        use std::os::unix::ffi::OsStrExt;
        let r = Scratch::new("raw-rename");
        r.write("before.txt", b"moved contents\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        let to: std::ffi::OsString = std::ffi::OsStr::from_bytes(b"aft\xe9r.txt").to_owned();
        let moved = r.git_os_try(&["mv".into(), "before.txt".into(), to.clone()]);
        if !moved {
            // This volume validates UTF-8 and refused the destination; both
            // names byte-exact is still proven at the parser, and the whole
            // pipeline by the plumbed test.
            return;
        }
        r.plant_raw(b"aft\xe9r.txt", b"moved contents\nedited\n");

        let g = r.open();
        let got = g.pairs("").unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].status, 'R');
        assert_eq!(got[0].old_path.as_deref(), Some("before.txt"));
        assert_eq!(got[0].path, "aft\u{FFFD}r.txt", "display decodes lossily");
        assert_eq!(
            strs(&got[0].new),
            ["moved contents", "edited"],
            "read through the renamed file's real bytes"
        );

        // And the model keeps both names byte-exact for whoever addresses or
        // stages them later.
        let s = g.status().unwrap();
        assert_eq!(s.staged.len(), 1);
        assert_eq!(s.staged[0].path.as_bytes(), b"aft\xe9r.txt".as_slice());
        assert_eq!(
            s.staged[0].old_path.as_ref().map(PathBytes::as_bytes),
            Some(b"before.txt".as_slice())
        );
    }

    #[test]
    fn a_revspec_asks_for_no_untracked_files() {
        // Two commits, and neither of them has untracked files in it. Including
        // the working tree's would put files in a diff of history that are not
        // in that history.
        let r = Scratch::new("revspec");
        r.write("a.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "first"]);
        r.write("a.txt", b"two\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "second"]);
        r.write("loose.txt", b"not in history\n");

        let g = r.open();
        assert_eq!(paths(&g.pairs("HEAD~1..HEAD").unwrap()), vec!["a.txt"]);
        assert!(
            paths(&g.pairs("").unwrap()).contains(&"loose.txt"),
            "the working tree has it"
        );
    }

    #[test]
    fn a_historical_deletion_does_not_read_a_recreated_worktree_file() {
        let r = Scratch::new("revspec-deletion");
        r.write("gone.txt", b"committed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "add"]);
        r.git(&["rm", "-q", "gone.txt"]);
        r.git(&["commit", "-qm", "delete"]);
        r.write("gone.txt", b"untracked replacement\n");

        let got = r.open().pairs("HEAD~1..HEAD").unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].status, 'D');
        assert_eq!(strs(&got[0].old), ["committed"]);
        assert!(
            got[0].new.is_empty(),
            "a historical deletion has no new side, regardless of the worktree"
        );
    }

    #[test]
    fn blobs_arrive_with_their_own_file_when_the_stream_is_consumed_in_order() {
        // The batch is answered in request order and consumed one file at a
        // time; if that pairing ever slipped by one, contents would swap
        // between files instead of anything failing loudly.
        let r = Scratch::new("ordered");
        r.write("a.txt", b"original a\n");
        r.write("b.txt", b"original b\n");
        r.write("c.txt", b"original c\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("a.txt", b"A\n");
        r.write("b.txt", b"B\n");
        // Identical content is an identical OID: the same blob asked for twice,
        // which must still land on both of its files.
        r.write("c.txt", b"same bytes\n");
        r.write("d.txt", b"same bytes\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "second"]);

        let got = r.open().pairs("HEAD~1..HEAD").unwrap();
        assert_eq!(paths(&got), vec!["a.txt", "b.txt", "c.txt", "d.txt"]);
        let new: Vec<_> = got.iter().map(|p| p.new.join("\n")).collect();
        assert_eq!(new, vec!["A", "B", "same bytes", "same bytes"]);
    }

    // ------------------------------------------------------------------ status

    #[test]
    fn a_clean_tree_is_an_empty_status() {
        let r = Scratch::new("clean");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        let s = r.open().status().unwrap();
        assert!(s.is_empty(), "{s:?}");
        // And every list individually, because `is_empty` could be lying.
        assert!(s.staged.is_empty() && s.unstaged.is_empty());
        assert!(s.untracked.is_empty() && s.conflicts.is_empty() && s.ignored.is_empty());
    }

    #[test]
    fn staged_and_unstaged_are_separate_answers_about_one_file() {
        // Edited, staged, edited again: porcelain v1 had two letters for this;
        // the model has two lists, and this is why they are lists and not one.
        let r = Scratch::new("both-sides");
        r.write("f.txt", b"original\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", b"staged version\n");
        r.git(&["add", "f.txt"]);
        r.write("f.txt", b"staged version\nand more\n");

        let s = r.open().status().unwrap();
        assert_eq!(
            s.staged
                .iter()
                .map(|e| e.path.to_string())
                .collect::<Vec<_>>(),
            vec!["f.txt"],
            "the index has its own opinion"
        );
        assert_eq!(s.staged[0].change, Change::Modified);
        assert_eq!(
            s.unstaged
                .iter()
                .map(|e| e.path.to_string())
                .collect::<Vec<_>>(),
            vec!["f.txt"],
            "so does the working tree"
        );
        assert!(s.untracked.is_empty());
    }

    #[test]
    fn a_staged_rename_reports_its_old_name() {
        let r = Scratch::new("mv");
        r.write("before.txt", b"contents\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.git(&["mv", "before.txt", "after.txt"]);
        // The application asks for renames explicitly. A user's contrary
        // status preference must not split this into an unrelated add/delete.
        r.git(&["config", "status.renames", "false"]);

        let s = r.open().status().unwrap();
        assert_eq!(s.staged.len(), 1);
        let e = &s.staged[0];
        assert_eq!(e.change, Change::Renamed);
        assert_eq!(e.path.as_bytes(), b"after.txt");
        assert_eq!(
            e.old_path.as_ref().map(|p| p.as_bytes()),
            Some(b"before.txt".as_slice()),
            "the name it had travels with it"
        );
    }

    #[test]
    fn a_merge_conflict_lists_itself_as_conflicted_and_nowhere_else() {
        let r = Scratch::new("conflict");
        r.write("shared.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "other"]);
        r.write("shared.txt", b"theirs\n");
        r.git(&["commit", "-qam", "theirs"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("shared.txt", b"ours\n");
        r.git(&["commit", "-qam", "ours"]);
        r.git_failing(&["merge", "other"]);

        let s = r.open().status().unwrap();
        assert_eq!(s.conflicts.len(), 1);
        let c = &s.conflicts[0];
        assert_eq!(c.path.as_bytes(), b"shared.txt");
        assert_eq!(c.state, ConflictKind::BothModified);
        assert_eq!(c.kind, Kind::File);
        assert!(
            s.staged.is_empty() && s.unstaged.is_empty(),
            "a conflicted path is not also staged or unstaged: its truth lives \
             in three index stages no single letter could name"
        );
        let pairs = r.open().pairs_unstaged(None).unwrap();
        assert_eq!(pairs.len(), 1, "git lists it twice; it is one file");
        assert_eq!(&*pairs[0].old[0], "ours");
    }

    #[test]
    fn untracked_and_ignored_land_in_their_own_lists() {
        let r = Scratch::new("sorting");
        r.write(".gitignore", b"junk/\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("loose.txt", b"x\n");
        r.write("junk/cache.tmp", b"y\n");

        let s = r.open().status().unwrap();
        assert_eq!(
            s.untracked
                .iter()
                .map(|e| e.path.to_string())
                .collect::<Vec<_>>(),
            vec!["loose.txt"]
        );
        assert!(
            s.ignored.is_empty(),
            "gitten does not ask git for ignored files — target/ would be forty \
             thousand entries nobody reads"
        );
    }

    #[test]
    fn a_submodule_reads_as_one_with_its_flags() {
        // An upstream with two commits, borrowed at the older one and then
        // moved forward with a dirty file inside: the parent should see a
        // submodule whose commit changed and whose content was edited.
        let up = Scratch::new("sub-upstream");
        up.write("f.txt", b"one\n");
        up.git(&["add", "-A"]);
        up.git(&["commit", "-qm", "one"]);
        up.write("f.txt", b"one\ntwo\n");
        up.git(&["commit", "-qam", "two"]);
        let older = String::from_utf8(
            Command::new("git")
                .arg("-C")
                .arg(&up.0)
                .args(["rev-parse", "HEAD~1"])
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .unwrap();

        let r = Scratch::new("sub-parent");
        r.write("base.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&[
            "submodule",
            "add",
            "-q",
            &format!("{}", up.0.display()),
            "kid",
        ]);
        r.git(&["commit", "-qm", "borrow"]);
        // Move the borrow forward and dirty what is inside it.
        r.git(&["-C", "kid", "checkout", "-q", older.trim()]);
        r.write("kid/f.txt", b"one\ntwo\nthree\n");

        let s = r.open().status().unwrap();
        assert_eq!(s.unstaged.len(), 1, "{s:?}");
        let e = &s.unstaged[0];
        assert_eq!(e.path.as_bytes(), b"kid");
        assert_eq!(
            e.kind,
            Kind::Submodule,
            "mode 160000, not something to read"
        );
        assert!(e.submodule.commit_changed, "the borrowed commit moved");
        assert!(e.submodule.modified, "a file inside it was edited");
        assert!(!e.submodule.untracked);
    }

    #[test]
    fn a_staged_gitlink_change_does_not_inherit_the_worktrees_flags() {
        // The parent borrows the upstream's *newer* commit, moves the borrow
        // back and stages that, then dirties a file inside. One record —
        // `1 MM S.M.` — and the flags belong to the unstaged side alone:
        // C/M/U compare the submodule against the index or itself, which is
        // worktree business, so the staged entry (index against HEAD) carries
        // none of them.
        let up = Scratch::new("sub-up2");
        up.write("f.txt", b"one\n");
        up.git(&["add", "-A"]);
        up.git(&["commit", "-qm", "one"]);
        up.write("f.txt", b"one\ntwo\n");
        up.git(&["commit", "-qam", "two"]);

        let r = Scratch::new("sub-parent2");
        r.write("base.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&[
            "submodule",
            "add",
            "-q",
            &format!("{}", up.0.display()),
            "kid",
        ]);
        r.git(&["commit", "-qm", "borrow"]);
        // The borrow moves back and that move is staged; then a file inside
        // is edited, which only the worktree knows about.
        r.git(&["-C", "kid", "checkout", "-q", "HEAD~1"]);
        r.git(&["add", "kid"]);
        r.write("kid/f.txt", b"one\ntwo\nthree\n");

        let s = r.open().status().unwrap();
        assert_eq!(s.staged.len(), 1, "{s:?}");
        let staged = &s.staged[0];
        assert_eq!(staged.change, Change::Modified);
        assert_eq!(staged.kind, Kind::Submodule);
        assert_eq!(
            staged.submodule,
            Submodule::default(),
            "nothing in S<C><M><U> says anything about index vs HEAD"
        );

        assert_eq!(s.unstaged.len(), 1);
        let unstaged = &s.unstaged[0];
        assert!(
            unstaged.submodule.modified,
            "the dirty file inside shows on the side that describes it"
        );
        assert!(
            !unstaged.submodule.commit_changed,
            "checkout now matches what the index records"
        );
    }

    #[test]
    fn an_ordinary_record_lands_on_the_side_that_changed() {
        let mut s = Status::default();
        ordinary(b"1 M. N... 100644 100644 100644 aa bb tracked.txt", &mut s);
        assert!(s.unstaged.is_empty(), "the dot side says nothing changed");
        assert_eq!(s.staged[0].change, Change::Modified);

        s = Status::default();
        ordinary(b"1 .D N... 100644 100644 000000 aa cc deleted.txt", &mut s);
        assert!(s.staged.is_empty());
        assert_eq!(s.unstaged[0].change, Change::Deleted);

        s = Status::default();
        ordinary(b"1 AM N... 100644 100644 100644 00 bb new.txt", &mut s);
        assert_eq!(s.staged[0].change, Change::Added);
        assert_eq!(s.unstaged[0].change, Change::Modified);
    }

    #[test]
    fn kinds_come_from_the_mode_of_their_own_column() {
        // A path the index records as a symlink and the working tree replaced
        // with a plain file: each entry reads the mode of the side it
        // describes, never the other one's.
        let mut s = Status::default();
        ordinary(b"1 MM N... 120000 120000 100644 aa bb link", &mut s);
        assert_eq!(
            s.staged[0].kind,
            Kind::Symlink,
            "the index still records it"
        );
        assert_eq!(s.unstaged[0].kind, Kind::File, "the worktree replaced it");
    }

    #[test]
    fn a_deletion_keeps_the_kind_of_the_side_that_existed() {
        // A deletion's destination column prints 000000, which parses as a
        // plain file — and would quietly relabel every deleted symlink and
        // every deleted submodule as text to read. The side that *did* exist
        // is in the same record.
        let mut s = Status::default();
        ordinary(b"1 .D N... 120000 120000 000000 aa bb link", &mut s);
        assert_eq!(s.unstaged[0].change, Change::Deleted);
        assert_eq!(
            s.unstaged[0].kind,
            Kind::Symlink,
            "deleted from the worktree; the index still said what it was"
        );

        s = Status::default();
        ordinary(b"1 D. N... 100644 000000 000000 aa 00 gone.txt", &mut s);
        assert_eq!(s.staged[0].change, Change::Deleted);
        assert_eq!(s.staged[0].kind, Kind::File);

        s = Status::default();
        ordinary(b"1 D. S... 160000 000000 000000 aa 00 kid", &mut s);
        assert_eq!(s.staged[0].change, Change::Deleted);
        assert_eq!(
            s.staged[0].kind,
            Kind::Submodule,
            "a deleted gitlink is not a file to read"
        );
    }

    #[test]
    fn a_conflict_without_a_worktree_side_falls_back_to_the_stages() {
        // A file removed mid-merge (or both sides having deleted it) prints
        // mW as 000000 while the stages still say what existed. Base, ours,
        // theirs, in that order; nothing anywhere guesses low.
        let mut s = Status::default();
        unmerged(
            b"u UU N... 120000 100644 100644 000000 h1 h2 h3 rm-during-merge",
            &mut s,
        );
        assert_eq!(
            s.conflicts[0].kind,
            Kind::Symlink,
            "the base stage says what the path was"
        );

        s = Status::default();
        unmerged(
            b"u DD N... 000000 000000 000000 000000 00 00 00 both-deleted.txt",
            &mut s,
        );
        assert_eq!(
            s.conflicts[0].kind,
            Kind::File,
            "nothing anywhere existed; the conservative guess stands"
        );
    }

    #[test]
    fn a_rename_carries_its_old_name_across_the_field_boundary() {
        // Straight off a real run, NULs made visible: the old name arrives as
        // the NEXT nul-delimited field, after the path.
        let raw = b"2 R. N... 100644 100644 100644 aa bb R100 renamed file.txt\0spaced name.txt";
        let s = parse_status(raw);
        assert_eq!(s.staged.len(), 1);
        assert_eq!(s.staged[0].change, Change::Renamed);
        assert_eq!(s.staged[0].path.as_bytes(), b"renamed file.txt".as_slice());
        assert_eq!(
            s.staged[0].old_path.as_ref().map(|p| p.as_bytes()),
            Some(b"spaced name.txt".as_slice())
        );
    }

    #[test]
    fn a_copy_is_not_quietly_called_a_rename() {
        let raw = b"2 C. N... 100644 100644 100644 aa bb C075 copy.txt\0origin.txt";
        let s = parse_status(raw);
        assert_eq!(s.staged[0].change, Change::Copied);
        assert_eq!(
            s.staged[0].old_path.as_ref().map(|p| p.as_bytes()),
            Some(b"origin.txt".as_slice())
        );
    }

    #[test]
    fn one_rename_can_also_be_modified_in_the_worktree() {
        // `RM`: renamed in the index and further edited outside it. One record,
        // two lists — the shape v1 could not say.
        let old: &[u8] = b"old name.txt";
        let mut raw = b"2 RM N... 100644 100644 100644 aa bb R100 new name.txt".to_vec();
        raw.push(0);
        raw.extend_from_slice(old);
        let s = parse_status(&raw);
        assert_eq!(s.staged.len(), 1);
        assert_eq!(s.unstaged.len(), 1);
        assert_eq!(s.unstaged[0].change, Change::Modified);
        assert_eq!(
            s.staged[0].old_path.as_ref().map(PathBytes::as_bytes),
            Some(old)
        );
    }

    #[test]
    fn an_unmerged_record_names_how_the_sides_disagree() {
        // Both forms observed in the wild: the classic both-modified, and a
        // both-added where neither side ever had the file before.
        let raw = b"\
            u UU N... 100644 100644 100644 100644 h1 h2 h3 shared.txt\0\
            u AA N... 000000 100644 100644 100644 h1 h2 h3 new.txt\0\
            u DU N... 100644 000000 100644 100644 h1 h2 h3 theirs-deleted.txt\0";
        let s = parse_status(raw);
        assert_eq!(
            s.conflicts.iter().map(|c| c.state).collect::<Vec<_>>(),
            vec![
                ConflictKind::BothModified,
                ConflictKind::BothAdded,
                ConflictKind::DeletedByUs,
            ]
        );
        assert!(s.staged.is_empty() && s.unstaged.is_empty());
        assert_eq!(s.conflicts[1].kind, Kind::File);
    }

    #[test]
    fn untracked_and_ignored_records_land_apart() {
        let raw = b"? loose.txt\0? spaced out.txt\0! junk/cache.tmp\0";
        let s = parse_status(raw);
        assert_eq!(
            s.untracked
                .iter()
                .map(|e| e.path.as_bytes())
                .collect::<Vec<_>>(),
            [b"loose.txt".as_slice(), b"spaced out.txt".as_slice()]
        );
        assert_eq!(s.ignored.len(), 1);
        assert_eq!(s.ignored[0].as_bytes(), b"junk/cache.tmp");
    }

    #[test]
    fn a_malformed_record_is_skipped_without_eating_the_next_one() {
        // Every way the stream can go wrong — an unknown tag, short records, a
        // bad XY pair, an unknown conflict code, an empty path — and one good
        // record behind all of them, which must still arrive.
        //
        // A rename with no second field is not in this list, deliberately: by
        // protocol the next field after any `2` record *is* its old name, so a
        // truncated read there is indistinguishable from a rename whose old
        // name simply arrived. See the alignment test below for how that is
        // survived.
        let raw = b"\
            # some header nobody asked for\0\
            1 XZ N... 100644 100644 100644 aa bb broken.txt\0\
            1 M.\0\
            u ZZ N... 100644 100644 100644 100644 h1 h2 h3 weird.txt\0\
            1 M. N...\0\
            1 M. N... 100644 100644 100644 aa bb good.txt\0";
        let s = parse_status(raw);
        assert_eq!(s.staged.len(), 1);
        assert_eq!(s.staged[0].path.as_bytes(), b"good.txt");
        assert!(s.unstaged.is_empty() && s.conflicts.is_empty());
    }

    #[test]
    fn a_rename_missing_its_old_name_still_shows() {
        // The second field never arrived (a truncated read). Dropping the whole
        // change would hide work; showing it under the new name alone loses
        // nothing but the old label.
        let raw = b"2 R. N... 100644 100644 100644 aa bb R100 lonely.txt";
        let s = parse_status(raw);
        assert_eq!(s.staged.len(), 1);
        assert_eq!(s.staged[0].path.as_bytes(), b"lonely.txt");
        assert_eq!(s.staged[0].old_path, None);
    }

    #[test]
    fn a_rename_consumes_its_old_name_even_when_the_record_is_broken() {
        // The alignment trap: the old name is taken before the record parses,
        // so a malformed rename cannot leave the cursor sitting on somebody
        // else's path and corrupt two entries instead of zero.
        let mut raw = b"2 XZ N... bad bad bad aa bb R99 x\0old-name".to_vec();
        raw.push(0);
        raw.extend_from_slice(b"1 M. N... 100644 100644 100644 aa bb next.txt");
        raw.push(0);
        let s = parse_status(&raw);
        assert_eq!(
            s.staged
                .iter()
                .map(|e| e.path.to_string())
                .collect::<Vec<_>>(),
            vec!["next.txt"],
            "exactly the records that make sense, nothing shifted by one"
        );
    }

    #[test]
    fn an_empty_origpath_field_is_consumed_exactly_and_not_swallowed() {
        // Regression: empty NUL fields used to be filtered out wholesale,
        // which made an *empty* origPath invisible — and the next valid
        // record slid into its slot and vanished with it. By position the
        // field after any `2` record is the old name; an empty one is a real
        // answer ("nothing arrived"), consumed like any other.
        let mut raw = b"2 XZ N... bad bad bad aa bb R99 x".to_vec();
        raw.push(0);
        // The empty field itself:
        raw.push(0);
        raw.extend_from_slice(b"1 M. N... 100644 100644 100644 aa bb next.txt");
        raw.push(0);
        let s = parse_status(&raw);
        assert_eq!(
            s.staged
                .iter()
                .map(|e| e.path.as_bytes())
                .collect::<Vec<_>>(),
            [b"next.txt".as_slice()],
            "the good record behind the empty field survived"
        );
        assert!(s.staged[0].old_path.is_none());
    }

    #[test]
    fn spaces_and_newlines_in_paths_arrive_whole() {
        // The reason for `-z`: a path may contain anything a filesystem allows,
        // including a newline, and only NUL ends it.
        let mut raw = Vec::new();
        raw.extend_from_slice(b"? dir with spaces/a very long name.txt");
        raw.push(0);
        raw.extend_from_slice(b"? multi\nline.txt");
        raw.push(0);
        let s = parse_status(&raw);
        assert_eq!(
            s.untracked
                .iter()
                .map(|e| e.path.as_bytes())
                .collect::<Vec<_>>(),
            [
                b"dir with spaces/a very long name.txt".as_slice(),
                b"multi\nline.txt".as_slice(),
            ]
        );
    }

    #[test]
    fn a_non_utf8_path_arrives_byte_for_byte() {
        // Latin-1 é. Decoding lossily here would rename somebody's file; the
        // model keeps what git said and displays later, on its own terms.
        let mut raw = Vec::new();
        raw.extend_from_slice(b"? caf\xe9.txt");
        raw.push(0);
        let s = parse_status(&raw);
        assert_eq!(s.untracked[0].path.as_bytes(), b"caf\xe9.txt".as_slice());
        // Display stays lossy rather than failing — never refuse a repository
        // over one byte.
        assert!(s.untracked[0].path.to_string().contains('\u{FFFD}'));
    }

    #[test]
    fn submodule_flags_come_from_the_state_field() {
        // S<C><M><U>, letters or dots, as git prints them; N means not a
        // submodule and claims no flags.
        let mut s = Status::default();
        ordinary(b"1 .M SCMU 160000 160000 160000 aa bb kid", &mut s);
        let sub = s.unstaged[0].submodule;
        assert!(sub.commit_changed && sub.modified && sub.untracked);

        s = Status::default();
        ordinary(b"1 A. S... 000000 160000 160000 00 bb kid", &mut s);
        assert_eq!(s.staged[0].kind, Kind::Submodule);
        assert_eq!(
            s.staged[0].submodule,
            Submodule::default(),
            "a clean borrow claims nothing"
        );

        s = Status::default();
        ordinary(b"1 .M N... 100644 100644 100644 aa bb plain.txt", &mut s);
        assert_eq!(s.unstaged[0].submodule, Submodule::default());

        // A state field shorter than the documented four characters claims no
        // flags either — a future git may change the spelling; kind survives.
        s = Status::default();
        ordinary(b"1 .M S 160000 160000 160000 aa bb odd", &mut s);
        assert_eq!(s.unstaged[0].kind, Kind::Submodule);
        assert_eq!(s.unstaged[0].submodule, Submodule::default());
    }

    #[test]
    fn an_empty_or_header_only_stream_is_an_empty_status() {
        assert_eq!(parse_status(b""), Status::default());
        assert_eq!(parse_status(b"\0\0"), Status::default());
        assert_eq!(
            parse_status(b"# branch.oid abc\0# branch.head main\0"),
            Status::default()
        );
    }

    // ------------------------------------------------------- raw-record parsing

    #[test]
    fn a_merge_commit_diffs_against_its_first_parent() {
        // Modern git emits no `--raw` records at all for a merge, which made a
        // selected merge commit render as nothing. The show path asks for
        // first-parent instead, so what arrives here has to be ordinary
        // single-colon records agreeing with git's own answer between parent
        // one and the merge — and never a positionally-decoded combined record,
        // whose tell would be hex digits where status letters belong.
        let r = Scratch::new("merge");
        r.write("a.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "a"]);
        r.git(&["checkout", "-qb", "side"]);
        r.write("a.txt", b"one\nCHANGED\n");
        r.write("side.txt", b"fresh\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "b"]);
        r.git(&["checkout", "-q", "-"]);
        // Flags un-bundled: git only lets a short option eat a value when it
        // is attached, so `-qm msg` leaves -m empty and `msg` as the ref.
        r.git(&["merge", "--no-ff", "-q", "-m", "merge side", "side"]);

        let git = |args: &[&str]| -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(&r.0)
                .args(args)
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).into_owned()
        };

        let merge = git(&["rev-parse", "HEAD"]).trim().to_string();
        // `--no-ff` guaranteed a true merge commit: exactly two parents.
        assert_eq!(
            git(&["log", "-1", "--format=%P", &merge])
                .split_whitespace()
                .count(),
            2,
            "the fixture really did produce a merge"
        );

        let got = open(&r.0).pairs(&merge).expect("a diff for a merge commit");
        assert!(!got.is_empty(), "a merge renders as a diff, not silence");

        // Git's own answer to the same question: ordinary records between
        // parent one and the merge, parsed with the same parser rather than
        // reimplementing its record format here.
        let expected = parse_raw(
            git(&[
                "diff",
                "--raw",
                "-z",
                "-M",
                "--no-ext-diff",
                &format!("{merge}^1"),
                &merge,
            ])
            .as_bytes(),
        );
        let want: std::collections::BTreeSet<String> = expected
            .iter()
            .map(|c| c.path.to_string_lossy().into_owned())
            .collect();
        let have: std::collections::BTreeSet<String> = got.iter().map(|p| p.path.clone()).collect();
        assert_eq!(have, want, "paths must match git's own first-parent diff");

        for p in &got {
            assert!(
                p.status.is_alphabetic(),
                "{}: `{}` is a hex-garbage status, not git's letter",
                p.path,
                p.status
            );
        }
    }

    #[test]
    fn a_modified_file_is_one_record() {
        let raw: &[u8] = b":100644 100644 aaa bbb M\0src/main.rs\0";
        assert_eq!(
            parse_raw(raw),
            vec![RawChange {
                path: PathBytes::from("src/main.rs"),
                old_path: None,
                status: 'M',
                old_mode: "100644".into(),
                new_mode: "100644".into(),
                old_oid: "aaa".into(),
                new_oid: "bbb".into(),
            }]
        );
    }

    #[test]
    fn a_rename_carries_both_names() {
        let raw: &[u8] = b":100644 100644 aaa bbb R096\0old/name.rs\0new/name.rs\0";
        let c = parse_raw(raw);
        assert_eq!(c.len(), 1);
        assert_eq!(
            c[0].old_path.as_ref().map(PathBytes::as_bytes),
            Some(b"old/name.rs".as_slice())
        );
        assert_eq!(c[0].path.as_bytes(), b"new/name.rs");
        assert_eq!(c[0].status, 'R');
    }

    #[test]
    fn a_raw_path_with_a_non_utf8_byte_stays_byte_exact() {
        // Latin-1 é in the path field of a deletion. A lossy decode at this
        // boundary would rename the file before anyone even read it.
        let mut raw = b":100644 000000 aaa 00 D".to_vec();
        raw.push(0);
        raw.extend_from_slice(b"caf\xe9.txt");
        raw.push(0);
        let c = parse_raw(&raw);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].path.as_bytes(), b"caf\xe9.txt".as_slice());
        assert_eq!(c[0].status, 'D');
    }

    #[test]
    fn a_null_oid_is_recognised_at_any_width() {
        // `--raw` abbreviates by default and a SHA-256 repository is 64 wide.
        assert!(is_null_oid("0000000"));
        assert!(is_null_oid(&"0".repeat(40)));
        assert!(is_null_oid(&"0".repeat(64)));
        assert!(!is_null_oid(""));
        assert!(!is_null_oid("0000001"));
    }

    #[test]
    fn several_records_run_together() {
        // The trap `-z` sets: records are not newline-separated, so the next
        // record's `:` arrives immediately after the previous path's NUL.
        let raw: &[u8] = b":100644 100644 a b M\0one.rs\0:000000 100644 0000000000000000000000000000000000000000 c A\0two.rs\0:100644 000000 d 0000000000000000000000000000000000000000 D\0three.rs\0";
        let c = parse_raw(raw);
        assert_eq!(c.len(), 3);
        assert_eq!(
            c.iter().map(|r| r.status).collect::<Vec<_>>(),
            vec!['M', 'A', 'D']
        );
        assert_eq!(c[2].path.as_bytes(), b"three.rs");
    }

    #[test]
    fn a_commit_header_before_the_records_is_skipped() {
        // `git show --format=` still emits a newline before the first record.
        let raw: &[u8] = b"\n:100644 100644 a b M\0x.rs\0";
        assert_eq!(parse_raw(raw).len(), 1);
    }

    #[test]
    fn nothing_changed_is_no_records_rather_than_an_error() {
        assert!(parse_raw(b"").is_empty());
        assert!(parse_raw(b"\0").is_empty());
        assert!(parse_raw(b"not a record\0").is_empty());
    }

    #[test]
    fn a_combined_record_is_refused_rather_than_misdecoded() {
        // Two colons mark a combined merge record: N modes, N oids and an
        // N-letter status. Read into this parser's five slots, `"100644"`
        // lands in old_oid, a hex digit becomes the status and whichever blob
        // sits in slot three gets drawn as real content. One colon is
        // consumed; a second is a refusal — and because every record is one
        // `\0`-separated chunk, a skipped record leaves the well-formed one
        // after it intact.
        let raw = concat!(
            "::100644 100644 100644 aaaa bbbb cccc MM\0src/main.rs\0",
            ":100644 100644 aaa bbb M\0keep.txt\0",
        );
        assert_eq!(
            parse_raw(raw.as_bytes()),
            vec![RawChange {
                path: PathBytes::from_bytes(b"keep.txt"),
                old_path: None,
                status: 'M',
                old_mode: "100644".into(),
                new_mode: "100644".into(),
                old_oid: "aaa".into(),
                new_oid: "bbb".into(),
            }],
            "the combined record never becomes a RawChange and no field of it leaks"
        );
    }

    #[test]
    fn a_raw_path_with_a_space_survives() {
        // The whole reason for `-z`. Splitting the metadata on whitespace is
        // safe only because the path is not in it.
        let raw: &[u8] = b":100644 100644 a b M\0dir with spaces/a file.rs\0";
        assert_eq!(
            parse_raw(raw)[0].path.as_bytes(),
            b"dir with spaces/a file.rs"
        );
    }

    #[test]
    fn a_submodule_bump_is_a_one_line_synthetic_file() {
        // A gitlink's OID is a commit in another repository. Fetching it as a
        // blob gets "missing", which reads on screen as a file that changed and
        // shows nothing — so it is synthesised the way git does.
        let raw: &[u8] = b":160000 160000 34cbf180d 5697db813 M\0ghostty\0";
        let c = &parse_raw(raw)[0];
        assert_eq!(c.old_mode, "160000");
        let old = RawChange::synthetic(&c.old_mode, &c.old_oid).expect("a gitlink is synthetic");
        let new = RawChange::synthetic(&c.new_mode, &c.new_oid).unwrap();
        assert_eq!(strs(&lines(&old)), ["Subproject commit 34cbf180d"]);
        assert_eq!(strs(&lines(&new)), ["Subproject commit 5697db813"]);

        // An added submodule has no old side at all.
        assert_eq!(
            RawChange::synthetic("160000", &"0".repeat(40)),
            Some(Vec::new())
        );
        // And an ordinary file is not synthetic, so it goes to `cat-file`.
        assert_eq!(RawChange::synthetic("100644", "aaa"), None);
    }

    #[test]
    fn a_gitlink_is_never_fetched_from_the_object_database() {
        // The exact predicate that builds the batch request and consumes its
        // answers; a gitlink or a null OID there would desynchronise the pair.
        assert!(fetchable("100644", "abc123"));
        assert!(!fetchable("160000", "34cbf180d"));
        assert!(!fetchable("100644", &"0".repeat(40)));
    }

    #[test]
    fn a_trailing_newline_terminates_rather_than_adds_a_line() {
        assert_eq!(strs(&lines(b"a\nb\n")), ["a", "b"]);
        assert_eq!(strs(&lines(b"a\nb")), ["a", "b"]);
        assert_eq!(lines(b""), Vec::<Arc<str>>::new());
        assert_eq!(strs(&lines(b"\n")), [""], "a file of one blank line");
    }

    #[test]
    fn a_carriage_return_stays_in_the_line() {
        // The whole of the CRLF bug in one assertion. Strip it here and a commit
        // that converts a file's line endings has nothing in it: every line
        // compares equal, the differ finds no edits, and the file draws as
        // `+0 -0` with no hunks — indistinguishable from a binary file.
        assert_eq!(strs(&lines(b"a\r\nb\r\n")), ["a\r", "b\r"]);
        // And the two sides then differ, which is the point.
        assert_ne!(lines(b"a\n"), lines(b"a\r\n"));
    }

    #[test]
    fn ignoring_a_carriage_return_is_the_whitespace_relations_job() {
        // `Exact` sees it — that is what makes the diff agree with git. Every
        // mode above `Exact` trims it, because `\r` is whitespace, so
        // `--ignore-space-at-eol` collapses a line-ending change exactly as
        // git's does. No mode in between, and nothing hardcoded in acquisition.
        let lf = lines(b"alpha\nbeta\n");
        let crlf = lines(b"alpha\r\nbeta\r\n");
        let differs = Differs::default();
        let edits = |ws| {
            differs
                .file_using(
                    &Overrides {
                        whitespace: Some(ws),
                        ..Default::default()
                    },
                    "f.txt",
                    &lf,
                    &crlf,
                    None,
                )
                .hunks
                .len()
        };
        assert_eq!(edits(Whitespace::Exact), 1, "exact must see the change");
        for ws in [Whitespace::Trailing, Whitespace::Change, Whitespace::All] {
            assert_eq!(edits(ws), 0, "{} did not trim the CR", ws.name());
        }
    }

    #[test]
    fn a_bad_byte_is_replaced_rather_than_fatal() {
        // `git/git` has commits whose content is not valid UTF-8. Never fail to
        // show a repository over one byte.
        let out = lines(b"caf\xe9 au lait\n");
        assert_eq!(out.len(), 1);
        assert!(out[0].starts_with("caf"));
    }

    #[test]
    fn binary_is_detected_by_a_nul_byte() {
        assert!(is_binary(b"\x89PNG\r\n\x1a\n\0\0\0"));
        assert!(!is_binary(b"fn main() {}\n"));
        // Past 8 KB it is text as far as this is concerned, which is git's rule.
        let mut late = vec![b'x'; 9000];
        late.push(0);
        assert!(!is_binary(&late));
    }

    #[test]
    fn a_rename_is_labelled_with_both_names() {
        let p = Pair {
            path: "new.rs".into(),
            old_path: Some("old.rs".into()),
            status: 'R',
            old: Vec::new(),
            new: Vec::new(),
            old_oid: None,
            new_oid: None,
            old_final_newline: true,
            new_final_newline: true,
            binary: false,
        };
        assert_eq!(p.label(), "old.rs → new.rs");
        assert_eq!(
            Pair {
                old_path: None,
                ..p
            }
            .label(),
            "new.rs"
        );
    }

    // -------------------------------------------------------------------- refs

    #[test]
    fn an_empty_repository_reads_as_unborn_and_every_list_reads_as_empty() {
        // Fresh `git init`: HEAD names a branch that has no commits yet, and
        // no branch ref, stash, tag, remote or reflog exists. Every read
        // answers — none of this is an error state, or opening a repository
        // the moment after creating it would fail.
        let r = Scratch::new("refs-empty");
        let g = r.open();

        assert_eq!(
            g.head().unwrap(),
            HeadState::Branch {
                name: RefName::from("main"),
                commit: None,
            },
            "an unborn branch is a name and nothing else yet"
        );
        assert_eq!(g.branches().unwrap(), vec![]);
        assert_eq!(g.remote_branches().unwrap(), vec![]);
        assert_eq!(g.stashes().unwrap(), vec![]);
        assert_eq!(g.remotes().unwrap(), vec![]);
        assert_eq!(g.tags().unwrap(), vec![]);
        assert_eq!(
            g.reflog(10).unwrap(),
            vec![],
            "the unborn branch has no reflog; that is emptiness, not breakage"
        );
        assert_eq!(g.log(10).unwrap(), vec![], "and no history either");
    }

    #[test]
    fn a_commits_message_comes_back_whole() {
        let r = Scratch::new("message");
        r.write("a", b"a\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "subject", "-m", "body one\nbody two"]);
        let sha = r.rev_parse("HEAD");
        assert_eq!(
            r.open().commit_message(&sha).unwrap(),
            "subject\n\nbody one\nbody two"
        );
    }

    #[test]
    fn local_branches_carry_their_commit_head_flag_and_upstream() {
        let (r, _) = upstream_fixture("ref-fields");
        r.git(&["branch", "feature"]);

        let got = r.open().branches().unwrap();
        let main = branch(&got, "main");
        let feature = branch(&got, "feature");

        assert!(main.head, "HEAD is attached here and nowhere else");
        assert!(!feature.head);
        assert_eq!(main.commit, r.rev_parse("main"));
        assert_eq!(feature.commit, r.rev_parse("feature"));

        // In sync with its upstream, and measured without a process: "" from
        // `%(upstream:track)` *is* the answer when a comparison is possible.
        assert_eq!(
            main.upstream,
            Some(Upstream {
                remote: RefName::from("origin"),
                branch: RefName::from("main"),
                ahead: Some(0),
                behind: Some(0),
            })
        );
        assert!(feature.upstream.is_none(), "no configuration, no claim");
    }

    /// A commit with its committer date pinned: `--sort=-committerdate` reads
    /// second-granularity timestamps, and commits made in one test second tie
    /// into git's refname fallback, which would unprove the order.
    fn commit_at(r: &Scratch, file: &str, body: &[u8], msg: &str, date: &str) {
        use std::process::Command;
        r.write(file, body);
        r.git(&["add", "-A"]);
        let out = Command::new("git")
            .arg("-C")
            .arg(&r.0)
            .args(SCRATCH_CONFIG)
            .env("GIT_COMMITTER_DATE", date)
            .args(["commit", "-qm", msg])
            .output()
            .expect("git commit runs");
        assert!(
            out.status.success(),
            "commit at {date}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn branches_read_recency_first_with_the_checked_out_one_pinned() {
        // Three branches where the checked-out one is neither the newest nor
        // the first alphabetically: the contract is "checked-out branch first
        // of all, then most recently committed first" — the pin must not
        // disturb the recency order of the rest, and alphabetical order (the
        // order git hands back unsorted) must not survive.
        let r = Scratch::new("branch-order");
        commit_at(&r, "f.txt", b"one\n", "first", "2026-01-01T00:00:01");
        // Alphabetically first and the oldest: exactly the branch alphabetical
        // order used to reward.
        r.git(&["branch", "aaa", "main"]);
        commit_at(&r, "f.txt", b"two\n", "second", "2026-01-01T00:00:02");
        // The newest commit lives on a branch named last.
        r.git(&["checkout", "-qb", "zebra"]);
        commit_at(&r, "f.txt", b"three\n", "third", "2026-01-01T00:00:03");
        r.git(&["checkout", "-q", "main"]);

        let names: Vec<Vec<u8>> = r
            .open()
            .branches()
            .unwrap()
            .iter()
            .map(|b| b.name.as_bytes().to_vec())
            .collect();
        assert_eq!(
            names,
            vec![b"main".to_vec(), b"zebra".to_vec(), b"aaa".to_vec()],
            "checked-out first, then most recently committed first",
        );
    }

    #[test]
    fn a_detached_head_pins_no_branch_first() {
        // The pin exists to answer "the branch I'm on"; detached HEAD is on
        // none, so nothing moves and the recency order stands alone.
        let r = Scratch::new("branch-order-detached");
        commit_at(&r, "f.txt", b"one\n", "first", "2026-01-01T00:00:01");
        r.git(&["branch", "aaa", "main"]);
        commit_at(&r, "f.txt", b"two\n", "second", "2026-01-01T00:00:02");
        r.git(&["checkout", "-q", "--detach", "main"]);

        let got = r.open().branches().unwrap();
        assert!(
            got.iter().all(|b| !b.head),
            "detached means attached to none of them"
        );
        let names: Vec<Vec<u8>> = got.iter().map(|b| b.name.as_bytes().to_vec()).collect();
        assert_eq!(
            names,
            vec![b"main".to_vec(), b"aaa".to_vec()],
            "no pin under a detached HEAD: recency order alone"
        );
    }

    #[test]
    fn ahead_and_behind_count_commits_each_side_has() {
        let (r, origin) = upstream_fixture("ref-diverged");

        // Two commits only this side has: what a push would send.
        r.write("a.txt", b"a\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);
        r.write("a.txt", b"b\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "two"]);

        // One commit only the remote has, arrived by fetch: what a pull
        // would bring. A second clone plays the other machine.
        let twin = Scratch::cloned(&origin.0, "ref-diverged-twin");
        twin.write("t.txt", b"t\n");
        twin.git(&["add", "-A"]);
        twin.git(&["commit", "-qm", "theirs"]);
        twin.git(&["push", "-q", "origin", "main"]);
        r.git(&["fetch", "-q", "origin"]);

        let branches = r.open().branches().unwrap();
        let up = branch(&branches, "main")
            .upstream
            .as_ref()
            .expect("still tracking");
        assert_eq!(
            (up.remote.as_bytes(), up.branch.as_bytes()),
            (b"origin".as_slice(), b"main".as_slice())
        );
        assert_eq!(up.ahead, Some(2));
        assert_eq!(up.behind, Some(1), "left and right are not to be confused");
    }

    #[test]
    fn a_gone_upstream_keeps_its_name_but_its_counts_become_unknown() {
        let (r, _) = upstream_fixture("ref-gone");
        // The server deleted the branch and the tracking ref went with it.
        // The branch still remembers what it was tracking — which is worth
        // showing — but nothing can be counted against a ref that is not
        // here.
        r.git(&["update-ref", "-d", "refs/remotes/origin/main"]);

        let branches = r.open().branches().unwrap();
        let up = branch(&branches, "main")
            .upstream
            .as_ref()
            .expect("the configured pair survives the deletion");
        assert_eq!(
            (up.remote.as_bytes(), up.branch.as_bytes()),
            (b"origin".as_slice(), b"main".as_slice())
        );
        assert_eq!(up.ahead, None, "gone is not zero");
        assert_eq!(up.behind, None);
    }

    #[test]
    fn detached_head_is_a_state_and_no_branch_claims_it() {
        let (r, _) = upstream_fixture("ref-detached");
        r.git(&["checkout", "-q", "--detach", "main"]);

        let g = r.open();
        match g.head().unwrap() {
            HeadState::Detached { commit } => assert_eq!(commit, r.rev_parse("HEAD")),
            other => panic!("expected detached, got {other:?}"),
        }
        assert!(
            g.branches().unwrap().iter().all(|b| !b.head),
            "detached means attached to none of them"
        );
    }

    #[test]
    fn a_unicode_branch_name_round_trips_byte_for_byte() {
        // Cyrillic: stable under Unicode normalisation, which matters because
        // loose refs live in filenames and macOS's volume plays games with
        // combining marks. The assertion is on bytes, not text, because the
        // name is addressed back to git byte for byte.
        let r = Scratch::new("ref-unicode");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "seed"]);
        r.git(&["branch", "ветка"]);

        let got = r.open().branches().unwrap();
        let b = branch(&got, "ветка");
        assert_eq!(b.display().as_ref(), "ветка");
        assert_eq!(b.commit, r.rev_parse("ветка"));
    }

    #[test]
    fn remote_branches_name_both_halves_and_skip_the_head_alias() {
        let (r, _origin) = upstream_fixture("ref-remotes");
        // The symbolic alias a clone writes beside the real branches. It
        // points at a branch; it is not one.
        r.git(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ]);

        let got = r.open().remote_branches().unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].remote.as_bytes(), b"origin");
        assert_eq!(got[0].branch.as_bytes(), b"main");
        assert_eq!(got[0].commit, r.rev_parse("refs/remotes/origin/main"));
        assert_eq!(r.open().remote_head(), Ok(Some("main".to_string())));
        assert_eq!(
            r.open().ahead_behind(b"refs/remotes/origin/main", b"HEAD"),
            Ok((0, 0))
        );
        r.write("local.txt", b"local\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "local"]);
        assert_eq!(
            r.open().ahead_behind(b"refs/remotes/origin/main", b"HEAD"),
            Ok((1, 0)),
            "ahead is the tip's own commits"
        );
        assert_eq!(
            r.open().ahead_behind(b"HEAD", b"refs/remotes/origin/main"),
            Ok((0, 1))
        );
    }

    /// `for-each-ref` as the tests would run it themselves, refnames only —
    /// the baseline the merged listing is checked against.
    fn git_refnames(r: &Scratch, args: &[&str]) -> Vec<String> {
        let mut argv: Vec<std::ffi::OsString> = vec!["for-each-ref".into()];
        argv.extend(args.iter().map(|a| (*a).into()));
        String::from_utf8(r.git_os_out(&argv))
            .unwrap()
            .lines()
            .map(|l| l.to_string())
            .collect()
    }

    #[test]
    fn the_merged_listing_reads_as_gits_own_two_invocations() {
        // One run over both namespaces must equal what git says asked
        // separately, whatever the ref mix: the local half in committerdate
        // order — git's comparator is a total order ending in refname, so
        // the shared sort cannot rearrange it — and the remote half in
        // refname order, git's default. Ties and recency are both present:
        // two branches on one commit, two more on distinct dates.
        let (r, _) = upstream_fixture("ref-vs-git");
        commit_at(&r, "f.txt", b"a\n", "old", "2026-01-01T00:00:01");
        r.git(&["branch", "aaa", "main"]);
        commit_at(&r, "f.txt", b"b\n", "new", "2026-01-01T00:00:02");
        r.git(&["branch", "zebra"]);
        r.git(&[
            "update-ref",
            "refs/remotes/origin/mid",
            &r.rev_parse("main"),
        ]);
        r.git(&[
            "update-ref",
            "refs/remotes/other/edge",
            &r.rev_parse("zebra"),
        ]);

        let g = r.open();
        let got = g.branches().unwrap();
        let got_remote = g.remote_branches().unwrap();

        let want: Vec<Vec<u8>> = git_refnames(
            &r,
            &["--sort=-committerdate", "--format=%(refname)", "refs/heads"],
        )
        .iter()
        .map(|n| n.trim_start_matches("refs/heads/").as_bytes().to_vec())
        .collect();
        let names: Vec<Vec<u8>> = got.iter().map(|b| b.name.as_bytes().to_vec()).collect();
        assert_eq!(names, want, "locals read as `refs/heads` alone would say");

        // git's default answer, with the alias and the branchless ref
        // dropped — exactly what the model drops.
        let want: Vec<Vec<u8>> = git_refnames(&r, &["--format=%(refname)", "refs/remotes"])
            .iter()
            .filter_map(|n| {
                let rest = n.strip_prefix("refs/remotes/")?;
                let (_, tail) = rest.split_once('/')?;
                (tail != "HEAD").then(|| rest.as_bytes().to_vec())
            })
            .collect();
        let names: Vec<Vec<u8>> = got_remote
            .iter()
            .map(|b| {
                let mut n = b.remote.as_bytes().to_vec();
                n.push(b'/');
                n.extend_from_slice(b.branch.as_bytes());
                n
            })
            .collect();
        assert_eq!(
            names, want,
            "remotes read as `refs/remotes` alone would say"
        );
    }

    #[test]
    fn one_run_of_the_listing_serves_both_reads_beside_each_other() {
        // The shape every caller uses: both reads spawned together inside a
        // refresh's `thread::scope`. Each round one of them runs the listing
        // and the other joins it; every answer must still be the whole
        // truth, eight waves over.
        let (r, _) = upstream_fixture("ref-shared-run");
        let g = r.open();
        for _ in 0..8 {
            let (local, remotes) = std::thread::scope(|s| {
                let local = s.spawn(|| g.branches());
                let remotes = s.spawn(|| g.remote_branches());
                (
                    local.join().unwrap().unwrap(),
                    remotes.join().unwrap().unwrap(),
                )
            });
            assert_eq!(branch(&local, "main").commit, r.rev_parse("main"));
            assert_eq!(remotes.len(), 1, "{remotes:?}");
            assert_eq!(
                (remotes[0].remote.as_bytes(), remotes[0].branch.as_bytes()),
                (b"origin".as_slice(), b"main".as_slice())
            );
        }
    }

    // ------------------------------------------------------------ the stash family

    /// A repository with one path staged, another unstaged and a third
    /// untracked — the three sides every stash scope has to keep apart.
    fn three_sided(name: &str) -> Scratch {
        let r = Scratch::new(name);
        r.write("staged.txt", b"one\n");
        r.write("unstaged.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        r.write("staged.txt", b"one\nstaged\n");
        r.git(&["add", "staged.txt"]);
        r.write("unstaged.txt", b"one\nunstaged\n");
        r.write("fresh.txt", b"new\n");
        r
    }

    /// The three sides as sorted display paths, for one assertion per side.
    fn sides(g: &Handle) -> (Vec<String>, Vec<String>, Vec<String>) {
        let st = g.status().expect("a status");
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        (
            sorted(
                st.staged
                    .iter()
                    .map(|e| e.path.to_string_lossy().into_owned())
                    .collect(),
            ),
            sorted(
                st.unstaged
                    .iter()
                    .map(|e| e.path.to_string_lossy().into_owned())
                    .collect(),
            ),
            sorted(
                st.untracked
                    .iter()
                    .map(|e| e.path.to_string_lossy().into_owned())
                    .collect(),
            ),
        )
    }

    /// Every path the stash entry `commit` holds, tracked half and untracked
    /// half together — what a preview of that entry would draw, and the only
    /// honest test of what a push actually took.
    fn parked(g: &Handle, commit: &str) -> Vec<String> {
        let mut all: Vec<String> = g
            .pairs(commit)
            .expect("the tracked half")
            .iter()
            .chain(
                g.pairs_stash_untracked(commit)
                    .expect("the third parent")
                    .iter(),
            )
            .map(|pair| pair.path.clone())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn a_named_stash_carries_its_message_and_the_default_still_does_not() {
        let r = three_sided("stash-named");
        let g = r.open();

        assert_eq!(g.stash_push(Some("parser rewrite")).unwrap(), 0);
        assert_eq!(g.stashes().unwrap()[0].message, "On main: parser rewrite");
        // The default path is untouched: no message means git's own WIP text,
        // which is a sentence about where it was made and not an empty one.
        r.write("unstaged.txt", b"one\nagain\n");
        assert_eq!(g.stash_push(None).unwrap(), 0);
        let stack = g.stashes().unwrap();
        assert!(
            stack[0].message.starts_with("WIP on main:"),
            "git's own default: {:?}",
            stack[0].message
        );
        assert_eq!(stack[1].message, "On main: parser rewrite");
    }

    #[test]
    fn the_staged_scope_takes_the_index_and_leaves_the_rest_standing() {
        let r = three_sided("stash-scope-staged");
        let g = r.open();

        g.stash_push_scoped(Some("index only"), &StashScope::Staged)
            .expect("the staged side parks");
        let entry = g.stashes().unwrap()[0].commit.clone();
        assert_eq!(
            parked(&g, &entry),
            vec!["staged.txt"],
            "the entry holds the index side and nothing else"
        );
        // Nothing excluded was stolen: the unstaged change and the untracked
        // file are exactly where they were, and the index is clean.
        assert_eq!(
            sides(&g),
            (
                Vec::<String>::new(),
                vec!["unstaged.txt".to_string()],
                vec!["fresh.txt".to_string()]
            )
        );
    }

    #[test]
    fn the_unstaged_scope_leaves_the_staged_work_staged() {
        let r = three_sided("stash-scope-unstaged");
        let g = r.open();

        g.stash_push_scoped(Some("worktree only"), &StashScope::Unstaged)
            .expect("the unstaged side parks");
        // The promise this scope makes: the staged work is still staged, and
        // still in the tree. The untracked file is untouched too.
        assert_eq!(
            sides(&g),
            (
                vec!["staged.txt".to_string()],
                Vec::<String>::new(),
                vec!["fresh.txt".to_string()]
            )
        );
        assert_eq!(
            std::fs::read(r.0.join("staged.txt")).unwrap(),
            b"one\nstaged\n",
            "the staged bytes are still on disk"
        );
        assert_eq!(
            std::fs::read(r.0.join("unstaged.txt")).unwrap(),
            b"one\n",
            "the unstaged change is the one that left"
        );
    }

    #[test]
    fn the_untracked_scope_takes_new_files_and_the_tracked_one_does_not() {
        let r = three_sided("stash-scope-untracked");
        let g = r.open();

        // Tracked first: the new file is not work git was asked about.
        g.stash_push_scoped(None, &StashScope::Tracked).unwrap();
        assert_eq!(
            sides(&g),
            (
                Vec::<String>::new(),
                Vec::<String>::new(),
                vec!["fresh.txt".to_string()]
            ),
            "a tracked push leaves an untracked file alone"
        );
        assert_eq!(
            parked(&g, &g.stashes().unwrap()[0].commit),
            vec!["staged.txt", "unstaged.txt"]
        );

        // Then the scope that was asked for it by name.
        g.stash_push_scoped(Some("and the new one"), &StashScope::WithUntracked)
            .unwrap();
        assert!(g.status().unwrap().is_empty(), "{:?}", g.status().unwrap());
        assert!(
            !r.0.join("fresh.txt").exists(),
            "the untracked file left the working tree"
        );
        assert_eq!(
            parked(&g, &g.stashes().unwrap()[0].commit),
            vec!["fresh.txt"],
            "and it is in the entry, read out of the third parent"
        );
        let stash = DiffSource::Stash {
            index: 0,
            commit: g.stashes().unwrap()[0].commit.clone(),
        };
        let blobs = |path: &[u8]| g.blob_pair(&stash, path, 1 << 20).unwrap();
        let fresh = blobs(b"fresh.txt");
        assert!(fresh.old.is_absent());
        assert!(fresh.new.blob().is_some(), "and so are its bytes");
        assert!(blobs(b"no-such-file").is_empty());
    }

    #[test]
    fn the_path_scope_takes_one_file_and_no_other() {
        let r = three_sided("stash-scope-path");
        let g = r.open();

        g.stash_push_scoped(
            Some("just the unstaged one"),
            &StashScope::Path {
                path: "unstaged.txt".into(),
                untracked: false,
            },
        )
        .expect("one path parks");
        // What matters, and what the scope promises: nothing excluded was
        // taken away. The staged change is still staged and still on disk;
        // the untracked file is still there; only the named path left the
        // working tree.
        assert_eq!(
            sides(&g),
            (
                vec!["staged.txt".to_string()],
                Vec::<String>::new(),
                vec!["fresh.txt".to_string()]
            ),
            "every other path stayed on its own side"
        );
        assert_eq!(
            std::fs::read(r.0.join("staged.txt")).unwrap(),
            b"one\nstaged\n"
        );
        assert_eq!(std::fs::read(r.0.join("unstaged.txt")).unwrap(), b"one\n");
        // And the limit, asserted rather than assumed: git records the whole
        // working tree in the entry and reverts only the pathspec out of it,
        // so the entry is not a patch of one file. Documented on the scope.
        assert_eq!(
            parked(&g, &g.stashes().unwrap()[0].commit),
            vec!["staged.txt", "unstaged.txt"],
            "the entry carries the moment, not the pathspec"
        );
    }

    #[test]
    fn an_untracked_path_needs_the_flag_that_lets_git_see_it() {
        let r = three_sided("stash-scope-path-untracked");
        let g = r.open();

        // Without `-u` git answers a pathspec naming nothing it tracks with
        // "did not match any file(s) known to git" and stashes nothing — so
        // the scope carries the flag, and the wrong answer is a refusal
        // rather than a silent nothing.
        let refused = g
            .stash_push_scoped(
                None,
                &StashScope::Path {
                    path: "fresh.txt".into(),
                    untracked: false,
                },
            )
            .expect_err("git cannot see an untracked path without -u");
        assert!(refused.contains("did not match"), "{refused}");
        assert!(g.stashes().unwrap().is_empty(), "nothing was recorded");

        g.stash_push_scoped(
            Some("the new file"),
            &StashScope::Path {
                path: "fresh.txt".into(),
                untracked: true,
            },
        )
        .expect("with -u it parks");
        assert!(!r.0.join("fresh.txt").exists());
        assert_eq!(
            sides(&g),
            (
                vec!["staged.txt".to_string()],
                vec!["unstaged.txt".to_string()],
                Vec::<String>::new()
            ),
            "the tracked sides were not touched"
        );
    }

    #[test]
    fn a_scope_with_nothing_in_it_refuses_instead_of_reporting_success() {
        let r = Scratch::new("stash-scope-empty");
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        r.write("f.txt", b"one\nunstaged\n");
        let g = r.open();

        // Nothing is staged, and git has its own words for that — surfaced
        // verbatim, because "No staged changes" says more than a sentence of
        // ours would.
        let said = g
            .stash_push_scoped(None, &StashScope::Staged)
            .expect_err("an empty index parks nothing");
        assert!(said.contains("No staged changes"), "{said}");
        assert!(g.stashes().unwrap().is_empty());

        // A clean tree is the other shape: git answers it on *stdout* with
        // exit 0 — "No local changes to save" — and no flag makes that
        // machine-readable, so the stack not having moved is what turns it
        // into a refusal, and the scope's own label is what names it.
        r.git(&["checkout", "-q", "--", "f.txt"]);
        let said = g
            .stash_push_scoped(None, &StashScope::Tracked)
            .expect_err("a clean tree parks nothing");
        assert!(said.contains("the working tree has no changes"), "{said}");
        assert!(g.stashes().unwrap().is_empty());
    }

    #[test]
    fn a_stash_verb_follows_its_commit_when_the_stack_moved_underneath() {
        let r = Scratch::new("stash-identity-churn");
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        let g = r.open();

        for text in ["first", "second", "third"] {
            r.write("f.txt", format!("{text}\n").as_bytes());
            g.stash_push(Some(text)).unwrap();
        }
        // Chosen at stash@{1} — "second".
        let chosen = StashId::of(&g.stashes().unwrap()[1]);
        assert_eq!(chosen.index, 1);

        // Then the stack churns: something drops the entry above it, and
        // stash@{1} now names "first". A verb addressed by the number would
        // take the wrong work; addressed by the commit it takes "second".
        g.stash_drop(0).unwrap();
        assert_eq!(g.stashes().unwrap()[1].message, "On main: first");
        g.stash_apply_id(&chosen).expect("the chosen entry applies");
        assert_eq!(std::fs::read(r.0.join("f.txt")).unwrap(), b"second\n");

        // And a pop of the same identity takes that entry off, leaving the
        // one the number would have hit.
        r.git(&["checkout", "-q", "--", "f.txt"]);
        g.stash_pop_id(&chosen).expect("the chosen entry pops");
        let left: Vec<String> = g
            .stashes()
            .unwrap()
            .into_iter()
            .map(|e| e.message)
            .collect();
        assert_eq!(left, vec!["On main: first".to_string()]);
        assert_eq!(std::fs::read(r.0.join("f.txt")).unwrap(), b"second\n");
    }

    #[test]
    fn a_stash_verb_refuses_an_entry_that_left_the_stack() {
        let r = Scratch::new("stash-identity-gone");
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        let g = r.open();

        r.write("f.txt", b"parked\n");
        g.stash_push(Some("wip")).unwrap();
        let chosen = StashId::of(&g.stashes().unwrap()[0]);
        r.write("f.txt", b"also parked\n");
        g.stash_push(Some("later")).unwrap();
        // Dropped by somebody else. The remembered number still names a row;
        // the commit names nothing.
        g.stash_drop(1).unwrap();

        for outcome in [
            g.stash_apply_id(&chosen),
            g.stash_pop_id(&chosen),
            g.stash_drop_id(&chosen),
        ] {
            let said = outcome.expect_err("a gone entry is refused");
            assert!(said.contains("no longer on the stack"), "{said}");
        }
        assert_eq!(
            g.stashes().unwrap().len(),
            1,
            "and the surviving entry was not touched"
        );
        assert_eq!(g.stashes().unwrap()[0].message, "On main: later");
    }

    #[test]
    fn a_conflicted_pop_keeps_the_stash_and_says_so() {
        let r = Scratch::new("stash-pop-conflict-id");
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        let g = r.open();

        r.write("f.txt", b"parked\n");
        g.stash_push(Some("wip")).unwrap();
        let chosen = StashId::of(&g.stashes().unwrap()[0]);
        // The same file, changed again: the restore would overwrite work git
        // was not asked to throw away.
        r.write("f.txt", b"in the way\n");

        let said = g
            .stash_pop_id(&chosen)
            .expect_err("git refuses the restore");
        assert!(
            said.contains("would be overwritten") || said.contains("conflict"),
            "git's own words: {said}"
        );
        // The entry survived, addressed by the identity that chose it — a
        // failed pop that lost the stash is the accident this asserts against.
        assert_eq!(g.stashes().unwrap().len(), 1);
        assert_eq!(
            g.stashes().unwrap()[0].commit,
            chosen.commit,
            "the same entry, still recoverable"
        );
        assert_eq!(
            std::fs::read(r.0.join("f.txt")).unwrap(),
            b"in the way\n",
            "and the working tree was not half-written"
        );
        // Recoverable means recoverable: with the way cleared it pops.
        r.git(&["checkout", "-q", "--", "f.txt"]);
        g.stash_pop_id(&chosen).expect("the kept entry still pops");
        assert!(g.stashes().unwrap().is_empty());
    }

    #[test]
    fn a_renamed_stash_keeps_its_commit_and_is_re_filed_on_top() {
        let r = Scratch::new("stash-rename");
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        let g = r.open();

        for text in ["first", "second"] {
            r.write("f.txt", format!("{text}\n").as_bytes());
            g.stash_push(None).unwrap();
        }
        // The older entry — stash@{1}, "first".
        let chosen = StashId::of(&g.stashes().unwrap()[1]);
        g.stash_rename(&chosen, "the parser one").unwrap();

        let stack = g.stashes().unwrap();
        assert_eq!(stack.len(), 2, "renaming adds no entry: {stack:?}");
        // The commit is the identity and it did not change; git's stash is a
        // reflog and only appends, so the entry is re-filed at the top.
        assert_eq!(stack[0].message, "the parser one");
        assert_eq!(stack[0].commit, chosen.commit);
        assert!(
            stack[1].message.starts_with("WIP on main:"),
            "the other entry is untouched: {:?}",
            stack[1].message
        );
        // And it is still the same work.
        g.stash_apply_id(&StashId::of(&stack[0])).unwrap();
        assert_eq!(std::fs::read(r.0.join("f.txt")).unwrap(), b"first\n");

        let empty = g
            .stash_rename(&StashId::of(&stack[0]), "   ")
            .expect_err("a blank message is refused");
        assert!(empty.contains("needs a message"), "{empty}");
    }

    #[test]
    fn a_branch_from_a_stash_starts_where_the_stash_was_made() {
        let r = Scratch::new("stash-branch");
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        let base = r.rev_parse("HEAD");
        let g = r.open();

        r.write("f.txt", b"one\nwip\n");
        r.git(&["add", "f.txt"]);
        r.write("f.txt", b"one\nwip\nmore\n");
        g.stash_push(Some("wip")).unwrap();
        let chosen = StashId::of(&g.stashes().unwrap()[0]);
        // History moves on, so the stash's base is no longer HEAD — which is
        // the whole reason this verb exists rather than a checkout plus an
        // apply.
        r.write("f.txt", b"one\nsomething else\n");
        r.git(&["commit", "-qam", "moved on"]);
        assert_ne!(r.rev_parse("HEAD"), base);

        g.stash_branch(&chosen, b"wip-branch").expect("the branch");

        assert_eq!(
            r.rev_parse("HEAD"),
            base,
            "the branch starts at the commit the stash was made on"
        );
        match g.head().unwrap() {
            HeadState::Branch { name, .. } => assert_eq!(name.as_bytes(), b"wip-branch"),
            other => panic!("checked out onto {other:?}"),
        }
        // Applied with its index intact: what was staged is staged again.
        assert_eq!(
            sides(&g),
            (
                vec!["f.txt".to_string()],
                vec!["f.txt".to_string()],
                Vec::<String>::new()
            )
        );
        assert_eq!(
            std::fs::read(r.0.join("f.txt")).unwrap(),
            b"one\nwip\nmore\n"
        );
        // Addressed by stash@{n} and not by the raw commit, which is what
        // lets git drop the entry after a clean apply.
        assert!(
            g.stashes().unwrap().is_empty(),
            "the entry was dropped: {:?}",
            g.stashes().unwrap()
        );
    }

    #[test]
    fn a_branch_from_a_stash_refuses_a_name_that_is_not_one() {
        let r = Scratch::new("stash-branch-name");
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        let g = r.open();
        r.write("f.txt", b"two\n");
        g.stash_push(None).unwrap();
        let chosen = StashId::of(&g.stashes().unwrap()[0]);

        for (name, word) in [
            (b"".as_slice(), "needs a name"),
            (b"  ".as_slice(), "needs a name"),
            (b"--detach".as_slice(), "beginning with '-'"),
        ] {
            let said = g
                .stash_branch(&chosen, name)
                .expect_err("a name git would read as an option");
            assert!(said.contains(word), "{said}");
        }
        assert_eq!(g.stashes().unwrap().len(), 1, "and nothing happened");
    }

    #[test]
    fn a_stash_entry_holds_both_its_halves_for_a_preview() {
        // What an inspection before applying draws: the tracked half from
        // the stash commit itself, the untracked half out of the third
        // parent `-u` writes. Both, in one list, before anything is applied.
        let r = three_sided("stash-preview-halves");
        let g = r.open();

        g.stash_push_scoped(Some("everything"), &StashScope::WithUntracked)
            .unwrap();
        let entry = g.stashes().unwrap()[0].commit.clone();

        let tracked = g.pairs(&entry).unwrap();
        assert_eq!(
            paths(&tracked),
            vec!["staged.txt", "unstaged.txt"],
            "the tracked half is what the stash commit changed"
        );
        let untracked = g.pairs_stash_untracked(&entry).unwrap();
        assert_eq!(paths(&untracked), vec!["fresh.txt"]);
        // The new file's contents are there to read, with nothing opposite
        // them — it existed nowhere before the stash took it.
        assert!(untracked[0].old.is_empty(), "nothing on the old side");
        assert_eq!(
            untracked[0]
                .new
                .iter()
                .map(|l| l.as_ref())
                .collect::<Vec<&str>>(),
            vec!["new"]
        );
        // And the working tree is clean, so this really was inspection
        // before application.
        assert!(g.status().unwrap().is_empty());
    }

    #[test]
    fn the_ref_run_is_the_wave_and_never_the_answer() {
        // The one-run share must never outlive its wave: whatever a call
        // leaves behind, the next call asks git again. A branch that appears
        // between two reads reaches the read after it, in each half, with
        // each read first in line to have run the listing.
        let (r, _) = upstream_fixture("ref-run-is-the-wave");
        let g = r.open();

        assert!(
            !g.branches()
                .unwrap()
                .iter()
                .any(|b| b.name.as_bytes() == b"side"),
            "the branch does not exist yet"
        );
        r.git(&["branch", "side"]);
        assert!(
            g.branches()
                .unwrap()
                .iter()
                .any(|b| b.name.as_bytes() == b"side"),
            "a branch that appeared after the last run is read by the next"
        );

        r.git(&[
            "update-ref",
            "refs/remotes/origin/late",
            &r.rev_parse("main"),
        ]);
        let remotes = g.remote_branches().unwrap();
        assert!(
            remotes.iter().any(|b| b.branch.as_bytes() == b"late"),
            "a remote-tracking ref that appeared after the last run is read by the next: {remotes:?}"
        );
    }

    #[test]
    fn a_repository_of_only_remote_branches_lists_both_halves() {
        // Detached and the local ref deleted: every branch is a remote's.
        // An empty local half must not cost the remote one, and the other
        // way round is the fresh-repository case the empty-repo test holds.
        let (r, _) = upstream_fixture("ref-only-remotes");
        r.git(&["checkout", "-q", "--detach", "main"]);
        r.git(&["branch", "-qD", "main"]);

        let g = r.open();
        let local = g.branches().unwrap();
        assert!(local.is_empty(), "no local ref is left: {local:?}");
        let remotes = g.remote_branches().unwrap();
        assert_eq!(remotes.len(), 1, "{remotes:?}");
        assert_eq!(remotes[0].remote.as_bytes(), b"origin");
        assert_eq!(remotes[0].branch.as_bytes(), b"main");
        assert_eq!(remotes[0].commit, r.rev_parse("refs/remotes/origin/main"));
    }

    #[test]
    fn a_linked_worktrees_branches_read_as_the_one_listing_says() {
        // Another worktree holds another branch: the ref listing is the
        // repository's, shared, so the branch is still listed and HEAD's
        // marker still names *this* worktree's checkout — the merged run
        // must read no differently from the two runs it replaced.
        let (r, _) = upstream_fixture("ref-worktree-refs");
        r.git(&["branch", "elsewhere"]);
        let wt =
            std::env::temp_dir().join(format!("gitten-git-ref-worktree-wt-{}", std::process::id()));
        r.git(&["worktree", "add", "-q", wt.to_str().unwrap(), "elsewhere"]);

        let got = r.open().branches().unwrap();
        let names: Vec<Vec<u8>> = got.iter().map(|b| b.name.as_bytes().to_vec()).collect();
        assert_eq!(
            names,
            vec![b"main".to_vec(), b"elsewhere".to_vec()],
            "this worktree's checkout pins the front, the linked one stays listed"
        );
        assert!(branch(&got, "main").head);
        assert!(
            !branch(&got, "elsewhere").head,
            "the linked worktree's checkout is not this HEAD"
        );

        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn stashes_index_messages_and_commits_newest_first() {
        let r = Scratch::new("ref-stash");
        r.write("seed.txt", b"seed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "seed"]);

        r.write("seed.txt", b"first\n");
        r.git(&["stash", "push", "-q", "-m", "wip: parser | %gs; \"quoted\""]);
        r.write("seed.txt", b"second\n");
        r.git(&["stash", "push", "-q"]);

        let got = r.open().stashes().unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0].index, 0, "newest first, as stash@{{n}} counts");
        assert!(
            !got[0].message.is_empty(),
            "git wrote its own message; it arrives whatever it says"
        );
        assert_eq!(got[1].index, 1);
        // git prefixes its own `On <branch>:` to whatever was given; the
        // model carries the reflog subject as git wrote it.
        assert!(
            got[1].message.ends_with("wip: parser | %gs; \"quoted\""),
            "separators inside a message are content, not structure: {}",
            got[1].message
        );
        assert_eq!(got[0].commit, r.rev_parse("stash@{0}"));
        assert_eq!(got[1].commit, r.rev_parse("stash@{1}"));
    }

    fn worktree_sibling(name: &str) -> std::path::PathBuf {
        // A sibling of the scratch root, not inside it: a worktree is a
        // second checkout, and nesting it would make the parent's own
        // status and cleanup lie. Owned by the test, not by the Scratch's
        // Drop — every test below removes its own.
        let dir = std::env::temp_dir().join(format!("gitten-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn seed(r: &Scratch) {
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
    }

    #[test]
    fn worktrees_list_names_each_checkout_and_what_it_holds() {
        let r = Scratch::new("wt-list");
        seed(&r);
        r.git(&["branch", "feature"]);
        let wt = worktree_sibling("wt-list-wt");
        r.git(&["worktree", "add", "-q", wt.to_str().unwrap(), "feature"]);

        let got = r.open().worktrees().unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0].branch.as_deref(), Some(b"main".as_slice()));
        assert!(!got[0].bare);
        // Porcelain prints symlink-resolved paths (`/private/var` on
        // macOS), so the expectation is canonicalized the same way.
        let wt_canon = std::fs::canonicalize(&wt).unwrap();
        assert_eq!(got[1].path, wt_canon.as_os_str().as_encoded_bytes());
        assert_eq!(got[1].branch.as_deref(), Some(b"feature".as_slice()));
        assert_eq!(got[1].head, r.rev_parse("feature"));

        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn worktree_add_and_remove_round_trip_through_the_verbs() {
        let r = Scratch::new("wt-verbs");
        seed(&r);
        r.git(&["branch", "feature"]);
        let g = r.open();
        let wt = worktree_sibling("wt-verbs-wt");
        let path = wt.as_os_str().as_encoded_bytes().to_vec();

        g.worktree_add(&path, b"feature", None).unwrap();
        let got = g.worktrees().unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        let wt_canon = std::fs::canonicalize(&wt).unwrap();
        assert_eq!(got[1].path, wt_canon.as_os_str().as_encoded_bytes());
        assert_eq!(got[1].branch.as_deref(), Some(b"feature".as_slice()));
        assert!(wt.join("f.txt").exists(), "a real checkout landed");

        g.worktree_remove(&path, false).unwrap();
        assert_eq!(g.worktrees().unwrap().len(), 1);
        assert!(!wt.exists(), "the directory went with the metadata");
    }

    #[test]
    fn worktree_add_at_a_commit_checks_out_detached() {
        let r = Scratch::new("wt-detached");
        seed(&r);
        let sha = r.rev_parse("HEAD");
        r.git(&["branch", "elsewhere"]);
        let g = r.open();
        let wt = worktree_sibling("wt-detached-wt");
        let path = wt.as_os_str().as_encoded_bytes().to_vec();

        g.worktree_add(&path, sha.as_bytes(), None).unwrap();
        let got = g.worktrees().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].branch, None, "no branch was named");
        assert_eq!(got[1].head, sha);

        g.worktree_remove(&path, false).unwrap();
        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn worktree_remove_refuses_a_dirty_tree_until_forced() {
        let r = Scratch::new("wt-dirty");
        seed(&r);
        r.git(&["branch", "feature"]);
        let g = r.open();
        let wt = worktree_sibling("wt-dirty-wt");
        let path = wt.as_os_str().as_encoded_bytes().to_vec();
        g.worktree_add(&path, b"feature", None).unwrap();
        std::fs::write(wt.join("dirty.txt"), b"uncommitted\n").unwrap();

        let err = g.worktree_remove(&path, false).unwrap_err();
        assert!(err.contains("force"), "git names the force spelling: {err}");
        assert!(wt.exists(), "the refusal changed nothing");

        g.worktree_remove(&path, true).unwrap();
        assert_eq!(g.worktrees().unwrap().len(), 1);
        assert!(!wt.exists());
    }

    #[test]
    fn worktree_add_refuses_a_dash_path_before_any_process() {
        let r = Scratch::new("wt-dash");
        seed(&r);
        let err = r.open().worktree_add(b"-oops", b"main", None).unwrap_err();
        assert!(err.contains("'-'"), "our refusal, not git's: {err}");
    }

    #[test]
    fn worktree_add_from_a_remote_ref_tracks_it_even_without_auto_setup_merge() {
        let (r, _origin) = upstream_fixture("wt-track");
        r.git(&["push", "-q", "origin", "main:feature-x"]);
        r.git(&["fetch", "-q", "origin"]);
        r.git(&["config", "branch.autoSetupMerge", "false"]);
        let g = r.open();
        let wt = worktree_sibling("wt-track-wt");
        let path = wt.as_os_str().as_encoded_bytes().to_vec();
        g.worktree_add(&path, b"origin/feature-x", Some(b"feature-x"))
            .unwrap();
        let branches = g.branches().unwrap();
        let made = branches
            .iter()
            .find(|b| b.name.as_bytes() == b"feature-x")
            .expect("the new branch");
        let up = made.upstream.as_ref().expect("it tracks");
        assert_eq!(up.remote.as_bytes(), b"origin");
        assert_eq!(up.branch.as_bytes(), b"feature-x");
        g.worktree_remove(&path, false).unwrap();
        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn fetch_refspec_lands_a_published_head_in_a_local_branch_and_force_updates_it() {
        let (r, _origin) = upstream_fixture("fetch-refspec");
        let publish = |r: &Scratch, file: &str| {
            r.write(file, b"head\n");
            r.git(&["add", "-A"]);
            r.git(&["commit", "-qm", "head"]);
            r.git(&["push", "-q", "origin", "HEAD:refs/pull/7/head"]);
            r.rev_parse("HEAD")
        };
        let first = publish(&r, "pr1.txt");
        let g = r.open();
        g.fetch_refspec(b"origin", b"refs/pull/7/head", b"pr/7")
            .unwrap();
        let got = g.branches().unwrap();
        assert_eq!(branch(&got, "pr/7").commit, first);

        let second = publish(&r, "pr2.txt");
        g.fetch_refspec(b"origin", b"refs/pull/7/head", b"pr/7")
            .unwrap();
        let got = g.branches().unwrap();
        assert_eq!(branch(&got, "pr/7").commit, second, "re-open refreshes");

        let err = g
            .fetch_refspec(b"-oops", b"refs/pull/7/head", b"pr/7")
            .unwrap_err();
        assert!(err.contains("'-'"), "our refusal, not git's: {err}");
    }

    #[test]
    fn a_remote_is_added_pointed_elsewhere_and_removed() {
        let r = Scratch::new("remote-trip");
        let g = r.open();
        let urls = || -> Vec<(String, Vec<String>)> {
            let all = g.remotes().unwrap();
            all.into_iter()
                .map(|m| (m.name.to_string_lossy().into_owned(), m.urls))
                .collect()
        };
        g.add_remote(b"fork", b"../one.git").unwrap();
        assert_eq!(urls(), [("fork".into(), vec!["../one.git".into()])]);
        g.set_remote_url(b"fork", b"../two.git").unwrap();
        assert_eq!(urls(), [("fork".into(), vec!["../two.git".into()])]);
        g.remove_remote(b"fork").unwrap();
        assert!(urls().is_empty());
    }

    #[test]
    fn bisect_reaches_the_introduced_commit_and_reset_restores() {
        let r = Scratch::new("bisect-trip");
        // Eight commits; the file turns bad at the fourth. The test drives
        // like a human: it reads the file, never the commit list.
        let mut shas = Vec::new();
        for i in 0..8 {
            // Unique bodies — an unchanged file is nothing to commit —
            // with the verdict in the first word, which is what the
            // driver below reads, the way a human reads the file.
            let body = if i < 3 {
                format!("good {i}\n")
            } else {
                format!("bad {i}\n")
            };
            r.write("f.txt", body.as_bytes());
            r.git(&["add", "."]);
            r.git(&["commit", "-qm", &format!("c{i}")]);
            shas.push(r.rev_parse("HEAD"));
        }
        let g = r.open();
        assert_eq!(g.bisect_state(), None, "no bisection standing");

        g.bisect_start(shas[7].as_bytes(), &[shas[0].as_bytes().to_vec()])
            .unwrap();
        let state = g.bisect_state().expect("the log stands");
        assert_eq!(
            state.original, "main",
            "reset returns to the starting branch"
        );

        let mut found = false;
        for _ in 0..12 {
            let body = std::fs::read(r.0.join("f.txt")).unwrap();
            if body.starts_with(b"bad") {
                g.bisect_bad(b"").unwrap();
            } else {
                g.bisect_good(b"").unwrap();
            }
            // The announcement is git's, replayed by `bisect log`:
            // `# first 'bad' commit: [<sha>]`. Quoted — an unquoted
            // grep misses it, as an earlier draft of this test proved.
            let log = r.git_os_out(&["bisect".into(), "log".into()]);
            if String::from_utf8_lossy(&log).contains("first 'bad' commit") {
                found = true;
                break;
            }
        }
        assert!(found, "the bisection converged");
        let log = r.git_os_out(&["bisect".into(), "log".into()]);
        let announced = String::from_utf8_lossy(&log)
            .lines()
            .filter_map(|line| {
                let (_, rest) = line.split_once("first 'bad' commit: [")?;
                rest.split(']').next()
            })
            .next_back()
            .expect("the announcement names the commit")
            .to_string();
        assert_eq!(announced, shas[3], "the commit that introduced it");

        g.bisect_reset().unwrap();
        assert_eq!(g.bisect_state(), None, "the log is gone");
        assert_eq!(r.rev_parse("HEAD"), shas[7], "back on main");
        assert_eq!(
            std::fs::read(r.0.join("f.txt")).unwrap()[..3],
            b"bad"[..],
            "the tree came back too"
        );
    }

    #[test]
    fn bisect_marks_outside_a_bisection_are_gits_refusal() {
        let r = Scratch::new("bisect-idle");
        seed(&r);
        let g = r.open();
        let err = g.bisect_good(b"").unwrap_err();
        assert!(err.contains("bisect"), "git's own words: {err}");
        // And reset outside one is the quiet no-op, not an error.
        g.bisect_reset().unwrap();
    }

    #[test]
    fn bisect_start_twice_refuses_before_git_runs() {
        let r = Scratch::new("bisect-twice");
        seed(&r);
        let sha = r.rev_parse("HEAD");
        let g = r.open();
        // A one-commit history cannot bisect, so borrow a second commit.
        r.write("f.txt", b"two\n");
        r.git(&["commit", "-qam", "second"]);
        let tip = r.rev_parse("HEAD");
        g.bisect_start(tip.as_bytes(), &[sha.as_bytes().to_vec()])
            .unwrap();
        let err = g
            .bisect_start(tip.as_bytes(), &[sha.as_bytes().to_vec()])
            .unwrap_err();
        assert!(
            err.contains("already in progress"),
            "our refusal, not git's: {err}"
        );
        g.bisect_reset().unwrap();
        assert_eq!(g.bisect_state(), None);
    }

    #[test]
    fn remotes_list_each_distinct_url_once() {
        let r = Scratch::new("ref-remotes-model");
        let a = Scratch::bare("ref-remotes-a");
        let b = Scratch::bare("ref-remotes-b");
        let url_a = format!("{}", a.0.display());
        let url_b = format!("{}", b.0.display());
        r.git(&["remote", "add", "origin", &url_a]);
        r.git(&["remote", "add", "upstream", &url_a]);
        // An explicit push address distinct from the fetch address rides
        // beside it; the default one, where fetch and push agree, shows once.
        r.git(&["remote", "set-url", "--add", "--push", "upstream", &url_b]);

        let got = r.open().remotes().unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0].name.as_bytes(), b"origin");
        assert_eq!(
            got[0].urls,
            vec![url_a.clone()],
            "same URL both directions, listed once"
        );
        assert_eq!(got[1].name.as_bytes(), b"upstream");
        assert_eq!(got[1].urls, vec![url_a, url_b]);
    }

    #[test]
    fn tags_resolve_to_the_commit_they_name_whichever_kind_they_are() {
        let r = Scratch::new("ref-tags");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);
        r.git(&["tag", "v1"]);
        r.git(&["tag", "-a", "v2", "-m", "release two"]);

        let got = r.open().tags().unwrap();
        let head = r.rev_parse("HEAD");
        assert_eq!(
            branch_names_of_tags(&got),
            vec![b"v1".as_slice(), b"v2".as_slice()],
            "git's own order, by refname"
        );
        let v1 = got.iter().find(|t| t.name.as_bytes() == b"v1").unwrap();
        let v2 = got.iter().find(|t| t.name.as_bytes() == b"v2").unwrap();
        assert_eq!(
            v1.commit, head,
            "lightweight: the object already is the commit"
        );
        assert_eq!(
            v2.commit, head,
            "annotated: peeled past the tag object git created for it"
        );
        assert!(!v1.annotated, "bare ref is lightweight");
        assert_eq!(v1.subject, None, "a lightweight tag carries no message");
        assert!(v2.annotated, "a -a tag stored a tag object");
        assert_eq!(
            v2.subject.as_deref(),
            Some("release two"),
            "the panel shows the subject, not the whole message"
        );
    }

    fn branch_names_of_tags(tags: &[Tag]) -> Vec<&[u8]> {
        tags.iter().map(|t| t.name.as_bytes()).collect()
    }

    #[test]
    fn reflog_entries_carry_selector_and_message_newest_first_up_to_the_limit() {
        let r = Scratch::new("ref-reflog");
        for i in 0..3 {
            r.write(&format!("f{i}.txt"), format!("{i}\n").as_bytes());
            r.git(&["add", "-A"]);
            r.git(&["commit", "-qm", &format!("number {i}")]);
        }

        let g = r.open();
        let all = g.reflog(5).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].selector, "HEAD@{0}");
        assert_eq!(all[2].selector, "HEAD@{2}");
        assert!(all[0].message.starts_with("commit:"), "{}", all[0].message);

        let log = g.log(1).unwrap();
        assert!(
            log[0].sha.starts_with(&all[0].commit),
            "the abbreviated sha abbreviates the full one"
        );

        assert_eq!(g.reflog(2).unwrap().len(), 2, "the limit bounds the answer");
        assert_eq!(g.reflog(0).unwrap(), vec![], "zero asks for none");
    }

    #[test]
    fn reflog_entries_carry_the_reflog_date_not_the_commit_date() {
        let r = Scratch::new("ref-reflog-time");
        r.write("f0.txt", b"0\n");
        r.git(&["add", "-A"]);
        // A commit dated in 2001: the reset below points HEAD at it now, so
        // the reset entry's reflog date is today while the commit's `%ct` is
        // that old stamp. Reading `%ct` would report 2001 either way.
        let out = r
            .cmd(&["commit".into(), "-qm".into(), "old".into()])
            .env("GIT_COMMITTER_DATE", "1000000000 +0000")
            .env("GIT_AUTHOR_DATE", "1000000000 +0000")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        r.write("f1.txt", b"1\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "new"]);
        r.git(&["reset", "--hard", "HEAD~1"]);

        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let g = r.open();
        let all = g.reflog(5).unwrap();
        let reset = &all[0];
        assert!(reset.message.starts_with("reset:"), "{}", reset.message);
        assert_eq!(reset.commit, g.log(1).unwrap()[0].sha[..reset.commit.len()]);
        let when = reset.time.expect("the reflog entry carries its date");
        let after = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(
            when >= before && when <= after,
            "the reset was recorded now ({before}..={after}), got {when}"
        );
        assert_ne!(when, 1_000_000_000, "the commit's old date was used");
        assert!(
            all.iter().all(|entry| entry.time.is_some()),
            "every entry got its own date: {all:?}"
        );
    }

    #[test]
    fn branch_records_parse_positionally_through_empty_fields() {
        // main has no upstream at all — two empty halves between NULs, kept
        // positional. gone has one whose ref left, so track answers by
        // itself. A warning line and a truncated tail are skipped whole,
        // never allowed to shift another record's fields.
        let raw = b"\
            refs/heads/main\0abc\0\0\0\0\0*\0\n\
            refs/heads/gone\0def\0refs/remotes/origin/main\0origin\0refs/heads/main\0[gone]\0 \0\n\
            warning: something git wanted to say\n\
            refs/heads/truncated\x00123";

        let got = parse_ref_tables(raw);
        assert_eq!(got.heads.len(), 2, "{got:?}");
        assert!(got.remotes.is_empty(), "nothing under refs/remotes");

        let main = &got.heads[0];
        assert_eq!(main.refname.as_bytes(), b"refs/heads/main");
        assert_eq!(main.commit, "abc");
        assert!(main.head);
        assert!(main.upstream.is_none());

        let gone = &got.heads[1];
        assert!(!gone.head, "a space marks not-HEAD, not a parse failure");
        let up = gone.upstream.as_ref().expect("all three atoms present");
        assert_eq!(up.tracking_ref.as_bytes(), b"refs/remotes/origin/main");
        assert_eq!(up.remote.as_bytes(), b"origin");
        assert_eq!(up.upstream_ref.as_bytes(), b"refs/heads/main");
        assert!(
            matches!(up.track, Track::Gone),
            "the one prose value parsed: it retires the counting process"
        );
    }

    #[test]
    fn the_two_namespaces_split_by_refname_and_the_remotes_keep_refname_order() {
        // One listing over both patterns, interleaved by the shared sort:
        // the refname prefix is what files a record into its half, and the
        // remote half — which arrives here in committerdate order, the sort
        // the local half needs — must still read in refname order, which is
        // what asking for `refs/remotes` alone would have said. The records
        // are fed in the order that sort puts them (`origin-x` commits more
        // recently than `origin`), and refname order puts `origin` first.
        let raw = b"\
            refs/heads/main\x00111\0\0\0\0\0*\0\n\
            refs/remotes/origin-x/baz\x00444\0\0\0\0\0 \0\n\
            refs/remotes/origin/foo\x00333\0\0\0\0\0 \0\n\
            refs/remotes/origin/HEAD\x00555\0\0\0\0\0 \0refs/remotes/origin/foo\n\
            refs/remotes/origin.bar\x00222\0\0\0\0\0 \0\n";

        let got = parse_ref_tables(raw);
        assert_eq!(got.heads.len(), 1, "{got:?}");
        let halves: Vec<(&[u8], &[u8])> = got
            .remotes
            .iter()
            .map(|r| (r.remote.as_bytes(), r.branch.as_bytes()))
            .collect();
        // `origin.bar` sits directly under the namespace with no branch
        // under it — nothing to name a remote and a branch from, dropped the
        // same way it always was; `origin/HEAD` is the alias, not a branch.
        assert_eq!(
            halves,
            vec![
                (b"origin".as_slice(), b"foo".as_slice()),
                (b"origin-x", b"baz")
            ],
            "refname order, whatever order the shared sort handed them in"
        );
        assert_eq!(got.remotes[0].commit, "333", "fields stay positional");
        assert_eq!(
            got.remote_heads,
            vec![(b"origin".to_vec(), b"foo".to_vec())],
            "the HEAD alias is not a branch, but it names the remote's trunk"
        );
    }

    #[test]
    fn worktree_porcelain_names_other_checkouts_and_skips_this_one_and_detached() {
        // Two linked worktrees plus the main one: only the linked ones are
        // named, the toplevel's own block is HEAD's checkout and never a
        // "taken" branch. A detached worktree carries no `branch` line and
        // is skipped by the same lookup that finds a named one. A non-HEADS
        // branch line (a worktree could in principle name another ref) is
        // not a local branch and is not claimed.
        let raw = b"\
            worktree /repo\n\
            HEAD 0123456789abcdef0123456789abcdef01234567\n\
            branch refs/heads/main\n\
            \n\
            worktree /elsewhere/one\n\
            HEAD 89abcdef0123456789abcdef0123456789abcdef\n\
            branch refs/heads/worktree-agent-one\n\
            \n\
            worktree /elsewhere/two\n\
            HEAD ccabcdef0123456789abcdef0123456789abcdef\n\
            bare\n\
            \n\
            worktree /elsewhere/three\n\
            HEAD ddabcdef0123456789abcdef0123456789abcdef\n\
            detached\n";
        let got = parse_worktree_branches(raw, Path::new("/repo"));
        assert_eq!(got, vec!["worktree-agent-one".to_string()]);
        // The toplevel under a different spelling of the same directory is
        // still the repository's own — the comparison is component-wise, so a
        // trailing slash excludes exactly the same block, nothing more.
        assert_eq!(
            parse_worktree_branches(raw, Path::new("/repo/")),
            vec!["worktree-agent-one".to_string()]
        );
    }

    #[test]
    fn stash_records_keep_messages_whatever_they_hold() {
        // Newlines survive inside a message because entries are NUL-framed,
        // not line-split; the trailing NUL leaves a ragged piece that is
        // skipped rather than read as an entry of its own.
        let raw = b"h1\0WIP multi\nline\0h2\0plain\0";
        let got = parse_stashes(raw);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].index, 0);
        assert_eq!(got[0].commit, "h1");
        assert_eq!(got[0].message, "WIP multi\nline");
        assert_eq!(got[1].index, 1);
        assert_eq!(got[1].message, "plain");
    }

    #[test]
    fn tag_records_peel_only_when_a_peel_arrived() {
        let raw = b"\
            refs/tags/v1\0\0aa11\0commit\0\n\
            refs/tags/v2\0bb22\0cc33\0tag\0release two\n";
        let got = parse_tags(raw);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].name.as_bytes(), b"v1");
        assert_eq!(got[0].commit, "aa11", "lightweight: object is commit");
        assert!(!got[0].annotated);
        assert_eq!(got[0].subject, None);
        assert_eq!(got[1].name.as_bytes(), b"v2");
        assert_eq!(got[1].commit, "bb22", "annotated: the peel wins");
        assert!(got[1].annotated);
        assert_eq!(got[1].subject.as_deref(), Some("release two"));
    }

    // ------------------------------------------------------------------ writes

    /// A backend that serves only its reads. The verb defaults exist so a
    /// partial implementation — a test fake, a gix port landed read by read —
    /// never has to stub what it does not do.
    struct ReadsOnly;

    impl Repo for ReadsOnly {
        fn log(&self, _: usize) -> Result<Vec<Commit>> {
            Ok(Vec::new())
        }
        fn pairs(&self, _: &str) -> Result<Vec<Pair>> {
            Ok(Vec::new())
        }
        fn status(&self) -> Result<Status> {
            Ok(Status::default())
        }
        fn describe(&self) -> String {
            "fake".into()
        }
    }

    #[test]
    fn a_backend_that_does_not_serve_writes_says_so_by_name() {
        assert_eq!(
            ReadsOnly.stage(b"x").unwrap_err(),
            "this repository does not serve staging"
        );
        assert_eq!(
            ReadsOnly.unstage(b"x").unwrap_err(),
            "this repository does not serve unstaging"
        );
        assert_eq!(
            ReadsOnly.discard(b"x").unwrap_err(),
            "this repository does not serve discarding"
        );
        assert_eq!(
            ReadsOnly.remove_untracked(b"x").unwrap_err(),
            "this repository does not serve untracked removal"
        );
        assert_eq!(
            ReadsOnly.ignore(b"x").unwrap_err(),
            "this repository does not serve ignoring"
        );
        // The bulk spellings default to their singulars, so a partial backend
        // that serves one path at a time still answers a stage-all — one
        // unserved word per path rather than per call.
        assert_eq!(
            ReadsOnly.stage_many(&[b"a", b"b"]).unwrap_err(),
            "this repository does not serve staging"
        );
        assert_eq!(
            ReadsOnly.unstage_many(&[b"a"]).unwrap_err(),
            "this repository does not serve unstaging"
        );
        assert_eq!(
            ReadsOnly.commit("hi").unwrap_err(),
            "this repository does not serve committing"
        );
        assert_eq!(
            ReadsOnly.stash_push(None).unwrap_err(),
            "this repository does not serve stashing"
        );
        assert_eq!(
            ReadsOnly.stash_apply(0).unwrap_err(),
            "this repository does not serve applying a stash"
        );
        assert_eq!(
            ReadsOnly.stash_pop(0).unwrap_err(),
            "this repository does not serve popping a stash"
        );
        assert_eq!(
            ReadsOnly.stash_drop(0).unwrap_err(),
            "this repository does not serve dropping a stash"
        );
        // The scoped push and the identity-addressed trio borrow their
        // singulars' words: a backend that serves no stashing serves no
        // *kind* of stashing either, and there is nothing new to say.
        assert_eq!(
            ReadsOnly
                .stash_push_scoped(None, &StashScope::Staged)
                .unwrap_err(),
            "this repository does not serve stashing"
        );
        let id = StashId {
            index: 0,
            commit: "abc".into(),
        };
        assert_eq!(
            ReadsOnly.stash_apply_id(&id).unwrap_err(),
            "this repository does not serve applying a stash"
        );
        assert_eq!(
            ReadsOnly.stash_pop_id(&id).unwrap_err(),
            "this repository does not serve popping a stash"
        );
        assert_eq!(
            ReadsOnly.stash_drop_id(&id).unwrap_err(),
            "this repository does not serve dropping a stash"
        );
        assert_eq!(
            ReadsOnly.stash_rename(&id, "new").unwrap_err(),
            "this repository does not serve renaming a stash"
        );
        assert_eq!(
            ReadsOnly.stash_branch(&id, b"side").unwrap_err(),
            "this repository does not serve a branch from a stash"
        );
    }

    #[test]
    fn a_staged_scope_over_a_path_changed_on_both_sides_says_what_it_left() {
        // Git's own limit, and worth a test because the failure is not clean:
        // `--staged` writes the entry and *then* tries to take the change
        // back out of the index, which for a path changed on both sides is a
        // reversal it cannot perform. It exits nonzero with the entry
        // already recorded. Nothing here drops that entry — a stash git just
        // made is not ours to destroy behind somebody's back — so the
        // refusal says both halves and the reader decides.
        let r = Scratch::new("stash-staged-both-sides");
        r.write("f.txt", b"one\n");
        r.git(&["add", "."]);
        r.git(&["commit", "-qm", "base"]);
        r.write("f.txt", b"one\nstaged\n");
        r.git(&["add", "f.txt"]);
        r.write("f.txt", b"one\nstaged\nunstaged\n");
        let g = r.open();

        let said = g
            .stash_push_scoped(Some("index only"), &StashScope::Staged)
            .expect_err("git cannot lift the staged side out alone");
        assert!(
            said.contains("the entry was recorded")
                && said.contains("index and working tree are untouched"),
            "{said}"
        );
        // Both halves are true: the entry is there, and every byte of the
        // working tree and the index survived.
        assert_eq!(g.stashes().unwrap().len(), 1);
        assert_eq!(
            std::fs::read(r.0.join("f.txt")).unwrap(),
            b"one\nstaged\nunstaged\n"
        );
        assert_eq!(
            sides(&g),
            (
                vec!["f.txt".to_string()],
                vec!["f.txt".to_string()],
                Vec::<String>::new()
            )
        );
    }

    #[test]
    fn staging_an_untracked_file_records_it_in_the_index() {
        // The case `git diff` cannot see and the status pass exists for: a
        // brand-new file stages like anything else, because `add` is git's one
        // word for "the index should hold this".
        let r = Scratch::new("stage-untracked");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("new.txt", b"brand new\n");

        let g = r.open();
        assert_eq!(g.status().unwrap().untracked.len(), 1);
        g.stage(b"new.txt").expect("stages");
        let s = g.status().unwrap();
        assert!(s.untracked.is_empty(), "{s:?}");
        assert_eq!(s.staged.len(), 1);
        assert_eq!(s.staged[0].change, Change::Added);
        assert_eq!(s.staged[0].path.as_bytes(), b"new.txt");
    }

    #[test]
    fn staging_addresses_the_path_by_its_bytes() {
        // Spaces plus a Latin-1 byte: the shapes an argv-joined or decoded
        // path would mangle.
        let r = Scratch::new("stage-raw");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        if !r.plant_raw(b"has space \xe9.txt", b"bytes\n") {
            return; // this volume validates UTF-8; see the untracked read test
        }

        let g = r.open();
        g.stage(b"has space \xe9.txt").expect("stages");
        let s = g.status().unwrap();
        assert_eq!(s.staged.len(), 1);
        assert_eq!(
            s.staged[0].path.as_bytes(),
            b"has space \xe9.txt".as_slice(),
            "the index holds the exact name"
        );
        assert!(s.untracked.is_empty());
    }

    #[test]
    fn unstaging_puts_each_change_back_where_it_came_from() {
        let r = Scratch::new("unstage-back");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        let g = r.open();
        // A modification returns to the working tree's list...
        r.write("f.txt", b"two\n");
        g.stage(b"f.txt").unwrap();
        g.unstage(b"f.txt").expect("unstages");
        let s = g.status().unwrap();
        assert!(s.staged.is_empty());
        assert_eq!(s.unstaged.len(), 1);
        assert!(!s.unstaged[0].submodule.modified, "untouched by the verb");

        // ...and a fresh file returns to untracked, not nowhere.
        r.write("loose.md", b"notes\n");
        g.stage(b"loose.md").unwrap();
        g.unstage(b"loose.md").expect("unstages");
        let s = g.status().unwrap();
        assert!(s.staged.is_empty());
        assert_eq!(
            s.untracked
                .iter()
                .map(|e| e.path.to_string())
                .collect::<Vec<_>>(),
            vec!["loose.md"]
        );
    }

    #[test]
    fn unstaging_nothing_is_a_quiet_no_op() {
        // git answers an unmatched pathspec with success, not an error — and
        // idempotent is the honest answer to "make sure this is unstaged",
        // which is what a toggle key ends up asking twice.
        let r = Scratch::new("unstage-noop");
        r.write("f.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let g = r.open();
        g.unstage(b"never-seen.txt")
            .expect("no-op on nothing staged");
        g.unstage(b"f.txt").expect("no-op on a clean tracked file");
    }

    #[test]
    fn unstaging_works_on_an_unborn_branch() {
        // Every fresh repository: HEAD names a branch with no commit under it,
        // and the file just staged has to come back out anyway.
        let r = Scratch::new("unstage-unborn");
        r.write("first.txt", b"x\n");
        let g = r.open();
        match g.head().unwrap() {
            HeadState::Branch { commit: None, .. } => {}
            other => panic!("expected unborn, got {other:?}"),
        }
        g.stage(b"first.txt").unwrap();
        g.unstage(b"first.txt").expect("unstages without a HEAD");
        let s = g.status().unwrap();
        assert!(s.staged.is_empty());
        assert_eq!(
            s.untracked
                .iter()
                .map(|e| e.path.to_string())
                .collect::<Vec<_>>(),
            vec!["first.txt"]
        );
    }

    #[test]
    fn discarding_a_modified_file_restores_what_the_index_holds() {
        let r = Scratch::new("discard-modified");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", b"ruined\n");

        let g = r.open();
        assert_eq!(g.status().unwrap().unstaged.len(), 1);
        g.discard(b"f.txt").expect("discards");
        let s = g.status().unwrap();
        assert!(s.is_empty(), "the working tree came back clean: {s:?}");
        assert_eq!(std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(), b"one\n");
    }

    #[test]
    fn a_staged_version_survives_a_discard_of_the_worktree_side() {
        // The line `checkout --` draws: index against worktree. Edited,
        // staged, edited again — discarding takes the second edit only, and
        // the first stays in the index exactly as stage left it.
        let r = Scratch::new("discard-staged");
        r.write("f.txt", b"original\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", b"staged version\n");
        r.git(&["add", "f.txt"]);
        r.write("f.txt", b"staged version\nand more\n");

        let g = r.open();
        g.discard(b"f.txt").expect("discards");
        let s = g.status().unwrap();
        assert!(s.unstaged.is_empty(), "{s:?}");
        assert_eq!(s.staged.len(), 1, "the index kept its copy");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"staged version\n",
            "the worktree went back to the index, not to HEAD"
        );
    }

    #[test]
    fn discarding_addresses_the_path_by_its_bytes() {
        // Spaces plus a Latin-1 byte, modified then discarded through the
        // exact name status reported — the same discipline staging keeps.
        let r = Scratch::new("discard-raw");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        if !r.plant_raw(b"has space \xe9.txt", b"before\n") {
            return; // this volume validates UTF-8; see the staging read test
        }
        // Tracked on purpose: `discard` is `checkout --`, and checkout restores
        // what the index holds. An untracked name is `remove_untracked`'s
        // caller's decision — a different destruction with no undo.
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "latin-1"]);

        let g = r.open();
        r.plant_raw(b"has space \xe9.txt", b"after\n");
        g.discard(b"has space \xe9.txt").expect("discards");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"has space \xe9.txt")).unwrap(),
            b"before\n",
            "restored by the real bytes, not a decoded near-miss"
        );
    }

    #[test]
    fn an_untracked_file_is_deleted_by_its_own_verb() {
        // Discard's other mechanics: nothing to check out, so the file just
        // stops existing — off the disk and out of status with one call.
        let r = Scratch::new("discard-untracked");

        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("notes.md", b"draft\n");

        let g = r.open();
        assert_eq!(g.status().unwrap().untracked.len(), 1);
        g.remove_untracked(b"notes.md").expect("deletes");
        let s = g.status().unwrap();
        assert!(s.is_empty(), "{s:?}");
        assert!(!join_raw(&r.0, b"notes.md").exists());
    }

    /// The HEAD→worktree diff of `path`, through the same free function
    /// acquisition uses — so a synthesized patch is tested against exactly
    /// the shape the view would hand over, hunks and all.
    fn diff_files(g: &Handle) -> Vec<gitten_core::FileDiff> {
        let differs = gitten_core::differ::Differs::builtin();
        crate::diff(g.as_ref(), "", &differs, &Default::default()).expect("diffs")
    }

    #[test]
    fn staging_a_synthesized_hunk_lands_exactly_its_lines_in_the_index() {
        // Sixteen lines, two edits six-plus lines apart: two hunks under the
        // default context. Everything here runs against REAL git apply — the
        // synthesis golden tests in core prove the bytes; these prove the
        // bytes are the ones git accepts and aims correctly.
        let r = Scratch::new("hunk-stage");
        let base: String = (1..=16).map(|i| format!("line-{i:02}\n")).collect();
        r.write("f.txt", base.as_bytes());
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let edited = base
            .replace("line-02\n", "EDIT-TWO\n")
            .replace("line-14\n", "EDIT-FOURTEEN\n");
        r.write("f.txt", edited.as_bytes());

        let g = r.open();
        let files = diff_files(&g);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].hunks.len(), 2, "the fixture holds two hunks");

        // Stage the first hunk alone.
        let patch = gitten_core::patch::emit(&files[0].path, &[&files[0].hunks[0]]);
        assert!(!patch.is_empty());
        g.stage_patch(&patch)
            .expect("git apply --cached takes the hunk");

        // The index holds edit one only; the worktree still holds both —
        // which is exactly what makes status say MM.
        let porcelain = || -> String {
            String::from_utf8_lossy(
                &r.cmd(&["status".into(), "--porcelain".into()])
                    .output()
                    .expect("status")
                    .stdout,
            )
            .into_owned()
        };
        assert_eq!(
            porcelain(),
            "MM f.txt\n",
            "staged AND unstaged entries for one file"
        );
        let indexed = r
            .cmd(&["show".into(), ":f.txt".into()])
            .output()
            .expect("cat-file");
        assert!(indexed.status.success());
        let indexed = String::from_utf8_lossy(&indexed.stdout).into_owned();
        assert!(indexed.contains("EDIT-TWO\n"), "hunk one is in");
        assert!(indexed.contains("line-14\n"), "hunk two is not");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            edited.as_bytes(),
            "the working tree was never touched by --cached"
        );

        // And running it backwards puts the index back where it was — the
        // unstage direction of the same text.
        g.unstage_patch(&patch).expect("reverses cleanly");
        assert_eq!(porcelain(), " M f.txt\n", "back to unstaged-only");
        let indexed = String::from_utf8_lossy(
            &r.cmd(&["rev-parse".into(), ":f.txt".into()])
                .output()
                .expect("rev-parse :f.txt")
                .stdout,
        )
        .into_owned();
        let head = String::from_utf8_lossy(
            &r.cmd(&["rev-parse".into(), "HEAD:f.txt".into()])
                .output()
                .expect("rev-parse HEAD:f.txt")
                .stdout,
        )
        .into_owned();
        assert_eq!(
            indexed.trim(),
            head.trim(),
            "unstaging restored the index to HEAD exactly"
        );
    }

    #[test]
    fn discarding_a_synthesized_hunk_takes_only_its_lines_from_the_worktree() {
        let r = Scratch::new("hunk-discard");
        let base: String = (1..=16).map(|i| format!("line-{i:02}\n")).collect();
        r.write("f.txt", base.as_bytes());
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let edited = base
            .replace("line-02\n", "EDIT-TWO\n")
            .replace("line-14\n", "EDIT-FOURTEEN\n");
        r.write("f.txt", edited.as_bytes());

        let g = r.open();
        let files = diff_files(&g);
        let patch = gitten_core::patch::emit(&files[0].path, &[&files[0].hunks[1]]);

        // DESTRUCTIVE in the view; here it simply runs.
        g.discard_patch(&patch).expect("reverses onto the worktree");

        let now = String::from_utf8(std::fs::read(join_raw(&r.0, b"f.txt")).unwrap()).unwrap();
        assert!(now.contains("line-14\n"), "hunk two's line came back");
        assert!(
            now.contains("EDIT-TWO\n"),
            "hunk one's edit survives — discard aimed at one hunk"
        );
        let porcelain = String::from_utf8_lossy(
            &r.cmd(&["status".into(), "--porcelain".into()])
                .output()
                .expect("status")
                .stdout,
        )
        .into_owned();
        assert_eq!(porcelain, " M f.txt\n", "nothing staged by discarding");
    }

    #[test]
    fn a_drifted_index_refuses_the_patch_in_gits_own_words() {
        // Stage hunk one, then try to stage it again: the lines the patch
        // removes are no longer in the index, and git says so. That sentence
        // — not a paraphrase — is what the error band owes the reader.
        let r = Scratch::new("hunk-drift");
        let base: String = (1..=16).map(|i| format!("line-{i:02}\n")).collect();
        r.write("f.txt", base.as_bytes());
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", base.replace("line-02\n", "EDIT-TWO\n").as_bytes());

        let g = r.open();
        let files = diff_files(&g);
        let patch = gitten_core::patch::emit(&files[0].path, &[&files[0].hunks[0]]);
        g.stage_patch(&patch).expect("first apply lands");

        let err = g.stage_patch(&patch).expect_err("second apply refuses");
        assert!(
            err.contains("patch failed") || err.contains("does not apply"),
            "{err}"
        );
    }

    // --------------------------------------------------- partial staging
    //
    // The acceptance bar the plan sets for W3: real scratch repositories,
    // exact HEAD/index/worktree bytes after stage/unstage/discard of a
    // subset of ONE replacement hunk, and the untouched changes untouched.
    // Everything here runs the pipeline the verb runs — per-side pair,
    // `diff_pairs`, `line_window`, `emit_with`, `git apply` — and nothing
    // inspects a git argument that was not also executed.

    /// HEAD=A, index=B, worktree=C, all inside one replacement hunk's
    /// reach: B stages `STAGED ONE`, C additionally changes the next line
    /// to `WORKTREE TWO`. The shape every partial-stage bug hides in.
    fn mixed_repo(name: &str) -> (Scratch, Handle) {
        let r = Scratch::new(name);
        r.write("f.txt", b"alpha\nkeep one\nkeep two\nkeep three\nomega\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        // B: staged. C: staged change plus an unstaged one.
        r.write("f.txt", b"alpha\nSTAGED ONE\nkeep two\nkeep three\nomega\n");
        r.git(&["add", "f.txt"]);
        r.write(
            "f.txt",
            b"alpha\nSTAGED ONE\nWORKTREE TWO\nkeep three\nomega\n",
        );
        let g = r.open();
        (r, g)
    }

    /// The one path's per-side pair, diffed through the pipeline the view
    /// and the verb share.
    fn side_files(g: &Handle, unstaged: bool, path: &[u8]) -> Vec<gitten_core::FileDiff> {
        let differs = gitten_core::differ::Differs::builtin();
        let pair = if unstaged {
            g.pairs_unstaged(Some(path))
                .expect("the unstaged side reads")
                .pop()
                .expect("a change is there")
        } else {
            g.pairs_staged(Some(path))
                .expect("the staged side reads")
                .pop()
                .expect("a change is there")
        };
        crate::diff_pairs(&[pair], &differs, &Default::default())
    }

    fn bytes_of(r: &Scratch, rev: &str) -> Vec<u8> {
        let out = r
            .cmd(&["show".into(), format!("{rev}:f.txt").into()])
            .output()
            .expect("git show runs");
        assert!(
            out.status.success(),
            "show {rev}:f.txt: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    fn porcelain_of(r: &Scratch) -> String {
        String::from_utf8_lossy(
            &r.cmd(&["status".into(), "--porcelain".into()])
                .output()
                .expect("status")
                .stdout,
        )
        .into_owned()
    }

    #[test]
    fn staging_a_subset_of_one_replacement_hunk_moves_exactly_the_chosen_lines() {
        let (r, g) = mixed_repo("partial-stage-lines");
        let files = side_files(&g, true, b"f.txt");
        assert_eq!(files.len(), 1, "one file's unstaged side");
        let hunk = &files[0].hunks[0];
        // The hunk is one replacement: `-keep two` paired with
        // `+WORKTREE TWO`, context around both.
        let plus = hunk
            .lines
            .iter()
            .position(|l| l.kind == gitten_core::LineKind::Added)
            .expect("an addition to select");
        // Stage the ADDITION alone. The index gains the new line; the
        // removal was not chosen, so the old line stays in the index and
        // remains the unstaged half.
        let window = gitten_core::patch::line_window(
            hunk,
            plus,
            plus,
            gitten_core::patch::Unselected::KeepRemovals,
        )
        .expect("a changed line");
        let sides = gitten_core::patch::Sides {
            old_lines: 5,
            old_final_newline: true,
            new_lines: 5,
            new_final_newline: true,
        };
        let patch = gitten_core::patch::emit_with("f.txt", &[&window], &sides)
            .expect("the sides agree about their final newline");
        assert!(!patch.is_empty());
        g.stage_patch(&patch).expect("the subset stages");

        let index = bytes_of(&r, "");
        assert_eq!(
            String::from_utf8(index).unwrap(),
            "alpha\nSTAGED ONE\nkeep two\nWORKTREE TWO\nkeep three\nomega\n",
            "the chosen line is in the index, the unchosen removal is still there"
        );
        assert_eq!(
            porcelain_of(&r),
            "MM f.txt\n",
            "the removal remains unstaged"
        );
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"alpha\nSTAGED ONE\nWORKTREE TWO\nkeep three\nomega\n",
            "the worktree was never touched by --cached"
        );

        // Now stage the removal too. The index has moved — the first apply
        // saw to that — so the verb's contract is followed here as well:
        // the side is re-read, and the selection matched against what git
        // holds now, not against the hunk the first patch came from.
        let files = side_files(&g, true, b"f.txt");
        let hunk = &files[0].hunks[0];
        let minus = hunk
            .lines
            .iter()
            .position(|l| l.kind == gitten_core::LineKind::Removed)
            .expect("the removal is now the whole unstaged change");
        let window = gitten_core::patch::line_window(
            hunk,
            minus,
            minus,
            gitten_core::patch::Unselected::KeepRemovals,
        )
        .expect("a changed line");
        let patch = gitten_core::patch::emit_with("f.txt", &[&window], &sides)
            .expect("the sides agree about their final newline");
        g.stage_patch(&patch).expect("the removal stages");
        let index = bytes_of(&r, "");
        assert_eq!(
            String::from_utf8_lossy(&index),
            "alpha\nSTAGED ONE\nWORKTREE TWO\nkeep three\nomega\n",
            "staging the rest of the hunk completes it"
        );
        assert_eq!(porcelain_of(&r), "M  f.txt\n", "fully staged");
        let head = bytes_of(&r, "HEAD");
        assert_ne!(index, head, "HEAD holds A, untouched by any of this");
    }

    #[test]
    fn an_unstage_patch_is_built_from_the_staged_side_and_takes_exactly_its_lines() {
        let (r, g) = mixed_repo("partial-unstage");
        let files = side_files(&g, false, b"f.txt");
        let hunk = &files[0].hunks[0];
        let plus = hunk
            .lines
            .iter()
            .position(|l| l.kind == gitten_core::LineKind::Added)
            .expect("the staged addition");
        // An unstage is a reverse verb: the window keeps the unchosen
        // additions and drops the unchosen removals — unstaging the
        // addition alone leaves the removal staged, and neither half of
        // the pair in the index.
        let window = gitten_core::patch::line_window(
            hunk,
            plus,
            plus,
            gitten_core::patch::Unselected::KeepAdditions,
        )
        .expect("a changed line");
        let sides = gitten_core::patch::Sides {
            old_lines: 5,
            old_final_newline: true,
            new_lines: 5,
            new_final_newline: true,
        };
        let patch = gitten_core::patch::emit_with("f.txt", &[&window], &sides)
            .expect("the sides agree about their final newline");
        g.unstage_patch(&patch).expect("the subset unstages");

        let index = bytes_of(&r, "");
        assert_eq!(
            String::from_utf8_lossy(&index),
            "alpha\nkeep two\nkeep three\nomega\n",
            "the addition left, the removal still staged"
        );
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"alpha\nSTAGED ONE\nWORKTREE TWO\nkeep three\nomega\n",
            "the worktree was never touched"
        );
        assert_eq!(porcelain_of(&r), "MM f.txt\n", "still work on both sides");
    }

    #[test]
    fn a_discard_patch_takes_exactly_the_unstaged_lines_from_the_worktree() {
        let (r, g) = mixed_repo("partial-discard");
        let files = side_files(&g, true, b"f.txt");
        let hunk = &files[0].hunks[0];
        let plus = hunk
            .lines
            .iter()
            .position(|l| l.kind == gitten_core::LineKind::Added)
            .expect("the unstaged addition");
        // A discard's window keeps the unchosen additions — the worktree
        // they live in is what `--reverse` matches against.
        let window = gitten_core::patch::line_window(
            hunk,
            plus,
            plus,
            gitten_core::patch::Unselected::KeepAdditions,
        )
        .expect("a changed line");
        let sides = gitten_core::patch::Sides {
            old_lines: 5,
            old_final_newline: true,
            new_lines: 5,
            new_final_newline: true,
        };
        let patch = gitten_core::patch::emit_with("f.txt", &[&window], &sides)
            .expect("the sides agree about their final newline");
        // DESTRUCTIVE in the view; here it simply runs.
        g.discard_patch(&patch).expect("reverses onto the worktree");

        // The worktree loses exactly the addition — keep two was never in
        // it to come back, and the discard does not pretend otherwise.
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"alpha\nSTAGED ONE\nkeep three\nomega\n",
            "the addition is gone, the worktree otherwise untouched"
        );
        let index = bytes_of(&r, "");
        assert_eq!(
            String::from_utf8(index).unwrap(),
            "alpha\nSTAGED ONE\nkeep two\nkeep three\nomega\n",
            "the index was never touched by a discard"
        );
        assert_eq!(
            porcelain_of(&r),
            "MM f.txt\n",
            "staged work survives, and the worktree differs from the index again"
        );
    }

    #[test]
    fn a_blob_pair_reads_both_sides_of_a_binary_file_under_a_cap() {
        use gitten_core::blob::{Kind, Side};
        // A real PNG header and a payload with a NUL in it, so the pair is a
        // binary one to every other read in this file too.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0u8; 64]);
        png.extend_from_slice(b"IDAT");

        let r = Scratch::new("blob-pair");
        r.write("pic.png", &png);
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let g = r.open();

        // Nothing has moved, so there is nothing to draw — and that is an
        // empty pair rather than an error: the same answer the line-shaped
        // read gives by returning no pairs at all.
        let unchanged = g
            .blob_pair(
                &DiffSource::Unstaged {
                    path: "pic.png".into(),
                },
                b"pic.png",
                1 << 20,
            )
            .expect("an unchanged file is not a failure");
        assert!(unchanged.is_empty(), "nothing changed, nothing to show");

        // An edit on disk: the old side is the index's blob, under its own
        // object id, and the new side is the working tree's, which has no OID
        // to be keyed by and is keyed by what it holds instead.
        let mut edited = png.clone();
        edited.extend_from_slice(b"more");
        r.write("pic.png", &edited);
        let pair = g
            .blob_pair(
                &DiffSource::Unstaged {
                    path: "pic.png".into(),
                },
                b"pic.png",
                1 << 20,
            )
            .expect("an unstaged pair");
        let old = pair.old.blob().expect("the index's bytes");
        let new = pair.new.blob().expect("the working tree's bytes");
        assert_eq!(old.bytes.as_ref(), png.as_slice());
        assert_eq!(new.bytes.as_ref(), edited.as_slice());
        assert_eq!(old.kind, Kind::Png);
        assert_eq!(new.kind, Kind::Png);
        assert!(old.oid.is_some(), "git named the index's blob");
        assert_eq!(new.oid, None, "the working tree has no object id");
        assert_eq!(
            old.key(),
            format!("blob-{}", old.oid.clone().unwrap()),
            "an object-database side is keyed by its own identity"
        );
        assert!(
            new.key().starts_with("content-"),
            "and a disk side by its content: {}",
            new.key()
        );

        // Staged: `HEAD`'s blob against the index's, and this time both sides
        // are names git gave.
        r.git(&["add", "pic.png"]);
        let pair = g
            .blob_pair(
                &DiffSource::Staged {
                    path: "pic.png".into(),
                },
                b"pic.png",
                1 << 20,
            )
            .expect("a staged pair");
        assert_eq!(
            pair.old.blob().expect("HEAD's bytes").bytes.as_ref(),
            png.as_slice()
        );
        assert_eq!(
            pair.new.blob().expect("the index's bytes").bytes.as_ref(),
            edited.as_slice()
        );
        assert!(pair.new.blob().expect("bytes").oid.is_some());

        // The cap is spent before any body is read: the side comes back with
        // the size git reported, and *not* as a missing side — and the other
        // side of the same pair still arrives, because a refusal is per side.
        let mut grown = edited.clone();
        grown.extend_from_slice(&[b'x'; 200]);
        r.write("pic.png", &grown);
        let pair = g
            .blob_pair(
                &DiffSource::Unstaged {
                    path: "pic.png".into(),
                },
                b"pic.png",
                128,
            )
            .expect("a refused side is still an answer");
        match &pair.new {
            Side::TooBig { size, .. } => assert_eq!(*size, grown.len() as u64),
            other => panic!("expected a refusal with a size, got {other:?}"),
        }
        assert!(
            pair.old.blob().is_some(),
            "one side over the limit does not refuse the other"
        );

        // An untracked file is a new side with nothing opposite it, read off
        // disk — and a file that is not there is absent, not an error.
        r.write("loose.png", &png);
        let pair = g
            .blob_pair(
                &DiffSource::Untracked {
                    path: "loose.png".into(),
                },
                b"loose.png",
                1 << 20,
            )
            .expect("an untracked read");
        assert!(pair.old.is_absent());
        assert_eq!(
            pair.new.blob().expect("bytes").bytes.as_ref(),
            png.as_slice()
        );
        let gone = g
            .blob_pair(
                &DiffSource::Untracked {
                    path: "nope.png".into(),
                },
                b"nope.png",
                1 << 20,
            )
            .expect("a missing file is not an error");
        assert!(gone.is_empty(), "nothing to show is nothing to show");
    }

    /// A revision-named source's sides are that revision's — the same read
    /// the line-shaped pairs make — and never the worktree the file may have
    /// moved on to. A commit, a bare revspec, a range and a stash each get
    /// their own two ends; the empty revspec is `HEAD` → worktree and is the
    /// only one of them whose new side lives on disk.
    #[test]
    fn a_blob_pair_names_the_sides_its_source_names() {
        let mut v1 = b"\x89PNG\r\n\x1a\n".to_vec();
        v1.extend_from_slice(b"one");
        let mut v2 = b"\x89PNG\r\n\x1a\n".to_vec();
        v2.extend_from_slice(b"two");
        let mut v3 = b"\x89PNG\r\n\x1a\n".to_vec();
        v3.extend_from_slice(b"three");

        let r = Scratch::new("blob-revs");
        r.write("pic.png", &v1);
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);
        r.write("pic.png", &v2);
        r.git(&["commit", "-qam", "two"]);
        let sha = r.rev_parse("HEAD");
        // And then the worktree moves on — which is the whole point: a
        // commit's new side is the commit's, not whatever is on disk now.
        r.write("pic.png", &v3);
        let g = r.open();

        for source in [
            DiffSource::Commit { sha: sha.clone() },
            DiffSource::Revspec { arg: sha.clone() },
            DiffSource::Revspec {
                arg: "HEAD~1..HEAD".to_string(),
            },
        ] {
            let pair = g
                .blob_pair(&source, b"pic.png", 1 << 20)
                .expect("a revision pair");
            assert_eq!(
                pair.old.blob().expect("the parent's bytes").bytes.as_ref(),
                v1.as_slice(),
                "{source:?}: the old side is the commit's parent"
            );
            assert_eq!(
                pair.new.blob().expect("the commit's bytes").bytes.as_ref(),
                v2.as_slice(),
                "{source:?}: the new side is the commit, not the worktree"
            );
        }

        // The empty revspec — the aggregate "uncommitted work" read — is
        // HEAD → worktree: v2 against the v3 that is on disk now.
        let pair = g
            .blob_pair(
                &DiffSource::Revspec { arg: String::new() },
                b"pic.png",
                1 << 20,
            )
            .expect("the aggregate read");
        assert_eq!(
            pair.old.blob().expect("HEAD's bytes").bytes.as_ref(),
            v2.as_slice()
        );
        assert_eq!(
            pair.new
                .blob()
                .expect("the worktree's bytes")
                .bytes
                .as_ref(),
            v3.as_slice()
        );

        // A stash is a commit like any other to this read: its sides are
        // first-parent → stash, the same way the line-shaped `pairs` answers
        // it.
        r.git(&["add", "pic.png"]);
        r.git(&["stash", "push", "-qm", "parked"]);
        let commit = r.rev_parse("refs/stash");
        let pair = g
            .blob_pair(
                &DiffSource::Stash {
                    index: 0,
                    commit: commit.clone(),
                },
                b"pic.png",
                1 << 20,
            )
            .expect("a stash pair");
        assert_eq!(
            pair.old.blob().expect("the base's bytes").bytes.as_ref(),
            v2.as_slice(),
            "the stash's old side is the commit it was taken on"
        );
        assert_eq!(
            pair.new.blob().expect("the stash's bytes").bytes.as_ref(),
            v3.as_slice(),
            "the stash's new side is what it parked"
        );
    }

    /// A worktree side is a regular file or it is nothing: a symlink to a
    /// device reports a length of 0 and a read that never ends, a fifo's read
    /// never starts — either hangs the one job thread every later write
    /// shares. A link to an ordinary file still reads the file it names.
    #[test]
    fn a_worktree_side_is_a_file_or_nothing() {
        let r = Scratch::new("blob-device");
        let g = r.open();

        std::os::unix::fs::symlink("/dev/null", r.0.join("hole")).expect("a symlink");
        let pair = g
            .blob_pair(
                &DiffSource::Untracked {
                    path: "hole".into(),
                },
                b"hole",
                1 << 20,
            )
            .expect("a refused side is still an answer");
        assert!(pair.new.is_absent(), "a device is not a blob to read");

        let mut fifo = Command::new("mkfifo");
        assert!(
            fifo.arg(r.0.join("pipe"))
                .status()
                .expect("mkfifo runs")
                .success(),
            "mkfifo"
        );
        let pair = g
            .blob_pair(
                &DiffSource::Untracked {
                    path: "pipe".into(),
                },
                b"pipe",
                1 << 20,
            )
            .expect("a refused side is still an answer");
        assert!(pair.new.is_absent(), "a fifo is not a blob to read");

        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(b"real");
        r.write("real.png", &png);
        std::os::unix::fs::symlink("real.png", r.0.join("link.png")).expect("a symlink");
        let pair = g
            .blob_pair(
                &DiffSource::Untracked {
                    path: "link.png".into(),
                },
                b"link.png",
                1 << 20,
            )
            .expect("a link to a file is the file");
        assert_eq!(
            pair.new.blob().expect("the file's bytes").bytes.as_ref(),
            png.as_slice(),
            "a symlink to a file still shows the file"
        );
    }

    #[test]
    fn a_patch_against_content_without_a_final_newline_carries_the_marker_and_applies() {
        // The acquisition-level gap `emit` documented for years: content
        // that does not end in a newline produced a patch `git apply`
        // refuses. With the sides' final-line facts, the marker is written
        // the way git writes it and the patch applies.
        let r = Scratch::new("partial-no-newline");
        r.write("f.txt", b"alpha\nend");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let g = r.open();

        // The unsayable shape first: an addition after a final line that
        // has no newline — the old side's last line becomes the new side's
        // middle, and no partial patch can say both at once.
        r.write("f.txt", b"alpha\nend\nappended");
        let files = side_files(&g, true, b"f.txt");
        let pair_old = g.pairs_unstaged(Some(b"f.txt")).unwrap().pop().unwrap();
        let err = gitten_core::patch::emit_with(
            "f.txt",
            &[&files[0].hunks[0]],
            &gitten_core::patch::Sides {
                old_lines: pair_old.old.len(),
                old_final_newline: pair_old.old_final_newline,
                new_lines: pair_old.new.len(),
                new_final_newline: pair_old.new_final_newline,
            },
        )
        .expect_err("the disagreement refuses");
        assert!(
            err.contains("final newline"),
            "the refusal names the shape: {err}"
        );

        // The sayable shape: a modified final line both sides end on, the
        // marker riding each side's own last line.
        r.write("f.txt", b"alpha\nEND");
        let files = side_files(&g, true, b"f.txt");
        let pair_old = g.pairs_unstaged(Some(b"f.txt")).unwrap().pop().unwrap();
        assert!(
            !pair_old.old_final_newline && !pair_old.new_final_newline,
            "both sides end without the newline"
        );
        let hunk = &files[0].hunks[0];
        let patch = gitten_core::patch::emit_with(
            "f.txt",
            &[hunk],
            &gitten_core::patch::Sides {
                old_lines: pair_old.old.len(),
                old_final_newline: pair_old.old_final_newline,
                new_lines: pair_old.new.len(),
                new_final_newline: pair_old.new_final_newline,
            },
        )
        .expect("the agreeing sides say their patch");
        let text = String::from_utf8(patch.clone()).unwrap();
        assert!(
            text.contains("-end\n\\ No newline at end of file\n"),
            "the marker rides the removal: {text}"
        );
        assert!(
            text.contains("+END\n\\ No newline at end of file\n"),
            "and the addition: {text}"
        );
        g.stage_patch(&patch).expect("the marked patch applies");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"alpha\nEND",
            "the worktree bytes, reproduced exactly in the index"
        );
        let index = bytes_of(&r, "");
        assert_eq!(index, b"alpha\nEND");

        // The removal direction: taking the no-newline final line away.
        r.git(&["reset", "-q", "HEAD", "--"]);
        r.write("f.txt", b"alpha\n");
        let files = side_files(&g, true, b"f.txt");
        let pair_old = g.pairs_unstaged(Some(b"f.txt")).unwrap().pop().unwrap();
        assert!(
            !pair_old.old_final_newline,
            "the old side's last line is the one without the newline"
        );
        let hunk = &files[0].hunks[0];
        let patch = gitten_core::patch::emit_with(
            "f.txt",
            &[hunk],
            &gitten_core::patch::Sides {
                old_lines: pair_old.old.len(),
                old_final_newline: pair_old.old_final_newline,
                new_lines: pair_old.new.len(),
                new_final_newline: pair_old.new_final_newline,
            },
        )
        .expect("the removal direction says its marker");
        let text = String::from_utf8(patch.clone()).unwrap();
        assert!(
            text.contains("-end\n\\ No newline at end of file\n"),
            "the marker rides the removal: {text}"
        );
        g.discard_patch(&patch).expect("reverses cleanly");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"alpha\nend",
            "discarding the removal restores the line, marker and all"
        );
    }

    #[test]
    fn the_revalidation_reads_answer_the_index_and_head_byte_exactly() {
        // index_blob_oid and head_blob_oid are the write-time half of the
        // staleness contract; their answers are checked against the same
        // OIDs acquisition carries in the pair — one definition of "this
        // side's blob", not two.
        let r = Scratch::new("partial-oids");
        r.write("f.txt", b"head bytes\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", b"index bytes\n");
        r.git(&["add", "f.txt"]);
        // The unstaged side needs a change of its own to read: the worktree
        // moves past the index.
        r.write("f.txt", b"worktree bytes\n");
        r.write("notes.md", b"untracked\n");
        let g = r.open();

        let head_oid = g.pairs_staged(Some(b"f.txt")).unwrap()[0].old_oid.clone();
        let index_oid = g.pairs_unstaged(Some(b"f.txt")).unwrap()[0].old_oid.clone();
        assert!(head_oid.is_some() && index_oid.is_some());
        assert_ne!(head_oid, index_oid, "the two sides really differ");
        assert_eq!(
            g.index_blob_oid(b"f.txt").unwrap().as_deref(),
            index_oid.as_deref(),
            "the revalidation read answers what acquisition read"
        );
        assert_eq!(
            g.head_blob_oid(b"f.txt").unwrap().as_deref(),
            head_oid.as_deref()
        );
        assert_eq!(
            g.index_blob_oid(b"notes.md").unwrap(),
            None,
            "an untracked path has no index entry to revalidate against"
        );
    }

    #[test]
    fn an_empty_patch_is_refused_before_anything_runs() {
        let r = Scratch::new("hunk-empty");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let g = r.open();
        for verb in ["stage", "unstage", "discard"] {
            let err = match verb {
                "stage" => g.stage_patch(b""),
                "unstage" => g.unstage_patch(b""),
                _ => g.discard_patch(b""),
            }
            .expect_err("empty refuses");
            assert!(err.contains("empty patch"), "{verb}: {err}");
        }
    }

    #[test]
    fn a_deletion_synthesizes_and_applies_in_both_directions() {
        // The /dev/null shape that needs no mode of its own: a deleted file
        // stages as a deletion — the index already knows the mode — and the
        // same text reversed lets go again.
        let r = Scratch::new("hunk-null-side");
        let base: String = (1..=8).map(|i| format!("line-{i:02}\n")).collect();
        r.write("kept.txt", base.as_bytes());
        r.write("doomed.txt", base.as_bytes());
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        std::fs::remove_file(join_raw(&r.0, b"doomed.txt")).expect("rm doomed");

        let g = r.open();
        let files = diff_files(&g);
        let doomed = files
            .iter()
            .find(|f| f.path == "doomed.txt")
            .expect("deletion");
        assert!(!doomed.hunks.is_empty());
        let patch = gitten_core::patch::emit(&doomed.path, &[&doomed.hunks[0]]);

        g.stage_patch(&patch).expect("deletion stages");
        let porcelain = || {
            String::from_utf8_lossy(
                &r.cmd(&["status".into(), "--porcelain".into()])
                    .output()
                    .expect("status")
                    .stdout,
            )
            .into_owned()
        };
        assert!(porcelain().contains("D  doomed.txt"), "{}", porcelain());

        // The reverse direction on real apply: the index lets the deletion
        // go and the path is simply unstaged work again.
        g.unstage_patch(&patch).expect("deletion reverses");
        assert!(porcelain().contains(" D doomed.txt"), "{}", porcelain());
    }

    #[test]
    fn staging_a_creation_is_gits_refusal_and_it_names_the_missing_side() {
        // The documented limit: a pure-addition patch has no mode to create
        // the entry with, so `apply --cached` refuses. The shell refuses
        // before here; this pins what surfaces if anything ever sends one.
        let r = Scratch::new("hunk-creation");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("fresh.txt", b"a\nb\nc\n");

        let g = r.open();
        let files = diff_files(&g);
        let fresh = files
            .iter()
            .find(|f| f.path == "fresh.txt")
            .expect("loose pair");
        let patch = gitten_core::patch::emit(&fresh.path, &[&fresh.hunks[0]]);
        let err = g.stage_patch(&patch).expect_err("creation is refused");
        assert!(err.contains("does not exist in index"), "{err}");
        // And nothing landed: the refusal left no half-state behind.
        let s = g.status().unwrap();
        assert_eq!(s.untracked.len(), 1);
        assert!(s.staged.is_empty(), "{s:?}");
    }

    #[test]
    fn a_missing_final_newline_refuses_every_direction_and_moves_nothing() {
        // The documented limit, pinned: the line model cannot say "this file
        // has no final newline", so a hunk touching its last line goes out
        // claiming one. git must REFUSE that — refusing is honest; applying
        // it would add or eat the terminator byte-for-byte. All three verbs
        // are proven to refuse AND to leave both sides untouched, because
        // the directions differ in what they read: `--cached` reads the
        // index blob, and the worktree reverse writes the file itself.
        let r = Scratch::new("hunk-no-newline");
        let base = b"alpha\nbeta\ngamma";
        r.write("f.txt", base);
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let edited = b"alpha\nbeta\nGAMMA";
        r.write("f.txt", edited);

        let g = r.open();
        let files = diff_files(&g);
        let patch = gitten_core::patch::emit(&files[0].path, &[&files[0].hunks[0]]);

        let index_is_head = || {
            String::from_utf8_lossy(
                &r.cmd(&["rev-parse".into(), ":f.txt".into()])
                    .output()
                    .expect("rev-parse :f.txt")
                    .stdout,
            ) == String::from_utf8_lossy(
                &r.cmd(&["rev-parse".into(), "HEAD:f.txt".into()])
                    .output()
                    .expect("rev-parse HEAD:f.txt")
                    .stdout,
            )
        };
        let worktree = || std::fs::read(join_raw(&r.0, b"f.txt")).unwrap();

        for (verb, err) in [
            ("stage", g.stage_patch(&patch)),
            ("discard", g.discard_patch(&patch)),
            ("unstage", g.unstage_patch(&patch)),
        ] {
            let err = err.expect_err("git refuses a patch that lies about EOF");
            // Verbatim, both lines: where git tripped and its verdict. A
            // paraphrase here would also match a misapplication that merely
            // warned; this sentence exists only on a refusal.
            assert!(
                err.contains("error: patch failed: f.txt:1")
                    && err.contains("error: f.txt: patch does not apply"),
                "{verb}: {err}"
            );
            assert!(index_is_head(), "{verb}: the index moved on a refusal");
            assert_eq!(worktree(), edited.to_vec(), "{verb}: the worktree moved");
        }
        assert_ne!(*base, *edited, "the fixture really changed the last line");
    }

    #[test]
    fn the_patch_verbs_reach_the_trait_through_the_same_stdin_transport() {
        // A recording backend answers success; the point is the plumbing —
        // bytes in, no path arguments anywhere.
        use std::sync::Mutex;
        struct Patches(Mutex<Vec<Vec<u8>>>);
        impl Repo for Patches {
            fn log(&self, _: usize) -> Result<Vec<Commit>> {
                Ok(Vec::new())
            }
            fn pairs(&self, _: &str) -> Result<Vec<Pair>> {
                Ok(Vec::new())
            }
            fn status(&self) -> Result<gitten_core::status::Status> {
                Ok(Default::default())
            }
            fn describe(&self) -> String {
                "patches".into()
            }
            fn stage_patch(&self, p: &[u8]) -> Result<()> {
                self.0
                    .lock()
                    .unwrap()
                    .push([b"s".to_vec(), p.to_vec()].concat());
                Ok(())
            }
            fn unstage_patch(&self, p: &[u8]) -> Result<()> {
                self.0
                    .lock()
                    .unwrap()
                    .push([b"u".to_vec(), p.to_vec()].concat());
                Ok(())
            }
            fn discard_patch(&self, p: &[u8]) -> Result<()> {
                self.0
                    .lock()
                    .unwrap()
                    .push([b"d".to_vec(), p.to_vec()].concat());
                Ok(())
            }
            fn apply_patch(&self, p: &[u8]) -> Result<()> {
                self.0
                    .lock()
                    .unwrap()
                    .push([b"a".to_vec(), p.to_vec()].concat());
                Ok(())
            }
        }
        let patches = Arc::new(Patches(Mutex::new(Vec::new())));
        let g: Handle = Arc::clone(&patches) as Handle;
        g.discard_patch(b"-- hunk\n").expect("discard reaches");
        g.apply_patch(b"++ hunk\n").expect("apply reaches");
        assert_eq!(
            *patches.0.lock().unwrap(),
            vec![b"d-- hunk\n".to_vec(), b"a++ hunk\n".to_vec()],
            "the bytes arrived whole"
        );
    }

    #[test]
    fn an_apply_patch_writes_into_the_worktree_and_leaves_the_index() {
        let r = Scratch::new("patch-apply-worktree");
        r.write("f.txt", b"old\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        let g = r.open();
        let patch =
            b"diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1 +1 @@\n-old\n+new\n";
        g.apply_patch(patch).expect("applies onto the worktree");

        let now = std::fs::read(join_raw(&r.0, b"f.txt")).unwrap();
        assert_eq!(now, b"new\n", "the worktree took the patch");
        let porcelain = String::from_utf8_lossy(
            &r.cmd(&["status".into(), "--porcelain".into()])
                .output()
                .expect("status")
                .stdout,
        )
        .into_owned();
        assert_eq!(porcelain, " M f.txt\n", "the index stood still");

        let err = g.apply_patch(patch).expect_err("a second apply refuses");
        assert!(
            err.contains("patch failed") || err.contains("does not apply"),
            "{err}"
        );
    }

    #[test]
    fn commit_files_names_what_a_commit_touched() {
        let r = Scratch::new("commit-files");
        r.write("keep.txt", b"keep\n");
        r.write("chg.txt", b"before\n");
        r.write("del.txt", b"gone\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("chg.txt", b"after\n");
        r.git(&["rm", "-q", "del.txt"]);
        r.write("new.txt", b"new\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "second"]);

        let g = r.open();
        let named = |files: Vec<(char, Vec<u8>)>| {
            files
                .into_iter()
                .map(|(s, p)| (s, String::from_utf8(p).unwrap()))
                .collect::<Vec<_>>()
        };
        let second = named(
            g.commit_files(r.rev_parse("HEAD").as_bytes())
                .expect("lists the second commit"),
        );
        assert!(
            second.contains(&('M', "chg.txt".to_string())),
            "modified: {second:?}"
        );
        assert!(
            second.contains(&('D', "del.txt".to_string())),
            "deleted: {second:?}"
        );
        assert!(
            second.contains(&('A', "new.txt".to_string())),
            "added: {second:?}"
        );
        assert!(
            !second.iter().any(|(_, p)| p == "keep.txt"),
            "untouched stays out: {second:?}"
        );

        r.git(&["mv", "new.txt", "renamed.txt"]);
        r.git(&["commit", "-qm", "rename"]);
        let renamed = named(
            g.commit_files(r.rev_parse("HEAD").as_bytes())
                .expect("lists the rename"),
        );
        assert_eq!(
            renamed,
            vec![('R', "renamed.txt".to_string())],
            "a rename reports the new path: {renamed:?}"
        );

        r.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
        let empty = g
            .commit_files(r.rev_parse("HEAD").as_bytes())
            .expect("an empty commit lists");
        assert!(empty.is_empty(), "nothing touched is empty, not an error");
    }

    #[test]
    fn amend_no_edit_folds_staged_work_keeping_everything_else() {
        let r = Scratch::new("amend-no-edit");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "first"]);
        let before = r.rev_parse("HEAD");
        let author = |r: &Scratch| {
            String::from_utf8(r.git_os_out(&[
                "log".into(),
                "-1".into(),
                "--format=%an <%ae>".into(),
            ]))
            .unwrap()
        };
        let message = |r: &Scratch| {
            String::from_utf8(r.git_os_out(&["log".into(), "-1".into(), "--format=%B".into()]))
                .unwrap()
        };
        let author_before = author(&r);
        let message_before = message(&r);

        r.write("f.txt", b"one\ntwo\n");
        r.git(&["add", "f.txt"]);
        let g = r.open();
        let after = g.amend_no_edit().expect("amends without rewording");
        assert_ne!(before, after, "the replacement is a new commit");
        assert_eq!(r.rev_parse("HEAD"), after, "HEAD moved onto it");
        assert_eq!(message(&r), message_before, "the message stands");
        assert_eq!(author(&r), author_before, "the author stands");
        let now = std::fs::read(join_raw(&r.0, b"f.txt")).unwrap();
        assert_eq!(now, b"one\ntwo\n", "the staged work landed");
        let porcelain = String::from_utf8_lossy(
            &r.cmd(&["status".into(), "--porcelain".into()])
                .output()
                .expect("status")
                .stdout,
        )
        .into_owned();
        assert!(porcelain.is_empty(), "amending cleaned the index");
    }

    #[test]
    fn removing_an_untracked_path_may_not_leave_the_repository() {
        // The fence around the only verb that unlinks directly: absolute
        // names would have `join` replace the root outright, and `..` would
        // walk out past a lexical prefix check. Both refuse in words, and
        // what they name survives.
        let r = Scratch::new("untracked-fence");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        // A real file just outside the root, at exactly where `..` lands.
        let outside = r.0.parent().unwrap().join("flee-escape-test.txt");
        std::fs::write(&outside, b"still here\n").expect("a file beside the repo");
        let outside_name = format!("../{}", outside.file_name().unwrap().to_string_lossy());

        let g = r.open();
        let absolute = g.remove_untracked(b"/etc/passwd").unwrap_err();
        assert!(
            absolute.contains("not inside this repository"),
            "{absolute}"
        );
        let relative = g.remove_untracked(outside_name.as_bytes()).unwrap_err();
        assert!(
            relative.contains("not inside this repository"),
            "{relative}"
        );
        assert!(outside.exists(), "the neighbour file was not touched");
        let _ = std::fs::remove_file(&outside);

        // And the fence is on the deletion only: git itself governs where a
        // pathspec may point, so discard needs no second opinion.
        g.discard(b"seed.txt").expect("inside the fence, as always");
    }

    #[test]
    fn bulk_stage_and_unstage_take_every_path_in_one_call() {
        let r = Scratch::new("bulk");
        r.write("a.txt", b"a\n");
        r.write("b.txt", b"b\n");
        r.write("c.txt", b"c\n");
        let g = r.open();

        // Stage-all on a fresh tree: everything lands in the index at once,
        // including the untracked files `git diff` cannot see.
        g.stage_many(&[b"a.txt", b"b.txt", b"c.txt"])
            .expect("stages all");
        let s = g.status().unwrap();
        assert!(s.untracked.is_empty() && s.staged.len() == 3, "{s:?}");

        // And the mirror: every path back out of the index, one process.
        g.unstage_many(&[b"a.txt", b"b.txt", b"c.txt"])
            .expect("unstages all");
        let s = g.status().unwrap();
        assert!(s.staged.is_empty() && s.untracked.len() == 3, "{s:?}");
    }

    #[test]
    fn argv_chunks_take_at_least_one_path_and_never_cross_the_budget() {
        let small: &[&[u8]] = &[b"a", b"b", b"c"];
        assert_eq!(
            chunk_end(small, 0),
            3,
            "a list under the budget is one chunk"
        );

        // A single name larger than the budget still travels: progress
        // beats deadlock, because a chunk of zero would loop forever.
        let big = vec![b'x'; ARGV_BUDGET + 1];
        let one: [&[u8]; 1] = [&big];
        assert_eq!(chunk_end(&one, 0), 1);

        // And the boundary itself: fill up to the budget, stop before the
        // path that would cross it.
        let half = vec![b'y'; ARGV_BUDGET / 2 + 1];
        let pair: [&[u8]; 2] = [&half, &half];
        assert_eq!(
            chunk_end(&pair, 0),
            1,
            "the second half would cross the budget"
        );
        assert_eq!(chunk_end(&pair, 1), 2);
    }

    #[test]
    fn staging_a_tree_too_big_for_one_argv_still_stages_everything() {
        // ~900 paths at ~124 bytes each is ~110 KB of argv — past
        // [`ARGV_BUDGET`], so the verb runs more than one `add`. The whole
        // point: stage-all's own use case must not be the thing that breaks
        // it with E2BIG. The assertion nobody notices is the point.
        let r = Scratch::new("bulk-chunks");
        r.write(".gitignore", b"");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        let paths: Vec<String> = (0..900)
            .map(|i| format!("bulk/{i:04}/{}.txt", "p".repeat(110)))
            .collect();
        for name in &paths {
            r.write(name, b"\n");
        }
        let refs: Vec<&[u8]> = paths.iter().map(|p| p.as_bytes()).collect();

        let g = r.open();
        g.stage_many(&refs).expect("stages across every chunk");
        let s = g.status().unwrap();
        assert_eq!(
            s.staged.len(),
            paths.len(),
            "{:?} summaries lie",
            s.staged.len()
        );
        assert!(s.untracked.is_empty(), "{s:?}");

        // And back out again, through however many resets it takes.
        g.unstage_many(&refs).expect("unstages across every chunk");
        let s = g.status().unwrap();
        assert!(s.staged.is_empty());
        assert_eq!(s.untracked.len(), paths.len());
    }

    #[test]
    fn ignoring_creates_the_gitignore_and_git_stops_listing_the_file() {
        // The whole honest chain: the file stays on disk, untracked but now
        // ignored — the entry leaves status because git itself stops listing
        // ignored files, not because anything moved.
        let r = Scratch::new("ignore-create");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("log.txt", b"noise\n");

        let g = r.open();
        g.ignore(b"log.txt").expect("ignores");

        assert_eq!(
            std::fs::read(join_raw(&r.0, b".gitignore")).unwrap(),
            b"/log.txt\n",
            "anchored at the root, one line, terminated"
        );
        assert!(join_raw(&r.0, b"log.txt").exists(), "nothing was deleted");
        let s = g.status().unwrap();
        // And .gitignore itself is now the tree's one untracked file — the
        // user commits it or not, as they like.
        assert_eq!(
            s.untracked
                .iter()
                .map(|e| e.path.to_string())
                .collect::<Vec<_>>(),
            vec![".gitignore"],
            "{s:?}"
        );
    }

    #[test]
    fn ignoring_survives_a_gitignore_without_a_trailing_newline() {
        // The ordinary state of a hand-edited .gitignore: no final newline.
        // Gluing onto it would silently extend somebody's last pattern.
        let r = Scratch::new("ignore-newline");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write(".gitignore", b"build/");

        r.open().ignore(b"x.txt").expect("ignores");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b".gitignore")).unwrap(),
            b"build/\n/x.txt\n",
            "the new line started on its own"
        );
    }

    #[test]
    fn ignoring_twice_writes_one_line() {
        let r = Scratch::new("ignore-idempotent");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);

        let g = r.open();
        g.ignore(b"junk.bin").unwrap();
        let before = std::fs::read(join_raw(&r.0, b".gitignore")).unwrap();
        g.ignore(b"junk.bin").unwrap();
        assert_eq!(
            std::fs::read(join_raw(&r.0, b".gitignore")).unwrap(),
            before,
            "the second ask changed nothing"
        );
    }

    #[test]
    fn ignoring_escapes_what_git_would_read_as_a_pattern() {
        // `weird[name]?.txt` is a filename, not a character class — and the
        // proof is git's own answer: after ignoring, status stops listing it,
        // which only happens if the written pattern matches the real name.
        // A committed empty .gitignore keeps the tree's untracked list at
        // exactly the file under test.
        let r = Scratch::new("ignore-glob");
        r.write(".gitignore", b"");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        if !r.plant_raw(b"weird[name]?.txt", b"oddly named\n") {
            return; // this volume validates UTF-8 and refused the name
        }

        let g = r.open();
        g.ignore(b"weird[name]?.txt").expect("ignores");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b".gitignore")).unwrap(),
            b"/weird\\[name\\]\\?.txt\n",
            "every glob character made literal"
        );
        assert!(g.status().unwrap().untracked.is_empty());
    }

    #[test]
    fn a_name_the_line_cannot_carry_rides_nowhere() {
        // Removed: an earlier draft spelled unrepresentable names C-quoted,
        // the way git prints them — and git's own matcher does not read
        // quotes back in .gitignore. `check-ignore` said no for every
        // spelling tried, which is why refusal replaced it.
        let r = Scratch::new("ignore-backslash");
        r.write(".gitignore", b"");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        if !r.plant_raw(b"back\\slash.txt", b"\n") {
            return; // refused by this volume; the escape table is pinned above
        }

        let g = r.open();
        assert_eq!(g.status().unwrap().untracked.len(), 1);
        g.ignore(b"back\\slash.txt").expect("ignores");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b".gitignore")).unwrap(),
            b"/back\\\\slash.txt\n",
            "the name's own backslash escaped, not quoted around"
        );
        assert!(g.status().unwrap().untracked.is_empty());
    }

    #[test]
    fn ignoring_a_path_with_spaces_and_non_utf8_bytes_lands_byte_exact() {
        let r = Scratch::new("ignore-raw");
        r.write(".gitignore", b"");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        if !r.plant_raw(b"caf\xe9 notes.txt", b"\n") {
            return; // this volume validates UTF-8; see the staging read test
        }

        let g = r.open();
        g.ignore(b"caf\xe9 notes.txt").expect("ignores");
        // High bytes pass through raw — quoting is about the grammar, not
        // the encoding — while the space needs nothing at all mid-line.
        assert_eq!(
            std::fs::read(join_raw(&r.0, b".gitignore")).unwrap(),
            b"/caf\xe9 notes.txt\n"
        );
        assert!(g.status().unwrap().untracked.is_empty());
    }

    #[test]
    fn ignore_lines_are_anchored_escaped_and_refuse_only_the_unspellable() {
        // The plain case: anchored, nothing else.
        assert_eq!(ignore_line(b"log.txt"), Some(b"/log.txt".to_vec()));
        // A leading `!` or `#` loses its special meaning to the anchor alone.
        assert_eq!(ignore_line(b"!not.txt"), Some(b"/!not.txt".to_vec()));
        assert_eq!(ignore_line(b"#notes.md"), Some(b"/#notes.md".to_vec()));
        // Glob characters are literal wherever they occur.
        assert_eq!(
            ignore_line(b"a*b?[c]d"),
            Some(b"/a\\*b\\?\\[c\\]d".to_vec())
        );
        // A name's own backslash escapes like any glob character — checked
        // against git's own matcher by the scratch test beside this one.
        assert_eq!(
            ignore_line(b"back\\slash"),
            Some(b"/back\\\\slash".to_vec())
        );
        // Quotes and tabs mid-line are ordinary bytes to git; nothing is
        // escaped that does not need it.
        assert_eq!(ignore_line(b"say \"hi\""), Some(b"/say \"hi\"".to_vec()));
        assert_eq!(ignore_line(b"tab\there"), Some(b"/tab\there".to_vec()));
        // Trailing spaces survive only escaped, every one of them.
        assert_eq!(ignore_line(b"end .txt "), Some(b"/end .txt\\ ".to_vec()));
        assert_eq!(ignore_line(b"two  "), Some(b"/two\\ \\ ".to_vec()));
        // High bytes are not grammar: they pass through raw.
        assert_eq!(ignore_line(b"caf\xe9"), Some(b"/caf\xe9".to_vec()));
        // A line break has no spelling — patterns are read one line at a
        // time — so the honest answer is refusal, not a line that matches
        // nothing. Checked against the binary below, not assumed here.
        assert_eq!(ignore_line(b"new\nline"), None);
        assert_eq!(ignore_line(b"old\rline"), None);
    }

    #[test]
    fn a_name_with_a_line_break_is_refused_in_words_and_the_tree_is_untouched() {
        let r = Scratch::new("refused");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        if !r.plant_raw(b"two\nlines.txt", b"\n") {
            return;
        }

        let g = r.open();
        let e = g.ignore(b"two\nlines.txt").unwrap_err();
        assert!(e.contains("cannot be ignored"), "{e}");
        assert!(!join_raw(&r.0, b".gitignore").exists(), "nothing written");
        assert_eq!(
            g.status().unwrap().untracked.len(),
            1,
            "the file still shows, as it must until it can be matched"
        );
    }

    #[test]
    fn the_first_commit_lands_on_an_unborn_branch_and_matches_git() {
        let r = Scratch::new("commit-unborn");
        r.write("f.txt", b"x\n");
        let g = r.open();
        g.stage(b"f.txt").expect("stages");
        let sha = g.commit("first\n\nwith a body").expect("commits");

        // The returned OID is git's own answer, not one we computed.
        assert_eq!(sha, r.rev_parse("HEAD"));
        match g.head().unwrap() {
            HeadState::Branch { name, commit } => {
                assert_eq!(name.as_bytes(), b"main", "the branch was born");
                assert_eq!(commit.as_deref(), Some(sha.as_str()));
            }
            other => panic!("{other:?}"),
        }
        // And the subject is the message's first line, as log will show it.
        assert_eq!(g.log(1).unwrap()[0].subject, "first");
    }

    #[test]
    fn the_message_reaches_the_commit_whatever_it_holds() {
        // Quotes, ampersands, newlines, non-ASCII, no trailing newline — every
        // shape that breaks a message passed as an argv word.
        let r = Scratch::new("commit-message");
        r.write("f.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", b"y\n");
        r.git(&["add", "f.txt"]);

        let message =
            "he said \"stage it\" & left <>\n\nbody with é, 中文, 🎯\nand \"quotes\" again";
        let sha = r.open().commit(message).expect("commits");
        assert_eq!(sha, r.rev_parse("HEAD"));

        // The stored bytes, read back through git itself. git appends the one
        // final newline it promises every commit; everything else is verbatim.
        let raw = String::from_utf8(r.git_os_out(&[
            "show".into(),
            "-s".into(),
            "--format=%B".into(),
            sha.into(),
        ]))
        .unwrap();
        assert_eq!(raw.trim_end_matches('\n'), message);
    }

    #[test]
    fn an_empty_message_is_refused_without_touching_history_or_index() {
        let r = Scratch::new("commit-empty");
        r.write("f.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", b"y\n");

        let g = r.open();
        g.stage(b"f.txt").unwrap();
        for empty in ["", "   ", "\n\t \n"] {
            let e = g.commit(empty).unwrap_err();
            assert!(e.contains("message"), "{empty:?}: {e}");
        }
        assert_eq!(g.log(5).unwrap().len(), 1, "nothing was committed");
        assert_eq!(
            g.status().unwrap().staged.len(),
            1,
            "the index kept its entry"
        );
    }

    #[test]
    fn a_failing_commit_reports_gits_own_words() {
        // No user identity configured in this shell of a repository beyond the
        // scratch defaults is NOT the failure here — instead, make git fail
        // with nothing staged, where its own diagnosis is the useful answer.
        let r = Scratch::new("commit-fails");
        r.write("seed.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let e = r.open().commit("nothing staged").unwrap_err();
        assert!(e.starts_with("git commit:"), "{e}");
        assert!(!e.trim().is_empty(), "git's stderr travelled");
    }

    #[test]
    fn a_fixup_commit_names_its_target_and_nothing_else() {
        let r = Scratch::new("commit-fixup");
        r.write("f.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "the target"]);
        r.write("f.txt", b"y\n");
        r.git(&["add", "f.txt"]);

        let g = r.open();
        let target = g.log(5).unwrap()[0].sha.clone();
        let sha = g
            .commit_fixup(target.as_bytes(), FixupKind::Fixup)
            .expect("fixups");
        assert_eq!(sha, r.rev_parse("HEAD"));
        let subject = String::from_utf8(r.git_os_out(&[
            "show".into(),
            "-s".into(),
            "--format=%s".into(),
            sha.into(),
        ]))
        .unwrap();
        assert_eq!(subject.trim_end(), "fixup! the target");
    }

    // No scratch test for the amend!/reword! spellings: unlike plain
    // `--fixup=`, those two open an editor, and a headless test has no
    // answer for one — the probe hung on the ambient `$EDITOR` (nvim).
    // The flags themselves are pinned in core's
    // `the_fixup_kind_cycles_and_spells_gits_flag`, and creation with
    // either kind refuses before any process runs until the external-
    // editor door (W10) exists.

    #[test]
    fn a_fixup_with_nothing_staged_is_gits_refusal_not_a_commit() {
        let r = Scratch::new("commit-fixup-empty");
        r.write("f.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "the target"]);
        let g = r.open();
        let target = g.log(5).unwrap()[0].sha.clone();
        let e = g
            .commit_fixup(target.as_bytes(), FixupKind::Fixup)
            .unwrap_err();
        assert!(!e.is_empty(), "git's own sentence travelled");
        assert_eq!(g.log(5).unwrap().len(), 1, "nothing was committed");
    }

    // ------------------------------------------------------- the branch verbs

    /// Two commits on `main` and a `feature` branch pinned to the first, with
    /// a file that differs between them — the least state checkout, dirty-tree
    /// refusal and unmerged deletion mean anything in.
    fn two_branches(name: &str) -> Scratch {
        let r = Scratch::new(name);
        r.write("shared.txt", b"on main\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "first"]);
        r.git(&["branch", "feature"]);
        r.write("shared.txt", b"on main, edited\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "second"]);
        r
    }

    // ------------------------------------------------------ the stash verbs

    /// A repository with one tracked modification in the working tree: the
    /// least a push has to chew on.
    fn with_dirty_tree(name: &str) -> Scratch {
        let r = Scratch::new(name);
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", b"one\ntwo\n");
        r
    }

    #[test]
    fn checkout_moves_head_and_the_working_tree_together() {
        let r = two_branches("checkout");
        let g = r.open();

        // Where feature points, asked while main can still answer.
        let feature_at = r.rev_parse("HEAD~1");

        assert_eq!(g.checkout(b"feature").map(|_| ()), Ok(()));
        match g.head().unwrap() {
            HeadState::Branch { name, commit } => {
                assert_eq!(name.as_bytes(), b"feature");
                assert_eq!(commit.as_deref(), Some(feature_at.as_str()));
            }
            other => panic!("attached HEAD expected, got {other:?}"),
        }
        // The tree followed: what is on disk is what feature says.
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"shared.txt")).unwrap(),
            b"on main\n"
        );

        // And back. The round trip is the part a one-way test can miss.
        g.checkout(b"main").unwrap();
        match g.head().unwrap() {
            HeadState::Branch { name, .. } => assert_eq!(name.as_bytes(), b"main"),
            other => panic!("attached HEAD expected, got {other:?}"),
        }
    }

    #[test]
    fn checkout_reaches_a_branch_from_detached_head() {
        // Detached is where half of all checkouts *start* — a bisect, an old
        // release — so the state the verb has to be able to leave is the one
        // this repo's own panel shows first.
        let r = two_branches("checkout-detached");
        let g = r.open();
        r.git(&["checkout", "-q", "--detach", "HEAD~1"]);
        assert!(matches!(g.head().unwrap(), HeadState::Detached { .. }));

        g.checkout(b"main").unwrap();
        match g.head().unwrap() {
            HeadState::Branch { name, commit } => {
                assert_eq!(name.as_bytes(), b"main");
                assert_eq!(commit.as_deref(), Some(r.rev_parse("main").as_str()));
            }
            other => panic!("attached HEAD expected, got {other:?}"),
        }
    }

    #[test]
    fn a_checkout_that_would_lose_work_refuses_in_gits_own_words() {
        let r = two_branches("checkout-dirty");
        let g = r.open();
        g.checkout(b"feature").unwrap();
        // A change on top of feature that main cannot carry: exactly the shape
        // git stops to warn about.
        r.write("shared.txt", b"uncommitted work\n");

        let e = g.checkout(b"main").unwrap_err();
        assert!(
            e.contains("local changes") && e.contains("overwritten"),
            "git's own refusal came through verbatim: {e}"
        );
        // And nothing moved — the refusal was a stop, not a detour.
        match g.head().unwrap() {
            HeadState::Branch { name, .. } => assert_eq!(name.as_bytes(), b"feature"),
            other => panic!("HEAD stayed put, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"shared.txt")).unwrap(),
            b"uncommitted work\n",
            "the working tree kept the uncommitted work"
        );
    }

    #[test]
    fn a_push_parks_the_tracked_changes_and_the_tree_goes_clean() {
        let r = with_dirty_tree("stash-push");
        let g = r.open();

        assert_eq!(
            g.stash_push(None).expect("pushes"),
            0,
            "the new entry is top"
        );
        assert_eq!(g.stashes().unwrap().len(), 1);
        assert!(g.stashes().unwrap()[0].message.starts_with("WIP on main"));
        // The point of the verb, as the files pane will show it: the parked
        // work leaves every list, staged and unstaged alike.
        let s = g.status().unwrap();
        assert!(s.staged.is_empty() && s.unstaged.is_empty(), "{s:?}");

        // And pop brings the work back, spending the entry.
        g.stash_pop(0).expect("pops");
        assert!(g.stashes().unwrap().is_empty());
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"one\ntwo\n",
            "the working tree holds what was parked"
        );
    }

    #[test]
    fn a_push_can_carry_a_message() {
        let r = with_dirty_tree("stash-message");
        let g = r.open();
        g.stash_push(Some("hand written")).expect("pushes");
        assert!(
            g.stashes().unwrap()[0].message.ends_with("hand written"),
            "{}",
            g.stashes().unwrap()[0].message
        );
    }

    #[test]
    fn a_branch_is_created_where_it_is_told_and_at_head_when_not() {
        let r = two_branches("branch-create");
        let g = r.open();

        let start = r.rev_parse("HEAD~1");
        g.create_branch(b"pinned", Some(start.as_bytes())).unwrap();
        g.create_branch(b"here", None).unwrap();

        let branches = g.branches().unwrap();
        let at = |name: &str| branch(&branches, name).commit.clone();
        assert_eq!(at("pinned"), start, "the start point was honoured");
        assert_eq!(at("here"), r.rev_parse("HEAD"), "default is HEAD");
        // Creating checked nothing out.
        match g.head().unwrap() {
            HeadState::Branch { name, .. } => assert_eq!(name.as_bytes(), b"main"),
            other => panic!("HEAD unmoved, got {other:?}"),
        }

        // A second branch by the same name is git's error, quoted.
        let e = g.create_branch(b"pinned", None).unwrap_err();
        assert!(e.contains("already exists"), "{e}");
    }

    #[test]
    fn an_unnamed_branch_is_refused_before_git_sees_it() {
        let r = two_branches("branch-nameless");
        let g = r.open();
        for empty in [&b""[..], &b"  \t "[..]] {
            let e = g.create_branch(empty, None).unwrap_err();
            assert!(e.contains("name"), "{empty:?}: {e}");
            let e = g.rename_branch(b"main", empty).unwrap_err();
            assert!(e.contains("name"), "{empty:?}: {e}");
        }
        // Nothing landed in either direction.
        assert_eq!(g.branches().unwrap().len(), 2);
    }

    #[test]
    fn deleting_an_unmerged_branch_needs_force_and_force_answers_it() {
        let r = two_branches("branch-delete");
        let g = r.open();
        // feature holds the first commit only; give it a commit main lacks so
        // `-d` has something real to refuse.
        g.checkout(b"feature").unwrap();
        r.write("shared.txt", b"on feature\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "feature work"]);
        g.checkout(b"main").unwrap();

        // First press: git's safety, verbatim.
        let e = g.delete_branch(b"feature", false).unwrap_err();
        assert!(
            e.contains("not fully merged"),
            "git's own refusal came through: {e}"
        );
        assert!(
            g.branches()
                .unwrap()
                .iter()
                .any(|b| b.name.as_bytes() == b"feature"),
            "the branch survived"
        );

        // Force is the reader's answer to exactly that sentence.
        g.delete_branch(b"feature", true).unwrap();
        let names: Vec<Vec<u8>> = g
            .branches()
            .unwrap()
            .iter()
            .map(|b| b.name.as_bytes().to_vec())
            .collect();
        assert_eq!(names, vec![b"main".to_vec()]);
    }

    #[test]
    fn renaming_a_branch_moves_everything_gits_m_would_move() {
        let (r, _origin) = upstream_fixture("branch-rename");
        // `main` tracks `origin/main`; the rename has to carry that link.
        let g = r.open();
        g.rename_branch(b"main", b"trunk").unwrap();

        let names: Vec<Vec<u8>> = g
            .branches()
            .unwrap()
            .iter()
            .map(|b| b.name.as_bytes().to_vec())
            .collect();
        assert_eq!(names, vec![b"trunk".to_vec()]);
        let branches = g.branches().unwrap();
        let trunk = &branches[0];
        let upstream = trunk
            .upstream
            .as_ref()
            .expect("the tracking link moved too");
        assert_eq!(upstream.branch.as_bytes(), b"main");
        // And HEAD followed the rename rather than falling off.
        match g.head().unwrap() {
            HeadState::Branch { name, .. } => assert_eq!(name.as_bytes(), b"trunk"),
            other => panic!("attached HEAD expected, got {other:?}"),
        }

        // Renaming onto an existing name is git's error, not a silent clobber.
        g.create_branch(b"side", None).unwrap();
        let e = g.rename_branch(b"side", b"trunk").unwrap_err();
        assert!(e.contains("already exists"), "{e}");
    }

    #[test]
    fn a_rename_keeps_a_non_utf8_name_byte_exact() {
        // The verb passes bytes to argv and reads bytes back from
        // for-each-ref; nothing between them may decode. Whether the volume
        // allows such a ref at all decides how far this proof runs: loose
        // refs are files named after their branch, and APFS refuses names
        // that are not UTF-8 outright.
        use std::os::unix::ffi::OsStrExt;
        let r = two_branches("branch-bytes");
        let latin1: std::ffi::OsString = std::ffi::OsStr::from_bytes(b"f\xe9ature").to_owned();
        if !r.git_os_try(&["branch".into(), latin1]) {
            return; // This volume refused; the plumbing stays proven by the
                    // ASCII rename above and the byte pass-through by the
                    // verb-level tests in `gitten-app` and the shell.
        }
        let g = r.open();
        g.rename_branch(b"f\xe9ature", b"ok").unwrap();
        let names: Vec<Vec<u8>> = g
            .branches()
            .unwrap()
            .iter()
            .map(|b| b.name.as_bytes().to_vec())
            .collect();
        assert!(!names.contains(&b"f\xe9ature".to_vec()));
        assert!(names.contains(&b"ok".to_vec()), "{names:?}");
    }

    #[test]
    fn a_plumbing_created_dash_ref_is_refused_instead_of_read_as_a_flag() {
        // Porcelain refuses to create this name; plumbing does not. Once it
        // exists, the bare-argv form of every verb would read it as an
        // *option* — `git checkout -q --detach` detaches HEAD, verified — so
        // the refusal has to be ours, before any process runs.
        let r = two_branches("branch-dash");
        r.git_os(&[
            "update-ref".into(),
            std::ffi::OsString::from("refs/heads/--weird"),
            std::ffi::OsString::from(r.rev_parse("HEAD")),
        ]);
        let g = r.open();
        let before = g.head().unwrap();

        // The verb that would have detached: refused in words that name
        // the rule, and HEAD exactly where it was.
        let e = g.checkout(b"--detach").unwrap_err();
        assert!(e.contains("'-'"), "{e}");
        assert_eq!(
            g.head().unwrap(),
            before,
            "a refused checkout moved nothing"
        );

        // Every verb that aims a name refuses the same way — including the
        // from side of a rename, which rides argv just as bare.
        for attempted in [
            g.create_branch(b"--x", None).err().unwrap(),
            g.delete_branch(b"--weird", false).err().unwrap(),
            g.rename_branch(b"--weird", b"ok").err().unwrap(),
            g.rename_branch(b"main", b"--x").err().unwrap(),
            g.create_branch(b"x", Some(b"--detach")).err().unwrap(),
        ] {
            assert!(attempted.contains("'-'"), "{attempted}");
        }

        // And showing is not aiming: the ref still lists, spelled as git
        // holds it, for the panel to render honestly.
        let names: Vec<Vec<u8>> = g
            .branches()
            .unwrap()
            .iter()
            .map(|b| b.name.as_bytes().to_vec())
            .collect();
        assert!(names.contains(&b"--weird".to_vec()), "{names:?}");
    }

    #[test]
    fn an_unborn_repository_answers_honestly_instead_of_inventing_state() {
        // Every fresh `git init`: HEAD names a branch no commit backs. The
        // reads say so (see [`HeadState::Branch`]'s `None`), and the verbs
        // pass git's own refusals through rather than pretending anything
        // moved.
        let r = Scratch::new("branch-unborn");
        let g = r.open();

        match g.head().unwrap() {
            HeadState::Branch { name, commit } => {
                assert_eq!(name.as_bytes(), b"main");
                assert_eq!(commit, None, "no commit exists to point at");
            }
            other => panic!("an unborn branch expected, got {other:?}"),
        }
        assert!(g.branches().unwrap().is_empty());

        // Checkout has nothing to move to, and says so in git's words.
        let e = g.checkout(b"main").unwrap_err();
        assert!(!e.trim().is_empty(), "{e}");
        // Creating at an implicit HEAD has nothing to resolve, same answer.
        let e = g.create_branch(b"fresh", None).unwrap_err();
        assert!(!e.trim().is_empty(), "{e}");
        // And still unborn — none of it half-happened.
        assert_eq!(
            g.head().unwrap(),
            HeadState::Branch {
                name: RefName::from("main"),
                commit: None,
            }
        );
    }

    #[test]
    fn pushing_nothing_refuses_instead_of_pointing_at_an_old_entry() {
        // The choice: an honest error, not Ok(0). Git exits zero here, but
        // there IS no new stash — and `Ok(0)` would name whatever already sat
        // at the top of the stack, a success badge over nothing happening.
        // The tree is dirty below so the first push proves the round-trip;
        // the second push, onto a clean tree, is the refusal under test.
        let r = Scratch::new("stash-noop");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        r.write("f.txt", b"two\n");
        let g = r.open();
        g.stash_push(None).expect("first push parks");
        let stack = g.stashes().unwrap();

        let e = g.stash_push(None).unwrap_err();
        assert!(e.contains("nothing to stash"), "{e}");
        assert_eq!(g.stashes().unwrap(), stack, "the stack did not move");
    }

    #[test]
    fn pushing_from_a_clean_tree_with_an_empty_stack_refuses_too() {
        // The third shape of "nothing": both rev-parses answer None — there
        // was no stack before and none after. `None == None` must read as
        // refusal, never as Ok(0) naming a top that does not exist.
        let r = Scratch::new("stash-noop-empty");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        let g = r.open();

        assert!(g.stashes().unwrap().is_empty());
        let e = g.stash_push(None).unwrap_err();
        assert!(e.contains("nothing to stash"), "{e}");
        assert!(
            g.stashes().unwrap().is_empty(),
            "still nothing on the stack"
        );
    }

    #[test]
    fn applying_restores_the_work_and_keeps_the_entry() {
        let r = with_dirty_tree("stash-apply");
        let g = r.open();
        g.stash_push(Some("keep me")).expect("pushes");

        g.stash_apply(0).expect("applies");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"one\ntwo\n"
        );
        assert_eq!(g.stashes().unwrap().len(), 1, "apply does not spend");
    }

    #[test]
    fn an_apply_that_would_stomp_local_changes_refuses_in_gits_words() {
        let r = with_dirty_tree("stash-conflict");
        let g = r.open();
        g.stash_push(None).expect("pushes");
        // A different edit to the same file: restoring the stash over it
        // would lose it, and git is the one that knows that.
        r.write("f.txt", b"one\nthree\n");

        let e = g.stash_apply(0).unwrap_err();
        assert!(e.contains("would be overwritten by merge"), "{e}");
    }

    #[test]
    fn a_pop_whose_apply_fails_leaves_the_stash_on_the_stack() {
        // The sequencing pop exists for is git's own: apply, then drop only
        // if the apply was clean. On conflict it keeps the entry and says so,
        // and this test is what stops this crate from ever trying to drop
        // separately — which is how a stash gets lost twice over.
        let r = with_dirty_tree("stash-pop-conflict");
        let g = r.open();
        g.stash_push(None).expect("pushes");
        r.write("f.txt", b"one\nthree\n");

        assert!(g.stash_pop(0).is_err());
        assert_eq!(g.stashes().unwrap().len(), 1, "kept, as git promised");
    }

    #[test]
    fn dropping_renumbers_from_the_top_so_an_index_never_lies_twice() {
        // Three pushes, two drops of index 0: what the second drop takes is
        // the former stash@{1}, because each verb re-derives its refname from
        // the index it is handed and git renumbers underneath. Holding the
        // old numbers across a write is exactly the bug this pins shut.
        let r = Scratch::new("stash-drop-renumber");
        r.write("seed.txt", b"seed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "init"]);
        for (n, text) in ["a", "b", "c"].iter().enumerate() {
            r.write("seed.txt", format!("{text}\n").as_bytes());
            r.git(&["stash", "push", "-q", "-m", &format!("number {n}")]);
        }
        let g = r.open();
        assert_eq!(g.stashes().unwrap().len(), 3);
        let former_two = g.stashes().unwrap()[2].commit.clone();

        g.stash_drop(0).expect("drops the newest");
        let stack = g.stashes().unwrap();
        assert_eq!(stack.len(), 2);
        assert_eq!(
            stack[0].commit,
            r.rev_parse("stash@{0}"),
            "the read agrees with git about who is on top now"
        );
        g.stash_drop(0).expect("drops again");
        let stack = g.stashes().unwrap();
        assert_eq!(stack.len(), 1, "the former stash@{{1}} went first");
        assert_eq!(
            stack[0].index, 0,
            "indices are positions, recomputed by the read"
        );
        assert_eq!(
            stack[0].message, "On main: number 0",
            "the oldest survived both drops, under git's own prefix"
        );
        assert_eq!(
            stack[0].commit, former_two,
            "stash@{{0}} IS the former stash@{{1}}"
        );

        // Dropping the last one empties the stack; addressing past its end is
        // git's error, surfaced rather than translated.
        g.stash_drop(0).expect("drops the last");
        assert!(g.stashes().unwrap().is_empty());
        let e = g.stash_drop(0).unwrap_err();
        assert!(e.contains("git stash drop"), "{e}");
    }

    // ----------------------------------------------------- the history verbs

    /// Two commits where the second rewrote `f.txt`, so HEAD~1 has content
    /// of its own to go back to.
    fn two_commits(name: &str) -> Scratch {
        let r = Scratch::new(name);
        r.write("f.txt", b"first\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "first"]);
        r.write("f.txt", b"second\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "second"]);
        r
    }

    #[test]
    fn the_three_reset_strengths_leave_different_parts_behind() {
        // Soft: the branch alone moves, and the abandoned commit's change is
        // sitting in the index as if just staged.
        let r = two_commits("reset-soft");
        r.write("f.txt", b"second, edited\n");
        r.git(&["add", "-A"]);
        let g = r.open();
        let first = r.rev_parse("HEAD~1");
        g.reset(ResetMode::Soft, b"HEAD~1").expect("resets");
        assert_eq!(r.rev_parse("HEAD"), first, "branch moved");
        let tree = g.status().unwrap();
        assert_eq!(tree.staged.len(), 1, "the step back is staged");
        assert_eq!(tree.unstaged.len(), 0);
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"second, edited\n",
            "the working tree never moved"
        );

        // Mixed: the index goes too, so the same change comes back unstaged.
        let r = two_commits("reset-mixed");
        let g = r.open();
        let second = r.rev_parse("HEAD");
        g.reset(ResetMode::Mixed, b"HEAD~1").expect("resets");
        assert_ne!(r.rev_parse("HEAD"), second);
        let tree = g.status().unwrap();
        assert_eq!(tree.staged.len(), 0, "nothing stayed staged");
        assert_eq!(tree.unstaged.len(), 1, "and nothing was lost either");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"second\n",
            "the working tree keeps its files"
        );
        // Every abandoned commit stays reachable through the reflog, which is
        // what makes soft and mixed recoverable and hard the odd one out.
        // The reflog abbreviates, so the abandoned sha is matched by prefix.
        assert!(
            g.reflog(5)
                .unwrap()
                .iter()
                .any(|e| second.starts_with(e.commit.as_str())),
            "the abandoned commit survived in the reflog"
        );

        // Hard: all three move, and the changes are gone from everywhere the
        // status reads.
        let r = two_commits("reset-hard");
        r.write("f.txt", b"unsaved work\n");
        let g = r.open();
        assert_eq!(g.log(5).unwrap().len(), 2);
        g.reset(ResetMode::Hard, b"HEAD~1").expect("resets");
        assert_eq!(g.log(5).unwrap().len(), 1, "history shortened");
        let tree = g.status().unwrap();
        assert_eq!(tree.staged.len() + tree.unstaged.len(), 0, "all quiet");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"first\n",
            "the file went back to what the target says"
        );
    }

    #[test]
    fn a_reset_aimed_at_a_bare_oid_moves_whatever_head_points_at() {
        // Named by its own object id, not a HEAD-relative spelling — the
        // shape a commits row carries. Detached, so the verb must move HEAD
        // itself rather than a branch under it.
        let r = two_commits("reset-detached");
        r.git(&["checkout", "-q", "--detach", "HEAD"]);
        let g = r.open();
        let target = r.rev_parse("HEAD~1");

        g.reset(ResetMode::Hard, target.as_bytes()).expect("resets");
        assert_eq!(r.rev_parse("HEAD"), target);
        match g.head().unwrap() {
            HeadState::Detached { commit } => assert_eq!(commit, target),
            other => panic!("detached expected, got {other:?}"),
        }
    }

    #[test]
    fn reset_and_revert_targets_beginning_with_a_dash_are_refused_before_git() {
        let r = two_commits("history-dash");
        let before = r.rev_parse("HEAD");
        let g = r.open();
        // A revspec spelled like an option would arrive in argv AS an option;
        // the guard answers in words instead of letting git guess.
        for mode in [ResetMode::Soft, ResetMode::Mixed, ResetMode::Hard] {
            let e = g.reset(mode, b"--hard").unwrap_err();
            assert!(e.contains("refused"), "{mode:?}: {e}");
        }
        let e = g.revert(b"-m 1").unwrap_err();
        assert!(e.contains("refused"), "{e}");
        assert_eq!(r.rev_parse("HEAD"), before, "nothing ran");
    }

    #[test]
    fn a_revert_lands_an_inverse_commit_and_leaves_the_tree_matching_the_parent() {
        let r = two_commits("revert-clean");
        let g = r.open();

        g.revert(b"HEAD").expect("reverts");
        assert_eq!(g.log(5).unwrap().len(), 3, "a third commit appeared");
        // The undo's tree is what history held two steps back — the state
        // before the undone commit existed.
        assert_eq!(r.rev_parse("HEAD^{tree}"), r.rev_parse("HEAD~2^{tree}"));
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"first\n",
            "what the reverted commit did, the undo undid"
        );
        let tree = g.status().unwrap();
        assert_eq!(
            tree.staged.len() + tree.unstaged.len(),
            0,
            "the revert committed itself"
        );
    }

    #[test]
    fn a_reverting_conflict_refuses_in_gits_own_words_and_changes_no_history() {
        let r = Scratch::new("revert-conflict");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);
        r.write("f.txt", b"one\ntwo\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "two"]);
        r.write("f.txt", b"ONE\nTWO\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "three"]);
        let g = r.open();

        // Undoing the middle commit means removing "two", which later work
        // rewrote into "TWO"; git stops and asks, and that question is the
        // answer this verb gives — verbatim, its own diagnosis included.
        let e = g.revert(r.rev_parse("HEAD~1").as_bytes()).unwrap_err();
        assert!(e.contains("could not revert"), "{e}");
        assert!(!g.status().unwrap().conflicts.is_empty(), "left conflicted");
        assert_eq!(g.log(5).unwrap().len(), 3, "nothing landed");
    }

    /// A side branch with three file-adding commits, checked back out to
    /// main: the shape every cherry-pick test below replays from.
    fn side_three(name: &str) -> (Scratch, String, String, String) {
        let r = Scratch::new(name);
        r.write("base.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "side"]);
        for (file, msg) in [
            ("one.txt", "one"),
            ("two.txt", "two"),
            ("three.txt", "three"),
        ] {
            r.write(file, format!("{msg}\n").as_bytes());
            r.git(&["add", "-A"]);
            r.git(&["commit", "-qm", msg]);
        }
        let (one, two, three) = (
            r.rev_parse("side~2"),
            r.rev_parse("side~1"),
            r.rev_parse("side"),
        );
        r.git(&["checkout", "-q", "main"]);
        (r, one, two, three)
    }

    #[test]
    fn a_cherry_pick_replays_the_commit_onto_head() {
        let (r, one, _, _) = side_three("pick-single");
        let g = r.open();
        let base = r.rev_parse("main");

        g.cherry_pick(one.as_bytes()).expect("picks");
        assert_eq!(r.rev_parse("HEAD~1"), base, "the pick lands on top");
        let log = g.log(5).unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].subject, "one", "git keeps the message");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"one.txt")).unwrap(),
            b"one\n",
            "and the tree rode along"
        );
        let tree = g.status().unwrap();
        assert_eq!(
            tree.staged.len() + tree.unstaged.len(),
            0,
            "the pick committed itself"
        );
    }

    #[test]
    fn a_cherry_pick_range_lands_in_clipboard_order() {
        // Oldest first, as the clipboard arranges a marked range: the log
        // reads newest-first, so the replay order is the log reversed.
        let (r, one, two, three) = side_three("pick-range");
        let g = r.open();

        g.cherry_pick_range(&[one.into_bytes(), two.into_bytes(), three.into_bytes()])
            .expect("picks");
        let log = g.log(5).unwrap();
        assert_eq!(log.len(), 4, "base plus three replays");
        assert_eq!(
            [&log[0].subject, &log[1].subject, &log[2].subject],
            [&"three".to_string(), &"two".to_string(), &"one".to_string()],
            "newest first, replay order preserved"
        );
        for (file, want) in [
            ("one.txt", &b"one\n"[..]),
            ("two.txt", &b"two\n"[..]),
            ("three.txt", &b"three\n"[..]),
        ] {
            assert_eq!(
                std::fs::read(join_raw(&r.0, file.as_bytes())).unwrap(),
                want,
                "{file} rode along"
            );
        }
    }

    #[test]
    fn a_cherry_pick_range_stops_mid_sequence_on_conflict() {
        let r = Scratch::new("pick-range-conflict");
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "side"]);
        r.write("g.txt", b"clean\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "clean"]);
        r.write("f.txt", b"side\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "clash"]);
        let (clean, clash) = (r.rev_parse("side~1"), r.rev_parse("side"));
        r.git(&["checkout", "-q", "main"]);
        r.write("f.txt", b"main\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "main-side"]);
        let g = r.open();

        // The clean pick lands; the clashing one stops the sequence with
        // git's own words and the sequencer standing for abort/continue.
        let e = g
            .cherry_pick_range(&[clean.into_bytes(), clash.into_bytes()])
            .unwrap_err();
        assert!(e.contains("could not apply"), "{e}");
        assert!(g.cherry_pick_in_progress(), "the remainder stands");
        let log = g.log(5).unwrap();
        assert_eq!(log.len(), 3, "base, main-side, and the clean pick");
        assert_eq!(log[0].subject, "clean");
        g.cherry_pick_abort().expect("aborts");
        assert!(!g.cherry_pick_in_progress());
    }

    #[test]
    fn cherry_picking_nothing_is_refused_before_git() {
        let r = two_commits("pick-empty-range");
        let before = r.rev_parse("HEAD");
        let e = r.open().cherry_pick_range(&[]).unwrap_err();
        assert!(e.contains("nothing copied"), "{e}");
        assert_eq!(r.rev_parse("HEAD"), before, "nothing ran");
    }

    #[test]
    fn cherry_picking_an_empty_commit_is_gits_refusal() {
        // An empty commit has no change to replay: git stops rather than
        // landing a duplicate, and the branch stands still. No `--allow-empty`
        // here — inventing an empty twin is not a pick. Unlike the merge
        // refusal below, this one *is* a state: git leaves CHERRY_PICK_HEAD
        // standing and asks for `--skip` or `--abort`, so the W5 lifecycle
        // finds a pick in progress with a clean tree and nothing to commit.
        let r = Scratch::new("pick-empty-commit");
        r.write("f.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
        let empty = r.rev_parse("HEAD");
        r.git(&["checkout", "-q", "HEAD~1"]);
        r.git(&["checkout", "-qb", "elsewhere"]);
        let g = r.open();

        let e = g.cherry_pick(empty.as_bytes()).unwrap_err();
        assert!(e.contains("empty"), "{e}");
        assert_eq!(g.log(5).unwrap().len(), 1, "nothing landed");
        assert!(
            g.cherry_pick_in_progress(),
            "the pick stands for the lifecycle to skip or abort"
        );
        let tree = g.status().unwrap();
        assert_eq!(
            tree.staged.len() + tree.unstaged.len(),
            0,
            "and there is nothing to resolve"
        );
        g.cherry_pick_abort().expect("aborts");
        assert!(!g.cherry_pick_in_progress());
        assert_eq!(g.log(5).unwrap().len(), 1, "still nothing landed");
    }

    #[test]
    fn a_cherry_pick_leaves_unrelated_dirty_work_alone() {
        // A dirty tree git's pick does not touch is not a reason to stop:
        // the pick lands and the dirty bytes are exactly what they were.
        let (r, one, _, _) = side_three("pick-dirty");
        r.write("dirty.txt", b"unsaved\n");
        let g = r.open();

        g.cherry_pick(one.as_bytes()).expect("picks past the dirt");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"dirty.txt")).unwrap(),
            b"unsaved\n",
            "untouched and uncommitted"
        );
        assert_eq!(g.log(5).unwrap()[0].subject, "one");
    }

    #[test]
    fn a_detached_checkout_of_a_commit_sha_moves_head_alone() {
        // The shape `commits.checkout` aims: a full sha, not a branch name —
        // HEAD detaches onto it while the branch tip stands still.
        let r = two_commits("checkout-detached");
        let g = r.open();
        let (tip, target) = (r.rev_parse("HEAD"), r.rev_parse("HEAD~1"));

        g.checkout(target.as_bytes()).expect("checks out");
        match g.head().unwrap() {
            HeadState::Detached { commit } => assert_eq!(commit, target),
            other => panic!("detached expected, got {other:?}"),
        };
        assert_eq!(
            r.git_os_out(&["rev-parse".into(), "main".into()]),
            format!("{tip}\n").into_bytes(),
            "the branch never moved"
        );
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"first\n",
            "the working tree went with HEAD"
        );
    }

    #[test]
    fn reset_author_hands_head_a_new_author_and_nothing_else() {
        // Committed under a foreign hand, re-authored to the current user:
        // `--reset-author` takes the committer, which the scratch config
        // fixed as gitten-test before the commit ever ran.
        let r = Scratch::new("reset-author");
        r.write("f.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&[
            "commit",
            "-qm",
            "mine",
            "--author=Someone Else <else@example.com>",
        ]);
        let g = r.open();
        let before = r.rev_parse("HEAD");

        g.reset_author().expect("re-authors");
        let after = r.rev_parse("HEAD");
        assert_ne!(after, before, "the commit was replaced");
        let who = String::from_utf8(r.git_os_out(&[
            "log".into(),
            "-1".into(),
            "--format=%an <%ae>".into(),
        ]))
        .unwrap();
        assert_eq!(who.trim(), "gitten-test <test@gitten.local>");
        let what =
            String::from_utf8(r.git_os_out(&["log".into(), "-1".into(), "--format=%s".into()]))
                .unwrap();
        assert_eq!(what.trim(), "mine", "the message stood still");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"x\n",
            "and so did the tree"
        );
    }

    #[test]
    fn reset_author_on_an_unborn_branch_is_refused() {
        let r = Scratch::new("reset-author-unborn");
        r.write("f.txt", b"x\n");
        let e = r.open().reset_author().unwrap_err();
        assert!(e.contains("no commits yet"), "{e}");
    }

    #[test]
    fn a_pick_into_the_dirty_file_it_touches_is_gits_refusal() {
        // The counterpart to the pick that steps past unrelated dirt: git
        // will not overwrite a local edit to a file the patch needs, and it
        // says so before touching anything. The dirty bytes are the proof —
        // a refusal that ate them would be worse than one that ran.
        let (r, one, _, _) = side_three("pick-dirty-clash");
        r.write("one.txt", b"mine, unsaved\n");
        let g = r.open();
        let before = r.rev_parse("HEAD");

        let e = g.cherry_pick(one.as_bytes()).unwrap_err();
        assert!(!e.is_empty(), "git refused, verbatim");
        assert_eq!(r.rev_parse("HEAD"), before, "history stood still");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"one.txt")).unwrap(),
            b"mine, unsaved\n",
            "the local edit was eaten"
        );
        assert!(!g.cherry_pick_in_progress(), "nothing stands to abort");
    }

    #[test]
    fn a_second_range_pick_inside_a_standing_one_is_refused_before_git() {
        // The sequencer holds one pick at a time; a second start would
        // disturb the first's plan, so the guard runs before any process.
        let r = Scratch::new("pick-range-twice");
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "side"]);
        r.write("f.txt", b"side\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "clash"]);
        let clash = r.rev_parse("side");
        r.git(&["checkout", "-q", "main"]);
        r.write("f.txt", b"main\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "main-side"]);
        let g = r.open();

        g.cherry_pick_range(&[clash.clone().into_bytes()])
            .unwrap_err();
        assert!(g.cherry_pick_in_progress(), "the conflict stands");
        let at = r.rev_parse("HEAD");
        let e = g.cherry_pick_range(&[clash.into_bytes()]).unwrap_err();
        assert!(e.contains("already in progress"), "{e}");
        assert_eq!(r.rev_parse("HEAD"), at, "the standing pick was disturbed");
        g.cherry_pick_abort().expect("aborts");
    }

    #[test]
    fn reset_author_leaves_the_standing_tree_exactly_where_it_was() {
        // The trap this verb exists to avoid: a bare `--amend` would fold
        // `staged.txt` into HEAD, so a keypress meant to fix a name would
        // commit somebody's work in progress. `--only` is what keeps the
        // staged path staged and HEAD's tree exactly what it was.
        let r = Scratch::new("reset-author-dirty");
        r.write("f.txt", b"x\n");
        r.git(&["add", "-A"]);
        r.git(&[
            "commit",
            "-qm",
            "mine",
            "--author=Someone Else <else@example.com>",
        ]);
        r.write("staged.txt", b"queued\n");
        r.git(&["add", "staged.txt"]);
        r.write("loose.txt", b"not yet\n");
        let g = r.open();
        let before = r.rev_parse("HEAD");

        g.reset_author().expect("re-authors past the dirt");
        assert_ne!(r.rev_parse("HEAD"), before, "the commit was replaced");
        let tree = g.status().unwrap();
        assert_eq!(tree.staged.len(), 1, "the staged file moved: {tree:?}");
        assert_eq!(tree.untracked.len(), 1, "the loose file moved: {tree:?}");
        assert_eq!(
            g.log(5).unwrap()[0].subject,
            "mine",
            "the message stood still"
        );
        let tracked = String::from_utf8(r.git_os_out(&[
            "ls-tree".into(),
            "--name-only".into(),
            "HEAD".into(),
        ]))
        .unwrap();
        assert_eq!(
            tracked.trim(),
            "f.txt",
            "the staged file was folded into HEAD"
        );
    }

    #[test]
    fn a_hard_reset_onto_the_root_shortens_history_to_one() {
        // The root is a legal reset target like any other commit — the one
        // edge where the branch keeps a commit but loses every descendant.
        let r = Scratch::new("reset-to-root");
        r.write("f.txt", b"first\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "root"]);
        let root = r.rev_parse("HEAD");
        for n in ["second", "third"] {
            r.write("f.txt", format!("{n}\n").as_bytes());
            r.git(&["add", "-A"]);
            r.git(&["commit", "-qm", n]);
        }
        let g = r.open();
        assert_eq!(g.log(5).unwrap().len(), 3);

        g.reset(ResetMode::Hard, root.as_bytes()).expect("resets");
        assert_eq!(g.log(5).unwrap().len(), 1, "history did not shorten");
        assert_eq!(r.rev_parse("HEAD"), root);
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"first\n",
            "the working tree did not follow"
        );
        assert_eq!(g.status().unwrap().staged.len(), 0, "and nothing is staged");
    }

    #[test]
    fn reverting_the_root_commit_leaves_an_empty_tree() {
        // The root has no parent to diff against, but its inverse is still
        // well-defined: everything it added, removed.
        let r = Scratch::new("revert-root");
        r.write("f.txt", b"only\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "root"]);
        let g = r.open();

        g.revert(b"HEAD").expect("reverts the root");
        let log = g.log(5).unwrap();
        assert_eq!(log.len(), 2);
        assert!(!join_raw(&r.0, b"f.txt").exists(), "the file is gone");
        let tree = g.status().unwrap();
        assert_eq!(
            tree.staged.len() + tree.unstaged.len(),
            0,
            "the undo committed itself"
        );
    }

    #[test]
    fn a_merge_commit_is_not_reverted_or_picked_without_a_parent() {
        // `-m` names which parent the inverse is taken against; these verbs
        // do not take one — a merge through them is git's refusal, verbatim,
        // and the history it would have rewritten stands still. The
        // mainline-aware variants are a later slice's work, said here so the
        // refusal is a documented gap and not a mystery.
        let r = Scratch::new("merge-no-mainline");
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "side"]);
        r.write("f.txt", b"side\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "side"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("g.txt", b"main\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "main"]);
        r.git(&["merge", "--no-ff", "-qm", "merge", "side"]);
        let g = r.open();
        let merge = r.rev_parse("HEAD");
        assert_eq!(g.log(5).unwrap().len(), 4);

        let e = g.revert(merge.as_bytes()).unwrap_err();
        assert!(e.contains("-m"), "{e}");
        let e = g.cherry_pick(merge.as_bytes()).unwrap_err();
        assert!(!e.is_empty(), "git refused the pick too");
        // The failed pick leaves no sequencer behind: a refusal is not a
        // state, and the lifecycle has nothing to carry.
        assert!(!g.cherry_pick_in_progress());
        assert_eq!(r.rev_parse("HEAD"), merge, "history stood still");
    }

    #[test]
    fn an_amend_replaces_head_with_new_message_and_staged_content() {
        let r = two_commits("amend-roundtrip");
        let old = r.rev_parse("HEAD");
        let parent = r.rev_parse("HEAD~1");
        r.write("f.txt", b"second, amended\n");
        r.git(&["add", "-A"]);

        let message = "second, rewritten\n\nwith a body & \"quotes\"\n";
        let sha = r.open().amend(message).expect("amends");
        assert_eq!(sha, r.rev_parse("HEAD"));
        assert_ne!(sha, old, "the commit was replaced, not kept");
        assert_eq!(r.rev_parse("HEAD~1"), parent, "the parent stood still");

        // The stored bytes, read back through git itself — %B is the whole
        // message, body included. git appends the one final newline it
        // promises every commit; everything else is verbatim.
        let raw = String::from_utf8(r.git_os_out(&[
            "show".into(),
            "-s".into(),
            "--format=%B".into(),
            sha.into(),
        ]))
        .unwrap();
        assert_eq!(raw.trim_end_matches('\n'), message.trim_end_matches('\n'));
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"second, amended\n",
            "the index rode along"
        );
    }

    #[test]
    fn an_unborn_or_empty_amend_is_refused_before_any_process_runs() {
        let r = Scratch::new("amend-unborn");
        r.write("f.txt", b"x\n");
        let g = r.open();
        match g.head().unwrap() {
            HeadState::Branch { commit: None, .. } => {}
            other => panic!("unborn expected, got {other:?}"),
        }
        let e = g.amend("too soon").unwrap_err();
        assert!(e.contains("no commits yet"), "{e}");
        assert!(g.log(1).is_err() || g.log(1).unwrap().is_empty());

        // Same refusal an empty commit gets: said here, not discovered in a
        // hook's output afterwards.
        let r = two_commits("amend-empty");
        let sha = r.rev_parse("HEAD");
        for empty in ["", "  \n\t"] {
            let e = r.open().amend(empty).unwrap_err();
            assert!(e.contains("message"), "{empty:?}: {e}");
        }
        assert_eq!(r.rev_parse("HEAD"), sha, "the refusals left HEAD alone");
    }

    // ------------------------------------------------------ the sync verbs

    /// The tracking pair the branches read reports for `main`, as counts.
    fn main_counts(r: &Scratch) -> (Option<u32>, Option<u32>) {
        branch(&r.open().branches().unwrap(), "main")
            .upstream
            .as_ref()
            .map(|u| (u.ahead, u.behind))
            .expect("main tracks origin")
    }

    #[test]
    fn a_first_push_sets_the_upstream_and_a_second_leaves_it_alone() {
        let origin = Scratch::bare("sync-upstream-origin");
        let r = Scratch::new("sync-upstream");
        r.write("seed.txt", b"seed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "seed"]);
        r.git(&[
            "remote",
            "add",
            "origin",
            &format!("{}", origin.0.display()),
        ]);

        let g = r.open();
        g.push(b"origin", b"main").expect("the first push");

        // The remote holds what was sent, and the branch now tracks it —
        // measured through the same branches read that made the decision.
        assert_eq!(origin.rev_parse("refs/heads/main"), r.rev_parse("main"));
        let branches = g.branches().unwrap();
        let up = branch(&branches, "main")
            .upstream
            .as_ref()
            .expect("the first push set it");
        assert_eq!(up.remote.as_bytes(), b"origin");
        assert_eq!(up.branch.as_bytes(), b"main");
        assert_eq!((up.ahead, up.behind), (Some(0), Some(0)));

        // And a second push does not touch the configuration it found: the
        // tracking pair is still exactly the pair the first push wrote.
        let config = ["config".into(), "--get-regexp".into(), "^branch\\.".into()];
        let before = r.git_os_out(&config);
        assert!(!before.is_empty(), "the config exists to be left alone");
        g.push(b"origin", b"main").expect("the second push");
        assert_eq!(
            r.git_os_out(&config),
            before,
            "an existing upstream is none of a push's business"
        );
    }

    #[test]
    fn a_pushed_tag_lands_on_the_remote_not_a_branch_of_the_same_name() {
        let origin = Scratch::bare("tag-push-origin");
        let r = Scratch::new("tag-push");
        r.write("seed.txt", b"seed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "seed"]);
        r.git(&["branch", "v1"]);
        r.git(&["tag", "v1"]);
        r.git(&[
            "remote",
            "add",
            "origin",
            &format!("{}", origin.0.display()),
        ]);

        r.open().push_tag(b"origin", b"v1").expect("the tag pushes");

        assert_eq!(
            origin.rev_parse("refs/tags/v1"),
            r.rev_parse("refs/tags/v1"),
            "the tag arrived"
        );
        assert!(
            origin
                .git_os_out(&["for-each-ref".into(), "refs/heads/v1".into()])
                .is_empty(),
            "the branch of the same name stayed home"
        );
    }

    #[test]
    fn deleting_a_remote_branch_leaves_the_local_branch_standing() {
        let origin = Scratch::bare("remote-delete-origin");
        let r = Scratch::new("remote-delete");
        r.write("seed.txt", b"seed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "seed"]);
        r.git(&["branch", "doomed"]);
        r.git(&[
            "remote",
            "add",
            "origin",
            &format!("{}", origin.0.display()),
        ]);
        r.git(&["push", "-q", "origin", "doomed"]);

        r.open()
            .delete_remote_branch(b"origin", b"doomed")
            .expect("the remote branch deletes");

        assert!(
            origin
                .git_os_out(&["for-each-ref".into(), "refs/heads/doomed".into()])
                .is_empty(),
            "the remote ref is gone"
        );
        assert_eq!(
            r.rev_parse("refs/heads/doomed"),
            r.rev_parse("HEAD"),
            "the local branch never moved"
        );
    }

    #[test]
    fn move_head_walks_back_a_commit_and_leaves_tree_and_index() {
        let r = Scratch::new("move-head");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);
        r.write("f.txt", b"two\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "two"]);
        // Uncommitted work on both sides of the index: the promise is that
        // neither moves — bytes below, staged and unstaged alike.
        r.write("f.txt", b"two-and-a-half\n");
        r.git(&["add", "-A"]);
        r.write("f.txt", b"two-and-three-quarters\n");

        let g = r.open();
        let back = r.rev_parse("HEAD~1");
        g.move_head(back.as_bytes(), "gitten: undo")
            .expect("the walk back");

        assert_eq!(r.rev_parse("HEAD"), back, "the branch moved");
        assert_eq!(r.rev_parse("HEAD"), r.rev_parse("main"));
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"two-and-three-quarters\n",
            "the working tree is untouched"
        );
        assert_eq!(
            r.git_os_out(&["diff".into(), "--cached".into(), "--name-only".into()]),
            b"f.txt\n".as_slice(),
            "the index still holds what was staged"
        );
    }

    #[test]
    fn move_head_writes_the_sentence_it_was_given() {
        let r = Scratch::new("move-head-message");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);

        let g = r.open();
        let back = r.rev_parse("HEAD");
        r.write("f.txt", b"two\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "two"]);
        g.move_head(back.as_bytes(), "gitten: undo")
            .expect("the walk back");

        let log = g.reflog(1).expect("the reflog reads");
        assert_eq!(log[0].message, "gitten: undo", "the exact sentence");
        assert_eq!(log[0].selector, "HEAD@{0}");
    }

    #[test]
    fn move_head_refuses_a_dash_revision() {
        let r = Scratch::new("move-head-dash");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);
        let before = r.rev_parse("HEAD");
        let e = r.open().move_head(b"-x", "gitten: undo").unwrap_err();
        assert!(e.contains("never begins"), "{e}");
        assert_eq!(r.rev_parse("HEAD"), before, "nothing moved");
    }

    #[test]
    fn a_fast_forward_pull_moves_the_branch_and_the_tree() {
        let (r, origin) = upstream_fixture("sync-ff");
        // The other machine moves; this side has not.
        let twin = Scratch::cloned(&origin.0, "sync-ff-twin");
        twin.write("t.txt", b"theirs\n");
        twin.git(&["add", "-A"]);
        twin.git(&["commit", "-qm", "theirs"]);
        twin.git(&["push", "-q", "origin", "main"]);

        r.open().pull().expect("a clean fast-forward");

        assert_eq!(r.rev_parse("HEAD"), twin.rev_parse("HEAD"));
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"t.txt")).unwrap(),
            b"theirs\n",
            "the working tree came along, as a pull owes"
        );
    }

    #[test]
    fn a_diverged_pull_refuses_verbatim_and_touches_nothing() {
        let (r, origin) = upstream_fixture("sync-diverged");
        // Ours: a commit only this side has.
        r.write("ours.txt", b"ours\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "ours"]);
        // Theirs: a commit only the remote has, already fetched.
        let twin = Scratch::cloned(&origin.0, "sync-diverged-twin");
        twin.write("theirs.txt", b"theirs\n");
        twin.git(&["add", "-A"]);
        twin.git(&["commit", "-qm", "theirs"]);
        twin.git(&["push", "-q", "origin", "main"]);
        r.git(&["fetch", "-q", "origin"]);

        let ours = r.rev_parse("HEAD");
        let err = r.open().pull().unwrap_err();
        assert!(
            err.to_lowercase().contains("fast-forward"),
            "git's own refusal, verbatim: {err}"
        );

        // Refused means refused: HEAD stays on our commit, their commit is
        // nowhere in our history, and both working-tree files are exactly
        // as the tree held them. No auto-rebase tidies this up behind the
        // reader's back.
        assert_eq!(r.rev_parse("HEAD"), ours);
        assert!(!join_raw(&r.0, b"theirs.txt").exists());
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"ours.txt")).unwrap(),
            b"ours\n"
        );
    }

    // --------------------------------------------------------- operations
    // Merge, rebase, cherry-pick and revert stopping mid-flight: state on
    // disk a *later* client must see, sides a human must choose, and
    // continue/abort/skip semantics that are git's, not ours.

    /// A repository with `ours`/`theirs` branches having diverged over one
    /// file, so `git merge theirs` stops with exactly one conflicted path.
    fn conflicted_merge(name: &str) -> Scratch {
        let r = Scratch::new(name);
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "theirs"]);
        r.write("f.txt", b"theirs\n");
        r.git(&["commit", "-aqm", "theirs"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("f.txt", b"ours\n");
        r.git(&["commit", "-aqm", "ours"]);
        r.git_failing(&["merge", "theirs"]);
        r
    }

    #[test]
    fn a_stopped_merge_reports_its_kind_and_its_unmerged_count() {
        let r = conflicted_merge("operation-merge");
        let g = r.open();
        let operation = g.operation().expect("a merge is standing");
        assert_eq!(operation.kind, gitten_core::operation::Kind::Merge);
        assert_eq!(operation.conflicts, 1);
        assert!(g.merge_in_progress());
        // Only one kind stands, and the others say so:
        assert!(!g.rebase_in_progress());
        assert!(!g.cherry_pick_in_progress());
        assert!(!g.revert_in_progress());
        assert!(!operation.can_skip(), "a merge has no skip");
    }

    #[test]
    fn an_externally_started_merge_is_seen_by_a_fresh_client() {
        // The state came from git itself, not from any Repo method: the
        // detection is disk truth, so a client opened later sees it.
        let r = conflicted_merge("operation-external");
        let seen = r.open().operation().expect("the standing merge");
        assert_eq!(seen.kind, gitten_core::operation::Kind::Merge);
    }

    #[test]
    fn a_second_merge_refuses_while_one_stands() {
        let r = conflicted_merge("operation-second-merge");
        let err = r.open().merge(b"theirs", false).unwrap_err();
        assert!(
            err.contains("a merge is in progress"),
            "the refusal names the way out: {err}"
        );
    }

    #[test]
    fn a_merge_resolved_ours_and_continued_makes_the_merge_commit() {
        let r = conflicted_merge("operation-merge-ours");
        let g = r.open();
        g.resolve(b"f.txt", Side::Ours).expect("resolve");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"ours\n",
            "ours' bytes are the answer"
        );
        g.merge_continue().expect("continue");
        assert!(g.operation().is_none(), "the merge is over");
        // A real merge commit: two parents, and the tree holds our side.
        let parents = String::from_utf8(r.git_os_out(&[
            "rev-list".into(),
            "--parents".into(),
            "-n".into(),
            "1".into(),
            "HEAD".into(),
        ]))
        .unwrap();
        assert_eq!(parents.split_whitespace().count(), 3, "HEAD + two parents");
        assert_eq!(std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(), b"ours\n");
    }

    #[test]
    fn a_merge_resolved_both_carries_both_sides_into_the_commit() {
        let r = conflicted_merge("operation-merge-both");
        let g = r.open();
        g.resolve(b"f.txt", Side::Both).expect("resolve");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"ours\ntheirs\n",
            "stage 2 then stage 3, one boundary"
        );
        g.merge_continue().expect("continue");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"ours\ntheirs\n"
        );
    }

    #[test]
    fn a_merge_resolved_theirs_takes_the_other_side() {
        let r = conflicted_merge("operation-merge-theirs");
        let g = r.open();
        g.resolve(b"f.txt", Side::Theirs).expect("resolve");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"theirs\n"
        );
        g.merge_continue().expect("continue");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"theirs\n"
        );
    }

    #[test]
    fn a_merge_resolved_keep_records_the_working_tree() {
        let r = conflicted_merge("operation-merge-keep");
        let g = r.open();
        // A human's own answer, conflict markers and all: Keep records it,
        // it does not second-guess it.
        std::fs::write(join_raw(&r.0, b"f.txt"), b"hand-written\n").unwrap();
        g.resolve(b"f.txt", Side::Keep).expect("resolve");
        g.merge_continue().expect("continue");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"hand-written\n"
        );
    }

    #[test]
    fn a_merge_abort_puts_everything_back_where_it_started() {
        let r = conflicted_merge("operation-merge-abort");
        let ours = r.rev_parse("HEAD");
        r.open().merge_abort().expect("abort");
        assert_eq!(r.rev_parse("HEAD"), ours);
        assert_eq!(std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(), b"ours\n");
        assert!(r.open().operation().is_none());
    }

    #[test]
    fn a_squash_merge_stages_the_collision_and_offers_no_continue() {
        // A branch whose change does not conflict: the squash stages it and
        // commits nothing — which is why there is no merge state standing.
        let r = Scratch::new("operation-squash");
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "side"]);
        r.write("g.txt", b"side\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "side"]);
        r.git(&["checkout", "-q", "main"]);
        r.open().merge(b"side", true).expect("squash");
        assert!(
            r.open().operation().is_none(),
            "a squash leaves no merge state"
        );
        // The collision is staged and uncommitted.
        let staged = r
            .open()
            .status()
            .unwrap()
            .staged
            .iter()
            .any(|e| e.path.as_bytes() == b"g.txt");
        assert!(staged, "the squash staged side's file");
        let err = r.open().merge_continue().unwrap_err();
        assert!(
            err.to_lowercase().contains("merge"),
            "git names the missing MERGE_HEAD: {err}"
        );
    }

    #[test]
    fn a_rebase_stopped_on_a_conflict_skips_the_stopped_commit() {
        let r = Scratch::new("operation-rebase-skip");
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "topic"]);
        r.write("f.txt", b"topic\n");
        r.git(&["commit", "-aqm", "topic one"]);
        r.write("other.txt", b"other\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "topic two"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("f.txt", b"main\n");
        r.git(&["commit", "-aqm", "main moves f"]);
        r.git(&["checkout", "-q", "topic"]);
        r.git_failing(&["rebase", "main"]);

        let g = r.open();
        let operation = g.operation().expect("the rebase is standing");
        assert_eq!(operation.kind, gitten_core::operation::Kind::Rebase);
        assert!(operation.can_skip(), "a rebase has a skip");

        g.rebase_skip().expect("skip");
        assert!(g.operation().is_none(), "the rebase finished");
        // The skipped commit's changes are gone; the next commit's arrived.
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"main\n",
            "topic one left the branch"
        );
        assert!(join_raw(&r.0, b"other.txt").exists(), "topic two replayed");
    }

    #[test]
    fn a_revert_stopped_on_a_conflict_resolves_theirside_and_continues() {
        let r = Scratch::new("operation-revert");
        r.write("f.txt", b"one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "one"]);
        let one = r.rev_parse("HEAD");
        r.write("f.txt", b"one\ntwo\n");
        r.git(&["commit", "-aqm", "two"]);
        // Reverting 'one' wants the file gone; the tree since edited it.
        r.git_failing(&["revert", &one]);

        let g = r.open();
        let operation = g.operation().expect("the revert is standing");
        assert_eq!(operation.kind, gitten_core::operation::Kind::Revert);
        assert!(!operation.can_skip());

        // Theirs is the revert's own answer: the file's removal. Our side's
        // stage does not exist for the deletion, so the rm records it.
        g.resolve(b"f.txt", Side::Theirs).expect("resolve");
        assert!(!join_raw(&r.0, b"f.txt").exists());
        g.revert_continue().expect("continue");
        assert!(g.operation().is_none());
        // The inverse commit: 'one' is no longer in the tree's files.
        let content = String::from_utf8(r.git_os_out(&[
            "ls-tree".into(),
            "--name-only".into(),
            "HEAD".into(),
        ]))
        .unwrap();
        assert!(
            !content.lines().any(|line| line == "f.txt"),
            "the reverted file is gone from the tree"
        );
    }

    #[test]
    fn a_cherry_pick_conflict_resolves_ours_and_continues() {
        let r = Scratch::new("operation-cherry-pick");
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "side"]);
        r.write("f.txt", b"side\n");
        r.git(&["commit", "-aqm", "side edit"]);
        let pick = r.rev_parse("HEAD");
        r.git(&["checkout", "-q", "main"]);
        r.write("f.txt", b"main\n");
        r.git(&["commit", "-aqm", "main edit"]);
        r.open().cherry_pick(pick.as_bytes()).unwrap_err();

        let g = r.open();
        let operation = g.operation().expect("the pick is standing");
        assert_eq!(operation.kind, gitten_core::operation::Kind::CherryPick);
        // Both sides: a resolution that changes the tree, so the continued
        // pick is a real commit and not the empty one git refuses to make.
        g.resolve(b"f.txt", Side::Both).expect("resolve");
        g.cherry_pick_continue().expect("continue");
        assert!(g.operation().is_none());
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"main\nside\n"
        );
    }

    /// A merge that stopped on a two-region conflict in `f.txt` and a
    /// second conflicted file `other.txt` — the world the region answers
    /// are aimed at, where answering one file must not resolve the other.
    fn two_region_conflict(name: &str) -> Scratch {
        // A five-line gap between the edits: git folds two conflicts whose
        // unchanged gap is too small into one region, and this fixture is
        // about two regions.
        let r = Scratch::new(name);
        r.write("f.txt", b"top\nmid1\nmid2\nmid3\nmid4\nmid5\ntail\n");
        r.write("other.txt", b"same on both sides\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "theirs"]);
        r.write(
            "f.txt",
            b"top\ntheirs one\nmid1\nmid2\nmid3\nmid4\nmid5\ntheirs two\ntail\n",
        );
        r.write("other.txt", b"changed by theirs\n");
        r.git(&["commit", "-aqm", "theirs"]);
        r.git(&["checkout", "-q", "main"]);
        r.write(
            "f.txt",
            b"top\nours one\nmid1\nmid2\nmid3\nmid4\nmid5\nours two\ntail\n",
        );
        r.write("other.txt", b"changed by ours\n");
        r.git(&["commit", "-aqm", "ours"]);
        r.git_failing(&["merge", "theirs"]);
        r
    }

    #[test]
    fn region_answers_write_the_combined_file_and_stage_it() {
        let r = two_region_conflict("merge-hunks-answers");
        let g = r.open();
        // The parse is what git wrote, two regions, no base (no diff3).
        let file = g.conflict_file(b"f.txt").expect("the conflicted file");
        assert_eq!(file.regions.len(), 2);
        let stages = g.unmerged(b"f.txt").expect("the stages");
        assert_eq!(
            stages.iter().map(|s| s.stage).collect::<Vec<_>>(),
            vec![1, 2, 3],
            "base, ours and theirs are what a merge holds"
        );

        // Ours in region one; region two keeps its markers.
        g.resolve_hunks(b"f.txt", &[(0, gitten_core::conflict::Answer::Ours)])
            .expect("the answer");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"top\nours one\nmid1\nmid2\nmid3\nmid4\nmid5\n<<<<<<< HEAD\nours two\n=======\ntheirs two\n>>>>>>> theirs\ntail\n",
        );
        // Staged, and no longer unmerged: git's own shape for a path whose
        // stages collapsed under `git add`.
        let status =
            String::from_utf8(r.git_os_out(&["status".into(), "--porcelain".into()])).unwrap();
        assert!(
            status.contains("M  f.txt"),
            "the answered file is staged: {status:?}"
        );
        assert!(g.unmerged(b"f.txt").unwrap().is_empty());

        // The other conflicted file was not touched by f.txt's answer.
        assert_eq!(g.unmerged(b"other.txt").unwrap().len(), 3);
    }

    #[test]
    fn a_nested_file_refuses_hunk_answers_and_keeps_its_bytes() {
        // Real git never writes nested markers, so the scratch conflict's
        // file is overwritten by hand; the unmerged stages are left
        // standing, which is exactly the merge-inside-a-rebase state.
        let r = two_region_conflict("merge-hunks-nested");
        let nested: &[u8] = b"<<<<<<<<< outer\nouter ours\n<<<<<<< inner\ninner ours\n=======\ninner theirs\n>>>>>>> inner\nouter theirs\n=========\nouter theirs side\n>>>>>>>>> outer\n";
        r.write("f.txt", nested);
        let g = r.open();
        let file = g.conflict_file(b"f.txt").expect("the conflicted file");
        assert!(file.is_nested(), "the fixture is not nested: {file:?}");
        let err = g
            .resolve_hunks(b"f.txt", &[(0, gitten_core::conflict::Answer::Ours)])
            .unwrap_err();
        assert!(err.contains("resolve it whole"), "{err:?}");
        // A refusal changes nothing: the bytes are the conflict still,
        // and the stages still stand.
        assert_eq!(std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(), nested);
        assert_eq!(g.unmerged(b"f.txt").unwrap().len(), 3);
    }

    #[test]
    fn an_undo_puts_the_bytes_and_the_stages_back() {
        let r = two_region_conflict("merge-hunks-undo");
        let g = r.open();
        let before = g.conflict_file(b"f.txt").unwrap();
        let stages = g.unmerged(b"f.txt").unwrap();

        g.resolve_hunks(b"f.txt", &[(0, gitten_core::conflict::Answer::Both)])
            .expect("the answer");
        assert!(g.unmerged(b"f.txt").unwrap().is_empty());

        g.restore_conflict(b"f.txt", before.bytes.clone(), &stages)
            .expect("the undo");
        // The bytes are the conflict again, byte for byte, and the stages
        // are in the index — the path is unmerged in git's own eyes, which
        // `git status` spells `UU`.
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            before.bytes,
        );
        assert_eq!(g.unmerged(b"f.txt").unwrap().len(), 3);
        let status =
            String::from_utf8(r.git_os_out(&["status".into(), "--porcelain".into()])).unwrap();
        assert!(
            status.contains("UU f.txt"),
            "the undo re-merged: {status:?}"
        );
    }

    #[test]
    fn a_stale_region_answer_refuses_before_anything_is_written() {
        let r = two_region_conflict("merge-hunks-stale");
        let g = r.open();
        let before = g.conflict_file(b"f.txt").unwrap();
        let err = g
            .resolve_hunks(b"f.txt", &[(5, gitten_core::conflict::Answer::Ours)])
            .unwrap_err();
        assert!(
            err.contains("moved under the keyboard"),
            "the refusal names the staleness: {err}"
        );
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            before.bytes,
            "a refused answer wrote nothing"
        );
        assert_eq!(g.unmerged(b"f.txt").unwrap().len(), 3);
    }

    #[test]
    fn a_file_whose_markers_are_gone_refuses_region_answers() {
        let r = two_region_conflict("merge-hunks-resolved");
        let g = r.open();
        g.resolve_hunks(b"f.txt", &[(0, gitten_core::conflict::Answer::Ours)])
            .expect("the first answer");
        g.resolve_hunks(b"f.txt", &[(0, gitten_core::conflict::Answer::Ours)])
            .expect("the second answer");
        let err = g
            .resolve_hunks(b"f.txt", &[(0, gitten_core::conflict::Answer::Ours)])
            .unwrap_err();
        assert!(
            err.contains("no conflict markers"),
            "the refusal says the file is whole: {err}"
        );
    }

    #[test]
    fn a_delete_modify_side_takes_the_rm_only_where_the_stage_is_gone() {
        // Theirs deleted the file; ours edited it. `DU` in git's own
        // spelling: stage 2 exists, stage 3 does not.
        let r = Scratch::new("merge-hunks-delete-modify");
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "theirs"]);
        r.git(&["rm", "-q", "f.txt"]);
        r.git(&["commit", "-aqm", "theirs deleted it"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("f.txt", b"ours kept it\n");
        r.git(&["commit", "-aqm", "ours edited it"]);
        r.git_failing(&["merge", "theirs"]);

        let g = r.open();
        let stages = g.unmerged(b"f.txt").unwrap();
        assert_eq!(
            stages.iter().map(|s| s.stage).collect::<Vec<_>>(),
            vec![1, 2],
            "base and ours exist; theirs' deletion has no stage"
        );
        // Ours' stage exists: checkout answers, and no rm ever runs.
        g.resolve(b"f.txt", Side::Ours).expect("resolve ours");
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"f.txt")).unwrap(),
            b"ours kept it\n",
        );
        // Theirs' answer *is* the deletion — and by now the first answer
        // collapsed the stages, so the rider falls to the rm on a file
        // that is there to remove.
        g.resolve(b"f.txt", Side::Theirs).expect("resolve theirs");
        assert!(!join_raw(&r.0, b"f.txt").exists());
    }

    #[test]
    fn pulling_without_an_upstream_refuses_in_gits_own_words() {
        let origin = Scratch::bare("sync-noupstream-origin");
        let r = Scratch::new("sync-noupstream");
        r.write("seed.txt", b"seed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "seed"]);
        // A remote, but no `-u`: nothing says where main pulls from.
        r.git(&[
            "remote",
            "add",
            "origin",
            &format!("{}", origin.0.display()),
        ]);

        let seed = r.rev_parse("HEAD");
        let err = r.open().pull().unwrap_err();
        assert!(
            err.to_lowercase().contains("tracking information"),
            "git's own sentence names the missing configuration: {err}"
        );
        assert_eq!(r.rev_parse("HEAD"), seed, "refused, so unmoved");
    }

    #[test]
    fn a_fetch_updates_exactly_the_remote_tracking_refs() {
        let (r, origin) = upstream_fixture("sync-fetch");
        let twin = Scratch::cloned(&origin.0, "sync-fetch-twin");
        twin.write("t.txt", b"t\n");
        twin.git(&["add", "-A"]);
        twin.git(&["commit", "-qm", "theirs"]);
        twin.git(&["push", "-q", "origin", "main"]);

        // Before the fetch the local view cannot know: in sync at 0/0,
        // because the tracking ref still names yesterday's commit.
        assert_eq!(main_counts(&r), (Some(0), Some(0)));
        r.open().fetch(Some(b"origin")).expect("the fetch");

        // After: the ref moved and the count arrived with it — behind is
        // the fetch's whole story, told without touching anything else.
        assert_eq!(
            r.rev_parse("refs/remotes/origin/main"),
            twin.rev_parse("HEAD")
        );
        assert_eq!(main_counts(&r), (Some(0), Some(1)));
        assert_eq!(
            std::fs::read(join_raw(&r.0, b"seed.txt")).unwrap(),
            b"seed\n",
            "a fetch never touches the working tree"
        );
    }

    #[test]
    fn a_nameless_fetch_takes_every_remote_at_once() {
        let a = Scratch::bare("sync-all-a");
        let b = Scratch::bare("sync-all-b");
        let r = Scratch::new("sync-all");
        r.write("seed.txt", b"seed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "seed"]);
        for (name, remote) in [("a", &a), ("b", &b)] {
            r.git(&["remote", "add", name, &format!("{}", remote.0.display())]);
            r.git(&["push", "-q", name, "main"]);
        }
        // Each remote gains a branch of its own, pushed by its own twin, and
        // the twin's commit is what the local tracking ref must come to name.
        let mut theirs = Vec::new();
        for (name, remote) in [("a", &a), ("b", &b)] {
            let twin = Scratch::cloned(&remote.0, &format!("sync-all-{name}-twin"));
            twin.write("x.txt", b"x\n");
            twin.git(&["add", "-A"]);
            twin.git(&["commit", "-qm", "ahead"]);
            twin.git(&["push", "-q", "origin", &format!("main:side-{name}")]);
            theirs.push((
                format!("refs/remotes/{name}/side-{name}"),
                twin.rev_parse("HEAD"),
            ));
        }

        r.open().fetch(None).expect("fetches everything");

        // Named on neither command line: both tracking refs moved anyway,
        // which is what `--all` was spelled for.
        for (refname, oid) in &theirs {
            assert_eq!(&r.rev_parse(refname), oid, "{refname} arrived");
        }
    }

    #[test]
    fn ahead_and_behind_move_through_fetch_pull_commit_and_push_end_to_end() {
        let (r, origin) = upstream_fixture("sync-counts");
        let twin = Scratch::cloned(&origin.0, "sync-counts-twin");
        twin.write("t.txt", b"t\n");
        twin.git(&["add", "-A"]);
        twin.git(&["commit", "-qm", "theirs"]);
        twin.git(&["push", "-q", "origin", "main"]);
        let g = r.open();

        // Fetch: the remote's move becomes visible as behind.
        g.fetch(Some(b"origin")).expect("fetch");
        assert_eq!(main_counts(&r), (Some(0), Some(1)), "behind, seen");

        // Pull: the distance closes to nothing, on both sides of the pair.
        g.pull().expect("fast-forward");
        assert_eq!(main_counts(&r), (Some(0), Some(0)));

        // A local commit opens the other direction: what a push would send.
        r.write("mine.txt", b"mine\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "mine"]);
        assert_eq!(main_counts(&r), (Some(1), Some(0)), "ahead, earned");

        // Push closes it — and does not reopen behind, because sending is
        // all a push does.
        g.push(b"origin", b"main").expect("push");
        assert_eq!(main_counts(&r), (Some(0), Some(0)));
        assert_eq!(origin.rev_parse("refs/heads/main"), r.rev_parse("main"));
    }

    #[test]
    fn sync_names_beginning_with_a_dash_are_refused_before_git_sees_them() {
        let (r, _) = upstream_fixture("sync-dash");
        let g = r.open();
        // `--upload-pack` runs a program of its choosing; a remote spelled
        // to look like one is precisely why the guard stands ahead of argv.
        let e = g.fetch(Some(b"--upload-pack=touch /tmp/x")).unwrap_err();
        assert!(e.contains("refused"), "{e}");
        let e = g.push(b"-oProxyCommand=x", b"main").unwrap_err();
        assert!(e.contains("refused"), "{e}");
        let e = g.push(b"origin", b"-b").unwrap_err();
        assert!(e.contains("refused"), "{e}");

        // And nothing ran: HEAD never moved, no process answered any of it.
        assert_eq!(r.rev_parse("HEAD"), r.rev_parse("main"));
    }

    // ------------------------------------------------------------- the rebase

    use gitten_core::rebase::{Action, Line, Plan, Rewrite, TodoScript};

    /// A straight line of work over separate files: `base`, then three
    /// commits each adding its own file, so a rewrite that loses content
    /// shows in the tree and not only in the log.
    fn linear_repo(name: &str) -> Scratch {
        let s = Scratch::new(name);
        s.write("base.txt", b"base\n");
        s.git(&["add", "-A"]);
        s.git(&["commit", "-qm", "base"]);
        for (file, body, msg) in [
            ("one.txt", &b"one\n"[..], "one"),
            ("two.txt", &b"two\n"[..], "two"),
            ("three.txt", &b"three\n"[..], "three"),
        ] {
            s.write(file, body);
            s.git(&["add", "-A"]);
            s.git(&["commit", "-qm", msg]);
        }
        s
    }

    fn subjects(r: &Scratch) -> Vec<String> {
        let out = r.git_os_out(&["log".into(), "--format=%s".into(), "--topo-order".into()]);
        String::from_utf8_lossy(&out)
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The full message of the commit a rev names — squash's concat rules
    /// live here and nowhere else.
    fn body_of(r: &Scratch, rev: &str) -> String {
        let out = r.git_os_out(&["log".into(), "-1".into(), "--format=%B".into(), rev.into()]);
        String::from_utf8_lossy(&out).into_owned()
    }

    /// A plan of bare picks over full shas, oldest first — what most of
    /// these tests need and nothing more.
    fn picks(revs: &[&str]) -> TodoScript {
        let mut script = TodoScript::default();
        for rev in revs {
            script.push_step(Action::Pick, rev.as_bytes());
        }
        script
    }

    fn binary_for(root: &Path) -> Binary {
        Binary {
            root: root.to_path_buf(),
            top: Default::default(),
            state_paths: Default::default(),
            ref_run: Default::default(),
        }
    }

    fn rebase_conflict_repo(name: &str) -> Scratch {
        let r = Scratch::new(name);
        r.write("line.txt", b"start\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.write("line.txt", b"first\n");
        r.git(&["commit", "-qam", "first"]);
        r.write("line.txt", b"second\n");
        r.git(&["commit", "-qam", "second"]);
        r
    }

    fn start_conflicted_rebase(r: &Scratch, g: &Binary) {
        let head = r.rev_parse("HEAD");
        let base = r.rev_parse("HEAD~2");
        let err = g
            .rebase_todo(base.as_bytes(), &picks(&[&head, &r.rev_parse("HEAD~1")]))
            .unwrap_err();
        assert!(!err.is_empty(), "git's own words come back");
    }

    #[test]
    fn a_started_rebase_is_seen_after_the_path_was_already_resolved() {
        let r = rebase_conflict_repo("state-path-started");
        let g = binary_for(&r.0);
        assert!(!g.rebase_in_progress(), "the memo starts while idle");

        start_conflicted_rebase(&r, &g);
        assert!(
            g.rebase_in_progress(),
            "existence is checked again after resolving the path"
        );
        g.rebase_abort().expect("abort");
    }

    #[test]
    fn a_finished_rebase_stops_being_seen() {
        let r = rebase_conflict_repo("state-path-finished");
        let g = binary_for(&r.0);
        start_conflicted_rebase(&r, &g);
        assert!(g.rebase_in_progress());

        g.rebase_abort().expect("abort");
        assert!(
            !g.rebase_in_progress(),
            "existence is checked again after abort"
        );
    }

    #[test]
    fn the_state_path_is_resolved_once() {
        let r = Scratch::new("state-path-once");
        let g = binary_for(&r.0);
        assert!(!g.git_state_exists("rebase-merge"));
        assert!(!g.git_state_exists("rebase-merge"));

        let memo = g
            .state_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            memo.iter()
                .filter(|(name, _)| name == "rebase-merge")
                .count(),
            1
        );
    }

    #[test]
    fn one_question_resolves_every_state_file_where_git_would_put_it() {
        let r = Scratch::new("state-path-batch");
        let g = binary_for(&r.0);
        assert!(!g.git_state_exists("rebase-merge"));
        {
            let memo = g.state_paths.lock().unwrap();
            let names: Vec<&str> = memo.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, STATE_FILES, "one process answers for all of them");
        }
        for name in STATE_FILES {
            let alone = run(&r.0, &["rev-parse", "--git-path", name]).expect("git answers");
            assert_eq!(
                g.git_state_path(name),
                Some(r.0.join(lossy(trimmed(&alone)))),
                "{name}"
            );
        }
    }

    #[test]
    fn an_unresolvable_state_name_is_remembered_as_unresolvable() {
        let root = std::env::temp_dir().join(format!(
            "gitten-git-state-path-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a temp dir");
        let r = Scratch(root);
        let g = binary_for(&r.0);
        assert!(!g.git_state_exists("rebase-merge"));
        assert!(!g.git_state_exists("rebase-merge"));

        let memo = g
            .state_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(matches!(
            memo.as_slice(),
            [(name, None)] if name == "rebase-merge"
        ));
    }

    #[test]
    fn a_linked_worktree_answers_about_its_own_state() {
        let r = Scratch::new("state-path-worktree");
        r.write("base.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        let linked = std::env::temp_dir().join(format!(
            "gitten-git-state-path-linked-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&linked);
        r.git_os(&[
            "worktree".into(),
            "add".into(),
            "-q".into(),
            "-b".into(),
            "linked".into(),
            linked.as_os_str().to_owned(),
        ]);

        let g = binary_for(&linked);
        let path = g
            .git_state_path("rebase-merge")
            .expect("the linked worktree resolves its state");
        let root = r.0.canonicalize().expect("the repository path");
        assert!(
            path.starts_with(root.join(".git").join("worktrees")),
            "{path:?}"
        );
        assert_ne!(path, root.join(".git").join("rebase-merge"));
        let _ = std::fs::remove_dir_all(linked);
    }

    #[test]
    fn watch_targets_name_the_three_roots() {
        let r = Scratch::new("watch-targets");
        // Both sides canonicalized: rev-parse's absolute answer and a temp
        // path can disagree across a symlink (`/var` on macOS).
        let root = r.0.canonicalize().expect("the repository path");
        let t = watch_targets(&r.0).expect("a repository answers");
        let gitdir = t.gitdir.canonicalize().expect("the gitdir exists");
        assert_eq!(
            t.worktree
                .map(|w| w.canonicalize().expect("the worktree exists")),
            Some(root.clone())
        );
        assert_eq!(gitdir, root.join(".git"));
        assert_eq!(t.commondir, t.gitdir, "one worktree shares nothing");
    }

    #[test]
    fn watch_targets_split_a_linked_worktree_from_its_common_dir() {
        let r = Scratch::new("watch-targets-linked");
        r.write("base.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        let linked = std::env::temp_dir().join(format!(
            "gitten-git-watch-targets-wt-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&linked);
        r.git_os(&[
            "worktree".into(),
            "add".into(),
            "-q".into(),
            "-b".into(),
            "linked".into(),
            linked.as_os_str().to_owned(),
        ]);

        let t = watch_targets(&linked).expect("a linked worktree answers");
        let root = r.0.canonicalize().expect("the repository path");
        let linked = linked.canonicalize().expect("the worktree path");
        assert_eq!(
            t.worktree
                .map(|w| w.canonicalize().expect("the worktree exists")),
            Some(linked.clone())
        );
        let gitdir = t.gitdir.canonicalize().expect("the gitdir exists");
        assert!(
            gitdir.starts_with(root.join(".git").join("worktrees")),
            "{gitdir:?} is not the worktree's own gitdir",
        );
        // Refs live in the common dir — where a sibling's commit lands.
        assert_eq!(
            t.commondir.canonicalize().expect("the commondir exists"),
            root.join(".git")
        );
        let _ = std::fs::remove_dir_all(linked);
    }

    #[test]
    fn watch_targets_answer_a_bare_repository_with_no_worktree() {
        let r = Scratch::bare("watch-targets-bare");
        let t = watch_targets(&r.0).expect("a bare repository answers");
        assert_eq!(t.worktree, None);
        assert_eq!(
            t.gitdir.canonicalize().expect("the gitdir exists"),
            r.0.canonicalize().expect("the repository path")
        );
    }

    #[test]
    fn watch_targets_say_nothing_where_git_says_nothing() {
        let dir = std::env::temp_dir().join(format!(
            "gitten-git-watch-targets-none-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temp dir");
        assert!(watch_targets(&dir).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_reordered_plan_moves_the_commits_and_keeps_the_tree() {
        let r = linear_repo("rebase-reorder");
        let base = r.rev_parse("HEAD~3");
        let (one, two, three) = (
            r.rev_parse("HEAD~2"),
            r.rev_parse("HEAD~1"),
            r.rev_parse("HEAD"),
        );
        let g = r.open();
        assert!(!g.rebase_in_progress());

        // Two and one swap places: the plan reads oldest first, so [two, one,
        // three] builds base←two←one←three and the log reads back three, one,
        // two over base.
        g.rebase_todo(base.as_bytes(), &picks(&[&two, &one, &three]))
            .expect("the reorder ran");
        assert_eq!(
            subjects(&r),
            vec!["three", "one", "two", "base"],
            "history reads in the plan's order"
        );
        // Every file survived: a reorder moves commits, never their changes,
        // and a clean finish leaves no state behind it.
        let tree = g.status().expect("status");
        assert!(tree.staged.is_empty() && tree.unstaged.is_empty());
        for name in ["base.txt", "one.txt", "two.txt", "three.txt"] {
            assert!(std::path::Path::new(&r.0).join(name).exists(), "{name}");
        }
        assert!(!g.rebase_in_progress());
    }

    #[test]
    fn a_dropped_pick_leaves_its_change_out_of_the_tree() {
        let r = linear_repo("rebase-drop");
        let base = r.rev_parse("HEAD~3");
        let (one, three) = (r.rev_parse("HEAD~2"), r.rev_parse("HEAD"));
        let g = r.open();

        g.rebase_todo(base.as_bytes(), &picks(&[&one, &three]))
            .expect("the drop ran");
        assert_eq!(subjects(&r), vec!["three", "one", "base"], "two is gone");
        assert!(
            !std::path::Path::new(&r.0).join("two.txt").exists(),
            "and its change left the branch with it"
        );
    }

    #[test]
    fn squash_melds_messages_by_gits_own_rule_and_fixup_discards_them() {
        // Squash opens GIT_EDITOR on a template that already holds both
        // messages, separated by comment lines git strips afterwards — so
        // with the editor answered `true`, the melded message is exactly
        // first + blank line + second, git's own rule and not ours. Fixup
        // never opens an editor at all.
        let r = linear_repo("rebase-squash");
        let base = r.rev_parse("HEAD~3");
        let (one, two, three) = (
            r.rev_parse("HEAD~2"),
            r.rev_parse("HEAD~1"),
            r.rev_parse("HEAD"),
        );
        let mut squashed = picks(&[&one]);
        squashed.push_step(Action::Squash, two.as_bytes());
        squashed.push_step(Action::Pick, three.as_bytes());
        r.open()
            .rebase_todo(base.as_bytes(), &squashed)
            .expect("squash ran");
        assert_eq!(
            subjects(&r),
            vec!["three", "one", "base"],
            "three commits became two"
        );
        assert_eq!(
            body_of(&r, "HEAD~1").trim_end(),
            "one\n\ntwo",
            "both messages survive, blank line between"
        );

        // The fixup shape, on a fresh straight line.
        let r2 = linear_repo("rebase-fixup");
        let base2 = r2.rev_parse("HEAD~3");
        let (one2, two2, three2) = (
            r2.rev_parse("HEAD~2"),
            r2.rev_parse("HEAD~1"),
            r2.rev_parse("HEAD"),
        );
        let mut fixed = picks(&[&one2]);
        fixed.push_step(Action::Fixup, two2.as_bytes());
        fixed.push_step(Action::Pick, three2.as_bytes());
        let g2 = r2.open();
        g2.rebase_todo(base2.as_bytes(), &fixed).expect("fixup ran");
        assert_eq!(
            body_of(&r2, "HEAD~1").trim_end(),
            "one",
            "the melded commit keeps the first message alone"
        );
        assert!(
            std::path::Path::new(&r2.0).join("one.txt").exists(),
            "but its change stayed"
        );
    }

    #[test]
    fn a_composed_squash_of_the_second_visible_commit_runs_to_completion() {
        // The shell-level path end to end: log the repository the way a
        // pane does, hand that window to `core::rebase::compose`, aim the
        // plan at git through the trait verb. This is exactly the shape
        // that once opened its plan with a bare squash — which git refuses,
        // stranding `.git/rebase-merge` behind exit 1 — so it is proven
        // here against real git and not only against the model.
        let r = linear_repo("rebase-compose-squash");
        let g = r.open();
        let history = g.log(500).expect("log");
        let index = history
            .iter()
            .position(|c| c.subject == "two")
            .expect("two sits in the window");
        let before = history.len();

        let (upstream, script) =
            gitten_core::rebase::compose(Rewrite::SquashUp, &history, index).expect("composes");
        g.rebase_todo(&upstream, &script)
            .expect("the composed squash ran");

        assert!(!g.rebase_in_progress(), "git completed the whole plan");
        assert_eq!(
            g.log(500).expect("log").len(),
            before - 1,
            "two commits became one"
        );
        assert_eq!(
            body_of(&r, "HEAD~1").trim_end(),
            "one\n\ntwo",
            "melded by git's own concat rule, blank line between"
        );
        let tree = g.status().expect("status");
        assert!(tree.staged.is_empty() && tree.unstaged.is_empty());
    }

    #[test]
    fn an_exec_line_runs_between_the_picks_without_becoming_a_commit() {
        let r = linear_repo("rebase-exec");
        let base = r.rev_parse("HEAD~3");
        let (one, three) = (r.rev_parse("HEAD~2"), r.rev_parse("HEAD"));
        let mut script = picks(&[&three]);
        script.push_step(Action::Exec, b"echo executed > executed.txt");
        script.push_step(Action::Pick, one.as_bytes());

        r.open()
            .rebase_todo(base.as_bytes(), &script)
            .expect("exec ran");
        assert_eq!(
            subjects(&r),
            vec!["one", "three", "base"],
            "three commits went in, three came out"
        );
    }

    #[test]
    fn a_bare_reword_is_refused_before_any_process_runs() {
        let r = linear_repo("rebase-reword");
        let before = r.rev_parse("HEAD");
        let g = r.open();

        let mut bad = TodoScript::default();
        bad.push_step(Action::Pick, b"aabbccd");
        bad.push_step(Action::Reword, b"ddeeff0");
        let err = g.rebase_todo(b"HEAD~3", &bad).unwrap_err();
        assert!(err.contains("reword"), "{err}");

        // Nothing started: no state directory, HEAD where it was.
        assert!(!g.rebase_in_progress(), "the refusal predated any process");
        assert_eq!(r.rev_parse("HEAD"), before);
    }

    /// The loaded window a plan is built over — the same read a log pane
    /// makes, so a test's plan is composed over exactly what a user's is.
    fn window(r: &Scratch) -> Vec<Commit> {
        r.open().log(50).expect("a log")
    }

    /// Every commit's author name, newest first.
    fn authors(r: &Scratch) -> Vec<String> {
        let out = r.git_os_out(&["log".into(), "--format=%an".into(), "--topo-order".into()]);
        String::from_utf8_lossy(&out)
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn a_planned_reword_replaces_one_message_and_moves_nothing_else() {
        let r = linear_repo("plan-reword");
        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a straight window");
        // The row below HEAD — `two` — reworded, with the message this
        // client already holds. git's own `reword` would open an editor for
        // exactly these bytes.
        plan.set_message(1, b"two, said properly\n".to_vec())
            .expect("a message");
        g.rebase_plan(&plan).expect("the plan runs");

        assert_eq!(
            subjects(&r),
            vec!["three", "two, said properly", "one", "base"],
            "one message changed and the order did not"
        );
        // And the content is all still there: a reword rewrites a message,
        // never a tree.
        for file in ["base.txt", "one.txt", "two.txt", "three.txt"] {
            assert!(r.0.join(file).exists(), "{file} left the tree");
        }
        assert!(!g.rebase_in_progress(), "the rebase finished");
    }

    #[test]
    fn a_planned_reword_on_a_detached_head_moves_the_detached_head() {
        // The analog the graft guard deliberately does not cover: the
        // todo path never detaches and restores, it runs `git rebase`
        // with HEAD implicit — and git moves a detached HEAD onto the
        // replayed tip itself. No dangling replacement, no byte-identical
        // no-op: the position visibly moves to the rewritten history.
        let r = linear_repo("plan-detached");
        let at = r.rev_parse("HEAD");
        r.git(&["checkout", "-q", &at]);
        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a straight window");
        plan.set_message(1, b"two, said properly\n".to_vec())
            .expect("a message");
        g.rebase_plan(&plan).expect("the plan runs");
        assert_eq!(
            subjects(&r),
            vec!["three", "two, said properly", "one", "base"],
            "the reword landed"
        );
        assert_ne!(
            r.rev_parse("HEAD"),
            at,
            "the detached HEAD rode the replay instead of dangling"
        );
        assert!(!g.rebase_in_progress(), "the rebase finished");
    }

    #[test]
    fn a_planned_drop_and_reorder_rewrite_the_line_they_cover() {
        let r = linear_repo("plan-drop-reorder");
        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_action(0, Action::Drop).expect("a drop");
        g.rebase_plan(&plan).expect("the plan runs");
        assert_eq!(subjects(&r), vec!["two", "one", "base"]);
        assert!(!r.0.join("three.txt").exists(), "the dropped file stayed");

        // And a reorder over what is left: the two newest swap places.
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        assert_eq!(plan.move_down(0), Ok(1));
        g.rebase_plan(&plan).expect("the plan runs");
        assert_eq!(subjects(&r), vec!["one", "two", "base"]);
        // Both files survive the swap — a reorder moves commits, not work.
        for file in ["one.txt", "two.txt"] {
            assert!(r.0.join(file).exists(), "{file} left the tree");
        }
    }

    #[test]
    fn a_planned_fold_keeps_both_messages_and_a_fixup_keeps_one() {
        let r = linear_repo("plan-fold");
        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_action(0, Action::Squash).expect("a fold");
        g.rebase_plan(&plan).expect("the plan runs");
        assert_eq!(subjects(&r), vec!["two", "one", "base"]);
        let body = body_of(&r, "HEAD");
        assert!(body.contains("two"), "{body}");
        assert!(
            body.contains("three"),
            "the folded message went missing: {body}"
        );
        assert!(
            r.0.join("three.txt").exists(),
            "the folded work went missing"
        );

        // The fixup keeps the change and drops the message.
        let r = linear_repo("plan-fixup");
        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_action(0, Action::Fixup).expect("a fold");
        g.rebase_plan(&plan).expect("the plan runs");
        assert_eq!(subjects(&r), vec!["two", "one", "base"]);
        assert!(
            !body_of(&r, "HEAD").contains("three"),
            "the message survived"
        );
        assert!(r.0.join("three.txt").exists());
    }

    #[test]
    fn an_edit_entry_stops_the_rebase_and_the_lifecycle_carries_it_on() {
        let r = linear_repo("plan-edit");
        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_action(1, Action::Edit).expect("an edit");
        assert!(plan.pauses(), "the plan says it will stop");

        // It exits clean and leaves the rebase standing: that pause is a
        // state, not a failure, and it is the state W5's banner draws.
        g.rebase_plan(&plan).expect("the plan runs");
        assert!(g.rebase_in_progress(), "the edit did not stop the rebase");
        assert_eq!(
            String::from_utf8_lossy(&r.git_os_out(&[
                "log".into(),
                "-1".into(),
                "--format=%s".into()
            ]))
            .trim(),
            "two",
            "the rebase stopped on the commit the plan named"
        );

        // A human amends and carries on, exactly as the lifecycle keys do.
        r.write("extra.txt", b"extra\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-q", "--amend", "--no-edit"]);
        g.rebase_continue().expect("continue");
        assert!(!g.rebase_in_progress(), "the rebase never finished");
        assert_eq!(subjects(&r), vec!["three", "two", "one", "base"]);
        assert!(
            r.0.join("extra.txt").exists(),
            "the amendment was replayed over"
        );
    }

    #[test]
    fn a_commit_deeper_than_head_is_reauthored_through_the_plan() {
        let r = Scratch::new("plan-reauthor");
        r.write("base.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.write("mid.txt", b"mid\n");
        r.git(&["add", "-A"]);
        r.git(&[
            "commit",
            "-qm",
            "mid",
            "--author=Someone Else <else@example.com>",
        ]);
        r.write("tip.txt", b"tip\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "tip"]);
        assert_eq!(authors(&r)[1], "Someone Else", "the fixture set the stage");
        let before = authors(&r);

        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_amend(1, gitten_core::rebase::Amend::ResetAuthor)
            .expect("an amendment");
        g.rebase_plan(&plan).expect("the plan runs");

        // The amended commit takes the identity git itself would use — the
        // repository's own configuration, since the rebase runs as its own
        // process — and its neighbours keep the authors they had.
        let after = authors(&r);
        assert_eq!(after[1], "gitten-test", "the deep commit kept its author");
        assert_eq!(
            (&after[0], &after[2]),
            (&before[0], &before[2]),
            "a neighbour's author moved too"
        );
        assert_eq!(subjects(&r), vec!["tip", "mid", "base"]);
        for file in ["base.txt", "mid.txt", "tip.txt"] {
            assert!(r.0.join(file).exists(), "{file} left the tree");
        }
    }

    #[test]
    fn a_fold_that_keeps_its_own_message_runs_or_says_why_it_cannot() {
        let r = linear_repo("plan-fixup-keep");
        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_fixup_keeping_message(0).expect("a fold");
        assert!(plan.keeps_a_message());

        match g.rebase_plan(&plan) {
            Ok(()) => {
                // git 2.32 or newer: the newest commit folds into its
                // parent and the *folded* commit's message is what stands.
                assert_eq!(subjects(&r), vec!["three", "one", "base"]);
                assert!(
                    r.0.join("two.txt").exists() && r.0.join("three.txt").exists(),
                    "the fold lost work"
                );
            }
            Err(e) => {
                // Older git: refused before anything started, naming the
                // version and the answer that does work here.
                assert!(e.contains("2.32"), "{e}");
                assert!(e.contains("squash"), "the way out is named: {e}");
                assert!(!g.rebase_in_progress(), "a refusal started something");
                assert_eq!(subjects(&r), vec!["three", "two", "one", "base"]);
            }
        }
    }

    #[test]
    fn an_empty_commit_in_the_window_survives_the_rewrite_around_it() {
        // A commit with no changes is still somebody's commit — a marker, a
        // trigger, an `--allow-empty` on purpose — and a rewrite that
        // quietly swallowed one would be a rewrite that dropped a commit
        // nobody asked it to.
        let r = Scratch::new("plan-empty-commit");
        r.write("base.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["commit", "-q", "--allow-empty", "-m", "nothing"]);
        r.write("tip.txt", b"tip\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "tip"]);

        let g = r.open();
        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_message(0, b"tip, reworded\n".to_vec())
            .expect("a message");
        g.rebase_plan(&plan).expect("the plan runs");

        assert_eq!(
            subjects(&r),
            vec!["tip, reworded", "nothing", "base"],
            "the empty commit was swallowed by the rewrite"
        );
        assert!(!g.rebase_in_progress());
    }

    #[test]
    fn a_dirty_tree_refuses_the_rewrite_in_gits_own_words() {
        // No autostash, deliberately: stashing work behind a keypress that
        // said *rebase* hides exactly the state the reader should decide
        // about. git's own sentence comes back, and nothing moves.
        let r = linear_repo("plan-dirty");
        let g = r.open();
        let before = r.rev_parse("HEAD");
        r.write("one.txt", b"edited, uncommitted\n");

        let commits = window(&r);
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_action(0, Action::Drop).expect("a drop");
        let err = g.rebase_plan(&plan).unwrap_err();
        assert!(
            err.contains("unstaged") || err.contains("cannot rebase"),
            "git's own refusal did not come back: {err}"
        );
        assert_eq!(r.rev_parse("HEAD"), before, "a refused rebase moved HEAD");
        assert!(!g.rebase_in_progress(), "a refusal left state standing");
        assert_eq!(
            std::fs::read(r.0.join("one.txt")).expect("still there"),
            b"edited, uncommitted\n",
            "the uncommitted work was touched"
        );
    }

    #[test]
    fn a_plan_git_would_refuse_is_refused_before_any_process_runs() {
        let r = linear_repo("plan-refused");
        let g = r.open();
        let before = r.rev_parse("HEAD");
        let commits = window(&r);

        // Every commit dropped is an empty todo, which git refuses — said
        // here instead, with nothing started.
        let mut plan = Plan::over(&commits, 1).expect("a window");
        for i in 0..plan.len() {
            plan.set_action(i, Action::Drop).expect("a drop");
        }
        let err = g.rebase_plan(&plan).unwrap_err();
        assert!(err.contains("reset to the base"), "{err}");
        assert!(!g.rebase_in_progress(), "a refusal started something");
        assert_eq!(r.rev_parse("HEAD"), before);

        // And a reword with no message: the plan knows before git does.
        let mut plan = Plan::over(&commits, 1).expect("a window");
        plan.set_action(0, Action::Reword).expect("an action");
        let err = g.rebase_plan(&plan).unwrap_err();
        assert!(err.contains("no message"), "{err}");
        assert_eq!(r.rev_parse("HEAD"), before);
    }

    #[test]
    fn rebase_onto_base_replays_only_what_follows_the_marked_commit() {
        // A trunk, and a side branch of two commits growing off its tip.
        let r = Scratch::new("rebase-onto-base");
        r.write("base.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-q", "-b", "side"]);
        for (file, msg) in [("keep.txt", "keep"), ("move.txt", "move")] {
            r.write(file, b"x\n");
            r.git(&["add", "-A"]);
            r.git(&["commit", "-qm", msg]);
        }
        let keep = r.rev_parse("HEAD~1");
        r.git(&["checkout", "-q", "main"]);
        r.write("trunk.txt", b"trunk\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "trunk"]);
        r.git(&["checkout", "-q", "side"]);

        // The marked commit is the base and is *exclusive*: only what grew
        // after it moves, which is the whole reason the mark is worth a key.
        r.open()
            .rebase_onto_base(b"main", keep.as_bytes())
            .expect("rebases");
        assert_eq!(
            subjects(&r),
            vec!["move", "trunk", "base"],
            "the marked commit stayed behind and its child moved"
        );
        assert!(!r.0.join("keep.txt").exists(), "the base commit came along");

        // Both names pass the dash guard before any process runs.
        let err = r
            .open()
            .rebase_onto_base(b"--exec=touch /tmp/x", b"HEAD~1")
            .unwrap_err();
        assert!(err.contains("refused"), "{err}");
    }

    #[test]
    fn nuking_the_working_tree_keeps_the_commits_and_the_ignored_files() {
        let r = Scratch::new("nuke");
        r.write(".gitignore", b"build/\n");
        r.write("kept.txt", b"committed\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        let head = r.rev_parse("HEAD");

        r.write("kept.txt", b"edited\n");
        r.write("new.txt", b"untracked\n");
        r.write("build/artifact.o", b"expensive\n");
        r.git(&["add", "kept.txt"]);

        r.open().nuke_worktree().expect("nukes");

        assert_eq!(r.rev_parse("HEAD"), head, "a nuke moved the branch");
        assert_eq!(
            std::fs::read(r.0.join("kept.txt")).expect("still there"),
            b"committed\n",
            "the staged edit survived the nuke"
        );
        assert!(!r.0.join("new.txt").exists(), "the untracked file survived");
        // Ignored files are not somebody's work: `clean` runs without `-x`,
        // so half an hour of compilation is not what the key spent.
        assert!(
            r.0.join("build/artifact.o").exists(),
            "the nuke took the ignored build directory with it"
        );
        // And the index is clean afterwards.
        let status = r.open().status().expect("a status");
        assert!(status.staged.is_empty() && status.unstaged.is_empty());
        assert!(status.untracked.is_empty(), "{:?}", status.untracked);
    }

    #[test]
    fn nuking_an_unborn_branch_cleans_rather_than_failing() {
        let r = Scratch::new("nuke-unborn");
        r.write("new.txt", b"untracked\n");
        // No commit yet: there is no HEAD to reset to, and the clean is the
        // whole of what an unborn branch's working tree needs.
        r.open().nuke_worktree().expect("nukes");
        assert!(!r.0.join("new.txt").exists(), "the untracked file survived");
    }

    #[test]
    fn a_conflicted_rebase_is_found_by_progress_and_undone_by_abort() {
        // Two commits editing the same line; replaying them swapped makes
        // the second pick conflict — exactly the mid-flight state the abort
        // story exists for.
        let r = Scratch::new("rebase-conflict");
        r.write("line.txt", b"start\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.write("line.txt", b"first\n");
        r.git(&["commit", "-qam", "first"]);
        r.write("line.txt", b"second\n");
        r.git(&["commit", "-qam", "second"]);

        let g = r.open();
        let original_head = r.rev_parse("HEAD");
        let base = r.rev_parse("HEAD~2");

        let err = g
            .rebase_todo(
                base.as_bytes(),
                &picks(&[&original_head, &r.rev_parse("HEAD~1")]),
            )
            .unwrap_err();
        assert!(!err.is_empty(), "git's own words come back");
        assert!(
            g.rebase_in_progress(),
            "the failed rebase left its state to be found"
        );

        g.rebase_abort().expect("abort");
        assert!(!g.rebase_in_progress(), "abort cleaned up after itself");
        assert_eq!(r.rev_parse("HEAD"), original_head, "back where it began");
        let tree = g.status().expect("status");
        assert!(
            tree.staged.is_empty() && tree.unstaged.is_empty(),
            "and the working tree came home too"
        );
    }

    #[test]
    fn continue_finishes_what_a_human_resolved() {
        // Two commits editing the same line, replayed swapped: every pick
        // conflicts, and each is resolved by hand through the scratch
        // harness (`--theirs`, the side being replayed), then driven onward
        // through the verb — both editors answered with `true`, so nothing
        // blocks on a prompt nobody can see.
        let r = Scratch::new("rebase-continue");
        r.write("line.txt", b"start\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.write("line.txt", b"first\n");
        r.git(&["commit", "-qam", "first"]);
        r.write("line.txt", b"second\n");
        r.git(&["commit", "-qam", "second"]);

        let g = r.open();
        let base = r.rev_parse("HEAD~2");
        let _ = g.rebase_todo(
            base.as_bytes(),
            &picks(&[&r.rev_parse("HEAD"), &r.rev_parse("HEAD~1")]),
        );
        assert!(g.rebase_in_progress());

        for round in 1..=4 {
            if !g.rebase_in_progress() {
                break;
            }
            let conflicted = std::process::Command::new("git")
                .arg("-C")
                .arg(&r.0)
                .args(SCRATCH_CONFIG)
                .args(["diff", "--name-only", "--diff-filter=U"])
                .output()
                .expect("conflicted paths listed");
            assert!(
                !conflicted.stdout.is_empty(),
                "round {round}: nothing stood unresolved"
            );
            r.git(&["checkout", "--theirs", "line.txt"]);
            r.git(&["add", "line.txt"]);
            // Continuing past one pick can walk straight into the next
            // pick's conflict: git answers nonzero with its own words and
            // the state left standing — which is exactly what the verb
            // promises to surface, so the loop reads it rather than dies.
            let _ = g.rebase_continue();
        }
        assert!(!g.rebase_in_progress());
        assert_eq!(subjects(&r), vec!["first", "second", "base"]);
    }

    #[test]
    fn a_dirty_tree_is_gits_own_refusal_surfaced_verbatim() {
        let r = linear_repo("rebase-dirty");
        let base = r.rev_parse("HEAD~3");
        let head = r.rev_parse("HEAD");
        r.write("one.txt", b"changed, unstaged\n");
        let g = r.open();

        let err = g
            .rebase_todo(base.as_bytes(), &picks(&[&head]))
            .unwrap_err();
        assert!(err.contains("unstaged"), "{err}");
        assert!(!g.rebase_in_progress());

        let err = g.rebase_onto(b"HEAD~1").unwrap_err();
        assert!(err.contains("unstaged"), "{err}");
        assert_eq!(r.rev_parse("HEAD"), head, "nothing moved");
    }

    /// git's own todo file, saved by pointing `GIT_SEQUENCE_EDITOR` at a cp
    /// that saves instead of installs — the same mechanism
    /// [`Repo::rebase_todo`] drives, aimed the other way. Parsing what git
    /// actually wrote and emitting it back byte-exact is the golden test;
    /// feeding our emitted bytes through another rebase proves git accepts
    /// them as its plan.
    #[test]
    fn gits_own_todo_round_trips_through_the_model_and_git_accepts_it_back() {
        let r = linear_repo("rebase-golden");
        let g = r.open();
        let base = r.rev_parse("HEAD~3");

        let saved = std::env::temp_dir().join(format!("gitten-golden-{}", std::process::id()));
        let _ = std::fs::remove_file(&saved);
        // git appends the todo path to the editor command, so a plain cp
        // would copy the wrong way round for *saving*. A redirect does it:
        // `cat > <saved> "<todo>"` — git's shell wrapping supplies the todo
        // as one more argument and cat writes its content into the file.
        let saved_shown = saved.display();
        let editor = format!("cat > '{saved_shown}'");
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&r.0)
            .args(SCRATCH_CONFIG)
            .args(["rebase", "-i"])
            .arg(&base)
            .env("GIT_SEQUENCE_EDITOR", &editor)
            .output()
            .expect("rebase -i runs");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let raw = std::fs::read(&saved).expect("the editor saw the todo");
        let _ = std::fs::remove_file(&saved);

        // What git generated parses into three understood picks plus its
        // comment header — and emits byte-exact.
        let script = TodoScript::parse(&raw);
        assert_eq!(raw, script.emit(), "our emitter reproduces git's file");
        let steps: Vec<_> = script
            .lines()
            .iter()
            .filter_map(|l| match l {
                Line::Step(s) => Some(s.clone()),
                Line::Verbatim(_) => None,
            })
            .collect();
        assert_eq!(steps.len(), 3);
        assert!(steps.iter().all(|s| s.action == Action::Pick));
        assert!(
            script
                .lines()
                .iter()
                .any(|l| matches!(l, Line::Verbatim(raw) if raw.starts_with(b"#"))),
            "the header rides along"
        );

        // Swap the two oldest picks in the model and hand the result to git:
        // the identity replay above put three on top already, so the newest
        // three subjects should now read two, one, three.
        let mut reordered = TodoScript::default();
        let mut order = steps.clone();
        order.swap(0, 1);
        for step in order {
            reordered.push_step(step.action, &step.arg);
        }
        g.rebase_todo(base.as_bytes(), &reordered)
            .expect("git accepted our plan");
        assert_eq!(
            subjects(&r),
            vec!["three", "one", "two", "base"],
            "the swap in the plan is the swap in history"
        );
    }

    #[test]
    fn plain_rebase_onto_moves_a_branch_and_conflicts_surface_the_same_way() {
        // topic has one commit; main moves sideways; rebasing topic onto
        // main replays topic's commit on top of main's tip.
        let r = Scratch::new("rebase-onto");
        r.write("f.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "topic"]);
        r.write("topic.txt", b"topic\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "topic-one"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("main.txt", b"main\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "main-move"]);
        r.git(&["checkout", "-q", "topic"]);
        let main_tip = r.rev_parse("main");

        let g = r.open();
        g.rebase_onto(b"main").expect("rebase onto");
        assert_eq!(r.rev_parse("HEAD~1"), main_tip, "topic now sits on main");
        assert_eq!(subjects(&r), vec!["topic-one", "main-move", "base"]);
        assert!(!g.rebase_in_progress());

        // Conflicts leave the same findable state the interactive path does.
        r.git(&["checkout", "-qb", "clash", "main"]);
        r.write("shared.txt", b"from clash\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "clash-one"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("shared.txt", b"from main\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "main-clash"]);
        r.git(&["checkout", "-q", "clash"]);
        let before = r.rev_parse("clash");
        assert!(g.rebase_onto(b"main").is_err());
        assert!(g.rebase_in_progress(), "found by the progress read");
        g.rebase_abort().expect("abort");
        assert_eq!(r.rev_parse("clash"), before, "aborted clean");
    }

    #[test]
    fn todo_tempfiles_are_private_unique_and_cleaned_up() {
        // The plan carries commit subjects and lands in a shared directory,
        // so the file answers to a stricter contract than convenience:
        // owner-only however the umask feels, never the same name twice,
        // bytes intact, gone when the caller removes it.
        let first = write_private_tmpfile("todo", b"pick 1111111\n".to_vec()).expect("first");
        let second = write_private_tmpfile("todo", b"pick 2222222\n".to_vec()).expect("second");
        assert_ne!(first, second, "two plans never share a file");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&first).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{:?} is not owner-only", first);
        assert_eq!(std::fs::read(&first).unwrap(), b"pick 1111111\n");
        std::fs::remove_file(&first).unwrap();
        assert!(!first.exists());
        std::fs::remove_file(&second).unwrap();
    }

    #[test]
    fn a_stranded_rebase_is_reached_by_abort_and_put_back() {
        // A plan whose first line is a squash — the shape compose() once
        // emitted, and exactly what git refuses with "cannot 'squash'
        // without a previous commit" — strands the rebase deliberately:
        // exit nonzero, state left standing. This is the state the
        // rebase.abort command exists to walk out of.
        let r = linear_repo("rebase-stranded");
        let g = r.open();
        let original = r.rev_parse("main");

        let mut stranded = TodoScript::default();
        stranded.push_step(Action::Squash, r.rev_parse("HEAD~1").as_bytes());
        assert!(g
            .rebase_todo(r.rev_parse("HEAD~3").as_bytes(), &stranded)
            .is_err());
        assert!(
            g.rebase_in_progress(),
            "git's refusal left its state to be found"
        );

        // The command's verb, driven directly: everything comes home.
        g.rebase_abort().expect("abort");
        assert!(!g.rebase_in_progress());
        assert_eq!(r.rev_parse("HEAD"), original, "back where it began");
        let tree = g.status().expect("status");
        assert!(tree.staged.is_empty() && tree.unstaged.is_empty());
    }

    #[test]
    fn an_upstream_spelled_like_a_flag_is_refused_before_any_process_runs() {
        let r = linear_repo("rebase-dashes");
        let g = r.open();
        let head = r.rev_parse("HEAD");
        let empty = TodoScript::default();
        let err = g.rebase_todo(b"--exec=touch /tmp/x", &empty).unwrap_err();
        assert!(err.contains("refused"), "{err}");
        let err = g.rebase_onto(b"--exec=touch /tmp/x").unwrap_err();
        assert!(err.contains("refused"), "{err}");
        assert_eq!(r.rev_parse("HEAD"), head, "nothing ran");
    }

    // ------------------------------------------------------- cherry-picking

    #[test]
    fn a_clean_cherry_pick_grows_the_branch_and_leaves_the_tree_clean() {
        // side carries one commit of its own; picking it onto main replays
        // that change as a new commit on main's tip. Nothing moves: side
        // still points where it did, and main has simply grown.
        let r = linear_repo("pick-clean");
        r.git(&["checkout", "-qb", "side", "main"]);
        r.write("side.txt", b"from side\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "side-one"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("main.txt", b"from main\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "main-move"]);
        let main_tip = r.rev_parse("HEAD");
        let picked = r.rev_parse("side");
        let g = r.open();
        assert!(!g.cherry_pick_in_progress());

        g.cherry_pick(picked.as_bytes()).expect("the pick ran");
        assert_eq!(
            subjects(&r),
            vec!["side-one", "main-move", "three", "two", "one", "base"],
            "the copy landed on main's tip"
        );
        assert_eq!(
            r.rev_parse("HEAD~1"),
            main_tip,
            "the new commit sits exactly one above where main was"
        );
        // The change itself arrived, and the tree is clean afterwards.
        assert!(std::path::Path::new(&r.0).join("side.txt").exists());
        let tree = g.status().expect("status");
        assert!(tree.staged.is_empty() && tree.unstaged.is_empty());
        assert!(!g.cherry_pick_in_progress(), "nothing left standing");

        // And the source branch never moved.
        assert_eq!(r.rev_parse("side"), picked);
    }

    #[test]
    fn a_conflicted_pick_is_found_by_progress_refuses_a_second_and_abort_puts_it_back() {
        let r = two_branches_editing_one_file("pick-clash");
        let g = r.open();
        let before = r.rev_parse("main");

        assert!(g.cherry_pick(r.rev_parse("topic").as_bytes()).is_err());
        assert!(
            g.cherry_pick_in_progress(),
            "git's refusal left its state to be found"
        );
        // One sequencer: a second start cannot share the index with the
        // first, and the refusal says so rather than disturbing it.
        let err = g.cherry_pick(r.rev_parse("topic").as_bytes()).unwrap_err();
        assert!(err.contains("already in progress"), "{err}");

        // The conflict itself is in the index, where a status read finds it.
        let tree = g.status().expect("status");
        assert_eq!(tree.conflicts.len(), 1, "{tree:?}");
        assert_eq!(
            tree.conflicts[0].path.as_bytes(),
            b"shared.txt",
            "the unmerged path git stopped on"
        );

        g.cherry_pick_abort().expect("abort");
        assert!(!g.cherry_pick_in_progress());
        assert_eq!(r.rev_parse("HEAD"), before, "back where it began");
        let tree = g.status().expect("status");
        assert!(tree.staged.is_empty() && tree.unstaged.is_empty() && tree.conflicts.is_empty());
    }

    #[test]
    fn a_resolved_pick_continues_to_a_commit_of_its_own() {
        let r = two_branches_editing_one_file("pick-continue");
        let g = r.open();

        assert!(g.cherry_pick(r.rev_parse("topic").as_bytes()).is_err());
        assert!(g.cherry_pick_in_progress());

        // A human resolves: both lines kept, staged by hand — the exact
        // state `git cherry-pick --continue` asks for.
        std::fs::write(
            std::path::Path::new(&r.0).join("shared.txt"),
            b"from topic\nfrom main\n",
        )
        .expect("the resolution");
        r.git(&["add", "-A"]);

        g.cherry_pick_continue().expect("continue");
        assert!(!g.cherry_pick_in_progress(), "nothing left standing");
        assert_eq!(
            subjects(&r)[0],
            "topic-one",
            "the copy keeps its original subject"
        );
        let tree = g.status().expect("status");
        assert!(tree.staged.is_empty() && tree.unstaged.is_empty());
    }

    #[test]
    fn a_sha_spelled_like_a_flag_is_refused_before_any_process_runs() {
        let r = linear_repo("pick-dashes");
        let g = r.open();
        let head = r.rev_parse("HEAD");
        let err = g.cherry_pick(b"--exec=touch /tmp/x").unwrap_err();
        assert!(err.contains("refused"), "{err}");
        assert_eq!(r.rev_parse("HEAD"), head, "nothing ran");
        assert!(!g.cherry_pick_in_progress());
    }

    /// Two branches that each rewrote `shared.txt` their own way, ending on
    /// `main` — the least state a cherry-pick conflict means anything in:
    /// picking topic's commit onto main collides with main's own rewrite.
    fn two_branches_editing_one_file(name: &str) -> Scratch {
        let r = Scratch::new(name);
        r.write("shared.txt", b"base\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "base"]);
        r.git(&["checkout", "-qb", "topic"]);
        r.write("shared.txt", b"from topic\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "topic-one"]);
        r.git(&["checkout", "-q", "main"]);
        r.write("shared.txt", b"from main\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "main-move"]);
        r
    }

    // ---------------------------------------------------------------- tags

    #[test]
    fn created_tags_read_back_whichever_kind_they_are() {
        let r = linear_repo("tag-create");
        let g = r.open();
        let tip = r.rev_parse("HEAD");
        let older = r.rev_parse("HEAD~2");

        // Lightweight at HEAD; annotated with a message riding stdin; and
        // one aimed at an explicit sha from history rather than HEAD.
        g.create_tag(b"v1", b"HEAD", None).expect("lightweight");
        g.create_tag(b"v2", b"HEAD", Some("release two\n"))
            .expect("annotated");
        g.create_tag(b"at-old", older.as_bytes(), None)
            .expect("at a sha");

        let got = g.tags().expect("tags");
        assert_eq!(
            branch_names_of_tags(&got),
            vec![b"at-old".as_slice(), b"v1".as_slice(), b"v2".as_slice()],
            "git's own order, by refname"
        );
        for name in [b"v1".as_slice(), b"v2".as_slice()] {
            let tag = got.iter().find(|t| t.name.as_bytes() == name).unwrap();
            assert_eq!(
                tag.commit,
                tip,
                "{} names the tip either way",
                String::from_utf8_lossy(name)
            );
        }
        assert_eq!(
            got.iter()
                .find(|t| t.name.as_bytes() == b"at-old")
                .unwrap()
                .commit,
            older,
            "an explicit sha is aimed at, never silently HEAD"
        );

        // Cross-checked against git's own picture of the refs, which is how
        // annotated and lightweight stay two different things and not just
        // two spellings of our parser: a lightweight tag's object *is* the
        // commit; an annotated one points at a tag object instead.
        let out = r.git_os_out(&[
            "for-each-ref".into(),
            "--format=%(refname:short) %(objecttype)".into(),
            "refs/tags".into(),
        ]);
        let kinds: Vec<String> = String::from_utf8_lossy(&out)
            .lines()
            .map(str::to_string)
            .collect();
        assert!(kinds.iter().any(|l| l == "v1 commit"), "{kinds:?}");
        assert!(kinds.iter().any(|l| l == "v2 tag"), "{kinds:?}");

        // The annotated message arrived verbatim: `--file=-` stores stdin
        // byte-for-byte, where `-m` would append a newline of its own — a
        // mangled payload here would otherwise pass every check green. The
        // brackets fence off for-each-ref's own record separator.
        let note = r.git_os_out(&[
            "for-each-ref".into(),
            "--format=[%(contents)]".into(),
            "refs/tags/v2".into(),
        ]);
        assert_eq!(String::from_utf8_lossy(&note), "[release two\n]\n");

        // Deleting at trait level takes the name off and leaves every
        // commit it pointed at alone.
        g.delete_tag(b"v1").expect("delete");
        let got = g.tags().expect("tags after delete");
        assert_eq!(
            branch_names_of_tags(&got),
            vec![b"at-old".as_slice(), b"v2".as_slice()]
        );
        assert_eq!(subjects(&r).len(), 4, "deleting a name removes no commits");

        // A missing tag is git's refusal to give, verbatim enough to read.
        let err = g.delete_tag(b"nope").unwrap_err();
        assert!(err.contains("not found"), "{err}");
    }

    #[test]
    fn a_duplicate_or_unnameable_tag_is_refused_with_the_words_that_act() {
        let r = linear_repo("tag-refuse");
        let g = r.open();
        g.create_tag(b"v1", b"HEAD", None).expect("first");

        // A duplicate is git's sentence, quoted whole — the reader decides
        // whether to pick another name or delete the old tag first.
        let err = g.create_tag(b"v1", b"HEAD", Some("again")).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        let err = g.create_tag(b"v1", b"HEAD", None).unwrap_err();
        assert!(err.contains("already exists"), "{err}");

        // Emptiness is ours, said beside the field that closed; dashes are
        // ours before any process runs. Both leave nothing behind.
        let err = g.create_tag(b"", b"HEAD", None).unwrap_err();
        assert!(err.contains("needs a name"), "{err}");
        let err = g.create_tag(b"-umalicious", b"HEAD", None).unwrap_err();
        assert!(err.contains("refused"), "{err}");
        let err = g.delete_tag(b"--whatever").unwrap_err();
        assert!(err.contains("refused"), "{err}");

        let got = g.tags().expect("tags");
        assert_eq!(branch_names_of_tags(&got), vec![b"v1".as_slice()]);
    }

    /// The streamed log is the log — the same invocation, parsed by the same
    /// record rules, arriving whenever the reader gets to it. Drained all at
    /// once and in whatever pieces the timing hands over, against a history
    /// with a merge in it so the records carry more than one parent shape.
    #[test]
    fn the_streamed_log_is_the_log() {
        let r = linear_repo("log-stream");
        // A branch off the root, a commit on it, merged back — the record
        // stream now holds a two-parent commit.
        r.git(&["checkout", "-q", "-b", "side", "HEAD~3"]);
        r.write("side.txt", b"side\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "side"]);
        r.git(&["checkout", "-q", "main"]);
        r.git(&["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
        let repo = binary_for(&r.0);
        let whole = repo.log(5000).expect("log");
        assert_eq!(whole.len(), 6);
        assert_eq!(whole[0].parents.len(), 2, "the merge is in the stream");

        // The first batch carries at least one record; whether it is the
        // whole history depends on how fast git's stdout buffer filled, not
        // on anything this code decides. What must hold: the records arrive
        // in order, and the drained stream is the log.
        let mut stream = repo.log_stream(5000).expect("stream");
        let first = stream.first().expect("first");
        assert!(!first.is_empty(), "the first batch carries rows");
        assert_eq!(&whole[..first.len()], &first[..], "in order");
        let mut got = first;
        while stream.live() {
            got.extend(stream.drain());
        }
        got.extend(stream.drain());
        assert_eq!(got, whole);
        assert!(stream.error().is_none());
        drop(stream);

        // Drained again, second stream, whatever has arrived by the time
        // each drain runs — the progressive loop's discipline.
        let mut stream = repo.log_stream(5000).expect("stream");
        let mut got = stream.first().expect("first");
        while stream.live() {
            got.extend(stream.drain());
        }
        got.extend(stream.drain());
        assert_eq!(got, whole);
        assert!(stream.error().is_none());
    }

    /// A stream abandoned mid-flight does not hang the drop: the child is
    /// killed, the reader's blocked read unblocks, and both threads run to
    /// their ends. The test's own completion is the assertion.
    #[test]
    fn an_abandoned_stream_drops_without_hanging() {
        let r = linear_repo("log-stream-drop");
        let repo = binary_for(&r.0);
        let mut stream = repo.log_stream(5000).expect("stream");
        let _ = stream.first().expect("first");
        assert!(stream.live() || true);
        drop(stream);
    }

    /// A repository that is not one fails the stream with git's own words —
    /// the same sentence `log` produces, arriving through the stream's
    /// error instead of its return.
    #[test]
    fn a_stream_over_no_repository_fails_like_the_log() {
        let dir = std::env::temp_dir().join(format!("gitten-git-norepo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temp dir");
        let repo = binary_for(&dir);
        let log_err = repo.log(10).unwrap_err();
        let mut stream = repo
            .log_stream(10)
            .expect("the spawn succeeds; git fails later");
        let first = stream.first();
        assert!(first.is_err(), "{first:?}");
        assert!(!stream.live());
        assert_eq!(
            first.unwrap_err(),
            log_err,
            "the stream says what the log says"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The whole-file read: the side a document pane draws, fetched from
    /// wherever that side actually lives. A working-tree side is on disk and
    /// nowhere else, an index side is in the object database, and the two move
    /// independently — which is the whole reason the read takes a
    /// [`DiffSource`] and not a path.
    #[test]
    fn a_whole_file_reads_from_the_working_tree_and_from_the_index() {
        let repo = Scratch::new("file-lines");
        repo.write("README.md", b"# Title\n\ntext\n");
        let handle = repo.open();
        let read = |source: DiffSource| handle.file_lines(&source, b"README.md", 1 << 16);
        let staged = || DiffSource::Staged {
            path: PathBytes::from("README.md"),
        };
        let unstaged = || DiffSource::Unstaged {
            path: PathBytes::from("README.md"),
        };

        // Untracked: in no part of git, and read off disk.
        let lines = read(DiffSource::Untracked {
            path: PathBytes::from("README.md"),
        })
        .expect("an untracked file is readable");
        assert_eq!(
            lines.iter().map(|l| l.as_ref()).collect::<Vec<_>>(),
            ["# Title", "", "text"],
            "a trailing newline became a line of its own"
        );

        // The index side is what a staged file shows, and the working tree
        // moving on does not move it.
        repo.git(&["add", "README.md"]);
        assert_eq!(read(staged()).expect("the index side").len(), 3);
        repo.write("README.md", b"# Title\n\ntext\nmore\n");
        assert_eq!(
            read(staged()).expect("the index side").len(),
            3,
            "the index side followed the working tree"
        );
        assert_eq!(read(unstaged()).expect("the working tree").len(), 4);
    }

    /// A file past the cap is refused with its limit, from both sides, and the
    /// refusal happens on the *size* — the read that matters is the one that
    /// does not happen when somebody selects a 2 GB log.
    #[test]
    fn a_side_over_the_cap_is_refused_rather_than_read() {
        let repo = Scratch::new("file-lines-cap");
        repo.write("big.md", &vec![b'x'; 4096]);
        repo.git(&["add", "big.md"]);
        let handle = repo.open();
        for source in [
            DiffSource::Unstaged {
                path: PathBytes::from("big.md"),
            },
            DiffSource::Staged {
                path: PathBytes::from("big.md"),
            },
        ] {
            let err = handle
                .file_lines(&source, b"big.md", 1024)
                .expect_err("a file over the cap is refused");
            assert!(err.contains("1024"), "the refusal names no limit: {err}");
        }
        // And the same file under the cap is served, or the test above would
        // pass for the wrong reason.
        assert_eq!(
            handle
                .file_lines(
                    &DiffSource::Unstaged {
                        path: PathBytes::from("big.md")
                    },
                    b"big.md",
                    1 << 16,
                )
                .expect("a file under the cap reads")
                .len(),
            1
        );
    }

    /// Bytes that are not UTF-8 are shown rather than refused: a Latin-1
    /// author name in a README is not a reason for a repository to look empty.
    #[test]
    fn a_file_that_is_not_utf8_is_still_read() {
        let repo = Scratch::new("file-lines-latin1");
        repo.write("NOTES.md", b"caf\xe9 and more\n");
        let handle = repo.open();
        let lines = handle
            .file_lines(
                &DiffSource::Untracked {
                    path: PathBytes::from("NOTES.md"),
                },
                b"NOTES.md",
                1 << 16,
            )
            .expect("lossy decoding reads it");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("caf"), "{:?}", lines[0]);
    }

    /// A side that is not there is an error and not an empty document:
    /// "too large", "not there" and "empty file" are three sentences, and a
    /// pane that shows a blank page for all three tells the reader nothing.
    #[test]
    fn a_missing_side_says_so_rather_than_answering_empty() {
        let repo = Scratch::new("file-lines-missing");
        repo.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
        let handle = repo.open();
        let err = handle
            .file_lines(
                &DiffSource::Untracked {
                    path: PathBytes::from("nope.md"),
                },
                b"nope.md",
                1 << 16,
            )
            .expect_err("a file that is not there is an error");
        assert!(err.contains("nope.md"), "the error names no file: {err}");
    }

    #[test]
    fn branch_activity_parses_nul_separated_rows_and_skips_junk() {
        let raw = b"main\x001700000000\x000 0\x001 0\nagent/fix\x001700000100\x003 2\x000 9\nbroken\x001\x00only\nmain2\x00x\x000 1\n\n";
        let rows = parse_branch_activity(raw);
        assert_eq!(
            rows,
            vec![
                BranchActivity {
                    name: b"main".to_vec(),
                    counts: vec![(0, 0), (1, 0)],
                    when: 1_700_000_000,
                },
                BranchActivity {
                    name: b"agent/fix".to_vec(),
                    counts: vec![(3, 2), (0, 9)],
                    when: 1_700_000_100,
                },
            ]
        );
    }

    #[test]
    fn what_a_branch_holds_leaves_out_what_trunk_has_under_another_id() {
        let repo = Scratch::new("own");
        let commit = |file: &str, text: &str, subject: &str| {
            repo.write(file, text.as_bytes());
            repo.git(&["add", "."]);
            repo.git(&["commit", "-q", "-m", subject]);
        };
        commit("a.txt", "one\n", "base");
        for branch in ["picked", "squashed", "ahead"] {
            repo.git(&["checkout", "-q", "-b", branch, "main"]);
            commit(&format!("{branch}.txt"), "1\n", "first");
            commit(&format!("{branch}.txt"), "1\n2\n", "second");
        }
        repo.git(&["checkout", "-q", "main"]);
        repo.git(&["cherry-pick", "picked~1", "picked"]);
        repo.git(&["merge", "-q", "--squash", "squashed"]);
        repo.git(&["commit", "-q", "-m", "squashed"]);
        repo.git(&["cherry-pick", "ahead~1"]);
        commit("a.txt", "one\ntwo\n", "main moves on");

        let git = repo.open();
        let own = |tip: &[u8]| git.own(b"refs/heads/main", tip).unwrap();
        assert_eq!(own(b"picked"), Own::default());
        assert_eq!(own(b"squashed"), Own::default());
        let ahead = own(b"ahead");
        assert_eq!(ahead.count, 1);
        assert_eq!(ahead.commits[0].1, "second");
        assert!(!ahead.commits[0].0.is_empty());
        assert_eq!((ahead.added, ahead.removed), (2, 0), "against the fork");

        // A conflict with trunk is not a merge that changes nothing.
        repo.git(&["checkout", "-q", "-b", "conflict", "main~1"]);
        commit("a.txt", "one\n2\n", "conflict");
        assert_eq!(own(b"conflict").count, 1);
        assert!(git.own(b"refs/heads/gone", b"ahead").is_err());
    }

    #[test]
    fn uncommitted_totals_every_kind_of_change_once() {
        let repo = Scratch::new("uncommitted");
        repo.write("new.txt", b"1\n2");
        repo.git(&["add", "new.txt"]);
        let before = repo.open().uncommitted().expect("no commit yet");
        assert_eq!((before.files, before.added, before.removed), (1, 2, 0));
        repo.write("a.txt", b"one\ntwo\nthree\n");
        repo.git(&["add", "a.txt"]);
        repo.git(&["commit", "-q", "-m", "base"]);
        assert_eq!(repo.open().uncommitted().unwrap(), Uncommitted::default());

        // Staged, then edited again: one file, against HEAD.
        repo.write("a.txt", b"one\n2\nthree\n");
        repo.git(&["add", "a.txt"]);
        repo.write("a.txt", b"one\n2\nthree\nfour\n");
        // Untracked, one of them no text at all.
        repo.write("notes.md", b"x\ny\n");
        repo.write("blob", b"\0\n\n\n");
        let got = repo.open().uncommitted().unwrap();
        assert_eq!((got.files, got.added, got.removed), (3, 4, 1));
        assert!(got.touched.is_some_and(|at| at > 1_700_000_000));
    }

    #[test]
    fn branch_activity_counts_ahead_behind_against_base() {
        let repo = Scratch::new("branch-activity");
        repo.write("a.txt", b"one\n");
        repo.git(&["add", "a.txt"]);
        repo.git(&["commit", "-q", "-m", "base"]);
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("b.txt", b"two\n");
        repo.git(&["add", "b.txt"]);
        repo.git(&["commit", "-q", "-m", "feature"]);
        repo.git(&["checkout", "-q", "main"]);
        repo.write("c.txt", b"three\n");
        repo.git(&["add", "c.txt"]);
        repo.git(&["commit", "-q", "-m", "main moves on"]);
        let rows = repo
            .open()
            .branch_activity(&[b"main", b"feature"])
            .expect("activity");
        let feature = rows
            .iter()
            .find(|r| r.name == b"feature")
            .expect("feature branch");
        assert_eq!(feature.counts, [(1, 1), (0, 0)]);
        let main = rows
            .iter()
            .find(|r| r.name == b"main")
            .expect("main branch");
        assert_eq!(main.counts, [(0, 0), (1, 1)]);
        assert!(main.when > 0);
    }
}
