//! Zed extension that launches the `package-json-bundle-size-lsp` language
//! server for JSON files.

use std::fmt;

use zed_extension_api as zed;

const SERVER_NAME: &str = "package-json-bundle-size-lsp";
const REPO: &str = "angelozdev/package-json-bundle-size";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const CACHE_DIR_FLAG: &str = "--cache-dir";

/// The directory the server keeps its size cache in: a `cache` folder inside
/// the extension's work directory, so the server stays inside the area Zed
/// assigns to the extension. On Windows, Zed reports work directories to the
/// WASI guest as `/C:/...`, a form the native server cannot open, so the
/// slash before the drive letter is dropped.
fn cache_dir_arg(work_dir: &str) -> String {
    let path = match work_dir.strip_prefix('/') {
        Some(rest) if starts_with_drive_letter(rest) => rest,
        _ => work_dir,
    };
    format!("{path}/cache")
}

fn starts_with_drive_letter(path: &str) -> bool {
    let mut chars = path.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic()
    )
}

/// The release asset that holds the server for a platform, with the archive
/// type Zed must extract it as, or `None` when no prebuilt server exists for
/// that platform.
fn asset_name(os: zed::Os, arch: zed::Architecture) -> Option<(String, zed::DownloadedFileType)> {
    use zed::Architecture::{Aarch64, X8664};
    use zed::DownloadedFileType::{GzipTar, Zip};
    use zed::Os::{Linux, Mac, Windows};

    let (triple, extension, file_type) = match (os, arch) {
        (Mac, Aarch64) => ("aarch64-apple-darwin", "tar.gz", GzipTar),
        (Mac, X8664) => ("x86_64-apple-darwin", "tar.gz", GzipTar),
        (Linux, X8664) => ("x86_64-unknown-linux-gnu", "tar.gz", GzipTar),
        (Linux, Aarch64) => ("aarch64-unknown-linux-gnu", "tar.gz", GzipTar),
        (Windows, X8664) => ("x86_64-pc-windows-msvc", "zip", Zip),
        _ => return None,
    };
    Some((format!("{SERVER_NAME}-{triple}.{extension}"), file_type))
}

/// The GitHub Releases URL of an asset published for this extension's version.
fn download_url(asset: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/v{VERSION}/{asset}")
}

const STAGING_SUFFIX: &str = ".partial";

fn install_dir_prefix() -> String {
    format!("{SERVER_NAME}-v")
}

/// The directory, relative to the extension work directory, that holds the
/// release archive of this extension's version once it is fully installed.
///
/// This directory is only ever created by renaming a complete staging
/// directory (see [`staging_dir`]), so a binary found in it can be trusted.
fn install_dir() -> String {
    format!("{}{VERSION}", install_dir_prefix())
}

/// The sibling of [`install_dir`] that the release archive is downloaded and
/// prepared in before it is renamed to the install directory. A staging
/// directory found at the start of an install is the debris of an interrupted
/// one and is never trusted.
fn staging_dir() -> String {
    format!("{}{STAGING_SUFFIX}", install_dir())
}

fn binary_file_name(os: zed::Os) -> String {
    match os {
        zed::Os::Windows => format!("{SERVER_NAME}.exe"),
        zed::Os::Mac | zed::Os::Linux => SERVER_NAME.to_owned(),
    }
}

fn binary_path_in(dir: &str, os: zed::Os) -> String {
    format!("{dir}/{}", binary_file_name(os))
}

/// The path of the installed server binary, relative to the extension work
/// directory, which Zed resolves when it launches the command.
fn binary_path(os: zed::Os) -> String {
    binary_path_in(&install_dir(), os)
}

/// The path the server binary has while it is still in the staging directory.
fn staged_binary_path(os: zed::Os) -> String {
    binary_path_in(&staging_dir(), os)
}

/// Whether a work directory entry is an install or staging directory other
/// than `current`, the install directory of this version. A staging directory
/// is always stale: it only exists while an install is in progress, and
/// [`install_server`] sweeps stale entries only after its own rename.
fn is_stale_install(entry: &str, current: &str) -> bool {
    entry.starts_with(&install_dir_prefix()) && entry != current
}

