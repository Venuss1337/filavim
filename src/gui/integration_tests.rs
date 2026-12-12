//! Runs the actual EditorView on GPUI's TestWindow; never opens an OS window.
use super::*;
use crate::buffer::Buffer;
use ropey::Rope;
use std::prelude::v1::test;

fn fixture<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    path: Option<&str>,
) -> (Entity<EditorView>, &'a mut VisualTestContext) {
    let mut config = crate::config::Config {
        syntax: false,
        ..Default::default()
    };
    config.lsp.enabled = false;
    config.cursor.enabled = false;
    config.background.enabled = false;
    let mut model = Model::new(config).unwrap();
    model.set_buffer(Buffer::new(Rope::from_str(text), path.map(Into::into)));
    let (view, cx) = cx.add_window_view(|_, cx| EditorView::new(model, cx));
    cx.update(|window, app| {
        window.focus(&view.read(app).focus);
        window.activate_window();
    });
    cx.run_until_parked();
    (view, cx)
}
#[gpui::test(seeds(0, 23))]
fn gpui_modal_input_focus_and_unicode_undo(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "", None);
    cx.simulate_keystrokes("i");
    cx.simulate_input("café😀");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.mode, Mode::Insert);
        assert_eq!(v.model.editor.buffer.text.to_string(), "café😀");
    });
    cx.simulate_keystrokes("escape u");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "")
    });
    cx.simulate_keystrokes("ctrl-r");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "café😀")
    });
    cx.update(|w, app| assert!(view.read(app).focus.is_focused(w)));
}
#[gpui::test(seeds(0, 23))]
fn gpui_completion_persists_navigates_accepts_and_keeps_focus(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "type Config = { name: ", Some("fixture.ts"));
    view.update(cx, |v, _| {
        v.model.editor.buffer.cursor = v.model.editor.buffer.text.len_chars()
    });
    cx.simulate_keystrokes("i");
    cx.simulate_keystrokes("s");
    let session = view.read_with(cx, |v, _| v.services.panel.as_ref().unwrap().request);
    for key in ["t", "r", "backspace", "r"] {
        cx.simulate_keystrokes(key);
        view.read_with(cx, |v, _| {
            assert_eq!(v.services.panel.as_ref().unwrap().request, session);
            assert!(
                v.services
                    .panel
                    .as_ref()
                    .unwrap()
                    .rows
                    .iter()
                    .any(|r| r.label.starts_with("string "))
            );
        });
    }
    cx.simulate_keystrokes("down up tab");
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.buffer.text.to_string().ends_with("string"));
        assert!(v.services.panel.is_none());
    });
    cx.update(|w, app| assert!(view.read(app).focus.is_focused(w)));
    cx.simulate_keystrokes("backspace");
    view.read_with(cx, |v, _| {
        assert!(
            v.services.panel.is_some(),
            "next input can start a fresh session"
        )
    });
}
#[gpui::test]
fn gpui_panes_share_edits_and_keep_dirty_tabs(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "one", None);
    let command = |cx: &mut VisualTestContext, name: &str| {
        cx.update(|window, app| view.update(app, |v, cx| v.command(name.into(), window, cx)));
        cx.run_until_parked();
    };

    let original = view.read_with(cx, |v, _| (v.model.id(), v.model.panes.active()));
    command(cx, "VSplit");
    cx.simulate_keystrokes("i");
    cx.simulate_input("é");
    cx.simulate_keystrokes("escape");
    command(cx, "PreviousPane");
    view.read_with(cx, |v, _| {
        assert_eq!((v.model.id(), v.model.panes.active()), original);
        assert_eq!(v.model.editor.buffer.text.to_string(), "éone");
        assert!(v.viewport.cache.is_some());
        assert_eq!(v.parked_viewports.len(), 1);
    });
    cx.simulate_keystrokes("u");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "one")
    });

    command(cx, "Split");
    let other = view.update(cx, |v, cx| {
        let id = v.model.add(Buffer::new(Rope::new(), None), true).unwrap();
        v.reconcile_editor_state(cx);
        id
    });
    cx.simulate_keystrokes("i");
    cx.simulate_input("dirty second tab");
    cx.simulate_keystrokes("escape");
    command(cx, "ClosePane");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.id(), original.0);
        let editor = v.model.get(other).unwrap();
        assert_eq!(editor.buffer.text.to_string(), "dirty second tab");
        assert!(editor.buffer.dirty());
    });
    command(cx, "OnlyPane");
    view.read_with(cx, |v, _| {
        assert!(v.model.panes.neighbor(false).is_none());
        assert_eq!(v.model.order.len(), 2);
    });
}

#[gpui::test]
fn gpui_async_save_preserves_newer_edits(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("saved.txt");
    let (view, cx) = fixture(cx, "seed", None);
    view.update(cx, |v, cx| {
        let request = v.model.editor.save(Some(path.clone()), false).unwrap();
        v.request(request, cx);
        // Edit before the deterministic executor is allowed to finish the save.
        v.model.editor.buffer.insert("new");
        v.reconcile_editor_state(cx);
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "seed");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "newseed");
        assert!(v.model.editor.buffer.dirty());
        assert!(!v.files.has_pending_job());
    });
}
#[gpui::test]
fn gpui_resize_selection_geometry_and_idle_layout_reuse(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, &"\tlet café = \"😀\";\n".repeat(200), None);
    cx.simulate_keystrokes("v d d");
    view.read_with(cx, |v, _| {
        assert!(v.model.selection().end > v.model.selection().start);
        assert!(v.caret_bounds().is_some());
    });
    cx.simulate_resize(size(px(640.), px(420.)));
    cx.run_until_parked();
    let before = view.read_with(cx, |v, _| {
        let cache = v.viewport.cache.as_ref().unwrap();
        assert!(cache.lines.len() < 50);
        v.viewport.shaped_rows
    });
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.viewport.shaped_rows, before,
            "unchanged frame must reuse viewport shapes"
        )
    });
}

