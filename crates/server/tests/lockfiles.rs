//! Which version of a dependency the server measures when a lockfile pins one.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

mod support;

use std::time::Duration;

use serde_json::{Value, json};
use support::{ClientRoots, FakeApi, Hint, TestProject, TestServer};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const LODASH_DEPENDENCY: &str = "{\n  \"dependencies\": {\n    \"lodash\": \"^4.17.21\"\n  }\n}\n";
const OLD_LODASH_DEPENDENCY: &str =
    "{\n  \"dependencies\": {\n    \"lodash\": \"^3.0.0\"\n  }\n}\n";

fn hint(line: u32, character: u32, label: &str) -> Hint {
    Hint {
        line,
        character,
        label: label.into(),
    }
}

fn package_lock(installed: &[(&str, &str)]) -> String {
    let mut packages = serde_json::Map::new();
    packages.insert(String::new(), json!({}));
    for &(key, version) in installed {
        packages.insert(key.to_owned(), json!({ "version": version }));
    }
    json!({ "lockfileVersion": 3, "packages": Value::Object(packages) }).to_string()
}

#[tokio::test]
async fn uses_version_from_package_lock() {
    let api = FakeApi::with_sizes(&[("lodash@4.18.1", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", LODASH_DEPENDENCY);
    project.write(
        "package-lock.json",
        &package_lock(&[("node_modules/lodash", "4.18.1")]),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 24, "1 kB")]
    );
    assert_eq!(api.requested().await, vec!["lodash@4.18.1"]);
    server.shutdown().await;
}

#[tokio::test]
async fn falls_back_to_range_minimum_when_lockfile_lacks_dependency() {
    let api = FakeApi::with_sizes(&[("lodash@4.17.21", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", LODASH_DEPENDENCY);
    project.write(
        "package-lock.json",
        &package_lock(&[("node_modules/react", "18.2.0")]),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 1).await;
    assert_eq!(api.requested().await, vec!["lodash@4.17.21"]);
    server.shutdown().await;
}

#[tokio::test]
async fn lockfile_version_outside_the_range_is_ignored() {
    let api = FakeApi::with_sizes(&[("lodash@4.17.21", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", LODASH_DEPENDENCY);
    project.write(
        "package-lock.json",
        &package_lock(&[("node_modules/lodash", "3.10.1")]),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 1).await;
    assert_eq!(api.requested().await, vec!["lodash@4.17.21"]);
    server.shutdown().await;
}

#[tokio::test]
async fn monorepo_package_uses_root_lockfile() {
    let api = FakeApi::with_sizes(&[("lodash@3.10.1", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("packages/foo/package.json", OLD_LODASH_DEPENDENCY);
    project.write(
        "package-lock.json",
        &package_lock(&[
            ("node_modules/lodash", "4.18.1"),
            ("packages/foo/node_modules/lodash", "3.10.1"),
        ]),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 1).await;
    assert_eq!(api.requested().await, vec!["lodash@3.10.1"]);
    server.shutdown().await;
}

#[tokio::test]
async fn lockfile_above_workspace_root_is_ignored() {
    let api = FakeApi::with_sizes(&[("lodash@4.17.21", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("packages/foo/package.json", LODASH_DEPENDENCY);
    project.write(
        "package-lock.json",
        &package_lock(&[("node_modules/lodash", "4.18.1")]),
    );
    let mut server = TestServer::start(&api.uri(), &project.root().join("packages/foo")).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 1).await;
    assert_eq!(api.requested().await, vec!["lodash@4.17.21"]);
    server.shutdown().await;
}

#[tokio::test]
async fn root_uri_is_the_workspace_root_when_the_client_sends_no_folders() {
    let api = FakeApi::with_sizes(&[("lodash@4.18.1", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("packages/foo/package.json", LODASH_DEPENDENCY);
    project.write(
        "package-lock.json",
        &package_lock(&[("node_modules/lodash", "4.18.1")]),
    );
    let mut server =
        TestServer::start_with_roots(&api.uri(), ClientRoots::RootUri(project.root())).await;
    server.open(&pkg).await;

    server.wait_for_hints(&pkg, 1).await;
    assert_eq!(api.requested().await, vec!["lodash@4.18.1"]);
    server.shutdown().await;
}

#[tokio::test]
async fn without_a_workspace_root_only_the_package_directory_is_searched() {
    let api = FakeApi::with_sizes(&[("lodash@4.17.21", 1000), ("lodash@3.10.1", 2000)]).await;
    let project = TestProject::new();
    let without_own_lockfile = project.write("packages/foo/package.json", LODASH_DEPENDENCY);
    let with_own_lockfile = project.write("packages/bar/package.json", OLD_LODASH_DEPENDENCY);
    project.write(
        "package-lock.json",
        &package_lock(&[("node_modules/lodash", "4.18.1")]),
    );
    project.write(
        "packages/bar/package-lock.json",
        &package_lock(&[("node_modules/lodash", "3.10.1")]),
    );
    let mut server = TestServer::start_with_roots(&api.uri(), ClientRoots::Nothing).await;
    server.open(&without_own_lockfile).await;
    server.wait_for_hints(&without_own_lockfile, 1).await;
    server.open(&with_own_lockfile).await;
    server.wait_for_hints(&with_own_lockfile, 1).await;

    assert_eq!(
        api.requested().await,
        vec!["lodash@4.17.21", "lodash@3.10.1"]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn lockfile_change_is_picked_up_on_save() {
    let api = FakeApi::with_sizes(&[("lodash@4.18.1", 1000), ("lodash@4.18.2", 2000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", LODASH_DEPENDENCY);
    project.write(
        "package-lock.json",
        &package_lock(&[("node_modules/lodash", "4.18.1")]),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, 1).await;
    server.wait_for_refresh(1).await;

    project.write(
        "package-lock.json",
        &package_lock(&[("node_modules/lodash", "4.18.2")]),
    );
    server.save(&pkg).await;

    server.wait_for_refresh(2).await;
    assert_eq!(
        api.requested().await,
        vec!["lodash@4.18.1", "lodash@4.18.2"]
    );
    assert_eq!(server.inlay_hints(&pkg).await, vec![hint(2, 24, "2 kB")]);
    server.shutdown().await;
}

#[tokio::test]
async fn corrupt_lockfile_logs_and_uses_ranges() {
    let api = FakeApi::with_sizes(&[("lodash@4.17.21", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", LODASH_DEPENDENCY);
    let lockfile = project.write("package-lock.json", "{");
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    let log = server.wait_for_log("using version ranges").await;
    assert!(log.starts_with("lockfile "), "{log}");
    assert!(
        log.contains(&lockfile.display().to_string()),
        "{log} does not name {}",
        lockfile.display()
    );
    assert!(log.ends_with("; using version ranges"), "{log}");
    server.wait_for_hints(&pkg, 1).await;
    assert_eq!(api.requested().await, vec!["lodash@4.17.21"]);
    assert_eq!(
        server.notifications("textDocument/publishDiagnostics"),
        Vec::<Value>::new()
    );
    assert_eq!(
        server.notifications("window/showMessage"),
        Vec::<Value>::new()
    );
    server.assert_logs_use_log_type();
    server.shutdown().await;
}

#[tokio::test]
async fn uses_version_from_pnpm_lock() {
    let api = FakeApi::with_sizes(&[("lodash@4.18.1", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", LODASH_DEPENDENCY);
    project.write(
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  .:\n    dependencies:\n      lodash:\n        specifier: ^4.17.21\n        version: 4.18.1\n",
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 24, "1 kB")]
    );
    assert_eq!(api.requested().await, vec!["lodash@4.18.1"]);
    server.shutdown().await;
}

#[tokio::test]
async fn uses_version_from_yarn_lock() {
    let api = FakeApi::with_sizes(&[("lodash@4.18.1", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", LODASH_DEPENDENCY);
    project.write(
        "yarn.lock",
        "# THIS IS AN AUTOGENERATED FILE. DO NOT EDIT THIS FILE DIRECTLY.\n# yarn lockfile v1\n\n\nlodash@^4.17.21:\n  version \"4.18.1\"\n  resolved \"https://registry.yarnpkg.com/lodash/-/lodash-4.18.1.tgz#ff2b66c1f6326d59513de2407bf881439812771c\"\n  integrity sha512-dMInicTPVE8d1e5otfwmmjlxkZoUpiVLwyeTdUsi/Caj/gfzzblBcCE5sRHV/AsjuCmxWrte2TNGSYuCeCq+0Q==\n",
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(2, 24, "1 kB")]
    );
    assert_eq!(api.requested().await, vec!["lodash@4.18.1"]);
    server.shutdown().await;
}

#[tokio::test]
async fn workspace_dependency_linked_in_the_lockfile_gets_no_request_and_no_hint() {
    const SIZE_DELAY: Duration = Duration::from_millis(300);
    let api = FakeApi::empty().await;
    for (package, delay) in [("foo", Duration::ZERO), ("lodash@4.17.21", SIZE_DELAY)] {
        Mock::given(method("GET"))
            .and(path("/api/size"))
            .and(query_param("package", package))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "gzip": 1000 }))
                    .set_delay(delay),
            )
            .mount(&api.server)
            .await;
    }
    let project = TestProject::new();
    let pkg = project.write(
        "packages/bar/package.json",
        "{\n  \"dependencies\": {\n    \"foo\": \"*\",\n    \"lodash\": \"^4.17.21\"\n  }\n}\n",
    );
    project.write(
        "package-lock.json",
        &json!({ "lockfileVersion": 3, "packages": {
            "": {},
            "node_modules/foo": { "resolved": "packages/foo", "link": true },
        } })
        .to_string(),
    );
    let mut server = TestServer::start(&api.uri(), project.root()).await;
    server.open(&pkg).await;

    assert_eq!(
        server.wait_for_hints(&pkg, 1).await,
        vec![hint(3, 24, "1 kB")]
    );
    assert_eq!(api.requested().await, vec!["lodash@4.17.21"]);
    server.shutdown().await;
}
