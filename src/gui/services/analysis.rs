//! Editor-thread publication of document analysis. Syntax results identify a parser
//! generation; diagnostics identify the publishing server, buffer revision and
//! workspace invalidation epoch.
use super::{
    Choice, Documents, Encoding, Row, Services,
    responses::{Job, ResponseWorker},
};
use crate::lsp;
use crate::syntax::{self, Highlight, SyntaxService};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Parser output for one document revision. Highlight ranges are UTF-8 bytes.
pub struct SyntaxSnapshot {
    pub generation: u64,
    pub revision: u64,
    pub highlights: Vec<Highlight>,
}

#[derive(Default)]
pub(super) struct DocumentSyntax {
    worker: Option<SyntaxService>,
    snapshots: BTreeMap<u64, SyntaxSnapshot>,
    requests: BTreeMap<u64, SyntaxRequest>,
}

struct SyntaxRequest {
    revision: u64,
    generation: u64,
    path: Option<PathBuf>,
}

impl DocumentSyntax {
    pub(super) fn retain_documents(&mut self, live: &BTreeSet<u64>) {
        self.snapshots.retain(|id, _| live.contains(id));
        self.requests.retain(|id, _| live.contains(id));
        if let Some(worker) = &self.worker {
            worker.retain_documents(live);
        }
    }

    pub(super) fn invalidate(&mut self, document: u64) {
        self.requests.remove(&document);
        self.snapshots.remove(&document);
    }

    pub(super) fn schedule(&mut self, editor: &crate::editor::Editor) {
        let id = editor.document_id;
        let buffer = &editor.buffer;

        if !editor.config.syntax
            || buffer.text.len_bytes() > editor.config.syntax_max_bytes
            || buffer
                .path
                .as_deref()
                .and_then(crate::language::language_id)
                .is_none()
        {
            self.snapshots.remove(&id);
            self.requests.remove(&id);
            return;
        }

        let previous = self.requests.get(&id);

        if previous.is_some_and(|request| {
            request.revision == buffer.revision && request.path == buffer.path
        }) {
            return;
        }

        let changes = previous
            .and_then(|request| buffer.changes_since(request.revision))
            .unwrap_or_default();
        let syntax = self.worker.get_or_insert_with(SyntaxService::new);
        let generation = syntax.request_changes(
            id,
            buffer.revision,
            buffer.text.clone(),
            buffer.path.as_deref(),
            changes,
        );
        self.requests.insert(
            id,
            SyntaxRequest {
                revision: buffer.revision,
                generation,
                path: buffer.path.clone(),
            },
        );
    }

    pub(super) fn poll(&mut self, docs: &Documents) -> bool {
        let mut changed = false;

        if let Some(syntax) = &self.worker {
            for result in syntax.results.try_iter().take(16) {
                if self.requests.get(&result.document).is_some_and(|request| {
                    request.revision == result.revision && request.generation == result.generation
                }) && docs
                    .get(result.document)
                    .is_some_and(|e| e.buffer.revision == result.revision)
                {
                    self.snapshots.insert(
                        result.document,
                        SyntaxSnapshot {
                            generation: result.generation,
                            revision: result.revision,
                            highlights: result.highlights,
                        },
                    );
                    changed = true;
                }
            }
        }

        changed
    }

    pub fn highlights(
        &self,
        e: &crate::editor::Editor,
        range: std::ops::Range<usize>,
    ) -> Vec<Highlight> {
        let Some(snapshot) = self.snapshots.get(&e.document_id) else {
            return Vec::new();
        };

        let Some(changes) = e.buffer.changes_since(snapshot.revision) else {
            return Vec::new();
        };

        syntax::project_highlights(&snapshot.highlights, &changes, range)
    }

    pub fn pairing_token(&self, docs: &Documents) -> Option<syntax::Token> {
        let e = &docs.editor;
        let snapshot = self.snapshots.get(&docs.id())?;
        if snapshot.revision != e.buffer.revision {
            return None;
        }

        let at = e.buffer.text.char_to_byte(e.buffer.cursor);
        let spans = &snapshot.highlights;
        let end = spans.partition_point(|h| h.range.start < at);
        spans[..end]
            .iter()
            .rev()
            .take(8)
            .find(|h| h.range.start < at && at < h.range.end)
            .map(|h| h.token)
    }
}

