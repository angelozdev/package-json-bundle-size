//! Which version a lockfile pins for a dependency of a package.json, and which
//! lockfile that is.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use bundle_size_core::{Locked, LockedVersions, package_query};
use tempfile::TempDir;

fn fixture(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(relative)
}

fn pinned(version: &str) -> Locked {
    Locked::Version(version.to_owned())
}

fn registry_version(locked: Locked) -> Option<String> {
    match locked {
        Locked::Version(version) => Some(version),
        Locked::Local | Locked::Missing => None,
    }
}

fn write(root: &Path, relative: &str, contents: &str) -> PathBuf {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, contents).unwrap();
    path
}

fn npm_lockfile(packages: &[(&str, &str)]) -> String {
    let entries: Vec<String> = packages
        .iter()
        .map(|(key, version)| format!("\"{key}\": {{ \"version\": \"{version}\" }}"))
        .collect();
    format!(
        "{{ \"lockfileVersion\": 3, \"packages\": {{ \"\": {{}}, {} }} }}",
        entries.join(", ")
    )
}

fn load_in(root: &TempDir, package_json: &str) -> Option<LockedVersions> {
    let package_json = root.path().join(package_json);
    LockedVersions::load(&package_json, &[root.path().to_path_buf()]).unwrap()
}

#[test]
fn npm_root_dependency_uses_locked_version() {
    let locked = LockedVersions::load(&fixture("npm/package.json"), &[fixture("npm")])
        .unwrap()
        .unwrap();
    assert_eq!(locked.version_of("lodash", "^4.17.21"), pinned("4.18.1"));
    assert_eq!(locked.version_of("not-there", "^1.0.0"), Locked::Missing);
}

#[test]
fn npm_workspace_package_prefers_its_nested_install_then_hoisted() {
    let foo = LockedVersions::load(&fixture("npm/packages/foo/package.json"), &[fixture("npm")])
        .unwrap()
        .unwrap();
    assert_eq!(foo.version_of("lodash", "^3.10.1"), pinned("3.10.1"));
    let bar = LockedVersions::load(&fixture("npm/packages/bar/package.json"), &[fixture("npm")])
        .unwrap()
        .unwrap();
    assert_eq!(bar.version_of("is-number", "^6.0.0"), pinned("6.0.0"));
    assert_eq!(bar.version_of("foo", "*"), Locked::Local);
}

#[test]
fn lockfile_above_workspace_root_is_ignored() {
    let foo = fixture("npm/packages/foo");
    assert!(
        LockedVersions::load(&foo.join("package.json"), std::slice::from_ref(&foo))
            .unwrap()
            .is_none()
    );
    assert!(
        LockedVersions::load(&foo.join("package.json"), &[])
            .unwrap()
            .is_none()
    );
}

#[test]
fn corrupt_lockfile_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "package-lock.json", "{");
    assert!(
        LockedVersions::load(
            &dir.path().join("package.json"),
            &[dir.path().to_path_buf()]
        )
        .is_err()
    );
}

#[test]
fn lockfile_error_names_the_file_and_the_problem() {
    let dir = tempfile::tempdir().unwrap();
    let lockfile = write(dir.path(), "package-lock.json", "{");
    let error = LockedVersions::load(
        &dir.path().join("package.json"),
        &[dir.path().to_path_buf()],
    )
    .unwrap_err();
    assert_eq!(error.path, lockfile);
    assert!(!error.message.is_empty());
    assert_eq!(
        error.to_string(),
        format!("{}: {}", lockfile.display(), error.message)
    );
}

#[test]
fn deep_workspace_package_falls_back_through_every_ancestor_node_modules() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        &npm_lockfile(&[
            ("node_modules/hoisted", "1.0.0"),
            ("a/node_modules/middle", "2.0.0"),
            ("a/b/node_modules/nested", "3.0.0"),
            ("node_modules/shadowed", "1.0.0"),
            ("a/node_modules/shadowed", "2.0.0"),
            ("a/b/node_modules/shadowed", "3.0.0"),
        ]),
    );
    let locked = load_in(&dir, "a/b/package.json").unwrap();
    let version = |name| locked.version_of(name, "*");
    assert_eq!(version("nested"), pinned("3.0.0"));
    assert_eq!(version("middle"), pinned("2.0.0"));
    assert_eq!(version("hoisted"), pinned("1.0.0"));
    assert_eq!(version("shadowed"), pinned("3.0.0"));
    assert_eq!(version("missing"), Locked::Missing);
}

