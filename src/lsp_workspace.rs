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
pub(crate) use filesystem::create_directory;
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
struct ExpectedResource {
    path: PathBuf,
    state: State,
}

#[derive(Clone)]
struct ExpectedPaths {
    target: ExpectedResource,
    // An ignored rename still depends on the state at both names.
    rename_destination: Option<Box<ExpectedResource>>,
}

impl ExpectedPaths {
    fn single(path: PathBuf, state: State) -> Self {
        Self {
            target: ExpectedResource { path, state },
            rename_destination: None,
        }
    }

    fn iter(&self) -> impl Iterator<Item = &ExpectedResource> {
        std::iter::once(&self.target).chain(self.rename_destination.as_deref())
    }
}

type DirectoryIdentity = Option<[u64; 2]>;

#[derive(Clone)]
struct ExpectedParent {
    path: PathBuf,
    identity: DirectoryIdentity,
}

#[derive(Clone)]
pub struct Step {
    pub index: usize,
    pub summary: String,
    pub operation: Operation,
    expected: ExpectedPaths,
    parents: Vec<ExpectedParent>,
}

impl Step {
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

/// Original observations authorized by approval, before any simulated changes.
struct ApprovalBaseline {
    resources: BTreeMap<PathBuf, State>,
    parents: BTreeMap<PathBuf, DirectoryIdentity>,
}

/// Ordered steps and the observations the worker must revalidate after approval.
pub struct Plan {
    pub steps: Vec<Step>,
    pub confirmations: Vec<String>,
    baseline: ApprovalBaseline,
}

impl ApprovalBaseline {
    /// Search previews authorize the specific file states that produced their text ranges.
    pub(crate) fn require_file_baselines(
        &self,
        expected: &[(PathBuf, DiskState)],
    ) -> Result<(), Failure> {
        for (path, baseline) in expected {
            let resource = self.resources.iter().find(|(actual, _)| {
                relative_path(actual, path).is_some_and(|suffix| suffix.as_os_str().is_empty())
            });
            if !matches!(resource, Some((_, State::File(actual))) if actual == baseline) {
                return Err(Failure {
                    index: 0,
                    reason: format!(
                        "File changed since the replacement preview: {}",
                        path.display()
                    ),
                });
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Failure {
    pub index: usize,
    pub reason: String,
}

impl Failure {
    fn at(index: usize, error: anyhow::Error) -> Self {
        Self {
            index,
            reason: format!("{error:#}"),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Change {}: {}", self.index + 1, self.reason)
    }
}

impl std::error::Error for Failure {}

/// One change to reconcile. Displaced paths must be detached from their open buffers
/// before replaying the operation. An overwrite can displace a file even if its rename fails.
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

/// Effects in execution order, including any irreversible part of the failing change.
/// Baselines and backup locations describe what the worker actually observed on disk.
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

        if self.applied.iter().any(|change| {
            matches!(change.step.operation, Operation::Ignore) && !change.displaced.is_empty()
        }) {
            message.push_str(
                " An original was displaced before its requested operation could complete.",
            );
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

fn remap_paths<T>(map: &mut BTreeMap<PathBuf, T>, from: &Path, to: &Path) {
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
        let directory = matches!(applied.step.expected.target.state, State::Directory(..));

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
                    collect_baselines(path, &applied.step.expected.target.state, &mut files);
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
