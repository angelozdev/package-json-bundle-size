//! Integration-test harness shared by every test binary of this crate: a fake
//! bundlephobia API, a temporary project directory, and a driver that talks LSP
//! over stdio to the real language server process.
//!
//! Each test binary compiles this module on its own and uses only a part of
//! it, hence the `dead_code` allowance.

#![allow(dead_code, reason = "each test binary uses only part of the harness")]

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tower_lsp_server::ls_types::{MessageType, Uri};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// How long to wait for the server before a test gives up.
const WAIT: Duration = Duration::from_secs(10);
/// How often the `wait_for_*` helpers look again.
const POLL: Duration = Duration::from_millis(50);

const REFRESH_METHOD: &str = "workspace/inlayHint/refresh";

/// An inlay hint as seen by the client.
#[derive(Debug, PartialEq)]
pub(crate) struct Hint {
    pub(crate) line: u32,
    pub(crate) character: u32,
    pub(crate) label: String,
}

impl Hint {
    fn from_json(hint: &Value) -> Hint {
        let number = |value: &Value| {
            u32::try_from(value.as_u64().expect("position is a number"))
                .expect("position fits in u32")
        };
        Hint {
            line: number(&hint["position"]["line"]),
            character: number(&hint["position"]["character"]),
            label: hint["label"]
                .as_str()
                .expect("hint label is a string")
                .to_owned(),
        }
    }
}

/// A `textDocument/inlayHint` request the server has not answered yet.
pub(crate) struct PendingHints {
    id: u64,
    response: oneshot::Receiver<Value>,
}

impl PendingHints {
    /// Waits for the answer; panics on an error response.
    pub(crate) async fn answer(self) -> Vec<Hint> {
        let response = self.wait().await;
        if let Some(error) = response.get("error") {
            panic!("textDocument/inlayHint failed: {error}");
        }
        hints_from(&response["result"])
    }

    /// Waits for the answer, which must be an error response, and returns its code.
    pub(crate) async fn error_code(self) -> i64 {
        let response = self.wait().await;
        response["error"]["code"]
            .as_i64()
            .unwrap_or_else(|| panic!("expected an error response, got {response}"))
    }

    async fn wait(self) -> Value {
        tokio::time::timeout(WAIT, self.response)
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for the textDocument/inlayHint response"))
            .unwrap_or_else(|_| {
                panic!("server closed its output before answering textDocument/inlayHint")
            })
    }
}

fn hints_from(result: &Value) -> Vec<Hint> {
    result
        .as_array()
        .map(|hints| hints.iter().map(Hint::from_json).collect())
        .unwrap_or_default()
}

/// A `window/logMessage` as seen by the client.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LogMessage {
    pub(crate) message_type: MessageType,
    pub(crate) text: String,
}

impl LogMessage {
    fn from_json(notification: &Value) -> LogMessage {
        let params = &notification["params"];
        LogMessage {
            message_type: serde_json::from_value(params["type"].clone())
                .unwrap_or_else(|err| panic!("window/logMessage without a valid type: {err}")),
            text: params["message"]
                .as_str()
                .expect("window/logMessage message is a string")
                .to_owned(),
        }
    }
}

/// How the client tells the server where the project is.
#[derive(Clone, Copy)]
pub(crate) enum ClientRoots<'a> {
    /// `workspaceFolders` with one folder; `rootUri` is null.
    WorkspaceFolder(&'a Path),
    /// `rootUri` only; `workspaceFolders` is null.
    RootUri(&'a Path),
    /// Neither `rootUri` nor `workspaceFolders`.
    Nothing,
}

impl ClientRoots<'_> {
    fn root_uri(self) -> Value {
        match self {
            ClientRoots::RootUri(root) => json!(file_uri(root)),
            ClientRoots::WorkspaceFolder(_) | ClientRoots::Nothing => Value::Null,
        }
    }

    fn workspace_folders(self) -> Value {
        match self {
            ClientRoots::WorkspaceFolder(root) => {
                json!([{ "uri": file_uri(root), "name": "test" }])
            }
            ClientRoots::RootUri(_) | ClientRoots::Nothing => Value::Null,
        }
    }
}