#[test]
fn root_package_only_looks_in_the_root_node_modules() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        &npm_lockfile(&[
            ("node_modules/hoisted", "1.0.0"),
            ("a/node_modules/nested", "2.0.0"),
        ]),
    );
    let locked = load_in(&dir, "package.json").unwrap();
    assert_eq!(locked.version_of("hoisted", "*"), pinned("1.0.0"));
    assert_eq!(locked.version_of("nested", "*"), Locked::Missing);
}

#[test]
fn npm_alias_is_looked_up_by_its_alias_name() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        r#"{ "lockfileVersion": 3, "packages": {
            "": {},
            "node_modules/left-pad": { "name": "is-odd", "version": "3.0.1" }
        } }"#,
    );
    let locked = load_in(&dir, "package.json").unwrap();
    assert_eq!(
        locked.version_of("left-pad", "npm:is-odd@^3.0.0"),
        pinned("3.0.1")
    );
}

#[test]
fn npm_link_hides_a_hoisted_copy_of_the_same_name() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        r#"{ "lockfileVersion": 3, "packages": {
            "": {},
            "node_modules/shared": { "version": "1.0.0" },
            "a/node_modules/shared": { "resolved": "libs/shared", "link": true, "version": "9.9.9" }
        } }"#,
    );
    let locked = load_in(&dir, "a/package.json").unwrap();
    assert_eq!(locked.version_of("shared", "*"), Locked::Local);
}

#[test]
fn entry_without_a_version_resolves_to_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        r#"{ "lockfileVersion": 3, "packages": { "": {}, "node_modules/odd": {} } }"#,
    );
    let locked = load_in(&dir, "package.json").unwrap();
    assert_eq!(locked.version_of("odd", "*"), Locked::Missing);
}

#[test]
fn lockfile_version_1_without_packages_resolves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        r#"{ "lockfileVersion": 1, "dependencies": { "lodash": { "version": "4.17.21" } } }"#,
    );
    let locked = load_in(&dir, "package.json").unwrap();
    assert_eq!(locked.version_of("lodash", "^4.0.0"), Locked::Missing);
}

#[test]
fn nearest_lockfile_wins_and_its_directory_defines_the_importer() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        &npm_lockfile(&[("node_modules/lodash", "1.0.0")]),
    );
    write(
        dir.path(),
        "a/package-lock.json",
        &npm_lockfile(&[
            ("node_modules/lodash", "2.0.0"),
            ("b/node_modules/lodash", "3.0.0"),
        ]),
    );
    let locked = load_in(&dir, "a/b/package.json").unwrap();
    assert_eq!(locked.version_of("lodash", "*"), pinned("3.0.0"));
}

#[test]
fn lockfile_next_to_a_package_outside_any_workspace_root_is_found() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        &npm_lockfile(&[("node_modules/lodash", "4.18.1")]),
    );
    let locked = LockedVersions::load(&dir.path().join("package.json"), &[])
        .unwrap()
        .unwrap();
    assert_eq!(locked.version_of("lodash", "*"), pinned("4.18.1"));
}

#[test]
fn the_longest_workspace_root_containing_the_package_bounds_the_search() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        &npm_lockfile(&[("node_modules/lodash", "4.18.1")]),
    );
    let package_json = dir.path().join("packages/foo/package.json");
    let outer = dir.path().to_path_buf();
    let inner = dir.path().join("packages/foo");
    let unrelated = dir.path().join("elsewhere");

    let wide = LockedVersions::load(&package_json, &[outer.clone(), unrelated.clone()]).unwrap();
    assert!(wide.is_some());
    let narrow = LockedVersions::load(&package_json, &[unrelated, outer, inner]).unwrap();
    assert!(narrow.is_none());
}

#[test]
fn directory_without_any_lockfile_has_none() {
    let dir = tempfile::tempdir().unwrap();
    assert!(load_in(&dir, "package.json").is_none());
}

#[test]
fn package_lock_with_a_malformed_packages_section_is_an_error() {
    for packages in ["[]", "\"node_modules/odd\"", "{ \"node_modules/odd\": [] }"] {
        let dir = tempfile::tempdir().unwrap();
        let lockfile = write(
            dir.path(),
            "package-lock.json",
            &format!("{{ \"lockfileVersion\": 3, \"packages\": {packages} }}"),
        );
        let error = LockedVersions::load(
            &dir.path().join("package.json"),
            &[dir.path().to_path_buf()],
        )
        .unwrap_err();
        assert_eq!(error.path, lockfile, "{packages}");
    }
}

