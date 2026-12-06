//! Interpret protocol changes in order against document snapshots and a simulated filesystem.
use super::filesystem::{
    check_planned_permissions, directory_identity, relative_path, scan_cancellable, target,
};
use super::{Failure, MAX_ENTRIES, NOT_CANCELLED, OpenDocument, Operation, Plan, State, Step};
use crate::{
    files::{self, DiskState},
    lsp::{Encoding, ranges},
};
use anyhow::{Context, Result, bail, ensure};
use ropey::Rope;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_TEXT_BYTES: usize = 32 * 1024 * 1024;

fn annotated_summary(index: usize, operation: &str, change: &Value, annotations: &Value) -> String {
    let mut summary = format!("{}. {operation}", index + 1);
    let mut separator = " · ";

    for item in std::iter::once(change).chain(change["edits"].as_array().into_iter().flatten()) {
        if let Some(id) = item["annotationId"].as_str() {
            let annotation = &annotations[id];
            summary.push_str(separator);
            summary.push_str(annotation["label"].as_str().unwrap_or(""));
            if let Some(description) = annotation["description"].as_str() {
                summary.push_str(": ");
                summary.push_str(description);
            }

            separator = "; ";
        }
    }

    summary
}

fn flag(options: &Value, key: &str) -> Result<bool> {
    match options.get(key) {
        None => Ok(false),
        Some(v) => v.as_bool().context("Resource option must be boolean"),
    }
}

pub(in crate::lsp) fn annotation(
    value: &Value,
    annotations: &Value,
    confirmations: &mut Vec<String>,
) -> Result<()> {
    if let Some(id) = value.get("annotationId") {
        let id = id.as_str().context("annotationId must be a string")?;
        let annotation = annotations.get(id).context("Unknown change annotation")?;
        let label = annotation["label"]
            .as_str()
            .context("Annotation label required")?;
        ensure!(
            annotation.get("description").is_none_or(Value::is_string),
            "Invalid annotation description"
        );
        let required = flag(annotation, "needsConfirmation")?;

        if required {
            confirmations.push(format!(
                "{}{}",
                label,
                annotation["description"]
                    .as_str()
                    .map(|d| format!(": {d}"))
                    .unwrap_or_default()
            ));
        }
    }

    Ok(())
}

pub fn needs_ordered_plan(value: &Value) -> bool {
    value["documentChanges"]
        .as_array()
        .is_some_and(|changes| changes.iter().any(|c| c.get("kind").is_some()))
        || value.get("changeAnnotations").is_some()
}

/// Resolve and validate the entire sequence without changing disk or documents.
pub fn plan(
    value: &Value,
    root: &Path,
    documents: Vec<OpenDocument>,
    encoding: Encoding,
) -> Result<Plan, Failure> {
    plan_cancellable(value, root, documents, encoding, &NOT_CANCELLED)
}

pub(crate) fn plan_cancellable(
    value: &Value,
    root: &Path,
    documents: Vec<OpenDocument>,
    encoding: Encoding,
    cancel: &AtomicBool,
) -> Result<Plan, Failure> {
    build_plan(value, root, documents, encoding, cancel).map_err(|error| {
        error.downcast::<Failure>().unwrap_or_else(|error| Failure {
            index: 0,
            reason: format!("{error:#}"),
        })
    })
}

