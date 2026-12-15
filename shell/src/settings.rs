//! The settings screen, shown in place of the terminal. It only draws and reports what
//! the user asked for; applying and saving a change is the caller's job.

use eframe::egui;
use crate::config::{AppTheme, Config, LINE_HEIGHT_RANGE, MAX_FONT_SIZE, MIN_FONT_SIZE, Palette, SCROLLBACK_CHOICES, Saver};
use crate::radio::Radio;
use crate::term::CursorShape;
use des_common::input::{InputSettings, CURSOR_ARROW_POINTS, CURSOR_BASE_SIZE, CURSOR_SIZE_RANGE, DEFAULT_CURSOR_COLOR, REPEAT_DELAY_RANGE, REPEAT_RATE_RANGE};
use crate::geo::{Place, Snapshot, parse_location};
use crate::sysmon::SysMon;
use crate::theme::{self, Theme};
use crate::ui;
use des_common::{
    Panel, Panels,
    ipc::{DisplayChoice, DisplayInfo, Displays, Mode, Setup, Usage},
};
use eframe::egui::{
    Align, Align2, Color32, Key, Layout, Modifiers, Rect, ScrollArea, Sense, Stroke, StrokeKind,
    TextEdit, Ui, UiBuilder, vec2,
};
use std::time::{Duration, Instant};

/// Something the user changed.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    PromptVpn(String),
    Appearance(des_common::appearance::AppearanceSettings),
    SaveSession,
    RestoreSession,
    OpenMusic,
    Theme(String),
    Accent(Option<[u8; 3]>),
    FontSize(f32),
    Lookups(bool),
    /// `None` goes back to guessing from the machine's address.
    Location(Option<Place>),
    /// Open or collapse a panel, now and at every start.
    Panel(Panel, bool),
    /// Percent.
    Volume(u8),
    Brightness(u8),
    /// Save a plain setting in the configuration file; `None` goes back to its default.
    Set(&'static str, Option<String>),
    /// Try this arrangement of the monitors, in row or column order.
    ApplyDisplays(Vec<DisplayChoice>),
    KeepDisplays,
    RevertDisplays,
    Lock,
    PreviewSaver,
    LogOut,
    /// Use this picture on the lock and login screens; `None` goes back to none.
    Avatar(Option<std::path::PathBuf>),
    /// Turn an autostart entry, named by its file, on or off.
    Autostart(String, bool),
    /// Start this command line with every session, through a new autostart entry.
    AutostartAdd(String),
}

/// The pictures on offer for the lock and login screens, read in the background:
/// a large photograph takes a moment to make small.
struct Faces {
    read: std::sync::Arc<std::sync::Mutex<Vec<(std::path::PathBuf, egui::ColorImage)>>>,
    shown: Vec<(std::path::PathBuf, egui::TextureHandle)>,
    /// The picture in use, once looked for.
    current: Option<Option<egui::TextureHandle>>,
    path: String,
}

impl Faces {
    fn new(ctx: &egui::Context) -> Faces {
        let read: std::sync::Arc<std::sync::Mutex<Vec<(std::path::PathBuf, egui::ColorImage)>>> = Default::default();
        let (into, ctx) = (read.clone(), ctx.clone());
        std::thread::spawn(move || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
            let folders = [home.join("Pictures"), std::path::PathBuf::from("/usr/share/pixmaps/faces")];
            for path in crate::greeter::pictures_in(&folders, 36) {
                // One that cannot be read is simply not offered.
                let Some(image) = image::ImageReader::open(&path).ok().and_then(|reader| reader.with_guessed_format().ok()).and_then(|reader| reader.decode().ok()) else {
                    continue;
                };
                // Square, from the middle, as it will be used.
                let side = image.width().min(image.height());
                let square = image.crop_imm((image.width() - side) / 2, (image.height() - side) / 2, side, side).thumbnail(128, 128).to_rgba8();
                let pixels = egui::ColorImage::from_rgba_unmultiplied([square.width() as usize, square.height() as usize], square.as_raw());
                into.lock().unwrap().push((path, pixels));
                ctx.request_repaint();
            }
        });
        Faces { read, shown: Vec::new(), current: None, path: String::new() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Section {
    Appearance,
    Terminal,
    Frame,
    Displays,
    Devices,
    Network,
    Bluetooth,
    Keyboard,
    Shortcuts,
    Companion,
    Pointer,
    Location,
    Sound,
    Notifications,
    Screensaver,
    Region,
    Users,
    Session,
    Health,
    /// DesOS only: the integrity result and the system's snapshots.
    History,
}

const SECTIONS: [(Section, &str); 20] = [
    (Section::Appearance, "APPEARANCE"),
    (Section::Terminal, "TERMINAL"),
    (Section::Frame, "FRAME"),
    (Section::Displays, "DISPLAYS"),
    (Section::Devices, "DEVICES"),
    (Section::Network, "NETWORK"),
    (Section::Bluetooth, "BLUETOOTH"),
    (Section::Keyboard, "KEYBOARD"),
    (Section::Shortcuts, "SHORTCUTS"),
    (Section::Companion, "COMPANION"),
    (Section::Pointer, "MOUSE & TOUCHPAD"),
    (Section::Location, "LOCATION"),
    (Section::Sound, "SOUND & SCREEN"),
    (Section::Notifications, "NOTIFICATIONS"),
    (Section::Screensaver, "SCREENSAVER"),
    (Section::Region, "DATE & REGION"),
    (Section::Users, "USERS"),
    (Section::Session, "SESSION"),
    (Section::Health, "HEALTH"),
    (Section::History, "HISTORY"),
];

// Keep protocol names in SECTIONS stable. Navigation and search share this catalog,
// and its order is the order of the sidebar.
#[derive(Debug, Clone, Copy, PartialEq)]
enum SettingsGroup { Desktop, Hardware, Connections, Personal, System }
const SETTINGS_GROUPS: [(SettingsGroup, &str); 5] = [
    (SettingsGroup::Desktop, "Desktop"), (SettingsGroup::Hardware, "Hardware"),
    (SettingsGroup::Connections, "Connections"), (SettingsGroup::Personal, "Personal"),
    (SettingsGroup::System, "System"),
];
struct SectionInfo {
    section: Section,
    group: SettingsGroup,
    title: &'static str,
    summary: &'static str,
    keywords: &'static str,
}
const SETTINGS_CATALOG: [SectionInfo; 20] = [
    SectionInfo { section: Section::Appearance, group: SettingsGroup::Desktop, title: "Appearance", summary: "Wallpaper, theme, accent and visual effects", keywords: "background color colour transparency frosted blur glow scanlines night light reduce motion dark mode light mode applications apps" },
    SectionInfo { section: Section::Frame, group: SettingsGroup::Desktop, title: "Desktop & panels", summary: "Panel visibility, application shelf and pet", keywords: "frame dock sidebar sidebars taskbar apps minimized collapsed animal companion pet" },
    SectionInfo { section: Section::Terminal, group: SettingsGroup::Desktop, title: "Terminal", summary: "Font, text size, cursor and scrollback", keywords: "console shell typeface line height copy select clipboard blink" },
    SectionInfo { section: Section::Screensaver, group: SettingsGroup::Desktop, title: "Screensaver", summary: "The scene shown after the desktop locks itself", keywords: "screensaver screen saver idle scene preview animation" },
    SectionInfo { section: Section::Location, group: SettingsGroup::Desktop, title: "Location", summary: "Manual location and online lookup", keywords: "globe map earth latitude longitude geolocation lookup" },
    SectionInfo { section: Section::Companion, group: SettingsGroup::Desktop, title: "AI companion", summary: "Chat, voice, connection and private memory", keywords: "cursor companion assistant api key model identity social quiet microphone speech" },
    SectionInfo { section: Section::Displays, group: SettingsGroup::Hardware, title: "Displays", summary: "Brightness, resolution, scaling and monitor arrangement", keywords: "screen monitor display resolution scaling scale refresh rate rotation orientation brightness backlight dim" },
    SectionInfo { section: Section::Sound, group: SettingsGroup::Hardware, title: "Sound", summary: "Speakers, microphones and what is playing", keywords: "audio volume speaker headphones microphone mute output input applications" },
    SectionInfo { section: Section::Pointer, group: SettingsGroup::Hardware, title: "Mouse & touchpad", summary: "Cursor, scrolling and webcam hand control", keywords: "pointer trackpad mouse cursor size color colour speed sensitivity pinch gesture drag camera webcam hands" },
    SectionInfo { section: Section::Keyboard, group: SettingsGroup::Hardware, title: "Keyboard", summary: "Layout, key repeat and on-screen keyboard", keywords: "typing input language repeat delay rate virtual touch touchscreen onscreen on screen keyboard" },
    SectionInfo { section: Section::Shortcuts, group: SettingsGroup::Hardware, title: "Keyboard shortcuts", summary: "Find, remap or reset action bindings", keywords: "shortcuts hotkeys keybindings binding keys super ctrl record shortcut keyboard" },
    SectionInfo { section: Section::Devices, group: SettingsGroup::Hardware, title: "Connected devices", summary: "Cameras, USB, storage and hardware status", keywords: "devices webcam camera video microphone audio speaker headphones disk drive input monitor bluetooth inventory" },
    SectionInfo { section: Section::Network, group: SettingsGroup::Connections, title: "Network & Wi-Fi", summary: "Wireless networks and wired connections", keywords: "network wifi wi fi internet ethernet wireless connection ip address" },
    SectionInfo { section: Section::Bluetooth, group: SettingsGroup::Connections, title: "Bluetooth", summary: "Pair and connect wireless accessories", keywords: "bluetooth pair pairing wireless headphones headset speaker accessories" },
    SectionInfo { section: Section::Notifications, group: SettingsGroup::Personal, title: "Notifications", summary: "Alert sounds, warnings and quiet hours", keywords: "notification notifications alert alerts sound quiet hours do not disturb dnd temperature warning" },
    SectionInfo { section: Section::Region, group: SettingsGroup::Personal, title: "Date & region", summary: "Clock, time zone and regional formats", keywords: "date region time timezone time zone clock 12 24 hour language locale calendar" },
    SectionInfo { section: Section::Users, group: SettingsGroup::Personal, title: "Users", summary: "Accounts, password and login picture", keywords: "user account avatar profile photo picture login password" },
    SectionInfo { section: Section::Session, group: SettingsGroup::System, title: "Session & startup", summary: "Save, restore, autostart, lock and log out", keywords: "session startup autostart programs recovery reconnect terminal save restore lock logout log out sign out idle screen off sleep lock screen glass colour color clear plain login" },
    SectionInfo { section: Section::Health, group: SettingsGroup::System, title: "System health", summary: "Service status, diagnostics and music connection", keywords: "health system service diagnostics troubleshoot failure error connected music status" },
    SectionInfo { section: Section::History, group: SettingsGroup::System, title: "System history", summary: "Snapshots of the system, what changed, and going back", keywords: "history undo rollback roll back snapshot restore revert earlier state recover recovery update upgrade integrity verify signed build record desos" },
];
/// Whether a section exists on this machine. System history is DesOS's alone: on
/// any other system it is not listed, not found by search and not opened by name.
fn offered(section: Section) -> bool {
    section != Section::History || crate::desos::present()
}
fn section_info(section: Section) -> &'static SectionInfo {
    SETTINGS_CATALOG.iter().find(|info| info.section == section).expect("every section has navigation metadata")
}
fn group_title(group: SettingsGroup) -> &'static str {
    SETTINGS_GROUPS.iter().find(|(candidate, _)| *candidate == group).expect("every group has a title").1
}
fn normalized_settings_query(query: &str) -> String {
    query.to_lowercase().replace(['-', '_', '&'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
}
fn settings_matches(query: &str) -> Vec<&'static SectionInfo> {
    let query = normalized_settings_query(query);
    if query.is_empty() { return Vec::new(); }
    let mut matches = SETTINGS_CATALOG.iter().filter(|info| offered(info.section)).filter_map(|info| {
        let title = normalized_settings_query(info.title);
        let haystack = normalized_settings_query(&format!("{} {} {} {}", info.title, info.summary, info.keywords, group_title(info.group)));
        query.split_whitespace().all(|word| haystack.contains(word)).then_some((if title == query { 0 } else if title.starts_with(&query) { 1 } else { 2 }, info))
    }).collect::<Vec<_>>();
    matches.sort_by_key(|(rank, _)| *rank);
    matches.into_iter().map(|(_, info)| info).collect()
}

/// One setting that search can land on: where it lives, and what it is called there.
struct SettingEntry {
    section: Section,
    tab: Option<AppearanceTab>,
    label: &'static str,
    about: &'static str,
}
const fn entry(section: Section, label: &'static str, about: &'static str) -> SettingEntry {
    SettingEntry { section, tab: None, label, about }
}
const fn look(tab: AppearanceTab, label: &'static str, about: &'static str) -> SettingEntry {
    SettingEntry { section: Section::Appearance, tab: Some(tab), label, about }
}
const SETTING_INDEX: &[SettingEntry] = &[
    look(AppearanceTab::Wallpaper, "Wallpaper", "A picture behind the desktop, filled or fitted"),
    look(AppearanceTab::Wallpaper, "Dim", "Darkens the wallpaper"),
    look(AppearanceTab::Wallpaper, "Surface style", "Frosted or opaque panels"),
    look(AppearanceTab::Wallpaper, "Blur strength", "How much the wallpaper blurs behind frosted panels"),
    look(AppearanceTab::Wallpaper, "Surface opacity", "How solid panels are"),
    look(AppearanceTab::Wallpaper, "Reduce transparency", "Solid panels everywhere"),
    look(AppearanceTab::Wallpaper, "Reduce motion", "Transitions and smears stay still"),
    look(AppearanceTab::Theme, "Theme", "The accent colour and the terminal's colours"),
    look(AppearanceTab::Theme, "Accent colour", "A custom colour for what is live or selected"),
    look(AppearanceTab::Theme, "Derive the palette from the accent", "Terminal colours that agree with the accent"),
    look(AppearanceTab::Theme, "Applications light or dark", "Light mode or dark mode for applications' windows"),
    look(AppearanceTab::Effects, "Glow", "A glow on bright text and the accent"),
    look(AppearanceTab::Effects, "Scanlines", "Faint lines across every display"),
    look(AppearanceTab::Effects, "Night light", "Warmer colours in the evening"),
    entry(Section::Terminal, "Font", "The typeface the terminal is drawn in"),
    entry(Section::Terminal, "Text size", "How large terminal text is"),
    entry(Section::Terminal, "Line height", "Space between terminal lines"),
    entry(Section::Terminal, "Bold text in bright colours", "As most terminals do"),
    entry(Section::Terminal, "Cursor shape", "Block, bar or underline"),
    entry(Section::Terminal, "Cursor blink", "The text cursor flashes"),
    entry(Section::Terminal, "Terminal cursor smear", "Smooth motion when the text cursor moves"),
    entry(Section::Terminal, "Command suggestions", "Local suggestions at bash and zsh prompts"),
    entry(Section::Terminal, "Copy on select", "Selected text goes to the clipboard at once"),
    entry(Section::Terminal, "Scrollback", "How many lines the terminal keeps"),
    entry(Section::Frame, "Panels", "Which parts of the frame are open"),
    entry(Section::Screensaver, "Screensaver scene", "Which scene shows after the session locks"),
    entry(Section::Screensaver, "Preview screensaver", "See the chosen scene now"),
    entry(Section::Location, "Location", "Your current location"),
    entry(Section::Displays, "Brightness", "The built-in screen; the brightness keys do the same"),
    entry(Section::Displays, "Resolution", "Size and refresh rate of each monitor"),
    entry(Section::Displays, "Scale", "How large everything is drawn"),
    entry(Section::Displays, "Arrangement", "Where monitors sit beside one another"),
    entry(Section::Sound, "Output device", "Speakers or headphones to play through, and their volume"),
    entry(Section::Sound, "Input device", "The microphone to record from, and its level"),
    entry(Section::Sound, "Application volume", "The level of each app that is playing"),
    entry(Section::Pointer, "Cursor size", "How large the pointer is drawn"),
    entry(Section::Pointer, "Cursor colour", "The pointer's colour"),
    entry(Section::Pointer, "Natural scrolling", "Content follows your fingers or the wheel"),
    entry(Section::Pointer, "Tap to click", "A light tap on the touchpad counts as a click"),
    entry(Section::Pointer, "Ignore touchpad while typing", "Stops a resting palm from moving the pointer"),
    entry(Section::Pointer, "Pointer speed", "How fast the pointer moves"),
    entry(Section::Pointer, "Left-handed", "Swaps the left and right buttons"),
    entry(Section::Pointer, "Hand control", "Move the pointer with your hand in front of the webcam"),
    entry(Section::Pointer, "Pinch sensitivity", "How firm a pinch must be to click"),
    entry(Section::Keyboard, "On-screen keyboard", "Keys on the screen, for touch"),
    entry(Section::Keyboard, "Keyboard layout", "Which characters the keys produce"),
    entry(Section::Keyboard, "Key repeat", "Delay before repeating and repeats per second"),
    entry(Section::Notifications, "Notification sounds", "A notification also makes a sound"),
    entry(Section::Notifications, "Processor temperature warnings", "Notify when the processor runs hot"),
    entry(Section::Notifications, "Quiet hours", "Do not disturb between set hours"),
    entry(Section::Session, "Keep terminals across shell restarts", "Running commands survive a shell restart"),
    entry(Section::Session, "Save session", "Remember window placement and terminal folders"),
    entry(Section::Session, "Restore session", "Bring back the saved placement"),
    entry(Section::Session, "Autostart", "Programs that start with every session"),
    entry(Section::Session, "Login picture", "The picture on the lock and login screens"),
    entry(Section::Session, "Lock automatically", "Lock when the machine is left alone"),
    entry(Section::Session, "Turn the screen off", "Blank the screen when the machine is left alone"),
    entry(Section::Session, "Lock before sleep", "Wake to the lock screen"),
    entry(Section::Session, "Log out", "End the session"),
    entry(Section::History, "Integrity", "Whether the system matches its signed build record"),
    entry(Section::History, "Take a snapshot", "Keep the system as it is now, to go back to"),
    entry(Section::History, "Go back to an earlier state", "Make a snapshot the system at the next restart"),
];
fn setting_entry_matches(query: &str) -> Vec<&'static SettingEntry> {
    let query = normalized_settings_query(query);
    if query.is_empty() { return Vec::new(); }
    let mut matches = SETTING_INDEX.iter().filter(|entry| offered(entry.section)).filter_map(|entry| {
        let label = normalized_settings_query(entry.label);
        let haystack = normalized_settings_query(&format!("{} {}", entry.label, entry.about));
        query.split_whitespace().all(|word| haystack.contains(word)).then_some((if label.starts_with(&query) { 0 } else if label.contains(&query) { 1 } else { 2 }, entry))
    }).collect::<Vec<_>>();
    matches.sort_by_key(|(rank, _)| *rank);
    matches.into_iter().map(|(_, entry)| entry).collect()
}

