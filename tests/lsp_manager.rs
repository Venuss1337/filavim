//! Manager/client integration using owned temp state and local mock processes only.
mod support;
use filavim::{
    buffer::Buffer,
    config::Config,
    gui::{
        documents::Documents,
        model::Model,
        services::{Kind, Services},
    },
    lsp_manager::Manager,
};
use ropey::Rope;
use std::{
    io::{ErrorKind, Read},
    net::{TcpListener, TcpStream},
    path::Path,
    thread,
    time::{Duration, Instant},
};
fn until(mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if f() {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    panic!("LSP integration deadline exceeded");
}
fn add(docs: &mut Documents, path: &Path) {
    std::fs::write(path, "value = 1\nvalue\n").unwrap();
    docs.add(
        Buffer::new(Rope::from_str("value = 1\nvalue\n"), Some(path.into())),
        true,
    )
    .unwrap();
}

fn descendant_listener() -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    listener
}

fn connected_descendant(listener: &TcpListener) -> TcpStream {
    let mut connection = None;
    until(|| match listener.accept() {
        Ok((socket, _)) => {
            connection = Some(socket);
            true
        }
        Err(error) if error.kind() == ErrorKind::WouldBlock => false,
        Err(error) => panic!("Fixture accept failed: {error}"),
    });
    let connection = connection.unwrap();
    connection.set_nonblocking(false).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    connection
}

fn assert_descendant_terminated(mut connection: TcpStream) {
    match connection.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
        result => panic!("Descendant still holds its socket: {result:?}"),
    }
}

#[test]
fn transport_releases_inherited_pipes_and_descendants_after_server_exit() {
    use filavim::lsp::{Client, Event, ServerConfig};
    use std::sync::atomic::Ordering;

    let temp = support::tempdir();
    let executable = support::mock_executable(temp.path());
    for (mode, expected_error) in [
        ("--shutdown-config", None),
        (
            "--reject-initialize",
            Some("fixture refused initialization"),
        ),
        ("--no-initialize-reply", Some("initialization timed out")),
        ("--crash", Some("process exited")),
    ] {
        let listener = descendant_listener();
        let log = temp.path().join(format!("{mode}.log"));
        let client = Client::start(
            ServerConfig {
                command: executable.to_string_lossy().into_owned(),
                args: vec![
                    log.to_string_lossy().into_owned(),
                    format!("--tree={}", listener.local_addr().unwrap()),
                    mode.into(),
                ],
                ..Default::default()
            },
            temp.path().to_owned(),
            Duration::from_secs(2),
        );
        let descendant = connected_descendant(&listener);
        if expected_error.is_none() {
            until(|| {
                client
                    .events
                    .try_iter()
                    .any(|event| matches!(event, Event::Ready { .. }))
            });
            client.shutdown();
        }
        until(|| client.stopped.load(Ordering::Acquire));
        let errors = client
            .events
            .try_iter()
            .filter_map(|event| match event {
                Event::Stopped(error) => Some(error),
                _ => None,
            })
            .collect::<Vec<_>>();
        if let Some(expected) = expected_error {
            assert!(
                errors.iter().any(|error| error.contains(expected)),
                "{mode}: {errors:?}"
            );
        } else {
            assert!(errors.is_empty(), "{errors:?}");
            let log = std::fs::read_to_string(log).unwrap();
            assert!(log.contains("\"method\":\"shutdown\""));
            assert!(log.contains("\"method\":\"exit\""));
        }
        assert_descendant_terminated(descendant);
    }
}
#[test]
fn empty_editor_does_not_probe_tools_or_create_manager_state() {
    let temp = support::tempdir();
    let data = temp.path().join("tools");
    let docs = Documents::new(
        Model::new(Config {
            syntax: false,
            ..Default::default()
        })
        .unwrap(),
    );
    let mut services = Services::new(temp.path().into());
    services.manager = Manager::at(data.clone(), temp.path().into());
    services.update(&docs);
    assert!(!services.manager.busy);
    assert!(!services.manager.loaded);
    assert!(!data.exists());
}

