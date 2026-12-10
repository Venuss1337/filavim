//! Floating popup surfaces: completion, pickers, context menus, information and the
//! documentation and signature companions. Services owns rows and selection; this
//! module presents them and records the drawn bounds for pointer routing.
use super::*;
use crate::gui::{
    design::{self, GAP, Metrics, radius, space},
    icons::{self, Tone},
    popup::{Presentation, Rect, place},
    project_state::RecentKind,
    services::{Choice, GitChoice, Kind, Panel, Row},
};
use std::path::Path;

/// Visible rows of a completion list. Its height stays fixed while typing so the
/// list does not jump as candidates come and go.
const COMPLETION_ROWS: usize = 8;
/// Visible rows of a picker before it scrolls.
const PICKER_ROWS: usize = 9;
/// Total height of a documentation preview that replaced its list.
const PREVIEW_HEIGHT: f32 = 300.;

/// How the location rows of a panel are laid out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Listing {
    /// File name first, then its folder.
    Files,
    /// Matched line first, then where it was found.
    Grep,
    /// Symbol names in code type.
    Symbols,
    /// Severity, message and source.
    Diagnostics,
}

impl Listing {
    fn of(panel: &Panel) -> Self {
        if panel.title == "Project grep" {
            Self::Grep
        } else if panel.title == "Diagnostics" {
            Self::Diagnostics
        } else if matches!(panel.kind, Kind::DocumentSymbols | Kind::WorkspaceSymbols) {
            Self::Symbols
        } else {
            Self::Files
        }
    }
}

/// Readable titles for panels named after their protocol method.
fn display_title(title: &str) -> &str {
    match title {
        "definition" => "Definitions",
        "declaration" => "Declarations",
        "typeDefinition" => "Type definitions",
        "implementation" => "Implementations",
        "references" => "References",
        "documentSymbol" => "Document symbols",
        "workspace/symbol" => "Workspace symbols",
        "codeAction" => "Code actions",
        "rename" => "Rename",
        title => title,
    }
}

/// Splits `"Title · hint · hint"` into a title and the remaining hints.
fn split_title(title: &str) -> (&str, Option<&str>) {
    match title.split_once(" · ") {
        Some((title, rest)) => (title, Some(rest)),
        None => (title, None),
    }
}

/// Splits a path label at its last separator into the name and its folder.
fn split_path(label: &str) -> (&str, &str) {
    match label.rfind(['/', '\\']) {
        Some(index) if index + 1 < label.len() => (&label[index + 1..], &label[..index]),
        _ => (label, ""),
    }
}

/// Severity, message and source of a diagnostic label (see `Diagnostic::label`).
fn diagnostic_parts(label: &str) -> Option<(u32, &str, &str)> {
    let (severity, rest) = label.strip_prefix('[')?.split_once("] ")?;
    let severity = match severity {
        "Error" => 1,
        "Warning" => 2,
        "Information" => 3,
        "Hint" => 4,
        _ => return None,
    };
    let (message, source) = rest.rsplit_once('\n').unwrap_or((rest, ""));
    Some((severity, message, source))
}

fn severity_icon(severity: u32) -> char {
    match severity {
        1 => icons::ERROR,
        2 => icons::WARNING,
        4 => icons::LIGHTBULB,
        _ => icons::INFO,
    }
}

/// Short Git status code with its tint: conflicts and deletions read as errors,
/// additions as success, untracked files stay quiet.
fn git_status(status: &str, theme: &Theme) -> (String, Hsla) {
    let code = status.trim();
    let color = if code.contains('U') || code.contains('D') {
        theme.error
    } else if code.starts_with('?') {
        theme.muted
    } else if code.contains('A') {
        theme.success
    } else if code.contains('R') || code.contains('C') {
        theme.info
    } else {
        theme.warning
    };
    let code = if code.is_empty() { "·" } else { code };
    (code.into(), color)
}

