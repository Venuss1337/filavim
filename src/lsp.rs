//! Framed JSON-RPC, document synchronization and external server lifecycle.
//!
//! [`Client`] queues commands for process I/O threads and emits [`Event`] values;
//! it does not own editor state or popup policy. Native request validation/routing
//! lives in [`crate::gui::services`]. Overloaded transports fail as a unit so
//! protocol state cannot silently continue after dropping a message.
#[path = "lsp_workspace.rs"]
pub mod workspace;

use crate::lsp_process::OwnedProcess;
pub use crate::paths::path_key;
use anyhow::{Context, Result, anyhow, bail};
use lsp_types::{Position, Range, TextEdit};
use ropey::Rope;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub languages: Vec<String>,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub initialization_options: Value,
    pub settings: Value,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            command: String::new(),
            args: Vec::new(),
            languages: Vec::new(),
            enabled: true,
            initialization_options: Value::Null,
            settings: json!({}),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    pub auto_start: bool,
    pub debounce_ms: u64,
    pub timeout_ms: u64,
    pub servers: Vec<ServerConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_start: true,
            debounce_ms: 120,
            timeout_ms: 10_000,
            servers: [
                ("rust", "rust-analyzer", vec![], vec!["rust"]),
                (
                    "python",
                    "pyright-langserver",
                    vec!["--stdio"],
                    vec!["python"],
                ),
                (
                    "typescript",
                    "typescript-language-server",
                    vec!["--stdio"],
                    vec![
                        "typescript",
                        "javascript",
                        "typescriptreact",
                        "javascriptreact",
                    ],
                ),
                ("clangd", "clangd", vec![], vec!["c", "cpp"]),
                (
                    "html",
                    "vscode-html-language-server",
                    vec!["--stdio"],
                    vec!["html"],
                ),
                (
                    "css",
                    "vscode-css-language-server",
                    vec!["--stdio"],
                    vec!["css", "scss", "less"],
                ),
                (
                    "yaml",
                    "yaml-language-server",
                    vec!["--stdio"],
                    vec!["yaml"],
                ),
                ("toml", "tombi", vec!["lsp"], vec!["toml"]),
                ("lua", "lua-language-server", vec![], vec!["lua"]),
                ("go", "gopls", vec![], vec!["go"]),
                (
                    "json",
                    "vscode-json-language-server",
                    vec!["--stdio"],
                    vec!["json", "jsonc"],
                ),
            ]
            .into_iter()
            .map(|(name, cmd, args, langs)| ServerConfig {
                name: name.into(),
                command: cmd.into(),
                args: args.into_iter().map(str::to_owned).collect(),
                languages: langs.into_iter().map(str::to_owned).collect(),
                ..ServerConfig::default()
            })
            .collect(),
        }
    }
}

pub fn language(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()? {
        "rs" => Some("rust"),
        "py" | "pyi" | "pyw" => Some("python"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("typescriptreact"),
        "js" | "mjs" | "cjs" => Some("javascript"),
        "jsx" => Some("javascriptreact"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => Some("cpp"),
        "go" => Some("go"),
        "html" | "htm" => Some("html"),
        "css" => Some("css"),
        "scss" => Some("scss"),
        "less" => Some("less"),
        "yaml" | "yml" => Some("yaml"),
        "toml" => Some("toml"),
        "lua" => Some("lua"),
        "json" => Some("json"),
        "jsonc" => Some("jsonc"),
        _ => None,
    }
}

pub fn uri(path: &Path) -> Result<String> {
    url::Url::from_file_path(Path::new(&crate::paths::display_path(path)))
        .map(|u| u.to_string())
        .map_err(|_| anyhow!("Not an absolute file path"))
}

pub fn path(uri: &str) -> Result<PathBuf> {
    url::Url::parse(uri)?
        .to_file_path()
        .map_err(|_| anyhow!("Only local file URIs are supported"))
}

/// Position units negotiated with the language server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

impl From<Encoding> for crate::coordinates::Encoding {
    fn from(encoding: Encoding) -> Self {
        match encoding {
            Encoding::Utf8 => Self::Utf8,
            Encoding::Utf16 => Self::Utf16,
            Encoding::Utf32 => Self::Utf32,
        }
    }
}

pub fn position(text: &Rope, index: usize, encoding: Encoding) -> Position {
    crate::coordinates::position(text, index, encoding.into())
}

pub fn selection_range(text: &Rope, range: std::ops::Range<usize>, encoding: Encoding) -> Range {
    crate::coordinates::selection_range(text, range, encoding.into())
}

pub fn offset(text: &Rope, p: Position, encoding: Encoding) -> Result<usize> {
    let row = p.line as usize;
    if row >= text.len_lines() {
        bail!("LSP line outside document")
    }
    let start = text.line_to_char(row);
    let line = text.line(row);
    let mut end = line.len_chars();
    while end > 0 && matches!(line.char(end - 1), '\r' | '\n') {
        end -= 1;
    }
    let line = line.slice(..end);
    let units = p.character as usize;
    let at = match encoding {
        Encoding::Utf8 if units <= line.len_bytes() => {
            let at = line.byte_to_char(units);
            (line.char_to_byte(at) == units).then_some(at)
        }
        Encoding::Utf16 if units <= line.len_utf16_cu() => {
            let at = line.utf16_cu_to_char(units);
            (line.char_to_utf16_cu(at) == units).then_some(at)
        }
        Encoding::Utf32 if units <= line.len_chars() => Some(units),
        _ => None,
    };
    at.map(|at| start + at)
        .context("LSP position splits a code point or exceeds line")
}

/// Convert edits against one snapshot into disjoint scalar ranges, rightmost first.
/// LSP permits inserts at one position in array order, optionally followed by
/// one replacement at that position. Merge them before applying backwards.
pub fn ranges(
    text: &Rope,
    edits: &[TextEdit],
    encoding: Encoding,
) -> Result<Vec<(std::ops::Range<usize>, String)>> {
    let mut result = edits
        .iter()
        .map(|e| {
            let start = offset(text, e.range.start, encoding)?;
            let end = offset(text, e.range.end, encoding)?;
            if start > end {
                bail!("Reversed text edit")
            };
            Ok((start..end, e.new_text.clone()))
        })
        .collect::<Result<Vec<_>>>()?;
    result.sort_by_key(|(range, _)| range.start);
    let mut disjoint: Vec<(std::ops::Range<usize>, String)> = Vec::with_capacity(result.len());
    for (range, text) in result {
        if let Some((previous, replacement)) = disjoint.last_mut() {
            if previous.end > range.start {
                bail!("Overlapping/ambiguous LSP edits");
            }
            if previous.start == range.start {
                replacement.push_str(&text);
                previous.end = range.end;
                continue;
            }
        }
        disjoint.push((range, text));
    }
    disjoint.reverse();
    Ok(disjoint)
}

pub fn read_message(reader: &mut impl BufRead) -> Result<Value> {
    let mut length = None;
    let mut total = 0;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            bail!("Language server closed stdout")
        };
        total += n;
        if total > 8192 {
            bail!("Oversized LSP header")
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<usize>()?);
        }
    }

    let length = length.context("Missing Content-Length")?;
    if length > 16 * 1024 * 1024 {
        bail!("Oversized LSP message")
    };
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes)?;
    #[cfg(feature = "perf")]
    crate::perf::trace("lsp_response_received", length.to_string());
    let parse = crate::perf::Timer::start();
    let value = serde_json::from_slice(&bytes)?;
    parse.finish("lsp_json_parse");

    Ok(value)
}

