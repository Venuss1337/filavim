//! Status island, floating command capsule and key help.
//!
//! The status island reports editor state (mode, pending keys, document, feedback,
//! activity, search, diagnostics and position). Command-line input floats in a capsule
//! above the editor island while the editor is in Command mode; its text is still
//! shaped and painted by `rendering`, which also publishes the command-line caret.
use super::*;
use crate::gui::{
    design::{self, GAP, Metrics, radius, space},
    icons::{self, Tone},
};

/// Diagnostic totals of the active document by severity.
#[derive(Default)]
struct DiagnosticCounts {
    errors: usize,
    warnings: usize,
    other: usize,
}

impl EditorView {
    pub(super) fn status_island(&self, metrics: Metrics, cx: &Context<Self>) -> impl IntoElement {
        let editor = &self.model.editor;
        let theme = self.theme;
        let mode = theme.mode(editor.mode);
        let pending = self.model.keymap.pending();

        design::island(&theme, theme.sidebar)
            .mx(px(GAP))
            .my(px(GAP))
            .h(px(metrics.status_bar))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(space::MD))
            .pl(px(space::XS + 1.))
            .pr(px(space::MD))
            .text_size(px(metrics.small + 0.5))
            .text_color(theme.secondary)
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(metrics.status_bar - 10.))
                    .px(px(space::SM + 2.))
                    .flex()
                    .items_center()
                    .rounded(px(radius::SM + 1.))
                    .bg(mode.opacity(0.16))
                    .text_color(mode)
                    .text_size(px(metrics.small - 0.5))
                    .font_weight(FontWeight::BOLD)
                    .child(editor.mode.label()),
            )
            .when(!pending.is_empty(), |status| {
                status.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(space::XXS + 1.))
                        .children(
                            design::keycap_labels(pending)
                                .iter()
                                .map(|key| design::keycap(&theme, key, metrics)),
                        )
                        .child(div().text_color(theme.muted).child("…")),
                )
            })
            .child(self.status_document(metrics, cx))
            .child(self.status_message(metrics))
            .children(self.status_activity(metrics))
            .children(self.status_search(metrics))
            .children(self.language_tool_status(metrics, cx))
            .child(self.status_diagnostics(metrics, cx))
            .child(div().flex_shrink_0().whitespace_nowrap().child(format!(
                "Ln {}, Col {}",
                editor.buffer.row() + 1,
                editor.buffer.column(editor.config.tab_width) + 1
            )))
    }

    /// Active document; clicking reveals it in the explorer.
    fn status_document(&self, metrics: Metrics, cx: &Context<Self>) -> impl IntoElement {
        let buffer = &self.model.editor.buffer;
        let theme = self.theme;
        let (glyph, tone) = buffer
            .path
            .as_deref()
            .map_or((icons::FILE, Tone::Muted), icons::file);
        let (directory, name) = match &buffer.path {
            Some(path) => {
                let shown = self.display_path(path);
                match shown.rsplit_once('/') {
                    Some((directory, name)) => (format!("{directory}/"), name.to_string()),
                    None => (String::new(), shown),
                }
            }
            None => (String::new(), "Untitled".into()),
        };
        let hover = theme.hover;

        div()
            .id("status-document")
            .flex()
            .flex_shrink()
            .min_w(px(0.))
            .max_w(relative(0.45))
            .items_center()
            .gap(px(space::SM))
            .px(px(space::SM))
            .h(px(metrics.status_bar - 10.))
            .rounded(px(radius::SM + 1.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(design::icon(glyph, metrics.icon - 2., tone.color(&theme)))
            .child(div().min_w_0().truncate().child(
                StyledText::new(format!("{directory}{name}")).with_highlights([(
                    directory.len()..directory.len() + name.len(),
                    HighlightStyle {
                        color: Some(theme.text),
                        ..Default::default()
                    },
                )]),
            ))
            .when(buffer.dirty(), |document| {
                document.child(
                    div()
                        .flex_shrink_0()
                        .w(px(7.))
                        .h(px(7.))
                        .rounded_full()
                        .bg(theme.accent),
                )
            })
            .on_click(cx.listener(|v, _, window, cx| {
                v.focus(window, cx);
                v.command("ExplorerReveal".into(), window, cx);
            }))
    }

    /// Command feedback from the editor core; errors carry an icon and color.
    fn status_message(&self, metrics: Metrics) -> impl IntoElement {
        let editor = &self.model.editor;
        let theme = self.theme;
        let error = editor.error && !editor.message.is_empty();

        div()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .gap(px(space::XS + 1.))
            .text_color(if error { theme.error } else { theme.secondary })
            .when(error, |message| {
                message.child(design::icon(icons::ERROR, metrics.icon - 2., theme.error))
            })
            .child(div().min_w_0().truncate().child(editor.message.clone()))
    }

    fn status_activity(&self, metrics: Metrics) -> Option<impl IntoElement> {
        let label = if let Some(status) = self.services.workspace_status() {
            status
        } else if self.files.has_pending_job() || self.tool_busy {
            "Working…".into()
        } else {
            return None;
        };

        Some(
            div()
                .flex()
                .flex_shrink_0()
                .max_w(px(320.))
                .items_center()
                .gap(px(space::XS + 1.))
                .child(design::icon(
                    icons::SYNC,
                    metrics.icon - 2.,
                    self.theme.info,
                ))
                .child(div().min_w_0().truncate().child(label)),
        )
    }

    fn status_search(&self, metrics: Metrics) -> Option<impl IntoElement> {
        let editor = &self.model.editor;
        if editor.last_search.is_empty() {
            return None;
        }

        let (label, color) = if editor.search_error {
            ("Invalid search".to_string(), self.theme.error)
        } else if editor.search_revision != editor.buffer.revision {
            ("Updating…".to_string(), self.theme.muted)
        } else {
            let position = editor
                .search_ranges
                .binary_search_by_key(&editor.buffer.cursor, |range| range.start)
                .ok()
                .map_or(0, |index| index + 1);
            (
                format!("{position}/{}", editor.search_ranges.len()),
                self.theme.secondary,
            )
        };

        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(space::XS + 1.))
                .text_color(color)
                .child(design::icon(icons::SEARCH, metrics.icon - 2., color))
                .child(label),
        )
    }

    fn diagnostic_counts(&self) -> DiagnosticCounts {
        let editor = &self.model.editor;
        let mut counts = DiagnosticCounts::default();
        for report in self
            .services
            .current_diagnostics(editor.document_id, editor.buffer.revision)
        {
            for diagnostic in report.items {
                match diagnostic.severity {
                    1 => counts.errors += 1,
                    2 => counts.warnings += 1,
                    _ => counts.other += 1,
                }
            }
        }
        counts
    }

    /// Counts by severity; clicking lists every diagnostic of the document.
    fn status_diagnostics(&self, metrics: Metrics, cx: &Context<Self>) -> impl IntoElement {
        let counts = self.diagnostic_counts();
        let theme = self.theme;
        let hover = theme.hover;
        let count = |glyph: char, value: usize, color: Hsla| {
            let color = if value > 0 { color } else { theme.muted };
            div()
                .flex()
                .items_center()
                .gap(px(space::XS))
                .text_color(color)
                .child(design::icon(glyph, metrics.icon - 2., color))
                .child(value.to_string())
        };

        div()
            .id("status-diagnostics")
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(space::MD))
            .px(px(space::SM))
            .h(px(metrics.status_bar - 10.))
            .rounded(px(radius::SM + 1.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(count(icons::ERROR, counts.errors, theme.error))
            .child(count(icons::WARNING, counts.warnings, theme.warning))
            .when(counts.other > 0, |status| {
                status.child(count(icons::INFO, counts.other, theme.info))
            })
            .on_click(cx.listener(|v, _, window, cx| {
                v.focus(window, cx);
                v.command("DiagnosticsAll".into(), window, cx);
            }))
    }

    /// Command-line input, floating above the bottom of the editor island.
    pub(super) fn command_capsule(
        &self,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let editor = &self.model.editor;
        if editor.mode != Mode::Command {
            return None;
        }

        let text = format!(
            "{}{}",
            if editor.searching { "/" } else { ":" },
            editor.command
        );
        let (glyph, hint) = command_context(editor.searching, &editor.command);
        let show_movement =
            !editor.searching && self.model.marked.is_none() && editor.command.trim() == "set";
        let hover = self.theme.hover;
        let line_height = self.line_height();
        let prepare = cx.entity();
        let paint = cx.entity();

        Some(
            div()
                .absolute()
                .left(px(space::XL))
                .right(px(space::XL))
                .bottom(px(space::LG))
                .flex()
                .justify_center()
                .child(
                    design::floating(&self.theme)
                        .w_full()
                        .max_w(px(760.))
                        .h(px(line_height + 2. * space::MD + 2.))
                        .flex()
                        .items_center()
                        .gap(px(space::MD))
                        .px(px(space::LG))
                        .child(design::icon(glyph, metrics.icon, self.theme.accent))
                        .child(
                            div().flex_1().min_w_0().h(px(line_height)).child(
                                canvas(
                                    move |bounds, window, cx| {
                                        prepare.update(cx, |view, cx| {
                                            view.prepare_command(bounds, text, window, cx)
                                        })
                                    },
                                    move |_, (), window, cx| {
                                        paint.update(cx, |view, cx| view.paint_command(window, cx))
                                    },
                                )
                                .size_full(),
                            ),
                        )
                        .when(show_movement, |bar| {
                            bar.child(
                                div()
                                    .id("movement-settings")
                                    .flex()
                                    .items_center()
                                    .gap(px(space::SM))
                                    .px(px(space::SM))
                                    .h(px(metrics.row))
                                    .rounded(px(radius::SM))
                                    .cursor_pointer()
                                    .text_color(self.theme.accent)
                                    .hover(move |button| button.bg(hover))
                                    .child("Movement settings")
                                    .child(design::keycap(&self.theme, "Enter", metrics))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.model.editor.command.clear();
                                        view.model.editor.set_mode(Mode::Normal);
                                        view.open_movement(window, cx);
                                    })),
                            )
                        })
                        .when(!show_movement, |bar| {
                            bar.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(metrics.small))
                                    .text_color(self.theme.muted)
                                    .whitespace_nowrap()
                                    .child(hint),
                            )
                        }),
                ),
        )
    }

    /// Bindings for everyday actions, read from the active keymap.
    pub(super) fn key_help(
        &self,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.model.editor.help {
            return None;
        }

        let keymap = &self.model.keymap;
        let keys = |actions: &[Action]| -> Vec<String> {
            actions
                .iter()
                .filter_map(|action| keymap.sequence(Mode::Normal, *action))
                .flat_map(design::keycap_labels)
                .collect()
        };
        let rows: Vec<(Vec<String>, &str)> = vec![
            (
                keys(&[Action::Up, Action::Left, Action::Down, Action::Right]),
                "Move",
            ),
            (keys(&[Action::Insert]), "Insert"),
            (keys(&[Action::Visual]), "Visual selection"),
            (keys(&[Action::Undo]), "Undo"),
            (keys(&[Action::Redo]), "Redo"),
            (keys(&[Action::Save]), "Save"),
            (keys(&[Action::Command]), "Command line"),
            (keys(&[Action::Palette]), "All commands"),
            (keys(&[Action::FindFiles]), "Find files"),
            (vec![":e".into()], "Open a path"),
            (vec![":q".into()], "Close document"),
            (vec!["Esc".into()], "Close this help"),
        ];
        let theme = self.theme;

        Some(
            design::floating(&theme)
                .absolute()
                .right(px(space::LG))
                .bottom(px(space::LG))
                .w(px(300.))
                .p(px(space::LG))
                .flex()
                .flex_col()
                .gap(px(space::SM))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(space::MD))
                        .mb(px(space::XS))
                        .child(design::tile(
                            icons::KEYBOARD,
                            theme.accent,
                            metrics.icon + 10.,
                        ))
                        .child(
                            div()
                                .text_size(px(metrics.title))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Keys"),
                        ),
                )
                .children(rows.into_iter().filter(|(keys, _)| !keys.is_empty()).map(
                    |(keys, label)| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(space::MD))
                            .child(
                                div()
                                    .text_size(px(metrics.small + 0.5))
                                    .text_color(theme.secondary)
                                    .child(label),
                            )
                            .child(div().flex().gap(px(space::XXS + 1.)).children(
                                keys.iter().map(|key| design::keycap(&theme, key, metrics)),
                            ))
                    },
                ))
                .child(
                    div()
                        .id("quick-help-reference")
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(space::SM))
                        .p(px(space::SM))
                        .mt(px(space::XS))
                        .rounded(px(radius::MD))
                        .text_color(theme.accent)
                        .cursor_pointer()
                        .hover(move |button| button.bg(theme.hover))
                        .child("Open reference")
                        .child(design::keycap(&theme, "Enter", metrics))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_reference(window, cx);
                        })),
                ),
        )
    }
}

