//! What the tests see of the password hashes (`testkit` only): how many run now, the most that
//! ran at once, and a hold that keeps the next ones waiting at their start until released, so a
//! test can drop a request while its hash runs, or let another step commit in between.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// A held hash goes on after this long all the same: a test that fails before it releases its
/// hold leaves no thread waiting for ever.
const HOLD_AT_MOST: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Probe {
    running: AtomicUsize,
    most: AtomicUsize,
    hold: Mutex<Hold>,
    moved: Condvar,
}

#[derive(Default)]
struct Hold {
    /// Hashes still to hold at their start.
    next: usize,
    /// Hashes waiting at their start now.
    waiting: usize,
    /// The hold the waiting hashes belong to, and the last one released.
    round: u64,
    released: u64,
}

/// A hash that runs: counted until it ends.
pub(super) struct Running<'a>(&'a Probe);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Probe {
    fn hold(&self) -> MutexGuard<'_, Hold> {
        self.hold.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// At a hash's start, on the blocking pool: counted as running, then held while a hold asks.
    pub(super) fn enter(&self) -> Running<'_> {
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        let running = Running(self);
        let mut hold = self.hold();
        if hold.next > 0 {
            hold.next -= 1;
            hold.waiting += 1;
            let round = hold.round;
            self.moved.notify_all();
            let started = std::time::Instant::now();
            while hold.released < round && started.elapsed() < HOLD_AT_MOST {
                hold = self
                    .moved
                    .wait_timeout(hold, Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            hold.waiting -= 1;
            self.moved.notify_all();
        }
        running
    }

    /// Hold the next `n` hashes at their start.
    pub(super) fn hold_next(&self, n: usize) {
        let mut hold = self.hold();
        hold.round += 1;
        hold.next = n;
    }

    /// Let every held hash go on, and hold no more.
    pub(super) fn release(&self) {
        let mut hold = self.hold();
        hold.released = hold.round;
        hold.next = 0;
        self.moved.notify_all();
    }

    pub(super) fn waiting(&self) -> usize {
        self.hold().waiting
    }

    /// Hashes running now (held ones among them), and the most that ran at once.
    pub(super) fn running(&self) -> (usize, usize) {
        (
            self.running.load(Ordering::SeqCst),
            self.most.load(Ordering::SeqCst),
        )
    }
}