pub fn write_message(writer: &mut impl Write, message: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(message)?;
    write!(writer, "Content-Length: {}\r\n\r\n", bytes.len())?;
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

pub enum Event {
    Ready {
        capabilities: Value,
        encoding: Encoding,
    },
    Reply {
        id: u64,
        result: Value,
        error: Option<String>,
    },
    Notification {
        method: String,
        params: Value,
    },
    ServerRequest {
        id: Value,
        method: String,
        params: Value,
    },
    Stopped(String),
}

enum Input {
    Send(Value),
    Saved(String, Option<Rope>),
    Document(std::sync::Arc<std::sync::Mutex<Option<DocumentUpdate>>>),
    Request(u64, Value),
    Cancel(u64),
    Wire(Result<Value, String>),
    Stop,
    Overloaded,
}

const QUEUE_DEPTH: usize = 256;
const QUEUE_BYTES: usize = 32 * 1024 * 1024;
const SHUTDOWN_ACK_TIMEOUT: Duration = Duration::from_secs(2);
// The extracted ESLint server delays process.exit by one second to flush its final notification.
const SHUTDOWN_EXIT_TIMEOUT: Duration = Duration::from_millis(1500);

struct DocumentUpdate {
    uri: String,
    language: String,
    version: u64,
    text: Rope,
    open: bool,
    changes: Option<(u64, Vec<crate::buffer::TextChange>)>,
    text_capacity: usize,
    change_capacity: usize,
}

impl Input {
    fn queued_bytes(&self) -> usize {
        match self {
            Self::Send(value) | Self::Request(_, value) => value_volume(value),
            Self::Saved(uri, text) => uri.len() + text.as_ref().map_or(0, Rope::len_bytes),
            Self::Document(slot) => slot.lock().unwrap().as_ref().map_or(0, |update| {
                update.text_capacity
                    + update.change_capacity
                    + update.uri.len()
                    + update.language.len()
            }),
            _ => 0,
        }
    }
}

type DocumentSlot = std::sync::Arc<std::sync::Mutex<Option<DocumentUpdate>>>;
type DocumentSlots =
    std::sync::Mutex<BTreeMap<String, std::sync::Weak<std::sync::Mutex<Option<DocumentUpdate>>>>>;

/// Nonblocking UI-facing handle to one external server and its transport workers.
/// Construction starts asynchronous initialization; wait for `Event::Ready` before
/// capability-dependent requests. Shutdown is requested without joining the UI thread.
pub struct Client {
    tx: crate::queue::Sender<Input>,
    pub events: crate::queue::Receiver<Event>,
    pub input_metrics: crate::queue::Metrics,
    pub event_metrics: crate::queue::Metrics,
    pub stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stopping: std::sync::Arc<std::sync::atomic::AtomicBool>,
    process: SharedProcess,
    documents: DocumentSlots,
    stderr: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>,
}

type SharedLog = std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<u8>>>;
type SharedProcess = std::sync::Arc<std::sync::Mutex<Option<OwnedProcess>>>;

struct Events(crate::queue::Sender<Event>);

impl Events {
    fn send(&self, event: Event) -> Result<(), Box<mpsc::SendError<Event>>> {
        let bytes = match &event {
            Event::Reply { result, error, .. } => {
                value_volume(result) + error.as_ref().map_or(0, String::len)
            }
            Event::Notification { method, params } => method.len() + value_volume(params),
            Event::ServerRequest { id, method, params } => {
                value_volume(id) + method.len() + value_volume(params)
            }
            Event::Ready { capabilities, .. } => value_volume(capabilities),
            Event::Stopped(reason) => reason.len(),
        };
        let result = self.0.send_sized(event, bytes);
        crate::background::wake();
        result.map_err(Box::new)
    }
}

impl Client {
    pub fn start(config: ServerConfig, root: PathBuf, timeout: Duration) -> Self {
        Self::start_checked(config, root, timeout, || Ok(()))
    }

    pub(crate) fn start_checked(
        config: ServerConfig,
        root: PathBuf,
        timeout: Duration,
        authorize: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Self {
        let (tx, rx) = crate::queue::bounded(QUEUE_DEPTH, QUEUE_BYTES, Some(|| Input::Overloaded));
        let (events_tx, events) = crate::queue::bounded(QUEUE_DEPTH, QUEUE_BYTES, None);
        let input_metrics = tx.metrics();
        let event_metrics = events_tx.metrics();
        let wire = tx.clone();
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = stopped.clone();
        let stopping = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_requested = stopping.clone();
        let process = SharedProcess::default();
        let worker_process = process.clone();
        let stderr = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let worker_stderr = stderr.clone();
        thread::spawn(move || {
            if let Err(e) = serve(
                (config, root),
                timeout,
                rx,
                wire,
                Events(events_tx.clone()),
                (worker_process, worker_stderr),
                move || {
                    authorize()?;
                    if stop_requested.load(std::sync::atomic::Ordering::Acquire) {
                        bail!("Language server startup cancelled");
                    }
                    Ok(())
                },
            ) {
                let _ = events_tx.send_terminal(Event::Stopped(format!("{e:#}")));
            }

            done.store(true, std::sync::atomic::Ordering::Release);
            crate::background::wake();
        });
        Self {
            tx,
            events,
            input_metrics,
            event_metrics,
            stopped,
            stopping,
            process,
            documents: Default::default(),
            stderr,
        }
    }

    pub fn stderr(&self) -> String {
        let bytes: Vec<_> = self.stderr.lock().unwrap().iter().copied().collect();
        String::from_utf8_lossy(&bytes)
            .chars()
            .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
            .collect()
    }

    pub fn saved(&self, uri: String, text: Option<Rope>) {
        self.seal_documents();
        let bytes = uri.len() + text.as_ref().map_or(0, |t| t.len_bytes());
        let _ = self.tx.send_sized(Input::Saved(uri, text), bytes);
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.seal_documents();
        self.send_json(json!({"jsonrpc":"2.0","method":method,"params":params}));
    }

    pub fn document(&self, uri: String, language: String, version: u64, text: Rope, open: bool) {
        self.document_changes(uri, language, version, text, open, None);
    }

    pub fn document_changes(
        &self,
        uri: String,
        language: String,
        version: u64,
        text: Rope,
        open: bool,
        changes: Option<(u64, Vec<crate::buffer::TextChange>)>,
    ) {
        let mut slots = self.documents.lock().unwrap();

        // Reuse a queued edit only within its admitted byte budget. An open is a barrier.
        if let Some(slot) = slots.get(&uri).and_then(std::sync::Weak::upgrade)
            && let Some(previous) = slot.lock().unwrap().as_mut()
            && !previous.open
            && !open
            && text.len_bytes() <= previous.text_capacity
        {
            if version <= previous.version {
                return;
            }

            previous.changes = match (previous.changes.take(), changes) {
                (Some((base, mut edits)), Some((from, next))) if from == previous.version => {
                    edits.extend(next);

                    if edits.len() <= 256
                        && edits.iter().map(|e| e.text.len()).sum::<usize>()
                            <= previous.change_capacity
                    {
                        Some((base, edits))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            previous.version = version;
            previous.text = text;
            return;
        }

        slots.retain(|_, slot| slot.strong_count() > 0);
        let text_capacity = text.len_bytes().max(4096).next_power_of_two();
        let change_capacity = changes
            .as_ref()
            .map_or(0, |(_, edits)| {
                edits.iter().map(|edit| edit.text.len()).sum::<usize>()
            })
            .max(4096)
            .next_power_of_two();
        let slot: DocumentSlot = std::sync::Arc::new(std::sync::Mutex::new(Some(DocumentUpdate {
            uri: uri.clone(),
            language,
            version,
            text,
            open,
            changes,
            text_capacity,
            change_capacity,
        })));
        slots.insert(uri, std::sync::Arc::downgrade(&slot));
        let input = Input::Document(slot);
        let bytes = input.queued_bytes();
        let _ = self.tx.send_sized(input, bytes);
    }

    // Requests/notifications are ordering barriers: edits after one must never be
    // folded into a document update queued before it.
    fn seal_documents(&self) {
        self.documents.lock().unwrap().clear();
    }

    pub fn request(&self, id: u64, method: &str, params: Value) {
        self.seal_documents();
        let bytes = value_volume(&params) + method.len() + 64;
        let _ = self.tx.send_sized(
            Input::Request(
                id,
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            ),
            bytes,
        );
    }

    pub fn cancel(&self, id: u64) {
        self.seal_documents();
        let _ = self.tx.send(Input::Cancel(id));
    }

    pub fn respond(&self, id: Value, result: Value) {
        self.seal_documents();
        self.send_json(json!({"jsonrpc":"2.0","id":id,"result":result}));
    }

    pub fn respond_error(&self, id: Value, code: i64, message: &str) {
        self.seal_documents();
        self.send_json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}));
    }

    fn send_json(&self, value: Value) {
        let bytes = value_volume(&value);
        let _ = self.tx.send_sized(Input::Send(value), bytes);
    }

    pub fn shutdown(&self) {
        if self
            .stopping
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        self.seal_documents();
        let _ = self.tx.send(Input::Stop);

        if !self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            let process = self.process.clone();
            let stopped = self.stopped.clone();
            thread::spawn(move || {
                thread::sleep(
                    SHUTDOWN_ACK_TIMEOUT + SHUTDOWN_EXIT_TIMEOUT + Duration::from_millis(100),
                );

                if !stopped.load(std::sync::atomic::Ordering::Acquire)
                    && let Some(child) = process.lock().unwrap().as_mut()
                {
                    let _ = child.terminate();
                }
            });
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Process(SharedProcess);

impl Process {
    fn exited(&self) -> std::io::Result<bool> {
        self.0.lock().unwrap().as_ref().unwrap().exited()
    }

    fn finish(&self) -> std::io::Result<std::process::ExitStatus> {
        let process = self.0.lock().unwrap().take().unwrap();
        process.finish()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Drop the owner outside the mutex so the deadline watchdog can retire.
        let process = self.0.lock().unwrap().take();
        drop(process);
    }
}

fn initialize_request(root: &std::path::Path, root_uri: &str, config: &ServerConfig) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {
            "processId": std::process::id(),
            "clientInfo": {"name": "Filavim", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": root_uri,
            "workspaceFolders": [{
                "uri": root_uri,
                "name": root.file_name().unwrap_or_default().to_string_lossy()
            }],
            "capabilities": {
                "general": {
                    "positionEncodings": ["utf-16", "utf-8", "utf-32"]
                },
                "workspace": {
                    "configuration": true,
                    "diagnostics": {"refreshSupport": true},
                    "applyEdit": true,
                    "fileOperations": {
                        "dynamicRegistration": false,
                        "didCreate": true,
                        "didRename": true,
                        "didDelete": true
                    },
                    "workspaceEdit": {
                        "documentChanges": true,
                        "resourceOperations": ["create", "rename", "delete"],
                        "failureHandling": "abort",
                        "changeAnnotationSupport": {
                            "groupsOnLabel": false
                        }
                    }
                },
                "textDocument": {
                    "completion": {
                        "contextSupport": true,
                        "completionList": {
                            "itemDefaults": ["commitCharacters", "editRange", "insertTextFormat", "data"]
                        },
                        "completionItem": {
                            "snippetSupport": true,
                            "commitCharactersSupport": true,
                            "preselectSupport": true,
                            "insertReplaceSupport": true,
                            "documentationFormat": ["markdown", "plaintext"],
                            "resolveSupport": {
                                "properties": ["detail", "documentation", "additionalTextEdits"]
                            }
                        }
                    },
                    "signatureHelp": {
                        "contextSupport": true,
                        "signatureInformation": {
                            "documentationFormat": ["markdown", "plaintext"],
                            "activeParameterSupport": true,
                            "parameterInformation": {
                                "labelOffsetSupport": true
                            }
                        }
                    },
                    "hover": {
                        "contentFormat": ["markdown", "plaintext"]
                    },
                    "diagnostic": {"dynamicRegistration": false, "relatedDocumentSupport": false},
                    "publishDiagnostics": {
                        "versionSupport": true
                    },
                    "codeAction": {
                        "dataSupport": true,
                        "resolveSupport": {
                            "properties": ["edit", "command"]
                        },
                        "codeActionLiteralSupport": {
                            "codeActionKind": {
                                "valueSet": ["quickfix", "refactor", "source.organizeImports"]
                            }
                        }
                    }
                }
            },
            "initializationOptions": config.initialization_options
        }
    })
}

/// Give the server time to acknowledge shutdown and exit before Process drops the child.
fn shutdown_server(
    writer: &mut impl Write,
    rx: &crate::queue::Receiver<Input>,
    child: &Process,
    settings: &Value,
) -> Result<()> {
    // Keep this outside the numeric request sequence and within the LSP ID
    // type. Servers such as rust-analyzer reject numbers wider than i32.
    const SHUTDOWN_ID: &str = "filavim/shutdown";
    write_message(
        writer,
        &json!({"jsonrpc":"2.0","id":SHUTDOWN_ID,"method":"shutdown","params":null}),
    )?;
    let until = Instant::now() + SHUTDOWN_ACK_TIMEOUT;

    let acknowledged = loop {
        if Instant::now() >= until {
            break false;
        }
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Input::Wire(Ok(v))) if v["id"].as_str() == Some(SHUTDOWN_ID) => {
                // LuaLS acknowledges with true. Still require a successful reply and leader exit.
                break v
                    .get("result")
                    .is_some_and(|result| result.is_null() || result == true);
            }
            Ok(Input::Wire(Ok(v))) if v["method"].is_string() && !v["id"].is_null() => {
                // Some servers request workspace settings as startup work
                // finishes, while the probe is already asking them to stop.
                let id = &v["id"];
                let reply = if let Some(result) = automatic_server_reply(&v, settings) {
                    json!({"jsonrpc":"2.0","id":id,"result":result})
                } else {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32800,"message":"Client is shutting down"}})
                };
                write_message(writer, &reply)?;
            }
            Ok(Input::Wire(Err(_))) => break false,
            _ => {}
        }
    };

    write_message(writer, &json!({"jsonrpc":"2.0","method":"exit"}))?;
    let until = Instant::now() + SHUTDOWN_EXIT_TIMEOUT;

    while Instant::now() < until {
        if child.exited()? {
            anyhow::ensure!(acknowledged, "Language server did not acknowledge shutdown");
            return Ok(());
        }

        thread::sleep(Duration::from_millis(10));
    }

    bail!("Language server did not exit after shutdown")
}