/// Deletes the install and staging directories of other versions, and any
/// leftover staging directory, from the work directory. Best effort: a
/// leftover directory does not affect the current install, so failures are
/// ignored. The current install directory is never deleted.
fn remove_stale_installs() {
    let Ok(entries) = std::fs::read_dir(".") else {
        return;
    };
    let current = install_dir();
    for entry in entries.flatten() {
        if is_stale_install(&entry.file_name().to_string_lossy(), &current) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Deletes a directory if it exists. Best effort: callers only use it on
/// directories whose content they would not trust anyway, so a failure is
/// ignored and the following step reports any real problem.
fn discard_dir(dir: &str) {
    let _ = std::fs::remove_dir_all(dir);
}

#[derive(Debug)]
enum InstallError {
    UnsupportedPlatform {
        os: zed::Os,
        arch: zed::Architecture,
    },
    Download {
        url: String,
        message: String,
    },
    MakeExecutable {
        path: String,
        message: String,
    },
    Publish {
        from: String,
        to: String,
        message: String,
    },
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform { os, arch } => write!(
                f,
                "no prebuilt {SERVER_NAME} for {os:?} on {arch:?}; install it and add it to PATH"
            ),
            Self::Download { url, message } => write!(f, "cannot download {url}: {message}"),
            Self::MakeExecutable { path, message } => {
                write!(f, "cannot make {path} executable: {message}")
            }
            Self::Publish { from, to, message } => {
                write!(f, "cannot move {from} to {to}: {message}")
            }
        }
    }
}

impl std::error::Error for InstallError {}

/// Downloads the release archive into the staging directory, makes the binary
/// executable there (not needed on Windows), and renames the staging directory
/// to the install directory. Any install directory already present is
/// discarded first: the caller only gets here when it holds no usable binary.
/// The rename is the last step, so the install directory never holds a
/// partial install.
fn stage_and_publish(
    os: zed::Os,
    asset: &str,
    file_type: zed::DownloadedFileType,
) -> Result<(), InstallError> {
    let url = download_url(asset);
    let staging = staging_dir();
    zed::download_file(&url, &staging, file_type)
        .map_err(|message| InstallError::Download { url, message })?;
    if !matches!(os, zed::Os::Windows) {
        let staged_binary = staged_binary_path(os);
        zed::make_file_executable(&staged_binary).map_err(|message| {
            InstallError::MakeExecutable {
                path: staged_binary,
                message,
            }
        })?;
    }
    let install = install_dir();
    discard_dir(&install);
    std::fs::rename(&staging, &install).map_err(|err| InstallError::Publish {
        from: staging,
        to: install,
        message: err.to_string(),
    })
}

/// Returns the path of the server binary in the install directory,
/// downloading the release archive for this platform first when the install
/// directory does not hold the binary.
///
/// Only the install directory is consulted to decide whether the server is
/// installed. It appears atomically, by renaming a fully prepared staging
/// directory, so an interrupted or failed install (including Zed being killed
/// mid-download) leaves no binary there and the next start retries. The
/// staging directory of an earlier attempt is removed before a new download
/// starts, and again if the attempt fails. After a successful install the
/// directories of other versions are removed.
fn install_server(language_server_id: &zed::LanguageServerId) -> Result<String, InstallError> {
    let (os, arch) = zed::current_platform();
    let (asset, file_type) =
        asset_name(os, arch).ok_or(InstallError::UnsupportedPlatform { os, arch })?;
    let binary = binary_path(os);
    if std::fs::metadata(&binary).is_ok_and(|metadata| metadata.is_file()) {
        return Ok(binary);
    }

    zed::set_language_server_installation_status(
        language_server_id,
        &zed::LanguageServerInstallationStatus::Downloading,
    );
    discard_dir(&staging_dir());
    let published = stage_and_publish(os, &asset, file_type);
    if published.is_err() {
        discard_dir(&staging_dir());
    }
    published?;
    remove_stale_installs();
    Ok(binary)
}

