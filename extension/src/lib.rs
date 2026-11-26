//! Zed extension that launches the `package-json-bundle-size-lsp` language
//! server for JSON files.

use zed_extension_api as zed;

const SERVER_NAME: &str = "package-json-bundle-size-lsp";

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
        Ok(zed::Command {
            command: path,
            args: vec![],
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
    #[test]
    fn manifest_version_matches_crate_version() {
        let manifest: toml::Table = include_str!("../extension.toml").parse().unwrap();
        assert_eq!(
            manifest["version"].as_str(),
            Some(env!("CARGO_PKG_VERSION"))
        );
    }
}
