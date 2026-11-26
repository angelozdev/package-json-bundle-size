//! How the server stays within bundlephobia's request limits: the rate
//! limiter on its own, then what the server does when the API pushes back.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use package_json_bundle_size_lsp::limiter::RateLimiter;
use tokio::time::Instant;

#[tokio::test(start_paused = true)]
async fn never_exceeds_concurrency() {
    let limiter = Arc::new(RateLimiter::new(4, 1000, Duration::from_secs(300)));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let handles: Vec<_> = (0..10)
        .map(|_| {
            let limiter = Arc::clone(&limiter);
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            tokio::spawn(async move {
                let _permit = limiter.acquire().await;
                let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now_active, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(1)).await;
                active.fetch_sub(1, Ordering::SeqCst);
            })
        })
        .collect();
    for handle in handles {
        handle.await.unwrap();
    }
    assert_eq!(peak.load(Ordering::SeqCst), 4);
}

#[tokio::test(start_paused = true)]
async fn window_budget_delays_extra_requests() {
    let limiter = RateLimiter::new(10, 3, Duration::from_secs(60));
    let start = Instant::now();
    for _ in 0..3 {
        drop(limiter.acquire().await);
    }
    assert!(start.elapsed() < Duration::from_secs(1));
    drop(limiter.acquire().await);
    assert!(start.elapsed() >= Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn pause_delays_new_acquires() {
    let limiter = RateLimiter::new(4, 100, Duration::from_secs(300));
    limiter.pause_for(Duration::from_secs(30));
    let start = Instant::now();
    drop(limiter.acquire().await);
    assert!(start.elapsed() >= Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn window_slots_free_up_one_by_one_as_the_window_slides() {
    let limiter = RateLimiter::new(10, 2, Duration::from_secs(60));
    let start = Instant::now();
    drop(limiter.acquire().await);
    tokio::time::sleep(Duration::from_secs(30)).await;
    drop(limiter.acquire().await);
    drop(limiter.acquire().await);
    assert!(start.elapsed() >= Duration::from_secs(60));
    assert!(start.elapsed() < Duration::from_secs(61));
    drop(limiter.acquire().await);
    assert!(start.elapsed() >= Duration::from_secs(90));
    assert!(start.elapsed() < Duration::from_secs(91));
}

#[tokio::test(start_paused = true)]
async fn a_shorter_pause_does_not_cut_a_longer_one_short() {
    let limiter = RateLimiter::new(4, 100, Duration::from_secs(300));
    limiter.pause_for(Duration::from_secs(30));
    limiter.pause_for(Duration::from_secs(10));
    let start = Instant::now();
    drop(limiter.acquire().await);
    assert!(start.elapsed() >= Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn a_pause_also_holds_back_acquirers_already_waiting_for_the_window() {
    let limiter = Arc::new(RateLimiter::new(4, 1, Duration::from_secs(60)));
    let start = Instant::now();
    drop(limiter.acquire().await);
    let waiting = {
        let limiter = Arc::clone(&limiter);
        tokio::spawn(async move { drop(limiter.acquire().await) })
    };
    tokio::time::sleep(Duration::from_secs(10)).await;

    limiter.pause_for(Duration::from_secs(100));
    waiting.await.unwrap();

    assert!(start.elapsed() >= Duration::from_secs(110));
}

#[tokio::test(start_paused = true)]
async fn a_dropped_permit_frees_its_concurrency_slot() {
    let limiter = RateLimiter::new(1, 100, Duration::from_secs(300));
    let first = limiter.acquire().await;
    let start = Instant::now();
    let second = tokio::time::timeout(Duration::from_secs(1), limiter.acquire()).await;
    assert!(second.is_err());
    drop(first);
    drop(limiter.acquire().await);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn zero_limits_still_let_one_request_through_per_window() {
    let limiter = RateLimiter::new(0, 0, Duration::from_secs(60));
    let start = Instant::now();
    drop(
        tokio::time::timeout(Duration::from_secs(1), limiter.acquire())
            .await
            .unwrap(),
    );
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn an_absurdly_long_pause_is_capped_instead_of_overflowing() {
    let limiter = RateLimiter::new(4, 100, Duration::from_secs(300));
    limiter.pause_for(Duration::MAX);
    let start = Instant::now();
    drop(limiter.acquire().await);
    assert!(start.elapsed() >= Duration::from_secs(3600));
    assert!(start.elapsed() < Duration::from_secs(3601));
}
