//! Document-aware coordination of syntax, LSP runtimes and native popup state.
//!
//! [`Services::update`] schedules/synchronizes work; [`Services::poll`] drains
//! results on the UI thread with bounded server-event collection. Expensive
//! response preparation shares a keyed worker. Document/revision/request identity
//! is checked before publication; completion additionally owns a reusable typing
//! session in [`super::completion`]. GPUI drawing stays in the native view.
mod analysis;
mod requests;
pub use requests::Kind;
use requests::{Pending, PendingRequests};
mod responses;
mod servers;
pub use servers::RuntimeInfo;
use servers::ServerRuntimes;
#[derive(Default)]
struct ServerPoll {
    changed: bool,
    retry_completion: bool,
}
mod workspace;
use workspace::WorkspaceEdits;
pub use workspace::{WorkspaceApproval, apply_plan, reconcile_workspace};

pub use analysis::{Diagnostic, DiagnosticReport, SyntaxSnapshot};
use analysis::{DiagnosticStore, DocumentSyntax};

#[cfg(test)]
use super::completion::apply_completion;
use super::documents::Documents;
use crate::{
    background::{self, KeyedWorker},
    buffer::Buffer,
    lsp::{self, Encoding},
};
use responses::{Job, Prepared, clean, completion_row, prepare};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf, sync::atomic::Ordering};

#[derive(Clone)]
pub enum Choice {
    Text,
    Signature(Vec<std::ops::Range<usize>>),
    Buffer(u64),
    Command(String),
    Location {
        path: PathBuf,
        position: lsp_types::Position,
        encoding: Encoding,
    },
    Position(lsp_types::Position, Encoding),
    Completion(Value),
    Edit(Value),
    Action(Value),
}

#[derive(Clone)]
pub struct Row {
    pub label: String,
    pub detail: String,
    pub choice: Choice,
}

#[derive(Clone)]
pub struct Panel {
    pub title: String,
    pub request: u64,
    pub server: Option<String>,
    pub presentation: super::popup::Presentation,
    pub rows: Vec<Row>,
    pub selected: usize,
    pub document: u64,
    pub revision: u64,
    pub cursor: usize,
    pub encoding: Encoding,
    pub kind: Kind,
    pub mode: crate::editor::Mode,
}

fn same_document_uri(a: &str, b: &str) -> bool {
    a == b
        || match (lsp::path(a), lsp::path(b)) {
            (Ok(a), Ok(b)) => crate::paths::path_key(&a) == crate::paths::path_key(&b),
            _ => false,
        }
}

/// UI-side service state, including lazy servers, syntax snapshots and popup sessions.
/// Call `update` after logical changes and `poll` on worker wakes; neither waits
/// for a server reply. Installation state is owned separately by `manager`.
pub struct Services {
    workspace: WorkspaceEdits,
    pub file_busy: bool,
    pub workspace_changed: bool,

    pub notifications: std::collections::VecDeque<super::toast::Notification>,
    manager_notified: bool,

    pub root: PathBuf,
    pub manager: crate::lsp_manager::Manager,

    syntax: DocumentSyntax,

    runtimes: ServerRuntimes,
    pending: PendingRequests,
    preparation: Option<KeyedWorker<String, Job, Prepared>>,

    diagnostics: DiagnosticStore,

    pub panel: Option<Panel>,
    pub signature: Option<Panel>,

    serial: u64,
    pub epoch: u64,
    pub message: Option<String>,

    shutting_down: bool,

    completion: Option<super::completion::Session>,
    #[cfg(feature = "perf")]
    completion_input: Option<std::time::Instant>,
    accept_when_ready: Option<(u64, usize)>,
}

