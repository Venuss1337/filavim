//! Named glyphs from the bundled Agave Nerd Font Mono, and their semantic tints.
//!
//! Every glyph listed here was checked against the bundled font's character map. Draw
//! them with [`super::design::icon`], which relies on the font's icon metrics.
use super::theme::Theme;
use crate::syntax::Token;
use gpui::Hsla;
use std::path::Path;

pub const ADD: char = '\u{ea60}';
pub const ARROW_DOWN: char = '\u{ea9a}';
pub const ARROW_LEFT: char = '\u{ea9b}';
pub const ARROW_RIGHT: char = '\u{ea9c}';
pub const ARROW_UP: char = '\u{eaa1}';
pub const CHECK: char = '\u{eab2}';
pub const CHEVRON_DOWN: char = '\u{eab4}';
pub const CHEVRON_RIGHT: char = '\u{eab6}';
pub const CLOSE: char = '\u{ea76}';
pub const COMMAND: char = '\u{ead8}';
pub const COMMIT: char = '\u{eafc}';
pub const DIFF: char = '\u{eae1}';
pub const EDIT: char = '\u{ea73}';
pub const ERROR: char = '\u{ea87}';
pub const FILE: char = '\u{ea7b}';
pub const FILES: char = '\u{eaf0}';
pub const FOLDER: char = '\u{ea83}';
pub const FOLDER_OPEN: char = '\u{eaf7}';
pub const GEAR: char = '\u{eb51}';
pub const GO_TO_FILE: char = '\u{ea94}';
pub const HISTORY: char = '\u{ea82}';
pub const INFO: char = '\u{ea74}';
pub const KEYBOARD: char = '\u{ea65}';
pub const LIGHTBULB: char = '\u{ea61}';
pub const LIST_TREE: char = '\u{eb86}';
pub const LOADING: char = '\u{eb19}';
pub const NEW_FILE: char = '\u{ea7f}';
pub const NEW_FOLDER: char = '\u{ea80}';
pub const PASS: char = '\u{eba4}';
pub const REFERENCES: char = '\u{eb36}';
pub const REFRESH: char = '\u{eb37}';
pub const REMOVE: char = '\u{eb3b}';
pub const REPLACE: char = '\u{eb3d}';
pub const REPO: char = '\u{ea62}';
pub const SAVE: char = '\u{eb4b}';
pub const SCREEN_FULL: char = '\u{eb4c}';
pub const SCREEN_NORMAL: char = '\u{eb4d}';
pub const SEARCH: char = '\u{ea6d}';
pub const SERVER: char = '\u{eb50}';
pub const SHIELD: char = '\u{eb53}';
pub const SNIPPET: char = '\u{eb66}';
pub const SOURCE_CONTROL: char = '\u{ea68}';
pub const SPLIT_DOWN: char = '\u{eb56}';
pub const SPLIT_RIGHT: char = '\u{eb57}';
pub const SYMBOL: char = '\u{eb63}';
pub const SYNC: char = '\u{ea77}';
pub const TERMINAL: char = '\u{ea85}';
pub const TOOLS: char = '\u{eb6d}';
pub const TRASH: char = '\u{ea81}';
pub const WARNING: char = '\u{ea6c}';
pub const WINDOW: char = '\u{eb7f}';
pub const WINDOW_CLOSE: char = '\u{eab8}';
pub const WINDOW_MAXIMIZE: char = '\u{eab9}';
pub const WINDOW_MINIMIZE: char = '\u{eaba}';
pub const WINDOW_RESTORE: char = '\u{eabb}';

/// A semantic tint resolved against the active theme, so icons follow theme changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Secondary,
    Muted,
    Function,
    Type,
    Keyword,
    Statement,
    String,
    Number,
    Constant,
    Preprocessor,
    Info,
    Warning,
    Error,
}

impl Tone {
    pub fn color(self, theme: &Theme) -> Hsla {
        match self {
            Self::Accent => theme.accent,
            Self::Secondary => theme.secondary,
            Self::Muted => theme.muted,
            Self::Function => theme.token(Token::Function),
            Self::Type => theme.token(Token::Type),
            Self::Keyword => theme.token(Token::Keyword),
            Self::Statement => theme.token(Token::Statement),
            Self::String => theme.token(Token::String),
            Self::Number => theme.token(Token::Number),
            Self::Constant => theme.token(Token::Constant),
            Self::Preprocessor => theme.token(Token::Preprocessor),
            Self::Info => theme.info,
            Self::Warning => theme.warning,
            Self::Error => theme.error,
        }
    }
}

