use super::*;
use crate::{
    background::WakeGuard,
    buffer::Buffer,
    config::Config,
    editor::Mode,
    gui::{
        documents::Documents,
        model::Model,
        services::{Choice, Kind, Services},
    },
};
use ropey::Rope;

struct EditorFixture {
    root: PathBuf,
    documents: Documents,
    services: Services,
    wakes: mpsc::Receiver<()>,
    _guard: WakeGuard,
}

impl EditorFixture {
    fn new(data: &Path, root: &Path) -> Self {
        let config = Config {
            syntax: false,
            ..Config::default()
        };
        let (wake, wakes) = mpsc::sync_channel(1);
        let mut services = Services::new(root.into());
        services.manager = Manager::at(data.into(), root.into());
        Self {
            root: root.into(),
            documents: Documents::new(Model::new(config).unwrap()),
            services,
            wakes,
            _guard: WakeGuard::install(Arc::new(move || {
                let _ = wake.try_send(());
            })),
        }
    }

    fn trust(&mut self, trust: bool) {
        self.wait("manager idle", |fixture| !fixture.services.manager.busy);
        assert!(
            self.services
                .manager
                .submit(Operation::TrustWorkspace(trust))
        );
        self.wait("workspace trust change", |fixture| {
            !fixture.services.manager.busy && fixture.services.manager.snapshot.trusted == trust
        });
    }

    fn open(&mut self, file: &str, text: &str, at: usize, mode: Mode) {
        let path = self.root.join(file);
        std::fs::write(&path, text).unwrap();
        self.documents
            .add(Buffer::new(Rope::from_str(text), Some(path)), true)
            .unwrap();
        self.documents.editor.buffer.cursor = at;
        self.documents.editor.set_mode(mode);
        self.services.update(&self.documents);
    }

    fn wait(&mut self, operation: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.services.poll(&mut self.documents);
            if done(self) {
                return;
            }
            if self
                .wakes
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_err()
            {
                panic!(
                    "{operation} timed out for {:?}: message {:?}, manager error {:?}, runtimes {:?}, panel {:?}, diagnostics {:?}",
                    self.documents.editor.buffer.path,
                    self.services.message,
                    self.services.manager.error,
                    lsp_catalog::CATALOG
                        .iter()
                        .flat_map(|entry| self.services.runtime(entry.id).into_iter().map(
                            move |server| (entry.id, server.state, server.failure, server.stderr)
                        ))
                        .collect::<Vec<_>>(),
                    self.services.panel.as_ref().map(|panel| panel
                        .rows
                        .iter()
                        .take(15)
                        .map(|row| row.label.as_str())
                        .collect::<Vec<_>>()),
                    self.services
                        .diagnostic_reports()
                        .filter(|report| report.document == self.documents.id())
                        .map(|report| (
                            report.server,
                            report.revision,
                            report
                                .items
                                .iter()
                                .map(|item| item.message.as_str())
                                .collect::<Vec<_>>()
                        ))
                        .collect::<Vec<_>>()
                );
            }
        }
    }

    fn ready(&mut self, id: &str) {
        self.wait(id, |fixture| {
            fixture
                .services
                .runtime(id)
                .iter()
                .any(|runtime| runtime.state == "Running")
        });
    }

    fn request(&mut self, kind: Kind) {
        self.services.dismiss();
        self.services.request(&self.documents, kind, None);
    }

    fn select(&mut self, kind: Kind, mut matches: impl FnMut(&crate::gui::services::Row) -> bool) {
        self.wait(kind.method(), |fixture| {
            let Some(panel) = &mut fixture.services.panel else {
                return false;
            };
            if panel.kind != kind {
                return false;
            }
            let Some(index) = panel.rows.iter().position(&mut matches) else {
                return false;
            };
            panel.selected = index;
            true
        });
    }

    fn accept_edit(&mut self) {
        let revision = self.documents.editor.buffer.revision;
        assert!(self.services.accept(&mut self.documents).is_none());
        self.wait("accepted editor edit", |fixture| {
            fixture.documents.editor.buffer.revision != revision
        });
        self.services.update(&self.documents);
    }

    fn completion(&mut self, label: &str, inserted: &str, origin: &str) {
        self.request(Kind::Completion);
        self.select(Kind::Completion, |row| {
            row.label.starts_with(label) && matches!(&row.choice, Choice::Completion(item)
                if item["filavimProvider"].as_str().is_some_and(|provider| provider.starts_with(origin)))
        });
        self.accept_edit();
        let text = self.documents.editor.buffer.text.to_string();
        assert!(text.contains(inserted), "accepted text {text:?}");
    }

    fn diagnostic(&self, server: &str, message: &str) -> bool {
        self.services
            .current_diagnostics(self.documents.id(), self.documents.editor.buffer.revision)
            .any(|report| {
                report.server.starts_with(server)
                    && report
                        .items
                        .iter()
                        .any(|item| item.message.contains(message))
            })
    }

    fn shutdown(mut self) {
        self.services.shutdown();
        self.wait("editor shutdown", |fixture| fixture.services.stopped());
    }
}

