mod support;

use std::time::Duration;

use support::{FakeApi, Hint, TestProject, TestServer};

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
    // The hint can be stored before the refresh request reaches the harness.
    let refreshed = tokio::time::timeout(Duration::from_secs(2), async {
        while server.refresh_requests() < 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(refreshed.is_ok(), "server must ask Zed to refresh hints");
    assert_eq!(api.requested().await, vec!["lodash@4.17.21"]);
    server.shutdown().await;
}