/// What Enter does with the selected row.
fn accept_label(choice: Option<&Choice>) -> &'static str {
    match choice {
        Some(Choice::Command(_)) => "Run",
        Some(Choice::Snippet(_)) => "Insert",
        Some(Choice::Action(_) | Choice::Edit(_) | Choice::ApplyReplacements) => "Apply",
        Some(Choice::Replacement(_)) => "Toggle",
        Some(Choice::Recent {
            kind: RecentKind::Project,
            ..
        }) => "Open project",
        Some(Choice::Location { .. } | Choice::Buffer(_) | Choice::Recent { .. }) => "Open",
        Some(Choice::Position(..)) => "Go to",
        Some(Choice::Git(choice)) => match choice {
            GitChoice::Refresh => "Refresh",
            GitChoice::Commit => "Commit",
            GitChoice::File { .. } => "Actions",
            GitChoice::Diff { .. } => "View diff",
            GitChoice::Stage { undo: false, .. } | GitChoice::Hunk { undo: false, .. } => "Stage",
            GitChoice::Stage { undo: true, .. } | GitChoice::Hunk { undo: true, .. } => "Unstage",
        },
        _ => "Choose",
    }
}

impl EditorView {
    pub(super) fn popups(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(AnyElement, Point<Pixels>)> {
        if self.manager_ui.open {
            return self.manager_popup(window, cx);
        }

        let viewport = window.viewport_size();
        let full = Rect {
            x: 0.,
            y: 0.,
            width: f32::from(viewport.width),
            height: f32::from(viewport.height),
        };
        self.popup.bounds.clear();

        if let Some(confirmation) = &self.confirmation {
            let dialog = self.confirmation_overlay(confirmation, viewport, cx);
            self.popup_frames += 1;
            return vec![(dialog, point(px(0.), px(0.)))];
        }

        if self.reference.is_some() {
            self.popup.unmount();
            return Vec::new();
        }

        let popup_timer = crate::perf::Timer::start();
        let Some(panel) = &self.services.panel else {
            self.popup.unmount();
            return Vec::new();
        };

        self.popup.present(panel);

        let metrics = self.metrics();
        let theme = self.theme;
        let presentation = panel.presentation;
        let preview = self.popup.documentation_only;
        let contextual = !matches!(
            presentation,
            Presentation::Picker | Presentation::InformationCentered
        );
        let caret = if contextual {
            let Some(bounds) = self.caret_bounds() else {
                self.services.dismiss();
                return Vec::new();
            };

            Some(Rect {
                x: f32::from(bounds.left()),
                y: f32::from(bounds.top()),
                width: f32::from(bounds.size.width),
                height: f32::from(bounds.size.height),
            })
        } else {
            None
        };

        // Contextual popups stay inside the editor text; centered ones use the
        // workspace between the title row and the status island.
        let bounds = if contextual {
            self.viewport
                .bounds
                .map(|b| Rect {
                    x: f32::from(b.left()),
                    y: f32::from(b.top()),
                    width: f32::from(b.size.width),
                    height: f32::from(b.size.height),
                })
                .unwrap_or(full)
        } else {
            let top = metrics.title_bar.min(full.height);
            Rect {
                x: 0.,
                y: top,
                width: full.width,
                height: (full.height - top - metrics.status_bar - 2. * GAP).max(1.),
            }
        };

        let information = matches!(
            presentation,
            Presentation::Information | Presentation::InformationCentered
        );
        let completion = presentation == Presentation::Completion && !preview;
        // Hover cards and completion stay bare so they read as part of the text;
        // everything else names itself and lists its keys.
        let headed = preview || !completion && (!contextual || !information);
        let footed = preview || !(completion || information && contextual);
        let code_size = self.model.editor.config.font_size.min(20.);
        let row_height = if presentation == Presentation::Completion {
            (code_size * 1.5).ceil() + 4.
        } else {
            (metrics.ui * 2.35).round()
        };
        let detail = panel
            .rows
            .get(panel.selected)
            .map(|r| r.detail.clone())
            .filter(|s| !s.is_empty());
        let width = if contextual { 460. } else { 720. };
        let header_height = if headed { metrics.title_bar + 1. } else { 0. };
        let footer_height = if footed { metrics.status_bar + 1. } else { 0. };

        let height = if preview {
            PREVIEW_HEIGHT
        } else if information && panel.kind == Kind::Signature {
            let lines = panel
                .rows
                .iter()
                .map(|row| row.label.lines().count())
                .sum::<usize>();
            lines.clamp(1, 6) as f32 * code_size * 1.5 + 2. * space::MD + 2.
        } else if information {
            // Estimate wrapped lines so short notes get a short card; long ones scroll.
            let columns = ((width - 2. * space::LG) / (code_size * 0.55)).max(8.) as usize;
            let lines = panel
                .rows
                .iter()
                .take(100)
                .flat_map(|row| row.label.lines())
                .map(|line| line.chars().count().div_ceil(columns).max(1))
                .sum::<usize>();
            let gaps = panel.rows.len().clamp(1, 100) - 1;
            (lines as f32 * code_size * 1.45
                + gaps as f32 * space::SM
                + 2. * space::MD
                + 2.
                + header_height
                + footer_height)
                .clamp(56., 320.)
        } else if completion {
            COMPLETION_ROWS as f32 * row_height + 2. * space::XS + 2.
        } else {
            panel.rows.len().clamp(1, PICKER_ROWS) as f32 * row_height
                + 2. * space::XS
                + header_height
                + footer_height
                + 2.
        };

        let show_documentation = detail.is_some() && !preview;
        let placement = place(bounds, caret, (width, height), show_documentation);

        let body = if preview {
            let text = detail.clone().unwrap_or_else(|| {
                if self.services.resolving_selected() {
                    "Loading documentation…".into()
                } else {
                    "No documentation supplied".into()
                }
            });
            self.information_body(
                vec![crate::gui::floating::documentation(text, theme).into_any_element()],
                code_size,
            )
        } else if information {
            let rows = panel
                .rows
                .iter()
                .take(100)
                .map(|row| self.information_row(row, &panel.title, metrics))
                .collect();
            self.information_body(rows, code_size)
        } else {
            let entity = cx.entity();
            let request = panel.request;
            let count = panel.rows.len();
            uniform_list("popup-list", count, move |range, _, cx| {
                entity.update(cx, |v, cx| {
                    range
                        .filter_map(|i| v.popup_row(i, row_height, request, metrics, cx))
                        .collect()
                })
            })
            .track_scroll(self.popup.popup_list_scroll.clone())
            .flex_1()
            .min_h(px(0.))
            .py(px(space::XS))
            .into_any_element()
        };

        let area = placement.menu;
        let origin = point(px(area.x), px(area.y));
        let dimensions = size(px(area.width), px(area.height));
        self.popup.bounds.push(Bounds::new(origin, dimensions));
        let request = panel.request;

        let surface = crate::gui::floating::frame(&theme, "floating-popup")
            .w(dimensions.width)
            .h(dimensions.height)
            .text_size(px(metrics.ui))
            .when(headed, |surface| {
                surface
                    .child(self.popup_header(panel, metrics))
                    .child(design::divider(&theme))
            })
            .child(body)
            .when(footed, |surface| {
                surface
                    .child(design::divider(&theme))
                    .child(self.popup_footer(panel, metrics))
            });
        // Pickers fade in once; popups at the caret appear at once so typing never
        // waits on an animation.
        let surface = if contextual {
            surface.into_any_element()
        } else {
            design::enter(
                surface,
                ("picker", request),
                self.model.editor.config.cursor.reduced_motion,
            )
        };

        let mut draws = vec![(surface, origin)];

        if let (Some(detail), Some(area)) = (detail, placement.documentation) {
            let origin = point(px(area.x), px(area.y));
            let dimensions = size(px(area.width), px(area.height));
            self.popup.bounds.push(Bounds::new(origin, dimensions));
            draws.push((
                crate::gui::floating::frame(&theme, "completion-documentation")
                    .w(dimensions.width)
                    .h(dimensions.height)
                    .child(
                        div()
                            .id("completion-documentation-content")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .track_scroll(&self.popup.documentation_scroll)
                            .px(px(space::LG))
                            .py(px(space::MD))
                            .font_family(FONT_FAMILY)
                            .text_size(px(code_size - 1.))
                            .text_color(theme.secondary)
                            .child(crate::gui::floating::documentation(detail, theme)),
                    )
                    .into_any_element(),
                origin,
            ));
        }

        if let (Some(signature), Some(caret)) = (&self.services.signature, caret) {
            let occupied: Vec<_> = std::iter::once(placement.menu)
                .chain(placement.documentation)
                .collect();
            let lines = signature
                .rows
                .iter()
                .map(|r| r.label.lines().count())
                .sum::<usize>()
                .clamp(1, 4);

            if let Some(area) = crate::gui::popup::assistance(
                bounds,
                caret,
                &occupied,
                lines as f32 * code_size * 1.5 + 2. * space::MD + 2.,
            ) {
                let origin = point(px(area.x), px(area.y));
                let dimensions = size(px(area.width), px(area.height));
                self.popup.bounds.push(Bounds::new(origin, dimensions));
                let rows = signature.rows.iter().take(2).map(|row| {
                    let text = match &row.choice {
                        Choice::Signature(active) => {
                            crate::gui::floating::signature(&row.label, active, theme)
                        }
                        _ => StyledText::new(row.label.clone()),
                    };
                    div().child(text)
                });
                draws.push((
                    crate::gui::floating::frame(&theme, "signature-assistance")
                        .w(dimensions.width)
                        .h(dimensions.height)
                        .child(
                            div()
                                .flex_1()
                                .min_h(px(0.))
                                .overflow_hidden()
                                .px(px(space::LG))
                                .py(px(space::MD))
                                .font_family(FONT_FAMILY)
                                .text_size(px(code_size))
                                .children(rows),
                        )
                        .into_any_element(),
                    origin,
                ));
            }
        }

        self.popup_frames += 1;
        popup_timer.finish("completion.popup_build");
        draws
    }

    /// Scrolling text body of information cards and documentation previews.
    fn information_body(&self, rows: Vec<AnyElement>, code_size: f32) -> AnyElement {
        div()
            .id("popup-content")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.popup.popup_scroll)
            .px(px(space::LG))
            .py(px(space::MD))
            .flex()
            .flex_col()
            .gap(px(space::SM))
            .font_family(FONT_FAMILY)
            .text_size(px(code_size))
            .children(rows)
            .into_any_element()
    }

