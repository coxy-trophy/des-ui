//! Notifications: what applications and the desktop itself have to say.
//!
//! The shell is the session's notification service (`org.freedesktop.Notifications`
//! on D-Bus). What arrives is shown for a moment as a toast at the top right of the
//! workspace, above whatever is open, and kept in a list that the status strip opens.
//! Each comes with its sender's picture where one can be found, and with a sound.

use crate::sysmon::Battery;
use crate::theme::Theme;
use crate::ui;
use eframe::egui::{
    self, Align, Area, Id, Key, Layout, Modifiers, Order, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zbus::zvariant::OwnedValue;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// How long a toast stays when its sender does not say.
const STAY: Duration = Duration::from_secs(6);
/// The Island only previews notifications close to when they arrive.
const ISLAND_STAY: Duration = Duration::from_secs(4);
/// How many toasts are on screen at once; the rest wait their turn.
const AT_ONCE: usize = 3;
/// How many notifications are remembered.
const KEPT: usize = 100;
const TOAST_WIDTH: f32 = 360.0;

/// Why a notification is gone, as its sender is told.
const DISMISSED: u32 = 2;
const WITHDRAWN: u32 = 3;

/// Where the sounds every desktop is expected to have are kept.
const SOUNDS: &str = "/usr/share/sounds/freedesktop/stereo";
/// The least time between two sounds: a burst of notifications is one interruption.
const SOUND_GAP: Duration = Duration::from_millis(1500);
/// Pictures are kept no larger than this, a side.
const ICON_SIDE: u32 = 96;

/// A notification's picture.
pub struct Icon {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    /// What it is drawn from, made the first time it is drawn.
    texture: Mutex<Option<egui::TextureHandle>>,
}

impl PartialEq for Icon {
    fn eq(&self, other: &Icon) -> bool {
        (self.width, self.height) == (other.width, other.height) && self.rgba == other.rgba
    }
}

impl std::fmt::Debug for Icon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Icon({}x{})", self.width, self.height)
    }
}

impl Icon {
    fn new(image: image::DynamicImage) -> Icon {
        let image = if image.width() > ICON_SIDE || image.height() > ICON_SIDE { image.thumbnail(ICON_SIDE, ICON_SIDE) } else { image };
        let image = image.to_rgba8();
        Icon { width: image.width() as usize, height: image.height() as usize, rgba: image.into_raw(), texture: Mutex::new(None) }
    }

    /// From pixels sent along with the notification: rows of `stride` bytes, three or
    /// four bytes a pixel.
    pub fn from_raw(width: i32, height: i32, stride: i32, channels: i32, data: &[u8]) -> Option<Icon> {
        let (width, height, stride, channels) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?, usize::try_from(stride).ok()?, usize::try_from(channels).ok()?);
        if width == 0 || height == 0 || width > 4096 || height > 4096 || !(3..=4).contains(&channels) || stride < width * channels {
            return None;
        }
        // The last row may stop where its pixels do.
        if data.len() < stride * (height - 1) + width * channels {
            return None;
        }
        let mut rgba = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            for pixel in data[row * stride..row * stride + width * channels].chunks_exact(channels) {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], if channels == 4 { pixel[3] } else { 255 }]);
            }
        }
        image::RgbaImage::from_raw(width as u32, height as u32, rgba).map(|image| Icon::new(image.into()))
    }

    fn open(path: &Path) -> Option<Icon> {
        let metadata = std::fs::metadata(path).ok()?;
        if !metadata.is_file() || metadata.len() > 8 * 1024 * 1024 { return None; }
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("svg")) {
            return crate::app_icons::svg_icon(path).map(Icon::new);
        }
        let mut reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode().ok()?;
        Some(Icon::new(image))
    }

    fn texture(&self, ctx: &egui::Context) -> egui::TextureId {
        self.texture
            .lock()
            .unwrap()
            .get_or_insert_with(|| {
                let image = egui::ColorImage::from_rgba_unmultiplied([self.width, self.height], &self.rgba);
                ctx.load_texture("notice-icon", image, egui::TextureOptions::LINEAR)
            })
            .id()
    }

    /// Draws it in a square of `side`, keeping its shape.
    fn show(&self, ui: &mut Ui, side: f32) {
        let (rect, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
        let scale = side / self.width.max(self.height).max(1) as f32;
        let fitted = Rect::from_center_size(rect.center(), vec2(self.width as f32, self.height as f32) * scale);
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(self.texture(ui.ctx()), fitted, whole, egui::Color32::WHITE);
    }
}

/// The folders icons are installed under, most specific first.
fn icon_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".local/share/icons"));
        roots.push(home.join(".local/share/flatpak/exports/share/icons"));
    }
    roots.extend(["/usr/share/icons", "/usr/local/share/icons", "/var/lib/flatpak/exports/share/icons", "/var/lib/snapd/desktop/icons"].map(PathBuf::from));
    roots
}

/// Prefer PNG, with a scalable fallback for themes that ship only vector icons.
pub fn find_icon(name: &str, roots: &[PathBuf]) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains("..") {
        return None;
    }
    for root in roots {
        for theme in ["hicolor", "Yaru", "Adwaita"] {
            for size in ["64x64", "48x48", "96x96", "128x128", "256x256", "32x32", "scalable", "symbolic"] {
                for kind in ["apps", "status", "devices", "actions", "categories", "places", "legacy", "emblems", "mimetypes"] {
                    // Themes disagree on which of the two comes first.
                    for path in [root.join(theme).join(size).join(kind), root.join(theme).join(kind).join(size)] {
                        for ext in ["png", "svg"] {
                            let file = path.join(format!("{name}.{ext}"));
                            if file.is_file() { return Some(file); }
                        }
                    }
                }
            }
        }
    }
    ["png", "svg"].iter()
        .map(|ext| Path::new("/usr/share/pixmaps").join(format!("{name}.{ext}")))
        .find(|p| p.is_file())
}

/// The picture named by a notification: a file, a `file://` address, or an icon's name.
fn named_icon(name: &str) -> Option<Icon> {
    let name = name.trim();
    if let Some(path) = name.strip_prefix("file://") {
        return Icon::open(Path::new(path));
    }
    if name.starts_with('/') {
        return Icon::open(Path::new(name));
    }
    Icon::open(&find_icon(name, &icon_roots())?)
}

/// The sound a notification asks for, by what its hints say: none (`Some(None)`), a
/// particular file, or nothing in particular (`None`).
pub fn asked_sound(suppress: bool, file: Option<&str>, name: Option<&str>) -> Option<Option<PathBuf>> {
    if suppress {
        return Some(None);
    }
    if let Some(file) = file.filter(|file| file.starts_with('/')) {
        return Some(Some(PathBuf::from(file)));
    }
    let name = name.filter(|name| !name.is_empty() && !name.contains('/') && !name.contains(".."))?;
    Some(Some(Path::new(SOUNDS).join(format!("{name}.oga"))))
}

/// Plays a sound file, without waiting for it.
pub(crate) fn play(path: &Path) {
    if !path.is_file() {
        return;
    }
    let started = std::process::Command::new("pw-play")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = started {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// Replacements can reuse the notification ID. A card belongs to one revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NoticeKey(u32, u64);

fn island_window(stay: Option<Duration>) -> Range<Instant> {
    let received = Instant::now();
    received..received + stay.unwrap_or(ISLAND_STAY).min(ISLAND_STAY)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub id: u32,
    revision: u64,
    pub app: String,
    pub title: String,
    pub body: String,
    /// What can be done about it: a key for the sender, and a label for the user.
    pub actions: Vec<(String, String)>,
    pub urgent: bool,
    pub icon: Option<Arc<Icon>>,
    /// The sound it asked for: none, or a file. `None` leaves it to the desktop.
    sound: Option<Option<PathBuf>>,
    /// The time of day it arrived, as shown in the list.
    pub clock: String,
    /// How long its toast stays; `None` until dismissed.
    stay: Option<Duration>,
    /// The automatic Island appearance, timed from the original delivery.
    island_window: Range<Instant>,
    /// When its toast went up, while it is up.
    shown: Option<Instant>,
    /// Still waiting for, or showing, its toast.
    fresh: bool,
    /// Sent by an application over D-Bus, which then wants to hear what became of it.
    foreign: bool,
}

impl Notice {
    pub fn key(&self) -> NoticeKey {
        NoticeKey(self.id, self.revision)
    }

    pub fn is_fresh(&self) -> bool {
        self.fresh
    }

    pub fn island_age(&self) -> Duration {
        self.island_window.start.elapsed()
    }

    /// Strength of the brief outline pulse for a fresh, non-urgent notice.
    /// Quiet-hour notices are not fresh and therefore never pulse.
    pub fn pulse_strength(&self) -> Option<f32> {
        const PULSE_FOR: Duration = Duration::from_secs(1);
        if self.urgent || !self.fresh { return None; }
        let elapsed = self.island_age();
        if elapsed >= PULSE_FOR { return None; }
        Some((std::f32::consts::PI * elapsed.as_secs_f32() / PULSE_FOR.as_secs_f32()).sin().max(0.0))
    }

    /// A plain notification for tests elsewhere in the shell.
    #[cfg(test)]
    pub fn sample(app: &str, title: &str, body: &str) -> Notice {
        Notice { id: 1, revision: 0, app: app.into(), title: title.into(), body: body.into(), actions: Vec::new(), urgent: false, icon: None,
            sound: None, clock: "12:00".into(), stay: Some(STAY), island_window: island_window(Some(STAY)), shown: None, fresh: true, foreign: false }
    }

    /// What clicking the notification itself does, if its sender offered that.
    fn default_action(&self) -> Option<&str> {
        self.actions.iter().find(|(key, _)| key == "default").map(|(key, _)| key.as_str())
    }
}

/// Turns the little markup a notification's text may carry into plain text.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        match rest[start..].find('>') {
            Some(end) => {
                let tag = rest[start + 1..start + end].trim().to_ascii_lowercase();
                if tag.starts_with("br") {
                    out.push('\n');
                }
                rest = &rest[start + end + 1..];
            }
            // A lone angle bracket is just text.
            None => {
                out.push('<');
                rest = &rest[start + 1..];
            }
        }
    }
    out.push_str(rest);
    for (entity, character) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")] {
        out = out.replace(entity, character);
    }
    out.trim().to_string()
}

