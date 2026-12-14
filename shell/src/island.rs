//! The status island: the centre of the status strip, which grows to show what is
//! going on (design: the "DEs-UI Status Strip" canvas, "Island · every state").
//!
//! At rest it is what the centre always was: who has the keyboard and how many
//! applications are open. Something live widens it (music, a recording), a
//! notification or a volume change grows it for a moment. Resting the pointer on
//! it (or pressing and holding, by touch) opens it upward into a card; a click
//! opens what it shows: the music player, the app a notification came from
//! (`click`). It never takes the keyboard (the compositor lifts it above
//! the applications with `Command::Island`, which leaves focus alone), and it never
//! grows over the left or right island.
//!
//! What it shows is decided by `mode`, its size by `size_of`; both are plain and
//! tested. Growing is a spring with a little overshoot, shrinking settles without
//! one (`spring`). The outline takes the colour of what it shows (`outline`), and
//! music paused for a minute leaves the island (`music_shows`).

use crate::{notify, osd, theme::Theme, ui};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Id, Order, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2};
use std::time::{Duration, Instant};

/// Height of the island in the strip, as the other islands.
pub const REST_HEIGHT: f32 = crate::panels::ISLAND_HEIGHT;
/// How long a notification shows in the island before it settles into the count.
pub const ARRIVING_FOR: Duration = Duration::from_secs(4);
const CARD_WIDTH: f32 = 400.0;
const MUSIC_CARD: Vec2 = vec2(CARD_WIDTH, 156.0);
const NOTE_CARD: Vec2 = vec2(CARD_WIDTH, 164.0);
const RECORDING_CARD: Vec2 = vec2(320.0, 116.0);
const CHIP_GAP: f32 = 8.0;
const RECORDING_CHIP_WIDTH: f32 = 116.0;
const ALERT_HINT_FOR: Duration = Duration::from_secs(2);
/// How long the pointer rests on the island before it opens.
const HOVER_OPEN: Duration = Duration::from_millis(300);
/// How long a press is held before it opens the island instead of clicking.
const HOLD_OPEN: Duration = Duration::from_millis(450);
const SWIPE_THRESHOLD: f32 = 44.0;
const SCROLL_THRESHOLD: f32 = 48.0;
/// An island the pointer opened closes this long after the pointer leaves it.
const LEAVE_CLOSE: Duration = Duration::from_millis(600);
const ARRIVING_HEIGHT: f32 = 52.0;
/// The largest corner: cards are rounded, not stadiums.
const CARD_RADIUS: f32 = 28.0;
/// The spring's natural frequency: settles in about a third of a second.
const STIFFNESS: f32 = 16.0;
/// Damping while growing: under 1, so it overshoots a little (about 2% at 60 fps) and
/// comes back, the way Apple's island opens. Shrinking is critically damped (1).
const GROW_DAMPING: f32 = 0.7;
/// An open island left alone this long (the pointer not on it) closes by itself.
pub const COLLAPSE_AFTER: Duration = Duration::from_secs(5);
/// Music paused this long leaves the island, as an activity that has ended.
pub const PAUSED_FOR: Duration = Duration::from_secs(60);
const RED: Color32 = Color32::from_rgb(0xFF, 0x5D, 0x5D);
/// Charging, and a camera in use (as the dot Apple puts there).
const GREEN: Color32 = Color32::from_rgb(0x30, 0xD1, 0x58);
/// A microphone in use.
const ORANGE: Color32 = Color32::from_rgb(0xFF, 0x9F, 0x0A);

/// What the island is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Resting,
    /// Notifications not yet looked at, beside the resting content.
    Waiting,
    Music,
    MusicOpen,
    /// A notification has just come in.
    Arriving,
    /// A notification, whole, with its actions.
    NoteOpen,
    Recording,
    /// The recording, with its time and the button that stops it.
    RecordingOpen,
    /// Volume or brightness, for a moment.
    Level,
    /// Something the system did, for a moment: charging, a Bluetooth device
    /// connecting, Do Not Disturb (happenings.rs).
    Blip,
    /// Something under way with its progress: a download.
    Task,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HiddenActivity { Music, Task }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Card {
    Music,
    Recording,
    Notice(notify::NoticeKey),
}

impl Card {
    fn for_mode(mode: Mode, notice: Option<&notify::Notice>) -> Option<Self> {
        match mode {
            Mode::Music => Some(Self::Music),
            Mode::Recording => Some(Self::Recording),
            Mode::Arriving | Mode::Waiting => notice.map(|notice| Self::Notice(notice.key())),
            _ => None,
        }
    }
}

/// The picture beside an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlipIcon {
    Battery { charging: bool },
    Bluetooth,
    Moon,
}

/// Something the system did, shown for a moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Blip {
    pub icon: BlipIcon,
    pub title: String,
    pub detail: String,
    /// A percentage to draw as a bar (a battery).
    pub level: Option<u8>,
    /// Shown in red: a battery running low.
    pub warn: bool,
}

/// Something under way.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub title: String,
    pub detail: String,
    pub progress: Option<f32>,
}

/// "3 h 20 min", "45 min".
pub fn duration_words(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// What is going on, as far as choosing a mode goes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    pub arriving: bool,
    pub level: bool,
    pub recording: bool,
    pub music: bool,
    pub waiting: bool,
    pub blip: bool,
    pub task: bool,
}

/// The mode, most important first: a notification coming in, then a level being
/// changed, then a system event, music, recording, a download, or waiting notices.
/// An open card continues to show the selected activity above these priorities.
fn mode(facts: Facts, open: Option<Card>) -> Mode {
    match open {
        Some(Card::Music) => return Mode::MusicOpen,
        Some(Card::Recording) => return Mode::RecordingOpen,
        Some(Card::Notice(_)) => return Mode::NoteOpen,
        None => {}
    }
    if facts.arriving {
        return Mode::Arriving;
    }
    if facts.level {
        return Mode::Level;
    }
    if facts.blip {
        return Mode::Blip;
    }
    if facts.music {
        return Mode::Music;
    }
    if facts.recording {
        return Mode::Recording;
    }
    if facts.task {
        return Mode::Task;
    }
    if facts.waiting {
        return Mode::Waiting;
    }
    Mode::Resting
}

fn mode_with_hidden(mut facts: Facts, open: Option<Card>, hidden: Option<HiddenActivity>) -> Mode {
    if hidden == Some(HiddenActivity::Music) {
        facts.music = false;
        if open == Some(Card::Music) { return mode(facts, None); }
    }
    if hidden == Some(HiddenActivity::Task) { facts.task = false; }
    mode(facts, open)
}

/// Keep recording reachable even when the main capsule shows an alert or meter.
fn secondary(facts: Facts, primary: Mode, room_width: f32) -> Option<(Card, f32)> {
    if room_width < 2.0 * REST_HEIGHT + CHIP_GAP {
        return None;
    }
    if facts.recording && !matches!(primary, Mode::Recording | Mode::RecordingOpen) {
        let width = if room_width >= 200.0 + CHIP_GAP + RECORDING_CHIP_WIDTH {
            RECORDING_CHIP_WIDTH
        } else {
            REST_HEIGHT
        };
        return Some((Card::Recording, width));
    }
    if facts.music && primary == Mode::RecordingOpen && room_width >= 200.0 + CHIP_GAP + REST_HEIGHT {
        return Some((Card::Music, REST_HEIGHT));
    }
    None
}

/// The size a mode wants; `compact` is the width its one-line content needs.
pub fn size_of(mode: Mode, compact: f32) -> Vec2 {
    match mode {
        Mode::MusicOpen => MUSIC_CARD,
        Mode::NoteOpen => NOTE_CARD,
        Mode::RecordingOpen => RECORDING_CARD,
        Mode::Arriving => vec2(compact, ARRIVING_HEIGHT),
        _ => vec2(compact, REST_HEIGHT),
    }
}

/// The corner radius of the island at a size: a stadium in the strip, a rounded
/// card when open. The compositor clips to the same shape (`Command::Island`).
pub fn radius_of(size: Vec2) -> f32 {
    (size.y / 2.0).min(CARD_RADIUS)
}

/// One step of the spring towards `target`: a little bouncy when growing,
/// critically damped when shrinking (so it never dips below where it settles).
fn spring(position: f32, velocity: f32, target: f32, dt: f32) -> (f32, f32) {
    // Growing lasts until it turns back from the overshoot, not until it first
    // passes the target (that would damp the overshoot away).
    let growing = target > position || velocity > 0.0;
    let damping = if growing { GROW_DAMPING } else { 1.0 };
    let acceleration = STIFFNESS * STIFFNESS * (target - position) - 2.0 * damping * STIFFNESS * velocity;
    let velocity = velocity + acceleration * dt;
    (position + velocity * dt, velocity)
}

/// Playing music not heard about for this long is shown as not updating: the
/// service answers the shell's heartbeat every 20 s, so this is two missed.
pub const STALE_AFTER: Duration = Duration::from_secs(45);

/// Whether what the island shows of the music can no longer be trusted. Paused
/// music does not move, so it never goes stale.
pub fn stale(playing: bool, age: Option<Duration>) -> bool {
    playing && age.is_some_and(|age| age >= STALE_AFTER)
}

/// Whether music still shows: playing, or paused for less than `PAUSED_FOR`.
pub fn music_shows(playing: bool, paused_for: Option<Duration>) -> bool {
    playing || paused_for.is_none_or(|paused| paused < PAUSED_FOR)
}

/// Whether an open island left alone for `idle` closes.
pub fn collapse_due(idle: Duration) -> bool {
    idle >= COLLAPSE_AFTER
}

/// The outline's colour: the colour of what the island shows, faint, or the
/// usual line when it shows nothing of its own.
pub fn outline(mode: Mode, accent: Color32) -> Color32 {
    match mode {
        Mode::Recording | Mode::RecordingOpen => RED.gamma_multiply(0.55),
        Mode::Blip | Mode::Task => accent.gamma_multiply(0.45),
        Mode::Music | Mode::MusicOpen | Mode::Arriving | Mode::NoteOpen => accent.gamma_multiply(0.45),
        Mode::Resting | Mode::Waiting | Mode::Level => ui::LINE,
    }
}

/// The playing song.
pub struct Song {
    pub title: String,
    pub artists: String,
    pub cover: Option<TextureHandle>,
    pub position_ms: u32,
    pub duration_ms: u32,
    pub playing: bool,
    /// Nothing heard about it for a while: its position is a guess.
    pub stale: bool,
}

