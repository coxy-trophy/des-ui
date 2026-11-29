use crate::{material, shortcuts, theme::Theme, ui};
use des_common::ipc::{Command, DisplayProfile, DisplaySwitchResult, Displays};
use eframe::egui::{
    self, Align, Align2, Color32, Key, Layout, Modifiers, Rect, Sense, Stroke, StrokeKind, pos2,
    vec2,
};
use std::time::{Duration, Instant};

pub enum Action {
    Command(Command),
    Settings,
}

struct Pending {
    ticket: u64,
    profile: DisplayProfile,
    started: Instant,
    cancelling: bool,
}

#[derive(Default)]
pub struct Switcher {
    pub open: bool,
    pub announced: bool,
    selected: Option<DisplayProfile>,
    shortcut_presses: usize,
    next_ticket: u64,
    pending: Option<Pending>,
    message: Option<&'static str>,
}

impl Switcher {
    pub fn open(&mut self) {
        if !self.open {
            self.open = true;
            self.selected = None;
            self.message = None;
        }
    }

    pub fn shortcut(&mut self, presses: usize) {
        let already_open = self.open;
        self.open();
        self.shortcut_presses += presses.saturating_sub(usize::from(!already_open));
    }

    pub fn close(&mut self) {
        self.open = false;
        self.shortcut_presses = 0;
    }

    pub fn disconnected(&mut self) {
        self.close();
        self.announced = false;
        self.pending = None;
    }

