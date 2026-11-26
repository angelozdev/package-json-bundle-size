use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use bundle_size_core::{
    DependencyEntry, Locked, LockedVersions, PackageQuery, dependency_entries, package_query,
    parse_dependency_entries,
};
use tower_lsp_server::ls_types::{Position, Range, Uri};

use crate::changes::Changes;
use crate::lock::lock;

/// Whether the server handles this document: a `file://` URI whose file name is
/// exactly `package.json`.
pub(crate) fn is_package_json(uri: &Uri) -> bool {
    uri.to_file_path()
        .is_some_and(|path| path.file_name().is_some_and(|name| name == "package.json"))
}

/// The `package.json` documents the client has open.
pub(crate) struct Documents {
    open: Mutex<HashMap<Uri, Document>>,
    refreshes_started: AtomicU64,
    changes: Changes,
}

/// The start of a recomputation of a document's queries: the text to read them
/// from, taken when the open or save arrived, and a ticket that tells whether
/// a later open or save has superseded it. Finish it with
/// [`Documents::finish_refresh`] once the locked versions are known, then
/// complete it with [`Documents::complete_refresh`].
pub(crate) struct Refresh {
    uri: Uri,
    text: String,
    ticket: u64,
}

impl Refresh {
    pub(crate) fn uri(&self) -> &Uri {
        &self.uri
    }
}

struct Document {
    /// The text as the editor last sent it, saved or not.
    text: String,
    /// The query for each dependency, by name and then by spec, found in the
    /// text at the last open or save whose text was valid JSON. A pair edited
    /// since has no query, and so no hint, until the document is saved.
    queries: HashMap<String, HashMap<String, PackageQuery>>,
    /// The ticket of the latest [`Refresh`] started for this document.
    latest_refresh: u64,
    /// Whether the latest [`Refresh`] has not been completed yet, so that the
    /// queries may still change and may not have been handed to the sizes.
    computing_queries: bool,
}

impl Document {
    /// Recomputes the queries from `text`, measuring the locked version of each
    /// dependency when `locked` has one that satisfies its range and the
    /// minimum of its range otherwise. A dependency that `locked` says is
    /// local (a workspace sibling, a link) gets no query: it is not a
    /// published package, whatever its range says.
    /// Text that is not valid JSON (an autosave mid-keystroke) keeps the
    /// previous queries, so hints come back with the next valid edit instead
    /// of the next save.
    fn refresh_queries(&mut self, text: &str, locked: Option<&LockedVersions>) {
        let Some(entries) = parse_dependency_entries(text) else {
            return;
        };
        let mut queries: HashMap<String, HashMap<String, PackageQuery>> = HashMap::new();
        for DependencyEntry { name, spec, .. } in entries {
            let locked_version = match locked.map(|locked| locked.version_of(&name, &spec)) {
                Some(Locked::Local) => continue,
                Some(Locked::Version(version)) => Some(version),
                Some(Locked::Missing) | None => None,
            };
            if let Some(query) = package_query(&name, &spec, locked_version.as_deref()) {
                queries.entry(name).or_default().insert(spec, query);
            }
        }
        self.queries = queries;
    }

    fn query_for(&self, entry: &DependencyEntry) -> Option<&PackageQuery> {
        self.queries
            .get(entry.name.as_str())?
            .get(entry.spec.as_str())
    }

    fn needed(&self) -> Vec<PackageQuery> {
        self.queries
            .values()
            .flat_map(HashMap::values)
            .cloned()
            .collect()
    }
}

impl Documents {
    /// No documents are open. Whenever a document's queries are completed or
    /// the document is closed, `changes` is signalled.
    pub(crate) fn new(changes: Changes) -> Documents {
        Documents {
            open: Mutex::new(HashMap::new()),
            refreshes_started: AtomicU64::new(0),
            changes,
        }
    }

    /// Stores the document, with no queries until its refresh finishes.
    pub(crate) fn open(&self, uri: Uri, text: String) -> Refresh {
        let mut open = lock(&self.open);
        let ticket = self.next_ticket();
        let document = Document {
            text: text.clone(),
            queries: HashMap::new(),
            latest_refresh: ticket,
            computing_queries: true,
        };
        open.insert(uri.clone(), document);
        Refresh { uri, text, ticket }
    }

    /// Replaces the text of an open document. Its queries stay as they were
    /// until the next save.
    pub(crate) fn change(&self, uri: &Uri, text: String) {
        if let Some(document) = lock(&self.open).get_mut(uri) {
            document.text = text;
        }
    }

    /// Starts recomputing the queries of an open document from its current
    /// text. `None` if the document is not open.
    pub(crate) fn start_refresh(&self, uri: &Uri) -> Option<Refresh> {
        let mut open = lock(&self.open);
        let document = open.get_mut(uri)?;
        let ticket = self.next_ticket();
        document.latest_refresh = ticket;
        document.computing_queries = true;
        Some(Refresh {
            uri: uri.clone(),
            text: document.text.clone(),
            ticket,
        })
    }

