//! Visible-row shaping, hit testing, painting and cursor targets. Animation runs in CursorView.
use super::*;
use crate::gui::panes::{PaneId, ViewPosition};

const GUTTER: f32 = 68.0;
const PADDING: f32 = 12.0;

#[derive(Clone)]
pub(super) struct Row {
    pub(super) source: VisibleLine,
    pub(super) shape: ShapedLine,
    number: ShapedLine,
    active_number: ShapedLine,
    pub(super) origin: Point<Pixels>,
    search_bytes: Vec<Range<usize>>,
}

pub(super) struct Cache {
    document: u64,
    revision: u64,
    syntax_generation: Option<u64>,
    top: usize,
    left: usize,
    columns: usize,
    rows: usize,
    pub(super) lines: Vec<Row>,
    end_marker: ShapedLine,
    search: String,
}

impl Cache {
    fn matches_content(
        &self,
        editor: &crate::editor::Editor,
        left: usize,
        syntax_generation: Option<u64>,
        columns: usize,
    ) -> bool {
        self.document == editor.document_id
            && self.syntax_generation == syntax_generation
            && self.revision == editor.buffer.revision
            && self.left == left
            && self.columns == columns
            && self.search == editor.last_search
    }
}

struct CommandLine {
    line: ShapedLine,
    font_size: f32,
    color: Hsla,
    prompt: Hsla,
    pub(super) origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
}

impl EditorView {
    pub(super) fn invalidate_document_rows(&mut self, document: u64) {
        for viewport in
            std::iter::once(&mut self.viewport).chain(self.parked_viewports.values_mut())
        {
            if viewport
                .cache
                .as_ref()
                .is_some_and(|cache| cache.document == document)
            {
                viewport.cache = None;
            }
        }
    }

    pub(super) fn char_at(&self, position: Point<Pixels>) -> Option<usize> {
        self.viewport.char_at(position, self.line_height())
    }

    pub(super) fn prepare(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut position = ViewPosition::capture(&self.model.editor);
        let line_height = self.line_height();
        let page_height = self.viewport.prepare_rows(
            bounds,
            ViewportSource {
                editor: &self.model.editor,
                position: &mut position,
                line_height,
            },
            &self.services,
            &self.theme,
            window,
        );
        self.model.editor.top = position.top;
        self.model.editor.left = position.left;
        self.model.editor.page_height = page_height;
        self.prepare_editor_cursor(bounds, window, cx);
    }

    fn prepare_editor_cursor(
        &self,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let editor = &self.model.editor;
        // Command input publishes its destination later in this same prepaint.
        if editor.mode == Mode::Command {
            return;
        }

        let target = if !self.explorer.focused
            && !self.manager_ui.open
            && !self.prompt
            && self.confirmation.is_none()
            && self.model.marked.is_none()
            && matches!(editor.mode, Mode::Normal | Mode::Insert | Mode::Visual)
        {
            self.caret_bounds().and_then(|caret| {
                let row = self
                    .viewport
                    .cache
                    .as_ref()?
                    .lines
                    .iter()
                    .find(|r| r.source.row == editor.buffer.row())?;
                let x = row
                    .shape
                    .x_for_index(row.source.byte_for_char(editor.buffer.cursor));
                let width = if editor.mode == Mode::Insert {
                    px(2.)
                } else {
                    row.source
                        .boundaries
                        .iter()
                        .find(|p| p.0 > editor.buffer.cursor)
                        .map_or(self.viewport.cell, |p| {
                            (row.shape.x_for_index(p.1) - x).max(self.viewport.cell)
                        })
                };

                Some(crate::gui::cursor::Geometry {
                    x: f32::from(caret.left()),
                    y: f32::from(caret.top()),
                    width: f32::from(width),
                    height: self.line_height(),
                })
            })
        } else {
            None
        };

        let scene = crate::gui::cursor_view::Scene {
            document: editor.document_id,
            pane: self.model.panes.active(),
            top: editor.top,
            left: editor.left,
            bounds,
            mode: editor.mode,
            scale: window.scale_factor(),
            font_size: editor.config.font_size,
            cell_width: f32::from(self.viewport.cell),
        };
        let clip = Bounds::new(
            point(bounds.left() + px(self.viewport.gutter), bounds.top()),
            size(
                (bounds.size.width - px(self.viewport.gutter)).max(px(0.)),
                bounds.size.height,
            ),
        );
        self.cursor.update(cx, |cursor, cx| {
            cursor.update_target(
                target,
                scene,
                &editor.config.cursor,
                self.theme.cursor,
                clip,
                cx,
            )
        });
    }