/// Glyph and tint for a file, by well-known name first and then by extension.
pub fn file(path: &Path) -> (char, Tone) {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    match name.as_str() {
        "cargo.toml" | "cargo.lock" => return ('\u{e7a8}', Tone::Constant),
        "package.json" | "package-lock.json" => return ('\u{e616}', Tone::Error),
        "dockerfile" => return ('\u{e650}', Tone::Info),
        "makefile" => return ('\u{e673}', Tone::Secondary),
        ".gitignore" | ".gitattributes" | ".gitmodules" => return ('\u{e702}', Tone::Constant),
        "license" | "license.md" | "license.txt" | "copying" => {
            return ('\u{e60a}', Tone::Type);
        }
        _ => {}
    }

    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    match extension.as_str() {
        "rs" => ('\u{e7a8}', Tone::Constant),
        "py" | "pyi" => ('\u{e606}', Tone::Function),
        "js" | "mjs" | "cjs" => ('\u{e60c}', Tone::Type),
        "jsx" | "tsx" => ('\u{e625}', Tone::Preprocessor),
        "ts" | "mts" | "cts" => ('\u{e628}', Tone::Info),
        "json" | "jsonc" => ('\u{e60b}', Tone::Type),
        "toml" => ('\u{e6b2}', Tone::Muted),
        "yml" | "yaml" => ('\u{e6a8}', Tone::Statement),
        "md" | "markdown" => ('\u{e609}', Tone::Info),
        "html" | "htm" => ('\u{e60e}', Tone::Constant),
        "css" => ('\u{e614}', Tone::Function),
        "scss" | "sass" => ('\u{e603}', Tone::Statement),
        "go" => ('\u{e627}', Tone::Preprocessor),
        "c" | "h" => ('\u{e649}', Tone::Function),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => ('\u{e646}', Tone::Function),
        "cs" => ('\u{e648}', Tone::Keyword),
        "java" => ('\u{e66d}', Tone::Constant),
        "kt" | "kts" => ('\u{e634}', Tone::Keyword),
        "swift" => ('\u{e699}', Tone::Constant),
        "lua" => ('\u{e620}', Tone::Function),
        "rb" => ('\u{e605}', Tone::Error),
        "php" => ('\u{e608}', Tone::Keyword),
        "zig" => ('\u{e6a9}', Tone::Number),
        "vue" => ('\u{e6a0}', Tone::String),
        "svelte" => ('\u{e697}', Tone::Constant),
        "sh" | "bash" | "zsh" | "fish" => ('\u{e691}', Tone::String),
        "ps1" | "psm1" | "psd1" => ('\u{e683}', Tone::Info),
        "xml" | "xaml" | "csproj" => ('\u{e619}', Tone::Number),
        "svg" => ('\u{e698}', Tone::Number),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" => ('\u{e60d}', Tone::Keyword),
        "lock" => ('\u{e672}', Tone::Muted),
        "sql" | "db" | "sqlite" => ('\u{e64d}', Tone::Type),
        "ini" | "cfg" | "conf" | "env" => ('\u{e615}', Tone::Muted),
        "txt" | "log" => ('\u{e612}', Tone::Muted),
        _ => (FILE, Tone::Muted),
    }
}

/// Glyph for an LSP CompletionItemKind (one-based protocol number).
pub fn completion_kind(kind: u64) -> char {
    match kind {
        1 => '\u{ea93}',
        2..=4 => '\u{ea8c}',
        5 => '\u{eb5f}',
        6 => '\u{ea88}',
        7 => '\u{eb5b}',
        8 => '\u{eb61}',
        9 => '\u{ea8b}',
        10 => '\u{eb65}',
        11 | 12 => '\u{ea96}',
        13 => '\u{ea95}',
        14 => '\u{eb62}',
        15 => SNIPPET,
        16 => '\u{eb5c}',
        17 => '\u{eb60}',
        18 => REFERENCES,
        19 => FOLDER,
        20 => '\u{eb5e}',
        21 => '\u{eb5d}',
        22 => '\u{ea91}',
        23 => '\u{ea86}',
        24 => '\u{eb64}',
        25 => '\u{ea92}',
        _ => SYMBOL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_map_by_name_then_extension_case_insensitively() {
        assert_eq!(file(Path::new("src/main.rs")), ('\u{e7a8}', Tone::Constant));
        assert_eq!(file(Path::new("Cargo.toml")).0, '\u{e7a8}');
        assert_eq!(file(Path::new("README.MD")).0, '\u{e609}');
        assert_eq!(file(Path::new("config.toml")).0, '\u{e6b2}');
        assert_eq!(file(Path::new("notes")), (FILE, Tone::Muted));
        assert_eq!(file(Path::new("")), (FILE, Tone::Muted));
    }

    #[test]
    fn completion_kinds_share_glyphs_by_meaning() {
        assert_eq!(completion_kind(2), completion_kind(3));
        assert_eq!(completion_kind(15), SNIPPET);
        assert_eq!(completion_kind(0), SYMBOL);
        assert_eq!(completion_kind(99), SYMBOL);
    }
}
