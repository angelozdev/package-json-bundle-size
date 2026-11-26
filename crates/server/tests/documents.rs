//! How the server follows the lifecycle of open package.json documents.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

mod support;

use std::path::Path;

use support::{FakeApi, Hint, TestProject, TestServer};

/// One dependency, on line 2, with its hint at the end of that line.
const ONE_DEPENDENCY: &str = "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\"\n  }\n}\n";

fn hint(line: u32, character: u32, label: &str) -> Hint {
    Hint {
        line,
        character,
        label: label.into(),
    }
}

/// Opens `last` and waits for its first hint. The server handles messages in
/// order, so once that hint is there, everything opened before `last` has been
/// handled too.
async fn open_last_and_wait_for_its_hint(server: &mut TestServer, last: &Path) {
    server.open(last).await;
    server.wait_for_hints(last, 1).await;
}

#[tokio::test]
async fn shows_hints_for_all_dependency_sections() {
    let api = FakeApi::with_sizes(&[
        ("@babel/core@7.24.0", 1000),
        ("c@1.0.0", 2000),
        ("d@1.0.0", 3072),
    ])
    .await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        r#"{
  "dependencies": {
    "@babel/core": "7.24.0"
  },
  "devDependencies": {
    "c": "1.0.0"
  },
  "peerDependencies": {
    "c": "1.0.0"
  },
  "optionalDependencies": {
    "d": "1.0.0"
  }
}
"#,
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 4).await,
        vec![
            hint(2, 27, "1 kB"),
            hint(5, 16, "2 kB"),
            hint(8, 16, "2 kB"),
            hint(11, 16, "3 kB"),
        ]
    );
    let requested = api.requested().await;
    assert!(requested.contains(&"@babel/core@7.24.0".to_owned()));
    assert_eq!(
        requested.iter().filter(|q| *q == "c@1.0.0").count(),
        1,
        "{requested:?}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn ignores_json_files_not_named_package_json() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let manifest_depending_on =
        |name: &str| format!("{{\"dependencies\": {{\"{name}\": \"1.0.0\"}}}}");
    let tsconfig = project.write("tsconfig.json", &manifest_depending_on("x"));
    let nested = project.write("nested/my-package.json", &manifest_depending_on("y"));
    let backup = project.write("package.json.bak", &manifest_depending_on("z"));
    let pkg = project.write("package.json", &manifest_depending_on("a"));
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    for ignored in [&tsconfig, &nested, &backup] {
        server.open(ignored).await;
    }
    open_last_and_wait_for_its_hint(&mut server, &pkg).await;

    assert_eq!(api.requested().await, vec!["a@1.0.0"]);
    for ignored in [&tsconfig, &nested, &backup] {
        assert_eq!(server.inlay_hints(ignored).await, vec![]);
    }
    server.shutdown().await;
}

#[tokio::test]
async fn hints_follow_unsaved_edits_without_new_requests() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 16, "1 kB")]
    );

    let edited = ONE_DEPENDENCY.replace(
        "  \"dependencies\"",
        "  \"name\": \"x\",\n  \"dependencies\"",
    );
    server.change(&pkg, &edited).await;

    assert_eq!(server.inlay_hints(&pkg).await, vec![hint(3, 16, "1 kB")]);
    assert_eq!(api.requested().await.len(), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn save_fetches_only_new_dependencies() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000), ("b@2.0.0", 2000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;

    let edited = "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\",\n    \"b\": \"2.0.0\"\n  }\n}\n";
    server.change(&pkg, edited).await;
    server.save(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 2).await,
        vec![hint(2, 17, "1 kB"), hint(3, 16, "2 kB")]
    );
    assert_eq!(api.requested().await, vec!["a@1.0.0", "b@2.0.0"]);
    server.shutdown().await;
}

#[tokio::test]
async fn invalid_json_while_typing_hides_hints_until_fixed() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;

    server
        .change(
            &pkg,
            "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\",\n    \"b\": ",
        )
        .await;
    assert_eq!(server.inlay_hints(&pkg).await, vec![]);

    server.change(&pkg, ONE_DEPENDENCY).await;
    assert_eq!(server.inlay_hints(&pkg).await, vec![hint(2, 16, "1 kB")]);
    assert_eq!(api.requested().await, vec!["a@1.0.0"]);
    server.shutdown().await;
}

#[tokio::test]
async fn saving_invalid_json_keeps_previous_hints() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;

    let text_mid_keystroke = "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\",\n    \"b\": ";
    server.change(&pkg, text_mid_keystroke).await;
    server.save(&pkg).await;
    server.change(&pkg, ONE_DEPENDENCY).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 16, "1 kB")]
    );
    assert_eq!(api.requested().await, vec!["a@1.0.0"]);
    server.shutdown().await;
}

#[tokio::test]
async fn edited_spec_hides_hint_until_saved() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000), ("a@2.0.0", 2000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;

    server
        .change(&pkg, &ONE_DEPENDENCY.replace("1.0.0", "2.0.0"))
        .await;
    assert_eq!(server.inlay_hints(&pkg).await, vec![]);

    server.save(&pkg).await;
    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 16, "2 kB")]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn resaving_a_known_spec_refreshes_hints() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000), ("a@2.0.0", 2000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;
    server
        .change(&pkg, &ONE_DEPENDENCY.replace("1.0.0", "2.0.0"))
        .await;
    server.save(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;
    server.wait_for_refresh(2).await;

    server.change(&pkg, ONE_DEPENDENCY).await;
    server.save(&pkg).await;

    server.wait_for_refresh(3).await;
    assert_eq!(server.inlay_hints(&pkg).await, vec![hint(2, 16, "1 kB")]);
    assert_eq!(api.requested().await, vec!["a@1.0.0", "a@2.0.0"]);
    server.shutdown().await;
}

#[tokio::test]
async fn closed_document_returns_no_hints() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", ONE_DEPENDENCY);
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;

    server.close(&pkg).await;

    assert_eq!(server.inlay_hints(&pkg).await, vec![]);
    server.shutdown().await;
}