/// Like [`install_server`], but reports a failure to Zed as the language
/// server's installation status and flattens it into the error Zed shows.
fn install_server_reporting_failure(
    language_server_id: &zed::LanguageServerId,
) -> zed::Result<String> {
    install_server(language_server_id).map_err(|err| {
        let message = err.to_string();
        zed::set_language_server_installation_status(
            language_server_id,
            &zed::LanguageServerInstallationStatus::Failed(message.clone()),
        );
        message
    })
}

struct BundleSizeExtension;

impl zed::Extension for BundleSizeExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        language_server_id: &zed::LanguageServerId,
        worktree: &zed::Worktree,
    ) -> zed::Result<zed::Command> {
        let command = match worktree.which(SERVER_NAME) {
            Some(path) => path,
            None => install_server_reporting_failure(language_server_id)?,
        };
        let work_dir = std::env::current_dir()
            .map_err(|err| format!("cannot find the extension work directory: {err}"))?;
        Ok(zed::Command {
            command,
            args: vec![
                CACHE_DIR_FLAG.to_owned(),
                cache_dir_arg(&work_dir.to_string_lossy()),
            ],
            env: vec![],
        })
    }
}

/// Holds the Zed registration. `register_extension!` generates an undocumented
/// `pub` export, which is not public API of this cdylib, so it lives in a
/// private module.
mod registration {
    use super::BundleSizeExtension;
    use zed_extension_api as zed;

    zed::register_extension!(BundleSizeExtension);
}

#[cfg(test)]
mod tests {
    use super::{
        SERVER_NAME, asset_name, binary_path, cache_dir_arg, download_url, install_dir,
        is_stale_install, staged_binary_path, staging_dir,
    };
    use zed_extension_api as zed;

    const VERSION: &str = env!("CARGO_PKG_VERSION");

    fn manifest() -> toml::Table {
        include_str!("../extension.toml").parse().unwrap()
    }

    fn asset(os: zed::Os, arch: zed::Architecture) -> Option<String> {
        asset_name(os, arch).map(|(name, _)| name)
    }

    #[test]
    fn cache_dir_arg_handles_wasi_windows_paths() {
        assert_eq!(cache_dir_arg("/Users/a/work"), "/Users/a/work/cache");
        assert_eq!(cache_dir_arg("/C:/Users/a/work"), "C:/Users/a/work/cache");
    }

    #[test]
    fn manifest_version_matches_crate_version() {
        assert_eq!(manifest()["version"].as_str(), Some(VERSION));
    }

    #[test]
    fn manifest_extension_id_is_the_server_name() {
        assert_eq!(manifest()["id"].as_str(), Some(SERVER_NAME));
    }

    #[test]
    fn manifest_declares_only_the_server_named_like_the_binary() {
        let manifest = manifest();
        let servers = manifest["language_servers"].as_table().unwrap();
        let keys: Vec<&str> = servers.keys().map(String::as_str).collect();
        assert_eq!(keys, [SERVER_NAME]);
    }

    #[test]
    fn asset_names_per_platform() {
        use zed::Architecture::{Aarch64, X8664};
        use zed::Os::{Linux, Mac, Windows};
        assert_eq!(
            asset(Mac, Aarch64).as_deref(),
            Some("package-json-bundle-size-lsp-aarch64-apple-darwin.tar.gz")
        );
        assert_eq!(
            asset(Mac, X8664).as_deref(),
            Some("package-json-bundle-size-lsp-x86_64-apple-darwin.tar.gz")
        );
        assert_eq!(
            asset(Linux, X8664).as_deref(),
            Some("package-json-bundle-size-lsp-x86_64-unknown-linux-gnu.tar.gz")
        );
        assert_eq!(
            asset(Linux, Aarch64).as_deref(),
            Some("package-json-bundle-size-lsp-aarch64-unknown-linux-gnu.tar.gz")
        );
        assert_eq!(
            asset(Windows, X8664).as_deref(),
            Some("package-json-bundle-size-lsp-x86_64-pc-windows-msvc.zip")
        );
    }

