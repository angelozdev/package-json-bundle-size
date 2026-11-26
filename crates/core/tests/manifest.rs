//! Reading dependency entries and hint positions from package.json text.

use bundle_size_core::{DependencyEntry, Position, dependency_entries, parse_dependency_entries};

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
    assert_eq!(
        dependency_entries("{ \"dependencies\": { \"a\": "),
        Vec::<DependencyEntry>::new()
    );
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
    let just_after_the_comma = text.find(',').unwrap() + 1;
    assert_eq!(positions[0] as usize, just_after_the_comma);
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

#[test]
fn entries_from_all_four_sections_in_document_order() {
    let text = r#"{"dependencies":{"a":"1.0.0"},"devDependencies":{"b":"1.0.0"},
                   "peerDependencies":{"c":"1.0.0"},"optionalDependencies":{"d":"1.0.0"}}"#;
    let names: Vec<_> = dependency_entries(text)
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["a", "b", "c", "d"]);
}

#[test]
fn hint_goes_after_trailing_comma() {
    let text = "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\",\n    \"b\": \"2.0.0\"\n  }\n}";
    let pos: Vec<_> = dependency_entries(text)
        .into_iter()
        .map(|e| e.hint_position)
        .collect();
    assert_eq!(
        pos,
        [
            Position {
                line: 2,
                character: 17
            },
            Position {
                line: 3,
                character: 16
            }
        ]
    );
}

#[test]
fn an_emoji_before_the_hint_counts_as_two_columns_not_four_bytes_or_one_char() {
    let text = r#"{"description":"😀","dependencies":{"a":"1.0.0"}}"#;
    let column_in_utf16_units = 47;
    assert_eq!(
        dependency_entries(text)[0].hint_position,
        Position {
            line: 0,
            character: column_in_utf16_units
        }
    );
}

#[test]
fn non_string_values_and_non_object_sections_are_ignored() {
    assert_eq!(
        dependency_entries(r#"{"dependencies":{"a":1},"devDependencies":["b"]}"#),
        Vec::<DependencyEntry>::new()
    );
}

#[test]
fn sections_are_listed_as_they_appear_in_the_document() {
    let text = r#"{"optionalDependencies":{"d":"1.0.0"},"name":"x","dependencies":{"a":"1.0.0"}}"#;
    let names: Vec<_> = dependency_entries(text)
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["d", "a"]);
}

#[test]
fn parse_dependency_entries_is_none_when_the_text_does_not_parse() {
    assert_eq!(
        parse_dependency_entries("{ \"dependencies\": { \"a\": "),
        None
    );
    assert_eq!(parse_dependency_entries(""), None);
}

#[test]
fn parse_dependency_entries_is_none_for_valid_json_without_a_root_object() {
    assert_eq!(parse_dependency_entries("[]"), None);
}

#[test]
fn parse_dependency_entries_is_some_empty_for_valid_json_without_dependencies() {
    assert_eq!(parse_dependency_entries("{}"), Some(vec![]));
}

#[test]
fn parse_dependency_entries_lists_the_same_entries_as_dependency_entries() {
    let text = "{\n  \"dependencies\": {\n    \"a\": \"1.0.0\"\n  }\n}\n";
    assert_eq!(
        parse_dependency_entries(text),
        Some(dependency_entries(text))
    );
}

const BOM: char = '\u{FEFF}';

fn name_and_position(text: &str) -> Vec<(String, Position)> {
    dependency_entries(text)
        .into_iter()
        .map(|entry| (entry.name, entry.hint_position))
        .collect()
}

#[test]
fn leading_bom_is_skipped_and_only_first_line_columns_shift_by_one() {
    let text = "{\"dependencies\": {\"a\": \"1.0.0\",\n  \"b\": \"2.0.0\"},\n  \"devDependencies\": {\n    \"c\": \"3.0.0\"\n  }\n}\n";
    let without_bom = name_and_position(text);
    let with_bom = name_and_position(&format!("{BOM}{text}"));

    let shifted_on_the_first_line: Vec<_> = without_bom
        .iter()
        .map(|(name, position)| {
            let character = position.character + u32::from(position.line == 0);
            (
                name.clone(),
                Position {
                    line: position.line,
                    character,
                },
            )
        })
        .collect();
    assert_eq!(without_bom.len(), 3);
    assert_eq!(with_bom, shifted_on_the_first_line);
    assert_ne!(with_bom, without_bom);
}

#[test]
fn leading_bom_counts_as_one_column_before_an_emoji_on_the_first_line() {
    let text = format!("{BOM}{{\"description\":\"😀\",\"dependencies\":{{\"a\":\"1.0.0\"}}}}");
    assert_eq!(
        dependency_entries(&text)[0].hint_position,
        Position {
            line: 0,
            character: 48
        }
    );
}

#[test]
fn leading_bom_does_not_make_the_text_unparseable() {
    assert_eq!(
        parse_dependency_entries(&format!("{BOM}{{}}")),
        Some(vec![])
    );
    assert_eq!(parse_dependency_entries(&BOM.to_string()), None);
}

#[test]
fn bom_anywhere_but_the_start_is_still_invalid_json() {
    assert_eq!(parse_dependency_entries(&format!(" {BOM}{{}}")), None);
    assert_eq!(parse_dependency_entries(&format!("{BOM}{BOM}{{}}")), None);
}
