//! Decode bounded LSP payloads on the keyed worker. Publication and freshness checks run on the editor thread.
use super::analysis::DiagnosticPublication;
use super::{Choice, Diagnostic, Kind, Row, requests::Pending};
use crate::{
    background::{self, KeyedWorker},
    lsp::{self, Encoding},
};
use serde_json::{Value, json};

const MAX_DIAGNOSTICS_PER_RESPONSE: usize = 50_000;
const MAX_ITEMS_PER_COMPLETION_RESPONSE: usize = 20_000;

pub(super) enum Job {
    Diagnostics {
        publication: DiagnosticPublication,
        value: Value,
    },
    Reply {
        pending: Pending,
        value: Value,
    },
}

pub(super) enum Prepared {
    Diagnostics {
        publication: DiagnosticPublication,
        items: Vec<Diagnostic>,
        truncated: bool,
    },
    Panel(Pending, Vec<Row>),
}

/// A single lazy worker coalesces decoding jobs by key and drops retired payloads
/// off the editor thread. Polling an idle editor never starts it.
#[derive(Default)]
pub(super) struct ResponseWorker {
    worker: Option<KeyedWorker<String, Job, Prepared>>,
}

impl ResponseWorker {
    fn worker(&mut self) -> &mut KeyedWorker<String, Job, Prepared> {
        self.worker.get_or_insert_with(|| KeyedWorker::new(prepare))
    }

    pub(super) fn submit(&mut self, key: String, job: Job) {
        self.worker().submit(key, job);
    }

    pub(super) fn retire<T: Send + 'static>(&mut self, value: T) {
        self.worker().retire(value);
    }

    pub(super) fn take_ready(&mut self) -> Vec<Prepared> {
        const MAX_PREPARED_RESULTS_PER_POLL: usize = 16;
        let mut ready = Vec::new();
        if let Some(worker) = &mut self.worker {
            for _ in 0..MAX_PREPARED_RESULTS_PER_POLL {
                let Some(result) = worker.poll() else { break };
                ready.push(result);
            }
        }
        ready
    }

    pub(super) fn cancel_all(&mut self) {
        if let Some(worker) = &mut self.worker {
            worker.cancel_all();
        }
    }
}

pub(super) fn clean(s: &str, limit: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .take(limit)
        .collect()
}

fn documentation(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return clean(s, 8192);
    }
    if let Some(a) = v.as_array() {
        return a
            .iter()
            .take(32)
            .map(documentation)
            .collect::<Vec<_>>()
            .join("\n");
    }

    clean(v["value"].as_str().unwrap_or(""), 8192)
}