fn automatic_server_reply(request: &Value, settings: &Value) -> Option<Value> {
    match request["method"].as_str()? {
        "workspace/configuration" => Some(configuration_values(settings, &request["params"])),
        "window/workDoneProgress/create" => Some(Value::Null),
        _ => None,
    }
}

fn serve(
    (config, root): (ServerConfig, PathBuf),
    timeout: Duration,
    rx: crate::queue::Receiver<Input>,
    wire: crate::queue::Sender<Input>,
    events: Events,
    (process, log): (SharedProcess, SharedLog),
    authorize: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let executable = crate::setup::executable(&config.command)
        .with_context(|| format!("{} is missing; open :LspManager", config.command))?;
    let _leases = crate::lsp_manager::generation_leases(&executable, &config.args)?;
    let mut command = Command::new(executable);
    command
        .args(&config.args)
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    authorize()?;
    let mut spawned = OwnedProcess::spawn(&mut command)?;
    let stdin = spawned.child_mut().stdin.take().unwrap();
    let stdout = spawned.child_mut().stdout.take().unwrap();
    let mut stderr = spawned.child_mut().stderr.take().unwrap();
    let exit = wire.clone();
    spawned.watch_exit(move |result| {
        let reason = match result {
            Ok(()) => "Language server process exited".into(),
            Err(error) => format!("Cannot observe language server exit: {error}"),
        };
        let _ = exit.send(Input::Wire(Err(reason)));
    })?;
    *process.lock().unwrap() = Some(spawned);
    let stdin = DeadlineWriter {
        inner: stdin,
        process: process.clone(),
        timeout,
    };
    let child = Process(process);
    thread::spawn(move || {
        use std::io::Read;
        let mut chunk = [0; 4096];

        while let Ok(n) = stderr.read(&mut chunk) {
            if n == 0 {
                break;
            }

            let mut log = log.lock().unwrap();
            let remove = (log.len() + n).saturating_sub(32 * 1024);
            log.drain(..remove);
            log.extend(&chunk[..n]);
        }
    });
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);

        loop {
            #[cfg(feature = "perf")]
            crate::perf::trace("lsp_read_started", String::new());
            let result = read_message(&mut reader).map_err(|e| e.to_string());
            #[cfg(feature = "perf")]
            crate::perf::trace(
                "lsp_parsed",
                result
                    .as_ref()
                    .map(|v| v["id"].to_string())
                    .unwrap_or_default(),
            );
            let bytes = result.as_ref().map_or(0, value_volume);
            let stop = result.is_err();
            if wire.send_sized(Input::Wire(result), bytes).is_err() || stop {
                break;
            }
        }
    });
    let result = serve_protocol(config, root, timeout, rx, events, stdin, &child);
    let status = child
        .finish()
        .context("Language server process cleanup failed")?;
    if result? {
        anyhow::ensure!(status.success(), "Language server exited with {status}");
    }
    Ok(())
}