#[test]
fn overloaded_client_stops_and_reports_failure_instead_of_losing_protocol_messages() {
    use filavim::lsp::{Client, Event, ServerConfig};
    let temp = support::tempdir();
    let executable = support::mock_executable(temp.path());
    let client = Client::start(
        ServerConfig {
            command: executable.to_string_lossy().into_owned(),
            args: vec![
                temp.path()
                    .join("overload.log")
                    .to_string_lossy()
                    .into_owned(),
            ],
            ..Default::default()
        },
        temp.path().into(),
        Duration::from_secs(5),
    );
    client.notify(
        "fixture/oversized",
        serde_json::Value::String("x".repeat(33 * 1024 * 1024)),
    );
    let mut failure = None;
    until(|| {
        for event in client.events.try_iter() {
            if let Event::Stopped(reason) = event {
                failure = Some(reason);
            }
        }
        failure.is_some()
    });
    assert!(failure.unwrap().contains("overloaded"));
    assert!(client.input_metrics.snapshot().peak_approximate_bytes < 32 * 1024 * 1024);
}

#[test]
fn rollback_activates_only_a_healthy_owned_generation() {
    use filavim::lsp_manager::{Installation, Launch, Operation, Store};
    let temp = support::tempdir();
    let data = temp.path().join("tools");
    let executable = support::mock_executable(temp.path());
    let log = temp.path().join("rollback.log");
    let generation = |version: &str| {
        let directory = data
            .join("packages/rust-analyzer")
            .join(format!("generation-{version}"));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(".filavim-owned"), "rust-analyzer").unwrap();
        let command = directory.join(executable.file_name().unwrap());
        std::fs::copy(&executable, &command).unwrap();
        Installation {
            directory,
            version: version.into(),
            launch: Launch {
                command,
                args: vec![log.to_string_lossy().into_owned()],
            },
            source: "test fixture".into(),
        }
    };
    let active = generation("2");
    let previous = generation("1");
    let mut state = Store::default();
    state
        .installed
        .insert("rust-analyzer".into(), active.clone());
    state.previous.insert("rust-analyzer".into(), previous);
    let receipt = data.join("state.json");
    std::fs::write(&receipt, serde_json::to_vec(&state).unwrap()).unwrap();
    let mut manager = Manager::at(data, temp.path().into());
    assert!(manager.submit(Operation::Rollback("rust-analyzer".into())));
    until(|| {
        manager.poll();
        !manager.busy
    });
    assert!(manager.error.is_none(), "{:?}", manager.error);
    assert_eq!(
        manager.snapshot.store.installed["rust-analyzer"].version,
        "1"
    );
    assert_eq!(
        manager.snapshot.store.previous["rust-analyzer"].version,
        "2"
    );

    std::fs::remove_file(active.launch.command).unwrap();
    let before = std::fs::read(&receipt).unwrap();
    assert!(manager.submit(Operation::Rollback("rust-analyzer".into())));
    until(|| {
        manager.poll();
        !manager.busy
    });
    assert!(manager.error.is_some());
    assert_eq!(std::fs::read(&receipt).unwrap(), before);
    assert_eq!(
        manager.snapshot.store.installed["rust-analyzer"].version,
        "1"
    );
}
#[test]
fn workspace_trust_gates_configured_processes_and_revocation_stops_them() {
    use filavim::lsp_manager::Operation;
    let temp = support::tempdir();
    let root = temp.path();
    let executable = support::mock_executable(root);
    let log = root.join("trust.log");
    let listener = descendant_listener();
    let mut config = Config {
        syntax: false,
        ..Config::default()
    };
    config.lsp.servers = vec![filavim::lsp::ServerConfig {
        name: "trust-fixture".into(),
        command: executable.to_string_lossy().into_owned(),
        args: vec![
            log.to_string_lossy().into_owned(),
            format!("--tree={}", listener.local_addr().unwrap()),
        ],
        languages: vec!["python".into()],
        ..Default::default()
    }];
    let mut docs = Documents::new(Model::new(config).unwrap());
    add(&mut docs, &root.join("first.py"));
    let mut services = Services::new(root.into());
    let data = root.join("tools");
    services.manager = Manager::at(data.clone(), root.into());
    services.update(&docs);
    until(|| {
        services.poll(&mut docs);
        services.manager.has_snapshot
    });
    assert!(!services.manager.snapshot.trusted);
    assert!(services.runtime("trust-fixture").is_empty());
    assert!(!log.exists());

    assert!(services.manager.submit(Operation::TrustWorkspace(true)));
    until(|| {
        services.poll(&mut docs);
        services
            .runtime("trust-fixture")
            .iter()
            .any(|s| s.state == "Running")
    });
    assert!(log.is_file());
    let descendant = connected_descendant(&listener);
    let source = docs.id();
    add(&mut docs, &root.join("notes.txt"));
    services.update(&docs);
    assert!(!services.manager.busy);
    assert!(
        services
            .runtime("trust-fixture")
            .iter()
            .any(|server| server.state == "Running")
    );
    docs.switch(source);

    services.control("trust-fixture", true, true);
    services.update(&docs);
    assert_descendant_terminated(descendant);
    until(|| {
        services.poll(&mut docs);
        services
            .runtime("trust-fixture")
            .iter()
            .any(|server| server.state == "Running")
    });
    let descendant = connected_descendant(&listener);
    services.control("trust-fixture", false, false);
    services.update(&docs);
    assert!(services.runtime("trust-fixture").is_empty());
    assert_descendant_terminated(descendant);
    services.control("trust-fixture", true, false);
    services.update(&docs);
    until(|| {
        services.poll(&mut docs);
        services
            .runtime("trust-fixture")
            .iter()
            .any(|server| server.state == "Running")
    });
    let descendant = connected_descendant(&listener);
    assert!(services.manager.submit(Operation::TrustWorkspace(false)));
    until(|| {
        services.poll(&mut docs);
        !services.manager.busy && services.runtime("trust-fixture").is_empty()
    });
    assert!(!services.manager.snapshot.trusted);
    assert_descendant_terminated(descendant);
    let state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("state.json")).unwrap()).unwrap();
    assert_eq!(state["trusted_workspaces"], serde_json::json!({}));

    assert!(services.manager.submit(Operation::TrustWorkspace(true)));
    until(|| {
        services.poll(&mut docs);
        services
            .runtime("trust-fixture")
            .iter()
            .any(|server| server.state == "Running")
    });
    let descendant = connected_descendant(&listener);
    let other_project = support::tempdir();
    services.restart();
    services.root = other_project.path().to_owned();
    services.update(&docs);
    assert_descendant_terminated(descendant);
    until(|| {
        services.poll(&mut docs);
        services.manager.has_snapshot && !services.manager.busy
    });
    assert!(!services.manager.snapshot.trusted);
    assert!(services.runtime("trust-fixture").is_empty());
    services.shutdown();
    until(|| {
        services.poll(&mut docs);
        services.stopped()
    });
}