    pub(super) fn prepare_command(
        &mut self,
        bounds: Bounds<Pixels>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = &self.model.editor;
        let (prompt, color) = if editor.error {
            (self.theme.error, self.theme.error)
        } else {
            (self.theme.accent, self.theme.text)
        };

        if self.viewport.command_line.as_ref().is_none_or(|c| {
            c.line.text.as_ref() != text.as_str()
                || c.font_size != editor.config.font_size
                || c.color != color
                || c.prompt != prompt
        }) {
            // The leading `:` or `/` takes the prompt tint; the typed text stays plain.
            let prompt_len = text.chars().next().map_or(0, char::len_utf8);
            self.viewport.command_line = Some(CommandLine {
                line: shape_runs(
                    window,
                    &text,
                    editor.config.font_size,
                    &[(prompt_len, prompt), (text.len() - prompt_len, color)],
                ),
                font_size: editor.config.font_size,
                color,
                prompt,
                origin: bounds.origin,
                bounds,
            });
        }

        let Some(line) = &mut self.viewport.command_line else {
            return;
        };

        let overflow = (line.line.width - (bounds.size.width - px(2.)).max(px(0.))).max(px(0.));
        line.origin = point(bounds.left() - overflow, bounds.top());
        line.bounds = bounds;
        let target = if !self.prompt && self.confirmation.is_none() && !self.explorer.focused {
            Some(crate::gui::cursor::Geometry {
                x: f32::from(line.origin.x + line.line.width),
                y: f32::from(bounds.top()),
                width: 2.,
                height: self.line_height(),
            })
        } else {
            None
        };

        let Some(editor_bounds) = self.viewport.bounds else {
            return;
        };

        let scene = crate::gui::cursor_view::Scene {
            document: editor.document_id,
            pane: self.model.panes.active(),
            top: editor.top,
            left: editor.left,
            bounds: editor_bounds,
            mode: editor.mode,
            scale: window.scale_factor(),
            font_size: editor.config.font_size,
            cell_width: f32::from(self.viewport.cell),
        };
        self.cursor.update(cx, |cursor, cx| {
            cursor.update_target(
                target,
                scene,
                &editor.config.cursor,
                self.theme.cursor,
                bounds,
                cx,
            )
        });
    }

    pub(super) fn paint_command(&self, window: &mut Window, cx: &mut App) {
        if let Some(line) = &self.viewport.command_line {
            window.with_content_mask(
                Some(ContentMask {
                    bounds: line.bounds,
                }),
                |window| {
                    if let Err(error) =
                        line.line
                            .paint(line.origin, px(self.line_height()), window, cx)
                    {
                        eprintln!("Command paint: {error}");
                    }
                },
            );
        }
    }

    pub(super) fn caret_bounds(&self) -> Option<Bounds<Pixels>> {
        let editor = &self.model.editor;
        let bounds = self.viewport.bounds?;
        let row = self.viewport.cache.as_ref()?.lines.iter().find(|r| {
            r.source.row == editor.buffer.row()
                && editor.buffer.cursor >= r.source.start
                && editor.buffer.cursor <= r.source.end
        })?;
        let origin = point(
            row.origin.x
                + row
                    .shape
                    .x_for_index(row.source.byte_for_char(editor.buffer.cursor)),
            row.origin.y,
        );
        let caret = Bounds::new(origin, size(self.viewport.cell, px(self.line_height())));
        (caret.left() >= bounds.left() + px(self.viewport.gutter)
            && caret.left() < bounds.right()
            && caret.top() < bounds.bottom())
        .then_some(caret)
    }

