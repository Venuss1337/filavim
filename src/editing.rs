//! Predictable line editing. Edits use the existing Buffer history and scalar offsets.
use crate::{buffer::Buffer, editor::Editor};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indentation {
    pub tabs: bool,
    pub width: usize,
}

pub fn detect(text: &ropey::Rope) -> Option<Indentation> {
    let mut tab_indented_lines = 0;
    let mut space_indented_lines = 0;
    let mut width = 0;

    for line in text.lines().take(2000) {
        if line.chars().all(char::is_whitespace) {
            continue;
        }

        let mut characters = line.chars();

        match characters.next() {
            Some('\t') => tab_indented_lines += 1,
            Some(' ') => {
                space_indented_lines += 1;
                let count = 1 + characters.take_while(|&character| character == ' ').count();
                width = if width == 0 { count } else { gcd(width, count) };
            }
            _ => {}
        }
    }

    if tab_indented_lines > space_indented_lines {
        Some(Indentation {
            tabs: true,
            width: 4,
        })
    } else if space_indented_lines > 0 && (2..=8).contains(&width) {
        Some(Indentation { tabs: false, width })
    } else {
        None
    }
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn position_after_edits(position: usize, edits: &[(Range<usize>, String)]) -> usize {
    let mut delta: isize = 0;

    for (range, text) in edits {
        if position < range.start {
            break;
        }

        let length = text.chars().count();
        if position <= range.end {
            return range.start.saturating_add_signed(delta) + length;
        }

        delta += length as isize - (range.end - range.start) as isize;
    }

    position.saturating_add_signed(delta)
}

fn apply_line_edits(buffer: &mut Buffer, edits: &[(Range<usize>, String)]) {
    let cursor = position_after_edits(buffer.cursor, edits);
    buffer.end_group();
    buffer.begin_group();
    // The ranges address the original text. Editing from the end keeps earlier offsets valid.
    for (range, text) in edits.iter().rev() {
        buffer.replace(range.clone(), text);
    }
    buffer.end_group();
    buffer.cursor = cursor.min(buffer.text.len_chars());
    buffer.snap_cursor();
}

impl Editor {
    pub fn indentation(&self) -> Indentation {
        if self.config.detect_indentation
            && let Some(mut style) = self.buffer.indentation
        {
            if style.tabs {
                style.width = self.config.tab_width;
            }
            return style;
        }

        Indentation {
            tabs: !self.config.expand_tabs,
            width: self.config.tab_width,
        }
    }

    pub fn indent_unit(&self) -> String {
        let style = self.indentation();

        if style.tabs {
            "\t".into()
        } else {
            " ".repeat(style.width)
        }
    }

    fn selected_rows(&self) -> Range<usize> {
        let range = self
            .selection()
            .unwrap_or(self.buffer.cursor..self.buffer.cursor);
        // A selection ending at the start of a line excludes that line.
        let last_character = range.end.saturating_sub(1).max(range.start);
        let first_row = self.buffer.text.char_to_line(range.start);
        let last_row = self.buffer.text.char_to_line(last_character);
        first_row..last_row + 1
    }

    pub fn toggle_comment(&mut self) {
        let language = self
            .buffer
            .path
            .as_deref()
            .and_then(crate::language::language_id);
        let marker = match language {
            Some(
                "rust" | "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "c"
                | "cpp" | "go" | "scss" | "less" | "jsonc",
            ) => "//",
            Some("python" | "yaml" | "toml") => "#",
            Some("lua") => "--",
            Some("html") => {
                self.toggle_block_comment("<!--", "-->");
                return;
            }
            Some("css") => {
                self.toggle_block_comment("/*", "*/");
                return;
            }
            _ => {
                self.notify("Comments are unavailable for this language", true);
                return;
            }
        };
        let rows = self.selected_rows();
        let mut lines = Vec::new();

        for row in rows {
            let start = self.buffer.text.line_to_char(row);
            let line = self.buffer.text.line(row).to_string();
            let content = line.trim_start_matches([' ', '\t']);
            if content.trim().is_empty() {
                continue;
            }

            // Spaces and tabs each occupy one byte and one scalar.
            let indentation = line.len() - content.len();
            lines.push((start + indentation, content.to_owned()));
        }

        let uncomment = !lines.is_empty() && lines.iter().all(|(_, line)| line.starts_with(marker));
        let edits: Vec<_> = lines
            .into_iter()
            .map(|(at, line)| {
                if uncomment {
                    let n = marker.len() + usize::from(line[marker.len()..].starts_with(' '));
                    (at..at + n, String::new())
                } else {
                    (at..at, format!("{marker} "))
                }
            })
            .collect();

        self.apply_comment_edits(&edits);
    }

    fn toggle_block_comment(&mut self, opener: &str, closer: &str) {
        let rows = self.selected_rows();
        let start = self.buffer.text.line_to_char(rows.start);
        let end = if rows.end == self.buffer.text.len_lines() {
            self.buffer.text.len_chars()
        } else {
            self.buffer.text.line_to_char(rows.end)
        };
        let selection = self.buffer.text.slice(start..end).to_string();
        let body = selection.trim_matches([' ', '\t', '\r', '\n']);
        if body.is_empty() {
            return;
        }

        let first = start + selection[..selection.find(body).unwrap()].chars().count();
        let last = first + body.chars().count();
        let edits = if let Some(inner) = body
            .strip_prefix(opener)
            .and_then(|tail| tail.strip_suffix(closer))
            && !inner.contains(closer)
            && !inner.contains(opener)
        {
            let prefix = opener.len() + usize::from(inner.starts_with(' '));
            let suffix = closer.len()
                + usize::from(inner.ends_with(' ') && inner.len() > prefix - opener.len());
            [
                (first..first + prefix, String::new()),
                (last - suffix..last, String::new()),
            ]
        } else {
            if body.contains(opener)
                || body.contains(closer)
                || (opener == "<!--" && (body.contains("--!>") || body.starts_with(['>', '-'])))
            {
                self.notify(
                    "The selected lines contain an incompatible block comment delimiter",
                    true,
                );
                return;
            }

            [
                (first..first, format!("{opener} ")),
                (last..last, format!(" {closer}")),
            ]
        };

        self.apply_comment_edits(&edits);
    }

    fn apply_comment_edits(&mut self, edits: &[(Range<usize>, String)]) {
        self.anchor = self
            .anchor
            .map(|anchor| position_after_edits(anchor, edits));
        apply_line_edits(&mut self.buffer, edits);
        if self.mode == crate::editor::Mode::Insert {
            self.buffer.begin_group();
        }
    }

    pub fn indent_lines(&mut self, backwards: bool) {
        let style = self.indentation();
        let unit = self.indent_unit();
        let mut edits = Vec::new();

        for row in self.selected_rows() {
            let start = self.buffer.text.line_to_char(row);

            if backwards {
                let mut chars = self.buffer.text.line(row).chars();
                let count = match chars.next() {
                    Some('\t') => 1,
                    Some(' ') => {
                        1 + chars
                            .take(style.width.saturating_sub(1))
                            .take_while(|c| *c == ' ')
                            .count()
                    }
                    _ => 0,
                };
                if count > 0 {
                    edits.push((start..start + count, String::new()));
                }
            } else {
                edits.push((start..start, unit.clone()));
            }
        }

        self.anchor = self.anchor.map(|a| position_after_edits(a, &edits));
        apply_line_edits(&mut self.buffer, &edits);
        if self.mode == crate::editor::Mode::Insert {
            self.buffer.begin_group();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, editor::Mode};
    use ropey::Rope;

    fn editor(text: &str, extension: &str) -> Editor {
        let mut e = Editor::new(Config::default());
        e.set_buffer(Buffer::new(
            Rope::from_str(text),
            Some(format!("test.{extension}").into()),
        ));
        e
    }

    #[test]
    fn comments_preserve_indent_crlf_and_group_undo() {
        for extension in ["rs", "js", "ts", "tsx", "c", "cpp"] {
            let text = "  one\r\n  two\r\n";
            let mut e = editor(text, extension);
            e.mode = Mode::Visual;
            e.anchor = Some(0);
            e.buffer.cursor = 10;
            e.toggle_comment();
            assert_eq!(e.buffer.text.to_string(), "  // one\r\n  // two\r\n");
            e.toggle_comment();
            assert_eq!(e.buffer.text.to_string(), text);
            e.buffer.undo();
            assert!(e.buffer.text.to_string().contains("//"));
        }

        let mut e = editor("  x\n", "py");
        e.toggle_comment();
        assert_eq!(e.buffer.text.to_string(), "  # x\n");
        let mut e = editor("{}", "json");
        e.toggle_comment();
        assert!(e.error);
        assert_eq!(e.buffer.text.to_string(), "{}");
    }

    #[test]
    fn ecosystem_comment_delimiters_preserve_unicode_crlf_and_undo() {
        for (extension, original, expected) in [
            ("html", "  <p>é</p>\r\n", "  <!-- <p>é</p> -->\r\n"),
            ("css", "  color: red;\r\n", "  /* color: red; */\r\n"),
            ("scss", "  $x: red;\r\n", "  // $x: red;\r\n"),
            ("less", "  @x: red;\r\n", "  // @x: red;\r\n"),
            ("yaml", "  name: é\r\n", "  # name: é\r\n"),
            ("toml", "  count = 42\r\n", "  # count = 42\r\n"),
            ("lua", "  local x = 1\r\n", "  -- local x = 1\r\n"),
            ("go", "  var x = 1\r\n", "  // var x = 1\r\n"),
        ] {
            let mut editor = editor(original, extension);
            editor.toggle_comment();
            assert_eq!(editor.buffer.text, expected, "{extension}");
            editor.toggle_comment();
            assert_eq!(editor.buffer.text, original, "{extension}");
            assert!(editor.buffer.undo());
            assert_eq!(editor.buffer.text, expected, "{extension}");
        }

        let source = "color: red; /* note */";
        let mut css = editor(source, "css");
        css.toggle_comment();
        assert_eq!(css.buffer.text, source);
        assert!(css.error);
    }

    #[test]
    fn detection_and_selected_unindent() {
        assert_eq!(
            detect(&Rope::from_str("if x:\n  a\n    b\n")),
            Some(Indentation {
                tabs: false,
                width: 2
            })
        );
        assert!(detect(&Rope::from_str("if x:\n\ta\n\t\tb\n")).unwrap().tabs);
        let mut e = editor("    x\n    y", "py");
        e.mode = Mode::Visual;
        e.anchor = Some(0);
        e.buffer.cursor = 10;
        e.indent_lines(true);
        assert_eq!(e.buffer.text.to_string(), "x\ny");
        e.buffer.undo();
        assert_eq!(e.buffer.text.to_string(), "    x\n    y");
    }

    #[test]
    fn comment_transaction_keeps_subsequent_insert_typing_grouped() {
        let mut e = editor("x", "rs");
        e.set_mode(Mode::Insert);
        e.toggle_comment();
        e.type_character('a');
        e.type_character('b');
        e.set_mode(Mode::Normal);
        e.buffer.undo();
        assert_eq!(e.buffer.text.to_string(), "// x");
        e.buffer.undo();
        assert_eq!(e.buffer.text.to_string(), "x");
    }

    #[test]
    fn mixed_comments_preserve_blank_lines_and_round_trip_as_one_transaction() {
        let text = "  // one\r\n  two\r\n\r\n";
        let mut e = editor(text, "ts");
        e.set_mode(Mode::Visual);
        e.anchor = Some(0);
        e.buffer.cursor = e.buffer.text.len_chars() - 1;
        e.toggle_comment();
        assert_eq!(e.buffer.text.to_string(), "  // // one\r\n  // two\r\n\r\n");
        e.toggle_comment();
        assert_eq!(e.buffer.text.to_string(), text);
        assert!(e.buffer.undo());
        assert!(e.buffer.redo());
        assert_eq!(e.buffer.text.to_string(), text);
    }

    #[test]
    fn explicit_configuration_overrides_detected_indentation() {
        let mut e = editor("if ready:", "py");
        e.buffer.indentation = Some(Indentation {
            tabs: false,
            width: 2,
        });
        assert_eq!(e.indent_unit(), "  ");
        e.config.detect_indentation = false;
        e.config.expand_tabs = false;
        e.config.tab_width = 8;
        assert_eq!(e.indent_unit(), "\t");
        e.buffer.cursor = e.buffer.text.len_chars();
        e.set_mode(Mode::Insert);
        e.act(crate::input::Action::Newline);
        assert_eq!(e.buffer.text.to_string(), "if ready:\n\t");
    }

    #[test]
    fn python_comment_ending_in_colon_does_not_open_a_block() {
        let mut e = editor("    # explanation:", "py");
        e.buffer.cursor = e.buffer.text.len_chars();
        e.set_mode(Mode::Insert);
        e.act(crate::input::Action::Newline);
        assert_eq!(e.buffer.text.to_string(), "    # explanation:\n    ");
    }
}
