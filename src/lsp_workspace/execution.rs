//! Revalidate approval and commit resource operations in order on the workspace worker.
use super::filesystem::{
    check_components, collect_baselines, commit_guards, directory_identity, matches_state,
    relative_path, rename_no_replace, same_object, scan_cancellable, writable,
};
use super::remap_paths;
use super::{Applied, Failure, NOT_CANCELLED, Operation, Outcome, Plan, State};
use crate::files::{self, DiskState};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

fn backup(
    path: &Path,
    expected: &State,
    moving_directories: &[PathBuf],
    backups: &mut Vec<PathBuf>,
    displaced: &mut Vec<PathBuf>,
    cancel: &AtomicBool,
) -> Result<()> {
    let parent = path
        .parent()
        .context("No backup parent")?
        .ancestors()
        .find(|parent| {
            !moving_directories
                .iter()
                .any(|directory| relative_path(parent, directory).is_some())
        })
        .context("No backup location outside affected directories")?;
    check_components(parent)?;
    let directory = tempfile::Builder::new()
        .prefix(".filavim-lsp-backup-")
        .tempdir_in(parent)?;
    let mut manifest = std::fs::File::create(directory.path().join("SOURCE.txt"))?;
    manifest.write_all(path.to_string_lossy().as_bytes())?;
    manifest.sync_all()?;
    rename_no_replace(path, &directory.path().join("original"))?;
    // From this point the directory owns the original. Keep it even if subsequent
    // verification or cancellation fails.
    let directory = directory.keep();
    backups.push(directory.clone());
    displaced.push(path.to_path_buf());
    ensure!(
        same_object(
            expected,
            &scan_cancellable(&directory.join("original"), &mut 0, cancel)?
        ),
        "Resource changed at commit boundary; moved version preserved in backup"
    );

    Ok(())
}

/// Commit only resource changes. Text remains in undoable, unsaved editor buffers.
/// Cross-resource atomicity is not promised. Failures retain the successful prefix
/// and any moved originals; no rollback overwrites potentially newer external data.
pub fn execute(plan: Plan) -> Outcome {
    execute_with_progress(plan, &NOT_CANCELLED, |_, _| {})
}

/// Check the identities captured at approval before the first disk mutation.
fn verify_approved_plan(plan: &Plan, cancel: &AtomicBool) -> Result<(), Failure> {
    for (path, id) in &plan.baseline.parents {
        let result = (|| -> Result<()> {
            check_components(path)?;
            ensure!(
                directory_identity(path)? == *id,
                "Parent directory identity changed while awaiting approval: {}",
                path.display()
            );
            Ok(())
        })();

        if let Err(error) = result {
            let index = plan
                .steps
                .iter()
                .find(|step| {
                    step.expected
                        .iter()
                        .any(|resource| relative_path(&resource.path, path).is_some())
                })
                .map_or(0, |s| s.index);
            return Err(Failure {
                index,
                reason: format!("{error:#}"),
            });
        }
    }

    for (path, state) in &plan.baseline.resources {
        let result = (|| -> Result<()> {
            ensure!(
                matches_state(state, &scan_cancellable(path, &mut 0, cancel)?),
                "Filesystem changed while awaiting approval: {}",
                path.display()
            );
            Ok(())
        })();

        if let Err(error) = result {
            let index = plan
                .steps
                .iter()
                .find(|s| s.expected.iter().any(|resource| resource.path == *path))
                .map_or(0, |s| s.index);
            return Err(Failure {
                index,
                reason: format!("{error:#}"),
            });
        }
    }

    Ok(())
}

