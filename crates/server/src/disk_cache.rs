//! Sizes that stay on disk between sessions.
//!
//! A published npm version never changes, so a size, once fetched for an exact
//! `name@version`, is kept for good: one small JSON file per query, named
//! `<name>@<version>.json` (a `/` in the name is written as `%2F`) inside a
//! `sizes-v1` folder of the cache directory, holding `{"gzip": <bytes>}`.
//! Queries without a version ask for the latest one, which does change, so they
//! never reach the disk.
//!
//! Every file operation goes through `tokio::fs`, which runs it on the
//! blocking pool, so no async task waits on the disk.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use bundle_size_core::PackageQuery;
use serde_json::{Value, json};

const ENTRIES_DIR: &str = "sizes-v1";
const ENTRY_EXTENSION: &str = "json";
const TEMP_EXTENSION: &str = "tmp";
const ESCAPED_SLASH: &str = "%2F";
const UNSAFE_IN_FILE_NAMES: [char; 4] = ['/', '\\', ':', '\0'];

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Why the disk cache could not be read or written. The `Display` text is the
/// log message without the query. None of these stops the server: the caller
/// logs the error and carries on as if the entry were missing.
#[derive(Debug)]
pub(crate) enum DiskCacheError {
    /// The entry file exists but could not be read.
    Read { path: PathBuf, source: io::Error },
    /// The entry file is not `{"gzip": <bytes>}`. The next successful fetch
    /// overwrites it.
    Malformed { path: PathBuf },
    /// The entry could not be stored.
    Write { path: PathBuf, source: io::Error },
}

impl fmt::Display for DiskCacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiskCacheError::Read { path, source } => {
                write!(f, "disk cache read failed ({}: {source})", path.display())
            }
            DiskCacheError::Malformed { path } => write!(
                f,
                "disk cache read failed ({}: not a size entry)",
                path.display()
            ),
            DiskCacheError::Write { path, source } => {
                write!(f, "disk cache write failed ({}: {source})", path.display())
            }
        }
    }
}

impl std::error::Error for DiskCacheError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DiskCacheError::Read { source, .. } | DiskCacheError::Write { source, .. } => {
                Some(source)
            }
            DiskCacheError::Malformed { .. } => None,
        }
    }
}

/// The permanent cache of sizes, rooted at one directory.
pub(crate) struct DiskCache {
    entries_dir: PathBuf,
}

impl DiskCache {
    /// A cache keeping its entries under `cache_dir`. Nothing is created until
    /// the first [`write`](DiskCache::write).
    pub(crate) fn new(cache_dir: &Path) -> DiskCache {
        DiskCache {
            entries_dir: cache_dir.join(ENTRIES_DIR),
        }
    }

    /// The gzip size stored for `query`; `None` when there is no entry, and
    /// always for a query that is not kept on disk.
    ///
    /// # Errors
    ///
    /// [`DiskCacheError::Read`] when the entry cannot be read and
    /// [`DiskCacheError::Malformed`] when it is not a size entry. Either way
    /// the caller should treat the entry as missing.
    pub(crate) async fn read(&self, query: &PackageQuery) -> Result<Option<u64>, DiskCacheError> {
        let Some(path) = self.entry_path(query) else {
            return Ok(None);
        };
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(DiskCacheError::Read { path, source }),
        };
        match parse_entry(&bytes) {
            Some(gzip) => Ok(Some(gzip)),
            None => Err(DiskCacheError::Malformed { path }),
        }
    }

    /// Stores `gzip` as the size of `query`, replacing any entry. The entry is
    /// written to a temporary file in the same folder and renamed into place,
    /// so a reader sees either the old entry or the whole new one. Does
    /// nothing for a query that is not kept on disk.
    ///
    /// # Errors
    ///
    /// [`DiskCacheError::Write`] when the folder, the file or the rename
    /// fails.
    pub(crate) async fn write(
        &self,
        query: &PackageQuery,
        gzip: u64,
    ) -> Result<(), DiskCacheError> {
        let Some(path) = self.entry_path(query) else {
            return Ok(());
        };
        self.store(&path, &entry_contents(gzip))
            .await
            .map_err(|source| DiskCacheError::Write { path, source })
    }

    async fn store(&self, path: &Path, contents: &str) -> io::Result<()> {
        tokio::fs::create_dir_all(&self.entries_dir).await?;
        let temp_path = self.temp_path();
        let stored = async {
            tokio::fs::write(&temp_path, contents).await?;
            tokio::fs::rename(&temp_path, path).await
        }
        .await;
        if stored.is_err() {
            let _ = tokio::fs::remove_file(&temp_path).await;
        }
        stored
    }

    /// Where the entry for `query` lives; `None` when the query is not kept on
    /// disk: it has no version, or its name or version would not make a plain
    /// file name inside the entries folder.
    fn entry_path(&self, query: &PackageQuery) -> Option<PathBuf> {
        let version = query.version.as_deref()?;
        let name = query.name.replace('/', ESCAPED_SLASH);
        let file_name = format!("{name}@{version}.{ENTRY_EXTENSION}");
        (!file_name.contains(UNSAFE_IN_FILE_NAMES)).then(|| self.entries_dir.join(file_name))
    }

    fn temp_path(&self) -> PathBuf {
        let unique = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        self.entries_dir
            .join(format!(".{}-{unique}.{TEMP_EXTENSION}", std::process::id()))
    }
}

fn entry_contents(gzip: u64) -> String {
    json!({ "gzip": gzip }).to_string()
}

fn parse_entry(bytes: &[u8]) -> Option<u64> {
    serde_json::from_slice::<Value>(bytes)
        .ok()?
        .get("gzip")?
        .as_u64()
}