#[gpui::test]
fn gpui_async_toast_preserves_focus_commands_and_editor_cache(cx: &mut TestAppContext) {
    struct Host {
        editor: Entity<EditorView>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(
                    AnyView::from(self.editor.clone())
                        .cached(StyleRefinement::default().size_full()),
                )
                .child(self.editor.read(cx).toasts.clone())
        }
    }
    let mut config = crate::config::Config {
        syntax: false,
        ..Default::default()
    };
    config.lsp.enabled = false;
    config.cursor.reduced_motion = true;
    config.background.enabled = false;
    let (host, cx) = cx.add_window_view(|w, cx| {
        let mut model = Model::new(config).unwrap();
        model.set_buffer(Buffer::default());
        let editor = cx.new(|cx| EditorView::new(model, cx));
        editor.update(cx, |v, cx| v.focus(w, cx));
        w.activate_window();
        Host { editor }
    });
    cx.run_until_parked();
    let editor = host.read_with(cx, |h, _| h.editor.clone());
    let shaped = editor.read_with(cx, |v, _| v.viewport.shaped_rows);
    assert!(
        shaped > 0,
        "exercise the editor viewport rather than the dashboard"
    );
    editor.update(cx, |v, cx| {
        v.model.editor.notify("Previous command result", false);
        let task = cx.background_executor().spawn(async {
            super::super::toast::Notification::new(
                super::super::toast::Category::Information,
                "Background event",
                "Finished safely",
            )
            .persistent()
        });
        cx.spawn(async move |view, cx| {
            let notification = task.await;
            view.update(cx, |v, cx| {
                v.toasts.update(cx, |t, cx| {
                    t.show(notification, cx);
                });
            })
            .unwrap();
        })
        .detach();
    });
    cx.run_until_parked();
    editor.read_with(cx, |v, app| {
        assert_eq!(v.toasts.read(app).manager.entries.len(), 1);
        assert_eq!(
            v.viewport.shaped_rows, shaped,
            "toast frames must not reshape editor text"
        );
        assert_eq!(v.model.editor.message, "Previous command result");
    });
    cx.simulate_keystrokes("i");
    cx.simulate_input("hello");
    cx.simulate_keystrokes("escape :");
    editor.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.mode, Mode::Command);
        assert_eq!(v.model.editor.buffer.text.to_string(), "hello");
    });
    cx.update(|w, app| assert!(editor.read(app).focus.is_focused(w)));
    cx.simulate_resize(size(px(460.), px(300.)));
    cx.run_until_parked();
    editor.update(cx, |v, cx| {
        v.model.editor.notify("Saved", false);
        v.toasts.update(cx, |t, cx| {
            let id = t.manager.entries[0].id;
            t.dismiss(id, cx);
        });
    });
    cx.run_until_parked();
    editor.read_with(cx, |v, app| {
        assert!(v.toasts.read(app).manager.entries.is_empty());
        assert_eq!(
            v.model.editor.message, "Saved",
            "command feedback stays in its own channel"
        );
    });
}

#[gpui::test]
fn gpui_external_conflict_keep_and_confirmed_overwrite(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("conflict.rs");
    std::fs::write(&path, "baseline").unwrap();
    let baseline = crate::files::disk_state(&path).unwrap();
    let (view, cx) = fixture(cx, "baseline", None);
    view.update(cx, |v, _| {
        v.model.editor.buffer.path = Some(path.clone());
        v.model.editor.buffer.disk_state = Some(baseline);
        v.model.editor.buffer.insert("editor ");
    });
    std::fs::write(&path, "external").unwrap();
    view.update(cx, |v, cx| {
        let request = v.model.editor.save(None, false).unwrap();
        v.request(request, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(
            v.confirmation.as_ref().map(|c| &c.decision),
            Some(Decision::Conflict {
                overwrite: false,
                ..
            })
        ));
        assert!(v.model.editor.buffer.dirty());
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    view.read_with(cx, |v, _| assert!(v.confirmation.is_none()));
    view.update(cx, |v, cx| {
        let request = v.model.editor.save(None, false).unwrap();
        v.request(request, cx);
    });
    cx.run_until_parked();
    // Keep is selected initially; move to Overwrite, then explicitly confirm.
    cx.simulate_keystrokes("right right enter");
    view.read_with(cx, |v, _| {
        assert!(matches!(
            v.confirmation.as_ref().map(|c| &c.decision),
            Some(Decision::Conflict {
                overwrite: true,
                ..
            })
        ))
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    cx.simulate_keystrokes("left enter");
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "editor baseline");
    view.read_with(cx, |v, _| assert!(!v.model.editor.buffer.dirty()));
    cx.update(|w, app| assert!(view.read(app).focus.is_focused(w)));
}

#[gpui::test]
fn gpui_regex_replace_all_is_one_undo_and_stale_results_are_rejected(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "α=1\r\nβ=2\n", None);
    view.update(cx, |v, cx| {
        v.model.editor.last_search = r"(\p{L})=(\d)".into();
        v.model.editor.search_options.regex = true;
        v.document_search(false, None, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.model.editor.search_ranges.len(), 2));
    view.update(cx, |v, cx| {
        v.document_search(false, Some(("${2}:$1".into(), true)), cx)
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "1:α\r\n2:β\n")
    });
    cx.simulate_keystrokes("u");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "α=1\r\nβ=2\n")
    });
    cx.simulate_keystrokes("ctrl-r");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "1:α\r\n2:β\n")
    });
    view.update(cx, |v, cx| {
        v.document_search(false, Some(("stale".into(), true)), cx);
        v.model.editor.buffer.insert("newer");
        v.reconcile_editor_state(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.buffer.text.to_string().contains("newer"))
    });
    cx.update(|w, app| assert!(view.read(app).focus.is_focused(w)));
}

#[gpui::test]
fn gpui_comment_shortcut_and_python_indentation_preserve_native_input(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "if ready:", Some("fixture.py"));
    view.update(cx, |v, _| {
        v.model.editor.buffer.cursor = v.model.editor.buffer.text.len_chars()
    });
    cx.simulate_keystrokes("i enter");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "if ready:\n    ")
    });
    cx.simulate_input("run()");
    cx.simulate_keystrokes("escape ctrl-/");
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.model.editor.buffer.text.to_string(),
            "if ready:\n    # run()"
        )
    });
    cx.simulate_keystrokes("shift-tab");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "if ready:\n# run()")
    });
    cx.update(|w, app| assert!(view.read(app).focus.is_focused(w)));
}

#[gpui::test]
fn gpui_recovery_opens_dirty_copy_and_changed_disk_enters_conflict_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("recovered.rs");
    std::fs::write(&path, "original").unwrap();
    let baseline = crate::files::disk_state(&path).unwrap();
    std::fs::write(&path, "external").unwrap();
    let (view, cx) = fixture(cx, "", None);
    view.update(cx, |v, cx| {
        v.confirmation = Some(Confirmation {
            document: v.model.id(),
            revision: 0,
            selected: 0,
            decision: Decision::Recovery(vec![crate::recovery::Entry {
                path: Some(path.clone()),
                baseline: Some(baseline),
                text: "recovered".into(),
                cursor: 2,
                timestamp: 0,
                source: temp.path().join("old-snapshot.json"),
            }]),
        });
        cx.notify();
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "recovered");
        assert!(v.model.editor.buffer.dirty());
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(
            v.confirmation.as_ref().map(|c| &c.decision),
            Some(Decision::Conflict { .. })
        ))
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    cx.simulate_keystrokes("escape i");
    cx.simulate_input("x");
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.buffer.text.to_string().contains('x'))
    });
}

#[gpui::test]
fn gpui_forced_close_does_not_retire_a_pending_save_owner(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "pending", None);
    let id = view.read_with(cx, |v, _| v.model.id());
    view.update(cx, |v, _| v.files.job_document = Some(v.model.id()));
    cx.update(|window, app| view.update(app, |v, cx| v.command("q!".into(), window, cx)));
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.id(), id);
        assert!(!v.files.quitting);
        assert_eq!(v.model.editor.buffer.text.to_string(), "pending");
        assert!(v.model.editor.error);
    });
    view.update(cx, |v, _| v.files.job_document = None);
}