    pub(super) fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.painted_frames += 1;
        #[cfg(feature = "perf")]
        self.measure_startup_paint(window);
        self.viewport.paint_rows(
            bounds,
            PanePaint {
                editor: &self.model.editor,
                cursor: Some(self.model.editor.buffer.cursor),
                selection: self.model.selection(),
                marked: self.model.marked.as_ref(),
                services: &self.services,
                theme: &self.theme,
                line_height: self.line_height(),
            },
            window,
            cx,
        );
    }

    #[cfg(feature = "perf")]
    fn measure_startup_paint(&mut self, window: &Window) {
        use crate::perf::startup_stage;

        if self.painted_frames == 1 {
            startup_stage("startup.first_editor_paint");
        }
        let Some(pending) = &mut self.files.startup_paint else {
            return;
        };
        if pending.document != self.model.id() {
            self.files.startup_paint = None;
            return;
        }
        if !pending.painted {
            startup_stage("startup.requested_document_paint");
            pending.painted = true;
        }

        if self.focus.is_focused(window)
            && !self.prompt
            && self.confirmation.is_none()
            && !self.files.quitting
        {
            startup_stage("startup.requested_document_input_ready");
            self.files.startup_paint = None;
        }
    }

    pub(super) fn prepare_pane(
        &mut self,
        id: PaneId,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == self.model.panes.active() {
            self.prepare(bounds, window, cx);
            return;
        }

        let Some((document, position)) = self.model.parked_view(id) else {
            return;
        };
        let Some(editor) = self.model.get(document) else {
            return;
        };
        let mut position = position.unwrap_or_else(|| ViewPosition::capture(editor));
        position.rebase(&editor.buffer);
        let line_height = self.line_height();
        let viewport = self
            .parked_viewports
            .entry(id)
            .or_insert_with(TextViewport::new);
        viewport.follow_cursor = false;
        viewport.prepare_rows(
            bounds,
            ViewportSource {
                editor,
                position: &mut position,
                line_height,
            },
            &self.services,
            &self.theme,
            window,
        );
        self.model.panes.get_mut(id).unwrap().position = Some(position);
    }

    pub(super) fn paint_pane(
        &mut self,
        id: PaneId,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == self.model.panes.active() {
            self.paint(bounds, window, cx);
            return;
        }

        let Some(pane) = self.model.panes.get(id) else {
            return;
        };
        let Some(editor) = self.model.get(pane.document) else {
            return;
        };
        let Some(viewport) = self.parked_viewports.get(&id) else {
            return;
        };
        let selection = pane
            .position
            .and_then(|position| {
                let anchor = position.anchor?;
                let end = anchor.max(position.cursor);
                Some(anchor.min(position.cursor)..editor.buffer.next(end))
            })
            .unwrap_or(0..0);
        viewport.paint_rows(
            bounds,
            PanePaint {
                editor,
                cursor: None,
                selection,
                marked: None,
                services: &self.services,
                theme: &self.theme,
                line_height: self.line_height(),
            },
            window,
            cx,
        );
    }
}

struct PanePaint<'a> {
    editor: &'a crate::editor::Editor,
    cursor: Option<usize>,
    selection: Range<usize>,
    marked: Option<&'a Range<usize>>,
    services: &'a crate::gui::services::Services,
    theme: &'a Theme,
    line_height: f32,
}

