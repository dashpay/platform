//! The fence that keeps readers off the database while a state sync restore replaces it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{RwLock, RwLockReadGuard};

/// Keeps queries and check tx off the database from the moment a state sync restore
/// wipes it until the platform state rebuilt from the restored data is published.
///
/// In between, the database and the published platform state do not describe the same
/// chain: the database is empty, then partly or fully restored, while the state is the
/// initial one. A reader in that window would read restored data under the wrong protocol
/// version and could leave what it read in Drive's caches, where block execution would
/// find it later.
///
/// A reader holds a [`RestoreFenceGuard`] for as long as it runs. Raising the fence waits
/// for every reader already inside, so none is still running when the wipe starts, and
/// turns away every reader that comes after, until the fence is lifted.
#[derive(Debug, Default)]
pub struct RestoreFence {
    /// Set while a restore is in progress. Readers check it before and after they take
    /// the lock, so one that arrives while the fence is being raised stays out.
    raised: AtomicBool,
    /// Held shared by every reader inside, and taken exclusively once to wait for them.
    readers: RwLock<()>,
}

/// A reader's place inside the fence. The reader is inside until this is dropped.
#[derive(Debug)]
pub struct RestoreFenceGuard<'a> {
    _inside: RwLockReadGuard<'a, ()>,
}

impl RestoreFence {
    /// Lets a reader in, or returns `None` while a restore is in progress.
    pub fn enter(&self) -> Option<RestoreFenceGuard<'_>> {
        if self.is_raised() {
            return None;
        }
        // The lock guards no data, so a poisoned one is as good as any.
        let inside = self
            .readers
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Raised while this reader waited for the lock: the restore has started.
        if self.is_raised() {
            return None;
        }
        Some(RestoreFenceGuard { _inside: inside })
    }

    /// Raises the fence and waits for the readers inside to leave. Call it before the
    /// database is wiped. Raising a raised fence only waits.
    pub fn raise(&self) {
        self.raised.store(true, Ordering::SeqCst);
        drop(
            self.readers
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
    }

    /// Lets readers in again. Call it once the database and the published platform state
    /// describe the same chain: after a completed restore, or when the restore is given up
    /// for a chain started from genesis.
    pub fn lift(&self) {
        self.raised.store(false, Ordering::SeqCst);
    }

    /// Whether a restore is in progress.
    pub fn is_raised(&self) -> bool {
        self.raised.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn should_let_readers_in_until_raised_and_again_once_lifted() {
        let fence = RestoreFence::default();
        let first = fence.enter().expect("an idle fence lets a reader in");
        let second = fence.enter().expect("readers do not exclude each other");
        drop((first, second));

        fence.raise();
        assert!(fence.is_raised());
        assert!(fence.enter().is_none());
        // Raising again, as a second offer does, changes nothing.
        fence.raise();
        assert!(fence.enter().is_none());

        fence.lift();
        assert!(!fence.is_raised());
        assert!(fence.enter().is_some());
    }

    /// The wipe must not start while a reader that entered before it is still running:
    /// that reader would read a database being replaced and could cache what it read.
    #[test]
    fn should_wait_for_the_readers_inside_before_the_fence_is_up() {
        let fence = Arc::new(RestoreFence::default());
        let reader_inside = Arc::new(Barrier::new(2));
        let (release_reader, reader_released) = mpsc::channel::<()>();
        let (events, observed) = mpsc::channel::<&'static str>();

        let reader = {
            let fence = Arc::clone(&fence);
            let reader_inside = Arc::clone(&reader_inside);
            let events = events.clone();
            thread::spawn(move || {
                let guard = fence.enter().expect("the reader enters first");
                reader_inside.wait();
                reader_released.recv().expect("released by the test");
                events.send("reader left").expect("test is listening");
                drop(guard);
            })
        };
        reader_inside.wait();

        let raiser = {
            let fence = Arc::clone(&fence);
            thread::spawn(move || {
                fence.raise();
                events.send("fence up").expect("test is listening");
            })
        };

        // The fence turns new readers away as soon as it starts to rise, while it still
        // waits for the one inside.
        while !fence.is_raised() {
            thread::yield_now();
        }
        assert!(fence.enter().is_none());
        assert!(
            observed.recv_timeout(Duration::from_millis(200)).is_err(),
            "raise returned while a reader was inside"
        );

        release_reader.send(()).expect("reader is waiting");
        assert_eq!(observed.recv().expect("reader reports"), "reader left");
        assert_eq!(observed.recv().expect("raiser reports"), "fence up");
        reader.join().expect("reader thread");
        raiser.join().expect("raiser thread");
    }
}
