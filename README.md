# Package.json Bundle Size

Bundlephobia sizes, inline in `package.json`.

A [Zed](https://zed.dev) extension that shows the minified + gzipped size of each dependency as an inlay hint at the end of its line, so you see what a dependency costs without leaving the editor.

<!-- SCREENSHOT PLACEHOLDER: replace this line with a screenshot of the hints in a package.json, for example ![Bundle size hints next to each dependency](docs/screenshot.png) -->

## Requires inlay hints enabled

The sizes are inlay hints, and Zed has them turned off by default. Nothing appears until you enable them in `settings.json`:

```json
{
  "inlay_hints": {
    "enabled": true,
    "show_other_hints": true
  }
}
```

`show_other_hints` is on by default; the sizes are hints of that kind, so do not turn it off.

To enable inlay hints only for JSON files:

```json
{
  "languages": {
    "JSON": {
      "inlay_hints": {
        "enabled": true
      }
    }
  }
}
```

## What it shows

Each entry of `dependencies`, `devDependencies`, `peerDependencies` and `optionalDependencies` gets a hint right after its version, or after the comma that follows it on the same line:

```
"lodash": "^4.17.21", 25.2 kB
```

The hint is the **min+gzip** size, the number bundlephobia.com shows, with the same units and rounding (`312 B`, `25.2 kB`, `1.1 MB`).

The server only handles files named exactly `package.json`; every other JSON file is ignored, with no network requests.

Hints are computed when `package.json` is opened and when it is saved. A dependency whose version you have edited has no hint until you save. The hints for the part of the file you can see appear once their sizes are known, which on the first fetch can take up to 10 seconds; a size that takes longer appears on the next edit, save or reopen. The server asks Zed to refresh its hints once after each save, and never as individual sizes arrive, because Zed re-requests only the visible part of the file on a refresh and would leave the rest without hints until the next edit. For the same reason, after `editor: restart language server` with a `package.json` already open, parts of the file may stay without hints: make any edit (typing and deleting a space is enough) or close and reopen the file.

If a size cannot be fetched (the package or version is unknown to bundlephobia, the network is down, bundlephobia is limiting requests), no hint is shown and no error appears in the editor. The reason is written to the server log: run `dev: open language server logs` in Zed and pick `package-json-bundle-size-lsp`. A package that bundlephobia has no size for is not asked again until the server restarts. When bundlephobia is limiting requests, the server waits as long as it asks and tries again on its own, up to three attempts per package. Other failures are retried the next time you open or save the file.

### Which version is measured

1. **The version in your lockfile.** The server looks for a lockfile next to the `package.json`, then in each parent directory up to the root of the Zed worktree, and never above it. In a directory with several lockfiles, `package-lock.json` wins over `pnpm-lock.yaml`, which wins over `yarn.lock`. Supported formats:
   - `package-lock.json` (`lockfileVersion` 2 and 3; version 1 does not list installed packages, so it resolves nothing),
   - `pnpm-lock.yaml` (lockfile versions 5, 6 and 9, including workspaces),
   - `yarn.lock` (classic and Berry).

   The locked version is used only if it satisfies the range written in `package.json` (a dist-tag such as `latest` accepts any locked version), so a lockfile that is out of date with your edits is ignored for that dependency.
2. **Otherwise, the lowest version the range allows.** `^4.17.21` is measured as `4.17.21`, `>=2 <3` as `2.0.0`. Without a lockfile, the hint is therefore the floor of what you may get, not necessarily what is installed.
3. **Otherwise, the latest version.** This applies to `*`, an empty range, dist-tags such as `latest` or `next` (they are measured as the latest release, not as the version the tag points to), and anything that is not a valid range.

An `npm:` alias (`"left-pad": "npm:is-odd@^3.0.0"`) is measured as the real package.

A lockfile that cannot be read is noted in the server log and the ranges are used instead.

### What is skipped

Dependencies that do not point at the npm registry get no hint and no request: `workspace:`, `file:`, `link:` and any other `scheme:` specifier except the `npm:` alias, git URLs and `github:`-style shorthands, `user/repo` shorthands, URLs and local paths, and `.tgz`, `.tar.gz` and `.tar` archives. Entries whose value is not a string are ignored, and so is any section other than the four above.

A dependency that your lockfile records as a local link is skipped too, even when `package.json` gives it an ordinary registry range such as `"*"` or `"^1.0.0"`, as npm and yarn workspaces allow for a sibling workspace package. That covers `link: true` entries in `package-lock.json`, `link:` and `file:` versions in `pnpm-lock.yaml`, and workspace entries in a yarn Berry `yarn.lock`. Spotting these links needs a lockfile that records them: without one, or with a classic (v1) `yarn.lock`, which does not list workspace packages, a sibling workspace package referenced with a registry range is measured like any published package of that name.

## Network use and cache

Sizes come from the bundlephobia.com API (`/api/size`). The server sends at most 4 requests at a time and at most 100 per 5 minutes. If bundlephobia answers `429`, or `503` with a `Retry-After` header in seconds, new requests wait for the time it asks (one minute for a `429` without the header), and the package that got that answer is asked again once the wait is over, up to three attempts in all.

Zed starts a separate server for each worktree, and each one has its own request budget and its own in-memory cache. Bundlephobia limits requests per IP address, so several worktrees opened at once can together go over the limits above. The disk cache below is shared by the servers that use the same cache directory, so a version measured by one is not requested again by the others.

Results are cached:

- **In memory**, for the length of the session.
- **On disk**, permanently, for exact versions: a published npm version never changes, so its size is kept for good and a size read from disk uses none of the request budget. One small file per package and version is written to a `sizes-v1` folder, for example `lodash@4.17.21.json`. Deleting that folder is the way to clear the cache. Queries for the latest version can change, so they are not stored on disk and are asked again in each session.

When the extension starts the server, the cache lives inside the extension's work directory in Zed, for example `~/Library/Application Support/Zed/extensions/work/package-json-bundle-size-lsp/cache` on macOS. When the server is started some other way, it uses a `package-json-bundle-size-lsp` folder in the system cache directory (`~/Library/Caches` on macOS, `$XDG_CACHE_HOME` or `~/.cache` on Linux, `%LOCALAPPDATA%` on Windows).

## Privacy

To measure a dependency, the server sends its **name and version** to `bundlephobia.com`, as in `https://bundlephobia.com/api/size?package=lodash@4.17.21`. This includes the names of private and scoped packages, and of workspace packages that the server cannot tell are local (see "What is skipped"), for example a sibling referenced with an ordinary range such as `"*"` in a project with a classic `yarn.lock` or no lockfile: bundlephobia cannot measure them, but the name still leaves your machine. Nothing else from your project is sent: no file contents, no file paths, no lockfile data. Dependencies that are skipped (see above) are never sent. The requests identify themselves with the user agent `package-json-bundle-size-lsp/<version>`.

The only other network request is the one-time download of the server from GitHub Releases, when it is not already on your `PATH`. Keep all of this in mind for projects whose private package names are confidential.

## Installing the server

The extension needs the `package-json-bundle-size-lsp` language server, and finds it in this order:

1. A `package-json-bundle-size-lsp` executable on your `PATH`.
2. Otherwise, it downloads the release that matches its own version from this repository's GitHub Releases into the extension's work directory. Prebuilt servers exist for macOS (Apple silicon and Intel), Linux (x86_64 and aarch64) and Windows (x86_64). On any other platform the extension asks you to install the server and put it on your `PATH`.

### Using your own binary

To run a binary of your choice, for example one built from a checkout with `cargo install --path crates/server --locked`, point Zed at it in `settings.json`:

```json
{
  "lsp": {
    "package-json-bundle-size-lsp": {
      "binary": {
        "path": "/path/to/package-json-bundle-size-lsp"
      }
    }
  }
}
```

With `binary.path` set, Zed starts that binary directly: the extension downloads nothing and does not pass the cache location, so the server uses the system cache directory described above. Add `"arguments"` to the same `binary` object to pass the server options:

- `--cache-dir <dir>`: where sizes are cached on disk.
- `--api-url <url>`: base URL of the bundlephobia API, `https://bundlephobia.com` by default.
- `--hint-wait-ms <ms>`: how long a request for hints waits for sizes that are still being fetched, and how long the refresh after a save waits for the saved file's sizes, before answering with the sizes known by then. 10000 (10 seconds) by default.

## Development

The repository is a Cargo workspace plus a separate extension crate:

- `crates/core`: reading `package.json` and lockfiles, choosing the version to measure, formatting sizes.
- `crates/server`: the `package-json-bundle-size-lsp` language server.
- `extension`: the Zed extension, compiled to WebAssembly by Zed. It is not part of the workspace.

The server needs Rust 1.89 or newer and the extension needs 1.90 or newer.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
(cd extension && cargo test)
```

To try your changes in Zed, install the server and the extension as a dev extension:

1. `cargo install --path crates/server --locked` puts the server on your `PATH`.
2. In Zed, run `zed: install dev extension` and select the `extension` directory. Zed builds it for `wasm32-wasip2` (installed automatically when Rust comes from rustup).
3. Open a `package.json` with inlay hints enabled. If nothing appears, check `dev: open language server logs`.

Maintainers: the release steps are in [docs/PUBLISHING.md](docs/PUBLISHING.md).

## License

[MIT](LICENSE)