/// Sections a reader of this one often goes looking for next, with the reason.
fn related(section: Section) -> &'static [(Section, &'static str)] {
    match section {
        Section::Sound => &[(Section::Displays, "Brightness"), (Section::Notifications, "Alert sounds"), (Section::Bluetooth, "Bluetooth headphones"), (Section::Shortcuts, "Volume keys")],
        Section::Displays => &[(Section::Appearance, "Night light"), (Section::Screensaver, "Screensaver"), (Section::Session, "Screen off timing")],
        Section::Notifications => &[(Section::Sound, "Output volume")],
        Section::Screensaver => &[(Section::Session, "Lock timing"), (Section::Appearance, "Wallpaper")],
        Section::Session => &[(Section::Screensaver, "Screensaver"), (Section::Users, "Accounts")],
        Section::Appearance => &[(Section::Terminal, "Terminal font"), (Section::Frame, "Panels"), (Section::Screensaver, "Screensaver")],
        Section::Terminal => &[(Section::Appearance, "Theme colours"), (Section::Shortcuts, "Terminal shortcuts")],
        Section::Pointer => &[(Section::Keyboard, "Keyboard"), (Section::Devices, "Cameras")],
        Section::Keyboard => &[(Section::Shortcuts, "Shortcuts"), (Section::Pointer, "Mouse & touchpad")],
        Section::Network => &[(Section::Bluetooth, "Bluetooth")],
        Section::Bluetooth => &[(Section::Sound, "Audio output"), (Section::Network, "Network & Wi-Fi")],
        Section::Users => &[(Section::Session, "Lock and log out")],
        Section::Devices => &[(Section::Displays, "Displays"), (Section::Sound, "Sound")],
        _ => &[],
    }
}

/// Canonical settings destinations used by the command palette.
pub fn destinations() -> Vec<(&'static str, &'static str)> {
    SECTIONS.iter().filter(|(section, _)| offered(*section)).map(|(section, id)| (*id, section_info(*section).title)).collect()
}

#[derive(Clone, Copy, Default, PartialEq)]
enum AppearanceTab { #[default] Wallpaper, Theme, Effects }

pub struct Settings {
    pub open: bool,
    section: Section,
    search: String,
    shortcut_editor: crate::shortcuts::Editor,
    appearance_tab: AppearanceTab,
    /// Installed themes and their accents, read when the screen opens.
    themes: Vec<(String, Color32)>,
    accent_draft: Option<([u8; 3], [u8; 3])>,
    cursor_color_draft: Option<([u8; 3], [u8; 3])>,
    /// The lock screen's own colour while it is being chosen.
    lock_colour_draft: Option<[u8; 3]>,
    pub appearance_editor: crate::appearance_editor::Editor,
    location_text: String,
    location_error: bool,
    /// On a narrow workspace: the list of sections rather than one section.
    narrow_list: bool,
    /// A level the user just set, shown until the system reports it back.
    brightness_held: Option<(u8, Instant)>,
    /// Logging out takes two clicks; this is when the first one happened.
    log_out_armed: Option<Instant>,
    /// The arrangement being edited, in display order, and the report it started from.
    draft: Vec<DisplayChoice>,
    draft_basis: Vec<DisplayInfo>,
    /// Which monitor of the draft the controls act on.
    selected_display: usize,
    /// Monospace fonts found on this machine, read when the screen opens.
    fonts: Vec<(String, std::path::PathBuf)>,
    layout_text: String,
    radio: Option<Radio>,
    faces: Option<Faces>,
    sound: Option<crate::sound::Sound>,
    users: Option<crate::users::Users>,
    region: Option<crate::region::Region>,
    health: crate::health::Health,
    devices: Option<crate::devices::Devices>,
    desktop_connected: Option<bool>,
    music_status: &'static str,
    live_terminal_counts: (usize, usize),
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            open: false,
            section: Section::Appearance,
            search: String::new(),
            shortcut_editor: Default::default(),
            appearance_tab: AppearanceTab::default(),
            themes: Vec::new(),
            accent_draft: None,
            cursor_color_draft: None,
            lock_colour_draft: None,
            appearance_editor: Default::default(),
            location_text: String::new(),
            location_error: false,
            narrow_list: false,
            brightness_held: None,
            log_out_armed: None,
            draft: Vec::new(),
            draft_basis: Vec::new(),
            selected_display: 0,
            fonts: Vec::new(),
            layout_text: String::new(),
            radio: None,
            faces: None,
            sound: None,
            users: None,
            region: None,
            health: Default::default(),
            devices: None,
            desktop_connected: None,
            music_status: "unknown",
            live_terminal_counts: (0, 0),
        }
    }
}

/// The arrangement the compositor reports, as choices.
pub(crate) fn current_choices(monitors: &[DisplayInfo]) -> Vec<DisplayChoice> {
    let mut active = monitors.iter().filter(|m| m.setup.usage == Usage::Own);
    let stacked = active.next().is_some_and(|first| {
        active.any(|m| m.x == first.x && first.y != m.y)
    });
    monitors
        .iter()
        .map(|monitor| DisplayChoice {
            stacked,
            name: monitor.name.clone(),
            mode: monitor.current,
            main: monitor.main,
            setup: monitor.setup,
        })
        .collect()
}

/// The sizes a monitor offers, largest first, without repeats.
fn sizes(monitor: &DisplayInfo) -> Vec<(u32, u32)> {
    let mut sizes: Vec<(u32, u32)> = Vec::new();
    for mode in &monitor.modes {
        if !sizes.contains(&(mode.width, mode.height)) {
            sizes.push((mode.width, mode.height));
        }
    }
    sizes
}

/// The best mode a monitor offers at a size: the fastest.
fn best_mode(monitor: &DisplayInfo, size: (u32, u32)) -> Option<Mode> {
    monitor
        .modes
        .iter()
        .filter(|mode| (mode.width, mode.height) == size)
        .max_by_key(|mode| mode.refresh)
        .copied()
}

/// A refresh rate the way people say it: 60 Hz, 59.94 Hz.
fn hertz(refresh: u32) -> String {
    let hz = refresh as f32 / 1000.0;
    if (hz - hz.round()).abs() < 0.006 {
        format!("{hz:.0} Hz")
    } else {
        format!("{hz:.2} Hz")
    }
}

/// A level that follows the system's reading, except just after the user moved it.
fn held(slot: &mut Option<(u8, Instant)>, reading: Option<u8>) -> Option<u8> {
    match slot {
        Some((value, at)) if at.elapsed() < Duration::from_secs(4) => Some(*value),
        _ => {
            *slot = None;
            reading
        }
    }
}

impl Settings {
    pub fn private_controls_visible(&self) -> bool {
        self.open && (matches!(self.section, Section::Companion | Section::Users)
            || self.radio.as_ref().is_some_and(Radio::private_controls_visible))
    }
    /// Start once and poll from the shell's update, even while Settings is closed.
    /// The caller delivers these messages through the shared notification center.
    pub fn poll_devices(&mut self, ctx: &egui::Context, island: bool) -> Vec<String> {
        self.devices.get_or_insert_with(|| crate::devices::Devices::new(ctx.clone())).poll(island)
    }

    pub fn set_live_terminal_counts(&mut self, managed: usize, total: usize) { self.live_terminal_counts = (managed, total); }
    pub fn set_music_status(&mut self,status:&'static str){self.music_status=status;}

    pub fn set_desktop_connected(&mut self, connected: bool) {
        self.desktop_connected = Some(connected);
    }

    pub fn open(&mut self, config: &Config) {
        self.search.clear();
        self.shortcut_editor.cancel();
        self.appearance_editor.reset(&config.appearance);
        self.themes = theme::installed();
        self.fonts = ui::monospace_fonts();
        self.location_text = match &config.location {
            Some(place) => format!("{}, {}, {}", place.lat, place.lon, place.label),
            None => String::new(),
        };
        self.location_error = false;
        self.log_out_armed = None;
        self.narrow_list = true;
        self.open = true;
    }

    /// Opens on the section with this name, as the `--settings=<name>` option asks.
    pub fn open_at(&mut self, config: &Config, name: &str) {
        self.open(config);
        let wanted = name.to_uppercase();
        if let Some((section, _)) = SECTIONS.iter().find(|(section, title)| offered(*section) && title.starts_with(&wanted)) {
            self.section = *section;
        } else if let Some(info) = settings_matches(name).first() {
            self.section = info.section;
        }
        self.narrow_list = false;
    }

    pub fn shortcut_capture_active(&self) -> bool {
        self.open && self.section == Section::Shortcuts && self.shortcut_editor.capturing()
    }

    /// Draws the screen into `rect` and returns what was changed this frame.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        theme: &Theme,
        config: &Config,
        panels: Panels,
        mon: &SysMon,
        geo: &Snapshot,
        displays: Option<&Displays>,
        input: &InputSettings,
        companion: &mut crate::companion::Companion,
        desos: &mut crate::desos::Desos,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        // Escape closes, unless it is being used to leave the text field.
        if !self.shortcut_capture_active() && !self.appearance_editor.picker_open() && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            if !self.search.is_empty() {
                self.search.clear();
            } else {
                self.appearance_editor.reset(&config.appearance);
                self.open = false;
            }
            return changes;
        }

