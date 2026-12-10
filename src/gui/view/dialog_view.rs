//! Modal confirmation dialogs. `overlays` routes their keys and `files` applies the
//! answer; this module words each decision and presents its answers.
use super::*;
use crate::gui::{
    design::{self, ButtonKind, Metrics, radius, space},
    icons::{self, Tone},
};

/// Widest a dialog grows; narrower windows shrink it.
const DIALOG_WIDTH: f32 = 580.;
/// Height of a workspace dialog while its ordered changes are listed.
const EXPANDED_HEIGHT: f32 = 480.;

/// Wording and answers of a decision. An answer's index is what
/// `answer_confirmation` receives, so buttons are listed in that order.
pub(super) struct Prompt {
    glyph: char,
    tone: Tone,
    title: &'static str,
    detail: &'static str,
    pub(super) answers: &'static [(&'static str, ButtonKind)],
    /// The answer Escape gives.
    pub(super) cancel: usize,
}

impl Decision {
    pub(super) fn prompt(&self) -> Prompt {
        use ButtonKind::{Danger, Primary, Secondary};

        match self {
            Decision::Workspace { .. } => Prompt {
                glyph: icons::EDIT,
                tone: Tone::Accent,
                title: "Apply workspace edit?",
                detail: "Approval can change files on disk. Text edits stay unsaved and undoable. Reject or Escape leaves both unchanged. D shows the ordered changes.",
                answers: &[
                    ("Approve", Primary),
                    ("Reject", Secondary),
                    ("Cancel", Secondary),
                ],
                cancel: 2,
            },
            Decision::Recovery(_) => Prompt {
                glyph: icons::HISTORY,
                tone: Tone::Accent,
                title: "Recover unsaved documents?",
                detail: "Recovery opens local snapshots without overwriting disk. Later keeps the stored copies.",
                answers: &[
                    ("Recover", Primary),
                    ("Discard", Danger),
                    ("Later", Secondary),
                ],
                cancel: 2,
            },
            Decision::TerminalQuit => Prompt {
                glyph: icons::COMMAND,
                tone: Tone::Warning,
                title: "Quit with running terminals?",
                detail: "Quitting closes the shells and interrupts their attached processes. Escape keeps the sessions open.",
                answers: &[("Quit and close terminals", Danger), ("Cancel", Secondary)],
                cancel: 1,
            },
            Decision::Close => Prompt {
                glyph: icons::SAVE,
                tone: Tone::Accent,
                title: "Save changes before closing?",
                detail: "Discard loses unsaved changes. Escape cancels.",
                answers: &[
                    ("Save", Primary),
                    ("Discard", Danger),
                    ("Cancel", Secondary),
                ],
                cancel: 2,
            },
            Decision::Conflict {
                overwrite: false, ..
            } => Prompt {
                glyph: icons::WARNING,
                tone: Tone::Warning,
                title: "File changed outside FilaVim",
                detail: "Reload discards editor changes. Keep preserves both versions. Saving a copy leaves the original intact.",
                answers: &[
                    ("Reload", Danger),
                    ("Keep", Primary),
                    ("Save copy", Secondary),
                    ("Overwrite…", Danger),
                ],
                cancel: 1,
            },
            Decision::Conflict {
                overwrite: true, ..
            } => Prompt {
                glyph: icons::WARNING,
                tone: Tone::Error,
                title: "Overwrite external changes?",
                detail: "This replaces the disk version with your editor contents. Further disk changes will stop the save.",
                answers: &[("Overwrite", Danger), ("Cancel", Secondary)],
                cancel: 1,
            },
        }
    }
}