fn pnpm_lockfile(importer_sections: &str) -> String {
    format!("lockfileVersion: '9.0'\n\nimporters:\n  .:\n{importer_sections}")
}

fn pnpm_version(lockfile: &str, name: &str) -> Locked {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "pnpm-lock.yaml", lockfile);
    load_in(&dir, "package.json").unwrap().version_of(name, "*")
}

#[test]
fn pnpm_versions_per_importer() {
    let root = LockedVersions::load(&fixture("pnpm/package.json"), &[fixture("pnpm")])
        .unwrap()
        .unwrap();
    assert_eq!(root.version_of("lodash", "^4.17.21"), pinned("4.18.1"));
    let foo = LockedVersions::load(
        &fixture("pnpm/packages/foo/package.json"),
        &[fixture("pnpm")],
    )
    .unwrap()
    .unwrap();
    for (name, spec, version) in [
        ("lodash", "^3.10.1", "3.10.1"),
        ("react-dom", "18.2.0", "18.2.0"),
        ("left-pad", "npm:is-odd@^3.0.0", "3.0.1"),
        ("@types/node", "^20.0.0", "20.19.43"),
        ("typescript", "~5.4.0", "5.4.5"),
        ("is-even", "^1.0.0", "1.0.0"),
    ] {
        assert_eq!(foo.version_of(name, spec), pinned(version), "{name}");
    }
    let bar = LockedVersions::load(
        &fixture("pnpm/packages/bar/package.json"),
        &[fixture("pnpm")],
    )
    .unwrap()
    .unwrap();
    assert_eq!(bar.version_of("foo", "workspace:*"), Locked::Local);
    assert_eq!(bar.version_of("is-number", "^6.0.0"), pinned("6.0.0"));
}

#[test]
fn pnpm_importer_without_the_dependency_resolves_nothing() {
    let root = LockedVersions::load(&fixture("pnpm/package.json"), &[fixture("pnpm")])
        .unwrap()
        .unwrap();
    assert_eq!(root.version_of("react", "18.2.0"), Locked::Missing);
    let unlisted = tempfile::tempdir().unwrap();
    write(
        unlisted.path(),
        "pnpm-lock.yaml",
        &pnpm_lockfile(
            "    dependencies:\n      lodash:\n        specifier: ^4.0.0\n        version: 4.18.1\n",
        ),
    );
    let locked = load_in(&unlisted, "packages/unlisted/package.json").unwrap();
    assert_eq!(locked.version_of("lodash", "^4.0.0"), Locked::Missing);
}

#[test]
fn pnpm_looks_in_dependencies_then_dev_then_optional() {
    let lockfile = pnpm_lockfile(
        "    optionalDependencies:\n      a:\n        specifier: '*'\n        version: 3.0.0\n      b:\n        specifier: '*'\n        version: 3.0.0\n      c:\n        specifier: '*'\n        version: 3.0.0\n    devDependencies:\n      a:\n        specifier: '*'\n        version: 2.0.0\n      b:\n        specifier: '*'\n        version: 2.0.0\n    dependencies:\n      a:\n        specifier: '*'\n        version: 1.0.0\n",
    );
    assert_eq!(pnpm_version(&lockfile, "a"), pinned("1.0.0"));
    assert_eq!(pnpm_version(&lockfile, "b"), pinned("2.0.0"));
    assert_eq!(pnpm_version(&lockfile, "c"), pinned("3.0.0"));
    assert_eq!(pnpm_version(&lockfile, "d"), Locked::Missing);
}

#[test]
fn pnpm_version_drops_the_peer_suffix_and_the_alias_target() {
    let version = |locked: &str| {
        pnpm_version(
            &pnpm_lockfile(&format!(
                "    dependencies:\n      dep:\n        specifier: '*'\n        version: '{locked}'\n"
            )),
            "dep",
        )
    };
    assert_eq!(version("18.2.0(react@18.2.0)"), pinned("18.2.0"));
    assert_eq!(version("is-odd@3.0.1"), pinned("3.0.1"));
    assert_eq!(version("@scope/real@1.2.3"), pinned("1.2.3"));
    assert_eq!(
        version("@scope/real@1.2.3(react@18.2.0)(@types/react@18.0.0)"),
        pinned("1.2.3")
    );
    assert_eq!(version("1.0.0-beta.1"), pinned("1.0.0-beta.1"));
}

