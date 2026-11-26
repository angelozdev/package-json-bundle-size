//! The permanent on-disk cache: which sizes it keeps, how it names them and
//! what happens when it cannot be used.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use package_json_bundle_size_lsp::Config;
use serde_json::{Value, json};
use support::{FakeApi, Hint, TestProject, TestServer};
use tempfile::TempDir;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

fn package_json_with(entries: &str) -> String {
    format!("{{\n  \"dependencies\": {{\n{entries}\n  }}\n}}\n")
}

fn hint(line: u32, character: u32, label: &str) -> Hint {
    Hint {
        line,
        character,
        label: label.into(),
    }
}

fn args(args: &[&str]) -> impl Iterator<Item = String> {
    args.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .into_iter()
}

fn size_response_for(package: &str, response: ResponseTemplate) -> Mock {
    Mock::given(method("GET"))
        .and(path("/api/size"))
        .and(query_param("package", package))
        .respond_with(response)
}

fn entries_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("sizes-v1")
}

fn cached_entries(cache_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(entries_dir(cache_dir)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn read_entry(cache_dir: &Path, file_name: &str) -> Value {
    let text = std::fs::read_to_string(entries_dir(cache_dir).join(file_name)).unwrap();
    serde_json::from_str(&text).unwrap()
}

async fn open_and_wait_for_hints(
    api: &FakeApi,
    project: &TestProject,
    cache_dir: &Path,
    package_json: &Path,
    hints: usize,
) -> Vec<Hint> {
    let mut server = TestServer::start_with_cache(&api.uri(), project.root(), cache_dir).await;
    server.open(package_json).await;
    let shown = server.wait_for_hints(package_json, hints).await;
    server.shutdown().await;
    shown
}

#[test]
fn cache_dir_flag_sets_the_cache_directory() {
    let config = Config::from_args(args(&[
        "--api-url",
        "http://localhost:1",
        "--cache-dir",
        "/some/dir",
    ]));
    assert_eq!(config.api_url, "http://localhost:1");
    assert_eq!(config.cache_dir, Some(PathBuf::from("/some/dir")));
}

#[test]
fn without_cache_dir_flag_the_cache_lives_in_the_system_cache_dir() {
    let config = Config::from_args(args(&[]));
    if let Some(cache_dir) = config.cache_dir {
        assert!(
            cache_dir.ends_with("package-json-bundle-size-lsp"),
            "{cache_dir:?}"
        );
    }
}

#[tokio::test]
async fn second_server_reads_size_from_disk_cache() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let cache = TempDir::new().unwrap();

    open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;
    let shown = open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;

    assert_eq!(shown, vec![hint(2, 16, "1 kB")]);
    assert_eq!(api.requested().await.len(), 1);
}

#[tokio::test]
async fn scoped_package_is_cached() {
    let api = FakeApi::with_sizes(&[("@babel/core@7.24.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with(r#"    "@babel/core": "7.24.0""#),
    );
    let cache = TempDir::new().unwrap();

    open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;
    let shown = open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;

    assert_eq!(shown, vec![hint(2, 27, "1 kB")]);
    assert_eq!(api.requested().await.len(), 1);
}

#[tokio::test]
async fn entries_are_json_files_named_after_the_query() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000), ("@babel/core@7.24.0", 2048)]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with("    \"a\": \"1.0.0\",\n    \"@babel/core\": \"7.24.0\""),
    );
    let cache = TempDir::new().unwrap();

    open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 2).await;

    assert_eq!(
        cached_entries(cache.path()),
        vec!["@babel%2Fcore@7.24.0.json", "a@1.0.0.json"]
    );
    assert_eq!(
        read_entry(cache.path(), "@babel%2Fcore@7.24.0.json"),
        json!({ "gzip": 2048 })
    );
    assert_eq!(
        read_entry(cache.path(), "a@1.0.0.json"),
        json!({ "gzip": 1000 })
    );
}

