//! Finding the lockfile of a package.json and reading the versions it pins.

mod npm;
mod pnpm;
mod yarn;

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What a lockfile format must answer once its file has been read.
trait VersionSource: fmt::Debug + Send + Sync {
    /// What the lockfile says about the dependency `name` with range `spec` of
    /// the package.json this source was parsed for.
    fn version_of(&self, name: &str, spec: &str) -> Locked;
}

/// Parses the contents of a lockfile for the package.json in directory
/// `importer`, given relative to the lockfile's directory with `/` separators
/// (`""` for the lockfile's own directory).
type ParseLockfile =
    fn(contents: &str, importer: &str) -> Result<Box<dyn VersionSource>, ParseError>;

/// Why the contents of a lockfile could not be parsed.
#[derive(Debug)]
enum ParseError {
    Json(serde_json::Error),
    Yaml(serde_saphyr::Error),
    Yarn(yarn_lock_parser::YarnLockError),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Json(err) => fmt::Display::fmt(err, f),
            ParseError::Yaml(err) => fmt::Display::fmt(err.without_snippet(), f),
            ParseError::Yarn(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ParseError::Json(err) => Some(err),
            ParseError::Yaml(err) => Some(err),
            ParseError::Yarn(err) => Some(err),
        }
    }
}

impl From<serde_json::Error> for ParseError {
    fn from(err: serde_json::Error) -> Self {
        ParseError::Json(err)
    }
}

impl From<serde_saphyr::Error> for ParseError {
    fn from(err: serde_saphyr::Error) -> Self {
        ParseError::Yaml(err)
    }
}

impl From<yarn_lock_parser::YarnLockError> for ParseError {
    fn from(err: yarn_lock_parser::YarnLockError) -> Self {
        ParseError::Yarn(err)
    }
}

struct LockfileFormat {
    file_name: &'static str,
    parse: ParseLockfile,
}

/// The lockfile formats in priority order: in a directory with several
/// lockfiles, the first one listed wins.
const FORMATS: &[LockfileFormat] = &[
    LockfileFormat {
        file_name: "package-lock.json",
        parse: npm::parse,
    },
    LockfileFormat {
        file_name: "pnpm-lock.yaml",
        parse: pnpm::parse,
    },
    LockfileFormat {
        file_name: "yarn.lock",
        parse: yarn::parse,
    },
];

/// What a lockfile says about one dependency of a package.json.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Locked {
    /// Installed from the registry at this exact version.
    Version(String),
    /// Not installed from the registry: a sibling workspace package or a
    /// `link:` or `file:` dependency. There is no published package to
    /// measure, whatever range the package.json gives it.
    Local,
    /// The lockfile does not pin the dependency: it has no entry for it, or
    /// the entry has no version.
    Missing,
}

/// A lockfile that exists but cannot be used: unreadable or corrupt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockfileError {
    /// The lockfile that failed.
    pub path: PathBuf,
    /// What went wrong, in one line.
    pub message: String,
}

impl fmt::Display for LockfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

impl std::error::Error for LockfileError {}

/// The versions a project's lockfile pins for the dependencies of one
/// package.json.
#[derive(Debug)]
pub struct LockedVersions {
    source: Box<dyn VersionSource>,
}