fn operation(data: &Path, root: &Path, operation: Operation) -> Snapshot {
    execute(
        data,
        root,
        &BTreeSet::new(),
        Discovery::Catalog,
        operation,
        &AtomicBool::new(false),
        &|message| {
            eprintln!("{message}");
        },
    )
    .unwrap()
}

// Project dependencies are provisioned by this opt-in fixture, never by activation.
fn project_dependencies(data: &Path, root: &Path, packages: &[&str]) {
    let store = load(data).unwrap();
    let cancel = AtomicBool::new(false);
    let managed::NodeRuntime { node, cli, .. } =
        managed::node(data, &store, &cancel, &|_| {}).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mut command = Command::new(node);
    command
        .arg(cli)
        .arg("--cache")
        .arg(cache.path())
        .current_dir(root)
        .args([
            "install",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--registry=https://registry.npmjs.org",
            "--",
        ])
        .args(packages);
    managed::isolate_npm(&mut command, cache.path()).unwrap();
    run(command, &cancel, 120).unwrap();
}

#[test]
#[ignore = "opt-in managed HTML install, trust and real completion in isolated storage"]
fn managed_html_first_use() {
    const TOOL: &str = "html-language-server";
    let temporary = tempfile::tempdir().unwrap();
    let data = temporary.path().join("tools");
    let root = temporary.path().join("project");
    std::fs::create_dir(&root).unwrap();

    let mut editor = EditorFixture::new(&data, &root);
    editor.open("index.html", "<but", 4, Mode::Insert);
    editor.wait("document-scoped language discovery", |fixture| {
        fixture.services.manager.has_snapshot && !fixture.services.manager.busy
    });
    let initial = &editor.services.manager.snapshot;
    assert!(!initial.trusted);
    assert!(!initial.statuses[TOOL].managed);
    assert!(editor.services.runtime(TOOL).is_empty());

    let installed = operation(&data, &root, Operation::Install(TOOL.into()));
    assert!(installed.statuses[TOOL].managed);
    assert!(!installed.trusted);
    assert!(editor.services.manager.submit(Operation::Refresh));
    editor.wait("installed tool discovery", |fixture| {
        !fixture.services.manager.busy
    });
    let installed = &editor.services.manager.snapshot;
    assert!(installed.statuses[TOOL].managed);
    eprintln!(
        "Managed HTML version {}",
        installed.statuses[TOOL].version.as_deref().unwrap()
    );
    assert!(!installed.trusted);
    assert!(editor.services.runtime(TOOL).is_empty());

    editor.trust(true);
    editor.ready(TOOL);
    editor.completion("button", "<button", TOOL);
    assert_eq!(
        std::fs::read_to_string(root.join("index.html")).unwrap(),
        "<but"
    );
    editor.shutdown();
}