    /// Recomputes the queries from the refresh's text and returns the ones the
    /// document needs; see [`Document::refresh_queries`] for text that does not
    /// parse. Empty if the document was closed, or a later refresh has been
    /// started since, which will return the queries instead.
    ///
    /// The document still counts as computing its queries: the caller hands
    /// the returned queries to the sizes and then calls
    /// [`Documents::complete_refresh`], so that nobody waiting for the
    /// document sees queries the sizes have no state for yet.
    pub(crate) fn finish_refresh(
        &self,
        refresh: &Refresh,
        locked: Option<&LockedVersions>,
    ) -> Vec<PackageQuery> {
        let mut open = lock(&self.open);
        let Some(document) = open.get_mut(&refresh.uri) else {
            return Vec::new();
        };
        if document.latest_refresh != refresh.ticket {
            return Vec::new();
        }
        document.refresh_queries(&refresh.text, locked);
        document.needed()
    }

    /// Marks the queries of the refresh as computed, once the queries
    /// [`Documents::finish_refresh`] returned have been handed to the sizes,
    /// and wakes whoever waits for them. Does nothing if the document was
    /// closed or a later refresh has been started since: that one completes
    /// the document instead.
    pub(crate) fn complete_refresh(&self, refresh: &Refresh) {
        let completed = {
            let mut open = lock(&self.open);
            match open.get_mut(&refresh.uri) {
                Some(document) if document.latest_refresh == refresh.ticket => {
                    document.computing_queries = false;
                    true
                }
                Some(_) | None => false,
            }
        };
        if completed {
            self.changes.signal();
        }
    }

    /// Whether the queries of the document may still change, because its
    /// latest open or save has not completed its refresh. `false` if the
    /// document is not open.
    pub(crate) fn is_computing_queries(&self, uri: &Uri) -> bool {
        lock(&self.open)
            .get(uri)
            .is_some_and(|document| document.computing_queries)
    }

    fn next_ticket(&self) -> u64 {
        self.refreshes_started.fetch_add(1, Ordering::Relaxed)
    }

    /// Forgets the document.
    pub(crate) fn close(&self, uri: &Uri) {
        lock(&self.open).remove(uri);
        self.changes.signal();
    }

