//! One gesture against one recent, unchanged view of a display.
use crate::{
    DesComp,
    capture::Frame,
    focus::Focus,
    policy::{focus_of, window_app_id, window_title},
};
use des_common::{
    shortcuts::{Chord, DEFINITIONS, Scope},
    visual::Gesture,
};
use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, KeyState},
    desktop::{PopupManager, layer_map_for_output},
    input::{
        keyboard::{FilterResult, Keysym, xkb},
        pointer::AxisFrame,
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER},
    wayland::seat::WaylandFocus,
};
use std::time::{Duration, Instant};

const COLS: usize = 256;
const ROWS: usize = 192;

pub struct View {
    id: u64,
    time: Instant,
    screen: usize,
    geometry: Rectangle<i32, Logical>,
    workspace: usize,
    focus: Option<Focus>,
    windows: Vec<(u64, String, Rectangle<i32, Logical>)>,
    samples: Vec<[u8; 3]>,
    _capture: tempfile::TempPath,
}

impl View {
    pub fn expired(&self) -> bool {
        self.time.elapsed() > Duration::from_secs(45)
    }
}

fn samples(frame: &Frame) -> Vec<[u8; 3]> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    (0..ROWS)
        .flat_map(|row| {
            (0..COLS).map(move |col| {
                let i = ((row * h / ROWS) * w + col * w / COLS) * 4;
                [frame.rgba[i], frame.rgba[i + 1], frame.rgba[i + 2]]
            })
        })
        .collect()
}

fn stable(old: &[[u8; 3]], now: &[[u8; 3]], x: u16, y: u16) -> bool {
    if old.len() != COLS * ROWS || now.len() != old.len() {
        return false;
    }
    let col = usize::from(x) * (COLS - 1) / 1000;
    let row = usize::from(y) * (ROWS - 1) / 1000;
    let changed = |i: usize| old[i].iter().zip(&now[i]).any(|(a, b)| a.abs_diff(*b) > 20);
    let mut count = 0;
    let mut local = 0;
    for r in row.saturating_sub(4)..=(row + 4).min(ROWS - 1) {
        for c in col.saturating_sub(4)..=(col + 4).min(COLS - 1) {
            count += 1;
            local += usize::from(changed(r * COLS + c));
        }
    }
    local * 20 <= count
        && (0..old.len())
            .filter(|&i| changed(i))
            .take(old.len() / 30 + 1)
            .count()
            <= old.len() / 30
}

/// Keyboard input has no pointer coordinate. Verify every captured sample in
/// the focused app's visible rectangle, allowing clocks on other surfaces to change.
fn unchanged_window(
    before: &[[u8; 3]],
    after: &[[u8; 3]],
    output: Rectangle<i32, Logical>,
    window: Rectangle<i32, Logical>,
) -> bool {
    if before.len() != COLS * ROWS || before.len() != after.len() {
        return false;
    }
    let Some(rect) = output.intersection(window) else {
        return false;
    };
    let mut seen = false;
    for row in 0..ROWS {
        let y = output.loc.y + (row as i64 * i64::from(output.size.h) / ROWS as i64) as i32;
        if y < rect.loc.y || y >= rect.loc.y + rect.size.h {
            continue;
        }
        for col in 0..COLS {
            let x = output.loc.x + (col as i64 * i64::from(output.size.w) / COLS as i64) as i32;
            if x >= rect.loc.x && x < rect.loc.x + rect.size.w {
                seen = true;
                if before[row * COLS + col] != after[row * COLS + col] {
                    return false;
                }
            }
        }
    }
    seen
}

