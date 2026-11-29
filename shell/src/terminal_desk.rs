//! Independent terminal tabs and panes shared by the primary and extended desktops.
use super::*;

#[derive(Default)]
pub(super) struct Desk {
    pub tabs: Vec<TermTab>,
    pub active: usize,
    pub side: Option<usize>,
    pub side_focused: bool,
    pub stacked: bool,
    pub spawn_error: Option<String>,
    pub started: bool,
}

impl Desk {
    pub fn focus_tab(&self) -> usize {
        self.side
            .filter(|_| self.side_focused)
            .unwrap_or(self.active)
    }

    pub fn show_tab(&mut self, index: usize) {
        if self.side == Some(index) {
            self.side_focused = true;
        } else if index == self.active {
            self.side_focused = false;
        } else if self.side_focused {
            self.side = Some(index);
        } else {
            self.active = index;
        }
    }

    pub fn merge(&mut self) -> bool {
        let Some(side) = self.side.take() else {
            return false;
        };
        if self.side_focused {
            self.active = side;
        }
        self.side_focused = false;
        true
    }

    pub fn finish_split(&mut self, first: usize, before: usize, stacked: bool) {
        let second = if self.tabs.len() > before {
            Some(self.tabs.len() - 1)
        } else {
            (0..self.tabs.len()).find(|&index| index != first)
        };
        self.active = first;
        self.side = second;
        self.side_focused = second.is_some();
        self.stacked = stacked;
    }

    pub fn navigate(&mut self, action: &str) -> bool {
        match action {
            "shell.next_tab" | "shell.previous_tab" if !self.tabs.is_empty() => {
                let count = self.tabs.len();
                let other = if self.side_focused {
                    Some(self.active)
                } else {
                    self.side
                };
                let step = if action == "shell.previous_tab" {
                    count - 1
                } else {
                    1
                };
                let next = (self.focus_tab() + step) % count;
                self.show_tab(if Some(next) == other {
                    (next + step) % count
                } else {
                    next
                });
            }
            "shell.focus_left" if self.side.is_some() && !self.stacked => self.side_focused = false,
            "shell.focus_right" if self.side.is_some() && !self.stacked => self.side_focused = true,
            "shell.focus_up" if self.side.is_some() && self.stacked => self.side_focused = false,
            "shell.focus_down" if self.side.is_some() && self.stacked => self.side_focused = true,
            _ => return false,
        }
        true
    }

    pub fn pump(&mut self, completions: bool) {
        for tab in &mut self.tabs {
            tab.set_completions(completions);
            tab.pump();
        }
        self.remove_exited();
    }

    fn remove_exited(&mut self) {
        if !self.tabs.iter().any(|tab| tab.exited) {
            return;
        }
        let alive: Vec<bool> = self.tabs.iter().map(|tab| !tab.exited).collect();
        (self.active, self.side) = remap_panes(&alive, self.active, self.side);
        self.tabs.retain(|tab| !tab.exited);
        self.side_focused &= self.side.is_some();
    }

    pub fn close_tab(&mut self, notices: &mut notify::Center) {
        if self.tabs.len() <= 1 {
            return;
        }
        let index = self.focus_tab();
        match self.tabs[index].close() {
            Ok(()) => self.remove_exited(),
            Err(error) => notices.post("Terminal tab kept open", &error, false),
        }
    }

    pub fn copy_output(&mut self, notices: &mut notify::Center) {
        let index = self.focus_tab();
        match self.tabs[index].copy_last_output_to_clipboard() {
            Some(lines) => notices.post(
                "Copied",
                &format!("The last command's output: {lines} lines."),
                false,
            ),
            None => notices.post(
                "Nothing to copy",
                "No command has finished in this terminal yet.",
                false,
            ),
        }
    }