    pub fn finished(&mut self, ticket: u64, result: DisplaySwitchResult) {
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| pending.ticket != ticket)
        {
            return;
        }
        self.pending = None;
        self.selected = None;
        self.message = match result {
            DisplaySwitchResult::Applied => {
                self.close();
                None
            }
            DisplaySwitchResult::SaveFailed => {
                Some("Display mode changed. DesOS couldn’t remember it.")
            }
            DisplaySwitchResult::Restored => Some("Previous display layout restored."),
            DisplaySwitchResult::Recovered => {
                Some("Display setup changed. DesOS recovered a working display.")
            }
            DisplaySwitchResult::Failed => {
                Some("Couldn’t restore a working layout. Reconnect your display and try again.")
            }
            DisplaySwitchResult::Unavailable => {
                Some("This display mode is unavailable for the current connection.")
            }
            DisplaySwitchResult::Busy => Some("Another display change is already in progress."),
        };
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        theme: &Theme,
        displays: &Displays,
    ) -> (Option<Rect>, Option<Action>) {
        if let Some(pending) = &self.pending {
            // If the session component restarts, it cannot report back to this picker.
            const RESPONSE_WITHIN: Duration = Duration::from_secs(18);
            let elapsed = pending.started.elapsed();
            if elapsed >= RESPONSE_WITHIN {
                self.pending = None;
                self.message = Some("No response from the display service. Try again.");
            } else {
                ctx.request_repaint_after(RESPONSE_WITHIN - elapsed);
            }
        }

        let mut action = None;
        if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            if let Some(pending) = &mut self.pending {
                if !pending.cancelling {
                    pending.cancelling = true;
                    action = Some(Action::Command(Command::CancelDisplaySwitch(
                        pending.ticket,
                    )));
                }
            } else {
                self.close();
                return (None, None);
            }
        }

        let current = DisplayProfile::current(&displays.monitors);
        let profiles: Vec<_> = DisplayProfile::ALL
            .into_iter()
            .filter(|profile| profile.available(&displays.monitors))
            .collect();
        let width = (ctx.screen_rect().width() - 56.0).clamp(120.0, 440.0);
        let columns = if width >= 360.0 { 2 } else { 1 };
        let gap = ui::SPACE;
        let card_width = (width - gap * (columns - 1) as f32) / columns as f32;
        let card_height = if width < 260.0 { 65.0 } else { 81.0 };

        let mut focus_choice = self.selected.is_none();
        let index_of = |profile| profiles.iter().position(|choice| *choice == profile);
        if !profiles.is_empty() && self.pending.is_none() {
            let mut index = self.selected.or(current).and_then(index_of).unwrap_or(0);
            let step = if profiles.len() > columns {
                columns as isize
            } else {
                1
            };
            let delta = ctx.input_mut(|input| {
                let pressed = |input: &mut egui::InputState, key| {
                    isize::from(input.consume_key(Modifiers::NONE, key))
                };
                pressed(input, Key::ArrowRight) - pressed(input, Key::ArrowLeft)
                    + step * (pressed(input, Key::ArrowDown) - pressed(input, Key::ArrowUp))
            }) + std::mem::take(&mut self.shortcut_presses) as isize;
            if delta != 0 {
                index = (index as isize + delta).rem_euclid(profiles.len() as isize) as usize;
                focus_choice = true;
            }
            self.selected = Some(profiles[index]);
        } else {
            self.shortcut_presses = 0;
        }

        let press_enter = ctx.input_mut(|input| {
            let pressed = input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                        ..
                    }
                )
            });
            input.consume_key(Modifiers::NONE, Key::Enter);
            pressed
        });
        let busy = self.pending.is_some() || displays.pending > 0;
        let mut picked = None;
        let mut close = false;
        let focus_target = self.selected.filter(|_| focus_choice && !busy);
        let frame = egui::Frame::NONE
            .inner_margin(16)
            .corner_radius(ui::SURFACE_RADIUS as u8);
        let frame = egui::Area::new(egui::Id::new("projection-picker"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .fade_in(false)
            .show(ctx, |ui| {
                material::surface(ui, frame, material::Role::Floating, |ui| {
                    ui.set_width(width);
                    ui.horizontal(|ui| {
                        ui::text(ui, "Displays", ui::display_bold(21.0), ui::TEXT);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let button = ui::icon_button(ui, theme, ui::Icon::Close, 28.0, false);
                            close = button.clicked() || (button.has_focus() && press_enter);
                        });
                    });
                    ui.add_space(8.0);

                    if let Some(pending) = &self.pending {
                        let status = if pending.cancelling {
                            "Restoring the previous layout…".into()
                        } else {
                            format!("Switching to {}…", label(pending.profile))
                        };
                        ui::text(ui, &status, ui::display_bold(14.0), ui::TEXT);
                        ui.add_space(4.0);
                    } else if displays.pending > 0 {
                        ui.label("A display change is being tested in Settings.");
                    } else if let Some(message) = self.message {
                        ui.label(
                            egui::RichText::new(message)
                                .font(ui::display(13.0))
                                .color(ui::CAUTION),
                        );
                    }

                    if profiles.is_empty() {
                        ui.label("Connect another display to switch modes.");
                    } else {
                        let max_height = (ctx.screen_rect().height() - 155.0).max(62.0);
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, true])
                            .max_height(max_height)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = gap;
                                for row in profiles.chunks(columns) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for &profile in row {
                                            let response = ui
                                                .push_id(profile.word(), |ui| {
                                                    tile(
                                                        ui,
                                                        theme,
                                                        profile,
                                                        vec2(card_width, card_height),
                                                        current == Some(profile),
                                                        self.selected == Some(profile),
                                                        busy,
                                                    )
                                                })
                                                .inner;
                                            if focus_target == Some(profile) {
                                                response.request_focus();
                                                response.scroll_to_me(None);
                                            }
                                            let has_focus = response.has_focus()
                                                && focus_target
                                                    .is_none_or(|target| target == profile);
                                            if has_focus {
                                                self.selected = Some(profile);
                                            }
                                            if response.clicked() || (has_focus && press_enter) {
                                                picked = Some(profile);
                                            }
                                        }
                                    });
                                }
                            });
                    }

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        let settings = ui::button(ui, theme, "Display settings", None, false);
                        if settings.clicked() || (settings.has_focus() && press_enter) {
                            action = Some(Action::Settings);
                        }
                        if !profiles.is_empty() && !busy {
                            let bindings = shortcuts::active(ctx);
                            let binding = bindings.binding("desktop.displays");
                            let hint = if width < 325.0 || binding.is_empty() {
                                "Arrows to move · Enter to switch".to_owned()
                            } else {
                                format!("{binding} to cycle · Enter to switch")
                            };
                            ui::text(ui, &hint, ui::display(12.0), ui::SECONDARY);
                        }
                    });
                })
                .response
                .rect
            })
            .inner;

        if close || matches!(action, Some(Action::Settings)) {
            self.close();
        } else if !busy && action.is_none() {
            // The overlay owns Enter even while a workspace widget still holds
            // egui focus. Picker controls with Tab focus handled it above.
            if let Some(profile) = picked.or(self.selected.filter(|_| press_enter)) {
                if Some(profile) == current {
                    self.close();
                } else {
                    self.next_ticket = self.next_ticket.wrapping_add(1).max(1);
                    self.pending = Some(Pending {
                        ticket: self.next_ticket,
                        profile,
                        started: Instant::now(),
                        cancelling: false,
                    });
                    action = Some(Action::Command(Command::SwitchDisplays {
                        ticket: self.next_ticket,
                        profile,
                        connectors: displays
                            .monitors
                            .iter()
                            .map(|monitor| monitor.name.clone())
                            .collect(),
                    }));
                    ctx.request_repaint();
                }
            }
        }
        (self.open.then_some(frame), action)
    }
}