fn private_window(id: &str, title: &str) -> bool {
    let label = format!("{id} {title}").to_lowercase();
    [
        "incognito",
        "private browsing",
        "inprivate",
        "private window",
        "authenticat",
        "credential",
        "password",
        "passphrase",
        "passkey",
        "keyring",
        "keychain",
        "keepass",
        "bitwarden",
        "1password",
        "proton pass",
        "proton-pass",
        "protonpass",
        "lastpass",
        "seahorse",
        "kwallet",
        "private key",
        "pinentry",
        "secret service",
        "polkit",
        "sign in",
        "sign-in",
        "log in",
        "login",
        "terminal",
        "konsole",
        "alacritty",
        "wezterm",
        "ghostty",
        "ptyxis",
        "checkout",
        "xterm",
        "tilix",
        "payment",
        "banking",
        "wallet",
        "pay now",
    ]
    .iter()
    .any(|s| label.contains(s))
        || label.split(|c: char| !c.is_alphanumeric()).any(|word| {
            matches!(
                word,
                "kitty" | "foot" | "kgx" | "st" | "console" | "sakura" | "gpg"
            )
        })
}

/// Resolve the unshifted key in the active group, including remapped modifier keys.
fn shortcut_codes(
    map: &xkb::Keymap,
    layout: u32,
    locked: u32,
    chord: &Chord,
) -> Option<Vec<xkb::Keycode>> {
    let mut base = xkb::State::new(map);
    base.update_mask(0, 0, 0, 0, 0, layout);
    let find = |symbol: Keysym| {
        let mut result = None;
        map.key_for_each(|_, code| {
            if result.is_none() && base.key_get_one_sym(code) == symbol {
                result = Some(code);
            }
        });
        result
    };
    let mut test = xkb::State::new(map);
    test.update_mask(0, 0, locked, 0, 0, layout);
    let mut keys = Vec::with_capacity(3);
    let mut wanted_mods = 0u32;
    for (enabled, left, right, name) in [
        (
            chord.ctrl,
            Keysym::Control_L,
            Keysym::Control_R,
            xkb::MOD_NAME_CTRL,
        ),
        (chord.alt, Keysym::Alt_L, Keysym::Alt_R, xkb::MOD_NAME_ALT),
        (
            chord.shift,
            Keysym::Shift_L,
            Keysym::Shift_R,
            xkb::MOD_NAME_SHIFT,
        ),
    ] {
        if enabled {
            let code = find(left).or_else(|| find(right))?;
            wanted_mods |= 1u32.checked_shl(map.mod_get_index(name))?;
            test.update_key(code, xkb::KeyDirection::Down);
            keys.push(code);
        }
    }
    let lower = chord.key.to_ascii_lowercase();
    let sym_name = match chord.key.as_str() {
        "Enter" => "Return",
        "PageUp" => "Prior",
        "PageDown" => "Next",
        "Backtick" => "grave",
        _ => &lower,
    };
    let target = xkb::keysym_from_name(sym_name, xkb::KEYSYM_CASE_INSENSITIVE);
    if target == Keysym::NoSymbol {
        return None;
    }
    let key = find(target)?;
    let effective = test.key_get_one_sym(key);
    if !(effective.key_char().is_some_and(|c| c.is_ascii_graphic())
        || matches!(
            effective,
            Keysym::space
                | Keysym::Tab
                | Keysym::ISO_Left_Tab
                | Keysym::Return
                | Keysym::Escape
                | Keysym::BackSpace
                | Keysym::Home
                | Keysym::End
                | Keysym::Insert
                | Keysym::Delete
                | Keysym::Prior
                | Keysym::Next
                | Keysym::Left
                | Keysym::Right
                | Keysym::Up
                | Keysym::Down
        )
        || (Keysym::F1.raw()..=Keysym::F12.raw()).contains(&effective.raw()))
    {
        return None;
    }
    if chord.alt
        && matches!(
            effective,
            Keysym::Tab | Keysym::ISO_Left_Tab | Keysym::grave | Keysym::asciitilde | Keysym::F4
        )
    {
        return None;
    }
    test.update_key(key, xkb::KeyDirection::Down);
    // A custom keymap can attach group, modifier or lock changes to an ordinary keysym.
    if test.serialize_mods(xkb::STATE_MODS_DEPRESSED) != wanted_mods
        || test.serialize_mods(xkb::STATE_MODS_LATCHED) != 0
        || test.serialize_mods(xkb::STATE_MODS_LOCKED) != locked
        || test.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE) != layout
    {
        return None;
    }
    keys.push(key);
    for code in keys.iter().rev() {
        test.update_key(*code, xkb::KeyDirection::Up);
    }
    if test.serialize_mods(xkb::STATE_MODS_DEPRESSED) != 0
        || test.serialize_mods(xkb::STATE_MODS_LATCHED) != 0
        || test.serialize_mods(xkb::STATE_MODS_LOCKED) != locked
        || test.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE) != layout
    {
        return None;
    }
    Some(keys)
}

