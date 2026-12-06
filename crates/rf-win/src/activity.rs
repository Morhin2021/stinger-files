//! What the app is busy with, for the background work that can wait.
//!
//! WHY (SF-008). A 256,000-item transfer took 9,955 MB while 27.6% of the CPU was busy. The transfer engine measured on its own
//! peaked at 137 MB; the difference was the name index: a few seconds after the app opens it walks every local drive at once, at
//! eight threads each, and it went ahead during a transfer the user was watching. The index is worth having, but it can wait:
//! [`is_busy`] is what [`crate::indexer`] asks before it starts a walk.

use std::sync::atomic::{AtomicUsize, Ordering};

/// How many heavy jobs (transfers, deletes, hashes) are running right now.
static BUSY: AtomicUsize = AtomicUsize::new(0);

/// Keeps [`BUSY`] up for as long as it lives: a job does `let _busy = rf_win::activity::begin();` and the count falls when it ends
/// (or panics).
pub struct Busy(());

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Marks a heavy job as running until the value is dropped.
pub fn begin() -> Busy {
    BUSY.fetch_add(1, Ordering::Relaxed);
    Busy(())
}

/// Whether a heavy job is running: the indexer leaves the disk and the CPU to it.
pub fn is_busy() -> bool {
    BUSY.load(Ordering::Relaxed) > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SF-008: a transfer marks the app busy for as long as it runs, and the mark goes when it ends (or panics).
    #[test]
    fn a_job_keeps_the_app_busy_until_it_is_dropped() {
        assert!(!is_busy());
        {
            let _a = begin();
            let _b = begin();
            assert!(is_busy(), "two jobs: busy");
        }
        assert!(!is_busy(), "both ended: not busy");
        let panicked = std::panic::catch_unwind(|| {
            let _job = begin();
            assert!(is_busy());
            panic!("a job that fails");
        });
        assert!(panicked.is_err());
        assert!(!is_busy(), "a job that panicked still lets the index go on");
    }
}
