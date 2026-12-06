//! Line-relative protocol positions shared by the buffer journal and LSP transport.
//! GPUI's document-relative IME ranges are converted in `gui::model`.
use lsp_types::{Position, Range};
use ropey::Rope;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

fn line_position(
    text: &Rope,
    char_offset: usize,
    row: usize,
    line_start_char: usize,
    encoding: Encoding,
) -> Position {
    let character = match encoding {
        Encoding::Utf8 => text.char_to_byte(char_offset) - text.line_to_byte(row),
        Encoding::Utf16 => {
            text.char_to_utf16_cu(char_offset) - text.char_to_utf16_cu(line_start_char)
        }
        Encoding::Utf32 => char_offset - line_start_char,
    };
    Position::new(row as u32, character as u32)
}

pub fn position(text: &Rope, char_offset: usize, encoding: Encoding) -> Position {
    let char_offset = char_offset.min(text.len_chars());
    let row = text.char_to_line(char_offset);
    line_position(text, char_offset, row, text.line_to_char(row), encoding)
}

/// All three pre-edit ranges in the wire-encoding order used by incremental sync.
/// The journal receives in-bounds scalar indices from Buffer::replace.
pub(crate) fn journal_ranges(text: &Rope, range: &std::ops::Range<usize>) -> [Range; 3] {
    let positions = |char_offset| {
        let row = text.char_to_line(char_offset);
        let line_start_char = text.line_to_char(row);
        [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32]
            .map(|encoding| line_position(text, char_offset, row, line_start_char, encoding))
    };
    let starts = positions(range.start);
    let ends = if range.is_empty() {
        starts
    } else {
        positions(range.end)
    };

    std::array::from_fn(|i| Range::new(starts[i], ends[i]))
}

pub fn selection_range(text: &Rope, range: std::ops::Range<usize>, encoding: Encoding) -> Range {
    Range::new(
        position(text, range.start, encoding),
        position(text, range.end, encoding),
    )
}