impl LockedVersions {
    /// Reads the lockfile that governs `package_json`, or `Ok(None)` when
    /// there is none.
    ///
    /// The search starts in the directory of `package_json` and goes up to its
    /// boundary, inclusive: the longest of `workspace_roots` that contains that
    /// directory, or the directory itself when none does. In each directory
    /// the supported lockfiles are tried in a fixed order and the first one
    /// that exists wins, so a lockfile above the workspace root is never used.
    ///
    /// `package-lock.json`, `pnpm-lock.yaml` and `yarn.lock` (classic and
    /// Berry) are supported, in that order of priority.
    ///
    /// # Errors
    ///
    /// Returns a [`LockfileError`] when the lockfile that wins cannot be read
    /// or parsed. Directories without lockfiles are not an error.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    ///
    /// use bundle_size_core::{Locked, LockedVersions};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/npm");
    /// let locked = LockedVersions::load(&workspace.join("package.json"), &[workspace.clone()])?
    ///     .ok_or("the fixture has a lockfile")?;
    ///
    /// assert_eq!(
    ///     locked.version_of("lodash", "^4.17.21"),
    ///     Locked::Version("4.18.1".into())
    /// );
    /// assert_eq!(locked.version_of("foo", "*"), Locked::Local);
    /// assert_eq!(locked.version_of("not-installed", "^1.0.0"), Locked::Missing);
    /// # Ok(())
    /// # }
    /// ```
    pub fn load(
        package_json: &Path,
        workspace_roots: &[PathBuf],
    ) -> Result<Option<LockedVersions>, LockfileError> {
        let Some(package_dir) = package_json.parent() else {
            return Ok(None);
        };
        let boundary = search_boundary(package_dir, workspace_roots);
        let mut climbed: Vec<&OsStr> = Vec::new();
        for dir in package_dir.ancestors() {
            if let Some(locked) = load_from_directory(dir, &importer(&climbed))? {
                return Ok(Some(locked));
            }
            if dir == boundary {
                break;
            }
            climbed.extend(dir.file_name());
        }
        Ok(None)
    }

    /// What the lockfile says about a dependency: the registry version it
    /// pins ([`Locked::Version`]), that it is a local link ([`Locked::Local`]),
    /// or that it does not pin it ([`Locked::Missing`]).
    ///
    /// A sibling workspace package referenced with a registry-style range
    /// (`"*"`, `"^1.0.0"`) is local when the lockfile records the link: npm
    /// (`link: true`), pnpm (`link:` and `file:` versions) and yarn Berry
    /// (`workspace:` resolutions and the `0.0.0-use.local` placeholder). Yarn
    /// classic does not list workspace packages in `yarn.lock`, so there such a
    /// dependency is [`Locked::Missing`].
    ///
    /// `name` is the key in the package.json: for an alias, the alias name.
    /// `spec` is the dependency's range as written there.
    #[must_use]
    pub fn version_of(&self, name: &str, spec: &str) -> Locked {
        self.source.version_of(name, spec)
    }
}

/// The directory where the upward search stops: the longest workspace root that
/// contains `package_dir`, or `package_dir` when no root does.
fn search_boundary<'a>(package_dir: &'a Path, workspace_roots: &'a [PathBuf]) -> &'a Path {
    workspace_roots
        .iter()
        .map(PathBuf::as_path)
        .filter(|root| package_dir.starts_with(root))
        .max_by_key(|root| root.components().count())
        .unwrap_or(package_dir)
}

/// The first lockfile of `FORMATS` that exists in `dir`, parsed for the
/// package.json in the directory `importer` below it.
fn load_from_directory(
    dir: &Path,
    importer: &str,
) -> Result<Option<LockedVersions>, LockfileError> {
    for format in FORMATS {
        let path = dir.join(format.file_name);
        let Some(contents) = read_if_exists(&path)? else {
            continue;
        };
        let source = (format.parse)(&contents, importer).map_err(|err| LockfileError {
            path,
            message: err.to_string(),
        })?;
        return Ok(Some(LockedVersions { source }));
    }
    Ok(None)
}

fn read_if_exists(path: &Path) -> Result<Option<String>, LockfileError> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(LockfileError {
            path: path.to_owned(),
            message: err.to_string(),
        }),
    }
}

/// The importer path for the directories climbed from the package.json's
/// directory so far, innermost first: `/` between the names, empty before the
/// first step.
fn importer(climbed: &[&OsStr]) -> String {
    climbed
        .iter()
        .rev()
        .map(|name| name.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