impl TextViewport {
    fn paint_rows(
        &self,
        bounds: Bounds<Pixels>,
        pane: PanePaint<'_>,
        window: &mut Window,
        cx: &mut Context<EditorView>,
    ) {
        let editor = pane.editor;
        let Some(cache) = &self.cache else {
            return;
        };

        let gutter = self.gutter;
        let mask = ContentMask {
            bounds: Bounds::new(
                point(bounds.left() + px(gutter), bounds.top()),
                size(
                    (bounds.size.width - px(gutter)).max(px(0.)),
                    bounds.size.height,
                ),
            ),
        };
        let selection = pane.selection;
        let cursor = pane.cursor;
        let cursor_row = cursor.map(|at| editor.buffer.text.char_to_line(at));
        let active_match = editor.search_revision == editor.buffer.revision
            && cursor.is_some_and(|at| {
                editor
                    .search_ranges
                    .binary_search_by_key(&at, |range| range.start)
                    .is_ok()
            });

        window.with_content_mask(Some(mask), |window| {
            for row in &cache.lines {
                if cursor_row == Some(row.source.row) {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left(), row.origin.y),
                            size(bounds.size.width, px(pane.line_height)),
                        ),
                        pane.theme.active_line,
                    ));
                }

                let active_match_byte = cursor
                    .filter(|at| active_match && (row.source.start..=row.source.end).contains(at))
                    .map(|at| row.source.byte_for_char(at));

                for range in &row.search_bytes {
                    let left = row.shape.x_for_index(range.start);
                    let right = row.shape.x_for_index(range.end);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(row.origin.x + left, row.origin.y),
                            size((right - left).max(px(1.)), px(pane.line_height)),
                        ),
                        if active_match_byte == Some(range.start) {
                            pane.theme.search_active
                        } else {
                            pane.theme.search
                        },
                    ));
                }

                if !selection.is_empty()
                    && selection.end > row.source.start
                    && selection.start <= row.source.end
                {
                    let start = row.shape.x_for_index(
                        row.source
                            .byte_for_char(selection.start.max(row.source.start)),
                    );
                    let end = if selection.end > row.source.end {
                        row.shape.width + self.cell
                    } else {
                        row.shape
                            .x_for_index(row.source.byte_for_char(selection.end))
                    };

                    window.paint_quad(fill(
                        Bounds::new(
                            point(row.origin.x + start, row.origin.y),
                            size((end - start).max(px(1.)), px(pane.line_height)),
                        ),
                        pane.theme.selection,
                    ));
                }

                if let Some(marked) = pane.marked
                    && marked.end > row.source.start
                    && marked.start <= row.source.end
                {
                    let start = row
                        .shape
                        .x_for_index(row.source.byte_for_char(marked.start));
                    let end = row.shape.x_for_index(row.source.byte_for_char(marked.end));
                    window.paint_quad(fill(
                        Bounds::new(
                            point(
                                row.origin.x + start,
                                row.origin.y + px(pane.line_height - 2.),
                            ),
                            size((end - start).max(px(1.)), px(1.)),
                        ),
                        pane.theme.accent,
                    ));
                }

                if let Err(error) = row
                    .shape
                    .paint(row.origin, px(pane.line_height), window, cx)
                {
                    eprintln!("Text paint: {error}");
                }
            }
        });

        if editor.config.line_numbers {
            for row in &cache.lines {
                let diagnostic = pane
                    .services
                    .current_diagnostics(editor.document_id, editor.buffer.revision)
                    .find_map(|report| {
                        let items = report.items;
                        let i =
                            items.partition_point(|d| d.range.start.line < (row.source.row as u32));
                        items
                            .get(i)
                            .filter(|d| d.range.start.line == row.source.row as u32)
                    });

                if let Some(diagnostic) = diagnostic {
                    // A rounded tick at the gutter's outer edge, centered on the row.
                    let height = (pane.line_height * 0.55).round();
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                point(
                                    bounds.left() + px(5.),
                                    row.origin.y + px((pane.line_height - height) / 2.),
                                ),
                                size(px(3.), px(height)),
                            ),
                            pane.theme.diagnostic(diagnostic.severity),
                        )
                        .corner_radii(px(1.5)),
                    );
                }

                let active = cursor_row == Some(row.source.row);
                let number = if active {
                    &row.active_number
                } else {
                    &row.number
                };

                let origin = point(
                    if active {
                        bounds.left() + px(14.)
                    } else {
                        bounds.left() + px(gutter - 14.) - number.width
                    },
                    row.origin.y,
                );
                if let Err(error) = number.paint(origin, px(pane.line_height), window, cx) {
                    eprintln!("Gutter paint: {error}");
                }
            }

            for index in cache.lines.len()..cache.rows {
                let origin = point(
                    bounds.left() + px(14.),
                    bounds.top() + index as f32 * px(pane.line_height),
                );

                if let Err(error) = cache
                    .end_marker
                    .paint(origin, px(pane.line_height), window, cx)
                {
                    eprintln!("End-of-file gutter paint: {error}");
                }
            }
        }
    }
}