#[gpui::test(seeds(0, 23))]
fn gpui_active_search_debounces_edits_and_preserves_cursor_mode_and_query(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "match and match", None);
    view.update(cx, |v, cx| {
        v.model.editor.last_search = "match".into();
        v.document_search(false, None, cx);
    });
    cx.run_until_parked();
    view.update(cx, |v, _| v.model.editor.buffer.cursor = 0);
    cx.simulate_keystrokes("i");
    for _ in 0..20 {
        cx.simulate_input("x");
        cx.run_until_parked();
    }
    let revision = view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.last_search, "match");
        assert_eq!(v.model.editor.buffer.cursor, 20);
        assert_eq!(v.model.editor.mode, Mode::Insert);
        assert_ne!(
            v.model.editor.search_revision,
            v.model.editor.buffer.revision
        );
        assert_eq!(v.model.editor.search_ranges, vec![20..25, 30..35]);
        v.model.editor.buffer.revision
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(149));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_ne!(v.model.editor.search_revision, revision)
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.search_revision, revision);
        assert_eq!(v.model.editor.search_ranges, vec![20..25, 30..35]);
        assert_eq!(v.model.editor.buffer.cursor, 20);
        assert_eq!(v.model.editor.mode, Mode::Insert);
    });
}
#[gpui::test(seeds(0, 23))]
fn gpui_new_query_at_same_revision_supersedes_old_results_and_clear_cancels(
    cx: &mut TestAppContext,
) {
    let (view, cx) = fixture(cx, "old new new", None);
    view.update(cx, |v, cx| {
        v.model.editor.last_search = "old".into();
        v.document_search(false, None, cx);
        v.model.editor.last_search = "new".into();
        v.document_search(false, None, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.search_ranges, vec![4..7, 8..11])
    });
    view.update(cx, |v, cx| {
        v.document_search(false, None, cx);
        v.model.editor.last_search.clear();
        v.reconcile_editor_state(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.model.editor.search_ranges.is_empty()));
}
#[gpui::test(seeds(0, 23))]
fn gpui_search_does_not_block_save_and_tab_switch_preserves_both_owners(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("saved.rs");
    let (view, cx) = fixture(cx, "match", None);
    let original = view.read_with(cx, |v, _| v.model.id());
    view.update(cx, |v, cx| {
        v.model.editor.last_search = "match".into();
        let save = v.model.editor.save(Some(path.clone()), false).unwrap();
        v.request(save, cx);
        assert!(v.files.has_pending_job());
        v.document_search(false, None, cx);
        v.model
            .add(Buffer::new(Rope::from_str("other"), None), true)
            .unwrap();
        v.reconcile_editor_state(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text.to_string(), "other");
        assert!(v.model.editor.search_ranges.is_empty());
        assert!(!v.model.get(original).unwrap().buffer.dirty());
        assert_eq!(v.model.get(original).unwrap().last_search, "match");
    });
    assert_eq!(std::fs::read_to_string(path).unwrap(), "match");
    view.update(cx, |v, cx| {
        v.model.switch(original);
        v.reconcile_editor_state(cx);
    });
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.search_ranges, vec![0..5])
    });
}
#[gpui::test]
fn gpui_cancel_application_close_preserves_multiple_dirty_documents(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "first", None);
    view.update(cx, |v, _| {
        v.model.editor.buffer.insert("dirty ");
        let mut buffer = Buffer::default();
        buffer.insert("second dirty");
        v.model.add(buffer, true).unwrap();
    });
    let ids = view.read_with(cx, |v, _| v.model.dirty_ids());
    cx.update(|window, app| {
        view.update(app, |v, cx| {
            assert!(!v.close(window, cx));
        })
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.dirty_ids(), ids);
        assert!(!v.files.quit_when_clean);
        assert!(v.confirmation.is_none());
        assert!(
            v.model
                .get(ids[0])
                .unwrap()
                .buffer
                .text
                .to_string()
                .contains("dirty")
        );
        assert_eq!(
            v.model.get(ids[1]).unwrap().buffer.text.to_string(),
            "second dirty"
        );
    });
}

#[gpui::test]
fn gpui_invalid_search_does_not_rescan_on_idle_or_damage_command_input(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "text", None);
    view.update(cx, |v, cx| {
        v.model.editor.last_search = "[".into();
        v.model.editor.search_options.regex = true;
        v.document_search(false, None, cx);
        v.model.editor.set_mode(Mode::Command);
        v.model.editor.command = "unsubmitted command".into();
    });
    cx.run_until_parked();
    let generation = view.read_with(cx, |v, _| {
        assert!(v.model.editor.search_error);
        assert!(v.model.editor.search_ranges.is_empty());
        assert_eq!(v.model.editor.command, "unsubmitted command");
        v.search_generation
            .load(std::sync::atomic::Ordering::Relaxed)
    });
    view.update(cx, |v, cx| v.reconcile_editor_state(cx));
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.search_generation
                .load(std::sync::atomic::Ordering::Relaxed),
            generation
        );
        assert_eq!(v.model.editor.buffer.text.to_string(), "text");
        assert_eq!(v.model.editor.mode, Mode::Command);
    });
}

#[gpui::test]
fn gpui_language_manager_filters_and_restores_editor_focus(cx: &mut TestAppContext) {
    let isolated = tempfile::tempdir().unwrap();
    let (view, cx) = fixture(cx, "unsaved café", None);
    view.update(cx, |v, cx| {
        v.services.manager =
            crate::lsp_manager::Manager::at(isolated.path().join("tools"), isolated.path().into());
        v.model.editor.buffer.cursor = 4;
        v.open_manager(cx);
        assert_eq!(
            v.filtered_catalog_entries().len(),
            crate::lsp_catalog::CATALOG.len()
        );
    });
    cx.simulate_keystrokes("p y r i g h t");
    view.read_with(cx, |v, _| {
        let ids: Vec<_> = v.filtered_catalog_entries().iter().map(|e| e.id).collect();
        assert!(ids.contains(&"pyright"));
        assert!(!ids.contains(&"clangd"));
        assert_eq!(v.model.editor.buffer.cursor, 4);
        assert_eq!(v.model.editor.buffer.text.to_string(), "unsaved café");
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, app| {
        assert!(!view.read(app).manager_ui.open);
        assert!(view.read(app).focus.is_focused(window));
    });
}
#[gpui::test]
fn gpui_language_tool_setup_is_contextual_and_requires_install_confirmation(
    cx: &mut TestAppContext,
) {
    use super::manager_ui::SetupState;
    use crate::lsp_manager;

    let isolated = tempfile::tempdir().unwrap();
    let (view, cx) = fixture(cx, "let count = 0;", Some("demo.ts"));
    view.update(cx, |v, _| {
        v.services.root = isolated.path().into();
        v.services.manager =
            lsp_manager::Manager::at(isolated.path().join("tools"), isolated.path().into());
        v.model.editor.config.lsp.enabled = true;
        let manager = &mut v.services.manager;
        manager.has_snapshot = true;
        manager.snapshot.statuses.insert(
            "typescript-language-server".into(),
            lsp_manager::Status::default(),
        );
        let (entry, state) = v.document_tool().unwrap();
        assert_eq!(entry.id, "typescript-language-server");
        assert_eq!(state, SetupState::Missing);
        assert!(v.services.manager.operation.is_none());

        // A failed operation retains its identity for the manager's details.
        // The status bar must stop presenting it as active progress.
        let manager = &mut v.services.manager;
        manager.operation = Some(lsp_manager::Operation::Install(entry.id.into()));
        manager.error = Some("fixture prerequisite missing".into());
        assert_eq!(v.document_tool().unwrap().1, SetupState::Failed);
        v.services.manager.operation = None;
        v.services.manager.error = None;

        // A managed launch changes the next step from installation to trust.
        v.services
            .manager
            .snapshot
            .statuses
            .get_mut(entry.id)
            .unwrap()
            .launch = Some(lsp_manager::Launch {
            command: isolated.path().join("server"),
            args: Vec::new(),
        });
        assert_eq!(v.document_tool().unwrap().1, SetupState::TrustRequired);
        v.model.editor.config.lsp.enabled = false;
        assert_eq!(v.document_tool().unwrap().1, SetupState::Disabled);
    });

    cx.update(|window, app| {
        view.update(app, |v, cx| {
            v.command("LspManager typescript-language-server".into(), window, cx);
        });
    });
    view.read_with(cx, |v, _| {
        assert!(v.manager_ui.open);
        assert_eq!(
            v.filtered_catalog_entries().len(),
            crate::lsp_catalog::CATALOG.len()
        );
    });

    // Let explicit discovery finish before exercising the installation button.
    cx.run_until_parked();
    view.update(cx, |v, _| {
        v.services.manager =
            lsp_manager::Manager::at(isolated.path().join("unused"), isolated.path().into());
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.pending_manager_install(),
            Some("typescript-language-server")
        );
        assert!(v.services.manager.operation.is_none());
    });
    cx.simulate_keystrokes("escape escape");
    view.update(cx, |v, _| {
        v.model.editor.buffer.path = Some("notes.txt".into());
        assert!(v.document_tool().is_none());
    });
}

