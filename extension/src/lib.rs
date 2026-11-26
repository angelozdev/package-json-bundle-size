//! Zed extension that launches the `package-json-bundle-size-lsp` language
//! server for JSON files.

use zed_extension_api as zed;

const SERVER_NAME: &str = "package-json-bundle-size-lsp";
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

struct BundleSizeExtension;

impl zed::Extension for BundleSizeExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &zed::LanguageServerId,
        worktree: &zed::Worktree,
    ) -> zed::Result<zed::Command> {
        let path = worktree
            .which(SERVER_NAME)
            .ok_or_else(|| format!("{SERVER_NAME} not found in PATH"))?;
        let work_dir = std::env::current_dir()
            .map_err(|err| format!("cannot find the extension work directory: {err}"))?;
        Ok(zed::Command {
            command: path,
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
    use super::cache_dir_arg;

    #[test]
    fn cache_dir_arg_handles_wasi_windows_paths() {
        assert_eq!(cache_dir_arg("/Users/a/work"), "/Users/a/work/cache");
        assert_eq!(cache_dir_arg("/C:/Users/a/work"), "C:/Users/a/work/cache");
    }

    #[test]
    fn manifest_version_matches_crate_version() {
        let manifest: toml::Table = include_str!("../extension.toml").parse().unwrap();
        assert_eq!(
            manifest["version"].as_str(),
            Some(env!("CARGO_PKG_VERSION"))
        );
    }
}
