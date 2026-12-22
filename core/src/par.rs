//! Running independent, blocking reads side by side, with a bound.
//!
//! Most of them are `git` processes: one after another they add up, and all at
//! once they swamp the machine.

use std::panic::resume_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `f` over every item, on at most `limit` scoped threads, with the answers in
/// the items' order. Zero or one item runs on the caller's thread. A panic in
/// `f` reaches the caller.
pub fn map<T: Sync, R: Send>(items: &[T], limit: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.len() <= 1 {
        return items.iter().map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                break done;
            };
            done.push((at, f(item)));
        }
    };
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..limit.clamp(1, items.len()))
            .map(|_| scope.spawn(work))
            .collect();
        workers
            .into_iter()
            // Joined by hand so the panic keeps its own message.
            .flat_map(|w| w.join().unwrap_or_else(|panic| resume_unwind(panic)))
            .collect()
    });
    done.sort_unstable_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, answer)| answer).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn answers_keep_the_items_order() {
        let items: Vec<u64> = (0..40).collect();
        let got = map(&items, 4, |&n| {
            // Early items finish last.
            std::thread::sleep(Duration::from_micros((40 - n) * 50));
            n * 2
        });
        assert_eq!(got, items.iter().map(|n| n * 2).collect::<Vec<_>>());
    }

    #[test]
    fn no_more_than_the_limit_run_at_once() {
        let (running, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let items = [0; 24];
        map(&items, 3, |_| {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(2));
            running.fetch_sub(1, Ordering::SeqCst);
        });
        assert!((1..=3).contains(&peak.load(Ordering::SeqCst)));
    }

    #[test]
    fn nothing_in_is_nothing_out() {
        let none: [u8; 0] = [];
        assert!(map(&none, 4, |&n| n).is_empty());
    }

    #[test]
    #[should_panic(expected = "item 5")]
    fn a_panic_reaches_the_caller() {
        let items: Vec<u32> = (0..8).collect();
        map(&items, 4, |&n| assert!(n != 5, "item {n}"));
    }
}
