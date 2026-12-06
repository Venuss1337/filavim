//! Revalidate approval and commit resource operations in order on the workspace worker.
use super::filesystem::{
    check_components, collect_baselines, commit_guards, directory_identity, matches_state,
    relative_path, rename_no_replace, same_object, scan_cancellable, writable,
};
use super::{
    Applied, ExpectedPaths, ExpectedResource, Failure, NOT_CANCELLED, Operation, Outcome, Plan,
    State, Step, remap_paths,
};
use crate::files::{self, DiskState};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// Commit only resource changes. Text remains in undoable, unsaved editor buffers.
/// Cross-resource atomicity is not promised. Failures retain the successful prefix
/// and any moved originals; no rollback overwrites potentially newer external data.
pub fn execute(plan: Plan) -> Outcome {
    execute_with_progress(plan, &NOT_CANCELLED, |_, _| {})
}

/// Report progress after each complete step. A failed step can still have disk effects.
pub fn execute_with_progress(
    plan: Plan,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Outcome {
    let mut execution = Execution::new(&plan, cancel);

    if cancel.load(Ordering::Relaxed) {
        execution.outcome.failure = Some(Failure {
            index: 0,
            reason: "Workspace edit cancelled before execution".into(),
        });
        return execution.outcome;
    }
    if let Err(failure) = verify_approved_plan(&plan, cancel) {
        execution.outcome.failure = Some(failure);
        return execution.outcome;
    }

    let total = plan.steps.len();
    for step in plan.steps {
        if cancel.load(Ordering::Relaxed) {
            execution.outcome.failure = Some(Failure {
                index: step.index,
                reason: "Workspace edit cancelled; completed prefix retained".into(),
            });
            break;
        }

        let completed = step.index + 1;
        if let Err(failure) = execution.apply_step(step) {
            execution.outcome.failure = Some(failure);
            break;
        }
        progress(completed, total);
    }

    execution.outcome
}

/// Check every original observation before the first disk mutation. Attribute a stale
/// observation to the earliest step that relied on it, including ignored operations.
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
            return Err(Failure::at(index, error));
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
            return Err(Failure::at(index, error));
        }
    }

    Ok(())
}

struct Execution<'a> {
    cancel: &'a AtomicBool,
    moving_directories: Vec<PathBuf>,
    committed_baselines: BTreeMap<PathBuf, DiskState>,
    outcome: Outcome,
}

/// Displacing an original and committing the requested operation are distinct effects.
/// Either can already be visible on disk when a later verification fails.
#[derive(Default)]
struct StepEffects {
    displaced: Vec<PathBuf>,
    operation_committed: bool,
}

impl<'a> Execution<'a> {
    fn new(plan: &Plan, cancel: &'a AtomicBool) -> Self {
        // A retained backup must not become a child of a later renamed/deleted directory.
        let moving_directories: Vec<_> = plan
            .steps
            .iter()
            .filter(|step| !matches!(step.operation, Operation::Text { .. } | Operation::Ignore))
            .flat_map(|step| step.expected.iter())
            .filter(|resource| matches!(resource.state, State::Directory(..)))
            .map(|resource| resource.path.clone())
            .collect();

        Self {
            cancel,
            moving_directories,
            committed_baselines: BTreeMap::new(),
            outcome: Outcome {
                applied: Vec::new(),
                failure: None,
                backups: Vec::new(),
                displaced: Vec::new(),
            },
        }
    }

    fn apply_step(&mut self, mut step: Step) -> Result<(), Failure> {
        let mut effects = StepEffects::default();
        let baselines = match self.commit_step(&step, &mut effects) {
            Ok(baselines) => baselines,
            Err(error) => {
                let failure = Failure::at(step.index, error);
                if effects.operation_committed || !effects.displaced.is_empty() {
                    if !effects.operation_committed {
                        // Only the displacement is replayed into the editor.
                        step.operation = Operation::Ignore;
                    }
                    self.record_applied(step, BTreeMap::new(), effects.displaced);
                }
                return Err(failure);
            }
        };

        match &step.operation {
            Operation::Rename { from, to, .. } => {
                remap_paths(&mut self.committed_baselines, from, to)
            }
            Operation::Delete { path } => {
                self.committed_baselines.retain(|p, _| !p.starts_with(path))
            }
            _ => (),
        }
        self.committed_baselines.extend(
            baselines
                .iter()
                .map(|(path, state)| (path.clone(), state.clone())),
        );
        self.record_applied(step, baselines, effects.displaced);
        Ok(())
    }

    fn record_applied(
        &mut self,
        step: Step,
        baselines: BTreeMap<PathBuf, DiskState>,
        displaced: Vec<PathBuf>,
    ) {
        self.outcome.displaced.extend(displaced.iter().cloned());
        self.outcome.applied.push(Applied {
            step,
            baselines,
            displaced,
        });
    }