    pub fn show_panes(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        theme: &Theme,
        look: &term::TermLook,
        events: &[Event],
        keyboard: bool,
        text: Option<String>,
    ) {
        let ctx = ui.ctx().clone();
        let mut panes = vec![(self.active, rect)];
        if let Some(side) = self.side {
            let span = if self.stacked {
                rect.height()
            } else {
                rect.width()
            };
            let gap = 25.0_f32.min(span / 4.0);
            let mut first = rect;
            let mut second = rect;
            if self.stacked {
                first.max.y = rect.center().y - gap / 2.0;
                second.min.y = rect.center().y + gap / 2.0;
                ui.painter().hline(
                    rect.x_range(),
                    rect.center().y,
                    Stroke::new(1.0_f32, ui::LINE),
                );
            } else {
                first.max.x = rect.center().x - gap / 2.0;
                second.min.x = rect.center().x + gap / 2.0;
                ui.painter().vline(
                    rect.center().x,
                    rect.y_range(),
                    Stroke::new(1.0_f32, ui::LINE),
                );
            }
            panes = vec![(self.active, first), (side, second)];
        }
        let responses: Vec<_> = panes
            .iter()
            .map(|&(index, pane)| {
                ui.interact(
                    pane,
                    ui.id().with(("terminal-pane", index)),
                    Sense::click_and_drag(),
                )
            })
            .collect();
        if panes.len() > 1 {
            for (n, response) in responses.iter().enumerate() {
                if response.clicked() || response.is_pointer_button_down_on() {
                    self.side_focused = n == 1;
                }
            }
            let pane = panes[usize::from(self.side_focused)].1;
            let mark = Rect::from_min_size(
                pane.left_top() - vec2(0.0, 8.0),
                vec2(36.0_f32.min(pane.width()), 2.0),
            );
            ui.painter().rect_filled(mark, 0.0, theme.main);
        }
        let focused = usize::from(self.side_focused && panes.len() > 1);
        let tab = &mut self.tabs[panes[focused].0];
        if keyboard {
            if !tab.searching() {
                ui.memory_mut(|memory| {
                    let id = responses[focused].id;
                    memory.request_focus(id);
                    memory.set_focus_lock_filter(
                        id,
                        EventFilter {
                            tab: true,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: true,
                        },
                    );
                });
            }
            let (alt, shift) = ui.input(|input| (input.modifiers.alt, input.modifiers.shift));
            tab.handle_events(events, alt, shift, &ctx);
        }
        if let Some(text) = text {
            tab.input(text.as_bytes());
        }
        for (n, (index, pane)) in panes.into_iter().enumerate() {
            self.tabs[index].show(
                ui,
                pane,
                theme,
                &responses[n],
                look,
                keyboard && n == focused,
            );
        }
    }
}

pub(super) enum Action {
    Select(usize),
    New,
    Close,
    Find,
    Copy,
    Split,
    Launcher,
    Desktop(Command),
}

pub(super) struct DesktopControls<'a> {
    pub state: Option<&'a DesktopState>,
    pub layouts: &'a [des_common::ipc::LayoutInfo],
    pub launcher_open: bool,
}