/// Pairs up the flat list of actions D-Bus carries: key, label, key, label…
pub fn pair_actions(flat: &[String]) -> Vec<(String, String)> {
    flat.chunks_exact(2).map(|pair| (pair[0].clone(), pair[1].clone())).collect()
}

fn clock_now() -> String {
    crate::region::time_of_day(&chrono::Local::now())
}

/// What the D-Bus side hands over to the interface.
#[derive(Default)]
struct Inbox {
    last_id: u32,
    arrived: Vec<(Notice, u32)>,
    withdrawn: Vec<u32>,
}

struct Service {
    inbox: Arc<Mutex<Inbox>>,
    ctx: egui::Context,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Service {
    fn get_capabilities(&self) -> Vec<String> {
        ["body", "actions", "persistence", "icon-static", "sound", "inline-reply"].map(str::to_string).to_vec()
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let urgent = hints.get("urgency").and_then(|value| value.downcast_ref::<u8>().ok()) == Some(2);
        let word = |key: &str| hints.get(key).and_then(|value| value.downcast_ref::<&str>().ok()).filter(|word| !word.is_empty());
        let pixels = |key: &str| {
            let value = hints.get(key)?.try_clone().ok()?;
            let (width, height, stride, _alpha, _bits, channels, data): (i32, i32, i32, bool, i32, i32, Vec<u8>) = value.try_into().ok()?;
            Icon::from_raw(width, height, stride, channels, &data)
        };
        // In the order the specification gives them weight.
        let icon = pixels("image-data")
            .or_else(|| pixels("image_data"))
            .or_else(|| word("image-path").or(word("image_path")).and_then(named_icon))
            .or_else(|| named_icon(&app_icon))
            .or_else(|| pixels("icon_data"))
            .or_else(|| word("desktop-entry").and_then(named_icon));
        let suppress = hints.get("suppress-sound").and_then(|value| value.downcast_ref::<bool>().ok()) == Some(true);
        let sound = asked_sound(suppress, word("sound-file"), word("sound-name"));
        let mut inbox = self.inbox.lock().unwrap();
        let id = if replaces_id != 0 {
            replaces_id
        } else {
            inbox.last_id = inbox.last_id.wrapping_add(1).max(1);
            inbox.last_id
        };
        let requested_stay = (expire_timeout > 0).then(|| {
            Duration::from_millis(expire_timeout as u64).clamp(Duration::from_secs(2), Duration::from_secs(30))
        });
        // Urgent corner toasts stay until seen to.
        let stay = (!urgent).then(|| requested_stay.unwrap_or(STAY));
        let notice = Notice {
            id,
            revision: 0,
            app: plain(&app_name),
            title: plain(&summary),
            body: plain(&body),
            actions: pair_actions(&actions),
            urgent,
            icon: icon.map(Arc::new),
            sound,
            clock: clock_now(),
            stay,
            island_window: island_window(requested_stay),
            shown: None,
            fresh: true,
            foreign: true,
        };
        inbox.arrived.push((notice, replaces_id));
        drop(inbox);
        self.ctx.request_repaint();
        id
    }

    fn close_notification(&self, id: u32) {
        self.inbox.lock().unwrap().withdrawn.push(id);
        self.ctx.request_repaint();
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        ("DEs-UI".to_string(), "DEs-UI".to_string(), env!("CARGO_PKG_VERSION").to_string(), "1.2".to_string())
    }
}

/// What the user did with a notification, for the rest of the shell to act on.
pub struct Chosen {
    /// The application that sent it, to bring into view.
    pub app: String,
}

pub struct Center {
    pub open: bool,
    pub quiet: bool,
    /// Whether a notification that shows also sounds.
    pub sounds: bool,
    last_sound: Option<Instant>,
    notices: Vec<Notice>,
    inbox: Arc<Mutex<Inbox>>,
    /// The connection to D-Bus, when this shell is the notification service.
    bus: Option<zbus::blocking::Connection>,
    /// Ids for the desktop's own notices, kept apart from the ones D-Bus hands out.
    own_id: u32,
    revision: u64,
    /// Quiet hours, as minutes after midnight: from, to. Urgent ones still show.
    pub schedule: Option<(u32, u32)>,
    /// Applications whose notifications are folded away in the list.
    collapsed: HashSet<String>,
    /// The notification being answered in the list, and what has been typed.
    replying: Option<(u32, String)>,
    /// The one application whose notifications the list shows, if chosen.
    filter: Option<String>,
    /// How many came in without showing because it was quiet, since it went quiet.
    quietly: usize,
}

/// The action key applications offer for an answer typed in the notification.
const INLINE_REPLY: &str = "inline-reply";
/// The most of an answer sent back.
const REPLY_LIMIT: usize = 4096;

/// Whether `now` (minutes after midnight) is within quiet hours `from..to`, which may
/// run past midnight. The same start and end is no quiet hours at all.
pub fn in_window(from: u32, to: u32, now: u32) -> bool {
    match from.cmp(&to) {
        std::cmp::Ordering::Equal => false,
        std::cmp::Ordering::Less => now >= from && now < to,
        std::cmp::Ordering::Greater => now >= from || now < to,
    }
}

/// `22:00-07:30` as minutes after midnight.
pub fn parse_schedule(value: &str) -> Option<(u32, u32)> {
    let (from, to) = value.trim().split_once('-')?;
    let minutes = |text: &str| -> Option<u32> {
        let (h, m) = text.trim().split_once(':')?;
        let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let (from, to) = (minutes(from)?, minutes(to)?);
    (from != to).then_some((from, to))
}

pub fn schedule_value((from, to): (u32, u32)) -> String {
    format!("{:02}:{:02}-{:02}:{:02}", from / 60, from % 60, to / 60, to % 60)
}

/// The applications in the list, the one heard from most recently first, each with
/// its notifications (indices into `notices`), newest first.
fn groups(notices: &[Notice]) -> Vec<(String, Vec<usize>)> {
    let mut out: Vec<(String, Vec<usize>)> = Vec::new();
    for (index, notice) in notices.iter().enumerate().rev() {
        match out.iter_mut().find(|(app, _)| *app == notice.app) {
            Some((_, members)) => members.push(index),
            None => out.push((notice.app.clone(), vec![index])),
        }
    }
    // An application with something urgent comes first; otherwise the latest first.
    out.sort_by_key(|(_, members)| !members.iter().any(|&index| notices[index].urgent));
    out
}

/// An answer as it may be sent: control characters other than line breaks left out,
/// and no longer than the limit.
fn clean_reply(text: &str) -> String {
    let mut out: String = text.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    if out.len() > REPLY_LIMIT {
        let mut end = REPLY_LIMIT;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out.trim().to_string()
}

fn notification_bus(
    builder: zbus::blocking::connection::Builder<'_>,
    inbox: Arc<Mutex<Inbox>>,
    ctx: egui::Context,
) -> zbus::Result<zbus::blocking::Connection> {
    let bus = builder.serve_at(PATH, Service { inbox, ctx })?.build()?;
    // Keep the connection in the bus queue if another daemon is running. A shell
    // restart must not permanently lose notifications to D-Bus activation.
    bus.request_name_with_flags(NAME, zbus::fdo::RequestNameFlags::ReplaceExisting.into())?;
    Ok(bus)
}

impl Center {
    /// Starts taking notifications. With `serve` off, or when another service already
    /// has the name, waits for ownership while showing the desktop's own notices.
    pub fn new(ctx: egui::Context, quiet: bool, serve: bool) -> Center {
        let inbox: Arc<Mutex<Inbox>> = Arc::default();
        let bus = serve
            .then(|| {
                notification_bus(zbus::blocking::connection::Builder::session()?, inbox.clone(), ctx)
            })
            .and_then(|built| built.map_err(|e| eprintln!("des-ui: not taking applications' notifications: {e}")).ok());
        Center { open: false, quiet, sounds: false, last_sound: None, notices: Vec::new(), inbox, bus, own_id: u32::MAX / 2, revision: 0, schedule: None, collapsed: HashSet::new(), replying: None, filter: None, quietly: 0 }
    }

    /// Whether only what is urgent shows now: switched on, or within quiet hours.
    pub fn quiet_now(&self) -> bool {
        use chrono::Timelike;
        let now = chrono::Local::now();
        self.quiet || self.schedule.is_some_and(|(from, to)| in_window(from, to, now.hour() * 60 + now.minute()))
    }

    /// Sends a typed answer back to the notification's sender, which settles it.
    /// Returns what was sent.
    fn reply(&mut self, id: u32, text: &str) -> Option<(u32, String)> {
        let text = clean_reply(text);
        let notice = self.notices.iter().find(|notice| notice.id == id)?;
        if text.is_empty() || !notice.actions.iter().any(|(key, _)| key == INLINE_REPLY) {
            return None;
        }
        if notice.foreign {
            self.signal("NotificationReplied", &(id, text.as_str()));
        }
        self.dismiss(id);
        Some((id, text))
    }

    /// A notice from the desktop itself.
    pub fn post(&mut self, title: &str, body: &str, urgent: bool) {
        self.own_id = self.own_id.wrapping_add(1).max(u32::MAX / 2);
        let stay = (!urgent).then_some(STAY);
        self.add(
            Notice {
                id: self.own_id,
                revision: 0,
                app: "DEs-UI".to_string(),
                title: title.to_string(),
                body: body.to_string(),
                actions: Vec::new(),
                urgent,
                icon: None,
                sound: None,
                clock: clock_now(),
                stay,
                island_window: island_window(stay),
                shown: None,
                fresh: true,
                foreign: false,
            },
            0,
        );
    }

    fn add(&mut self, mut notice: Notice, replaces: u32) {
        self.revision = self.revision.wrapping_add(1);
        notice.revision = self.revision;
        // Quiet, only what is urgent interrupts; the rest goes straight to the list.
        notice.fresh = !self.quiet_now() || notice.urgent;
        let sound = self.sound_for(&notice);
        match self.notices.iter_mut().find(|old| replaces != 0 && old.id == replaces) {
            Some(old) => {
                // An update can shorten the original Island deadline.
                let duration = notice.island_window.end - notice.island_window.start;
                let received = old.island_window.start;
                notice.island_window = received..old.island_window.end.min(received + duration);
                *old = notice;
            }
            None => {
                if !notice.fresh { self.quietly += 1; }
                self.notices.push(notice);
                if let Some(sound) = sound {
                    self.last_sound = Some(Instant::now());
                    play(&sound);
                }
            }
        }
        if self.notices.len() > KEPT {
            let gone = self.notices.remove(0);
            self.tell_closed(&gone, DISMISSED);
        }
    }

    /// The sound to make for a notification, if any: only for one that shows, not too
    /// soon after another, and never one it asked to be spared.
    fn sound_for(&self, notice: &Notice) -> Option<PathBuf> {
        if !self.sounds || !notice.fresh || self.last_sound.is_some_and(|at| at.elapsed() < SOUND_GAP) {
            return None;
        }
        match &notice.sound {
            Some(asked) => asked.clone(),
            None => Some(Path::new(SOUNDS).join(if notice.urgent { "dialog-warning.oga" } else { "message.oga" })),
        }
    }

    /// Takes in what arrived over D-Bus since the last frame.
    pub fn pump(&mut self) {
        let (arrived, withdrawn) = {
            let mut inbox = self.inbox.lock().unwrap();
            (std::mem::take(&mut inbox.arrived), std::mem::take(&mut inbox.withdrawn))
        };
        for (notice, replaces) in arrived {
            self.add(notice, replaces);
        }
        for id in withdrawn {
            if let Some(index) = self.notices.iter().position(|notice| notice.id == id) {
                let gone = self.notices.remove(index);
                self.tell_closed(&gone, WITHDRAWN);
            }
        }
    }

    /// How many have not been looked at: those that came while their toast could not
    /// be shown or was left to run out.
    pub fn count(&self) -> usize {
        self.notices.len()
    }

    fn signal<B: serde::Serialize + zbus::zvariant::DynamicType>(&self, name: &str, body: &B) {
        if let Some(bus) = &self.bus {
            let _ = bus.emit_signal(None::<zbus::names::BusName>, PATH, NAME, name, body);
        }
    }

    fn tell_closed(&self, notice: &Notice, reason: u32) {
        if notice.foreign {
            self.signal("NotificationClosed", &(notice.id, reason));
        }
    }

    /// Removes a notification for good, telling its sender.
    fn dismiss(&mut self, id: u32) {
        if let Some(index) = self.notices.iter().position(|notice| notice.id == id) {
            let gone = self.notices.remove(index);
            self.tell_closed(&gone, DISMISSED);
        }
    }

    /// Carries out one of a notification's actions, which also settles it.
    fn act(&mut self, id: u32, key: &str) -> Option<Chosen> {
        let notice = self.notices.iter().find(|notice| notice.id == id)?.clone();
        if notice.foreign {
            self.signal("ActionInvoked", &(id, key));
        }
        self.dismiss(id);
        Some(Chosen { app: notice.app })
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// One temporary Island notice at a time, apart from the one already open.
    /// Expiring an appearance leaves the notification in the center.
    pub fn island(&mut self, ctx: &egui::Context, selected: Option<NoticeKey>) -> Option<(Notice, f32)> {
        let now = Instant::now();
        for notice in self.notices.iter_mut().filter(|notice| notice.fresh) {
            if now >= notice.island_window.end {
                notice.fresh = false;
                notice.shown = None;
            } else {
                ctx.request_repaint_after(notice.island_window.end - now);
            }
        }
        let notice = self.notices.iter()
            .filter(|notice| notice.fresh && Some(notice.key()) != selected)
            .min_by_key(|notice| !notice.urgent)?;
        let duration = notice.island_window.end - notice.island_window.start;
        let age = now.saturating_duration_since(notice.island_window.start);
        let through = age.as_secs_f32() / duration.as_secs_f32().max(0.001);
        Some((notice.clone(), through))
    }

    pub fn island_notice(&self, key: NoticeKey) -> Option<Notice> {
        self.notices.iter().find(|notice| notice.key() == key).cloned()
    }

    /// Looked at in the island: it leaves the island and stays in the list.
    pub fn island_read(&mut self, id: u32) {
        if let Some(notice) = self.notices.iter_mut().find(|n| n.id == id) {
            notice.fresh = false;
            notice.shown = None;
            notice.island_window.end = notice.island_window.end.min(Instant::now());
        }
    }

    /// "Mark read" in the island: it is dealt with, so it leaves the list and the
    /// count, and its sender is told it was dismissed.
    pub fn island_mark_read(&mut self, id: u32) {
        self.dismiss(id);
    }

    /// Answer it: in the list, where there is room to type.
    pub fn island_reply(&mut self, id: u32) {
        self.island_read(id);
        self.replying = Some((id, String::new()));
        self.open = true;
    }

    /// Clicked in the island: what the notification itself does when its sender
    /// offered that (its default action), or else just the app it came from.
    pub fn island_open(&mut self, id: u32) -> Option<Chosen> {
        let notice = self.notices.iter().find(|notice| notice.id == id)?;
        match notice.default_action().map(str::to_string) {
            Some(key) => self.act(id, &key),
            None => {
                let app = notice.app.clone();
                self.island_read(id);
                Some(Chosen { app })
            }
        }
    }

    /// One of its own actions, chosen in the island.
    pub fn island_act(&mut self, id: u32, key: &str) -> Option<Chosen> {
        self.act(id, key)
    }

    /// Draws the toasts, hanging from `corner` (their top right). Returns the part of
    /// the window they cover, for the compositor to lift above the applications, and
    /// what the user chose to act on.
    pub fn toasts(&mut self, ctx: &egui::Context, theme: &Theme, corner: egui::Pos2) -> (Option<Rect>, Option<Chosen>) {
        // Those whose time is up leave the screen and stay in the list.
        for notice in &mut self.notices {
            if let (Some(shown), Some(stay)) = (notice.shown, notice.stay) {
                if shown.elapsed() >= stay {
                    notice.fresh = false;
                    notice.shown = None;
                }
            }
        }
        let showing = waiting_order(&self.notices).into_iter().take(AT_ONCE).map(|index| self.notices[index].clone()).collect::<Vec<_>>();
        if showing.is_empty() {
            return (None, None);
        }
        let more = self.notices.iter().filter(|notice| notice.fresh).count().saturating_sub(showing.len());
        for notice in &mut self.notices {
            if notice.shown.is_none() && showing.iter().any(|shown| shown.id == notice.id) {
                notice.shown = Some(Instant::now());
            }
        }

        let mut covered: Option<Rect> = None;
        let mut chosen = None;
        let mut top = corner.y;
        for notice in &showing {
            let area = Area::new(Id::new(("toast", notice.id)))
                .order(Order::Foreground)
                .fixed_pos(pos2(corner.x - TOAST_WIDTH, top))
                .show(ctx, |ui| self.toast(ui, theme, notice));
            let rect = area.response.rect;
            top = rect.bottom() + 8.0;
            covered = Some(covered.map_or(rect, |all| all.union(rect)));
            match area.inner {
                Deed::Nothing => {}
                Deed::Hovering => {
                    // Under the pointer a toast's time stands still.
                    let frame = Duration::from_secs_f32(ctx.input(|input| input.unstable_dt).clamp(0.0, 0.25));
                    if let Some(shown) = self.notices.iter_mut().find(|n| n.id == notice.id).and_then(|n| n.shown.as_mut()) {
                        *shown += frame;
                    }
                }
                Deed::Put { away: true } => self.dismiss(notice.id),
                Deed::Put { away: false } => {
                    if let Some(notice) = self.notices.iter_mut().find(|n| n.id == notice.id) {
                        notice.fresh = false;
                        notice.shown = None;
                    }
                }
                // An answer is typed in the list, where there is room for it.
                Deed::Act(key) if key == INLINE_REPLY => {
                    if let Some(notice) = self.notices.iter_mut().find(|n| n.id == notice.id) {
                        notice.fresh = false;
                        notice.shown = None;
                    }
                    self.replying = Some((notice.id, String::new()));
                    self.open = true;
                }
                Deed::Act(key) => chosen = self.act(notice.id, &key),
                Deed::Send => {}
            }
        }
        // The rest wait in a line under the stack that opens the list.
        if more > 0 {
            let label = format!("+ {more} more · open the list");
            let area = Area::new(Id::new("toast-more")).order(Order::Foreground).fixed_pos(pos2(corner.x - TOAST_WIDTH, top)).show(ctx, |ui| {
                ui.set_width(TOAST_WIDTH);
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    let galley = ui::galley(ui, &label, ui::display(12.0), ui::TEXT, 0.0);
                    let (rect, response) = ui.allocate_exact_size(galley.size() + vec2(28.0, 14.0), Sense::click());
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
                    ui.painter().rect_filled(rect, rect.height() / 2.0, if response.hovered() { ui::LINE } else { ui::PANEL });
                    ui.painter().rect_stroke(rect, rect.height() / 2.0, Stroke::new(1.0_f32, ui::LINE_STRONG), StrokeKind::Inside);
                    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ui::TEXT);
                    response.clicked()
                }).inner
            });
            if area.inner { self.open = true; }
            let rect = area.response.rect;
            covered = Some(covered.map_or(rect, |all| all.union(rect)));
        }
        // The line that shows a toast's time running out has to keep moving.
        ctx.request_repaint_after(Duration::from_millis(50));
        (covered.map(|rect| rect.expand(1.0)), chosen)
    }

    fn toast(&self, ui: &mut Ui, theme: &Theme, notice: &Notice) -> Deed {
        let mut deed = Deed::Nothing;
        let background = ui.painter().add(egui::Shape::Noop);
        let edge = if notice.urgent { ui::CAUTION } else { ui::LINE_STRONG };
        let frame = egui::Frame::new().corner_radius(14.0).fill(egui::Color32::TRANSPARENT).stroke(Stroke::new(1.0_f32, edge)).inner_margin(egui::Margin { left: 14, right: 12, top: 14, bottom: 16 });
        let shown = frame.show(ui, |ui| {
            ui.set_width(TOAST_WIDTH - 26.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                app_badge(ui, theme, &notice.app, notice.icon.as_deref(), 36.0, notice.urgent);
                let width = ui.available_width();
                ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui::tracked(ui, &crate::panels::truncate(&notice.app.to_uppercase(), 20), ui::mono(10.5), ui::SECONDARY, 1.2);
                        if notice.urgent { crate::panels::pill(ui, "URGENT", ui::CAUTION); }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if close_mark(ui).on_hover_text("Put away").clicked() {
                                deed = Deed::Put { away: true };
                            }
                            ui::text(ui, &notice.clock, ui::mono(10.5), ui::LABEL);
                        });
                    });
                    if !notice.title.is_empty() {
                        wrapped(ui, &notice.title, ui::display_bold(14.0), ui::TEXT, 2);
                    }
                    if !notice.body.is_empty() {
                        wrapped(ui, &notice.body, ui::mono(12.0), ui::SECONDARY, 4);
                    }
                    let offered: Vec<&(String, String)> = notice.actions.iter().filter(|(key, _)| key != "default").take(3).collect();
                    if !offered.is_empty() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (key, label) in offered {
                                if ui::button(ui, theme, &crate::panels::truncate(&label.to_uppercase(), 16), None, false).clicked() {
                                    deed = Deed::Act(key.clone());
                                }
                            }
                        });
                    }
                });
            });
        });
        let rect = shown.response.rect;
        ui.painter().set(background, egui::Shape::Vec(crate::material::shapes(ui.ctx(), rect, 14.0, crate::material::Role::Notification)));
        // A line along the bottom, running out with the toast's time; still under the pointer.
        if let (Some(at), Some(stay)) = (self.notices.iter().find(|n| n.id == notice.id).and_then(|n| n.shown), notice.stay) {
            let left = 1.0 - (at.elapsed().as_secs_f32() / stay.as_secs_f32()).min(1.0);
            let track = Rect::from_min_max(pos2(rect.left() + 14.0, rect.bottom() - 7.0), pos2(rect.right() - 14.0, rect.bottom() - 5.0));
            let paused = ui.rect_contains_pointer(rect);
            ui.painter().rect_filled(track, 1.0, ui::TRACK);
            ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * left, track.height())), 1.0, if paused { ui::SECONDARY } else { theme.main });
        }
        if deed == Deed::Nothing {
            let whole = ui.interact(rect, ui.id().with("whole"), Sense::click());
            if whole.clicked() {
                deed = match notice.default_action() {
                    Some(key) => Deed::Act(key.to_string()),
                    None => Deed::Put { away: false },
                };
            } else if ui.rect_contains_pointer(rect) {
                deed = Deed::Hovering;
            }
        }
        deed
    }

    /// The list of everything received, in place of the terminal. Returns what the
    /// user chose to act on, and whether quiet was switched.
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, theme: &Theme) -> (Option<Chosen>, Option<bool>) {
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            self.open = false;
            return (None, None);
        }
        // Opening the list is looking at them: nothing is left to pop up.
        for notice in &mut self.notices {
            notice.fresh = false;
            notice.shown = None;
        }
        let quiet_now = self.quiet_now();
        if !quiet_now { self.quietly = 0; }
        if self.filter.as_ref().is_some_and(|app| !self.notices.iter().any(|notice| &notice.app == app)) { self.filter = None; }
        let mut chosen = None;
        let mut switched = None;
        let margin = (rect.width() * 0.04).clamp(16.0, 40.0);
        let area = Rect::from_min_max(rect.min + vec2(margin, 24.0), rect.max - vec2(margin, 14.0));
        ui.allocate_new_ui(UiBuilder::new().max_rect(area), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui::tracked(ui, "NOTIFICATIONS", ui::display_bold(22.0), ui::TEXT, 3.0);
                if !self.notices.is_empty() { crate::panels::pill(ui, &self.notices.len().to_string(), ui::SECONDARY); }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if ui::button(ui, theme, "DONE", Some("ESC"), false).clicked() {
                        self.open = false;
                    }
                    if !self.notices.is_empty() && ui::button(ui, theme, "CLEAR ALL", None, false).clicked() {
                        for notice in std::mem::take(&mut self.notices) {
                            self.tell_closed(&notice, DISMISSED);
                        }
                    }
                    let detail = match (self.quiet, self.schedule) {
                        (false, Some((_, to))) if quiet_now => format!("UNTIL {:02}:{:02}", to / 60, to % 60),
                        (false, Some((from, to))) => format!("{:02}:{:02}–{:02}:{:02}", from / 60, from % 60, to / 60, to % 60),
                        _ => String::new(),
                    };
                    let label = if detail.is_empty() { "DO NOT DISTURB".to_string() } else { format!("DO NOT DISTURB · {detail}") };
                    let quiet = ui::button(ui, theme, &label, None, self.quiet || quiet_now)
                        .on_hover_text("Keep notifications in this list without showing them as they arrive. Urgent ones still show.");
                    if quiet.clicked() {
                        self.quiet = !self.quiet;
                        switched = Some(self.quiet);
                    }
                });
            });
            ui.add_space(16.0);
            if self.bus.is_none() {
                caution_box(ui, "Another program is taking applications' notifications. Only the desktop's own show here.");
                ui.add_space(10.0);
            }
            if quiet_now && self.quietly > 0 {
                let line = if self.quietly == 1 { "1 came in quietly while Do not disturb was on.".to_string() } else { format!("{} came in quietly while Do not disturb was on.", self.quietly) };
                ui::text(ui, &line, ui::display(13.0), ui::SECONDARY);
                ui.add_space(8.0);
            }
            if self.notices.is_empty() {
                caught_up(ui);
                return;
            }
            let all = groups(&self.notices);
            let counts: Vec<(String, usize, bool)> = all.iter().map(|(app, members)| (app.clone(), members.len(), members.iter().any(|&i| self.notices[i].urgent))).collect();
            let wide = ui.available_width() >= 860.0;
            let mut pick = None;
            if wide {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 28.0;
                    let height = ui.available_height();
                    ui.allocate_ui_with_layout(vec2(220.0, height), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(220.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if filter_row(ui, theme, "All", self.notices.len(), false, self.filter.is_none()) { pick = Some(None); }
                        for (app, count, urgent) in &counts {
                            if filter_row(ui, theme, app, *count, *urgent, self.filter.as_ref() == Some(app)) { pick = Some(Some(app.clone())); }
                        }
                        ui.add_space(14.0);
                        ui.add(egui::Label::new(egui::RichText::new("Urgent ones come first, and still show during Do not disturb.").font(ui::mono(11.0)).color(ui::LABEL)).wrap());
                    });
                    let rest = ui.available_width();
                    ui.allocate_ui_with_layout(vec2(rest, height), Layout::top_down(Align::Min), |ui| { ui.set_width(rest); chosen = self.cards(ui, theme, &all); });
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    if ui::chip(ui, theme, &format!("All {}", self.notices.len()), None, self.filter.is_none()).clicked() { pick = Some(None); }
                    for (app, count, _) in &counts {
                        if ui::chip(ui, theme, &format!("{app} {count}"), None, self.filter.as_ref() == Some(app)).clicked() { pick = Some(Some(app.clone())); }
                    }
                });
                ui.add_space(10.0);
                chosen = self.cards(ui, theme, &all);
            }
            if let Some(pick) = pick { self.filter = pick; }
        });
        let chosen = chosen.and_then(|(id, key)| self.act(id, &key));
        if chosen.is_some() {
            self.open = false;
        }
        (chosen, switched)
    }

    /// One card per application, urgent ones first, in a scroll. Returns the action
    /// chosen, as the notification's id and the action's key.
    fn cards(&mut self, ui: &mut Ui, theme: &Theme, all: &[(String, Vec<usize>)]) -> Option<(u32, String)> {
        let mut chosen = None;
        let mut put_away = None;
        let mut clear = None;
        let mut send = None;
        let mut fold = None;
        let (notices, replying, collapsed, filter) = (&self.notices, &mut self.replying, &self.collapsed, &self.filter);
        ScrollArea::vertical().id_salt("notice-list").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            for (app, members) in all {
                if filter.as_ref().is_some_and(|only| only != app) { continue; }
                let folded = collapsed.contains(app);
                let urgent = members.iter().any(|&index| notices[index].urgent);
                let frame = egui::Frame::new().fill(ui::PANEL).corner_radius(12.0)
                    .stroke(Stroke::new(1.0_f32, if urgent { ui::CAUTION.gamma_multiply(0.45) } else { ui::LINE }));
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let titles: Vec<&str> = members.iter().map(|&index| notices[index].title.as_str()).filter(|t| !t.is_empty()).collect();
                    match group_header(ui, theme, app, notices[members[0]].icon.as_deref(), members.len(), urgent, folded, &titles.join(", ")) {
                        Header::Fold => fold = Some(app.clone()),
                        Header::Clear => clear = Some(app.clone()),
                        Header::Nothing => {}
                    }
                    if folded { return; }
                    for (n, &index) in members.iter().enumerate() {
                        let notice = &notices[index];
                        let typing = replying.as_mut().filter(|(id, _)| *id == notice.id).map(|(_, text)| text);
                        match row(ui, theme, notice, typing, n + 1 < members.len()) {
                            Deed::Put { .. } => put_away = Some(notice.id),
                            Deed::Act(key) if key == INLINE_REPLY => *replying = Some((notice.id, String::new())),
                            Deed::Act(key) => chosen = Some((notice.id, key)),
                            Deed::Send => send = Some(notice.id),
                            _ => {}
                        }
                    }
                });
            }
        });
        if let Some(app) = fold {
            if !self.collapsed.remove(&app) { self.collapsed.insert(app); }
        }
        if let Some(app) = clear {
            let ids: Vec<u32> = self.notices.iter().filter(|notice| notice.app == app).map(|notice| notice.id).collect();
            for id in ids { self.dismiss(id); }
        }
        if let Some(id) = send {
            let text = self.replying.take().map(|(_, text)| text).unwrap_or_default();
            self.reply(id, &text);
        }
        if let Some(id) = put_away {
            self.dismiss(id);
        }
        chosen
    }
}