    fn commit_step(
        &mut self,
        step: &Step,
        effects: &mut StepEffects,
    ) -> Result<BTreeMap<PathBuf, DiskState>> {
        for parent in &step.parents {
            let path = &parent.path;
            check_components(path)?;
            ensure!(
                directory_identity(path)? == parent.identity,
                "Resource parent identity changed: {}",
                path.display()
            );
        }

        // Keep the handles in this scope through the scans, the move and its post-commit check.
        let _commit_guards =
            commit_guards(step.expected.iter().map(|resource| resource.path.clone()))?;
        for resource in step.expected.iter() {
            self.verify_resource(step.index, resource)?;
        }

        let mut baselines = BTreeMap::new();
        match &step.operation {
            Operation::Text { path, .. } => {
                baselines.insert(path.clone(), files::disk_state(path)?);
            }
            Operation::Create { path, .. } => {
                let baseline = self.create(path, &step.expected.target.state, effects)?;
                baselines.insert(path.clone(), baseline);
            }
            Operation::Rename {
                from,
                to,
                case_only,
                ..
            } => {
                let after = self.rename(from, to, *case_only, &step.expected, effects)?;
                collect_baselines(to, &after, &mut baselines);
            }
            Operation::Delete { path } => {
                writable(path)?;
                self.retain_original(path, &step.expected.target.state, effects)?;
                effects.operation_committed = true;
            }
            Operation::Ignore => (),
        }
        Ok(baselines)
    }

    fn verify_resource(&self, index: usize, resource: &ExpectedResource) -> Result<()> {
        let path = &resource.path;
        let state = &resource.state;
        let committed = self.committed_baselines.get(path);
        if let Some(baseline) = committed {
            files::verify_state_cancellable(path, baseline, || {
                self.cancel.load(Ordering::Relaxed)
            })?;
        }

        let actual = scan_cancellable(path, &mut 0, self.cancel)?;

        if matches!(actual, State::Directory(..)) {
            let mut baselines = BTreeMap::new();
            collect_baselines(path, &actual, &mut baselines);

            for (child, baseline) in self
                .committed_baselines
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

        // A preceding rename can change creation time. Its observed disk baseline was
        // checked above; the simulated state must still describe the same object.
        let matches_expectation = if committed.is_some() {
            same_object(state, &actual)
        } else {
            matches_state(state, &actual)
        };
        ensure!(
            matches_expectation,
            "Resource changed before change {}: {}",
            index + 1,
            path.display()
        );

        Ok(())
    }

    fn create(
        &mut self,
        path: &Path,
        expected: &State,
        effects: &mut StepEffects,
    ) -> Result<DiskState> {
        writable(path)?;
        if path.exists() {
            self.retain_original(path, expected, effects)?;
        }

        files::verify_state(path, &DiskState::Missing)?;
        let temporary =
            tempfile::NamedTempFile::new_in(path.parent().context("No create parent")?)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist_noclobber(path)
            .map_err(|error| anyhow::anyhow!("Atomic create failed: {}", error.error))?;
        effects.operation_committed = true;

        let baseline = files::disk_state(path)?;
        ensure!(
            matches!(baseline, DiskState::Present { bytes: 0, .. }),
            "Created file changed at commit boundary; retained at destination"
        );

        Ok(baseline)
    }

    fn rename(
        &mut self,
        from: &Path,
        to: &Path,
        case_only: bool,
        expected: &ExpectedPaths,
        effects: &mut StepEffects,
    ) -> Result<State> {
        writable(from)?;
        writable(to)?;

        if case_only {
            // The retained original is also the staging path for a case-only rename.
            let staging = self.retain_original(from, &expected.target.state, effects)?;
            rename_no_replace(&staging.join("original"), to)?;
            effects.displaced.pop();

            if std::fs::remove_file(staging.join("SOURCE.txt")).is_ok()
                && std::fs::remove_dir(staging).is_ok()
            {
                self.outcome.backups.pop();
            }
        } else {
            if to.exists() {
                let destination = expected
                    .rename_destination
                    .as_deref()
                    .context("Missing approved rename destination")?;
                self.retain_original(to, &destination.state, effects)?;
            }

            ensure!(
                !to.exists(),
                "Rename destination changed at commit boundary"
            );
            rename_no_replace(from, to)?;
        }

        effects.operation_committed = true;
        let after = scan_cancellable(to, &mut 0, self.cancel)?;
        ensure!(
            same_object(&expected.target.state, &after),
            "Renamed object changed at commit boundary; retained at destination"
        );
        Ok(after)
    }

    fn retain_original(
        &mut self,
        path: &Path,
        expected: &State,
        effects: &mut StepEffects,
    ) -> Result<&Path> {
        let parent = path
            .parent()
            .context("No backup parent")?
            .ancestors()
            .find(|parent| {
                !self
                    .moving_directories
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
        self.outcome.backups.push(directory);
        let retained = self
            .outcome
            .backups
            .last()
            .expect("just retained the backup");
        effects.displaced.push(path.to_path_buf());
        ensure!(
            same_object(
                expected,
                &scan_cancellable(&retained.join("original"), &mut 0, self.cancel)?
            ),
            "Resource changed at commit boundary; moved version preserved in backup"
        );

        Ok(retained)
    }
}
