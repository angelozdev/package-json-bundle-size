use std::fmt;

use node_semver::{Range, Version};

/// What to ask bundlephobia for: a package, optionally at a specific version
/// (`None` means the latest).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackageQuery {
    pub name: String,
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

/// Builds the query for a dependency: the locked version when known, otherwise
/// the minimum version the spec allows.
pub fn package_query(name: &str, spec: &str, locked_version: Option<&str>) -> Option<PackageQuery> {
    Some(PackageQuery {
        name: name.to_owned(),
        version: locked_version
            .map(str::to_owned)
            .or_else(|| min_version(spec)),
    })
}

/// Minimum version a semver range allows. `None` when the spec does not parse
/// or has no lower bound (`*`, `""`, `x` resolve to `0.0.0`), so those ask for
/// the latest version.
fn min_version(spec: &str) -> Option<String> {
    let version = Range::parse(spec).ok()?.min_version()?;
    (version != Version::from((0, 0, 0))).then(|| version.to_string())
}
