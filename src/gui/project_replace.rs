//! One bounded replacement preview from the index and tracked document snapshots.
use crate::{
    config::NavigationConfig,
    files::{self, DiskState},
    lsp::{self, Encoding},
    navigation::ProjectIndex,
    paths, search,
};
use anyhow::{Context, Result, ensure};
use lsp_types::{Range, TextEdit};
use ropey::Rope;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_MATCHES: usize = 1_000;
const MAX_INPUT_BYTES: usize = 16 * 1024;
const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

pub struct OpenSource {
    pub id: u64,
    pub revision: u64,
    pub disk: Option<DiskState>,
    pub text: Rope,
}

pub struct Query {
    pub pattern: String,
    pub replacement: String,
    pub options: search::Options,
}

pub struct Scan {
    pub query: Query,
    pub open: BTreeMap<String, OpenSource>,
    pub index: Arc<ProjectIndex>,
    pub config: NavigationConfig,
}

pub struct Match {
    pub label: String,
    pub detail: String,
    pub selected: bool,
    pub path: PathBuf,
    edit: TextEdit,
}

struct File {
    disk: DiskState,
    open: Option<(u64, u64)>,
}

pub struct Preview {
    pub root: PathBuf,
    pub matches: Vec<Match>,
    pub truncated: bool,
    pub skipped: usize,
    files: BTreeMap<PathBuf, File>,
}

pub struct Selected {
    pub edit: Value,
    pub baselines: Vec<(PathBuf, DiskState)>,
}

impl Scan {
    pub fn run(self, cancelled: impl Fn() -> bool) -> Result<Preview> {
        let Query {
            pattern,
            replacement,
            options,
        } = &self.query;
        ensure!(!pattern.is_empty(), "A project search pattern is required");
        ensure!(
            pattern.len() <= MAX_INPUT_BYTES && replacement.len() <= MAX_INPUT_BYTES,
            "Search or replacement exceeds 16 KiB"
        );
        let regex = search::matcher(pattern, *options)?;
        let limit = self.config.max_results.min(MAX_MATCHES);
        let references = if options.regex {
            replacement.bytes().filter(|byte| *byte == b'$').count()
        } else {
            0
        };
        let mut output_left = MAX_OUTPUT_BYTES;
        let mut preview = Preview {
            root: self.index.root.clone(),
            matches: Vec::new(),
            truncated: self.index.truncated,
            skipped: self.index.skipped,
            files: BTreeMap::new(),
        };

        for item in self.index.files.iter() {
            ensure!(!cancelled(), "Project replacement cancelled");
            let Some(path) = item.path() else {
                continue;
            };
            let open = self.open.get(&paths::path_key(path));
            let (text, disk) = match source(path, open, self.config.grep_max_bytes) {
                Ok(source) => source,
                Err(_) => {
                    preview.skipped += 1;
                    continue;
                }
            };
            if text.chunks().any(|chunk| chunk.contains('\0')) {
                preview.skipped += 1;
                continue;
            }

            let before = preview.matches.len();
            let mut limit_reached = false;
            let text_snapshot = text.to_string();
            for captured in regex.captures_iter(&text_snapshot) {
                ensure!(!cancelled(), "Project replacement cancelled");
                if preview.matches.len() == limit {
                    limit_reached = true;
                    break;
                }

                let matched = captured.get(0).expect("regex capture zero");
                let possible_bytes = replacement
                    .len()
                    .saturating_add(references.saturating_mul(matched.len()));
                if possible_bytes > output_left {
                    limit_reached = true;
                    break;
                }
                let mut new_text = String::new();
                search::expand_replacement(&captured, replacement, options.regex, &mut new_text);
                output_left -= new_text.len();
                let start =
                    lsp::position(&text, text.byte_to_char(matched.start()), Encoding::Utf32);
                let end = lsp::position(&text, text.byte_to_char(matched.end()), Encoding::Utf32);
                let detail = format!("- {}\n+ {}", excerpt(matched.as_str()), excerpt(&new_text));
                preview.matches.push(Match {
                    label: format!("{}:{}:{}", item.label, start.line + 1, start.character + 1),
                    detail,
                    selected: true,
                    path: path.into(),
                    edit: TextEdit {
                        range: Range::new(start, end),
                        new_text,
                    },
                });
            }

            if preview.matches.len() > before {
                preview.files.insert(
                    path.into(),
                    File {
                        disk,
                        open: open.map(|o| (o.id, o.revision)),
                    },
                );
            }
            if limit_reached {
                preview.truncated = true;
                break;
            }
        }
        Ok(preview)
    }
}

impl Preview {
    pub fn select(&self, current: impl Fn(&Path) -> Option<(u64, u64)>) -> Result<Selected> {
        let mut by_file: BTreeMap<&Path, Vec<&TextEdit>> = BTreeMap::new();
        for row in self.matches.iter().filter(|row| row.selected) {
            by_file.entry(&row.path).or_default().push(&row.edit);
        }
        ensure!(!by_file.is_empty(), "Select at least one replacement");
        let mut baselines = Vec::new();
        let mut changes = Vec::new();
        for (path, edits) in by_file {
            let file = self
                .files
                .get(path)
                .context("Missing replacement file snapshot")?;
            ensure!(
                file.open == current(path),
                "Document changed since the preview: {}",
                path.display()
            );
            changes.push(json!({
                "textDocument": {"uri": lsp::uri(path)?, "version": file.open.map(|(_, revision)| revision)},
                "edits": edits,
            }));
            baselines.push((path.to_owned(), file.disk.clone()));
        }
        Ok(Selected {
            edit: json!({"documentChanges":changes}),
            baselines,
        })
    }
}

fn source(path: &Path, open: Option<&OpenSource>, limit: u64) -> Result<(Rope, DiskState)> {
    if let Some(open) = open {
        ensure!(
            open.text.len_bytes() as u64 <= limit,
            "Open document exceeds search limit"
        );
        let disk = open
            .disk
            .clone()
            .context("Open document has no verified disk baseline")?;
        return Ok((open.text.clone(), disk));
    }

    ensure!(
        std::fs::metadata(path)?.len() <= limit,
        "File exceeds search limit"
    );
    files::open_tracked(path)
}

fn excerpt(text: &str) -> String {
    text.chars()
        .take(160)
        .filter_map(|ch| match ch {
            '\n' => Some('↵'),
            '\r' => None,
            ch if ch.is_control() && ch != '\t' => Some('�'),
            ch => Some(ch),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_preview_reports_limits_and_observes_cancellation() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("one.txt"), "CAT Cat scatter\n").unwrap();
        let config = NavigationConfig {
            max_results: 1,
            ..Default::default()
        };
        let index = Arc::new(crate::navigation::build_index(
            project.path().into(),
            &config,
            || false,
        ));
        let scan = || Scan {
            query: Query {
                pattern: "cat".into(),
                replacement: "dog".into(),
                options: search::Options {
                    ignore_case: true,
                    whole_word: true,
                    regex: false,
                },
            },
            open: BTreeMap::new(),
            index: index.clone(),
            config: config.clone(),
        };
        let preview = scan().run(|| false).unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.matches.len(), 1);
        assert_eq!(preview.matches[0].detail, "- CAT\n+ dog");
        assert!(
            scan()
                .run(|| true)
                .err()
                .unwrap()
                .to_string()
                .contains("cancelled")
        );
    }
}