        self.page(ui, rect, theme, |settings, ui| {
                        match settings.section {
                            Section::Health => {
                                settings.health.show(ui, theme, settings.desktop_connected, settings.music_status);
                                if ui::button(ui,theme,"OPEN MUSIC",None,false).clicked(){changes.push(Change::OpenMusic);}
                            },
                            Section::Appearance => settings.appearance(ui, theme, config, &mut changes),
                            Section::Terminal => settings.terminal(ui, theme, config, &mut changes),
                            Section::Frame => settings.frame(ui, theme, config, panels, &mut changes),
                            Section::Network => {
                                let radio = settings.radio.get_or_insert_with(|| Radio::new(ui.ctx().clone()));
                                radio.show_wifi(ui, theme);
                                if let Some(name) = radio.show_links(ui, theme) {
                                    changes.push(Change::PromptVpn(name));
                                }
                            }
                            Section::Bluetooth => {
                                let radio = settings.radio.get_or_insert_with(|| Radio::new(ui.ctx().clone()));
                                radio.show_bluetooth(ui, theme);
                            }
                            Section::Companion => {
                                heading(ui, "DES COMPANION", "Voice, memory, desktop access and background work.");
                                companion.settings_ui(ui, theme);
                            }
                            Section::Shortcuts => {
                                if let Some(bindings) = settings.shortcut_editor.show(ui, theme, &config.shortcuts) {
                                    changes.push(Change::Set("shortcuts", Some(bindings.encode())));
                                }
                            }
                            Section::Keyboard => settings.keyboard(ui, theme, config, input, &mut changes),
                            Section::Pointer => settings.pointer(ui, theme, input, &mut changes),
                            Section::Displays => {
                                settings.brightness(ui, theme, mon, &mut changes);
                                settings.displays(ui, theme, displays, &mut changes);
                            }
                            Section::Devices => {
                                let devices = settings.devices.get_or_insert_with(|| crate::devices::Devices::new(ui.ctx().clone()));
                                if let Some(destination) = devices.show(ui, theme) {
                                    settings.section = match destination {
                                        crate::devices::Destination::Sound => Section::Sound,
                                        crate::devices::Destination::Bluetooth => Section::Bluetooth,
                                        crate::devices::Destination::Displays => Section::Displays,
                                        crate::devices::Destination::Pointer => Section::Pointer,
                                        crate::devices::Destination::Keyboard => Section::Keyboard,
                                    };
                                }
                            },
                            Section::Location => settings.location(ui, theme, config, geo, &mut changes),
                            Section::Sound => settings.sound(ui, theme),
                            Section::Notifications => settings.notifications(ui, theme, config, &mut changes),
                            Section::Screensaver => settings.screensaver(ui, theme, config, input, &mut changes),
                            Section::Region => settings.region.get_or_insert_with(|| crate::region::Region::new(ui.ctx().clone())).show(ui, theme, config.twelve_hour, &mut changes),
                            Section::Users => settings.users.get_or_insert_with(|| crate::users::Users::new(ui.ctx().clone())).show(ui, theme),
                            Section::Session => settings.session(ui, theme, config, input, &mut changes),
                            Section::History => desos.show(ui, theme),
                        }
        });
        if !self.open { self.appearance_editor.reset(&config.appearance); }
        if !self.open || self.section != Section::Shortcuts || !self.search.trim().is_empty() { self.shortcut_editor.cancel(); }
        changes
    }

    /// One responsive page owner for every Settings section. Wide workspaces keep
    /// every section in a sidebar beside the content; narrow ones show the list of
    /// sections first, then one section with a way back to the list.
    fn page(&mut self, ui: &mut Ui, rect: Rect, theme: &Theme, draw: impl FnOnce(&mut Self, &mut Ui)) {
        let padding = (rect.width() * 0.025).clamp(12.0, 28.0);
        let area = rect.shrink2(vec2(padding, 16.0));
        let wide = area.width() >= 720.0;
        let searching = !self.search.trim().is_empty();
        // "/" goes to search, as in a browser, when nothing else has the keyboard.
        let focus_search = !self.shortcut_capture_active()
            && ui.memory(|memory| memory.focused().is_none())
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Slash));
        ui.allocate_new_ui(UiBuilder::new().max_rect(area), |ui| {
            self.header(ui, theme, wide, searching);
            ui.add_space(14.0);
            if wide {
                const NAVIGATION: f32 = 232.0;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 28.0;
                    ui.allocate_ui_with_layout(vec2(NAVIGATION, ui.available_height()), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(NAVIGATION);
                        self.search_field(ui, NAVIGATION, focus_search);
                        ui.add_space(4.0);
                        self.sidebar(ui, theme, NAVIGATION, searching);
                    });
                    let width = ui.available_width().max(1.0);
                    ui.allocate_ui_with_layout(vec2(width, ui.available_height()), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(width);
                        if searching { self.search_results(ui, theme); } else { self.page_content(ui, theme, draw); }
                    });
                });
            } else {
                self.search_field(ui, ui.available_width(), focus_search);
                ui.add_space(12.0);
                if searching {
                    self.search_results(ui, theme);
                } else if self.narrow_list {
                    self.section_list(ui, theme);
                } else {
                    if ui::button(ui, theme, "ALL SECTIONS", None, false).clicked() {
                        self.narrow_list = true;
                        self.log_out_armed = None;
                    }
                    ui.add_space(12.0);
                    self.page_content(ui, theme, draw);
                }
            }
        });
    }

    /// The title, where in Settings this is, and the way out.
    fn header(&mut self, ui: &mut Ui, theme: &Theme, wide: bool, searching: bool) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui::tracked(ui, "SETTINGS", ui::display_bold(22.0), ui::TEXT, 0.6);
            let info = section_info(self.section);
            let place = if searching {
                Some("SEARCH".to_string())
            } else if wide || !self.narrow_list {
                Some(format!("{} / {}", group_title(info.group), info.title).to_uppercase())
            } else {
                None
            };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui::button(ui, theme, "DONE", Some("ESC"), false).clicked() {
                    self.open = false;
                }
                if let Some(place) = place.filter(|_| ui.available_width() > 120.0) {
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(place).font(ui::mono(12.0)).color(ui::LABEL)).truncate());
                    });
                }
            });
        });
    }

    fn search_field(&mut self, ui: &mut Ui, width: f32, focus: bool) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let clear_width = if self.search.is_empty() { 0.0 } else { 58.0 };
            let field_width = (width - clear_width).max(60.0);
            let hint = if field_width >= 520.0 { "Search settings: Wi-Fi, camera, volume…  ( / )" } else { "Search settings  ( / )" };
            let response = ui.add_sized(vec2(field_width, ui::CONTROL_HEIGHT), TextEdit::singleline(&mut self.search).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center).hint_text(crate::ui::hint(hint)));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Search settings"));
            if focus { response.request_focus(); }
            if !self.search.is_empty() && ui.button("Clear").on_hover_text("Clear settings search").clicked() {
                self.search.clear();
                response.request_focus();
            }
        });
    }

    /// Every section at once, under the name of its group. While searching, the
    /// sections with results are lit and say how many they hold.
    fn sidebar(&mut self, ui: &mut Ui, theme: &Theme, width: f32, searching: bool) {
        let hits: Vec<(Section, usize)> = if searching {
            let sections = settings_matches(&self.search);
            let entries = setting_entry_matches(&self.search);
            SETTINGS_CATALOG.iter().map(|info| {
                let count = sections.iter().filter(|hit| hit.section == info.section).count()
                    + entries.iter().filter(|hit| hit.section == info.section).count();
                (info.section, count)
            }).collect()
        } else {
            Vec::new()
        };
        ScrollArea::vertical().id_salt("settings-sections").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (group, title) in SETTINGS_GROUPS {
                ui.add_space(10.0);
                group_label(ui, title);
                for info in SETTINGS_CATALOG.iter().filter(|info| info.group == group && offered(info.section)) {
                    let count = hits.iter().find(|(section, _)| *section == info.section).map_or(0, |(_, count)| *count);
                    let hint = if count > 0 { count.to_string() } else { String::new() };
                    let current = !searching && self.section == info.section;
                    let dim = searching && count == 0;
                    if nav_item(ui, theme, width - SCROLL_GUTTER, info.title, &hint, current, dim).on_hover_text(info.summary).clicked() {
                        self.go(info.section, None);
                    }
                }
            }
        });
    }

    /// The list a narrow workspace starts on.
    fn section_list(&mut self, ui: &mut Ui, theme: &Theme) {
        ScrollArea::vertical().id_salt("settings-section-list").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width() - SCROLL_GUTTER);
            ui.spacing_mut().item_spacing.y = 2.0;
            for (group, title) in SETTINGS_GROUPS {
                ui.add_space(10.0);
                group_label(ui, title);
                for info in SETTINGS_CATALOG.iter().filter(|info| info.group == group && offered(info.section)) {
                    if entry_row(ui, theme, None, info.title, info.summary).clicked() {
                        self.go(info.section, None);
                    }
                }
            }
        });
    }

    /// Sections whose names match, then the single settings that do, each of which
    /// opens where it lives.
    fn search_results(&mut self, ui: &mut Ui, theme: &Theme) {
        let sections = settings_matches(&self.search);
        let entries = setting_entry_matches(&self.search);
        let title = match sections.len() + entries.len() {
            0 => "No matching settings".to_string(),
            1 => "1 result".to_string(),
            count => format!("{count} results"),
        };
        ui.add(egui::Label::new(egui::RichText::new(title).font(ui::display_bold(24.0)).color(ui::TEXT)).wrap());
        ui.add_space(10.0);
        ScrollArea::vertical().id_salt("settings-search-results").auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width((ui.available_width() - SCROLL_GUTTER).min(860.0));
            ui.spacing_mut().item_spacing.y = 2.0;
            if sections.is_empty() && entries.is_empty() {
                note(ui, "Try a shorter term, such as camera, Wi-Fi, volume or shortcuts. Clear search to browse every section.");
            }
            if !sections.is_empty() {
                group_label(ui, "Sections");
                for info in sections {
                    let crumb = group_title(info.group).to_uppercase();
                    if entry_row(ui, theme, Some(&crumb), info.title, info.summary).clicked() {
                        self.go(info.section, None);
                    }
                }
                ui.add_space(14.0);
            }
            if !entries.is_empty() {
                group_label(ui, "Settings");
                for entry in entries {
                    let info = section_info(entry.section);
                    let tab = match entry.tab {
                        Some(AppearanceTab::Wallpaper) => " / WALLPAPER",
                        Some(AppearanceTab::Theme) => " / THEME",
                        Some(AppearanceTab::Effects) => " / EFFECTS",
                        None => "",
                    };
                    let crumb = format!("{} / {}{tab}", group_title(info.group), info.title).to_uppercase();
                    if entry_row(ui, theme, Some(&crumb), entry.label, entry.about).clicked() {
                        self.go(entry.section, entry.tab);
                    }
                }
            }
        });
    }

    /// Opens a section, leaving search and the narrow list.
    fn go(&mut self, section: Section, tab: Option<AppearanceTab>) {
        self.section = section;
        if let Some(tab) = tab { self.appearance_tab = tab; }
        self.search.clear();
        self.narrow_list = false;
        self.log_out_armed = None;
    }

    fn page_content(&mut self, ui: &mut Ui, theme: &Theme, draw: impl FnOnce(&mut Self, &mut Ui)) {
        const RAIL: f32 = 220.0;
        const GAP: f32 = 36.0;
        let related = related(self.section);
        let rail = !related.is_empty() && ui.available_width() >= 760.0 + GAP + RAIL;
        if rail {
            let width = (ui.available_width() - GAP - RAIL).min(860.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                ui.allocate_ui_with_layout(vec2(width, ui.available_height()), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(width);
                    self.section_body(ui, theme, draw);
                });
                ui.allocate_ui_with_layout(vec2(RAIL, ui.available_height()), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(RAIL);
                    group_label(ui, "Related");
                    ui.add_space(4.0);
                    for (section, label) in related {
                        let title = section_info(*section).title;
                        let about = if *label == title { "" } else { title };
                        if entry_row(ui, theme, None, label, about).clicked() {
                            self.go(*section, None);
                        }
                    }
                });
            });
        } else {
            self.section_body(ui, theme, draw);
        }
    }

    fn section_body(&mut self, ui: &mut Ui, theme: &Theme, draw: impl FnOnce(&mut Self, &mut Ui)) {
        let info = section_info(self.section);
        ui.add(egui::Label::new(egui::RichText::new(info.title).font(ui::display_bold(26.0)).color(ui::TEXT)).wrap());
        ui.add_space(2.0);
        ui.add(egui::Label::new(egui::RichText::new(info.summary).font(ui::display(14.0)).color(ui::SECONDARY)).wrap());
        ui.add_space(16.0);
        if self.section == Section::Appearance {
            segmented(ui, theme, &mut self.appearance_tab, &[(AppearanceTab::Wallpaper, "Wallpaper"), (AppearanceTab::Theme, "Theme"), (AppearanceTab::Effects, "Effects")]);
            ui.add_space(18.0);
        }
        ScrollArea::vertical().id_salt(("settings-content", self.section as u8, self.appearance_tab as u8))
            .auto_shrink([false, false]).show(ui, |ui| {
                // Leave a gutter for the floating scroll bar so it never sits on a switch.
                ui.set_max_width((ui.available_width() - SCROLL_GUTTER).min(860.0));
                ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
                ui::cards(ui, |ui| draw(self, ui));
            });
    }

    fn appearance(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, changes: &mut Vec<Change>) {
        match self.appearance_tab {
            AppearanceTab::Wallpaper => if let Some(appearance) = self.appearance_editor.show(ui, theme, &config.appearance) { changes.push(Change::Appearance(appearance)); },
            AppearanceTab::Theme => self.theme_appearance(ui, theme, config, changes),
            AppearanceTab::Effects => self.effects_appearance(ui, theme, config, changes),
        }
    }

    fn theme_appearance(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, changes: &mut Vec<Change>) {
        heading(ui, "THEME", "Sets the accent colour and the terminal's colours. The greys stay.");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (name, accent) in &self.themes {
                let chosen = *name == config.theme;
                if ui::chip(ui, theme, &name.to_uppercase(), Some(*accent), chosen).clicked() && !chosen {
                    changes.push(Change::Theme(name.clone()));
                }
            }
        });
        ui.add_space(20.0);
        heading(ui, "ACCENT COLOUR", "Choose a custom accent, then apply it. It stays selected when you switch presets.");
        let current = [theme.main.r(), theme.main.g(), theme.main.b()];
        let (basis, draft) = self.accent_draft.get_or_insert((current, current));
        if *basis != current { *basis = current; *draft = current; }
        ui.horizontal_wrapped(|ui| {
            ui.label("Custom accent");
            ui.color_edit_button_srgb(draft).on_hover_text("Choose accent colour");
            ui.label(egui::RichText::new(format!("#{:02X}{:02X}{:02X}", draft[0], draft[1], draft[2])).font(ui::mono(12.0)));
            if ui.add_enabled(*draft != current, egui::Button::new("Apply color")).clicked() {
                changes.push(Change::Accent(Some(*draft)));
            }
            if ui.add_enabled(config.accent.is_some() || *draft != current, egui::Button::new("Reset to theme")).clicked() {
                *draft = current;
                changes.push(Change::Accent(None));
            }
        });
        note(ui, "The swatch previews your colour. Apply saves it for future sessions.");
        ui.add_space(20.0);
        heading(ui, "PALETTE", "The terminal's colours, the caution colour and the glow can be drawn from the accent, so that everything agrees.");
        let derived = config.palette == Palette::Derived;
        if switch_row(ui, theme, "Derive the palette from the accent", "Off keeps the preset's own terminal colours", derived) {
            changes.push(Change::Set("palette", (!derived).then(|| "derived".to_string())));
        }
        ui.add_space(10.0);
        swatches(ui, theme);
        ui.add_space(20.0);
        heading(ui, "APPLICATIONS", "Whether applications draw their windows light or dark. The desktop itself stays as it is.");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (label, choice, value) in [("LIGHT", AppTheme::Light, "light"), ("DARK", AppTheme::Dark, "dark")] {
                let chosen = config.app_theme == choice;
                if ui::chip(ui, theme, label, None, chosen).clicked() && !chosen {
                    changes.push(Change::Set("app_theme", Some(value.to_string())));
                }
            }
        });
        note(ui, "Most applications switch at once. Some older ones change the next time they open. Browsers and apps such as Brave, Chrome, VS Code, Claude and ChatGPT keep their own setting: set theirs to follow the system or device.");
    }

    fn effects_appearance(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, changes: &mut Vec<Change>) {
        heading(ui, "PHOSPHOR", "Drawn by the compositor over everything: a glow on bright text and the accent, and the lines of a tube. Screenshots stay clean.");
        if let Some(frac) = slider_row(ui, theme, "Glow", config.glow, &format!("{:.0}%", config.glow * 100.0)) {
            let glow = (frac * 20.0).round() / 20.0;
            if (glow - config.glow).abs() > f32::EPSILON {
                changes.push(Change::Set("glow", (glow > 0.0).then(|| format!("{glow:.2}"))));
            }
        }
        if switch_row(ui, theme, "Scanlines", "Faint lines across every display", config.scanlines) {
            changes.push(Change::Set("scanlines", (!config.scanlines).then(|| "on".to_string())));
        }
        ui.add_space(20.0);
        heading(ui, "NIGHT LIGHT", "Warmer colours in the evening, eased in and out over a minute.");
        let night = config.night_light;
        if switch_row(ui, theme, "Night light", "From 19:00 to 07:00 unless you choose other hours", night.is_some()) {
            let value = if night.is_some() { None } else { Some(crate::config::night_light_value((19, 7, 4500))) };
            changes.push(Change::Set("night_light", value));
        }
        if let Some((from, to, kelvin)) = night {
            let (mut start, mut end) = (from, to);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(egui::RichText::new("From").font(ui::mono(13.0)));
                ui.add(egui::DragValue::new(&mut start).range(0..=23).suffix(":00"));
                ui.label(egui::RichText::new("to").font(ui::mono(13.0)));
                ui.add(egui::DragValue::new(&mut end).range(0..=23).suffix(":00"));
            });
            ui.add_space(12.0);
            // Left is warmest: 2700 K, as far as is comfortable; right is daylight.
            let frac = (kelvin.saturating_sub(2700)) as f32 / 3800.0;
            let mut warmth = kelvin;
            if let Some(frac) = slider_row(ui, theme, "Warmth", 1.0 - frac, &format!("{kelvin} K")) {
                warmth = (6500.0 - frac * 3800.0).round() as u32 / 100 * 100;
            }
            if (start, end, warmth) != (from, to, kelvin) && start != end {
                changes.push(Change::Set("night_light", Some(crate::config::night_light_value((start, end, warmth)))));
            }
        }
        ui.add_space(20.0);
        note(ui, "Fonts, text size and the cursor are under Terminal.");
    }

    fn terminal(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, changes: &mut Vec<Change>) {
        heading(ui, "FONT", "The typeface the terminal is drawn in. Prompt symbols still come from your Nerd Font.");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let bundled = config.terminal_font.is_none();
            if ui::chip(ui, theme, "JETBRAINS MONO", None, bundled).clicked() && !bundled {
                changes.push(Change::Set("terminal_font", None));
            }
            for (family, file) in self.fonts.iter().filter(|(family, _)| family != "JetBrains Mono") {
                let chosen = config.terminal_font.as_deref() == Some(file.as_path());
                if ui::chip(ui, theme, &family.to_uppercase(), None, chosen).clicked() && !chosen {
                    changes.push(Change::Set("terminal_font", Some(file.to_string_lossy().into_owned())));
                }
            }
        });
        ui.add_space(22.0);

        heading(ui, "TEXT", "");
        let size_span = MAX_FONT_SIZE - MIN_FONT_SIZE;
        if let Some(frac) = slider_row(ui, theme, "Size", (config.font_size - MIN_FONT_SIZE) / size_span, &format!("{:.0} px", config.font_size)) {
            let size = (MIN_FONT_SIZE + frac * size_span).round();
            if size != config.font_size {
                changes.push(Change::FontSize(size));
            }
        }
        let (low, high) = LINE_HEIGHT_RANGE;
        if let Some(frac) = slider_row(ui, theme, "Line height", (config.line_height - low) / (high - low), &format!("{:.2}", config.line_height)) {
            let factor = ((low + frac * (high - low)) * 20.0).round() / 20.0;
            if factor != config.line_height {
                changes.push(Change::Set("line_height", Some(format!("{factor:.2}"))));
            }
        }
        if switch_row(ui, theme, "Bold text in bright colours", "As most terminals do. Off keeps bold text in its own colour", config.bold_bright) {
            changes.push(Change::Set("bold_bright", config.bold_bright.then(|| "off".to_string())));
        }
        ui.add_space(22.0);

        heading(ui, "CURSOR", "");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (shape, name, value) in [
                (CursorShape::Block, "BLOCK", None),
                (CursorShape::Bar, "BAR", Some("bar")),
                (CursorShape::Underline, "UNDERLINE", Some("underline")),
            ] {
                let chosen = config.cursor == shape;
                if ui::chip(ui, theme, name, None, chosen).clicked() && !chosen {
                    changes.push(Change::Set("cursor", value.map(str::to_string)));
                }
            }
        });
        ui.add_space(8.0);
        if switch_row(ui, theme, "Blink", "The cursor flashes once a second", config.cursor_blink) {
            changes.push(Change::Set("cursor_blink", (!config.cursor_blink).then(|| "on".to_string())));
        }
        ui.add_space(22.0);

        if switch_row(ui, theme, "Terminal cursor smear", "Smooth spring motion when the text cursor moves; respects Reduce motion", config.terminal_cursor_smear) {
            changes.push(Change::Set("terminal_cursor_smear", Some(if config.terminal_cursor_smear { "off" } else { "on" }.into())));
        }
        heading(ui, "BEHAVIOUR", "");
        if switch_row(ui, theme, "Command suggestions", "Local suggestions at verified bash and zsh prompts; Tab or Enter inserts without running", config.terminal_completions) {
            changes.push(Change::Set("terminal_completions", config.terminal_completions.then(|| "off".to_string())));
        }
        if switch_row(ui, theme, "Animate tab selection", "A brief underline transition; respects Reduce motion and desktop animation settings", config.terminal_tab_animation) {
            changes.push(Change::Set("terminal_tab_animation", config.terminal_tab_animation.then(|| "off".to_string())));
        }
        if switch_row(ui, theme, "Terminal sounds", "Play a sound for Enter and the terminal bell in the focused pane", config.terminal_sounds) {
            changes.push(Change::Set("terminal_sounds", (!config.terminal_sounds).then(|| "on".to_string())));
        }
        if switch_row(ui, theme, "Copy on select", "Selected text goes to the clipboard at once, without Ctrl+Shift+C", config.copy_on_select) {
            changes.push(Change::Set("copy_on_select", (!config.copy_on_select).then(|| "on".to_string())));
        }
        ui.add_space(14.0);
        note(ui, "Lines kept above the screen. Applies to tabs opened from now on.");
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for lines in SCROLLBACK_CHOICES {
                let chosen = config.scrollback == lines;
                let label = if lines >= 1000 { format!("{} 000", lines / 1000) } else { lines.to_string() };
                if ui::chip(ui, theme, &label, None, chosen).clicked() && !chosen {
                    changes.push(Change::Set("scrollback", Some(lines.to_string())));
                }
            }
        });
    }

    fn keyboard(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, input: &InputSettings, changes: &mut Vec<Change>) {
        heading(ui, "ON SCREEN", "Keys in a framed center panel, for a touchscreen or without a keyboard.");
        if switch_row(ui, theme, "On-screen keyboard", "Types into the terminal and desktop fields. Configure its key mapping in Shortcuts.", config.osk) {
            changes.push(Change::Set("osk", (!config.osk).then(|| "on".to_string())));
        }
        ui.add_space(24.0);
        heading(ui, "LAYOUT", "Which characters the keys produce.");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let default = input.keyboard_layout.is_empty();
            if ui::chip(ui, theme, "SYSTEM DEFAULT", None, default).clicked() && !default {
                changes.push(Change::Set("keyboard_layout", None));
                changes.push(Change::Set("keyboard_variant", None));
            }
            for (code, name) in LAYOUTS {
                let chosen = input.keyboard_layout == code;
                if ui::chip(ui, theme, name, None, chosen).clicked() && !chosen {
                    changes.push(Change::Set("keyboard_layout", Some(code.to_string())));
                    changes.push(Change::Set("keyboard_variant", None));
                }
            }
        });
        ui.add_space(12.0);
        note(ui, "Another, by its XKB name and optional variant");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let edit = ui.add_sized(
                vec2(200.0_f32.min(ui.available_width()), ui::CONTROL_HEIGHT),
                TextEdit::singleline(&mut self.layout_text).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center)
                    .font(ui::mono(13.0))
                    .text_color(ui::TEXT)
                    .hint_text(crate::ui::hint("us dvorak")),
            );
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (ui::button(ui, theme, "USE", None, false).clicked() || entered) && !self.layout_text.trim().is_empty() {
                let mut words = self.layout_text.split_whitespace();
                changes.push(Change::Set("keyboard_layout", words.next().map(str::to_string)));
                changes.push(Change::Set("keyboard_variant", words.next().map(str::to_string)));
            }
        });
        if !input.keyboard_layout.is_empty() {
            ui.add_space(8.0);
            let variant = if input.keyboard_variant.is_empty() { String::new() } else { format!(", variant {}", input.keyboard_variant) };
            note(ui, &format!("In use: {}{variant}. A name the system does not know is ignored.", input.keyboard_layout));
        }
        ui.add_space(24.0);

        heading(ui, "KEY REPEAT", "What happens while a key is held down.");
        let (low, high) = REPEAT_DELAY_RANGE;
        let frac = (input.repeat_delay - low) as f32 / (high - low) as f32;
        if let Some(frac) = slider_row(ui, theme, "Delay before repeating", frac, &format!("{} ms", input.repeat_delay)) {
            let delay = (low as f32 + frac * (high - low) as f32) / 10.0;
            let delay = delay.round() as u32 * 10;
            if delay != input.repeat_delay {
                changes.push(Change::Set("keyboard_repeat_delay", Some(delay.to_string())));
            }
        }
        let (low, high) = REPEAT_RATE_RANGE;
        let frac = (input.repeat_rate - low) as f32 / (high - low) as f32;
        if let Some(frac) = slider_row(ui, theme, "Repeats per second", frac, &input.repeat_rate.to_string()) {
            let rate = (low as f32 + frac * (high - low) as f32).round() as u32;
            if rate != input.repeat_rate {
                changes.push(Change::Set("keyboard_repeat_rate", Some(rate.to_string())));
            }
        }
        ui.add_space(8.0);
        note(ui, "Keyboard changes reach applications as they are next given the keyboard.");
    }

    fn cursor(&mut self, ui: &mut Ui, theme: &Theme, input: &InputSettings, changes: &mut Vec<Change>) {
        heading(ui, "CURSOR", "Changes apply now. Some apps update when reopened.");
        let (low, high) = CURSOR_SIZE_RANGE;
        if let Some(frac) = slider_row(ui, theme, "Cursor size", (input.cursor_size - low) as f32 / (high - low) as f32, &format!("{} px", input.cursor_size)) {
            let size = (low as f32 + frac * (high - low) as f32).round() as u32;
            if size != input.cursor_size {
                changes.push(Change::Set("cursor_size", Some(size.to_string())));
            }
        }
        if ui.add_enabled(input.cursor_size != CURSOR_BASE_SIZE, egui::Button::new("Reset size")).clicked() {
            changes.push(Change::Set("cursor_size", None));
        }
        ui.add_space(12.0);
        let current = input.cursor_color;
        let (basis, draft) = self.cursor_color_draft.get_or_insert((current, current));
        if *basis != current { *basis = current; *draft = current; }
        ui.horizontal_wrapped(|ui| {
            ui.label("Cursor color");
            ui.color_edit_button_srgb(draft).on_hover_text("Choose cursor color");
            ui.label(egui::RichText::new(format!("#{:02X}{:02X}{:02X}", draft[0], draft[1], draft[2])).font(ui::mono(12.0)));
            if ui.add_enabled(*draft != current, egui::Button::new("Apply color")).clicked() {
                changes.push(Change::Set("cursor_color", Some(format!("{:02X}{:02X}{:02X}", draft[0], draft[1], draft[2]))));
            }
            if ui.add_enabled(current != DEFAULT_CURSOR_COLOR || *draft != current, egui::Button::new("Reset color")).clicked() {
                *draft = DEFAULT_CURSOR_COLOR;
                changes.push(Change::Set("cursor_color", None));
            }
        });
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            for (background, label) in [(ui::TEXT, "Light"), (ui::GROUND, "Dark")] {
                ui.vertical(|ui| {
                    ui::text(ui, label, ui::mono(12.0), ui::SECONDARY);
                    let (rect, _) = ui.allocate_exact_size(vec2(104.0, 96.0), Sense::hover());
                    ui.painter().rect_filled(rect, ui::CONTROL_RADIUS, background);
                    ui.painter().rect_stroke(rect, ui::CONTROL_RADIUS, Stroke::new(1.0_f32, ui::LINE_STRONG), StrokeKind::Inside);
                    // Exact compositor arrow: (16,16), (29,30), (20,38), relative to its tip.
                    let scale = input.cursor_size as f32 / CURSOR_BASE_SIZE as f32;
                    let tip = rect.center() - vec2(6.5, 11.0) * scale;
                    let points = CURSOR_ARROW_POINTS.map(|[x, y]| tip + vec2(x, y) * scale);
                    let fill = Color32::from_rgb(draft[0], draft[1], draft[2]);
                    let luminance = 0.2126 * draft[0] as f32 + 0.7152 * draft[1] as f32 + 0.0722 * draft[2] as f32;
                    let shadow = if luminance < 128.0 {
                        Color32::from_rgba_unmultiplied(247, 246, 242, 128)
                    } else { Color32::from_rgba_unmultiplied(29, 31, 33, 128) };
                    let shadow_points = points.map(|point| point + vec2(0.8, 1.2) * scale);
                    ui.painter().add(egui::Shape::convex_polygon(shadow_points.to_vec(), shadow, Stroke::NONE));
                    ui.painter().add(egui::Shape::convex_polygon(points.to_vec(), fill, Stroke::NONE));
                });
            }
        });
        ui.add_space(22.0);
    }

    fn pointer(&mut self, ui: &mut Ui, theme: &Theme, input: &InputSettings, changes: &mut Vec<Change>) {
        let on_off = |on: bool| Some(if on { "on" } else { "off" }.to_string());
        let speed = |ui: &mut Ui, key: &'static str, name: &str, value: f32, changes: &mut Vec<Change>| {
            let label = if key == "hand_pinch_sensitivity" {
                if value.abs() < 0.05 { "balanced".to_string() }
                else if value > 0.0 { format!("gentle {value:+.1}") }
                else { format!("firm {value:+.1}") }
            } else if value.abs() < 0.05 { "normal".to_string() } else { format!("{value:+.1}") };
            if let Some(frac) = slider_row(ui, theme, name, (value + 1.0) / 2.0, &label) {
                let new = ((frac * 2.0 - 1.0) * 10.0).round() / 10.0;
                if new != value {
                    changes.push(Change::Set(key, Some(format!("{new:.1}"))));
                }
            }
        };

        heading(ui, "TOUCHPAD", "");
        if switch_row(ui, theme, "Natural scrolling", "The page follows your fingers, as on a phone", input.touchpad_natural_scroll) {
            changes.push(Change::Set("touchpad_natural_scroll", on_off(!input.touchpad_natural_scroll)));
        }
        if switch_row(ui, theme, "Tap to click", "A light tap counts as a click; two fingers for a right click", input.touchpad_tap) {
            changes.push(Change::Set("touchpad_tap", on_off(!input.touchpad_tap)));
        }
        if switch_row(ui, theme, "Ignore while typing", "Stops a resting palm from moving the pointer", input.touchpad_while_typing_off) {
            changes.push(Change::Set("touchpad_while_typing_off", on_off(!input.touchpad_while_typing_off)));
        }
        ui.add_space(12.0);
        speed(ui, "touchpad_speed", "Pointer speed", input.touchpad_speed, changes);
        ui.add_space(22.0);

        self.cursor(ui, theme, input, changes);
        heading(ui, "MOUSE", "");
        if switch_row(ui, theme, "Natural scrolling", "Reverses the wheel", input.mouse_natural_scroll) {
            changes.push(Change::Set("mouse_natural_scroll", on_off(!input.mouse_natural_scroll)));
        }
        if switch_row(ui, theme, "Left-handed", "Swaps the left and right buttons", input.mouse_left_handed) {
            changes.push(Change::Set("mouse_left_handed", on_off(!input.mouse_left_handed)));
        }
        ui.add_space(12.0);
        speed(ui, "mouse_speed", "Pointer speed", input.mouse_speed, changes);
        ui.add_space(22.0);

        heading(ui, "HAND CONTROL", "Move the pointer with your hand in front of the webcam.");
        if switch_row(ui, theme, "Hand control", "On from the start of each session; Super+H turns it on or off for the while", input.hand_control) {
            changes.push(Change::Set("hand_control", on_off(!input.hand_control)));
        }
        ui.add_space(12.0);
        speed(ui, "hand_speed", "Pointer speed", input.hand_speed, changes);
        speed(ui, "hand_pinch_sensitivity", "Pinch sensitivity", input.hand_pinch_sensitivity, changes);
        note(ui, "Firm needs a closer pinch; Gentle recognizes a lighter pinch.");
        ui.add_space(8.0);
        speed(ui, "hand_scroll_speed", "Scroll speed", input.hand_scroll_speed, changes);
        ui.add_space(8.0);
        if switch_row(ui, theme, "Release pinch while dragging", "Tap, then pinch again and move to grab. Relax your fingers; pinch again to drop.", input.hand_drag_lock) {
            changes.push(Change::Set("hand_drag_lock", on_off(!input.hand_drag_lock)));
        }
        ui.add_space(8.0);
        note(ui, "A relaxed hand moves the pointer. Pinch thumb and index to click; thumb and middle to right-click. \
                  Tap twice without moving to double-click. Index and middle up: scroll, or sweep sideways for the next workspace. \
                  Make a fist or lower your hand to pause.");
        if !input.hand_drag_lock {
            note(ui, "To drag, keep pinching thumb and index while moving; release to drop.");
        }
        ui.add_space(4.0);
        note(ui, "Hold your hand up where the camera sees your wrist. The camera is on only while the status bar says so; \
                  nothing it sees leaves this computer.");
    }

    fn frame(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, panels: Panels, changes: &mut Vec<Change>) {
        heading(ui, "PANELS", "Which parts of the frame are open. The choice is kept for next time.");
        for (panel, open, name, what) in [
            (Panel::Left, panels.left, "Left column", "Clock, system, processor, memory, processes"),
            (Panel::Right, panels.right, "Right column", "Network, Des, displays, controls, keys"),
            (Panel::Bottom, panels.bottom, "File browser", "The folder the terminal is in"),
        ] {
            if switch_row(ui, theme, name, what, open) {
                changes.push(Change::Panel(panel, !open));
            }
        }
        ui.add_space(16.0);
        note(ui, "Toggle panels from the status bar or using your configured shortcuts.");
        ui.add_space(26.0);

        heading(ui, "MINIMIZED SIDE PANELS", "Keep a narrow rail, or hide the side columns completely.");
        ui.horizontal(|ui| {
            for (behavior, label, value) in [
                (des_common::PanelBehavior::Collapse, "COLLAPSE", "collapse"),
                (des_common::PanelBehavior::Hide, "HIDE", "hide"),
            ] {
                let selected = config.side_panel_behavior == behavior;
                if ui::chip(ui, theme, label, None, selected).clicked() && !selected {
                    changes.push(Change::Set("side_panel_behavior", Some(value.to_string())));
                }
            }
        });
        ui.add_space(26.0);

        heading(ui, "APPLICATIONS", "Right-click an app in the left dock to pin or unpin it. Drag favorites to change their order.");
        if switch_row(ui,theme,"Show windows while dragging","Hold over a window to open it, then drop inside. Applies to desktop data drags.",config.drag_overview) {
            changes.push(Change::Set("drag_overview",Some(if config.drag_overview {"off"}else{"on"}.into())));
        }
        let capable=ui.ctx().data(|data|data.get_temp::<bool>(egui::Id::new("window-shelf-capable"))).unwrap_or(false);
        if !capable {note(ui,"Live previews and drag destinations become available with the updated compositor.");}
        if switch_row(ui, theme, "Animate", "Windows, workspaces and the dock; turn off for reduced motion", config.animate) {
            changes.push(Change::Set("animate", (!config.animate).then_some("off".to_string())));
        }
        ui.add_space(26.0);

        heading(ui, "COMPANION", "An animal with its own space at the foot of the left panel.");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let none = crate::pet::kind_named(&config.pet).is_none();
            if ui::chip(ui, theme, "NONE", None, none).clicked() && !none {
                changes.push(Change::Set("pet", Some("off".to_string())));
            }
            for kind in &crate::pet::KINDS {
                let chosen = config.pet == kind.name;
                if ui::chip(ui, theme, &kind.name.to_uppercase(), None, chosen).clicked() && !chosen {
                    changes.push(Change::Set("pet", Some(kind.name.to_string())));
                }
            }
        });
        ui.add_space(8.0);
        note(ui, "It paws at the pointer. The animals are from VS Code Pets.");
    }

    fn displays(&mut self, ui: &mut Ui, theme: &Theme, displays: Option<&Displays>, changes: &mut Vec<Change>) {
        let Some(displays) = displays.filter(|displays| !displays.monitors.is_empty()) else {
            heading(ui, "DISPLAYS", "");
            note(ui, "Displays can be set when des-ui runs as your login session.");
            return;
        };
        // Start over from what is real whenever that changes underneath the draft.
        if self.draft_basis != displays.monitors {
            self.draft = current_choices(&displays.monitors);
            self.draft_basis = displays.monitors.clone();
        }
        self.selected_display = self.selected_display.min(self.draft.len().saturating_sub(1));

        // A change being tried comes first: it is the one thing that cannot wait.
        if displays.pending > 0 {
            ui::tile(ui, theme, true, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let seconds = displays.pending;
                    let plural = if seconds == 1 { "" } else { "S" };
                    ui::tracked(ui, &format!("KEEP THIS LAYOUT?  GOING BACK IN {seconds} SECOND{plural}"), ui::display_bold(13.0), ui::TEXT, 1.5);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui::button(ui, theme, "GO BACK", None, false).clicked() {
                            changes.push(Change::RevertDisplays);
                        }
                        if ui::button(ui, theme, "KEEP", None, true).clicked() {
                            changes.push(Change::KeepDisplays);
                        }
                    });
                });
            });
            ui.add_space(18.0);
        }

        heading(ui, "ARRANGEMENT", "Choose how your screens line up, then select one to move it.");
        let mut stacked = self.draft[0].stacked;
        if self.draft.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for (value, label) in [(false, "SIDE BY SIDE"), (true, "TOP TO BOTTOM")] {
                    if ui::chip(ui, theme, label, None, stacked == value).clicked() {
                        stacked = value;
                        for choice in &mut self.draft { choice.stacked = value; }
                    }
                }
            });
            ui.add_space(12.0);
        }
        // The monitors to scale, in a row or column.
        // Each is drawn the shape it has on the desktop: turned, and as large as its
        // scale leaves it. Those that are no display of their own keep a place here,
        // so that they can be chosen and changed back.
        let shape = |choice: &DisplayChoice| {
            let (width, height) = choice.setup.logical(choice.mode);
            (width as f32, height as f32)
        };
        let total: f32 = self.draft.iter().map(|choice| shape(choice).0).sum();
        let tallest = self.draft.iter().map(|choice| shape(choice).1).fold(1.0, f32::max);
        let scale = if stacked {
            let widest = self.draft.iter().map(|c| shape(c).0).fold(1.0, f32::max);
            (ui.available_width() / widest).min(110.0 / tallest)
        } else {
            ((ui.available_width() - 8.0 * self.draft.len() as f32) / total.max(1.0)).min(130.0 / tallest)
        };
        let layout = if stacked { Layout::top_down(Align::Min) } else { Layout::left_to_right(Align::Min) };
        ui.with_layout(layout, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (index, choice) in self.draft.iter().enumerate() {
                let size = vec2(shape(choice).0 * scale, shape(choice).1 * scale).max(vec2(92.0, 64.0));
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                let chosen = index == self.selected_display;
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 0.0, if chosen { theme.tint() } else { ui::PANEL });
                let line = if chosen || ui::shows_focus(&response) { theme.main } else if response.hovered() { ui::SECONDARY } else { ui::LINE_STRONG };
                painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, line), StrokeKind::Inside);
                let lit = choice.setup.usage != Usage::Off;
                painter.text(rect.left_top() + vec2(10.0, 8.0), Align2::LEFT_TOP, &choice.name, ui::mono(12.0), if lit { ui::TEXT } else { ui::LABEL });
                let detail = format!("{} × {}", choice.mode.width, choice.mode.height);
                painter.text(rect.left_top() + vec2(10.0, 26.0), Align2::LEFT_TOP, detail, ui::mono(11.0), if lit { ui::SECONDARY } else { ui::LABEL });
                let role = match choice.setup.usage {
                    Usage::Mirror => Some("MIRROR"),
                    Usage::Off => Some("OFF"),
                    Usage::Own => None,
                };
                if let Some(role) = role {
                    let label = ui::galley(ui, role, ui::display_bold(11.0), ui::SECONDARY, 2.0);
                    painter.galley(rect.left_bottom() + vec2(10.0, -8.0 - label.size().y), label, ui::SECONDARY);
                } else if choice.main {
                    let label = ui::galley(ui, "MAIN", ui::display_bold(11.0), theme.main, 2.0);
                    painter.galley(rect.left_bottom() + vec2(10.0, -8.0 - label.size().y), label, theme.main);
                }
                if response.clicked() {
                    self.selected_display = index;
                }
            }
        });
        ui.add_space(14.0);

        let selected = self.selected_display;
        let Some(monitor) = displays.monitors.iter().find(|monitor| monitor.name == self.draft[selected].name) else {
            return;
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if self.draft.len() > 1 {
                if selected > 0 && ui::button(ui, theme, if stacked { "MOVE UP" } else { "MOVE LEFT" }, None, false).clicked() {
                    self.draft.swap(selected, selected - 1);
                    self.selected_display = selected - 1;
                }
                if selected + 1 < self.draft.len() && ui::button(ui, theme, if stacked { "MOVE DOWN" } else { "MOVE RIGHT" }, None, false).clicked() {
                    self.draft.swap(selected, selected + 1);
                    self.selected_display = selected + 1;
                }
                let is_main = self.draft[self.selected_display].main;
                let label = if is_main { "MAIN DISPLAY" } else { "MAKE MAIN" };
                if ui::button(ui, theme, label, None, is_main).clicked() && !is_main {
                    let chosen = self.selected_display;
                    for (index, choice) in self.draft.iter_mut().enumerate() {
                        choice.main = index == chosen;
                    }
                    // The main display is one of its own.
                    self.draft[chosen].setup.usage = Usage::Own;
                }
            }
        });
        if self.draft.len() > 1 {
            ui.add_space(6.0);
            note(ui, "The main display carries the frame and the terminal.");
        }
        ui.add_space(24.0);

        let selected = self.selected_display;
        if self.draft.len() > 1 {
            heading(ui, "USE", &format!("What {} shows.", monitor.name));
            let is_main = self.draft[selected].main;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                for (usage, label) in [(Usage::Own, "ITS OWN DESKTOP"), (Usage::Mirror, "MIRROR THE MAIN DISPLAY"), (Usage::Off, "OFF")] {
                    let chosen = self.draft[selected].setup.usage == usage;
                    // The main display stays one: another has to be made main first.
                    if (usage == Usage::Own || !is_main) && ui::chip(ui, theme, label, None, chosen).clicked() {
                        self.draft[selected].setup.usage = usage;
                    }
                }
            });
            if is_main {
                ui.add_space(6.0);
                note(ui, "To mirror or turn off this one, make another the main display first.");
            }
            ui.add_space(22.0);
        }

        heading(ui, "RESOLUTION", &format!("For {}.", monitor.name));
        let mode = self.draft[selected].mode;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for size in sizes(monitor).into_iter().take(14) {
                let chosen = (mode.width, mode.height) == size;
                let label = format!("{} × {}", size.0, size.1);
                if ui::chip(ui, theme, &label, None, chosen).clicked() && !chosen {
                    if let Some(best) = best_mode(monitor, size) {
                        self.draft[selected].mode = best;
                    }
                }
            }
        });
        ui.add_space(22.0);

        heading(ui, "REFRESH RATE", "");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let rates = monitor.modes.iter().filter(|other| (other.width, other.height) == (mode.width, mode.height));
            for rate in rates {
                let chosen = rate.refresh == mode.refresh;
                if ui::chip(ui, theme, &hertz(rate.refresh), None, chosen).clicked() {
                    self.draft[selected].mode = *rate;
                }
            }
        });
        ui.add_space(22.0);

        heading(ui, "SCALE", "How large everything is drawn. Larger suits a dense or distant screen.");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for scale in Setup::SCALES {
                let chosen = self.draft[selected].setup.scale == scale;
                if ui::chip(ui, theme, &format!("{scale}%"), None, chosen).clicked() {
                    self.draft[selected].setup.scale = scale;
                }
            }
        });
        ui.add_space(22.0);

        heading(ui, "TURN", "How the monitor itself stands.");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (turn, label) in [(0, "UPRIGHT"), (90, "ON ITS RIGHT SIDE"), (180, "UPSIDE DOWN"), (270, "ON ITS LEFT SIDE")] {
                let chosen = self.draft[selected].setup.turn == turn;
                if ui::chip(ui, theme, label, None, chosen).clicked() {
                    self.draft[selected].setup.turn = turn;
                }
            }
        });
        ui.add_space(26.0);

        let changed = self.draft != current_choices(&displays.monitors);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if changed {
                if ui::button(ui, theme, "APPLY", None, true).clicked() {
                    changes.push(Change::ApplyDisplays(self.draft.clone()));
                }
                if ui::button(ui, theme, "DISCARD", None, false).clicked() {
                    self.draft = current_choices(&displays.monitors);
                }
            }
        });
        ui.add_space(8.0);
        note(ui, if changed {
            "Applying tries the layout for 15 seconds. If you cannot see it to confirm, it goes back by itself."
        } else {
            "This is how the displays are set now."
        });
    }

    fn location(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, geo: &Snapshot, changes: &mut Vec<Change>) {
        heading(ui, "LOCATION", "");
        if switch_row(
            ui,
            theme,
            "Look up places online",
            "Uses get.geojs.io to estimate your location from this machine's public address",
            config.lookups,
        ) {
            changes.push(Change::Lookups(!config.lookups));
        }
        ui.add_space(26.0);

        heading(ui, "YOUR LOCATION", "Latitude, longitude and a name, such as  48.8566, 2.3522, Paris");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let edit = ui.add_sized(
                vec2(360.0_f32.min(ui.available_width()), ui::CONTROL_HEIGHT),
                TextEdit::singleline(&mut self.location_text).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center)
                    .font(ui::mono(13.0))
                    .text_color(ui::TEXT)
                    .hint_text(crate::ui::hint("latitude, longitude, name")),
            );
            if self.location_error {
                ui.painter().rect_stroke(edit.rect, ui::CONTROL_RADIUS, Stroke::new(1.0_f32, ui::CAUTION), StrokeKind::Inside);
            }
            let entered = edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            if ui::button(ui, theme, "SET", None, false).clicked() || entered {
                match parse_location(&self.location_text) {
                    Some(place) => {
                        self.location_error = false;
                        changes.push(Change::Location(Some(place)));
                    }
                    None => self.location_error = true,
                }
            }
            if config.location.is_some() && ui::button(ui, theme, "GUESS FROM MY ADDRESS", None, false).clicked() {
                self.location_text.clear();
                self.location_error = false;
                changes.push(Change::Location(None));
            }
        });
        ui.add_space(10.0);
        if self.location_error {
            ui::text(ui, "That is not a position: latitude is -90 to 90, longitude -180 to 180.", ui::mono(12.0), ui::CAUTION);
        } else {
            let now = match (&geo.home, geo.home_is_set) {
                (Some(home), true) => format!("Manual location: {}.", home.label),
                (Some(home), false) => format!("Estimated location: {}.", home.label),
                (None, _) if !config.lookups => "Online lookup is off. You can set a location above.".to_string(),
                (None, _) => "Waiting for a location estimate.".to_string(),
            };
            note(ui, &now);
        }
    }

    /// Output, input and per-application sound. The level of the output is the
    /// volume the keys change, so it is not repeated above the devices.
    fn sound(&mut self, ui: &mut Ui, theme: &Theme) {
        self.sound.get_or_insert_with(|| crate::sound::Sound::new(ui.ctx().clone())).show(ui, theme);
    }

    /// The built-in screen's backlight, at the top of Displays.
    fn brightness(&mut self, ui: &mut Ui, theme: &Theme, mon: &SysMon, changes: &mut Vec<Change>) {
        heading(ui, "BRIGHTNESS", "The brightness keys do the same.");
        match held(&mut self.brightness_held, mon.brightness) {
            Some(value) => {
                if let Some(frac) = slider_row(ui, theme, "Brightness", value.min(100) as f32 / 100.0, &format!("{value}")) {
                    // Never all the way down: on many panels that is a black screen.
                    let new = ((frac * 100.0).round() as u8).max(5);
                    if new != value {
                        self.brightness_held = Some((new, Instant::now()));
                        changes.push(Change::Brightness(new));
                    }
                }
            }
            None => note(ui, "This machine has no screen whose brightness can be set."),
        }
        if let Some(battery) = mon.battery {
            note(ui, &format!("Battery at {battery}%."));
        }
        ui.add_space(22.0);
    }

    fn notifications(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, changes: &mut Vec<Change>) {
        heading(ui, "ALERTS", "");
        if switch_row(ui, theme, "In the status island", "Notifications, music, recordings and volume show in the middle of the status strip, instead of in corner pop-ups and the side panel's player", config.status_island) {
            changes.push(Change::Set("status_island", config.status_island.then(|| "off".to_string())));
        }
        if config.status_island && switch_row(ui, theme, "Hide what notifications say", "Show only the app name in the island. This also applies while the screen is being recorded", config.island_private) {
            changes.push(Change::Set("island_private", (!config.island_private).then(|| "on".to_string())));
        }
        if switch_row(ui, theme, "Notification sounds", "A notification that shows also makes a sound, unless it asks not to", config.notification_sounds) {
            changes.push(Change::Set("notification_sounds", config.notification_sounds.then(|| "off".to_string())));
        }
        if switch_row(ui, theme, "Processor temperature warnings", "Notify when the processor is running hot. Turning this off keeps other alerts enabled", config.processor_temperature_warnings) {
            changes.push(Change::Set("processor_temperature_warnings", config.processor_temperature_warnings.then(|| "off".to_string())));
        }
        ui.add_space(18.0);
        heading(ui, "QUIET HOURS", "What is not urgent waits in the list until they end.");
        // Do not disturb by the clock: what is not urgent waits in the list.
        let schedule = config.dnd_schedule;
        if switch_row(ui, theme, "Quiet hours", "Do not disturb every day between these hours; urgent ones still show", schedule.is_some()) {
            let value = if schedule.is_some() { None } else { Some(crate::notify::schedule_value((22 * 60, 7 * 60))) };
            changes.push(Change::Set("dnd_schedule", value));
        }
        if let Some((from, to)) = schedule {
            let (mut start, mut end) = (from / 60, to / 60);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(egui::RichText::new("From").font(ui::mono(13.0)));
                ui.add(egui::DragValue::new(&mut start).range(0..=23).suffix(":00"));
                ui.label(egui::RichText::new("to").font(ui::mono(13.0)));
                ui.add(egui::DragValue::new(&mut end).range(0..=23).suffix(":00"));
            });
            // Only a change of hour is written, so minutes set by hand survive.
            if (start, end) != (from / 60, to / 60) && start != end {
                changes.push(Change::Set("dnd_schedule", Some(crate::notify::schedule_value((start * 60, end * 60)))));
            }
        }
    }

    /// The user's picture changed: show the new one.
    pub fn forget_picture(&mut self) {
        if let Some(faces) = &mut self.faces {
            faces.current = None;
        }
    }

    /// Choosing the picture the lock and login screens show.
    fn picture(&mut self, ui: &mut Ui, theme: &Theme, changes: &mut Vec<Change>) {
        heading(ui, "YOUR PICTURE", "Shown on the lock screen and the login screen.");
        let user = std::env::var("USER").unwrap_or_default();
        let faces = self.faces.get_or_insert_with(|| Faces::new(ui.ctx()));
        for (path, pixels) in std::mem::take(&mut *faces.read.lock().unwrap()) {
            let texture = ui.ctx().load_texture(format!("face-{}", path.display()), pixels, egui::TextureOptions::LINEAR);
            faces.shown.push((path, texture));
        }
        let current = faces.current.get_or_insert_with(|| crate::greeter::load_picture(ui.ctx(), &user)).clone();
        let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let (frame, _) = ui.allocate_exact_size(vec2(84.0, 84.0), Sense::hover());
            crate::material::paint(ui.ctx(), ui.painter(), frame, ui::CONTROL_RADIUS, crate::material::Role::Panel);
            ui.painter().rect_stroke(frame, ui::CONTROL_RADIUS, Stroke::new(1.0_f32, ui::LINE_STRONG), StrokeKind::Inside);
            match &current {
                Some(texture) => {
                    ui.painter().image(texture.id(), frame.shrink(6.0), whole, egui::Color32::WHITE);
                }
                None => {
                    ui.painter().text(frame.center(), Align2::CENTER_CENTER, "NONE", ui::display_bold(11.0), ui::LABEL);
                }
            }
            ui.vertical(|ui| {
                ui.add_space(8.0);
                if current.is_some() {
                    if ui::button(ui, theme, "REMOVE", None, false).clicked() {
                        changes.push(Change::Avatar(None));
                    }
                } else {
                    ui::text(ui, "Without one, a pattern made from your name is drawn.", ui::mono(12.0), ui::LABEL);
                }
            });
        });
        ui.add_space(14.0);
        if faces.shown.is_empty() {
            note(ui, "Pictures in ~/Pictures are offered here.");
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (path, texture) in &faces.shown {
                let (tile, response) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::click());
                ui.painter().image(texture.id(), tile, whole, egui::Color32::WHITE);
                let line = if response.hovered() || ui::shows_focus(&response) { theme.main } else { ui::LINE_STRONG };
                ui.painter().rect_stroke(tile, ui::CONTROL_RADIUS, Stroke::new(1.0_f32, line), StrokeKind::Inside);
                let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                if response.on_hover_text(name).clicked() {
                    changes.push(Change::Avatar(Some(path.clone())));
                }
            }
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let edit = ui.add_sized(
                vec2(420.0_f32.min((ui.available_width() - 80.0).max(1.0)), ui::CONTROL_HEIGHT),
                egui::TextEdit::singleline(&mut faces.path).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center).font(ui::mono(13.0)).text_color(ui::TEXT).hint_text(crate::ui::hint("or the path to any picture")),
            );
            let entered = edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let ready = !faces.path.trim().is_empty();
            if (ui::button(ui, theme, "USE", None, ready).clicked() || entered) && ready {
                let typed = faces.path.trim().to_string();
                let path = match typed.strip_prefix("~/") {
                    Some(rest) => std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
                    None => std::path::PathBuf::from(typed),
                };
                faces.path.clear();
                changes.push(Change::Avatar(Some(path)));
            }
        });
    }

    fn screensaver(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, input: &InputSettings, changes: &mut Vec<Change>) {
        heading(ui, "SCENE", "Shows after the session locks from inactivity. Move the pointer or press a key to see the lock screen. The saver stops when the display turns off.");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = ui::SPACE;
            for scene in Saver::ALL {
                let chosen = config.screensaver == scene;
                if ui::chip(ui, theme, scene.label(), None, chosen).clicked() && !chosen {
                    let value = (scene != Saver::Off).then(|| scene.value().to_string());
                    changes.push(Change::Set("screensaver", value));
                }
            }
        });
        ui.add_space(ui::SPACE);
        let enabled = config.screensaver != Saver::Off;
        let preview = ui.add_enabled_ui(enabled, |ui| ui::button(ui, theme, "PREVIEW", None, false)).inner;
        if preview.clicked() {
            changes.push(Change::PreviewSaver);
        }
        if enabled {
            let warning = match (input.lock_after, input.screen_off_after) {
                (None, _) => Some("Automatic lock is set to Never. Choose a lock time to show the screensaver automatically."),
                (Some(lock), Some(off)) if off <= lock => Some("The display turns off before the screensaver can start. Choose a shorter lock time or a longer screen-off time."),
                _ => None,
            };
            if let Some(warning) = warning {
                ui.add_space(ui::SPACE);
                ui.add(egui::Label::new(egui::RichText::new(warning).font(ui::display(12.0)).color(ui::CAUTION)).wrap());
            }
        }
        ui.add_space(18.0);
        note(ui, "When the session locks and when the screen turns off are set in Session & startup.");
    }

    fn session(&mut self, ui: &mut Ui, theme: &Theme, config: &Config, input: &InputSettings, changes: &mut Vec<Change>) {
        heading(ui, "LIVE TERMINALS", "Keep running commands alive while the graphical shell restarts. Reconnection is automatic within this desktop session.");
        if switch_row(ui, theme, "Keep terminals across shell restarts", "Applies to new terminals. Existing managed terminals remain reconnectable", config.keep_terminal_sessions) {
            changes.push(Change::Set("keep_terminal_sessions", config.keep_terminal_sessions.then(|| "off".to_string())));
        }
        let (managed, total) = self.live_terminal_counts;
        note(ui, &format!("{managed} live terminal tab(s); {} temporary tab(s) that close on shell restart.", total.saturating_sub(managed)));
        note(ui, "Requires the updated desktop session and tmux 3.3+. Logout and reboot end these live sessions.");
        note(ui, "Terminals opened before this feature cannot be converted; save their work before your first restart.");
        ui.add_space(18.0);

        heading(ui, "SAVED SESSION", "Save application placement and terminal folders. Restore keeps existing terminals; documents and commands are not replayed.");
        ui.horizontal_wrapped(|ui| {
            if ui::button(ui, theme, "SAVE SESSION", None, false).clicked() { changes.push(Change::SaveSession); }
            if ui::button(ui, theme, "RESTORE SESSION", None, false).clicked() { changes.push(Change::RestoreSession); }
        });
        ui.add_space(18.0);

        heading(ui, "SESSION", "");
        for (name, value) in [
            ("Version", env!("CARGO_PKG_VERSION")),
            ("Settings file", "~/.config/des-ui/config"),
            ("Session log", "~/.local/state/des-ui/session.log"),
            ("Application output", "~/.local/state/des-ui/apps.log"),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.add_sized(vec2(160.0, 24.0), egui::Label::new(egui::RichText::new(name).font(ui::display(13.0)).color(ui::SECONDARY)));
                ui.add(egui::Label::new(egui::RichText::new(value).font(ui::mono(12.0)).color(ui::TEXT)).wrap());
            });
        }
        ui.add_space(22.0);
        note(ui, "Restart shell is configurable in Shortcuts. Applications and managed terminal sessions stay running.");
        ui.add_space(22.0);
        autostart(ui, theme, changes);
        ui.add_space(22.0);
        self.picture(ui, theme, changes);
        ui.add_space(26.0);

        if ui::button(ui, theme, "LOCK NOW", Some("SUPER L"), false).clicked() {
            changes.push(Change::Lock);
        }
        ui.add_space(8.0);
        note(ui, "Locking hides everything behind your password. Everything keeps running.");
        ui.add_space(14.0);
        note(ui, "Lock by itself when the machine is left alone for");
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for minutes in [Some(1), Some(5), Some(10), Some(30), Some(60), None] {
                let chosen = input.lock_after == minutes;
                let label = minutes.map_or("NEVER".to_string(), |minutes| format!("{minutes} MIN"));
                if ui::chip(ui, theme, &label, None, chosen).clicked() && !chosen {
                    let value = minutes.map_or("never".to_string(), |minutes| minutes.to_string());
                    changes.push(Change::Set("lock_after", Some(value)));
                }
            }
        });
        ui.add_space(8.0);
        note(ui, "Not while an application is playing something to watch.");
        ui.add_space(8.0);
        note(ui, "Turn the screen off when the machine is left alone for");
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for minutes in [Some(2), Some(5), Some(15), Some(30), None] {
                let chosen = input.screen_off_after == minutes;
                let label = minutes.map_or("NEVER".to_string(), |minutes| format!("{minutes} MIN"));
                if ui::chip(ui, theme, &label, None, chosen).clicked() && !chosen {
                    let value = minutes.map(|minutes| minutes.to_string());
                    changes.push(Change::Set("screen_off_after", value));
                }
            }
        });
        ui.add_space(8.0);
        note(ui, "Any key or movement of the pointer turns it back on.");
        ui.add_space(8.0);
        if switch_row(ui, theme, "Lock before sleep", "When the lid closes or the machine is put to sleep, it wakes to the lock screen", config.lock_on_sleep) {
            changes.push(Change::Set("lock_on_sleep", config.lock_on_sleep.then(|| "off".to_string())));
        }
        ui.add_space(22.0);

        // The lock and login screens' glass: the desktop's accent, its own colour, or clear.
        use crate::config::LockGlass;
        heading(ui, "LOCK SCREEN GLASS", "The colour of the glass on the lock screen and the login screen, and of the desktop's Liquid Glass.");
        ui.add_space(8.0);
        let accent = [theme.main.r(), theme.main.g(), theme.main.b()];
        let draft = *self.lock_colour_draft.get_or_insert(match config.lock_glass { LockGlass::Custom(c) => c, _ => accent });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let choices = [
                (LockGlass::Desktop, "DESKTOP COLOUR", Some(theme.main)),
                (LockGlass::Custom(draft), "OWN COLOUR", Some(Color32::from_rgb(draft[0], draft[1], draft[2]))),
                (LockGlass::Plain, "CLEAR GLASS", Some(LockGlass::CLEAR)),
            ];
            for (choice, label, swatch) in choices {
                let chosen = std::mem::discriminant(&config.lock_glass) == std::mem::discriminant(&choice);
                if ui::chip(ui, theme, label, swatch, chosen).clicked() && !chosen {
                    changes.push(Change::Set("lock_glass", choice.value()));
                }
            }
        });
        if let LockGlass::Custom(current) = config.lock_glass {
            ui.add_space(8.0);
            let draft = self.lock_colour_draft.get_or_insert(current);
            ui.horizontal_wrapped(|ui| {
                ui.label("Lock screen colour");
                ui.color_edit_button_srgb(draft).on_hover_text("Choose the lock screen's colour");
                ui.label(egui::RichText::new(format!("#{:02X}{:02X}{:02X}", draft[0], draft[1], draft[2])).font(ui::mono(12.0)));
                if ui.add_enabled(*draft != current, egui::Button::new("Apply color")).clicked() {
                    changes.push(Change::Set("lock_glass", LockGlass::Custom(*draft).value()));
                }
            });
        }
        ui.add_space(8.0);
        note(ui, "The login screen follows after your next sign-in.");
        ui.add_space(22.0);

        let armed = self.log_out_armed.is_some_and(|at| at.elapsed() < Duration::from_secs(5));
        let label = if armed { "CLICK AGAIN TO LOG OUT" } else { "LOG OUT" };
        if ui::button(ui, theme, label, None, armed).clicked() {
            if armed {
                changes.push(Change::LogOut);
            } else {
                self.log_out_armed = Some(Instant::now());
            }
        }
        if !armed {
            self.log_out_armed = None;
        }
        ui.add_space(8.0);
        note(ui, "Logging out closes every application and terminal tab.");
    }
}

