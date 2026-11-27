//! A visual input operation in normalized coordinates of one observed output.
use crate::shortcuts::Chord;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gesture {
    Click,
    DoubleClick,
    RightClick,
    Hover,
    Drag,
    ScrollUp,
    ScrollDown,
    Tab,
    BackTab,
    Enter,
    Space,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Shortcut(Chord),
}

impl Gesture {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::DoubleClick => "double_click",
            Self::RightClick => "right_click",
            Self::Hover => "hover",
            Self::Drag => "drag",
            Self::ScrollUp => "scroll_up",
            Self::ScrollDown => "scroll_down",
            Self::Tab => "tab",
            Self::BackTab => "back_tab",
            Self::Enter => "enter",
            Self::Space => "space",
            Self::Escape => "escape",
            Self::Left => "left",
            Self::Right => "right",
            Self::Up => "up",
            Self::Down => "down",
            Self::Home => "home",
            Self::End => "end",
            Self::PageUp => "page_up",
            Self::PageDown => "page_down",
            Self::Shortcut(_) => "shortcut",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        if let Some(chord) = value.strip_prefix("shortcut:") {
            return Self::shortcut(chord);
        }
        use Gesture::*;
        [
            Click,
            DoubleClick,
            RightClick,
            Hover,
            Drag,
            ScrollUp,
            ScrollDown,
            Tab,
            BackTab,
            Enter,
            Space,
            Escape,
            Left,
            Right,
            Up,
            Down,
            Home,
            End,
            PageUp,
            PageDown,
        ]
        .into_iter()
        .find(|g| g.name() == value)
    }
    pub fn shortcut(raw: &str) -> Option<Self> {
        if raw.len() > 48 || !raw.is_ascii() {
            return None;
        }
        let chord = Chord::parse(raw).ok()?;
        let function = chord
            .key
            .strip_prefix('F')
            .and_then(|n| n.parse::<u8>().ok());
        if chord.super_key
            || chord.ctrl && chord.alt
            || function.is_some_and(|n| n > 12)
            || !(chord.ctrl || chord.alt || function.is_some())
            || chord.alt && matches!(chord.key.as_str(), "Tab" | "Backtick" | "F4")
        {
            return None;
        }
        Some(Self::Shortcut(chord))
    }

    pub fn wire_name(&self) -> String {
        match self {
            Self::Shortcut(chord) => format!("shortcut:{chord}"),
            other => other.name().to_owned(),
        }
    }
}
pub const VIEW_TAG: u64 = 3 << 62;
pub fn view_id(id: u64) -> bool {
    id & VIEW_TAG == VIEW_TAG
}
