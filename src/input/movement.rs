//! Edits to the existing modal overrides. The resolver and its defaults stay in Keymap.
use super::{Action, Keymap, Mode, validate_key};
use crate::config::Keybindings;
use anyhow::{Result, bail, ensure};

#[cfg(test)]
mod tests;

/// Only actions dispatched as movement by the selected input context.
pub(crate) fn actions(mode: Mode) -> &'static [(Action, &'static str)] {
    use Action::*;
    match mode {
        Mode::Normal | Mode::Visual | Mode::Insert => &[
            (Up, "Move up"),
            (Left, "Move left"),
            (Down, "Move down"),
            (Right, "Move right"),
            (WordBack, "Previous word"),
            (WordForward, "Next word"),
            (Home, "Start of line"),
            (End, "End of line"),
            (Top, "First line"),
            (Bottom, "Last line"),
            (PageUp, "Page up"),
            (PageDown, "Page down"),
            (SearchNext, "Next search match"),
        ],
        Mode::Explorer => &[
            (Up, "Previous entry"),
            (Down, "Next entry"),
            (ParentDirectory, "Collapse or go to parent"),
            (Right, "Expand or go to child"),
            (PageUp, "Page up"),
            (PageDown, "Page down"),
        ],
        _ => &[],
    }
}

pub(crate) enum Change {
    Assign {
        previous: Option<String>,
        sequence: String,
    },
    Remove(String),
    Reset,
}

impl Keymap {
    /// Include every alias. Prefer short printable keys, then named keys and sequences.
    pub(crate) fn sequences(&self, mode: Mode, action: Action) -> Vec<&str> {
        let mut keys: Vec<_> = self
            .bindings
            .iter()
            .filter(|((m, _), a)| *m == mode && **a == action)
            .map(|((_, key), _)| key.as_str())
            .collect();
        keys.sort_unstable_by_key(|key| (key.split(' ').count(), key.len(), *key));
        keys
    }

    /// Prepare one atomic edit without changing the live map or pending input.
    pub(crate) fn movement_change(
        &self,
        defaults: &Keymap,
        overrides: &Keybindings,
        mode: Mode,
        action: Action,
        change: &Change,
    ) -> Result<Keybindings> {
        ensure!(
            actions(mode).iter().any(|&(a, _)| a == action),
            "Unavailable movement"
        );
        let mut result = overrides.clone();
        let name = mode.label().to_ascii_lowercase();
        let bindings = result.entry(name.clone()).or_default();
        let default_keys = defaults.sequences(mode, action);

        // A missing override would reactivate a built-in shortcut. Leave that key
        // disabled until its own action is restored or the key is assigned again.
        let mut unbind = |key: &str| -> Result<()> {
            let id = (mode, key.to_owned());
            ensure!(
                self.bindings.get(&id) == Some(&action),
                "This shortcut has changed"
            );
            if defaults.bindings.contains_key(&id) {
                bindings.insert(key.into(), Action::Noop.name().into());
            } else {
                bindings.remove(key);
            }
            Ok(())
        };

        match change {
            Change::Assign { previous, sequence } => {
                validate_key(sequence)?;
                self.check_assignment(defaults, mode, sequence)?;
                if let Some(key) = previous {
                    unbind(key)?;
                }
                if default_keys.contains(&sequence.as_str()) {
                    bindings.remove(sequence);
                } else {
                    bindings.insert(sequence.clone(), action.name().into());
                }
            }
            Change::Remove(key) => unbind(key)?,
            Change::Reset => {
                let current = self.sequences(mode, action);
                for key in &default_keys {
                    if !current.contains(key) {
                        self.check_assignment(defaults, mode, key)?;
                    }
                }
                for key in current {
                    if !default_keys.contains(&key) {
                        unbind(key)?;
                    }
                }
                for key in default_keys {
                    bindings.remove(key);
                }
            }
        }
        if bindings.is_empty() {
            result.remove(&name);
        }
        Ok(result)
    }

    pub(crate) fn check_assignment(
        &self,
        defaults: &Keymap,
        mode: Mode,
        sequence: &str,
    ) -> Result<()> {
        let id = (mode, sequence.into());
        if let Some(&action) = self.bindings.get(&id) {
            if action == Action::Noop {
                // A disabled movement key can be reused. Other explicit noops
                // belong to the user's manual configuration.
                ensure!(
                    defaults.bindings.get(&id).is_some_and(|a| {
                        actions(mode).iter().any(|(movement, _)| a == movement)
                    }),
                    "This shortcut is disabled in your configuration."
                );
            } else {
                let label = actions(mode)
                    .iter()
                    .find(|&&(a, _)| a == action)
                    .map_or_else(
                        || action.name().replace('_', " "),
                        |&(_, label)| label.into(),
                    );
                bail!("Already assigned to {label}.");
            }
        }
        // Even a noop resolves immediately, so it blocks a longer sequence.
        for (m, key) in self.bindings.keys() {
            if *m != mode {
                continue;
            }
            if is_prefix(key, sequence) {
                bail!("A shorter shortcut already uses the start of this sequence.");
            }
            if is_prefix(sequence, key) {
                bail!("This starts a longer shortcut. Press another key.");
            }
        }
        Ok(())
    }
}

fn is_prefix(prefix: &str, sequence: &str) -> bool {
    sequence
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with(' '))
}
