//! How the server stays within bundlephobia's request limits: the rate
//! limiter on its own, then what the server does when the API pushes back.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use package_json_bundle_size_lsp::limiter::RateLimiter;
use serde_json::json;
#[cfg(unix)]
use support::create_pipe_that_blocks_readers;
use support::{FakeApi, Hint, TestProject, TestServer};
use tempfile::TempDir;
use tokio::time::Instant;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, Request, ResponseTemplate};

fn hint(line: u32, character: u32, label: &str) -> Hint {
    Hint {
        line,
        character,
        label: label.into(),
    }
}

fn package_json_with(entries: &str) -> String {
    format!("{{\n  \"dependencies\": {{\n{entries}\n  }}\n}}\n")
}

fn dependency_names(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("dep{index}")).collect()
}

fn package_json_depending_on(names: &[String]) -> String {
    let entries: Vec<String> = names
        .iter()
        .map(|name| format!("    \"{name}\": \"1.0.0\""))
        .collect();
    package_json_with(&entries.join(",\n"))
}

fn size_response_for(package: &str, response: ResponseTemplate) -> Mock {
    Mock::given(method("GET"))
        .and(path("/api/size"))
        .and(query_param("package", package))
        .respond_with(response)
}

fn size_of(bytes: u64) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "gzip": bytes }))
}

fn with_retry_after(status: u16, retry_after: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).insert_header("Retry-After", retry_after)
}

async fn wait_until_requested(api: &FakeApi, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while api.requested().await.len() < count {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the API did not receive {count} request(s) in time"));
}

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

#[tokio::test]
async fn retry_after_pauses_requests() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", with_retry_after(429, "1"))
        .up_to_n_times(1)
        .mount(&api.server)
        .await;
    size_response_for("a@1.0.0", size_of(1000))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server
        .wait_for_log("a@1.0.0: request failed (HTTP 429, retry after 1s)")
        .await;

    let paused_at = Instant::now();
    server.save(&pkg).await;
    let shown = server.wait_for_hints(&pkg, 1).await;

    assert!(paused_at.elapsed() >= Duration::from_millis(900));
    assert_eq!(shown, vec![hint(2, 16, "1 kB")]);
    server.shutdown().await;
}

#[tokio::test]
async fn rate_limited_query_is_retried_after_the_pause_without_a_save() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", with_retry_after(429, "1"))
        .up_to_n_times(1)
        .mount(&api.server)
        .await;
    size_response_for("a@1.0.0", size_of(1000))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server
        .wait_for_log("a@1.0.0: request failed (HTTP 429, retry after 1s)")
        .await;
    let paused_at = Instant::now();

    let shown = server.wait_for_hints(&pkg, 1).await;

    assert!(paused_at.elapsed() >= Duration::from_millis(900));
    assert_eq!(shown, vec![hint(2, 16, "1 kB")]);
    assert_eq!(api.requested().await, vec!["a@1.0.0", "a@1.0.0"]);
    server.shutdown().await;
}

#[tokio::test]
async fn rate_limited_query_stops_retrying_after_three_attempts_until_the_next_save() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", with_retry_after(429, "1"))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    wait_until_requested(&api, 3).await;

    tokio::time::sleep(Duration::from_millis(1500)).await;
    let attempts_before_save = api.requested().await.len();
    server.save(&pkg).await;
    wait_until_requested(&api, 4).await;

    assert_eq!(attempts_before_save, 3);
    server.shutdown().await;
}

#[tokio::test]
async fn service_unavailable_with_retry_after_is_rate_limited() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", with_retry_after(503, "120"))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server
        .wait_for_log("a@1.0.0: request failed (HTTP 503, retry after 120s)")
        .await;

    assert_eq!(server.inlay_hints(&pkg).await, vec![]);
    server.shutdown().await;
}

#[tokio::test]
async fn service_unavailable_without_retry_after_is_retried_without_pause() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&api.server)
        .await;
    size_response_for("a@1.0.0", size_of(1000))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    let log = server
        .wait_for_log("a@1.0.0: request failed (HTTP 503")
        .await;
    assert!(!log.contains("retry after"), "{log}");

    server.save(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 16, "1 kB")]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn too_many_requests_with_an_unreadable_retry_after_pauses_for_a_minute() {
    let api = FakeApi::empty().await;
    size_response_for(
        "a@1.0.0",
        with_retry_after(429, "Wed, 21 Oct 2015 07:28:00 GMT"),
    )
    .mount(&api.server)
    .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server
        .wait_for_log("a@1.0.0: request failed (HTTP 429, retry after 60s)")
        .await;

    server.shutdown().await;
}