    fn information_row(&self, row: &Row, title: &str, metrics: Metrics) -> AnyElement {
        let theme = self.theme;
        if title == "Diagnostics"
            && let Some((severity, message, source)) = diagnostic_parts(&row.label)
        {
            return div()
                .flex()
                .gap(px(space::MD))
                .child(div().pt(px(space::XXS + 1.)).child(design::icon(
                    severity_icon(severity),
                    metrics.icon,
                    theme.diagnostic(severity),
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(space::XXS))
                        .child(div().text_color(theme.text).child(message.to_string()))
                        .when(!source.is_empty(), |entry| {
                            entry.child(
                                div()
                                    .font_family(design::UI_FONT)
                                    .text_size(px(metrics.small))
                                    .text_color(theme.muted)
                                    .child(source.to_string()),
                            )
                        }),
                )
                .into_any_element();
        }

        div()
            .text_color(theme.text)
            .child(match &row.choice {
                Choice::Signature(ranges) => {
                    crate::gui::floating::signature(&row.label, ranges, theme)
                }
                _ => crate::gui::floating::documentation(row.label.clone(), theme),
            })
            .into_any_element()
    }

    /// Glyph and tint that name what a panel lists.
    fn panel_icon(&self, panel: &Panel) -> (char, Hsla) {
        let theme = &self.theme;
        if self.popup.documentation_only {
            return (icons::INFO, theme.info);
        }

        let listing = Listing::of(panel);
        if listing == Listing::Diagnostics {
            return (icons::WARNING, theme.warning);
        }

        match panel.rows.first().map(|row| &row.choice) {
            Some(Choice::Command(_)) => (icons::COMMAND, theme.accent),
            Some(Choice::Location { .. } | Choice::Position(..)) => match listing {
                Listing::Grep => (icons::SEARCH, theme.accent),
                Listing::Symbols => (icons::SYMBOL, theme.accent),
                _ if panel.kind == Kind::References => (icons::REFERENCES, theme.accent),
                _ => (icons::GO_TO_FILE, theme.accent),
            },
            Some(Choice::Buffer(_)) => (icons::FILES, theme.accent),
            Some(Choice::Recent {
                kind: RecentKind::Project,
                ..
            }) => (icons::REPO, theme.accent),
            Some(Choice::Recent { .. }) => (icons::HISTORY, theme.accent),
            Some(Choice::Git(_)) => (icons::SOURCE_CONTROL, theme.accent),
            Some(Choice::Snippet(_)) => (icons::SNIPPET, theme.accent),
            Some(Choice::Replacement(_) | Choice::ApplyReplacements) => {
                (icons::REPLACE, theme.accent)
            }
            Some(Choice::Action(_)) => (icons::LIGHTBULB, theme.warning),
            Some(Choice::Edit(_)) => (icons::EDIT, theme.accent),
            _ if panel.title == "Language servers" => (icons::SERVER, theme.accent),
            _ => (icons::INFO, theme.info),
        }
    }

    fn popup_header(&self, panel: &Panel, metrics: Metrics) -> impl IntoElement {
        let theme = self.theme;
        let (glyph, color) = self.panel_icon(panel);
        let (title, hints) = if self.popup.documentation_only {
            let title = if panel.presentation == Presentation::Completion {
                "Documentation"
            } else {
                "Preview"
            };
            (title, None)
        } else {
            split_title(display_title(&panel.title))
        };
        let count = (!self.popup.documentation_only && panel.rows.len() > 1)
            .then(|| format!("{} / {}", panel.selected + 1, panel.rows.len()));

        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(space::MD))
            .h(px(metrics.title_bar))
            .px(px(space::MD + 2.))
            .child(design::tile(glyph, color, metrics.icon + 8.))
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(relative(0.6))
                    .truncate()
                    .text_size(px(metrics.ui + 0.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(metrics.small))
                    .text_color(theme.muted)
                    .children(hints.map(str::to_string)),
            )
            .children(count.map(|count| design::badge(count, theme.secondary, metrics)))
    }