/// Keyboard layouts offered as one click: XKB name, and what to call it.
const LAYOUTS: [(&str, &str); 14] = [
    ("us", "ENGLISH (US)"),
    ("gb", "ENGLISH (UK)"),
    ("fr", "FRENCH"),
    ("de", "GERMAN"),
    ("es", "SPANISH"),
    ("pt", "PORTUGUESE"),
    ("br", "PORTUGUESE (BRAZIL)"),
    ("it", "ITALIAN"),
    ("nl", "DUTCH"),
    ("se", "SWEDISH"),
    ("pl", "POLISH"),
    ("tr", "TURKISH"),
    ("ru", "RUSSIAN"),
    ("ara", "ARABIC"),
];

/// A named slider with its reading. Returns the new position while it is moved.
/// Settings → Session → AUTOSTART: what starts with each session, with a switch each,
/// and a field to add a command. The list is read again every few seconds and after a
/// change, so that what is shown is what is on disk.
fn autostart(ui: &mut Ui, theme: &Theme, changes: &mut Vec<Change>) {
    type Cached = std::sync::Arc<(Instant, Vec<crate::autostart::Listed>)>;
    let list_id = egui::Id::new("settings-autostart-list");
    let text_id = egui::Id::new("settings-autostart-add");
    let cached = ui.data(|data| data.get_temp::<Cached>(list_id));
    let listed = match cached.filter(|cached| cached.0.elapsed() < Duration::from_secs(3)) {
        Some(cached) => cached,
        None => {
            let fresh: Cached = std::sync::Arc::new((Instant::now(), crate::autostart::list(&crate::autostart::Dirs::from_env())));
            ui.data_mut(|data| data.insert_temp(list_id, fresh.clone()));
            fresh
        }
    };
    heading(ui, "AUTOSTART", "Programs that start with every session, from ~/.config/autostart and the system's own list. Turning one off keeps a note of it in your folder.");
    let mut changed = false;
    if listed.1.is_empty() {
        note(ui, "Nothing starts with the session.");
    }
    for entry in &listed.1 {
        let what = entry.blocked.map_or(if entry.on { "Starts with the session" } else { "Off" }, crate::autostart::Skip::reason);
        if switch_row(ui, theme, &entry.name, what, entry.on) {
            changes.push(Change::Autostart(entry.file_name.clone(), !entry.on));
            changed = true;
        }
    }
    ui.add_space(10.0);
    let mut text = ui.data(|data| data.get_temp::<String>(text_id)).unwrap_or_default();
    let mut add = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let width = (ui.available_width() - 110.0).clamp(160.0, 420.0);
        add = crate::users::field(ui, theme, &mut text, "A command to start, e.g. syncthing serve", false, width);
        add |= ui::button(ui, theme, "ADD", None, false).clicked();
    });
    if add && !text.trim().is_empty() {
        changes.push(Change::AutostartAdd(std::mem::take(&mut text)));
        changed = true;
    }
    ui.data_mut(|data| {
        data.insert_temp(text_id, text);
        if changed {
            data.remove::<Cached>(list_id);
        }
    });
    note(ui, "The command runs as written, without a shell. It starts from the next session.");
}

