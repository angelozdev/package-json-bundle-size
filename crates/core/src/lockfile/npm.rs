//! `package-lock.json`: lockfileVersion 2 and 3 list every installed package
//! under `packages`, keyed by its `node_modules` path.

use std::collections::HashMap;

use serde::Deserialize;

use super::{Locked, ParseError, VersionSource};

/// The part of a `package-lock.json` this crate reads. A lockfile without a
/// `packages` section (lockfileVersion 1) parses but resolves nothing.
#[derive(Deserialize)]
struct Document {
    #[serde(default)]
    packages: HashMap<String, Package>,
}

/// One installed package, or a link to a workspace directory.
#[derive(Debug, Deserialize)]
struct Package {
    version: Option<String>,
    #[serde(default)]
    link: bool,
}

#[derive(Debug)]
struct NpmLockfile {
    packages: HashMap<String, Package>,
    importer: String,
}

/// Parses a `package-lock.json` for the package.json in `importer`.
pub(super) fn parse(contents: &str, importer: &str) -> Result<Box<dyn VersionSource>, ParseError> {
    let document: Document = serde_json::from_str(contents)?;
    Ok(Box::new(NpmLockfile {
        packages: document.packages,
        importer: importer.to_owned(),
    }))
}

impl VersionSource for NpmLockfile {
    fn version_of(&self, name: &str, _spec: &str) -> Locked {
        let Some(entry) = self
            .candidate_keys(name)
            .find_map(|key| self.packages.get(&key))
        else {
            return Locked::Missing;
        };
        match (&entry.version, entry.link) {
            (_, true) => Locked::Local,
            (Some(version), false) => Locked::Version(version.clone()),
            (None, false) => Locked::Missing,
        }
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