fn label(profile: DisplayProfile) -> &'static str {
    match profile {
        DisplayProfile::BuiltIn => "Built-in only",
        DisplayProfile::Duplicate => "Duplicate",
        DisplayProfile::Extend => "Extend",
        DisplayProfile::External => "External only",
    }
}

fn description(profile: DisplayProfile) -> &'static str {
    match profile {
        DisplayProfile::BuiltIn => "Use the laptop screen.",
        DisplayProfile::Duplicate => "Show the same image on each screen.",
        DisplayProfile::Extend => "Use the screens as one desktop.",
        DisplayProfile::External => "Use the connected monitors.",
    }
}

fn tile(
    ui: &mut egui::Ui,
    theme: &Theme,
    profile: DisplayProfile,
    size: egui::Vec2,
    current: bool,
    selected: bool,
    busy: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(size, if busy { Sense::hover() } else { Sense::click() });
    let focused = !busy && (selected || response.has_focus());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Button,
            !busy,
            current,
            format!("{}, {}", label(profile), description(profile)),
        )
    });
    let fill = if focused || response.hovered() && !busy {
        ui::LINE
    } else if current {
        theme.tint()
    } else {
        ui::TRACK
    };
    let line = if focused { theme.main } else { ui::LINE_STRONG };
    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        ui::CONTROL_RADIUS,
        fill,
        Stroke::new(if focused { 1.5 } else { 1.0_f32 }, line),
        StrokeKind::Inside,
    );

    let origin = rect.left_top() + vec2(10.0, 14.0);
    diagram(&painter, origin, profile, theme.main);
    if current {
        painter.text(
            origin + vec2(0.0, 30.0),
            Align2::LEFT_TOP,
            "Current",
            ui::display_bold(10.5),
            theme.main,
        );
    }
    let copy = rect.left_top() + vec2(65.0, 11.0);
    let copy_width = (rect.right() - copy.x - 8.0).max(16.0);
    let title = painter.layout(
        label(profile).into(),
        ui::display_bold(14.0),
        ui::TEXT,
        copy_width,
    );
    let description = painter.layout(
        description(profile).into(),
        ui::display(12.0),
        ui::SECONDARY,
        copy_width,
    );
    let next_y = copy.y + title.size().y + 2.0;
    painter.galley(copy, title, ui::TEXT);
    painter.galley(pos2(copy.x, next_y), description, ui::SECONDARY);
    response
}

