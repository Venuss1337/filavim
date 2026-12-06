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
    index: usize,
    row: usize,
    start: usize,
    encoding: Encoding,
) -> Position {
    let character = match encoding {
        Encoding::Utf8 => text.char_to_byte(index) - text.line_to_byte(row),
        Encoding::Utf16 => text.char_to_utf16_cu(index) - text.char_to_utf16_cu(start),
        Encoding::Utf32 => index - start,
    };
    Position::new(row as u32, character as u32)
}

pub fn position(text: &Rope, index: usize, encoding: Encoding) -> Position {
    let index = index.min(text.len_chars());
    let row = text.char_to_line(index);
    line_position(text, index, row, text.line_to_char(row), encoding)
}

/// All three pre-edit ranges in the wire-encoding order used by incremental sync.
/// The journal receives in-bounds scalar indices from Buffer::replace.
pub(crate) fn journal_ranges(text: &Rope, range: &std::ops::Range<usize>) -> [Range; 3] {
    let positions = |index| {
        let row = text.char_to_line(index);
        let start = text.line_to_char(row);
        [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32]
            .map(|encoding| line_position(text, index, row, start, encoding))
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
