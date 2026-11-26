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
