use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

/// A signal that session state somebody may be waiting for has changed: a
/// query's size state, or the queries of a document. Cheap to clone; every
/// clone signals the same waiters.
///
/// Whoever changes the state must change it first and signal afterwards, so
/// that a waiter woken by the signal finds the new state.
#[derive(Clone)]
pub(crate) struct Changes {
    sender: Arc<watch::Sender<()>>,
}

impl Changes {
    pub(crate) fn new() -> Changes {
        Changes {
            sender: Arc::new(watch::Sender::new(())),
        }
    }

    /// Wakes every [`Changes::wait_until`] in progress, so that it checks its
    /// condition again.
    pub(crate) fn signal(&self) {
        self.sender.send_replace(());
    }

    /// Waits until `condition` holds, checking it now and after every
    /// [`Changes::signal`], and gives up after `limit` whether it holds or
    /// not. Nothing is polled: the task sleeps between signals.
    ///
    /// A signal sent while `condition` is being checked is not lost, because
    /// the wait starts listening before the first check.
    ///
    /// Cancel safe: dropping the future stops the wait and leaves nothing
    /// behind.
    pub(crate) async fn wait_until(
        &self,
        limit: Duration,
        mut condition: impl FnMut() -> bool + Send,
    ) {
        let mut signals = self.sender.subscribe();
        let held = async {
            while !condition() {
                if signals.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        let _ = tokio::time::timeout(limit, held).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use tokio::time::Instant;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    #[tokio::test(start_paused = true)]
    async fn returns_at_once_when_the_condition_already_holds() {
        let changes = Changes::new();
        let started = Instant::now();

        changes.wait_until(LIMIT, || true).await;

        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_at_the_limit_when_the_condition_never_holds() {
        let changes = Changes::new();
        let started = Instant::now();

        changes.wait_until(LIMIT, || false).await;

        assert_eq!(started.elapsed(), LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn checks_the_condition_again_only_when_signalled() {
        let changes = Changes::new();
        let ready = AtomicBool::new(false);
        let checks = AtomicUsize::new(0);
        let started = Instant::now();

        let waiting = changes.wait_until(LIMIT, || {
            checks.fetch_add(1, Ordering::SeqCst);
            ready.load(Ordering::SeqCst)
        });
        let signalling = async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            changes.signal();
            tokio::time::sleep(Duration::from_secs(2)).await;
            ready.store(true, Ordering::SeqCst);
            changes.signal();
        };
        tokio::join!(waiting, signalling);

        assert_eq!(started.elapsed(), Duration::from_secs(5));
        assert_eq!(checks.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_signal_sent_while_the_condition_is_checked_is_not_lost() {
        let changes = Changes::new();
        let ready = AtomicBool::new(false);
        let started = Instant::now();

        changes
            .wait_until(LIMIT, || {
                let was_ready = ready.swap(true, Ordering::SeqCst);
                changes.signal();
                was_ready
            })
            .await;

        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_wait_stops_it() {
        let changes = Changes::new();
        let checks = AtomicUsize::new(0);

        let cancelled = tokio::time::timeout(
            Duration::from_secs(1),
            changes.wait_until(LIMIT, || {
                checks.fetch_add(1, Ordering::SeqCst);
                false
            }),
        )
        .await;
        changes.signal();
        tokio::time::sleep(LIMIT).await;

        assert!(cancelled.is_err());
        assert_eq!(checks.load(Ordering::SeqCst), 1);
    }
}
