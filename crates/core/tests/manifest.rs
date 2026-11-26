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

#[test]
fn leading_comma_on_next_line_keeps_hint_on_value_line() {
    let text = "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\"\n    , \"b\": \"2.0.0\"\n  }\n}";
    let positions: Vec<_> = dependency_entries(text)
        .into_iter()
        .map(|entry| entry.hint_position)
        .collect();
    assert_eq!(
        positions,
        [
            Position {
                line: 2,
                character: 16
            },
            Position {
                line: 3,
                character: 18
            }
        ]
    );
}

#[test]
fn comma_after_spaces_on_the_same_line_goes_after_the_comma() {
    let text = "{\"dependencies\": {\"a\": \"1.0.0\" \t, \"b\": \"2.0.0\"}}";
    let positions: Vec<_> = dependency_entries(text)
        .into_iter()
        .map(|entry| entry.hint_position.character)
        .collect();
    // `{"dependencies": {"a": "1.0.0"` is 30 chars; then " \t," ends at 33.
    assert_eq!(positions[0], 33);
}

#[test]
fn crlf_line_endings_count_lines_correctly() {
    let text = "{\r\n  \"dependencies\": {\r\n    \"lodash\": \"^4.17.21\"\r\n  }\r\n}\r\n";
    assert_eq!(
        dependency_entries(text)[0].hint_position,
        Position {
            line: 2,
            character: 24
        }
    );
}
