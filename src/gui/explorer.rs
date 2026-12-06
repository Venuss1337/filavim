//! Original ignore-aware indexing and tree projection, evaluated away from GPUI.
use crate::{
    background::LatestWorker,
    config::NavigationConfig,
    navigation::{self, ProjectIndex, TreeJob, TreeRow},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct Explorer {
    pub root: PathBuf,
    pub visible: bool,
    pub focused: bool,
    pub selected: usize,
    reveal: Option<PathBuf>,
    pub width: f32,
    pub rows: Vec<TreeRow>,
    pub expanded: BTreeSet<PathBuf>,
    pub index: Option<Arc<ProjectIndex>>,
    indexer: Option<LatestWorker<(PathBuf, NavigationConfig), Arc<ProjectIndex>>>,
    projector: Option<LatestWorker<TreeJob, Vec<TreeRow>>>,
}

impl Explorer {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            visible: false,
            focused: false,
            selected: 0,
            reveal: None,
            width: 250.,
            rows: Vec::new(),
            expanded: BTreeSet::new(),
            index: None,
            indexer: None,
            projector: None,
        }
    }

    pub fn open(&mut self, root: PathBuf, config: NavigationConfig) {
        self.root = root.clone();
        self.index = None;
        self.rows.clear();
        self.expanded.clear();
        self.selected = 0;
        self.reveal = None;
        self.visible = true;

        if let Some(projector) = &self.projector {
            projector.cancel();
        }
        let indexer = self.indexer.get_or_insert_with(|| {
            LatestWorker::new(|(root, config), cancel| {
                Arc::new(navigation::build_index(root, &config, || {
                    cancel.cancelled()
                }))
            })
        });
        indexer.submit((root, config));
    }

    pub fn refresh(&mut self, config: NavigationConfig) {
        if let Some(indexer) = &self.indexer {
            indexer.submit((self.root.clone(), config));
        }
    }

    fn schedule_tree_projection(&mut self) {
        if let Some(index) = &self.index {
            self.projector
                .get_or_insert_with(|| LatestWorker::new(navigation::tree))
                .submit(TreeJob {
                    index: index.clone(),
                    expanded: self.expanded.clone(),
                });
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;

        if let Some(index) = self.indexer.as_ref().and_then(|w| w.poll())
            && index.root == self.root
        {
            self.index = Some(index);
            self.schedule_tree_projection();
            changed = true;
        }

        if let Some(rows) = self.projector.as_ref().and_then(|w| w.poll()) {
            let preferred = self
                .reveal
                .take()
                .or_else(|| self.selected_entry().map(|row| row.entry.relative.clone()));
            self.rows = rows;
            self.selected = preferred
                .and_then(|path| self.rows.iter().position(|row| row.entry.relative == path))
                .unwrap_or_else(|| self.selected.min(self.rows.len().saturating_sub(1)));
            changed = true;
        }

        changed
    }

    pub fn selected_entry(&self) -> Option<&TreeRow> {
        self.rows.get(self.selected)
    }

    pub fn reveal(&mut self, path: &Path) -> bool {
        let Some(relative) = crate::lsp::workspace::relative_path(path, &self.root) else {
            return false;
        };

        self.visible = true;
        self.focused = true;
        self.expand_to(&relative);
        self.reveal = Some(relative);
        self.schedule_tree_projection();
        true
    }

    fn expand_to(&mut self, relative: &Path) {
        self.expanded.extend(
            relative
                .ancestors()
                .skip(1)
                .filter(|path| !path.as_os_str().is_empty())
                .map(Path::to_path_buf),
        );
    }

    pub fn rename_path(&mut self, from: &Path, to: &Path) {
        let relative = |path| crate::lsp::workspace::relative_path(path, &self.root);
        let (Some(from), Some(to)) = (relative(from), relative(to)) else {
            return;
        };
        let remap = |path: &Path| {
            path.strip_prefix(&from).ok().map(|suffix| {
                if suffix.as_os_str().is_empty() {
                    to.clone()
                } else {
                    to.join(suffix)
                }
            })
        };
        self.reveal = self
            .selected_entry()
            .and_then(|row| remap(&row.entry.relative));
        self.expanded = std::mem::take(&mut self.expanded)
            .into_iter()
            .map(|path| remap(&path).unwrap_or(path))
            .collect();
    }

    pub fn move_tree(&mut self, expand: bool) {
        let Some(row) = self.selected_entry() else {
            return;
        };
        let relative = row.entry.relative.clone();
        let (directory, expanded, depth) = (row.entry.directory, row.expanded, row.depth);
        if expand {
            if directory && self.expanded.insert(relative) {
                self.schedule_tree_projection();
            } else if expanded
                && self
                    .rows
                    .get(self.selected + 1)
                    .is_some_and(|next| next.depth > depth)
            {
                self.selected += 1;
            }
        } else if self.expanded.remove(&relative) {
            self.schedule_tree_projection();
        } else if let Some(parent) = relative.parent()
            && let Some(index) = self
                .rows
                .iter()
                .position(|row| row.entry.relative == parent)
        {
            self.selected = index;
        }
    }

    pub fn activate(&mut self, i: usize) -> Option<PathBuf> {
        self.selected = i;
        let row = self.rows.get(i)?;

        if row.entry.directory {
            let path = row.entry.relative.clone();
            if !self.expanded.remove(&path) {
                self.expanded.insert(path);
            }
            self.schedule_tree_projection();
            None
        } else {
            Some(row.entry.path.clone())
        }
    }
}