fn serve_protocol(
    config: ServerConfig,
    root: PathBuf,
    timeout: Duration,
    rx: crate::queue::Receiver<Input>,
    events: Events,
    mut stdin: DeadlineWriter,
    child: &Process,
) -> Result<bool> {
    let root_uri = uri(&root)?;
    write_message(&mut stdin, &initialize_request(&root, &root_uri, &config))?;
    let mut initialized = false;
    let mut sync = DocumentSync::default();
    let init_deadline = Instant::now() + timeout;
    let mut queued = Vec::new();
    let mut queued_bytes = 0usize;
    let mut pending = BTreeMap::new();

    loop {
        anyhow::ensure!(
            !rx.overflowed() && !events.0.overflowed(),
            "Language server transport overloaded"
        );
        let now = Instant::now();
        let wait = if initialized {
            pending
                .values()
                .min()
                .map_or(Duration::from_secs(3600), |deadline: &Instant| {
                    deadline.saturating_duration_since(now)
                })
        } else {
            init_deadline.saturating_duration_since(now)
        };

        let input = match rx.recv_timeout(wait) {
            Ok(i) => Some(i),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => Some(Input::Stop),
        };
        anyhow::ensure!(!rx.overflowed(), "Language server input queue overloaded");
        if !initialized && Instant::now() > init_deadline {
            bail!("Language server initialization timed out")
        }
        if !initialized
            && let Some(
                input @ (Input::Send(_)
                | Input::Saved(..)
                | Input::Document(_)
                | Input::Request(..)
                | Input::Cancel(_)),
            ) = input
        {
            queued_bytes = queued_bytes.saturating_add(input.queued_bytes());
            anyhow::ensure!(
                queued.len() < QUEUE_DEPTH && queued_bytes <= QUEUE_BYTES,
                "Language server initialization backlog exceeded its limit"
            );
            queued.push(input);
            continue;
        }

        match input {
            Some(Input::Overloaded) => bail!("Language server input queue overloaded"),
            Some(Input::Stop) => {
                if initialized {
                    shutdown_server(&mut stdin, &rx, child, &config.settings)?;
                }
                return Ok(initialized);
            }
            Some(Input::Send(v)) => sync.send(&mut stdin, &v)?,
            Some(Input::Saved(uri, text)) => {
                sync.send(&mut stdin, &saved_notification(uri, text))?
            }
            Some(Input::Document(slot)) => {
                let update = { slot.lock().unwrap().take() };
                if let Some(update) = update {
                    write_document(&mut stdin, update, &mut sync)?;
                }
            }
            Some(Input::Request(id, v)) => {
                anyhow::ensure!(
                    pending.len() < QUEUE_DEPTH,
                    "Too many outstanding language server requests"
                );
                pending.insert(id, Instant::now() + timeout);
                write_message(&mut stdin, &v)?;
                #[cfg(feature = "perf")]
                crate::perf::trace("lsp_request_written", id.to_string());
            }
            Some(Input::Cancel(id)) => {
                pending.remove(&id);
                write_message(
                    &mut stdin,
                    &json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":id}}),
                )?;
            }
            Some(Input::Wire(Err(e))) => bail!("{e}"),
            Some(Input::Wire(Ok(v))) => {
                if let Some(method) = v["method"].as_str() {
                    if let Some(id) = v.get("id") {
                        // Capability changes must reach the editor before it
                        // acknowledges them; an ACK alone leaves completion disabled.
                        if let Some(result) = automatic_server_reply(&v, &config.settings) {
                            write_message(
                                &mut stdin,
                                &json!({"jsonrpc":"2.0","id":id,"result":result}),
                            )?;
                        } else {
                            let _ = events.send(Event::ServerRequest {
                                id: id.clone(),
                                method: method.into(),
                                params: v["params"].clone(),
                            });
                        }
                    } else {
                        let _ = events.send(Event::Notification {
                            method: method.into(),
                            params: v["params"].clone(),
                        });
                    }
                } else if v["id"].as_u64() == Some(0) && !initialized {
                    if let Some(error) = v.get("error") {
                        bail!("Initialize failed: {error}")
                    }
                    let capabilities = v["result"]["capabilities"].clone();
                    let encoding = match capabilities["positionEncoding"].as_str() {
                        Some("utf-8") => Encoding::Utf8,
                        Some("utf-32") => Encoding::Utf32,
                        _ => Encoding::Utf16,
                    };
                    sync.encoding = encoding;
                    sync.incremental = capabilities["textDocumentSync"] == 2
                        || capabilities["textDocumentSync"]["change"] == 2;
                    write_message(
                        &mut stdin,
                        &json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
                    )?;
                    initialized = true;
                    let _ = events.send(Event::Ready {
                        capabilities,
                        encoding,
                    });

                    for input in queued.drain(..) {
                        match input {
                            Input::Send(v) => sync.send(&mut stdin, &v)?,
                            Input::Saved(uri, text) => {
                                sync.send(&mut stdin, &saved_notification(uri, text))?
                            }
                            Input::Document(slot) => {
                                let update = { slot.lock().unwrap().take() };
                                if let Some(update) = update {
                                    write_document(&mut stdin, update, &mut sync)?;
                                }
                            }
                            Input::Request(id, v) => {
                                pending.insert(id, Instant::now() + timeout);
                                write_message(&mut stdin, &v)?;
                            }
                            Input::Cancel(id) => {
                                pending.remove(&id);
                                write_message(
                                    &mut stdin,
                                    &json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":id}}),
                                )?;
                            }
                            _ => {}
                        }
                    }
                } else if let Some(id) = v["id"].as_u64()
                    && pending.remove(&id).is_some()
                {
                    let _ = events.send(Event::Reply {
                        id,
                        result: v["result"].clone(),
                        error: v.get("error").map(ToString::to_string),
                    });
                }
            }
            None => {}
        }

        let expired = pending
            .iter()
            .filter(|(_, d)| **d <= Instant::now())
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();

        for id in expired {
            pending.remove(&id);
            write_message(
                &mut stdin,
                &json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":id}}),
            )?;
            let _ = events.send(Event::Reply {
                id,
                result: Value::Null,
                error: Some("Request timed out".into()),
            });
        }
    }
}