#[test]
fn plain_documents_do_not_start_catalog_discovery() {
    let temporary = support::tempdir();
    let mut docs = Documents::new(Model::new(Config::default()).unwrap());
    let mut services = Services::new(temporary.path().into());
    services.manager = Manager::at(temporary.path().join("tools"), temporary.path().into());
    add(&mut docs, &temporary.path().join("notes.txt"));
    add(&mut docs, &temporary.path().join("README.md"));

    services.update(&docs);
    assert!(!services.manager.busy);
    assert!(!services.manager.loaded);
    assert!(!services.manager.data.exists());

    services.manager.discover_catalog(Default::default());
    until(|| {
        services.poll(&mut docs);
        services.manager.has_snapshot && !services.manager.busy
    });
    assert_eq!(
        services.manager.snapshot.statuses.len(),
        filavim::lsp_catalog::CATALOG.len()
    );
}

#[test]
fn automatic_discovery_scopes_status_to_the_open_language() {
    let temporary = support::tempdir();
    let mut docs = Documents::new(Model::new(Config::default()).unwrap());
    let mut services = Services::new(temporary.path().into());
    services.manager = Manager::at(temporary.path().join("tools"), temporary.path().into());
    add(&mut docs, &temporary.path().join("index.ts"));

    services.update(&docs);
    until(|| {
        services.poll(&mut docs);
        services.manager.has_snapshot && !services.manager.busy
    });
    assert!(
        services
            .manager
            .snapshot
            .statuses
            .contains_key("typescript-language-server")
    );
    assert!(!services.manager.snapshot.statuses.contains_key("vtsls"));
    assert!(
        !services
            .manager
            .snapshot
            .statuses
            .contains_key("rust-analyzer")
    );
    assert!(!services.manager.snapshot.trusted);

    add(&mut docs, &temporary.path().join("notes.txt"));
    services.update(&docs);
    assert!(
        !services.manager.busy,
        "plain tabs must not refresh an active scope"
    );
    assert!(
        services
            .manager
            .snapshot
            .statuses
            .contains_key("typescript-language-server")
    );
}