    fn popup_footer(&self, panel: &Panel, metrics: Metrics) -> impl IntoElement {
        let theme = self.theme;
        let mut hints: Vec<(&[&str], &str)> = Vec::new();

        if self.popup.documentation_only {
            hints.push((&["PgUp", "PgDn"], "Scroll"));
            hints.push((&["F1"], "Back"));
            hints.push((&["Esc"], "Back"));
        } else if matches!(
            panel.presentation,
            Presentation::Information | Presentation::InformationCentered
        ) {
            hints.push((&["PgUp", "PgDn"], "Scroll"));
            hints.push((&["Esc"], "Close"));
        } else {
            let selected = panel.rows.get(panel.selected);
            let choice = selected.map(|row| &row.choice);
            hints.push((&["↑", "↓"], "Select"));
            hints.push((&["Enter"], accept_label(choice)));

            match choice {
                Some(Choice::Location { .. } | Choice::Buffer(_) | Choice::Position(..)) => {
                    hints.push((&["Ctrl+Enter"], "Open beside"));
                }
                Some(Choice::Recent { .. }) => hints.push((&["Del"], "Remove")),
                Some(Choice::Replacement(_)) => {
                    hints.push((&["F2"], "Whole file"));
                    hints.push((&["Ctrl+Enter"], "Apply"));
                }
                _ => {}
            }
            if selected.is_some_and(|row| !row.detail.is_empty()) {
                hints.push((&["F1"], "Preview"));
            }
            hints.push((&["Esc"], "Close"));
        }

        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(space::LG))
            .h(px(metrics.status_bar))
            .px(px(space::MD + 2.))
            .overflow_hidden()
            .children(
                hints
                    .into_iter()
                    .map(|(keys, label)| design::hint(&theme, keys, label, metrics)),
            )
            .when(self.services.resolving_selected(), |footer| {
                footer.child(
                    div()
                        .ml_auto()
                        .flex_shrink_0()
                        .text_size(px(metrics.small))
                        .text_color(theme.muted)
                        .child("Resolving…"),
                )
            })
    }

    pub(super) fn popup_row(
        &self,
        i: usize,
        row_height: f32,
        request: u64,
        metrics: Metrics,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = self.services.panel.as_ref()?;
        if panel.request != request {
            return None;
        }

        let row = panel.rows.get(i)?;
        let content = match &row.choice {
            Choice::Completion(value) => self.completion_content(row, value, metrics),
            _ => self.choice_content(panel, row, metrics),
        };

        Some(
            div()
                .id(("popup-row", i))
                .h(px(row_height))
                .mx(px(space::XS))
                .px(px(space::MD))
                .flex()
                .items_center()
                .gap(px(space::MD))
                .rounded(px(radius::SM + 2.))
                .when(i == panel.selected, |row| {
                    row.bg(self.theme.popup_selection)
                })
                .cursor_pointer()
                .children(content)
                .on_mouse_move(cx.listener(move |v, _, _, cx| {
                    if v.services
                        .panel
                        .as_ref()
                        .is_some_and(|p| p.request == request && p.selected != i)
                    {
                        v.services.select_panel_row(request, i);
                        v.popup
                            .documentation_scroll
                            .set_offset(point(px(0.), px(0.)));
                        v.services.selection_changed(&v.model);
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();

                        if !v.services.select_panel_row(request, i) {
                            return;
                        }
                        v.services.selection_changed(&v.model);
                        v.accept_popup(w, cx);
                    }),
                )
                .into_any_element(),
        )
    }

    /// Kind glyph, the label with typed characters highlighted, and the kind name.
    fn completion_content(
        &self,
        row: &Row,
        value: &serde_json::Value,
        metrics: Metrics,
    ) -> Vec<AnyElement> {
        let theme = self.theme;
        let kind = value["kind"].as_u64().unwrap_or(0);
        let end = row.label.rfind("  · ").unwrap_or(row.label.len());
        let name = &row.label[..end];
        let kind_name = row.label.get(end + "  · ".len()..).unwrap_or_default();
        let highlights =
            crate::gui::completion::matching_ranges(name, self.services.completion_query())
                .into_iter()
                .map(|range| {
                    (
                        range,
                        HighlightStyle {
                            color: Some(theme.matched),
                            font_weight: Some(FontWeight::BOLD),
                            ..Default::default()
                        },
                    )
                });

        vec![
            design::icon(
                icons::completion_kind(kind),
                metrics.icon,
                theme.completion_kind(kind as usize),
            )
            .into_any_element(),
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(FONT_FAMILY)
                .text_size(px(self.model.editor.config.font_size.min(20.)))
                .child(StyledText::new(name.to_string()).with_highlights(highlights))
                .into_any_element(),
            div()
                .flex_shrink_0()
                .text_size(px(metrics.small))
                .text_color(theme.muted)
                .child(kind_name.to_string())
                .into_any_element(),
        ]
    }

    /// File name with any `:line:column` suffix, and its folder relative to the project.
    fn location_parts(&self, path: &Path, label: &str) -> (String, String) {
        let full = path.display().to_string();
        let (Some(suffix), Some(name)) = (label.strip_prefix(&full), path.file_name()) else {
            let (name, folder) = split_path(label);
            return (name.into(), folder.into());
        };

        let folder = path.parent().map_or_else(String::new, |parent| {
            crate::lsp::workspace::relative_path(parent, &self.services.root).map_or_else(
                || crate::paths::display_path(parent),
                |relative| relative.to_string_lossy().replace('\\', "/"),
            )
        });
        (format!("{}{suffix}", name.to_string_lossy()), folder)
    }

    /// Icon, label and trailing detail for picker and menu rows.
    fn choice_content(&self, panel: &Panel, row: &Row, metrics: Metrics) -> Vec<AnyElement> {
        let theme = self.theme;
        let listing = Listing::of(panel);
        let icon =
            |glyph: char, color: Hsla| design::icon(glyph, metrics.icon, color).into_any_element();
        let file_icon = |path: &Path| {
            let (glyph, tone) = icons::file(path);
            icon(glyph, tone.color(&theme))
        };
        let label = |text: &str| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(text.to_string())
                .into_any_element()
        };
        let code = |text: &str| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(FONT_FAMILY)
                .text_size(px(metrics.ui + 0.5))
                .child(text.to_string())
                .into_any_element()
        };
        let quiet = |text: &str| {
            div()
                .flex_shrink_0()
                .max_w(relative(0.45))
                .truncate()
                .text_size(px(metrics.small))
                .text_color(theme.muted)
                .child(text.to_string())
                .into_any_element()
        };
        // The name leads; its folder follows in a quieter tone and truncates first.
        let name_and_folder = |name: &str, folder: &str| {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_baseline()
                .gap(px(space::MD))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(relative(0.7))
                        .truncate()
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(metrics.small))
                        .text_color(theme.muted)
                        .child(folder.to_string()),
                )
                .into_any_element()
        };

        if listing == Listing::Diagnostics
            && let Some((severity, message, source)) = diagnostic_parts(&row.label)
        {
            return vec![
                icon(severity_icon(severity), theme.diagnostic(severity)),
                label(message.lines().next().unwrap_or_default()),
                quiet(source),
            ];
        }

        match &row.choice {
            Choice::Command(name) => {
                let entry = super::command_palette::lookup(name);
                let keys = entry
                    .and_then(|entry| entry.binding)
                    .and_then(|(mode, action)| self.model.keymap.sequence(mode, action))
                    .map(design::keycap_labels)
                    .unwrap_or_default();
                let trailing = if keys.is_empty() {
                    quiet(&format!(":{name}"))
                } else {
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(space::XXS + 1.))
                        .children(keys.iter().map(|key| design::keycap(&theme, key, metrics)))
                        .into_any_element()
                };
                vec![
                    icon(
                        entry.map_or(icons::COMMAND, |entry| entry.icon),
                        theme.accent,
                    ),
                    label(&row.label),
                    trailing,
                ]
            }
            Choice::Location { path, .. } => match listing {
                Listing::Grep => {
                    let (location, excerpt) =
                        row.label.split_once("  ").unwrap_or(("", &row.label));
                    vec![file_icon(path), code(excerpt.trim()), quiet(location)]
                }
                Listing::Symbols => vec![
                    icon(icons::SYMBOL, theme.token(crate::syntax::Token::Function)),
                    code(&row.label),
                    quiet(&row.detail),
                ],
                _ => {
                    let (name, folder) = self.location_parts(path, &row.label);
                    vec![file_icon(path), name_and_folder(&name, &folder)]
                }
            },
            Choice::Position(..) => vec![
                icon(icons::SYMBOL, theme.token(crate::syntax::Token::Function)),
                code(&row.label),
                quiet(&row.detail),
            ],
            Choice::Buffer(id) => {
                let path = self
                    .model
                    .get(*id)
                    .and_then(|editor| editor.buffer.path.as_deref());
                let (name, folder) = match path {
                    Some(path) => self.location_parts(path, &row.label),
                    None => (row.label.clone(), String::new()),
                };
                let mut content = vec![
                    path.map_or_else(|| icon(icons::FILE, Tone::Muted.color(&theme)), file_icon),
                    name_and_folder(&name, &folder),
                ];
                // Services describe unsaved buffers in the detail.
                if !row.detail.is_empty() {
                    content.push(
                        div()
                            .flex_shrink_0()
                            .size(px(7.))
                            .rounded_full()
                            .bg(theme.accent)
                            .into_any_element(),
                    );
                }
                content
            }
            Choice::Recent { kind, path } => {
                let (name, folder) = split_path(&row.label);
                let mut content = vec![
                    match kind {
                        RecentKind::Project => icon(icons::REPO, theme.accent),
                        RecentKind::File => file_icon(path),
                    },
                    name_and_folder(name, folder),
                ];
                if !row.detail.is_empty() {
                    content.push(
                        design::badge(row.detail.clone(), theme.muted, metrics).into_any_element(),
                    );
                }
                content
            }
            Choice::Git(GitChoice::File { path, status }) => {
                let (code, color) = git_status(status, &theme);
                let (name, folder) = split_path(&row.label);
                vec![
                    div()
                        .flex_shrink_0()
                        .w(px(metrics.icon + space::LG))
                        .flex()
                        .justify_center()
                        .child(design::badge(code, color, metrics))
                        .into_any_element(),
                    file_icon(path),
                    name_and_folder(name, folder),
                ]
            }
            Choice::Git(choice) => {
                let (glyph, color) =
                    match choice {
                        GitChoice::Refresh => (icons::REFRESH, theme.secondary),
                        GitChoice::Commit => (icons::COMMIT, theme.accent),
                        GitChoice::Diff { .. } => (icons::DIFF, theme.info),
                        GitChoice::Stage { undo: false, .. }
                        | GitChoice::Hunk { undo: false, .. } => (icons::ADD, theme.success),
                        GitChoice::Stage { undo: true, .. }
                        | GitChoice::Hunk { undo: true, .. } => (icons::REMOVE, theme.warning),
                        GitChoice::File { .. } => (icons::FILE, theme.muted),
                    };
                vec![icon(glyph, color), label(&row.label)]
            }
            Choice::Snippet(_) => vec![icon(icons::SNIPPET, theme.accent), label(&row.label)],
            Choice::Replacement(index) => {
                let checked = self.replacement.selected(*index);
                let side = metrics.icon;
                vec![
                    div()
                        .flex_shrink_0()
                        .size(px(side))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(radius::SM))
                        .border_1()
                        .map(|check| {
                            if checked {
                                check
                                    .bg(theme.accent)
                                    .border_color(theme.accent)
                                    .child(design::icon(icons::CHECK, side - 4., theme.on_accent))
                            } else {
                                check.border_color(theme.muted)
                            }
                        })
                        .into_any_element(),
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(FONT_FAMILY)
                        .text_size(px(metrics.ui + 0.5))
                        .text_color(if checked { theme.text } else { theme.muted })
                        .child(row.label.clone())
                        .into_any_element(),
                ]
            }
            Choice::ApplyReplacements => vec![
                icon(icons::CHECK, theme.success),
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(row.label.clone())
                    .into_any_element(),
                quiet(&row.detail),
            ],
            Choice::Action(_) => vec![icon(icons::LIGHTBULB, theme.warning), label(&row.label)],
            Choice::Edit(_) => vec![icon(icons::EDIT, theme.accent), label(&row.label)],
            Choice::Text | Choice::Completion(_) | Choice::Signature(_) => vec![
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.secondary)
                    .child(row.label.clone())
                    .into_any_element(),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI's glob exports its own `test` attribute.
    use std::prelude::v1::test;

    #[test]
    fn labels_split_into_presentable_parts() {
        assert_eq!(
            split_title("Recent files · Delete removes an entry"),
            ("Recent files", Some("Delete removes an entry"))
        );
        assert_eq!(split_title("Commands"), ("Commands", None));
        assert_eq!(display_title("workspace/symbol"), "Workspace symbols");
        assert_eq!(display_title("Buffers"), "Buffers");

        assert_eq!(split_path("src/gui/view.rs"), ("view.rs", "src/gui"));
        assert_eq!(split_path(r"C:\work\main.rs"), ("main.rs", r"C:\work"));
        assert_eq!(split_path("Cargo.toml"), ("Cargo.toml", ""));
        assert_eq!(split_path("trailing/"), ("trailing/", ""));
    }

    #[test]
    fn diagnostic_labels_split_into_severity_message_and_source() {
        assert_eq!(
            diagnostic_parts("[Warning] unused\nvariable\nrust-analyzer · 1:2"),
            Some((2, "unused\nvariable", "rust-analyzer · 1:2"))
        );
        assert_eq!(diagnostic_parts("[Error] bare"), Some((1, "bare", "")));
        assert_eq!(diagnostic_parts("[Other] text"), None);
        assert_eq!(diagnostic_parts("No diagnostics on this line"), None);
    }

    #[test]
    fn enter_names_what_the_selected_row_does() {
        assert_eq!(accept_label(Some(&Choice::Command("Files".into()))), "Run");
        assert_eq!(
            accept_label(Some(&Choice::Git(GitChoice::Commit))),
            "Commit"
        );
        assert_eq!(accept_label(Some(&Choice::Replacement(0))), "Toggle");
        assert_eq!(accept_label(None), "Choose");
    }
}