#[tokio::test]
async fn latest_queries_are_not_cached_on_disk() {
    let api = FakeApi::with_sizes(&[("react", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write(
        "package.json",
        &package_json_with(r#"    "react": "latest""#),
    );
    let cache = TempDir::new().unwrap();

    open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;
    open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;

    assert_eq!(api.requested().await, vec!["react", "react"]);
    assert_eq!(cached_entries(cache.path()), Vec::<String>::new());
}

#[tokio::test]
async fn names_unsafe_in_file_names_are_not_cached() {
    let api = FakeApi::with_sizes(&[("a:b@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a:b": "1.0.0""#));
    let cache = TempDir::new().unwrap();

    open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;
    open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;

    assert_eq!(api.requested().await.len(), 2);
    assert_eq!(cached_entries(cache.path()), Vec::<String>::new());
}

#[tokio::test]
async fn transient_failures_are_not_cached() {
    let api = FakeApi::empty().await;
    size_response_for("a@1.0.0", ResponseTemplate::new(500))
        .mount(&api.server)
        .await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let cache = TempDir::new().unwrap();

    let mut failing = TestServer::start_with_cache(&api.uri(), project.root(), cache.path()).await;
    failing.open(&pkg).await;
    failing
        .wait_for_log("a@1.0.0: request failed (HTTP 500)")
        .await;
    failing.shutdown().await;
    assert_eq!(cached_entries(cache.path()), Vec::<String>::new());

    api.server.reset().await;
    size_response_for(
        "a@1.0.0",
        ResponseTemplate::new(200).set_body_json(json!({ "gzip": 312 })),
    )
    .mount(&api.server)
    .await;
    let shown = open_and_wait_for_hints(&api, &project, cache.path(), &pkg, 1).await;

    assert_eq!(shown, vec![hint(2, 16, "312 B")]);
}

#[tokio::test]
async fn unavailable_packages_are_not_cached() {
    let api = FakeApi::empty().await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let cache = TempDir::new().unwrap();

    let mut unavailable =
        TestServer::start_with_cache(&api.uri(), project.root(), cache.path()).await;
    unavailable.open(&pkg).await;
    unavailable
        .wait_for_log("a@1.0.0: unavailable (HTTP 404)")
        .await;
    unavailable.shutdown().await;
    assert_eq!(cached_entries(cache.path()), Vec::<String>::new());

    let published = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let shown = open_and_wait_for_hints(&published, &project, cache.path(), &pkg, 1).await;

    assert_eq!(shown, vec![hint(2, 16, "1 kB")]);
}

#[tokio::test]
async fn corrupt_entry_counts_as_missing_and_is_overwritten() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let cache = TempDir::new().unwrap();
    std::fs::create_dir_all(entries_dir(cache.path())).unwrap();
    std::fs::write(entries_dir(cache.path()).join("a@1.0.0.json"), "{not json").unwrap();

    let mut server = TestServer::start_with_cache(&api.uri(), project.root(), cache.path()).await;
    server.open(&pkg).await;
    let shown = server.wait_for_hints(&pkg, 1).await;
    server.wait_for_log("disk cache read failed").await;
    server.shutdown().await;

    assert_eq!(shown, vec![hint(2, 16, "1 kB")]);
    assert_eq!(api.requested().await.len(), 1);
    assert_eq!(
        read_entry(cache.path(), "a@1.0.0.json"),
        json!({ "gzip": 1000 })
    );
}

#[tokio::test]
async fn unusable_cache_dir_is_logged_and_hints_still_show() {
    let api = FakeApi::with_sizes(&[("a@1.0.0", 1000)]).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(r#"    "a": "1.0.0""#));
    let cache_dir_that_is_a_file = project.write("cache", "not a directory");

    let mut server =
        TestServer::start_with_cache(&api.uri(), project.root(), &cache_dir_that_is_a_file).await;
    server.open(&pkg).await;
    let shown = server.wait_for_hints(&pkg, 1).await;
    server.wait_for_log("disk cache write failed").await;
    server.shutdown().await;

    assert_eq!(shown, vec![hint(2, 16, "1 kB")]);
}

#[tokio::test]
async fn saves_settling_during_a_refresh_share_one_follow_up_refresh() {
    const DEPENDENCIES: usize = 20;
    const SAVES: usize = 5;
    const REFRESH_REPLY_DELAY: Duration = Duration::from_secs(1);
    let names: Vec<String> = (0..DEPENDENCIES)
        .map(|index| format!("dep{index}"))
        .collect();
    let queries: Vec<String> = names.iter().map(|name| format!("{name}@1.0.0")).collect();
    let sizes: Vec<(&str, u64)> = queries.iter().map(|query| (query.as_str(), 1000)).collect();
    let entries: Vec<String> = names
        .iter()
        .map(|name| format!("    \"{name}\": \"1.0.0\""))
        .collect();
    let api = FakeApi::with_sizes(&sizes).await;
    let project = TestProject::new();
    let pkg = project.write("package.json", &package_json_with(&entries.join(",\n")));
    let cache = TempDir::new().unwrap();
    open_and_wait_for_hints(&api, &project, cache.path(), &pkg, DEPENDENCIES).await;

    let mut server = TestServer::start_with_cache_and_slow_refresh_replies(
        &api.uri(),
        project.root(),
        cache.path(),
        REFRESH_REPLY_DELAY,
    )
    .await;
    server.open(&pkg).await;
    server.wait_for_hints(&pkg, DEPENDENCIES).await;
    for _ in 0..SAVES {
        server.save(&pkg).await;
    }
    server.wait_for_refresh(2).await;
    tokio::time::sleep(REFRESH_REPLY_DELAY + REFRESH_REPLY_DELAY / 2).await;

    assert_eq!(api.requested().await.len(), DEPENDENCIES);
    assert_eq!(server.refresh_requests(), 2);
    server.shutdown().await;
}
