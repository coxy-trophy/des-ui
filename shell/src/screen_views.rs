//! Terminal, lock and screensaver surfaces for independent secondary displays.
use super::*;
impl App {
    /// The Apps command for an extended display opens its chooser on the primary shell.
    pub(super) fn show_display_dock(&mut self, ctx: &egui::Context, theme: &Theme, state: Option<&DesktopState>, keys: Vec<Event>) -> Option<dock::Output> {
        let display = self.display_dock?;
        if state.is_none_or(|state| display >= state.screens)
            || self.polkit.active() || self.capture.marking() || self.shortcut_reference.open
        {
            self.display_dock = None;
            self.dock.reset();
            return None;
        }
        let bounds = ctx.screen_rect();
        let rect = egui::Rect::from_min_max(pos2((bounds.right() - 360.0).max(bounds.left()), bounds.top()), bounds.right_bottom());
        ctx.input_mut(|input| input.events.extend(keys));
        let mut result = dock::Output::default();
        egui::Area::new(egui::Id::new("extended-display-apps"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                ui.set_min_size(rect.size());
                ui.set_max_size(rect.size());
                egui::Frame::new().fill(ui::GROUND).inner_margin(20.0).show(ui, |ui| {
                    result = self.dock.panel_on(display, ui, state, &self.config.dock_pins, theme,
                        self.config.animate && !self.config.appearance.reduce_motion);
                });
            });
        if result.keyboard {
            result.overlay = Some(result.overlay.map_or(rect, |area| area.union(rect)));
        } else {
            self.display_dock = None;
            result.overlay = None;
        }
        Some(result)
    }

    pub(super) fn secondary_views(&mut self,ctx:&egui::Context,state:Option<&DesktopState>,locked:bool){
        let count=state.map_or(1,|state|state.screens).min(32);
        let saver = if locked { self.idle_saver.started() } else { None };
        let (style, reduced, on_battery) = (
            self.config.screensaver,
            !self.config.animate || self.config.appearance.reduce_motion,
            self.mon.power.is_some_and(|battery| !battery.plugged),
        );
        let overview = self.desktop.as_ref().and_then(|desktop| desktop.overview.as_ref())
            .filter(|layout| matches!(layout.kind, des_common::ipc::OverviewKind::Snap | des_common::ipc::OverviewKind::Windows));
        let connectors = self.desktop.as_ref().map(|desktop| desktop::connectors(&desktop.displays)).unwrap_or_default();
        self.music.reconcile_displays(&connectors);
        for screen in 1..count {
            if let Some(started) = saver {
                // This surface has never painted desktop content. The compositor
                // keeps ordinary secondary viewports unmapped during the lock.
                ctx.show_viewport_immediate(
                    egui::ViewportId::from_hash_of(("des-saver-display", screen)),
                    ViewportBuilder::default()
                        .with_title(format!("DEs-UI screensaver — display {}", screen + 1))
                        .with_app_id(format!("des-ui-saver-{screen}")),
                    |ctx, class| {
                        if class != egui::ViewportClass::Embedded {
                            screensaver::show(ctx, style, started.elapsed(), reduced, on_battery);
                        }
                    },
                );
            }
            if locked {
                // Made only while locked, so it has never drawn the session either;
                // the compositor shows it for this lock only, when no saver runs.
                let theme = &self.theme;
                ctx.show_viewport_immediate(
                    egui::ViewportId::from_hash_of(("des-lock-display", screen)),
                    ViewportBuilder::default()
                        .with_title(format!("DEs-UI locked — display {}", screen + 1))
                        .with_app_id(format!("des-ui-lock-{screen}")),
                    |ctx, class| {
                        if class != egui::ViewportClass::Embedded {
                            CentralPanel::default().frame(Frame::new().fill(ui::GROUND)).show(ctx, |ui| crate::extended::locked(ui, theme, screen));
                        }
                    },
                );
            }
            if locked {
                continue;
            }
            // Keep sessions with their connector when a display is re-ordered or unplugged.
            // Wait for the display report to name this output before starting a session.
            let connector = connectors.get(screen);
            let covered = state.is_some_and(|state| state.apps.iter().any(|app| app.screen == screen
                && app.workspace == state.workspace && app.place.slot().is_some()));
            let layout = overview.filter(|layout| layout.screen == screen);
            let visible = !covered && layout.is_none();
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of(("des-display", screen + 1)),
                ViewportBuilder::default()
                    .with_title(format!("des-ui display {}", screen + 1))
                    .with_app_id("des-ui"),
                |ctx, class| {
                    if class != egui::ViewportClass::Embedded {
                        self.wallpaper.publish(ctx, &self.config.appearance);
                        CentralPanel::default().frame(Frame::new().fill(ui::GROUND)).show(ctx, |ui| {
                            let bounds = ctx.screen_rect();
                            material::paint(ctx, ui.painter(), bounds, 0.0, material::Role::Background);
                            if let Some(connector) = connector.filter(|_| visible) {
                                if matches!(&self.music.display, Some(desktop::WorkspaceDisplay::External(name)) if name == connector) {
                                    self.music.set_lyrics_motion(!reduced);
                                    self.music.show(ui, bounds, &self.theme);
                                } else {
                                    let terminal = self.extended_terminals.entry(connector.clone()).or_default();
                                    terminal.show_extended(ui, &self.theme, &self.config, &self.shell, &mut self.notices);
                                }
                            }
                        });
                        if let Some(layout) = layout {
                            overview::show_on(ctx, &self.theme, layout, state, screen);
                        }
                    }
                },
            );
        }
    }
}
