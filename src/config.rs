//! Native/core settings, isolated from the terminal frontend configuration.
//!
//! [`Config::load`] reads the path selected by [`Config::path`], honoring
//! `FILAVIM_GPUI_CONFIG` for isolated tests. Parsing validates unknown fields and
//! compatibility migrations; appearance and LSP installer preferences have their
//! own modules. Loading defaults does not install tools or start services.
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};

/// TOML overrides indexed by mode, then by the literal key sequence.
pub type Keybindings = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    Beautiful,
    #[default]
    Balanced,
    Minimal,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationConfig {
    pub show_hidden: bool,
    pub respect_ignore: bool,
    pub max_files: usize,
    pub max_results: usize,
    pub grep_max_bytes: u64,
    pub preview_max_bytes: u64,
    pub debounce_ms: u64,
    pub explorer_width: u16,
}

impl Default for NavigationConfig {
    fn default() -> Self {
        Self {
            show_hidden: false,
            respect_ignore: true,
            max_files: 200_000,
            max_results: 300,
            grep_max_bytes: 8 * 1024 * 1024,
            preview_max_bytes: 512 * 1024,
            debounce_ms: 60,
            explorer_width: 28,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompletionConfig {
    pub enabled: bool,
    pub minimum_prefix: usize,
    pub matching: String,
    pub auto_trigger: bool,
    pub accept_enter: bool,
    pub accept_tab: bool,
}

impl Default for CompletionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            minimum_prefix: 1,
            matching: "fuzzy".into(),
            auto_trigger: true,
            accept_enter: true,
            accept_tab: true,
        }
    }
}

/// Cursor presentation only; never changes logical editing or modal behavior.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CursorConfig {
    pub enabled: bool,
    pub smooth: bool,
    pub smear: bool,
    pub reduced_motion: bool,
    pub duration_ms: u64,
    pub trail_size: f32,
    pub short_duration_ms: u64,
    pub animate_in_insert_mode: bool,
    pub fps: u32,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            smooth: true,
            smear: true,
            reduced_motion: false,
            duration_ms: 150,
            short_duration_ms: 40,
            trail_size: 1.0,
            animate_in_insert_mode: true,
            fps: 120,
        }
    }
}

impl CursorConfig {
    pub fn active(&self) -> bool {
        self.enabled && !self.reduced_motion && self.smooth
    }
}

/// User-level shell and scrollback options. Project state cannot start terminals.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalConfig {
    pub shell: Option<PathBuf>,
    pub args: Vec<String>,
    pub scrollback: usize,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            shell: None,
            args: Vec::new(),
            scrollback: 1000,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub lsp: crate::lsp::Config,
    pub completion: CompletionConfig,
    pub pairs: crate::pairs::Config,
    pub cursor: CursorConfig,
    pub git: crate::git::Config,
    pub navigation: NavigationConfig,
    pub terminal: TerminalConfig,
    pub restore_session: bool,
    pub syntax: bool,
    pub syntax_max_bytes: usize,
    pub tab_width: usize,
    pub expand_tabs: bool,
    pub auto_indent: bool,
    pub detect_indentation: bool,
    pub line_numbers: bool,
    pub theme_name: String,
    #[serde(skip)]
    pub appearance: crate::appearance::ThemeConfig,
    pub background: crate::appearance::BackgroundConfig,
    pub theme: BTreeMap<String, String>,
    pub keybindings: Keybindings,
    pub preset: Preset,
    pub font_size: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lsp: crate::lsp::Config::default(),
            completion: CompletionConfig::default(),
            pairs: crate::pairs::Config::default(),
            cursor: CursorConfig::default(),
            git: crate::git::Config::default(),
            navigation: NavigationConfig::default(),
            terminal: TerminalConfig::default(),
            restore_session: true,
            syntax: true,
            syntax_max_bytes: 2 * 1024 * 1024,
            tab_width: 4,
            expand_tabs: true,
            auto_indent: true,
            detect_indentation: true,
            line_numbers: true,
            theme_name: "fathom".into(),
            appearance: Default::default(),
            background: Default::default(),
            theme: BTreeMap::new(),
            keybindings: BTreeMap::new(),
            preset: Preset::Balanced,
            font_size: 18.0,
        }
    }
}

impl Config {
    /// The selected palette: `theme.name`, then the legacy `theme_name` selector.
    pub fn theme_name(&self) -> crate::appearance::ThemeName {
        self.appearance
            .name
            .or_else(|| crate::appearance::ThemeName::legacy(&self.theme_name))
            .unwrap_or_default()
    }

    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("FILAVIM_GPUI_CONFIG") {
            return p.into();
        }

        let base = if cfg!(windows) {
            std::env::var_os("APPDATA")
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
        };

