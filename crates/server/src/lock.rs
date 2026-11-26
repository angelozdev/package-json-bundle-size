use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks `mutex`, taking the data back if a thread panicked while holding it.
/// Every update behind these locks is a single insert, remove or replace, so
/// the data stays consistent after such a panic, and the server must keep
/// serving.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