/// A throwaway project directory, deleted on drop.
pub(crate) struct TestProject {
    dir: TempDir,
}

impl TestProject {
    pub(crate) fn new() -> TestProject {
        TestProject {
            dir: TempDir::new().expect("create temp project dir"),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Writes `contents` to `rel` (relative to the root), creating directories.
    pub(crate) fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.root().join(rel);
        std::fs::create_dir_all(path.parent().expect("file has a parent dir"))
            .expect("create parent dirs");
        std::fs::write(&path, contents).expect("write file");
        path
    }
}

/// Creates a named pipe at `path` that nothing ever writes to, so that opening
/// it for reading blocks the reading thread for good, like a file on a hung
/// network mount. Missing parent directories are created.
#[cfg(unix)]
pub(crate) fn create_pipe_that_blocks_readers(path: &Path) {
    std::fs::create_dir_all(path.parent().expect("pipe has a parent dir"))
        .expect("create parent dirs");
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo exited with {status}");
}

/// A fake bundlephobia: an HTTP server on 127.0.0.1 that records requests.
pub(crate) struct FakeApi {
    pub(crate) server: MockServer,
}

impl FakeApi {
    /// Answers `GET /api/size` with `{"gzip": n, "size": n}` for the listed
    /// `package` values (like `lodash@4.17.21`) and 404 for any other.
    pub(crate) async fn with_sizes(sizes: &[(&str, u64)]) -> FakeApi {
        let sizes: HashMap<String, u64> = sizes
            .iter()
            .map(|&(package, bytes)| (package.to_owned(), bytes))
            .collect();
        let api = FakeApi::empty().await;
        Mock::given(method("GET"))
            .and(path("/api/size"))
            .respond_with(move |request: &Request| {
                let package = package_param(request).unwrap_or_default();
                match sizes.get(&package) {
                    Some(&bytes) => ResponseTemplate::new(200)
                        .set_body_json(json!({ "gzip": bytes, "size": bytes })),
                    None => ResponseTemplate::new(404).set_body_json(json!({
                        "error": {
                            "code": "PackageNotFoundError",
                            "message": format!("The package {package} could not be found"),
                            "details": {},
                        }
                    })),
                }
            })
            .mount(&api.server)
            .await;
        api
    }

    /// No mocks: the test mounts its own on `.server`.
    pub(crate) async fn empty() -> FakeApi {
        FakeApi {
            server: MockServer::start().await,
        }
    }

    pub(crate) fn uri(&self) -> String {
        self.server.uri()
    }

    /// The `package` parameter of every request received, in arrival order.
    pub(crate) async fn requested(&self) -> Vec<String> {
        self.server
            .received_requests()
            .await
            .expect("request recording is enabled")
            .iter()
            .filter_map(package_param)
            .collect()
    }
}

/// The `package` query parameter of a request to the fake API.
pub(crate) fn package_param(request: &Request) -> Option<String> {
    request
        .url
        .query_pairs()
        .find(|(key, _)| key == "package")
        .map(|(_, value)| value.into_owned())
}

/// What the background reader collects from the server's output.
#[derive(Default)]
struct Shared {
    /// Responses still awaited, by request id.
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    notifications: Mutex<Vec<Value>>,
    refresh_requests: AtomicUsize,
    refresh_reply_delay: Duration,
}

/// The language server binary, running as a child process and spoken to over
/// stdio. A background task reads its output: it answers the server's own
/// requests with `null`, routes responses to their callers by id and stores
/// notifications.
pub(crate) struct TestServer {
    child: Child,
    stdin: Arc<AsyncMutex<ChildStdin>>,
    shared: Arc<Shared>,
    next_id: u64,
    next_version: i32,
    private_cache: Option<TempDir>,
}

impl TestServer {
    /// Spawns the server pointed at `api_url` and performs the LSP handshake
    /// with `workspace_root` as the only workspace folder, advertising support
    /// for inlay hint refresh. The server gets a fresh, empty cache directory
    /// of its own, so no test reads or writes the real system cache.
    pub(crate) async fn start(api_url: &str, workspace_root: &Path) -> TestServer {
        TestServer::start_with_roots(api_url, ClientRoots::WorkspaceFolder(workspace_root)).await
    }