impl DesComp {
    pub(crate) fn visual_available(&self, screen: usize) -> bool {
        let Some(geometry) = self.screens.get(screen) else {
            return false;
        };
        if screen != 0 && !self.apps.iter().any(|app| app.screen == screen && app.place.slot().is_some()) {
            // An idle extended display contains a terminal, so there is no app to observe.
            return false;
        }
        if self.locked || self.picking || self.saver.active() || self.idle_lock_asked
            || self.recording.is_some() || self.drag_session.is_some() || self.resize.is_some()
            // Overview and switcher thumbnails can show otherwise unmapped windows during their exit animation too.
            || self.overview.as_ref().is_some_and(|overview| overview.layout.display.overlaps(*geometry))
        {
            return false;
        }
        let Some(output) = self
            .space
            .outputs()
            .find(|o| self.space.output_geometry(o) == Some(*geometry))
        else {
            return false;
        };
        let layers = layer_map_for_output(output);
        if layers.layers().any(|layer| {
            layers.layer_geometry(layer).is_some_and(|rect| {
                let mut bounds = layer.bbox_with_popups();
                bounds.loc += rect.loc - layer.bbox().loc + geometry.loc;
                bounds.overlaps(*geometry)
            })
        }) {
            return false;
        }
        // Menus, autofill popups and override-redirect windows have no reliably classifiable title.
        // element_bbox includes child surfaces that can extend onto a different output.
        !self.space.elements().any(|window| {
            self.space
                .element_bbox(window)
                .is_some_and(|r| r.overlaps(*geometry))
                && (self.x_popups.contains(window)
                    || private_window(&window_app_id(window), &window_title(window))
                    || window.wl_surface().is_some_and(|root| {
                        PopupManager::popups_for_surface(&root).next().is_some()
                    }))
        })
    }

    fn visual_windows(&self, screen: usize) -> Vec<(u64, String, Rectangle<i32, Logical>)> {
        self.apps
            .iter()
            .filter_map(|app| {
                let rect = self.space.element_geometry(&app.window)?;
                rect.overlaps(self.screens[screen])
                    .then(|| (app.window_id, window_title(&app.window), rect))
            })
            .collect()
    }

    pub(crate) fn remember_visual(
        &mut self,
        id: u64,
        screen: usize,
        frame: &Frame,
        capture: tempfile::TempPath,
    ) {
        self.visual_view = Some(View {
            id,
            time: Instant::now(),
            screen,
            geometry: self.screens[screen],
            workspace: self.workspace,
            focus: self.seat.get_keyboard().and_then(|k| k.current_focus()),
            windows: self.visual_windows(screen),
            samples: samples(frame),
            _capture: capture,
        });
    }

