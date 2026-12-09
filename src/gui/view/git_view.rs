//! Native Git choices act on working-tree or index data through the Git worker path.
use super::*;
use crate::{
    git::{self, Event, Job},
    gui::services::{Choice, GitChoice, Row},
    paths,
};

impl EditorView {
    pub(super) fn git(&mut self, command: &str, arg: &str, cx: &mut Context<Self>) {
        let root = self.services.root.clone();
        let job = match command {
            "GitStatus" | "GitChanges" => status_job(root),
            "GitCommit" if arg.trim().is_empty() => {
                self.model.editor.set_mode(Mode::Command);
                self.model.editor.command = "GitCommit ".into();
                self.reconcile_editor_state(cx);
                return;
            }
            "GitCommit" => Job::Commit {
                root,
                message: arg.into(),
            },
            _ => {
                let Some(path) = self.model.editor.buffer.path.clone() else {
                    self.model
                        .editor
                        .notify("Open a Git-tracked path or use :GitChanges", true);
                    return;
                };
                if command == "GitDiff" {
                    Job::Diff {
                        root,
                        path,
                        staged: arg == "staged",
                    }
                } else {
                    Job::Stage {
                        root,
                        path,
                        undo: command == "GitUnstage",
                    }
                }
            }
        };
        self.run_git(job, cx);
    }

    pub(super) fn git_selection(&mut self, choice: GitChoice, cx: &mut Context<Self>) {
        let root = self.services.root.clone();
        let job = match choice {
            GitChoice::Commit => {
                self.git("GitCommit", "", cx);
                return;
            }
            GitChoice::Refresh => status_job(root),
            GitChoice::File { path, status } => {
                self.show_git_file(path, &status, cx);
                return;
            }
            GitChoice::Diff { path, staged } => Job::Diff { root, path, staged },
            GitChoice::Stage { path, undo } => Job::Stage { root, path, undo },
            GitChoice::Hunk { path, patch, undo } => Job::Hunk {
                root,
                path,
                patch: patch.to_string(),
                undo,
            },
        };
        self.run_git(job, cx);
    }

    fn show_git_file(&mut self, path: PathBuf, status: &str, cx: &mut Context<Self>) {
        let dirty = self
            .model
            .find(&path)
            .and_then(|id| self.model.get(id))
            .is_some_and(|editor| editor.buffer.dirty());
        let index = status.starts_with(|code| code != ' ' && code != '?' && code != '!');
        let working = status
            .as_bytes()
            .get(1)
            .is_some_and(|code| *code != b' ' && *code != b'!');
        let mut rows = Vec::new();
        if working {
            rows.push(row(
                "View working-tree diff",
                "",
                GitChoice::Diff {
                    path: path.clone(),
                    staged: false,
                },
            ));
            rows.push(row(
                "Stage saved file",
                "Stages the working-tree file",
                GitChoice::Stage {
                    path: path.clone(),
                    undo: false,
                },
            ));
        }
        if index {
            rows.push(row(
                "View staged diff",
                "",
                GitChoice::Diff {
                    path: path.clone(),
                    staged: true,
                },
            ));
            rows.push(row(
                "Unstage file",
                "Changes only the Git index",
                GitChoice::Stage {
                    path: path.clone(),
                    undo: true,
                },
            ));
        }
        rows.push(row("Back to Git changes", "", GitChoice::Refresh));
        let suffix = if dirty {
            " · Editor buffer has unsaved changes"
        } else {
            ""
        };
        self.services
            .show(&self.model, &format!("{}{suffix}", path.display()), rows);
        cx.notify();
    }

    fn run_git(&mut self, job: Job, cx: &mut Context<Self>) {
        if self.tool_busy {
            self.model
                .editor
                .notify("Wait for the current tool operation", true);
            return;
        }
        if !self.model.editor.config.git.enabled {
            self.model
                .editor
                .notify("Git is disabled in configuration", true);
            return;
        }

        let origin = self.services.root.clone();
        self.tool_busy = true;
        self.model.editor.notify("Running Git operation", false);
        let task = cx
            .background_executor()
            .spawn(async move { git::execute(job).map(git_rows) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.tool_busy = false;
                match result {
                    Ok((title, rows))
                        if paths::path_key(&origin) == paths::path_key(&v.services.root) =>
                    {
                        v.model.editor.notify(&title, false);
                        if !rows.is_empty() {
                            v.services.show(&v.model, &title, rows);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => v.model.editor.notify(format!("{error:#}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn status_job(root: PathBuf) -> Job {
    Job::Refresh {
        root,
        path: None,
        text: None,
        revision: 0,
    }
}

fn row(label: &str, detail: &str, choice: GitChoice) -> Row {
    Row {
        label: label.into(),
        detail: detail.into(),
        choice: Choice::Git(choice),
    }
}

fn git_rows(event: Event) -> (String, Vec<Row>) {
    match event {
        Event::State { state, .. } => {
            let count = state.files.len();
            let title = format!(
                "Git · {} · {count} changed file(s) · Index / working tree{}",
                state.branch,
                if count > 2000 {
                    " · first 2000 shown"
                } else {
                    ""
                }
            );
            let mut rows: Vec<_> = state
                .files
                .into_iter()
                .take(2000)
                .map(|(path, status)| {
                    // The picker shows the status code as a badge beside the path.
                    let relative = path.strip_prefix(&state.root).unwrap_or(&path);
                    let label = relative.display().to_string();
                    row(&label, "", GitChoice::File { path, status })
                })
                .collect();
            rows.push(row("Refresh Git changes", "", GitChoice::Refresh));
            rows.push(row(
                "Commit staged changes",
                "Only the index is committed",
                GitChoice::Commit,
            ));
            (title, rows)
        }
        Event::Diff(state) => {
            let source = if state.staged {
                "Staged"
            } else {
                "Working-tree"
            };
            let Some(path) = state.path else {
                return ("Diff path is unavailable".into(), Vec::new());
            };
            let count = state.hunks.len();
            let title = if count == 0 {
                format!("{source} diff · No text hunks")
            } else {
                format!(
                    "{source} diff · Enter updates selected hunk · F1 previews{}",
                    if count > 200 {
                        " · first 200 shown"
                    } else {
                        ""
                    }
                )
            };
            let mut rows: Vec<_> = state
                .hunks
                .into_iter()
                .take(200)
                .map(|hunk| {
                    let operation = if state.staged { "Unstage" } else { "Stage" };
                    let detail: String = hunk.patch.chars().take(8192).collect();
                    row(
                        &format!("{operation} {}", hunk.title),
                        &detail,
                        GitChoice::Hunk {
                            path: path.clone(),
                            patch: hunk.patch.into(),
                            undo: state.staged,
                        },
                    )
                })
                .collect();
            rows.push(row("Back to Git changes", "", GitChoice::Refresh));
            (title, rows)
        }
        Event::Message(message) => (
            message.chars().take(8192).collect(),
            vec![row("Refresh Git changes", "", GitChoice::Refresh)],
        ),
        Event::Previous { .. } => ("Git operation completed".into(), Vec::new()),
    }
}
