//! Literal input for an accessible browser field or the focused desktop composer.

use crate::{
    DesComp,
    focus::Focus,
    policy::{window_app_id, window_title},
};
use smithay::{
    backend::input::KeyState, input::keyboard::FilterResult, reexports::wayland_server::Resource,
    utils::SERIAL_COUNTER,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

// The physical codes for ordinary printing keys. A browser can expose the
// physical key as well as its symbol to a page, so never map to Enter or Tab.
const PRINTING_KEYS: &[u32] = &[
    10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35,
    38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 65,
];

fn supported_browser(app_id: &str) -> bool {
    matches!(
        app_id.to_ascii_lowercase().as_str(),
        "brave"
            | "brave-browser"
            | "brave-browser-stable"
            | "com.brave.browser"
            | "chrome"
            | "google-chrome"
            | "google-chrome-stable"
            | "chromium"
            | "chromium-browser"
            | "org.chromium.chromium"
            | "microsoft-edge"
            | "microsoft-edge-stable"
            | "vivaldi"
            | "vivaldi-stable"
    )
}

impl DesComp {
    pub fn companion_browser_input(&mut self, pid: u32, title: &str, text: Option<&str>) -> bool {
        if self.locked || self.picking || self.idle_lock_asked || self.saver.active() {
            return false;
        }
        let mut candidates = self.apps.iter().enumerate().filter_map(|(index, app)| {
            let app_id = window_app_id(&app.window).to_ascii_lowercase();
            // The desktop composer is targeted only after an AT-SPI focus check.
            // It cannot be raised or focused through this keyboard route.
            let composer = text.is_some() && matches!(
                app_id.as_str(), "chatgpt" | "codex" | "com.openai.chatgpt" | "com.openai.codex"
            );
            if app.workspace != self.workspace
                || app.dialog_of.is_some()
                || !(composer || supported_browser(&app_id))
            {
                return None;
            }
            let surface = app.window.toplevel()?.wl_surface().clone();
            let client = surface
                .client()?
                .get_credentials(&self.display_handle)
                .ok()?;
            if client.pid as u32 != pid || window_title(&app.window) != title {
                return None;
            }
            Some((index, surface))
        });
        let Some((index, surface)) = candidates.next() else {
            tracing::debug!("browser input target is no longer visible");
            return false;
        };
        if candidates.next().is_some() {
            return false;
        }
        let Some(keyboard) = self.seat.get_keyboard() else {
            return false;
        };
        if keyboard.is_grabbed() {
            tracing::debug!("browser input cannot proceed while the keyboard is grabbed");
            return false;
        }
        let expected = Some(Focus::Surface(surface));
        if text.is_none() {
            self.activate(index);
            self.arrange();
            return keyboard.current_focus() == expected;
        }
        if keyboard.current_focus() != expected || !keyboard.pressed_keys().is_empty() {
            tracing::debug!("browser input target lost focus or a physical key is held");
            return false;
        }
        let mods = keyboard.modifier_state().serialized;
        if mods.latched != 0 || mods.locked != 0 || mods.depressed != 0 {
            tracing::debug!("browser input deferred because a keyboard modifier is active");
            return false;
        }
        let Some(batches) = literal_batches(text.unwrap_or_default()) else {
            return false;
        };
        let (original, layout) = keyboard.with_xkb_state(self, |ctx| {
            let xkb = ctx.xkb().lock().unwrap();
            // The serialization is owned and leaves the existing context untouched.
            let map = unsafe { xkb.keymap() };
            (
                map.get_as_string(smithay::input::keyboard::xkb::KEYMAP_FORMAT_TEXT_V1),
                xkb.active_layout(),
            )
        });
        // The compositor loop cannot change focus between these events. No
        // clipboard, input method, or user-supplied key combinations are used.
        let mut delivered = true;
        for (keymap, keys) in batches {
            if keyboard.set_keymap_from_string(self, keymap).is_err() {
                tracing::debug!("browser input keymap could not be loaded");
                delivered = false;
                break;
            }
            for key in keys {
                for state in [KeyState::Pressed, KeyState::Released] {
                    let _ = keyboard.input(
                        self,
                        key.into(),
                        state,
                        SERIAL_COUNTER.next_serial(),
                        0,
                        |_, _, _| FilterResult::<()>::Forward,
                    );
                }
            }
        }
        if keyboard.set_keymap_from_string(self, original).is_err() {
            tracing::error!("failed to restore the keyboard layout after browser input");
            return false;
        }
        keyboard.with_xkb_state(self, |mut ctx| ctx.set_layout(layout));
        delivered
    }
}

fn literal_batches(text: &str) -> Option<Vec<(String, Vec<u32>)>> {
    let mut batches = Vec::new();
    let mut start = 0;
    let mut unique = BTreeSet::new();
    for (offset, ch) in text.char_indices() {
        // Chromium's synthetic keyboard path uses a single UTF-16 code unit.
        if ch.is_control() || ch.len_utf16() != 1 {
            return None;
        }
        if !unique.contains(&ch) && unique.len() == PRINTING_KEYS.len() {
            batches.push(literal_keys(&text[start..offset]));
            unique.clear();
            start = offset;
        }
        unique.insert(ch);
    }
    batches.push(literal_keys(&text[start..]));
    Some(batches)
}

fn literal_keys(text: &str) -> (String, Vec<u32>) {
    const BACKSPACE: u32 = 22;
    let mut codes = BTreeMap::new();
    for ch in text.chars() {
        if !codes.contains_key(&ch) {
            codes.insert(ch, PRINTING_KEYS[codes.len()]);
        }
    }
    let mut keycodes = format!("<BKSP> = {BACKSPACE};");
    let mut symbols = String::from("key <BKSP> { [ BackSpace ] };");
    for (&ch, &key) in &codes {
        let _ = write!(keycodes, "<T{key:03}> = {key};");
        let _ = write!(symbols, "key <T{key:03}> {{ [ U{:04X} ] }};", ch as u32);
    }
    let map = format!(
        "xkb_keymap {{          xkb_keycodes {{ minimum=8; maximum=255; {keycodes} }};          xkb_types {{ include \"complete\" }};          xkb_compatibility {{ }};          xkb_symbols {{ {symbols} }};          }};"
    );
    let keys = if text.is_empty() {
        vec![BACKSPACE]
    } else {
        text.chars().map(|ch| codes[&ch]).collect()
    };
    (map, keys)
}

#[cfg(test)]
mod tests {
    use super::{PRINTING_KEYS, literal_batches};
    use smithay::input::keyboard::xkb;

    #[test]
    fn literal_keys_carry_unicode_and_never_encode_shortcuts() {
        let text =
            "Test ɛ or naïve / 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let batches = literal_batches(text).unwrap();
        assert!(batches.len() > 1);
        let mut recovered = String::new();
        for (map, keys) in batches {
            let map = xkb::Keymap::new_from_string(
                &ctx,
                map,
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            )
            .unwrap();
            let state = xkb::State::new(&map);
            for code in keys {
                assert!(PRINTING_KEYS.contains(&code));
                recovered.push_str(&state.key_get_utf8(code.into()));
            }
        }
        assert_eq!(recovered, text);
        assert!(literal_batches("send\n").is_none());
        assert!(literal_batches("a\t").is_none());
        assert!(literal_batches("😊").is_none());
    }
}