#[gpui::test]
fn gpui_snippet_tab_precedes_completion_and_preserves_final_stop(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "", None);
    view.update(cx, |v, cx| {
        let expansion = crate::snippet::expand("${1:name}(${2:arg})$0").unwrap();
        v.model.editor.set_mode(Mode::Insert);
        v.model.editor.buffer.insert(&expansion.text);
        v.model.editor.buffer.cursor = 0;
        v.model.editor.snippet = Some(crate::snippet::Session::new(
            expansion.groups,
            0,
            &v.model.editor.buffer,
        ));
        v.reconcile_editor_state(cx);
    });
    cx.simulate_keystrokes("tab");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.selection(), Some(5..8))
    });
    cx.simulate_keystrokes("shift-tab");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.selection(), Some(0..4))
    });
    cx.simulate_keystrokes("tab tab");
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.snippet.is_none());
        assert_eq!(v.model.editor.buffer.cursor, 9);
        assert_eq!(v.model.editor.buffer.text.to_string(), "name(arg)");
    });
}

fn workspace_stage(
    view: &Entity<EditorView>,
    cx: &mut VisualTestContext,
    root: &std::path::Path,
    value: serde_json::Value,
) {
    view.update(cx, |v, cx| {
        v.services.root = root.into();
        v.services
            .workspace_edit(&v.model, value, crate::lsp::Encoding::Utf16, None);
        v.services.wait_workspace_task();
        v.services.poll(&mut v.model);
        v.reconcile_editor_state(cx);
    });
    cx.run_until_parked();
}
fn workspace_finish(view: &Entity<EditorView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        v.services.wait_workspace_task();
        v.services.poll(&mut v.model);
        v.reconcile_editor_state(cx);
    });
    cx.run_until_parked();
}

fn workspace_fixture() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("main.rs");
    std::fs::write(&path, "abc").unwrap();
    // Editor open jobs canonicalize the path before putting it in the document.
    // The headless fixture constructs the document directly, so do the same here.
    let path = crate::files::resolve_path(&path).unwrap();
    (temp, path)
}

#[gpui::test]
fn gpui_picker_opens_another_pane_and_preserves_navigation_history(cx: &mut TestAppContext) {
    let (temp, source) = workspace_fixture();
    let target = source.with_file_name("target.rs");
    std::fs::write(&target, "fn target() {}").unwrap();
    let root = crate::files::resolve_path(temp.path()).unwrap();
    let (view, cx) = fixture(cx, "abc", source.to_str());
    view.update(cx, |v, _| {
        v.services.root = root.clone();
        v.explorer.index =
            Some(crate::navigation::build_index(root, &Default::default(), || false).into());
    });

    let command = |cx: &mut VisualTestContext, name: &str| {
        cx.update(|window, app| view.update(app, |v, cx| v.command(name.into(), window, cx)));
        cx.run_until_parked();
    };
    command(cx, "Files target");
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.path.as_ref(), Some(&target));
        assert_eq!(v.model.panes.documents().count(), 2);
    });

    command(cx, "JumpBack");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.path.as_ref(), Some(&source))
    });
    command(cx, "JumpForward");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.path.as_ref(), Some(&target))
    });
    command(cx, "SearchResults");
    view.read_with(cx, |v, _| {
        assert!(
            v.services.panel.as_ref().unwrap().rows[0]
                .label
                .contains("target.rs")
        )
    });
}

#[gpui::test]
fn gpui_project_replacement_uses_dirty_buffers_and_rejects_stale_disk(cx: &mut TestAppContext) {
    let (temp, open) = workspace_fixture();
    let closed = open.with_file_name("closed.txt");
    std::fs::write(&open, "α=1\r\n").unwrap();
    std::fs::write(&closed, "β=2\nβ=3\n").unwrap();
    let root = crate::files::resolve_path(temp.path()).unwrap();
    let (view, cx) = fixture(cx, "α=1\r\n", open.to_str());
    view.update(cx, |v, _| {
        v.services.root = root.clone();
        v.explorer.index =
            Some(crate::navigation::build_index(root, &Default::default(), || false).into());
        v.model.editor.buffer.disk_state = Some(crate::files::disk_state(&open).unwrap());
        v.model.editor.buffer.replace(2..3, "9");
    });
    let command = |cx: &mut VisualTestContext, name: &str| {
        cx.update(|window, app| view.update(app, |v, cx| v.command(name.into(), window, cx)));
        cx.run_until_parked();
    };
    let preview = |cx: &mut VisualTestContext| {
        command(cx, r"ProjectReplaceRegex (\p{L})=(\d)");
        cx.simulate_input("$2:$1");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            let panel = v.services.panel.as_ref().unwrap();
            assert_eq!(panel.rows.len(), 4);
            assert!(panel.rows.iter().any(|row| row.detail.contains("9:α")));
        });
    };

    preview(cx);
    std::fs::write(&closed, "external").unwrap();
    cx.simulate_keystrokes("enter");
    workspace_finish(&view, cx);
    view.read_with(cx, |v, _| {
        assert!(
            v.model
                .editor
                .message
                .contains("changed since the replacement preview"),
            "{}",
            v.model.editor.message
        );
        assert!(v.model.find(&closed).is_none());
        assert_eq!(v.model.editor.buffer.text, "α=9\r\n");
    });

    std::fs::write(&closed, "β=2\nβ=3\n").unwrap();
    preview(cx);
    cx.simulate_keystrokes("down space");
    assert_eq!(
        view.read_with(cx, |v, _| v.services.panel.as_ref().unwrap().rows[0]
            .label
            .clone()),
        "Apply 2 selected replacement(s)"
    );
    cx.simulate_keystrokes("space ctrl-enter");
    workspace_finish(&view, cx);
    workspace_finish(&view, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text, "9:α\r\n");
        assert_eq!(
            v.model
                .get(v.model.find(&closed).unwrap())
                .unwrap()
                .buffer
                .text,
            "2:β\n3:β\n"
        );
    });
    assert_eq!(std::fs::read_to_string(&open).unwrap(), "α=1\r\n");
    assert_eq!(std::fs::read_to_string(&closed).unwrap(), "β=2\nβ=3\n");
    cx.simulate_keystrokes("u");
    view.read_with(cx, |v, _| assert_eq!(v.model.editor.buffer.text, "α=9\r\n"));
}

