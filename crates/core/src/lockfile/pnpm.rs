//! `pnpm-lock.yaml`: each importer (a workspace package, `.` for the root)
//! lists the exact version it resolved for every direct dependency.

use std::collections::HashMap;

use serde::Deserialize;

use super::{Locked, ParseError, VersionSource};

const ROOT_IMPORTER: &str = ".";
const LOCAL_PREFIXES: [&str; 2] = ["link:", "file:"];
/// The most parser events (every scalar, mapping and sequence boundary) one
/// `pnpm-lock.yaml` may produce. The parser's default budget is sized for
/// configuration files; the `packages` and `snapshots` sections of a monorepo
/// lockfile hold one entry per installed package and need orders of magnitude
/// more. The limit stays finite so that a corrupt or hostile file is rejected
/// instead of exhausting memory.
const MAX_EVENTS: usize = 20_000_000;

/// The most nodes (scalars, mappings and sequences) one `pnpm-lock.yaml` may
/// contain. Raised and bounded for the same reasons as [`MAX_EVENTS`].
const MAX_NODES: usize = 5_000_000;

type Dependencies = HashMap<String, Resolution>;

/// The part of a `pnpm-lock.yaml` this crate reads. A lockfile of a single
/// project (lockfileVersion 5 and 6) has no `importers`: the dependency
/// sections sit at the top level and belong to the root importer.
///
/// The three dependency sections repeat those of [`Importer`] instead of
/// flattening an `Importer` into this struct. `#[serde(flatten)]` makes serde
/// buffer every key the struct does not name into an intermediate tree before
/// deserializing, and in a lockfile that is the `packages` and `snapshots`
/// maps, by far the largest part of the file.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    importers: Option<HashMap<String, Importer>>,
    #[serde(default)]
    dependencies: Dependencies,
    #[serde(default)]
    dev_dependencies: Dependencies,
    #[serde(default)]
    optional_dependencies: Dependencies,
}

impl Document {
    fn into_importer(self, importer: &str) -> Importer {
        match self.importers {
            Some(mut importers) => importers.remove(importer).unwrap_or_default(),
            None if importer == ROOT_IMPORTER => Importer {
                dependencies: self.dependencies,
                dev_dependencies: self.dev_dependencies,
                optional_dependencies: self.optional_dependencies,
            },
            None => Importer::default(),
        }
    }
}

/// The direct dependencies one workspace package resolved, by section. The
/// sections are declared again in [`Document`] for the single-project layout,
/// which is why `Document` does not flatten this struct: see there.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Importer {
    #[serde(default)]
    dependencies: Dependencies,
    #[serde(default)]
    dev_dependencies: Dependencies,
    #[serde(default)]
    optional_dependencies: Dependencies,
}

/// What an importer resolved a dependency to. Newer lockfiles record a map with
/// the `specifier` it resolved from and the `version`; lockfileVersion 5
/// (pnpm 6 and 7) records the version alone and lists the specifiers in a
/// separate section. The specifier is not needed here.
///
/// The two shapes also differ in how the version is written, so each has its
/// own normalization: the plain string is always lockfileVersion 5 syntax (see
/// [`resolve_version_v5`]) and the map is the newer one (see
/// [`resolve_version`]). The experimental `5.x-inlineSpecifiers` format is
/// the exception: it records maps with lockfileVersion 5 version syntax, which
/// is not specially handled.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Resolution {
    Version(String),
    Detailed { version: Option<String> },
}

impl Resolution {
    fn locked(&self) -> Locked {
        match self {
            Resolution::Version(locked) => resolve_version_v5(locked),
            Resolution::Detailed {
                version: Some(locked),
            } => resolve_version(locked),
            Resolution::Detailed { version: None } => Locked::Missing,
        }
    }
}

#[derive(Debug)]
struct PnpmLockfile {
    importer: Importer,
}

/// Parses a `pnpm-lock.yaml` for the package.json in `importer`. The parser's
/// default budget rejects the lockfiles of large monorepos, so it is raised to
/// [`MAX_EVENTS`] and [`MAX_NODES`].
pub(super) fn parse(contents: &str, importer: &str) -> Result<Box<dyn VersionSource>, ParseError> {
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_events: MAX_EVENTS,
            max_nodes: MAX_NODES,
        },
    };
    let document: Document = serde_saphyr::from_str_with_options(contents, options)?;
    let importer = match importer {
        "" => ROOT_IMPORTER,
        directory => directory,
    };
    Ok(Box::new(PnpmLockfile {
        importer: document.into_importer(importer),
    }))
}

impl VersionSource for PnpmLockfile {
    fn version_of(&self, name: &str, _spec: &str) -> Locked {
        let importer = &self.importer;
        [
            &importer.dependencies,
            &importer.dev_dependencies,
            &importer.optional_dependencies,
        ]
        .into_iter()
        .find_map(|dependencies| dependencies.get(name))
        .map_or(Locked::Missing, Resolution::locked)
    }
}

/// What a `version` value of the lockfile stands for: the registry version
/// without the peer suffix (`18.2.0(react@18.2.0)`) and, for an alias, without
/// the real package name (`is-odd@3.0.1`); [`Locked::Local`] for a `link:` or
/// `file:` dependency.
fn resolve_version(locked: &str) -> Locked {
    let without_peers = locked
        .split_once('(')
        .map_or(locked, |(version, _)| version);
    if is_local(without_peers) {
        return Locked::Local;
    }
    let version = match without_peers.rsplit_once('@') {
        Some((name, version)) if !name.is_empty() => version,
        _ => without_peers,
    };
    registry_version(version)
}

/// The registry version in the plain-string value of a lockfileVersion 5
/// lockfile. pnpm 6 and 7 write it as `1.2.3`; with peer dependencies, as
/// `1.2.3_react@18.2.0`, where several peers are joined with `+` and the `/` of
/// a scoped peer is written `+` too (`7.22.0_@babel+core@7.22.5`); and for an
/// alias, as the dependency path of the real package, `/is-odd/3.0.1` or
/// `/@scope/real/1.2.3`, with the same peer suffix after the version. A semver
/// version never contains `_`, so everything from the first `_` after the last
/// `/` is dropped. [`Locked::Local`] for a `link:` or `file:` dependency.
fn resolve_version_v5(locked: &str) -> Locked {
    if is_local(locked) {
        return Locked::Local;
    }
    let after_path = locked
        .rsplit_once('/')
        .map_or(locked, |(_, version)| version);
    let version = after_path
        .split_once('_')
        .map_or(after_path, |(version, _)| version);
    registry_version(version)
}

fn is_local(locked: &str) -> bool {
    LOCAL_PREFIXES
        .iter()
        .any(|prefix| locked.starts_with(prefix))
}

fn registry_version(version: &str) -> Locked {
    if version.is_empty() {
        Locked::Missing
    } else {
        Locked::Version(version.to_owned())
    }
}
