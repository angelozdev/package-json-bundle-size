use std::fmt;
use std::time::Duration;

use bundle_size_core::PackageQuery;
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
use serde_json::Value;

/// Bundlephobia treats user agents containing words like "bot" or "curl" as
/// bots and rate-limits them harder, so keep this string free of those.
const USER_AGENT: &str = concat!("package-json-bundle-size-lsp/", env!("CARGO_PKG_VERSION"));
const USER_HEADER: &str = "x-bundlephobia-user";
const USER_NAME: &str = "package-json-bundle-size-lsp";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(60);

/// Why a size could not be fetched. The `Display` text is the log message
/// without the query.
#[derive(Debug)]
pub(crate) enum FetchError {
    /// The API answered that it has no size for this query (a 4xx status other
    /// than 408 and 429); asking again would get the same answer.
    Unavailable { status: u16 },
    /// A status worth retrying (408, 5xx other than the rate-limited 503 below);
    /// a later attempt may succeed.
    RetryableStatus { status: u16 },
    /// The API is limiting the request rate: a 429, or a 503 with a
    /// `Retry-After` header in seconds. `retry_after` is that header, or a
    /// minute for a 429 without a usable one (the header may also be an HTTP
    /// date, which is not read). New requests should wait that long.
    RateLimited { status: u16, retry_after: Duration },
    /// A network error, a timeout, or a response body that could not be read;
    /// a later attempt may succeed.
    Request(reqwest::Error),
    /// The API answered 200 with something that is not a size; a later attempt
    /// may succeed.
    InvalidResponse,
    /// The HTTP client could not be built at startup, so no request can be
    /// made; the text is the reason.
    ClientUnavailable(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Unavailable { status } => write!(f, "unavailable (HTTP {status})"),
            FetchError::RetryableStatus { status } => write!(f, "request failed (HTTP {status})"),
            FetchError::RateLimited {
                status,
                retry_after,
            } => write!(
                f,
                "request failed (HTTP {status}, retry after {}s)",
                retry_after.as_secs()
            ),
            FetchError::Request(err) => write!(f, "request failed ({err})"),
            FetchError::InvalidResponse => f.write_str("request failed (invalid response)"),
            FetchError::ClientUnavailable(reason) => {
                write!(f, "request failed (HTTP client unavailable: {reason})")
            }
        }
    }
}

impl std::error::Error for FetchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FetchError::Request(err) => Some(err),
            FetchError::Unavailable { .. }
            | FetchError::RetryableStatus { .. }
            | FetchError::RateLimited { .. }
            | FetchError::InvalidResponse
            | FetchError::ClientUnavailable(_) => None,
        }
    }
}

/// HTTP client for bundlephobia's `/api/size` endpoint.
pub(crate) struct Bundlephobia {
    http: Result<reqwest::Client, String>,
    size_url: String,
}

impl Bundlephobia {
    /// A client for the API at `api_url`. If the HTTP client cannot be built,
    /// every fetch fails with [`FetchError::ClientUnavailable`] instead of the
    /// server stopping.
    pub(crate) fn new(api_url: &str) -> Bundlephobia {
        Bundlephobia {
            http: build_http_client().map_err(|err| err.to_string()),
            size_url: format!("{}/api/size", api_url.trim_end_matches('/')),
        }
    }

    /// The minified + gzipped size, in bytes, of the queried package.
    pub(crate) async fn gzip_size(&self, query: &PackageQuery) -> Result<u64, FetchError> {
        let http = self
            .http
            .as_ref()
            .map_err(|reason| FetchError::ClientUnavailable(reason.clone()))?;
        let response = http
            .get(&self.size_url)
            .query(&[("package", query.to_string())])
            .send()
            .await
            .map_err(FetchError::Request)?;
        let status = response.status();
        if !status.is_success() {
            return Err(error_for_status(status, response.headers()));
        }
        let body = response.bytes().await.map_err(FetchError::Request)?;
        let size: Value = serde_json::from_slice(&body).map_err(|_| FetchError::InvalidResponse)?;
        size.get("gzip")
            .and_then(Value::as_u64)
            .ok_or(FetchError::InvalidResponse)
    }
}

fn build_http_client() -> reqwest::Result<reqwest::Client> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_HEADER, HeaderValue::from_static(USER_NAME));
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .default_headers(headers)
        .timeout(REQUEST_TIMEOUT)
        .build()
}

fn error_for_status(status: StatusCode, headers: &HeaderMap) -> FetchError {
    let code = status.as_u16();
    let retry_after = retry_after(headers);
    match (status, retry_after) {
        (StatusCode::TOO_MANY_REQUESTS, _) => FetchError::RateLimited {
            status: code,
            retry_after: retry_after.unwrap_or(DEFAULT_RETRY_AFTER),
        },
        (StatusCode::SERVICE_UNAVAILABLE, Some(retry_after)) => FetchError::RateLimited {
            status: code,
            retry_after,
        },
        (StatusCode::REQUEST_TIMEOUT, _) => FetchError::RetryableStatus { status: code },
        _ if status.is_client_error() => FetchError::Unavailable { status: code },
        _ => FetchError::RetryableStatus { status: code },
    }
}

/// The `Retry-After` header when it is a whole number of seconds.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let seconds = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds))
}