/// What the desktop itself gives notice of, as it was when last looked at.
#[derive(Default)]
pub struct Watch {
    battery: Option<u8>,
    online: Option<bool>,
    screens: Option<usize>,
    /// When the network was last seen to change, to say so only once it has settled.
    since: Option<Instant>,
    /// When the warning went out that the machine will sleep to save what is left.
    sleep_warned: Option<Instant>,
    /// Whether that sleep has been asked for since the battery last charged.
    slept: bool,
}

/// At or below this, on battery, the machine is put to sleep before it dies.
const NEARLY_EMPTY: u8 = 4;
/// How long the warning stands before that.
const SLEEP_WARNING: Duration = Duration::from_secs(60);

impl Watch {
    /// Gives notice of what changed. Returns true when the battery is so nearly
    /// empty that the machine should be put to sleep now.
    pub fn check(&mut self, center: &mut Center, battery: Option<Battery>, online: bool, screens: Option<usize>) -> bool {
        let mut sleep_now = false;
        if let Some(now) = battery {
            if now.plugged {
                // Charging again: the next time it runs low is a new occasion.
                if self.sleep_warned.take().is_some() && !self.slept {
                    center.post("Charging", "The machine will stay awake.", false);
                }
                self.slept = false;
            } else {
                if let Some(before) = self.battery {
                    for (level, urgent) in [(15, false), (8, true)] {
                        if before > level && now.percent <= level {
                            let left = now.minutes.map_or(String::new(), |minutes| format!(" About {} left.", crate::power::duration(minutes).to_lowercase()));
                            center.post("Battery low", &format!("{}%.{left} Plug in soon.", now.percent), urgent);
                        }
                    }
                }
                if now.percent <= NEARLY_EMPTY && !self.slept {
                    match self.sleep_warned {
                        None => {
                            self.sleep_warned = Some(Instant::now());
                            center.post("Battery almost empty", "Going to sleep in a minute, to keep your work. Plug in to stay awake.", true);
                        }
                        Some(at) if at.elapsed() >= SLEEP_WARNING => {
                            self.sleep_warned = None;
                            self.slept = true;
                            sleep_now = true;
                        }
                        Some(_) => {}
                    }
                }
            }
            self.battery = Some(now.percent);
        }

        // A connection that drops for a moment and returns is not worth a word.
        match self.online {
            None => self.online = Some(online),
            Some(before) if before != online => match self.since {
                None => self.since = Some(Instant::now()),
                Some(since) if since.elapsed() > Duration::from_secs(4) => {
                    self.online = Some(online);
                    self.since = None;
                    // Losing the connection is worth a word; getting it back is not
                    // (it came up on every resume and every Wi-Fi hop).
                    if !online {
                        center.post("Offline", "The network connection was lost.", false);
                    }
                }
                Some(_) => {}
            },
            Some(_) => self.since = None,
        }

        if let (Some(before), Some(now)) = (self.screens, screens) {
            if now > before {
                center.post("Display connected", &format!("{now} displays in use."), false);
            } else if now < before {
                center.post("Display disconnected", "", false);
            }
        }
        self.screens = screens.or(self.screens);
        sleep_now
    }
}

