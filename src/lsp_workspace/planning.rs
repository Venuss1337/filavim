//! Interpret protocol changes in order against document snapshots and a simulated filesystem.
use super::filesystem::{
    check_planned_permissions, directory_identity, relative_path, scan_cancellable, target,
};
use super::{
    ApprovalBaseline, ExpectedParent, ExpectedPaths, ExpectedResource, Failure, MAX_ENTRIES,
    NOT_CANCELLED, OpenDocument, Operation, Plan, State, Step, remap_paths,
};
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
    plan_cancellable(value, root, documents, encoding, &[], &NOT_CANCELLED)
}

pub(crate) fn plan_cancellable(
    value: &Value,
    root: &Path,
    documents: Vec<OpenDocument>,
    encoding: Encoding,
    expected_disk: &[(PathBuf, DiskState)],
    cancel: &AtomicBool,
) -> Result<Plan, Failure> {
    build_plan(value, root, documents, encoding, expected_disk, cancel).map_err(|error| {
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
    expected_disk: &[(PathBuf, DiskState)],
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

    let changes = ordered_changes(value)?;
    let (baseline, nodes) = capture_filesystem(&changes, &root, &documents, cancel)?;
    baseline.require_file_baselines(expected_disk)?;
    let mut simulation = Simulation::new(
        nodes,
        &documents,
        &root,
        &value["changeAnnotations"],
        encoding,
    );

    let mut steps = Vec::new();
    for (index, change) in changes.iter().enumerate() {
        ensure!(!cancel.load(Ordering::Relaxed), "Workspace edit cancelled");
        steps.push(
            simulation
                .plan_step(index, change)
                .map_err(|error| Failure::at(index, error))?,
        );
    }

    verify_resource_permissions_and_documents(&steps, &documents, cancel)?;

    let mut confirmations = simulation.confirmations;
    confirmations.sort();
    confirmations.dedup();
    Ok(Plan {
        steps,
        confirmations,
        baseline,
    })
}

fn ordered_changes(value: &Value) -> Result<Vec<Value>> {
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
    Ok(changes)
}

fn capture_filesystem(
    changes: &[Value],
    root: &Path,
    documents: &[OpenDocument],
    cancel: &AtomicBool,
) -> Result<(ApprovalBaseline, BTreeMap<PathBuf, State>)> {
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
                            path.parent().is_some() && relative_path(root, &path).is_none(),
                            "Cannot modify a filesystem root, the workspace root, or an ancestor"
                        );
                    }

                    Ok(path)
                })
                .map_err(|error| Failure::at(index, error))?;

            if initial.contains_key(&path) {
                continue;
            }

            let state = scan_cancellable(&path, &mut scanned_entries, cancel)
                .map_err(|error| Failure::at(index, error))?;
            flatten(&path, &state, &mut planned_filesystem);
            initial.insert(path.clone(), state);

            for parent in path.ancestors().skip(1) {
                if parent.is_dir() {
                    parents
                        .entry(parent.to_path_buf())
                        .or_insert(directory_identity(parent)?);
                    planned_filesystem.entry(parent.into()).or_insert_with(|| {
                        State::Directory(BTreeMap::new(), directory_identity(parent).ok().flatten())
                    });
                }
            }
        }
    }

    for document in documents {
        if !planned_filesystem.contains_key(&document.path) && initial.contains_key(&document.path)
        {
            planned_filesystem.insert(document.path.clone(), State::File(DiskState::Missing));
        }
    }

    Ok((
        ApprovalBaseline {
            resources: initial,
            parents,
        },
        planned_filesystem,
    ))
}

struct VirtualDocument {
    text: Rope,
    revision: Option<u64>,
    dirty: bool,
}

/// Paths in all three maps follow simulated moves. Text sources continue to point to
/// the original disk locations, so an unopened renamed file can be edited before commit.
struct Simulation<'a> {
    nodes: BTreeMap<PathBuf, State>,
    documents: BTreeMap<PathBuf, VirtualDocument>,
    text_sources: BTreeMap<PathBuf, PathBuf>,
    confirmations: Vec<String>,
    root: &'a Path,
    annotations: &'a Value,
    encoding: Encoding,
}

struct SimulatedChange {
    operation: Operation,
    description: String,
    expected: ExpectedPaths,
}