#[gpui::test(seeds(0, 23))]
fn gpui_explicit_startup_edits_before_history_and_preserves_every_visit(cx: &mut TestAppContext) {
    use crate::gui::project_state::{ProjectState, RecentKind, Session};

    let temporary = tempfile::tempdir().unwrap();
    let root = crate::files::resolve_path(temporary.path()).unwrap();
    let history_path = root.join("project-state.json");
    let explicit = root.join("opened first café😀.txt");
    let older = root.join("older.md");
    std::fs::write(&explicit, "tracked text\n").unwrap();

    let (view, cx) = fixture(cx, "", None);
    let mut history = ProjectState::default();
    history.record(RecentKind::File, older.clone());
    history.record(RecentKind::Project, root.clone());
    history.session = Some(view.read_with(cx, |v, _| Session::capture(&root, &v.model)));
    let (send, receive) = async_channel::bounded(1);
    view.update(cx, |v, cx| {
        let restore = v.prepare_project_startup(Some(explicit.clone()), cx);
        assert!(!restore);
        let held = cx
            .background_executor()
            .spawn(async move { Ok(receive.recv().await.expect("test supplies project history")) });
        v.load_project_history(history_path.clone(), restore, held, cx);
    });

    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            !v.prompt,
            "project history must not reserve explicit-file input"
        );
        assert_eq!(v.model.editor.buffer.path.as_ref(), Some(&explicit));
        assert_eq!(v.model.editor.buffer.text, "tracked text\n");
        assert!(v.model.editor.buffer.disk_state.is_some());
        assert!(v.explorer.index.is_none());
        assert!(!v.services.manager.loaded && !v.services.manager.busy);
    });

    cx.simulate_keystrokes("i");
    cx.simulate_input("edited ");
    send.try_send(history)
        .unwrap_or_else(|_| panic!("history receiver still alive"));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.path.as_ref(), Some(&explicit));
        assert_eq!(v.model.editor.buffer.text, "edited tracked text\n");
        assert!(v.model.editor.buffer.dirty());
    });

    let saved = view.update(cx, |v, _| v.persist_project_state().unwrap());
    saved.recv_blocking().unwrap().unwrap();
    let persisted = ProjectState::read(&history_path).unwrap();
    assert_eq!(persisted.recent(RecentKind::File), &[explicit, older]);
    assert_eq!(persisted.recent(RecentKind::Project), &[root]);
    assert!(persisted.session.is_some());
}

#[gpui::test]
fn gpui_blank_start_preserves_manual_session_restore(cx: &mut TestAppContext) {
    use crate::gui::project_state::{ProjectState, Session};

    let temporary = tempfile::tempdir().unwrap();
    let root = crate::files::resolve_path(temporary.path()).unwrap();
    let path = root.join("session.txt");
    std::fs::write(&path, "from the previous session").unwrap();
    let mut config = crate::config::Config {
        restore_session: false,
        ..Default::default()
    };
    config.lsp.enabled = false;
    config.background.enabled = false;

    let mut previous = Model::new(config.clone()).unwrap();
    previous.set_buffer(Buffer::new(Rope::new(), Some(path.clone())));
    let previous = crate::gui::documents::Documents::new(previous);
    let mut history = ProjectState::default();
    history.session = Some(Session::capture(&root, &previous));
    let state_path = root.join("project-state.json");
    history.write(&state_path).unwrap();

    let model = Model::new(config).unwrap();
    let (view, cx) = cx.add_window_view(|_, cx| EditorView::new(model, cx));
    view.update(cx, |v, cx| {
        let restore = v.prepare_project_startup(None, cx);
        assert!(!restore);
        assert!(!v.prompt);
        let task = cx.background_executor().spawn(async move { Ok(history) });
        v.load_project_history(state_path, restore, task, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.buffer.path.is_none());
        assert!(!v.prompt);
    });

    view.update(cx, |v, cx| v.restore_project_session(cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.path.as_ref(), Some(&path));
        assert_eq!(v.model.editor.buffer.text, "from the previous session");
    });
}

#[gpui::test]
fn gpui_restores_split_session_and_keeps_moved_tabs_unavailable(cx: &mut TestAppContext) {
    let (temp, first) = workspace_fixture();
    let second = first.with_file_name("second.lua");
    std::fs::write(&second, "left\nright\n").unwrap();
    let root = crate::files::resolve_path(temp.path()).unwrap();
    let (view, cx) = fixture(cx, "abc", first.to_str());
    let command = |cx: &mut VisualTestContext, name: &str| {
        cx.update(|window, app| view.update(app, |v, cx| v.command(name.into(), window, cx)));
        cx.run_until_parked();
    };
    view.update(cx, |v, _| v.services.root = root.clone());
    command(cx, "VSplit");
    command(cx, &format!("e {}", second.display()));
    cx.simulate_keystrokes("end");
    let previous = view.read_with(cx, |v, _| (v.model.id(), v.model.editor.buffer.cursor));
    command(cx, "SaveSession");
    command(cx, "OnlyPane");
    command(cx, "RestoreSession");
    view.read_with(cx, |v, _| {
        assert!(v.model.panes.neighbor(false).is_some());
        assert_eq!(v.model.order.len(), 2);
        assert!(v.model.id() > previous.0);
        assert_eq!(v.model.editor.buffer.cursor, previous.1);
        assert_eq!(v.model.editor.buffer.path.as_ref(), Some(&second));
    });

    std::fs::remove_file(&second).unwrap();
    command(cx, "RestoreSession");
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.buffer.path.is_none());
        assert!(v.model.panes.neighbor(false).is_some());
        assert!(v.model.find(&first).is_some());
        assert!(v.model.find(&second).is_none());
    });
}