    pub(crate) fn visual_input(
        &mut self,
        id: u64,
        gesture: Gesture,
        [x, y, u, v]: [u16; 4],
    ) -> bool {
        let Some(view) = self.visual_view.take() else {
            return false;
        };
        let screen = view.screen;
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let Some(keyboard) = self.seat.get_keyboard() else {
            return false;
        };
        if view.id != id
            || view.expired()
            || !self.visual_available(screen)
            || self.screens[screen] != view.geometry
            || self.workspace != view.workspace
            || self.visual_windows(screen) != view.windows
            || keyboard.current_focus() != view.focus
            || keyboard.is_grabbed()
            || !keyboard.pressed_keys().is_empty()
            || pointer.is_grabbed()
        {
            return false;
        }
        let mods = keyboard.modifier_state().serialized;
        if mods.depressed != 0 || mods.latched != 0 {
            return false;
        }
        let Ok(frame) = self.grab(screen, false) else {
            return false;
        };
        let fresh = samples(&frame);
        let pointer_gesture = matches!(
            gesture,
            Gesture::Click
                | Gesture::DoubleClick
                | Gesture::RightClick
                | Gesture::Hover
                | Gesture::Drag
                | Gesture::ScrollUp
                | Gesture::ScrollDown
        );
        let active_app = view
            .focus
            .as_ref()
            .and_then(|focus| {
                self.apps
                    .iter()
                    .find(|app| focus_of(&app.window).as_ref() == Some(focus))
            })
            .and_then(|app| view.windows.iter().find(|(id, _, _)| *id == app.window_id));
        if pointer_gesture {
            if !stable(&view.samples, &fresh, x, y)
                || gesture == Gesture::Drag && !stable(&view.samples, &fresh, u, v)
            {
                return false;
            }
        } else {
            // Shell navigation has no separately tracked app rectangle.
            let unchanged = active_app.map_or_else(
                || view.samples == fresh,
                |(_, _, rect)| unchanged_window(&view.samples, &fresh, view.geometry, *rect),
            );
            if !unchanged || view.focus.is_none() || self.focus_screen != screen {
                return false;
            }
        }
        let time = self.start_time.elapsed().as_millis() as u32;
        if let Gesture::Shortcut(ref chord) = gesture {
            let Some(focus) = view.focus.as_ref() else {
                return false;
            };
            if active_app.is_none()
                || self.layer_focus.is_some()
                || self.shell.as_ref().and_then(focus_of).as_ref() == Some(focus)
                || DEFINITIONS.iter().any(|def| {
                    def.scope == Scope::Desktop && self.shortcut_bindings.matches(def.id, chord)
                })
            {
                return false;
            }
            let codes = keyboard.with_xkb_state(self, |ctx| {
                let current = ctx.xkb().lock().unwrap();
                // The keymap is borrowed within the lock; only keycodes leave this scope.
                let map = unsafe { current.keymap() };
                shortcut_codes(map, current.active_layout().0, mods.locked, chord)
            });
            let Some(codes) = codes else {
                return false;
            };
            for (code, state) in codes
                .iter()
                .map(|code| (*code, KeyState::Pressed))
                .chain(codes.iter().rev().map(|code| (*code, KeyState::Released)))
            {
                let _ = keyboard.input(
                    self,
                    code,
                    state,
                    SERIAL_COUNTER.next_serial(),
                    time,
                    |_, _, _| FilterResult::<()>::Forward,
                );
            }
            return true;
        }
        let keycode = match gesture {
            Gesture::Tab | Gesture::BackTab => 23,
            Gesture::Enter => 36,
            Gesture::Space => 65,
            Gesture::Escape => 9,
            Gesture::Left => 113,
            Gesture::Right => 114,
            Gesture::Up => 111,
            Gesture::Down => 116,
            Gesture::Home => 110,
            Gesture::End => 115,
            Gesture::PageUp => 112,
            Gesture::PageDown => 117,
            _ => 0,
        };
        if keycode != 0 {
            let mut key = |code: u32, state| {
                let _ = keyboard.input(
                    self,
                    code.into(),
                    state,
                    SERIAL_COUNTER.next_serial(),
                    time,
                    |_, _, _| FilterResult::<()>::Forward,
                );
            };
            if gesture == Gesture::BackTab {
                key(50, KeyState::Pressed);
            }
            key(keycode, KeyState::Pressed);
            key(keycode, KeyState::Released);
            if gesture == Gesture::BackTab {
                key(50, KeyState::Released);
            }
            return true;
        }
        let position = |x, y| -> Point<f64, Logical> {
            let rect = view.geometry;
            (
                f64::from(rect.loc.x) + f64::from(rect.size.w - 1) * f64::from(x) / 1000.0,
                f64::from(rect.loc.y) + f64::from(rect.size.h - 1) * f64::from(y) / 1000.0,
            )
                .into()
        };
        self.pointer_to(position(x, y), time);
        match gesture {
            Gesture::Hover => {}
            Gesture::ScrollUp | Gesture::ScrollDown => {
                if self.overview_open().is_some() {
                    self.overview_key(crate::overview::OverviewKey::Page(
                        gesture == Gesture::ScrollDown,
                    ));
                } else {
                    let sign = if gesture == Gesture::ScrollUp { -1 } else { 1 };
                    pointer.axis(
                        self,
                        AxisFrame::new(time)
                            .source(AxisSource::Wheel)
                            .value(Axis::Vertical, f64::from(sign * 45))
                            .v120(Axis::Vertical, sign * 360),
                    );
                    pointer.frame(self);
                }
            }
            Gesture::Drag => {
                self.pointer_button(0x110, ButtonState::Pressed, time);
                let from = position(x, y);
                let to = position(u, v);
                for step in 1..=8 {
                    self.pointer_to(from + (to - from).upscale(f64::from(step) / 8.0), time);
                }
                self.pointer_button(0x110, ButtonState::Released, time);
            }
            _ => {
                let button = if gesture == Gesture::RightClick {
                    0x111
                } else {
                    0x110
                };
                let count = if gesture == Gesture::DoubleClick {
                    2
                } else {
                    1
                };
                for _ in 0..count {
                    self.pointer_button(button, ButtonState::Pressed, time);
                    self.pointer_button(button, ButtonState::Released, time);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyboard_requires_all_app_samples_but_allows_changes_to_other_surfaces() {
        let output = Rectangle::new((200, -100).into(), (COLS as i32, ROWS as i32).into());
        let app = Rectangle::new((230, -60).into(), (100, 90).into());
        let before = vec![[0; 3]; COLS * ROWS];
        let mut after = before.clone();
        after[COLS + 2] = [10; 3];
        assert!(unchanged_window(&before, &after, output, app));
        after[COLS * 41 + 30] = [1; 3];
        assert!(!unchanged_window(&before, &after, output, app));
    }

    #[test]
    fn shortcut_resolves_the_requested_symbol_in_each_keyboard_layout() {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let map = xkb::Keymap::new_from_names(
            &ctx,
            "",
            "",
            "us,de",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        let chord = Chord::parse("Ctrl+Z").unwrap();
        let us = shortcut_codes(&map, 0, 0, &chord).unwrap();
        let de = shortcut_codes(&map, 1, 0, &chord).unwrap();
        assert_eq!(us.len(), 2);
        assert_ne!(us[1], de[1]);
        assert_eq!(map.key_get_name(us[1]), Some("AB01"));
        assert_eq!(map.key_get_name(de[1]), Some("AD06"));
        assert_eq!(
            shortcut_codes(&map, 0, 0, &Chord::parse("Ctrl+Shift+S").unwrap())
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn rejects_changed_target_even_when_rest_of_screen_is_identical() {
        let before = vec![[0; 3]; COLS * ROWS];
        assert!(stable(&before, &before, 500, 500));
        let mut after = before.clone();
        for r in ROWS / 2 - 3..ROWS / 2 + 3 {
            for c in COLS / 2 - 3..COLS / 2 + 3 {
                after[r * COLS + c] = [80; 3];
            }
        }
        assert!(!stable(&before, &after, 500, 500));
        assert!(stable(&before, &after, 0, 0));
        assert!(!stable(&before, &vec![[255; 3]; COLS * ROWS], 0, 0));
    }
}
