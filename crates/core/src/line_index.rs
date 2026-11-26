use crate::manifest::Position;

/// Maps byte offsets in a text to LSP positions (line, UTF-16 column).
pub(crate) struct LineIndex<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let bytes = text.as_bytes();
        let mut line_starts = vec![0];
        for i in 0..bytes.len() {
            if ends_line_at(bytes, i) {
                line_starts.push(i + 1);
            }
        }
        Self { text, line_starts }
    }

    /// `offset` must be a char boundary inside the text.
    pub(crate) fn position(&self, offset: usize) -> Position {
        let line = self.line_starts.partition_point(|&start| start <= offset) - 1;
        let character = self.text[self.line_starts[line]..offset]
            .encode_utf16()
            .count();
        Position {
            line: line as u32,
            character: character as u32,
        }
    }
}

/// Whether the byte at `index` ends a line by LSP rules: `\n`, `\r\n` (at
/// its `\n`) or a lone `\r`.
fn ends_line_at(bytes: &[u8], index: usize) -> bool {
    let is_lone_carriage_return = bytes[index] == b'\r' && bytes.get(index + 1) != Some(&b'\n');
    bytes[index] == b'\n' || is_lone_carriage_return
}