#[derive(Default)]
struct DocumentSync {
    encoding: Encoding,
    incremental: bool,
    documents: BTreeMap<String, Snapshot>,
}

impl DocumentSync {
    fn send(&mut self, writer: &mut impl Write, value: &Value) -> Result<()> {
        if value["method"] == "textDocument/didClose"
            && let Some(uri) = value["params"]["textDocument"]["uri"].as_str()
        {
            self.documents.remove(uri);
        }

        write_message(writer, value)
    }
}

fn saved_notification(uri: String, text: Option<Rope>) -> Value {
    let mut params = json!({"textDocument":{"uri":uri}});
    if let Some(text) = text {
        params["text"] = Value::String(text.to_string());
    }
    json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":params})
}

fn write_document(
    writer: &mut impl Write,
    update: DocumentUpdate,
    sync: &mut DocumentSync,
) -> Result<()> {
    let DocumentUpdate {
        uri,
        language,
        version,
        text,
        open,
        changes,
        ..
    } = update;

    if !open
        && sync
            .documents
            .get(&uri)
            .is_some_and(|sent| sent.revision >= version)
    {
        return Ok(());
    }

    #[cfg(feature = "perf")]
    crate::perf::trace("lsp_sync_serializing", format!("{uri}@{version}"));
    let (method, params) = if open {
        (
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri,"languageId":language,"version":version,"text":text.to_string()}}),
        )
    } else {
        let incremental = changes.filter(|(base, edits)| {
            sync.incremental
                && sync
                    .documents
                    .get(&uri)
                    .is_some_and(|sent| sent.revision == *base)
                && edits.last().is_some_and(|e| e.revision == version)
        });
        let content = if let Some((_, edits)) = incremental {
            let encoding = match sync.encoding {
                Encoding::Utf8 => 0,
                Encoding::Utf16 => 1,
                Encoding::Utf32 => 2,
            };
            edits
                .into_iter()
                .map(|e| json!({"range":e.ranges[encoding],"text":e.text.as_ref()}))
                .collect::<Vec<_>>()
        } else {
            let mut change = json!({"text":text.to_string()});

            if sync.incremental
                && let Some(sent) = sync.documents.get(&uri)
            {
                change["range"] = json!(selection_range(
                    &sent.text,
                    0..sent.text.len_chars(),
                    sync.encoding
                ));
            }

            vec![change]
        };

        (
            "textDocument/didChange",
            json!({"textDocument":{"uri":uri,"version":version},"contentChanges":content}),
        )
    };

    write_message(
        writer,
        &json!({"jsonrpc":"2.0","method":method,"params":params}),
    )?;
    #[cfg(feature = "perf")]
    crate::perf::trace("lsp_sync_written", format!("{uri}@{version}"));
    sync.documents.insert(
        uri,
        Snapshot {
            revision: version,
            text,
        },
    );

    Ok(())
}

