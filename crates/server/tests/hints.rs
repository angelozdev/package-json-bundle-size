//! The inlay hints the server shows for dependency sizes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

mod support;

use std::time::Duration;

use serde_json::json;
use support::{FakeApi, Hint, TestProject, TestServer};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn shows_gzip_size_after_dependency_line() {
    let api = FakeApi::with_sizes(&[("lodash@4.17.21", 25788)]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        "{\n  \"dependencies\": {\n    \"lodash\": \"^4.17.21\"\n  }\n}\n",
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![Hint {
            line: 2,
            character: 24,
            label: "25.2 kB".into()
        }]
    );
    assert_eq!(api.requested().await, vec!["lodash@4.17.21"]);
    server.shutdown().await;
}

#[tokio::test]
async fn save_settling_during_a_refresh_is_followed_by_another_refresh() {
    const SECOND_SIZE_DELAY: Duration = Duration::from_millis(300);
    const REFRESH_REPLY_DELAY: Duration = Duration::from_secs(1);
    let api = FakeApi::empty().await;
    for (package, gzip, delay) in [
        ("a@1.0.0", 1000, Duration::ZERO),
        ("b@1.0.0", 2000, SECOND_SIZE_DELAY),
    ] {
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
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\"\n  }\n}\n",
    );
    let mut server = TestServer::start_with_slow_refresh_replies(
        &api.uri(),
        project.root(),
        REFRESH_REPLY_DELAY,
    )
    .await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;
    server.save(&pkg).await;
    server.wait_for_refresh(1).await;

    server
        .change(
            &pkg,
            "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\",\n    \"b\": \"1.0.0\"\n  }\n}\n",
        )
        .await;
    server.save(&pkg).await;
    server.wait_for_hints(&pkg, 2).await;
    server.wait_for_refresh(2).await;
    tokio::time::sleep(REFRESH_REPLY_DELAY + REFRESH_REPLY_DELAY / 2).await;

    assert_eq!(server.refresh_requests(), 2);
    server.shutdown().await;
}