impl Desk {
    pub fn header(
        &self,
        ui: &mut Ui,
        theme: &Theme,
        config: &config::Config,
        showing: bool,
        desktop: Option<DesktopControls<'_>>,
    ) -> (Option<Action>, Option<Rect>) {
        let bounds = ui.available_rect_before_wrap();
        let compact = bounds.width() < 330.0;
        let desktop_inline = bounds.width() >= 715.0;
        let desktop_width = if desktop
            .as_ref()
            .is_some_and(|desktop| desktop.state.is_some())
        {
            if desktop_inline { 370.0 } else { 38.0 }
        } else if desktop.is_some() {
            32.0
        } else {
            0.0
        };
        let controls_width = (if compact { 72.0 } else { 172.0 }) + desktop_width;
        let divider = (bounds.right() - controls_width).max(bounds.left());
        let controls = Rect::from_min_max(pos2(divider, bounds.top()), bounds.max);
        let tab_height = bounds.height().min(36.0);
        let tabs = Rect::from_min_max(
            pos2(bounds.left(), bounds.center().y - tab_height / 2.0),
            pos2(
                (divider - 4.0).max(bounds.left()),
                bounds.center().y + tab_height / 2.0,
            ),
        );
        let mut action = None;
        let mut popup = None;
        let viewport = ui.ctx().viewport_id();
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt(("terminal-tabs", viewport))
                .max_rect(tabs)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(tabs));
                ui.spacing_mut().item_spacing.x = 4.0;
                let focused = self.focus_tab();
                let width = tabs.width().clamp(36.0, 148.0);
                let active_id = ui.id().with("focused-tab");
                let active = (focused, tabs.width());
                let changed = ui.data_mut(|data| {
                    let previous = data.get_temp::<(usize, f32)>(active_id);
                    data.insert_temp(active_id, active);
                    previous != Some(active)
                });
                let scroll_id = "tabs-scroll";
                let mut scroll = egui::ScrollArea::horizontal()
                    .id_salt(scroll_id)
                    .auto_shrink([false, true])
                    .animated(false);
                if changed {
                    let state_id = ui.make_persistent_id(egui::Id::new(scroll_id));
                    let offset = egui::scroll_area::State::load(ui.ctx(), state_id)
                        .unwrap_or_default()
                        .offset
                        .x;
                    let start = (width + ui.spacing().item_spacing.x) * focused as f32;
                    scroll = scroll.horizontal_scroll_offset(
                        offset.clamp((start + width - tabs.width()).max(0.0).min(start), start),
                    );
                }
                scroll.show(ui, |ui| {
                    for (index, terminal) in self.tabs.iter().enumerate() {
                        let dir = terminal.cwd();
                        let folder = folder_label(dir.as_deref());
                        let process = terminal
                            .foreground_process()
                            .unwrap_or_else(|| "shell".into());
                        let in_view = index == self.active || self.side == Some(index);
                        let response = tab(
                            ui,
                            theme,
                            Tab {
                                number: index + 1,
                                name: &folder,
                                process: &process,
                                busy: terminal.busy(),
                                selected: showing && index == focused,
                                current: in_view && (!showing || index != focused),
                            },
                            width,
                            config.terminal_tab_animation
                                && config.animate
                                && !config.appearance.reduce_motion,
                        );
                        let status = if terminal.persistent_id.is_some() {
                            "Restores after a shell restart"
                        } else {
                            "Closes when the graphical shell restarts"
                        };
                        let directory = dir
                            .as_deref()
                            .map_or(folder, |path| path.display().to_string());
                        if response
                            .on_hover_text(format!("{directory}\n{process}\n{status}"))
                            .clicked()
                        {
                            action = Some(Action::Select(index));
                        }
                    }
                });
            },
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt(("terminal-actions", viewport))
                .max_rect(controls)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(controls));
                ui.spacing_mut().item_spacing.x = 4.0;
                if new_tab_button(ui, theme, self.tabs.len() < MAX_TABS) {
                    action = Some(Action::New);
                }
                if compact {
                    let menu = ui.menu_button("⋯", |ui| {
                        ui.set_min_width(155.0);
                        self.terminal_buttons(ui, theme, true, &mut action);
                        popup = Some(ui.min_rect().expand(8.0));
                    });
                    menu.response.on_hover_text("Terminal actions");
                } else {
                    self.terminal_buttons(ui, theme, false, &mut action);
                }
                if let Some(desktop) = desktop {
                    if desktop.state.is_some() && !desktop_inline {
                        let menu = ui.menu_button("≡", |ui| {
                            desktop_menu(ui, desktop, &mut action);
                            if action.is_some() {
                                ui.close_menu();
                            }
                            popup = Some(ui.min_rect().expand(8.0));
                        });
                        menu.response.on_hover_text("Desktop controls");
                    } else {
                        desktop_buttons(ui, theme, desktop, &mut action);
                    }
                }
            },
        );
        (action, popup)
    }

    fn terminal_buttons(
        &self,
        ui: &mut Ui,
        theme: &Theme,
        menu: bool,
        action: &mut Option<Action>,
    ) {
        let current = self.tabs.get(self.focus_tab());
        let split = if self.side.is_some() {
            "Merge panes"
        } else {
            "Split terminal"
        };
        let controls = [
            (
                Icon::Close,
                "Close terminal tab",
                "shell.quit",
                self.tabs.len() > 1,
                false,
                Action::Close,
            ),
            (
                Icon::SplitPane,
                split,
                "shell.split_right",
                current.is_some(),
                self.side.is_some(),
                Action::Split,
            ),
            (
                Icon::Search,
                "Find in terminal",
                "terminal.find",
                current.is_some(),
                current.is_some_and(TermTab::searching),
                Action::Find,
            ),
            (
                Icon::Copy,
                "Copy last command output",
                "",
                current.is_some(),
                false,
                Action::Copy,
            ),
        ];
        for (icon, label, shortcut, enabled, lit, what) in controls {
            let hint = if shortcut.is_empty() {
                label.to_string()
            } else {
                shortcuts::hint(ui.ctx(), label, shortcut)
            };
            let clicked = if menu {
                ui.add_enabled(enabled, egui::Button::new(label))
                    .on_hover_text(hint)
                    .clicked()
            } else {
                ui.add_enabled_ui(enabled, |ui| ui::icon_button(ui, theme, icon, 28.0, lit))
                    .inner
                    .on_hover_text(hint)
                    .clicked()
            };
            if clicked {
                *action = Some(what);
                if menu {
                    ui.close_menu();
                }
            }
        }
    }
}