#[test]
fn a_replacement_directory_does_not_inherit_project_trust() {
    use filavim::lsp_manager::Operation;
    let temp = support::tempdir();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let mut manager = support::trusted_manager(temp.path().join("tools"), root.clone());
    std::fs::rename(&root, temp.path().join("old-project")).unwrap();
    std::fs::create_dir(&root).unwrap();
    assert!(manager.submit(Operation::Refresh));
    until(|| {
        manager.poll();
        !manager.busy
    });
    assert!(!manager.snapshot.trusted);
}

#[test]
fn complementary_servers_share_roots_route_capabilities_and_stop_without_restart_loops() {
    let temp = support::tempdir();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("pyproject.toml"), "").unwrap();
    let executable = support::mock_executable(temp.path());
    let data = temp.path().join("tools");
    std::fs::create_dir(&data).unwrap();
    let primary_log = temp.path().join("primary.log");
    let ruff_log = temp.path().join("ruff.log");
    let state = serde_json::json!({"global":{"custom":{
        "basedpyright":{"command":executable,"args":[primary_log]},
        "ruff":{"command":executable,"args":[ruff_log]}
    }}});
    std::fs::write(data.join("state.json"), serde_json::to_vec(&state).unwrap()).unwrap();
    let config = Config {
        syntax: false,
        ..Config::default()
    };
    let mut docs = Documents::new(Model::new(config).unwrap());
    add(&mut docs, &root.join("one.py"));
    add(&mut docs, &root.join("two.py"));
    let mut services = Services::new(root.clone());
    services.manager = support::trusted_manager(data, root.clone());
    until(|| {
        services.poll(&mut docs);
        services.update(&docs);
        services
            .runtime("basedpyright")
            .iter()
            .all(|s| s.state == "Running")
            && services.runtime("basedpyright").len() == 1
            && services
                .runtime("ruff")
                .iter()
                .all(|s| s.state == "Running")
            && services.runtime("ruff").len() == 1
    });
    until(|| {
        services.poll(&mut docs);
        std::fs::read_to_string(&primary_log)
            .unwrap_or_default()
            .matches("textDocument/didOpen")
            .count()
            == 2
            && std::fs::read_to_string(&ruff_log)
                .unwrap_or_default()
                .matches("textDocument/didOpen")
                .count()
                == 2
    });
    services.request(&docs, Kind::Hover, None);
    until(|| {
        services.poll(&mut docs);
        services
            .panel
            .as_ref()
            .is_some_and(|p| p.kind == Kind::Hover)
    });
    assert!(
        std::fs::read_to_string(&primary_log)
            .unwrap()
            .contains("textDocument/hover")
    );
    assert!(
        !std::fs::read_to_string(&ruff_log)
            .unwrap()
            .contains("textDocument/hover")
    );
    services.dismiss();
    services.request(&docs, Kind::Formatting, None);
    until(|| {
        services.poll(&mut docs);
        std::fs::read_to_string(&ruff_log)
            .unwrap()
            .contains("textDocument/formatting")
    });
    assert!(
        !std::fs::read_to_string(&primary_log)
            .unwrap()
            .contains("textDocument/formatting")
    );
    let second = root.join("other-root");
    std::fs::create_dir(&second).unwrap();
    std::fs::write(second.join("pyproject.toml"), "").unwrap();
    add(&mut docs, &second.join("three.py"));
    until(|| {
        services.poll(&mut docs);
        services.update(&docs);
        services.runtime("basedpyright").len() == 2
            && services
                .runtime("basedpyright")
                .iter()
                .all(|s| s.state == "Running")
            && services.runtime("ruff").len() == 2
            && services
                .runtime("ruff")
                .iter()
                .all(|s| s.state == "Running")
    });
    services.control("ruff", false, false);
    services.update(&docs);
    assert!(services.runtime("ruff").is_empty());
    for _ in 0..10 {
        services.poll(&mut docs);
        services.update(&docs);
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        services.runtime("ruff").is_empty(),
        "Stop must not cause an automatic restart"
    );
    services.control("ruff", true, false);
    until(|| {
        services.poll(&mut docs);
        services.update(&docs);
        services.runtime("ruff").len() == 2
            && services
                .runtime("ruff")
                .iter()
                .all(|s| s.state == "Running")
    });
    services.shutdown();
    until(|| {
        services.poll(&mut docs);
        services.stopped()
    });
}

