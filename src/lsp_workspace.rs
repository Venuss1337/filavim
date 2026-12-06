//! Ordered workspace edits cross two boundaries. Planning observes disk state and simulates
//! changes. Execution returns the committed prefix, displaced resources and retained backups
//! to the editor, which reconciles open buffers and delivers protocol notifications.

#[path = "lsp_workspace/execution.rs"]
mod execution;
#[path = "lsp_workspace/filesystem.rs"]
mod filesystem;
#[path = "lsp_workspace/planning.rs"]
mod planning;

pub use execution::{execute, execute_with_progress};
use filesystem::collect_baselines;
pub(crate) use filesystem::directory_identity;
pub use filesystem::relative_path;
pub(super) use planning::annotation;
pub(crate) use planning::plan_cancellable;
pub use planning::{needs_ordered_plan, plan};

use super::Snapshot;
use crate::files::DiskState;
use ropey::Rope;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

static NOT_CANCELLED: AtomicBool = AtomicBool::new(false);
const MAX_ENTRIES: usize = 10000;

#[derive(Clone)]
pub struct OpenDocument {
    pub id: u64,
    pub path: PathBuf,
    pub snapshot: Snapshot,
    pub baseline: Option<DiskState>,
    pub dirty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Missing,
    File(DiskState),
    Directory(BTreeMap<String, State>, Option<[u64; 2]>),
    EmptyFile,
}

#[derive(Clone)]
pub enum Operation {
    Text {
        path: PathBuf,
        before: Rope,
        edits: Vec<(std::ops::Range<usize>, String)>,
    },
    Create {
        path: PathBuf,
        overwrite: bool,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
        overwrite: bool,
        case_only: bool,
    },
    Delete {
        path: PathBuf,
    },
    Ignore,
}

#[derive(Clone)]
pub struct Step {
    pub index: usize,
    pub summary: String,
    pub operation: Operation,
    // The target comes first. A rename also records its destination before the move.
    expected: Vec<(PathBuf, State)>,
    parents: Vec<(PathBuf, Option<[u64; 2]>)>,
}

impl Step {
    fn target_state(&self) -> &State {
        &self.expected[0].1
    }

    fn rename_destination_state(&self) -> &State {
        &self.expected[1].1
    }

    pub fn touches(&self, path: &Path) -> bool {
        match &self.operation {
            Operation::Text { path: target, .. }
            | Operation::Create { path: target, .. }
            | Operation::Delete { path: target } => relative_path(path, target).is_some(),
            Operation::Rename { from, to, .. } => {
                relative_path(path, from).is_some() || relative_path(path, to).is_some()
            }
            Operation::Ignore => false,
        }
    }
}

pub struct Plan {
    pub steps: Vec<Step>,
    pub confirmations: Vec<String>,
    initial: BTreeMap<PathBuf, State>,
    parents: BTreeMap<PathBuf, Option<[u64; 2]>>,
}

#[derive(Debug)]
pub struct Failure {
    pub index: usize,
    pub reason: String,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Change {}: {}", self.index + 1, self.reason)
    }
}

impl std::error::Error for Failure {}

pub struct Applied {
    pub step: Step,
    pub baselines: BTreeMap<PathBuf, DiskState>,
    pub displaced: Vec<PathBuf>,
}

impl Applied {
    pub(crate) fn changed_disk(&self) -> bool {
        !matches!(
            self.step.operation,
            Operation::Text { .. } | Operation::Ignore
        ) || !self.displaced.is_empty()
    }

    pub fn touches(&self, path: &Path) -> bool {
        self.step.touches(path)
            || self
                .displaced
                .iter()
                .any(|p| relative_path(path, p).is_some())
    }
}

pub struct Outcome {
    pub applied: Vec<Applied>,
    pub failure: Option<Failure>,
    pub backups: Vec<PathBuf>,
    pub displaced: Vec<PathBuf>,
}

impl Outcome {
    pub(crate) fn summary(&self) -> String {
        let mut message = self.failure.as_ref().map_or_else(
            || "Workspace edit applied.".to_string(),
            |failure| format!("{failure}."),
        );
        let disk_steps: Vec<_> = self
            .applied
            .iter()
            .filter(|change| change.changed_disk())
            .map(|change| (change.step.index + 1).to_string())
            .collect();

        if !disk_steps.is_empty() {
            message.push_str(&format!(
                " Filesystem effects retained from changes {}.",
                disk_steps.join(", ")
            ));
        }

        if self
            .applied
            .iter()
            .any(|change| matches!(change.step.operation, Operation::Text { .. }))
        {
            message.push_str(" Applied text edits remain unsaved and undoable in editor buffers.");
        }

        for backup in &self.backups {
            message.push_str(&format!(" Retained backup: {}.", backup.display()));
        }
        message
    }

