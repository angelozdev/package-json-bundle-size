//! Holding the answer to an inlay hint request until the sizes it shows are
//! known, and the single refresh the server asks for after a save.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

mod support;

use std::time::Duration;

use package_json_bundle_size_lsp::Config;
use serde_json::json;
#[cfg(unix)]
use support::create_pipe_that_blocks_readers;
use support::{FakeApi, Hint, TestProject, TestServer};
use tokio::time::Instant;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const REQUEST_CANCELLED: i64 = -32800;
const TIMER_SLACK: Duration = Duration::from_millis(50);
const NO_MORE_REFRESHES_EXPECTED_WITHIN: Duration = Duration::from_millis(300);

const ONE_DEPENDENCY: &str = "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\"\n  }\n}\n";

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

fn config_from(args: &[&str]) -> Config {
    Config::from_args(
        args.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .into_iter(),
    )
}

async fn serve_size(api: &FakeApi, package: &str, gzip: u64, delay: Duration) {
    Mock::given(method("GET"))
        .and(path("/api/size"))
        .and(query_param("package", package))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "gzip": gzip }))
                .set_delay(delay),
        )
        .mount(&api.server)
        .await;
}

#[test]
fn hint_wait_flag_sets_the_wait_limit_in_milliseconds() {
    let config = config_from(&["--hint-wait-ms", "250"]);
    assert_eq!(config.hint_wait, Duration::from_millis(250));
}

#[test]
fn without_the_hint_wait_flag_the_wait_limit_is_ten_seconds() {
    assert_eq!(config_from(&[]).hint_wait, Duration::from_secs(10));
}

#[test]
fn hint_wait_that_is_not_a_number_of_milliseconds_is_ignored() {
    for value in ["soon", "-5", "1.5", ""] {
        let config = config_from(&["--hint-wait-ms", value]);
        assert_eq!(config.hint_wait, Duration::from_secs(10), "{value:?}");
    }
    assert_eq!(
        config_from(&["--hint-wait-ms"]).hint_wait,
        Duration::from_secs(10)
    );
}