/// What was done to a notification this frame.
#[derive(Clone, PartialEq)]
enum Deed {
    Nothing,
    Hovering,
    /// Take it off the screen; `away` for good, otherwise it stays in the list.
    Put { away: bool },
    Act(String),
    /// Send the answer typed in it.
    Send,
}

/// The notifications waiting to show, in the order they get a toast: urgent ones
/// first, then as they came.
fn waiting_order(notices: &[Notice]) -> Vec<usize> {
    let mut waiting: Vec<usize> = (0..notices.len()).filter(|&index| notices[index].fresh).collect();
    waiting.sort_by_key(|&index| !notices[index].urgent);
    waiting
}

/// What was clicked in an application's heading.
enum Header { Nothing, Fold, Clear }

/// A colour of its own for an application without an icon, the same every time.
fn app_colour(app: &str) -> egui::Color32 {
    const COLOURS: [egui::Color32; 6] = [
        egui::Color32::from_rgb(0x6F, 0xA8, 0xDC), egui::Color32::from_rgb(0x5F, 0xD0, 0x8A), egui::Color32::from_rgb(0xE8, 0x83, 0x4A),
        egui::Color32::from_rgb(0x8C, 0x9E, 0xFF), egui::Color32::from_rgb(0xD9, 0x8B, 0xC8), egui::Color32::from_rgb(0xE6, 0xC3, 0x5C),
    ];
    let sum = app.bytes().fold(7u32, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte as u32));
    COLOURS[sum as usize % COLOURS.len()]
}