#[gpui::test]
fn gpui_git_hunks_preserve_the_editor_buffer_and_unrelated_index_entries(cx: &mut TestAppContext) {
    let executable =
        crate::setup::executable("git").expect("Git is required for repository fixtures");
    let temp = tempfile::tempdir().unwrap();
    let root = crate::files::resolve_path(temp.path()).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new(&executable)
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };

    git(&["init", "-q"]);
    git(&["config", "user.name", "FilaVim Fixture"]);
    git(&["config", "user.email", "fixture@localhost"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["config", "core.autocrlf", "false"]);

    let edited = root.join("code.txt");
    let other = root.join("other.txt");
    let baseline = format!("first\n{}last\n", "context\n".repeat(12));
    let working = baseline
        .replace("first", "changed-first")
        .replace("last", "changed-last");
    std::fs::write(&edited, &baseline).unwrap();
    std::fs::write(&other, "initial\n").unwrap();
    git(&["add", "--", "code.txt", "other.txt"]);
    git(&["commit", "-qm", "Initial"]);
    std::fs::write(&edited, &working).unwrap();
    std::fs::write(&other, "separately staged\n").unwrap();
    git(&["add", "--", "other.txt"]);

    let (view, cx) = fixture(cx, &working, edited.to_str());
    view.update(cx, |v, _| {
        v.services.root = root.clone();
        v.model.editor.buffer.replace(0..0, "UNSAVED ");
    });
    let command = |cx: &mut VisualTestContext, name: &str| {
        cx.update(|window, app| view.update(app, |v, cx| v.command(name.into(), window, cx)));
        cx.run_until_parked();
    };

    command(cx, "GitChanges");
    cx.simulate_keystrokes("enter enter");
    view.read_with(cx, |v, _| {
        assert!(
            v.services.panel.as_ref().unwrap().rows[0]
                .label
                .starts_with("Stage @@")
        );
    });
    std::fs::write(&edited, working.replace("changed-first", "external-first")).unwrap();
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.message.contains("Hunk changed"))
    });
    assert_eq!(git(&["show", ":code.txt"]), baseline);
    std::fs::write(&edited, &working).unwrap();

    command(cx, "GitDiff");
    cx.simulate_keystrokes("enter");
    let staged = git(&["show", ":code.txt"]);
    assert!(staged.contains("changed-first"));
    assert!(!staged.contains("changed-last"));
    assert_eq!(git(&["show", ":other.txt"]), "separately staged\n");
    command(cx, "GitDiff staged");
    cx.simulate_keystrokes("enter");
    assert_eq!(git(&["show", ":code.txt"]), baseline);

    command(cx, "GitStage");
    assert_eq!(git(&["show", ":code.txt"]), working);
    command(cx, "GitUnstage");
    assert_eq!(git(&["show", ":code.txt"]), baseline);
    command(cx, "GitCommit Commit the other file");
    assert_eq!(
        git(&["log", "-1", "--format=%s"]).trim(),
        "Commit the other file"
    );
    assert_eq!(git(&["show", "HEAD:code.txt"]), baseline);
    assert_eq!(git(&["show", "HEAD:other.txt"]), "separately staged\n");
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.buffer.dirty());
        assert!(
            v.model
                .editor
                .buffer
                .text
                .to_string()
                .starts_with("UNSAVED ")
        );
    });
    assert_eq!(std::fs::read_to_string(&edited).unwrap(), working);
}

#[gpui::test]
fn gpui_local_snippet_picker_inserts_a_real_placeholder_session(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "", Some("fixture.html"));
    view.update(cx, |v, cx| v.snippet_picker("section".into(), cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.mode, Mode::Insert);
        assert_eq!(v.model.editor.selection(), Some(13..17));
        assert!(v.model.editor.buffer.text.to_string().contains("<section"));
    });
    cx.simulate_input("café");
    cx.simulate_keystrokes("tab");
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.snippet.is_none());
        assert!(
            v.model
                .editor
                .buffer
                .text
                .to_string()
                .contains("id=\"café\"")
        );
    });
    cx.simulate_keystrokes("escape u u");
    view.read_with(cx, |v, _| assert_eq!(v.model.editor.buffer.text, ""));
}

#[gpui::test]
fn gpui_explorer_renames_and_deletes_a_dirty_document_safely(cx: &mut TestAppContext) {
    use crate::gui::services::Choice;
    let temp = tempfile::tempdir().unwrap();
    let root = crate::files::resolve_path(temp.path()).unwrap();
    let parent = root.join("source");
    let file = parent.join("fixture.lua");
    let renamed = root.join("renamed");
    let (view, cx) = fixture(cx, "", None);

    let command = |cx: &mut VisualTestContext, name: &str| {
        cx.update(|window, app| view.update(app, |v, cx| v.command(name.into(), window, cx)));
        cx.run_until_parked();
    };
    let select = |cx: &mut VisualTestContext, label: &str| {
        view.update(cx, |v, cx| {
            let index = crate::navigation::build_index(root.clone(), &Default::default(), || false);
            v.explorer.rows = index
                .entries
                .into_iter()
                .filter(|entry| entry.relative.components().count() == 1)
                .map(|entry| crate::navigation::TreeRow {
                    entry,
                    depth: 0,
                    expanded: false,
                })
                .collect();
            v.explorer.selected = v
                .explorer
                .rows
                .iter()
                .position(|row| row.entry.label == label)
                .unwrap();
            cx.notify();
        });
    };
    view.update(cx, |v, _| {
        v.services.root = root.clone();
        v.explorer.root = root.clone();
    });

    command(cx, "NewDirectory source");
    assert!(parent.is_dir());
    select(cx, "source");
    command(cx, "NewFile fixture.lua");
    // Creating the file plans and commits separately. It can exist on disk
    // before the commit result is published and the editor can accept Open.
    workspace_finish(&view, cx);
    workspace_finish(&view, cx);
    assert!(file.is_file());
    view.read_with(cx, |v, _| assert!(!v.services.workspace_active()));

    view.update(cx, |v, cx| {
        v.explorer.focused = false;
        v.request(
            Request::Open {
                path: file.clone(),
                revision: v.model.editor.buffer.revision,
            },
            cx,
        );
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.find(&file), Some(v.model.id()));
    });
    cx.simulate_keystrokes("i");
    cx.simulate_input("return 42");
    cx.simulate_keystrokes("escape");
    command(cx, "VSplit");
    command(cx, "ExplorerActions");
    view.read_with(cx, |v, _| {
        assert!(v.services.panel.as_ref().unwrap().rows.iter().any(
            |row| matches!(&row.choice, Choice::Command(command) if command == "RenameEntry")
        ));
    });
    cx.simulate_keystrokes("escape");
    command(cx, "RenameEntry renamed");
    workspace_finish(&view, cx);
    view.read_with(cx, |v, _| {
        assert!(v.confirmation.is_some(), "{}", v.model.editor.message);
    });
    cx.simulate_keystrokes("left enter");
    workspace_finish(&view, cx);
    let renamed_file = renamed.join("fixture.lua");
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.model.find(&renamed_file),
            Some(v.model.id()),
            "{}",
            v.model.editor.message
        );
        assert!(v.model.editor.buffer.dirty());
        assert_eq!(
            v.model.panes.documents().collect::<Vec<_>>(),
            vec![v.model.id(); 2]
        );
    });

    select(cx, "renamed");
    command(cx, "DeleteEntry");
    workspace_finish(&view, cx);
    cx.simulate_keystrokes("left enter");
    workspace_finish(&view, cx);
    assert!(!renamed.exists());
    view.read_with(cx, |v, _| {
        let buffer = &v.model.editor.buffer;
        assert!(buffer.path.is_none());
        assert!(buffer.dirty());
        assert_eq!(buffer.text, "return 42");
    });
}