pub(super) fn signature_information(value: &Value) -> (String, Vec<std::ops::Range<usize>>) {
    let mut text = String::new();
    let mut highlights = Vec::new();
    let active = value["activeSignature"].as_u64().unwrap_or(0) as usize;

    for (index, signature) in value["signatures"]
        .as_array()
        .into_iter()
        .flatten()
        .take(20)
        .enumerate()
    {
        if text.len() > 16_384 {
            break;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        let label = signature["label"].as_str().unwrap_or("");
        let shown = clean(label, 2048);
        let start = text.len();
        text.push_str(&shown);

        if index == active && shown == label {
            let parameter = signature["activeParameter"]
                .as_u64()
                .or(value["activeParameter"].as_u64())
                .unwrap_or(0) as usize;
            let parameter = &signature["parameters"][parameter]["label"];
            let byte_at = |wanted: u64| {
                let mut offset = 0u64;

                for (byte, c) in label.char_indices() {
                    if offset == wanted {
                        return Some(byte);
                    }

                    offset += c.len_utf16() as u64;
                }

                (offset == wanted).then_some(label.len())
            };
            let range = if let Some(name) = parameter.as_str() {
                label.find(name).map(|at| at..at + name.len())
            } else {
                parameter[0]
                    .as_u64()
                    .zip(parameter[1].as_u64())
                    .and_then(|(a, b)| byte_at(a).zip(byte_at(b)))
                    .filter(|(a, b)| a <= b)
                    .map(|(a, b)| a..b)
            };
            if let Some(range) = range {
                highlights.push(start + range.start..start + range.end);
            }
        }

        let doc = documentation(&signature["documentation"]);
        if !doc.is_empty() {
            text.push('\n');
            text.push_str(&doc);
        }
    }

    (text, highlights)
}

pub(super) fn completion_row(mut value: Value) -> Row {
    if !value.is_object() {
        return Row {
            label: "Invalid completion response".into(),
            detail: String::new(),
            choice: Choice::Text,
        };
    }

    let label = clean(value["label"].as_str().unwrap_or("").trim(), 256);
    let kind = match value["kind"].as_u64() {
        Some(2) => "Method",
        Some(3) => "Function",
        Some(5) => "Field",
        Some(6) => "Variable",
        Some(7) => "Class",
        Some(8) => "Interface",
        Some(9) => "Module",
        Some(10) => "Property",
        Some(12) => "Value",
        Some(13) => "Enum",
        Some(14) => "Keyword",
        Some(15) => "Snippet",
        Some(21) => "Constant",
        Some(22) => "Struct",
        Some(25) => "Type",
        _ => "Symbol",
    };
    let signature = value["detail"]
        .as_str()
        .or(value["labelDetails"]["description"].as_str())
        .unwrap_or("");
    let detail = format!(
        "{}\n{}",
        clean(signature, 2048),
        documentation(&value["documentation"])
    )
    .trim()
    .to_string();

    if let Some(object) = value.as_object_mut() {
        object.retain(|key, _| {
            matches!(
                key.as_str(),
                "label"
                    | "textEdit"
                    | "insertText"
                    | "insertTextFormat"
                    | "additionalTextEdits"
                    | "data"
                    | "kind"
                    | "filterText"
                    | "sortText"
                    | "preselect"
                    | "commitCharacters"
                    | "filavimProvider"
                    | "filavimCandidate"
                    | "filavimResolved"
            )
        });
    }

    let filter = value["filterText"]
        .as_str()
        .or(value["label"].as_str())
        .unwrap_or("");
    let lower = filter.to_lowercase();
    let initials: String = filter
        .chars()
        .filter(|c| c.is_uppercase())
        .flat_map(char::to_lowercase)
        .collect();
    use std::hash::{Hash, Hasher};
    let mut key = std::collections::hash_map::DefaultHasher::new();
    for field in ["label", "filterText", "sortText", "insertText"] {
        value[field].as_str().hash(&mut key);
    }
    value["textEdit"]["newText"].as_str().hash(&mut key);
    detail.hash(&mut key);
    value["filavimKey"] = Value::String(format!("{:016x}", key.finish()));
    value["filavimFilter"] = Value::String(lower);
    value["filavimInitials"] = Value::String(initials);
    Row {
        label: format!("{label}  · {kind}"),
        detail,
        choice: Choice::Completion(value),
    }
}

fn symbol_rows(value: &Value, encoding: Encoding, rows: &mut Vec<Row>, depth: usize) {
    if depth > 32 {
        return;
    }
    for symbol in value.as_array().into_iter().flatten() {
        if rows.len() >= 200 {
            break;
        }

        let location = &symbol["location"];
        let range = if location["range"].is_object() {
            &location["range"]
        } else {
            symbol.get("selectionRange").unwrap_or(&symbol["range"])
        };

        if let Ok(position) = serde_json::from_value(range["start"].clone()) {
            let choice = location["uri"]
                .as_str()
                .and_then(|u| lsp::path(u).ok())
                .map_or(Choice::Position(position, encoding), |path| {
                    Choice::Location {
                        path,
                        position,
                        encoding,
                    }
                });
            rows.push(Row {
                label: clean(symbol["name"].as_str().unwrap_or("Symbol"), 256),
                detail: clean(
                    symbol["detail"]
                        .as_str()
                        .or(symbol["containerName"].as_str())
                        .unwrap_or(""),
                    512,
                ),
                choice,
            });
        }

        symbol_rows(&symbol["children"], encoding, rows, depth + 1);
    }
}

fn prepare(job: Job, cancel: &background::Cancel) -> Prepared {
    match job {
        Job::Diagnostics {
            publication,
            mut value,
        } => {
            let source = value.as_array_mut();
            let truncated = source
                .as_ref()
                .is_some_and(|items| items.len() > MAX_DIAGNOSTICS_PER_RESPONSE);
            let mut items = Vec::new();
            let mut action_budget = 256 * 1024;

            for (i, v) in source
                .into_iter()
                .flatten()
                .take(MAX_DIAGNOSTICS_PER_RESPONSE)
                .enumerate()
            {
                if i % 64 == 0 && cancel.cancelled() {
                    break;
                }
                if let Ok(range) = serde_json::from_value(v["range"].clone()) {
                    let severity = v["severity"].as_u64().unwrap_or(3) as u32;
                    let message = clean(v["message"].as_str().unwrap_or(""), 2048);
                    let volume = lsp::value_volume(v);
                    let protocol = if volume <= 16 * 1024 && volume <= action_budget {
                        action_budget -= volume;
                        Some(Box::new(v.take()))
                    } else {
                        None
                    };
                    items.push(Diagnostic {
                        range,
                        severity,
                        message,
                        protocol,
                    });
                }
            }

            items.sort_by_key(|d| (d.range.start.line, d.range.start.character));
            Prepared::Diagnostics {
                publication,
                items,
                truncated,
            }
        }
        Job::Reply {
            mut pending,
            mut value,
        } => {
            let mut rows = Vec::new();

            match pending.kind {
                Kind::Completion => {
                    pending.incomplete = value["isIncomplete"].as_bool().unwrap_or(false);
                    let defaults = value["itemDefaults"].clone();
                    let mut items = if value.is_array() {
                        value.as_array_mut().map(std::mem::take)
                    } else {
                        value["items"].as_array_mut().map(std::mem::take)
                    }
                    .unwrap_or_default();

                    pending.incomplete |= items.len() > MAX_ITEMS_PER_COMPLETION_RESPONSE;

                    for item in items.iter_mut().take(MAX_ITEMS_PER_COMPLETION_RESPONSE) {
                        if !item.is_object() || !item["label"].is_string() {
                            continue;
                        }
                        if cancel.cancelled() {
                            break;
                        }
                        for key in ["insertTextFormat", "commitCharacters", "data"] {
                            if item[key].is_null() && !defaults[key].is_null() {
                                item[key] = defaults[key].clone();
                            }
                        }

                        if item["textEdit"].is_null() && !defaults["editRange"].is_null() {
                            let text = item["textEditText"]
                                .as_str()
                                .or(item["insertText"].as_str())
                                .or(item["label"].as_str())
                                .unwrap_or("")
                                .to_owned();
                            item["textEdit"] = if defaults["editRange"]["start"].is_object() {
                                json!({"range":defaults["editRange"],"newText":text})
                            } else {
                                json!({"insert":defaults["editRange"]["insert"],"replace":defaults["editRange"]["replace"],"newText":text})
                            };
                        }

                        rows.push(completion_row(item.take()));
                    }
                }
                Kind::Resolve => {
                    rows.push(completion_row(value));
                }
                Kind::Definition
                | Kind::Declaration
                | Kind::TypeDefinition
                | Kind::References
                | Kind::Implementation => {
                    let values = if let Some(a) = value.as_array() {
                        a.clone()
                    } else {
                        vec![value]
                    };

                    for v in values.into_iter().take(10_000) {
                        if cancel.cancelled() {
                            break;
                        }

                        let uri = v["uri"].as_str().or(v["targetUri"].as_str());
                        let position = v
                            .get("range")
                            .or(v.get("targetSelectionRange"))
                            .and_then(|r| serde_json::from_value(r["start"].clone()).ok());

                        if let (Some(path), Some(position)) =
                            (uri.and_then(|s| lsp::path(s).ok()), position)
                        {
                            let position: lsp_types::Position = position;
                            rows.push(Row {
                                label: format!(
                                    "{}:{}:{}",
                                    path.display(),
                                    position.line + 1,
                                    position.character + 1
                                ),
                                detail: String::new(),
                                choice: Choice::Location {
                                    path,
                                    position,
                                    encoding: pending.encoding,
                                },
                            });
                        }
                    }
                }
                Kind::Actions => {
                    for v in value.as_array().into_iter().flatten().take(200) {
                        if !v.is_object() || !v["title"].is_string() {
                            continue;
                        }

                        rows.push(Row {
                            label: clean(v["title"].as_str().unwrap_or("Code action"), 256),
                            detail: clean(v["disabled"]["reason"].as_str().unwrap_or(""), 512),
                            choice: if v["disabled"].is_object() {
                                Choice::Text
                            } else {
                                Choice::Action(super::RoutedAction {
                                    value: v.clone(),
                                    server: pending.server.clone(),
                                    encoding: pending.encoding,
                                    resolved: false,
                                })
                            },
                        });
                    }
                }
                Kind::ActionResolve => {
                    if !value.is_object() {
                        rows.push(Row {
                            label: "Invalid code-action response; no changes applied".into(),
                            detail: String::new(),
                            choice: Choice::Text,
                        });
                        return Prepared::Panel(pending, rows);
                    }

                    rows.push(Row {
                        label: clean(value["title"].as_str().unwrap_or("Apply action"), 256),
                        detail: String::new(),
                        choice: Choice::Action(super::RoutedAction {
                            value,
                            server: pending.server.clone(),
                            encoding: pending.encoding,
                            resolved: true,
                        }),
                    });
                }
                Kind::Execute => rows.push(Row {
                    label: "Server command completed".into(),
                    detail: String::new(),
                    choice: Choice::Text,
                }),
                Kind::DocumentSymbols | Kind::WorkspaceSymbols => {
                    symbol_rows(&value, pending.encoding, &mut rows, 0)
                }
                Kind::Formatting | Kind::RangeFormatting => {
                    rows.push(Row {
                        label: "Apply formatting".into(),
                        detail: String::new(),
                        choice: Choice::Edit(value),
                    });
                }
                Kind::Rename => {
                    rows.push(Row {
                        label: "Apply rename".into(),
                        detail: String::new(),
                        choice: Choice::Edit(value),
                    });
                }
                Kind::Hover | Kind::Signature => {
                    let signature = signature_information(&value);
                    let text = if pending.kind == Kind::Hover {
                        documentation(&value["contents"])
                    } else {
                        signature.0
                    };

                    if pending.kind == Kind::Hover && pending.parent != 0 && text.is_empty() {
                        return Prepared::Panel(pending, rows);
                    }

                    rows.push(Row {
                        label: if text.is_empty() {
                            "No information".into()
                        } else {
                            text
                        },
                        detail: String::new(),
                        choice: if pending.kind == Kind::Signature {
                            Choice::Signature(signature.1)
                        } else {
                            Choice::Text
                        },
                    });
                }
            }

            #[cfg(feature = "perf")]
            {
                pending.prepared = std::time::Instant::now();
            }
            Prepared::Panel(pending, rows)
        }
    }
}