fn build_plan(
    value: &Value,
    root: &Path,
    documents: Vec<OpenDocument>,
    encoding: Encoding,
    cancel: &AtomicBool,
) -> Result<Plan> {
    ensure!(!cancel.load(Ordering::Relaxed), "Workspace edit cancelled");
    crate::lsp::validate_workspace_edit(value)?;
    let root = PathBuf::from(crate::paths::display_path(
        &std::fs::canonicalize(root).context("Cannot resolve workspace root")?,
    ));
    let documents: Vec<_> = documents
        .into_iter()
        .map(|mut d| {
            d.path = PathBuf::from(crate::paths::display_path(&d.path));
            d
        })
        .collect();

    for (id, definition) in value["changeAnnotations"].as_object().into_iter().flatten() {
        annotation(
            &json!({"annotationId":id}),
            &json!({id:definition}),
            &mut Vec::new(),
        )?;
    }

    let changes: Vec<Value> = if let Some(changes) = value.get("documentChanges") {
        changes
            .as_array()
            .context("documentChanges must be an array")?
            .clone()
    } else if value.get("changes").is_none() {
        Vec::new()
    } else {
        value["changes"]
            .as_object()
            .context("Missing workspace changes")?
            .iter()
            .map(|(uri, edits)| json!({"textDocument":{"uri":uri,"version":null},"edits":edits}))
            .collect()
    };

    ensure!(changes.len() <= MAX_ENTRIES, "Too many workspace changes");
    let mut initial = BTreeMap::new();
    let mut parents = BTreeMap::new();
    let mut planned_filesystem = BTreeMap::new();
    let mut scanned_entries = 0;

    for (index, change) in changes.iter().enumerate() {
        ensure!(!cancel.load(Ordering::Relaxed), "Workspace edit cancelled");
        let uris = if change.get("kind").is_some() {
            if change["kind"] == "rename" {
                vec![&change["oldUri"], &change["newUri"]]
            } else {
                vec![&change["uri"]]
            }
        } else {
            vec![&change["textDocument"]["uri"]]
        };

        for uri in uris {
            let path = target(uri)
                .and_then(|path| {
                    if change.get("kind").is_some() {
                        ensure!(
                            path.parent().is_some() && relative_path(&root, &path).is_none(),
                            "Cannot modify a filesystem root, the workspace root, or an ancestor"
                        );
                    }

                    Ok(path)
                })
                .map_err(|e| {
                    anyhow::anyhow!(Failure {
                        index,
                        reason: format!("{e:#}")
                    })
                })?;

            if !initial.contains_key(&path) {
                let state = scan_cancellable(&path, &mut scanned_entries, cancel).map_err(|e| {
                    anyhow::anyhow!(Failure {
                        index,
                        reason: format!("{e:#}")
                    })
                })?;
                flatten(&path, &state, &mut planned_filesystem);
                initial.insert(path.clone(), state);

                for parent in path.ancestors().skip(1) {
                    if parent.is_dir() {
                        parents
                            .entry(parent.to_path_buf())
                            .or_insert(directory_identity(parent)?);
                        planned_filesystem.entry(parent.into()).or_insert_with(|| {
                            State::Directory(
                                BTreeMap::new(),
                                directory_identity(parent).ok().flatten(),
                            )
                        });
                    }
                }
            }
        }
    }

    for document in &documents {
        if !planned_filesystem.contains_key(&document.path) && initial.contains_key(&document.path)
        {
            planned_filesystem.insert(document.path.clone(), State::File(DiskState::Missing));
        }
    }

    // Planning applies earlier steps to these snapshots before validating later steps.
    struct VirtualDocument {
        text: Rope,
        revision: Option<u64>,
        dirty: bool,
    }
    let mut virtual_docs: BTreeMap<PathBuf, VirtualDocument> = documents
        .iter()
        .map(|document| {
            (
                document.path.clone(),
                VirtualDocument {
                    text: document.snapshot.text.clone(),
                    revision: Some(document.snapshot.revision),
                    dirty: document.dirty,
                },
            )
        })
        .collect();
    // Renames move these keys while their values still locate the original text on disk.
    // A file created by the plan starts empty and has no original path.
    let mut original_file_paths: BTreeMap<PathBuf, Option<PathBuf>> = planned_filesystem
        .iter()
        .filter(|(_, state)| matches!(state, State::File(_)))
        .map(|(p, _)| (p.clone(), Some(p.clone())))
        .collect();
    let mut steps = Vec::new();
    let mut confirmations = Vec::new();

    for (index, change) in changes.iter().enumerate() {
        ensure!(!cancel.load(Ordering::Relaxed), "Workspace edit cancelled");
        let step = (|| -> Result<Step> {
            let first_step_confirmation = confirmations.len();
            annotation(change, &value["changeAnnotations"], &mut confirmations)?;
            let mut expected = Vec::new();
            let operation;
            let summary;

            if let Some(kind) = change.get("kind") {
                let options = change.get("options").unwrap_or(&Value::Null);
                ensure!(
                    options.is_null() || options.is_object(),
                    "Invalid resource options"
                );
                let path = logical_path(
                    target(if kind == "rename" {
                        &change["oldUri"]
                    } else {
                        &change["uri"]
                    })?,
                    &planned_filesystem,
                );

                let before = match tree(&path, &planned_filesystem) {
                    State::File(DiskState::Missing) => State::Missing,
                    state => state,
                };
                expected.push((path.clone(), before.clone()));

                match kind.as_str().context("Resource kind must be a string")? {
                    "create" => {
                        let overwrite = flag(options, "overwrite")?;
                        let ignore = flag(options, "ignoreIfExists")?;
                        ensure!(
                            !matches!(before, State::Directory(..)),
                            "CreateFile cannot replace a directory"
                        );
                        ensure!(
                            matches!(
                                planned_filesystem.get(path.parent().unwrap()),
                                Some(State::Directory(..))
                            ),
                            "Create parent does not exist"
                        );

                        if before != State::Missing && !overwrite {
                            ensure!(ignore, "Create destination already exists");
                            operation = Operation::Ignore;
                        } else {
                            if before != State::Missing {
                                ensure!(
                                    !virtual_docs
                                        .get(&path)
                                        .is_some_and(|document| document.dirty),
                                    "Cannot overwrite a dirty document"
                                );
                                confirmations.push(format!(
                                    "Overwrite {} (original retained in backup)",
                                    path.display()
                                ));
                                virtual_docs.remove(&path);
                            }

                            planned_filesystem.insert(path.clone(), State::EmptyFile);
                            original_file_paths.insert(path.clone(), None);
                            operation = Operation::Create {
                                path: path.clone(),
                                overwrite,
                            };
                        }

                        summary = format!("Create {}", path.display());
                    }
                    "rename" => {
                        let canonical_to = target(&change["newUri"])?;
                        let mut to = canonical_to.clone();

                        if cfg!(windows) {
                            let requested = crate::lsp::path(
                                change["newUri"].as_str().context("Missing rename URI")?,
                            )?;
                            to.set_file_name(
                                requested.file_name().context("Missing destination name")?,
                            );
                        }

                        let case_only = cfg!(windows)
                            && crate::lsp::path_key(&path) == crate::lsp::path_key(&to)
                            && path != to;
                        ensure!(
                            case_only
                                || (path != to && !to.starts_with(&path) && !path.starts_with(&to)),
                            "Overlapping/self rename rejected"
                        );
                        let destination = tree(
                            &logical_path(canonical_to, &planned_filesystem),
                            &planned_filesystem,
                        );
                        expected.push((to.clone(), destination.clone()));
                        let overwrite = flag(options, "overwrite")?;
                        let ignore = flag(options, "ignoreIfExists")?;
                        ensure!(before != State::Missing, "Rename source missing");
                        ensure!(
                            matches!(
                                planned_filesystem
                                    .get(to.parent().context("Missing rename parent")?),
                                Some(State::Directory(..))
                            ),
                            "Rename parent missing"
                        );

                        if destination != State::Missing && !overwrite && !case_only {
                            ensure!(ignore, "Rename destination already exists");
                            operation = Operation::Ignore;
                        } else {
                            ensure!(
                                case_only
                                    || !virtual_docs.iter().any(|(path, document)| {
                                        relative_path(path, &to).is_some() && document.dirty
                                    }),
                                "Cannot overwrite a dirty destination document"
                            );
                            confirmations.push(format!(
                                "Rename {} → {}{}",
                                path.display(),
                                to.display(),
                                if case_only {
                                    " (case change)"
                                } else if destination != State::Missing {
                                    " (overwrite; backup retained)"
                                } else {
                                    ""
                                }
                            ));
                            remap(&mut planned_filesystem, &path, &to);
                            remap(&mut virtual_docs, &path, &to);
                            remap(&mut original_file_paths, &path, &to);
                            operation = Operation::Rename {
                                from: path.clone(),
                                to: to.clone(),
                                overwrite,
                                case_only,
                            };
                        }

                        if !to.starts_with(&root) {
                            confirmations.push(format!("Outside workspace: {}", to.display()));
                        }
                        summary = format!("Rename {} → {}", path.display(), to.display());
                    }
                    "delete" => {
                        let recursive = flag(options, "recursive")?;
                        let ignore = flag(options, "ignoreIfNotExists")?;

                        if before == State::Missing {
                            ensure!(ignore, "Delete source missing");
                            operation = Operation::Ignore;
                        } else {
                            ensure!(
                                !matches!(&before, State::Directory(children,_) if !children.is_empty())
                                    || recursive,
                                "Directory deletion requires recursive=true"
                            );
                            confirmations.push(format!(
                                "Delete {} (backup retained; open buffers kept untitled)",
                                path.display()
                            ));
                            planned_filesystem.retain(|p, _| !p.starts_with(&path));
                            original_file_paths.retain(|p, _| !p.starts_with(&path));
                            virtual_docs.retain(|p, _| !p.starts_with(&path));
                            operation = Operation::Delete { path: path.clone() };
                        }

                        summary = format!("Delete {}", path.display());
                    }
                    _ => bail!("Unsupported resource operation"),
                }

                if !path.starts_with(&root) {
                    confirmations.push(format!("Outside workspace: {}", path.display()));
                }
            } else {
                let path =
                    logical_path(target(&change["textDocument"]["uri"])?, &planned_filesystem);
                ensure!(
                    matches!(
                        planned_filesystem.get(&path),
                        Some(State::File(_) | State::EmptyFile)
                    ),
                    "Text target does not exist or is not a file"
                );

                if !virtual_docs.contains_key(&path) {
                    let text = if let Some(Some(source)) = original_file_paths.get(&path) {
                        ensure!(
                            std::fs::metadata(source)?.len() <= MAX_TEXT_BYTES as u64,
                            "Workspace text exceeds limit"
                        );
                        files::open_tracked(source)?.0
                    } else {
                        Rope::new()
                    };

                    virtual_docs.insert(
                        path.clone(),
                        VirtualDocument {
                            text,
                            revision: None,
                            dirty: false,
                        },
                    );
                }

                let VirtualDocument {
                    text,
                    revision,
                    dirty,
                } = virtual_docs.get_mut(&path).unwrap();

                if !change["textDocument"]["version"].is_null() {
                    let version = change["textDocument"]["version"]
                        .as_u64()
                        .context("Invalid document version")?;
                    ensure!(
                        *revision == Some(version),
                        "Stale/versioned unopened document edit"
                    );
                }

                for edit in change["edits"].as_array().context("Missing text edits")? {
                    annotation(edit, &value["changeAnnotations"], &mut confirmations)?;
                }
                let edits = ranges(
                    text,
                    &serde_json::from_value::<Vec<lsp_types::TextEdit>>(change["edits"].clone())?,
                    encoding,
                )?;
                let before = text.clone();
                *dirty = true;
                for (range, replacement) in &edits {
                    text.remove(range.clone());
                    text.insert(range.start, replacement);
                }

                ensure!(
                    text.len_bytes() <= MAX_TEXT_BYTES,
                    "Edited text exceeds limit"
                );
                expected.push((path.clone(), tree(&path, &planned_filesystem)));
                if !path.starts_with(&root) {
                    confirmations.push(format!("Outside workspace: {}", path.display()));
                }
                summary = format!("Edit {}", path.display());
                operation = Operation::Text {
                    path,
                    before,
                    edits,
                };
            }

            let step_parents = expected
                .iter()
                .filter_map(|(p, _)| p.parent())
                .filter_map(|p| match planned_filesystem.get(p) {
                    Some(State::Directory(_, id)) => Some((p.to_path_buf(), *id)),
                    _ => None,
                })
                .collect();
            for reason in &mut confirmations[first_step_confirmation..] {
                *reason = format!("Change {}: {reason}", index + 1);
            }
            let summary = annotated_summary(index, &summary, change, &value["changeAnnotations"]);

            Ok(Step {
                index,
                summary,
                operation,
                expected,
                parents: step_parents,
            })
        })();

        steps.push(step.map_err(|error| Failure {
            index,
            reason: format!("{error:#}"),
        })?);
    }

    for step in &steps {
        if matches!(step.operation, Operation::Text { .. } | Operation::Ignore) {
            continue;
        }
        for (path, _) in &step.expected {
            check_planned_permissions(path).map_err(|error| Failure {
                index: step.index,
                reason: format!("{error:#}"),
            })?;
        }
    }

    for document in &documents {
        let Some(step) = steps.iter().find(|step| {
            !matches!(step.operation, Operation::Text { .. } | Operation::Ignore)
                && step.touches(&document.path)
        }) else {
            continue;
        };

        let verification = if let Some(baseline) = &document.baseline {
            files::verify_state_cancellable(&document.path, baseline, || {
                cancel.load(Ordering::Relaxed)
            })
        } else if document.path.exists() {
            Err(anyhow::anyhow!(
                "Open file has no verified disk baseline; reopen it before resource changes"
            ))
        } else {
            Ok(())
        };

        verification.map_err(|error| Failure {
            index: step.index,
            reason: format!("{error:#}"),
        })?;
    }

    confirmations.sort();
    confirmations.dedup();

    Ok(Plan {
        steps,
        confirmations,
        initial,
        parents,
    })
}