impl<'a> Simulation<'a> {
    fn new(
        nodes: BTreeMap<PathBuf, State>,
        documents: &[OpenDocument],
        root: &'a Path,
        annotations: &'a Value,
        encoding: Encoding,
    ) -> Self {
        let virtual_docs: BTreeMap<PathBuf, VirtualDocument> = documents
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

        // A file created by the plan starts empty and has no text source.
        let text_sources: BTreeMap<PathBuf, PathBuf> = nodes
            .iter()
            .filter(|(_, state)| matches!(state, State::File(_)))
            .map(|(p, _)| (p.clone(), p.clone()))
            .collect();

        Self {
            nodes,
            documents: virtual_docs,
            text_sources,
            confirmations: Vec::new(),
            root,
            annotations,
            encoding,
        }
    }

    fn plan_step(&mut self, index: usize, change: &Value) -> Result<Step> {
        let first_reason = self.confirmations.len();
        annotation(change, self.annotations, &mut self.confirmations)?;

        let simulated = if let Some(kind) = change.get("kind") {
            self.resource_change(kind, change)?
        } else {
            self.edit_text(change)?
        };

        if !simulated.expected.target.path.starts_with(self.root) {
            self.confirmations.push(format!(
                "Outside workspace: {}",
                simulated.expected.target.path.display()
            ));
        }
        for reason in &mut self.confirmations[first_reason..] {
            *reason = format!("Change {}: {reason}", index + 1);
        }

        let parents = simulated
            .expected
            .iter()
            .filter_map(|resource| resource.path.parent())
            .filter_map(|path| match self.nodes.get(path) {
                Some(State::Directory(_, identity)) => Some(ExpectedParent {
                    path: path.to_path_buf(),
                    identity: *identity,
                }),
                _ => None,
            })
            .collect();
        Ok(Step {
            index,
            summary: annotated_summary(index, &simulated.description, change, self.annotations),
            operation: simulated.operation,
            expected: simulated.expected,
            parents,
        })
    }

    fn resource_change(&mut self, kind: &Value, change: &Value) -> Result<SimulatedChange> {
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
            &self.nodes,
        );