#[derive(Clone)]
pub struct Snapshot {
    pub text: Rope,
    pub revision: u64,
}

pub struct PlannedDocument {
    pub path: PathBuf,
    pub disk_state: Option<crate::files::DiskState>,
    pub before: Rope,
    pub revision: Option<u64>,
    pub edits: Vec<(std::ops::Range<usize>, String)>,
}

pub(crate) fn validate_workspace_edit(edit: &Value) -> Result<()> {
    anyhow::ensure!(edit.is_object(), "WorkspaceEdit must be an object");
    anyhow::ensure!(
        edit.get("changes").is_none() || edit.get("documentChanges").is_none(),
        "WorkspaceEdit must use changes or documentChanges, not both"
    );
    anyhow::ensure!(
        edit.get("changes").is_none_or(Value::is_object)
            && edit.get("documentChanges").is_none_or(Value::is_array)
            && edit.get("changeAnnotations").is_none_or(Value::is_object),
        "Invalid WorkspaceEdit changes, documentChanges, or changeAnnotations"
    );

    Ok(())
}

fn unannotated_text_edits(items: &Value, annotations: &Value) -> Result<Vec<TextEdit>> {
    let mut confirmations = Vec::new();
    for item in items.as_array().context("Missing text edits")? {
        workspace::annotation(item, annotations, &mut confirmations)?;
    }
    anyhow::ensure!(
        confirmations.is_empty(),
        "Workspace edit requires explicit annotation approval; no edits applied"
    );

    Ok(serde_json::from_value(items.clone())?)
}

