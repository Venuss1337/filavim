//! Local recents and session metadata. A session never serializes buffer contents.
use super::{
    documents::Documents,
    panes::{Layout, Pane, PaneId, Panes, ViewPosition},
};
use crate::{buffer::Buffer, files, paths};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
};

const MAX_RECENTS: usize = 64;
const MAX_TABS: usize = 64;
const MAX_STATE_BYTES: u64 = 512 * 1024;
const MAX_SESSION_TEXT: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RecentKind {
    File,
    Project,
}

impl RecentKind {
    pub fn available(self, path: &Path) -> bool {
        match self {
            Self::File => path.is_file(),
            Self::Project => path.is_dir(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectState {
    files: Vec<PathBuf>,
    projects: Vec<PathBuf>,
    pub session: Option<Session>,
}

impl ProjectState {
    pub fn read(path: &Path) -> Result<Self> {
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        ensure!(
            file.metadata()?.len() <= MAX_STATE_BYTES,
            "Project history exceeds its size limit"
        );
        let mut state: Self = serde_json::from_reader(BufReader::new(file).take(MAX_STATE_BYTES))?;
        for entries in [&mut state.files, &mut state.projects] {
            entries.retain(|entry| entry.is_absolute());
            entries.truncate(MAX_RECENTS);
        }
        Ok(state)
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .context("Project state has no parent directory")?;
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(temporary.as_file_mut(), self)?;
        ensure!(
            temporary.as_file().metadata()?.len() <= MAX_STATE_BYTES,
            "Project history exceeds its size limit"
        );
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    /// Fold activity that occurred while reading history into the loaded state.
    /// Iterate oldest first so recording retains the new visit order and per-list bounds.
    pub fn reconcile_startup(&mut self, pending: Self, clear_recents: bool) -> bool {
        let changed = clear_recents
            || !pending.files.is_empty()
            || !pending.projects.is_empty()
            || pending.session.is_some();
        if clear_recents {
            self.clear();
        }

        for path in pending.files.into_iter().rev() {
            self.record(RecentKind::File, path);
        }
        for path in pending.projects.into_iter().rev() {
            self.record(RecentKind::Project, path);
        }

        if pending.session.is_some() {
            self.session = pending.session;
        }

        changed
    }

    pub fn recent(&self, kind: RecentKind) -> &[PathBuf] {
        match kind {
            RecentKind::File => &self.files,
            RecentKind::Project => &self.projects,
        }
    }

    fn entries(&mut self, kind: RecentKind) -> &mut Vec<PathBuf> {
        match kind {
            RecentKind::File => &mut self.files,
            RecentKind::Project => &mut self.projects,
        }
    }

    pub fn record(&mut self, kind: RecentKind, path: PathBuf) -> bool {
        let entries = self.entries(kind);
        if entries.first().is_some_and(|first| first == &path) {
            return false;
        }
        let key = paths::path_key(&path);
        entries.retain(|entry| paths::path_key(entry) != key);
        entries.insert(0, path);
        entries.truncate(MAX_RECENTS);
        true
    }

    pub fn remove(&mut self, kind: RecentKind, path: &Path) {
        let key = paths::path_key(path);
        self.entries(kind)
            .retain(|entry| paths::path_key(entry) != key);
    }

    pub fn clear(&mut self) {
        self.files.clear();
        self.projects.clear();
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    version: u8,
    pub root: PathBuf,
    tabs: Vec<SavedTab>,
    layout: Layout,
    active: PaneId,
    panes: BTreeMap<PaneId, SavedPane>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Position {
    cursor: usize,
    top: usize,
    left: usize,
}

impl From<ViewPosition> for Position {
    fn from(view: ViewPosition) -> Self {
        Self {
            cursor: view.cursor,
            top: view.top,
            left: view.left,
        }
    }
}

impl Position {
    fn view(self) -> ViewPosition {
        ViewPosition {
            cursor: self.cursor,
            top: self.top,
            left: self.left.min(10_000_000),
            ..Default::default()
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedTab {
    path: PathBuf,
    position: Position,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedPane {
    tab: Option<usize>,
    position: Position,
}

pub struct LoadedSession {
    pub session: Session,
    buffers: Vec<Option<Buffer>>,
    pub missing: usize,
}

impl Session {
    pub fn capture(root: &Path, docs: &Documents) -> Self {
        let mut tab_ids = BTreeMap::new();
        let mut tabs = Vec::new();
        for id in &docs.order {
            if let Some(editor) = docs.get(*id)
                && let Some(path) = &editor.buffer.path
            {
                tab_ids.insert(*id, tabs.len());
                tabs.push(SavedTab {
                    path: path.clone(),
                    position: ViewPosition::capture(editor).into(),
                });
                if tabs.len() == MAX_TABS {
                    break;
                }
            }
        }

        let panes = docs
            .panes
            .iter()
            .filter_map(|(id, pane)| {
                let editor = docs.get(pane.document)?;
                let mut view = pane
                    .position
                    .unwrap_or_else(|| ViewPosition::capture(editor));
                if id == docs.panes.active() {
                    view = ViewPosition::capture(editor);
                } else {
                    view.rebase(&editor.buffer);
                }
                Some((
                    id,
                    SavedPane {
                        tab: tab_ids.get(&pane.document).copied(),
                        position: view.into(),
                    },
                ))
            })
            .collect();

        Self {
            version: 1,
            root: root.into(),
            tabs,
            layout: docs.panes.layout().clone(),
            active: docs.panes.active(),
            panes,
        }
    }

    pub fn load(self) -> Result<LoadedSession> {
        ensure!(self.version == 1, "Unsupported session version");
        ensure!(
            self.tabs.len() <= MAX_TABS && self.panes.len() <= super::panes::MAX_PANES,
            "Saved session exceeds its tab or pane limit"
        );
        ensure!(
            self.root.is_absolute() && self.root.is_dir(),
            "Saved project is unavailable: {}",
            self.root.display()
        );

        let mut text_bytes = 0;
        let mut missing = 0;
        let mut buffers = Vec::with_capacity(self.tabs.len());
        for tab in &self.tabs {
            let read = || -> Result<Buffer> {
                ensure!(tab.path.is_absolute(), "Relative session file path");
                let path = files::resolve_path(&tab.path)?;
                let size = fs::metadata(&path)?.len();
                ensure!(
                    text_bytes + size <= MAX_SESSION_TEXT,
                    "Session exceeds its text budget"
                );
                let (text, baseline) = files::open_tracked(&path)?;
                let mut buffer = Buffer::new(text, Some(path));
                buffer.disk_state = Some(baseline);
                buffer.indentation = crate::editing::detect(&buffer.text);
                Ok(buffer)
            };

            match read() {
                Ok(buffer) => {
                    text_bytes += buffer.text.len_bytes() as u64;
                    buffers.push(Some(buffer));
                }
                Err(_) => {
                    missing += 1;
                    buffers.push(None);
                }
            }
        }
        Ok(LoadedSession {
            session: self,
            buffers,
            missing,
        })
    }
}

impl LoadedSession {
    pub fn documents(&mut self, previous: &Documents) -> Result<Documents> {
        let mut docs = previous.fresh_session()?;
        let scratch = docs.id();
        let mut ids = Vec::new();
        for (buffer, tab) in self.buffers.iter_mut().zip(&self.session.tabs) {
            let Some(buffer) = buffer.take() else {
                ids.push(None);
                continue;
            };

            let id = docs.add(buffer, false)?;
            let editor = docs.get_mut(id).unwrap();
            let mut position = tab.position.view();
            position.rebase(&editor.buffer);
            editor.buffer.cursor = position.cursor;
            editor.buffer.snap_cursor();
            editor.top = position.top;
            editor.left = position.left;
            ids.push(Some(id));
        }

        let panes: BTreeMap<_, _> = self
            .session
            .panes
            .iter()
            .map(|(id, pane)| {
                let document = pane
                    .tab
                    .and_then(|tab| ids.get(tab).copied().flatten())
                    .unwrap_or(scratch);
                (
                    *id,
                    Pane {
                        document,
                        position: Some(pane.position.view()),
                    },
                )
            })
            .collect();
        let keep_scratch = panes.values().any(|pane| pane.document == scratch);
        let panes = Panes::restore(self.session.layout.clone(), panes, self.session.active)
            .context("Invalid saved pane arrangement")?;
        ensure!(
            docs.restore_panes(panes),
            "The saved active pane is unavailable"
        );
        if !keep_scratch {
            docs.close_document(scratch, true)
                .map_err(anyhow::Error::msg)?;
        }
        Ok(docs)
    }
}
