use jsonc_parser::{CollectOptions, ParseOptions, common::Ranged, parse_to_ast};

use crate::line_index::LineIndex;

/// An LSP-style position: zero-based line, column in UTF-16 code units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// Zero-based line.
    pub line: u32,
    /// Zero-based column, in UTF-16 code units.
    pub character: u32,
}

/// One entry of a package.json dependency section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEntry {
    /// The dependency name, as written in the section.
    pub name: String,
    /// The version specifier, as written: a range, a dist-tag, a URL, ...
    pub spec: String,
    /// Where the size hint goes: right after the value, or after the comma
    /// that follows it.
    pub hint_position: Position,
}

/// The byte order mark some editors put at the start of a UTF-8 file. It is
/// not part of the JSON, and takes one UTF-16 code unit of the first line.
const BYTE_ORDER_MARK: char = '\u{FEFF}';

/// The sections of package.json that list dependencies.
const SECTIONS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "optionalDependencies",
];

/// Lists the string-valued entries of the four dependency sections
/// (`dependencies`, `devDependencies`, `peerDependencies` and
/// `optionalDependencies`), in document order. Invalid JSON, or a document
/// without a root object, yields nothing; so does a section that is not an
/// object. A byte order mark at the start of the text is skipped, and the
/// hint positions still count it as the first column of its line.
///
/// # Examples
///
/// ```
/// use bundle_size_core::{Position, dependency_entries};
///
/// let manifest = "{\n  \"dependencies\": {\n    \"lodash\": \"^4.17.21\"\n  }\n}";
/// let entries = dependency_entries(manifest);
///
/// assert_eq!(entries.len(), 1);
/// assert_eq!(entries[0].name, "lodash");
/// assert_eq!(entries[0].spec, "^4.17.21");
/// assert_eq!(entries[0].hint_position, Position { line: 2, character: 24 });
/// ```
#[must_use]
pub fn dependency_entries(text: &str) -> Vec<DependencyEntry> {
    parse_dependency_entries(text).unwrap_or_default()
}

/// Like [`dependency_entries`], but tells text that does not parse apart from
/// a manifest with no dependencies: `None` when the text is not valid JSON or
/// has no root object, `Some(vec![])` when it is valid and lists nothing.
///
/// # Examples
///
/// ```
/// use bundle_size_core::parse_dependency_entries;
///
/// assert_eq!(parse_dependency_entries("{}"), Some(vec![]));
/// assert_eq!(parse_dependency_entries("{ \"dependencies\": "), None);
/// ```
#[must_use]
pub fn parse_dependency_entries(text: &str) -> Option<Vec<DependencyEntry>> {
    let json = text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text);
    let skipped_bytes = text.len() - json.len();
    let parsed = parse_to_ast(json, &CollectOptions::default(), &ParseOptions::default()).ok()?;
    let root = parsed.value.as_ref()?.as_object()?;

    let line_index = LineIndex::new(text);
    let entries = root
        .properties
        .iter()
        .filter(|section| SECTIONS.contains(&section.name.as_str()))
        .filter_map(|section| section.value.as_object())
        .flat_map(|section| &section.properties)
        .filter_map(|prop| {
            let spec = prop.value.as_string_lit()?;
            Some(DependencyEntry {
                name: prop.name.as_str().to_owned(),
                spec: spec.value.to_string(),
                hint_position: line_index
                    .position(skipped_bytes + hint_offset(json, spec.end()))?,
            })
        })
        .collect();
    Some(entries)
}

/// Byte offset for the hint: the end of the value, or just past the comma
/// that follows it on the same line (spaces and tabs may sit in between). A
/// comma on a later line (leading-comma style) leaves the hint on the value's line.
fn hint_offset(text: &str, value_end: usize) -> usize {
    let rest = text.get(value_end..).unwrap_or_default();
    let after_blanks = rest.trim_start_matches([' ', '\t']);
    if after_blanks.starts_with(',') {
        value_end + (rest.len() - after_blanks.len()) + 1
    } else {
        value_end
    }
}