    /// Like [`TestServer::start`], with the project root announced the way
    /// `roots` says.
    pub(crate) async fn start_with_roots(api_url: &str, roots: ClientRoots<'_>) -> TestServer {
        TestServer::start_private(api_url, roots, Duration::ZERO, &[]).await
    }

    /// Like [`TestServer::start`], with `extra_args` added to the server's
    /// command line, for example `["--hint-wait-ms", "500"]`.
    pub(crate) async fn start_with_args(
        api_url: &str,
        workspace_root: &Path,
        extra_args: &[&str],
    ) -> TestServer {
        TestServer::start_private(
            api_url,
            ClientRoots::WorkspaceFolder(workspace_root),
            Duration::ZERO,
            extra_args,
        )
        .await
    }

    /// Like [`TestServer::start`], with the client taking `reply_delay` to
    /// answer each `workspace/inlayHint/refresh` request, like a client busy
    /// redrawing.
    pub(crate) async fn start_with_slow_refresh_replies(
        api_url: &str,
        workspace_root: &Path,
        reply_delay: Duration,
    ) -> TestServer {
        TestServer::start_private(
            api_url,
            ClientRoots::WorkspaceFolder(workspace_root),
            reply_delay,
            &[],
        )
        .await
    }

    async fn start_private(
        api_url: &str,
        roots: ClientRoots<'_>,
        refresh_reply_delay: Duration,
        extra_args: &[&str],
    ) -> TestServer {
        let cache = TempDir::new().expect("create temp cache dir");
        let mut server = TestServer::launch(
            api_url,
            roots,
            cache.path(),
            refresh_reply_delay,
            extra_args,
        )
        .await;
        server.private_cache = Some(cache);
        server
    }

    /// Like [`TestServer::start`], with the server caching sizes in
    /// `cache_dir`, so that two servers can share one cache.
    pub(crate) async fn start_with_cache(
        api_url: &str,
        workspace_root: &Path,
        cache_dir: &Path,
    ) -> TestServer {
        TestServer::launch(
            api_url,
            ClientRoots::WorkspaceFolder(workspace_root),
            cache_dir,
            Duration::ZERO,
            &[],
        )
        .await
    }

    /// Like [`TestServer::start_with_cache`], with the client taking
    /// `reply_delay` to answer each `workspace/inlayHint/refresh` request.
    pub(crate) async fn start_with_cache_and_slow_refresh_replies(
        api_url: &str,
        workspace_root: &Path,
        cache_dir: &Path,
        reply_delay: Duration,
    ) -> TestServer {
        TestServer::launch(
            api_url,
            ClientRoots::WorkspaceFolder(workspace_root),
            cache_dir,
            reply_delay,
            &[],
        )
        .await
    }

