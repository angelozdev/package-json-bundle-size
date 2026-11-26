use std::collections::HashMap;
use std::sync::Mutex;

use bundle_size_core::{
    DependencyEntry, PackageQuery, dependency_entries, package_query, parse_dependency_entries,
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
}

struct Document {
    /// The text as the editor last sent it, saved or not.
    text: String,
    /// The query for each dependency, by name and then by spec, found in the
    /// text at the last open or save whose text was valid JSON. A pair edited
    /// since has no query, and so no hint, until the document is saved.
    queries: HashMap<String, HashMap<String, PackageQuery>>,
}

impl Document {
    fn new(text: String) -> Document {
        let mut document = Document {
            text,
            queries: HashMap::new(),
        };
        document.refresh_queries();
        document
    }

    /// Recomputes the queries from the current text. Text that is not valid
    /// JSON (an autosave mid-keystroke) keeps the previous queries, so hints
    /// come back with the next valid edit instead of the next save.
    fn refresh_queries(&mut self) {
        let Some(entries) = parse_dependency_entries(&self.text) else {
            return;
        };
        let mut queries: HashMap<String, HashMap<String, PackageQuery>> = HashMap::new();
        for DependencyEntry { name, spec, .. } in entries {
            if let Some(query) = package_query(&name, &spec, None) {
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
    /// Stores the document and returns the queries its dependencies need.
    pub(crate) fn open(&self, uri: Uri, text: String) -> Vec<PackageQuery> {
        let document = Document::new(text);
        let needed = document.needed();
        lock(&self.open).insert(uri, document);
        needed
    }

    /// Replaces the text of an open document. Its queries stay as they were
    /// until the next save.
    pub(crate) fn change(&self, uri: &Uri, text: String) {
        if let Some(document) = lock(&self.open).get_mut(uri) {
            document.text = text;
        }
    }

    /// Recomputes the queries of an open document from its current text and
    /// returns them; see [`Document::refresh_queries`] for text that does not
    /// parse. Empty if the document is not open.
    pub(crate) fn save(&self, uri: &Uri) -> Vec<PackageQuery> {
        let mut open = lock(&self.open);
        let Some(document) = open.get_mut(uri) else {
            return Vec::new();
        };
        document.refresh_queries();
        document.needed()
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
