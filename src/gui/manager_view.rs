//! Native overlay for the existing language-service owner. No second LSP client.
use super::*;
use crate::{
    gui::{
        design::{self, ButtonKind, Metrics, radius, space},
        icons,
        services::RuntimePhase,
    },
    lsp_catalog::{self, CATALOG},
    lsp_manager,
    lsp_manager::{Change, Operation},
};

#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Filter {
    #[default]
    All,
    Installed,
    Available,
    Updates,
}

#[derive(Default)]
pub(super) struct ManagerUi {
    pub open: bool,
    query: String,
    selected: usize,
    filter: Filter,
    workspace_scope: bool,
    confirmation: Option<Operation>,
    scroll: ScrollHandle,
}

#[derive(Clone)]
enum Action {
    Refresh,
    Updates,
    Install,
    DismissRecommendation,
    Remove,
    Rollback,
    RepairRuntime,
    Cleanup,
    Enable,
    Select,
    Start,
    Restart,
    Stop,
    Scope,
    Master,
    Custom,
    Source,
    Downloads,
    Trust,
    Confirm,
    Cancel,
}

/// A manager button: element id, label, the action it runs, its shortcut and weight.
struct Command {
    id: &'static str,
    label: SharedString,
    action: Action,
    keys: Option<&'static str>,
    kind: ButtonKind,
    enabled: bool,
}

impl Command {
    fn new(id: &'static str, label: impl Into<SharedString>, action: Action) -> Self {
        Self {
            id,
            label: label.into(),
            action,
            keys: None,
            kind: ButtonKind::Secondary,
            enabled: true,
        }
    }

    fn keys(mut self, keys: &'static str) -> Self {
        self.keys = Some(keys);
        self
    }

    fn kind(mut self, kind: ButtonKind) -> Self {
        self.kind = kind;
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl EditorView {
    pub(super) fn open_manager(&mut self, cx: &mut Context<Self>) {
        let suggested = self.document_tool().map(|(entry, _)| entry.id);
        self.open_manager_at(suggested, cx);
    }

    pub(super) fn open_manager_at(&mut self, server: Option<&str>, cx: &mut Context<Self>) {
        self.dismiss_popup();
        self.manager_ui.open = true;
        self.manager_ui.workspace_scope = true;
        self.manager_ui.filter = Filter::All;
        self.manager_ui.query.clear();
        self.manager_ui.confirmation = None;
        self.manager_ui.selected = server
            .and_then(|id| CATALOG.iter().position(|entry| entry.id == id))
            .unwrap_or_default();
        self.manager_ui.scroll.set_offset(point(px(0.), px(0.)));

        let paths = self
            .model
            .order
            .iter()
            .filter_map(|id| self.model.get(*id).and_then(|e| e.buffer.path.clone()))
            .collect();
        self.services.manager.set_workspace(&self.services.root);
        self.services.manager.discover_catalog(paths);
        cx.notify();
    }

    pub(super) fn filtered_catalog_entries(&self) -> Vec<&'static lsp_catalog::Entry> {
        let query = self.manager_ui.query.to_lowercase();
        CATALOG
            .iter()
            .filter(|entry| {
                let matches_query =
                    format!("{} {} {}", entry.name, entry.id, entry.languages.join(" "))
                        .to_lowercase()
                        .contains(&query);
                if !matches_query {
                    return false;
                }

                let status = self.services.manager.snapshot.statuses.get(entry.id);

                match self.manager_ui.filter {
                    Filter::All => true,
                    Filter::Installed => status.is_some_and(|s| s.launch.is_some()),
                    Filter::Available => status.is_none_or(|s| s.launch.is_none()),
                    Filter::Updates => status.is_some_and(|s| s.update_available()),
                }
            })
            .collect()
    }

    pub(super) fn manager_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &event.keystroke;

        if self.manager_ui.confirmation.is_some() {
            match k.key.as_str() {
                "escape" => self.manager_action(Action::Cancel, cx),
                "enter" => self.manager_action(Action::Confirm, cx),
                _ => {}
            }
        } else {
            let count = self.filtered_catalog_entries().len();

            match k.key.as_str() {
                "escape" => self.manager_ui.open = false,
                "up" => self.manager_ui.selected = self.manager_ui.selected.saturating_sub(1),
                "down" => {
                    self.manager_ui.selected =
                        (self.manager_ui.selected + 1).min(count.saturating_sub(1))
                }
                "backspace" => {
                    self.manager_ui.query.pop();
                    self.manager_ui.selected = 0;
                }
                "f1" | "f2" | "f3" | "f4" => {
                    self.manager_ui.filter = match k.key.as_str() {
                        "f2" => Filter::Installed,
                        "f3" => Filter::Available,
                        "f4" => Filter::Updates,
                        _ => Filter::All,
                    };
                    self.manager_ui.selected = 0;
                }
                "f5" => self.manager_action(Action::Refresh, cx),
                "f6" => self.manager_action(Action::Updates, cx),
                "f7" => self.manager_action(Action::Custom, cx),
                "enter" => self.manager_action(Action::Install, cx),
                _ if k.modifiers.control => match k.key.as_str() {
                    "s" => self.manager_action(Action::Scope, cx),
                    "r" => self.manager_action(Action::Restart, cx),
                    "i" => self.manager_action(Action::Install, cx),
                    "u" => self.manager_action(Action::Remove, cx),
                    "b" => self.manager_action(Action::Rollback, cx),
                    "e" => self.manager_action(Action::Enable, cx),
                    "p" => self.manager_action(Action::Select, cx),
                    "g" => self.manager_action(Action::Start, cx),
                    "x" => self.manager_action(Action::Stop, cx),
                    "d" => self.manager_action(Action::Master, cx),
                    "t" => self.manager_action(Action::Trust, cx),
                    _ => {}
                },
                _ if !k.modifiers.alt && !k.modifiers.platform => {
                    if let Some(text) = &k.key_char {
                        if text.chars().all(|c| !c.is_control())
                            && self.manager_ui.query.len() < 128
                        {
                            self.manager_ui.query.push_str(text);
                            self.manager_ui.selected = 0;
                        }
                    } else if k.key == "space" {
                        self.manager_ui.query.push(' ');
                        self.manager_ui.selected = 0;
                    }
                }
                _ => {}
            }
        }

        cx.stop_propagation();
        window.prevent_default();
        cx.notify();
    }

