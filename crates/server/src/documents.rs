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
    text: String,
    /// The query for each `(name, spec)` pair found in the text.
    queries: HashMap<(String, String), PackageQuery>,
}

impl Documents {
    /// Stores the document and returns the queries its dependencies need.
    pub(crate) fn open(&self, uri: Uri, text: String) -> Vec<PackageQuery> {
        let mut queries = HashMap::new();
        for DependencyEntry { name, spec, .. } in dependency_entries(&text) {
            if let Some(query) = package_query(&name, &spec, None) {
                queries.insert((name, spec), query);
            }
        }
        let needed = queries.values().cloned().collect();
        self.open
            .lock()
            .expect("documents lock")
            .insert(uri, Document { text, queries });
        needed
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