#[gpui::test]
fn gpui_workspace_annotation_rejection_and_expansion_preserve_selection_and_focus(
    cx: &mut TestAppContext,
) {
    let (temp, path) = workspace_fixture();
    let (view, cx) = fixture(cx, "abc", path.to_str());
    view.update(cx, |v, _| {
        v.model.editor.buffer.cursor = 1;
        v.model.editor.set_mode(Mode::Visual);
        v.model.editor.anchor = Some(0);
    });
    let value = serde_json::json!({"documentChanges":[{"textDocument":{"uri":crate::lsp::uri(&path).unwrap(),"version":0},"edits":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":1}},"newText":"X","annotationId":"reason"}]}],"changeAnnotations":{"reason":{"label":"Rename field","description":"Public API change","needsConfirmation":true}}});
    workspace_stage(&view, cx, temp.path(), value);
    view.read_with(cx, |v, _| {
        assert!(v.confirmation.is_some(), "{}", v.model.editor.message);
        assert!(matches!(
            v.confirmation.as_ref().unwrap().decision,
            Decision::Workspace {
                expanded: false,
                ..
            }
        ));
        assert!(v.services.workspace_approval().unwrap().reasons[0].contains("Public API change"));
        assert_eq!(v.model.editor.buffer.text, "abc");
    });
    cx.simulate_keystrokes("d");
    view.read_with(cx, |v, _| {
        assert!(matches!(
            v.confirmation.as_ref().unwrap().decision,
            Decision::Workspace { expanded: true, .. }
        ))
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| {
        assert!(v.confirmation.is_none());
        assert!(!v.services.workspace_active());
        assert_eq!(v.model.editor.buffer.cursor, 1);
        assert_eq!(v.model.editor.anchor, Some(0));
        assert_eq!(v.model.editor.buffer.text, "abc");
    });
    cx.update(|window, app| assert!(view.read(app).focus.is_focused(window)));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "abc");
}
#[gpui::test]
fn gpui_workspace_approve_rename_blocks_input_and_save_until_reconciled(cx: &mut TestAppContext) {
    let (temp, path) = workspace_fixture();
    let renamed = path.with_file_name("renamed.rs");
    let (view, cx) = fixture(cx, "abc", path.to_str());
    view.update(cx, |v, _| {
        v.model.editor.buffer.disk_state = Some(crate::files::disk_state(&path).unwrap());
        v.model.editor.set_mode(Mode::Insert);
        v.model.editor.buffer.cursor = 2;
    });
    workspace_stage(
        &view,
        cx,
        temp.path(),
        serde_json::json!({"documentChanges":[{"kind":"rename","oldUri":crate::lsp::uri(&path).unwrap(),"newUri":crate::lsp::uri(&renamed).unwrap()}]}),
    );
    // Reject is the default choice; approval must be explicit.
    // Keep the executor parked until the input and save checks have run. The
    // commit can finish on its worker as soon as Enter submits it.
    cx.update(|window, app| {
        for key in ["left", "enter"] {
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), app);
        }
        view.update(app, |v, cx| {
            assert!(
                v.services.workspace_executing(),
                "{}",
                v.model.editor.message
            );
            v.replace_text_in_range(None, "unwanted", window, cx);
            let request = v.model.editor.save(None, false).unwrap();
            v.request(request, cx);
            assert!(!v.files.has_pending_job());
        });
    });
    workspace_finish(&view, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text, "abc");
        assert_eq!(v.model.editor.buffer.cursor, 2);
        assert_eq!(
            v.model.find(&renamed),
            Some(v.model.id()),
            "{}",
            v.model.editor.message
        );
        assert!(!v.services.workspace_active());
    });
    assert!(!path.exists());
    assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "abc");
    cx.update(|window, app| assert!(view.read(app).focus.is_focused(window)));
}
#[gpui::test]
fn gpui_workspace_disk_change_during_annotation_approval_rejects_execution(
    cx: &mut TestAppContext,
) {
    let (temp, path) = workspace_fixture();
    let (view, cx) = fixture(cx, "abc", path.to_str());
    let value = serde_json::json!({"documentChanges":[{"textDocument":{"uri":crate::lsp::uri(&path).unwrap(),"version":0},"edits":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":1}},"newText":"X","annotationId":"a"}]}],"changeAnnotations":{"a":{"label":"Sensitive change","needsConfirmation":true}}});
    workspace_stage(&view, cx, temp.path(), value);
    std::fs::write(&path, "external").unwrap();
    cx.simulate_keystrokes("left enter");
    workspace_finish(&view, cx);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text, "abc");
        assert!(!v.services.workspace_active());
        assert!(
            v.model.editor.message.contains("Filesystem changed"),
            "{}",
            v.model.editor.message
        );
    });
}

#[gpui::test]
fn gpui_movement_defaults_and_chords_follow_the_real_modal_dispatcher(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "one two\nabc\ndef", None);
    for (keys, offset) in [
        ("d", 1),
        ("s", 9),
        ("a", 8),
        ("w", 0),
        ("e", 4),
        ("q", 0),
        ("$", 7),
        ("0", 0),
        ("shift-g", 12),
        ("g g", 0),
        ("right down", 9),
        ("left up", 0),
        ("ctrl-end", 12),
        ("ctrl-home", 0),
    ] {
        cx.simulate_keystrokes(keys);
        view.read_with(cx, |v, _| {
            assert_eq!(v.model.editor.buffer.cursor, offset, "{keys}");
            assert_eq!(v.model.editor.buffer.revision, 0);
        });
    }
}

#[gpui::test]
fn gpui_movement_add_remove_held_keys_and_explorer_are_mode_local(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let (view, cx) = fixture(cx, "one two", None);
    view.update(cx, |v, _| v.settings_path = path.clone());
    // Keep Insert underneath the surface so the platform text callbacks
    // would mutate the document without the Reference focus guard.
    cx.simulate_keystrokes("i f1 enter");
    cx.simulate_input("movement");
    cx.simulate_keystrokes("enter right right enter space");
    cx.update(|window, app| {
        view.update(app, |v, cx| {
            v.key(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("space").unwrap(),
                    is_held: true,
                },
                window,
                cx,
            );
            v.replace_and_mark_text_in_range(None, "文", None, window, cx);
            v.replace_text_in_range(None, "text", window, cx);
        })
    });
    cx.simulate_keystrokes("k enter");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.model.keymap.sequences(Mode::Normal, Action::Up),
            ["w", "up", "space k"]
        );
        assert!(v.model.marked.is_none());
        assert_eq!(v.model.editor.mode, Mode::Insert);
        assert_eq!(v.model.editor.buffer.text, "one two");
    });
    cx.simulate_keystrokes("right right delete enter");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.model.editor.config.keybindings.is_empty())
    });
    cx.simulate_keystrokes("shift-tab enter k enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    view.update(cx, |v, _| {
        assert_eq!(
            v.model.keymap.sequences(Mode::Explorer, Action::Up),
            ["k", "up"]
        );
        v.explorer.focused = true;
        v.explorer.selected = 1;
    });
    cx.simulate_keystrokes("k");
    view.read_with(cx, |v, _| {
        assert_eq!(v.explorer.selected, 0);
        assert_eq!(
            v.model.keymap.sequences(Mode::Normal, Action::Up),
            ["w", "up"]
        );
    });
}