pub(super) fn remap<T>(map: &mut BTreeMap<PathBuf, T>, from: &Path, to: &Path) {
    // Collect destinations before removing anything: source and destination trees can overlap.
    let moves: Vec<_> = map
        .keys()
        .filter_map(|path| {
            let suffix = relative_path(path, from)?;
            let destination = if suffix.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(suffix)
            };

            Some((path.clone(), destination))
        })
        .collect();

    let values: Vec<_> = moves
        .into_iter()
        .map(|(source, destination)| {
            let value = map.remove(&source).expect("source collected from this map");
            (destination, value)
        })
        .collect();

    map.retain(|path, _| relative_path(path, to).is_none());
    map.extend(values);
}

fn flatten(path: &Path, state: &State, nodes: &mut BTreeMap<PathBuf, State>) {
    if *state != State::Missing {
        nodes.insert(path.into(), state.clone());
    }
    if let State::Directory(children, _) = state {
        for (name, child) in children {
            flatten(&path.join(name), child, nodes);
        }
    }
}

fn tree(path: &Path, nodes: &BTreeMap<PathBuf, State>) -> State {
    match nodes.get(path) {
        Some(State::Directory(_, id)) => State::Directory(
            nodes
                .keys()
                .filter(|p| p.parent() == Some(path))
                .map(|p| {
                    (
                        p.file_name().unwrap().to_string_lossy().into_owned(),
                        tree(p, nodes),
                    )
                })
                .collect(),
            *id,
        ),
        Some(state) => state.clone(),
        None => State::Missing,
    }
}

fn logical_path(path: PathBuf, nodes: &BTreeMap<PathBuf, State>) -> PathBuf {
    if cfg!(windows) && !nodes.contains_key(&path) {
        let key = crate::lsp::path_key(&path);
        if let Some(existing) = nodes.keys().find(|p| crate::lsp::path_key(p) == key) {
            return existing.clone();
        }
    }

    path
}