impl EditorView {
    /// The file, documents or plan a decision is about.
    fn confirmation_subject(&self, confirm: &Confirmation) -> String {
        let untitled = |path: Option<&PathBuf>| {
            path.map_or_else(|| "Untitled".into(), |path| path.display().to_string())
        };

        match &confirm.decision {
            Decision::Conflict { path, actual, .. } => {
                let disk = match actual {
                    crate::files::DiskState::Missing => "disk file is missing".into(),
                    crate::files::DiskState::Present { bytes, .. } => {
                        format!("disk: {bytes} bytes")
                    }
                };
                let editor = self
                    .model
                    .get(confirm.document)
                    .map_or(0, |e| e.buffer.text.len_bytes());
                format!("{} · {disk} · editor: {editor} bytes", path.display())
            }
            Decision::Recovery(entries) => format!(
                "{} documents: {}",
                entries.len(),
                entries
                    .iter()
                    .take(4)
                    .map(|entry| untitled(entry.path.as_ref()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Decision::Workspace { token, .. } => self
                .services
                .workspace_approval()
                .filter(|a| a.token == *token)
                .map_or_else(
                    || "Expired workspace plan".into(),
                    |a| {
                        format!(
                            "{} ordered changes · {} approval reasons",
                            a.summaries.len(),
                            a.reasons.len()
                        )
                    },
                ),
            Decision::TerminalQuit => "Terminal sessions in this window".into(),
            Decision::Close => untitled(
                self.model
                    .get(confirm.document)
                    .and_then(|e| e.buffer.path.as_ref()),
            ),
        }
    }

    pub(super) fn confirmation_overlay(
        &self,
        confirm: &Confirmation,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let metrics = self.metrics();
        let theme = self.theme;
        let prompt = confirm.decision.prompt();
        let tone = prompt.tone.color(&theme);
        let expanded = matches!(confirm.decision, Decision::Workspace { expanded: true, .. });
        let workspace = matches!(confirm.decision, Decision::Workspace { .. });
        let width = (f32::from(viewport.width) - 2. * space::XL).clamp(1., DIALOG_WIDTH);
        let max_height = (f32::from(viewport.height) - 2. * space::XL).max(1.);

        let header = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(space::LG))
            .px(px(space::XL + 2.))
            .pt(px(space::XL + 2.))
            .child(design::tile(prompt.glyph, tone, metrics.title + 20.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(space::XXS))
                    .child(
                        div()
                            .text_size(px(metrics.title))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(prompt.title),
                    )
                    .child(
                        div()
                            .text_size(px(metrics.small))
                            .text_color(theme.muted)
                            .line_clamp(2)
                            .child(self.confirmation_subject(confirm)),
                    ),
            );

        let body = div()
            .flex()
            .flex_col()
            .gap(px(space::LG))
            .px(px(space::XL + 2.))
            .pt(px(space::LG + 2.))
            .pb(px(space::XL))
            .when(expanded, |body| body.flex_1().min_h(px(0.)))
            .child(
                div()
                    .text_color(theme.secondary)
                    .line_height(relative(1.5))
                    .child(prompt.detail),
            )
            .children(self.workspace_details(&confirm.decision, metrics));

        let buttons = prompt
            .answers
            .iter()
            .enumerate()
            .map(|(i, &(label, kind))| {
                design::button(
                    &theme,
                    ("confirm-choice", i),
                    label,
                    kind,
                    i == confirm.selected,
                    metrics,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.answer_confirmation(i, cx);
                    }),
                )
            });

        let footer = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(space::LG))
            .px(px(space::XL + 2.))
            .py(px(space::LG + 2.))
            .bg(theme.hover)
            .rounded_b(px(radius::LG))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(space::LG))
                    .overflow_hidden()
                    .child(design::hint(
                        &theme,
                        &["Esc"],
                        prompt.answers[prompt.cancel].0,
                        metrics,
                    ))
                    .when(workspace, |hints| {
                        hints.child(design::hint(
                            &theme,
                            &["D"],
                            if expanded { "Hide changes" } else { "Changes" },
                            metrics,
                        ))
                    }),
            )
            .child(div().flex().gap(px(space::SM)).children(buttons));

        let card = design::floating(&theme)
            .w(px(width))
            .max_h(px(max_height))
            .when(expanded, |card| card.h(px(EXPANDED_HEIGHT.min(max_height))))
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .child(design::divider(&theme))
            .child(footer);

        // A full-window scrim keeps the decision modal; pointer presses stop here.
        let overlay = div()
            .w(viewport.width)
            .h(viewport.height)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(px(space::XL))
            .bg(theme.scrim)
            .font_family(design::UI_FONT)
            .text_size(px(metrics.ui))
            .text_color(theme.text)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(card);

        design::enter(
            overlay,
            "confirmation",
            self.model.editor.config.cursor.reduced_motion,
        )
    }

    fn workspace_details(&self, decision: &Decision, metrics: Metrics) -> Option<AnyElement> {
        let Decision::Workspace {
            token,
            expanded,
            position,
        } = *decision
        else {
            return None;
        };

        let approval = self
            .services
            .workspace_approval()
            .filter(|approval| approval.token == token)?;
        let theme = self.theme;
        let well = || {
            div()
                .rounded(px(radius::MD))
                .bg(theme.hover)
                .border_1()
                .border_color(theme.border)
                .text_size(px(metrics.small))
        };

        if !expanded {
            if approval.reasons.is_empty() {
                return None;
            }

            return Some(
                well()
                    .flex()
                    .flex_col()
                    .gap(px(space::XS))
                    .px(px(space::MD + 2.))
                    .py(px(space::MD))
                    .text_color(theme.secondary)
                    .children(approval.reasons.iter().take(3).map(|reason| {
                        div()
                            .flex()
                            .gap(px(space::SM))
                            .child(design::icon(
                                icons::SHIELD,
                                metrics.small + 2.,
                                theme.warning,
                            ))
                            .child(div().flex_1().min_w_0().child(reason.clone()))
                    }))
                    .into_any_element(),
            );
        }

        let entries: std::sync::Arc<Vec<String>> = std::sync::Arc::new(
            approval
                .reasons
                .iter()
                .map(|s| format!("Approval: {s}"))
                .chain(approval.summaries.iter().cloned())
                .collect(),
        );
        let selected = entries.get(position).cloned().unwrap_or_default();
        let (row_height, selection) = (metrics.row, theme.popup_selection);
        let list = uniform_list("workspace-operations", entries.len(), move |range, _, _| {
            range
                .map(|i| {
                    div()
                        .h(px(row_height))
                        .px(px(space::MD))
                        .flex()
                        .items_center()
                        .rounded(px(radius::SM))
                        .when(i == position, |row| row.bg(selection))
                        .child(div().min_w_0().truncate().child(entries[i].clone()))
                        .into_any_element()
                })
                .collect()
        })
        .track_scroll(self.popup.workspace_scroll.clone())
        .flex_1()
        .min_h(px(0.))
        .p(px(space::XS));

        Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .gap(px(space::MD))
                .child(well().flex().flex_col().flex_1().min_h(px(0.)).child(list))
                .child(
                    well()
                        .id("workspace-operation-details")
                        .flex_shrink_0()
                        .max_h(px(88.))
                        .overflow_y_scroll()
                        .px(px(space::MD + 2.))
                        .py(px(space::SM))
                        .font_family(FONT_FAMILY)
                        .text_color(theme.secondary)
                        .child(selected),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI's glob exports its own `test` attribute.
    use std::prelude::v1::test;

    #[test]
    fn every_decision_offers_its_escape_answer() {
        let decisions = [
            Decision::Workspace {
                token: 1,
                expanded: false,
                position: 0,
            },
            Decision::Recovery(Vec::new()),
            Decision::Close,
            Decision::TerminalQuit,
            Decision::Conflict {
                path: PathBuf::from("a.txt"),
                actual: crate::files::DiskState::Missing,
                overwrite: false,
            },
            Decision::Conflict {
                path: PathBuf::from("a.txt"),
                actual: crate::files::DiskState::Missing,
                overwrite: true,
            },
        ];

        for decision in &decisions {
            let prompt = decision.prompt();
            assert!(prompt.cancel < prompt.answers.len(), "{}", prompt.title);
            assert!(
                prompt
                    .answers
                    .iter()
                    .filter(|(_, kind)| *kind == ButtonKind::Primary)
                    .count()
                    <= 1,
                "{}",
                prompt.title
            );
        }
    }
}
