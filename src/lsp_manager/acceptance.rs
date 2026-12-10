//! Opt-in real packages exercised through the editor service and managed installer.
use super::*;
use serde_json::json;

fn real_editor_navigation(
    services: &mut crate::gui::services::Services,
    docs: &mut crate::gui::documents::Documents,
    id: &str,
    capabilities: &Value,
) {
    use crate::gui::services::Kind;
    let source = match id {
        "rust-analyzer" => "fn greet(value:i32)->i32{value+1}\nfn main(){let _result=greet(1);}\n",
        "clangd" => "int greet(int value){return value+1;}\nint main(){return greet(1);}\n",
        "typescript-language-server" => {
            "function greet(value:number){return value+1;}\nconst result=greet(1);\n"
        }
        "pyright" => "def greet(value: int) -> int:\n    return value+1\nresult=greet(1)\n",
        "json-language-server" => "{\"$schema\":\"./schema.json\",\"property\":\"name\"}\n",
        _ => return,
    };
    let path = docs.editor.buffer.path.clone().unwrap();
    let disk = std::fs::read(&path).unwrap();
    docs.editor.snippet = None;
    docs.editor.set_mode(crate::editor::Mode::Normal);
    let end = docs.editor.buffer.text.len_chars();
    docs.editor.buffer.replace(0..end, source);
    let symbol = if id == "json-language-server" {
        "property"
    } else {
        "greet"
    };

    let symbol_at = source.rfind(symbol).unwrap();

    for (capability, kind, position, params) in [
        ("hoverProvider", Kind::Hover, symbol_at + 1, None),
        (
            "signatureHelpProvider",
            Kind::Signature,
            symbol_at + symbol.len() + 1,
            None,
        ),
        ("referencesProvider", Kind::References, symbol_at + 1, None),
        (
            "documentSymbolProvider",
            Kind::DocumentSymbols,
            symbol_at + 1,
            None,
        ),
        (
            "workspaceSymbolProvider",
            Kind::WorkspaceSymbols,
            symbol_at + 1,
            Some(json!({"query":symbol})),
        ),
        (
            "renameProvider",
            Kind::Rename,
            symbol_at + 1,
            Some(json!({"newName":"welcome"})),
        ),
        ("documentFormattingProvider", Kind::Formatting, 0, None),
    ] {
        if capabilities[capability].is_null() || capabilities[capability] == false {
            continue;
        }

        services.dismiss();
        docs.editor.buffer.cursor = position;
        services.update(docs);
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut next_request = Instant::now();
        let verified = loop {
            services.poll(docs);

            if services.panel.as_ref().is_some_and(|p| {
                p.kind == kind
                    && p.rows
                        .iter()
                        .any(|row| !row.label.is_empty() && row.label != "No information")
            }) {
                break true;
            }

            let now = Instant::now();
            if now >= deadline {
                break false;
            }
            if now >= next_request {
                services.request(docs, kind, params.clone());
                next_request = now + Duration::from_millis(500);
            }

            std::thread::sleep(Duration::from_millis(15));
        };

        if !verified {
            eprintln!(
                "REAL EXTENDED {id} {}: advertised, no usable result for this fixture ({:?})",
                kind.method(),
                services.message
            );
            continue;
        }

        if matches!(kind, Kind::Rename | Kind::Formatting) {
            let revision = docs.editor.buffer.revision;
            services.accept(docs);
            let deadline = Instant::now() + Duration::from_secs(8);
            while services.workspace_active() && Instant::now() < deadline {
                services.poll(docs);
                std::thread::sleep(Duration::from_millis(15));
            }

            assert!(
                !services.workspace_active(),
                "{id}: {} edit did not settle",
                kind.method()
            );

            if docs.editor.buffer.revision == revision {
                eprintln!(
                    "REAL EXTENDED {id} {}: no buffer change ({:?})",
                    kind.method(),
                    services.message
                );
                continue;
            }

            if kind == Kind::Rename {
                assert_eq!(
                    docs.editor.buffer.text.to_string(),
                    source.replace("greet", "welcome")
                );
            }

            assert_eq!(std::fs::read(&path).unwrap(), disk);
            docs.editor.buffer.undo();
            assert_eq!(docs.editor.buffer.text.to_string(), source);
        }

        eprintln!("REAL EXTENDED {id} {}: verified", kind.method());
    }
}

