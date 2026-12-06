//! Per-document input/IME adapter around the existing editor.
//!
//! [`super::documents::Documents`] owns multiple models; this model wraps exactly
//! one editor. GPUI text-input offsets are UTF-16, whereas buffer positions are
//! scalar indices. Composition state belongs here, not in a second text buffer.
use crate::{
    buffer::Buffer,
    config::Config,
    editor::{Editor, Mode, Request},
    input::{Action, Keymap},
    key::KeyEvent,
};
use std::{borrow::Cow, ops::Range};

pub struct Model {
    pub editor: Editor,
    pub keymap: Keymap,
    pub marked: Option<Range<usize>>,
    pub ime_selection: Option<Range<usize>>,
}

impl Model {
    pub fn new(config: Config) -> anyhow::Result<Self> {
        Ok(Self {
            keymap: Keymap::new(&config)?,
            editor: Editor::new(config),
            marked: None,
            ime_selection: None,
        })
    }

    pub fn key(&mut self, key: KeyEvent) -> (bool, Option<Request>) {
        if self.marked.is_some() && key.code != crate::key::KeyCode::Esc {
            return (false, None);
        }

        let Some(action) = self.keymap.resolve(self.editor.mode, key) else {
            return (false, None);
        };

        self.marked = None;
        self.ime_selection = None;
        (true, self.editor.act(action))
    }

    pub fn selection(&self) -> Range<usize> {
        self.ime_selection
            .clone()
            .or_else(|| self.editor.selection())
            .unwrap_or(self.editor.buffer.cursor..self.editor.buffer.cursor)
    }

    pub fn input_enabled(&self) -> bool {
        matches!(self.editor.mode, Mode::Insert | Mode::Command) && !self.editor.help
    }

    pub fn text_len_utf16(&self) -> usize {
        if self.editor.mode == Mode::Command {
            self.editor.command.encode_utf16().count()
        } else {
            self.editor.buffer.text.len_utf16_cu()
        }
    }

    pub fn to_utf16(&self, char_offset: usize) -> usize {
        if self.editor.mode == Mode::Command {
            self.editor
                .command
                .chars()
                .take(char_offset)
                .map(char::len_utf16)
                .sum()
        } else {
            self.editor
                .buffer
                .text
                .char_to_utf16_cu(char_offset.min(self.editor.buffer.text.len_chars()))
        }
    }

    pub fn from_utf16(&self, utf16_offset: usize) -> usize {
        let utf16_offset = utf16_offset.min(self.text_len_utf16());

        if self.editor.mode == Mode::Command {
            let mut units = 0;
            self.editor
                .command
                .chars()
                .take_while(|c| {
                    units += c.len_utf16();
                    units <= utf16_offset
                })
                .count()
        } else {
            self.editor.buffer.text.utf16_cu_to_char(utf16_offset)
        }
    }

    fn range_from_utf16(&self, utf16_range: Range<usize>) -> Range<usize> {
        let start = self.from_utf16(utf16_range.start);
        let mut end = self.from_utf16(utf16_range.end.max(utf16_range.start));
        // A nonempty platform range may end between the two units of a surrogate pair.
        if utf16_range.end > utf16_range.start
            && self.to_utf16(end) < utf16_range.end.min(self.text_len_utf16())
        {
            end += 1;
        }
        start..end
    }

    pub fn selected_utf16(&self) -> Range<usize> {
        if self.editor.mode == Mode::Command {
            let command_end = self.text_len_utf16();
            command_end..command_end
        } else {
            let r = self.selection();
            self.to_utf16(r.start)..self.to_utf16(r.end)
        }
    }

    pub fn text_utf16(&self, range: Range<usize>) -> (Range<usize>, String) {
        let Range { start, end } = self.range_from_utf16(range);
        let text = if self.editor.mode == Mode::Command {
            self.editor
                .command
                .chars()
                .skip(start)
                .take(end - start)
                .collect()
        } else {
            self.editor.buffer.text.slice(start..end).to_string()
        };

        (self.to_utf16(start)..self.to_utf16(end), text)
    }

    pub fn replace_input(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        composing: bool,
        selected: Option<Range<usize>>,
    ) {
        if !self.input_enabled() {
            return;
        }
        if self.editor.mode == Mode::Command {
            // Command input is append-only in the existing editor. Honor platform
            // replacement ranges as scalar ranges without creating a second buffer.
            let replacement = range
                .map(|utf16_range| self.range_from_utf16(utf16_range))
                .or(self.marked.clone())
                .unwrap_or_else(|| {
                    let n = self.editor.command.chars().count();
                    n..n
                });
            let command_byte = |scalar| {
                self.editor
                    .command
                    .char_indices()
                    .nth(scalar)
                    .map_or(self.editor.command.len(), |(byte, _)| byte)
            };
            let bytes = command_byte(replacement.start)..command_byte(replacement.end);
            let clean: String = text.chars().filter(|c| !c.is_control()).collect();
            self.editor.command.replace_range(bytes, &clean);
            self.marked = (composing && !clean.is_empty())
                .then_some(replacement.start..replacement.start + clean.chars().count());
            return;
        }

        let replacement = range
            .map(|utf16_range| self.range_from_utf16(utf16_range))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selection());
        let replacement =
            replacement.start.min(replacement.end)..replacement.end.max(replacement.start);
        let original = text;
        let text = if text.contains(['\r', '\n']) {
            Cow::Owned(self.editor.buffer.normalize_paste(text))
        } else {
            Cow::Borrowed(text)
        };

        if !composing && self.editor.replace_snippet(replacement.clone(), &text) {
            self.editor.dashboard = false;
            self.ime_selection = None;
            return;
        }

        if composing {
            self.editor.snippet = None;
        }
        self.editor.buffer.replace(replacement.clone(), &text);
        self.editor.dashboard = false;
        let end = replacement.start + text.chars().count();
        self.marked = (composing && !text.is_empty()).then_some(replacement.start..end);
        self.ime_selection = if self.marked.is_some() {
            let local = ropey::Rope::from_str(original);
            let normalized_char_offset = |utf16_offset: usize| {
                let char_offset = local.utf16_cu_to_char(utf16_offset.min(local.len_utf16_cu()));

                if matches!(text, Cow::Borrowed(_)) {
                    char_offset
                } else {
                    self.editor
                        .buffer
                        .normalize_paste(&local.slice(..char_offset).to_string())
                        .chars()
                        .count()
                }
            };

            selected.map(|s| {
                replacement.start + normalized_char_offset(s.start)
                    ..replacement.start + normalized_char_offset(s.end.max(s.start))
            })
        } else {
            None
        };
        self.editor.buffer.cursor = self
            .ime_selection
            .as_ref()
            .map_or(end, |selection| selection.end);
        if !composing {
            self.editor.buffer.snap_cursor();
        }
    }

    pub fn unmark(&mut self) {
        self.marked = None;
        self.ime_selection = None;
        self.editor.buffer.snap_cursor();
    }

    pub fn set_buffer(&mut self, buffer: Buffer) {
        self.marked = None;
        self.ime_selection = None;
        self.keymap.clear();
        self.editor.set_buffer(buffer);
    }

    pub fn act(&mut self, action: Action) -> Option<Request> {
        self.unmark();
        self.editor.act(action)
    }
}