/// Everything the island can show this frame.
pub struct Feed {
    /// Who has the keyboard, upper case, and how many applications are open.
    pub holder: String,
    pub apps: Option<usize>,
    pub song: Option<Song>,
    /// How long the screen has been recorded.
    pub recording: Option<Duration>,
    pub hands: des_common::ipc::Hands,
    pub level: Option<(osd::Kind, u8)>,
    /// The notification coming in, and how far through its time it is (0 to 1).
    pub arriving: Option<(notify::Notice, f32)>,
    /// How many notifications are waiting, and the newest one.
    pub waiting: usize,
    pub newest: Option<notify::Notice>,
    pub selected_notice: Option<notify::Notice>,
    /// Show only the application name, including while recording.
    pub private: bool,
    /// Something the system just did.
    pub blip: Option<Blip>,
    /// Something under way.
    pub task: Option<Task>,
    /// Whether an application is using the camera, and the microphone.
    pub watching: (bool, bool),
}

impl Feed {
    fn facts(&self) -> Facts {
        Facts {
            arriving: self.arriving.as_ref().is_some_and(|(notice, _)| notice.urgent),
            level: self.level.is_some(),
            recording: self.recording.is_some(),
            music: self.song.is_some(),
            waiting: self.waiting > 0,
            blip: self.blip.is_some(),
            task: self.task.is_some(),
        }
    }

    fn note(&self, mode: Mode) -> Option<&notify::Notice> {
        match mode {
            Mode::Arriving => self.arriving.as_ref().map(|(notice, _)| notice),
            Mode::Waiting => self.newest.as_ref(),
            Mode::NoteOpen => self.selected_notice.as_ref(),
            _ => None,
        }
    }

    fn interruption(&self, open_note: Option<notify::NoticeKey>, ctx: &egui::Context) -> Option<(&'static str, bool)> {
        if let Some((notice, _)) = &self.arriving {
            let age = notice.shown_for().unwrap_or_default();
            if notice.urgent && Some(notice.key()) != open_note && age < ALERT_HINT_FOR {
                ctx.request_repaint_after(ALERT_HINT_FOR - age);
                return Some(("Urgent notification", true));
            }
        }
        match self.level {
            Some((osd::Kind::Volume, _)) => Some(("Volume changed", false)),
            Some((osd::Kind::Brightness, _)) => Some(("Brightness changed", false)),
            None => self.blip.as_ref().map(|blip| ("System status changed", blip.warn)),
        }
    }
}