#[tokio::test]
async fn first_answer_already_contains_known_sizes() {
    let api = FakeApi::empty().await;
    serve_size(&api, "a@1.0.0", 1000, Duration::from_millis(300)).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    let answered = server.inlay_hints(&pkg).await;

    assert_eq!(answered, vec![hint(2, 16, "1 kB")]);
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn answer_waits_for_document_queries_still_being_computed() {
    const LOCKFILE_DELAY: Duration = Duration::from_millis(400);
    let api = FakeApi::with_sizes(&[("lodash@4.18.1", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        "{\n  \"dependencies\": {\n    \"lodash\": \"^4.17.21\"\n  }\n}\n",
    );
    let lockfile = project.root().join("package-lock.json");
    create_pipe_that_blocks_readers(&lockfile);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    let lockfile_arrives_late = std::thread::spawn(move || {
        std::thread::sleep(LOCKFILE_DELAY);
        std::fs::write(
            lockfile,
            json!({ "lockfileVersion": 3, "packages": {
                "": {},
                "node_modules/lodash": { "version": "4.18.1" },
            } })
            .to_string(),
        )
        .unwrap();
    });
    let opened_at = Instant::now();
    server.open(&pkg).await;

    let answered = server.inlay_hints(&pkg).await;

    assert!(opened_at.elapsed() >= LOCKFILE_DELAY.saturating_sub(TIMER_SLACK));
    assert_eq!(answered, vec![hint(2, 24, "1 kB")]);
    lockfile_arrives_late.join().unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn answer_returns_what_it_has_at_the_wait_limit() {
    const WAIT_LIMIT: Duration = Duration::from_millis(500);
    const SLOW_SIZE_DELAY: Duration = Duration::from_secs(3);
    let api = FakeApi::empty().await;
    serve_size(&api, "a@1.0.0", 1000, SLOW_SIZE_DELAY).await;
    serve_size(&api, "b@1.0.0", 2000, Duration::ZERO).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with("    \"a\": \"1.0.0\",\n    \"b\": \"1.0.0\""),
    );
    let mut server =
        TestServer::start_with_args(&api.uri(), project.root(), &["--hint-wait-ms", "500"]).await;
    let opened_at = Instant::now();
    server.open(&pkg).await;

    let answered = server.inlay_hints(&pkg).await;

    assert!(opened_at.elapsed() >= WAIT_LIMIT.saturating_sub(TIMER_SLACK));
    assert!(opened_at.elapsed() < SLOW_SIZE_DELAY / 2);
    assert_eq!(answered, vec![hint(3, 16, "2 kB")]);
    assert_eq!(
        server.wait_for_hints(&pkg, 2).await,
        vec![hint(2, 17, "1 kB"), hint(3, 16, "2 kB")]
    );
    tokio::time::sleep(NO_MORE_REFRESHES_EXPECTED_WITHIN).await;
    assert_eq!(server.refresh_requests(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn answer_covers_only_the_requested_lines_when_deciding_to_wait() {
    const SLOW_SIZE_DELAY: Duration = Duration::from_secs(2);
    let api = FakeApi::empty().await;
    serve_size(&api, "slow@1.0.0", 1000, SLOW_SIZE_DELAY).await;
    serve_size(&api, "fast@1.0.0", 2000, Duration::ZERO).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with("    \"slow\": \"1.0.0\",\n    \"fast\": \"1.0.0\""),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    let opened_at = Instant::now();
    server.open(&pkg).await;

    let answered = server.inlay_hints_in_lines(&pkg, 3..4).await;

    assert!(opened_at.elapsed() < SLOW_SIZE_DELAY / 2);
    assert_eq!(answered, vec![hint(3, 19, "2 kB")]);
    server.shutdown().await;
}

#[tokio::test]
async fn opening_sends_no_refresh() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 1).await;
    tokio::time::sleep(NO_MORE_REFRESHES_EXPECTED_WITHIN).await;

    assert_eq!(server.refresh_requests(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn save_sends_one_refresh_after_its_queries_settle() {
    const NEW_SIZE_DELAY: Duration = Duration::from_millis(600);
    let api = FakeApi::empty().await;
    serve_size(&api, "a@1.0.0", 1000, Duration::ZERO).await;
    serve_size(&api, "b@1.0.0", 2000, NEW_SIZE_DELAY).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;
    let edited = package_json_with("    \"a\": \"1.0.0\",\n    \"b\": \"1.0.0\"");
    server.change(&pkg, &edited).await;
    let saved_at = Instant::now();
    server.save(&pkg).await;

    server.wait_for_refresh(1).await;

    assert!(saved_at.elapsed() >= NEW_SIZE_DELAY.saturating_sub(TIMER_SLACK));
    assert_eq!(
        server.inlay_hints(&pkg).await,
        vec![hint(2, 17, "1 kB"), hint(3, 16, "2 kB")]
    );
    tokio::time::sleep(NO_MORE_REFRESHES_EXPECTED_WITHIN).await;
    assert_eq!(server.refresh_requests(), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn held_answers_do_not_block_other_requests() {
    const HELD_REQUESTS: usize = 6;
    const SLOW_SIZE_DELAY: Duration = Duration::from_secs(2);
    let api = FakeApi::empty().await;
    serve_size(&api, "slow@1.0.0", 1000, SLOW_SIZE_DELAY).await;
    serve_size(&api, "fast@1.0.0", 2000, Duration::ZERO).await;
    let project = TestProject::new();
    let text = package_json_with("    \"slow\": \"1.0.0\",\n    \"fast\": \"1.0.0\"");
    let pkg = project.write("package.json", &text);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    assert_eq!(
        server.inlay_hints_in_lines(&pkg, 3..4).await,
        vec![hint(3, 19, "2 kB")]
    );
    let mut held = Vec::new();
    for _ in 0..HELD_REQUESTS {
        held.push(server.send_inlay_hint_request(&pkg, 2..3).await);
    }

    let asked_at = Instant::now();
    server
        .change(&pkg, &text.replace("\"fast\": ", "\"fast\":    "))
        .await;
    let answered = server.inlay_hints_in_lines(&pkg, 3..4).await;

    assert!(
        asked_at.elapsed() < SLOW_SIZE_DELAY / 2,
        "answered after {:?}",
        asked_at.elapsed()
    );
    assert_eq!(answered, vec![hint(3, 22, "2 kB")]);
    for request in held {
        assert_eq!(request.answer().await, vec![hint(2, 20, "1 kB")]);
    }
    server.shutdown().await;
}

#[tokio::test]
async fn cancelled_held_request_is_answered_as_cancelled_right_away() {
    const SLOW_SIZE_DELAY: Duration = Duration::from_secs(3);
    let api = FakeApi::empty().await;
    serve_size(&api, "a@1.0.0", 1000, SLOW_SIZE_DELAY).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    let held = server.send_inlay_hint_request(&pkg, 0..100_000).await;
    let cancelled_at = Instant::now();
    server.cancel(&held).await;

    let code = held.error_code().await;

    assert_eq!(code, REQUEST_CANCELLED);
    assert!(cancelled_at.elapsed() < SLOW_SIZE_DELAY / 2);
    assert_eq!(
        server.inlay_hints(&pkg).await,
        vec![hint(2, 16, "1 kB")],
        "the server keeps answering after a cancelled request"
    );
    server.shutdown().await;
}