/// Validate a workspace edit and produce descending scalar-range edits per file.
/// Uses supplied open-document snapshots, reading unopened files synchronously;
/// run off-thread. Rejects resource operations and ambiguous/stale edits without
/// mutating documents. Revalidate the plan against live editors before application.
pub fn plan_edit(
    edit: &Value,
    snapshots: &BTreeMap<String, Snapshot>,
    encoding: Encoding,
) -> Result<Vec<PlannedDocument>> {
    validate_workspace_edit(edit)?;

    if let Some(changes) = edit["documentChanges"].as_array() {
        // Each TextDocumentEdit is evaluated against the result of earlier edits.
        // Collapse only after evaluating the protocol-defined sequence.
        let mut working: BTreeMap<String, (PlannedDocument, Rope)> = BTreeMap::new();

        for change in changes {
            anyhow::ensure!(
                change.get("kind").is_none(),
                "File create/rename/delete edits require resource-operation approval; no edits applied"
            );
            let uri = change["textDocument"]["uri"]
                .as_str()
                .context("Missing document URI")?;
            let target = path(uri)?;
            let key = path_key(&target);
            let (document, text) = match working.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let document = snapshot_for_edit(target, snapshots.get(entry.key()))?;
                    let text = document.before.clone();
                    entry.insert((document, text))
                }
            };

            if !change["textDocument"]["version"].is_null() {
                let version = change["textDocument"]["version"]
                    .as_u64()
                    .context("Invalid document version")?;
                anyhow::ensure!(
                    document.revision == Some(version),
                    "Stale or unopened document version"
                );
            }

            let edits = unannotated_text_edits(&change["edits"], &edit["changeAnnotations"])?;
            for (range, replacement) in ranges(text, &edits, encoding)? {
                text.remove(range.clone());
                text.insert(range.start, &replacement);
            }
        }

        return Ok(working
            .into_values()
            .map(|(mut document, text)| {
                if text != document.before {
                    document
                        .edits
                        .push((0..document.before.len_chars(), text.to_string()));
                }

                document
            })
            .collect());
    }

    // Decode all changes before opening any files so malformed edits fail first.
    let mut groups = BTreeMap::new();

    if let Some(changes) = edit["changes"].as_object() {
        for (uri, edits) in changes {
            groups.insert(
                uri,
                unannotated_text_edits(edits, &edit["changeAnnotations"])?,
            );
        }
    }

    let mut plan = Vec::new();

    for (uri, edits) in groups {
        let path = path(uri)?;
        let snapshot = snapshots.get(&path_key(&path));
        let mut document = snapshot_for_edit(path, snapshot)?;
        document.edits = ranges(&document.before, &edits, encoding)?;
        plan.push(document);
    }

    Ok(plan)
}

fn snapshot_for_edit(path: PathBuf, open: Option<&Snapshot>) -> Result<PlannedDocument> {
    let (before, revision, disk_state) = if let Some(snapshot) = open {
        (snapshot.text.clone(), Some(snapshot.revision), None)
    } else {
        let (text, baseline) = crate::files::open_tracked(&path)?;
        anyhow::ensure!(
            baseline != crate::files::DiskState::Missing,
            "Workspace edit target does not exist"
        );
        (text, None, Some(baseline))
    };

    Ok(PlannedDocument {
        path,
        before,
        revision,
        disk_state,
        edits: Vec::new(),
    })
}

/// Return requested configuration sections in order. Unknown sections are null.
pub fn configuration_values(settings: &Value, params: &Value) -> Value {
    Value::Array(
        params["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(
                |item| match item["section"].as_str().filter(|s| !s.is_empty()) {
                    None => settings.clone(),
                    Some(section) => {
                        if let Some(value) = settings.get(section) {
                            return value.clone();
                        }

                        section
                            .split('.')
                            .try_fold(settings, |value, key| value.get(key))
                            .cloned()
                            .unwrap_or(Value::Null)
                    }
                },
            )
            .collect(),
    )
}

#[cfg(test)]
mod performance_tests {
    use super::*;
    use crate::buffer::Buffer;

    fn update(buffer: &Buffer, base: u64) -> DocumentUpdate {
        DocumentUpdate {
            uri: "file:///test.rs".into(),
            language: "rust".into(),
            version: buffer.revision,
            text: buffer.text.clone(),
            open: false,
            changes: buffer.changes_since(base).map(|e| (base, e)),
            text_capacity: 4096,
            change_capacity: 4096,
        }
    }

    #[test]
    fn incremental_changes_roundtrip_unicode_multiline_and_undo() {
        for encoding in [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32] {
            let mut b = Buffer::new(Rope::from_str("a😀é\r\nnext"), None);
            let original = b.text.clone();
            b.replace(2..3, "日本\n");
            b.replace(1..2, "🦀");
            let mut sync = DocumentSync {
                incremental: true,
                encoding,
                documents: BTreeMap::from([(
                    "file:///test.rs".into(),
                    Snapshot {
                        revision: 0,
                        text: original.clone(),
                    },
                )]),
            };
            let mut wire = Vec::new();
            write_document(&mut wire, update(&b, 0), &mut sync).unwrap();
            let message = read_message(&mut std::io::Cursor::new(wire)).unwrap();
            let changes = message["params"]["contentChanges"].as_array().unwrap();
            assert_eq!(changes.len(), 2);
            let mut replay = original;

            for change in changes {
                let range: lsp_types::Range =
                    serde_json::from_value(change["range"].clone()).unwrap();
                let a = offset(&replay, range.start, encoding).unwrap();
                let z = offset(&replay, range.end, encoding).unwrap();
                replay.remove(a..z);
                replay.insert(a, change["text"].as_str().unwrap());
            }

            assert_eq!(replay, b.text);
            let revision = b.revision;
            assert!(b.undo());
            assert!(b.changes_since(revision).is_none());
            let mut wire = Vec::new();
            write_document(&mut wire, update(&b, revision), &mut sync).unwrap();
            let message = read_message(&mut std::io::Cursor::new(wire)).unwrap();
            assert_eq!(
                message["params"]["contentChanges"][0]["text"],
                b.text.to_string()
            );
        }
    }

    #[test]
    fn coalescing_preserves_request_barriers() {
        let (tx, rx) = crate::queue::channel();
        let (_, events) = crate::queue::channel();
        let client = Client {
            input_metrics: tx.metrics(),
            event_metrics: Default::default(),
            tx,
            events,
            stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            stopping: Default::default(),
            process: Default::default(),
            stderr: Default::default(),
            documents: Default::default(),
        };
        let mut b = Buffer::default();
        b.insert("a");
        client.document_changes(
            "file:///test.rs".into(),
            "rust".into(),
            1,
            b.text.clone(),
            false,
            Some((0, b.changes_since(0).unwrap())),
        );
        b.insert("b");
        client.document_changes(
            "file:///test.rs".into(),
            "rust".into(),
            2,
            b.text.clone(),
            false,
            Some((1, b.changes_since(1).unwrap())),
        );
        client.request(9, "completion", json!({}));
        b.insert("c");
        client.document_changes(
            "file:///test.rs".into(),
            "rust".into(),
            3,
            b.text.clone(),
            false,
            Some((2, b.changes_since(2).unwrap())),
        );
        let Input::Document(slot) = rx.try_recv().unwrap() else {
            panic!()
        };

        let first = slot.lock().unwrap().take().unwrap();
        assert_eq!(first.version, 2);
        assert_eq!(first.text, "ab");
        assert_eq!(first.changes.unwrap().1.len(), 2);
        assert!(matches!(rx.try_recv(), Ok(Input::Request(9, _))));
        let Input::Document(slot) = rx.try_recv().unwrap() else {
            panic!()
        };

        assert_eq!(slot.lock().unwrap().take().unwrap().text, "abc");
    }