/// An application's icon, or failing one its first letter on its own colour.
fn app_badge(ui: &mut Ui, theme: &Theme, app: &str, icon: Option<&Icon>, size: f32, urgent: bool) {
    if let Some(icon) = icon { icon.show(ui, size); return; }
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let fill = if urgent { ui::CAUTION } else if app == "DEs-UI" { theme.main } else { app_colour(app) };
    ui.painter().rect_filled(rect, size * 0.25, fill);
    let letter = app.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "·".into());
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, letter, ui::display_bold(size * 0.48), ui::GROUND);
}

/// The heading of one application's card: its badge and name, urgent or how many,
/// the titles when folded, and Clear and the fold.
#[allow(clippy::too_many_arguments)]
fn group_header(ui: &mut Ui, theme: &Theme, app: &str, icon: Option<&Icon>, count: usize, urgent: bool, folded: bool, titles: &str) -> Header {
    let mut clicked = Header::Nothing;
    let shown = egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            app_badge(ui, theme, app, icon, 24.0, urgent);
            ui::tracked(ui, &crate::panels::truncate(&app.to_uppercase(), 24), ui::display_bold(12.5), ui::SECONDARY, 1.2);
            if urgent { crate::panels::pill(ui, "URGENT", ui::CAUTION); } else { ui::meta(ui, &count.to_string(), ui::LABEL); }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mark = if folded { "▸" } else { "▾" };
                let fold = ui.add(egui::Button::new(egui::RichText::new(mark).font(ui::mono(13.0)).color(ui::SECONDARY)).frame(false))
                    .on_hover_text(if folded { "Show these notifications" } else { "Fold these notifications away" });
                if fold.clicked() { clicked = Header::Fold; }
                let clear = ui.add(egui::Button::new(egui::RichText::new("Clear").font(ui::display(12.0)).color(ui::SECONDARY)).frame(false))
                    .on_hover_text(format!("Put away every notification from {app}"));
                if clear.clicked() { clicked = Header::Clear; }
                let room = ui.available_width() - 8.0;
                if folded && room > 40.0 {
                    let mut job = egui::text::LayoutJob::simple_singleline(titles.to_string(), ui::mono(11.0), ui::LABEL);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
                    let galley = ui.fonts(|fonts| fonts.layout_job(job));
                    ui.label(galley);
                }
            });
        });
    });
    if !folded {
        let rect = shown.response.rect;
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0_f32, ui::TRACK));
    }
    clicked
}