/// What the user did with the island.
#[derive(Debug, Clone, PartialEq)]
pub enum Deed {
    Nothing,
    /// One of the words `Music::command` takes: `toggle`, `next`, `prev`.
    Music(&'static str),
    OpenMusic,
    StopRecording,
    ToggleHands,
    Note(u32, NoteDeed),
    /// The notification list.
    OpenNotes,
    /// The pointer rests on a notification coming in: its time stands still.
    Holding(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum NoteDeed {
    /// Looked at: it leaves the island and stays in the list.
    Read,
    /// Answered in the list, where there is room to type.
    Reply,
    /// One of its own actions, by key.
    Act(String),
    /// Clicked: what the notification itself does (its default action), or else
    /// the app it came from.
    Open,
}

/// What a click on the island does.
#[derive(Debug, Clone, PartialEq)]
pub enum Click {
    Nothing,
    Open,
    Close,
    Do(Deed),
}

/// A click opens what the island shows: the music player, the app a notification
/// came from. A recording has no app: a click opens its card, and only the card's
/// button stops it, so a stray click never ends one.
pub fn click(mode: Mode, note: Option<u32>) -> Click {
    match mode {
        Mode::Music | Mode::MusicOpen => Click::Do(Deed::OpenMusic),
        Mode::Arriving | Mode::Waiting | Mode::NoteOpen => note.map_or(Click::Do(Deed::OpenNotes), |id| Click::Do(Deed::Note(id, NoteDeed::Open))),
        Mode::Recording => Click::Open,
        Mode::RecordingOpen => Click::Close,
        Mode::Resting | Mode::Level | Mode::Blip | Mode::Task => Click::Nothing,
    }
}

#[derive(Default)]
pub struct Island {
    open: Option<Card>,
    size: Option<Vec2>,
    velocity: Vec2,
    mode: Option<Mode>,
    /// When the song showing was paused, while it is.
    paused_since: Option<Instant>,
    /// While open: when the pointer was last on it (or when it opened).
    touched: Option<Instant>,
    /// Opened by the pointer resting on it: it closes soon after the pointer leaves.
    by_hover: bool,
    /// Since when the pointer rests on it (closed) or has been off it (opened by hover).
    hover_since: Option<(Card, Instant)>,
    away_since: Option<Instant>,
    /// After a click, the pointer still on it does not open it, until it leaves.
    hover_blocked: bool,
    /// A held press opened it: the click its release makes is not a click.
    held: bool,
    /// One transient slot. A bool task fact cannot distinguish consecutive tasks;
    /// a hidden task stays hidden until the task fact goes false.
    hidden: Option<HiddenActivity>,
    scroll_accum: f32,
    scroll_latched: bool,
    after_scroll_hide: bool,
    scroll_quiet_since: Option<Instant>,
    drag_origin: Option<Pos2>,
    drag_consumed: bool,
    last_rect: Option<Rect>,
}

impl Island {
    fn hide_presented(&mut self, facts: Facts, current: Option<Mode>) {
        let showing = current.unwrap_or_else(|| mode_with_hidden(facts, self.open, self.hidden));
        let hidden = match showing {
            Mode::Music | Mode::MusicOpen => Some(HiddenActivity::Music),
            Mode::Task => Some(HiddenActivity::Task),
            _ => None,
        };
        if let Some(hidden) = hidden && self.hidden.is_none() {
            self.hidden = Some(hidden);
            if hidden == HiddenActivity::Music && self.open == Some(Card::Music) {
                self.close();
            }
            self.hover_since = None;
            self.hover_blocked = true;
            self.held = true;
        }
    }

    /// Shuts the card, if it is open.
    pub fn close(&mut self) {
        self.open = None;
        self.touched = None;
        self.by_hover = false;
        self.away_since = None;
        self.hover_since = None;
    }

    pub fn selected_notice(&self) -> Option<notify::NoticeKey> {
        match self.open {
            Some(Card::Notice(key)) => Some(key),
            _ => None,
        }
    }

    fn open_now(&mut self, card: Card, by_hover: bool) {
        self.open = Some(card);
        self.by_hover = by_hover;
        self.touched = None;
        self.away_since = None;
    }

    /// Draws the island centred on `room` (the part of the strip between the left
    /// and right islands), its bottom on the strip's line, growing upward. Returns
    /// where it is (for the compositor to lift, when it reaches above the strip)
    /// and what was done.
    pub fn show(&mut self, ctx: &egui::Context, theme: &Theme, room: Rect, feed: &Feed, animate: bool) -> (Rect, Deed) {
        if room.width() < REST_HEIGHT {
            self.close();
            return (Rect::NOTHING, Deed::Nothing);
        }
        let mut facts = feed.facts();
        // Paused music stays a minute, then leaves the island.
        match &feed.song {
            // Not while its card is open: that is someone looking at it.
            Some(song) if !song.playing && self.open != Some(Card::Music) => {
                let since = *self.paused_since.get_or_insert_with(Instant::now);
                let paused_for = since.elapsed();
                if !music_shows(false, Some(paused_for)) {
                    facts.music = false;
                } else {
                    ctx.request_repaint_after(PAUSED_FOR - paused_for);
                }
            }
            _ => self.paused_since = None,
        }
        if self.hidden == Some(HiddenActivity::Music) && !facts.music { self.hidden = None; }
        if self.hidden == Some(HiddenActivity::Task) && !facts.task { self.hidden = None; }
        // Accumulate small touchpad deltas and latch until the burst goes quiet.
        let scroll_y = ctx.input(|input| {
            if input.pointer.hover_pos().is_some_and(|at| self.last_rect.is_some_and(|rect| rect.contains(at))) {
                input.smooth_scroll_delta.y
            } else { 0.0 }
        });
        if scroll_y.abs() > 0.0 {
            self.scroll_accum += scroll_y;
            if !self.scroll_latched && self.scroll_accum.abs() >= SCROLL_THRESHOLD {
                self.scroll_latched = true;
                if self.scroll_accum < 0.0 {
                    self.hide_presented(facts, self.mode);
                    self.after_scroll_hide = true;
                    self.scroll_quiet_since = None;
                } else {
                    self.hidden = None;
                    self.hover_blocked = true;
                    self.hover_since = None;
                }
            }
        } else {
            self.scroll_accum = 0.0;
            self.scroll_latched = false;
        }
        if scroll_y.abs() > 0.0 {
            self.scroll_quiet_since = None;
        } else if self.after_scroll_hide {
            let quiet_since = *self.scroll_quiet_since.get_or_insert_with(Instant::now);
            if quiet_since.elapsed() >= HOVER_OPEN {
                self.after_scroll_hide = false;
                self.hover_blocked = false;
                self.hover_since = None;
            } else {
                ctx.request_repaint_after(HOVER_OPEN - quiet_since.elapsed());
            }
        }
        let ended = match self.open {
            Some(Card::Music) => !facts.music,
            Some(Card::Recording) => !facts.recording,
            Some(Card::Notice(key)) => feed.selected_notice.as_ref().is_none_or(|notice| notice.key() != key),
            None => false,
        };
        if ended {
            self.close();
            self.hover_blocked = true;
        }
        let mode = if facts.recording && room.width() < 2.0 * REST_HEIGHT + CHIP_GAP {
            if self.open == Some(Card::Recording) { Mode::RecordingOpen } else {
                if self.open.is_some() { self.close(); }
                Mode::Recording
            }
        } else {
            mode_with_hidden(facts, self.open, self.hidden)
        };
        let note = feed.note(mode);
        let card = Card::for_mode(mode, note);
        let mut secondary_facts = facts;
        if self.hidden == Some(HiddenActivity::Music) { secondary_facts.music = false; }
        let secondary = secondary(secondary_facts, mode, room.width());
        let reserve = secondary.map_or(0.0, |(_, width)| width + CHIP_GAP);
        let hand_width = REST_HEIGHT + CHIP_GAP;
        let hands = feed.hands != des_common::ipc::Hands::Off && room.width() - reserve >= REST_HEIGHT + hand_width;
        let left_reserve = if hands { hand_width } else { 0.0 };
        let available = room.width() - reserve - left_reserve;
        let compact = self.compact_width(ctx, mode, feed).max(REST_HEIGHT);
        let target = size_of(mode, compact).min(vec2(available, f32::INFINITY));
        let size = match (self.size, animate) {
            (Some(size), true) => {
                let dt = ctx.input(|input| input.unstable_dt).clamp(0.0, 0.05);
                let (w, vw) = spring(size.x, self.velocity.x, target.x, dt);
                let (h, vh) = spring(size.y, self.velocity.y, target.y, dt);
                self.velocity = vec2(vw, vh);
                // An overshoot never reaches over the left or right island.
                let size = vec2(w.clamp(REST_HEIGHT, available), h);
                if (size - target).length() < 0.5 && self.velocity.length() < 1.0 {
                    self.velocity = Vec2::ZERO;
                    target
                } else {
                    ctx.request_repaint();
                    size
                }
            }
            _ => target,
        };
        self.size = Some(size);
        if self.mode != Some(mode) {
            self.mode = Some(mode);
            ctx.request_repaint();
        }
        let left = room.center().x + (left_reserve - size.x - reserve) / 2.0;
        let rect = Rect::from_min_size(pos2(left, room.bottom() - size.y), size);
        let chip = secondary.map(|(card, width)| {
            let at = pos2(rect.right() + CHIP_GAP, room.bottom() - REST_HEIGHT);
            (card, Rect::from_min_size(at, vec2(width, REST_HEIGHT)))
        });
        let hand_chip = hands.then(|| Rect::from_min_size(
            pos2(rect.left() - hand_width, room.bottom() - REST_HEIGHT),
            Vec2::splat(REST_HEIGHT),
        ));
        // How far the shape has arrived: content fades in as it does.
        let settled = (1.0 - (size - target).length() / 60.0).clamp(0.0, 1.0);

        let mut deed = Deed::Nothing;
        egui::Area::new(Id::new("status-island"))
            .order(Order::Foreground)
            .fixed_pos(rect.min)
            .constrain(false)
            .show(ctx, |ui| {
                ui.set_clip_rect(rect.expand(24.0));
                let identity = (mode, note.map(notify::Notice::key), note.is_some() && feed.private);
                ui.allocate_space(rect.size());
                let response = ui.interact(rect, ui.id().with(identity), Sense::click_and_drag());
                let (pressed, down, at) = ui.input(|input| (
                    input.pointer.button_pressed(egui::PointerButton::Primary),
                    input.pointer.button_down(egui::PointerButton::Primary),
                    input.pointer.interact_pos(),
                ));
                if pressed && at.is_some_and(|at| rect.contains(at)) {
                    self.drag_origin = at;
                    self.drag_consumed = false;
                }
                if down && let (Some(origin), Some(at)) = (self.drag_origin, at) {
                    let dx = at.x - origin.x;
                    if !self.drag_consumed && dx.abs() >= SWIPE_THRESHOLD && dx.abs() > (at.y - origin.y).abs() {
                        self.drag_consumed = true;
                        self.held = true;
                        let inward = if origin.x < rect.center().x { dx > 0.0 } else { dx < 0.0 };
                        if inward {
                            self.hide_presented(facts, Some(mode));
                        } else {
                            self.hidden = None;
                            self.hover_blocked = true;
                            self.hover_since = None;
                        }
                    }
                }
                if !down && self.drag_origin.take().is_some() { self.drag_consumed = false; }
                let radius = radius_of(rect.size());
                let line = match (&mode, &feed.blip) {
                    (Mode::Blip, Some(blip)) => blip_colour(blip, theme.main).gamma_multiply(0.55),
                    _ => outline(mode, theme.main),
                };
                let line = feed.arriving.as_ref().and_then(|(notice, _)| notice.pulse_strength())
                    .map_or(line, |strength| line.lerp_to_gamma(Color32::WHITE, strength * 0.65));
                ui.painter().rect(rect, radius, Color32::from_rgba_unmultiplied(10, 14, 18, 247), Stroke::new(1.0_f32, line), StrokeKind::Inside);
                let mut inner = ui.new_child(egui::UiBuilder::new().id_salt(identity).max_rect(rect));
                inner.set_clip_rect(rect);
                // Music that is not updating shows dimmed.
                let dim = matches!(mode, Mode::Music | Mode::MusicOpen) && feed.song.as_ref().is_some_and(|song| song.stale);
                inner.set_opacity(settled * if dim { 0.55 } else { 1.0 });
                let done = draw(&mut inner, theme, mode, rect, feed);
                if self.open.is_some() && let Some((label, urgent)) = feed.interruption(self.selected_notice(), ctx) {
                    let at = pos2(rect.left() + 8.0, rect.bottom() - REST_HEIGHT / 2.0);
                    let response = ui.interact(Rect::from_center_size(at, Vec2::splat(12.0)), ui.id().with("interruption"), Sense::hover());
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
                    response.on_hover_text(label);
                    ui.painter().circle_filled(at, 3.0, if urgent { ui::CAUTION } else { theme.main });
                }
                // Pressed and held: it opens, and the release is not a click.
                let held_for = ui.input(|input| input.pointer.press_start_time().map(|start| input.time - start)).unwrap_or(0.0);
                if self.open.is_none() && !self.drag_consumed && response.is_pointer_button_down_on() && let Some(card) = card {
                    if held_for >= HOLD_OPEN.as_secs_f64() {
                        self.open_now(card, false);
                        self.held = true;
                        ctx.request_repaint();
                    } else {
                        ctx.request_repaint_after(HOLD_OPEN.saturating_sub(Duration::from_secs_f64(held_for.max(0.0))));
                    }
                }
                if done != Deed::Nothing {
                    deed = done;
                } else if response.clicked() {
                    if std::mem::take(&mut self.held) {
                        // The release of the press that opened it.
                    } else {
                        self.hover_blocked = true;
                        match click(mode, note.map(|notice| notice.id)) {
                            Click::Nothing => {}
                            Click::Open => {
                                if let Some(card) = card {
                                    self.open_now(card, false);
                                    ctx.request_repaint();
                                }
                            }
                            Click::Close => self.close(),
                            Click::Do(done) => deed = done,
                        }
                    }
                } else if !ui.input(|input| input.pointer.any_down()) {
                    // A long hold makes no click on release: nothing left to swallow.
                    self.held = false;
                }
                if deed == Deed::Nothing && response.hovered() && let Some(notice) = note {
                    deed = Deed::Holding(notice.id);
                }
                response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label(mode, feed)));
            });
        if let Some((activity, chip)) = chip
            && draw_chip(ctx, theme, activity, chip, feed.recording)
        {
            self.open_now(activity, false);
            ctx.request_repaint();
        }
        if let Some(chip) = hand_chip && draw_hands(ctx, theme, feed.hands, chip) {
            deed = Deed::ToggleHands;
        }
        let in_island = |at| rect.contains(at)
            || chip.is_some_and(|(_, rect)| rect.contains(at))
            || hand_chip.is_some_and(|rect| rect.contains(at));
        let pointer = ctx.input(|input| input.pointer.hover_pos());
        let on_main = pointer.is_some_and(|at| rect.contains(at));
        let on_it = pointer.is_some_and(in_island);
        let now = Instant::now();
        // Resting the pointer on it opens it; opened that way, it closes soon after
        // the pointer leaves.
        if !on_main {
            self.hover_blocked = false;
            self.hover_since = None;
            self.after_scroll_hide = false;
            self.scroll_quiet_since = None;
        }
        if self.open.is_none() && on_main && !self.hover_blocked
            && !ctx.input(|input| input.pointer.any_down()) && let Some(card) = card
        {
            let since = self.hover_since.filter(|(target, _)| *target == card).map_or(now, |(_, time)| time);
            self.hover_since = Some((card, since));
            if now - since >= HOVER_OPEN {
                self.open_now(card, true);
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(HOVER_OPEN - (now - since));
            }
        }
        if self.open.is_some() && self.by_hover {
            if on_it {
                self.away_since = None;
            } else {
                let away = *self.away_since.get_or_insert(now);
                if now - away >= LEAVE_CLOSE {
                    self.close();
                    self.hover_since = None;
                    ctx.request_repaint();
                } else {
                    ctx.request_repaint_after(LEAVE_CLOSE - (now - away));
                }
            }
        }
        // Left alone, it closes by itself; the pointer on it keeps it open.
        if self.open.is_some() {
            let touched = *self.touched.get_or_insert(now);
            if on_it {
                self.touched = Some(now);
                ctx.request_repaint_after(COLLAPSE_AFTER);
            } else if collapse_due(now - touched) {
                self.close();
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(COLLAPSE_AFTER - (now - touched));
            }
        } else {
            self.touched = None;
        }
        // Away from it, or Escape, shuts the card. A click in an application never
        // reaches the shell: the compositor sends `island-away` for that (close()).
        if self.open.is_some() {
            let pressed_away = ctx.input(|input| input.pointer.any_pressed()
                && input.pointer.interact_pos().is_some_and(|at| !in_island(at)));
            if pressed_away || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                self.close();
                ctx.request_repaint();
            }
        }
        // A camera (green) or a microphone (orange) in use: a dot just left of the
        // island, at the strip's height, whatever the island shows.
        let (camera, microphone) = feed.watching;
        if camera || microphone {
            let at = pos2(hand_chip.map_or(rect, |chip| chip).left() - 10.0, room.bottom() - REST_HEIGHT / 2.0);
            if at.x - 4.0 >= room.left() {
                let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, Id::new("status-island-watching")));
                painter.circle_filled(at, 4.0, if camera { GREEN } else { ORANGE });
            }
        }
        if let Some((notice, _)) = &feed.arriving {
            if notice.pulse_strength().is_some() {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        if facts.recording || facts.arriving || feed.song.as_ref().is_some_and(|song| song.playing) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        self.last_rect = Some(rect);
        (rect, deed)
    }

    /// The width a one-line mode needs.
    fn compact_width(&self, ctx: &egui::Context, mode: Mode, feed: &Feed) -> f32 {
        let width = |text: &str, font: egui::FontId| ctx.fonts(|fonts| fonts.layout_no_wrap(text.to_string(), font, Color32::WHITE).size().x);
        let resting = 20.0 + 16.0 + 8.0 + width(&feed.holder, ui::display_bold(12.0))
            + feed.apps.map_or(0.0, |count| 8.0 + width(&apps_text(count), ui::mono(11.0))) + 20.0;
        match mode {
            Mode::Resting => resting,
            Mode::Waiting => resting + 1.0 + 16.0 + waiting_chip(feed.waiting) + 8.0,
            Mode::Music => feed.song.as_ref().map_or(resting, |song| {
                7.0 + 30.0 + 10.0 + width(&truncate(&song.title, 28), ui::display_bold(13.0)) + 6.0
                    + width(&format!("· {}", truncate(&song.artists, 22)), ui::display(13.0)) + 12.0 + 22.0 + 16.0
            }),
            Mode::Recording => 18.0 + 8.0 + 10.0 + width("REC", ui::mono(12.0)) + 8.0 + width("00:00", ui::mono(13.0)) + 20.0,
            Mode::Level => 18.0 + 20.0 + 12.0 + 180.0 + 12.0 + 34.0 + 18.0,
            Mode::Arriving => 360.0,
            Mode::MusicOpen | Mode::NoteOpen => CARD_WIDTH,
            Mode::RecordingOpen => RECORDING_CARD.x,
            Mode::Blip => feed.blip.as_ref().map_or(resting, |blip| {
                18.0 + 24.0 + 10.0 + width(&truncate(&blip.title, 26), ui::display_bold(13.0)) + 8.0
                    + width(&blip.detail, ui::mono(12.0)) + if blip.level.is_some() { 12.0 + 44.0 } else { 0.0 } + 20.0
            }),
            Mode::Task => feed.task.as_ref().map_or(resting, |task| {
                18.0 + 20.0 + 10.0 + width(&task.title, ui::display_bold(13.0)) + 8.0
                    + width(&truncate(&task.detail, 22), ui::display(13.0)) + 10.0 + width("100%", ui::mono(12.0)) + 20.0
            }),
        }
    }
}