    fn manager_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let entry = self
            .filtered_catalog_entries()
            .get(self.manager_ui.selected)
            .copied();

        if matches!(action, Action::Cancel) {
            if self.manager_ui.confirmation.take().is_none() {
                self.services.manager.cancel();
            }
            cx.notify();
            return;
        }

        if matches!(action, Action::Scope) {
            self.manager_ui.workspace_scope = !self.manager_ui.workspace_scope;
            cx.notify();
            return;
        }

        if self.services.manager.busy {
            return;
        }

        let operation = match action {
            Action::Refresh => Some(Operation::Refresh),
            Action::Updates => Some(Operation::CheckUpdates),
            Action::RepairRuntime => {
                self.manager_ui.confirmation = Some(Operation::RepairRuntime);
                None
            }
            Action::Cleanup => {
                self.manager_ui.confirmation = Some(Operation::Cleanup);
                None
            }
            Action::Trust => {
                self.manager_ui.confirmation = Some(Operation::TrustWorkspace(
                    !self.services.manager.snapshot.trusted,
                ));
                None
            }
            Action::Master if !self.model.editor.config.lsp.enabled => {
                self.setting("lsp.enabled".into(), "true".into(), cx);
                Some(Operation::Configure {
                    workspace: self.manager_ui.workspace_scope,
                    change: Change::All(false),
                })
            }
            Action::Master => Some(Operation::Configure {
                workspace: self.manager_ui.workspace_scope,
                change: Change::All(self.services.manager.preferences().all_disabled != Some(true)),
            }),
            Action::Confirm => self.manager_ui.confirmation.take(),
            _ => {
                let Some(entry) = entry else {
                    return;
                };

                let id = entry.id.to_owned();

                match action {
                    Action::Install if entry.supports_host() => {
                        self.manager_ui.confirmation = Some(Operation::Install(id));
                        None
                    }
                    Action::DismissRecommendation => Some(Operation::Configure {
                        workspace: true,
                        change: Change::Dismiss(vec![id]),
                    }),
                    Action::Source => {
                        cx.open_url(entry.source);
                        None
                    }
                    Action::Downloads => {
                        cx.open_url(&entry.download_page());
                        None
                    }
                    Action::Remove => {
                        self.manager_ui.confirmation = Some(Operation::Remove(id));
                        None
                    }
                    Action::Rollback
                        if self
                            .services
                            .manager
                            .snapshot
                            .store
                            .previous
                            .contains_key(entry.package_owner()) =>
                    {
                        self.manager_ui.confirmation = Some(Operation::Rollback(id));
                        None
                    }
                    Action::Enable => {
                        let enabled =
                            lsp_manager::selected(entry, &self.services.manager.preferences());
                        let change = if !entry.complementary && !enabled {
                            Change::Select(id)
                        } else {
                            Change::Enable(id, !enabled)
                        };

                        Some(Operation::Configure {
                            workspace: self.manager_ui.workspace_scope,
                            change,
                        })
                    }
                    Action::Select => Some(Operation::Configure {
                        workspace: self.manager_ui.workspace_scope,
                        change: Change::Select(id),
                    }),
                    Action::Start | Action::Restart | Action::Stop => {
                        self.services.control(
                            entry.id,
                            !matches!(action, Action::Stop),
                            matches!(action, Action::Restart),
                        );
                        self.services.update(&self.model);
                        None
                    }
                    Action::Custom => {
                        let paths = cx.prompt_for_paths(PathPromptOptions {
                            files: true,
                            directories: false,
                            multiple: false,
                            prompt: Some("Choose language-server executable".into()),
                        });
                        let local = self.manager_ui.workspace_scope;
                        cx.spawn(async move |view, cx| {
                            if let Ok(Ok(Some(paths))) = paths.await
                                && let Some(path) = paths.into_iter().next()
                            {
                                let _ = view.update(cx, |v, cx| {
                                    v.services.manager.submit(Operation::Configure {
                                        workspace: local,
                                        change: Change::Custom(
                                            id,
                                            crate::lsp_manager::Launch {
                                                command: path,
                                                args: entry
                                                    .args
                                                    .iter()
                                                    .map(|s| s.to_string())
                                                    .collect(),
                                            },
                                        ),
                                    });
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                        None
                    }
                    _ => None,
                }
            }
        };

        if let Some(operation) = operation {
            if let Operation::Remove(id) = &operation {
                self.services.control(id, false, false);
            }
            self.services.manager.submit(operation);
        }

        cx.notify();
    }

    fn manager_button(&self, command: Command, metrics: Metrics, cx: &Context<Self>) -> AnyElement {
        let theme = &self.theme;
        let Command {
            id,
            label,
            action,
            keys,
            kind,
            enabled,
        } = command;
        let shortcut = keys.map(|keys| {
            div()
                .text_size(px(metrics.small - 0.5))
                .text_color(if kind == ButtonKind::Primary {
                    theme.on_accent.opacity(0.72)
                } else {
                    theme.muted
                })
                .child(keys)
        });

        let button = if enabled {
            design::button(theme, id, label, kind, false, metrics)
                .on_click(cx.listener(move |v, _, _, cx| v.manager_action(action.clone(), cx)))
        } else {
            design::disabled_button(theme, id, label, kind, metrics)
        };
        button
            .h(px((metrics.ui * 2.15).round()))
            .px(px(space::LG))
            .gap(px(space::SM))
            .children(shortcut)
            .into_any_element()
    }

    fn manager_details(
        &self,
        entry: Option<&lsp_catalog::Entry>,
        prefs: &lsp_manager::Preferences,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let busy = self.services.manager.busy;
        let details = div()
            .id("lsp-details")
            .flex_1()
            .min_w(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.manager_ui.scroll)
            .px(px(space::XL + 2.))
            .py(px(space::LG + 2.))
            .flex()
            .flex_col()
            .gap(px(space::LG + 2.));

        let Some(entry) = entry else {
            return details
                .items_center()
                .justify_center()
                .text_color(theme.muted)
                .child(design::icon(icons::SEARCH, metrics.icon * 2., theme.faint))
                .child("No matching servers.")
                .into_any_element();
        };

        let status = self
            .services
            .manager
            .snapshot
            .statuses
            .get(entry.id)
            .cloned()
            .unwrap_or_default();
        let trusted = self.services.manager.snapshot.trusted;
        let can_launch = status.launch.is_some() && trusted && !busy;
        let previous = self
            .services
            .manager
            .snapshot
            .store
            .previous
            .get(entry.package_owner());
        let installed = self
            .services
            .manager
            .snapshot
            .store
            .installed
            .contains_key(entry.package_owner());
        let enabled = lsp_manager::selected(entry, prefs);

        let field = |key: &'static str, value: String| {
            div()
                .flex()
                .flex_shrink_0()
                .gap(px(space::LG))
                .child(
                    div()
                        .w(px(150.))
                        .flex_shrink_0()
                        .text_size(px(metrics.small))
                        .text_color(theme.muted)
                        .child(key),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        let section = |title: &'static str| {
            div()
                .flex_shrink_0()
                .pt(px(space::XS))
                .text_size(px(metrics.small))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted)
                .child(title)
        };

        let heading = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(px(space::SM))
            .child(
                div()
                    .mr(px(space::XS))
                    .text_size(px(metrics.title + 1.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(entry.name),
            )
            .child(design::badge(
                if entry.recommended {
                    "Recommended"
                } else {
                    "Alternative"
                },
                theme.secondary,
                metrics,
            ))
            .child(if enabled {
                design::badge("Enabled", theme.success, metrics)
            } else {
                design::badge("Disabled", theme.muted, metrics)
            })
            .when(status.managed, |heading| {
                heading.child(design::badge("Managed", theme.accent, metrics))
            })
            .when(status.update_available(), |heading| {
                heading.child(design::badge("Update available", theme.info, metrics))
            });

        let mut actions = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .gap(px(space::SM))
            .child(
                self.manager_button(
                    Command::new(
                        "lsp-install",
                        if status.managed {
                            "Update / reinstall"
                        } else {
                            "Install"
                        },
                        Action::Install,
                    )
                    .kind(ButtonKind::Primary)
                    .keys("Ctrl+I")
                    .enabled(!busy && entry.supports_host()),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new(
                        "lsp-enable",
                        if enabled { "Disable" } else { "Enable" },
                        Action::Enable,
                    )
                    .keys("Ctrl+E")
                    .enabled(!busy),
                    metrics,
                    cx,
                ),
            );

        if !entry.complementary {
            actions = actions.child(
                self.manager_button(
                    Command::new("lsp-select", "Use as primary", Action::Select)
                        .keys("Ctrl+P")
                        .enabled(!busy),
                    metrics,
                    cx,
                ),
            );
        }

        actions = actions
            .child(
                self.manager_button(
                    Command::new("lsp-rollback", "Roll back", Action::Rollback)
                        .keys("Ctrl+B")
                        .enabled(previous.is_some() && !busy),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new("lsp-custom", "Custom executable…", Action::Custom)
                        .keys("F7")
                        .enabled(!busy),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new("lsp-uninstall", "Uninstall", Action::Remove)
                        .kind(ButtonKind::Danger)
                        .keys("Ctrl+U")
                        .enabled(installed && !busy),
                    metrics,
                    cx,
                ),
            )
            .child(self.manager_button(
                Command::new("lsp-source", "Project", Action::Source),
                metrics,
                cx,
            ))
            .child(self.manager_button(
                Command::new("lsp-downloads", "Downloads", Action::Downloads),
                metrics,
                cx,
            ));

        let mut details = details
            .child(heading)
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.secondary)
                    .line_height(relative(1.5))
                    .child(entry.notes),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(metrics.small))
                    .text_color(theme.secondary)
                    .child(entry.runtime),
            )
            .child(actions);

        if !trusted {
            let trust_hint = if status.launch.is_some() {
                "This tool is available. Trust this project to let it run for your files."
            } else {
                "You can install the tool now. Project trust is a separate decision."
            };
            details = details.child(
                design::callout(icons::INFO, theme.info, metrics)
                    .child(div().flex_1().min_w_0().child(trust_hint))
                    .child(
                        self.manager_button(
                            Command::new("lsp-setup-trust", "Review trust", Action::Trust)
                                .enabled(!busy && self.services.manager.has_snapshot),
                            metrics,
                            cx,
                        ),
                    ),
            );
        }

        if entry.recommended && status.launch.is_none() && !prefs.dismissed.contains(entry.id) {
            details = details.child(
                self.manager_button(
                    Command::new(
                        "lsp-dismiss-recommendation",
                        "Hide recommendation in this project",
                        Action::DismissRecommendation,
                    )
                    .enabled(!busy),
                    metrics,
                    cx,
                ),
            );
        }

        for warning in [&status.dependency_warning, &status.warning]
            .into_iter()
            .flatten()
        {
            details = details.child(
                design::callout(icons::WARNING, theme.warning, metrics)
                    .items_start()
                    .child(div().flex_1().min_w_0().child(warning.clone())),
            );
        }

        // Runtime: controls and every running instance of this server.
        let controls = div()
            .flex()
            .flex_shrink_0()
            .gap(px(space::SM))
            .child(
                self.manager_button(
                    Command::new("lsp-start", "Start", Action::Start)
                        .keys("Ctrl+G")
                        .enabled(can_launch),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new("lsp-restart", "Restart", Action::Restart)
                        .keys("Ctrl+R")
                        .enabled(can_launch),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new("lsp-stop", "Stop", Action::Stop)
                        .keys("Ctrl+X")
                        .enabled(!busy),
                    metrics,
                    cx,
                ),
            );
        details = details.child(section("RUNTIME")).child(controls);

        let runtimes = self.services.runtime(entry.id);
        if runtimes.is_empty() {
            details = details.child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.muted)
                    .child("No instance. Open a matching file; only selected, enabled servers start on demand."),
            );
        }

        for runtime in runtimes {
            let (tone, filled) = state_tone(runtime.state, &theme);
            let log = format!(
                "Advertised capabilities (not a promise of client support):\n{}\nRecent stderr (bounded 32 KiB; refresh to inspect):\n{}",
                runtime.capabilities, runtime.stderr
            );
            details = details.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(space::SM))
                    .p(px(space::MD + 2.))
                    .rounded(px(radius::MD))
                    .bg(theme.hover)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(space::SM))
                            .child(status_dot(tone, filled))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(runtime.state),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(metrics.small))
                                    .text_color(theme.muted)
                                    .child(runtime.root.display().to_string()),
                            ),
                    )
                    .child(field(
                        "Command",
                        format!("{} {:?}", runtime.command, runtime.args),
                    ))
                    .child(field(
                        "Initialize time",
                        runtime.startup.map_or_else(
                            || "Not completed".into(),
                            |d| format!("{} ms", d.as_millis()),
                        ),
                    ))
                    .children(runtime.failure.map(|failure| {
                        design::callout(icons::ERROR, theme.error, metrics)
                            .items_start()
                            .child(div().flex_1().min_w_0().child(failure))
                    }))
                    .child(
                        div()
                            .font_family(FONT_FAMILY)
                            .text_size(px(metrics.small))
                            .text_color(theme.secondary)
                            .child(log),
                    ),
            );
        }

        // Catalog facts, then how this machine resolved the server.
        use lsp_manager::LaunchOrigin;
        let origin = status.origin.map(|origin| match origin {
            LaunchOrigin::Managed => "Filavim-managed generation",
            LaunchOrigin::Configured => "Explicitly configured executable",
            LaunchOrigin::Workspace => "Workspace-provided executable",
            LaunchOrigin::System => "System executable from PATH",
        });
        details = details
            .child(section("DETAILS"))
            .child(field("Languages", entry.languages.join(", ")))
            .child(field("Files", entry.extensions.join(", ")))
            .child(field("Root markers", entry.roots.join(", ")))
            .child(field("Dependencies", entry.runtime.to_string()))
            .child(field("Source", entry.source.to_string()))
            .child(field("Installation", format!("{:?}", entry.method)))
            .child(field(
                "Platforms",
                format!(
                    "{} / {}",
                    entry.platforms.join(", "),
                    entry.architectures.join(", ")
                ),
            ))
            .child(field(
                "Installed version",
                status
                    .version
                    .clone()
                    .unwrap_or_else(|| "Unknown / not installed".into()),
            ))
            .child(field(
                "Last checked stable version (cached)",
                status
                    .available
                    .clone()
                    .unwrap_or_else(|| "Not checked · use Check updates".into()),
            ))
            .child(field(
                "Ownership",
                if status.managed {
                    "Filavim-managed"
                } else {
                    "External / unavailable (never removed)"
                }
                .into(),
            ))
            .children(previous.map(|previous| {
                field(
                    "Previous managed version",
                    format!("{} · Ctrl-B to roll back", previous.version),
                )
            }))
            .children(origin.map(|origin| field("Launch", origin.into())))
            .children(status.launch.map(|launch| {
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(space::SM))
                    .child(field(
                        "Resolved executable",
                        launch.command.display().to_string(),
                    ))
                    .child(field("Arguments", format!("{:?}", launch.args)))
            }));

        details.into_any_element()
    }

    /// A catalog row: state dot, name, badges and the one-line summary.
    fn manager_row(
        &self,
        index: usize,
        entry: &lsp_catalog::Entry,
        prefs: &lsp_manager::Preferences,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let status = self.services.manager.snapshot.statuses.get(entry.id);
        let runtime = self.services.runtime(entry.id);
        let state = if let Some(instance) = runtime.first() {
            instance.state
        } else if self.services.paused(entry.id) {
            "Stopped"
        } else if status.is_some_and(|status| status.launch.is_some()) {
            "Installed, inactive"
        } else if status.is_none() && !self.services.manager.loaded {
            "Checking installation"
        } else if status.is_none() {
            "Status unavailable"
        } else if entry.supports_host() {
            "Not installed"
        } else {
            "Unsupported platform"
        };

        let role = if entry.recommended {
            "recommended"
        } else {
            "alternative"
        };
        let enabled = if lsp_manager::selected(entry, prefs) {
            "enabled"
        } else {
            "disabled"
        };
        let update = status.is_some_and(|status| status.update_available());
        let installing = self.services.manager.busy
            && matches!(&self.services.manager.operation, Some(Operation::Install(id)) if id == entry.id);

        let mut summary = format!("{state} · {role} · {enabled}");
        if update {
            summary.push_str(" · update available");
        }
        if installing {
            summary.push_str(" · installing/updating");
        }

        let selected = index == self.manager_ui.selected;
        let hover = theme.hover;
        let (tone, filled) = state_tone(state, &theme);

        div()
            .id(("lsp-entry", index))
            .flex()
            .flex_shrink_0()
            .gap(px(space::MD))
            .px(px(space::MD))
            .py(px(space::SM + 1.))
            .rounded(px(radius::MD))
            .when(selected, |row| row.bg(theme.popup_selection))
            .when(!selected, |row| row.hover(move |style| style.bg(hover)))
            .cursor_pointer()
            .on_click(cx.listener(move |v, _, _, cx| {
                v.manager_ui.selected = index;
                v.manager_ui.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }))
            .child(
                div()
                    .h(px(metrics.ui * 1.3))
                    .flex()
                    .items_center()
                    .child(status_dot(tone, filled)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(space::SM))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if selected {
                                        theme.text
                                    } else {
                                        theme.secondary
                                    })
                                    .child(entry.name),
                            )
                            .when(update, |name| {
                                name.child(design::badge("Update", theme.info, metrics))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(metrics.small))
                            .text_color(theme.muted)
                            .child(summary),
                    ),
            )
    }

    pub(super) fn manager_popup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(AnyElement, Point<Pixels>)> {
        let metrics = self.metrics();
        let theme = self.theme;
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 2. * space::XL).clamp(1., 1040.);
        let height = (f32::from(viewport.height) - 2. * space::XL).clamp(1., 700.);
        let entries = self.filtered_catalog_entries();
        self.manager_ui.selected = self
            .manager_ui
            .selected
            .min(entries.len().saturating_sub(1));
        let prefs = self.services.manager.preferences();
        let busy = self.services.manager.busy;
        let trusted = self.services.manager.snapshot.trusted;
        let lsp_off = !self.model.editor.config.lsp.enabled || prefs.all_disabled == Some(true);

        let rows = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| self.manager_row(index, entry, &prefs, metrics, cx))
            .collect::<Vec<_>>();
        let details = self.manager_details(
            entries.get(self.manager_ui.selected).copied(),
            &prefs,
            metrics,
            cx,
        );

        let project = self.services.root.file_name().map_or_else(
            || self.services.root.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let header = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(space::LG))
            .px(px(space::XL))
            .h(px(metrics.title_bar + space::LG))
            .child(design::tile(
                icons::SERVER,
                theme.accent,
                metrics.title + 18.,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(metrics.title))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Language servers"),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(metrics.small))
                            .text_color(theme.muted)
                            .child(format!(
                                "{project} · {} scope · {} servers in the catalog",
                                if self.manager_ui.workspace_scope {
                                    "Workspace"
                                } else {
                                    "Global"
                                },
                                CATALOG.len()
                            )),
                    ),
            )
            .child(if trusted {
                design::badge("Trusted project", theme.success, metrics)
            } else {
                design::badge("Untrusted project", theme.warning, metrics)
            })
            .when(lsp_off, |header| {
                header.child(design::badge("Language servers off", theme.error, metrics))
            })
            .child(
                design::icon_button(&theme, "lsp-manager-close", icons::CLOSE, metrics).on_click(
                    cx.listener(|v, _, _, cx| {
                        v.manager_ui.open = false;
                        v.manager_ui.confirmation = None;
                        cx.notify();
                    }),
                ),
            );

        let query = &self.manager_ui.query;
        let search = div()
            .flex()
            .flex_1()
            .min_w(px(160.))
            .items_center()
            .gap(px(space::SM))
            .h(px((metrics.ui * 2.3).round()))
            .px(px(space::MD))
            .rounded(px(radius::MD))
            .bg(theme.hover)
            .border_1()
            .border_color(theme.accent.opacity(0.5))
            .child(design::icon(icons::SEARCH, metrics.icon - 1., theme.muted))
            .child(div().min_w_0().truncate().child(query.clone()))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(1.5))
                    .h(px(metrics.ui + 3.))
                    .bg(theme.accent),
            )
            .when(query.is_empty(), |search| {
                search.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.faint)
                        .child("Type to filter by name or language"),
                )
            });

        let filters = div()
            .flex()
            .flex_shrink_0()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(radius::MD))
            .bg(theme.hover)
            .border_1()
            .border_color(theme.border)
            .children(
                [
                    ("All", Filter::All),
                    ("Installed", Filter::Installed),
                    ("Available", Filter::Available),
                    ("Updates", Filter::Updates),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (label, filter))| {
                    let active = self.manager_ui.filter == filter;
                    let hover = theme.hover;
                    div()
                        .id(("lsp-filter", i))
                        .flex()
                        .items_center()
                        .gap(px(space::XS + 1.))
                        .h(px((metrics.ui * 2.3).round() - 6.))
                        .px(px(space::MD + 2.))
                        .rounded(px(radius::SM + 1.))
                        .cursor_pointer()
                        .when(active, |segment| {
                            segment
                                .bg(theme.popup_selection)
                                .text_color(theme.text)
                                .font_weight(FontWeight::MEDIUM)
                        })
                        .when(!active, |segment| {
                            segment
                                .text_color(theme.secondary)
                                .hover(move |style| style.bg(hover))
                        })
                        .child(label)
                        .child(
                            div()
                                .text_size(px(metrics.small - 1.))
                                .text_color(theme.muted)
                                .child(format!("F{}", i + 1)),
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.manager_ui.filter = filter;
                            v.manager_ui.selected = 0;
                            cx.notify();
                        }))
                }),
            );

        let toolbar = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(px(space::MD))
            .px(px(space::XL))
            .pb(px(space::LG))
            .child(search)
            .child(filters)
            .child(
                self.manager_button(
                    Command::new("lsp-refresh", "Refresh", Action::Refresh)
                        .keys("F5")
                        .enabled(!busy),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new("lsp-check-updates", "Check updates", Action::Updates)
                        .keys("F6")
                        .enabled(!busy),
                    metrics,
                    cx,
                ),
            );

        let body = div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("lsp-catalog")
                    .w(px((width * 0.34).min(340.)))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .p(px(space::XS))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .border_r_1()
                    .border_color(theme.border)
                    .children(rows),
            )
            .child(details);

        let mut notices = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(space::SM))
            .px(px(space::XL))
            .when(
                self.services.manager.snapshot.managed_node_missing
                    || busy
                    || self.services.manager.error.is_some(),
                |notices| notices.py(px(space::MD)),
            );

        if self.services.manager.snapshot.managed_node_missing {
            notices = notices.child(
                design::callout(icons::WARNING, theme.warning, metrics).child(
                    div()
                        .flex_1()
                        .child("Managed Node executable is missing. Use Repair Node runtime."),
                ),
            );
        }

        if busy {
            let cancelling = self.services.manager.cancelling();
            notices = notices.child(
                design::callout(icons::LOADING, theme.info, metrics)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.services.manager.progress.clone()),
                    )
                    .child(
                        self.manager_button(
                            Command::new(
                                "lsp-cancel",
                                if cancelling {
                                    "Cancellation requested"
                                } else {
                                    "Cancel operation"
                                },
                                Action::Cancel,
                            )
                            .enabled(!cancelling),
                            metrics,
                            cx,
                        ),
                    ),
            );
        }

        if let Some(error) = &self.services.manager.error {
            notices = notices.child(
                design::callout(icons::ERROR, theme.error, metrics)
                    .items_start()
                    .max_h(px(90.))
                    .overflow_hidden()
                    .child(div().flex_1().min_w_0().child(error.clone())),
            );
        }

        let footer = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(px(space::SM))
            .px(px(space::XL))
            .py(px(space::MD + 2.))
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.hover)
            .rounded_b(px(radius::LG))
            .child(
                self.manager_button(
                    Command::new(
                        "lsp-trust",
                        if trusted {
                            "Revoke project trust"
                        } else {
                            "Trust project for LSP"
                        },
                        Action::Trust,
                    )
                    .keys("Ctrl+T")
                    .enabled(!busy && self.services.manager.has_snapshot),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new(
                        "lsp-scope",
                        if self.manager_ui.workspace_scope {
                            "Scope: workspace"
                        } else {
                            "Scope: global"
                        },
                        Action::Scope,
                    )
                    .keys("Ctrl+S"),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new(
                        "lsp-master",
                        if lsp_off { "Enable LSP" } else { "Disable LSP" },
                        Action::Master,
                    )
                    .keys("Ctrl+D")
                    .enabled(!busy),
                    metrics,
                    cx,
                ),
            )
            .child(
                self.manager_button(
                    Command::new(
                        "lsp-repair-runtime",
                        "Repair Node runtime",
                        Action::RepairRuntime,
                    )
                    .enabled(!busy),
                    metrics,
                    cx,
                ),
            )
            .child(self.manager_button(
                Command::new("lsp-cleanup", "Clean unused tools", Action::Cleanup).enabled(!busy),
                metrics,
                cx,
            ))
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .gap(px(space::LG))
                    .child(design::hint(&theme, &["↑", "↓"], "Select", metrics))
                    .child(design::hint(&theme, &["Enter"], "Install", metrics))
                    .child(design::hint(&theme, &["Esc"], "Close", metrics)),
            );

        let card = design::floating(&theme)
            .id("lsp-manager")
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(toolbar)
            .child(body)
            .child(notices)
            .child(footer)
            .children(self.manager_confirmation(metrics, cx));

        // A full-window scrim keeps the manager modal; pointer presses stop here.
        let overlay = div()
            .id("lsp-manager-backdrop")
            .w(viewport.width)
            .h(viewport.height)
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.scrim)
            .font_family(design::UI_FONT)
            .text_size(px(metrics.ui))
            .text_color(theme.text)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(card);

        vec![(
            design::enter(
                overlay,
                "lsp-manager-enter",
                self.model.editor.config.cursor.reduced_motion,
            ),
            point(px(0.), px(0.)),
        )]
    }

    /// The pending manager operation, asked over the manager itself.
    fn manager_confirmation(&self, metrics: Metrics, cx: &Context<Self>) -> Option<AnyElement> {
        let operation = self.manager_ui.confirmation.as_ref()?;
        let theme = self.theme;
        let message = match operation {
            Operation::RepairRuntime => "Download and verify a fresh managed Node runtime? Installed and rollback servers using managed Node are checked before switching.".into(),
            Operation::Cleanup => "Remove unused owned generations? Active and rollback versions and leased generations are retained.".into(),
            Operation::Install(id) => format!(
                "Install/update {id}? This downloads and runs executable software from its official source. Managed runtimes are installed in FilaVim's private tools directory when needed. The existing managed version stays active if validation fails."
            ),
            Operation::Remove(id) => {
                let owner = lsp_catalog::entry(id).map_or(id.as_str(), |entry| entry.package_owner());
                let members = lsp_catalog::CATALOG.iter().filter(|entry| entry.package_owner() == owner)
                    .map(|entry| entry.id).collect::<Vec<_>>().join(", ");
                format!("Remove managed {members} and retained generations? Stop any other Filavim instance using the package first.")
            }
            Operation::Rollback(id) => format!(
                "Validate and activate the previous managed {id} version? The active version is preserved if validation fails."
            ),
            Operation::TrustWorkspace(true) => format!(
                "Trust {} for language services? Servers may execute project tools, build scripts or plugins with your permissions.",
                self.services.root.display()
            ),
            Operation::TrustWorkspace(false) => format!(
                "Revoke language-server trust for {}? Running servers for this project will stop.",
                self.services.root.display()
            ),
            _ => String::new(),
        };
        let caution = matches!(
            operation,
            Operation::Remove(_) | Operation::TrustWorkspace(true) | Operation::Install(_)
        );

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(space::XL))
                .rounded(px(radius::LG))
                .bg(theme.scrim)
                .child(
                    design::floating(&theme)
                        .w(px(500.))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .gap(px(space::LG))
                        .p(px(space::XL + 2.))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap(px(space::LG))
                                .child(design::tile(
                                    if caution { icons::WARNING } else { icons::INFO },
                                    if caution { theme.warning } else { theme.accent },
                                    metrics.title + 18.,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .line_height(relative(1.5))
                                        .child(message),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(space::SM))
                                .child(
                                    self.manager_button(
                                        Command::new("lsp-confirm", "Confirm", Action::Confirm)
                                            .kind(ButtonKind::Primary)
                                            .keys("Enter"),
                                        metrics,
                                        cx,
                                    ),
                                )
                                .child(
                                    self.manager_button(
                                        Command::new("lsp-decline", "Cancel", Action::Cancel)
                                            .keys("Esc"),
                                        metrics,
                                        cx,
                                    ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    #[cfg(all(test, feature = "gpui-tests"))]
    pub(super) fn pending_manager_install(&self) -> Option<&str> {
        match self.manager_ui.confirmation.as_ref() {
            Some(Operation::Install(id)) => Some(id),
            _ => None,
        }
    }

    pub(super) fn document_tool(&self) -> Option<(&'static lsp_catalog::Entry, SetupState)> {
        let editor = &self.model.editor;
        let path = editor.buffer.path.as_deref()?;
        let language = crate::lsp::language(path)?;
        let recommended = lsp_catalog::primary(language)?;
        let manager = &self.services.manager;
        let prefs = manager.preferences();
        let entry = CATALOG
            .iter()
            .find(|entry| {
                !entry.complementary && lsp_manager::selected_for(entry, language, &prefs)
            })
            .unwrap_or(recommended);
        let status = manager.snapshot.statuses.get(entry.id);
        let install_operation = matches!(
            &manager.operation,
            Some(Operation::Install(id)) if lsp_catalog::entry(id)
                .is_some_and(|install| install.package_owner() == entry.package_owner())
        );
        let enabled =
            editor.config.lsp.enabled && lsp_manager::selected_for(entry, language, &prefs);
        let runtime = self
            .services
            .document_runtime_phase(editor.document_id, entry.id);

        let state = if !enabled {
            SetupState::Disabled
        } else if install_operation && manager.busy {
            SetupState::Installing
        } else if install_operation && manager.error.is_some() {
            SetupState::Failed
        } else if let Some(runtime) = runtime {
            match runtime {
                RuntimePhase::Running => SetupState::Ready,
                RuntimePhase::Failed => SetupState::Failed,
                RuntimePhase::Stopped => SetupState::Stopped,
                RuntimePhase::Starting | RuntimePhase::RetryScheduled => SetupState::Starting,
            }
        } else if !manager.has_snapshot || status.is_none() {
            if manager.error.is_some() {
                SetupState::Failed
            } else {
                SetupState::Checking
            }
        } else if status.is_some_and(|status| status.launch.is_some()) && !manager.snapshot.trusted
        {
            SetupState::TrustRequired
        } else if status.is_some_and(|status| status.dependency_warning.is_some()) {
            SetupState::Prerequisite
        } else if status.is_some_and(|status| status.launch.is_some()) {
            if self.services.paused(entry.id) || !editor.config.lsp.auto_start {
                SetupState::Stopped
            } else if manager
                .snapshot
                .trusted_paths
                .contains(&crate::paths::path_key(path))
            {
                SetupState::Starting
            } else {
                SetupState::Available
            }
        } else if prefs.dismissed.contains(entry.id) {
            return None;
        } else if status.is_some_and(|status| status.managed) || !entry.supports_host() {
            SetupState::Failed
        } else {
            SetupState::Missing
        };

        Some((entry, state))
    }

    /// The active file's setup state never starts a manager scan. Clicking opens
    /// the existing manager with the matching primary selected.
    pub(super) fn language_tool_status(
        &self,
        metrics: Metrics,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let (entry, state) = self.document_tool()?;
        let theme = self.theme;
        let (label, color) = state.presentation(&theme);
        let hover = theme.hover;

        Some(
            div()
                .id("status-language-tools")
                .flex()
                .flex_shrink()
                .min_w(px(metrics.icon + space::SM * 2.))
                .items_center()
                .gap(px(space::XS + 1.))
                .h(px(metrics.status_bar - 10.))
                .px(px(space::SM))
                .rounded(px(radius::SM))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .text_color(color)
                .child(design::icon(icons::SERVER, metrics.icon - 2., color))
                .child(div().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.focus(window, cx);
                    view.open_manager_at(Some(entry.id), cx);
                })),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SetupState {
    Checking,
    Missing,
    Installing,
    TrustRequired,
    Available,
    Disabled,
    Stopped,
    Starting,
    Ready,
    Prerequisite,
    Failed,
}

impl SetupState {
    fn presentation(self, theme: &Theme) -> (&'static str, Hsla) {
        match self {
            Self::Checking => ("Checking tools", theme.muted),
            Self::Missing => ("Set up language tools", theme.accent),
            Self::Installing => ("Installing tool", theme.info),
            Self::TrustRequired => ("Review project trust", theme.warning),
            Self::Available => ("Language tools", theme.secondary),
            Self::Disabled => ("Language tools off", theme.muted),
            Self::Stopped => ("Server stopped", theme.muted),
            Self::Starting => ("Starting server", theme.info),
            Self::Ready => ("Language tools ready", theme.success),
            Self::Prerequisite => ("Check tool requirements", theme.warning),
            Self::Failed => ("Check language tools", theme.error),
        }
    }
}

/// Tint of a server state and whether its dot is filled (present) or hollow.
fn state_tone(state: &str, theme: &Theme) -> (Hsla, bool) {
    match state {
        "Running" => (theme.success, true),
        "Starting" | "Retry scheduled" | "Checking installation" => (theme.info, true),
        "Failed" => (theme.error, true),
        "Stopped" | "Installed, inactive" => (theme.secondary, true),
        _ => (theme.muted, false),
    }
}

fn status_dot(color: Hsla, filled: bool) -> Div {
    div()
        .flex_shrink_0()
        .size(px(8.))
        .rounded_full()
        .border_1()
        .border_color(color)
        .when(filled, |dot| dot.bg(color))
}