/// A place in the column of applications to show: its name and count, the chosen
/// one lit, an amber dot where something is urgent.
fn filter_row(ui: &mut Ui, theme: &Theme, name: &str, count: usize, urgent: bool, chosen: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, chosen, format!("{name}, {count}")));
    let painter = ui.painter();
    if chosen { painter.rect_filled(rect, 8.0, theme.tint()); } else if response.hovered() { painter.rect_filled(rect, 8.0, ui::TRACK); }
    if ui::shows_focus(&response) { painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, theme.main), StrokeKind::Inside); }
    let mut x = rect.left() + 12.0;
    if urgent { painter.circle_filled(pos2(x + 3.0, rect.center().y), 3.0, ui::CAUTION); x += 14.0; }
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_string(), ui::display(13.0), if chosen { ui::TEXT } else { ui::SECONDARY });
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.right() - 44.0 - x).max(10.0));
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    painter.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, ui::TEXT);
    painter.text(rect.right_center() - vec2(12.0, 0.0), egui::Align2::RIGHT_CENTER, count.to_string(), ui::mono(11.0), if urgent { ui::CAUTION } else { ui::LABEL });
    response.clicked()
}

/// What shows when nothing has come in.
fn caught_up(ui: &mut Ui) {
    ui.add_space((ui.available_height() * 0.25).min(120.0));
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
        ui::paint_icon(ui.painter(), rect.shrink(8.0), ui::Icon::Notifications, ui::LINE_STRONG, false);
        ui::text(ui, "You're all caught up", ui::display_bold(16.0), ui::TEXT);
        ui::text(ui, "New notifications show here, and for a few seconds in the top right as they arrive.", ui::display(12.5), ui::SECONDARY);
    });
}

/// A warning in an amber box.
fn caution_box(ui: &mut Ui, text: &str) {
    egui::Frame::new().fill(ui::CAUTION.gamma_multiply(0.07)).stroke(Stroke::new(1.0_f32, ui::CAUTION.gamma_multiply(0.45))).corner_radius(10.0).inner_margin(12.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(egui::RichText::new(text).font(ui::display(12.5)).color(ui::CAUTION)).wrap());
    });
}

/// The small cross that puts a notification away.
fn close_mark(ui: &mut Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
    let ink = if response.hovered() { ui::TEXT } else { ui::LABEL };
    let arm = 3.5;
    let c = rect.center();
    ui.painter().line_segment([c - vec2(arm, arm), c + vec2(arm, arm)], Stroke::new(1.5_f32, ink));
    ui.painter().line_segment([c + vec2(-arm, arm), c + vec2(arm, -arm)], Stroke::new(1.5_f32, ink));
    response
}

/// Text that wraps to the width at hand, cut off after `rows` lines.
fn wrapped(ui: &mut Ui, text: &str, font: egui::FontId, color: egui::Color32, rows: usize) {
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font, color, ui.available_width());
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = false;
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, color);
}