    async fn launch(
        api_url: &str,
        roots: ClientRoots<'_>,
        cache_dir: &Path,
        refresh_reply_delay: Duration,
        extra_args: &[&str],
    ) -> TestServer {
        let mut child = Command::new(env!("CARGO_BIN_EXE_package-json-bundle-size-lsp"))
            .args(["--api-url", api_url])
            .arg("--cache-dir")
            .arg(cache_dir)
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn language server");
        let stdin = Arc::new(AsyncMutex::new(child.stdin.take().expect("piped stdin")));
        let stdout = child.stdout.take().expect("piped stdout");
        let shared = Arc::new(Shared {
            refresh_reply_delay,
            ..Shared::default()
        });
        tokio::spawn(read_loop(
            BufReader::new(stdout),
            Arc::clone(&shared),
            Arc::clone(&stdin),
        ));

        let mut server = TestServer {
            child,
            stdin,
            shared,
            next_id: 1,
            next_version: 1,
            private_cache: None,
        };
        server
            .request(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "rootUri": roots.root_uri(),
                    "workspaceFolders": roots.workspace_folders(),
                    "capabilities": { "workspace": { "inlayHint": { "refreshSupport": true } } },
                }),
            )
            .await;
        server.notify("initialized", json!({})).await;
        server
    }

    /// Sends `textDocument/didOpen` with the file's current text from disk.
    pub(crate) async fn open(&mut self, path: &Path) {
        let text = std::fs::read_to_string(path).expect("read file to open");
        self.open_text(path, &text).await;
    }

    /// Sends `textDocument/didOpen` with the given text; nothing is read from
    /// disk, so `path` need not exist.
    pub(crate) async fn open_text(&mut self, path: &Path, text: &str) {
        let version = self.next_version();
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": file_uri(path),
                    "languageId": "json",
                    "version": version,
                    "text": text,
                }
            }),
        )
        .await;
    }

    /// Sends `textDocument/didChange` replacing the whole text (full sync),
    /// like an unsaved edit in the editor: nothing is written to disk.
    pub(crate) async fn change(&mut self, path: &Path, new_text: &str) {
        let version = self.next_version();
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": file_uri(path), "version": version },
                "contentChanges": [{ "text": new_text }],
            }),
        )
        .await;
    }

    /// Sends `textDocument/didSave`, without the text.
    pub(crate) async fn save(&mut self, path: &Path) {
        self.notify(
            "textDocument/didSave",
            json!({ "textDocument": { "uri": file_uri(path) } }),
        )
        .await;
    }

    /// Sends `textDocument/didClose`.
    pub(crate) async fn close(&mut self, path: &Path) {
        self.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": file_uri(path) } }),
        )
        .await;
    }

    /// Asks once for the hints of the whole document.
    pub(crate) async fn inlay_hints(&mut self, path: &Path) -> Vec<Hint> {
        self.inlay_hints_in_lines(path, 0..100_000).await
    }

    /// Asks once for the hints that start on `lines`, the end excluded.
    pub(crate) async fn inlay_hints_in_lines(
        &mut self,
        path: &Path,
        lines: Range<u32>,
    ) -> Vec<Hint> {
        self.send_inlay_hint_request(path, lines)
            .await
            .answer()
            .await
    }

    /// Sends a request for the hints that start on `lines`, the end excluded,
    /// without waiting for the answer.
    pub(crate) async fn send_inlay_hint_request(
        &mut self,
        path: &Path,
        lines: Range<u32>,
    ) -> PendingHints {
        let (id, response) = self
            .send_request(
                "textDocument/inlayHint",
                json!({
                    "textDocument": { "uri": file_uri(path) },
                    "range": {
                        "start": { "line": lines.start, "character": 0 },
                        "end": { "line": lines.end, "character": 0 },
                    },
                }),
            )
            .await;
        PendingHints { id, response }
    }

    /// Sends `$/cancelRequest` for a request that has not been answered.
    pub(crate) async fn cancel(&mut self, request: &PendingHints) {
        self.notify("$/cancelRequest", json!({ "id": request.id }))
            .await;
    }

    /// Asks every 50 ms until the document has at least `n` hints.
    pub(crate) async fn wait_for_hints(&mut self, path: &Path, n: usize) -> Vec<Hint> {
        let what = format!("{n} hint(s) in {}", path.display());
        eventually(&what, async || {
            let hints = self.inlay_hints(path).await;
            if hints.len() >= n {
                Ok(hints)
            } else {
                Err(format!("{hints:?}"))
            }
        })
        .await
    }

    /// Waits for a `window/logMessage` containing `needle` and returns its
    /// text; panics if that message is not of type `MessageType::LOG`.
    pub(crate) async fn wait_for_log(&self, needle: &str) -> String {
        let what = format!("a window/logMessage containing {needle:?}");
        let found = eventually(&what, async || {
            let logs = self.log_messages();
            match logs.iter().find(|log| log.text.contains(needle)) {
                Some(log) => Ok(log.clone()),
                None => Err(format!("{logs:#?}")),
            }
        })
        .await;
        assert_eq!(
            found.message_type,
            MessageType::LOG,
            "failures go only to window/logMessage with MessageType::LOG: {found:?}"
        );
        found.text
    }

    /// Panics unless every `window/logMessage` received so far is of type
    /// `MessageType::LOG`.
    pub(crate) fn assert_logs_use_log_type(&self) {
        let not_log: Vec<LogMessage> = self
            .log_messages()
            .into_iter()
            .filter(|log| log.message_type != MessageType::LOG)
            .collect();
        assert_eq!(
            not_log,
            Vec::<LogMessage>::new(),
            "failures go only to window/logMessage with MessageType::LOG"
        );
    }

    /// How many `workspace/inlayHint/refresh` requests the server has sent.
    pub(crate) fn refresh_requests(&self) -> usize {
        self.shared.refresh_requests.load(Ordering::SeqCst)
    }

    /// Waits until the server has sent at least `n` `workspace/inlayHint/refresh`
    /// requests. A hint can be stored before its refresh request reaches the
    /// harness, so asserting `refresh_requests()` right after a hint is racy.
    pub(crate) async fn wait_for_refresh(&self, n: usize) {
        let what = format!("{n} {REFRESH_METHOD} request(s)");
        eventually(&what, async || {
            let seen = self.refresh_requests();
            if seen >= n {
                Ok(())
            } else {
                Err(format!("{seen} so far"))
            }
        })
        .await;
    }

    /// Every notification received from the server with this method.
    pub(crate) fn notifications(&self, method: &str) -> Vec<Value> {
        self.shared
            .notifications
            .lock()
            .expect("notifications lock")
            .iter()
            .filter(|notification| notification["method"] == method)
            .cloned()
            .collect()
    }

    /// Checks that every log so far used `MessageType::LOG`, sends `shutdown`
    /// and `exit`, then waits for the process to terminate.
    pub(crate) async fn shutdown(mut self) {
        self.assert_logs_use_log_type();
        self.request("shutdown", Value::Null).await;
        self.notify("exit", Value::Null).await;
        let status = tokio::time::timeout(WAIT, self.child.wait())
            .await
            .expect("server did not exit in time")
            .expect("wait for server");
        assert!(status.success(), "server exited with {status}");
    }

    /// Document versions only ever grow, across every document of the session.
    fn next_version(&mut self) -> i32 {
        let version = self.next_version;
        self.next_version += 1;
        version
    }

    fn log_messages(&self) -> Vec<LogMessage> {
        self.notifications("window/logMessage")
            .iter()
            .map(LogMessage::from_json)
            .collect()
    }

    /// Sends a request and returns its `result`; panics on an error response.
    async fn request(&mut self, method: &str, params: Value) -> Value {
        let (_, response) = self.send_request(method, params).await;
        let mut response = tokio::time::timeout(WAIT, response)
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for the {method} response"))
            .unwrap_or_else(|_| panic!("server closed its output before answering {method}"));
        if let Some(error) = response.get("error") {
            panic!("{method} failed: {error}");
        }
        response["result"].take()
    }

    /// Sends a request and returns its id with the channel its response will
    /// arrive on.
    async fn send_request(
        &mut self,
        method: &str,
        params: Value,
    ) -> (u64, oneshot::Receiver<Value>) {
        let id = self.next_id;
        self.next_id += 1;
        let (reply, response) = oneshot::channel();
        self.shared
            .pending
            .lock()
            .expect("pending lock")
            .insert(id, reply);
        self.send(message(Some(id), method, params)).await;
        (id, response)
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.send(message(None, method, params)).await;
    }

    async fn send(&mut self, message: Value) {
        send(&self.stdin, &message)
            .await
            .expect("write to server stdin");
    }
}

