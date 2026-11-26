use std::fmt;
use std::time::Duration;

use bundle_size_core::PackageQuery;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;

/// Bundlephobia treats user agents containing words like "bot" or "curl" as
/// bots and rate-limits them harder, so keep this string free of those.
const USER_AGENT: &str = concat!("package-json-bundle-size-lsp/", env!("CARGO_PKG_VERSION"));
const USER_HEADER: &str = "x-bundlephobia-user";
const USER_NAME: &str = "package-json-bundle-size-lsp";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a size could not be fetched.
#[derive(Debug)]
pub(crate) enum FetchError {
    /// Anything that went wrong; the message is meant for the log.
    Transient(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Transient(message) => f.write_str(message),
        }
    }
}

/// HTTP client for bundlephobia's `/api/size` endpoint.
pub(crate) struct Bundlephobia {
    http: reqwest::Client,
    size_url: String,
}

impl Bundlephobia {
    pub(crate) fn new(api_url: &str) -> Bundlephobia {
        let mut headers = HeaderMap::new();
        headers.insert(USER_HEADER, HeaderValue::from_static(USER_NAME));
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .default_headers(headers)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("build the HTTP client");
        Bundlephobia {
            http,
            size_url: format!("{}/api/size", api_url.trim_end_matches('/')),
        }
    }

    /// The minified + gzipped size, in bytes, of the queried package.
    pub(crate) async fn gzip_size(&self, query: &PackageQuery) -> Result<u64, FetchError> {
        let response = self
            .http
            .get(&self.size_url)
            .query(&[("package", query.to_string())])
            .send()
            .await
            .map_err(|err| FetchError::Transient(format!("{query}: {err}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(FetchError::Transient(format!("{query}: HTTP {status}")));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|err| FetchError::Transient(format!("{query}: invalid response: {err}")))?;
        body["gzip"].as_u64().ok_or_else(|| {
            FetchError::Transient(format!("{query}: response has no numeric `gzip`"))
        })
    }
}