/// Icon and hint for the command being typed, from its well-known prefix.
fn command_context(searching: bool, command: &str) -> (char, &'static str) {
    if searching {
        return (icons::SEARCH, "Enter searches · Esc cancels");
    }

    let name = command.split_whitespace().next().unwrap_or_default();
    match name {
        "Files" => (icons::GO_TO_FILE, "Enter finds matching files"),
        "Grep" => (icons::SEARCH, "Enter searches the project"),
        "find" | "find-regex" => (icons::SEARCH, "Enter finds in this document"),
        "replace" | "replace-all" => (icons::REPLACE, "Enter replaces in this document"),
        "ProjectReplace" | "ProjectReplaceRegex" => (icons::REPLACE, "Enter previews matches"),
        "ReplaceWith" => (icons::REPLACE, "Enter previews replacements"),
        "GitCommit" => (icons::COMMIT, "Enter commits staged changes"),
        "NewFile" => (icons::NEW_FILE, "Enter creates the file"),
        "NewDirectory" => (icons::NEW_FOLDER, "Enter creates the folder"),
        "RenameEntry" => (icons::EDIT, "Enter renames the entry"),
        "Rename" => (icons::EDIT, "Enter renames the symbol"),
        "set" => (icons::GEAR, "key=value · Enter saves"),
        _ => (icons::COMMAND, "Enter runs · Esc cancels"),
    }
}

#[cfg(test)]
mod tests {
    use super::command_context;
    use crate::gui::icons;

    #[test]
    fn command_capsule_hints_follow_the_typed_command() {
        assert_eq!(command_context(true, "anything").0, icons::SEARCH);
        assert_eq!(command_context(false, "Files main").0, icons::GO_TO_FILE);
        assert_eq!(command_context(false, "GitCommit ").0, icons::COMMIT);
        assert_eq!(command_context(false, "").0, icons::COMMAND);
        assert_eq!(command_context(false, "w").0, icons::COMMAND);
    }
}