        base.map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
            })
            .join("filavim-gpui/config.toml")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();

        match std::fs::read_to_string(&path) {
            Ok(s) => Self::parse(&s)
                .with_context(|| format!("Invalid configuration: {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("Cannot read {}", path.display())),
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        let mut document: toml::Value = toml::from_str(s)?;

        // Read compatibility only: obsolete particle options never enter runtime settings.
        if let Some(cursor) = document
            .get_mut("cursor")
            .and_then(toml::Value::as_table_mut)
        {
            cursor.remove("pixiedust");
            cursor.remove("intensity");
        }

        // Named appearance options share the theme table with per-role color overrides.
        let mut appearance_options = toml::map::Map::new();

        if let Some(theme) = document
            .get_mut("theme")
            .and_then(toml::Value::as_table_mut)
        {
            for key in [
                "name",
                "variant",
                "transparent",
                "saturation",
                "italic_comments",
                "surfaces",
            ] {
                if let Some(value) = theme.remove(key) {
                    appearance_options.insert(key.into(), value);
                }
            }
        }

        let appearance: crate::appearance::ThemeConfig =
            toml::Value::Table(appearance_options).try_into()?;
        let mut config: Self = document.try_into()?;
        config.appearance = appearance;
        config.validate()?;

        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.terminal.scrollback > 5000
            || self.terminal.args.len() > 64
            || self
                .terminal
                .args
                .iter()
                .any(|arg| arg.len() > 4096 || arg.contains('\0'))
            || self.terminal.shell.as_ref().is_some_and(|path| {
                path.as_os_str().is_empty()
                    || path.to_string_lossy().contains('\0')
                    || !path.is_absolute() && path.components().count() != 1
            })
            || self.terminal.shell.is_none() && !self.terminal.args.is_empty()
        {
            bail!(
                "Terminal requires a shell name or absolute executable path for args, and scrollback must be 0..5000"
            );
        }

        if self.completion.minimum_prefix > 256
            || !matches!(
                self.completion.matching.as_str(),
                "prefix" | "substring" | "fuzzy"
            )
        {
            bail!(
                "completion.minimum_prefix must be 0..256 and matching prefix, substring or fuzzy"
            );
        }

        if self.pairs.languages.values().any(|pairs| {
            pairs.len() > 32
                || pairs
                    .iter()
                    .any(|p| p.chars().count() != 2 || p.chars().any(char::is_control))
        }) {
            bail!("pairs.languages entries must contain at most 32 two-character pairs");
        }

        if !(1..=16).contains(&self.tab_width)
            || !self.font_size.is_finite()
            || !(8.0..=48.0).contains(&self.font_size)
        {
            bail!("tab_width must be 1..16 and font_size 8..48");
        }

        if !(16..=250).contains(&self.cursor.duration_ms)
            || !(16..=250).contains(&self.cursor.short_duration_ms)
            || !self.cursor.trail_size.is_finite()
            || !(0.0..=1.0).contains(&self.cursor.trail_size)
            || !(24..=120).contains(&self.cursor.fps)
        {
            bail!(
                "cursor duration_ms/short_duration_ms must be 16..250, trail_size 0..1 and fps 24..120"
            );
        }

        if crate::appearance::ThemeName::legacy(&self.theme_name).is_none() {
            bail!("Theme must be fathom, cyberdream or rose-pine-moon");
        }

        if !self.background.blur.is_finite()
            || !(0.0..=crate::appearance::MAX_BLUR).contains(&self.background.blur)
        {
            bail!(
                "background.blur must be within 0..{}",
                crate::appearance::MAX_BLUR
            );
        }
        let surface = &self.appearance.surfaces;

        if ![
            self.appearance.saturation,
            surface.editor_opacity,
            surface.popup_opacity,
            surface.sidebar_opacity,
            self.background.opacity,
            self.background.overlay_opacity,
        ]
        .into_iter()
        .all(crate::appearance::unit)
        {
            bail!("Saturation and theme/background opacity values must be finite and within 0..1");
        }

        for (key, value) in &self.theme {
            if !crate::palette::MOON
                .iter()
                .any(|(name, _)| *name == key.as_str())
                || value.len() != 7
                || !value.starts_with('#')
                || u32::from_str_radix(&value[1..], 16).is_err()
            {
                bail!("Invalid theme color {key}");
            }
        }

        if self.lsp.timeout_ms < 100
            || self.lsp.timeout_ms > 120000
            || self.lsp.debounce_ms > 2000
            || self.navigation.max_files == 0
            || self.navigation.max_files > 2_000_000
            || self.navigation.max_results == 0
            || self.navigation.max_results > 2000
            || self.navigation.grep_max_bytes == 0
            || self.navigation.preview_max_bytes == 0
            || self.lsp.servers.iter().any(|s| {
                s.name.trim().is_empty() || s.command.trim().is_empty() || s.languages.is_empty()
            })
        {
            bail!("Invalid language server/navigation limits");
        }

        let names = self
            .lsp
            .servers
            .iter()
            .map(|s| &s.name)
            .collect::<std::collections::BTreeSet<_>>();
        if names.len() != self.lsp.servers.len() {
            bail!("Duplicate server names");
        }
        crate::input::Keymap::new(self)?;

        Ok(())
    }
}