pub(crate) fn slider_row(ui: &mut Ui, theme: &Theme, name: &str, frac: f32, reading: &str) -> Option<f32> {
    let mut picked = None;
    if ui.available_width() < 440.0 {
        ui.horizontal_wrapped(|ui| {
            ui::text(ui, name, ui::display(14.0), ui::TEXT);
            ui::text(ui, reading, ui::mono(12.0), ui::SECONDARY);
        });
        let width = ui.available_width().clamp(40.0, 280.0);
        picked = ui::slider(ui, theme, width, frac, name);
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let (label, _) = ui.allocate_exact_size(vec2(160.0, 20.0), Sense::hover());
            ui.painter().text(label.left_center(), Align2::LEFT_CENTER, name, ui::display(14.0), ui::TEXT);
            let width = (ui.available_width() - 90.0).clamp(100.0, 280.0);
            picked = ui::slider(ui, theme, width, frac, name);
            ui::text(ui, reading, ui::mono(12.0), ui::TEXT);
        });
    }
    ui.add_space(12.0);
    picked
}

/// A group's title and, under it, what the group is for.
/// The palette in use: the sixteen terminal colours in two rows, then the caution
/// colour and the glow, as squares.
fn swatches(ui: &mut Ui, theme: &Theme) {
    const SIDE: f32 = 18.0;
    const GAP: f32 = 4.0;
    let row = |ui: &mut Ui, colors: &[Color32], caption: &str| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for color in colors {
                let (rect, _) = ui.allocate_exact_size(vec2(SIDE, SIDE), Sense::hover());
                ui.painter().rect_filled(rect, 0.0, *color);
                ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0_f32, ui::LINE), StrokeKind::Inside);
            }
            ui.add_space(8.0);
            ui::text(ui, caption, ui::mono(10.0), ui::LABEL);
        });
    };
    row(ui, &theme.ansi[..8], "TERMINAL");
    row(ui, &theme.ansi[8..], "BRIGHT");
    row(ui, &[theme.caution, theme.glow], "CAUTION · GLOW");
}

