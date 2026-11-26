//! Which package and version a dependency specifier asks bundlephobia for.

use bundle_size_core::{PackageQuery, package_query};

#[test]
fn range_resolves_to_its_minimum_version() {
    let q = |spec| package_query("lodash", spec, None).unwrap().version;
    assert_eq!(q("^4.17.21").as_deref(), Some("4.17.21"));
    assert_eq!(q("~1.2").as_deref(), Some("1.2.0"));
    assert_eq!(q(">=1.2.3 <2").as_deref(), Some("1.2.3"));
    assert_eq!(q("1.2.3 || 2.x").as_deref(), Some("1.2.3"));
}

#[test]
fn query_displays_as_api_parameter() {
    let q = PackageQuery {
        name: "@babel/core".into(),
        version: Some("7.24.0".into()),
    };
    assert_eq!(q.to_string(), "@babel/core@7.24.0");
    assert_eq!(
        PackageQuery {
            name: "react".into(),
            version: None
        }
        .to_string(),
        "react"
    );
}

#[test]
fn non_registry_specifiers_are_skipped() {
    for spec in [
        "workspace:*",
        "workspace:^1.0.0",
        "file:../x",
        "link:../y",
        "portal:../z",
        "github:user/repo",
        "user/repo",
        "user/repo#v1",
        "git+https://github.com/u/r.git",
        "git://github.com/u/r.git",
        "https://example.com/x.tgz",
        "./local.tgz",
        "x.tar.gz",
    ] {
        assert_eq!(package_query("dep", spec, None), None, "{spec}");
    }
}

#[test]
fn alias_measures_the_real_package() {
    assert_eq!(
        package_query("left-pad", "npm:is-odd@^3.0.0", None),
        Some(PackageQuery {
            name: "is-odd".into(),
            version: Some("3.0.0".into())
        })
    );
    assert_eq!(
        package_query("x", "npm:@scope/real@^1.2.0", None),
        Some(PackageQuery {
            name: "@scope/real".into(),
            version: Some("1.2.0".into())
        })
    );
    assert_eq!(
        package_query("x", "npm:real", None),
        Some(PackageQuery {
            name: "real".into(),
            version: None
        })
    );
}

#[test]
fn scoped_alias_without_a_version_queries_latest() {
    assert_eq!(
        package_query("x", "npm:@scope/real", None),
        Some(PackageQuery {
            name: "@scope/real".into(),
            version: None
        })
    );
}

#[test]
fn alias_with_a_dist_tag_queries_latest() {
    assert_eq!(
        package_query("x", "npm:foo@latest", None),
        Some(PackageQuery {
            name: "foo".into(),
            version: None
        })
    );
}

#[test]
fn alias_uses_the_locked_version_over_its_range() {
    assert_eq!(
        package_query("x", "npm:foo@^1.0.0", Some("1.4.2")),
        Some(PackageQuery {
            name: "foo".into(),
            version: Some("1.4.2".into())
        })
    );
}

#[test]
fn alias_to_a_non_registry_range_is_skipped() {
    assert_eq!(package_query("x", "npm:foo@file:../x", None), None);
}

#[test]
fn alias_without_a_package_name_is_skipped() {
    for spec in ["npm:", "npm:@1.0.0"] {
        assert_eq!(package_query("x", spec, None), None, "{spec}");
        assert_eq!(package_query("x", spec, Some("1.0.0")), None, "{spec}");
    }
}

#[test]
fn alias_with_a_bare_scope_is_skipped() {
    for spec in ["npm:@foo", "npm:@latest"] {
        assert_eq!(package_query("x", spec, None), None, "{spec}");
        assert_eq!(package_query("x", spec, Some("1.0.0")), None, "{spec}");
    }
}

#[test]
fn dist_tags_and_wildcards_query_latest() {
    for spec in ["latest", "next", "*", "", "x"] {
        assert_eq!(
            package_query("react", spec, None).unwrap().version,
            None,
            "{spec}"
        );
    }
}

#[test]
fn skipped_specifier_wins_over_locked_version() {
    assert_eq!(
        package_query("foo", "workspace:*", Some("0.0.0-use.local")),
        None
    );
}

#[test]
fn stale_locked_version_outside_the_range_is_ignored() {
    assert_eq!(
        package_query("express", "^5.0.0", Some("4.18.1")),
        Some(PackageQuery {
            name: "express".into(),
            version: Some("5.0.0".into())
        })
    );
}

#[test]
fn locked_version_inside_the_range_is_used() {
    assert_eq!(
        package_query("lodash", "^4.17.0", Some("4.17.21")),
        Some(PackageQuery {
            name: "lodash".into(),
            version: Some("4.17.21".into())
        })
    );
}

#[test]
fn dist_tag_accepts_any_locked_version() {
    for spec in ["latest", "next", "beta", "*", "", "x"] {
        assert_eq!(
            package_query("react", spec, Some("4.18.1"))
                .unwrap()
                .version
                .as_deref(),
            Some("4.18.1"),
            "{spec}"
        );
    }
}

#[test]
fn wildcard_accepts_a_locked_prerelease() {
    for spec in ["*", "", "x"] {
        assert_eq!(
            package_query("react", spec, Some("19.0.0-rc.1"))
                .unwrap()
                .version
                .as_deref(),
            Some("19.0.0-rc.1"),
            "{spec}"
        );
    }
}

#[test]
fn alias_range_is_checked_against_locked_version() {
    let locked_version = |spec, locked| {
        package_query("x", spec, Some(locked))
            .unwrap()
            .version
            .unwrap()
    };
    assert_eq!(locked_version("npm:foo@^1.0.0", "2.0.0"), "1.0.0");
    assert_eq!(locked_version("npm:foo@^1.0.0", "1.4.2"), "1.4.2");
    assert_eq!(locked_version("npm:@scope/foo@~2.1.0", "2.2.0"), "2.1.0");
    assert_eq!(locked_version("npm:@scope/foo@~2.1.0", "2.1.9"), "2.1.9");
}

#[test]
fn alias_with_a_dist_tag_accepts_any_locked_version() {
    assert_eq!(
        package_query("x", "npm:foo@latest", Some("9.9.9"))
            .unwrap()
            .version
            .as_deref(),
        Some("9.9.9")
    );
}

#[test]
fn stale_locked_version_below_an_open_ended_range_is_ignored() {
    assert_eq!(
        package_query("x", ">=1.0.0", Some("0.5.0"))
            .unwrap()
            .version,
        Some("1.0.0".into())
    );
}

#[test]
fn locked_value_that_is_not_a_version_is_ignored_when_the_range_parses() {
    for locked in [
        "github.com/u/r/abc",
        "https://codeload.github.com/u/r/tar.gz/abc",
        "not-a-version",
    ] {
        let version = |spec| package_query("dep", spec, Some(locked)).unwrap().version;
        assert_eq!(version("^1.0.0").as_deref(), Some("1.0.0"), "{locked}");
        assert_eq!(
            version("npm:real@^2.1.0").as_deref(),
            Some("2.1.0"),
            "{locked}"
        );
        assert_eq!(version("*"), None, "{locked}");
    }
}

#[test]
fn dist_tag_accepts_a_locked_value_that_is_not_a_version() {
    assert_eq!(
        package_query("dep", "latest", Some("github.com/u/r/abc"))
            .unwrap()
            .version
            .as_deref(),
        Some("github.com/u/r/abc")
    );
}
