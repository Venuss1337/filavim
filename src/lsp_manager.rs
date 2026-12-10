//! Isolated, receipt-owned tools. Disk/network/process work runs only on job threads.
//!
//! [`crate::lsp_catalog`] supplies trusted package definitions; this module owns
//! install receipts, preferences, executable resolution and operation progress.
//! Running workspace clients belong to [`crate::gui::services`], not the installer.
//! Uninstallation must remain restricted to installations owned by valid receipts.
#[path = "lsp_install.rs"]
mod managed;

#[cfg(test)]
#[path = "lsp_manager/acceptance.rs"]
mod acceptance;

#[cfg(test)]
#[path = "lsp_manager/ecosystems.rs"]
mod ecosystems;

use crate::{
    lsp::ServerConfig,
    lsp_catalog::{self, Entry, Method},
    lsp_process::OwnedProcess,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Launch {
    pub command: PathBuf,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub disabled: BTreeSet<String>,
    pub enabled: BTreeSet<String>,
    pub primary: BTreeMap<String, String>,
    pub custom: BTreeMap<String, Launch>,
    pub settings: BTreeMap<String, Value>,
    pub dismissed: BTreeSet<String>,
    pub all_disabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Installation {
    pub directory: PathBuf,
    pub version: String,
    pub launch: Launch,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedVersion {
    pub version: String,
    pub checked_unix: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub latest: BTreeMap<String, CachedVersion>,
    pub installed: BTreeMap<String, Installation>,
    pub previous: BTreeMap<String, Installation>,
    pub global: Preferences,
    pub workspaces: BTreeMap<String, Preferences>,
    pub trusted_workspaces: BTreeMap<String, [u64; 2]>,
    /// Published in the same commit as the package launch paths that use it.
    pub managed_node: Option<PathBuf>,
}

impl Store {
    pub fn preferences(&self, workspace: &Path) -> Preferences {
        let mut effective = self.global.clone();

        if let Some(local) = self.workspaces.get(&crate::paths::path_key(workspace)) {
            for id in &local.enabled {
                effective.disabled.remove(id);
            }
            effective.enabled.extend(local.enabled.clone());
            effective.disabled.extend(local.disabled.clone());
            effective.primary.extend(local.primary.clone());
            effective.custom.extend(local.custom.clone());
            effective.settings.extend(local.settings.clone());
            effective.dismissed.extend(local.dismissed.clone());
            if local.all_disabled.is_some() {
                effective.all_disabled = local.all_disabled;
            }
        }

        effective
    }
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub launch: Option<Launch>,
    pub version: Option<String>,
    pub managed: bool,
    pub available: Option<String>,
    pub warning: Option<String>,
    pub dependency_warning: Option<String>,
    pub origin: Option<LaunchOrigin>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchOrigin {
    Managed,
    Configured,
    Workspace,
    System,
}

impl Status {
    pub fn update_available(&self) -> bool {
        self.managed
            && self
                .available
                .as_ref()
                .zip(self.version.as_ref())
                .is_some_and(|(available, installed)| {
                    available.trim_start_matches('v') != installed.trim_start_matches('v')
                })
    }
}

#[derive(Clone, Debug)]
pub struct Resolved {
    pub id: String,
    pub root: PathBuf,
    pub config: ServerConfig,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub store: Store,
    pub statuses: BTreeMap<String, Status>,
    pub resolved: BTreeMap<String, Vec<Resolved>>,
    pub missing: BTreeSet<String>,
    pub trusted: bool,
    pub trusted_paths: BTreeSet<String>,
    pub(crate) authorization: Option<WorkspaceAuthorization>,
    pub(crate) operation_notice: Option<String>,
    pub managed_node_missing: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct WorkspaceAuthorization {
    data: PathBuf,
    workspace: PathBuf,
    canonical: PathBuf,
    identity: [u64; 2],
}

impl WorkspaceAuthorization {
    /// Resolution is advisory. Recheck persisted consent and directory
    /// identities on the worker just before executing a project tool.
    pub(crate) fn check(&self, root: &Path, document: Option<&Path>) -> Result<()> {
        let current = self.workspace.canonicalize()?;
        let key = crate::paths::path_key(&self.canonical);
        ensure!(
            crate::paths::path_key(&current) == key
                && crate::lsp::workspace::directory_identity(&current)? == Some(self.identity)
                && load(&self.data)?.trusted_workspaces.get(&key) == Some(&self.identity),
            "Workspace trust changed; refresh language tools"
        );
        ensure!(
            crate::lsp::workspace::relative_path(&root.canonicalize()?, &current).is_some(),
            "Language server root is outside the trusted workspace"
        );
        if let Some(document) = document {
            ensure!(
                crate::lsp::workspace::relative_path(
                    &crate::files::resolve_path(document)?,
                    &current
                )
                .is_some(),
                "Document is outside the trusted workspace"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub enum Change {
    Enable(String, bool),
    Select(String),
    Custom(String, Launch),
    Settings(String, Value),
    Dismiss(Vec<String>),
    All(bool),
}

#[derive(Clone, Debug)]
pub enum Operation {
    Refresh,
    CheckUpdates,
    Install(String),
    Rollback(String),
    Remove(String),
    RepairRuntime,
    Cleanup,
    TrustWorkspace(bool),
    Configure { workspace: bool, change: Change },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Discovery {
    Documents,
    Catalog,
}

enum Event {
    Progress(u64, String),
    Complete(u64, Box<Result<Snapshot, String>>),
}

pub struct Manager {
    pub data: PathBuf,
    pub snapshot: Snapshot,
    pub loaded: bool,
    pub has_snapshot: bool,

    pub busy: bool,
    pub progress: String,
    pub operation: Option<Operation>,
    pub error: Option<String>,

    workspace: PathBuf,
    workspace_generation: u64,
    paths: BTreeSet<PathBuf>,
    refresh_needed: bool,
    catalog_refresh_needed: bool,
    discovery: Discovery,
    closed: bool,

    tx: mpsc::SyncSender<Event>,
    rx: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("FILAVIM_LSP_HOME") {
        return p.into();
    }

    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);

    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or(home.join("AppData/Local"))
            .join("filavim/lsp")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/filavim/lsp")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or(home.join(".local/share"))
            .join("filavim/lsp")
    }
}

impl Manager {
    pub fn new(workspace: PathBuf) -> Self {
        Self::at(data_dir(), workspace)
    }

    pub fn at(data: PathBuf, workspace: PathBuf) -> Self {
        let (tx, rx) = mpsc::sync_channel(16);
        Self {
            data,
            workspace,
            workspace_generation: 0,
            snapshot: Snapshot::default(),
            paths: BTreeSet::new(),
            loaded: false,
            has_snapshot: false,
            busy: false,
            progress: String::new(),
            operation: None,
            error: None,
            refresh_needed: false,
            catalog_refresh_needed: false,
            discovery: Discovery::Documents,
            closed: false,
            tx,
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_workspace(&mut self, workspace: &Path) {
        if self.workspace != workspace {
            // Refreshes are advisory and belong to the outgoing workspace.
            // Mutations already underway keep the scope explicitly requested.
            if self.busy && matches!(self.operation, Some(Operation::Refresh)) {
                self.catalog_refresh_needed |= self.discovery == Discovery::Catalog;
                self.cancel();
            }
            self.workspace = workspace.into();
            self.workspace_generation += 1;
            self.loaded = false;
            self.has_snapshot = false;
            self.error = None;
            self.progress.clear();
            self.snapshot.statuses.clear();
            self.snapshot.resolved.clear();
            self.snapshot.missing.clear();
            self.snapshot.trusted = false;
            self.snapshot.authorization = None;
            self.snapshot.trusted_paths.clear();
            self.refresh_needed = true;
        }
    }

    pub fn discover_catalog(&mut self, paths: BTreeSet<PathBuf>) {
        self.catalog_refresh_needed = true;
        self.observe(paths);
    }

    pub fn observe(&mut self, mut paths: BTreeSet<PathBuf>) {
        if self.closed {
            return;
        }

        paths.retain(|path| crate::lsp::language(path).is_some());
        if paths != self.paths {
            self.paths = paths;
            self.refresh_needed = true;
        }

        if self.catalog_refresh_needed {
            self.submit(Operation::Refresh);
        } else if !self.paths.is_empty() && (!self.loaded || self.refresh_needed) {
            self.submit_scoped(Operation::Refresh, Discovery::Documents);
        }
    }

    pub fn submit(&mut self, operation: Operation) -> bool {
        self.submit_scoped(operation, Discovery::Catalog)
    }

    fn submit_scoped(&mut self, operation: Operation, discovery: Discovery) -> bool {
        if self.busy || self.closed {
            return false;
        }

        self.busy = true;
        self.error = None;
        self.refresh_needed = false;
        self.catalog_refresh_needed = false;
        self.discovery = discovery;
        self.operation = Some(operation.clone());
        self.progress = match &operation {
            Operation::Install(id) => format!("Installing / updating {id}"),
            Operation::Rollback(id) => format!("Validating previous {id} installation"),
            Operation::Remove(id) => format!("Removing managed {id}"),
            Operation::RepairRuntime => "Preparing replacement managed Node".into(),
            Operation::Cleanup => "Checking managed generations and process leases".into(),
            _ => "Resolving tools and settings".into(),
        };
        self.cancel = Arc::new(AtomicBool::new(false));
        let (data, workspace, paths, tx, cancel) = (
            self.data.clone(),
            self.workspace.clone(),
            self.paths.clone(),
            self.tx.clone(),
            self.cancel.clone(),
        );
        let generation = self.workspace_generation;
        std::thread::spawn(move || {
            let last_progress = std::cell::RefCell::new(String::new());
            let report = |s: &str| {
                if last_progress.borrow().as_str() != s
                    && tx.try_send(Event::Progress(generation, s.into())).is_ok()
                {
                    s.clone_into(&mut last_progress.borrow_mut());
                    crate::background::wake();
                }
            };
            let result = execute(
                &data, &workspace, &paths, discovery, operation, &cancel, &report,
            )
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::Complete(generation, Box::new(result)));
            crate::background::wake();
        });
        true
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub fn cancelling(&self) -> bool {
        self.busy && self.cancel.load(Ordering::Acquire)
    }

    pub fn shutdown(&mut self) {
        self.closed = true;
        self.refresh_needed = false;
        self.catalog_refresh_needed = false;
        self.cancel();
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;

        while let Ok(event) = self.rx.try_recv() {
            changed = true;

            match event {
                Event::Progress(generation, message) => {
                    if generation == self.workspace_generation {
                        self.progress = message;
                    }
                }
                Event::Complete(generation, result) => {
                    self.busy = false;
                    self.progress.clear();
                    if generation != self.workspace_generation {
                        self.refresh_needed = true;
                        continue;
                    }
                    self.loaded = true;

                    match *result {
                        Ok(s) => {
                            self.snapshot = s;
                            self.has_snapshot = true;
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
            }
        }

        // The service consumes completion before observe schedules a refresh
        // for changed documents. Submitting here would replace the completed
        // operation before the manager can report its outcome.
        changed
    }

    pub fn preferences(&self) -> Preferences {
        self.snapshot.store.preferences(&self.workspace)
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn check(cancel: &AtomicBool) -> Result<()> {
    ensure!(
        !cancel.load(Ordering::Acquire),
        "Operation cancelled; previous installation retained"
    );
    Ok(())
}

fn load(data: &Path) -> Result<Store> {
    let mut store: Store = match std::fs::read(data.join("state.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .context("Invalid LSP state.json; repair or move it before managing tools"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(e.into()),
    }?;
    if store.managed_node.is_none()
        && let Ok(legacy) = std::fs::read(data.join("runtimes/node/current.json"))
    {
        store.managed_node = serde_json::from_slice(&legacy).ok();
    }
    Ok(store)
}

fn save(data: &Path, store: &Store) -> Result<()> {
    std::fs::create_dir_all(data)?;
    let mut file = tempfile::NamedTempFile::new_in(data)?;
    file.write_all(&serde_json::to_vec_pretty(store)?)?;
    file.as_file().sync_all()?;
    file.persist(data.join("state.json"))
        .map_err(|e| e.error)
        .context("Cannot atomically save LSP preferences")?;

    Ok(())
}

fn tool(name: &str) -> Result<PathBuf> {
    crate::setup::executable(name)
        .filter(|path| path.is_absolute())
        .with_context(|| {
            format!("Missing dependency: {name}. Install it and reopen the manager / Refresh.")
        })
}

fn command(program: &Path, args: &[String]) -> Command {
    let mut c = Command::new(program);
    c.args(args);
    crate::setup::hide_window(&mut c);
    c
}

/// No shell strings. Log files avoid pipe deadlocks and bound returned UI text.
fn run(cmd: Command, cancel: &AtomicBool, seconds: u64) -> Result<String> {
    run_with_tick(cmd, cancel, seconds, || {})
}

fn run_with_tick(
    mut cmd: Command,
    cancel: &AtomicBool,
    seconds: u64,
    mut tick: impl FnMut(),
) -> Result<String> {
    check(cancel)?;
    let out = tempfile::tempfile()?;
    let err = tempfile::tempfile()?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(out.try_clone()?))
        .stderr(Stdio::from(err.try_clone()?));
    let child = OwnedProcess::spawn(&mut cmd).context("Cannot start owned tool")?;
    // Drop the command's copies of the output handles before reading the logs.
    drop(cmd);
    let started = Instant::now();
    let mut last_tick = Instant::now();
    let result = loop {
        if last_tick.elapsed() >= Duration::from_millis(250) {
            tick();
            last_tick = Instant::now();
        }

        let stop_reason = if cancel.load(Ordering::Acquire) {
            Some("Tool operation cancelled")
        } else if started.elapsed() > Duration::from_secs(seconds) {
            Some("Tool process timed out")
        } else if out.metadata()?.len() > MAX_TOOL_OUTPUT || err.metadata()?.len() > MAX_TOOL_OUTPUT
        {
            Some("Tool process exceeded the output limit")
        } else {
            None
        };
        if let Some(reason) = stop_reason {
            break Some(reason);
        }
        if child.exited()? {
            break None;
        }

        std::thread::sleep(Duration::from_millis(25));
    };
    let status = child.finish().context("Tool process cleanup failed")?;
    if let Some(reason) = result {
        bail!("{reason}; active installation unchanged");
    }
    // A short-lived process can finish writing after the final live sample.
    ensure!(
        out.metadata()?.len() <= MAX_TOOL_OUTPUT && err.metadata()?.len() <= MAX_TOOL_OUTPUT,
        "Tool process exceeded the output limit; active installation unchanged"
    );
    use std::io::{Seek, SeekFrom};
    let read = |mut f: std::fs::File| -> Result<String> {
        f.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        f.take(32768).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    let (out, err) = (read(out)?, read(err)?);
    ensure!(status.success(), "Tool exited {status}: {out}\n{err}");

    Ok(if out.trim().is_empty() { err } else { out })
}

const MAX_TOOL_OUTPUT: u64 = 8 * 1024 * 1024;

fn npm() -> Result<(PathBuf, PathBuf)> {
    let node = tool("node")?;
    // Invoke npm's JavaScript entry directly; Windows .cmd shims require a shell.
    let shim = tool("npm")?;
    let parent = shim.parent().context("npm has no parent directory")?;
    let candidates = [
        parent.join("node_modules/npm/bin/npm-cli.js"),
        parent.join("../lib/node_modules/npm/bin/npm-cli.js"),
        parent.join("../share/nodejs/npm/bin/npm-cli.js"),
    ];
    let cli = candidates
        .into_iter()
        .find(|p| p.is_file())
        .context("Cannot resolve npm-cli.js beside npm; reinstall Node.js/npm")?;

    Ok((node, cli))
}

fn python() -> Result<(PathBuf, Vec<String>)> {
    let names = if cfg!(windows) {
        ["py", "python", "python3"]
    } else {
        ["python3", "python", "py"]
    };

    for name in names {
        if let Some(p) = crate::setup::executable(name) {
            if cfg!(windows)
                && p.to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("\\windowsapps\\")
            {
                continue;
            }

            let args = if name == "py" {
                vec!["-3".into()]
            } else {
                vec![]
            };

            let mut c = command(&p, &args);
            c.arg("--version");
            if run(c, &AtomicBool::new(false), 3).is_ok_and(|s| s.starts_with("Python 3.")) {
                return Ok((p, args));
            }
        }
    }

    bail!(
        "Python 3 with venv/pip is required; Windows App Execution Alias is not a Python installation"
    )
}

fn package_url(entry: &Entry) -> String {
    entry.update_source.into()
}

fn available(entry: &Entry, cancel: &AtomicBool) -> Result<(String, Value)> {
    let mut value = managed::json_url(&package_url(entry), cancel)?;

    if let Method::Python(package) = entry.method {
        let tag = value["tag_name"]
            .as_str()
            .context("Release source has no stable tag")?
            .trim_start_matches('v');
        ensure!(
            !tag.is_empty()
                && tag.len() < 100
                && tag
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c)),
            "Invalid Python release tag"
        );
        value = managed::json_url(
            &format!("https://pypi.org/pypi/{package}/{tag}/json"),
            cancel,
        )?;
    }

    let version = match entry.method {
        Method::Npm(_) => value["version"].as_str(),
        Method::GoModule => value["Version"].as_str(),
        Method::Python(_) => value["info"]["version"].as_str(),
        Method::GithubRust | Method::GithubClang | Method::GithubLua | Method::GithubTombi => {
            value["tag_name"].as_str()
        }
    }
    .context("Source did not report a stable version")?
    .to_owned();
    ensure!(
        !version.is_empty()
            && version.len() < 100
            && version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c)),
        "Invalid package version"
    );
    ensure!(
        value["prerelease"] != true && value["draft"] != true,
        "Stable release required"
    );

    if matches!(entry.method, Method::Npm(_) | Method::GoModule) {
        ensure!(
            !version.contains('-'),
            "Prerelease packages are not installed by default"
        );
    }

    if entry.id == "typescript-native" {
        ensure!(
            version
                .split('.')
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|n| n >= 7),
            "Stable TypeScript source does not provide version 7 or newer"
        );
    }

    Ok((version, value))
}

fn npm_launch(prefix: &Path, package: &str, bin: &str) -> Result<Launch> {
    let directory = prefix.join("node_modules").join(package);
    let node = std::fs::read(prefix.join(".filavim-node.json"))
        .ok()
        .map(|bytes| serde_json::from_slice::<PathBuf>(&bytes))
        .transpose()?;
    package_launch_with_node(&directory, bin, node)
}

fn package_launch(directory: &Path, bin: &str) -> Result<Launch> {
    package_launch_with_node(directory, bin, None)
}

fn package_launch_with_node(directory: &Path, bin: &str, node: Option<PathBuf>) -> Result<Launch> {
    let value: Value = serde_json::from_slice(&std::fs::read(directory.join("package.json"))?)?;
    let relative = value["bin"]
        .as_str()
        .or_else(|| value["bin"][bin].as_str())
        .context("Package does not expose expected executable")?;
    let script = directory.join(relative).canonicalize()?;
    ensure!(
        script.starts_with(directory.canonicalize()?),
        "Package executable escapes its package directory"
    );

    Ok(Launch {
        command: match node {
            Some(node) => node,
            None => tool("node")?,
        },
        args: vec![script.to_string_lossy().into_owned()],
    })
}

fn validate_launch(launch: &Launch) -> Result<()> {
    ensure!(
        launch.command.is_file(),
        "Executable missing: {}",
        launch.command.display()
    );
    ensure!(
        !launch
            .command
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")),
        "Choose the native executable, not a .cmd/.bat wrapper. Node tools are resolved through their package metadata."
    );

    if launch.args.first().is_some_and(|a| {
        Path::new(a).extension().is_some_and(|e| e == "js") || a.contains("node_modules")
    }) {
        ensure!(
            Path::new(&launch.args[0]).is_file(),
            "Node entry script is missing"
        );
    }

    Ok(())
}

fn installed_launch(entry: &Entry, dir: &Path) -> Result<Launch> {
    match entry.method {
        Method::Npm(p) => npm_launch(dir, p, entry.executable),
        Method::Python(_) => Ok(Launch {
            command: dir.join(if cfg!(windows) {
                "Scripts/ruff.exe"
            } else {
                "bin/ruff"
            }),
            args: vec![],
        }),
        Method::GithubClang | Method::GithubTombi => {
            let executable = managed::find_executable(dir, &managed::native_executable(entry))?;

            Ok(Launch {
                command: executable,
                args: vec![],
            })
        }
        Method::GithubLua | Method::GoModule => {
            let name = if cfg!(windows) {
                format!("{}.exe", entry.executable)
            } else {
                entry.executable.into()
            };
            Ok(Launch {
                command: if entry.method == Method::GithubLua {
                    dir.join("bin").join(name)
                } else {
                    dir.join(name)
                },
                args: vec![],
            })
        }
        Method::GithubRust => Ok(Launch {
            command: dir.join(if cfg!(windows) {
                "rust-analyzer.exe"
            } else {
                "rust-analyzer"
            }),
            args: vec![],
        }),
    }
}

fn detect_version(
    entry: &Entry,
    dir: Option<&Path>,
    launch: &Launch,
    cancel: &AtomicBool,
) -> Result<String> {
    if let (Some(dir), Method::Npm(p)) = (dir, entry.method) {
        let value: Value = serde_json::from_slice(&std::fs::read(
            dir.join("node_modules").join(p).join("package.json"),
        )?)?;
        return Ok(value["version"]
            .as_str()
            .context("Installed package has no version")?
            .into());
    }

    let mut c = command(&launch.command, &launch.args);
    c.arg(if entry.method == Method::GoModule {
        "version"
    } else {
        "--version"
    });

    Ok(run(c, cancel, 5)?.trim().chars().take(200).collect())
}

fn verify_owned_generation(data: &Path, id: &str, dir: &Path) -> Result<()> {
    ensure!(lsp_catalog::entry(id).is_some(), "Unknown managed tool");
    let packages = data.join("packages").join(id).canonicalize()?;
    let path = dir.canonicalize()?;
    ensure!(
        path.parent() == Some(packages.as_path()),
        "Refusing to delete a path outside this tool's generation directory"
    );
    ensure!(
        !std::fs::symlink_metadata(dir)?.file_type().is_symlink(),
        "Managed directory is a symlink"
    );
    ensure!(
        std::fs::read_to_string(path.join(".filavim-owned"))? == id,
        "Installation is not owned by Filavim"
    );

    Ok(())
}

fn install(
    data: &Path,
    entry: &Entry,
    store: &mut Store,
    cancel: &AtomicBool,
    report: &impl Fn(&str),
) -> Result<()> {
    ensure!(
        entry.supports_host(),
        "This server is not supported on this OS/architecture by the curated installer"
    );
    let go = (entry.method == Method::GoModule)
        .then(managed::go_toolchain)
        .transpose()?;
    let (version, release) = available(entry, cancel)?;
    report(&format!("Preparing {} {version}", entry.id));
    let parent = data.join("packages").join(entry.id);
    std::fs::create_dir_all(&parent)?;
    // Python venv launchers are not relocatable: create in final generation path,
    // then atomically publish only the metadata pointer after validation.
    let staging = tempfile::Builder::new()
        .prefix("generation-")
        .tempdir_in(&parent)?;
    std::fs::write(staging.path().join(".filavim-owned"), entry.id)?;

    let mut staged_node = None;
    let mut new_node = None;
    match entry.method {
        Method::Npm(package) => {
            let managed::NodeRuntime {
                node,
                cli,
                staging: runtime,
            } = managed::node(data, store, cancel, report)?;
            new_node = runtime.as_ref().map(|_| node.clone());
            staged_node = runtime;
            std::fs::write(
                staging.path().join(".filavim-node.json"),
                serde_json::to_vec(&node)?,
            )?;
            let mut check_node = Command::new(&node);
            check_node
                .arg("--version")
                .env_remove("NODE_OPTIONS")
                .env_remove("NODE_PATH");
            let node_version = run(check_node, cancel, 5)?;
            ensure!(
                node_version
                    .trim()
                    .trim_start_matches('v')
                    .split('.')
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .is_some_and(|n| n >= 20),
                "Node.js >=20 is required"
            );
            report(
                "Downloading isolated npm package (integrity checked by npm; lifecycle scripts disabled)",
            );
            let cache = tempfile::tempdir_in(data)?;
            let mut c = Command::new(&node);
            c.arg(&cli).arg("--cache").arg(cache.path());
            managed::isolate_npm(&mut c, staging.path())?;
            c.current_dir(staging.path())
                .args(["install", "--package-lock-only", "--prefix"])
                .arg(staging.path())
                .args([
                    "--ignore-scripts",
                    "--no-audit",
                    "--no-fund",
                    "--registry=https://registry.npmjs.org",
                    "--",
                    &format!("{package}@{version}"),
                ]);
            if entry.id == "typescript-language-server" {
                c.arg("typescript@6");
            }
            let started = Instant::now();
            run_with_tick(c, cancel, 240, || {
                report(&format!(
                    "Installing verified npm package · {} s elapsed",
                    started.elapsed().as_secs()
                ))
            })?;
            managed::validate_lock(staging.path())?;
            let mut install = Command::new(&node);
            install
                .arg(&cli)
                .arg("--cache")
                .arg(cache.path())
                .current_dir(staging.path())
                .args([
                    "ci",
                    "--ignore-scripts",
                    "--no-audit",
                    "--no-fund",
                    "--registry=https://registry.npmjs.org",
                ]);
            managed::isolate_npm(&mut install, staging.path())?;
            let started = Instant::now();
            run_with_tick(install, cancel, 240, || {
                report(&format!(
                    "Installing integrity-verified locked packages · {} s elapsed",
                    started.elapsed().as_secs()
                ))
            })?;
        }
        Method::Python(package) => {
            let (python, args) = python()?;
            report("Creating isolated Python environment");
            let mut c = command(&python, &args);
            c.args(["-m", "venv"]).arg(staging.path());
            run(c, cancel, 60)?;
            report("Downloading binary wheel from PyPI (no source builds)");
            let hashes = release["urls"]
                .as_array()
                .context("PyPI returned no wheels")?
                .iter()
                .filter(|v| v["packagetype"] == "bdist_wheel")
                .filter_map(|v| v["digests"]["sha256"].as_str())
                .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|h| format!(" --hash=sha256:{h}"))
                .collect::<String>();
            ensure!(
                !hashes.is_empty(),
                "PyPI did not provide wheel SHA-256 digests"
            );
            let requirements = staging.path().join("requirements.txt");
            std::fs::write(&requirements, format!("{package}=={version}{hashes}\n"))?;
            let mut c = Command::new(staging.path().join(if cfg!(windows) {
                "Scripts/python.exe"
            } else {
                "bin/python"
            }));

            c.args([
                "-m",
                "pip",
                "--isolated",
                "install",
                "--disable-pip-version-check",
                "--no-cache-dir",
                "--only-binary=:all:",
                "--index-url=https://pypi.org/simple",
                "--require-hashes",
                "-r",
            ])
            .arg(requirements);
            let started = Instant::now();
            run_with_tick(c, cancel, 240, || {
                report(&format!(
                    "Installing SHA-256-verified wheel · {} s elapsed",
                    started.elapsed().as_secs()
                ))
            })?;
        }
        Method::GithubClang | Method::GithubLua | Method::GithubTombi => {
            managed::install_archive(entry, &release, staging.path(), cancel, report)?;
        }
        Method::GoModule => managed::install_gopls(
            go.as_deref().unwrap(),
            &version,
            staging.path(),
            cancel,
            report,
        )?,
        Method::GithubRust => {
            managed::install_rust_analyzer(&release, staging.path(), cancel, report)?
        }
    }

    check(cancel)?;
    report("Validating executable and launch prerequisites");
    let mut launch = installed_launch(entry, staging.path())?;
    validate_launch(&launch)?;
    let actual = detect_version(entry, Some(staging.path()), &launch, cancel)?;

    if matches!(entry.method, Method::Npm(_)) {
        ensure!(
            actual == version,
            "Installed version differs from pinned source"
        );
    }

    if entry.method == Method::GoModule {
        ensure!(
            actual.contains(&version),
            "Installed gopls version differs from pinned source"
        );
    }

    if entry.id == "typescript-native" {
        let mut c = command(&launch.command, &launch.args);
        c.arg("--version");
        ensure!(
            run(c, cancel, 5)?.contains(&version),
            "Native TypeScript executable failed version verification"
        );
    }

    launch.args.extend(entry.args.iter().map(|s| s.to_string()));
    report("Checking LSP initialize / shutdown in an empty temporary workspace");
    let mut updated = store.clone();
    let installation = Installation {
        directory: staging.path().to_owned(),
        version,
        launch,
        source: entry.source.into(),
    };
    validate_package(entry, &installation, cancel, probe)?;
    check(cancel)?;
    let old = updated.installed.insert(entry.id.into(), installation);
    if let Some(old) = old {
        updated.previous.insert(entry.id.into(), old);
    }
    if let Some(node) = new_node {
        updated.managed_node = Some(node);
    }
    save(data, &updated)?;
    let _ = staging.keep();
    if let Some(runtime) = staged_node {
        let _ = runtime.keep();
    }
    *store = updated;
    Ok(())
}

fn package_owner(id: &str) -> Result<&'static Entry> {
    let entry = lsp_catalog::entry(id).context("Unknown server")?;
    lsp_catalog::entry(entry.package_owner()).context("Unknown package owner")
}

fn receipted_launch(entry: &Entry, receipt: &Installation) -> Result<Launch> {
    if entry.id == entry.package_owner() {
        return Ok(receipt.launch.clone());
    }
    let Method::Npm(package) = entry.method else {
        bail!("Shared package must expose npm executables");
    };
    let mut launch = package_launch_with_node(
        &receipt.directory.join("node_modules").join(package),
        entry.executable,
        Some(receipt.launch.command.clone()),
    )?;
    launch
        .args
        .extend(entry.args.iter().map(|arg| (*arg).into()));
    Ok(launch)
}

fn validate_package(
    owner: &Entry,
    receipt: &Installation,
    cancel: &AtomicBool,
    validate: impl Fn(&Entry, &Launch, &AtomicBool) -> Result<()>,
) -> Result<()> {
    for entry in lsp_catalog::CATALOG
        .iter()
        .filter(|entry| entry.package_owner() == owner.id)
    {
        check(cancel)?;
        let launch = receipted_launch(entry, receipt)?;
        validate_launch(&launch)?;
        validate(entry, &launch, cancel).with_context(|| format!("Validating {}", entry.id))?;
    }
    Ok(())
}

fn resolve(
    entry: &Entry,
    root: &Path,
    data: &Path,
    store: &Store,
    prefs: &Preferences,
    cancel: &AtomicBool,
    authorization: &WorkspaceAuthorization,
) -> Status {
    let result = (|| -> Result<(Launch, String, LaunchOrigin)> {
        authorization.check(root, None)?;
        ensure!(
            entry.supports_host(),
            "Unsupported OS/architecture for this catalog entry"
        );

        if entry.method == Method::GoModule {
            managed::go_toolchain()?;
        }
        if entry.id == "eslint" && entry.project_matches(root) {
            ensure!(
                root.ancestors()
                    .take_while(|path| crate::lsp::workspace::relative_path(
                        path,
                        &authorization.canonical
                    )
                    .is_some())
                    .any(|path| path.join("node_modules/eslint/package.json").is_file()),
                "ESLint is missing from this project. Install its ESLint dependency with your project's package manager, then refresh Language Tools."
            );
        }

        if let Some(custom) = prefs.custom.get(entry.id) {
            validate_launch(custom)?;
            return Ok((
                custom.clone(),
                "Custom executable (version not probed)".into(),
                LaunchOrigin::Configured,
            ));
        }

        // Project-local tools are never modified or removed by the manager.
        if let Method::Npm(p) = entry.method
            && root
                .join("node_modules")
                .join(p)
                .join("package.json")
                .is_file()
        {
            let mut launch = npm_launch(root, p, entry.executable)?;
            let v = detect_version(entry, Some(root), &launch, cancel)?;

            if entry.id == "typescript-native" {
                ensure!(
                    v.split('.')
                        .next()
                        .and_then(|s| s.parse::<u32>().ok())
                        .is_some_and(|n| n >= 7),
                    "Project TypeScript is older than 7; select vtsls"
                );
            }

            launch.args.extend(entry.args.iter().map(|s| s.to_string()));
            return Ok((launch, v, LaunchOrigin::Workspace));
        }

        if let Some(i) = store.installed.get(entry.package_owner()) {
            verify_owned_generation(data, entry.package_owner(), &i.directory)?;
            let launch = receipted_launch(entry, i)?;
            validate_launch(&launch)?;
            return Ok((launch, i.version.clone(), LaunchOrigin::Managed));
        }

        if matches!(entry.method, Method::Python(_)) {
            for environment in [".venv", "venv"] {
                let executable = root.join(environment).join(if cfg!(windows) {
                    format!("Scripts/{}.exe", entry.executable)
                } else {
                    format!("bin/{}", entry.executable)
                });

                if executable.is_file() {
                    let mut launch = Launch {
                        command: executable,
                        args: vec![],
                    };
                    let v = detect_version(entry, None, &launch, cancel)?;
                    launch.args.extend(entry.args.iter().map(|s| s.to_string()));
                    return Ok((launch, v, LaunchOrigin::Workspace));
                }
            }
        }

        let path = tool(entry.executable)?;
        let (mut launch, v) = if let Method::Npm(package) = entry.method {
            let real = path.canonicalize()?;
            let directory = real.ancestors().take(7).find(|p| {
                std::fs::read(p.join("package.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .is_some_and(|v| v["name"] == package)
            });

            if let Some(directory) = directory {
                let value: Value =
                    serde_json::from_slice(&std::fs::read(directory.join("package.json"))?)?;
                (
                    package_launch(directory, entry.executable)?,
                    value["version"]
                        .as_str()
                        .context("No package version")?
                        .to_owned(),
                )
            } else {
                let parent = path.parent().context("No executable parent")?;
                let launch = npm_launch(parent, package, entry.executable)
                    .context("Cannot resolve system Node wrapper; use an isolated managed copy")?;
                let version = detect_version(entry, Some(parent), &launch, cancel)?;
                (launch, version)
            }
        } else {
            let launch = Launch {
                command: path,
                args: vec![],
            };
            let v = detect_version(entry, None, &launch, cancel)?;
            (launch, v)
        };

        if entry.id == "typescript-native" {
            ensure!(
                v.split('.')
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .is_some_and(|n| n >= 7),
                "System tsc is older than TypeScript 7"
            );
        }

        launch.args.extend(entry.args.iter().map(|s| s.to_string()));

        Ok((launch, v, LaunchOrigin::System))
    })();

    match result {
        Ok((launch, version, origin)) => Status {
            launch: Some(launch),
            version: Some(version),
            managed: origin == LaunchOrigin::Managed,
            origin: Some(origin),
            ..Status::default()
        },
        Err(e) => Status {
            managed: store.installed.contains_key(entry.package_owner()),
            version: store
                .installed
                .get(entry.package_owner())
                .map(|receipt| receipt.version.clone()),
            warning: Some(format!("{e:#}")),
            ..Status::default()
        },
    }
}

pub fn selected_for(entry: &Entry, language: &str, prefs: &Preferences) -> bool {
    if prefs.all_disabled == Some(true)
        || prefs.disabled.contains(entry.id)
        || !entry.languages.contains(&language)
    {
        return false;
    }

    if entry.complementary {
        return true;
    }
    if let Some(selected) = prefs.primary.get(language) {
        return selected == entry.id;
    }

    let configured_primary = lsp_catalog::CATALOG.iter().find(|candidate| {
        !candidate.complementary
            && candidate.languages.contains(&language)
            && prefs.custom.contains_key(candidate.id)
            && !prefs.disabled.contains(candidate.id)
    });
    configured_primary
        .or_else(|| lsp_catalog::primary(language))
        .is_some_and(|primary| primary.id == entry.id)
}

pub fn selected(entry: &Entry, prefs: &Preferences) -> bool {
    entry
        .languages
        .iter()
        .any(|language| selected_for(entry, language, prefs))
}

fn scan(
    data: &Path,
    workspace: &Path,
    paths: &BTreeSet<PathBuf>,
    discovery: Discovery,
    store: Store,
    cancel: &AtomicBool,
) -> Result<Snapshot> {
    let prefs = store.preferences(workspace);
    let authorization = workspace.canonicalize().ok().and_then(|canonical| {
        let identity = *store
            .trusted_workspaces
            .get(&crate::paths::path_key(&canonical))?;
        let authorization = WorkspaceAuthorization {
            data: data.to_owned(),
            workspace: workspace.to_owned(),
            canonical,
            identity,
        };
        authorization.check(workspace, None).ok()?;
        Some(authorization)
    });
    let trusted = authorization.is_some();
    let languages: BTreeSet<_> = paths
        .iter()
        .filter_map(|path| crate::lsp::language(path))
        .collect();
    let relevant = lsp_catalog::CATALOG.iter().filter(|entry| {
        discovery == Discovery::Catalog
            || languages
                .iter()
                .any(|language| selected_for(entry, language, &prefs))
    });
    let uses_node = relevant
        .clone()
        .any(|entry| matches!(entry.method, Method::Npm(_)));
    let managed_node_missing = uses_node
        && store
            .managed_node
            .as_ref()
            .is_some_and(|node| !node.is_file());
    let mut snapshot = Snapshot {
        store: store.clone(),
        trusted,
        authorization: authorization.clone(),
        managed_node_missing,
        ..Snapshot::default()
    };

    let mut resolved_roots = BTreeMap::new();
    for entry in relevant.clone() {
        check(cancel)?;
        let status = match (&authorization, discovery) {
            (Some(authorization), Discovery::Catalog) => {
                let status = resolve(
                    entry,
                    workspace,
                    data,
                    &store,
                    &prefs,
                    cancel,
                    authorization,
                );
                let status = catalog_status(status, entry, &store, true);
                resolved_roots.insert(
                    (entry.id, crate::paths::path_key(workspace)),
                    status.clone(),
                );
                status
            }
            (Some(_), Discovery::Documents) => continue,
            (None, _) => {
                catalog_status(untrusted_status(entry, data, &store), entry, &store, false)
            }
        };
        snapshot.statuses.insert(entry.id.into(), status);
    }

    let Some(authorization) = authorization else {
        return Ok(snapshot);
    };

    let workspace_root = PathBuf::from(crate::paths::display_path(&authorization.canonical));

    for path in paths {
        check(cancel)?;
        let Ok(canonical_path) = crate::files::resolve_path(path) else {
            continue;
        };

        let canonical_path = PathBuf::from(crate::paths::display_path(&canonical_path));
        if crate::lsp::workspace::relative_path(&canonical_path, &workspace_root).is_none() {
            continue;
        }

        snapshot.trusted_paths.insert(crate::paths::path_key(path));
        let Some(language) = crate::lsp::language(path) else {
            continue;
        };

        for entry in lsp_catalog::CATALOG
            .iter()
            .filter(|e| selected_for(e, language, &prefs))
        {
            let root = if entry.project_scoped() {
                let Some(root) = canonical_path
                    .parent()
                    .into_iter()
                    .flat_map(Path::ancestors)
                    .take_while(|root| {
                        crate::lsp::workspace::relative_path(root, &workspace_root).is_some()
                    })
                    .find(|root| entry.project_matches(root))
                else {
                    continue;
                };
                root.to_owned()
            } else {
                lsp_catalog::root(&canonical_path, entry)
            };
            let root = if crate::lsp::workspace::relative_path(&root, &workspace_root).is_some() {
                root
            } else {
                workspace_root.clone()
            };

            let status = resolved_roots
                .entry((entry.id, crate::paths::path_key(&root)))
                .or_insert_with(|| {
                    resolve(entry, &root, data, &store, &prefs, cancel, &authorization)
                });

            if snapshot.statuses.get(entry.id).is_none_or(|previous| {
                previous.launch.is_none() && status.launch.is_some()
                    || entry.project_scoped() && status.warning.is_some()
            }) {
                snapshot.statuses.insert(
                    entry.id.into(),
                    catalog_status(status.clone(), entry, &store, true),
                );
            }

            if let Some(launch) = &status.launch {
                snapshot
                    .resolved
                    .entry(crate::paths::path_key(path))
                    .or_default()
                    .push(Resolved {
                        id: entry.id.into(),
                        root: root.clone(),
                        config: ServerConfig {
                            name: entry.id.into(),
                            command: launch.command.to_string_lossy().into_owned(),
                            args: launch.args.clone(),
                            languages: entry.languages.iter().map(|s| s.to_string()).collect(),
                            initialization_options: entry.initialization_options(),
                            settings: entry.settings(&root, prefs.settings.get(entry.id)),
                            ..ServerConfig::default()
                        },
                    });
            } else if !prefs.dismissed.contains(entry.id) {
                snapshot.missing.insert(entry.id.into());
            }
        }
    }

    if authorization.check(workspace, None).is_err() {
        let mut untrusted = Snapshot {
            store,
            managed_node_missing,
            ..Snapshot::default()
        };
        for entry in relevant {
            let status = untrusted_status(entry, data, &untrusted.store);
            untrusted.statuses.insert(
                entry.id.into(),
                catalog_status(status, entry, &untrusted.store, false),
            );
        }
        return Ok(untrusted);
    }
    Ok(snapshot)
}

fn catalog_status(mut status: Status, entry: &Entry, store: &Store, trusted: bool) -> Status {
    status.dependency_warning = if trusted {
        match entry.method {
            Method::Python(_) => python()
                .err()
                .map(|error| format!("Installation dependency: {error:#}")),
            Method::GithubRust if crate::setup::executable("curl").is_none() => {
                Some("curl is required for official release downloads".into())
            }
            Method::GithubRust if crate::setup::executable("cargo").is_none() => {
                Some("Cargo/Rust toolchain is unavailable; project analysis will be limited".into())
            }
            _ => None,
        }
    } else {
        None
    };
    status.available = store
        .latest
        .get(entry.package_owner())
        .map(|version| version.version.clone());
    status
}

fn untrusted_status(entry: &Entry, data: &Path, store: &Store) -> Status {
    let Some(installation) = store.installed.get(entry.package_owner()) else {
        return Status::default();
    };

    let launch = verify_owned_generation(data, entry.package_owner(), &installation.directory)
        .and_then(|()| receipted_launch(entry, installation))
        .and_then(|launch| {
            validate_launch(&launch)?;
            Ok(launch)
        });
    Status {
        launch: launch.as_ref().ok().cloned(),
        version: Some(installation.version.clone()),
        managed: true,
        origin: Some(LaunchOrigin::Managed),
        warning: launch.err().map(|error| format!("{error:#}")),
        ..Status::default()
    }
}

fn cleanup(data: &Path, store: &Store, cancel: &AtomicBool, report: &impl Fn(&str)) -> Result<()> {
    let mut retained = BTreeSet::new();

    if let Some(node) = &store.managed_node {
        for parent in node.ancestors() {
            if parent
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("generation-"))
                && parent.exists()
            {
                retained.insert(parent.canonicalize()?);
                break;
            }
        }
    }

    for installation in store.installed.values().chain(store.previous.values()) {
        retained.insert(installation.directory.canonicalize()?);

        for parent in installation.launch.command.ancestors() {
            if parent
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("generation-"))
            {
                retained.insert(parent.canonicalize()?);
                break;
            }
        }
    }

    let mut roots: Vec<_> = lsp_catalog::CATALOG
        .iter()
        .map(|entry| (data.join("packages").join(entry.id), entry.id))
        .collect();
    roots.push((data.join("runtimes/node"), "node"));

    for (root, owner) in roots {
        if !root.exists() {
            continue;
        }

        let root = root.canonicalize()?;

        for entry in std::fs::read_dir(&root)? {
            check(cancel)?;
            let path = entry?.path();
            let metadata = std::fs::symlink_metadata(&path)?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                continue;
            }

            let canonical = path.canonicalize()?;
            ensure!(
                canonical.parent() == Some(root.as_path()),
                "Cleanup target escaped generation root"
            );

            if retained.contains(&canonical)
                || std::fs::read_to_string(path.join(".filavim-owned"))
                    .ok()
                    .as_deref()
                    != Some(owner)
            {
                continue;
            }

            let lease = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(generation_lease_path(&path)?)?;
            if lease.try_lock().is_err() {
                report("Generation is in use; retained for later cleanup");
                continue;
            }

            // Rename while the lease is held prevents new clients from opening it.
            let garbage = tempfile::Builder::new()
                .prefix("cleanup-")
                .tempdir_in(&root)?;
            let destination = garbage.path().join("generation");
            std::fs::rename(&path, &destination)?;
            drop(lease);
            garbage.close()?;
        }
    }

    Ok(())
}

pub(crate) struct GenerationLease(std::fs::File);

impl Drop for GenerationLease {
    fn drop(&mut self) {
        // A fork can briefly share this open file description. End our lease at
        // server teardown even if another descriptor has yet to close.
        let _ = self.0.unlock();
    }
}

/// Hold managed generations against cleanup for the lifetime of a server process.
pub(crate) fn generation_leases(command: &Path, args: &[String]) -> Result<Vec<GenerationLease>> {
    let mut directories = BTreeSet::new();

    for path in std::iter::once(command).chain(args.iter().map(Path::new)) {
        for parent in path.ancestors() {
            if parent.join(".filavim-owned").is_file() {
                directories.insert(parent.to_path_buf());
                break;
            }
        }
    }

    directories
        .into_iter()
        .map(|directory| {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(generation_lease_path(&directory)?)?;
            file.try_lock_shared()
                .context("Managed generation is being removed; refresh language tools")?;
            ensure!(
                directory.join(".filavim-owned").is_file(),
                "Managed generation was removed; refresh language tools"
            );

            Ok(GenerationLease(file))
        })
        .collect()
}

fn generation_lease_path(directory: &Path) -> Result<PathBuf> {
    let name = directory
        .file_name()
        .context("Generation has no name")?
        .to_string_lossy();

    Ok(directory
        .parent()
        .context("Generation has no parent")?
        .join(format!(".{name}.lease")))
}

fn repair_runtime(
    data: &Path,
    store: &mut Store,
    replacement: managed::NodeRuntime,
    cancel: &AtomicBool,
    report: &impl Fn(&str),
    validate: impl Fn(&Entry, &Launch, &AtomicBool) -> Result<()>,
) -> Result<()> {
    let runtime_root = data.join("runtimes/node");
    let root_key = crate::paths::path_key(&runtime_root);
    let canonical_root_key = runtime_root
        .canonicalize()
        .ok()
        .map(|root| crate::paths::path_key(&root));
    let mut updated = store.clone();
    for (id, installation) in updated
        .installed
        .iter_mut()
        .chain(updated.previous.iter_mut())
    {
        check(cancel)?;
        // Match the receipted path, even if the old runtime executable is gone.
        // A system Node or a native executable from an npm package stays intact.
        if !installation.launch.command.ancestors().any(|parent| {
            parent.parent().is_some_and(|p| {
                let key = crate::paths::path_key(p);
                key == root_key || canonical_root_key.as_ref() == Some(&key)
            }) && parent
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("generation-"))
        }) {
            continue;
        }
        let entry = lsp_catalog::entry(id).context("Unknown managed Node dependent")?;
        ensure!(
            matches!(entry.method, Method::Npm(_)),
            "Unexpected managed Node dependent {id}"
        );
        verify_owned_generation(data, id, &installation.directory)?;
        installation.launch.command = replacement.node.clone();
        report(&format!(
            "Validating {id} {} with replacement Node",
            installation.version
        ));
        validate_package(entry, installation, cancel, &validate)?;
    }

    check(cancel)?;
    updated.managed_node = Some(replacement.node);
    save(data, &updated)?;
    if let Some(staging) = replacement.staging {
        let _ = staging.keep();
    }
    *store = updated;
    Ok(())
}

fn execute(
    data: &Path,
    workspace: &Path,
    paths: &BTreeSet<PathBuf>,
    discovery: Discovery,
    operation: Operation,
    cancel: &AtomicBool,
    report: &impl Fn(&str),
) -> Result<Snapshot> {
    let updates = matches!(operation, Operation::CheckUpdates);
    let receipt_mutation = !matches!(
        operation,
        Operation::Refresh | Operation::CheckUpdates | Operation::Cleanup
    );
    let _manager_lock = if !matches!(operation, Operation::Refresh) {
        std::fs::create_dir_all(data)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(data.join("manager.lock"))?;
        file.try_lock().map_err(|e| {
            anyhow::anyhow!(
                "Another Filavim instance is managing language tools; retry after it finishes: {e}"
            )
        })?;

        Some(file)
    } else {
        None
    };

    let mut store = load(data)?;
    let mut operation_notice = None;

    match operation {
        Operation::RepairRuntime => {
            let replacement = managed::download_node(data, cancel, report)?;
            repair_runtime(data, &mut store, replacement, cancel, report, probe)
                .context("Runtime repair failed; existing receipts preserved")?;
        }
        Operation::Cleanup => cleanup(data, &store, cancel, report)?,
        Operation::TrustWorkspace(trusted) => {
            let root = workspace
                .canonicalize()
                .context("Cannot resolve workspace to set trust")?;
            ensure!(root.is_dir(), "Only a project directory can be trusted");
            let key = crate::paths::path_key(&root);

            if trusted {
                let identity = crate::lsp::workspace::directory_identity(&root)?
                    .context("Workspace directory identity is unavailable")?;
                store.trusted_workspaces.insert(key, identity);
            } else {
                store.trusted_workspaces.remove(&key);
            }

            save(data, &store)?;
        }
        Operation::Install(id) => install(data, package_owner(&id)?, &mut store, cancel, report)?,
        Operation::Rollback(id) => {
            let entry = package_owner(&id)?;
            let id = entry.id.to_owned();
            let previous = store
                .previous
                .get(&id)
                .cloned()
                .context("No previous managed installation")?;
            verify_owned_generation(data, &id, &previous.directory)?;
            report("Checking the previous version in an empty temporary workspace");
            validate_package(entry, &previous, cancel, probe)?;
            check(cancel)?;
            let active = store
                .installed
                .insert(id.clone(), previous)
                .context("No active managed installation")?;
            store.previous.insert(id, active);
            save(data, &store)?;
        }
        Operation::Remove(id) => {
            let id = package_owner(&id)?.id;
            let i = store
                .installed
                .get(id)
                .context("Only Filavim-owned installations can be removed")?;
            if i.directory.exists() {
                verify_owned_generation(data, id, &i.directory)?;
            }
            store.installed.remove(id);
            store.previous.remove(id);
            save(data, &store)?;
            if let Err(error) = cleanup(data, &store, cancel, report) {
                operation_notice = Some(format!(
                    "Installation removed. Cleanup did not finish: {error:#}"
                ));
            }
        }
        Operation::Configure {
            workspace: local,
            change,
        } => {
            let preferences = if local {
                store
                    .workspaces
                    .entry(crate::paths::path_key(workspace))
                    .or_default()
            } else {
                &mut store.global
            };

            match change {
                Change::Enable(id, on) => {
                    ensure!(lsp_catalog::entry(&id).is_some(), "Unknown server");

                    if on {
                        preferences.disabled.remove(&id);
                        preferences.enabled.insert(id);
                    } else {
                        preferences.enabled.remove(&id);
                        preferences.disabled.insert(id);
                    }
                }
                Change::Select(id) => {
                    let entry = lsp_catalog::entry(&id).context("Unknown server")?;
                    ensure!(
                        !entry.complementary,
                        "Complementary tools do not replace primary servers"
                    );
                    for language in entry.languages {
                        preferences.primary.insert((*language).into(), id.clone());
                    }
                    preferences.disabled.remove(&id);
                    preferences.enabled.insert(id);
                }
                Change::Custom(id, launch) => {
                    ensure!(lsp_catalog::entry(&id).is_some(), "Unknown server");
                    validate_launch(&launch)?;
                    preferences.custom.insert(id, launch);
                }
                Change::Settings(id, settings) => {
                    ensure!(lsp_catalog::entry(&id).is_some(), "Unknown server");
                    ensure!(settings.is_object(), "Server settings must be an object");
                    preferences.settings.insert(id, settings);
                }
                Change::Dismiss(ids) => {
                    preferences.dismissed.extend(ids);
                }
                Change::All(disabled) => preferences.all_disabled = Some(disabled),
            }

            save(data, &store)?;
        }
        _ => {}
    }

    // A receipt write is the commit point. Cancellation after it must not
    // report that the mutation failed or leave the manager showing old receipts.
    let committed = AtomicBool::new(false);
    let scan_cancel = if receipt_mutation { &committed } else { cancel };
    let mut snapshot = scan(data, workspace, paths, discovery, store, scan_cancel)?;
    snapshot.operation_notice = operation_notice;

    if updates {
        for e in lsp_catalog::CATALOG
            .iter()
            .filter(|entry| entry.package_owner() == entry.id)
        {
            check(cancel)?;
            report(&format!("Checking {} stable version", e.id));

            match available(e, cancel) {
                Ok((v, _)) => {
                    snapshot.store.latest.insert(
                        e.id.into(),
                        CachedVersion {
                            version: v.clone(),
                            checked_unix: std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)?
                                .as_secs(),
                        },
                    );
                    for entry in lsp_catalog::CATALOG
                        .iter()
                        .filter(|entry| entry.package_owner() == e.id)
                    {
                        snapshot
                            .statuses
                            .entry(entry.id.into())
                            .or_default()
                            .available = Some(v.clone());
                    }
                }
                Err(error) => {
                    snapshot.statuses.entry(e.id.into()).or_default().warning =
                        Some(format!("Update check failed: {error:#}"))
                }
            }
        }
    }

    if updates {
        check(cancel)?;
        save(data, &snapshot.store)?;
    }

    Ok(snapshot)
}

fn probe(entry: &Entry, launch: &Launch, cancel: &AtomicBool) -> Result<()> {
    check(cancel)?;
    let root = tempfile::tempdir()?;
    let client = crate::lsp::Client::start(
        ServerConfig {
            name: entry.id.into(),
            command: launch.command.to_string_lossy().into_owned(),
            args: launch.args.clone(),
            languages: entry.languages.iter().map(|s| s.to_string()).collect(),
            initialization_options: entry.initialization_options(),
            ..ServerConfig::default()
        },
        root.path().into(),
        Duration::from_secs(15),
    );
    let result = (|| {
        let started = Instant::now();

        loop {
            check(cancel)?;

            while let Ok(event) = client.events.try_recv() {
                match event {
                    crate::lsp::Event::Ready { .. } => return Ok(()),
                    crate::lsp::Event::Stopped(error) => bail!(
                        "Installed server failed initialization: {error}\n{}",
                        client.stderr()
                    ),
                    crate::lsp::Event::ServerRequest { id, method, params } => client.respond(
                        id,
                        if method == "workspace/configuration" {
                            Value::Array(
                                params["items"]
                                    .as_array()
                                    .map_or_else(Vec::new, |items| vec![Value::Null; items.len()]),
                            )
                        } else {
                            Value::Null
                        },
                    ),
                    _ => {}
                }
            }

            ensure!(
                started.elapsed() < Duration::from_secs(18),
                "Installed server did not initialize within 18 seconds\n{}",
                client.stderr()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    })();

    client.shutdown();
    let stop = Instant::now();
    while !client.stopped.load(Ordering::Acquire) && stop.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    ensure!(
        client.stopped.load(Ordering::Acquire),
        "Installed server shutdown could not be confirmed"
    );
    result?;
    while let Ok(event) = client.events.try_recv() {
        if let crate::lsp::Event::Stopped(error) = event {
            bail!(
                "Installed server failed shutdown: {error}\n{}",
                client.stderr()
            );
        }
    }
    check(cancel)
}

#[cfg(test)]
mod tests {
    use super::{acceptance::real_editor_completion, *};

    #[test]
    #[allow(clippy::zombie_processes)] // The process-tree owner under test terminates the orphan.
    fn owned_installer_child() {
        let Ok(mode) = std::env::var("FILAVIM_INSTALLER_CHILD_MODE") else {
            return;
        };
        let address = std::env::var("FILAVIM_INSTALLER_CHILD_ADDRESS").unwrap();
        let ready = std::env::var_os("FILAVIM_INSTALLER_CHILD_READY").unwrap();
        if mode == "descendant" {
            let mut socket = std::net::TcpStream::connect(address).unwrap();
            std::fs::write(ready, b"ready").unwrap();
            let _ = socket.read(&mut [0]);
            return;
        }

        // The installer owns the test subtree. Its leader deliberately does
        // not wait so a passing test must observe the descendant terminate.
        let _descendant = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "lsp_manager::tests::owned_installer_child",
                "--nocapture",
            ])
            .env("FILAVIM_INSTALLER_CHILD_MODE", "descendant")
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !Path::new(&ready).exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        match mode.as_str() {
            "success" => {}
            "output" => std::io::stdout()
                .write_all(&vec![b'x'; MAX_TOOL_OUTPUT as usize + 1])
                .unwrap(),
            // The test runner supplies cancellation or the deadline.
            _ => std::thread::sleep(Duration::from_secs(20)),
        }
    }

    #[test]
    fn installer_releases_descendants_after_success_cancel_timeout_and_excess_output() {
        let temp = tempfile::tempdir().unwrap();
        for (mode, expected) in [
            ("success", None),
            ("cancel", Some("cancelled")),
            ("timeout", Some("timed out")),
            ("output", Some("output limit")),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let ready = temp.path().join(mode);
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "lsp_manager::tests::owned_installer_child",
                "--nocapture",
            ])
            .env("FILAVIM_INSTALLER_CHILD_MODE", mode)
            .env("FILAVIM_INSTALLER_CHILD_ADDRESS", address)
            .env("FILAVIM_INSTALLER_CHILD_READY", &ready);
            let cancel = AtomicBool::new(false);
            let seconds = if mode == "timeout" { 2 } else { 6 };
            let result = run_with_tick(cmd, &cancel, seconds, || {
                if mode == "cancel" && ready.exists() {
                    cancel.store(true, Ordering::Release);
                }
            });
            let (mut socket, _) = listener
                .accept()
                .expect("descendant established a connection");
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut message = [0];
            assert!(ready.is_file(), "{mode}: descendant did not become ready");
            match socket.read(&mut message) {
                Ok(0) => {}
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
                result => panic!("{mode}: descendant still holds its socket: {result:?}"),
            }
            if let Some(expected) = expected {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(expected), "{mode}: {error}");
            } else {
                result.unwrap();
            }
        }
    }

    #[test]
    fn node_repair_publishes_all_managed_dependents_together() {
        let temporary = tempfile::tempdir().unwrap();
        let data = temporary.path();
        let runtimes = data.join("runtimes/node");
        let old = runtimes.join("generation-old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(".filavim-owned"), "node").unwrap();
        let old_node = old.join("node");
        std::fs::write(&old_node, "").unwrap();
        let installation = |id: &str, version: &str, runtime: &Path| {
            let directory = data
                .join("packages")
                .join(id)
                .join(format!("generation-{version}"));
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join(".filavim-owned"), id).unwrap();
            let entrypoint = directory.join("server.js");
            std::fs::write(&entrypoint, "").unwrap();
            Installation {
                directory,
                version: version.into(),
                source: "fixture".into(),
                launch: Launch {
                    command: runtime.into(),
                    args: vec![entrypoint.to_string_lossy().into_owned()],
                },
            }
        };
        let system_node = data.join("external/node");
        let mut store = Store::default();
        std::fs::write(
            runtimes.join("current.json"),
            serde_json::to_vec(&old_node).unwrap(),
        )
        .unwrap();
        store
            .installed
            .insert("pyright".into(), installation("pyright", "2", &old_node));
        store
            .previous
            .insert("pyright".into(), installation("pyright", "1", &old_node));
        store.installed.insert(
            "json-language-server".into(),
            installation("json-language-server", "3", &system_node),
        );
        save(data, &store).unwrap();
        store = load(data).unwrap();
        assert_eq!(store.managed_node.as_ref(), Some(&old_node));
        let before = std::fs::read(data.join("state.json")).unwrap();
        let lease = generation_leases(&old_node, &[]).unwrap();
        let cancel = AtomicBool::new(false);
        let staged = || {
            let staging = tempfile::Builder::new()
                .prefix("generation-")
                .tempdir_in(&runtimes)
                .unwrap();
            std::fs::write(staging.path().join(".filavim-owned"), "node").unwrap();
            let node = staging.path().join("node");
            std::fs::write(&node, "").unwrap();
            managed::NodeRuntime {
                node,
                cli: staging.path().join("npm-cli.js"),
                staging: Some(staging),
            }
        };

        for cancel_during_probe in [false, true] {
            let replacement = staged();
            let directory = replacement.node.parent().unwrap().to_owned();
            let probes = std::cell::Cell::new(0);
            let result = repair_runtime(
                data,
                &mut store,
                replacement,
                &cancel,
                &|_| {},
                |entry, _, cancel| {
                    assert_eq!(entry.id, "pyright");
                    probes.set(probes.get() + 1);
                    if probes.get() == 2 {
                        if cancel_during_probe {
                            cancel.store(true, Ordering::Release);
                        } else {
                            bail!("rollback probe refused startup");
                        }
                    }
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert_eq!(probes.get(), 2);
            assert_eq!(std::fs::read(data.join("state.json")).unwrap(), before);
            assert_eq!(store.installed["pyright"].launch.command, old_node);
            assert_eq!(store.previous["pyright"].launch.command, old_node);
            assert!(!directory.exists());
            cancel.store(false, Ordering::Release);
        }

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
            let locked_receipt = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(data.join("state.json"))
                .unwrap();
            let replacement = staged();
            let path = replacement.node.clone();
            let error = repair_runtime(
                data,
                &mut store,
                replacement,
                &cancel,
                &|_| {},
                |_, _, _| Ok(()),
            )
            .unwrap_err();
            assert!(error.to_string().contains("Cannot atomically save"));
            assert_eq!(std::fs::read(data.join("state.json")).unwrap(), before);
            assert!(!path.exists());
            drop(locked_receipt);
        }

        let replacement = staged();
        let new_node = replacement.node.clone();
        repair_runtime(
            data,
            &mut store,
            replacement,
            &cancel,
            &|_| {},
            |entry, launch, _| {
                assert_eq!(entry.id, "pyright");
                assert_eq!(launch.command, new_node);
                Ok(())
            },
        )
        .unwrap();
        let published = load(data).unwrap();
        assert_eq!(published.managed_node.as_ref(), Some(&new_node));
        assert_eq!(published.installed["pyright"].launch.command, new_node);
        assert_eq!(published.previous["pyright"].launch.command, new_node);
        assert_eq!(
            published.installed["json-language-server"].launch.command,
            system_node
        );
        cleanup(data, &published, &cancel, &|_| {}).unwrap();
        assert!(old.exists());
        drop(lease);
        cleanup(data, &published, &cancel, &|_| {}).unwrap();
        assert!(!old.exists());
        assert!(new_node.is_file());
    }

    #[test]
    fn delayed_workspace_authorization_rechecks_consent_directory_and_document() {
        let temporary = tempfile::tempdir().unwrap();
        let data = temporary.path().join("tools");
        let workspace = temporary.path().join("project");
        let nested = workspace.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let document = nested.join("main.py");
        let outside = temporary.path().join("outside.py");
        std::fs::write(&document, "").unwrap();
        std::fs::write(&outside, "").unwrap();
        let change = |trusted| {
            execute(
                &data,
                &workspace,
                &BTreeSet::new(),
                Discovery::Catalog,
                Operation::TrustWorkspace(trusted),
                &AtomicBool::new(false),
                &|_| {},
            )
            .unwrap()
        };

        let approved = change(true).authorization.unwrap();
        approved.check(&nested, Some(&document)).unwrap();
        assert!(approved.check(&nested, Some(&outside)).is_err());
        change(false);
        assert!(approved.check(&nested, Some(&document)).is_err());
        let approved = change(true).authorization.unwrap();
        std::fs::rename(&workspace, temporary.path().join("old-project")).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(&document, "").unwrap();
        assert!(approved.check(&nested, Some(&document)).is_err());
    }

    #[test]
    fn manager_mutations_reject_a_concurrent_owner_without_touching_receipts() {
        let temporary = tempfile::tempdir().unwrap();
        let data = temporary.path();
        save(data, &Store::default()).unwrap();
        let receipt = std::fs::read(data.join("state.json")).unwrap();
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(data.join("manager.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        let cleanup = || {
            execute(
                data,
                data,
                &BTreeSet::new(),
                Discovery::Catalog,
                Operation::Cleanup,
                &AtomicBool::new(false),
                &|_| {},
            )
        };
        assert!(
            cleanup()
                .unwrap_err()
                .to_string()
                .contains("Another Filavim instance")
        );
        assert_eq!(std::fs::read(data.join("state.json")).unwrap(), receipt);
        drop(lock);
        cleanup().unwrap();
    }

    #[test]
    fn switching_workspace_cancels_refresh_and_rejects_its_late_result() {
        let temporary = tempfile::tempdir().unwrap();
        let first = temporary.path().join("first");
        let second = temporary.path().join("second");
        let mut manager = Manager::at(temporary.path().join("tools"), first);
        manager.operation = Some(Operation::Refresh);
        manager.discovery = Discovery::Catalog;
        manager.loaded = true;
        manager.has_snapshot = true;
        manager.busy = true;
        manager
            .snapshot
            .statuses
            .insert("old".into(), Status::default());

        manager.set_workspace(&second);
        assert!(manager.cancel.load(Ordering::Acquire));
        assert!(manager.catalog_refresh_needed);
        assert!(manager.snapshot.statuses.is_empty());

        let mut stale = Snapshot::default();
        stale.statuses.insert("outgoing".into(), Status::default());
        manager
            .tx
            .send(Event::Progress(0, "old progress".into()))
            .unwrap();
        assert!(manager.poll());
        assert!(manager.progress.is_empty());
        manager
            .tx
            .send(Event::Complete(0, Box::new(Ok(stale))))
            .unwrap();
        assert!(manager.poll());
        assert!(!manager.busy);
        assert!(!manager.loaded && !manager.has_snapshot);
        assert!(manager.snapshot.statuses.is_empty());
        assert!(manager.catalog_refresh_needed);
    }

    #[test]
    fn pending_refresh_preserves_the_completed_manager_operation() {
        let temporary = tempfile::tempdir().unwrap();
        let workspace = temporary.path().join("project");
        let mut manager = Manager::at(temporary.path().join("tools"), workspace.clone());
        manager.operation = Some(Operation::Cleanup);
        manager.busy = true;
        let paths = BTreeSet::from([workspace.join("document.py")]);
        manager.observe(paths.clone());
        manager
            .tx
            .send(Event::Complete(0, Box::new(Ok(Snapshot::default()))))
            .unwrap();
        assert!(manager.poll());
        assert!(!manager.busy);
        assert!(matches!(manager.operation, Some(Operation::Cleanup)));

        manager.observe(paths);
        assert!(manager.busy);
        assert!(matches!(manager.operation, Some(Operation::Refresh)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while manager.busy {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            manager.poll();
        }
    }
    #[test]
    #[ignore = "downloads real JSON server and Node runtime in an isolated directory"]
    fn real_runtime_repair_preserves_server_and_rollback_receipts() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        let data = temp.path().join("tools");
        let cancel = AtomicBool::new(false);
        let report = |message: &str| eprintln!("{message}");

        for _ in 0..2 {
            execute(
                &data,
                &workspace,
                &BTreeSet::new(),
                Discovery::Catalog,
                Operation::Install("json-language-server".into()),
                &cancel,
                &report,
            )
            .unwrap();
        }

        let before = load(&data).unwrap();
        let package = before.installed["json-language-server"].directory.clone();
        execute(
            &data,
            &workspace,
            &BTreeSet::new(),
            Discovery::Catalog,
            Operation::RepairRuntime,
            &cancel,
            &report,
        )
        .unwrap();
        let repaired = load(&data).unwrap();
        assert_eq!(
            repaired.installed["json-language-server"].directory,
            package
        );
        assert_ne!(
            repaired.installed["json-language-server"].launch.command,
            before.installed["json-language-server"].launch.command
        );
        assert_eq!(
            repaired.previous["json-language-server"].launch.command,
            repaired.installed["json-language-server"].launch.command
        );
        execute(
            &data,
            &workspace,
            &BTreeSet::new(),
            Discovery::Catalog,
            Operation::Rollback("json-language-server".into()),
            &cancel,
            &report,
        )
        .unwrap();
        execute(
            &data,
            &workspace,
            &BTreeSet::new(),
            Discovery::Catalog,
            Operation::Remove("json-language-server".into()),
            &cancel,
            &report,
        )
        .unwrap();
        assert!(load(&data).unwrap().installed.is_empty());
        assert!(!package.exists());
    }

    #[test]
    fn cleanup_preserves_receipts_and_process_leases() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("packages/rust-analyzer");
        let active = root.join("generation-active");
        let unused = root.join("generation-unused");
        let leased = root.join("generation-leased");

        for path in [&active, &unused, &leased] {
            std::fs::create_dir_all(path).unwrap();
            std::fs::write(path.join(".filavim-owned"), "rust-analyzer").unwrap();
            std::fs::write(path.join("server"), "fixture").unwrap();
        }

        let mut store = Store::default();
        store.installed.insert(
            "rust-analyzer".into(),
            Installation {
                directory: active.clone(),
                version: "fixture".into(),
                source: "fixture".into(),
                launch: Launch {
                    command: active.join("server"),
                    args: Vec::new(),
                },
            },
        );
        let leases = generation_leases(&leased.join("server"), &[]).unwrap();
        // Model a duplicated descriptor surviving its owner, as can happen across fork.
        let _duplicate = leases[0].0.try_clone().unwrap();
        let other_server = generation_leases(&leased.join("server"), &[]).unwrap();
        cleanup(temp.path(), &store, &AtomicBool::new(false), &|_| {}).unwrap();
        assert!(active.exists());
        assert!(leased.exists());
        assert!(!unused.exists());
        drop(leases);
        cleanup(temp.path(), &store, &AtomicBool::new(false), &|_| {}).unwrap();
        assert!(leased.exists());
        drop(other_server);
        cleanup(temp.path(), &store, &AtomicBool::new(false), &|_| {}).unwrap();
        assert!(!leased.exists());
        assert!(active.exists());
    }

    #[test]
    #[ignore = "downloads and runs executable tools; requires explicit user consent"]
    fn confirmed_five_installers_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("tools");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let cancel = AtomicBool::new(false);
        let mut paths = BTreeSet::new();

        for file in ["test.rs", "test.ts", "test.py"] {
            let path = workspace.join(file);
            std::fs::write(&path, "").unwrap();
            paths.insert(path);
        }

        for entry in lsp_catalog::CATALOG {
            let started = Instant::now();
            let snapshot = execute(
                &data,
                &workspace,
                &paths,
                Discovery::Catalog,
                Operation::Install(entry.id.into()),
                &cancel,
                &|s| eprintln!("{}: {s}", entry.id),
            )
            .unwrap_or_else(|e| panic!("{} installation failed: {e:#}", entry.id));
            let installed = &snapshot.store.installed[entry.id];
            eprintln!(
                "VERIFIED {} version={} elapsed_ms={} command={} args={:?}",
                entry.id,
                installed.version,
                started.elapsed().as_millis(),
                installed.launch.command.display(),
                installed.launch.args
            );
            assert!(installed.launch.command.is_file());
            assert!(snapshot.statuses[entry.id].launch.is_some());
        }

        std::fs::write(workspace.join("package.json"), "{}").unwrap();
        std::fs::write(workspace.join("pyproject.toml"), "").unwrap();
        real_editor_completion(
            &data,
            &workspace,
            "vtsls",
            "test.ts",
            "const sample = { property: 1 };\nsample.pro",
            "property",
        );
        real_editor_completion(
            &data,
            &workspace,
            "typescript-native",
            "test.ts",
            "const sample = { property: 1 };\nsample.pro",
            "property",
        );
        real_editor_completion(
            &data,
            &workspace,
            "basedpyright",
            "test.py",
            "missing_name\ntext = \"hi\"\ntext.upp",
            "upper",
        );
        let checked = execute(
            &data,
            &workspace,
            &paths,
            Discovery::Catalog,
            Operation::CheckUpdates,
            &cancel,
            &|_| {},
        )
        .unwrap();
        assert!(checked.statuses.values().all(|s| s.available.is_some()));
        // Repeat one update to exercise generation publication and preservation.
        let old = load(&data).unwrap().installed["vtsls"].directory.clone();
        let updated = execute(
            &data,
            &workspace,
            &paths,
            Discovery::Catalog,
            Operation::Install("vtsls".into()),
            &cancel,
            &|s| eprintln!("update: {s}"),
        )
        .unwrap();
        assert_ne!(old, updated.store.installed["vtsls"].directory);
        assert!(old.is_dir());

        for entry in lsp_catalog::CATALOG {
            execute(
                &data,
                &workspace,
                &BTreeSet::new(),
                Discovery::Catalog,
                Operation::Remove(entry.id.into()),
                &cancel,
                &|_| {},
            )
            .unwrap();
            assert!(!load(&data).unwrap().installed.contains_key(entry.id));
        }

        assert!(
            std::fs::read_dir(data.join("packages/vtsls"))
                .unwrap()
                .next()
                .is_none()
        );
        eprintln!(
            "All five install/initialize/remove checks and a replacement update passed; temporary directory removed on return."
        );
    }

    #[test]
    fn recommendations_are_exclusive_and_python_is_complementary() {
        let mut prefs = Preferences::default();
        assert!(selected(
            lsp_catalog::entry("typescript-language-server").unwrap(),
            &prefs
        ));
        assert!(!selected(
            lsp_catalog::entry("typescript-native").unwrap(),
            &prefs
        ));
        assert!(selected(lsp_catalog::entry("pyright").unwrap(), &prefs));
        assert!(selected(lsp_catalog::entry("ruff").unwrap(), &prefs));

        for language in lsp_catalog::entry("typescript-native").unwrap().languages {
            prefs
                .primary
                .insert((*language).into(), "typescript-native".into());
        }

        assert!(!selected(
            lsp_catalog::entry("typescript-language-server").unwrap(),
            &prefs
        ));
        assert!(selected(
            lsp_catalog::entry("typescript-native").unwrap(),
            &prefs
        ));
        let mut mixed = Preferences::default();
        mixed
            .primary
            .insert("typescript".into(), "typescript-native".into());
        assert!(!selected_for(
            lsp_catalog::entry("typescript-language-server").unwrap(),
            "typescript",
            &mixed
        ));
        assert!(selected_for(
            lsp_catalog::entry("typescript-language-server").unwrap(),
            "javascript",
            &mixed
        ));
        assert!(selected_for(
            lsp_catalog::entry("typescript-native").unwrap(),
            "typescript",
            &mixed
        ));
        prefs.all_disabled = Some(true);
        assert!(
            lsp_catalog::CATALOG
                .iter()
                .all(|entry| !selected(entry, &prefs))
        );
    }

    #[test]
    fn workspace_overrides_and_dismissals_round_trip_without_touching_global_config() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        let mut store = Store::default();
        store.global.disabled.insert("ruff".into());
        let local = store
            .workspaces
            .entry(crate::paths::path_key(&workspace))
            .or_default();
        local.enabled.insert("ruff".into());
        local.dismissed.insert("basedpyright".into());
        local
            .primary
            .insert("typescript".into(), "typescript-native".into());
        save(temp.path(), &store).unwrap();
        let loaded = load(temp.path()).unwrap();
        assert!(loaded.global.disabled.contains("ruff"));
        assert!(!loaded.preferences(&workspace).disabled.contains("ruff"));
        assert!(
            loaded
                .preferences(&workspace)
                .dismissed
                .contains("basedpyright")
        );
        assert_eq!(
            loaded.preferences(&workspace).primary["typescript"],
            "typescript-native"
        );
    }

    #[test]
    fn invalid_state_is_preserved_and_not_silently_reset() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state.json");
        std::fs::write(&path, "broken").unwrap();
        assert!(load(temp.path()).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "broken");
    }

    #[test]
    fn receipt_ownership_rejects_external_and_wrong_tool_directories() {
        let temp = tempfile::tempdir().unwrap();
        let owned = temp.path().join("packages/ruff/generation-test");
        std::fs::create_dir_all(&owned).unwrap();
        std::fs::write(owned.join(".filavim-owned"), "ruff").unwrap();
        assert!(verify_owned_generation(temp.path(), "ruff", &owned).is_ok());
        assert!(verify_owned_generation(temp.path(), "basedpyright", &owned).is_err());
        assert!(verify_owned_generation(temp.path(), "ruff", temp.path()).is_err());
        std::fs::write(owned.join(".filavim-owned"), "external").unwrap();
        assert!(verify_owned_generation(temp.path(), "ruff", &owned).is_err());
    }

    #[test]
    fn nested_roots_and_project_node_launch_are_resolved_without_shells() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("packages/a");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(temp.path().join(".git"), "").unwrap();
        std::fs::write(project.join("package.json"), "{}").unwrap();
        let file = project.join("src/main.ts");
        assert_eq!(
            lsp_catalog::root(&file, lsp_catalog::entry("vtsls").unwrap()),
            project
        );
        let package = project.join("node_modules/@vtsls/language-server");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("package.json"),
            r#"{"version":"1.2.3","bin":{"vtsls":"server.js"}}"#,
        )
        .unwrap();
        std::fs::write(package.join("server.js"), "").unwrap();

        if crate::setup::executable("node").is_some() {
            let launch = npm_launch(&project, "@vtsls/language-server", "vtsls").unwrap();
            assert!(launch.args[0].ends_with("server.js"));
            std::fs::write(
                package.join("package.json"),
                r#"{"bin":{"vtsls":"../../../escape.js"}}"#,
            )
            .unwrap();
            std::fs::write(project.join("escape.js"), "").unwrap();
            assert!(npm_launch(&project, "@vtsls/language-server", "vtsls").is_err());
        }
    }

    #[test]
    fn cancellation_missing_dependencies_and_invalid_launch_fail_before_activation() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::default();
        save(temp.path(), &store).unwrap();
        let result = execute(
            temp.path(),
            temp.path(),
            &BTreeSet::new(),
            Discovery::Catalog,
            Operation::Refresh,
            &AtomicBool::new(true),
            &|_| {},
        );
        assert!(result.is_err());
        assert!(load(temp.path()).unwrap().installed.is_empty());
        assert!(tool("filavim-missing-runtime-fixture-419003").is_err());
        assert!(
            validate_launch(&Launch {
                command: temp.path().join("missing.exe"),
                args: vec![]
            })
            .is_err()
        );
        assert!(
            managed::json_url("http://example.invalid/package", &AtomicBool::new(false)).is_err()
        );
    }

    #[test]
    fn failed_replacement_preserves_previous_installation_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        store.installed.insert(
            "ruff".into(),
            Installation {
                directory: temp.path().join("old"),
                version: "old".into(),
                launch: Launch {
                    command: "old".into(),
                    args: vec![],
                },
                source: "fixture".into(),
            },
        );
        save(temp.path(), &store).unwrap();
        let before = std::fs::read(temp.path().join("state.json")).unwrap();
        assert!(
            install(
                temp.path(),
                lsp_catalog::entry("ruff").unwrap(),
                &mut store,
                &AtomicBool::new(true),
                &|_| {}
            )
            .is_err()
        );
        assert_eq!(
            before,
            std::fs::read(temp.path().join("state.json")).unwrap()
        );
    }

    #[test]
    fn atomic_persistence_failure_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("file"), "unchanged").unwrap();
        assert!(save(&temp.path().join("file"), &Store::default()).is_err());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("file")).unwrap(),
            "unchanged"
        );
    }

    fn http_fixture(response: &'static [u8]) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream.write_all(response).unwrap();
        });
        (origin, server)
    }

    #[test]
    fn downloader_streams_rejects_partial_http_errors_and_cross_origin_redirects() {
        for (response, successful) in [
            (&b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc"[..], true),
            (&b"HTTP/1.1 200 OK\r\nContent-Length: 90\r\nConnection: close\r\n\r\nshort"[..], false),
            (&b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"[..], false),
            (&b"HTTP/1.1 302 Found\r\nLocation: https://example.invalid/never-requested\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"[..], false),
        ] {
            let (origin, server) = http_fixture(response);
            let destination = tempfile::NamedTempFile::new().unwrap();
            let result = managed::download_from(&format!("{origin}/artifact"),destination.path(),&AtomicBool::new(false),1024,&|_|{},managed::DownloadSource::Loopback(origin));
            assert_eq!(result.is_ok(), successful, "{result:?}");
            if successful { assert_eq!(std::fs::read(destination.path()).unwrap(), b"abc"); }
            server.join().unwrap();
        }
    }

    #[test]
    fn download_cancellation_terminates_a_pending_transfer_without_activation() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nx")
                .unwrap();
            accepted_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        });
        let cancellation = std::sync::Arc::new(AtomicBool::new(false));
        let worker_cancel = cancellation.clone();
        let destination = tempfile::NamedTempFile::new().unwrap();
        let path = destination.path().to_owned();
        let worker = std::thread::spawn(move || {
            managed::download_from(
                &format!("{origin}/artifact"),
                &path,
                &worker_cancel,
                1024,
                &|_| {},
                managed::DownloadSource::Loopback(origin),
            )
        });
        accepted_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        cancellation.store(true, Ordering::Release);
        assert!(worker.join().unwrap().is_err());
        release_tx.send(()).unwrap();
        server.join().unwrap();
    }
}
