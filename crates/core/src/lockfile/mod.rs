//! Finding the lockfile of a package.json and reading the versions it pins.

mod npm;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// What a lockfile format must answer once its file has been read.
trait VersionSource: fmt::Debug + Send + Sync {
    /// The version locked for the dependency `name` with range `spec` of the
    /// package.json this source was parsed for.
    fn version_of(&self, name: &str, spec: &str) -> Option<String>;
}

/// Parses the contents of a lockfile for the package.json in directory
/// `importer`, given relative to the lockfile's directory with `/` separators
/// (`""` for the lockfile's own directory). The error is a human-readable
/// reason.
type ParseLockfile = fn(contents: &str, importer: &str) -> Result<Box<dyn VersionSource>, String>;

struct LockfileFormat {
    file_name: &'static str,
    parse: ParseLockfile,
}

/// The lockfile formats in priority order: in a directory with several
/// lockfiles, the first one listed wins.
const FORMATS: &[LockfileFormat] = &[LockfileFormat {
    file_name: "package-lock.json",
    parse: npm::parse,
}];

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
    /// Only `package-lock.json` is supported so far.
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
    /// use bundle_size_core::LockedVersions;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/npm");
    /// let locked = LockedVersions::load(&workspace.join("package.json"), &[workspace.clone()])?
    ///     .ok_or("the fixture has a lockfile")?;
    ///
    /// assert_eq!(locked.version_of("lodash", "^4.17.21").as_deref(), Some("4.18.1"));
    /// assert_eq!(locked.version_of("not-installed", "^1.0.0"), None);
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
        for dir in package_dir.ancestors() {
            if let Some(locked) = load_from_directory(dir, package_dir)? {
                return Ok(Some(locked));
            }
            if dir == boundary {
                break;
            }
        }
        Ok(None)
    }

    /// The version the lockfile pins for a dependency, or `None` when it does
    /// not pin one: the dependency is not in the lockfile, or it is a local
    /// link rather than an installed package.
    ///
    /// `name` is the key in the package.json: for an alias, the alias name.
    /// `spec` is the dependency's range as written there.
    #[must_use]
    pub fn version_of(&self, name: &str, spec: &str) -> Option<String> {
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
/// package.json in `package_dir`.
fn load_from_directory(
    dir: &Path,
    package_dir: &Path,
) -> Result<Option<LockedVersions>, LockfileError> {
    for format in FORMATS {
        let path = dir.join(format.file_name);
        let Some(contents) = read_if_exists(&path)? else {
            continue;
        };
        let source = (format.parse)(&contents, &importer(package_dir, dir))
            .map_err(|message| LockfileError { path, message })?;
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

/// `package_dir` relative to `lockfile_dir`, with `/` between the components:
/// `""` when they are the same directory.
fn importer(package_dir: &Path, lockfile_dir: &Path) -> String {
    let Ok(relative) = package_dir.strip_prefix(lockfile_dir) else {
        return String::new();
    };
    relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}