#[test]
fn pnpm_link_and_file_versions_are_local() {
    for locked in [
        "link:../foo",
        "file:../foo.tgz",
        "link:../foo(react@18.2.0)",
    ] {
        let lockfile = pnpm_lockfile(&format!(
            "    dependencies:\n      dep:\n        specifier: '*'\n        version: {locked}\n"
        ));
        assert_eq!(pnpm_version(&lockfile, "dep"), Locked::Local, "{locked}");
    }
}

#[test]
fn pnpm_link_in_dependencies_hides_the_same_name_further_down() {
    let lockfile = pnpm_lockfile(
        "    dependencies:\n      dep:\n        specifier: workspace:*\n        version: link:../dep\n    devDependencies:\n      dep:\n        specifier: '*'\n        version: 1.0.0\n",
    );
    assert_eq!(pnpm_version(&lockfile, "dep"), Locked::Local);
}

#[test]
fn pnpm_single_project_lockfile_without_importers_serves_the_root() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '6.0'\n\ndependencies:\n  lodash:\n    specifier: ^4.17.21\n    version: 4.17.21\n\ndevDependencies:\n  typescript:\n    specifier: ~5.4.0\n    version: 5.4.5\n\npackages:\n\n  /lodash@4.17.21:\n    resolution: {integrity: sha512-x}\n    dev: false\n",
    );
    let root = load_in(&dir, "package.json").unwrap();
    assert_eq!(root.version_of("lodash", "*"), pinned("4.17.21"));
    assert_eq!(root.version_of("typescript", "*"), pinned("5.4.5"));
    let nested = load_in(&dir, "packages/foo/package.json").unwrap();
    assert_eq!(nested.version_of("lodash", "*"), Locked::Missing);
}

#[test]
fn pnpm_lockfile_without_dependency_sections_resolves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "pnpm-lock.yaml", "lockfileVersion: '9.0'\n");
    let locked = load_in(&dir, "package.json").unwrap();
    assert_eq!(locked.version_of("lodash", "*"), Locked::Missing);
}

#[test]
fn corrupt_pnpm_lockfile_is_an_error_naming_the_file() {
    for contents in ["importers: [", "importers:\n  .:\n    dependencies: 3\n"] {
        let dir = tempfile::tempdir().unwrap();
        let lockfile = write(dir.path(), "pnpm-lock.yaml", contents);
        let error = LockedVersions::load(
            &dir.path().join("package.json"),
            &[dir.path().to_path_buf()],
        )
        .unwrap_err();
        assert_eq!(error.path, lockfile, "{contents}");
        assert!(!error.message.is_empty(), "{contents}");
        assert!(!error.message.contains('\n'), "{}", error.message);
    }
}

#[test]
fn package_lock_wins_over_pnpm_lock_in_the_same_directory() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        &npm_lockfile(&[("node_modules/lodash", "1.0.0")]),
    );
    write(
        dir.path(),
        "pnpm-lock.yaml",
        &pnpm_lockfile(
            "    dependencies:\n      lodash:\n        specifier: '*'\n        version: 2.0.0\n",
        ),
    );
    let locked = load_in(&dir, "package.json").unwrap();
    assert_eq!(locked.version_of("lodash", "*"), pinned("1.0.0"));
}

#[test]
fn pnpm_lock_in_a_nearer_directory_wins_over_package_lock_above() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        &npm_lockfile(&[("node_modules/lodash", "1.0.0")]),
    );
    write(
        dir.path(),
        "a/pnpm-lock.yaml",
        &pnpm_lockfile(
            "    dependencies:\n      lodash:\n        specifier: '*'\n        version: 2.0.0\n",
        ),
    );
    let locked = load_in(&dir, "a/package.json").unwrap();
    assert_eq!(locked.version_of("lodash", "*"), pinned("2.0.0"));
}

#[test]
fn large_pnpm_lockfile_is_read() {
    let importers = pnpm_lockfile(
        "    dependencies:\n      target:\n        specifier: '*'\n        version: 1.2.3\n",
    );
    let mut lockfile = format!("{importers}\npackages:\n");
    for index in 0..30_000 {
        write!(
            lockfile,
            "\n  pkg-{index}@1.0.0:\n    resolution: {{integrity: sha512-x}}\n    engines: {{node: '>=14'}}\n"
        )
        .unwrap();
    }
    assert_eq!(pnpm_version(&lockfile, "target"), pinned("1.2.3"));
}

