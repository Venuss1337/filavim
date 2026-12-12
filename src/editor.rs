//! Modal editing authority, independent of GPUI rendering and process I/O.
//!
//! Semantic actions come from [`crate::input::Keymap`]. Edits go through the
//! owned [`Buffer`]; file/search/clipboard/quit effects leave as [`Request`] values
//! for the frontend to execute. Legacy mode variants do not imply native UI support.
use crate::{buffer::Buffer, config::Config, input::Action};
use ropey::Rope;
use std::{ops::Range, path::PathBuf};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    Command,
    Picker,
    Explorer,
    Dialog,
    Terminal,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Insert => "INSERT",
            Self::Visual => "VISUAL",
            Self::Command => "COMMAND",
            Self::Picker => "SEARCH",
            Self::Explorer => "EXPLORER",
            Self::Dialog => "DIALOG",
            Self::Terminal => "TERMINAL",
        }
    }
}

/// A frontend-owned side effect; save requests carry the exact Rope/state snapshot.
/// Returning a request does not itself perform I/O or mark a document saved.
pub enum Request {
    Save {
        expected: crate::files::DiskState,
        path: PathBuf,
        text: Rope,
        state: u64,
        quit: bool,
    },
    Open {
        path: PathBuf,
        revision: u64,
    },
    Search {
        text: Rope,
        query: String,
        start: usize,
        revision: u64,
    },
    Clipboard(String),
    Quit,
}

/// One document's logical state, including mode, selection, undo-owning buffer and pairs.
/// Native tabs retain this value rather than reconstructing it on each switch.
pub struct Editor {
    pub buffer: Buffer,
    pub document_id: u64,

    pub mode: Mode,
    pub anchor: Option<usize>,

    pub dashboard: bool,
    pub help: bool,
    pub help_page: usize,

    pub command: String,
    pub searching: bool,

    pub last_search: String,
    pub search_options: crate::search::Options,
    pub search_ranges: Vec<Range<usize>>,
    pub search_revision: u64,
    pub search_projected_revision: u64,
    pub search_error: bool,

    pub message: String,
    pub error: bool,

    pub top: usize,
    pub left: usize,
    pub page_height: usize,

    pub register: String,
    pub(crate) register_linewise: bool,

    pub config: Config,
    pairs: crate::pairs::Pairs,
    pub snippet: Option<crate::snippet::Session>,
}