fn syntax_runs(
    source: &VisibleLine,
    buffer: &crate::buffer::Buffer,
    spans: &[crate::syntax::Highlight],
    search_bytes: &[Range<usize>],
    theme: &Theme,
) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::new();

    for pair in source.boundaries.windows(2) {
        let (document_char, start) = pair[0];
        let end = pair[1].1;
        if end <= start {
            continue;
        }

        let document_byte = buffer.text.char_to_byte(document_char);
        let token = spans
            .iter()
            .find(|s| s.range.contains(&document_byte))
            .map(|s| s.token);
        let mut color = token.map_or_else(
            || {
                if source.text[start..end]
                    .chars()
                    .all(|ch| ch.is_ascii_punctuation() && ch != '_')
                {
                    theme.punctuation
                } else {
                    theme.text
                }
            },
            |token| theme.token(token),
        );
        if search_bytes.iter().any(|range| range.contains(&start)) {
            color = theme.search_text;
        }
        let mut run_font = font(FONT_FAMILY);
        if theme.italic_comments && token == Some(crate::syntax::Token::Comment) {
            run_font.style = FontStyle::Italic;
        }
        if let Some(last) = runs.last_mut()
            && last.color == color
            && last.font.style == run_font.style
        {
            last.len += end - start;
        } else {
            runs.push(TextRun {
                len: end - start,
                font: run_font,
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
    }

    let covered: usize = runs.iter().map(|r| r.len).sum();

    if covered < source.text.len() {
        runs.push(TextRun {
            len: source.text.len() - covered,
            font: font(FONT_FAMILY),
            color: theme.text,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }

    runs
}

fn shape(window: &Window, text: &str, font_size: f32, color: Hsla) -> ShapedLine {
    shape_runs(window, text, font_size, &[(text.len(), color)])
}

/// Shapes `text` in the code font with consecutive `(byte length, color)` runs.
fn shape_runs(window: &Window, text: &str, font_size: f32, runs: &[(usize, Hsla)]) -> ShapedLine {
    let run = |len, color| TextRun {
        len,
        font: font(FONT_FAMILY),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut text_runs: Vec<_> = runs
        .iter()
        .filter(|(len, _)| *len > 0)
        .map(|&(len, color)| run(len, color))
        .collect();
    // Empty text still carries one run, as it always has.
    if text_runs.is_empty()
        && let Some(&(_, color)) = runs.first()
    {
        text_runs.push(run(0, color));
    }

    window
        .text_system()
        .shape_line(text.to_owned().into(), px(font_size), &text_runs, None)
}

struct ViewportSource<'a> {
    editor: &'a crate::editor::Editor,
    position: &'a mut ViewPosition,
    line_height: f32,
}

pub(super) struct TextViewport {
    command_line: Option<CommandLine>,
    pub(super) bounds: Option<Bounds<Pixels>>,
    pub(super) cell: Pixels,
    pub(super) gutter: f32,
    pub(super) cache: Option<Cache>,
    pub(super) follow_cursor: bool,
    scroll_x: f32,
    scroll_y: f32,
    pub(super) shaped_rows: u64,
    pub(super) reused_rows: u64,
}

impl TextViewport {
    pub(super) fn invalidate_appearance(&mut self) {
        self.cache = None;
        self.command_line = None;
    }

    fn char_at(&self, position: Point<Pixels>, line_height: f32) -> Option<usize> {
        let bounds = self.bounds?;
        if !bounds.contains(&position) {
            return None;
        }

        let row = ((position.y - bounds.top()) / px(line_height)).floor() as usize;
        let row = self.cache.as_ref()?.lines.get(row)?;
        let byte = row.shape.closest_index_for_x(position.x - row.origin.x);

        Some(row.source.char_for_byte(byte))
    }

    pub(super) fn new() -> Self {
        Self {
            command_line: None,
            bounds: None,
            cell: px(10.),
            gutter: GUTTER,
            cache: None,
            follow_cursor: true,
            scroll_x: 0.,
            scroll_y: 0.,
            shaped_rows: 0,
            reused_rows: 0,
        }
    }
    pub(super) fn scroll_delta(
        &mut self,
        event: &ScrollWheelEvent,
        line_height: f32,
    ) -> (isize, isize) {
        let delta = event.delta.pixel_delta(px(line_height));
        let (mut x, mut y) = (f32::from(delta.x), f32::from(delta.y));
        if event.modifiers.shift && x == 0. {
            std::mem::swap(&mut x, &mut y);
        }
        self.scroll_y -= y / line_height;
        self.scroll_x -= x / f32::from(self.cell).max(1.);

        let rows = self.scroll_y.trunc() as isize;
        let columns = self.scroll_x.trunc() as isize;
        self.scroll_y -= rows as f32;
        self.scroll_x -= columns as f32;
        self.follow_cursor = false;
        (rows, columns)
    }

    fn prepare_rows(
        &mut self,
        bounds: Bounds<Pixels>,
        source: ViewportSource<'_>,
        services: &crate::gui::services::Services,
        theme: &Theme,
        window: &Window,
    ) -> usize {
        let ViewportSource {
            editor,
            position,
            line_height,
        } = source;
        let font = font(FONT_FAMILY);
        let font_id = window.text_system().resolve_font(&font);
        self.cell = window
            .text_system()
            .advance(font_id, px(editor.config.font_size), 'm')
            .map_or(px(10.), |s| s.width);

        let gutter = if editor.config.line_numbers {
            let digits = editor.buffer.text.len_lines().max(1).ilog10() + 1;
            GUTTER.max((digits as f32 + 2.0) * f32::from(self.cell))
        } else {
            PADDING
        };

        self.gutter = gutter;
        let rows = (bounds.size.height / px(line_height)).ceil().max(1.) as usize;
        let columns = ((bounds.size.width - px(gutter + PADDING)) / self.cell)
            .floor()
            .max(1.) as usize;
        let page_height = rows.saturating_sub(1).max(1);
        position.top = position
            .top
            .min(editor.buffer.text.len_lines().saturating_sub(1));

        if self.follow_cursor {
            let row = editor.buffer.row();

            if row < position.top {
                position.top = row;
            } else if row >= position.top + page_height {
                position.top = row + 1 - page_height;
            }

            let column = editor.buffer.column(editor.config.tab_width);

            if column < position.left {
                position.left = column;
            } else if column >= position.left + columns.saturating_sub(2).max(1) {
                position.left = column.saturating_sub(columns.saturating_sub(3));
            }

            self.follow_cursor = false;
        }

        let syntax_generation = services
            .syntax_snapshot(editor.document_id)
            .map(|snapshot| snapshot.generation);
        // Vertical scrolling can reuse overlapping rows if their contents and widths still match.
        let reusable_rows = self.cache.as_ref().is_some_and(|cache| {
            cache.matches_content(editor, position.left, syntax_generation, columns)
        });
        let same_viewport = reusable_rows
            && self
                .cache
                .as_ref()
                .is_some_and(|cache| cache.top == position.top && cache.rows == rows);

        if !same_viewport {
            let reusable = self.cache.take().filter(|_| reusable_rows);
            let mut previous = reusable.into_iter().flat_map(|c| c.lines).peekable();
            let mut lines = Vec::with_capacity(rows);

            for row in position.top..(position.top + rows).min(editor.buffer.text.len_lines()) {
                while previous.peek().is_some_and(|r| r.source.row < row) {
                    previous.next();
                }
                if previous.peek().is_some_and(|r| r.source.row == row)
                    && let Some(reused) = previous.next()
                {
                    lines.push(reused);
                    self.reused_rows += 1;
                    continue;
                }

                self.shaped_rows += 1;
                let source = VisibleLine::new(
                    &editor.buffer,
                    row,
                    position.left,
                    columns,
                    editor.config.tab_width,
                );
                let byte_range = editor.buffer.text.char_to_byte(source.start)
                    ..editor.buffer.text.char_to_byte(source.end);
                let spans = services.highlights(editor, byte_range);
                let search_bytes = if editor.search_projected_revision == editor.buffer.revision {
                    let first = editor
                        .search_ranges
                        .partition_point(|r| r.end < source.start);
                    editor.search_ranges[first..]
                        .iter()
                        .take_while(|r| r.start <= source.end)
                        .map(|r| {
                            let start = source.byte_for_char(r.start.max(source.start));
                            let end = source.byte_for_char(r.end.min(source.end));
                            start..end
                        })
                        .collect()
                } else {
                    Vec::new()
                };

                let runs = syntax_runs(&source, &editor.buffer, &spans, &search_bytes, theme);
                let shaped = window.text_system().shape_line(
                    source.text.clone().into(),
                    px(editor.config.font_size),
                    &runs,
                    None,
                );
                let line_number = (row + 1).to_string();
                let number = shape(
                    window,
                    &line_number,
                    editor.config.font_size - 2.,
                    theme.gutter,
                );
                let active_number = shape(
                    window,
                    &line_number,
                    editor.config.font_size - 2.,
                    theme.accent,
                );
                lines.push(Row {
                    search_bytes,
                    source,
                    shape: shaped,
                    number,
                    active_number,
                    origin: point(px(0.), px(0.)),
                });
            }

            self.cache = Some(Cache {
                document: editor.document_id,
                revision: editor.buffer.revision,
                syntax_generation,
                top: position.top,
                left: position.left,
                columns,
                rows,
                lines,
                end_marker: shape(window, "~", editor.config.font_size - 2., theme.muted),
                search: editor.last_search.clone(),
            });
        }

        if let Some(cache) = &mut self.cache {
            for (i, row) in cache.lines.iter_mut().enumerate() {
                row.origin = point(
                    bounds.left()
                        + px(gutter)
                        + (row.source.column as f32 - position.left as f32) * self.cell,
                    bounds.top() + i as f32 * px(line_height),
                );
            }
        }

        self.bounds = Some(bounds);
        page_height
    }
}

impl EditorView {
    pub(super) fn platform_range_bounds(&self, r: Range<usize>) -> Option<Bounds<Pixels>> {
        if self.model.editor.mode == Mode::Command {
            let line = self.viewport.command_line.as_ref()?;
            // The shaped command line starts with a one-byte prompt (colon or slash).
            let byte = 1 + self
                .model
                .editor
                .command
                .chars()
                .take(self.model.from_utf16(r.start))
                .map(char::len_utf8)
                .sum::<usize>();
            let x = (line.origin.x + line.line.x_for_index(byte))
                .clamp(line.bounds.left(), line.bounds.right());
            return Some(Bounds::new(
                point(x, line.origin.y),
                size(px(2.), px(self.line_height())),
            ));
        }

        let at = self.model.from_utf16(r.start);
        let row = self
            .viewport
            .cache
            .as_ref()?
            .lines
            .iter()
            .find(|row| at >= row.source.start && at <= row.source.end)?;
        let x = row.shape.x_for_index(row.source.byte_for_char(at));

        Some(Bounds::new(
            point(row.origin.x + x, row.origin.y),
            size(self.viewport.cell, px(self.line_height())),
        ))
    }
}