pub(crate) fn heading(ui: &mut Ui, title: &str, about: &str) {
    ui::section(ui, title, |_| {});
    if !about.is_empty() {
        ui.add(egui::Label::new(egui::RichText::new(about).font(ui::display(13.0)).color(ui::SECONDARY)).wrap());
    }
    ui.add_space(14.0);
}

pub(crate) fn note(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).font(ui::display(12.0)).color(ui::SECONDARY)).wrap());
}

/// Room kept clear on the right of scrolling content for the floating scroll bar.
const SCROLL_GUTTER: f32 = 12.0;

/// The small spaced capitals over a group of sidebar entries.
fn group_label(ui: &mut Ui, title: &str) {
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui::tracked(ui, &title.to_uppercase(), ui::mono(10.5), ui::LABEL, 1.4);
    });
    ui.add_space(2.0);
}

/// One section in the sidebar: its name, and on the right a short reading such as
/// a count of search results. The open section sits on a tint of the accent.
fn nav_item(ui: &mut Ui, theme: &Theme, width: f32, title: &str, hint: &str, current: bool, dim: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, ui::CONTROL_HEIGHT), Sense::click());
    let lit = response.hovered() || response.has_focus();
    let fill = if current { theme.main.gamma_multiply(0.16) } else if lit { ui::TRACK } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, ui::CONTROL_RADIUS, fill);
    if ui::shows_focus(&response) {
        ui.painter().rect_stroke(rect, ui::CONTROL_RADIUS, Stroke::new(1.0_f32, theme.main), StrokeKind::Inside);
    }
    let color = if current || lit { ui::TEXT } else if dim { ui::LABEL } else { ui::SECONDARY };
    let hint_width = if hint.is_empty() { 0.0 } else {
        let hint = ui.painter().layout_no_wrap(hint.to_owned(), ui::mono(11.0), theme.main);
        let width = hint.size().x;
        ui.painter().galley(egui::pos2(rect.right() - 10.0 - width, rect.center().y - hint.size().y / 2.0), hint, theme.main);
        width + 8.0
    };
    let mut job = egui::text::LayoutJob::simple_singleline(title.to_owned(), ui::display(13.0), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((width - 20.0 - hint_width).max(1.0));
    let name = ui.painter().layout_job(job);
    ui.painter().galley(egui::pos2(rect.left() + 10.0, rect.center().y - name.size().y / 2.0), name, color);
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, current, title));
    response
}

