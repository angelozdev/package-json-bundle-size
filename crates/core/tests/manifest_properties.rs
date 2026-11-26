//! Invariants of the package.json parser over generated manifests and arbitrary text.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a failed assumption should abort the test"
)]

use bundle_size_core::{Position, dependency_entries, parse_dependency_entries};
use proptest::prelude::*;

const SECTIONS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "optionalDependencies",
];

const LINE_ENDINGS: [&str; 3] = ["\n", "\r\n", "\r"];

#[derive(Debug, Clone)]
struct Dependency {
    section: &'static str,
    name: String,
    spec: String,
}

struct Section {
    name: &'static str,
    dependencies: Vec<(String, String)>,
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).expect("a string always serializes")
}

fn section_names() -> impl Strategy<Value = &'static str> {
    prop::sample::select(SECTIONS.to_vec())
}

fn package_names() -> impl Strategy<Value = String> {
    prop_oneof!["[a-z][a-z0-9-]{0,20}", "@[a-z]{1,8}/[a-z][a-z0-9-]{0,12}",]
}

fn specs() -> impl Strategy<Value = String> {
    "[\\^~]?[0-9]{1,2}\\.[0-9]{1,2}\\.[0-9]{1,2}"
}

fn generated_dependencies() -> impl Strategy<Value = Vec<Dependency>> {
    prop::collection::vec(
        (section_names(), package_names(), specs()).prop_map(|(section, name, spec)| Dependency {
            section,
            name,
            spec,
        }),
        0..=20,
    )
}

fn group_by_section(dependencies: &[Dependency]) -> Vec<Section> {
    let mut section_names: Vec<&'static str> = Vec::new();
    for dependency in dependencies {
        if !section_names.contains(&dependency.section) {
            section_names.push(dependency.section);
        }
    }
    section_names
        .into_iter()
        .map(|name| {
            let mut unique: Vec<(String, String)> = Vec::new();
            for dependency in dependencies.iter().filter(|d| d.section == name) {
                if unique.iter().all(|(seen, _)| *seen != dependency.name) {
                    unique.push((dependency.name.clone(), dependency.spec.clone()));
                }
            }
            Section {
                name,
                dependencies: unique,
            }
        })
        .collect()
}

fn manifest_lines(sections: &[Section]) -> (Vec<String>, Vec<usize>) {
    let mut lines = vec!["{".to_owned()];
    let mut dependency_lines = Vec::new();
    for (section_index, section) in sections.iter().enumerate() {
        lines.push(format!("  {}: {{", json_string(section.name)));
        for (index, (name, spec)) in section.dependencies.iter().enumerate() {
            let comma = if index + 1 < section.dependencies.len() {
                ","
            } else {
                ""
            };
            dependency_lines.push(lines.len());
            lines.push(format!(
                "    {}: {}{comma}",
                json_string(name),
                json_string(spec)
            ));
        }
        let comma = if section_index + 1 < sections.len() {
            ","
        } else {
            ""
        };
        lines.push(format!("  }}{comma}"));
    }
    lines.push("}".to_owned());
    (lines, dependency_lines)
}

fn unicode_texts() -> impl Strategy<Value = String> {
    prop_oneof!["\\PC{0,8}", "[a-zé😀あ]{1,6}"]
}