/// One notification in an application's card: its title and time, what it says,
/// the actions it offers, and the cross that puts it away.
fn row(ui: &mut Ui, theme: &Theme, notice: &Notice, typing: Option<&mut String>, rule: bool) -> Deed {
    let mut deed = Deed::Nothing;
    let width = ui.available_width();
    let inner = egui::Frame::new().inner_margin(egui::Margin { left: 14, right: 10, top: 12, bottom: 12 }).show(ui, |ui| {
        ui.set_width((width - 24.0).max(40.0));
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let text_width = (ui.available_width() - 30.0).max(40.0);
            ui.allocate_ui_with_layout(vec2(text_width, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(text_width);
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.horizontal(|ui| {
                    let title = if notice.title.is_empty() { notice.app.as_str() } else { notice.title.as_str() };
                    let room = (ui.available_width() - 50.0).max(20.0);
                    ui.allocate_ui_with_layout(vec2(room, 18.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(title).font(ui::display_bold(14.0)).color(ui::TEXT)).truncate());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| { ui::text(ui, &notice.clock, ui::mono(11.0), ui::LABEL); });
                });
                if !notice.body.is_empty() {
                    wrapped(ui, &notice.body, ui::mono(12.0), ui::SECONDARY, 6);
                }
                let offered: Vec<&(String, String)> = notice.actions.iter().filter(|(key, _)| key != "default" && key != INLINE_REPLY).take(3).collect();
                let offers_reply = notice.actions.iter().any(|(key, _)| key == INLINE_REPLY);
                match typing {
                    Some(text) => {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let field = ui.add(egui::TextEdit::singleline(text).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center).hint_text(crate::ui::hint("Reply")).desired_width((ui.available_width() - 80.0).max(80.0)).font(ui::mono(12.0)));
                            if !field.has_focus() && text.is_empty() {
                                field.request_focus();
                            }
                            let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                            if (ui::button(ui, theme, "SEND", None, true).clicked() || entered) && !text.trim().is_empty() {
                                deed = Deed::Send;
                            }
                        });
                    }
                    None if offers_reply || !offered.is_empty() => {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if offers_reply && ui::button(ui, theme, "REPLY", None, false).clicked() {
                                deed = Deed::Act(INLINE_REPLY.to_string());
                            }
                            for (key, label) in offered {
                                if ui::button(ui, theme, &crate::panels::truncate(&label.to_uppercase(), 18), None, notice.urgent).clicked() {
                                    deed = Deed::Act(key.clone());
                                }
                            }
                        });
                    }
                    None => {}
                }
            });
            if close_mark(ui).on_hover_text("Put away").clicked() {
                deed = Deed::Put { away: true };
            }
        });
    });
    let rect = inner.response.rect;
    if rule { ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0_f32, ui::TRACK)); }
    if deed == Deed::Nothing {
        if let Some(key) = notice.default_action() {
            let whole = ui.interact(rect, ui.id().with(("notice", notice.id)), Sense::click());
            if whole.hovered() { ui.painter().rect_stroke(rect.shrink(1.0), 4.0, Stroke::new(1.0_f32, ui::LINE_STRONG), StrokeKind::Inside); }
            if whole.clicked() {
                deed = Deed::Act(key.to_string());
            }
        }
    }
    deed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonurgent_pulse_is_brief_and_fresh_only() {
        let mut notice = Notice::sample("Mail", "New message", "");
        notice.island_window.start = Instant::now() - Duration::from_millis(500);
        let strength = notice.pulse_strength().expect("fresh notice pulses");
        assert!(strength > 0.9 && strength <= 1.0, "pulse strength: {strength}");
        notice.island_window.start = Instant::now() - Duration::from_secs(2);
        assert_eq!(notice.pulse_strength(), None, "pulse ends after one second");
        notice.island_window.start = Instant::now();
        notice.fresh = false;
        assert_eq!(notice.pulse_strength(), None, "quiet notices do not pulse");
        notice.fresh = true;
        notice.urgent = true;
        assert_eq!(notice.pulse_strength(), None, "urgent notices use the arrival state");
    }

    #[test]
    fn strips_markup_and_entities() {
        assert_eq!(plain("<b>Ada</b>: see <a href=\"https://x\">this</a>"), "Ada: see this");
        assert_eq!(plain("one<br/>two"), "one\ntwo");
        assert_eq!(plain("a &lt; b &amp;&amp; c &gt; d"), "a < b && c > d");
        assert_eq!(plain("2 < 3"), "2 < 3");
        assert_eq!(plain("  plain  "), "plain");
    }

    #[test]
    fn reads_pictures_sent_as_pixels() {
        // Two by two, three bytes a pixel, each row padded to eight bytes.
        let data = [1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12];
        let icon = Icon::from_raw(2, 2, 8, 3, &data).unwrap();
        assert_eq!((icon.width, icon.height), (2, 2));
        assert_eq!(icon.rgba, [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]);
        assert!(Icon::from_raw(2, 2, 8, 3, &data[..10]).is_none(), "too few pixels");
        assert!(Icon::from_raw(2, 2, 4, 3, &data).is_none(), "rows shorter than their pixels");
        assert!(Icon::from_raw(0, 2, 8, 3, &data).is_none());
        assert!(Icon::from_raw(2, 2, 8, 2, &data).is_none(), "not a kind of pixel known here");
        // A large one is kept small.
        let large = vec![9u8; 400 * 200 * 4];
        let icon = Icon::from_raw(400, 200, 1600, 4, &large).unwrap();
        assert_eq!((icon.width, icon.height), (96, 48));
    }

    #[test]
    fn scalable_notification_icon_handles_alpha_and_rejects_bad_input() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("hicolor/scalable/apps");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("sample.svg");
        std::fs::write(&file, r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20"><rect width="40" height="20" fill="red" opacity="0.5"/></svg>"#).unwrap();
        let found = find_icon("sample", &[dir.path().to_owned()]).unwrap();
        assert_eq!(file, found);
        let image = Icon::open(&file).unwrap();
        assert_eq!(image.width, image.height * 2);
        assert!(image.rgba[0] > 245 && (125..=130).contains(&image.rgba[3]));
        std::fs::write(&file, b"<svg>").unwrap();
        assert!(Icon::open(&file).is_none());
    }

    #[test]
    fn finds_icons_by_name_and_sounds_by_hint() {
        let root = std::env::temp_dir().join(format!("des-icons-{}", std::process::id()));
        let folder = root.join("hicolor/48x48/apps");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("editor.png"), b"").unwrap();
        let roots = [root.clone()];
        assert_eq!(find_icon("editor", &roots), Some(folder.join("editor.png")));
        assert_eq!(find_icon("../editor", &roots), None);
        assert_eq!(find_icon("", &roots), None);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(asked_sound(true, Some("/a.oga"), Some("bell")), Some(None), "asked for silence");
        assert_eq!(asked_sound(false, Some("/a.oga"), Some("bell")), Some(Some(PathBuf::from("/a.oga"))));
        assert_eq!(asked_sound(false, None, Some("bell")), Some(Some(PathBuf::from("/usr/share/sounds/freedesktop/stereo/bell.oga"))));
        assert_eq!(asked_sound(false, None, Some("../../etc/passwd")), None);
        assert_eq!(asked_sound(false, None, None), None);
    }

    #[test]
    fn sounds_only_for_what_shows_and_not_in_bursts() {
        let mut center = center();
        center.post("One", "", false);
        let notice = center.notices[0].clone();
        assert_eq!(center.sound_for(&notice), None, "sounds are off");
        center.sounds = true;
        assert_eq!(center.sound_for(&notice), Some(PathBuf::from("/usr/share/sounds/freedesktop/stereo/message.oga")));
        let mut urgent = notice.clone();
        urgent.urgent = true;
        assert!(center.sound_for(&urgent).unwrap().ends_with("dialog-warning.oga"));
        let mut spared = notice.clone();
        spared.sound = Some(None);
        assert_eq!(center.sound_for(&spared), None);
        let mut unseen = notice.clone();
        unseen.fresh = false;
        assert_eq!(center.sound_for(&unseen), None, "kept off the screen, kept quiet");
        center.last_sound = Some(Instant::now());
        assert_eq!(center.sound_for(&notice), None, "too soon after another");
    }

    #[test]
    fn pairs_actions() {
        let flat = ["default", "Open", "reply", "Reply", "dangling"].map(str::to_string);
        assert_eq!(pair_actions(&flat), vec![("default".into(), "Open".into()), ("reply".into(), "Reply".into())]);
    }

    fn center() -> Center {
        Center { open: false, quiet: false, sounds: false, last_sound: None, notices: Vec::new(), inbox: Arc::default(), bus: None, own_id: u32::MAX / 2, revision: 0, schedule: None, collapsed: HashSet::new(), replying: None, filter: None, quietly: 0 }
    }

    #[test]
    fn quiet_keeps_all_but_the_urgent_off_the_screen() {
        let mut center = center();
        center.quiet = true;
        center.post("Download finished", "", false);
        center.post("Battery low", "5% left", true);
        assert_eq!(center.count(), 2);
        let fresh: Vec<&str> = center.notices.iter().filter(|n| n.fresh).map(|n| n.title.as_str()).collect();
        assert_eq!(fresh, ["Battery low"]);
    }

    #[test]
    fn a_nearly_empty_battery_warns_then_asks_for_sleep_once() {
        let mut center = center();
        let mut watch = Watch::default();
        let battery = |percent, plugged| Some(Battery { percent, plugged, minutes: None });
        assert!(!watch.check(&mut center, battery(20, false), true, None));
        assert!(!watch.check(&mut center, battery(14, false), true, None));
        assert_eq!(center.notices.last().unwrap().title, "Battery low");
        assert!(!watch.check(&mut center, battery(4, false), true, None));
        assert_eq!(center.notices.last().unwrap().title, "Battery almost empty");
        // The warning has stood for its minute.
        watch.sleep_warned = Some(Instant::now() - SLEEP_WARNING);
        assert!(watch.check(&mut center, battery(4, false), true, None));
        assert!(!watch.check(&mut center, battery(3, false), true, None), "asked for once, not again on waking");
        // Plugged in and run down again: a new occasion.
        assert!(!watch.check(&mut center, battery(5, true), true, None));
        assert!(!watch.check(&mut center, battery(4, false), true, None));
        assert!(watch.sleep_warned.is_some());
    }

    #[test]
    fn a_replacement_takes_the_place_of_what_it_replaces() {
        let mut center = center();
        let notice = |id, title: &str| Notice {
            title: title.into(),
            ..from(id, "Brave", &[])
        };
        center.add(notice(7, "1 new message"), 0);
        let previous = center.notices[0].key();
        center.add(notice(8, "other"), 0);
        center.add(notice(7, "2 new messages"), 7);
        let titles: Vec<&str> = center.notices.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["2 new messages", "other"]);
        assert!(center.island_notice(previous).is_none());
        center.dismiss(7);
        assert_eq!(center.count(), 1);
    }

    fn from(id: u32, app: &str, actions: &[(&str, &str)]) -> Notice {
        Notice {
            id, revision: 0, app: app.into(), title: format!("n{id}"), body: String::new(),
            actions: actions.iter().map(|(k, l)| (k.to_string(), l.to_string())).collect(),
            urgent: false, icon: None, sound: None, clock: "12:00".into(), stay: Some(STAY),
            island_window: island_window(Some(STAY)),
            shown: None, fresh: true, foreign: true,
        }
    }

    #[test]
    fn groups_by_application_most_recent_first() {
        let notices = vec![from(1, "Mail", &[]), from(2, "Chat", &[]), from(3, "Mail", &[]), from(4, "Build", &[])];
        let grouped = groups(&notices);
        let order: Vec<(&str, Vec<u32>)> = grouped.iter().map(|(app, members)| (app.as_str(), members.iter().map(|i| notices[*i].id).collect())).collect();
        assert_eq!(order, [("Build", vec![4]), ("Mail", vec![3, 1]), ("Chat", vec![2])]);
        assert!(groups(&[]).is_empty());
    }

    #[test]
    fn an_application_with_something_urgent_comes_first() {
        let mut backup = from(2, "Backup", &[]);
        backup.urgent = true;
        let notices = vec![from(1, "Mail", &[]), backup, from(3, "Chat", &[]), from(4, "Mail", &[])];
        let order: Vec<String> = groups(&notices).into_iter().map(|(app, _)| app).collect();
        assert_eq!(order, ["Backup", "Mail", "Chat"]);
    }

    #[test]
    fn an_urgent_toast_goes_ahead_of_those_waiting_before_it() {
        let mut backup = from(3, "Backup", &[]);
        backup.urgent = true;
        let mut seen = from(5, "Chat", &[]);
        seen.fresh = false;
        let notices = vec![from(1, "Mail", &[]), from(2, "Calendar", &[]), backup, from(4, "Mail", &[]), seen];
        let order: Vec<u32> = waiting_order(&notices).into_iter().map(|index| notices[index].id).collect();
        assert_eq!(order, [3, 1, 2, 4]);
    }

    #[test]
    fn counts_what_came_in_quietly_and_letters_stand_in_for_icons() {
        let mut center = Center::new(egui::Context::default(), true, false);
        center.add(from(1, "Mail", &[]), 0);
        center.add(from(2, "Mail", &[]), 0);
        // The same notification again is not another arrival.
        center.add(from(3, "Mail", &[]), 2);
        assert_eq!(center.quietly, 2);
        assert_eq!(app_colour("Mail"), app_colour("Mail"));
    }

    #[test]
    fn inline_reply_is_offered_and_answers_with_id_and_text() {
        let service = Service { inbox: Arc::default(), ctx: egui::Context::default() };
        assert!(service.get_capabilities().contains(&"inline-reply".to_string()));
        let mut center = center();
        center.add(from(5, "Chat", &[("inline-reply", "Reply"), ("default", "Open")]), 0);
        center.add(from(6, "Mail", &[("default", "Open")]), 0);
        assert_eq!(center.reply(5, "  on my way\u{7}  "), Some((5, "on my way".to_string())));
        assert_eq!(center.count(), 1, "answered, it is settled");
        assert_eq!(center.reply(6, "hello"), None, "not offered");
        assert_eq!(center.reply(99, "hello"), None);
        center.add(from(7, "Chat", &[("inline-reply", "Reply")]), 0);
        assert_eq!(center.reply(7, "   "), None, "nothing to send");
        let long = "é".repeat(REPLY_LIMIT);
        assert!(clean_reply(&long).len() <= REPLY_LIMIT);
        assert_eq!(clean_reply("two\nlines"), "two\nlines");
    }

    #[test]
    fn island_appearances_expire_and_notifications_stay_in_the_center() {
        let ctx = egui::Context::default();
        let short = Duration::from_secs(2);
        for (stay, duration) in [(None, ISLAND_STAY), (Some(STAY), ISLAND_STAY), (Some(short), short)] {
            let mut center = center();
            let mut notice = from(10, "Mail", &[]);
            notice.urgent = stay.is_none();
            notice.stay = stay;
            notice.island_window = island_window(stay);
            center.add(notice, 0);
            let (shown, _) = center.island(&ctx, None).unwrap();
            assert_eq!(shown.island_window.end - shown.island_window.start, duration);
            let now = Instant::now();
            center.notices[0].island_window = now - duration..now;
            assert!(center.island(&ctx, None).is_none());
            assert_eq!(center.count(), 1);
            assert!(!center.island_notice(shown.key()).unwrap().is_fresh());
        }
    }

    #[test]
    fn notification_updates_keep_the_original_island_deadline() {
        let ctx = egui::Context::default();
        let mut center = center();
        let now = Instant::now();
        let initial = now - Duration::from_secs(1)..now + Duration::from_secs(3);
        let mut notice = from(7, "Browser", &[]);
        notice.island_window = initial.clone();
        center.add(notice, 0);
        center.add(from(7, "Browser", &[]), 7);
        let (updated, _) = center.island(&ctx, None).unwrap();
        assert_eq!(updated.island_window, initial);

        let mut shorter = from(7, "Browser", &[]);
        shorter.island_window = island_window(Some(Duration::from_secs(2)));
        center.add(shorter, 7);
        let shortened = &center.notices[0].island_window;
        assert_eq!(shortened.start, initial.start);
        assert_eq!(shortened.end, initial.start + Duration::from_secs(2));

        center.notices[0].island_window.end = now;
        center.add(from(7, "Browser", &[]), 7);
        assert!(center.island(&ctx, None).is_none());
        assert_eq!(center.count(), 1);
    }

    #[test]
    fn a_burst_expires_while_waiting_instead_of_playing_old_notices_later() {
        let ctx = egui::Context::default();
        let mut center = center();
        for id in 1..=3 {
            let mut notice = from(id, "Browser", &[]);
            notice.urgent = id != 1;
            center.add(notice, 0);
        }
        assert_eq!(center.island(&ctx, None).unwrap().0.id, 2);
        let now = Instant::now();
        for notice in &mut center.notices {
            notice.island_window = now - ISLAND_STAY..now;
        }
        assert!(center.island(&ctx, None).is_none());
        assert_eq!(center.count(), 3);
    }

    #[test]
    fn a_short_urgent_timeout_applies_to_the_island_and_preserves_corner_toast_policy() {
        let service = Service { inbox: Arc::default(), ctx: egui::Context::default() };
        let hints = HashMap::from([("urgency".to_string(), OwnedValue::from(2_u8))]);
        service.notify("Mail".into(), 0, String::new(), "Urgent".into(), String::new(), Vec::new(), hints, 2000);
        let inbox = service.inbox.lock().unwrap();
        let notice = &inbox.arrived[0].0;
        assert!(notice.urgent);
        assert_eq!(notice.stay, None);
        assert_eq!(notice.island_window.end - notice.island_window.start, Duration::from_secs(2));
    }

    #[test]
    fn marked_read_in_the_island_it_is_cleared() {
        let mut center = center();
        center.add(from(10, "Chat", &[]), 0);
        center.add(from(11, "Mail", &[]), 0);
        center.island_mark_read(10);
        assert!(center.notices.iter().all(|notice| notice.id != 10));
        assert_eq!(center.count(), 1);
    }

    #[test]
    fn clicked_in_the_island_it_opens_its_app() {
        let mut center = center();
        center.add(from(8, "Mail", &[("default", "Open")]), 0);
        center.add(from(9, "Chat", &[]), 0);
        // With a default action: that action, and it is dealt with.
        assert_eq!(center.island_open(8).map(|chosen| chosen.app), Some("Mail".to_string()));
        assert!(center.notices.iter().all(|notice| notice.id != 8));
        // Without one: just its app; it stays in the list, read.
        assert_eq!(center.island_open(9).map(|chosen| chosen.app), Some("Chat".to_string()));
        assert!(center.notices.iter().any(|notice| notice.id == 9 && !notice.fresh));
        assert!(center.island_open(99).is_none());
    }

    #[test]
    fn quiet_hours_run_past_midnight() {
        assert!(in_window(22 * 60, 7 * 60, 23 * 60));
        assert!(in_window(22 * 60, 7 * 60, 0));
        assert!(in_window(22 * 60, 7 * 60, 6 * 60 + 59));
        assert!(!in_window(22 * 60, 7 * 60, 7 * 60));
        assert!(!in_window(22 * 60, 7 * 60, 12 * 60));
        assert!(in_window(9 * 60, 17 * 60, 9 * 60));
        assert!(!in_window(9 * 60, 17 * 60, 17 * 60));
        assert!(!in_window(9 * 60, 9 * 60, 9 * 60));
        assert_eq!(parse_schedule("22:00-07:30"), Some((1320, 450)));
        assert_eq!(parse_schedule("22:00-22:00"), None);
        assert_eq!(parse_schedule("24:00-07:00"), None);
        assert_eq!(parse_schedule("nonsense"), None);
        assert_eq!(schedule_value((1320, 450)), "22:00-07:30");
        // Within quiet hours only the urgent shows.
        let mut center = center();
        center.schedule = Some((0, 24 * 60 - 1));
        use chrono::Timelike;
        let now = chrono::Local::now();
        if now.hour() * 60 + now.minute() < 24 * 60 - 1 {
            center.post("Quiet", "", false);
            center.post("Loud", "", true);
            let fresh: Vec<&str> = center.notices.iter().filter(|n| n.fresh).map(|n| n.title.as_str()).collect();
            assert_eq!(fresh, ["Loud"]);
        }
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use std::io::BufRead;

    #[test]
    fn a_busy_notification_name_is_acquired_when_the_other_daemon_leaves() {
        let mut daemon = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped()).spawn().unwrap();
        struct Daemon(std::process::Child);
        impl Drop for Daemon { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
        let mut address = String::new();
        std::io::BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let _daemon = Daemon(daemon);
        let address = address.trim();
        let incumbent = zbus::blocking::connection::Builder::address(address).unwrap().build().unwrap();
        incumbent.request_name_with_flags(NAME, zbus::fdo::RequestNameFlags::DoNotQueue.into()).unwrap();
        let queued = notification_bus(zbus::blocking::connection::Builder::address(address).unwrap(), Arc::default(), egui::Context::default()).unwrap();
        let proxy = zbus::blocking::fdo::DBusProxy::new(&queued).unwrap();
        assert_eq!(proxy.get_name_owner(NAME.try_into().unwrap()).unwrap().as_str(), incumbent.unique_name().unwrap().as_str());
        incumbent.release_name(NAME).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if proxy.get_name_owner(NAME.try_into().unwrap()).unwrap().as_str() == queued.unique_name().unwrap().as_str() { break; }
            assert!(Instant::now() < deadline, "queued shell never received notification ownership");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