#[test]
fn yarn_v1_and_berry_versions() {
    for dir in ["yarn-v1", "yarn-berry"] {
        let roots = [fixture(dir)];
        let root = LockedVersions::load(&fixture(&format!("{dir}/package.json")), &roots)
            .unwrap()
            .unwrap();
        assert_eq!(
            root.version_of("lodash", "^4.17.21"),
            pinned("4.18.1"),
            "{dir}"
        );
        let foo = LockedVersions::load(
            &fixture(&format!("{dir}/packages/foo/package.json")),
            &roots,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            foo.version_of("lodash", "^3.10.1"),
            pinned("3.10.1"),
            "{dir}"
        );
        assert_eq!(
            foo.version_of("left-pad", "npm:is-odd@^3.0.0"),
            pinned("3.0.1"),
            "{dir}"
        );
        assert_eq!(
            foo.version_of("react-dom", "18.2.0"),
            pinned("18.2.0"),
            "{dir}"
        );
    }
}

#[test]
fn yarn_versions_do_not_depend_on_the_importer() {
    for dir in ["yarn-v1", "yarn-berry"] {
        let roots = [fixture(dir)];
        let bar = LockedVersions::load(
            &fixture(&format!("{dir}/packages/bar/package.json")),
            &roots,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            bar.version_of("is-number", "^6.0.0"),
            pinned("6.0.0"),
            "{dir}"
        );
        assert_eq!(
            bar.version_of("lodash", "^4.17.0"),
            pinned("4.18.1"),
            "{dir}"
        );
        let foo = LockedVersions::load(
            &fixture(&format!("{dir}/packages/foo/package.json")),
            &roots,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            foo.version_of("@types/node", "^20.0.0"),
            pinned("20.19.43"),
            "{dir}"
        );
    }
}

#[test]
fn yarn_needs_a_descriptor_for_the_exact_name_and_spec() {
    for dir in ["yarn-v1", "yarn-berry"] {
        let roots = [fixture(dir)];
        let root = LockedVersions::load(&fixture(&format!("{dir}/package.json")), &roots)
            .unwrap()
            .unwrap();
        assert_eq!(
            root.version_of("lodash", "^4.0.0"),
            Locked::Missing,
            "{dir}"
        );
        assert_eq!(root.version_of("lodash", "^4.17"), Locked::Missing, "{dir}");
        assert_eq!(
            root.version_of("is-even", "^1.0.0"),
            Locked::Missing,
            "{dir}"
        );
        assert_eq!(
            root.version_of("react", "^18.2.0"),
            Locked::Missing,
            "{dir}"
        );
        assert_eq!(
            root.version_of("is-number", "^3.10.1"),
            Locked::Missing,
            "{dir}"
        );
    }
}

#[test]
fn yarn_berry_workspace_dependency_is_local() {
    let roots = [fixture("yarn-berry")];
    let bar = LockedVersions::load(&fixture("yarn-berry/packages/bar/package.json"), &roots)
        .unwrap()
        .unwrap();
    assert_eq!(bar.version_of("foo", "workspace:*"), Locked::Local);
}

fn yarn_v1_lockfile(entries: &str) -> String {
    format!(
        "# THIS IS AN AUTOGENERATED FILE. DO NOT EDIT THIS FILE DIRECTLY.\n# yarn lockfile v1\n\n\n{entries}"
    )
}

fn yarn_berry_lockfile(entries: &str) -> String {
    format!(
        "# This file is generated by running \"yarn install\" inside your project.\n# Manual changes might be lost - proceed with caution!\n\n__metadata:\n  version: 8\n  cacheKey: 10c0\n\n{entries}"
    )
}

fn yarn_version(lockfile: &str, name: &str, spec: &str) -> Locked {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "yarn.lock", lockfile);
    load_in(&dir, "package.json")
        .unwrap()
        .version_of(name, spec)
}

#[test]
fn yarn_berry_scoped_alias_resolves_by_the_alias_name() {
    let lockfile = yarn_berry_lockfile(
        "\"@scope/alias@npm:@scope/real@^1.0.0\":\n  version: 1.2.3\n  resolution: \"@scope/real@npm:1.2.3\"\n  languageName: node\n  linkType: hard\n",
    );
    assert_eq!(
        yarn_version(&lockfile, "@scope/alias", "npm:@scope/real@^1.0.0"),
        pinned("1.2.3")
    );
}

#[test]
fn yarn_link_and_file_dependencies_are_local() {
    let lockfile = yarn_v1_lockfile(
        "\"dep@link:../dep\":\n  version \"1.0.0\"\n\n\"dep@file:../dep\":\n  version \"1.0.0\"\n",
    );
    for spec in ["link:../dep", "file:../dep"] {
        assert_eq!(
            yarn_version(&lockfile, "dep", spec),
            Locked::Local,
            "{spec}"
        );
    }
}