#[test]
#[ignore = "opt-in official downloads and real ecosystem editor acceptance"]
fn language_ecosystems_acceptance() {
    eprintln!(
        "REAL HOST {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let temporary = tempfile::tempdir().unwrap();
    let data = std::env::var_os("FILAVIM_ECOSYSTEM_TOOLS")
        .map_or_else(|| temporary.path().join("tools"), PathBuf::from);
    let root = temporary.path().join("project");
    let unrelated = temporary.path().join("unrelated");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&unrelated).unwrap();
    std::fs::write(root.join("package.json"), "{}").unwrap();
    for id in [
        "css-language-server",
        "tailwindcss",
        "yaml-language-server",
        "tombi",
        "lua-language-server",
        "gopls",
        "typescript-language-server",
    ] {
        let entry = lsp_catalog::entry(id).unwrap();
        let store = load(&data).unwrap();
        let store = if store.installed.contains_key(entry.package_owner()) {
            store
        } else {
            operation(&data, &root, Operation::Install(id.into())).store
        };
        eprintln!(
            "REAL VERSION {id}: {}",
            store.installed[entry.package_owner()].version
        );
    }

    let mut editor = EditorFixture::new(&data, &root);
    editor.trust(true);
    editor.open("index.html", "<but", 4, Mode::Insert);
    editor.ready("html-language-server");
    editor.completion("button", "<button", "html-language-server");
    assert!(editor.services.runtime("tailwindcss").is_empty());
    eprintln!("REAL HTML: inserted button completion");

    for (file, language, source) in [
        ("style.css", "css", ".button { dis }"),
        (
            "theme.scss",
            "scss",
            "$tone: red; .button { color: $tone; dis }",
        ),
        (
            "theme.less",
            "less",
            "@tone: red; .button { color: @tone; dis }",
        ),
    ] {
        editor.open(file, source, source.find("dis").unwrap() + 3, Mode::Insert);
        assert_eq!(crate::lsp::language(&root.join(file)), Some(language));
        editor.ready("css-language-server");
        editor.completion("display", "display:", "css-language-server");
        eprintln!("REAL {language}: inserted display completion");
    }

    editor.wait("manager idle", |fixture| !fixture.services.manager.busy);
    assert!(editor.services.manager.submit(Operation::Configure {
        workspace: true,
        change: Change::Settings(
            "yaml-language-server".into(),
            serde_json::json!({
                "yaml": {"schemaStore": {"enable": false}}
            })
        ),
    }));
    editor.wait("local-only YAML settings", |fixture| {
        !fixture.services.manager.busy
    });
    let schema = root.join("schema.json");
    std::fs::write(&schema, r#"{"type":"object","properties":{"name":{"type":"string"}},"required":["name"],"additionalProperties":false}"#).unwrap();
    let yaml = format!(
        "# yaml-language-server: $schema={}\nname: false\n",
        crate::lsp::uri(&schema).unwrap()
    );
    editor.open("config.yaml", &yaml, 0, Mode::Normal);
    editor.ready("yaml-language-server");
    editor.wait("YAML local schema validation", |fixture| {
        fixture.diagnostic("yaml-language-server", "string")
    });
    eprintln!("REAL YAML: local schema rejected boolean name");

    let toml = "[section]\nanswer=  42\n";
    editor.open("config.toml", toml, 0, Mode::Normal);
    editor.ready("tombi");
    editor.request(Kind::Formatting);
    editor.select(Kind::Formatting, |_| true);
    editor.accept_edit();
    assert_eq!(
        editor.documents.editor.buffer.text.to_string(),
        "[section]\nanswer = 42\n"
    );
    eprintln!("REAL TOML: applied and verified formatting");

    std::fs::write(root.join(".luarc.json"), "{}").unwrap();
    std::fs::write(
        root.join("helper.lua"),
        "local M = {}\nfunction M.answer() return 42 end\nreturn M\n",
    )
    .unwrap();
    let lua = "local M = require('helper')\nreturn M.answer()\n";
    editor.open(
        "main.lua",
        lua,
        lua.find("answer").unwrap() + 1,
        Mode::Normal,
    );
    editor.ready("lua-language-server");
    editor.request(Kind::Definition);
    editor.select(Kind::Definition, |row| {
        matches!(&row.choice, Choice::Location { path, .. }
        if path.file_name().unwrap() == "helper.lua")
    });
    assert!(
        matches!(editor.services.accept(&mut editor.documents), Some(Choice::Location { path, .. })
        if path.file_name().unwrap() == "helper.lua")
    );
    eprintln!("REAL Lua: resolved helper.lua definition");

    std::fs::write(
        root.join("go.mod"),
        "module example.com/filavim\n\ngo 1.24\n",
    )
    .unwrap();
    std::fs::write(
        root.join("helper.go"),
        "package demo\n\nfunc answer() int { return 42 }\n",
    )
    .unwrap();
    let go = "package demo\n\nvar result = answer()\n";
    editor.open("main.go", go, go.find("answer").unwrap() + 1, Mode::Normal);
    editor.ready("gopls");
    editor.request(Kind::Definition);
    editor.select(Kind::Definition, |row| {
        matches!(&row.choice, Choice::Location { path, .. }
        if path.file_name().unwrap() == "helper.go")
    });
    assert!(
        matches!(editor.services.accept(&mut editor.documents), Some(Choice::Location { path, .. })
        if path.file_name().unwrap() == "helper.go")
    );
    eprintln!("REAL Go: resolved helper.go definition");

    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"jsx":"preserve"},"include":["*.ts","*.tsx"]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("eslint.config.cjs"),
        "module.exports = [{ files: ['**/*.ts', '**/*.tsx'], languageOptions: { parser: require('@typescript-eslint/parser') }, rules: { semi: ['error', 'always'] } }];\n",
    )
    .unwrap();
    let ts =
        "const num = 5\nnum.toUpperCase();\nconst widget = { property: 1 };\nwidget.property;\n";
    editor.open("main.ts", ts, ts.find('\n').unwrap(), Mode::Normal);
    editor.wait("missing ESLint dependency", |fixture| {
        fixture
            .services
            .manager
            .snapshot
            .statuses
            .get("eslint")
            .and_then(|status| status.warning.as_deref())
            .is_some_and(|warning| warning.contains("ESLint is missing from this project"))
    });
    assert!(editor.services.runtime("eslint").is_empty());
    eprintln!("REAL ESLint: missing project dependency surfaced in manager");

    project_dependencies(
        &data,
        &root,
        &[
            "eslint@9.39.1",
            "@typescript-eslint/parser@8.48.1",
            "typescript@5.9.3",
            "tailwindcss@3.4.19",
        ],
    );
    std::fs::write(
        root.join("tailwind.config.cjs"),
        "module.exports = { content: ['./*.html'], theme: { extend: {} }, plugins: [] };\n",
    )
    .unwrap();
    editor.wait("manager idle", |fixture| !fixture.services.manager.busy);
    assert!(editor.services.manager.submit(Operation::Refresh));
    editor.ready("typescript-language-server");
    editor.ready("eslint");
    editor.wait("independent ESLint and TypeScript diagnostics", |fixture| {
        fixture.diagnostic("eslint", "Missing semicolon")
            && fixture.diagnostic("typescript-language-server", "toUpperCase")
    });
    editor.request(Kind::Actions);
    editor.select(Kind::Actions, |row| {
        row.label.to_lowercase().contains("semi")
            && matches!(&row.choice, Choice::Action(action) if action.server.starts_with("eslint@"))
    });
    editor.accept_edit();
    assert!(
        editor
            .documents
            .editor
            .buffer
            .text
            .to_string()
            .starts_with("const num = 5;")
    );
    editor.wait("ESLint clears only its diagnostics", |fixture| {
        fixture
            .services
            .current_diagnostics(
                fixture.documents.id(),
                fixture.documents.editor.buffer.revision,
            )
            .any(|report| report.server.starts_with("eslint@") && report.items.is_empty())
            && fixture.diagnostic("typescript-language-server", "toUpperCase")
    });
    assert!(editor.documents.editor.buffer.undo());
    assert_eq!(editor.documents.editor.buffer.text.to_string(), ts);
    editor.services.update(&editor.documents);
    editor.wait("restored ESLint diagnostic after undo", |fixture| {
        fixture.diagnostic("eslint", "Missing semicolon")
            && fixture.diagnostic("typescript-language-server", "toUpperCase")
    });
    editor.services.control("eslint", true, true);
    assert!(editor.diagnostic("typescript-language-server", "toUpperCase"));
    editor.wait("ESLint restart", |fixture| {
        fixture.diagnostic("eslint", "Missing semicolon")
    });
    editor.services.control("eslint", false, false);
    assert!(editor.services.runtime("eslint").is_empty());
    assert!(editor.diagnostic("typescript-language-server", "toUpperCase"));
    let property = ts.rfind("property").unwrap();
    editor
        .documents
        .editor
        .buffer
        .replace(property + 3..property + "property".len(), "");
    editor.documents.editor.buffer.cursor = property + 3;
    editor.documents.editor.set_mode(Mode::Insert);
    editor.services.update(&editor.documents);
    editor.completion("property", "widget.property;", "typescript-language-server");
    assert_eq!(editor.documents.editor.buffer.text.to_string(), ts);
    eprintln!(
        "REAL ESLint: applied and undid quick fix, isolated diagnostic clearing/stop/restart, retained TS completion"
    );

    let tsx = "const title: string = 'example'\nconst wrong: string = 42;\nexport const view = <section>{title}</section>;\n";
    editor.open("sample.tsx", tsx, tsx.find('\n').unwrap(), Mode::Normal);
    editor.services.control("eslint", true, true);
    editor.ready("eslint");
    editor.wait("TSX diagnostics from ESLint and TypeScript", |fixture| {
        fixture.diagnostic("eslint", "Missing semicolon")
            && fixture.diagnostic("typescript-language-server", "not assignable")
    });
    editor.request(Kind::Actions);
    editor.select(Kind::Actions, |row| {
        row.label.to_lowercase().contains("semi")
            && matches!(&row.choice, Choice::Action(action) if action.server.starts_with("eslint@"))
    });
    editor.accept_edit();
    assert!(
        editor
            .documents
            .editor
            .buffer
            .text
            .to_string()
            .starts_with("const title: string = 'example';")
    );
    assert!(editor.documents.editor.buffer.undo());
    assert_eq!(editor.documents.editor.buffer.text.to_string(), tsx);
    eprintln!(
        "REAL ESLint TSX: TypeScript parser 8.48.1, JSX and types parsed, fix accepted and undone"
    );

    let html = "<div class=\"flex-co\"></div>";
    editor.open(
        "classes.html",
        html,
        html.find("flex-co").unwrap() + "flex-co".len(),
        Mode::Insert,
    );
    editor.ready("tailwindcss");
    editor.ready("html-language-server");
    editor.completion("flex-col", "class=\"flex-col", "tailwindcss");
    editor.open("plain.html", "<but", 4, Mode::Insert);
    editor.completion("button", "<button", "html-language-server");
    eprintln!("REAL Tailwind: inserted flex-col while HTML completion remained available");

    operation(&data, &unrelated, Operation::TrustWorkspace(true));
    editor.root = unrelated.clone();
    editor.services.root = unrelated;
    editor.open("unrelated.html", "<but", 4, Mode::Insert);
    editor.wait("unrelated project activation", |fixture| {
        fixture.services.manager.snapshot.trusted
            && fixture.services.runtime("tailwindcss").is_empty()
            && fixture
                .services
                .runtime("html-language-server")
                .iter()
                .any(|server| server.root == fixture.root && server.state == "Running")
    });
    editor.completion("button", "<button", "html-language-server");
    assert!(editor.services.runtime("eslint").is_empty());
    editor.trust(false);
    assert!(editor.services.runtime("html-language-server").is_empty());
    eprintln!(
        "REAL lifecycle: companions idle in unrelated trusted project, trust revoked, editor shutdown"
    );
    editor.shutdown();
}