#[gpui::test]
fn gpui_movement_settings_capture_isolates_commands_and_cancels(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "keep this buffer", Some("fixture.txt"));
    cx.simulate_keystrokes("d space ,");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.mode, Mode::Command);
        assert_eq!(v.model.editor.command, "set ");
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |v, _| {
        assert!(
            v.reference.is_some(),
            "bare :set should open movement settings"
        );
        assert!(!v.input_enabled());
    });

    cx.simulate_keystrokes("enter ctrl-w ctrl-s ctrl-f ctrl-e f1 x i escape");
    view.read_with(cx, |v, _| {
        assert!(v.reference.is_some());
        assert!(!v.model.editor.help);
        assert!(!v.explorer.focused);
        assert!(!v.files.has_pending_job());
        assert!(v.confirmation.is_none());
        assert!(!v.prompt);
        assert_eq!(v.model.editor.mode, Mode::Normal);
        assert_eq!(v.model.editor.buffer.cursor, 1);
        assert_eq!(v.model.editor.buffer.revision, 0);
        assert!(v.model.editor.config.keybindings.is_empty());
    });
    cx.simulate_keystrokes("escape d");
    cx.update(|window, app| assert!(view.read(app).focus.is_focused(window)));
    view.read_with(cx, |v, _| {
        assert!(v.reference.is_none());
        assert_eq!(v.model.editor.buffer.cursor, 2);
        assert_eq!(v.model.editor.buffer.text, "keep this buffer");
    });
}

#[gpui::test]
fn gpui_movement_remaps_all_tabs_then_resets_only_the_selected_action(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let (view, cx) = fixture(cx, "one two", Some("first.txt"));
    let other = view.update(cx, |v, _| {
        v.settings_path = path.clone();
        v.model
            .add(
                Buffer::new(Rope::from_str("another"), Some("other.txt".into())),
                false,
            )
            .unwrap()
    });
    cx.simulate_keystrokes("/ escape space , enter");
    cx.simulate_keystrokes("down down down enter s enter");
    assert!(!path.exists(), "an exact conflict must not write");
    cx.simulate_keystrokes("backspace space enter");
    assert!(!path.exists(), "a prefix must not shadow the leader");
    cx.simulate_keystrokes("backspace l enter");
    cx.run_until_parked();
    let saved = || crate::config::Config::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved().keybindings["normal"]["l"], "right");

    cx.simulate_keystrokes("tab down down down enter h enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("tab down down down down down enter e enter");
    assert!(
        !saved().keybindings.contains_key("insert"),
        "typing must stay available"
    );
    cx.simulate_keystrokes("ctrl-right enter");
    cx.run_until_parked();
    assert_eq!(saved().keybindings["insert"]["ctrl-right"], "word_forward");
    cx.simulate_keystrokes("escape d l v h");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.mode, Mode::Visual);
        assert_eq!(v.model.editor.selection(), Some(1..3));
        assert_eq!(
            v.model.get(other).unwrap().config.keybindings,
            saved().keybindings
        );
        assert!(!v.model.get(other).unwrap().message.contains("W/A/S/D"));
        assert!(!v.model.editor.config.cursor.enabled);
    });
    cx.simulate_keystrokes("escape home i ctrl-right e escape");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.editor.buffer.text, "one etwo")
    });
    cx.simulate_keystrokes("ctrl-tab l");
    view.read_with(cx, |v, _| {
        assert_eq!(v.model.id(), other);
        assert_eq!(v.model.editor.buffer.cursor, 1);
    });

    cx.simulate_keystrokes("space , enter");
    cx.simulate_keystrokes("down down down r enter");
    cx.run_until_parked();
    assert!(!saved().keybindings.contains_key("normal"));
    assert_eq!(saved().keybindings["visual"]["h"], "right");
    assert_eq!(saved().keybindings["insert"]["ctrl-right"], "word_forward");
    cx.simulate_keystrokes("escape d l");
    view.read_with(cx, |v, _| assert_eq!(v.model.editor.buffer.cursor, 2));
}

#[gpui::test]
fn gpui_movement_failed_save_leaves_the_live_map_and_disk_untouched(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let (view, cx) = fixture(cx, "abc", None);
    cx.simulate_keystrokes("f1 enter");
    cx.simulate_input("movement");
    cx.simulate_keystrokes("enter");
    view.update(cx, |v, _| v.settings_path = path.clone());
    let external = "[keybindings.normal]\nl = 'save'\n";
    std::fs::write(&path, external).unwrap();
    cx.simulate_keystrokes("down down down enter l enter");
    cx.run_until_parked();
    view.read_with(cx, |v, app| {
        assert!(!v.tool_busy);
        assert!(v.model.editor.config.keybindings.is_empty());
        assert!(v.toasts.read(app).manager.entries.iter().any(|entry| {
            entry.notification.category == crate::gui::toast::Category::Error
                && entry.notification.message.contains("changed on disk")
        }));
    });
    cx.simulate_keystrokes("escape l d");
    view.read_with(cx, |v, _| assert_eq!(v.model.editor.buffer.cursor, 1));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
}

#[gpui::test]
fn gpui_reference_preserves_quick_help_document_and_editing_focus(cx: &mut TestAppContext) {
    let (view, cx) = fixture(cx, "keep this buffer", Some("fixture.txt"));

    cx.simulate_keystrokes("i");
    cx.simulate_input("dirty ");
    cx.simulate_keystrokes("escape f1");
    let original = view.read_with(cx, |v, _| {
        assert!(v.model.editor.help);
        assert!(v.reference.is_none());
        (
            v.model.id(),
            v.model.panes.active(),
            v.model.editor.buffer.revision,
            v.model.editor.buffer.cursor,
            v.model.order.clone(),
            v.model.dirty_ids(),
        )
    });
    cx.simulate_keystrokes("enter");
    cx.simulate_input("split");
    view.read_with(cx, |v, _| {
        assert!(!v.model.editor.help);
        assert_eq!(
            v.reference
                .as_ref()
                .and_then(reference::ReferenceView::selected_title),
            Some("Tabs and splits")
        );
        assert!(!v.files.has_pending_job());
    });

    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| {
        assert!(v.reference.is_none());
        assert_eq!(
            (
                v.model.id(),
                v.model.panes.active(),
                v.model.editor.buffer.revision,
                v.model.editor.buffer.cursor,
                v.model.order.clone(),
                v.model.dirty_ids(),
            ),
            original
        );
    });
    cx.update(|window, app| assert!(view.read(app).focus.is_focused(window)));
    cx.simulate_keystrokes("i");
    cx.simulate_input("!");
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.model.editor.buffer.text.to_string(),
            "dirty !keep this buffer"
        )
    });
}