#[derive(Clone)]
pub struct Diagnostic {
    pub range: lsp_types::Range,
    pub severity: u32,
    pub message: String,
    /// Original protocol diagnostic for code actions; display text is sanitized separately.
    pub(super) protocol: Option<Box<Value>>,
}

impl Diagnostic {
    /// Panel label `"[Severity] message\nserver · line:column"`. Popups split it into
    /// a severity icon, the message and a quieter source line.
    fn label(&self, server: &str) -> String {
        let severity = match self.severity {
            1 => "Error",
            2 => "Warning",
            3 => "Information",
            _ => "Hint",
        };
        format!(
            "[{severity}] {}\n{server} · {}:{}",
            self.message,
            self.range.start.line + 1,
            self.range.start.character + 1
        )
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct DiagnosticSource {
    server: String,
    document: u64,
}

struct StoredDiagnostics {
    pub revision: u64,
    pub encoding: Encoding,
    pub items: Vec<Diagnostic>,
}

/// Borrowed diagnostics from one server for one synchronized buffer revision.
pub struct DiagnosticReport<'a> {
    pub document: u64,
    pub revision: u64,
    pub server: &'a str,
    pub encoding: Encoding,
    pub items: &'a [Diagnostic],
}

#[derive(Default)]
pub(super) struct DiagnosticStore {
    epochs: BTreeMap<u64, u64>,
    reports: BTreeMap<DiagnosticSource, StoredDiagnostics>,
}

impl DiagnosticStore {
    fn epoch(&self, document: u64) -> u64 {
        self.epochs.get(&document).copied().unwrap_or(0)
    }

    pub(super) fn retain_documents(&mut self, live: &BTreeSet<u64>, worker: &mut ResponseWorker) {
        self.epochs.retain(|id, _| live.contains(id));
        for (_, report) in self
            .reports
            .extract_if(.., |source, _| !live.contains(&source.document))
        {
            worker.retire(report);
        }
    }

    pub(super) fn remove_server(&mut self, server: &str) {
        self.reports.retain(|source, _| source.server != server);
    }

    pub(super) fn remove_document_source(&mut self, server: &str, document: u64) {
        self.reports
            .retain(|source, _| source.document != document || source.server != server);
    }

    pub(super) fn invalidate(&mut self, affected: &BTreeSet<u64>) {
        for id in affected {
            *self.epochs.entry(*id).or_default() += 1;
        }
        self.reports
            .retain(|source, _| !affected.contains(&source.document));
    }

    pub(super) fn retire_reports(&mut self, worker: &mut ResponseWorker) {
        let reports = std::mem::take(&mut self.reports);
        if !reports.is_empty() {
            worker.retire(reports);
        }
    }

    fn reports(&self) -> impl Iterator<Item = DiagnosticReport<'_>> {
        self.reports
            .iter()
            .map(|(source, stored)| DiagnosticReport {
                server: &source.server,
                document: source.document,
                revision: stored.revision,
                encoding: stored.encoding,
                items: &stored.items,
            })
    }
}

impl Services {
    /// Latest accepted parse. Use `highlights` to project it through edits for painting.
    pub fn syntax_snapshot(&self, document: u64) -> Option<&SyntaxSnapshot> {
        self.syntax.snapshots.get(&document)
    }

    pub fn highlights(
        &self,
        editor: &crate::editor::Editor,
        range: std::ops::Range<usize>,
    ) -> Vec<Highlight> {
        self.syntax.highlights(editor, range)
    }

    pub fn pairing_token(&self, docs: &Documents) -> Option<syntax::Token> {
        self.syntax.pairing_token(docs)
    }

