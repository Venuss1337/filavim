//! A clipped shaping string plus explicit scalar-to-shaped-byte boundaries.
//!
//! Tabs are expanded and control characters sanitized for display only; the Rope
//! is unchanged. Mapping methods bridge document scalar positions and UTF-8 bytes
//! in the shaped fragment. Pixel geometry remains the native view's responsibility.
use crate::buffer::{Buffer, grapheme_width, rope_graphemes};

/// Horizontally clipped row text, with absolute scalar/fragment-byte boundary pairs.
#[derive(Clone, Debug)]
pub struct VisibleLine {
    pub row: usize,
    pub start: usize,
    pub end: usize,
    pub column: usize,
    pub text: String,
    pub boundaries: Vec<(usize, usize)>,
}

impl VisibleLine {
    pub fn new(buffer: &Buffer, row: usize, left: usize, columns: usize, tabs: usize) -> Self {
        let line = buffer.line_slice(row);
        let line_start_char = buffer.text.line_to_char(row);
        let (first_visible_offset, mut column) = buffer.display_start(row, left, tabs);
        let first_visible_char = line_start_char + first_visible_offset;
        let mut result = Self {
            row,
            start: first_visible_char,
            end: first_visible_char,
            column,
            text: String::new(),
            boundaries: vec![(first_visible_char, 0)],
        };
        let mut document_offset = first_visible_char;
        let clip_end = left.saturating_add(columns).saturating_add(2);

        for grapheme in rope_graphemes(line.slice(first_visible_offset..)) {
            if column >= clip_end {
                break;
            }

            let width = grapheme_width(&grapheme, column, tabs);

            if grapheme == "\t" {
                result.text.extend(std::iter::repeat_n(' ', width));
            } else {
                for c in grapheme.chars() {
                    result.text.push(if c.is_control() { '�' } else { c });
                }
            }

            document_offset += grapheme.chars().count();
            result.boundaries.push((document_offset, result.text.len()));
            column += width;
        }

        result.end = document_offset;
        result
    }

    pub fn byte_for_char(&self, document_char: usize) -> usize {
        let boundary_index = self
            .boundaries
            .partition_point(|(scalar, _)| *scalar <= document_char)
            .saturating_sub(1);
        self.boundaries[boundary_index].1
    }

    pub fn char_for_byte(&self, byte: usize) -> usize {
        let boundary_index = self
            .boundaries
            .partition_point(|(_, fragment_byte)| *fragment_byte <= byte)
            .saturating_sub(1);
        self.boundaries[boundary_index].0
    }
}
