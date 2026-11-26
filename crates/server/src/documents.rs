use std::collections::HashMap;
use std::sync::Mutex;

use bundle_size_core::{DependencyEntry, PackageQuery, dependency_entries, package_query};
use tower_lsp_server::ls_types::Uri;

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
}

struct Document {
    /// The text as the editor last sent it, saved or not.
    text: String,
    /// The query for each `(name, spec)` pair found in the text at the last
    /// open or save. A pair edited since has no query, and so no hint, until
    /// the document is saved.
    queries: HashMap<(String, String), PackageQuery>,
}

impl Document {
    fn new(text: String) -> Document {
        let queries = queries_in(&text);
        Document { text, queries }
    }

    fn needed(&self) -> Vec<PackageQuery> {
        self.queries.values().cloned().collect()
    }
}

/// The query for each `(name, spec)` pair of the dependency sections in `text`.
fn queries_in(text: &str) -> HashMap<(String, String), PackageQuery> {
    let mut queries = HashMap::new();
    for DependencyEntry { name, spec, .. } in dependency_entries(text) {
        if let Some(query) = package_query(&name, &spec, None) {
            queries.insert((name, spec), query);
        }
    }
    queries
}

impl Documents {
    /// Stores the document and returns the queries its dependencies need.
    pub(crate) fn open(&self, uri: Uri, text: String) -> Vec<PackageQuery> {
        let document = Document::new(text);
        let needed = document.needed();
        self.open
            .lock()
            .expect("documents lock")
            .insert(uri, document);
        needed
    }

    /// Replaces the text of an open document. Its queries stay as they were
    /// until the next save.
    pub(crate) fn change(&self, uri: &Uri, text: String) {
        if let Some(document) = self.open.lock().expect("documents lock").get_mut(uri) {
            document.text = text;
        }
    }

    /// Recomputes the queries of an open document from its current text and
    /// returns them. Empty if the document is not open.
    pub(crate) fn save(&self, uri: &Uri) -> Vec<PackageQuery> {
        let mut open = self.open.lock().expect("documents lock");
        let Some(document) = open.get_mut(uri) else {
            return Vec::new();
        };
        document.queries = queries_in(&document.text);
        document.needed()
    }

    /// Forgets the document.
    pub(crate) fn close(&self, uri: &Uri) {
        self.open.lock().expect("documents lock").remove(uri);
    }

    /// The dependencies of an open document, in document order, each with its
    /// query. Empty if the document is not open.
    pub(crate) fn entries(&self, uri: &Uri) -> Vec<(DependencyEntry, PackageQuery)> {
        let open = self.open.lock().expect("documents lock");
        let Some(document) = open.get(uri) else {
            return Vec::new();
        };
        dependency_entries(&document.text)
            .into_iter()
            .filter_map(|entry| {
                let query = document
                    .queries
                    .get(&(entry.name.clone(), entry.spec.clone()))?
                    .clone();
                Some((entry, query))
            })
            .collect()
    }
}
