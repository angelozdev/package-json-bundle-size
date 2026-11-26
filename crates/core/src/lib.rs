//! Logic behind the package.json bundle size hints: manifest parsing, version
//! selection, lockfile lookup and size formatting. The only I/O is reading
//! lockfiles from disk, in [`LockedVersions::load`].

mod format;
mod line_index;
mod lockfile;
mod manifest;
mod query;

pub use format::format_size;
pub use lockfile::{Locked, LockedVersions, LockfileError};
pub use manifest::{DependencyEntry, Position, dependency_entries, parse_dependency_entries};
pub use query::{PackageQuery, package_query};