/// A JSON-RPC request (with `id`) or notification (without). `null` params are left out.
fn message(id: Option<u64>, method: &str, params: Value) -> Value {
    let mut message = json!({ "jsonrpc": "2.0", "method": method });
    if let Some(id) = id {
        message["id"] = json!(id);
    }
    if !params.is_null() {
        message["params"] = params;
    }
    message
}

fn file_uri(path: &Path) -> String {
    Uri::from_file_path(path)
        .expect("absolute path")
        .to_string()
}

/// Retries `attempt` every `POLL` until it returns `Ok`; after `WAIT`, panics
/// with the last `Err`.
async fn eventually<T>(what: &str, mut attempt: impl AsyncFnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        match attempt().await {
            Ok(value) => return value,
            Err(last_seen) if Instant::now() >= deadline => {
                panic!("timed out after {WAIT:?} waiting for {what}; last seen: {last_seen}")
            }
            Err(_) => tokio::time::sleep(POLL).await,
        }
    }
}

/// Writes one message with `Content-Length` framing.
async fn send(stdin: &AsyncMutex<ChildStdin>, message: &Value) -> std::io::Result<()> {
    let body = message.to_string();
    let frame = format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let mut stdin = stdin.lock().await;
    stdin.write_all(frame.as_bytes()).await?;
    stdin.flush().await
}