    /// Includes older revisions while fresh results are in flight.
    pub fn diagnostic_reports(&self) -> impl Iterator<Item = DiagnosticReport<'_>> {
        self.diagnostics.reports()
    }

    pub fn current_diagnostics(
        &self,
        document: u64,
        revision: u64,
    ) -> impl Iterator<Item = DiagnosticReport<'_>> {
        self.diagnostic_reports()
            .filter(move |report| report.document == document && report.revision == revision)
    }

    pub fn navigate_diagnostic(&mut self, docs: &mut Documents, backwards: bool) {
        let text = &docs.editor.buffer.text;
        let mut positions: Vec<_> = self
            .current_diagnostics(docs.id(), docs.editor.buffer.revision)
            .flat_map(|report| {
                report.items.iter().filter_map(move |diagnostic| {
                    lsp::offset(text, diagnostic.range.start, report.encoding).ok()
                })
            })
            .collect();
        positions.sort_unstable();
        positions.dedup();
        let cursor = docs.editor.buffer.cursor;
        let position = if backwards {
            positions
                .iter()
                .rev()
                .find(|&&p| p < cursor)
                .or(positions.last())
        } else {
            positions
                .iter()
                .find(|&&p| p > cursor)
                .or(positions.first())
        };

        if let Some(&position) = position {
            docs.editor.buffer.cursor = position;
            docs.editor.buffer.snap_cursor();
            self.diagnostics_at(docs);
        } else {
            self.message = Some("No current diagnostics in this document".into());
        }
    }

    pub fn diagnostics_at(&mut self, docs: &Documents) {
        let row = docs.editor.buffer.row() as u32;
        let mut rows = Vec::new();

        for report in self.current_diagnostics(docs.id(), docs.editor.buffer.revision) {
            for d in report
                .items
                .iter()
                .filter(|d| d.range.start.line <= row && d.range.end.line >= row)
                .take(100)
            {
                rows.push(Row {
                    label: d.label(report.server),
                    detail: String::new(),
                    choice: Choice::Text,
                });
            }
        }

        if rows.is_empty() {
            rows.push(Row {
                label: "No diagnostics on this line".into(),
                detail: String::new(),
                choice: Choice::Text,
            });
        }

        self.show(docs, "Diagnostics", rows);
        if let Some(p) = &mut self.panel {
            p.presentation = crate::gui::popup::Presentation::Information;
        }
    }

    pub fn show_diagnostics(&mut self, docs: &Documents) {
        let rows = self
            .current_diagnostics(docs.id(), docs.editor.buffer.revision)
            .flat_map(|report| {
                report.items.iter().take(2000).map(move |d| Row {
                    label: d.label(report.server),
                    detail: String::new(),
                    choice: docs
                        .editor
                        .buffer
                        .path
                        .clone()
                        .map_or(Choice::Text, |path| Choice::Location {
                            path,
                            position: d.range.start,
                            encoding: report.encoding,
                        }),
                })
            })
            .collect();
        self.show(docs, "Diagnostics", rows);
    }
}

struct DiagnosticOrigin {
    started: std::time::Instant,
    uri: String,
}

pub(super) struct DiagnosticPublication {
    source: DiagnosticSource,
    origin: Option<DiagnosticOrigin>,
    epoch: u64,
    revision: u64,
    encoding: Encoding,
}

impl Services {
    pub(super) fn receive_diagnostics(&mut self, key: &str, mut params: Value) {
        let items = params["diagnostics"].take();
        self.prepare_diagnostics(
            key,
            params["uri"].as_str().unwrap_or(""),
            params["version"].as_u64(),
            items,
        );
    }

    pub(super) fn prepare_diagnostics(
        &mut self,
        key: &str,
        uri: &str,
        version: Option<u64>,
        items: Value,
    ) {
        let server = &self.runtimes.active[key];
        if let Some((document, revision)) = server.diagnostic_document(uri, version) {
            self.preparation.submit(
                format!("d:{key}:{document}"),
                Job::Diagnostics {
                    publication: DiagnosticPublication {
                        source: DiagnosticSource {
                            server: key.to_owned(),
                            document,
                        },
                        origin: Some(DiagnosticOrigin {
                            started: server.started,
                            uri: uri.to_owned(),
                        }),
                        epoch: self.diagnostics.epoch(document),
                        revision,
                        encoding: server.encoding,
                    },
                    value: items,
                },
            );
        }
    }

