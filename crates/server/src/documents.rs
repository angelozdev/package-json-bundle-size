use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use bundle_size_core::{
    DependencyEntry, Locked, LockedVersions, PackageQuery, dependency_entries, package_query,
    parse_dependency_entries,
};
use tower_lsp_server::ls_types::Uri;

use crate::lock::lock;

/// Whether the server handles this document: a `file://` URI whose file name is
/// exactly `package.json`.
pub(crate) fn is_package_json(uri: &Uri) -> bool {
    uri.to_file_path()
        .is_some_and(|path| path.file_name().is_some_and(|name| name == "package.json"))
}

/// The `package.json` documents the client has open.
#[derive(Default)]
pub(crate) struct Documents {
    open: Mutex<HashMap<Uri, Document>>,
    refreshes_started: AtomicU64,
}

/// The start of a recomputation of a document's queries: the text to read them
/// from, taken when the open or save arrived, and a ticket that tells whether
/// a later open or save has superseded it. Finish it with
/// [`Documents::finish_refresh`] once the locked versions are known.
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
    /// Stores the document, with no queries until its refresh finishes.
    pub(crate) fn open(&self, uri: Uri, text: String) -> Refresh {
        let mut open = lock(&self.open);
        let ticket = self.next_ticket();
        let document = Document {
            text: text.clone(),
            queries: HashMap::new(),
            latest_refresh: ticket,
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

    fn next_ticket(&self) -> u64 {
        self.refreshes_started.fetch_add(1, Ordering::Relaxed)
    }

    /// Forgets the document.
    pub(crate) fn close(&self, uri: &Uri) {
        lock(&self.open).remove(uri);
    }

    /// The dependencies of an open document, in document order, each with its
    /// query. Empty if the document is not open.
    pub(crate) fn entries(&self, uri: &Uri) -> Vec<(DependencyEntry, PackageQuery)> {
        let open = lock(&self.open);
        let Some(document) = open.get(uri) else {
            return Vec::new();
        };
        dependency_entries(&document.text)
            .into_iter()
            .filter_map(|entry| {
                let query = document.query_for(&entry)?.clone();
                Some((entry, query))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn queries_of(documents: &Documents, uri: &Uri) -> Vec<PackageQuery> {
        documents
            .entries(uri)
            .into_iter()
            .map(|(_, query)| query)
            .collect()
    }

    #[test]
    fn refresh_superseded_by_a_later_one_changes_nothing_when_it_finishes_first() {
        let documents = Documents::default();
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
        let documents = Documents::default();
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
        let documents = Documents::default();
        let uri = package_json();
        let refresh = documents.open(uri.clone(), TEXT_ASKING_A_1.into());
        documents.close(&uri);

        assert_eq!(documents.finish_refresh(&refresh, None), vec![]);
        assert_eq!(queries_of(&documents, &uri), vec![]);
    }

    #[test]
    fn refresh_of_a_reopened_document_is_not_confused_with_the_one_before_its_close() {
        let documents = Documents::default();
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
        assert!(
            Documents::default()
                .start_refresh(&package_json())
                .is_none()
        );
    }
}