pub fn execute_with_progress(
    plan: Plan,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Outcome {
    // A retained backup must not become a child of a later renamed/deleted directory.
    let moving_directories: Vec<_> = plan
        .steps
        .iter()
        .filter(|step| !matches!(step.operation, Operation::Text { .. } | Operation::Ignore))
        .flat_map(|step| step.expected.iter())
        .filter(|resource| matches!(resource.state, State::Directory(..)))
        .map(|resource| resource.path.clone())
        .collect();
    let total = plan.steps.len();
    let mut outcome = Outcome {
        applied: Vec::new(),
        failure: None,
        backups: Vec::new(),
        displaced: Vec::new(),
    };

    if cancel.load(Ordering::Relaxed) {
        outcome.failure = Some(Failure {
            index: 0,
            reason: "Workspace edit cancelled before execution".into(),
        });
        return outcome;
    }

    if let Err(failure) = verify_approved_plan(&plan, cancel) {
        outcome.failure = Some(failure);
        return outcome;
    }

    let mut committed_baselines: BTreeMap<PathBuf, DiskState> = BTreeMap::new();

    for step in plan.steps {
        if cancel.load(Ordering::Relaxed) {
            outcome.failure = Some(Failure {
                index: step.index,
                reason: "Workspace edit cancelled; completed prefix retained".into(),
            });
            break;
        }

        let mut operation_committed = false;
        let displaced_start = outcome.displaced.len();
        let result = (|| -> Result<BTreeMap<PathBuf, DiskState>> {
            for parent in &step.parents {
                let path = &parent.path;
                check_components(path)?;
                ensure!(
                    directory_identity(path)? == parent.identity,
                    "Resource parent identity changed: {}",
                    path.display()
                );
            }

            let _commit_guards =
                commit_guards(step.expected.iter().map(|resource| resource.path.clone()))?;

            for resource in step.expected.iter() {
                let path = &resource.path;
                let state = &resource.state;
                let has_committed_baseline = if let Some(baseline) = committed_baselines.get(path) {
                    files::verify_state_cancellable(path, baseline, || {
                        cancel.load(Ordering::Relaxed)
                    })?;
                    true
                } else {
                    false
                };

                let actual = scan_cancellable(path, &mut 0, cancel)?;

                if matches!(actual, State::Directory(..)) {
                    let mut baselines = BTreeMap::new();
                    collect_baselines(path, &actual, &mut baselines);

                    for (child, baseline) in committed_baselines
                        .iter()
                        .filter(|(child, _)| relative_path(child, path).is_some())
                    {
                        ensure!(
                            baselines.get(child) == Some(baseline),
                            "Changed resource inside directory: {}",
                            child.display()
                        );
                    }
                }

                ensure!(
                    if has_committed_baseline {
                        same_object(state, &actual)
                    } else {
                        matches_state(state, &actual)
                    },
                    "Resource changed before change {}: {}",
                    step.index + 1,
                    path.display()
                );
            }

            let mut baselines = BTreeMap::new();

            match &step.operation {
                Operation::Text { path, .. } => {
                    baselines.insert(path.clone(), files::disk_state(path)?);
                }
                Operation::Create { path, .. } => {
                    writable(path)?;

                    if path.exists() {
                        backup(
                            path,
                            &step.expected.target.state,
                            &moving_directories,
                            &mut outcome.backups,
                            &mut outcome.displaced,
                            cancel,
                        )?;
                    }

                    files::verify_state(path, &DiskState::Missing)?;
                    let temporary = tempfile::NamedTempFile::new_in(
                        path.parent().context("No create parent")?,
                    )?;
                    temporary.as_file().sync_all()?;
                    temporary.persist_noclobber(path).map_err(|error| {
                        anyhow::anyhow!("Atomic create failed: {}", error.error)
                    })?;
                    operation_committed = true;
                    let baseline = files::disk_state(path)?;
                    ensure!(
                        matches!(baseline, DiskState::Present { bytes: 0, .. }),
                        "Created file changed at commit boundary; retained at destination"
                    );
                    baselines.insert(path.clone(), baseline);
                }
                Operation::Rename {
                    from,
                    to,
                    case_only,
                    ..
                } => {
                    writable(from)?;
                    writable(to)?;

                    if *case_only {
                        backup(
                            from,
                            &step.expected.target.state,
                            &moving_directories,
                            &mut outcome.backups,
                            &mut outcome.displaced,
                            cancel,
                        )?;
                        let staging = outcome.backups.last().unwrap().clone();
                        rename_no_replace(&staging.join("original"), to)?;
                        outcome.displaced.pop();

                        if std::fs::remove_file(staging.join("SOURCE.txt")).is_ok()
                            && std::fs::remove_dir(&staging).is_ok()
                        {
                            outcome.backups.pop();
                        }
                    } else {
                        if to.exists() {
                            backup(
                                to,
                                &step
                                    .expected
                                    .rename_destination
                                    .as_ref()
                                    .context("Missing approved rename destination")?
                                    .state,
                                &moving_directories,
                                &mut outcome.backups,
                                &mut outcome.displaced,
                                cancel,
                            )?;
                        }

                        ensure!(
                            !to.exists(),
                            "Rename destination changed at commit boundary"
                        );
                        rename_no_replace(from, to)?;
                    }

                    operation_committed = true;
                    let after = scan_cancellable(to, &mut 0, cancel)?;
                    ensure!(
                        same_object(&step.expected.target.state, &after),
                        "Renamed object changed at commit boundary; retained at destination"
                    );
                    collect_baselines(to, &after, &mut baselines);
                }
                Operation::Delete { path } => {
                    writable(path)?;
                    backup(
                        path,
                        &step.expected.target.state,
                        &moving_directories,
                        &mut outcome.backups,
                        &mut outcome.displaced,
                        cancel,
                    )?;
                    operation_committed = true;
                }
                Operation::Ignore => (),
            }

            Ok(baselines)
        })();

        match result {
            Ok(baselines) => {
                match &step.operation {
                    Operation::Rename { from, to, .. } => {
                        remap_paths(&mut committed_baselines, from, to)
                    }
                    Operation::Delete { path } => {
                        committed_baselines.retain(|p, _| !p.starts_with(path))
                    }
                    _ => (),
                }

                committed_baselines.extend(baselines.clone());
                let completed = step.index + 1;
                outcome.applied.push(Applied {
                    step,
                    baselines,
                    displaced: outcome.displaced[displaced_start..].to_vec(),
                });
                progress(completed, total);
            }
            Err(error) => {
                outcome.failure = Some(Failure {
                    index: step.index,
                    reason: format!("{error:#}"),
                });

                // A failed operation may already have moved an original into a backup.
                // Reconcile that displacement even if the requested operation never committed.
                if operation_committed || outcome.displaced.len() > displaced_start {
                    let mut step = step;
                    if !operation_committed {
                        step.operation = Operation::Ignore;
                    }
                    outcome.applied.push(Applied {
                        step,
                        baselines: BTreeMap::new(),
                        displaced: outcome.displaced[displaced_start..].to_vec(),
                    });
                }

                break;
            }
        }
    }

    outcome
}
