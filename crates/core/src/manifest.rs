use jsonc_parser::{CollectOptions, ParseOptions, ast, common::Ranged, parse_to_ast};

use crate::line_index::LineIndex;

/// An LSP-style position: zero-based line, column in UTF-16 code units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

/// One entry of a package.json dependency section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEntry {
    pub name: String,
    pub spec: String,
    /// Where the size hint goes: right after the value, or after the comma
    /// that follows it.
    pub hint_position: Position,
}

/// The sections of package.json that list dependencies.
const SECTIONS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "optionalDependencies",
];

/// Lists the string-valued entries of the four dependency sections, in
/// document order. Invalid JSON, or a document without a root object, yields
/// nothing; so does a section that is not an object.
pub fn dependency_entries(text: &str) -> Vec<DependencyEntry> {
    let Ok(parsed) = parse_to_ast(text, &CollectOptions::default(), &ParseOptions::default())
    else {
        return Vec::new();
    };
    let Some(root) = parsed.value.as_ref().and_then(ast::Value::as_object) else {
        return Vec::new();
    };

    let line_index = LineIndex::new(text);
    root.properties
        .iter()
        .filter(|section| SECTIONS.contains(&section.name.as_str()))
        .filter_map(|section| section.value.as_object())
        .flat_map(|section| &section.properties)
        .filter_map(|prop| {
            let spec = prop.value.as_string_lit()?;
            Some(DependencyEntry {
                name: prop.name.as_str().to_owned(),
                spec: spec.value.to_string(),
                hint_position: line_index.position(hint_offset(text, spec.end())),
            })
        })
        .collect()
}

/// Byte offset for the hint: the end of the value, or just past the comma
/// that follows it on the same line (spaces and tabs may sit in between). A
/// comma on a later line (leading-comma style) leaves the hint on the value's line.
fn hint_offset(text: &str, value_end: usize) -> usize {
    let rest = &text.as_bytes()[value_end..];
    match rest.iter().position(|byte| !matches!(byte, b' ' | b'\t')) {
        Some(skipped) if rest[skipped] == b',' => value_end + skipped + 1,
        _ => value_end,
    }
}
