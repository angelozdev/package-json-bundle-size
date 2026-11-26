//! `yarn.lock`, classic (v1) and Berry (v2 and later): each entry lists every
//! descriptor (`name@range`) that resolved to it. Descriptors are global to the
//! lockfile, so one parse answers for every package.json of the workspace.

use std::collections::HashMap;

use super::{Locked, ParseError, VersionSource};

const REGISTRY_PREFIX: &str = "npm:";
const LOCAL_PREFIXES: [&str; 3] = ["workspace:", "link:", "file:"];
const BERRY_LOCAL_VERSION: &str = "0.0.0-use.local";
const BERRY_WORKSPACE_RESOLUTION: &str = "@workspace:";

/// One descriptor of an entry: the range it was requested with, and the version
/// and resolution (`resolved`, which Berry writes as `resolution`) the entry
/// locked.
#[derive(Debug)]
struct Descriptor {
    range: String,
    version: String,
    resolution: String,
}

/// The entries of a lockfile, indexed by the package name of their descriptors,
/// in lockfile order.
#[derive(Debug)]
struct YarnLockfile {
    by_name: HashMap<String, Vec<Descriptor>>,
}

/// Parses a `yarn.lock`. The importer is not needed: see the module docs.
pub(super) fn parse(contents: &str, _importer: &str) -> Result<Box<dyn VersionSource>, ParseError> {
    let lockfile = yarn_lock_parser::parse_str(contents)?;
    let mut by_name: HashMap<String, Vec<Descriptor>> = HashMap::new();
    for entry in &lockfile.entries {
        for &(name, range) in &entry.descriptors {
            by_name
                .entry(name.to_owned())
                .or_default()
                .push(Descriptor {
                    range: range.to_owned(),
                    version: entry.version.to_owned(),
                    resolution: entry.resolved.to_owned(),
                });
        }
    }
    Ok(Box::new(YarnLockfile { by_name }))
}

impl VersionSource for YarnLockfile {
    /// A dependency on `workspace:`, `link:` or `file:` is local. Otherwise the
    /// answer comes from the first entry with a descriptor for `name` whose
    /// range is `spec`; Berry writes the ranges of registry packages with an
    /// `npm:` prefix, so a range that is `spec` behind that prefix matches too.
    /// That entry is local when it is a workspace: Berry gives workspaces the
    /// placeholder version `0.0.0-use.local` and a `@workspace:` resolution.
    /// A registry-style range with no descriptor of its own is local when the
    /// name is a workspace of the lockfile, which Berry links instead of
    /// fetching. Classic does not list workspaces, so for it a sibling
    /// workspace package is [`Locked::Missing`].
    fn version_of(&self, name: &str, spec: &str) -> Locked {
        if LOCAL_PREFIXES.iter().any(|prefix| spec.starts_with(prefix)) {
            return Locked::Local;
        }
        let Some(descriptors) = self.by_name.get(name) else {
            return Locked::Missing;
        };
        match descriptors
            .iter()
            .find(|descriptor| descriptor.matches(spec))
        {
            Some(descriptor) if descriptor.is_local() => Locked::Local,
            Some(descriptor) => Locked::Version(descriptor.version.clone()),
            None if descriptors.iter().any(Descriptor::is_workspace) => Locked::Local,
            None => Locked::Missing,
        }
    }
}

impl Descriptor {
    fn matches(&self, spec: &str) -> bool {
        self.range == spec || self.range.strip_prefix(REGISTRY_PREFIX) == Some(spec)
    }

    fn is_workspace(&self) -> bool {
        self.resolution.contains(BERRY_WORKSPACE_RESOLUTION)
    }

    fn is_local(&self) -> bool {
        self.version == BERRY_LOCAL_VERSION || self.is_workspace()
    }
}