#[tokio::test]
async fn hints_appear_progressively() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", size_of(1000).set_delay(Duration::from_secs(3)))
        .mount(&api.server)
        .await;
    size_response_for("b@1.0.0", size_of(2000))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with("    \"a\": \"1.0.0\",\n    \"b\": \"1.0.0\""),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    let opened_at = Instant::now();
    server.open(&pkg).await;

    let shown = server.wait_for_hints(&pkg, 1).await;

    assert!(opened_at.elapsed() < Duration::from_secs(2));
    assert_eq!(shown, vec![hint(3, 16, "2 kB")]);
    server.shutdown().await;
}

#[tokio::test]
async fn exits_promptly_with_requests_in_flight() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", size_of(1000).set_delay(Duration::from_secs(30)))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    wait_until_requested(&api, 1).await;

    let shutdown_started = Instant::now();
    server.shutdown().await;

    assert!(shutdown_started.elapsed() < Duration::from_secs(2));
}

#[cfg(unix)]
#[tokio::test]
async fn exits_promptly_with_a_blocking_task_that_never_returns() {
    let api = FakeApi::empty().await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let cache = TempDir::new().unwrap();
    create_pipe_that_blocks_readers(&cache.path().join("sizes-v1").join("a@1.0.0.json"));
    let mut server = TestServer::start_with_cache(&api.uri(), project.root(), cache.path()).await;
    server.open(&pkg).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let shutdown_started = Instant::now();
    server.shutdown().await;

    assert!(shutdown_started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn at_most_four_requests_are_in_flight_at_once() {
    const RESPONSE_DELAY: Duration = Duration::from_millis(600);
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let api = FakeApi::empty().await;
    let record_arrival_and_answer_slowly = {
        let arrivals = Arc::clone(&arrivals);
        move |_: &Request| {
            arrivals.lock().unwrap().push(Instant::now());
            size_of(1000).set_delay(RESPONSE_DELAY)
        }
    };
    Mock::given(method("GET"))
        .and(path("/api/size"))
        .respond_with(record_arrival_and_answer_slowly)
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let names = dependency_names(8);
    let pkg = project.write("package.json", &package_json_depending_on(&names));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 8).await;

    let arrivals = arrivals.lock().unwrap().clone();
    assert_eq!(arrivals.len(), 8);
    let first_four_done_at = arrivals[0] + RESPONSE_DELAY;
    let fifth_started_at = arrivals[4];
    assert!(
        first_four_done_at.saturating_duration_since(fifth_started_at) < Duration::from_millis(100),
        "the fifth request started {:?} before the first four could finish",
        first_four_done_at.saturating_duration_since(fifth_started_at)
    );
    server.shutdown().await;
}

#[tokio::test]
async fn no_more_than_a_hundred_requests_start_within_a_window() {
    let names = dependency_names(101);
    let versioned: Vec<String> = names.iter().map(|name| format!("{name}@1.0.0")).collect();
    let sizes: Vec<(&str, u64)> = versioned
        .iter()
        .map(|query| (query.as_str(), 1000))
        .collect();
    let api = FakeApi::with_sizes(&sizes).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_depending_on(&names));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 100).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    assert_eq!(api.requested().await.len(), 100);
    assert_eq!(server.inlay_hints(&pkg).await.len(), 100);
    server.shutdown().await;
}

#[tokio::test]
async fn sizes_read_from_disk_do_not_use_the_request_budget() {
    let api = FakeApi::empty().await;
    let project = TestProject::new();
    let names = dependency_names(120);
    let pkg = project.write("package.json", &package_json_depending_on(&names));
    let cache = TempDir::new().unwrap();
    let entries_dir = cache.path().join("sizes-v1");
    std::fs::create_dir_all(&entries_dir).unwrap();
    for name in &names {
        std::fs::write(
            entries_dir.join(format!("{name}@1.0.0.json")),
            r#"{"gzip": 1000}"#,
        )
        .unwrap();
    }
    let mut server = TestServer::start_with_cache(&api.uri(), project.root(), cache.path()).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 120).await;

    assert_eq!(api.requested().await, Vec::<String>::new());
    server.shutdown().await;
}
