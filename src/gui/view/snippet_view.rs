//! Local snippet catalog and insertion through the same parser and session as LSP.
use super::*;
use crate::{
    gui::services::{Choice, Row},
    lsp::{self, Encoding},
    navigation::{self, Item, Target},
    snippet,
};
use anyhow::{Context as _, ensure};
use serde::Deserialize;
use std::{collections::BTreeMap, io::Read, path::Path};

const MAX_CATALOG_BYTES: u64 = 512 * 1024;
const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_SNIPPETS: usize = 256;

#[derive(Deserialize)]
#[serde(untagged)]
enum Text {
    Single(String),
    Multiple(Vec<String>),
}

impl Text {
    fn join(self, separator: &str) -> String {
        match self {
            Self::Single(text) => text,
            Self::Multiple(lines) => lines.join(separator),
        }
    }
}

#[derive(Deserialize)]
struct UserSnippet {
    scope: Option<String>,
    prefix: Text,
    body: Text,
    description: Option<String>,
}

impl EditorView {
    pub(super) fn snippet_picker(&mut self, query: String, cx: &mut Context<Self>) {
        let origin = self.completion_position();
        let pane = self.model.panes.active();
        let language = self
            .model
            .editor
            .buffer
            .path
            .as_deref()
            .and_then(lsp::language)
            .unwrap_or("");
        let path =
            (!cfg!(test)).then(|| crate::config::Config::path().with_file_name("snippets.json"));
        self.snippet_request += 1;
        let request = self.snippet_request;
        let task = cx
            .background_executor()
            .spawn(async move { snippets(language, path.as_deref(), &query) });
        cx.spawn(async move |view, cx| {
            let (rows, warning) = task.await;
            let _ = view.update(cx, |v, cx| {
                if v.completion_position() != origin
                    || v.model.panes.active() != pane
                    || v.snippet_request != request
                {
                    return;
                }
                if let Some(warning) = warning {
                    v.model.editor.notify(warning, true);
                } else if rows.is_empty() {
                    v.model.editor.notify("No matching snippets", false);
                }
                v.services
                    .show(&v.model, "Snippets · Enter inserts · F1 previews", rows);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn insert_snippet(&mut self, body: &str, cx: &mut Context<Self>) {
        let editor = &mut self.model.editor;
        let cursor = editor.buffer.cursor;
        let range = editor.selection().unwrap_or(cursor..cursor);
        let range = lsp::selection_range(&editor.buffer.text, range, Encoding::Utf32);
        let value = serde_json::json!({
            "textEdit": { "range": range, "newText": body },
            "insertTextFormat": 2,
        });

        match crate::gui::completion::apply_completion(editor, value, Encoding::Utf32) {
            Ok(()) => {
                editor.set_mode(Mode::Insert);
                self.completion_identity = Some(self.completion_position());
            }
            Err(error) => editor.notify(format!("Cannot insert snippet: {error:#}"), true),
        }
        self.reconcile_editor_state(cx);
    }
}

fn snippets(language: &str, path: Option<&Path>, query: &str) -> (Vec<Row>, Option<String>) {
    let mut items: Vec<_> = snippet::defaults(language)
        .into_iter()
        .filter_map(|(prefix, body)| item(prefix.into(), "", body.into(), None))
        .collect();
    let mut invalid = 0;
    let warning =
        match path.map(read_catalog).transpose() {
            Ok(catalog) => {
                for (name, entry) in catalog.into_iter().flatten() {
                    if entry.scope.as_ref().is_some_and(|scope| {
                        !scope.split(',').any(|entry| entry.trim() == language)
                    }) {
                        continue;
                    }
                    let body = entry.body.join("\n");
                    let prefix = entry.prefix.join(", ");
                    match item(name, &prefix, body, entry.description) {
                        Some(item) => items.push(item),
                        None => invalid += 1,
                    }
                }
                (invalid > 0)
                    .then(|| format!("Skipped {invalid} invalid or unsupported local snippet(s)"))
            }
            Err(error) => Some(format!("Cannot load local snippets: {error:#}")),
        };
    let rows = navigation::rank(&items, query, MAX_SNIPPETS, || false)
        .into_iter()
        .filter_map(|matched| {
            let item = matched.item;
            let Target::Command(body) = item.target else {
                return None;
            };
            Some(Row {
                label: item.label,
                detail: item.detail,
                choice: Choice::Snippet(body),
            })
        })
        .collect();
    (rows, warning)
}

fn item(name: String, prefix: &str, body: String, description: Option<String>) -> Option<Item> {
    if body.is_empty() || body.len() > MAX_BODY_BYTES {
        return None;
    }
    let expanded = snippet::expand(&body).ok()?;
    let detail = description.map_or_else(
        || expanded.text.clone(),
        |description| format!("{description}\n\n{}", expanded.text),
    );
    let label = if prefix.is_empty() {
        name
    } else {
        format!("{name} · {prefix}")
    };
    Some(Item {
        label,
        target: Target::Command(body),
        line: 0,
        column: 0,
        detail,
    })
}

fn read_catalog(path: &Path) -> anyhow::Result<BTreeMap<String, UserSnippet>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        file.metadata()?.len() <= MAX_CATALOG_BYTES,
        "Snippet catalog exceeds 512 KiB"
    );
    let entries: BTreeMap<String, UserSnippet> =
        serde_json::from_reader(std::io::BufReader::new(file).take(MAX_CATALOG_BYTES))
            .context("Invalid snippets.json")?;
    ensure!(
        entries.len() <= MAX_SNIPPETS,
        "Snippet catalog exceeds {MAX_SNIPPETS} entries"
    );
    Ok(entries)
}
