use std::fmt;

use node_semver::{Range, Version};

/// What to ask bundlephobia for: a package, optionally at a specific version
/// (`None` means the latest).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackageQuery {
    /// The package name, scope included: `react`, `@babel/core`.
    pub name: String,
    /// The exact version to measure, or `None` for the latest.
    pub version: Option<String>,
}

impl fmt::Display for PackageQuery {
    /// The value of the API's `package` parameter: `name@version`, or `name`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.version {
            Some(version) => write!(f, "{}@{}", self.name, version),
            None => f.write_str(&self.name),
        }
    }
}

const ALIAS_PREFIX: &str = "npm:";
const ARCHIVE_SUFFIXES: [&str; 3] = [".tgz", ".tar.gz", ".tar"];

/// Builds the query for a dependency, or `None` when the spec does not point at
/// the npm registry (`workspace:`, `file:`, git URLs, `user/repo`, tarballs):
/// bundlephobia cannot measure those, and that wins over any locked version.
///
/// For an `npm:real-name@range` alias the query is for the real package. The
/// version is the locked one when it is known and satisfies the range (for an
/// alias, the alias's range): a lockfile that predates an edit of the
/// package.json is stale, and its version is ignored. Otherwise it is the
/// minimum the range allows; dist-tags (`latest`, `next`) and wildcards ask for
/// the latest. A range that is not semver, such as a dist-tag, accepts any
/// locked value; a range that has no bounds, such as `*`, accepts any locked
/// version. A locked value that is not a version (a git or tarball URL) is
/// ignored whenever the range is semver. An alias without a package name
/// (`npm:`, `npm:@1.0.0`) or with a scope but no package name (`npm:@scope`,
/// `npm:@latest`) yields `None`.
///
/// # Examples
///
/// ```
/// use bundle_size_core::{PackageQuery, package_query};
///
/// assert_eq!(
///     package_query("lodash", "^4.17.21", None),
///     Some(PackageQuery {
///         name: "lodash".into(),
///         version: Some("4.17.21".into()),
///     })
/// );
///
/// let locked = package_query("lodash", "^4.17.0", Some("4.17.21"));
/// assert_eq!(locked.map(|query| query.to_string()), Some("lodash@4.17.21".into()));
///
/// let stale = package_query("lodash", "^5.0.0", Some("4.17.21"));
/// assert_eq!(stale.map(|query| query.to_string()), Some("lodash@5.0.0".into()));
///
/// let alias = package_query("left-pad", "npm:is-odd@^3.0.0", None);
/// assert_eq!(alias.map(|query| query.name), Some("is-odd".into()));
///
/// assert_eq!(package_query("local", "workspace:*", None), None);
/// ```
#[must_use]
pub fn package_query(name: &str, spec: &str, locked_version: Option<&str>) -> Option<PackageQuery> {
    let (name, range) = match spec.strip_prefix(ALIAS_PREFIX) {
        Some(alias_target) => split_alias_target(alias_target)?,
        None => (name, spec),
    };
    if !is_registry_range(range) {
        return None;
    }
    Some(PackageQuery {
        name: name.to_owned(),
        version: locked_version
            .filter(|locked| locked_version_fits(locked, range))
            .map(str::to_owned)
            .or_else(|| min_version(range)),
    })
}

/// Splits `name@range` at the last `@`, unless that `@` is the scope marker of
/// a `@scope/name` without a range; the range is then empty. `None` when the
/// package name is empty.
fn split_alias_target(alias_target: &str) -> Option<(&str, &str)> {
    let (name, range) = match alias_target.rsplit_once('@') {
        Some((name, range)) if !(name.is_empty() && range.contains('/')) => (name, range),
        _ => (alias_target, ""),
    };
    (!name.is_empty()).then_some((name, range))
}

/// A valid npm range never contains `:` or `/`, so those mark URLs, paths and
/// `user/repo` shorthands. A bare archive name like `x.tar.gz` has neither, so
/// archives are recognized by their suffix.
fn is_registry_range(range: &str) -> bool {
    !range.contains([':', '/'])
        && !ARCHIVE_SUFFIXES
            .iter()
            .any(|suffix| range.ends_with(suffix))
}

/// Whether a locked version may stand for `range`. A range that is not semver
/// (a dist-tag) accepts anything. Otherwise the locked value must be a semver
/// version, which a git or tarball URL left in a lockfile is not, and it must
/// satisfy the range, or the range must have no bounds (`*`).
fn locked_version_fits(locked: &str, range: &str) -> bool {
    let Ok(range) = Range::parse(range) else {
        return true;
    };
    let Ok(locked) = Version::parse(locked) else {
        return false;
    };
    is_wildcard(&range) || range.satisfies(&locked)
}

/// Whether `range` has no bounds: `*`, `x`, `X` and `>=0.0.0` all parse to the
/// same range. It needs its own check because that range is `>=0.0.0`, and
/// node-semver does not let a range without a prerelease comparator match a
/// prerelease version, so `satisfies` would reject a locked `1.0.0-beta.1`
/// that a wildcard should accept.
fn is_wildcard(range: &Range) -> bool {
    Range::parse("*").is_ok_and(|wildcard| *range == wildcard)
}

/// Minimum version a semver range allows. `None` when the spec does not parse
/// or has no lower bound (`*`, `""`, `x` resolve to `0.0.0`), so those ask for
/// the latest version.
fn min_version(spec: &str) -> Option<String> {
    let version = Range::parse(spec).ok()?.min_version()?;
    (version != Version::from((0, 0, 0))).then(|| version.to_string())
}
