use crate::{settings::current_choices, theme::Theme, ui};
use des_common::ipc::{Command, DisplayChoice, Displays, Usage};
use eframe::egui;

#[derive(Clone, Copy)]
enum Profile {
    BuiltIn,
    Duplicate,
    Extend,
    External,
}

impl Profile {
    fn choices(self, displays: &Displays) -> Option<Vec<DisplayChoice>> {
        let mut choices = current_choices(&displays.monitors);
        if choices.len() < 2 {
            return None;
        }
        let internal = choices
            .iter()
            .position(|choice| {
                ["eDP", "LVDS", "DSI"]
                    .iter()
                    .any(|prefix| choice.name.starts_with(prefix))
            })
            .unwrap_or(0);
        let primary = choices
            .iter()
            .position(|choice| choice.main)
            .unwrap_or(internal);
        let main = match self {
            Self::BuiltIn => internal,
            Self::External if primary != internal => primary,
            Self::External => (0..choices.len()).find(|&index| index != internal)?,
            Self::Duplicate | Self::Extend => primary,
        };
        for (index, choice) in choices.iter_mut().enumerate() {
            choice.main = index == main;
            choice.setup.usage = if choice.main {
                Usage::Own
            } else {
                match self {
                    Self::Extend => Usage::Own,
                    Self::Duplicate => Usage::Mirror,
                    Self::BuiltIn | Self::External => Usage::Off,
                }
            };
        }
        Some(choices)
    }
}

#[derive(Default)]
pub struct Switcher {
    pub open: bool,
    selected: Option<usize>,
    confirming: bool,
}

impl Switcher {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.selected = None;
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        theme: &Theme,
        displays: &Displays,
    ) -> (Option<egui::Rect>, Option<Command>) {
        use egui::{Key, Modifiers};
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.open = false;
            return (
                None,
                (displays.pending > 0).then_some(Command::RevertDisplays),
            );
        }
        let confirming = displays.pending > 0;
        if self.confirming != confirming {
            self.confirming = confirming;
            self.selected = None;
        }
        let mut options = Vec::new();
        if confirming {
            options.extend([
                ("Keep this layout", Some(Command::KeepDisplays)),
                ("Go back", Some(Command::RevertDisplays)),
            ]);
        } else {
            let current = current_choices(&displays.monitors);
            for (profile, label) in [
                (Profile::BuiltIn, "Built-in display only"),
                (Profile::Duplicate, "Duplicate"),
                (Profile::Extend, "Extend"),
                (Profile::External, "External display only"),
            ] {
                if let Some(choices) = profile.choices(displays) {
                    options.push((
                        label,
                        (choices != current).then_some(Command::ApplyDisplays(choices)),
                    ));
                }
            }
        }
        let (up, down, enter) = ctx.input_mut(|input| {
            let enter = input.events.iter().any(|event| {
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
            (
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                enter,
            )
        });
        let selected = self.selected.get_or_insert_with(|| {
            options
                .iter()
                .position(|(_, command)| command.is_none())
                .unwrap_or(0)
        });
        if !options.is_empty() {
            if up {
                *selected = (*selected + options.len() - 1) % options.len();
            }
            if down {
                *selected = (*selected + 1) % options.len();
            }
        }
        let mut command = None;
        let panel = egui::Window::new("Display mode")
            .open(&mut self.open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0, 16.0))
            .show(ctx, |ui| {
                ui.set_min_width(208.0);
                if confirming {
                    ui.label(format!("Reverting in {} seconds", displays.pending));
                }
                if options.is_empty() {
                    ui.label("Connect another display to switch modes.");
                }
                for (index, (label, action)) in options.into_iter().enumerate() {
                    let focused = index == *selected;
                    if ui::button(ui, theme, label, None, focused).clicked() || (focused && enter) {
                        *selected = index;
                        command = action;
                    }
                }
            });
        let rect = panel.filter(|_| self.open).map(|panel| panel.response.rect);
        (rect, command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use des_common::ipc::{DisplayInfo, Mode, Setup};

    fn displays() -> Displays {
        let monitor = |name: &str, width, main| DisplayInfo {
            name: name.into(),
            main,
            x: 0,
            y: 0,
            current: Mode {
                width,
                height: 1080,
                refresh: 60000,
            },
            modes: Vec::new(),
            setup: Setup {
                scale: 125,
                turn: 90,
                ..Default::default()
            },
        };
        Displays {
            pending: 0,
            monitors: vec![
                monitor("eDP-1", 1920, true),
                monitor("HDMI-A-1", 2560, false),
            ],
        }
    }

    #[test]
    fn quick_profiles_keep_a_primary_display_and_preserve_each_mode() {
        let displays = displays();
        for (profile, usage, main) in [
            (Profile::BuiltIn, [Usage::Own, Usage::Off], 0),
            (Profile::Duplicate, [Usage::Own, Usage::Mirror], 0),
            (Profile::Extend, [Usage::Own, Usage::Own], 0),
            (Profile::External, [Usage::Off, Usage::Own], 1),
        ] {
            let choices = profile.choices(&displays).unwrap();
            for (index, choice) in choices.iter().enumerate() {
                assert_eq!(choice.setup.usage, usage[index]);
                assert_eq!(choice.main, index == main);
                assert_eq!(choice.mode, displays.monitors[index].current);
                assert_eq!((choice.setup.scale, choice.setup.turn), (125, 90));
            }
        }
        assert!(Profile::External.choices(&Displays::default()).is_none());
    }

    #[test]
    fn keyboard_switches_then_cancels_a_pending_layout() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx, None, None);
        let theme = Theme::load("signal");
        let mut switcher = Switcher {
            open: true,
            ..Default::default()
        };
        let mut displays = displays();
        let frame = |switcher: &mut Switcher, displays: &Displays, keys: &[egui::Key]| {
            let input = egui::RawInput {
                events: keys
                    .iter()
                    .map(|&key| egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                    .collect(),
                ..Default::default()
            };
            let mut command = None;
            let _ = ctx.run(input, |ctx| {
                command = switcher.show(ctx, &theme, displays).1
            });
            command
        };
        assert_eq!(frame(&mut switcher, &displays, &[egui::Key::ArrowUp]), None);
        assert_eq!(
            frame(&mut switcher, &displays, &[egui::Key::Enter]),
            Profile::Duplicate
                .choices(&displays)
                .map(Command::ApplyDisplays),
        );
        displays.pending = 10;
        assert_eq!(
            frame(&mut switcher, &displays, &[egui::Key::Escape]),
            Some(Command::RevertDisplays)
        );
        assert!(!switcher.open);
    }
}