/// Reads one `Content-Length`-framed message; `None` once the stream ends
/// between messages. Panics, naming the cause, on a malformed frame or body:
/// a server that sends garbage is a bug the test run must report.
async fn read_message(reader: &mut (impl AsyncBufRead + Unpin)) -> Option<Value> {
    let mut content_length = None;
    let mut first_line = true;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .await
            .unwrap_or_else(|err| panic!("reading a header line from the server failed: {err}"));
        if read == 0 {
            assert!(first_line, "server output ended inside a frame header");
            return None;
        }
        first_line = false;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(length) = line.strip_prefix("Content-Length:") {
            content_length = Some(length.trim().parse::<usize>().unwrap_or_else(|err| {
                panic!("malformed frame: bad Content-Length in {line:?}: {err}")
            }));
        }
    }
    let length = content_length.expect("malformed frame: header without Content-Length");
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap_or_else(|err| {
        panic!("malformed frame: expected a {length}-byte body: {err}");
    });
    let message = serde_json::from_slice(&body).unwrap_or_else(|err| {
        panic!(
            "malformed frame: body is not valid JSON ({err}): {}",
            String::from_utf8_lossy(&body)
        )
    });
    Some(message)
}

/// Wakes everyone waiting for a response once the reader ends, whether it ran
/// out of output or panicked on a malformed message: dropping the senders makes
/// each waiting `request` fail right away.
struct ReleasePendingOnDrop(Arc<Shared>);

impl Drop for ReleasePendingOnDrop {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.0.pending.lock() {
            pending.clear();
        }
    }
}

/// Counts refresh requests and answers every request of the server with
/// `null`, a refresh after the configured delay. A failed write is ignored: it
/// means the server is gone, and the read loop ends on EOF.
async fn answer_server_request(
    shared: &Shared,
    stdin: &Arc<AsyncMutex<ChildStdin>>,
    method: &str,
    id: &Value,
) {
    let mut delay = Duration::ZERO;
    if method == REFRESH_METHOD {
        shared.refresh_requests.fetch_add(1, Ordering::SeqCst);
        delay = shared.refresh_reply_delay;
    }
    let reply = json!({ "jsonrpc": "2.0", "id": id, "result": null });
    if delay.is_zero() {
        let _ = send(stdin, &reply).await;
    } else {
        let stdin = Arc::clone(stdin);
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = send(&stdin, &reply).await;
        });
    }
}

/// Hands a response of the server to the `request` awaiting that id, if any.
fn deliver_response(shared: &Shared, id: u64, message: Value) {
    let waiting = shared.pending.lock().expect("pending lock").remove(&id);
    if let Some(waiting) = waiting {
        let _ = waiting.send(message);
    }
}

async fn read_loop(
    mut stdout: BufReader<ChildStdout>,
    shared: Arc<Shared>,
    stdin: Arc<AsyncMutex<ChildStdin>>,
) {
    let _release = ReleasePendingOnDrop(Arc::clone(&shared));
    while let Some(message) = read_message(&mut stdout).await {
        let method = message.get("method").and_then(Value::as_str);
        match (method, message.get("id")) {
            (Some(method), Some(id)) => {
                answer_server_request(&shared, &stdin, method, id).await;
            }
            (Some(_), None) => shared
                .notifications
                .lock()
                .expect("notifications lock")
                .push(message),
            (None, Some(id)) => {
                if let Some(id) = id.as_u64() {
                    deliver_response(&shared, id, message);
                }
            }
            (None, None) => {}
        }
    }
}