    pub fn response(&self) -> Value {
        match &self.failure {
            None => json!({"applied":true}),
            Some(f) => {
                json!({"applied":false,"failureReason": self.summary(), "failedChange":f.index})
            }
        }
    }
}

/// Prepare subscribed file-operation notifications on the commit worker. Preserve
/// operation order instead of grouping creates, renames and deletes by kind.
pub fn notifications(outcome: &Outcome, options: &Value) -> Vec<(String, Value)> {
    let mut filters: BTreeMap<&str, Vec<(globset::GlobMatcher, Option<String>)>> = BTreeMap::new();

    for kind in ["didCreate", "didRename", "didDelete"] {
        let compiled = options[kind]["filters"]
            .as_array()
            .into_iter()
            .flatten()
            .take(128)
            .filter_map(|filter| {
                if filter["scheme"].as_str().is_some_and(|s| s != "file") {
                    return None;
                }

                let pattern = &filter["pattern"];
                let glob = pattern["glob"].as_str()?;
                if glob.len() > 4096 {
                    return None;
                }

                let matcher = globset::GlobBuilder::new(glob)
                    .literal_separator(true)
                    .backslash_escape(true)
                    .case_insensitive(pattern["options"]["ignoreCase"] == true)
                    .build()
                    .ok()?
                    .compile_matcher();

                Some((matcher, pattern["matches"].as_str().map(str::to_owned)))
            })
            .collect();
        filters.insert(kind, compiled);
    }

    let mut notifications = Vec::new();
    let mut watched = Vec::new();

    for applied in &outcome.applied {
        let (name, paths, payload) = match &applied.step.operation {
            Operation::Create { path, .. } => (
                "didCreate",
                vec![path],
                json!({"uri":super::uri(path).unwrap_or_default()}),
            ),
            Operation::Rename { from, to, .. } => (
                "didRename",
                vec![from, to],
                json!({"oldUri":super::uri(from).unwrap_or_default(),"newUri":super::uri(to).unwrap_or_default()}),
            ),
            Operation::Delete { path } => (
                "didDelete",
                vec![path],
                json!({"uri":super::uri(path).unwrap_or_default()}),
            ),
            _ => continue,
        };
        let directory = applied
            .step
            .expected
            .first()
            .is_some_and(|(_, s)| matches!(s, State::Directory(..)));

        match &applied.step.operation {
            Operation::Create { path, .. } => {
                watched.push(json!({"uri":super::uri(path).unwrap_or_default(),"type":1}))
            }
            Operation::Rename { from, to, .. } => {
                let files: Vec<_> = if directory && !applied.baselines.is_empty() {
                    applied.baselines.keys().cloned().collect()
                } else {
                    vec![to.clone()]
                };

                for path in files {
                    let old = relative_path(&path, to)
                        .filter(|p| !p.as_os_str().is_empty())
                        .map_or_else(|| from.clone(), |suffix| from.join(suffix));
                    watched.push(json!({"uri":super::uri(&old).unwrap_or_default(),"type":3}));
                    watched.push(json!({"uri":super::uri(&path).unwrap_or_default(),"type":1}));
                }
            }
            Operation::Delete { path } => {
                let mut files = BTreeMap::new();
                if directory {
                    collect_baselines(path, applied.step.target_state(), &mut files);
                }
                if files.is_empty() {
                    watched.push(json!({"uri":super::uri(path).unwrap_or_default(),"type":3}));
                } else {
                    for file in files.keys() {
                        watched.push(json!({"uri":super::uri(file).unwrap_or_default(),"type":3}));
                    }
                }
            }
            _ => (),
        }

        if filters[name].iter().any(|(glob, kind)| {
            if kind
                .as_deref()
                .is_some_and(|k| k != if directory { "folder" } else { "file" })
            {
                return false;
            }

            paths
                .iter()
                .any(|path| glob.is_match(crate::paths::display_path(path).replace('\\', "/")))
        }) {
            notifications.push((format!("workspace/{name}Files"), json!({"files":[payload]})));
        }
    }

    if !watched.is_empty() {
        notifications.push((
            "workspace/didChangeWatchedFiles".into(),
            json!({"changes":watched}),
        ));
    }

    notifications
}
