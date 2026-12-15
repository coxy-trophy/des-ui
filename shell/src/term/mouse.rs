//! Xterm pointer reports for programs which explicitly request them.
use super::wheel::encode;
use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect};
use vt100::{MouseProtocolEncoding, MouseProtocolMode as Mode};

type Cell = (u16, u16);

#[derive(Default)]
pub(super) struct MouseState {
    held: u8,
    last: Option<Cell>,
    route: Option<(Mode, MouseProtocolEncoding)>,
}

impl MouseState {
    pub(super) fn captured(&self) -> bool {
        self.held != 0
    }

    pub(super) fn begin(&mut self, screen: &vt100::Screen, search: bool) -> bool {
        let mode = screen.mouse_protocol_mode();
        let enabled = mode != Mode::None && screen.scrollback() == 0 && !search;
        let route = enabled.then_some((mode, screen.mouse_protocol_encoding()));
        if self.route != route {
            *self = Self {
                route,
                ..Self::default()
            };
        }
        enabled
    }

    pub(super) fn handle(
        &mut self,
        event: &Event,
        hovered: bool,
        grid: Rect,
        cell: impl Fn(Pos2) -> Cell,
        mods: Modifiers,
        out: &mut Vec<u8>,
    ) {
        let Some((mode, encoding)) = self.route else {
            return;
        };
        match *event {
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            } => {
                let code = match button {
                    PointerButton::Primary => 0,
                    PointerButton::Middle => 1,
                    PointerButton::Secondary => 2,
                    _ => return,
                };
                let bit = 1 << code;
                if pressed {
                    // Shift is always reserved for local selection. Only start inside this pane.
                    if !hovered || !grid.contains(pos) || modifiers.shift || self.held & bit != 0 {
                        return;
                    }
                } else if self.held & bit == 0 {
                    return;
                }
                let at = cell(pos);
                self.last = Some(at);
                let bytes = encode(mode, encoding, code, !pressed, at, modifiers);
                if pressed && !bytes.is_empty() && mode != Mode::Press {
                    self.held |= bit;
                } else if !pressed {
                    self.held &= !bit;
                }
                out.extend(bytes);
            }
            Event::PointerMoved(pos) => {
                if !self.captured() && (!hovered || !grid.contains(pos) || mods.shift) {
                    self.last = None;
                    return;
                }
                if mode != Mode::AnyMotion && !(mode == Mode::ButtonMotion && self.captured()) {
                    return;
                }
                let at = cell(pos);
                if self.last == Some(at) {
                    return;
                }
                self.last = Some(at);
                let button = self.held.trailing_zeros().min(3);
                out.extend(encode(mode, encoding, 32 + button, false, at, mods));
            }
            Event::PointerGone | Event::WindowFocused(false) => {
                if let Some(at) = self.last.take() {
                    for button in 0..3 {
                        if self.held & (1 << button) != 0 {
                            out.extend(encode(mode, encoding, button, true, at, mods));
                        }
                    }
                }
                self.held = 0;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    fn button(pressed: bool, modifiers: Modifiers) -> Event {
        Event::PointerButton {
            pos: pos2(4., 2.),
            button: PointerButton::Secondary,
            pressed,
            modifiers,
        }
    }

    fn send(setup: &[u8], events: &[Event]) -> Vec<u8> {
        let mut parser = vt100::Parser::new(4, 80, 10);
        parser.process(setup);
        let mut mouse = MouseState::default();
        mouse.begin(parser.screen(), false);
        let mut bytes = Vec::new();
        for event in events {
            mouse.handle(
                event,
                true,
                Rect::EVERYTHING,
                |p| (p.y as u16, p.x as u16),
                Modifiers::NONE,
                &mut bytes,
            );
        }
        bytes
    }

    #[test]
    fn x10_press_only_and_legacy_release() {
        let events = [button(true, Modifiers::ALT), button(false, Modifiers::ALT)];
        assert_eq!(send(b"\x1b[?9h", &events), b"\x1b[M\"%#");
        assert_eq!(send(b"\x1b[?1000h", &events), b"\x1b[M*%#\x1b[M+%#");
        assert!(send(b"", &events).is_empty());
    }

    #[test]
    fn sgr_motion_is_per_cell_and_loss_releases_drag() {
        let moved = Event::PointerMoved(pos2(5., 3.));
        let events = [
            moved.clone(),
            button(true, Modifiers::NONE),
            moved.clone(),
            moved,
            Event::PointerGone,
        ];
        assert_eq!(
            send(b"\x1b[?1002h\x1b[?1006h", &events),
            b"\x1b[<2;5;3M\x1b[<34;6;4M\x1b[<2;6;4m"
        );
        assert_eq!(
            send(b"\x1b[?1003h\x1b[?1006h", &events[..1]),
            b"\x1b[<35;6;4M"
        );
    }

    #[test]
    fn local_selection_and_stray_releases_stay_local() {
        assert!(
            send(
                b"\x1b[?1000h",
                &[
                    button(true, Modifiers::SHIFT),
                    button(false, Modifiers::NONE)
                ]
            )
            .is_empty()
        );
    }
}
