//! Central owner of real per-document editors. Switching moves ownership; no text is duplicated.
//!
//! The active model is accessed through `Deref`; inactive models retain their
//! cursors and undo; switching clears outgoing composition and keymap prefixes.
//! Stable document IDs identify asynchronous work; tab order and path identity
//! are separate from the active slot.
use super::{
    model::Model,
    panes::{Axis, PaneId, Panes, ViewPosition},
};
use crate::{
    buffer::Buffer,
    editor::{Editor, Mode, Request},
    input::Action,
    key::{KeyCode, KeyEvent},
};
use std::{
    collections::BTreeMap,
    ops::{Deref, DerefMut},
    path::Path,
};

/// Owns the active model and inactive tab models; never an independent text copy.
pub struct Documents {
    active: Model,
    inactive: BTreeMap<u64, Model>,
    pub order: Vec<u64>,
    pub panes: Panes,
    last_document_id: u64,

    pub action: Option<Action>,
    pub command: Option<String>,
}

impl Deref for Documents {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.active
    }
}

impl DerefMut for Documents {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.active
    }
}

impl Documents {
    pub fn new(mut active: Model) -> Self {
        active.editor.document_id = 1;
        Self {
            active,
            inactive: BTreeMap::new(),
            order: vec![1],
            panes: Panes::new(1),
            last_document_id: 1,
            action: None,
            command: None,
        }
    }

    /// A session replaces the clean tabs while retiring every asynchronous document identity.
    #[cfg(feature = "native")]
    pub(super) fn fresh_session(&self) -> anyhow::Result<Self> {
        let mut documents = Self::new(Model::new(self.editor.config.clone())?);
        let id = self.last_document_id + 1;
        documents.active.editor.document_id = id;
        documents.last_document_id = id;
        documents.order = vec![id];
        documents.panes = Panes::new(id);
        Ok(documents)
    }

    #[cfg(feature = "native")]
    pub(super) fn restore_panes(&mut self, panes: Panes) -> bool {
        let active = panes.active();
        let Some(pane) = panes.get(active) else {
            return false;
        };
        let position = pane.position;
        if !self.switch_model(pane.document) {
            return false;
        }
        self.panes = panes;
        if let Some(position) = position {
            Self::apply_position(&mut self.active.editor, position);
        }
        true
    }

    fn assign_document_id(&mut self, model: &mut Model) -> u64 {
        self.last_document_id += 1;
        model.editor.document_id = self.last_document_id;
        self.last_document_id
    }

    pub fn id(&self) -> u64 {
        self.active.editor.document_id
    }