fn new_tab_button(ui: &mut Ui, theme: &Theme, enabled: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        vec2(32.0, 32.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, "New terminal tab")
    });
    let fill = if !enabled {
        ui::TRACK
    } else if response.is_pointer_button_down_on() || response.hovered() {
        theme.main.gamma_multiply(0.84)
    } else {
        theme.main
    };
    ui.painter().circle_filled(rect.center(), 15.0, fill);
    if ui::shows_focus(&response) {
        ui.painter()
            .circle_stroke(rect.center(), 17.0, Stroke::new(1.0_f32, theme.main));
    }
    let ink = Stroke::new(2.0_f32, if enabled { ui::GROUND } else { ui::LABEL });
    for axis in [vec2(5.0, 0.0), vec2(0.0, 5.0)] {
        ui.painter()
            .line_segment([rect.center() - axis, rect.center() + axis], ink);
    }
    let label = if enabled {
        "New terminal tab"
    } else {
        "Maximum of 9 terminal tabs"
    };
    response
        .on_hover_text(shortcuts::hint(ui.ctx(), label, "shell.new_tab"))
        .clicked()
}

fn desktop_menu(ui: &mut Ui, desktop: DesktopControls<'_>, action: &mut Option<Action>) {
    let Some(state) = desktop.state else { return };
    ui.set_min_width(172.0);
    if ui
        .button(if desktop.launcher_open {
            "Close Applications"
        } else {
            "Applications"
        })
        .clicked()
    {
        *action = Some(Action::Launcher);
    }
    let has_window = has_primary_window(state);
    if ui
        .add_enabled(has_window, egui::Button::new("Fullscreen application"))
        .clicked()
    {
        *action = Some(Action::Desktop(Command::Fullscreen));
    }
    if ui
        .add_enabled(has_window, egui::Button::new("Snap windows"))
        .clicked()
    {
        *action = Some(Action::Desktop(Command::Snap));
    }
    ui.separator();
    let shown = layout_in_view(state, desktop.layouts);
    for kind in des_common::ipc::LayoutKind::ALL {
        if ui
            .selectable_label(shown == kind, layout_label(kind))
            .clicked()
        {
            *action = Some(Action::Desktop(Command::Layout(kind)));
        }
    }
    ui.separator();
    for workspace in 0..des_common::ipc::WORKSPACES {
        if ui
            .selectable_label(
                state.workspace == workspace,
                format!("Workspace {}", workspace + 1),
            )
            .clicked()
        {
            *action = Some(Action::Desktop(workspace_command(ui, state, workspace)));
        }
    }
}

fn has_primary_window(state: &DesktopState) -> bool {
    state.apps.iter().any(|app| {
        app.screen == 0
            && app.workspace == state.workspace
            && app.place.slot().is_some()
            && !app.dialog
            && !app.pinned
    })
}

fn layout_label(kind: des_common::ipc::LayoutKind) -> &'static str {
    use des_common::ipc::LayoutKind;
    match kind {
        LayoutKind::Single => "Single window",
        LayoutKind::Split | LayoutKind::SnapSplit | LayoutKind::SnapRows => "Two windows",
        LayoutKind::Columns | LayoutKind::SnapColumns => "Three columns",
        LayoutKind::Master => "Master and stack",
    }
}

fn workspace_command(ui: &Ui, state: &DesktopState, workspace: usize) -> Command {
    match state
        .focus
        .filter(|_| ui.input(|input| input.modifiers.shift))
    {
        Some(index) => Command::SendTo(index, workspace),
        None => Command::Workspace(workspace),
    }
}