fn diagram(painter: &egui::Painter, origin: egui::Pos2, profile: DisplayProfile, accent: Color32) {
    let laptop = Rect::from_min_size(origin + vec2(1.0, 6.0), vec2(20.0, 14.0));
    let monitor = Rect::from_min_size(origin + vec2(25.0, 0.0), vec2(24.0, 17.0));
    let laptop_on = profile != DisplayProfile::External;
    let monitor_on = profile != DisplayProfile::BuiltIn;
    for (screen, on, lines) in [
        (laptop, laptop_on, 2),
        (
            monitor,
            monitor_on,
            if profile == DisplayProfile::Duplicate {
                2
            } else {
                1
            },
        ),
    ] {
        let ink = if on { accent } else { ui::LABEL };
        painter.rect_stroke(screen, 2.0, Stroke::new(1.2_f32, ink), StrokeKind::Inside);
        if on {
            for row in 0..lines {
                let start = screen.left_top() + vec2(4.0, 4.5 + 3.0 * row as f32);
                painter.line_segment([start, start + vec2(8.0, 0.0)], Stroke::new(1.0_f32, ink));
            }
        }
    }
    let laptop_ink = if laptop_on { accent } else { ui::LABEL };
    let monitor_ink = if monitor_on { accent } else { ui::LABEL };
    painter.line_segment(
        [
            laptop.left_bottom() + vec2(-1.0, 2.5),
            laptop.right_bottom() + vec2(1.0, 2.5),
        ],
        Stroke::new(1.2_f32, laptop_ink),
    );
    let stand = pos2(monitor.center().x, monitor.bottom());
    painter.line_segment(
        [stand, stand + vec2(0.0, 4.0)],
        Stroke::new(1.2_f32, monitor_ink),
    );
    painter.line_segment(
        [stand + vec2(-4.0, 4.0), stand + vec2(4.0, 4.0)],
        Stroke::new(1.2_f32, monitor_ink),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use des_common::ipc::{DisplayInfo, Mode, Setup};

    fn layout() -> Displays {
        let mode = Mode {
            width: 1920,
            height: 1080,
            refresh: 60000,
        };
        let display = |name: &str, main| DisplayInfo {
            name: name.into(),
            main,
            x: if main { 0 } else { 1920 },
            y: 0,
            current: mode,
            modes: vec![mode],
            setup: Setup::default(),
        };
        Displays {
            monitors: vec![display("eDP-1", true), display("HDMI-A-1", false)],
            pending: 0,
        }
    }

    fn frame(ctx: &egui::Context, switcher: &mut Switcher, keys: &[Key]) -> Option<Action> {
        let mut action = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0))),
                events: keys
                    .iter()
                    .map(|&key| egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    })
                    .collect(),
                ..Default::default()
            },
            |ctx| action = switcher.show(ctx, &Theme::load("signal"), &layout()).1,
        );
        action
    }

    #[test]
    fn shortcut_cycles_and_enter_requests_a_switch_without_a_keep_action() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx, None, None);
        let mut picker = Switcher::default();
        picker.shortcut(1);
        assert!(frame(&ctx, &mut picker, &[]).is_none());
        assert_eq!(picker.selected, Some(DisplayProfile::Extend));
        picker.shortcut(1);
        assert!(frame(&ctx, &mut picker, &[]).is_none());
        assert_eq!(picker.selected, Some(DisplayProfile::External));
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("background-editor")));
        let Some(Action::Command(Command::SwitchDisplays {
            ticket, profile, ..
        })) = frame(&ctx, &mut picker, &[Key::Enter])
        else {
            panic!("Enter did not request the selected mode");
        };
        assert_eq!(profile, DisplayProfile::External);
        picker.finished(ticket + 1, DisplaySwitchResult::Applied);
        assert!(picker.open);
        picker.finished(ticket, DisplaySwitchResult::Applied);
        assert!(!picker.open);
    }

    #[test]
    fn escape_cancels_an_in_progress_switch_and_reports_recovery() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx, None, None);
        let mut picker = Switcher::default();
        picker.shortcut(2);
        frame(&ctx, &mut picker, &[]);
        let Some(Action::Command(Command::SwitchDisplays { ticket, .. })) =
            frame(&ctx, &mut picker, &[Key::Enter])
        else {
            panic!("Enter did not request the selected mode");
        };
        assert!(
            matches!(frame(&ctx, &mut picker, &[Key::Escape]), Some(Action::Command(Command::CancelDisplaySwitch(id))) if id == ticket)
        );
        picker.finished(ticket, DisplaySwitchResult::Restored);
        assert!(picker.open);
        assert_eq!(picker.message, Some("Previous display layout restored."));
    }
}
