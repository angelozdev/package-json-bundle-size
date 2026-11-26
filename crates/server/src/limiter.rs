//! Keeps the server within the request limits of the bundlephobia API.
//!
//! [`RateLimiter`] enforces three limits at once on whoever calls
//! [`acquire`](RateLimiter::acquire) before sending a request: how many
//! requests may be in flight, how many may start within a sliding window, and
//! an optional pause that a rate-limited answer from the API can impose.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::lock::lock;

const LONGEST_PAUSE: Duration = Duration::from_secs(60 * 60);

/// Limits concurrent requests, requests per sliding window, and pauses all new
/// requests on demand. Share one limiter between every task that talks to the
/// same API.
pub struct RateLimiter {
    concurrency: Arc<Semaphore>,
    max_per_window: usize,
    window: Duration,
    budget: Mutex<Budget>,
}

/// What the window and the pause allow, kept together so that one lock covers
/// every decision.
struct Budget {
    starts: VecDeque<Instant>,
    paused_until: Option<Instant>,
}

/// Whether a request may start now, or how long to wait before asking again.
enum Attempt {
    Started,
    RetryIn(Duration),
}

/// The right to send one request. Dropping it frees the concurrency slot; the
/// slot in the window stays used until the window slides past it.
#[must_use = "the concurrency slot is released when the permit is dropped"]
pub struct Permit {
    _slot: Option<OwnedSemaphorePermit>,
}

impl RateLimiter {
    /// A limiter that lets at most `max_concurrent` permits exist at once and
    /// at most `max_per_window` permits be granted within any span of
    /// `window`. A limit of zero counts as one, so that a misconfigured
    /// limiter slows requests down instead of blocking them forever.
    #[must_use]
    pub fn new(max_concurrent: usize, max_per_window: usize, window: Duration) -> RateLimiter {
        RateLimiter {
            concurrency: Arc::new(Semaphore::new(
                max_concurrent.clamp(1, Semaphore::MAX_PERMITS),
            )),
            max_per_window: max_per_window.max(1),
            window,
            budget: Mutex::new(Budget {
                starts: VecDeque::new(),
                paused_until: None,
            }),
        }
    }

    /// Waits until a concurrency slot is free, the window has budget left and
    /// no pause is in force, then takes one slot of each. The slot in the window
    /// is used as soon as this returns, whether or not the request is sent.
    ///
    /// Waiting costs no CPU: the task sleeps until the earliest moment the
    /// window or the pause can let it through. Dropping the future before it
    /// completes takes nothing.
    pub async fn acquire(&self) -> Permit {
        let slot = Arc::clone(&self.concurrency).acquire_owned().await.ok();
        loop {
            match self.try_start() {
                Attempt::Started => return Permit { _slot: slot },
                Attempt::RetryIn(wait) => tokio::time::sleep(wait).await,
            }
        }
    }

    /// Holds back every [`acquire`](RateLimiter::acquire) that has not
    /// returned yet, including those already waiting, until `duration` from
    /// now. Requests already in flight are not affected. A pause never
    /// shortens one already in force, and a pause longer than an hour counts
    /// as an hour.
    pub fn pause_for(&self, duration: Duration) {
        let mut budget = lock(&self.budget);
        let until = Instant::now() + duration.min(LONGEST_PAUSE);
        let until = budget
            .paused_until
            .map_or(until, |current| current.max(until));
        budget.paused_until = Some(until);
    }

    fn try_start(&self) -> Attempt {
        let mut budget = lock(&self.budget);
        let now = Instant::now();
        budget.forget_starts_outside_window(now, self.window);

        let pause_left = budget
            .paused_until
            .map_or(Duration::ZERO, |until| until.saturating_duration_since(now));
        let window_left = if budget.starts.len() >= self.max_per_window {
            budget
                .oldest_start_age(now)
                .map_or(Duration::ZERO, |age| self.window.saturating_sub(age))
        } else {
            Duration::ZERO
        };

        let wait = pause_left.max(window_left);
        if wait.is_zero() {
            budget.starts.push_back(now);
            Attempt::Started
        } else {
            Attempt::RetryIn(wait)
        }
    }
}

impl Budget {
    fn forget_starts_outside_window(&mut self, now: Instant, window: Duration) {
        while self.oldest_start_age(now).is_some_and(|age| age >= window) {
            self.starts.pop_front();
        }
    }

    fn oldest_start_age(&self, now: Instant) -> Option<Duration> {
        self.starts
            .front()
            .map(|oldest| now.saturating_duration_since(*oldest))
    }
}
