use crate::manifest::Position;

/// Maps byte offsets in a text to LSP positions (line, UTF-16 column).
pub(crate) struct LineIndex<'a> {
    text: &'a str,
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let mut line_starts = vec![0];
        let mut chars = text.char_indices().peekable();
        while let Some((index, current)) = chars.next() {
            let next = chars.peek().map(|&(_, next)| next);
            if ends_line(current, next) {
                line_starts.push(index + 1);
            }
        }
        Self { text, line_starts }
    }

    /// The position of `offset`, or `None` when it is not a char boundary
    /// inside the text or the position does not fit in `u32`.
    pub(crate) fn position(&self, offset: usize) -> Option<Position> {
        let line = self
            .line_starts
            .partition_point(|&start| start <= offset)
            .checked_sub(1)?;
        let line_start = *self.line_starts.get(line)?;
        let character = self.text.get(line_start..offset)?.encode_utf16().count();
        Some(Position {
            line: u32::try_from(line).ok()?,
            character: u32::try_from(character).ok()?,
        })
    }
}

/// Whether `current` ends a line by LSP rules: `\n`, the `\n` of `\r\n`, or a
/// lone `\r`; `next` is the character after it, if any.
fn ends_line(current: char, next: Option<char>) -> bool {
    current == '\n' || (current == '\r' && next != Some('\n'))
}