#[test]
#[ignore = "requires a process PATH without Go"]
fn missing_go_toolchain_acceptance() {
    assert!(
        managed::go_toolchain().is_err(),
        "Run this fixture with Go removed from PATH"
    );
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("tools");
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let mut editor = EditorFixture::new(&data, &root);
    editor.trust(true);
    editor.open("main.go", "package fixture\n", 0, Mode::Normal);
    editor.wait("missing Go toolchain manager warning", |fixture| {
        fixture
            .services
            .manager
            .snapshot
            .statuses
            .get("gopls")
            .and_then(|status| status.warning.as_deref())
            .is_some_and(|warning| warning.contains("Install or update Go"))
    });
    assert!(editor.services.runtime("gopls").is_empty());
    editor.wait("manager idle", |fixture| !fixture.services.manager.busy);
    assert!(
        editor
            .services
            .manager
            .submit(Operation::Install("gopls".into()))
    );
    editor.wait("missing Go installation prerequisite", |fixture| {
        fixture
            .services
            .manager
            .error
            .as_deref()
            .is_some_and(|warning| warning.contains("Install or update Go"))
    });
    eprintln!("REAL Go prerequisite: manager status and install both reported missing Go");
    editor.shutdown();
}

#[test]
#[ignore = "opt-in real Tailwind v4 language server and npm project fixture"]
fn tailwind_v4_css_entrypoint_acceptance() {
    let temporary = tempfile::tempdir().unwrap();
    let data = std::env::var_os("FILAVIM_ECOSYSTEM_TOOLS")
        .map_or_else(|| temporary.path().join("tools"), PathBuf::from);
    let root = temporary.path().join("css-first");
    let plain = temporary.path().join("plain");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&plain).unwrap();
    std::fs::write(root.join("package.json"), r#"{"private":true}"#).unwrap();

    for id in ["html-language-server", "tailwindcss"] {
        if !load(&data).unwrap().installed.contains_key(id) {
            operation(&data, &root, Operation::Install(id.into()));
        }
        eprintln!("REAL {id} {}", load(&data).unwrap().installed[id].version);
    }
    project_dependencies(&data, &root, &["tailwindcss@4.3.5"]);
    std::fs::write(
        root.join("app.css"),
        "@import \"tailwindcss\";\n@theme { --color-filavim-lime: #abc123; }\n",
    )
    .unwrap();

    let mut editor = EditorFixture::new(&data, &root);
    let source = "<main class=\"flex grid bg-filavim-l\">Demo</main>";
    let prefix = source.find("bg-filavim-l").unwrap() + "bg-filavim-l".len();
    editor.open("index.html", source, prefix, Mode::Insert);
    editor.wait("untrusted workspace resolved", |fixture| {
        fixture.services.manager.has_snapshot
    });
    assert!(editor.services.runtime("tailwindcss").is_empty());
    assert!(editor.services.runtime("html-language-server").is_empty());

    editor.trust(true);
    editor.ready("html-language-server");
    editor.ready("tailwindcss");
    editor.wait(
        "Tailwind conflict diagnostic from the CSS-first project",
        |fixture| fixture.diagnostic("tailwindcss", "same CSS properties"),
    );
    editor.completion("bg-filavim-lime", "bg-filavim-lime", "tailwindcss");
    editor.documents.editor.set_mode(Mode::Normal);
    editor.documents.editor.buffer.cursor = source.find("bg-filavim-l").unwrap() + 4;
    editor.services.update(&editor.documents);
    editor.request(Kind::Hover);
    editor.select(Kind::Hover, |row| {
        row.label.contains("--color-filavim-lime")
    });
    editor.open("ordinary.html", "<but", 4, Mode::Insert);
    editor.completion("button", "<button", "html-language-server");

    editor.services.control("tailwindcss", false, false);
    editor.services.update(&editor.documents);
    assert!(editor.services.runtime("tailwindcss").is_empty());
    assert!(editor.services.completion_ready(&editor.documents));
    editor.services.control("tailwindcss", true, true);
    editor.services.update(&editor.documents);
    editor.ready("tailwindcss");
    editor.open("restart.html", source, prefix, Mode::Insert);
    editor.wait("Tailwind project reloaded", |fixture| {
        fixture.diagnostic("tailwindcss", "same CSS properties")
    });
    editor.completion("bg-filavim-lime", "bg-filavim-lime", "tailwindcss");
    editor.trust(false);
    assert!(editor.services.runtime("tailwindcss").is_empty());
    assert!(editor.services.runtime("html-language-server").is_empty());

    operation(&data, &plain, Operation::TrustWorkspace(true));
    editor.root = plain.clone();
    editor.services.root = plain;
    editor.open("index.html", "<but", 4, Mode::Insert);
    editor.ready("html-language-server");
    assert!(editor.services.runtime("tailwindcss").is_empty());
    editor.completion("button", "<button", "html-language-server");
    editor.shutdown();
    eprintln!(
        "REAL Tailwind 4.3.5: CSS-first utility completion, hover, conflict diagnostics, HTML completion, stop/restart, trust and project switching"
    );
}
