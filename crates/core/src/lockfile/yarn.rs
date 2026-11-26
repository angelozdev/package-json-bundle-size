//! `yarn.lock`, classic (v1) and Berry (v2 and later): each entry lists every
//! descriptor (`name@range`) that resolved to it. Descriptors are global to the
//! lockfile, so one parse answers for every package.json of the workspace.

use std::collections::HashMap;

use super::{ParseError, VersionSource};

const REGISTRY_PREFIX: &str = "npm:";
const LOCAL_PREFIXES: [&str; 3] = ["workspace:", "link:", "file:"];

/// One descriptor of an entry: the range it was requested with and the version
/// the entry locked.
#[derive(Debug)]
struct Locked {
    range: String,
    version: String,
}

/// The entries of a lockfile, indexed by the package name of their descriptors,
/// in lockfile order.
#[derive(Debug)]
struct YarnLockfile {
    by_name: HashMap<String, Vec<Locked>>,
}

/// Parses a `yarn.lock`. The importer is not needed: see the module docs.
pub(super) fn parse(contents: &str, _importer: &str) -> Result<Box<dyn VersionSource>, ParseError> {
    let lockfile = yarn_lock_parser::parse_str(contents)?;
    let mut by_name: HashMap<String, Vec<Locked>> = HashMap::new();
    for entry in &lockfile.entries {
        for &(name, range) in &entry.descriptors {
            by_name.entry(name.to_owned()).or_default().push(Locked {
                range: range.to_owned(),
                version: entry.version.to_owned(),
            });
        }
    }
    Ok(Box::new(YarnLockfile { by_name }))
}

impl VersionSource for YarnLockfile {
    /// The version of the first entry with a descriptor for `name` whose range
    /// is `spec`. Berry writes the ranges of registry packages with an `npm:`
    /// prefix, so a range that is `spec` behind that prefix matches too.
    /// Dependencies on workspaces and local paths resolve to nothing: Berry
    /// gives workspaces the placeholder version `0.0.0-use.local`, and classic
    /// gives `link:` and `file:` the version of the local package.
    fn version_of(&self, name: &str, spec: &str) -> Option<String> {
        if LOCAL_PREFIXES.iter().any(|prefix| spec.starts_with(prefix)) {
            return None;
        }
        self.by_name
            .get(name)?
            .iter()
            .find(|locked| locked.matches(spec))
            .map(|locked| locked.version.clone())
    }
}

impl Locked {
    fn matches(&self, spec: &str) -> bool {
        self.range == spec || self.range.strip_prefix(REGISTRY_PREFIX) == Some(spec)
    }
}