fn desktop_buttons(
    ui: &mut Ui,
    theme: &Theme,
    desktop: DesktopControls<'_>,
    action: &mut Option<Action>,
) {
    let DesktopControls {
        state,
        layouts,
        launcher_open,
    } = desktop;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if ui::icon_button(ui, theme, Icon::Apps, 28.0, launcher_open)
            .on_hover_text(shortcuts::hint(
                ui.ctx(),
                "Applications",
                "desktop.launcher",
            ))
            .clicked()
        {
            *action = Some(Action::Launcher);
        }
        let Some(state) = state else { return };
        let has_window = has_primary_window(state);
        if ui
            .add_enabled_ui(has_window, |ui| {
                ui::icon_button(ui, theme, Icon::Fullscreen, 28.0, false)
            })
            .inner
            .on_hover_text(shortcuts::hint(
                ui.ctx(),
                "Fullscreen application",
                "desktop.fullscreen",
            ))
            .clicked()
        {
            *action = Some(Action::Desktop(Command::Fullscreen));
        }
        if ui
            .add_enabled(has_window, egui::Button::new("Snap"))
            .on_hover_text(shortcuts::hint(
                ui.ctx(),
                "Choose where to place windows",
                "desktop.snap",
            ))
            .clicked()
        {
            *action = Some(Action::Desktop(Command::Snap));
        }
        let shown = layout_in_view(state, layouts);
        well(ui, |ui| {
            for kind in des_common::ipc::LayoutKind::ALL.into_iter().rev() {
                if ui::icon_button(ui, theme, Icon::of_layout(kind), 26.0, shown == kind)
                    .on_hover_text(layout_label(kind))
                    .clicked()
                {
                    *action = Some(Action::Desktop(Command::Layout(kind)));
                }
            }
        });
        well(ui, |ui| {
            for workspace in (0..des_common::ipc::WORKSPACES).rev() {
                let here = workspace == state.workspace;
                let has_apps = state
                    .apps
                    .iter()
                    .any(|app| app.workspace == workspace && !app.dialog);
                let (rect, response) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                let painter = ui.painter();
                if here || response.hovered() {
                    painter.rect_filled(rect, 7.0, if here { theme.main } else { ui::TRACK });
                }
                if ui::shows_focus(&response) {
                    painter.rect_stroke(
                        rect,
                        7.0,
                        Stroke::new(1.0_f32, theme.main),
                        StrokeKind::Inside,
                    );
                }
                let ink = if here {
                    ui::GROUND
                } else if has_apps {
                    ui::TEXT
                } else {
                    ui::LABEL
                };
                let name = format!("Workspace {}", workspace + 1);
                painter.text(
                    rect.center() - vec2(0.0, 1.0),
                    egui::Align2::CENTER_CENTER,
                    (workspace + 1).to_string(),
                    ui::display_bold(11.5),
                    ink,
                );
                if has_apps {
                    painter.rect_filled(
                        Rect::from_center_size(
                            rect.center_bottom() - vec2(0.0, 4.0),
                            vec2(8.0, 2.0),
                        ),
                        1.0,
                        theme.main,
                    );
                }
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, here, &name)
                });
                if response
                    .on_hover_text(shortcuts::hint(
                        ui.ctx(),
                        &name,
                        &format!("desktop.workspace_{}", workspace + 1),
                    ))
                    .clicked()
                {
                    *action = Some(Action::Desktop(workspace_command(ui, state, workspace)));
                }
            }
        });
    });
}

impl Desk {
    fn spawn_extended(&mut self, ctx: &egui::Context, config: &config::Config, shell: &str) {
        if self.tabs.len() >= MAX_TABS {
            return;
        }
        let cwd = self
            .tabs
            .get(self.focus_tab())
            .and_then(TermTab::cwd)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"));
        match TermTab::spawn(shell, &cwd, ctx.clone(), config.scrollback) {
            Ok(tab) => {
                self.tabs.push(tab);
                self.show_tab(self.tabs.len() - 1);
                self.spawn_error = None;
            }
            Err(error) => self.spawn_error = Some(error.to_string()),
        }
    }

    fn split_extended(
        &mut self,
        ctx: &egui::Context,
        config: &config::Config,
        shell: &str,
        stacked: bool,
    ) {
        if self.merge() {
            return;
        }
        let first = self.active;
        let before = self.tabs.len();
        self.spawn_extended(ctx, config, shell);
        self.finish_split(first, before, stacked);
    }