/// A row that opens something: where it lives (when that is not obvious), its
/// name, and a line about it, wrapped to fit.
fn entry_row(ui: &mut Ui, theme: &Theme, crumb: Option<&str>, title: &str, about: &str) -> egui::Response {
    const PAD: f32 = 10.0;
    let width = ui.available_width();
    let text_width = (width - 2.0 * PAD).max(1.0);
    let crumb = crumb.map(|crumb| ui.painter().layout(crumb.to_owned(), ui::mono(10.5), ui::LABEL, text_width));
    let name = ui.painter().layout(title.to_owned(), ui::display(14.0), ui::TEXT, text_width);
    let about = (!about.is_empty()).then(|| ui.painter().layout(about.to_owned(), ui::display(12.0), ui::SECONDARY, text_width));
    let crumb_height = crumb.as_ref().map_or(0.0, |crumb| crumb.size().y + 3.0);
    let about_height = about.as_ref().map_or(0.0, |about| about.size().y + 2.0);
    let height = crumb_height + name.size().y + about_height + 2.0 * 8.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, ui::CONTROL_RADIUS, ui::TRACK);
    }
    if ui::shows_focus(&response) {
        ui.painter().rect_stroke(rect, ui::CONTROL_RADIUS, Stroke::new(1.0_f32, theme.main), StrokeKind::Inside);
    }
    let mut top = rect.left_top() + vec2(PAD, 8.0);
    if let Some(crumb) = crumb {
        let height = crumb.size().y;
        ui.painter().galley(top, crumb, ui::LABEL);
        top.y += height + 3.0;
    }
    let name_height = name.size().y;
    ui.painter().galley(top, name, ui::TEXT);
    top.y += name_height + 2.0;
    if let Some(about) = about {
        ui.painter().galley(top, about, ui::SECONDARY);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, title));
    response
}

/// A row of joined choices, one of them chosen. Returns true when the choice changed.
pub(crate) fn segmented<T: PartialEq + Copy>(ui: &mut Ui, theme: &Theme, current: &mut T, options: &[(T, &str)]) -> bool {
    const INSET: f32 = 3.0;
    const PAD: f32 = 14.0;
    let galleys: Vec<_> = options.iter().map(|(_, label)| ui.painter().layout_no_wrap((*label).to_owned(), ui::display(13.0), ui::TEXT)).collect();
    let height = ui::CONTROL_HEIGHT + 2.0 * INSET;
    let width = galleys.iter().map(|galley| galley.size().x + 2.0 * PAD).sum::<f32>() + 2.0 * INSET;
    let (outer, _) = ui.allocate_exact_size(vec2(width.min(ui.available_width()), height), Sense::hover());
    ui.painter().rect_filled(outer, ui::CONTROL_RADIUS + INSET, ui::GROUND);
    ui.painter().rect_stroke(outer, ui::CONTROL_RADIUS + INSET, Stroke::new(1.0_f32, ui::LINE), StrokeKind::Inside);
    let mut changed = false;
    let mut left = outer.left() + INSET;
    for ((value, label), galley) in options.iter().zip(galleys) {
        let rect = Rect::from_min_size(egui::pos2(left, outer.top() + INSET), vec2(galley.size().x + 2.0 * PAD, ui::CONTROL_HEIGHT));
        left = rect.right();
        let response = ui.interact(rect, ui.id().with(("segment", *label)), Sense::click());
        let chosen = *current == *value;
        if chosen {
            ui.painter().rect_filled(rect, ui::CONTROL_RADIUS, ui::TRACK);
            ui.painter().rect_stroke(rect, ui::CONTROL_RADIUS, Stroke::new(1.0_f32, ui::LINE_STRONG), StrokeKind::Inside);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, ui::CONTROL_RADIUS, ui::PANEL);
        }
        if ui::shows_focus(&response) {
            ui.painter().rect_stroke(rect, ui::CONTROL_RADIUS, Stroke::new(1.0_f32, theme.main), StrokeKind::Inside);
        }
        let color = if chosen || response.hovered() { ui::TEXT } else { ui::SECONDARY };
        ui.painter().galley_with_override_text_color(rect.center() - galley.size() / 2.0, galley, color);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, chosen, *label));
        if response.clicked() && !chosen {
            *current = *value;
            changed = true;
        }
    }
    changed
}

/// A named switch with a line of explanation. Returns true when it was clicked.
pub(crate) fn switch_row(ui: &mut Ui, theme: &Theme, name: &str, what: &str, on: bool) -> bool {
    let width = ui.available_width();
    let text_width = (width - 70.0).max(1.0);
    let name = ui.painter().layout(name.to_owned(), ui::display(14.0), ui::TEXT, text_width);
    let explanation = ui.painter().layout(what.to_owned(), ui::display(12.0), ui::SECONDARY, text_width);
    let height = (name.size().y + explanation.size().y + 16.0).max(52.0);
    let (row, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let text_top = row.left_top() + vec2(0.0, 6.0);
    ui.painter().galley(text_top, name.clone(), ui::TEXT);
    ui.painter().galley(text_top + vec2(0.0, name.size().y + 4.0), explanation, ui::SECONDARY);
    let toggle_area = Rect::from_min_max(egui::pos2(row.right() - 60.0, row.top()), row.right_bottom());
    let mut inner = ui.new_child(UiBuilder::new().max_rect(toggle_area).layout(Layout::right_to_left(Align::Center)));
    let response = ui::toggle(&mut inner, theme, on);
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, name.job.text.as_str()));
    // A line above each row, so the last one never doubles the card's edge.
    ui.painter().hline(row.x_range(), row.top(), Stroke::new(1.0_f32, ui::TRACK));
    response.clicked()
}

