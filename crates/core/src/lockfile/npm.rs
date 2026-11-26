//! `package-lock.json`: lockfileVersion 2 and 3 list every installed package
//! under `packages`, keyed by its `node_modules` path.

use serde_json::{Map, Value};

use super::VersionSource;

#[derive(Debug)]
struct NpmLockfile {
    packages: Map<String, Value>,
    importer: String,
}

/// Parses a `package-lock.json` for the package.json in `importer`. A lockfile
/// without a `packages` section (lockfileVersion 1) parses but resolves
/// nothing.
pub(super) fn parse(contents: &str, importer: &str) -> Result<Box<dyn VersionSource>, String> {
    let mut document: Value = serde_json::from_str(contents).map_err(|err| err.to_string())?;
    let packages = match document.get_mut("packages").map(Value::take) {
        Some(Value::Object(packages)) => packages,
        _ => Map::new(),
    };
    Ok(Box::new(NpmLockfile {
        packages,
        importer: importer.to_owned(),
    }))
}

impl VersionSource for NpmLockfile {
    fn version_of(&self, name: &str, _spec: &str) -> Option<String> {
        let entry = self
            .candidate_keys(name)
            .find_map(|key| self.packages.get(&key))?;
        if entry.get("link").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        entry.get("version")?.as_str().map(str::to_owned)
    }
}

impl NpmLockfile {
    /// The `packages` keys npm may have installed `name` under for this
    /// importer, nearest first: its own `node_modules`, then each ancestor
    /// directory's, up to the root.
    fn candidate_keys<'a>(&'a self, name: &'a str) -> impl Iterator<Item = String> + 'a {
        let directories = std::iter::successors(Some(self.importer.as_str()), |directory| {
            (!directory.is_empty())
                .then(|| directory.rsplit_once('/').map_or("", |(parent, _)| parent))
        });
        directories.map(move |directory| match directory {
            "" => format!("node_modules/{name}"),
            _ => format!("{directory}/node_modules/{name}"),
        })
    }
}