    pub fn get(&self, id: u64) -> Option<&Editor> {
        if self.id() == id {
            Some(&self.active.editor)
        } else {
            self.inactive.get(&id).map(|m| &m.editor)
        }
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Editor> {
        if self.id() == id {
            Some(&mut self.active.editor)
        } else {
            self.inactive.get_mut(&id).map(|m| &mut m.editor)
        }
    }

    pub fn switch(&mut self, id: u64) -> bool {
        if !self.switch_model(id) {
            return false;
        }
        self.panes.show(id);
        true
    }

    fn switch_model(&mut self, id: u64) -> bool {
        if self.id() == id {
            return true;
        }

        let Some(incoming) = self.inactive.remove(&id) else {
            return false;
        };

        self.active.unmark();
        self.active.keymap.clear();
        let outgoing = std::mem::replace(&mut self.active, incoming);
        self.inactive.insert(outgoing.editor.document_id, outgoing);
        true
    }

    pub fn parked_view(&self, pane: PaneId) -> Option<(u64, Option<ViewPosition>)> {
        let pane = self.panes.get(pane)?;
        Some((pane.document, pane.position))
    }

    pub fn focus_pane(&mut self, pane: PaneId) -> bool {
        let origin = self.panes.active();
        if origin == pane {
            return false;
        }
        let Some(destination) = self.panes.get(pane) else {
            return false;
        };
        let document = destination.document;
        let position = destination.position;

        self.panes.get_mut(origin).unwrap().position =
            Some(ViewPosition::capture(&self.active.editor));
        self.active.unmark();
        self.active.keymap.clear();
        self.active.editor.set_mode(Mode::Normal);
        if !self.switch_model(document) {
            return false;
        }

        self.panes.focus(pane);
        let editor = &mut self.active.editor;
        editor.set_mode(Mode::Normal);
        if let Some(position) = position {
            Self::apply_position(editor, position);
        }
        true
    }

    fn apply_position(editor: &mut Editor, mut position: ViewPosition) {
        position.rebase(&editor.buffer);
        editor.buffer.cursor = position.cursor;
        editor.buffer.snap_cursor();
        editor.top = position.top;
        editor.left = position.left;
        if let Some(anchor) = position.anchor {
            editor.set_mode(Mode::Visual);
            editor.anchor = Some(anchor);
        }
    }

    pub fn split_pane(&mut self, axis: Axis) -> bool {
        let Some(pane) = self
            .panes
            .split(axis, ViewPosition::capture(&self.active.editor))
        else {
            return false;
        };
        self.focus_pane(pane)
    }

    /// Closing a pane only removes its view. Dirty documents remain in their tabs.
    pub fn close_pane(&mut self) -> bool {
        let closing = self.panes.active();
        let Some(destination) = self.panes.neighbor(false) else {
            return false;
        };
        if !self.focus_pane(destination) {
            return false;
        }
        self.panes.remove(closing);
        true
    }

    pub fn cycle(&mut self, backwards: bool) {
        let current_index = self
            .order
            .iter()
            .position(|id| *id == self.id())
            .unwrap_or(0);
        let tab_count = self.order.len();
        let step = if backwards { tab_count - 1 } else { 1 };
        let destination = (current_index + step) % tab_count;

        self.switch(self.order[destination]);
    }

    pub fn find(&self, path: &Path) -> Option<u64> {
        let key = crate::paths::path_key(path);
        self.order.iter().copied().find(|id| {
            self.get(*id)
                .and_then(|e| e.buffer.path.as_ref())
                .is_some_and(|p| crate::paths::path_key(p) == key)
        })
    }

    pub fn add(&mut self, buffer: Buffer, activate: bool) -> anyhow::Result<u64> {
        if let Some(id) = buffer.path.as_ref().and_then(|p| self.find(p)) {
            if activate {
                self.switch(id);
            }
            return Ok(id);
        }

        let mut next = Model::new(self.active.editor.config.clone())?;
        next.set_buffer(buffer);
        let id = self.assign_document_id(&mut next);

        if activate {
            let outgoing = std::mem::replace(&mut self.active, next);
            let was_empty_scratch = outgoing.editor.buffer.path.is_none()
                && !outgoing.editor.buffer.dirty()
                && outgoing.editor.buffer.text.len_chars() == 0
                && !self.panes.showing_elsewhere(outgoing.editor.document_id);

            self.panes.show(id);
            if was_empty_scratch {
                self.order.retain(|i| *i != outgoing.editor.document_id);
            } else {
                self.inactive.insert(outgoing.editor.document_id, outgoing);
            }
        } else {
            self.inactive.insert(id, next);
        }

        self.order.push(id);

        Ok(id)
    }

    /// Replacing a document retires its identity, even when the new revision is zero.
    /// Replace only the requested, unchanged document; newer edits reject the reload.
    pub fn reload(&mut self, id: u64, revision: u64, buffer: Buffer) -> anyhow::Result<bool> {
        if self.get(id).is_none_or(|e| e.buffer.revision != revision) {
            return Ok(false);
        }

        let mut replacement = Model::new(self.editor.config.clone())?;
        replacement.set_buffer(buffer);
        let replacement_id = self.assign_document_id(&mut replacement);

        if self.id() == id {
            self.active = replacement;
        } else {
            self.inactive.remove(&id);
            self.inactive.insert(replacement_id, replacement);
        }
        let tab = self.order.iter_mut().find(|tab| **tab == id).unwrap();
        *tab = replacement_id;
        self.panes.replace_document(id, replacement_id);
        Ok(true)
    }

    pub fn configure(&mut self, config: crate::config::Config) -> anyhow::Result<()> {
        for model in std::iter::once(&mut self.active).chain(self.inactive.values_mut()) {
            model.keymap = crate::input::Keymap::new(&config)?;
            model.editor.configure(config.clone());
        }

        Ok(())
    }

    pub fn close_document(&mut self, id: u64, force: bool) -> Result<(), String> {
        let Some(editor) = self.get(id) else {
            return Ok(());
        };
        if editor.buffer.dirty() && !force {
            return Err("Unsaved changes".into());
        }

        // The last tab is replaced by a fresh scratch document with its own ID.
        if self.order.len() == 1 {
            let mut next = Model::new(self.editor.config.clone()).map_err(|e| e.to_string())?;
            let id = self.assign_document_id(&mut next);
            self.active = next;
            self.panes.replace_document(self.order[0], id);
            self.order = vec![id];
            return Ok(());
        }

        if id == self.id() {
            // Move the closing model into the inactive map before removing it.
            self.cycle(false);
        }

        self.panes.replace_document(id, self.id());
        self.inactive.remove(&id);
        self.order.retain(|i| *i != id);

        Ok(())
    }

    pub fn dirty_ids(&self) -> Vec<u64> {
        self.order
            .iter()
            .copied()
            .filter(|id| self.get(*id).is_some_and(|e| e.buffer.dirty()))
            .collect()
    }

    pub fn key(&mut self, key: KeyEvent) -> (bool, Option<Request>) {
        if self.marked.is_some() && key.code != KeyCode::Esc {
            return (false, None);
        }

        let mode = self.editor.mode;
        let Some(action) = self.keymap.resolve(mode, key) else {
            return (false, None);
        };

        self.action = Some(action);

        if action == Action::Submit && mode == Mode::Command && !self.editor.searching {
            self.command = Some(std::mem::take(&mut self.editor.command));
            self.editor.set_mode(Mode::Normal);
            return (true, None);
        }

        if action == Action::New {
            let _ = self.add(Buffer::default(), true);
            return (true, None);
        }

        (true, self.active.act(action))
    }
}