#[test]
fn yarn_lockfile_without_entries_resolves_nothing() {
    for lockfile in [
        "# THIS IS AN AUTOGENERATED FILE. DO NOT EDIT THIS FILE DIRECTLY.\n# yarn lockfile v1\n\n\n",
        "# This file is generated by running \"yarn install\" inside your project.\n# Manual changes might be lost - proceed with caution!\n\n__metadata:\n  version: 8\n  cacheKey: 10c0\n",
    ] {
        assert_eq!(
            yarn_version(lockfile, "lodash", "^4.0.0"),
            Locked::Missing,
            "{lockfile}"
        );
    }
}

#[test]
fn corrupt_yarn_lockfile_is_an_error_naming_the_file() {
    for contents in [
        "# yarn lockfile v1\n\n\nlodash@^4.0.0:\n  resolved \"x\"\n",
        "not a lockfile",
        "{\"lockfileVersion\": 3}",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let lockfile = write(dir.path(), "yarn.lock", contents);
        let error = LockedVersions::load(
            &dir.path().join("package.json"),
            &[dir.path().to_path_buf()],
        )
        .unwrap_err();
        assert_eq!(error.path, lockfile, "{contents}");
        assert!(!error.message.is_empty(), "{contents}");
        assert!(!error.message.contains('\n'), "{}", error.message);
    }
}

#[test]
fn pnpm_lock_wins_over_yarn_lock_in_the_same_directory() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "pnpm-lock.yaml",
        &pnpm_lockfile(
            "    dependencies:\n      lodash:\n        specifier: '*'\n        version: 2.0.0\n",
        ),
    );
    write(
        dir.path(),
        "yarn.lock",
        &yarn_v1_lockfile("lodash@*:\n  version \"1.0.0\"\n"),
    );
    let locked = load_in(&dir, "package.json").unwrap();
    assert_eq!(locked.version_of("lodash", "*"), pinned("2.0.0"));
}

#[test]
fn yarn_lock_in_a_nearer_directory_wins_over_package_lock_above() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        &npm_lockfile(&[("node_modules/lodash", "1.0.0")]),
    );
    write(
        dir.path(),
        "a/yarn.lock",
        &yarn_v1_lockfile("lodash@*:\n  version \"2.0.0\"\n"),
    );
    let locked = load_in(&dir, "a/b/package.json").unwrap();
    assert_eq!(locked.version_of("lodash", "*"), pinned("2.0.0"));
}

#[test]
fn pnpm_v5_single_project_lockfile_resolves_plain_versions() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: 5.4\n\nspecifiers:\n  lodash: ^4.17.0\n  typescript: ~5.4.0\n\ndependencies:\n  lodash: 4.17.21\n\ndevDependencies:\n  typescript: 5.4.5\n\npackages:\n\n  /lodash/4.17.21:\n    resolution: {integrity: sha512-x}\n    dev: false\n",
    );
    let root = load_in(&dir, "package.json").unwrap();
    assert_eq!(root.version_of("lodash", "^4.17.0"), pinned("4.17.21"));
    assert_eq!(root.version_of("typescript", "~5.4.0"), pinned("5.4.5"));
}

#[test]
fn pnpm_v5_importers_resolve_per_importer() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: 5.4\n\nimporters:\n\n  .:\n    specifiers:\n      lodash: ^4.17.21\n    dependencies:\n      lodash: 4.17.21\n\n  packages/foo:\n    specifiers:\n      bar: workspace:*\n      lodash: ^3.10.1\n      typescript: ~5.4.0\n    dependencies:\n      bar: link:../bar\n      lodash: 3.10.1\n    devDependencies:\n      typescript: 5.4.5\n\npackages:\n\n  /lodash/4.17.21:\n    resolution: {integrity: sha512-x}\n    dev: false\n",
    );
    let root = load_in(&dir, "package.json").unwrap();
    assert_eq!(root.version_of("lodash", "^4.17.21"), pinned("4.17.21"));
    assert_eq!(root.version_of("typescript", "~5.4.0"), Locked::Missing);
    let foo = load_in(&dir, "packages/foo/package.json").unwrap();
    assert_eq!(foo.version_of("lodash", "^3.10.1"), pinned("3.10.1"));
    assert_eq!(foo.version_of("typescript", "~5.4.0"), pinned("5.4.5"));
    assert_eq!(foo.version_of("bar", "workspace:*"), Locked::Local);
}