#[test]
fn crashed_server_retries_twice_then_requires_explicit_restart() {
    let temp = support::tempdir();
    let executable = support::mock_executable(temp.path());
    let log = temp.path().join("crash.log");
    let mut config = Config {
        syntax: false,
        ..Default::default()
    };
    config.lsp.servers = vec![filavim::lsp::ServerConfig {
        name: "fixture-crash".into(),
        command: executable.to_string_lossy().into_owned(),
        args: vec![log.to_string_lossy().into_owned(), "--crash".into()],
        languages: vec!["rust".into()],
        ..Default::default()
    }];
    let path = temp.path().join("test.rs");
    std::fs::write(&path, "fn main() {}\n").unwrap();
    let mut docs = Documents::new(Model::new(config).unwrap());
    docs.add(
        Buffer::new(Rope::from_str("fn main() {}\n"), Some(path)),
        true,
    )
    .unwrap();
    let mut services = Services::new(temp.path().into());
    services.manager = support::trusted_manager(temp.path().join("tools"), temp.path().into());
    until(|| {
        services.poll(&mut docs);
        services.update(&docs);
        services
            .runtime("fixture-crash")
            .first()
            .is_some_and(|s| s.state == "Failed" && s.failure.is_some())
    });
    for _ in 0..20 {
        services.poll(&mut docs);
        services.update(&docs);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        services
            .notifications
            .iter()
            .any(|n| n.category == filavim::gui::toast::Category::Error)
    );
    assert!(
        services.message.is_none(),
        "server failures must not overwrite command feedback"
    );
    assert_eq!(
        std::fs::read_to_string(&log)
            .unwrap()
            .matches("initialize")
            .count(),
        3
    );
    services.control("fixture-crash", true, false);
    until(|| {
        services.poll(&mut docs);
        services.update(&docs);
        std::fs::read_to_string(&log)
            .unwrap()
            .matches("initialize")
            .count()
            == 4
            && services
                .runtime("fixture-crash")
                .first()
                .is_some_and(|s| s.state == "Retry scheduled")
    });
    services.shutdown();
    until(|| {
        services.poll(&mut docs);
        services.stopped()
    });
}

