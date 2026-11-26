//! Pure logic behind the package.json bundle size hints: manifest parsing,
//! version selection and size formatting. No I/O lives here.

mod format;
mod line_index;
mod manifest;
mod query;

pub use format::format_size;
pub use manifest::{DependencyEntry, Position, dependency_entries, parse_dependency_entries};
pub use query::{PackageQuery, package_query};