fn pnpm_v5_lockfile(dependencies: &[(&str, &str)]) -> String {
    let mut lockfile = String::from("lockfileVersion: 5.4\n\nimporters:\n  .:\n    specifiers:\n");
    for (name, _) in dependencies {
        writeln!(lockfile, "      '{name}': '*'").unwrap();
    }
    lockfile.push_str("    dependencies:\n");
    for (name, locked) in dependencies {
        writeln!(lockfile, "      '{name}': '{locked}'").unwrap();
    }
    lockfile
}

#[test]
fn pnpm_v5_plain_version_drops_the_peer_suffix_and_the_path() {
    let version = |locked: &str| pnpm_version(&pnpm_v5_lockfile(&[("dep", locked)]), "dep");
    assert_eq!(version("4.17.21"), pinned("4.17.21"));
    assert_eq!(version("1.0.0-beta.1"), pinned("1.0.0-beta.1"));
    assert_eq!(version("18.2.0_react@18.2.0"), pinned("18.2.0"));
    assert_eq!(version("7.22.0_@babel+core@7.22.5"), pinned("7.22.0"));
    assert_eq!(version("1.0.0_peer@9.9.9+other@8.8.8"), pinned("1.0.0"));
    assert_eq!(version("1.0.0-beta.1_peer@9.9.9"), pinned("1.0.0-beta.1"));
    assert_eq!(version("/is-odd/3.0.1"), pinned("3.0.1"));
    assert_eq!(version("/@scope/real/1.2.3"), pinned("1.2.3"));
    assert_eq!(version("/@scope/real/1.2.3_react@18.2.0"), pinned("1.2.3"));
    assert_eq!(version("/real_name/1.2.3"), pinned("1.2.3"));
    assert_eq!(
        version("/@scope/real_name/1.2.3_peer@1.0.0"),
        pinned("1.2.3")
    );
    assert_eq!(version("link:../foo"), Locked::Local);
    assert_eq!(version("link:../foo_bar"), Locked::Local);
    assert_eq!(version("file:../foo.tgz"), Locked::Local);
}

#[test]
fn pnpm_v5_dependencies_are_queried_at_their_installed_version() {
    let dependencies = [
        ("@babel/preset-env", "^7.22.0", "7.22.0_@babel+core@7.22.5"),
        ("wild", "*", "1.0.0_peer@9.9.9"),
        ("tagged", "latest", "2.0.0_peer@9.9.9+other@8.8.8"),
        ("lib", "^3.0.0", "3.0.0_@babel+core@7.0.0"),
        ("left-pad", "npm:is-odd@^3.0.0", "/is-odd/3.0.1"),
    ];
    let lockfile = pnpm_v5_lockfile(
        &dependencies
            .iter()
            .map(|&(name, _, locked)| (name, locked))
            .collect::<Vec<_>>(),
    );
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "pnpm-lock.yaml", &lockfile);
    let locked = load_in(&dir, "package.json").unwrap();
    let queries: Vec<String> = dependencies
        .iter()
        .map(|&(name, spec, _)| {
            package_query(
                name,
                spec,
                registry_version(locked.version_of(name, spec)).as_deref(),
            )
            .unwrap()
            .to_string()
        })
        .collect();
    assert_eq!(
        queries,
        [
            "@babel/preset-env@7.22.0",
            "wild@1.0.0",
            "tagged@2.0.0",
            "lib@3.0.0",
            "is-odd@3.0.1"
        ]
    );
}

#[test]
fn pnpm_map_entries_keep_the_v6_normalization() {
    let version = |locked: &str| {
        pnpm_version(
            &pnpm_lockfile(&format!(
                "    dependencies:\n      dep:\n        specifier: '*'\n        version: '{locked}'\n"
            )),
            "dep",
        )
    };
    assert_eq!(version("18.2.0(react@18.2.0)"), pinned("18.2.0"));
    assert_eq!(version("@scope/real@1.2.3"), pinned("1.2.3"));
    assert_eq!(version("@scope/real_name@1.2.3"), pinned("1.2.3"));
}

#[test]
fn pnpm_accepts_both_entry_shapes_in_one_lockfile() {
    let lockfile = pnpm_lockfile(
        "    dependencies:\n      plain: 1.0.0\n      detailed:\n        specifier: '*'\n        version: 2.0.0\n",
    );
    assert_eq!(pnpm_version(&lockfile, "plain"), pinned("1.0.0"));
    assert_eq!(pnpm_version(&lockfile, "detailed"), pinned("2.0.0"));
}