    #[test]
    fn asset_archive_types_match_their_extensions() {
        use zed::Architecture::{Aarch64, X8664};
        use zed::DownloadedFileType::{GzipTar, Zip};
        use zed::Os::{Linux, Mac, Windows};
        assert!(matches!(asset_name(Mac, Aarch64), Some((_, GzipTar))));
        assert!(matches!(asset_name(Mac, X8664), Some((_, GzipTar))));
        assert!(matches!(asset_name(Linux, X8664), Some((_, GzipTar))));
        assert!(matches!(asset_name(Linux, Aarch64), Some((_, GzipTar))));
        assert!(matches!(asset_name(Windows, X8664), Some((_, Zip))));
    }

    #[test]
    fn unsupported_platforms_have_no_asset() {
        use zed::Architecture::{Aarch64, X86};
        use zed::Os::{Linux, Mac, Windows};
        assert_eq!(asset(Windows, Aarch64), None);
        assert_eq!(asset(Windows, X86), None);
        assert_eq!(asset(Linux, X86), None);
        assert_eq!(asset(Mac, X86), None);
    }

    #[test]
    fn download_url_uses_crate_version_tag() {
        assert_eq!(
            download_url("a.tar.gz"),
            format!(
                "https://github.com/angelozdev/package-json-bundle-size/releases/download/v{VERSION}/a.tar.gz"
            )
        );
    }

    #[test]
    fn install_dir_is_named_after_the_server_and_version() {
        assert_eq!(
            install_dir(),
            format!("package-json-bundle-size-lsp-v{VERSION}")
        );
    }

    #[test]
    fn binary_path_is_inside_the_install_dir() {
        assert_eq!(
            binary_path(zed::Os::Linux),
            format!("package-json-bundle-size-lsp-v{VERSION}/package-json-bundle-size-lsp")
        );
        assert_eq!(
            binary_path(zed::Os::Mac),
            format!("package-json-bundle-size-lsp-v{VERSION}/package-json-bundle-size-lsp")
        );
    }

    #[test]
    fn binary_path_on_windows_has_the_exe_suffix() {
        assert_eq!(
            binary_path(zed::Os::Windows),
            format!("package-json-bundle-size-lsp-v{VERSION}/package-json-bundle-size-lsp.exe")
        );
    }

    #[test]
    fn staging_dir_is_a_sibling_named_after_the_install_dir() {
        assert_eq!(
            staging_dir(),
            format!("package-json-bundle-size-lsp-v{VERSION}.partial")
        );
        assert_ne!(staging_dir(), install_dir());
    }

    #[test]
    fn staged_binary_path_is_inside_the_staging_dir_not_the_install_dir() {
        assert_eq!(
            staged_binary_path(zed::Os::Linux),
            format!("package-json-bundle-size-lsp-v{VERSION}.partial/package-json-bundle-size-lsp")
        );
        assert_eq!(
            staged_binary_path(zed::Os::Windows),
            format!(
                "package-json-bundle-size-lsp-v{VERSION}.partial/package-json-bundle-size-lsp.exe"
            )
        );
        assert!(!staged_binary_path(zed::Os::Mac).starts_with(&format!("{}/", install_dir())));
    }

    #[test]
    fn other_versions_are_stale_installs() {
        let current = install_dir();
        assert!(is_stale_install(
            "package-json-bundle-size-lsp-v0.0.1",
            &current
        ));
        assert!(is_stale_install(
            "package-json-bundle-size-lsp-v99.0.0",
            &current
        ));
    }

    #[test]
    fn leftover_staging_dirs_of_any_version_are_stale_installs() {
        let current = install_dir();
        assert!(is_stale_install(
            "package-json-bundle-size-lsp-v0.0.1.partial",
            &current
        ));
        assert!(is_stale_install(
            "package-json-bundle-size-lsp-v99.0.0.partial",
            &current
        ));
        assert!(is_stale_install(&staging_dir(), &current));
    }

    #[test]
    fn current_install_and_unrelated_entries_are_kept() {
        let current = install_dir();
        assert!(!is_stale_install(&current, &current));
        assert!(!is_stale_install("cache", &current));
        assert!(!is_stale_install("package-json-bundle-size-lsp", &current));
        assert!(!is_stale_install("other-server-v1.0.0", &current));
    }
}
