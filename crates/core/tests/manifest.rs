use bundle_size_core::{DependencyEntry, Position, dependency_entries};

#[test]
fn entry_hint_goes_right_after_the_value() {
    let text = "{\n  \"dependencies\": {\n    \"lodash\": \"^4.17.21\"\n  }\n}\n";
    assert_eq!(
        dependency_entries(text),
        vec![DependencyEntry {
            name: "lodash".into(),
            spec: "^4.17.21".into(),
            hint_position: Position {
                line: 2,
                character: 24
            },
        }]
    );
}

#[test]
fn invalid_json_yields_no_entries() {
    assert!(dependency_entries("{ \"dependencies\": { \"a\": ").is_empty());
}