fn draw_hands(ctx: &egui::Context, theme: &Theme, state: des_common::ipc::Hands, rect: Rect) -> bool {
    use des_common::ipc::Hands;
    let (text, label, colour) = match state {
        Hands::Off => return false,
        Hands::Watching => ("CAM", "Camera on for hand control. Turn off hand control", GREEN),
        Hands::Following => ("HAND", "Hand control is tracking. Turn off hand control", GREEN),
        Hands::Failed => ("HAND", "Hand control stopped. Retry", ui::CAUTION),
    };
    egui::Area::new(Id::new("status-island-hands"))
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(ctx, |ui| {
            let response = ui.allocate_rect(rect, Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
            let fill = if response.hovered() { theme.tint() } else { ui::GROUND };
            ui.painter().rect(rect, REST_HEIGHT / 2.0, fill, Stroke::new(1.0_f32, colour.gamma_multiply(0.65)), StrokeKind::Inside);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, ui::mono(10.0), colour);
            response.on_hover_text(label).clicked()
        }).inner
}

fn apps_text(count: usize) -> String {
    format!("· {count} {}", if count == 1 { "APP" } else { "APPS" })
}

fn truncate(text: &str, most: usize) -> String {
    if text.chars().count() <= most { text.to_string() } else { format!("{}…", text.chars().take(most - 1).collect::<String>()) }
}

/// Two letters for whoever sent a notification.
/// How wide the chip of waiting notifications is: the newest one's face, and room
/// for "+N" when there are more.
fn waiting_chip(waiting: usize) -> f32 {
    if waiting > 1 { 58.0 } else { 30.0 }
}

struct NoticeText<'a> {
    app: &'a str,
    title: Option<&'a str>,
    body: Option<&'a str>,
}

impl<'a> NoticeText<'a> {
    fn new(notice: &'a notify::Notice, private: bool) -> Self {
        let app = notice.app.trim();
        let title = notice.title.trim();
        Self {
            app: if app.is_empty() { "Notification" } else { app },
            title: (!private && !title.is_empty()).then_some(title),
            body: (!private).then_some(notice.body.as_str()),
        }
    }

    fn heading(&self) -> &str {
        self.title.unwrap_or(self.app)
    }

    fn label(&self) -> String {
        match self.title {
            Some(title) => format!("Notification from {}: {title}", self.app),
            None => format!("Notification from {}", self.app),
        }
    }
}

fn initials(source: &str) -> String {
    let mut letters = source.split_whitespace().filter_map(|word| word.chars().find(|c| c.is_alphanumeric()));
    let first = letters.next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "·".into());
    let second = letters.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    format!("{first}{second}")
}

fn label(mode: Mode, feed: &Feed) -> String {
    match mode {
        Mode::Resting => format!("{} has the keyboard", feed.holder.to_lowercase()),
        Mode::Waiting if feed.waiting == 1 => "1 notification waiting. Open it".to_string(),
        Mode::Waiting => format!("{} notifications waiting. Open them", feed.waiting),
        Mode::Music | Mode::MusicOpen => feed.song.as_ref().map_or_else(String::new, |song| format!("{}, {}. Open the player", song.title, song.artists)),
        Mode::Arriving | Mode::NoteOpen => feed.note(mode).map_or_else(String::new, |notice| NoticeText::new(notice, feed.private).label()),
        Mode::Recording => "Recording the screen. Open".into(),
        Mode::RecordingOpen => "Recording the screen".into(),
        Mode::Level => "Level".into(),
        Mode::Blip => feed.blip.as_ref().map_or_else(String::new, |blip| format!("{}: {}", blip.title, blip.detail)),
        Mode::Task => feed.task.as_ref().map_or_else(String::new, |task| format!("{}: {}", task.title, task.detail)),
    }
}

fn draw_chip(ctx: &egui::Context, theme: &Theme, activity: Card, rect: Rect, recording: Option<Duration>) -> bool {
    egui::Area::new(Id::new(("status-island-chip", matches!(activity, Card::Recording))))
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(ctx, |ui| {
            let response = ui.allocate_rect(rect, Sense::click());
            let (label, colour) = match activity {
                Card::Recording => ("Open recording controls", RED),
                Card::Music => ("Open music controls", theme.main),
                Card::Notice(_) => return false,
            };
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
            let fill = if response.hovered() { ui::PANEL } else { Color32::from_rgba_unmultiplied(10, 14, 18, 247) };
            ui.painter().rect(rect, REST_HEIGHT / 2.0, fill, Stroke::new(1.0_f32, colour.gamma_multiply(0.55)), StrokeKind::Inside);
            if let Card::Recording = activity {
                let centre = rect.center();
                if rect.width() >= RECORDING_CHIP_WIDTH && let Some(length) = recording {
                    let at = pos2(rect.left() + 16.0, centre.y);
                    ui.painter().circle_filled(at, 4.0, RED);
                    let elapsed = length.as_secs();
                    let words = format!("REC {:02}:{:02}", elapsed / 60, elapsed % 60);
                    put(ui, pos2(at.x + 10.0, at.y), &words, ui::mono(12.0), ui::TEXT);
                } else {
                    ui.painter().text(centre, Align2::CENTER_CENTER, "REC", ui::mono(12.0), RED);
                }
            } else {
                let icon = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
                ui::paint_icon(ui.painter(), icon, ui::Icon::Music, colour, false);
            }
            response.on_hover_text(label).clicked()
        }).inner
}

/// Text at a point, left aligned and vertically centred; returns its width.
fn put(ui: &Ui, at: Pos2, text: &str, font: egui::FontId, color: Color32) -> f32 {
    let galley = ui::galley(ui, text, font, color, 0.0);
    let width = galley.size().x;
    ui.painter().galley(pos2(at.x, at.y - galley.size().y / 2.0), galley, color);
    width
}

