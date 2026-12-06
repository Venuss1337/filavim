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
        let origin = buffer.text.line_to_char(row);
        let (offset, mut column) = buffer.display_start(row, left, tabs);
        let mut result = Self {
            row,
            start: origin + offset,
            end: origin + offset,
            column,
            text: String::new(),
            boundaries: vec![(origin + offset, 0)],
        };
        let mut document_offset = origin + offset;
        let clip_end = left.saturating_add(columns).saturating_add(2);

        for grapheme in rope_graphemes(line.slice(offset..)) {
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

    pub fn byte_for_char(&self, at: usize) -> usize {
        let i = self
            .boundaries
            .partition_point(|p| p.0 <= at)
            .saturating_sub(1);
        self.boundaries[i].1
    }

    pub fn char_for_byte(&self, byte: usize) -> usize {
        let i = self
            .boundaries
            .partition_point(|p| p.1 <= byte)
            .saturating_sub(1);
        self.boundaries[i].0
    }
}