#[cfg(test)]
mod tests {
    fn render_cursor(settings: &mut Settings, ctx: &egui::Context, input: &InputSettings, width: f32, events: Vec<egui::Event>) -> (egui::FullOutput, Vec<Change>) {
        let mut changes = Vec::new();
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 700.0))), events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| settings.cursor(ui, &Theme::load("signal"), input, &mut changes));
        });
        (output, changes)
    }

    #[test]
    fn cursor_settings_fit_and_preview_drafts_without_writing() {
        for width in [280.0, 640.0, 1100.0] {
            let ctx = egui::Context::default();
            crate::ui::install_fonts(&ctx, None, None);
            let input = InputSettings { cursor_size: 64, ..InputSettings::default() };
            let mut settings = Settings::default();
            settings.cursor_color_draft = Some((input.cursor_color, [30, 140, 220]));
            let (output, changes) = render_cursor(&mut settings, &ctx, &input, width, Vec::new());
            assert!(changes.is_empty(), "previewing a draft must not save");
            assert_eq!(settings.cursor_color_draft.unwrap().1, [30, 140, 220]);
            for shape in output.shapes {
                if let egui::Shape::Text(text) = shape.shape {
                    assert!(text.pos.x + text.galley.size().x <= width + 1.0, "cursor text spills: {}", text.galley.job.text);
                }
            }
        }
    }

    #[test]
    fn dark_cursor_preview_uses_filled_art_with_translucent_offset_shadow() {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx, None, None);
        let mut settings = Settings::default();
        let input = InputSettings::default();
        settings.cursor_color_draft = Some((input.cursor_color, [0, 0, 0]));
        let (output, _) = render_cursor(&mut settings, &ctx, &input, 640.0, Vec::new());
        let triangles = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Path(path) if path.closed && path.points.len() == 3 => Some(path), _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(triangles.len(), 4, "two filled cursors and two subtle shadows");
        for pair in triangles.chunks_exact(2) {
            assert_eq!(pair[0].fill, Color32::from_rgba_unmultiplied(247, 246, 242, 128));
            assert_eq!(pair[1].fill, Color32::BLACK);
            assert_eq!(pair[0].stroke, Stroke::NONE.into());
            assert_eq!(pair[1].stroke, Stroke::NONE.into());
            let offset = pair[0].points[0] - pair[1].points[0];
            assert!((offset.x - 0.8).abs() < 0.001 && (offset.y - 1.2).abs() < 0.001);
        }
    }

    #[test]
    fn cursor_color_requires_apply_and_reset_restores_defaults() {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx, None, None);
        let input = InputSettings { cursor_color: [20, 30, 40], cursor_size: 48, ..InputSettings::default() };
        let mut settings = Settings::default();
        settings.cursor_color_draft = Some((input.cursor_color, [80, 90, 100]));
        for (label, expected) in [
            ("Apply color", Change::Set("cursor_color", Some("505A64".to_string()))),
            ("Reset color", Change::Set("cursor_color", None)),
            ("Reset size", Change::Set("cursor_size", None)),
        ] {
            let (output, changes) = render_cursor(&mut settings, &ctx, &input, 640.0, Vec::new());
            assert!(changes.is_empty());
            let pos = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => Some(text.pos + text.galley.size() / 2.0), _ => None,
            }).unwrap_or_else(|| panic!("missing {label}"));
            for pressed in [true, false] {
                let (_, changes) = render_cursor(&mut settings, &ctx, &input, 640.0, vec![
                    egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
                ]);
                if !pressed { assert_eq!(changes, vec![expected.clone()]); }
            }
        }
        assert_eq!(settings.cursor_color_draft.unwrap().1, DEFAULT_CURSOR_COLOR);
        let updated = InputSettings { cursor_color: [200, 210, 220], ..input };
        let (_, changes) = render_cursor(&mut settings, &ctx, &updated, 640.0, Vec::new());
        assert!(changes.is_empty());
        assert_eq!(settings.cursor_color_draft, Some((updated.cursor_color, updated.cursor_color)));
    }

    #[test]
    fn comfortable_hand_controls_fit_narrow_and_wide_settings() {
        for width in [320.0, 640.0, 1100.0] {
            for drag_lock in [true, false] {
                let ctx = egui::Context::default();
                crate::ui::install_fonts(&ctx, None, None);
                let mut settings = Settings::default();
                let input = InputSettings { hand_drag_lock: drag_lock, ..InputSettings::default() };
                let mut changes = Vec::new();
                let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 2400.0));
                let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        settings.pointer(ui, &Theme::load("signal"), &input, &mut changes);
                    });
                });
                assert!(changes.is_empty(), "opening settings must not rewrite preferences");
                let texts: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text), _ => None,
                }).collect();
                for label in ["Pinch sensitivity", "Scroll speed", "Release pinch while dragging"] {
                    assert!(texts.iter().any(|text| text.galley.job.text == label), "missing control: {label}");
                }
                assert_eq!(texts.iter().any(|text| text.galley.job.text.contains("keep pinching thumb and index")), !drag_lock);
                for text in texts {
                    assert!(text.pos.x + text.galley.size().x <= width + 1.0, "pointer settings text spills at {width}: {}", text.galley.job.text);
                }
            }
        }
    }

    #[test]
    fn settings_appearance_tabs_wrap_explanations_and_sliders_on_narrow_screens() {
        for tab in [AppearanceTab::Wallpaper, AppearanceTab::Theme, AppearanceTab::Effects] {
            let ctx = egui::Context::default(); crate::ui::install_fonts(&ctx, None, None);
            let config = Config::default(); let theme = config.resolved_theme();
            let mut settings = Settings::default(); settings.appearance_tab = tab;
            let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(320.0, 900.0));
            let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| settings.page(ui, rect, &theme, |settings, ui| settings.appearance(ui, &theme, &config, &mut Vec::new())));
            });
            for shape in output.shapes {
                if let egui::Shape::Text(text) = shape.shape { assert!(text.pos.x + text.galley.size().x <= 321.0, "settings text spills: {}", text.galley.job.text); }
            }
        }
    }
    #[test]
    fn settings_page_keeps_appearance_controls_inside_narrow_and_wide_workspaces() {
        for width in [320.0, 640.0, 1100.0] {
            let ctx = egui::Context::default();
            crate::ui::install_fonts(&ctx, None, None);
            let config = Config::default();
            let theme = config.resolved_theme();
            let mut settings = Settings::default();
            let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 760.0));
            let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    settings.page(ui, rect, &theme, |settings, ui| {
                        assert!(ui.available_width() <= width - 20.0, "content expanded beyond its viewport at {width}: {}", ui.available_width());
                        assert!(ui.available_width() >= width.min(320.0) - 64.0, "settings navigation squeezed the controls at {width}");
                        settings.appearance(ui, &theme, &config, &mut Vec::new());
                    });
                });
            });
            let texts: Vec<_> = output.shapes.iter().filter_map(|shape| if let egui::Shape::Text(text) = &shape.shape { Some(text) } else { None }).collect();
            assert!(texts.iter().any(|text| text.galley.job.text == "Wallpaper"));
            assert!(texts.iter().any(|text| text.galley.job.text == "Theme"));
            assert!(texts.iter().any(|text| text.galley.job.text == "Effects"));
            assert!(!texts.iter().any(|text| text.galley.job.text == "PHOSPHOR"), "effects should have their own tab");
            for text in texts.iter().filter(|text| ["Wallpaper", "Theme", "Effects", "CHOOSE IMAGE", "APPLY"].contains(&text.galley.job.text.as_str())) {
                assert!(text.pos.x + text.galley.size().x <= width + 1.0, "control spills outside {width}: {}", text.galley.job.text);
            }
        }
    }

    use super::*;

    #[test]
    fn settings_catalog_preserves_every_protocol_destination_once() {
        assert_eq!(SETTINGS_CATALOG.len(), SECTIONS.len());
        for (section, _) in SECTIONS {
            assert_eq!(SETTINGS_CATALOG.iter().filter(|info| info.section == section).count(), 1);
        }
        for (group, _) in SETTINGS_GROUPS {
            assert!(SETTINGS_CATALOG.iter().any(|info| info.group == group));
        }
    }

    #[test]
    fn settings_search_finds_familiar_names_and_combined_words() {
        for (query, expected) in [
            ("Wi-Fi", Section::Network), ("wifi", Section::Network),
            ("volume", Section::Sound), ("scaling", Section::Displays),
            ("resolution", Section::Displays), ("pet", Section::Frame),
            ("KEYBOARD SHORTCUTS", Section::Shortcuts),
            ("on-screen keyboard", Section::Keyboard), ("cursor color", Section::Pointer),
            ("save session", Section::Session),
        ] {
            assert_eq!(settings_matches(query).first().map(|info| info.section), Some(expected), "{query}");
        }
        for query in ["camera", "webcam"] {
            let sections = settings_matches(query).iter().map(|info| info.section).collect::<Vec<_>>();
            assert!(sections.contains(&Section::Devices));
            assert!(sections.contains(&Section::Pointer));
        }
        assert!(settings_matches("no-such-setting").is_empty());
        assert!(settings_matches("  ").is_empty());
    }

    #[test]
    fn settings_search_results_fit_narrow_and_wide_workspaces() {
        for width in [320.0, 900.0] {
            let ctx = egui::Context::default();
            crate::ui::install_fonts(&ctx, None, None);
            let mut settings = Settings { search: "camera".into(), ..Default::default() };
            let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 700.0));
            let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    settings.page(ui, rect, &Theme::load("signal"), |_, _| panic!("search owns the body"));
                });
            });
            let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text), _ => None,
            }).collect::<Vec<_>>();
            assert!(texts.iter().any(|text| text.galley.job.text.contains("Connected devices")));
            assert!(texts.iter().any(|text| text.galley.job.text.contains("Mouse & touchpad")));
            for text in texts.iter().filter(|text| text.galley.job.text.starts_with("HARDWARE /")) {
                assert!(text.pos.x + text.galley.size().x <= width, "result wraps inside {width}");
            }
        }
    }

    fn page_texts(settings: &mut Settings, width: f32, draw: impl FnOnce(&mut Settings, &mut Ui)) -> Vec<String> {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx, None, None);
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 900.0));
        let mut draw = Some(draw);
        let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                settings.page(ui, rect, &Theme::load("signal"), |settings, ui| (draw.take().unwrap())(settings, ui));
            });
        });
        output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.job.text.clone()), _ => None,
        }).collect()
    }

    #[test]
    fn a_wide_sidebar_lists_every_section_at_once() {
        let mut settings = Settings { section: Section::Sound, ..Default::default() };
        let texts = page_texts(&mut settings, 1400.0, |_, _| {});
        for info in SETTINGS_CATALOG.iter().filter(|info| info.section != Section::History) {
            assert!(texts.iter().any(|text| text == info.title), "missing {} from the sidebar", info.title);
        }
        assert!(!texts.iter().any(|text| text == "System history"), "DesOS's section is not listed on another system");
        assert!(texts.iter().any(|text| text == "HARDWARE / SOUND"), "the header says where this is");
        assert!(texts.iter().any(|text| text == "Brightness"), "a wide page shows related sections");
    }

    #[test]
    fn system_history_exists_only_on_desos() {
        let config = Config::default();
        let ids = || destinations().into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        let found = |query: &str| settings_matches(query).iter().any(|info| info.section == Section::History);
        let entries = |query: &str| setting_entry_matches(query).iter().any(|entry| entry.section == Section::History);

        // Any other system, such as Ubuntu with DEs-UI from the apt repository.
        crate::desos::set_present_for_test(false);
        assert!(!ids().contains(&"HISTORY"), "not offered to the command palette");
        assert!(!found("history") && !found("undo") && !found("rollback") && !found("integrity") && !found("system"));
        assert!(!entries("snapshot") && !entries("go back") && !entries("integrity"));
        let mut settings = Settings::default();
        settings.open_at(&config, "history");
        assert!(settings.section != Section::History, "not opened by name");
        let narrow = page_texts(&mut Settings { narrow_list: true, ..Default::default() }, 420.0, |_, _| {});
        assert!(!narrow.iter().any(|text| text == "System history"));

        crate::desos::set_present_for_test(true);
        assert!(ids().contains(&"HISTORY"));
        assert!(found("undo") && found("rollback") && found("integrity") && entries("snapshot") && entries("go back"));
        let mut settings = Settings::default();
        settings.open_at(&config, "history");
        assert!(settings.section == Section::History);
        let wide = page_texts(&mut settings, 1400.0, |_, _| {});
        assert!(wide.iter().any(|text| text == "System history") && wide.iter().any(|text| text == "SYSTEM / SYSTEM HISTORY"), "{wide:?}");
        let narrow = page_texts(&mut Settings { narrow_list: true, ..Default::default() }, 420.0, |_, _| {});
        assert!(narrow.iter().any(|text| text == "System history"));
        crate::desos::set_present_for_test(false);
    }

    #[test]
    fn a_narrow_workspace_starts_on_the_list_and_returns_to_it() {
        let config = Config::default();
        let mut settings = Settings::default();
        settings.open(&config);
        let texts = page_texts(&mut settings, 420.0, |_, _| panic!("the list comes first"));
        assert!(texts.iter().any(|text| text == "Notifications"));
        assert!(texts.iter().any(|text| text == "Alert sounds, warnings and quiet hours"));
        settings.go(Section::Notifications, None);
        let mut drawn = false;
        let texts = page_texts(&mut settings, 420.0, |_, _| drawn = true);
        assert!(drawn);
        assert!(texts.iter().any(|text| text == "ALL SECTIONS"));
        settings.open_at(&config, "displays");
        assert!(!settings.narrow_list, "a named section opens on that section");
    }

    #[test]
    fn search_lands_on_single_settings_and_their_tab() {
        let labels = |query: &str| setting_entry_matches(query).iter().map(|entry| (entry.section, entry.label)).collect::<Vec<_>>();
        assert_eq!(labels("brightness").first(), Some(&(Section::Displays, "Brightness")));
        assert!(labels("quiet").contains(&(Section::Notifications, "Quiet hours")));
        assert!(labels("tap").contains(&(Section::Pointer, "Tap to click")));
        let night = setting_entry_matches("night light")[0];
        let mut settings = Settings { search: "night light".into(), ..Default::default() };
        settings.go(night.section, night.tab);
        assert!(settings.section == Section::Appearance && settings.appearance_tab == AppearanceTab::Effects);
        assert!(settings.search.is_empty());
        let texts = page_texts(&mut Settings { search: "bright".into(), ..Default::default() }, 1200.0, |_, _| panic!("search owns the body"));
        assert!(texts.iter().any(|text| text == "HARDWARE / DISPLAYS"));
        assert!(texts.iter().any(|text| text == "DESKTOP / APPEARANCE / EFFECTS"), "glow is about bright text");
    }


    #[test]
    fn switch_explanations_wrap_and_reserve_their_height() {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx, None, None);
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(280.0, 800.0));
        let description = "Keep the wallpaper visible while using a stronger tint behind controls so every label remains easy to read.";
        let output = ctx.run(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                switch_row(ui, &Theme::load("signal"), "Reduce transparency", description, false);
                note(ui, "Following setting");
            });
        });
        let text = |label: &str| output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => Some(text), _ => None,
        }).expect("rendered label");
        let explanation = text(description);
        assert!(explanation.galley.rows.len() > 1, "narrow descriptions wrap");
        assert!(explanation.pos.x + explanation.galley.size().x <= 212.0, "description reserves switch space");
        assert!(text("Following setting").pos.y >= explanation.pos.y + explanation.galley.size().y, "following rows must clear the complete description");
    }

    #[test]
    fn a_switch_is_read_by_the_name_of_its_row() {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx, None, None);
        ctx.enable_accesskit();
        let theme = Theme::load("signal");
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                switch_row(ui, &theme, "On-screen keyboard", "Keys along the foot", true);
            });
        });
        let tree = output.platform_output.accesskit_update.expect("accesskit is on");
        let switch = tree.nodes.iter().map(|(_, node)| node).find(|node| node.label() == Some("On-screen keyboard")).expect("the switch is named");
        assert_eq!(switch.role(), egui::accesskit::Role::CheckBox);
        assert_eq!(switch.toggled(), Some(egui::accesskit::Toggled::True));
    }

    #[test]
    fn accent_draft_requires_apply_and_reset_reports_default() {
        fn render(settings: &mut Settings, ctx: &egui::Context, config: &Config, events: Vec<egui::Event>, width: f32)
            -> (egui::FullOutput, Vec<Change>) {
            let mut changes = Vec::new();
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 700.0))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    settings.theme_appearance(ui, &config.resolved_theme(), config, &mut changes);
                });
            });
            (output, changes)
        }
        fn button(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.job.text == label =>
                    Some(text.pos + text.galley.size() / 2.0),
                _ => None,
            }).unwrap_or_else(|| panic!("missing button {label}"))
        }
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx, None, None);
        let config = Config { accent: Some([12, 128, 255]), ..Config::default() };
        let mut settings = Settings::default();
        for width in [320.0, 900.0] {
            let (_, changes) = render(&mut settings, &ctx, &config, Vec::new(), width);
            assert!(changes.is_empty());
        }
        settings.accent_draft = Some(([12, 128, 255], [80, 90, 100]));
        let (output, changes) = render(&mut settings, &ctx, &config, Vec::new(), 900.0);
        assert!(changes.is_empty(), "editing the draft does not save");
        let pos = button(&output, "Apply color");
        for pressed in [true, false] {
            let (_, changes) = render(&mut settings, &ctx, &config, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            }], 900.0);
            if !pressed { assert_eq!(changes, vec![Change::Accent(Some([80, 90, 100]))]); }
        }
        let (output, _) = render(&mut settings, &ctx, &config, Vec::new(), 900.0);
        let pos = button(&output, "Reset to theme");
        for pressed in [true, false] {
            let (_, changes) = render(&mut settings, &ctx, &config, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            }], 900.0);
            if !pressed { assert_eq!(changes, vec![Change::Accent(None)]); }
        }
    }

    #[test]
    fn the_palette_switch_saves_derived_and_back_and_shows_swatches() {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx, None, None);
        let mut settings = Settings::default();
        let mut render = |config: &Config, events: Vec<egui::Event>| {
            let mut changes = Vec::new();
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 900.0))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    settings.theme_appearance(ui, &config.resolved_theme(), config, &mut changes);
                });
            });
            (output, changes)
        };
        let label = "Derive the palette from the accent";
        for (palette, expected) in [(Palette::Preset, Some("derived".to_string())), (Palette::Derived, None)] {
            let config = Config { palette, ..Config::default() };
            let (output, changes) = render(&config, Vec::new());
            assert!(changes.is_empty());
            let name = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.job.text == label => Some(text.pos + text.galley.size() / 2.0),
                _ => None,
            }).expect("the switch is labelled");
            let filled = output.shapes.iter().filter(|shape| matches!(&shape.shape, egui::epaint::Shape::Rect(rect) if rect.rect.size() == vec2(18.0, 18.0) && rect.fill.a() == 255)).count();
            assert!(filled >= 18, "{filled} swatches: sixteen terminal colours, caution and glow are shown");
            // The toggle sits at the right end of the row, level with its name.
            let pos = egui::pos2(900.0 - 28.0, name.y + 12.0);
            for pressed in [true, false] {
                let (_, changes) = render(&config, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
                }]);
                if !pressed { assert_eq!(changes, vec![Change::Set("palette", expected.clone())]); }
            }
        }
    }

    #[test]
    fn describes_what_a_monitor_offers() {
        let mode = |width, height, refresh| Mode { width, height, refresh };
        let monitor = DisplayInfo {
            name: "HDMI-A-1".into(),
            main: false,
            x: 0,
            y: 0,
            current: mode(1920, 1080, 60000),
            modes: vec![mode(3840, 2160, 30000), mode(1920, 1080, 60000), mode(1920, 1080, 59940), mode(1280, 720, 60000)],
            setup: Setup { scale: 150, turn: 90, usage: Usage::Own },
        };
        assert_eq!(sizes(&monitor), [(3840, 2160), (1920, 1080), (1280, 720)]);
        assert_eq!(best_mode(&monitor, (1920, 1080)), Some(mode(1920, 1080, 60000)));
        assert_eq!(best_mode(&monitor, (800, 600)), None);
        assert_eq!(hertz(60000), "60 Hz");
        assert_eq!(hertz(59940), "59.94 Hz");
        assert_eq!(hertz(60052), "60.05 Hz");
        let choices = current_choices(std::slice::from_ref(&monitor));
        assert!(!choices[0].stacked);
        let mut lower = monitor.clone();
        lower.y = 1280;
        let stack = current_choices(&[monitor.clone(), lower]);
        assert!(stack.iter().all(|choice| choice.stacked));
        assert_eq!(choices[0].mode, monitor.current);
        assert_eq!(choices[0].setup.logical(monitor.current), (720, 1280), "on its side, at one and a half times");
    }

    #[test]
    fn a_level_just_set_is_held_then_follows_the_system() {
        let mut slot = Some((40, Instant::now()));
        assert_eq!(held(&mut slot, Some(80)), Some(40));
        let mut slot = Some((40, Instant::now() - Duration::from_secs(10)));
        assert_eq!(held(&mut slot, Some(80)), Some(80));
        assert_eq!(slot, None);
        assert_eq!(held(&mut None, None), None);
    }
}
