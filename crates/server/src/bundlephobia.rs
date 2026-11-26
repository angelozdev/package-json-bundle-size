use std::fmt;
use std::time::Duration;

use bundle_size_core::PackageQuery;
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;

/// Bundlephobia treats user agents containing words like "bot" or "curl" as
/// bots and rate-limits them harder, so keep this string free of those.
const USER_AGENT: &str = concat!("package-json-bundle-size-lsp/", env!("CARGO_PKG_VERSION"));
const USER_HEADER: &str = "x-bundlephobia-user";
const USER_NAME: &str = "package-json-bundle-size-lsp";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const INVALID_RESPONSE: &str = "invalid response";

/// Why a size could not be fetched. The `Display` text is the log message
/// without the query.
#[derive(Debug)]
pub(crate) enum FetchError {
    /// The API answered that it has no size for this query (a 4xx status other
    /// than 408 and 429); asking again would get the same answer.
    Unavailable { status: u16 },
    /// A network error, a timeout, a status worth retrying (408, 429, 5xx) or a
    /// response that is not a size; a later attempt may succeed.
    Transient(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Unavailable { status } => write!(f, "unavailable (HTTP {status})"),
            FetchError::Transient(reason) => write!(f, "request failed ({reason})"),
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
            .map_err(|err| FetchError::Transient(err.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(error_for_status(status));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|_| FetchError::Transient(INVALID_RESPONSE.to_owned()))?;
        body["gzip"]
            .as_u64()
            .ok_or_else(|| FetchError::Transient(INVALID_RESPONSE.to_owned()))
    }
}

fn error_for_status(status: StatusCode) -> FetchError {
    let retryable =
        status == StatusCode::REQUEST_TIMEOUT || status == StatusCode::TOO_MANY_REQUESTS;
    if status.is_client_error() && !retryable {
        FetchError::Unavailable {
            status: status.as_u16(),
        }
    } else {
        FetchError::Transient(format!("HTTP {}", status.as_u16()))
    }
}