    pub fn show_extended(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        config: &config::Config,
        shell: &str,
        notices: &mut notify::Center,
    ) {
        let ctx = ui.ctx().clone();
        shortcuts::publish(&ctx, &config.shortcuts);
        if !self.started {
            self.started = true;
            self.spawn_extended(&ctx, config, shell);
        }
        let bounds = ctx.screen_rect();
        let outer = bounds.shrink(des_common::frame::GAP);
        let header = Rect::from_min_size(outer.min, vec2(outer.width(), 48.0));
        let workspace = Rect::from_min_max(pos2(outer.left(), header.bottom()), outer.max);
        let (action, popup) = region(
            ui,
            header,
            vec2(12.0, 0.0),
            Layout::left_to_right(Align::Center),
            |ui| self.header(ui, theme, config, true, None),
        );
        match action {
            Some(Action::Select(index)) => self.show_tab(index),
            Some(Action::New) => self.spawn_extended(&ctx, config, shell),
            Some(Action::Close) => self.close_tab(notices),
            Some(Action::Find) => {
                let index = self.focus_tab();
                self.tabs[index].open_search();
            }
            Some(Action::Copy) => self.copy_output(notices),
            Some(Action::Split) => self.split_extended(&ctx, config, shell, false),
            _ => {}
        }
        if let Some(error) = self.spawn_error.as_ref() {
            if self.tabs.is_empty() {
                region(
                    ui,
                    workspace,
                    vec2(12.0, 12.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.label(format!("Terminal could not start. {error}"));
                    },
                );
                return;
            }
            notices.post("Terminal tab could not open", error, false);
            self.spawn_error = None;
        }
        let keyboard = ctx.input(|input| input.focused) && popup.is_none();
        let mut events = ctx.input(|input| input.events.clone());
        if keyboard {
            events.retain(|event| {
                let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                let action = shell_shortcut(&config.shortcuts, *key, *modifiers);
                match action {
                    Some("shell.new_tab") => self.spawn_extended(&ctx, config, shell),
                    Some("shell.quit") => self.close_tab(notices),
                    Some("shell.split_right" | "shell.split_down") => {
                        self.split_extended(&ctx, config, shell, action == Some("shell.split_down"))
                    }
                    Some(id) if self.navigate(id) => {}
                    _ => return true,
                }
                ctx.input_mut(|input| {
                    input.consume_key(*modifiers, *key);
                });
                false
            });
        }
        material::paint(&ctx, ui.painter(), workspace, 0.0, material::Role::Terminal);
        if self.tabs.is_empty() {
            region(
                ui,
                workspace,
                vec2(12.0, 12.0),
                Layout::top_down(Align::Min),
                |ui| {
                    if ui.button("New terminal tab").clicked() {
                        self.spawn_extended(&ctx, config, shell);
                    }
                },
            );
            return;
        }
        let inner = workspace.shrink2(vec2(18.0, 14.0));
        self.show_panes(
            ui,
            inner,
            theme,
            &config.term_look(),
            &events,
            keyboard,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_desktop_menu_reports_its_popup_while_open() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let theme = Theme::load("signal");
        let config = config::Config::default();
        let desk = Desk::default();
        let state = DesktopState::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(590.0, 760.0));
        let bar = Rect::from_min_size(egui::Pos2::ZERO, vec2(500.0, 44.0));
        let frame = |events| {
            let mut popup = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        popup = region(
                            ui,
                            bar,
                            vec2(12.0, 0.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                desk.header(
                                    ui,
                                    &theme,
                                    &config,
                                    false,
                                    Some(DesktopControls {
                                        state: Some(&state),
                                        layouts: &[],
                                        launcher_open: false,
                                    }),
                                )
                                .1
                            },
                        );
                    });
                },
            );
            (popup, output)
        };
        let (_, initial) = frame(Vec::new());
        let tree = initial.platform_output.accesskit_update.unwrap();
        let bounds = tree
            .nodes
            .iter()
            .find_map(|(_, node)| (node.label() == Some("≡")).then(|| node.bounds()).flatten())
            .expect("desktop menu button");
        let pos = pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );
        for pressed in [true, false] {
            frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        let (popup, _) = frame(Vec::new());
        let popup = popup.expect("open menu must be lifted above native windows");
        assert!(popup.bottom() > bar.bottom());
        assert!(popup.right() <= screen.right());
    }
}