#[test]
fn eslint_companion_keeps_primary_diagnostics_and_routes_resolved_actions() {
    use filavim::{background::WakeGuard, gui::services::Choice, lsp_manager::Operation};
    use serde_json::json;
    use std::sync::{Arc, mpsc};

    let (wake, wakes) = mpsc::sync_channel(1);
    let _guard = WakeGuard::install(Arc::new(move || {
        let _ = wake.try_send(());
    }));
    let temp = support::tempdir();
    let root = temp.path().join("project");
    let plain = root.join("plain");
    let linted = root.join("linted");
    let data = temp.path().join("tools");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::create_dir_all(linted.join("node_modules/eslint")).unwrap();
    std::fs::create_dir(&data).unwrap();
    std::fs::write(plain.join("package.json"), "{}").unwrap();
    std::fs::write(linted.join("eslint.config.cjs"), "module.exports = [];").unwrap();
    std::fs::write(linted.join("node_modules/eslint/package.json"), "{}").unwrap();
    let executable = support::mock_executable(temp.path());
    let primary_log = temp.path().join("primary.log");
    let eslint_log = temp.path().join("eslint.log");
    let state = json!({"global":{"custom":{
        "typescript-language-server":{"command":executable,"args":[primary_log, "--primary-diagnostics"]},
        "eslint":{"command":executable,"args":[eslint_log, "--pull-diagnostics"]}
    }}});
    std::fs::write(data.join("state.json"), serde_json::to_vec(&state).unwrap()).unwrap();

    let mut docs = Documents::new(
        Model::new(Config {
            syntax: false,
            ..Config::default()
        })
        .unwrap(),
    );
    let mut services = Services::new(root.clone());
    services.manager = support::trusted_manager(data, root);
    let wait = |services: &mut Services,
                docs: &mut Documents,
                predicate: &dyn Fn(&Services, &Documents) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            services.poll(docs);
            if predicate(services, docs) {
                break;
            }
            wakes
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("Companion fixture event deadline exceeded");
        }
    };
    let ready = |services: &Services, server| {
        services
            .runtime(server)
            .iter()
            .any(|runtime| runtime.state == "Running")
    };
    let diagnostic_count = |services: &Services, document, revision, server: &str| {
        services
            .current_diagnostics(document, revision)
            .find(|report| report.server.starts_with(server))
            .map(|report| report.items.len())
    };

    add(&mut docs, &plain.join("main.ts"));
    services.update(&docs);
    wait(&mut services, &mut docs, &|s, _| {
        ready(s, "typescript-language-server")
    });
    assert!(services.runtime("eslint").is_empty());
    assert!(!eslint_log.exists());
    add(&mut docs, &linted.join("main.ts"));
    services.update(&docs);
    wait(&mut services, &mut docs, &|s, d| {
        diagnostic_count(s, d.id(), 0, "eslint@") == Some(1)
            && diagnostic_count(s, d.id(), 0, "typescript-language-server@") == Some(1)
    });

    services.request(&docs, Kind::Actions, None);
    wait(&mut services, &mut docs, &|s, _| {
        s.panel
            .as_ref()
            .is_some_and(|panel| panel.kind == Kind::Actions && panel.rows.len() == 4)
    });
    let panel = services.panel.as_mut().unwrap();
    panel.selected = panel.rows.iter().position(|row| row.label == "Resolve mock fix"
        && matches!(&row.choice, Choice::Action(action) if action.server.starts_with("eslint@"))).unwrap();
    services.accept(&mut docs);
    wait(&mut services, &mut docs, &|s, _| {
        s.panel
            .as_ref()
            .is_some_and(|panel| panel.kind == Kind::ActionResolve)
    });
    services.accept(&mut docs);
    wait(&mut services, &mut docs, &|s, d| {
        d.editor.buffer.text.char(0) == 'R'
            && s.panel
                .as_ref()
                .is_some_and(|panel| panel.kind == Kind::Execute)
    });
    assert!(
        std::fs::read_to_string(&eslint_log)
            .unwrap()
            .contains("codeAction/resolve")
    );
    assert!(
        std::fs::read_to_string(&eslint_log)
            .unwrap()
            .contains("workspace/executeCommand")
    );
    assert!(
        !std::fs::read_to_string(&primary_log)
            .unwrap()
            .contains("codeAction/resolve")
    );
    assert!(
        !std::fs::read_to_string(&primary_log)
            .unwrap()
            .contains("workspace/executeCommand")
    );
    assert!(docs.editor.buffer.undo());

    docs.editor.buffer.insert("clear");
    services.update(&docs);
    let revision = docs.editor.buffer.revision;
    wait(&mut services, &mut docs, &|s, d| {
        diagnostic_count(s, d.id(), revision, "eslint@") == Some(0)
            && diagnostic_count(s, d.id(), revision, "typescript-language-server@") == Some(1)
    });
    services.control("eslint", false, false);
    services.update(&docs);
    assert!(services.runtime("eslint").is_empty());
    assert_eq!(
        diagnostic_count(&services, docs.id(), revision, "eslint@"),
        None
    );
    assert_eq!(
        diagnostic_count(
            &services,
            docs.id(),
            revision,
            "typescript-language-server@"
        ),
        Some(1)
    );
    services.request(&docs, Kind::Hover, None);
    wait(&mut services, &mut docs, &|s, _| {
        s.panel
            .as_ref()
            .is_some_and(|panel| panel.kind == Kind::Hover)
    });
    assert!(
        services
            .panel
            .as_ref()
            .unwrap()
            .server
            .as_deref()
            .unwrap()
            .starts_with("typescript-language-server@")
    );

    services.control("eslint", true, true);
    services.update(&docs);
    wait(&mut services, &mut docs, &|s, _| ready(s, "eslint"));
    assert!(services.manager.submit(Operation::TrustWorkspace(false)));
    wait(&mut services, &mut docs, &|s, _| {
        !s.manager.snapshot.trusted
            && s.runtime("eslint").is_empty()
            && s.runtime("typescript-language-server").is_empty()
    });
    services.shutdown();
    wait(&mut services, &mut docs, &|s, _| s.stopped());
}