    #[test]
    #[ignore = "release microbenchmark: cargo test --release sync_payload_benchmark -- --ignored --nocapture"]
    fn sync_payload_benchmark() {
        let mut buffer = Buffer::new(Rope::from_str(&"x".repeat(1_000_000)), None);
        let before = buffer.text.clone();
        buffer.cursor = 500_000;
        buffer.insert("é");

        for incremental in [false, true] {
            let at = Instant::now();
            let mut bytes = 0;

            for _ in 0..100 {
                let mut sync = DocumentSync {
                    incremental,
                    encoding: Encoding::Utf16,
                    documents: BTreeMap::from([(
                        "file:///test.rs".into(),
                        Snapshot {
                            revision: 0,
                            text: before.clone(),
                        },
                    )]),
                };
                let mut wire = Vec::new();
                write_document(&mut wire, update(&buffer, 0), &mut sync).unwrap();
                bytes = wire.len();
            }

            println!(
                "sync incremental={incremental} bytes={bytes} us/op={:.2}",
                at.elapsed().as_secs_f64() * 1e4
            );

            if incremental {
                assert!(bytes < 400);
            } else {
                assert!(bytes > 1_000_000);
            }
        }
    }
}

pub(crate) fn value_volume(value: &Value) -> usize {
    match value {
        Value::String(s) => s.len(),
        Value::Array(items) => items.iter().map(value_volume).sum::<usize>() + items.len() * 8,
        Value::Object(items) => items
            .iter()
            .map(|(key, value)| key.len() + value_volume(value) + 16)
            .sum(),
        _ => 8,
    }
}

// One lazy watchdog shared by all language servers. It sleeps on a condition
// variable when no write is active; there is no idle polling or UI-thread wait.
type WriteRegistry = std::sync::Arc<(std::sync::Mutex<WriteState>, std::sync::Condvar)>;
type WeakProcess = std::sync::Weak<std::sync::Mutex<Option<OwnedProcess>>>;

#[derive(Default)]
struct WriteState {
    serial: u64,
    active: BTreeMap<u64, (Instant, WeakProcess)>,
}

fn write_registry() -> &'static WriteRegistry {
    static REGISTRY: std::sync::OnceLock<WriteRegistry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| {
        let registry = WriteRegistry::default();
        let worker = registry.clone();
        thread::spawn(move || {
            loop {
                let expired = {
                    let mut state = worker.0.lock().unwrap();

                    loop {
                        let next = state
                            .active
                            .iter()
                            .min_by_key(|(_, (deadline, _))| *deadline)
                            .map(|(id, (at, _))| (*id, *at));

                        match next {
                            None => state = worker.1.wait(state).unwrap(),
                            Some((id, at)) => {
                                if let Some(wait) = at.checked_duration_since(Instant::now()) {
                                    state = worker.1.wait_timeout(state, wait).unwrap().0;
                                } else {
                                    break state.active.remove(&id).unwrap().1;
                                }
                            }
                        }
                    }
                };

                if let Some(process) = expired.upgrade()
                    && let Some(child) = process.lock().unwrap().as_mut()
                {
                    let _ = child.terminate();
                }
            }
        });
        registry
    })
}

struct WriteLease(u64);

impl Drop for WriteLease {
    fn drop(&mut self) {
        let r = write_registry();
        r.0.lock().unwrap().active.remove(&self.0);
        r.1.notify_one();
    }
}

struct DeadlineWriter {
    inner: std::process::ChildStdin,
    process: SharedProcess,
    timeout: Duration,
}

impl DeadlineWriter {
    fn lease(&self) -> WriteLease {
        let r = write_registry();
        let mut state = r.0.lock().unwrap();
        state.serial += 1;
        let id = state.serial;
        state.active.insert(
            id,
            (
                Instant::now() + self.timeout,
                std::sync::Arc::downgrade(&self.process),
            ),
        );
        r.1.notify_one();
        WriteLease(id)
    }
}

impl Write for DeadlineWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let _lease = self.lease();
        self.inner.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _lease = self.lease();
        self.inner.flush()
    }
}

#[cfg(test)]
mod configuration_tests {
    use super::*;

    #[test]
    fn same_position_inserts_preserve_order_and_may_precede_one_replacement() {
        let text = Rope::from_str("abc");
        let edit = |start, end, new_text: &str| TextEdit {
            range: Range::new(Position::new(0, start), Position::new(0, end)),
            new_text: new_text.into(),
        };
        let edits = [edit(1, 1, "<"), edit(1, 1, ">"), edit(1, 2, "B")];
        assert_eq!(
            ranges(&text, &edits, Encoding::Utf16).unwrap(),
            [(1..2, "<>B".into())]
        );
        assert!(
            ranges(
                &text,
                &[edits[2].clone(), edits[0].clone()],
                Encoding::Utf16
            )
            .is_err()
        );
        assert!(ranges(&text, &[edit(0, 2, "A"), edit(1, 3, "B")], Encoding::Utf16).is_err());
    }

    #[test]
    fn requested_configuration_sections_preserve_order_and_unknown_sections() {
        let settings = json!({"python":{"analysis":{"typeCheckingMode":"strict"}},"rust-analyzer":{"check":{"command":"clippy"}}});
        let values = configuration_values(
            &settings,
            &json!({"items":[{"section":"python.analysis"},{"section":"unknown"},{"section":"rust-analyzer"},{}]}),
        );
        assert_eq!(
            values,
            json!([{"typeCheckingMode":"strict"},null,{"check":{"command":"clippy"}},settings])
        );
    }
}