fn lossy_utf8_from_bytes() -> impl Strategy<Value = String> {
    prop::collection::vec(any::<u8>(), 0..256)
        .prop_map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn json_like_text() -> impl Strategy<Value = String> {
    "[{}\\[\\]\",:\\\\ \n\r\ta-zA-Z0-9@/.^~-]{0,160}"
}

fn manifests_with_odd_layout() -> impl Strategy<Value = String> {
    let entries = prop::collection::vec(
        (
            section_names(),
            prop::collection::vec((unicode_texts(), unicode_texts()), 0..4),
        ),
        0..4,
    );
    let layout = (
        prop::sample::select(LINE_ENDINGS.to_vec()),
        prop::sample::select(vec!["", " ", "\t", "\n", "\r\n", "\r"]),
        prop::sample::select(vec!["", " ", "\n", "\r\n", "\r"]),
    );
    (entries, layout).prop_map(|(sections, (line_ending, before_comma, after_comma))| {
        let separator = format!("{before_comma},{after_comma}");
        let rendered_sections: Vec<String> = sections
            .iter()
            .map(|(section, dependencies)| {
                let rendered_dependencies: Vec<String> = dependencies
                    .iter()
                    .map(|(name, spec)| format!("{}: {}", json_string(name), json_string(spec)))
                    .collect();
                format!(
                    "{}: {{{line_ending}{}{line_ending}}}",
                    json_string(section),
                    rendered_dependencies.join(&separator)
                )
            })
            .collect();
        format!(
            "{{{line_ending}{}{line_ending}}}",
            rendered_sections.join(&separator)
        )
    })
}

fn truncated_manifests() -> impl Strategy<Value = String> {
    (manifests_with_odd_layout(), any::<prop::sample::Index>()).prop_map(|(text, cut)| {
        let cut_at = text
            .char_indices()
            .map(|(offset, _)| offset)
            .nth(cut.index(text.chars().count()))
            .unwrap_or(0);
        text[..cut_at].to_owned()
    })
}

fn arbitrary_texts() -> impl Strategy<Value = String> {
    prop_oneof![
        ".*",
        lossy_utf8_from_bytes(),
        json_like_text(),
        manifests_with_odd_layout(),
        truncated_manifests(),
    ]
}

fn line_lengths_in_utf16_units(text: &str) -> Vec<usize> {
    let mut lengths = Vec::new();
    let mut current = 0;
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\n' => {
                lengths.push(current);
                current = 0;
            }
            '\r' => {
                chars.next_if_eq(&'\n');
                lengths.push(current);
                current = 0;
            }
            other => current += other.len_utf16(),
        }
    }
    lengths.push(current);
    lengths
}

proptest! {
    #[test]
    fn never_panics_on_arbitrary_text(text in arbitrary_texts()) {
        let parsed = parse_dependency_entries(&text);
        let entries = dependency_entries(&text);
        prop_assert_eq!(entries, parsed.unwrap_or_default());
    }

    #[test]
    fn hint_positions_stay_inside_the_text(text in arbitrary_texts()) {
        let line_lengths = line_lengths_in_utf16_units(&text);
        for entry in dependency_entries(&text) {
            let Position { line, character } = entry.hint_position;
            let line_length = line_lengths.get(line as usize);
            prop_assert!(
                line_length.is_some_and(|length| character as usize <= *length),
                "{entry:?} outside of {line_lengths:?}"
            );
        }
    }

    #[test]
    fn a_leading_bom_shifts_only_the_first_line_columns_by_one(text in arbitrary_texts()) {
        prop_assume!(!text.starts_with('\u{FEFF}'));
        let with_bom = format!("\u{FEFF}{text}");

        let entries = dependency_entries(&text);
        let entries_with_bom = dependency_entries(&with_bom);

        prop_assert_eq!(entries.len(), entries_with_bom.len());
        for (entry, entry_with_bom) in entries.iter().zip(&entries_with_bom) {
            prop_assert_eq!(&entry.name, &entry_with_bom.name);
            prop_assert_eq!(&entry.spec, &entry_with_bom.spec);
            let first_line_shift = u32::from(entry.hint_position.line == 0);
            prop_assert_eq!(
                entry_with_bom.hint_position,
                Position {
                    line: entry.hint_position.line,
                    character: entry.hint_position.character + first_line_shift,
                }
            );
        }
    }

    #[test]
    fn generated_manifests_round_trip(dependencies in generated_dependencies()) {
        let sections = group_by_section(&dependencies);
        let expected: Vec<(String, String)> = sections
            .iter()
            .flat_map(|section| section.dependencies.iter().cloned())
            .collect();
        let (lines, dependency_lines) = manifest_lines(&sections);
        let text = lines.join("\n");

        let entries = parse_dependency_entries(&text);

        prop_assert!(entries.is_some(), "{text}");
        let entries = entries.unwrap();
        let parsed: Vec<(String, String)> = entries
            .iter()
            .map(|entry| (entry.name.clone(), entry.spec.clone()))
            .collect();
        prop_assert_eq!(parsed, expected);
        for (entry, line) in entries.iter().zip(dependency_lines) {
            let end_of_line = Position {
                line: u32::try_from(line).unwrap(),
                character: u32::try_from(lines[line].len()).unwrap(),
            };
            prop_assert_eq!(entry.hint_position, end_of_line, "{}", lines[line]);
        }
    }
}