#[test]
fn pnpm_entry_that_is_neither_a_version_nor_a_map_is_an_error() {
    for entry in ["[1, 2]", "[]"] {
        let dir = tempfile::tempdir().unwrap();
        let lockfile = write(
            dir.path(),
            "pnpm-lock.yaml",
            &pnpm_lockfile(&format!("    dependencies:\n      dep: {entry}\n")),
        );
        let error = LockedVersions::load(
            &dir.path().join("package.json"),
            &[dir.path().to_path_buf()],
        )
        .unwrap_err();
        assert_eq!(error.path, lockfile, "{entry}");
        assert!(!error.message.contains('\n'), "{}", error.message);
    }
}

fn workspace_sibling_dependency(fixture_dir: &str, spec: &str) -> Locked {
    let roots = [fixture(fixture_dir)];
    LockedVersions::load(
        &fixture(&format!("{fixture_dir}/packages/bar/package.json")),
        &roots,
    )
    .unwrap()
    .unwrap()
    .version_of("foo", spec)
}

#[test]
fn npm_workspace_sibling_with_a_registry_range_is_local() {
    for spec in ["*", "^1.0.0"] {
        assert_eq!(
            workspace_sibling_dependency("npm", spec),
            Locked::Local,
            "{spec}"
        );
    }
}

#[test]
fn pnpm_workspace_sibling_with_a_registry_range_is_local() {
    for spec in ["*", "^1.0.0"] {
        assert_eq!(
            workspace_sibling_dependency("pnpm", spec),
            Locked::Local,
            "{spec}"
        );
    }
}

#[test]
fn yarn_berry_workspace_sibling_with_a_registry_range_is_local() {
    for spec in ["*", "^1.0.0"] {
        assert_eq!(
            workspace_sibling_dependency("yarn-berry", spec),
            Locked::Local,
            "{spec}"
        );
    }
}

#[test]
fn yarn_v1_does_not_list_workspace_packages_so_a_sibling_is_missing() {
    for spec in ["*", "^1.0.0"] {
        assert_eq!(
            workspace_sibling_dependency("yarn-v1", spec),
            Locked::Missing,
            "{spec}"
        );
    }
}

#[test]
fn yarn_berry_descriptor_of_a_workspace_is_local_whatever_its_range() {
    let lockfile = yarn_berry_lockfile(
        "\"foo@^1.0.0, foo@workspace:packages/foo\":\n  version: 0.0.0-use.local\n  resolution: \"foo@workspace:packages/foo\"\n  languageName: unknown\n  linkType: soft\n",
    );
    assert_eq!(yarn_version(&lockfile, "foo", "^1.0.0"), Locked::Local);
    assert_eq!(yarn_version(&lockfile, "foo", "npm:^1.0.0"), Locked::Local);
}

#[test]
fn yarn_berry_entry_with_the_local_placeholder_version_is_local() {
    let lockfile = yarn_berry_lockfile(
        "\"dep@npm:^1.0.0\":\n  version: 0.0.0-use.local\n  resolution: \"dep@portal:../dep::locator=root%40workspace%3A.\"\n  languageName: node\n  linkType: soft\n",
    );
    assert_eq!(yarn_version(&lockfile, "dep", "^1.0.0"), Locked::Local);
}

#[test]
fn yarn_berry_registry_range_of_a_name_that_is_also_a_workspace_keeps_its_version() {
    let lockfile = yarn_berry_lockfile(
        "\"foo@npm:^2.0.0\":\n  version: 2.1.0\n  resolution: \"foo@npm:2.1.0\"\n  languageName: node\n  linkType: hard\n\n\"foo@workspace:packages/foo\":\n  version: 0.0.0-use.local\n  resolution: \"foo@workspace:packages/foo\"\n  languageName: unknown\n  linkType: soft\n",
    );
    assert_eq!(yarn_version(&lockfile, "foo", "^2.0.0"), pinned("2.1.0"));
    assert_eq!(yarn_version(&lockfile, "foo", "^1.0.0"), Locked::Local);
    assert_eq!(yarn_version(&lockfile, "other", "^1.0.0"), Locked::Missing);
}

#[test]
fn npm_link_hides_the_registry_range_of_a_workspace_dependency() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "package-lock.json",
        r#"{ "lockfileVersion": 3, "packages": {
            "": {},
            "node_modules/foo": { "resolved": "packages/foo", "link": true }
        } }"#,
    );
    let locked = load_in(&dir, "package.json").unwrap();
    assert_eq!(locked.version_of("foo", "^1.0.0"), Locked::Local);
    assert_eq!(locked.version_of("bar", "^1.0.0"), Locked::Missing);
}