    pub(super) fn publish_diagnostics(
        &mut self,
        docs: &Documents,
        publication: DiagnosticPublication,
        items: Vec<Diagnostic>,
        truncated: bool,
    ) -> bool {
        let source = publication.source;
        if self.diagnostics.epoch(source.document) != publication.epoch
            || publication.origin.as_ref().is_some_and(|origin| {
                self.runtimes
                    .active
                    .get(&source.server)
                    .is_none_or(|server| {
                        server.started != origin.started
                            || server.stopped
                            || server.diagnostic_document(&origin.uri, Some(publication.revision))
                                != Some((source.document, publication.revision))
                    })
            })
            || docs
                .get(source.document)
                .is_none_or(|editor| editor.buffer.revision != publication.revision)
        {
            self.preparation.retire(items);
            return false;
        }

        let report = StoredDiagnostics {
            revision: publication.revision,
            encoding: publication.encoding,
            items,
        };
        if let Some(previous) = self.diagnostics.reports.insert(source, report) {
            self.preparation.retire(previous);
        }
        if truncated {
            self.notification(
                crate::gui::toast::Category::Warning,
                "Diagnostics",
                "Diagnostics limited to 50,000 entries",
            );
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{buffer::Buffer, gui::popup::Presentation};
    use ropey::Rope;
    #[test]
    fn contextual_diagnostics_include_multiple_severities_without_changing_buffer() {
        let mut config = crate::config::Config::default();
        config.lsp.enabled = false;
        let mut d = Documents::new(crate::gui::model::Model::new(config).unwrap());
        d.add(
            Buffer::new(Rope::from_str("let x = 1;\n"), Some("fixture.rs".into())),
            true,
        )
        .unwrap();
        let before = d.editor.buffer.text.clone();
        let mut s = Services::new(".".into());
        let range = lsp_types::Range::new(
            lsp_types::Position::new(0, 0),
            lsp_types::Position::new(0, 3),
        );
        s.diagnostics.reports.insert(
            DiagnosticSource {
                server: "fixture".into(),
                document: d.id(),
            },
            StoredDiagnostics {
                revision: 0,
                encoding: Encoding::Utf16,
                items: vec![
                    Diagnostic {
                        range,
                        severity: 1,
                        message: "first error".into(),
                        protocol: None,
                    },
                    Diagnostic {
                        range,
                        severity: 2,
                        message: "second warning".into(),
                        protocol: None,
                    },
                ],
            },
        );
        s.diagnostics_at(&d);
        let p = s.panel.as_ref().unwrap();
        assert_eq!(p.presentation, Presentation::Information);
        assert_eq!(p.rows.len(), 2);
        assert!(p.rows[0].label.contains("[Error]"));
        assert!(p.rows[1].label.contains("[Warning]"));
        s.dismiss();
        assert!(s.panel.is_none());
        assert_eq!(d.editor.buffer.text, before);
    }
}

#[cfg(test)]
mod replay_benchmark {
    use super::*;
    use crate::buffer::Buffer;
    use serde_json::json;

    #[test]
    #[ignore = "release-only individual-sample backend/services replay; excludes GPU/display"]
    fn native_services_latency_replay() {
        for loaded in [false, true] {
            let mut config = crate::config::Config::default();
            config.lsp.enabled = false;
            config.syntax = loaded;
            let mut docs = Documents::new(crate::gui::model::Model::new(config).unwrap());
            docs.add(
                Buffer::new(
                    ropey::Rope::from_str(&"fn main() { let value = 42; }\n".repeat(10_000)),
                    Some("replay.rs".into()),
                ),
                true,
            )
            .unwrap();
            let mut services = Services::new(PathBuf::from("."));

            if loaded {
                let diagnostic = json!({"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":1}},"message":"synthetic diagnostic","severity":1});
                services.preparation.submit(
                    "stress".into(),
                    Job::Diagnostics {
                        publication: DiagnosticPublication {
                            source: DiagnosticSource {
                                server: "fixture".into(),
                                document: docs.id(),
                            },
                            origin: None,
                            epoch: 0,
                            revision: 0,
                            encoding: Encoding::Utf16,
                        },
                        value: Value::Array(vec![diagnostic; 50_000]),
                    },
                );
            }

            let mut samples = Vec::with_capacity(10_000);

            for i in 0..10_000 {
                let start = std::time::Instant::now();
                docs.editor.buffer.insert("x");
                if i % 64 == 0 {
                    docs.editor.buffer.end_group();
                }
                services.update(&docs);
                services.poll(&mut docs);
                let e = &docs.editor;
                let _fragment = crate::gui::viewport::VisibleLine::new(
                    &e.buffer,
                    0,
                    e.buffer.column(4).saturating_sub(60),
                    80,
                    4,
                );
                samples.push(start.elapsed().as_nanos());
            }

            samples.sort_unstable();
            println!(
                "services_replay loaded={loaded} samples={} p50_ns={} p95_ns={} p99_ns={} max_ns={}",
                samples.len(),
                samples[5000],
                samples[9500],
                samples[9900],
                samples[9999]
            );
        }
    }
}
