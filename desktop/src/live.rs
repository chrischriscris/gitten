//! Keeping the window true to the repository when something else writes to
//! it: an agent, an editor, a `git` in a terminal.
//!
//! `gitten_app::watch` says that the repository moved and when; this decides
//! when to read it again. Coming back to the window asks the same question.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gitten_app::watch::RepoWatch;
use rune::Tx;

use crate::state::State;

/// A burst of events is one change: read once it has been quiet this long.
const SETTLE: Duration = Duration::from_millis(250);

/// A tree that never settles (a build writing `target/`) is read this often.
const FLOOR_S: f64 = 2.0;

#[derive(Default)]
pub struct Live {
    /// When the repository last moved, in epoch milliseconds; the watcher's
    /// thread raises it.
    moved: Arc<AtomicU64>,
    /// The move the window has already read.
    seen: u64,
    /// When the reads under way began: what moved before that is in them.
    since: u64,
    /// The frame clock at the last wave this started.
    last: Option<f64>,
    /// The checkout watched, remembered though watching it failed.
    path: Option<PathBuf>,
    opening: Option<Receiver<Option<RepoWatch>>>,
    watch: Option<RepoWatch>,
}

fn epoch_ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Live {
    /// A wave of reads that covers everything starts now.
    pub fn reading(&mut self) {
        // One less: a write in the same millisecond may have come after.
        self.since = epoch_ms(SystemTime::now()).saturating_sub(1);
    }

    /// Everything asked for has landed.
    pub fn landed(&mut self) {
        self.seen = self.seen.max(std::mem::take(&mut self.since));
    }

    /// Says the repository may have moved, without having seen it.
    pub fn touch(&self) {
        self.moved
            .fetch_max(epoch_ms(SystemTime::now()), Ordering::Relaxed);
    }
}

/// Every poll: keeps the watch on this window's checkout, and reads
/// everything again once a change outside has settled.
pub fn tick(s: &mut State, tx: &mut Tx) {
    if s.project.is_none() {
        return;
    }
    if let Some(rx) = &s.live.opening
        && let Ok(watch) = rx.try_recv()
    {
        s.live.watch = watch;
        s.live.opening = None;
    }
    if s.live.path.as_ref() != Some(&s.repo_path) {
        watch(s);
    }
    let moved = s.live.moved.load(Ordering::Relaxed);
    if moved <= s.live.seen {
        return;
    }
    // Our own write reads everything when it finishes, and so does a wave
    // under way: its landing polls again.
    if s.pending_jobs > 0 || s.loading > 0 {
        return;
    }
    let now = tx.clock();
    let quiet = epoch_ms(SystemTime::now()).saturating_sub(moved);
    let settle = SETTLE.as_millis() as u64;
    if quiet < settle {
        tx.wake_at(now + (settle - quiet) as f64 / 1000.0);
        return;
    }
    if let Some(next) = s.live.last.map(|last| last + FLOOR_S)
        && now < next
    {
        tx.wake_at(next);
        return;
    }
    s.live.seen = moved;
    s.live.last = Some(now);
    s.refresh();
}

/// Points the watch at this window's checkout. Finding what to watch runs
/// git, so it happens on a thread.
fn watch(s: &mut State) {
    let path = s.repo_path.clone();
    s.live.path = Some(path.clone());
    s.live.watch = None;
    s.live.seen = s.live.moved.load(Ordering::Relaxed);
    let moved = s.live.moved.clone();
    let waker = s.waker.clone();
    s.live.opening = Some(s.spawn_read(move |_| {
        gitten_app::watch::repo(&path, move |at| {
            moved.fetch_max(epoch_ms(at), Ordering::Relaxed);
            if let Some(wake) = waker.get() {
                wake();
            }
        })
        .map_err(|e| eprintln!("gitten: cannot watch {}: {e}", path.display()))
        .ok()
    }));
}
