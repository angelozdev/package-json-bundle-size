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

fn install_dir_prefix() -> String {
    format!("{SERVER_NAME}-v")
}

/// The directory, relative to the extension work directory, that the release
/// archive of this extension's version is extracted into.
fn install_dir() -> String {
    format!("{}{VERSION}", install_dir_prefix())
}

fn binary_file_name(os: zed::Os) -> String {
    match os {
        zed::Os::Windows => format!("{SERVER_NAME}.exe"),
        zed::Os::Mac | zed::Os::Linux => SERVER_NAME.to_owned(),
    }
}

/// The path of the downloaded server binary, relative to the extension work
/// directory, which Zed resolves when it launches the command.
fn binary_path(os: zed::Os) -> String {
    format!("{}/{}", install_dir(), binary_file_name(os))
}

/// Whether a work directory entry is the install directory of a version other
/// than `current`.
fn is_stale_install(entry: &str, current: &str) -> bool {
    entry.starts_with(&install_dir_prefix()) && entry != current
}

/// Deletes the install directories of other versions from the work directory.
/// Best effort: a leftover directory does not affect the current install, so
/// failures are ignored.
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
        }
    }
}

impl std::error::Error for InstallError {}

/// Returns the path of the server binary in the install directory, downloading
/// the release archive for this platform first when it is not there yet.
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
    let url = download_url(&asset);
    zed::download_file(&url, &install_dir(), file_type)
        .map_err(|message| InstallError::Download { url, message })?;
    if !matches!(os, zed::Os::Windows) {
        zed::make_file_executable(&binary).map_err(|message| InstallError::MakeExecutable {
            path: binary.clone(),
            message,
        })?;
    }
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
        is_stale_install,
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
    fn current_install_and_unrelated_entries_are_kept() {
        let current = install_dir();
        assert!(!is_stale_install(&current, &current));
        assert!(!is_stale_install("cache", &current));
        assert!(!is_stale_install("package-json-bundle-size-lsp", &current));
        assert!(!is_stale_install("other-server-v1.0.0", &current));
    }
}