fn real_editor_code_action(
    services: &mut crate::gui::services::Services,
    docs: &mut crate::gui::documents::Documents,
    id: &str,
    caps: &Value,
) {
    use crate::gui::services::{Choice, Kind};

    let (source, at, title, expected_edit) = match id {
        "rust-analyzer" => (
            "mod helper;\nfn main() {}\n",
            "helper",
            "create module",
            None,
        ),
        "clangd" => (
            "int main() { int widget = 1; return widgte; }\n",
            "widgte",
            "widget",
            Some("return widget;"),
        ),
        "typescript-language-server" => (
            "interface Greets { greet(): string }\nclass Greeter implements Greets {}\nclass Other implements Greets {}\n",
            "Greeter",
            "implement all",
            Some("greet(): string {"),
        ),
        "pyright" => (
            "import filavim_fixture_package\nfilavim_fixture_package.greet()\n",
            "filavim_fixture_package",
            "create type stub",
            None,
        ),
        _ => {
            assert!(caps["codeActionProvider"].is_null() || caps["codeActionProvider"] == false);
            return;
        }
    };
    assert!(!caps["codeActionProvider"].is_null() && caps["codeActionProvider"] != false);
    let path = docs.editor.buffer.path.clone().unwrap();
    let disk = std::fs::read(&path).unwrap();
    let root = path.parent().unwrap();
    let resource = if id == "rust-analyzer" {
        root.join("helper.rs")
    } else {
        root.join("typings/filavim_fixture_package/__init__.pyi")
    };
    services.dismiss();
    let end = docs.editor.buffer.text.len_chars();
    docs.editor.buffer.replace(0..end, source);
    docs.editor.buffer.cursor = source.find(at).unwrap() + 1;
    services.update(docs);

    let mut stale_selection_checked = id != "typescript-language-server";
    let mut accepted = false;
    let mut resolved = false;
    let mut command_advertised = false;
    let mut request_at = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut offered = Vec::new();
    loop {
        services.poll(docs);
        if let Some(approval) = services.workspace_approval() {
            services.workspace_answer(docs, approval.token, true);
            eprintln!("REAL ACTION {id}: approved workspace operation");
        }
        if let Some(panel) = &mut services.panel {
            if !accepted && panel.kind == Kind::Actions {
                offered = panel.rows.iter().map(|row| row.label.clone()).collect();
                if let Some(index) = panel
                    .rows
                    .iter()
                    .position(|row| row.label.to_ascii_lowercase().contains(title))
                {
                    panel.selected = index;
                    if !stale_selection_checked {
                        let at = docs.editor.buffer.text.len_chars();
                        docs.editor.buffer.replace(at..at, "\n");
                        let revision = docs.editor.buffer.revision;
                        services.accept(docs);
                        assert_eq!(docs.editor.buffer.revision, revision);
                        docs.editor.buffer.undo();
                        docs.editor.buffer.cursor = source.find("Greeter").unwrap() + 1;
                        services.update(docs);
                        stale_selection_checked = true;
                    } else {
                        let Choice::Action(action) = &panel.rows[index].choice else {
                            panic!("Expected an actionable real-server row");
                        };
                        let command = if action.value["command"].is_string() {
                            &action.value["command"]
                        } else {
                            &action.value["command"]["command"]
                        };
                        command_advertised = caps["executeCommandProvider"]["commands"]
                            .as_array()
                            .is_some_and(|commands| commands.contains(command));
                        eprintln!(
                            "REAL ACTION {id}: {} (edit {}, command {}, resolve capability {})",
                            panel.rows[index].label,
                            !action.value["edit"].is_null(),
                            !action.value["command"].is_null(),
                            caps["codeActionProvider"]["resolveProvider"]
                        );
                        services.accept(docs);
                        accepted = true;
                    }
                }
            } else if accepted && panel.kind == Kind::ActionResolve {
                eprintln!("REAL ACTION {id}: resolved action through the service");
                services.accept(docs);
                resolved = true;
            }
        }
        if !accepted && Instant::now() >= request_at {
            services.request(docs, Kind::Actions, None);
            request_at = Instant::now() + Duration::from_millis(750);
        }
        if accepted && !services.workspace_active() {
            if id == "pyright" && !command_advertised {
                assert_eq!(
                    services.message.as_deref(),
                    Some("Server command was not advertised; nothing was executed")
                );
                assert!(!resource.exists());
                eprintln!(
                    "REAL ACTION pyright: the offered stub command was absent from executeCommandProvider; execution was refused"
                );
                break;
            }
            let command_completed = services
                .panel
                .as_ref()
                .is_some_and(|p| p.kind == Kind::Execute);
            if let Some(expected) = expected_edit {
                let edits = docs
                    .editor
                    .buffer
                    .text
                    .to_string()
                    .matches(expected)
                    .count();
                let required = if id == "typescript-language-server" {
                    2
                } else {
                    1
                };
                if edits == required && (!command_advertised || command_completed) {
                    if id == "typescript-language-server" {
                        assert!(resolved && command_advertised && command_completed);
                        eprintln!(
                            "REAL ACTION {id}: combined edit applied and advertised command acknowledged"
                        );
                    }
                    assert!(docs.editor.buffer.dirty());
                    docs.editor.buffer.undo();
                    assert_eq!(docs.editor.buffer.text.to_string(), source);
                    break;
                }
            } else if resource.is_file() {
                assert_eq!(docs.editor.buffer.text.to_string(), source);
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{id}: action {title:?} did not complete; offered {offered:?}; message {:?}",
            services.message
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read(path).unwrap(), disk);
    eprintln!("REAL ACTION {id}: verified expected result with source file unchanged on disk");
}

pub(super) fn real_editor_completion(
    data: &Path,
    workspace: &Path,
    id: &str,
    file: &str,
    text: &str,
    expected: &str,
) {
    use crate::gui::{
        documents::Documents,
        model::Model,
        services::{Kind, Services},
    };

    if !lsp_catalog::entry(id).unwrap().recommended {
        execute(
            data,
            workspace,
            &BTreeSet::new(),
            Discovery::Catalog,
            Operation::Configure {
                workspace: false,
                change: Change::Select(id.into()),
            },
            &AtomicBool::new(false),
            &|_| {},
        )
        .unwrap();
    }

    let path = workspace.join(file);
    std::fs::write(&path, text).unwrap();
    let mut docs = Documents::new(
        Model::new(crate::config::Config {
            syntax: false,
            ..Default::default()
        })
        .unwrap(),
    );
    docs.add(
        crate::buffer::Buffer::new(ropey::Rope::from_str(text), Some(path)),
        true,
    )
    .unwrap();
    docs.editor.set_mode(crate::editor::Mode::Insert);
    docs.editor.buffer.cursor = text.chars().count();
    let mut services = Services::new(workspace.into());
    services.manager = Manager::at(data.into(), workspace.into());
    execute(
        data,
        workspace,
        &BTreeSet::new(),
        Discovery::Catalog,
        Operation::TrustWorkspace(true),
        &AtomicBool::new(false),
        &|_| {},
    )
    .unwrap();
    let started = Instant::now();
    let mut request = Instant::now() - Duration::from_secs(2);

    loop {
        services.poll(&mut docs);
        services.update(&docs);

        if services.panel.as_ref().is_some_and(|p| {
            p.kind == Kind::Completion && p.rows.iter().any(|r| r.label.starts_with(expected))
        }) {
            break;
        }

        assert!(
            started.elapsed() < Duration::from_secs(35),
            "{id} did not return {expected} completion: {:?}",
            services.runtime(id)
        );

        if services.runtime(id).iter().any(|s| s.state == "Running")
            && request.elapsed() > Duration::from_millis(500)
        {
            services.request(&docs, Kind::Completion, None);
            request = Instant::now();
        }

        std::thread::sleep(Duration::from_millis(20));
    }

    eprintln!(
        "REAL EDITOR {id}: received expected {expected} completion through Services/popup preparation"
    );
    // A real server list must remain usable after another typed character,
    // including its original LSP replacement range and any resolve response.
    let session = services.panel.as_ref().unwrap().request;
    let prefix = crate::gui::completion::prefix(&docs.editor.buffer);
    let query = docs
        .editor
        .buffer
        .text
        .slice(prefix..docs.editor.buffer.cursor)
        .to_string();

    if let Some(c) = expected.chars().nth(query.chars().count()) {
        docs.editor.type_character(c);
        services.update(&docs);
        services.automatic_completion(&docs);
        assert_eq!(services.panel.as_ref().unwrap().request, session);
    }

    let panel = services.panel.as_mut().unwrap();
    panel.selected = panel
        .rows
        .iter()
        .position(|r| r.label.starts_with(expected))
        .unwrap();
    let before_acceptance = docs.editor.buffer.revision;
    services.accept(&mut docs);
    let accept_started = Instant::now();

    while docs.editor.buffer.revision == before_acceptance {
        services.poll(&mut docs);
        assert!(
            accept_started.elapsed() < Duration::from_secs(10),
            "{id} completion acceptance failed: {:?}",
            services.message
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    assert!(!docs.editor.buffer.text.to_string().contains("${"));
    eprintln!("REAL EDITOR {id}: retained session through typing and accepted rebased completion");

    if [
        "rust-analyzer",
        "clangd",
        "typescript-language-server",
        "pyright",
        "json-language-server",
    ]
    .contains(&id)
    {
        docs.editor.snippet = None;
        let content = docs.editor.buffer.text.to_string();
        docs.editor.buffer.cursor = content[..content.rfind(expected).unwrap()].chars().count() + 1;
        services.update(&docs);
        let started = Instant::now();

        while services
            .current_diagnostics(docs.id(), docs.editor.buffer.revision)
            .next()
            .is_none()
        {
            services.poll(&mut docs);
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{id}: no revision-current diagnostics received"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        eprintln!("REAL EDITOR {id}: received revision-current diagnostics");

        if services.runtime(id).iter().any(|r| {
            r.capabilities["definitionProvider"] == true
                || r.capabilities["definitionProvider"].is_object()
        }) {
            services.request(&docs, Kind::Definition, None);
            let started = Instant::now();
            let mut requested = Instant::now();

            loop {
                services.poll(&mut docs);
                if requested.elapsed() > Duration::from_millis(500) {
                    services.request(&docs, Kind::Definition, None);
                    requested = Instant::now();
                }

                if services
                    .message
                    .as_ref()
                    .is_some_and(|m| m.contains("-32801"))
                {
                    services.message = None;
                    services.request(&docs, Kind::Definition, None);
                }

                if services
                    .panel
                    .as_ref()
                    .is_some_and(|p| p.kind == Kind::Definition && !p.rows.is_empty())
                {
                    break;
                }

                assert!(
                    started.elapsed() < Duration::from_secs(20),
                    "{id}: no definition location: {:?}",
                    services.message
                );
                std::thread::sleep(Duration::from_millis(20));
            }

            eprintln!("REAL EDITOR {id}: definition navigation returned a location");
        } else {
            eprintln!("REAL EDITOR {id}: definition unsupported");
        }

        let runtime = services.runtime(id);
        let caps = &runtime
            .iter()
            .find(|server| server.state == "Running")
            .unwrap()
            .capabilities;

        for capability in [
            "hoverProvider",
            "signatureHelpProvider",
            "referencesProvider",
            "documentSymbolProvider",
            "workspaceSymbolProvider",
            "documentFormattingProvider",
            "renameProvider",
            "codeActionProvider",
        ] {
            let advertised = !caps[capability].is_null() && caps[capability] != false;
            eprintln!(
                "REAL CAPABILITY {id} {capability}: {}",
                if advertised {
                    "advertised"
                } else {
                    "unsupported"
                }
            );
        }

        real_editor_navigation(&mut services, &mut docs, id, caps);
        real_editor_code_action(&mut services, &mut docs, id, caps);
        services.control(id, false, false);
        services.update(&docs);
        assert!(services.runtime(id).is_empty());
        services.control(id, true, false);
        let restart_started = Instant::now();

        while !services
            .runtime(id)
            .iter()
            .any(|server| server.state == "Running")
        {
            services.poll(&mut docs);
            services.update(&docs);
            assert!(
                restart_started.elapsed() < Duration::from_secs(20),
                "{id}: did not restart"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        eprintln!("REAL EDITOR {id}: stopped and restarted");
    }

    if id == "basedpyright" {
        let start = Instant::now();

        while !services
            .diagnostic_reports()
            .any(|report| report.server.starts_with("ruff@") && !report.items.is_empty())
        {
            services.poll(&mut docs);
            services.update(&docs);
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "Ruff did not publish diagnostics: {:?}",
                services.runtime("ruff")
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        eprintln!("REAL EDITOR Ruff: nonempty diagnostics alongside basedpyright");
    }

    services.shutdown();
    let stopped = Instant::now();

    while !services.stopped() {
        services.poll(&mut docs);
        assert!(stopped.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "opt-in official downloads and real five-server completion acceptance"]
fn required_catalog_install_and_completion_acceptance() {
    let temporary = tempfile::tempdir().unwrap();
    let data = temporary.path().join("tools");
    let workspace = temporary.path().join("project");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("Cargo.toml"), "[package]\nname=\"acceptance\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[[bin]]\nname=\"acceptance\"\npath=\"main.rs\"\n").unwrap();
    std::fs::write(
        workspace.join("tsconfig.json"),
        "{\"compilerOptions\":{\"strict\":true}}",
    )
    .unwrap();
    std::fs::write(
        workspace.join("schema.json"),
        r#"{"type":"object","properties":{"property":{"type":"string","description":"Name shown in the fixture"}}}"#,
    )
    .unwrap();
    std::fs::write(
        workspace.join("pyrightconfig.json"),
        r#"{"venvPath":".","venv":"fixture-venv","reportMissingTypeStubs":"warning"}"#,
    )
    .unwrap();
    let libraries = if cfg!(windows) {
        "Lib/site-packages"
    } else {
        "lib/python3.12/site-packages"
    };
    let module = workspace
        .join("fixture-venv")
        .join(libraries)
        .join("filavim_fixture_package");
    std::fs::create_dir_all(&module).unwrap();
    std::fs::write(
        module.join("__init__.py"),
        "def greet() -> str:\n    return 'hi'\n",
    )
    .unwrap();

    for (id, file, text, expected) in [
        (
            "rust-analyzer",
            "main.rs",
            "struct Widget { field: u32 }\nfn main() { let w = Widget { field: 1 }; w.fi",
            "field",
        ),
        (
            "clangd",
            "main.cpp",
            "struct Widget { int field; }; int main() { Widget w; w.fi",
            "field",
        ),
        (
            "typescript-language-server",
            "main.ts",
            "const widget = { property: 1 };\nwidget.pro",
            "property",
        ),
        (
            "pyright",
            "main.py",
            "class Thing:\n    def upper(self) -> str:\n        return 'hi'\ntext = Thing()\ntext.upp",
            "upper",
        ),
        (
            "json-language-server",
            "test.json",
            "{\"$schema\":\"./schema.json\",\"pro",
            "property",
        ),
    ] {
        let result = execute(
            &data,
            &workspace,
            &BTreeSet::new(),
            Discovery::Catalog,
            Operation::Install(id.into()),
            &AtomicBool::new(false),
            &|message| eprintln!("{id}: {message}"),
        );
        let snapshot = result.unwrap_or_else(|error| panic!("{id} install failed: {error:#}"));
        eprintln!(
            "REAL VERSION {id}: {}",
            snapshot.store.installed[id].version
        );
        real_editor_completion(&data, &workspace, id, file, text, expected);
    }

    // Exercise real staging after a working receipt already exists.
    let before = std::fs::read(data.join("state.json")).unwrap();
    let cancel = AtomicBool::new(false);
    let json = "json-language-server";
    let paths = BTreeSet::new();
    let failed = execute(
        &data,
        &workspace,
        &paths,
        Discovery::Catalog,
        Operation::Install(json.into()),
        &cancel,
        &|message| {
            if message.starts_with("Checking LSP initialize") {
                cancel.store(true, Ordering::Release);
            }
        },
    );
    assert!(cancel.load(Ordering::Acquire));
    assert!(failed.is_err());
    assert_eq!(std::fs::read(data.join("state.json")).unwrap(), before);
    eprintln!("REAL INSTALL: cancelled update after staging; previous receipt unchanged");

    cancel.store(false, Ordering::Release);
    let snapshot = execute(
        &data,
        &workspace,
        &paths,
        Discovery::Catalog,
        Operation::Install(json.into()),
        &cancel,
        &|_| {},
    )
    .unwrap();
    let previous = &snapshot.store.previous[json];
    assert!(previous.directory.is_dir());
    let Some(old_node) = snapshot.store.managed_node.as_ref() else {
        eprintln!(
            "REAL RUNTIME: compatible system Node was reused; no managed dependents to migrate"
        );
        return;
    };
    let launch = &snapshot.store.installed[json].launch;
    assert_eq!(
        launch.command.canonicalize().unwrap(),
        old_node.canonicalize().unwrap()
    );
    let running = crate::lsp::Client::start(
        ServerConfig {
            name: json.into(),
            command: launch.command.to_string_lossy().into(),
            args: launch.args.clone(),
            ..Default::default()
        },
        workspace.clone(),
        Duration::from_secs(15),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match running
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            crate::lsp::Event::Ready { .. } => break,
            crate::lsp::Event::Stopped(error) => {
                panic!("Managed lease fixture failed startup: {error}")
            }
            _ => {}
        }
    }
    let before = std::fs::read(data.join("state.json")).unwrap();
    let interrupted = execute(
        &data,
        &workspace,
        &paths,
        Discovery::Catalog,
        Operation::RepairRuntime,
        &cancel,
        &|message| {
            if message.starts_with("Validating pyright ") {
                cancel.store(true, Ordering::Release);
            }
        },
    );
    assert!(cancel.load(Ordering::Acquire));
    assert!(interrupted.is_err());
    assert_eq!(std::fs::read(data.join("state.json")).unwrap(), before);
    assert!(old_node.is_file());
    eprintln!("REAL RUNTIME: interrupted repair preserved the active and rollback receipts");

    cancel.store(false, Ordering::Release);
    let repaired = execute(
        &data,
        &workspace,
        &paths,
        Discovery::Catalog,
        Operation::RepairRuntime,
        &cancel,
        &|message| eprintln!("REAL RUNTIME: {message}"),
    )
    .unwrap();
    let node = repaired.store.managed_node.as_ref().unwrap();
    assert_ne!(node, old_node);
    for id in ["typescript-language-server", "pyright", json] {
        assert_eq!(&repaired.store.installed[id].launch.command, node);
    }
    assert_eq!(&repaired.store.previous[json].launch.command, node);
    let rolled_back = execute(
        &data,
        &workspace,
        &paths,
        Discovery::Catalog,
        Operation::Rollback(json.into()),
        &cancel,
        &|_| {},
    )
    .unwrap();
    assert_eq!(
        rolled_back.store.installed[json].directory,
        previous.directory
    );
    assert_eq!(&rolled_back.store.installed[json].launch.command, node);
    let version = run(command(node, &["--version".into()]), &cancel, 5).unwrap();
    execute(
        &data,
        &workspace,
        &paths,
        Discovery::Catalog,
        Operation::Cleanup,
        &cancel,
        &|_| {},
    )
    .unwrap();
    assert!(old_node.is_file());
    assert!(!running.stopped.load(Ordering::Acquire));
    running.shutdown();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !running.stopped.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "Managed lease fixture failed to stop"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    for event in running.events.try_iter() {
        if let crate::lsp::Event::Stopped(error) = event {
            panic!("Managed lease fixture failed graceful shutdown: {error}");
        }
    }
    execute(
        &data,
        &workspace,
        &paths,
        Discovery::Catalog,
        Operation::Cleanup,
        &cancel,
        &|_| {},
    )
    .unwrap();
    assert!(!old_node.exists());
    assert!(node.is_file());
    eprintln!(
        "REAL RUNTIME: {} repair and rollback associations verified; unused runtime reclaimed after lease release",
        version.trim()
    );
}
