# Third-party notices

FilaVim is licensed under GPL-3.0-only. Third-party components retain their own licenses. [FilaVim license](LICENSE).

## Native editor

| Component | Provenance and license |
| --- | --- |
| Neovide cursor motion | The native [cursor implementation](src/gui/cursor.rs) adapts independent corner timing, normalized directional alignment, short-movement classification and an analytical critically damped spring. Copyright (c) 2023 Neovide Contributors, MIT. [Cursor renderer](https://github.com/neovide/neovide/blob/71bac1169d5ab7402681d06e9400ad67da69b320/src/renderer/cursor_renderer/mod.rs), [animation utilities](https://github.com/neovide/neovide/blob/71bac1169d5ab7402681d06e9400ad67da69b320/src/renderer/animation_utils.rs), [MIT notice](LICENSES/neovide-MIT.txt). |
| Cyberdream | The palette, highlight roles and blend logic derive from Scott McKendry’s Cyberdream.nvim, including `lua/cyberdream/colors.lua`, `util.lua` and the base, Tree-sitter and completion/picker extensions. [Upstream](https://github.com/scottmckendry/cyberdream.nvim), [MIT notice](assets/licenses/cyberdream-MIT.txt). |
| Rosé Pine Moon | The Moon theme uses the official 15-role palette by mvllow. [Palette](https://rosepinetheme.com/palette/), [MIT notice](assets/licenses/rose-pine-palette-MIT.txt). |
| GPUI | Zed Industries’ `gpui` 0.2.2 crate is licensed under Apache-2.0. [Upstream](https://github.com/zed-industries/zed), [license](LICENSES/GPUI-Apache-2.0.txt). |
| Agave Nerd Font Mono | The unmodified Regular face is embedded under SIL OFL 1.1. The source revision and checksum are recorded with the font. [Provenance](assets/fonts/README.md), [OFL](assets/fonts/OFL.txt), [Nerd Fonts notices](assets/fonts/NERD-FONTS-LICENSE). |
| Tree-sitter and grammars | Tree-sitter and the locked Rust, Python, JavaScript, TypeScript, JSON, C, C++, HTML, CSS, SCSS, Less, YAML, TOML, Lua and Go grammar packages are MIT-licensed. Cargo builds their parsers and any scanners into the application. Versions are in [Cargo.lock](Cargo.lock) and each package carries its upstream terms. SCSS is pinned to the [upstream MSVC fix](https://github.com/tree-sitter-grammars/tree-sitter-scss/commit/9ab738d22bb248771d42e8678d1a307d14990df1). |
| Terminal emulation | `alacritty_terminal` 0.26.0 provides the grid, selection and VT behavior. Its VTE 0.15.0 dependency parses terminal input under Apache-2.0 or MIT. [Alacritty license](LICENSES/alacritty-terminal-Apache-2.0.txt), [VTE Apache-2.0](LICENSES/vte-Apache-2.0.txt), [VTE MIT](LICENSES/vte-MIT.txt). |
| POSIX PTY | WezTerm’s `portable-pty` 0.9.0 provides the POSIX pseudoterminal and controlling shell. Copyright (c) 2018 Wez Furlong, MIT. Windows uses the system ConPTY API. [WezTerm PTY license](LICENSES/portable-pty-MIT.txt). |

Fathom is FilaVim’s own palette. The default aurora is generated in the application.

## Retired terminal edition

These notices apply to the [archived terminal sources](https://github.com/Venuss1337/filavim/tree/bf8bceea3cafead8dab0a94f04172ab3cd9c4c59), also preserved at the `archive/pre-native-cleanup` tag.

- `src/smear.rs` and related defaults in `src/config.rs` adapted the spring, gradient and terminal glyph coverage of **smear-cursor.nvim** by Son Pham-Ba (sphamba) and contributors. [Upstream revision](https://github.com/sphamba/smear-cursor.nvim/tree/f6cb57c342268177f719acc3968b9d8de3ecc969), [GPLv3 license](LICENSES/smear-cursor.nvim-GPL-3.0.txt).
- `src/pixiedust.rs` adapted Neovide’s Pixiedust particle trail. Copyright (c) 2023 Neovide Contributors, MIT. [Upstream revision](https://github.com/neovide/neovide/blob/4caa65a968ce03624978a45c3605424a56f26d90/src/renderer/cursor_renderer/cursor_vfx.rs), [MIT notice](LICENSES/neovide-MIT.txt).

## Before distributing binaries

- Provide the GPLv3 license, preserve notices, and deliver or offer the exact Corresponding Source using an applicable GPLv3 section 6 method. Include the sources and scripts needed to generate, install and run the distributed work as the license requires. Evaluate whether Installation Information is required for the chosen distribution. [GPLv3](LICENSE).
- Audit the locked dependency graph for each shipped target and feature set. Include applicable license texts, copyright and attribution notices, and satisfy dependency-specific source requirements, including the MPL-2.0 covered source for `nucleo` and `nucleo-matcher`. Include the font’s OFL and Nerd Fonts notices with the embedded font. Include the relevant terminal dependency terms and notices for the chosen native target.
- Review language servers, Node and any other runtime separately if bundled. FilaVim’s normal manager installs tools on demand under their respective upstream terms. Check each resulting package or archive for its license and notice files. Review any SDK redistribution separately if packaging SDK files.

A binary distribution audit remains open.