    /// The dependencies of an open document whose hint lies in `range`, in
    /// document order: the position of the hint and the query it shows. A
    /// dependency without a query is left out. Empty if the document is not
    /// open.
    pub(crate) fn hint_queries(&self, uri: &Uri, range: &Range) -> Vec<(Position, PackageQuery)> {
        let open = lock(&self.open);
        let Some(document) = open.get(uri) else {
            return Vec::new();
        };
        dependency_entries(&document.text)
            .into_iter()
            .filter_map(|entry| {
                let position =
                    Position::new(entry.hint_position.line, entry.hint_position.character);
                if position < range.start || range.end < position {
                    return None;
                }
                let query = document.query_for(&entry)?.clone();
                Some((position, query))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);
    const TEXT_ASKING_A_1: &str = r#"{"dependencies": {"a": "1.0.0"}}"#;
    const TEXT_ASKING_A_2: &str = r#"{"dependencies": {"a": "2.0.0"}}"#;

    fn package_json() -> Uri {
        Uri::from_file_path(std::env::temp_dir().join("project").join("package.json")).unwrap()
    }

    fn query_for_a(version: &str) -> PackageQuery {
        PackageQuery {
            name: "a".into(),
            version: Some(version.into()),
        }
    }

    fn whole_document() -> Range {
        Range::new(Position::new(0, 0), Position::new(u32::MAX, u32::MAX))
    }

    fn queries_of(documents: &Documents, uri: &Uri) -> Vec<PackageQuery> {
        documents
            .hint_queries(uri, &whole_document())
            .into_iter()
            .map(|(_, query)| query)
            .collect()
    }

    fn new_documents() -> Documents {
        Documents::new(Changes::new())
    }

    #[test]
    fn refresh_superseded_by_a_later_one_changes_nothing_when_it_finishes_first() {
        let documents = new_documents();
        let uri = package_json();
        let first = documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        documents.change(&uri, TEXT_ASKING_A_2.into());
        let second = documents.start_refresh(&uri).unwrap();

        assert_eq!(documents.finish_refresh(&first, None), vec![]);
        assert_eq!(
            documents.finish_refresh(&second, None),
            vec![query_for_a("2.0.0")]
        );
        assert_eq!(queries_of(&documents, &uri), vec![query_for_a("2.0.0")]);
    }

    #[test]
    fn refresh_superseded_by_a_later_one_changes_nothing_when_it_finishes_last() {
        let documents = new_documents();
        let uri = package_json();
        let first = documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        documents.change(&uri, TEXT_ASKING_A_2.into());
        let second = documents.start_refresh(&uri).unwrap();

        assert_eq!(
            documents.finish_refresh(&second, None),
            vec![query_for_a("2.0.0")]
        );
        assert_eq!(documents.finish_refresh(&first, None), vec![]);
        assert_eq!(queries_of(&documents, &uri), vec![query_for_a("2.0.0")]);
    }

    #[test]
    fn refresh_of_a_closed_document_returns_nothing() {
        let documents = new_documents();
        let uri = package_json();
        let refresh = documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        documents.close(&uri);

        assert_eq!(documents.finish_refresh(&refresh, None), vec![]);
        assert_eq!(queries_of(&documents, &uri), vec![]);
    }

    #[test]
    fn refresh_of_a_reopened_document_is_not_confused_with_the_one_before_its_close() {
        let documents = new_documents();
        let uri = package_json();
        let before_close = documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        documents.close(&uri);
        let after_reopen = documents.open(uri.clone(), TEXT_ASKING_A_2.into());

        assert_eq!(documents.finish_refresh(&before_close, None), vec![]);
        assert_eq!(
            documents.finish_refresh(&after_reopen, None),
            vec![query_for_a("2.0.0")]
        );
    }

    #[test]
    fn starting_a_refresh_of_a_document_that_is_not_open_yields_nothing() {
        assert!(new_documents().start_refresh(&package_json()).is_none());
    }

    #[test]
    fn document_counts_as_computing_its_queries_until_its_refresh_completes() {
        let documents = new_documents();
        let uri = package_json();
        let refresh = documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        assert!(documents.is_computing_queries(&uri));

        documents.finish_refresh(&refresh, None);
        assert!(documents.is_computing_queries(&uri));

        documents.complete_refresh(&refresh);
        assert!(!documents.is_computing_queries(&uri));
    }

    #[test]
    fn document_keeps_computing_while_a_later_refresh_is_still_to_complete() {
        let documents = new_documents();
        let uri = package_json();
        let first = documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        let second = documents.start_refresh(&uri).unwrap();

        documents.complete_refresh(&first);
        assert!(documents.is_computing_queries(&uri));

        documents.complete_refresh(&second);
        assert!(!documents.is_computing_queries(&uri));
    }

    #[test]
    fn document_that_is_not_open_is_not_computing() {
        let documents = new_documents();
        let uri = package_json();
        assert!(!documents.is_computing_queries(&uri));

        documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        documents.close(&uri);
        assert!(!documents.is_computing_queries(&uri));
    }

    #[tokio::test(start_paused = true)]
    async fn completing_a_refresh_wakes_the_waiters() {
        let changes = Changes::new();
        let documents = Documents::new(changes.clone());
        let uri = package_json();
        let refresh = documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        let started = Instant::now();

        let waiting = changes.wait_until(LIMIT, || !documents.is_computing_queries(&uri));
        let completing = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            documents.complete_refresh(&refresh);
        };
        tokio::join!(waiting, completing);

        assert_eq!(started.elapsed(), Duration::from_secs(2));
    }

    #[tokio::test(start_paused = true)]
    async fn closing_a_document_wakes_the_waiters() {
        let changes = Changes::new();
        let documents = Documents::new(changes.clone());
        let uri = package_json();
        documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        let started = Instant::now();

        let waiting = changes.wait_until(LIMIT, || !documents.is_computing_queries(&uri));
        let closing = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            documents.close(&uri);
        };
        tokio::join!(waiting, closing);

        assert_eq!(started.elapsed(), Duration::from_secs(2));
    }

    #[test]
    fn hint_queries_are_limited_to_the_hints_inside_the_range() {
        let documents = new_documents();
        let uri = package_json();
        let text =
            "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\",\n    \"b\": \"2.0.0\"\n  }\n}\n";
        let refresh = documents.open(uri.clone(), text.into());
        documents.finish_refresh(&refresh, None);

        let lines = |start: u32, end: u32| {
            let range = Range::new(Position::new(start, 0), Position::new(end, 0));
            documents.hint_queries(&uri, &range)
        };

        assert_eq!(
            lines(2, 4),
            vec![
                (Position::new(2, 17), query_for_a("1.0.0")),
                (
                    Position::new(3, 16),
                    PackageQuery {
                        name: "b".into(),
                        version: Some("2.0.0".into())
                    }
                ),
            ]
        );
        assert_eq!(lines(3, 4).len(), 1);
        assert_eq!(lines(0, 2), vec![]);
        assert_eq!(lines(4, 6), vec![]);
    }
}