        let before = match tree(&path, &self.nodes) {
            State::File(DiskState::Missing) => State::Missing,
            state => state,
        };
        match kind.as_str().context("Resource kind must be a string")? {
            "create" => self.create(path, before, options),
            "rename" => self.rename(path, before, options, change),
            "delete" => self.delete(path, before, options),
            _ => bail!("Unsupported resource operation"),
        }
    }

    fn create(&mut self, path: PathBuf, before: State, options: &Value) -> Result<SimulatedChange> {
        let overwrite = flag(options, "overwrite")?;
        let ignore = flag(options, "ignoreIfExists")?;
        ensure!(
            !matches!(before, State::Directory(..)),
            "CreateFile cannot replace a directory"
        );
        ensure!(
            matches!(
                self.nodes.get(path.parent().unwrap()),
                Some(State::Directory(..))
            ),
            "Create parent does not exist"
        );

        let operation = if before != State::Missing && !overwrite {
            ensure!(ignore, "Create destination already exists");
            Operation::Ignore
        } else {
            if before != State::Missing {
                ensure!(
                    !self
                        .documents
                        .get(&path)
                        .is_some_and(|document| document.dirty),
                    "Cannot overwrite a dirty document"
                );
                self.confirmations.push(format!(
                    "Overwrite {} (original retained in backup)",
                    path.display()
                ));
                self.documents.remove(&path);
            }

            self.nodes.insert(path.clone(), State::EmptyFile);
            self.text_sources.remove(&path);
            Operation::Create {
                path: path.clone(),
                overwrite,
            }
        };

        let description = format!("Create {}", path.display());
        Ok(SimulatedChange {
            operation,
            description,
            expected: ExpectedPaths::single(path, before),
        })
    }

    fn rename(
        &mut self,
        path: PathBuf,
        before: State,
        options: &Value,
        change: &Value,
    ) -> Result<SimulatedChange> {
        let canonical_to = target(&change["newUri"])?;
        let mut to = canonical_to.clone();

        if cfg!(windows) {
            let requested =
                crate::lsp::path(change["newUri"].as_str().context("Missing rename URI")?)?;
            to.set_file_name(requested.file_name().context("Missing destination name")?);
        }

        let case_only =
            cfg!(windows) && crate::lsp::path_key(&path) == crate::lsp::path_key(&to) && path != to;
        ensure!(
            case_only || (path != to && !to.starts_with(&path) && !path.starts_with(&to)),
            "Overlapping/self rename rejected"
        );
        let destination = tree(&logical_path(canonical_to, &self.nodes), &self.nodes);

        let overwrite = flag(options, "overwrite")?;
        let ignore = flag(options, "ignoreIfExists")?;
        ensure!(before != State::Missing, "Rename source missing");
        ensure!(
            matches!(
                self.nodes
                    .get(to.parent().context("Missing rename parent")?),
                Some(State::Directory(..))
            ),
            "Rename parent missing"
        );

        let operation = if destination != State::Missing && !overwrite && !case_only {
            ensure!(ignore, "Rename destination already exists");
            Operation::Ignore
        } else {
            ensure!(
                case_only
                    || !self.documents.iter().any(|(path, document)| {
                        relative_path(path, &to).is_some() && document.dirty
                    }),
                "Cannot overwrite a dirty destination document"
            );
            self.confirmations.push(format!(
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
            remap_paths(&mut self.nodes, &path, &to);
            remap_paths(&mut self.documents, &path, &to);
            remap_paths(&mut self.text_sources, &path, &to);
            Operation::Rename {
                from: path.clone(),
                to: to.clone(),
                overwrite,
                case_only,
            }
        };

        if !to.starts_with(self.root) {
            self.confirmations
                .push(format!("Outside workspace: {}", to.display()));
        }
        let description = format!("Rename {} → {}", path.display(), to.display());
        Ok(SimulatedChange {
            operation,
            description,
            expected: ExpectedPaths {
                target: ExpectedResource {
                    path,
                    state: before,
                },
                rename_destination: Some(Box::new(ExpectedResource {
                    path: to,
                    state: destination,
                })),
            },
        })
    }

    fn delete(&mut self, path: PathBuf, before: State, options: &Value) -> Result<SimulatedChange> {
        let recursive = flag(options, "recursive")?;
        let ignore = flag(options, "ignoreIfNotExists")?;

        let operation = if before == State::Missing {
            ensure!(ignore, "Delete source missing");
            Operation::Ignore
        } else {
            ensure!(
                !matches!(&before, State::Directory(children,_) if !children.is_empty())
                    || recursive,
                "Directory deletion requires recursive=true"
            );
            self.confirmations.push(format!(
                "Delete {} (backup retained; open buffers kept untitled)",
                path.display()
            ));
            self.nodes.retain(|p, _| !p.starts_with(&path));
            self.text_sources.retain(|p, _| !p.starts_with(&path));
            self.documents.retain(|p, _| !p.starts_with(&path));
            Operation::Delete { path: path.clone() }
        };

        let description = format!("Delete {}", path.display());
        Ok(SimulatedChange {
            operation,
            description,
            expected: ExpectedPaths::single(path, before),
        })
    }

    fn edit_text(&mut self, change: &Value) -> Result<SimulatedChange> {
        let path = logical_path(target(&change["textDocument"]["uri"])?, &self.nodes);
        ensure!(
            matches!(
                self.nodes.get(&path),
                Some(State::File(_) | State::EmptyFile)
            ),
            "Text target does not exist or is not a file"
        );

        if !self.documents.contains_key(&path) {
            let text = if let Some(source) = self.text_sources.get(&path) {
                ensure!(
                    std::fs::metadata(source)?.len() <= MAX_TEXT_BYTES as u64,
                    "Workspace text exceeds limit"
                );
                let (text, baseline) = files::open_tracked(source)?;
                ensure!(
                    matches!(self.nodes.get(&path), Some(State::File(expected)) if expected == &baseline),
                    "Text source changed while planning: {}",
                    source.display()
                );
                text
            } else {
                Rope::new()
            };

            self.documents.insert(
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
        } = self.documents.get_mut(&path).unwrap();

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
            annotation(edit, self.annotations, &mut self.confirmations)?;
        }
        // Edits in this list share a snapshot. Later protocol changes see the edited rope.
        let edits = ranges(
            text,
            &serde_json::from_value::<Vec<lsp_types::TextEdit>>(change["edits"].clone())?,
            self.encoding,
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
        let expected = ExpectedPaths::single(path.clone(), tree(&path, &self.nodes));
        Ok(SimulatedChange {
            description: format!("Edit {}", path.display()),
            operation: Operation::Text {
                path,
                before,
                edits,
            },
            expected,
        })
    }
}

fn verify_resource_permissions_and_documents(
    steps: &[Step],
    documents: &[OpenDocument],
    cancel: &AtomicBool,
) -> Result<()> {
    for step in steps {
        if matches!(step.operation, Operation::Text { .. } | Operation::Ignore) {
            continue;
        }
        for resource in step.expected.iter() {
            check_planned_permissions(&resource.path)
                .map_err(|error| Failure::at(step.index, error))?;
        }
    }

    for document in documents {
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

        verification.map_err(|error| Failure::at(step.index, error))?;
    }

    Ok(())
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