impl Editor {
    fn startup_hint(config: &Config) -> &'static str {
        if config.keybindings.get("normal").is_some_and(|bindings| {
            ["w", "a", "s", "d", "i", "f1"]
                .iter()
                .any(|key| bindings.contains_key(*key))
        }) {
            "Ctrl-O open · Ctrl-S save · :Movement to edit shortcuts · :Reference for help."
        } else {
            "W/A/S/D move · I insert · Ctrl-O open · Ctrl-S save · F1 help."
        }
    }

    pub(crate) fn configure(&mut self, config: Config) {
        // An inactive tab may still be showing the initial shortcut hints.
        if self.message == Self::startup_hint(&self.config) {
            self.message = Self::startup_hint(&config).into();
        }
        self.config = config;
    }

    pub fn new(config: Config) -> Self {
        Self {
            buffer: Buffer::default(),
            document_id: 0,
            mode: Mode::Normal,
            anchor: None,
            dashboard: true,
            help: false,
            help_page: 0,
            command: String::new(),
            searching: false,
            last_search: String::new(),
            search_options: Default::default(),
            search_ranges: Vec::new(),
            search_revision: 0,
            search_projected_revision: 0,
            search_error: false,
            message: Self::startup_hint(&config).into(),
            error: false,
            top: 0,
            left: 0,
            page_height: 20,
            register: String::new(),
            register_linewise: false,
            config,
            pairs: Default::default(),
            snippet: None,
        }
    }

    pub fn notify(&mut self, message: impl Into<String>, error: bool) {
        self.message = message.into();
        self.error = error;
    }

    pub fn set_buffer(&mut self, buffer: Buffer) {
        self.buffer = buffer;
        self.snippet = None;
        self.pairs = Default::default();
        self.document_id += 1;
        self.dashboard = false;
        self.top = 0;
        self.left = 0;
        self.set_mode(Mode::Normal);
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if mode != Mode::Insert {
            self.snippet = None;
        }
        self.buffer.end_group();
        if mode == Mode::Insert {
            self.buffer.begin_group();
        }
        self.anchor = if mode == Mode::Visual {
            Some(self.buffer.cursor)
        } else {
            None
        };
        self.mode = mode;
    }

    /// Visual selections include the grapheme under the cursor.
    pub fn selection(&self) -> Option<Range<usize>> {
        if let Some(range) = self
            .snippet
            .as_ref()
            .and_then(|s| s.selection(&self.buffer))
        {
            return Some(range);
        }

        let anchor = self.anchor?;
        let cursor = self.buffer.cursor;
        let first = anchor.min(cursor);
        let last = anchor.max(cursor);

        Some(first..self.buffer.next(last))
    }

    pub fn replace_snippet(&mut self, range: Range<usize>, text: &str) -> bool {
        let Some(mut snippet) = self.snippet.take() else {
            return false;
        };
        if !snippet.replace(&mut self.buffer, range, text) {
            return false;
        }

        self.snippet = Some(snippet);
        true
    }

    pub fn snippet_next(&mut self, backwards: bool) -> bool {
        let Some(mut snippet) = self.snippet.take() else {
            return false;
        };

        let Some(keep_session) = snippet.navigate(&mut self.buffer, backwards) else {
            return false;
        };

        if keep_session {
            self.snippet = Some(snippet);
        }
        true
    }

    pub fn completion_range(&mut self, range: Range<usize>, text: &str) -> Range<usize> {
        self.pairs.completion_range(&self.buffer, range, text)
    }

    pub fn adopt_completion_pair(&mut self) {
        let cursor = self.buffer.cursor;
        if cursor == 0 || cursor >= self.buffer.text.len_chars() {
            return;
        }

        let left = self.buffer.text.char(cursor - 1);
        let right = self.buffer.text.char(cursor);

        if matches!(
            (left, right),
            ('(', ')') | ('[', ']') | ('{', '}') | ('"', '"') | ('\'', '\'') | ('`', '`')
        ) {
            self.pairs
                .record(&self.buffer, cursor - 1, cursor, left, right);
        }
    }

    /// Intentional single-character input only. Paste, IME and programmatic edits bypass this path.
    pub fn type_character(&mut self, c: char) {
        self.type_character_with_context(c, None);
    }

    pub fn type_character_with_context(&mut self, c: char, token: Option<crate::syntax::Token>) {
        if self.mode != Mode::Insert && self.mode != Mode::Visual {
            return;
        }

        let range = self
            .selection()
            .unwrap_or(self.buffer.cursor..self.buffer.cursor);
        if self.replace_snippet(range, &c.to_string()) {
            return;
        }

        self.dashboard = false;
        self.pairs.sync(&self.buffer);

        if self.mode == Mode::Insert
            && self.config.pairs.enabled
            && self.config.pairs.overtype
            && self.pairs.overtype(&mut self.buffer, c)
        {
            return;
        }

        let pairing_disabled = match token {
            Some(crate::syntax::Token::Comment) => !self.config.pairs.in_comments,
            Some(crate::syntax::Token::String) => !self.config.pairs.in_strings,
            _ => false,
        };
        let selection = self.selection();
        let right = if pairing_disabled {
            None
        } else if selection.is_some() {
            crate::pairs::surround_closer(&self.buffer, c, &self.config.pairs)
        } else {
            crate::pairs::closer(&self.buffer, c, &self.config.pairs)
        };

        if let Some(range) = selection {
            if self.config.pairs.surround
                && let Some(right) = right
            {
                // Two Rope edits, one undo transaction; never copy the selected text.
                self.buffer.end_group();
                self.buffer.begin_group();
                self.buffer
                    .replace(range.end..range.end, &right.to_string());
                self.buffer
                    .replace(range.start..range.start, &c.to_string());
                self.buffer.end_group();
                self.buffer.cursor = range.start;
                self.set_mode(Mode::Normal);
                return;
            }

            self.buffer.replace(range, &c.to_string());
            self.set_mode(Mode::Insert);
            return;
        }

        if let Some(right) = right {
            let at = self.buffer.cursor;
            self.buffer.insert(&format!("{c}{right}"));
            self.buffer.cursor = at + 1;
            self.pairs.record(&self.buffer, at, at + 1, c, right);
        } else {
            self.buffer.insert(&c.to_string());
        }
    }

    pub fn type_text(&mut self, text: &str) {
        match self.mode {
            Mode::Insert => {
                self.dashboard = false;
                self.buffer.insert(text);
            }
            Mode::Command => self.command.push_str(text),
            _ => {}
        }
    }

    pub fn paste_external(&mut self, text: &str) {
        if self.help {
            return;
        }
        match self.mode {
            Mode::Insert | Mode::Visual => {
                if let Some(range) = self.selection() {
                    let text = self.buffer.normalize_paste(text);
                    self.buffer.replace(range, &text);
                    self.set_mode(Mode::Insert);
                } else {
                    self.buffer.insert_paste(text);
                }
            }
            Mode::Command => self
                .command
                .extend(text.chars().filter(|c| !c.is_control())),
            _ => self.notify("Enter Insert mode (I) to paste text.", false),
        }
    }

    pub fn act(&mut self, action: Action) -> Option<Request> {
        use Action::*;
        if let Some(reason) = action.unavailable_reason() {
            self.notify(reason, true);
            return None;
        }

        if self.mode == Mode::Insert && self.snippet.is_some() {
            if matches!(action, Backspace | Delete) {
                let range = self.selection().unwrap_or_else(|| {
                    if action == Backspace {
                        self.buffer.previous(self.buffer.cursor)..self.buffer.cursor
                    } else {
                        self.buffer.cursor..self.buffer.next(self.buffer.cursor)
                    }
                });
                if self.replace_snippet(range, "") {
                    return None;
                }
            } else if matches!(action, Undo | Redo | Newline | Cut | Paste | Unindent) {
                self.snippet = None;
            }
        }

        if self.help {
            if matches!(action, PageDown | Right | PageUp | Left) {
                self.help_page = (self.help_page + 1) % 2;
            }
            if matches!(action, Help | Normal | Quit) {
                self.help = false;
            }
            return None;
        }

        if self.mode == Mode::Command {
            return self.command_action(action);
        }

        match action {
            Up => self.buffer.vertical(-1, self.config.tab_width),
            Down => self.buffer.vertical(1, self.config.tab_width),
            Left => self.buffer.horizontal(false),
            Right => self.buffer.horizontal(true),
            WordBack => self.buffer.word(false),
            WordForward => self.buffer.word(true),
            Home => self.buffer.home(),
            End => self.buffer.end(),
            Top => {
                self.buffer.cursor = 0;
                self.buffer.home();
            }
            Bottom => {
                self.buffer.cursor = self.buffer.text.len_chars();
                self.buffer.home();
            }
            PageUp => self
                .buffer
                .vertical(-(self.page_height.max(1) as isize), self.config.tab_width),
            PageDown => self
                .buffer
                .vertical(self.page_height.max(1) as isize, self.config.tab_width),
            Insert => {
                self.dashboard = false;
                self.set_mode(Mode::Insert);
            }
            Append => {
                self.dashboard = false;
                self.buffer.end();
                self.set_mode(Mode::Insert);
            }
            Visual => {
                self.dashboard = false;
                self.set_mode(if self.mode == Mode::Visual {
                    Mode::Normal
                } else {
                    Mode::Visual
                });
            }
            Normal => {
                self.set_mode(Mode::Normal);
                self.notify("", false);
            }
            Command | Search => {
                self.set_mode(Mode::Command);
                self.command.clear();
                self.searching = action == Search;
            }
            Delete | Backspace => {
                if let Some(range) = self.selection() {
                    self.register = self.buffer.text.slice(range.clone()).to_string();
                    self.register_linewise = false;
                    self.buffer.replace(range, "");
                    self.set_mode(Mode::Normal);
                } else if action == Delete {
                    self.buffer.delete();
                } else {
                    let smart_delete_enabled = self.mode == Mode::Insert
                        && self.config.pairs.enabled
                        && self.config.pairs.smart_delete;
                    let removed_pair = smart_delete_enabled && self.pairs.delete(&mut self.buffer);
                    if !removed_pair {
                        self.buffer.backspace();
                    }
                }
            }
            DeleteLine => {
                self.copy_line();
                self.delete_line();
                self.set_mode(Mode::Normal);
            }
            Newline => self.insert_newline(),
            OpenBelow => {
                self.dashboard = false;
                self.set_mode(Mode::Insert);
                self.buffer.end();
                return self.act(Newline);
            }
            Tab if self.selection().is_some() => self.indent_lines(false),
            Tab => {
                let style = self.indentation();

                if !style.tabs {
                    let count = style.width - self.buffer.column(style.width) % style.width;
                    self.buffer.insert(&" ".repeat(count));
                } else {
                    self.buffer.insert("\t");
                }
            }
            Undo | Redo => {
                let resume_mode = if self.mode == Mode::Insert {
                    Mode::Insert
                } else {
                    Mode::Normal
                };

                if action == Undo {
                    self.buffer.undo();
                } else {
                    self.buffer.redo();
                }

                self.set_mode(resume_mode);
            }
            Copy | Cut => {
                if let Some(range) = self.selection() {
                    self.register = self.buffer.text.slice(range.clone()).to_string();
                    self.register_linewise = false;
                    if action == Cut {
                        self.buffer.replace(range, "");
                    }
                } else {
                    self.copy_line();
                    if action == Cut {
                        self.delete_line();
                    }
                }

                self.set_mode(Mode::Normal);
                self.notify("Copied to register and clipboard.", false);
                return Some(Request::Clipboard(self.register.clone()));
            }
            Paste => self.paste_register(),
            ToggleComment => self.toggle_comment(),
            Unindent => self.indent_lines(true),
            Save => return self.save(None, false),
            Quit => return self.execute_command("q"),
            New => return self.execute_command("new"),
            Help => self.help = true,
            SearchNext => return self.search(),
            Submit | Noop => {}
            _ => {}
        }

        None
    }

    fn command_action(&mut self, action: Action) -> Option<Request> {
        use Action::*;

        match action {
            ClearInput => self.command.clear(),
            Normal => {
                self.set_mode(Mode::Normal);
                self.command.clear();
            }
            Backspace => {
                let end = self
                    .command
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i);
                self.command.truncate(end);
            }
            Submit => {
                let command = std::mem::take(&mut self.command);
                self.set_mode(Mode::Normal);
                if self.searching {
                    self.last_search = command;
                    return self.search();
                }

                return self.execute_command(&command);
            }
            Help => self.help = true,
            _ => {}
        }

        None
    }

    fn insert_newline(&mut self) {
        let indent = self.indent_unit();

        if self.mode == Mode::Insert
            && self.config.pairs.enabled
            && self.config.auto_indent
            && self.pairs.newline(&mut self.buffer, &indent)
        {
            return;
        }

        let row = self.buffer.row();
        let start = self.buffer.text.line_to_char(row);
        let prefix = self
            .buffer
            .text
            .slice(start..self.buffer.cursor)
            .to_string();

        let language = self
            .buffer
            .path
            .as_deref()
            .and_then(crate::language::language_id);
        let content = prefix.trim();
        let opens_suite = match language {
            Some("python" | "yaml") => content.ends_with(':') && !content.starts_with('#'),
            Some("lua") if !content.starts_with("--") => {
                matches!(content, "repeat" | "else" | "do")
                    || content.ends_with(" then")
                    || content.ends_with(" do")
            }
            _ => false,
        };
        let opens_block =
            self.config.auto_indent && (content.ends_with(['{', '[', '(']) || opens_suite);

        self.buffer.newline(self.config.auto_indent);
        if opens_block {
            self.buffer.insert(&indent);
        }
    }

    fn paste_register(&mut self) {
        if self.register.is_empty() {
            return;
        }

        self.dashboard = false;
        let text = &self.register;

        if let Some(range) = self.selection() {
            self.buffer.replace(range, text);
            self.set_mode(Mode::Normal);
            return;
        }

        if !self.register_linewise || self.buffer.text.len_chars() == 0 {
            self.buffer.insert(text);
            return;
        }

        self.buffer.end();
        let next_row = self.buffer.row() + 1;

        if next_row < self.buffer.text.len_lines() {
            self.buffer.cursor = self.buffer.text.line_to_char(next_row);

            if text.ends_with('\n') {
                self.buffer.insert(text);
            } else {
                self.buffer
                    .insert(&format!("{text}{}", self.buffer.newline));
            }
        } else {
            let text = format!("{}{text}", self.buffer.newline);
            self.buffer.insert(&text);
        }
    }

    fn copy_line(&mut self) {
        let row = self.buffer.row();
        self.register = self.buffer.text.line(row).to_string();
        self.register_linewise = true;
    }

    fn delete_line(&mut self) {
        let row = self.buffer.row();
        let start = self.buffer.text.line_to_char(row);
        let next_row = row + 1;
        let range = if next_row < self.buffer.text.len_lines() {
            start..self.buffer.text.line_to_char(next_row)
        } else {
            // At EOF the separator belongs to the preceding line.
            let start = if row > 0 {
                self.buffer.previous(start)
            } else {
                start
            };

            start..self.buffer.text.len_chars()
        };

        self.buffer.replace(range, "");
    }

    fn search(&mut self) -> Option<Request> {
        if self.last_search.is_empty() {
            self.notify("Enter a search with /text", false);
            return None;
        }

        self.notify("Searching…", false);

        Some(Request::Search {
            text: self.buffer.text.clone(),
            query: self.last_search.clone(),
            start: self.buffer.next(self.buffer.cursor),
            revision: self.buffer.revision,
        })
    }

    pub fn save(&mut self, path: Option<PathBuf>, quit: bool) -> Option<Request> {
        let Some(path) = path.or_else(|| self.buffer.path.clone()) else {
            self.notify("No file name. Use :w <path>", true);
            return None;
        };

        // Save As has no known baseline for a different destination.
        let same_file = self.buffer.path.as_ref().is_some_and(|current| {
            crate::paths::path_key(current) == crate::paths::path_key(&path)
        });
        let expected = if same_file {
            self.buffer
                .disk_state
                .clone()
                .unwrap_or(crate::files::DiskState::Missing)
        } else {
            crate::files::DiskState::Missing
        };

        self.notify("Saving…", false);

        Some(Request::Save {
            expected,
            path,
            text: self.buffer.text.clone(),
            state: self.buffer.state(),
            quit,
        })
    }

    pub fn execute_command(&mut self, command: &str) -> Option<Request> {
        let command = command.trim().trim_start_matches(':');
        let (name, arg) = command_parts(command);

        match name {
            "w" | "write" | "wq" | "x" => {
                let path = (!arg.is_empty()).then(|| PathBuf::from(arg));
                let quit_after_save = matches!(name, "wq" | "x");
                return self.save(path, quit_after_save);
            }
            "q" | "quit" | "q!" => {
                if name != "q!" && self.buffer.dirty() {
                    self.notify("Unsaved changes. Use :w or :q! to discard.", true);
                } else {
                    return Some(Request::Quit);
                }
            }
            "e" | "edit" | "e!" => {
                if name != "e!" && self.buffer.dirty() {
                    self.notify("Unsaved changes. Use :w or :e! <path> to discard.", true);
                    return None;
                }

                let path = if arg.is_empty() {
                    self.buffer.path.clone()
                } else {
                    Some(PathBuf::from(arg))
                };

                let Some(path) = path else {
                    self.notify("Use :e <path>", true);
                    return None;
                };

                self.notify("Opening…", false);
                return Some(Request::Open {
                    path,
                    revision: self.buffer.revision,
                });
            }
            "new" | "new!" | "enew" => {
                if self.buffer.dirty() && name != "new!" {
                    self.notify("Unsaved changes. Use :new! to discard.", true);
                } else {
                    self.set_buffer(Buffer::default());
                    self.notify("New buffer. Use :w <path> to save.", false);
                }
            }
            "help" => self.help = true,
            "" => {}
            _ => match name.parse::<usize>() {
                Ok(line) => {
                    let last_row = self.buffer.text.len_lines() - 1;
                    let row = line.saturating_sub(1).min(last_row);
                    self.buffer.cursor = self.buffer.text.line_to_char(row);
                }
                Err(_) => self.notify(format!("Unknown command: {name}. Use :help"), true),
            },
        }

        None
    }
}

/// Split a trimmed command and remove a matching pair of quotes around its argument.
pub(crate) fn command_parts(command: &str) -> (&str, &str) {
    let (name, arg) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    let arg = arg.trim();
    let arg = if arg.len() >= 2
        && ((arg.starts_with('"') && arg.ends_with('"'))
            || (arg.starts_with('\'') && arg.ends_with('\'')))
    {
        &arg[1..arg.len() - 1]
    } else {
        arg
    };

    (name, arg)
}
