//! Pane topology and parked view positions. Documents own all text and history.
use crate::{buffer::Buffer, editor::Editor};
use std::collections::BTreeMap;

pub type PaneId = u64;
pub(super) const MAX_PANES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Axis {
    Rows,
    Columns,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Layout {
    Pane(PaneId),
    Split {
        id: u64,
        axis: Axis,
        fraction: f32,
        first: Box<Layout>,
        second: Box<Layout>,
    },
}

impl Layout {
    fn contains(&self, pane: PaneId) -> bool {
        match self {
            Self::Pane(id) => *id == pane,
            Self::Split { first, second, .. } => first.contains(pane) || second.contains(pane),
        }
    }

    fn split(&mut self, pane: PaneId, new_pane: PaneId, axis: Axis) {
        match self {
            Self::Pane(id) if *id == pane => {
                *self = Self::Split {
                    id: new_pane,
                    axis,
                    fraction: 0.5,
                    first: Box::new(Self::Pane(pane)),
                    second: Box::new(Self::Pane(new_pane)),
                };
            }
            Self::Split { first, second, .. } => {
                if first.contains(pane) {
                    first.split(pane, new_pane, axis);
                } else {
                    second.split(pane, new_pane, axis);
                }
            }
            _ => {}
        }
    }

    fn remove(&mut self, pane: PaneId) {
        let Self::Split { first, second, .. } = self else {
            return;
        };
        if matches!(first.as_ref(), Self::Pane(id) if *id == pane) {
            *self = *second.clone();
        } else if matches!(second.as_ref(), Self::Pane(id) if *id == pane) {
            *self = *first.clone();
        } else if first.contains(pane) {
            first.remove(pane);
        } else {
            second.remove(pane);
        }
    }

    fn order(&self, panes: &mut Vec<PaneId>) {
        match self {
            Self::Pane(id) => panes.push(*id),
            Self::Split { first, second, .. } => {
                first.order(panes);
                second.order(panes);
            }
        }
    }

    fn resize(&mut self, split: u64, fraction: f32) {
        if let Self::Split {
            id,
            fraction: current,
            first,
            second,
            ..
        } = self
        {
            if *id == split {
                *current = fraction.clamp(0.15, 0.85);
            } else {
                first.resize(split, fraction);
                second.resize(split, fraction);
            }
        }
    }

    #[cfg(feature = "native")]
    fn validate_splits(
        &self,
        max_id: &mut u64,
        seen: &mut std::collections::BTreeSet<u64>,
    ) -> bool {
        match self {
            Self::Pane(_) => true,
            Self::Split {
                id,
                fraction,
                first,
                second,
                ..
            } => {
                *max_id = (*max_id).max(*id);
                (0.15..=0.85).contains(fraction)
                    && seen.insert(*id)
                    && first.validate_splits(max_id, seen)
                    && second.validate_splits(max_id, seen)
            }
        }
    }

    fn grow(&mut self, pane: PaneId, amount: f32) -> bool {
        let Self::Split {
            fraction,
            first,
            second,
            ..
        } = self
        else {
            return false;
        };
        if first.contains(pane) {
            if !first.grow(pane, amount) {
                *fraction = (*fraction + amount).clamp(0.15, 0.85);
            }
        } else if !second.grow(pane, amount) {
            *fraction = (*fraction - amount).clamp(0.15, 0.85);
        }
        true
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ViewPosition {
    pub top: usize,
    pub left: usize,
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub(super) revision: u64,
}

impl ViewPosition {
    pub fn capture(editor: &Editor) -> Self {
        Self {
            top: editor.top,
            left: editor.left,
            cursor: editor.buffer.cursor,
            anchor: (editor.mode == crate::editor::Mode::Visual)
                .then_some(editor.anchor)
                .flatten(),
            revision: editor.buffer.revision,
        }
    }

    pub fn rebase(&mut self, buffer: &Buffer) {
        if self.revision != buffer.revision {
            if let Some(changes) = buffer.changes_since(self.revision) {
                for edit in changes {
                    let inserted = edit.text.chars().count();
                    for at in std::iter::once(&mut self.cursor).chain(self.anchor.iter_mut()) {
                        if *at >= edit.range.end {
                            *at = (*at - edit.range.len()).saturating_add(inserted);
                        } else if *at >= edit.range.start {
                            *at = edit.range.start;
                        }
                    }
                }
            } else {
                self.anchor = None;
            }
        }

        self.cursor = self.cursor.min(buffer.text.len_chars());
        self.anchor = self.anchor.map(|at| at.min(buffer.text.len_chars()));
        self.top = self.top.min(buffer.text.len_lines().saturating_sub(1));
        self.revision = buffer.revision;
    }
}

pub struct Pane {
    pub document: u64,
    pub position: Option<ViewPosition>,
}

pub struct Panes {
    layout: Layout,
    active: PaneId,
    panes: BTreeMap<PaneId, Pane>,
    next_id: PaneId,
}

impl Panes {
    pub fn new(document: u64) -> Self {
        Self {
            layout: Layout::Pane(1),
            active: 1,
            panes: BTreeMap::from([(
                1,
                Pane {
                    document,
                    position: None,
                },
            )]),
            next_id: 2,
        }
    }

    #[cfg(feature = "native")]
    pub(super) fn restore(
        layout: Layout,
        views: BTreeMap<PaneId, Pane>,
        active: PaneId,
    ) -> Option<Self> {
        let mut order = Vec::new();
        layout.order(&mut order);
        if order.len() != views.len()
            || order.len() > MAX_PANES
            || !views.contains_key(&active)
            || order.iter().any(|pane| !views.contains_key(pane))
        {
            return None;
        }
        let visible: std::collections::BTreeSet<_> = order.into_iter().collect();
        if visible.len() != views.len() {
            return None;
        }
        let mut next_id = *views.keys().next_back()?;
        if !layout.validate_splits(&mut next_id, &mut Default::default()) {
            return None;
        }

        Some(Self {
            layout,
            panes: views,
            active,
            next_id: next_id.checked_add(1)?,
        })
    }

    #[cfg(feature = "native")]
    pub(super) fn iter(&self) -> impl Iterator<Item = (PaneId, &Pane)> {
        self.panes.iter().map(|(id, pane)| (*id, pane))
    }

    pub fn active(&self) -> PaneId {
        self.active
    }
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
    pub fn get(&self, id: PaneId) -> Option<&Pane> {
        self.panes.get(&id)
    }
    pub fn get_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes.get_mut(&id)
    }

    pub fn focus(&mut self, id: PaneId) {
        debug_assert!(self.panes.contains_key(&id));
        self.active = id;
    }

    pub fn documents(&self) -> impl Iterator<Item = u64> + '_ {
        self.panes.values().map(|pane| pane.document)
    }

    pub fn showing_elsewhere(&self, document: u64) -> bool {
        self.panes
            .iter()
            .any(|(id, pane)| *id != self.active && pane.document == document)
    }

    pub fn show(&mut self, document: u64) {
        let active = self.panes.get_mut(&self.active).unwrap();
        active.document = document;
        active.position = None;
    }

    pub fn replace_document(&mut self, old: u64, replacement: u64) {
        for pane in self.panes.values_mut().filter(|pane| pane.document == old) {
            pane.document = replacement;
            pane.position = None;
        }
    }

    pub fn split(&mut self, axis: Axis, position: ViewPosition) -> Option<PaneId> {
        if self.panes.len() == MAX_PANES {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        let document = self.panes[&self.active].document;
        self.layout.split(self.active, id, axis);
        self.panes.insert(
            id,
            Pane {
                document,
                position: Some(position),
            },
        );
        Some(id)
    }

    pub fn neighbor(&self, backwards: bool) -> Option<PaneId> {
        if self.panes.len() == 1 {
            return None;
        }
        let mut order = Vec::new();
        self.layout.order(&mut order);
        let index = order.iter().position(|pane| *pane == self.active).unwrap();
        let delta = if backwards { order.len() - 1 } else { 1 };
        Some(order[(index + delta) % order.len()])
    }

    pub fn remove(&mut self, pane: PaneId) {
        debug_assert_ne!(self.active, pane);
        self.layout.remove(pane);
        self.panes.remove(&pane);
    }

    pub fn single(&mut self) {
        self.layout = Layout::Pane(self.active);
        self.panes.retain(|pane, _| *pane == self.active);
    }

    pub fn grow(&mut self, amount: f32) {
        self.layout.grow(self.active, amount);
    }

    pub fn resize(&mut self, split: u64, fraction: f32) {
        self.layout.resize(split, fraction);
    }
}
