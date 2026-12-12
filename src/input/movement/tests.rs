use super::*;
use crate::{
    config::Config,
    key::{KeyCode, KeyEvent, KeyModifiers},
};

#[test]
fn checked_settings_save_round_trips_literal_keys_and_preserves_manual_edits() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings/config.toml");
    let defaults = Config::default();
    let first = updated(
        &defaults,
        Mode::Normal,
        Action::Right,
        assign(Some("d"), "."),
    )
    .unwrap();
    let save = |before: &Config, after: &Config| {
        crate::setup::save_keybindings(&path, &before.keybindings, &after.keybindings)
    };
    save(&defaults, &first).unwrap();
    let read = || std::fs::read_to_string(&path).unwrap();
    let restarted = Config::parse(&read()).unwrap();
    assert_eq!(restarted.keybindings, first.keybindings);
    crate::setup::save_setting(&path, "terminal.scrollback", "345").unwrap();
    crate::setup::save_setting(&path, "theme.variant", "light").unwrap();
    let second = updated(
        &first,
        Mode::Insert,
        Action::WordBack,
        assign(None, "ctrl-left"),
    )
    .unwrap();
    save(&first, &second).unwrap();
    let restarted = Config::parse(&read()).unwrap();
    assert_eq!(restarted.terminal.scrollback, 345);
    assert_eq!(
        restarted.appearance.variant,
        crate::appearance::Variant::Light
    );
    assert_eq!(restarted.keybindings, second.keybindings);
    let snapshot = read();
    assert!(save(&first, &defaults).is_err());
    assert_eq!(read(), snapshot);
    save(&second, &defaults).unwrap();
    assert!(Config::parse(&read()).unwrap().keybindings.is_empty());
    for invalid in ["[keybindings.normal]\nx='missing'", "malformed = ["] {
        std::fs::write(&path, invalid).unwrap();
        assert!(save(&defaults, &first).is_err());
        assert_eq!(read(), invalid);
    }
}

fn assign(previous: Option<&str>, sequence: &str) -> Change {
    Change::Assign {
        previous: previous.map(str::to_owned),
        sequence: sequence.into(),
    }
}

fn updated(config: &Config, mode: Mode, action: Action, change: Change) -> Result<Config> {
    let mut next = config.clone();
    next.keybindings = Keymap::new(config)?.movement_change(
        &Keymap::defaults(),
        &config.keybindings,
        mode,
        action,
        &change,
    )?;
    Ok(next)
}

#[test]
fn replacing_a_default_keeps_alternatives_other_modes_and_the_original_chord_dispatch() {
    let config = Config::parse("[keybindings.normal]\n'space z' = 'save'\n").unwrap();
    let changed = updated(
        &config,
        Mode::Normal,
        Action::Up,
        assign(Some("w"), "space ."),
    )
    .unwrap();
    let mut keys = Keymap::new(&changed).unwrap();
    let press = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    assert_eq!(keys.resolve(Mode::Normal, press('w')), Some(Action::Noop));
    assert_eq!(keys.resolve(Mode::Visual, press('w')), Some(Action::Up));
    assert_eq!(keys.resolve(Mode::Insert, press('w')), None);
    assert_eq!(keys.resolve(Mode::Normal, press(' ')), Some(Action::Noop));
    assert_eq!(keys.resolve(Mode::Normal, press('.')), Some(Action::Up));
    assert_eq!(keys.sequences(Mode::Normal, Action::Up), ["up", "space ."]);
    assert_eq!(changed.keybindings["normal"]["space z"], "save");

    let added = updated(&changed, Mode::Normal, Action::Up, assign(None, "k")).unwrap();
    let removed = updated(
        &added,
        Mode::Normal,
        Action::Up,
        Change::Remove("space .".into()),
    )
    .unwrap();
    assert!(!removed.keybindings["normal"].contains_key("space ."));
    let reset = updated(&removed, Mode::Normal, Action::Up, Change::Reset).unwrap();
    assert_eq!(reset.keybindings, config.keybindings);
}

#[test]
fn exact_conflicts_prefixes_stale_selections_and_unsafe_resets_are_rejected() {
    let config = Config::parse("[keybindings.normal]\n'z j' = 'save'\n'w' = 'quit'\n").unwrap();
    for key in [
        "i", "s", "g", "space", "space f", "z", "z j", "z j k", "up j", "foo", "",
    ] {
        assert!(
            updated(&config, Mode::Normal, Action::Up, assign(None, key)).is_err(),
            "{key}"
        );
    }
    assert!(updated(&config, Mode::Normal, Action::Up, Change::Reset).is_err());
    assert!(updated(&config, Mode::Normal, Action::Up, assign(Some("w"), "k")).is_err());
    assert!(
        updated(
            &config,
            Mode::Normal,
            Action::Up,
            Change::Remove("i".into())
        )
        .is_err()
    );
    assert_eq!(config.keybindings["normal"]["w"], "quit");
    assert!(updated(&config, Mode::Command, Action::Up, assign(None, "k")).is_err());
    assert!(updated(&config, Mode::Normal, Action::Save, assign(None, "k")).is_err());
}

#[test]
fn disabling_and_reassigning_a_default_can_be_reversed_without_losing_other_bindings() {
    let config = Config::default();
    let disabled = updated(
        &config,
        Mode::Visual,
        Action::WordForward,
        Change::Remove("e".into()),
    )
    .unwrap();
    assert_eq!(disabled.keybindings["visual"]["e"], "noop");
    let other = updated(&disabled, Mode::Visual, Action::End, assign(None, "e")).unwrap();
    assert!(updated(&other, Mode::Visual, Action::WordForward, Change::Reset).is_err());
    let restored = updated(&other, Mode::Visual, Action::End, Change::Reset).unwrap();
    assert_eq!(restored.keybindings["visual"]["e"], "noop");
    let restored = updated(&restored, Mode::Visual, Action::WordForward, Change::Reset).unwrap();
    assert!(restored.keybindings.is_empty());
}