/// A round, clickable spot; returns whether it was clicked.
fn round_button(ui: &mut Ui, centre: Pos2, size: f32, fill: Color32, name: &str) -> (bool, Rect) {
    let rect = Rect::from_center_size(centre, Vec2::splat(size));
    let response = ui.interact(rect, ui.id().with(("island-button", name)), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
    let fill = if response.hovered() && fill == Color32::TRANSPARENT { ui::LINE } else { fill };
    ui.painter().circle_filled(centre, size / 2.0, fill);
    (response.clicked(), rect)
}

fn play_shape(painter: &egui::Painter, centre: Pos2, playing: bool, color: Color32) {
    if playing {
        for dx in [-3.5, 3.5] {
            painter.rect_filled(Rect::from_center_size(centre + vec2(dx, 0.0), vec2(4.0, 13.0)), 1.0, color);
        }
    } else {
        painter.add(egui::Shape::convex_polygon(vec![centre + vec2(-4.0, -7.0), centre + vec2(7.0, 0.0), centre + vec2(-4.0, 7.0)], color, Stroke::NONE));
    }
}

fn skip_shape(painter: &egui::Painter, centre: Pos2, forward: bool, color: Color32) {
    let sign = if forward { 1.0 } else { -1.0 };
    painter.add(egui::Shape::convex_polygon(vec![centre + vec2(-5.0 * sign, -6.0), centre + vec2(4.0 * sign, 0.0), centre + vec2(-5.0 * sign, 6.0)], color, Stroke::NONE));
    painter.rect_filled(Rect::from_center_size(centre + vec2(5.5 * sign, 0.0), vec2(2.0, 12.0)), 0.5, color);
}

fn cover(ui: &Ui, rect: Rect, song: &Song, accent: Color32, radius: f32) {
    match &song.cover {
        Some(texture) => {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            egui::Image::new(texture).uv(uv).corner_radius(radius).paint_at(ui, rect);
        }
        None => {
            ui.painter().rect_filled(rect, radius, ui::LINE_STRONG);
            ui.painter().circle_filled(rect.center(), rect.width() * 0.18, accent);
        }
    }
}

/// An event's colour: red when it warns, green while charging, else the accent.
fn blip_colour(blip: &Blip, accent: Color32) -> Color32 {
    match blip.icon {
        _ if blip.warn => RED,
        BlipIcon::Battery { charging: true } => GREEN,
        _ => accent,
    }
}

/// A small battery, filled to `level`, with a bolt while charging.
fn battery_shape(painter: &egui::Painter, centre: Pos2, level: u8, charging: bool, colour: Color32) {
    let body = Rect::from_center_size(centre - vec2(1.0, 0.0), vec2(20.0, 11.0));
    painter.rect(body, 3.0, Color32::TRANSPARENT, Stroke::new(1.2_f32, ui::SECONDARY), StrokeKind::Inside);
    painter.rect_filled(Rect::from_center_size(pos2(body.right() + 1.5, centre.y), vec2(2.0, 4.0)), 1.0, ui::SECONDARY);
    let inner = body.shrink(2.0);
    painter.rect_filled(Rect::from_min_size(inner.min, vec2(inner.width() * level.min(100) as f32 / 100.0, inner.height())), 1.5, colour);
    if charging {
        let c = body.center();
        painter.add(egui::Shape::convex_polygon(vec![c + vec2(1.0, -5.5), c + vec2(-3.0, 0.8), c + vec2(0.0, 0.8)], ui::TEXT, Stroke::NONE));
        painter.add(egui::Shape::convex_polygon(vec![c + vec2(0.0, -0.8), c + vec2(3.0, -0.8), c + vec2(-1.0, 5.5)], ui::TEXT, Stroke::NONE));
    }
}

fn clock(ms: u32) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The content of each mode inside `rect`.
fn draw(ui: &mut Ui, theme: &Theme, mode: Mode, rect: Rect, feed: &Feed) -> Deed {
    let accent = theme.main;
    let middle = rect.center().y;
    let mut deed = Deed::Nothing;
    match mode {
        Mode::Resting | Mode::Waiting => {
            let mut x = rect.left() + 20.0;
            ui::paint_icon(ui.painter(), Rect::from_center_size(pos2(x + 8.0, middle), Vec2::splat(16.0)), ui::Icon::Keyboard, ui::SECONDARY, false);
            x += 24.0;
            x += put(ui, pos2(x, middle), &feed.holder, ui::display_bold(12.0), ui::TEXT) + 8.0;
            if let Some(count) = feed.apps {
                x += put(ui, pos2(x, middle), &apps_text(count), ui::mono(11.0), ui::SECONDARY) + 8.0;
            }
            if mode == Mode::Waiting {
                ui.painter().line_segment([pos2(x, middle - 9.0), pos2(x, middle + 9.0)], Stroke::new(1.0_f32, ui::LINE));
                let chip = Rect::from_min_size(pos2(x + 8.0, middle - 15.0), vec2(waiting_chip(feed.waiting), 30.0));
                let tint = accent.gamma_multiply(0.18);
                ui.painter().rect_filled(chip, 15.0, tint);
                let face = Rect::from_center_size(pos2(chip.left() + 15.0, middle), Vec2::splat(22.0));
                ui.painter().circle_filled(face.center(), 11.0, accent);
                let who = feed.newest.as_ref().map(|notice| initials(NoticeText::new(notice, feed.private).heading())).unwrap_or_default();
                ui.painter().text(face.center(), Align2::CENTER_CENTER, who, ui::mono(10.0), ui::GROUND);
                // The newest one's face, and how many more there are, if any.
                if feed.waiting > 1 {
                    put(ui, pos2(chip.left() + 31.0, middle), &format!("+{}", feed.waiting - 1), ui::mono(11.0), accent);
                }
            }
        }
        Mode::Music => {
            let Some(song) = &feed.song else { return deed };
            if rect.width() < 90.0 {
                let icon = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
                ui::paint_icon(ui.painter(), icon, ui::Icon::Music, accent, false);
                return deed;
            }
            let art = Rect::from_center_size(pos2(rect.left() + 22.0, middle), Vec2::splat(30.0));
            cover(ui, art, song, accent, 15.0);
            let mut x = art.right() + 10.0;
            x += put(ui, pos2(x, middle), &truncate(&song.title, 28), ui::display_bold(13.0), ui::TEXT) + 6.0;
            put(ui, pos2(x, middle), &format!("· {}", truncate(&song.artists, 22)), ui::display(13.0), ui::SECONDARY);
            // The level: four bars that move while it plays.
            let time = ui.input(|input| input.time) as f32;
            for (i, phase) in [0.0_f32, 1.7, 3.1, 4.6].into_iter().enumerate().filter(|_| rect.width() >= 180.0) {
                let lift = if song.playing && !song.stale { 0.5 + 0.5 * (time * 7.0 + phase).sin() } else { 0.25 };
                let height = 4.0 + 10.0 * lift;
                let bar = Rect::from_min_size(pos2(rect.right() - 38.0 + i as f32 * 6.0, middle + 7.0 - height), vec2(3.0, height));
                ui.painter().rect_filled(bar, 1.5, accent);
            }
            if song.duration_ms > 0 {
                let line = Rect::from_min_max(pos2(rect.left() + 22.0, rect.bottom() - 2.0), pos2(rect.right() - 22.0, rect.bottom() - 1.0));
                ui.painter().rect_filled(line, 0.0, ui::LINE);
                let done = song.position_ms as f32 / song.duration_ms as f32;
                ui.painter().rect_filled(Rect::from_min_size(line.min, vec2(line.width() * done.clamp(0.0, 1.0), line.height())), 0.0, accent);
            }
        }
        Mode::MusicOpen => {
            let Some(song) = &feed.song else { return deed };
            let padding = (rect.width() / 8.0).min(16.0);
            let right = rect.right() - padding;
            let mut left = rect.left() + padding;
            if rect.width() >= 320.0 {
                let art = Rect::from_min_size(rect.min + vec2(16.0, 16.0), Vec2::splat(rect.height() - 32.0));
                cover(ui, art, song, accent, 18.0);
                left = art.right() + padding;
            }
            put(ui, pos2(left, rect.top() + 26.0), &truncate(&song.title, 26), ui::display_bold(16.0), ui::TEXT);
            put(ui, pos2(left, rect.top() + 46.0), &truncate(&song.artists, 30), ui::display(13.0), ui::SECONDARY);
            if song.stale {
                put(ui, pos2(left, rect.top() + 8.0), "NOT UPDATING", ui::mono(9.0), RED);
            }
            let bar = Rect::from_min_max(pos2(left, rect.top() + 72.0), pos2(right, rect.top() + 76.0));
            ui.painter().rect_filled(bar, 2.0, ui::LINE);
            if song.duration_ms > 0 {
                let done = (song.position_ms as f32 / song.duration_ms as f32).clamp(0.0, 1.0);
                ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * done, bar.height())), 2.0, accent);
                put(ui, pos2(left, bar.bottom() + 10.0), &clock(song.position_ms), ui::mono(11.0), ui::SECONDARY);
                let left_ms = song.duration_ms.saturating_sub(song.position_ms);
                let rest = format!("-{}", clock(left_ms));
                let galley = ui::galley(ui, &rest, ui::mono(11.0), ui::SECONDARY, 0.0);
                ui.painter().galley(pos2(right - galley.size().x, bar.bottom() + 10.0 - galley.size().y / 2.0), galley, ui::SECONDARY);
            }
            let row = rect.bottom() - 30.0;
            let centre = (left + right) / 2.0;
            let (toggle, r) = round_button(ui, pos2(centre, row), 38.0, accent, if song.playing { "Pause" } else { "Play" });
            play_shape(ui.painter(), r.center(), song.playing, ui::GROUND);
            let mut prev = false;
            let mut next = false;
            if right - left >= 120.0 {
                let spacing = ((right - left) / 2.0 - 16.0).min(52.0);
                let (clicked, r) = round_button(ui, pos2(centre - spacing, row), 32.0, Color32::TRANSPARENT, "Previous");
                prev = clicked;
                skip_shape(ui.painter(), r.center(), false, ui::TEXT);
                let (clicked, r) = round_button(ui, pos2(centre + spacing, row), 32.0, Color32::TRANSPARENT, "Next");
                next = clicked;
                skip_shape(ui.painter(), r.center(), true, ui::TEXT);
            }
            let (open, r) = round_button(ui, pos2(right - 12.0, rect.top() + 26.0), 26.0, Color32::TRANSPARENT, "Open Music");
            ui::paint_icon(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(14.0)), ui::Icon::Music, ui::SECONDARY, false);
            deed = if prev { Deed::Music("prev") } else if toggle { Deed::Music("toggle") } else if next { Deed::Music("next") } else if open { Deed::OpenMusic } else { deed };
        }
        Mode::Arriving => {
            let Some((notice, through)) = &feed.arriving else { return deed };
            let text = NoticeText::new(notice, feed.private);
            let face = Rect::from_center_size(pos2(rect.left() + 26.0, middle), Vec2::splat(36.0));
            ui.painter().circle_filled(face.center(), 18.0, accent.gamma_multiply(0.18));
            ui.painter().text(face.center(), Align2::CENTER_CENTER, initials(text.heading()), ui::display_bold(13.0), accent);
            let left = face.right() + 10.0;
            let title = text.heading().replace('\n', " ");
            let body = text.body.map(|body| notify::plain(body).replace('\n', " ")).unwrap_or_default();
            // One line, centred, when there is nothing more to say.
            let head = if body.trim().is_empty() { middle } else { middle - 9.0 };
            let mut x = left + put(ui, pos2(left, head), &truncate(&title, 30), ui::display_bold(13.0), ui::TEXT);
            if text.title.is_some() {
                x += 6.0;
                put(ui, pos2(x, head), &format!("· {}", truncate(text.app, 18)), ui::display(13.0), ui::SECONDARY);
            }
            if !body.trim().is_empty() {
                put(ui, pos2(left, middle + 9.0), &truncate(&body, 46), ui::display(12.0), ui::SECONDARY);
            }
            // Its time running out, along the bottom edge.
            let line = Rect::from_min_max(pos2(rect.left() + 26.0, rect.bottom() - 2.0), pos2(rect.right() - 26.0, rect.bottom() - 1.0));
            ui.painter().rect_filled(Rect::from_min_size(line.min, vec2(line.width() * (1.0 - through.clamp(0.0, 1.0)), 1.0)), 0.0, accent.gamma_multiply(0.6));
        }
        Mode::NoteOpen => {
            let Some(notice) = feed.note(mode) else { return deed };
            let text = NoticeText::new(notice, feed.private);
            let face = Rect::from_center_size(pos2(rect.left() + 34.0, rect.top() + 32.0), Vec2::splat(32.0));
            ui.painter().circle_filled(face.center(), 16.0, accent.gamma_multiply(0.18));
            ui.painter().text(face.center(), Align2::CENTER_CENTER, initials(text.heading()), ui::display_bold(12.0), accent);
            let left = face.right() + 10.0;
            put(ui, pos2(left, rect.top() + 25.0), &truncate(text.heading(), 30), ui::display_bold(14.0), ui::TEXT);
            if !feed.private {
                put(ui, pos2(left, rect.top() + 42.0), &format!("{} · {}", text.app.to_uppercase(), notice.clock), ui::mono(11.0), ui::SECONDARY);
            }
            if feed.waiting > 1 {
                let count = format!("{} WAITING", feed.waiting);
                let galley = ui::galley(ui, &count, ui::mono(11.0), ui::SECONDARY, 0.0);
                ui.painter().galley(pos2(rect.right() - 18.0 - galley.size().x, rect.top() + 25.0 - galley.size().y / 2.0), galley, ui::SECONDARY);
            }
            let (body, colour) = text.body.map_or_else(
                || ("Hidden in the island. Open to read it.".into(), ui::SECONDARY),
                |body| (notify::plain(body), ui::TEXT),
            );
            let body = ui.painter().layout(body, ui::display(13.0), colour, (rect.width() - 36.0).max(0.0));
            let clip = Rect::from_min_max(pos2(rect.left() + 18.0, rect.top() + 58.0), pos2(rect.right() - 18.0, rect.bottom() - 48.0));
            ui.painter().with_clip_rect(clip).galley(clip.min, body, colour);
            // Its own actions, then what is always possible.
            let mut actions: Vec<(String, String)> = if feed.private {
                Vec::new()
            } else {
                notice.actions.iter().filter(|(key, _)| key != "default").take(2).cloned().collect()
            };
            let has_reply = actions.iter().any(|(key, _)| key == "inline-reply");
            if !has_reply && actions.len() < 2 { actions.push(("@read".into(), "Mark read".into())); }
            actions.push(("@open".into(), "Open".into()));
            let row = Rect::from_min_max(pos2(rect.left() + 18.0, rect.bottom() - 44.0), pos2(rect.right() - 18.0, rect.bottom() - 12.0));
            let each = (row.width() - 8.0 * (actions.len() as f32 - 1.0)) / actions.len() as f32;
            for (i, (key, words)) in actions.iter().enumerate() {
                let button = Rect::from_min_size(pos2(row.left() + i as f32 * (each + 8.0), row.top()), vec2(each, row.height()));
                let response = ui.interact(button, ui.id().with(("island-action", key.as_str())), Sense::click());
                response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, words.as_str()));
                let first = i == 0;
                if first {
                    ui.painter().rect_filled(button, 16.0, if response.hovered() { accent.gamma_multiply(0.85) } else { accent });
                } else {
                    ui.painter().rect(button, 16.0, if response.hovered() { ui::LINE } else { Color32::TRANSPARENT }, Stroke::new(1.0_f32, ui::LINE_STRONG), StrokeKind::Inside);
                }
                ui.painter().text(button.center(), Align2::CENTER_CENTER, truncate(words, 14), ui::display_bold(12.0), if first { ui::GROUND } else { ui::TEXT });
                if response.clicked() {
                    deed = match key.as_str() {
                        "@read" => Deed::Note(notice.id, NoteDeed::Read),
                        "@open" => Deed::OpenNotes,
                        "inline-reply" => Deed::Note(notice.id, NoteDeed::Reply),
                        key => Deed::Note(notice.id, NoteDeed::Act(key.to_string())),
                    };
                }
            }
        }
        Mode::Recording => {
            let Some(length) = feed.recording else { return deed };
            let dot = pos2(rect.left() + 22.0, middle);
            ui.painter().circle_filled(dot, 7.0, RED.gamma_multiply(0.18));
            ui.painter().circle_filled(dot, 4.0, RED);
            let mut x = dot.x + 14.0;
            x += put(ui, pos2(x, middle), "REC", ui::mono(12.0), ui::TEXT) + 8.0;
            let seconds = length.as_secs();
            put(ui, pos2(x, middle), &format!("{:02}:{:02}", seconds / 60, seconds % 60), ui::mono(13.0), ui::TEXT);
        }
        Mode::RecordingOpen => {
            let Some(length) = feed.recording else { return deed };
            let dot = pos2(rect.left() + 26.0, rect.top() + 30.0);
            ui.painter().circle_filled(dot, 8.0, RED.gamma_multiply(0.18));
            ui.painter().circle_filled(dot, 4.5, RED);
            put(ui, pos2(dot.x + 16.0, dot.y), "Recording the screen", ui::display_bold(14.0), ui::TEXT);
            let seconds = length.as_secs();
            let time = format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
            let galley = ui::galley(ui, &time, ui::mono(13.0), ui::SECONDARY, 0.0);
            ui.painter().galley(pos2(rect.right() - 20.0 - galley.size().x, dot.y - galley.size().y / 2.0), galley, ui::SECONDARY);
            let inset = (rect.width() / 8.0).min(18.0);
            let button = Rect::from_min_max(pos2(rect.left() + inset, rect.bottom() - 50.0), pos2(rect.right() - inset, rect.bottom() - 16.0));
            let response = ui.interact(button, ui.id().with("island-stop-recording"), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Stop recording"));
            ui.painter().rect_filled(button, 17.0, if response.hovered() { RED.gamma_multiply(0.85) } else { RED });
            if button.width() >= 120.0 {
                let square = Rect::from_center_size(pos2(button.center().x - 52.0, button.center().y), Vec2::splat(10.0));
                ui.painter().rect_filled(square, 2.0, ui::GROUND);
                ui.painter().text(pos2(square.right() + 10.0, button.center().y), Align2::LEFT_CENTER, "Stop recording", ui::display_bold(13.0), ui::GROUND);
            } else {
                ui.painter().text(button.center(), Align2::CENTER_CENTER, "Stop", ui::display_bold(13.0), ui::GROUND);
            }
            if response.clicked() { deed = Deed::StopRecording; }
        }
        Mode::Blip => {
            let Some(blip) = &feed.blip else { return deed };
            let colour = blip_colour(blip, accent);
            let icon_at = pos2(rect.left() + 30.0, middle);
            match blip.icon {
                BlipIcon::Battery { charging } => battery_shape(ui.painter(), icon_at, blip.level.unwrap_or(0), charging, colour),
                BlipIcon::Bluetooth => ui::paint_icon(ui.painter(), Rect::from_center_size(icon_at, Vec2::splat(18.0)), ui::Icon::Bluetooth, colour, false),
                BlipIcon::Moon => ui::paint_icon(ui.painter(), Rect::from_center_size(icon_at, Vec2::splat(18.0)), ui::Icon::Moon, colour, false),
            }
            let mut x = rect.left() + 52.0;
            x += put(ui, pos2(x, middle), &truncate(&blip.title, 26), ui::display_bold(13.0), ui::TEXT) + 8.0;
            put(ui, pos2(x, middle), &blip.detail, ui::mono(12.0), if blip.warn { RED } else { ui::SECONDARY });
            if let Some(level) = blip.level {
                let track = Rect::from_min_max(pos2(rect.right() - 20.0 - 44.0, middle - 2.5), pos2(rect.right() - 20.0, middle + 2.5));
                ui.painter().rect_filled(track, 2.5, ui::LINE);
                ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * level.min(100) as f32 / 100.0, track.height())), 2.5, colour);
            }
        }
        Mode::Task => {
            let Some(task) = &feed.task else { return deed };
            ui::paint_icon(ui.painter(), Rect::from_center_size(pos2(rect.left() + 28.0, middle), Vec2::splat(16.0)), ui::Icon::Download, accent, false);
            let mut x = rect.left() + 48.0;
            x += put(ui, pos2(x, middle), &task.title, ui::display_bold(13.0), ui::TEXT) + 8.0;
            put(ui, pos2(x, middle), &truncate(&task.detail, 22), ui::display(13.0), ui::SECONDARY);
            if let Some(progress) = task.progress {
                let words = format!("{}%", (progress * 100.0).round() as u32);
                let galley = ui::galley(ui, &words, ui::mono(12.0), ui::TEXT, 0.0);
                ui.painter().galley(pos2(rect.right() - 20.0 - galley.size().x, middle - galley.size().y / 2.0), galley, ui::TEXT);
                let line = Rect::from_min_max(pos2(rect.left() + 22.0, rect.bottom() - 2.0), pos2(rect.right() - 22.0, rect.bottom() - 1.0));
                ui.painter().rect_filled(line, 0.0, ui::LINE);
                ui.painter().rect_filled(Rect::from_min_size(line.min, vec2(line.width() * progress.clamp(0.0, 1.0), line.height())), 0.0, accent);
            }
        }
        Mode::Level => {
            let Some((kind, level)) = feed.level else { return deed };
            let icon = match kind { osd::Kind::Volume if level == 0 => ui::Icon::Muted, osd::Kind::Volume => ui::Icon::Volume, osd::Kind::Brightness => ui::Icon::Brightness };
            ui::paint_icon(ui.painter(), Rect::from_center_size(pos2(rect.left() + 28.0, middle), Vec2::splat(20.0)), icon, ui::TEXT, false);
            let track = Rect::from_min_max(pos2(rect.left() + 50.0, middle - 3.0), pos2(rect.right() - 64.0, middle + 3.0));
            ui.painter().rect_filled(track, 3.0, ui::LINE);
            ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * level as f32 / 100.0, track.height())), 3.0, accent);
            let words = format!("{level}%");
            let galley = ui::galley(ui, &words, ui::mono(12.0), ui::TEXT, 0.0);
            ui.painter().galley(pos2(rect.right() - 18.0 - galley.size().x, middle - galley.size().y / 2.0), galley, ui::TEXT);
        }
    }
    deed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_feed() -> Feed {
        Feed {
            holder: "TERMINAL".into(),
            apps: Some(1),
            song: None,
            recording: None,
            hands: des_common::ipc::Hands::Off,
            level: None,
            arriving: None,
            waiting: 0,
            newest: None,
            selected_notice: None,
            private: false,
            blip: None,
            task: None,
            watching: (false, false),
        }
    }

    fn example_song() -> Song {
        Song {
            title: "Example Song".into(),
            artists: "Example Artist".into(),
            cover: None,
            position_ms: 5_000,
            duration_ms: 180_000,
            playing: true,
            stale: false,
        }
    }

    fn frame(
        island: &mut Island,
        ctx: &egui::Context,
        feed: &Feed,
        width: f32,
        events: Vec<egui::Event>,
    ) -> (Rect, Deed, egui::FullOutput) {
        frame_at(island, ctx, feed, width, events, None)
    }

    fn frame_at(
        island: &mut Island,
        ctx: &egui::Context,
        feed: &Feed,
        width: f32,
        events: Vec<egui::Event>,
        time: Option<f64>,
    ) -> (Rect, Deed, egui::FullOutput) {
        let room = Rect::from_min_size(pos2(20.0, 270.0), vec2(width, REST_HEIGHT));
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(width + 40.0, 340.0));
        let mut drawn = None;
        let output = ctx.run(egui::RawInput { screen_rect: Some(screen), events, time, ..Default::default() }, |ctx| {
            drawn = Some(island.show(ctx, &Theme::load("signal"), room, feed, false));
        });
        let (rect, deed) = drawn.unwrap();
        (rect, deed, output)
    }

    fn pointer_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn painted_text(output: &egui::FullOutput) -> impl Iterator<Item = (&str, Pos2)> {
        output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text(), text.pos + text.galley.size() / 2.0)),
            _ => None,
        })
    }

    fn facts(arriving: bool, level: bool, recording: bool, music: bool, waiting: bool) -> Facts {
        Facts { arriving, level, recording, music, waiting, ..Default::default() }
    }

    #[test]
    fn an_event_comes_after_a_level_and_a_download_after_a_recording() {
        let event = Facts { blip: true, music: true, ..Default::default() };
        assert_eq!(mode(event, None), Mode::Blip);
        assert_eq!(mode(Facts { level: true, ..event }, None), Mode::Level);
        let download = Facts { task: true, waiting: true, ..Default::default() };
        assert_eq!(mode(download, None), Mode::Task);
        assert_eq!(mode(Facts { recording: true, ..download }, None), Mode::Recording);
        assert_eq!(mode(Facts { music: true, ..download }, None), Mode::Music);
        assert_eq!(click(Mode::Blip, None), Click::Nothing);
        assert!(Card::for_mode(Mode::Task, None).is_none());
    }

    #[test]
    fn hidden_activity_is_transient_and_does_not_change_its_fact() {
        let facts = Facts { music: true, recording: true, task: true, ..Default::default() };
        let mut island = Island::default();
        island.hide_presented(facts, Some(Mode::Music));
        assert_eq!(island.hidden, Some(HiddenActivity::Music));
        assert_eq!(mode_with_hidden(facts, None, island.hidden), Mode::Recording);
        assert_eq!(secondary(Facts { music: false, ..facts }, Mode::RecordingOpen, 500.0), None);
        assert!(facts.music && facts.task);
        island.hidden = None;
        island.hide_presented(Facts::default(), Some(Mode::Resting));
        assert_eq!(island.hidden, None);
        island.hide_presented(facts, Some(Mode::Task));
        assert_eq!(mode_with_hidden(facts, None, island.hidden), Mode::Music);
        assert!(facts.task);
    }

    #[test]
    fn vertical_scroll_hides_once_per_burst_and_up_restores() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx, None, None);
        let mut island = Island::default();
        let mut feed = example_feed();
        feed.song = Some(example_song());
        island.open_now(Card::Music, true);
        let wheel = |y| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, y),
            modifiers: egui::Modifiers::NONE,
        };
        let horizontal = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(-60.0, 0.0),
            modifiers: egui::Modifiers::NONE,
        };
        let (rect, _, _) = frame(&mut island, &ctx, &feed, 500.0, vec![]);
        assert_eq!(island.open, Some(Card::Music));
        let pointer = pos2(rect.center().x, rect.center().y);
        frame(&mut island, &ctx, &feed, 500.0, vec![egui::Event::PointerMoved(pointer), horizontal]);
        assert_eq!(island.hidden, None, "horizontal-only scrolling is ignored");
        frame(&mut island, &ctx, &feed, 500.0, vec![wheel(-6.0)]);
        for _ in 0..6 { frame(&mut island, &ctx, &feed, 500.0, vec![wheel(-6.0)]); }
        assert_eq!(island.hidden, None);
        frame(&mut island, &ctx, &feed, 500.0, vec![wheel(-6.0)]);
        assert_eq!(island.hidden, Some(HiddenActivity::Music));
        assert!(island.open.is_none());
        assert_eq!(island.mode, Some(Mode::Resting));
        // A second delta in the same burst cannot hide a back-to-back task.
        feed.task = Some(Task { title: "Download".into(), detail: String::new(), progress: None });
        let rest_pointer = island.last_rect.unwrap().center();
        frame(&mut island, &ctx, &feed, 500.0, vec![egui::Event::PointerMoved(rest_pointer), wheel(-6.0)]);
        assert_eq!(island.hidden, Some(HiddenActivity::Music));
        frame(&mut island, &ctx, &feed, 500.0, vec![]);
        for _ in 0..8 { frame(&mut island, &ctx, &feed, 500.0, vec![wheel(6.0)]); }
        assert_eq!(island.hidden, None);
        assert_eq!(island.mode, Some(Mode::Music));
        feed.song = None;
        frame(&mut island, &ctx, &feed, 500.0, vec![]);
        assert_eq!(island.hidden, None, "suppression clears when music ends");
    }

    #[test]
    fn slow_inward_swipe_cancels_hold_and_does_not_click() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx, None, None);
        let mut island = Island::default();
        let mut feed = example_feed();
        feed.song = Some(example_song());
        let (rect, _, _) = frame_at(&mut island, &ctx, &feed, 500.0, vec![], Some(0.0));
        let start = pos2(rect.left() + 8.0, rect.center().y);
        frame_at(&mut island, &ctx, &feed, 500.0, vec![egui::Event::PointerMoved(start), pointer_button(start, true)], Some(0.1));
        let end = start + vec2(60.0, 0.0);
        frame_at(&mut island, &ctx, &feed, 500.0, vec![egui::Event::PointerMoved(end)], Some(0.7));
        let (_, deed, _) = frame_at(&mut island, &ctx, &feed, 500.0, vec![pointer_button(end, false)], Some(0.8));
        assert_eq!(island.hidden, Some(HiddenActivity::Music));
        assert!(island.open.is_none());
        assert_eq!(deed, Deed::Nothing);
    }

    #[test]
    fn durations_read_as_words() {
        assert_eq!(duration_words(45), "45 min");
        assert_eq!(duration_words(120), "2 h");
        assert_eq!(duration_words(200), "3 h 20 min");
    }

    #[test]
    fn the_most_important_thing_takes_the_island() {
        assert_eq!(mode(facts(false, false, false, false, false), None), Mode::Resting);
        assert_eq!(mode(facts(true, true, true, true, true), None), Mode::Arriving);
        assert_eq!(mode(facts(false, true, true, true, true), None), Mode::Level);
        assert_eq!(mode(facts(false, false, true, true, true), None), Mode::Music);
        assert_eq!(mode(facts(false, false, true, false, true), None), Mode::Recording);
        assert_eq!(mode(facts(false, false, false, false, true), None), Mode::Waiting);
    }

    #[test]
    fn only_urgent_arrivals_take_over_the_island() {
        assert_eq!(mode(facts(false, false, false, false, true), None), Mode::Waiting);
        assert_eq!(mode(facts(false, false, false, true, true), None), Mode::Music);
        assert_eq!(mode(facts(true, false, false, true, true), None), Mode::Arriving);
    }

    #[test]
    fn feed_uses_urgency_to_choose_the_arriving_state() {
        let make_feed = |urgent| {
            let mut notice = notify::Notice::sample("Mail", "New message", "");
            notice.urgent = urgent;
            Feed {
                holder: "TEST".into(), apps: None, song: None, recording: None, hands: des_common::ipc::Hands::Off, level: None,
                arriving: Some((notice, 0.0)), waiting: 1, newest: None, selected_notice: None, private: false,
                blip: None, task: None, watching: (false, false),
            }
        };
        let mut quiet = make_feed(false);
        assert_eq!(mode(quiet.facts(), None), Mode::Waiting);
        assert!(!quiet.facts().arriving);
        quiet.song = Some(Song { title: "Track".into(), artists: "Artist".into(), cover: None, position_ms: 0, duration_ms: 1000, playing: true, stale: false });
        assert_eq!(mode(quiet.facts(), None), Mode::Music);
        let urgent = make_feed(true);
        assert_eq!(mode(urgent.facts(), None), Mode::Arriving);
        assert!(urgent.facts().arriving);
    }

    #[test]
    fn an_open_card_outlasts_alerts_and_meters() {
        let facts = facts(true, true, true, true, true);
        let notice = notify::Notice::sample("Mail", "One message", "");
        assert_eq!(mode(facts, Some(Card::Music)), Mode::MusicOpen);
        assert_eq!(mode(facts, Some(Card::Recording)), Mode::RecordingOpen);
        assert_eq!(mode(facts, Some(Card::Notice(notice.key()))), Mode::NoteOpen);
        assert_eq!(mode(facts, None), Mode::Arriving);
    }

    #[test]
    fn a_recording_chip_gets_room_even_during_an_urgent_alert() {
        let facts = facts(true, false, true, true, true);
        assert_eq!(secondary(facts, Mode::Arriving, 500.0), Some((Card::Recording, RECORDING_CHIP_WIDTH)));
        assert_eq!(secondary(facts, Mode::MusicOpen, 150.0), Some((Card::Recording, REST_HEIGHT)));
        assert_eq!(secondary(facts, Mode::MusicOpen, 90.0), None);
        assert_eq!(secondary(facts, Mode::RecordingOpen, 500.0), Some((Card::Music, REST_HEIGHT)));
        assert_eq!(secondary(facts, Mode::RecordingOpen, 150.0), None);
    }

    #[test]
    fn hand_control_has_an_action_in_the_island_and_recording_stays_reachable() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx, None, None);
        let mut island = Island::default();
        let mut feed = example_feed();
        feed.hands = des_common::ipc::Hands::Following;
        feed.song = Some(example_song());
        feed.recording = Some(Duration::from_secs(65));
        frame(&mut island, &ctx, &feed, 500.0, vec![]);
        let (main, _, output) = frame(&mut island, &ctx, &feed, 500.0, vec![]);
        let hand = painted_text(&output).find(|(text, _)| *text == "HAND").unwrap().1;
        assert!(hand.x < main.left());
        assert!(painted_text(&output).any(|(text, at)| text == "REC 01:05" && at.x > main.right()));
        frame(&mut island, &ctx, &feed, 500.0, vec![egui::Event::PointerMoved(hand)]);
        frame(&mut island, &ctx, &feed, 500.0, vec![pointer_button(hand, true)]);
        let (_, action, _) = frame(&mut island, &ctx, &feed, 500.0, vec![pointer_button(hand, false)]);
        assert_eq!(action, Deed::ToggleHands);
        frame(&mut island, &ctx, &feed, 80.0, vec![]);
        assert_eq!(island.mode, Some(Mode::Recording));
    }

    #[test]
    fn an_urgent_notice_leaves_the_music_card_in_place_and_recording_can_be_selected() {
        for (width, chip_width, chip_text) in [
            (620.0, RECORDING_CHIP_WIDTH, "REC 01:05"),
            (180.0, REST_HEIGHT, "REC"),
        ] {
            let ctx = egui::Context::default();
            ui::install_fonts(&ctx, None, None);
            let mut island = Island { open: Some(Card::Music), ..Default::default() };
            let mut feed = example_feed();
            feed.song = Some(example_song());
            feed.recording = Some(Duration::from_secs(65));
            feed.private = true;
            frame(&mut island, &ctx, &feed, width, vec![]);
            let (before, _, _) = frame(&mut island, &ctx, &feed, width, vec![]);
            let mut urgent = notify::Notice::sample("Mail", "Private title", "Private message");
            urgent.urgent = true;
            feed.arriving = Some((urgent, 0.0));
            let (during, _, output) = frame(&mut island, &ctx, &feed, width, vec![]);
            assert_eq!(before, during);
            assert_eq!(island.open, Some(Card::Music));
            assert!(painted_text(&output).any(|(text, _)| text == chip_text));
            assert!(!painted_text(&output).any(|(text, _)| text.contains("Private")));
            let chip = pos2(during.right() + CHIP_GAP + chip_width / 2.0, during.bottom() - REST_HEIGHT / 2.0);
            frame(&mut island, &ctx, &feed, width, vec![egui::Event::PointerMoved(chip)]);
            let (_, deed, _) = frame(&mut island, &ctx, &feed, width, vec![pointer_button(chip, true)]);
            assert_eq!(deed, Deed::Nothing);
            assert_eq!(island.open, Some(Card::Music));
            let (_, deed, _) = frame(&mut island, &ctx, &feed, width, vec![pointer_button(chip, false)]);
            assert_eq!(deed, Deed::Nothing);
            assert_eq!(island.open, Some(Card::Recording));

            let (recording, _, _) = frame(&mut island, &ctx, &feed, width, vec![]);
            let stop = pos2(recording.center().x, recording.bottom() - 33.0);
            frame(&mut island, &ctx, &feed, width, vec![egui::Event::PointerMoved(stop)]);
            let (_, deed, _) = frame(&mut island, &ctx, &feed, width, vec![pointer_button(stop, true)]);
            assert_eq!(deed, Deed::Nothing);
            let (_, deed, _) = frame(&mut island, &ctx, &feed, width, vec![pointer_button(stop, false)]);
            assert_eq!(deed, Deed::StopRecording);
            feed.recording = None;
            frame(&mut island, &ctx, &feed, width, vec![]);
            assert!(island.open.is_none());
            assert_eq!(island.mode, Some(Mode::Arriving));
        }
    }

    #[test]
    fn private_notification_text_stays_out_of_paint_and_accessibility() {
        for mode in [Mode::Waiting, Mode::Arriving, Mode::NoteOpen] {
            let ctx = egui::Context::default();
            ui::install_fonts(&ctx, None, None);
            ctx.enable_accesskit();
            let mut notice = notify::Notice::sample("Fixture Mail", "Private Title", "Sensitive body");
            notice.actions.push(("reply".into(), "Reply to Private Person".into()));
            let mut feed = example_feed();
            feed.private = true;
            feed.waiting = 1;
            feed.newest = Some(notice.clone());
            let mut island = Island::default();
            match mode {
                Mode::Arriving => {
                    notice.urgent = true;
                    feed.arriving = Some((notice.clone(), 0.0));
                }
                Mode::NoteOpen => {
                    island.open_now(Card::Notice(notice.key()), false);
                    feed.selected_notice = Some(notice.clone());
                }
                _ => {}
            }
            let (_, _, first) = frame(&mut island, &ctx, &feed, 600.0, vec![]);
            let (_, _, second) = frame(&mut island, &ctx, &feed, 600.0, vec![]);
            assert_eq!(island.mode, Some(mode));
            let text: Vec<_> = painted_text(&second).map(|(text, _)| text).collect();
            assert!(text.contains(&"FM"), "{text:?}");
            if mode != Mode::Waiting {
                assert!(text.contains(&"Fixture Mail"), "{text:?}");
            }
            assert!(text.iter().all(|text| !text.contains("Private") && !text.contains("Sensitive") && *text != "PT"), "{text:?}");
            let updates = [first.platform_output.accesskit_update, second.platform_output.accesskit_update];
            let labels: Vec<_> = updates.iter().flatten().flat_map(|update| &update.nodes)
                .filter_map(|(_, node)| node.label().map(str::to_owned)).collect();
            assert!(!labels.is_empty(), "{mode:?}");
            assert!(labels.iter().all(|label| !label.contains("Private") && !label.contains("Sensitive")), "{labels:?}");
        }
    }

    #[test]
    fn mark_read_targets_the_open_notice_even_after_an_urgent_notice_arrives() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx, None, None);
        let mut center = notify::Center::new(ctx.clone(), false, false);
        center.post("First notice", "Contents", false);
        let first = center.island(ARRIVING_FOR, None).2.unwrap();
        let mut island = Island { open: Some(Card::Notice(first.key())), ..Default::default() };
        center.post("Urgent notice", "Urgent details", true);
        let (arriving, waiting, newest) = center.island(ARRIVING_FOR, island.selected_notice());
        let mut feed = example_feed();
        feed.arriving = arriving;
        feed.waiting = waiting;
        feed.newest = newest;
        feed.selected_notice = center.island_notice(first.key());
        frame(&mut island, &ctx, &feed, 600.0, vec![]);
        let (_, _, output) = frame(&mut island, &ctx, &feed, 600.0, vec![]);
        assert!(painted_text(&output).any(|(text, _)| text == "First notice"));
        let button = painted_text(&output).find(|(text, _)| *text == "Mark read").unwrap().1;
        frame(&mut island, &ctx, &feed, 600.0, vec![egui::Event::PointerMoved(button)]);
        frame(&mut island, &ctx, &feed, 600.0, vec![pointer_button(button, true)]);
        let (_, deed, _) = frame(&mut island, &ctx, &feed, 600.0, vec![pointer_button(button, false)]);
        assert_eq!(deed, Deed::Note(first.id, NoteDeed::Read));
        if let Deed::Note(id, NoteDeed::Read) = deed {
            center.island_mark_read(id);
        }
        assert!(center.island_notice(first.key()).is_none());
        assert_eq!(center.island(ARRIVING_FOR, None).0.unwrap().0.title, "Urgent notice");
    }

    #[test]
    fn cards_grow_upward_and_one_line_modes_stay_in_the_strip() {
        assert_eq!(size_of(Mode::Resting, 214.0), vec2(214.0, REST_HEIGHT));
        assert_eq!(size_of(Mode::Music, 300.0).y, REST_HEIGHT);
        assert!(size_of(Mode::Arriving, 360.0).y > REST_HEIGHT);
        assert_eq!(size_of(Mode::MusicOpen, 300.0), MUSIC_CARD);
        assert_eq!(size_of(Mode::NoteOpen, 300.0), NOTE_CARD);
    }

    #[test]
    fn growing_overshoots_a_little_and_settles() {
        let (mut x, mut v) = (214.0_f32, 0.0_f32);
        let mut peak = x;
        for _ in 0..120 {
            (x, v) = spring(x, v, 400.0, 1.0 / 60.0);
            peak = peak.max(x);
        }
        assert!((x - 400.0).abs() < 0.5, "{x}");
        assert!(peak > 400.5, "no overshoot: peak {peak}");
        assert!(peak < 400.0 + 186.0 * 0.05, "overshot too far, to {peak}");
    }

    #[test]
    fn shrinking_never_dips_below_where_it_settles() {
        let (mut x, mut v) = (400.0_f32, 0.0_f32);
        let mut low = x;
        for _ in 0..120 {
            (x, v) = spring(x, v, 214.0, 1.0 / 60.0);
            low = low.min(x);
        }
        assert!((x - 214.0).abs() < 0.5, "{x}");
        assert!(low >= 213.5, "dipped to {low}");
    }

    #[test]
    fn a_click_opens_what_the_island_shows() {
        assert_eq!(click(Mode::Music, None), Click::Do(Deed::OpenMusic));
        assert_eq!(click(Mode::MusicOpen, None), Click::Do(Deed::OpenMusic));
        assert_eq!(click(Mode::Arriving, Some(7)), Click::Do(Deed::Note(7, NoteDeed::Open)));
        assert_eq!(click(Mode::Waiting, None), Click::Do(Deed::OpenNotes));
        assert_eq!(click(Mode::Resting, None), Click::Nothing);
    }

    #[test]
    fn a_stray_click_never_stops_a_recording() {
        assert_eq!(click(Mode::Recording, None), Click::Open);
        assert_eq!(click(Mode::RecordingOpen, None), Click::Close);
        assert_eq!(Card::for_mode(Mode::Recording, None), Some(Card::Recording));
        assert!(Card::for_mode(Mode::Resting, None).is_none());
        assert!(Card::for_mode(Mode::Level, None).is_none());
    }

    #[test]
    fn an_open_island_left_alone_closes() {
        assert!(!collapse_due(Duration::ZERO));
        assert!(!collapse_due(COLLAPSE_AFTER - Duration::from_millis(1)));
        assert!(collapse_due(COLLAPSE_AFTER));
    }

    #[test]
    fn closing_forgets_when_it_was_touched() {
        let mut island = Island { open: Some(Card::Music), touched: Some(Instant::now()), ..Default::default() };
        island.close();
        assert!(island.open.is_none());
        assert!(island.touched.is_none());
    }

    #[test]
    fn playing_music_unheard_of_goes_stale_and_paused_never_does() {
        assert!(!stale(true, None));
        assert!(!stale(true, Some(Duration::from_secs(30))));
        assert!(stale(true, Some(STALE_AFTER)));
        assert!(!stale(false, Some(Duration::from_secs(600))));
    }

    #[test]
    fn paused_music_leaves_after_a_minute() {
        assert!(music_shows(true, None));
        assert!(music_shows(false, None));
        assert!(music_shows(false, Some(Duration::from_secs(59))));
        assert!(!music_shows(false, Some(PAUSED_FOR)));
        // Playing again brings it straight back.
        assert!(music_shows(true, Some(Duration::from_secs(600))));
    }

    #[test]
    fn the_outline_takes_the_colour_of_what_it_shows() {
        let accent = Color32::from_rgb(0x4F, 0xB3, 0xFF);
        assert_eq!(outline(Mode::Resting, accent), ui::LINE);
        assert_eq!(outline(Mode::Recording, accent), RED.gamma_multiply(0.55));
        assert_eq!(outline(Mode::Music, accent), accent.gamma_multiply(0.45));
    }

    #[test]
    fn one_waiting_notice_shows_only_its_face() {
        assert_eq!(waiting_chip(1), 30.0);
        assert_eq!(waiting_chip(3), 58.0);
    }

    #[test]
    fn initials_come_from_the_title_or_the_app() {
        let mut notice = notify::Notice::sample("WhatsApp", "Ama Kwarteng", "See you at 6?");
        assert_eq!(initials(NoticeText::new(&notice, false).heading()), "AK");
        notice.title = String::new();
        assert_eq!(initials(NoticeText::new(&notice, false).heading()), "W");
    }

    #[test]
    fn private_notifications_use_only_the_app_name_everywhere() {
        let notice = notify::Notice::sample("Mail", "One-time code 482913", "Your code is 482913");
        let private = NoticeText::new(&notice, true);
        assert_eq!(private.heading(), "Mail");
        assert_eq!(initials(private.heading()), "M");
        assert_eq!(private.label(), "Notification from Mail");
        assert_eq!(private.title, None);
        assert_eq!(private.body, None);

        let public = NoticeText::new(&notice, false);
        assert_eq!(public.heading(), "One-time code 482913");
        assert_eq!(public.label(), "Notification from Mail: One-time code 482913");
    }
}