impl Services {
    pub fn new(root: PathBuf) -> Self {
        Self {
            workspace: Default::default(),
            file_busy: false,
            workspace_changed: false,
            notifications: Default::default(),
            manager_notified: false,
            manager: crate::lsp_manager::Manager::new(root.clone()),
            root,
            syntax: Default::default(),
            runtimes: Default::default(),
            pending: Default::default(),
            preparation: None,
            diagnostics: Default::default(),
            panel: None,
            serial: 0,
            epoch: 0,
            message: None,
            shutting_down: false,
            completion: None,
            signature: None,
            #[cfg(feature = "perf")]
            completion_input: None,
            accept_when_ready: None,
        }
    }

    fn submit(&mut self, key: String, job: Job) {
        self.preparation
            .get_or_insert_with(|| KeyedWorker::new(prepare))
            .submit(key, job);
    }

    fn retire<T: Send + 'static>(&mut self, value: T) {
        self.preparation
            .get_or_insert_with(|| KeyedWorker::new(prepare))
            .retire(value);
    }

    fn notification(&mut self, category: super::toast::Category, title: &str, message: &str) {
        // Bound undelivered notices independently of transport/event queue sizes.
        if self.notifications.len() == 16 {
            self.notifications.pop_front();
        }
        self.notifications
            .push_back(super::toast::Notification::new(category, title, message));
    }

    pub fn update(&mut self, docs: &Documents) {
        if self.shutting_down || self.workspace_executing() {
            return;
        }

        let live: BTreeSet<_> = docs.order.iter().copied().collect();
        self.syntax.retain_documents(&live);
        for report in self.diagnostics.remove_closed(&live) {
            self.preparation
                .get_or_insert_with(|| KeyedWorker::new(prepare))
                .retire(report);
        }
        self.syntax.retain_worker_documents(&live);
        self.syntax.schedule(&docs.editor);
        self.reconcile_language_ui(docs);

        self.synchronize_servers(docs, &live);
    }

    /// Consume ready work and report whether visible state changed.
    /// Server collection rotates its starting point and yields after its budget;
    /// additional work wakes the view again instead of waiting for an idle timer.
    pub fn poll(&mut self, docs: &mut Documents) -> bool {
        self.runtimes.reap_stopped(|client| {
            self.preparation
                .get_or_insert_with(|| KeyedWorker::new(prepare))
                .retire(client)
        });

        let mut changed = self.poll_manager(docs);
        changed |= self.syntax.poll(docs, &mut self.epoch);
        let transport = self.poll_language_servers(docs);
        changed |= transport.changed;
        changed |= self.publish_prepared(docs);
        if transport.retry_completion {
            self.request_completion(docs, false);
        }
        if self.runtimes.retry_due() {
            self.update(docs);
            changed = true;
        }

        changed
    }

    fn publish_prepared(&mut self, docs: &mut Documents) -> bool {
        let mut changed = false;
        let mut ready = Vec::new();

        let workspace_result = self.workspace.take_result();

        if let Some(worker) = &mut self.preparation {
            const MAX_PREPARED_RESULTS_PER_POLL: usize = 16;
            for _ in 0..MAX_PREPARED_RESULTS_PER_POLL {
                if let Some(r) = worker.poll() {
                    ready.push(r);
                } else {
                    break;
                }
            }
        }

        // Collect both sources before publication: applying a workspace result may enqueue new work.
        if let Some(result) = workspace_result {
            self.publish_workspace(docs, result);
            changed = true;
        }

        for result in ready {
            match result {
                Prepared::Diagnostics {
                    publication,
                    items,
                    truncated,
                } => {
                    changed |= self.publish_diagnostics(docs, publication, items, truncated);
                }
                Prepared::Panel(pending, rows) => {
                    changed |= self.publish_feature_reply(docs, pending, rows);
                }
            }
        }

        changed
    }

    pub fn show(&mut self, docs: &Documents, title: &str, rows: Vec<Row>) {
        self.signature = None;
        self.serial += 1;
        self.panel = Some(Panel {
            title: title.into(),
            request: self.serial,
            server: None,
            presentation: if rows.iter().all(|r| matches!(r.choice, Choice::Text)) {
                super::popup::Presentation::InformationCentered
            } else {
                super::popup::Presentation::Picker
            },
            rows,
            selected: 0,
            document: docs.id(),
            revision: docs.editor.buffer.revision,
            cursor: docs.editor.buffer.cursor,
            encoding: Encoding::Utf16,
            kind: Kind::Hover,
            mode: docs.editor.mode,
        });
    }
}

