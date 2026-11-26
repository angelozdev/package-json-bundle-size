//! Which dependency specifiers get a size hint, and how fetch failures are handled.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

mod support;

use std::time::Duration;

use support::{FakeApi, Hint, TestProject, TestServer, package_param};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, Request, ResponseTemplate};

/// A 429 pauses every request that has not started yet, so the answer comes
/// late enough for the other requests of the same test to have started.
const THROTTLED_ANSWER_DELAY: Duration = Duration::from_millis(300);

/// One dependency, on line 2, with its hint at the end of that line.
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

fn size_response_for(package: &str, response: ResponseTemplate) -> Mock {
    Mock::given(method("GET"))
        .and(path("/api/size"))
        .and(query_param("package", package))
        .respond_with(response)
}

fn assert_no_error_ui(server: &TestServer) {
    assert_eq!(
        server.notifications("textDocument/publishDiagnostics"),
        Vec::<serde_json::Value>::new()
    );
    assert_eq!(
        server.notifications("window/showMessage"),
        Vec::<serde_json::Value>::new()
    );
}

async fn serve_truncated_size_responses() -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a local port");
    let api_url = format!("http://{}", listener.local_addr().expect("local address"));
    tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            tokio::spawn(answer_with_a_body_shorter_than_declared(connection));
        }
    });
    api_url
}

async fn answer_with_a_body_shorter_than_declared(mut connection: TcpStream) {
    let mut request_lines = BufReader::new(&mut connection).lines();
    while let Ok(Some(line)) = request_lines.next_line().await {
        if line.is_empty() {
            break;
        }
    }
    let headers =
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n";
    let _ = connection.write_all(headers.as_bytes()).await;
    let _ = connection.write_all(b"{\"gzip\":").await;
}

#[tokio::test]
async fn skips_non_registry_specifiers_without_requests() {
    let api = FakeApi::with_sizes(&[("lodash@4.17.21", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with(
            r#"    "w": "workspace:*",
    "f": "file:../x",
    "g": "github:u/r",
    "s": "u/r",
    "git": "git+https://example.com/u/r.git",
    "t": "https://x/y.tgz",
    "lodash": "^4.17.21""#,
        ),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(8, 24, "1 kB")]
    );
    assert_eq!(api.requested().await, vec!["lodash@4.17.21"]);
    server.shutdown().await;
}

#[tokio::test]
async fn alias_shows_size_of_real_package() {
    let api = FakeApi::with_sizes(&[("is-odd@3.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with(r#"    "left-pad": "npm:is-odd@^3.0.0""#),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 35, "1 kB")]
    );
    assert_eq!(api.requested().await, vec!["is-odd@3.0.0"]);
    server.shutdown().await;
}

#[tokio::test]
async fn dist_tag_queries_latest() {
    let api = FakeApi::with_sizes(&[("react", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with(r#"    "react": "latest""#),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 21, "1 kB")]
    );
    assert_eq!(api.requested().await, vec!["react"]);
    server.shutdown().await;
}

#[tokio::test]
async fn missing_package_shows_nothing_and_logs() {
    let api = FakeApi::with_sizes(&[]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with(r#"    "this-does-not-exist": "1.0.0""#),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server
        .wait_for_log("this-does-not-exist@1.0.0: unavailable (HTTP 404)")
        .await;

    assert_eq!(server.inlay_hints(&pkg).await, vec![]);
    assert_no_error_ui(&server);
    server.shutdown().await;
}

#[tokio::test]
async fn not_found_is_not_requested_again_in_session() {
    let api = FakeApi::empty().await;
    size_response_for("x@1.0.0", ResponseTemplate::new(404))
        .expect(1)
        .mount(&api.server)
        .await;
    size_response_for(
        "b@2.0.0",
        ResponseTemplate::new(200).set_body_json(serde_json::json!({ "gzip": 2000 })),
    )
    .mount(&api.server)
    .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "x": "1.0.0""#));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_log("x@1.0.0: unavailable (HTTP 404)").await;

    let with_second_dependency = package_json_with("    \"x\": \"1.0.0\",\n    \"b\": \"2.0.0\"");
    server.change(&pkg, &with_second_dependency).await;
    server.save(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;

    api.server.verify().await;
    server.shutdown().await;
}

#[tokio::test]
async fn server_error_is_retried_on_next_save() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", ResponseTemplate::new(500))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&api.server)
        .await;
    size_response_for(
        "a@1.0.0",
        ResponseTemplate::new(200).set_body_json(serde_json::json!({ "gzip": 312 })),
    )
    .mount(&api.server)
    .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server
        .wait_for_log("a@1.0.0: request failed (HTTP 500)")
        .await;
    assert_eq!(server.inlay_hints(&pkg).await, vec![]);

    server.save(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 16, "312 B")]
    );
    assert_no_error_ui(&server);
    server.shutdown().await;
}

#[tokio::test]
async fn non_json_error_body_is_transient() {
    let api = FakeApi::empty().await;
    Mock::given(method("GET"))
        .and(path("/api/size"))
        .respond_with(ResponseTemplate::new(502).set_body_string("<html>Bad Gateway</html>"))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server
        .wait_for_log("a@1.0.0: request failed (HTTP 502)")
        .await;

    assert_eq!(server.inlay_hints(&pkg).await, vec![]);
    server.shutdown().await;
}

#[tokio::test]
async fn ok_response_without_a_size_is_transient() {
    let api = FakeApi::empty().await;
    Mock::given(method("GET"))
        .and(path("/api/size"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "size": 5 })))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server
        .wait_for_log("a@1.0.0: request failed (invalid response)")
        .await;

    assert_eq!(server.inlay_hints(&pkg).await, vec![]);
    server.shutdown().await;
}

#[tokio::test]
async fn status_decides_between_unavailable_and_transient() {
    let api = FakeApi::empty().await;
    let status_named_by_package =
        |request: &Request| match package_param(request).unwrap_or_default().as_str() {
            "forbidden@1.0.0" => ResponseTemplate::new(403),
            "timeout@1.0.0" => ResponseTemplate::new(408),
            _ => ResponseTemplate::new(429).set_delay(THROTTLED_ANSWER_DELAY),
        };
    Mock::given(method("GET"))
        .and(path("/api/size"))
        .respond_with(status_named_by_package)
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with(
            "    \"forbidden\": \"1.0.0\",\n    \"timeout\": \"1.0.0\",\n    \"throttled\": \"1.0.0\"",
        ),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server
        .wait_for_log("forbidden@1.0.0: unavailable (HTTP 403)")
        .await;
    server
        .wait_for_log("timeout@1.0.0: request failed (HTTP 408)")
        .await;
    server
        .wait_for_log("throttled@1.0.0: request failed (HTTP 429, retry after 60s)")
        .await;
    server.shutdown().await;
}

#[tokio::test]
async fn unreadable_body_is_transient_and_logged_with_its_cause() {
    let api_url = serve_truncated_size_responses().await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api_url, project.root()).await;
    server.open(&pkg).await;

    let log = server.wait_for_log("a@1.0.0: request failed (").await;

    assert!(!log.contains("invalid response"), "{log}");
    assert_eq!(server.inlay_hints(&pkg).await, vec![]);
    server.shutdown().await;
}
