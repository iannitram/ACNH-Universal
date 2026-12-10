//! Poison-tolerant synchronization primitives (issue #402, issue #852).
//!
//! # Why Poison Recovery Instead of `.unwrap()`?
//!
//! Standard Rust `Mutex::lock()` and `RwLock::{read, write}()` return `Err(PoisonError)` whenever
//! another thread panicked while holding the lock. In a multi-threaded game runtime—where
//! background workers (cloud save-relay, audio, file prefetch, or an isolated HLE service call)
//! unwind on panic rather than aborting (`panic = "unwind"` in all profiles)—calling `.unwrap()` on
//! every lock acquisition would turn a single recoverable worker fault into a cascading process
//! crash on the main render or kernel thread.
//!
//! The extension traits in this module—[`LockExt`], [`RwLockExt`], and [`CondvarExt`]—extract the
//! inner guard via `PoisonError::into_inner()`, preserving lock usability after caught panics:
//!
//! - Use [`Mutex`] + [`LockExt::lock_or_recover`] for short, write-heavy or single-owner state
//!   (such as per-thread scheduler state or audio ring buffers).
//! - Use [`RwLock`] + [`RwLockExt::read_or_recover`] / [`RwLockExt::write_or_recover`] for
//!   read-dominated lookup tables (such as IPC session tables, host kernel-object handle tables,
//!   and installed host callback vtables) so concurrent guest threads never serialize on reads.

use std::sync::{Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

/// Extension trait on [`Mutex<T>`] providing poison-tolerant exclusive locking.
pub trait LockExt<T> {
    /// Acquires the mutex, recovering the underlying [`MutexGuard`] even if a previous holder
    /// panicked while modifying the protected value.
    fn lock_or_recover(&self) -> MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    #[inline]
    fn lock_or_recover(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Extension trait on [`RwLock<T>`] providing poison-tolerant shared-read and exclusive-write
/// locking for read-dominated runtime registries.
pub trait RwLockExt<T> {
    /// Acquires a shared read guard, recovering the inner [`RwLockReadGuard`] if a prior writer
    /// panicked while holding the lock.
    fn read_or_recover(&self) -> RwLockReadGuard<'_, T>;

    /// Acquires an exclusive write guard, recovering the inner [`RwLockWriteGuard`] if a prior
    /// writer panicked while holding the lock.
    fn write_or_recover(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T> RwLockExt<T> for RwLock<T> {
    #[inline]
    fn read_or_recover(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(|e| e.into_inner())
    }

    #[inline]
    fn write_or_recover(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(|e| e.into_inner())
    }
}

/// Extension trait on [`Condvar`] providing poison-tolerant condition-variable waits.
pub trait CondvarExt {
    /// Parks the current thread on the condition variable and recovers the [`MutexGuard`] on wake
    /// even if the associated mutex was poisoned while parked.
    fn wait_or_recover<'a, T>(&self, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T>;

    /// Parks the current thread on the condition variable for at most `dur`, recovering both the
    /// [`MutexGuard`] and [`std::sync::WaitTimeoutResult`] if the mutex was poisoned.
    fn wait_timeout_or_recover<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        dur: Duration,
    ) -> (MutexGuard<'a, T>, std::sync::WaitTimeoutResult);
}

impl CondvarExt for Condvar {
    fn wait_or_recover<'a, T>(&self, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
        self.wait(guard).unwrap_or_else(|e| e.into_inner())
    }

    fn wait_timeout_or_recover<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        dur: Duration,
    ) -> (MutexGuard<'a, T>, std::sync::WaitTimeoutResult) {
        self.wait_timeout(guard, dur)
            .unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_lock_poisoned_by_a_panicking_thread_is_still_usable() {
        let m = Arc::new(Mutex::new(1));
        let m2 = Arc::clone(&m);
        let joined = std::thread::spawn(move || {
            let mut g = m2.lock_or_recover();
            *g = 2;
            panic!("worker panics holding the lock");
        })
        .join();
        assert!(joined.is_err(), "the worker thread panicked");
        assert!(m.is_poisoned());
        assert_eq!(*m.lock_or_recover(), 2);
        *m.lock_or_recover() = 3;
        assert_eq!(*m.lock_or_recover(), 3);
    }

    #[test]
    fn rwlock_poisoned_by_a_panicking_writer_is_still_readable_and_writable() {
        let rw = Arc::new(RwLock::new(10u32));
        let rw_writer = Arc::clone(&rw);
        let joined = std::thread::spawn(move || {
            let mut w = rw_writer.write_or_recover();
            *w = 42;
            panic!("writer panics mid-update");
        })
        .join();
        assert!(joined.is_err(), "the writer thread panicked");
        assert!(rw.is_poisoned());
        assert_eq!(*rw.read_or_recover(), 42);
        *rw.write_or_recover() = 99;
        assert_eq!(*rw.read_or_recover(), 99);
    }

    #[test]
    fn condvar_waits_on_a_poisoned_mutex_return_instead_of_panicking() {
        let m = Arc::new(Mutex::new(0));
        let m2 = Arc::clone(&m);
        let _ = std::thread::spawn(move || {
            let _g = m2.lock_or_recover();
            panic!("poison the mutex");
        })
        .join();
        assert!(m.is_poisoned());
        let cv = Condvar::new();
        let (g, res) = cv.wait_timeout_or_recover(m.lock_or_recover(), Duration::from_millis(5));
        assert!(res.timed_out());
        drop(g);
        // A notified plain wait on the poisoned mutex also returns.
        let pair = Arc::new((Arc::clone(&m), Condvar::new()));
        let p2 = Arc::clone(&pair);
        let waiter = std::thread::spawn(move || {
            let mut g = p2.0.lock_or_recover();
            while *g == 0 {
                g = p2.1.wait_or_recover(g);
            }
            *g
        });
        loop {
            *pair.0.lock_or_recover() = 7;
            pair.1.notify_all();
            if waiter.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(waiter.join().unwrap(), 7);
    }

    #[test]
    fn a_panic_caught_in_a_worker_leaves_the_process_and_locks_usable() {
        // The shape `relay.rs` uses for a Sync now worker: catch_unwind around the work.
        static SHARED: Mutex<u32> = Mutex::new(0);
        let outcome = std::panic::catch_unwind(|| {
            let _g = SHARED.lock_or_recover();
            panic!("worker bug");
        });
        assert!(outcome.is_err());
        *SHARED.lock_or_recover() += 1;
        assert_eq!(*SHARED.lock_or_recover(), 1);
    }
}