/// Format potentially large Git results on the same background task that executes Git.
pub fn git_rows(event: crate::git::Event) -> (String, Vec<Row>) {
    match event {
        crate::git::Event::Message(message) => (clean(&message, 8192), Vec::new()),
        crate::git::Event::State { state, .. } => {
            let count = state.files.len();
            (
                format!(
                    "Git · {} · {} files{}",
                    state.branch,
                    count,
                    if count > 2000 {
                        " (first 2000 shown)"
                    } else {
                        ""
                    }
                ),
                state
                    .files
                    .into_iter()
                    .take(2000)
                    .map(|(path, status)| Row {
                        label: format!("{} {}", status, clean(&path.to_string_lossy(), 1024)),
                        detail: String::new(),
                        choice: Choice::Location {
                            path,
                            position: lsp_types::Position::new(0, 0),
                            encoding: Encoding::Utf16,
                        },
                    })
                    .collect(),
            )
        }
        crate::git::Event::Diff(state) => (
            "Git diff (bounded preview)".into(),
            state
                .hunks
                .into_iter()
                .take(200)
                .map(|h| Row {
                    label: clean(&h.patch, 8192),
                    detail: String::new(),
                    choice: Choice::Text,
                })
                .collect(),
        ),
        _ => ("Git operation completed".into(), Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::responses::signature_information;
    use super::*;
    use std::time::Duration;

    fn typescript(source: &str) -> Documents {
        let mut config = crate::config::Config::default();
        config.lsp.enabled = false;
        config.syntax = false;
        let mut d = Documents::new(super::super::model::Model::new(config).unwrap());
        d.add(
            Buffer::new(ropey::Rope::from_str(source), Some("fixture.ts".into())),
            true,
        )
        .unwrap();
        d.editor.buffer.cursor = d.editor.buffer.text.len_chars();
        d.editor.set_mode(crate::editor::Mode::Insert);
        d
    }

    #[test]
    fn local_types_are_immediate_continuous_and_accept_current_unicode_range() {
        let mut d = typescript("type Config = {\n é😀: ");
        let mut s = Services::new(".".into());
        s.automatic_completion(&d);
        let id = s
            .panel
            .as_ref()
            .expect("keywords after colon/whitespace, without LSP")
            .request;

        for c in "str".chars() {
            d.editor.type_character(c);
            s.update(&d);
            s.automatic_completion(&d);
            let panel = s.panel.as_ref().unwrap();
            assert_eq!(panel.request, id);
            assert!(panel.rows.iter().any(|r| r.label.starts_with("string ")));
        }

        d.editor.buffer.backspace();
        s.update(&d);
        s.automatic_completion(&d);
        assert_eq!(s.panel.as_ref().unwrap().request, id);
        let panel = s.panel.as_mut().unwrap();
        panel.selected = panel
            .rows
            .iter()
            .position(|r| r.label.starts_with("string "))
            .unwrap();
        s.accept(&mut d);
        assert_eq!(
            d.editor.buffer.text.to_string(),
            "type Config = {\n é😀: string"
        );
        assert!(s.panel.is_none());
    }

    #[test]
    fn signature_and_completion_keep_independent_presentation_and_expire_safely() {
        let mut d = typescript("type Config = { name: ");
        let mut s = Services::new(".".into());
        s.automatic_completion(&d);
        let completion = s.panel.as_ref().unwrap().request;
        let mut signature = s.panel.as_ref().unwrap().clone();
        signature.kind = Kind::Signature;
        signature.request = 900;
        signature.presentation = super::super::popup::Presentation::Information;
        s.install_information(Kind::Signature, Some(signature.clone()));
        assert_eq!(s.panel.as_ref().unwrap().request, completion);
        assert_eq!(s.signature.as_ref().unwrap().request, 900);
        s.dismiss();
        assert!(s.panel.is_none() && s.signature.is_none());
        s.install_information(Kind::Signature, Some(signature));
        s.automatic_completion(&d);
        assert_eq!(s.panel.as_ref().unwrap().kind, Kind::Completion);
        assert_eq!(s.signature.as_ref().unwrap().kind, Kind::Signature);
        d.editor.type_character('s');
        s.update(&d);
        assert!(
            s.signature.is_none(),
            "a stale signature must not follow unrelated edits"
        );
        assert!(
            s.panel.is_some(),
            "completion keeps its valid prefix session"
        );
    }

    #[test]
    fn local_selection_survives_replacement_by_equivalent_lsp_item() {
        let d = typescript("type Config = { field: ");
        let mut s = Services::new(".".into());
        s.automatic_completion(&d);
        let panel = s.panel.as_mut().unwrap();
        panel.selected = panel
            .rows
            .iter()
            .position(|r| matches!(&r.choice, Choice::Completion(v) if v["label"] == "number"))
            .unwrap();
        let id = panel.request;
        s.completion.as_mut().unwrap().sources.insert(
            "fixture-lsp".into(),
            super::super::completion::Source {
                rows: vec![completion_row(json!({"label":"number","kind":14}))],
                text: d.editor.buffer.text.clone(),
                revision: d.editor.buffer.revision,
                encoding: Encoding::Utf16,
                incomplete: false,
                query: String::new(),
            },
        );
        s.publish_completion(&d);
        let panel = s.panel.as_ref().unwrap();
        assert_eq!(panel.request, id);
        assert!(
            matches!(&panel.rows[panel.selected].choice, Choice::Completion(v) if v["label"] == "number" && v["filavimProvider"] == "fixture-lsp")
        );
    }

    #[test]
    fn local_types_survive_empty_provider_and_retire_on_rename_or_document_switch() {
        let mut d = typescript("interface User { active: boo");
        let mut s = Services::new(".".into());
        s.automatic_completion(&d);
        let session = s.completion.as_mut().unwrap();
        session.sources.insert(
            "empty-mock".into(),
            super::super::completion::Source {
                rows: vec![],
                text: d.editor.buffer.text.clone(),
                revision: d.editor.buffer.revision,
                encoding: Encoding::Utf16,
                incomplete: false,
                query: "boo".into(),
            },
        );
        s.publish_completion(&d);
        assert!(
            s.panel
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .any(|r| r.label.starts_with("boolean "))
        );
        let source = s
            .completion
            .as_mut()
            .unwrap()
            .sources
            .get_mut("empty-mock")
            .unwrap();
        source.rows = vec![completion_row(json!({"label":"boolean","kind":14}))];
        source.revision = u64::MAX;
        s.publish_completion(&d);
        let rows = &s.panel.as_ref().unwrap().rows;
        assert_eq!(
            rows.len(),
            1,
            "unusable remote ranges must not suppress local types"
        );
        assert!(
            matches!(&rows[0].choice, Choice::Completion(v) if v["filavimProvider"] == super::super::completion::LOCAL_TYPES)
        );
        s.completion
            .as_mut()
            .unwrap()
            .sources
            .get_mut("empty-mock")
            .unwrap()
            .revision = d.editor.buffer.revision;
        s.publish_completion(&d);
        assert_eq!(
            s.panel.as_ref().unwrap().rows.len(),
            1,
            "deduplicate valid LSP/local labels"
        );
        assert!(
            matches!(&s.panel.as_ref().unwrap().rows[0].choice, Choice::Completion(v) if v["filavimProvider"] == "empty-mock")
        );
        d.editor.buffer.path = Some("renamed.js".into());
        s.update(&d);
        assert!(s.panel.is_none() && s.completion.is_none());
        d.add(
            Buffer::new(ropey::Rope::from_str("unrelated"), Some("other.ts".into())),
            true,
        )
        .unwrap();
        s.update(&d);
        assert!(s.panel.is_none());
    }

    #[test]
    #[ignore = "optional installed vtsls; FILAVIM_TEST_VTSLS points to its existing JS entrypoint"]
    fn real_vtsls_type_keywords_and_acceptance() {
        let entry = std::env::var("FILAVIM_TEST_VTSLS")
            .expect("set FILAVIM_TEST_VTSLS to installed vtsls.js");
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("tsconfig.json"),
            r#"{"compilerOptions":{"strict":true,"noEmit":true}}"#,
        )
        .unwrap();
        let mut config = crate::config::Config {
            syntax: false,
            ..Default::default()
        };
        config.lsp.servers = vec![lsp::ServerConfig {
            name: "real-vtsls-fixture".into(),
            command: "node".into(),
            args: vec![entry, "--stdio".into()],
            languages: vec!["typescript".into()],
            ..Default::default()
        }];
        let mut d = Documents::new(super::super::model::Model::new(config).unwrap());
        let mut s = Services::new(temp.path().into());
        s.manager =
            crate::lsp_manager::Manager::at(temp.path().join("manager"), temp.path().into());
        assert!(
            s.manager
                .submit(crate::lsp_manager::Operation::TrustWorkspace(true))
        );

        for (index, (source, expected)) in [
            ("type Config = { name: str§ }", "string"),
            (
                "interface User { name: string; age: num§; active: boolean }",
                "number",
            ),
            (
                "type Settings = { theme: string; enabled: boo§; retries: number }",
                "boolean",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            s.dismiss();
            let path = temp.path().join(format!("case{index}.ts"));
            let text = source.replace('§', "");
            std::fs::write(&path, &text).unwrap();
            d.add(Buffer::new(ropey::Rope::from_str(&text), Some(path)), true)
                .unwrap();
            d.editor.buffer.cursor = source[..source.find('§').unwrap()].chars().count();
            d.editor.set_mode(crate::editor::Mode::Insert);
            s.automatic_completion(&d);
            let deadline = std::time::Instant::now() + Duration::from_secs(20);

            while !s.completion.as_ref().is_some_and(|c| {
                c.sources
                    .keys()
                    .any(|k| k != super::super::completion::LOCAL_TYPES)
            }) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "vtsls completion timed out: {:?}",
                    s.message
                );
                s.poll(&mut d);
                std::thread::sleep(Duration::from_millis(5));
            }

            let panel = s.panel.as_mut().expect("type keywords must remain visible");
            panel.selected = panel
                .rows
                .iter()
                .position(|r| matches!(&r.choice, Choice::Completion(v) if v["label"] == expected))
                .expect("primitive keyword missing");
            if let Choice::Completion(v) = &panel.rows[panel.selected].choice {
                println!("{expected}: provider {}", v["filavimProvider"]);
            }
            s.accept(&mut d);

            while s.accept_when_ready.is_some() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "vtsls resolve timed out"
                );
                s.poll(&mut d);
                std::thread::sleep(Duration::from_millis(5));
            }

            assert!(
                d.editor
                    .buffer
                    .text
                    .to_string()
                    .contains(&format!(": {expected}"))
            );
        }

        s.shutdown();
    }

    #[test]
    fn signature_parameter_colors_use_valid_utf16_boundaries() {
        let signature = |parameter: Value| json!({"signatures":[{"label":"f(😀, value)","parameters":[{"label":parameter}]}]});
        let (text, ranges) = signature_information(&signature(json!([6, 11])));
        assert_eq!(&text[ranges[0].clone()], "value");
        let (text, ranges) = signature_information(&signature(json!("value")));
        assert_eq!(&text[ranges[0].clone()], "value");
        assert!(
            signature_information(&signature(json!([3, 4])))
                .1
                .is_empty()
        );
        assert!(
            signature_information(&signature(json!([6, 999])))
                .1
                .is_empty()
        );
    }

    fn editor(text: &str) -> crate::editor::Editor {
        let mut e = crate::editor::Editor::new(crate::config::Config::default());
        e.buffer = Buffer::new(ropey::Rope::from_str(text), None);
        e
    }

    #[test]
    fn completion_additional_edits_preserve_primary_unicode_cursor_and_undo() {
        let mut e = editor("α\nv");
        e.buffer.cursor = 3;
        let before = e.buffer.text.clone();
        apply_completion(&mut e,json!({"label":"variable","textEdit":{"range":{"start":{"line":1,"character":0},"end":{"line":1,"character":1}},"newText":"😀value"},"additionalTextEdits":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":0}},"newText":"use x;\n"}]}),Encoding::Utf16).unwrap();
        assert_eq!(e.buffer.text.to_string(), "use x;\nα\n😀value");
        assert_eq!(e.buffer.cursor, e.buffer.text.len_chars());
        e.buffer.undo();
        assert_eq!(e.buffer.text, before);
    }

    #[test]
    fn diagnostic_uris_follow_platform_path_identity() {
        assert!(same_document_uri(
            "file:///tmp/a%20b.rs",
            "file:///tmp/a%20b.rs"
        ));
        assert!(!same_document_uri("file:///tmp/a.rs", "file:///tmp/b.rs"));
        #[cfg(windows)]
        assert!(same_document_uri(
            "file:///C:/Users/filet/a.rs",
            "file:///c:/Users/filet/a.rs"
        ));
    }

    #[test]
    fn malformed_completion_edits_are_atomic() {
        let mut e = editor("v");
        e.buffer.cursor = 1;
        assert!(
            apply_completion(
                &mut e,
                json!({"label":"value","additionalTextEdits":[{"bad":true}]}),
                Encoding::Utf16
            )
            .is_err()
        );
        assert_eq!(e.buffer.text.to_string(), "v");
        assert_eq!(e.buffer.revision, 0);
    }
}

#[cfg(test)]
mod completion_pair_tests {
    use super::*;
    use crate::{
        config::Config,
        editor::{Editor, Mode},
        input::Action,
    };

    #[test]
    fn completion_reuses_owned_delimiters_and_snippet_cursor_without_recursive_pairs() {
        let mut e = Editor::new(Config::default());
        e.set_buffer(Buffer::new(
            ropey::Rope::from_str("foo"),
            Some("a.js".into()),
        ));
        e.buffer.cursor = 3;
        e.set_mode(Mode::Insert);
        e.type_character('(');
        apply_completion(&mut e,json!({"label":"foo","textEdit":{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":3}},"newText":"foo($0)"},"insertTextFormat":2}),Encoding::Utf16).unwrap();
        assert_eq!(e.buffer.text, "foo()");
        assert_eq!(e.buffer.cursor, 4);
        e.type_character(')');
        assert_eq!(e.buffer.text, "foo()");
        assert_eq!(e.buffer.cursor, 5);
        e.act(Action::Undo);
        assert_eq!(
            e.buffer.text, "foo()",
            "completion acceptance is independently undoable"
        );
    }

    #[test]
    fn completion_new_settings_persist_without_touching_user_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.toml");
        let c = crate::setup::save_setting(&path, "pairs.enabled", "false").unwrap();
        assert!(!c.pairs.enabled);
        let c = crate::setup::save_setting(&path, "completion.minimum_prefix", "2").unwrap();
        assert_eq!(c.completion.minimum_prefix, 2);
        let c = crate::setup::save_setting(&path, "completion.matching", "prefix").unwrap();
        assert_eq!(c.completion.matching, "prefix");
        assert!(Config::parse("[pairs.languages]\njs=['abc']").is_err());
        assert!(Config::parse("[completion]\nmatching='invented'").is_err());
    }
}
