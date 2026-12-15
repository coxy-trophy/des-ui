//! Private, bounded JSON worker bridge. No credentials enter desktop configuration.
mod visual;
use eframe::egui::{self, RichText};
use serde_json::{Value, json};
use std::{io::{BufRead, BufReader, Read, Write}, path::PathBuf, process::{Child, Command, Stdio}, sync::{mpsc::{self, Receiver, SyncSender}, Arc, atomic::{AtomicBool, Ordering}}};
use crate::{companion_actions::Task, desktop::Desktop, theme::Theme, ui};
use base64::Engine as _;
use std::sync::Mutex;
use std::time::Instant;
use crate::companion_panel::{self, VoiceState};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AudioSource { Input, Output }

struct VoiceLevel {
    source: AudioSource,
    amount: f32,
    received: Instant,
}

impl VoiceLevel {
    fn from_event(event: &Value) -> Option<Self> {
        let source = match event["source"].as_str()? {
            "input" => AudioSource::Input,
            "output" => AudioSource::Output,
            _ => return None,
        };
        let percent = event["level"].as_u64().filter(|value| *value <= 100)?;
        Some(Self { source, amount: percent as f32 / 100.0, received: Instant::now() })
    }
}

const MAX_EVENT: usize = 2 * 1024 * 1024;
struct Bridge { child: Child, tx: SyncSender<Value>, rx: Receiver<Value>, failed: Arc<AtomicBool>, level: Arc<Mutex<Option<VoiceLevel>>> }
impl Bridge {
    fn start(ctx: egui::Context) -> Result<Self, String> {
        let path = worker_path().ok_or("Companion helper missing. Rebuild/install the companion assets.")?;
        let mut child = Command::new("python3").arg(path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| "Could not start Python3 companion helper.")?;
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, commands) = mpsc::sync_channel::<Value>(16);
        let (events, rx) = mpsc::sync_channel(8);
        let failed=Arc::new(AtomicBool::new(false));let writer_failed=failed.clone();let reader_failed=failed.clone();
        let level = Arc::new(Mutex::new(None));
        let audio_level = level.clone();
        std::thread::spawn(move || { while let Ok(value) = commands.recv() { if serde_json::to_writer(&mut stdin, &value).is_err() || stdin.write_all(b"\n").is_err() || stdin.flush().is_err() { writer_failed.store(true,Ordering::Release);break; } } });
        std::thread::spawn(move || {
            let mut reader=BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                let read = std::io::Read::take(&mut reader, (MAX_EVENT + 1) as u64).read_until(b'\n', &mut line);
                if !matches!(read, Ok(n) if n > 0) || line.len() > MAX_EVENT { break; }
                let Ok(value) = serde_json::from_slice::<Value>(&line) else { continue };
                if value["type"] == "voice_level" {
                    // A slow or hidden shell only needs the most recent audio level.
                    if let Some(sample) = VoiceLevel::from_event(&value) {
                        *audio_level.lock().unwrap() = Some(sample);
                    }
                    continue;
                }
                if events.try_send(value).is_err() { break; }
                ctx.request_repaint();
            }
            reader_failed.store(true,Ordering::Release);ctx.request_repaint();
        });
        Ok(Self { child, tx, rx, failed, level })
    }
}
impl Drop for Bridge { fn drop(&mut self) {
    let _=self.tx.try_send(json!({"type":"shutdown","id":0}));
    let deadline=std::time::Instant::now()+std::time::Duration::from_millis(500);
    while std::time::Instant::now()<deadline { if self.child.try_wait().ok().flatten().is_some(){return} std::thread::sleep(std::time::Duration::from_millis(10)); }
    let _=self.child.kill(); let _=self.child.wait();
} }
fn worker_path() -> Option<PathBuf> {
    [if cfg!(debug_assertions) {PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../companion/service.py")}else{PathBuf::from("/usr/local/share/des-ui/companion/service.py")},PathBuf::from("/usr/local/share/des-ui/companion/service.py"),PathBuf::from("/usr/share/des-ui/companion/service.py"),PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../companion/service.py")].into_iter().find(|p|p.is_file())
}
#[derive(Default)]
pub struct Companion {
    /// Whether things may move; off when the desktop is asked to reduce motion.
    pub animate: bool,
    /// Since when a reply has been thought about, while one is.
    thinking_since: Option<std::time::Instant>,
    pub open: bool, pub chat_selected: bool, pub panel_requested: bool, pub settings_requested: bool, bridge: Option<Bridge>, next_id: u64, snapshot: Value, voice: Value,
    input: String, key: String, show_key: bool, model: String, identity: String, memory: String, memory_edit: Option<(i64, String)>, memory_edit_saving: Option<(i64, String)>,
    worker_ready: bool, pending_voice: bool, keep_requested: bool, voice_requested: bool, voice_notice: Option<String>, voice_level: Option<VoiceLevel>, remember_key: Option<bool>,
    capture_requested: bool, capture_pending: Option<u64>, capture_sequence: u64, attachment: Option<ScreenAttachment>, voice_screen_pending: bool,
    error: String, focus: Option<egui::Id>, focus_input: bool, confirm: Option<&'static str>, identity_dirty: bool, social_at: Option<std::time::Instant>,
    social_probe_started: bool, social_probe: Option<Receiver<bool>>,
    desktop_text_request: Option<u64>,
    spoken_update_gate: Option<bool>,
    requested_voice_list: bool,
    desktop_voice_request: Option<u64>,
    desktop_task: Option<Task>,
    terminal_draft: bool,
    wake_allowed: bool,
    pending_wake: Option<u64>,
    project_name: String,
    project_path: String,
    pub job_notices: Vec<(String, bool)>,
    project_request: Option<Value>,
    visual: visual::Visual,
    browser_input_request: Option<Value>,
    browser_input_task: Option<u64>,
    browser_input_ticket: Option<u64>,
}
struct ScreenAttachment { jpeg: String, texture: egui::TextureHandle }

fn browser_input_command(event: &Value, ticket: u64) -> Option<des_common::ipc::Command> {
    use des_common::ipc::{BROWSER_FIELD_BYTES, BROWSER_TITLE_BYTES, Command, browser_input_current};
    let expires = event["expires"].as_u64().filter(|&expires| browser_input_current(expires))?;
    let pid = u32::try_from(event["pid"].as_u64()?).ok().filter(|&pid| pid > 1)?;
    let title = event["title"].as_str()?;
    if title.is_empty() || title.len() > BROWSER_TITLE_BYTES || title.chars().any(char::is_control) {
        return None;
    }
    let text = match &event["text"] {
        Value::Null => None,
        Value::String(text) if text.len() <= BROWSER_FIELD_BYTES && !text.chars().any(char::is_control) =>
            Some(text.clone()),
        _ => return None,
    };
    Some(Command::CompanionBrowserInput { ticket, expires, pid, title: title.to_owned(), text })
}

fn read_capture(shot: &crate::capture::Shot) -> Result<image::RgbImage, String> {
    let size = (shot.width as usize).checked_mul(shot.height as usize).and_then(|v| v.checked_mul(4)).ok_or("Screenshot is too large")?;
    if size == 0 || size > 64 * 1024 * 1024 { return Err("Screenshot is too large".into()); }
    let file = std::fs::File::open(&shot.path).map_err(|_| "Could not read screenshot")?;
    let mut data = Vec::with_capacity(size);
    std::io::Read::take(file, size as u64 + 1).read_to_end(&mut data).map_err(|_| "Could not read screenshot")?;
    if data.len() != size { return Err("Screenshot is incomplete".into()); }
    let image = image::RgbaImage::from_raw(shot.width, shot.height, data).ok_or("Screenshot is invalid")?;
    Ok(image::DynamicImage::ImageRgba8(image).resize(1280, 1280, image::imageops::FilterType::Triangle).to_rgb8())
}

fn encode_capture(resized: &image::RgbImage) -> Result<String, String> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 75).encode_image(resized).map_err(|_| "Could not prepare screenshot")?;
    if bytes.len() > 1_500_000 { return Err("Screenshot is too large to attach".into()); }
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

impl Companion {
    pub fn take_capture_request(&mut self) -> bool { std::mem::take(&mut self.capture_requested) }
    pub fn begin_capture(&mut self) -> u64 {
        self.capture_sequence = self.capture_sequence.wrapping_add(1) & (u64::MAX >> 2);
        let id = (1u64 << 63) | self.capture_sequence;
        self.capture_pending = Some(id);
        id
    }
    pub fn capture_failed(&mut self, id: u64, message: &str) {
        if des_common::visual::view_id(id) { self.visual.receive(id, None); return; }
        if self.capture_pending == Some(id) { self.capture_pending = None; self.error = message.into(); }
    }
    pub fn accepts_capture(id: Option<u64>) -> bool { id.is_some_and(|id| id & (1u64 << 63) != 0) }
    pub fn receive_capture(&mut self, ctx: &egui::Context, shot: crate::capture::Shot) {
        if let Some(id) = shot.request.filter(|id| des_common::visual::view_id(*id)) {
            self.visual.receive(id, Some(shot));
            return;
        }
        let pending = shot.request == self.capture_pending && self.capture_pending.is_some();
        if pending { self.capture_pending = None; }
        let path = std::path::Path::new(&shot.path);
        let result = if pending { (|| -> Result<ScreenAttachment, String> {
            let resized = read_capture(&shot)?;
            let jpeg = encode_capture(&resized)?;
            let preview = image::imageops::thumbnail(&resized, 160, 90);
            let texture = ctx.load_texture("companion-screen-preview", egui::ColorImage::from_rgb([preview.width() as usize, preview.height() as usize], preview.as_raw()), egui::TextureOptions::LINEAR);
            Ok(ScreenAttachment { jpeg, texture })
        })() } else { Err(String::new()) };
        let _ = std::fs::remove_file(path);
        if pending { match result { Ok(image) => { self.attachment = Some(image); self.error.clear(); }, Err(message) => self.error = message } }
    }
    pub fn open(&mut self, ctx: &egui::Context) {
        self.open=true; self.focus=ctx.memory(|m|m.focused()); self.focus_input=true;
        self.chat_selected=true;self.panel_requested=true;
        self.connect(ctx);
        self.send(json!({"type":"status"}));
    }
    /// Prepare an explicit draft; never send terminal content automatically.
    pub fn prepare_terminal_explanation(&mut self, ctx: &egui::Context, output: &str) {
        let remaining = 7000usize.saturating_sub(self.input.chars().count());
        if remaining < 64 { self.open(ctx); self.error = "Draft is full; clear space before adding terminal output.".into(); return; }
        if !self.input.is_empty() { self.input.push_str("\n\n"); }
        self.input.push_str("Explain this terminal output:\n\n");
        self.terminal_draft = true;
        let limit = remaining.saturating_sub(64);
        let mut chars = output.chars();
        self.input.extend(chars.by_ref().take(limit));
        if chars.next().is_some() { self.input.push_str("\n\n[Output truncated]"); }
        self.open(ctx);
    }
    fn codex_voice(&self) -> bool {
        self.snapshot["voice_provider"] == "codex"
    }

    fn voice_settings(&mut self, ui: &mut egui::Ui) {
        let codex = self.codex_voice();
        let mut selected = codex;
        egui::ComboBox::from_label("Voice provider")
            .selected_text(if codex { "Codex · ChatGPT sign-in" } else { "OpenAI API · GPT-Live" })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut selected, false, "OpenAI API · GPT-Live");
                ui.selectable_value(&mut selected, true, "Codex · ChatGPT sign-in");
            });
        if selected != codex {
            self.send(json!({"type":"configure","voice_provider":if selected {"codex"} else {"api"}}));
        }
        if !codex { return; }
        ui.label("Talk to Des with your Codex CLI ChatGPT sign-in. Des uses your existing desktop and screen permissions.");
        if !self.requested_voice_list && self.worker_ready {
            self.requested_voice_list = true;
            self.send(json!({"type":"list_codex_voices"}));
        }
        let saved = self.snapshot["codex_voice"].as_str().unwrap_or("");
        let names = self.snapshot["codex_voices"].as_array();
        let listed = names.is_some_and(|names| names.iter().any(|name| name == saved));
        let mut choice = saved.to_owned();
        egui::ComboBox::from_label("Speaking voice")
            .selected_text(if listed { saved } else { "Provider default" })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut choice, String::new(), "Provider default");
                for name in names.into_iter().flatten().filter_map(Value::as_str) {
                    ui.selectable_value(&mut choice, name.to_owned(), name);
                }
            });
        if choice != saved {
            self.send(json!({"type":"configure","codex_voice":choice}));
        }
        if self.snapshot["voice_list_status"] == "unavailable" {
            ui.label("Voice list unavailable. Check your Codex CLI installation.");
            if ui.button("Refresh voices").clicked() {
                self.send(json!({"type":"list_codex_voices"}));
            }
        }
    }

    /// Companion configuration is owned by Settings, never the conversation overlay.
    pub fn settings_ui(&mut self, ui: &mut egui::Ui, _theme: &Theme) {
        if self.bridge.is_none() && self.error.is_empty() { self.connect(ui.ctx()); self.send(json!({"type":"status"})); }
        ui.style_mut().wrap_mode=Some(egui::TextWrapMode::Wrap);
        if self.model.is_empty() { self.model=self.snapshot["model"].as_str().unwrap_or("gpt-5.6-luna").into(); }
        ui.label(RichText::new("CONNECTION").font(ui::display_bold(13.0)));
        ui.label(if self.snapshot["configured"].as_bool()==Some(true) { "Key available · access checked when you send" } else { "No API key configured" });
        if !self.error.is_empty() {
            ui.label(RichText::new(&self.error).color(ui::CAUTION));
            if ui.button("Reconnect companion worker").clicked() {
                self.bridge=None;
                self.error.clear();
                self.connect(ui.ctx());
            }
        }
        if let Some(message)=self.voice["message"].as_str().filter(|text|!text.is_empty()) {
            ui.label(RichText::new(message).color(ui::CAUTION));
        }
        ui.label("Save the key in your system keyring to restore it automatically after restarting the shell.");
        let credential=self.snapshot["credential_status"].as_str().unwrap_or("loading");
        ui.label(format!("Secure storage: {}",credential.replace('_'," ")));
        let mut remember=self.remember_key.unwrap_or_else(||self.snapshot["remember_key"].as_bool().unwrap_or(true));
        if ui.checkbox(&mut remember,"Remember API key securely").changed(){self.remember_key=Some(remember);}
                let mut enabled=self.snapshot["enabled"].as_bool().unwrap_or(false);let mut social=self.snapshot["social"].as_bool().unwrap_or(false);
                if ui.checkbox(&mut enabled,"Enable companion").changed() {
                    if !enabled { self.stop_desktop(); }
                    self.send(json!({"type":"configure","enabled":enabled}));
                }
                self.voice_settings(ui);
                let mut desktop_enabled = self.snapshot["desktop_enabled"].as_bool().unwrap_or(false);
                if ui.checkbox(&mut desktop_enabled, "Allow desktop actions")
                    .on_hover_text("Open apps, control the desktop, and read or edit files when you ask in Chat or voice.").changed()
                {
                    if !desktop_enabled { self.stop_desktop(); }
                    self.send(json!({"type":"configure","desktop_enabled":desktop_enabled}));
                }
                let mut visual = self.snapshot["visual_enabled"] == true;
                if ui.add_enabled(desktop_enabled, egui::Checkbox::new(&mut visual,"Share screen for visual control"))
                    .on_hover_text("When a requested task needs a picture, send the selected display to your AI provider and allow Des to operate visible controls.").changed() {
                    if !visual { self.visual = visual::Visual::default(); }
                    self.send(json!({"type":"configure","visual_enabled":visual}));
                }
                let mut wake_enabled = self.snapshot["wake_enabled"].as_bool().unwrap_or(false);
                if ui.checkbox(&mut wake_enabled, "Listen for Des").changed() {
                    if !wake_enabled { self.set_wake_gate(false); }
                    self.send(json!({"type":"configure","wake_enabled":wake_enabled}));
                }
                if wake_enabled {
                    ui.label(match self.snapshot["wake_state"].as_str() {
                        Some("unavailable") => "Name detection could not start. Check PipeWire, the PocketSphinx library and its English model.",
                        Some("listening") => "Listening locally. Say Des at the start, middle or end of a request.",
                        Some("heard") => "Des heard you. Capturing the complete request.",
                        _ => "Des listens locally when the desktop is unlocked and voice is available.",
                    });
                }
                if ui.checkbox(&mut social,"Social text approaches").changed(){self.send(json!({"type":"configure","social":social}));}
                if ui.button("Quiet now").clicked(){self.send(json!({"type":"configure","social":false}));}
                ui.separator();
                    ui.label("OpenAI API key");ui.add(egui::TextEdit::singleline(&mut self.key).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center).password(!self.show_key).desired_width(ui.available_width()));ui.checkbox(&mut self.show_key,"Show API key");
                    if ui.button("Remove saved key").clicked(){self.send(json!({"type":"remove_saved_key"}));self.key.clear();self.remember_key=Some(false);}
                    ui.label("Responses model");ui.add(egui::TextEdit::singleline(&mut self.model).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center).desired_width(ui.available_width()));
                    if ui.button("Apply setup").clicked(){let mut setup=json!({"type":"configure","model":self.model,"persist_key":remember});if !self.key.is_empty(){setup["api_key"]=json!(self.key);}self.error.clear();self.send(setup);if self.bridge.is_some(){self.key.clear();}}
                    let mut requests=self.snapshot["daily_requests"].as_u64().unwrap_or(100) as u32;
                    ui.label("Daily text request limit");if ui.add(egui::DragValue::new(&mut requests).range(1..=10000)).changed(){self.send(json!({"type":"configure","daily_requests":requests}));}
                    ui.label(format!("Text requests today: {}",self.snapshot["used_requests"]));
                    ui.label("Identity journal");if ui.add(egui::TextEdit::multiline(&mut self.identity).desired_rows(3).desired_width(ui.available_width())).changed(){self.identity_dirty=true;}if ui.button("Save identity").clicked(){self.send(json!({"type":"identity","text":self.identity}));self.identity_dirty=false;}
                    let identities=self.snapshot["identities"].as_array().cloned().unwrap_or_default();
                    ui.collapsing("Previous identity versions",|ui|{for identity in identities {ui.horizontal_wrapped(|ui|{ui.label(identity["text"].as_str().unwrap_or(""));if ui.button("Restore version").clicked(){self.send(json!({"type":"restore_identity","version":identity["id"]}));self.identity=identity["text"].as_str().unwrap_or("").into();}});}});
                    let mut auto_memory = self.snapshot["auto_memory"].as_bool().unwrap_or(false);
                    if ui.checkbox(&mut auto_memory, "Remember useful details automatically").changed() {
                        self.send(json!({"type":"configure","auto_memory":auto_memory}));
                    }
                    ui.label("Des can use an additional AI request to save everyday preferences and project details from your words in Chat and voice.");
                    if let Some(status) = self.snapshot["auto_memory_status"].as_str().filter(|s| !s.is_empty()) {
                        ui.label(status);
                    }
                    ui.label("Saved memories can be included in AI requests.");
                    ui.label("Remember an approved fact or preference");ui.add(egui::TextEdit::singleline(&mut self.memory).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center).desired_width(ui.available_width()));if ui.button("Remember").clicked()&&!self.memory.trim().is_empty(){self.send(json!({"type":"remember","text":self.memory}));self.memory.clear();}
                    let memories=self.snapshot["memories"].as_array().cloned().unwrap_or_default();
                    if memories.is_empty() { ui.label(RichText::new("No saved memories.").color(ui::SECONDARY)); }
                    for memory in memories {
                        let Some(id)=memory["id"].as_i64() else { continue };
                        if self.memory_edit.as_ref().is_some_and(|(editing,_)|*editing==id) {
                            let mut save=false;let mut cancel=false;
                            let saving=self.memory_edit_saving.is_some();
                            if let Some((_,draft))=&mut self.memory_edit {
                                let width=ui.available_width();
                                ui.add_enabled_ui(!saving, |ui| ui.add_sized(egui::vec2(width, ui::CONTROL_HEIGHT), egui::TextEdit::singleline(draft).margin(eframe::egui::vec2(10.0, 4.0)).vertical_align(eframe::egui::Align::Center).char_limit(1000).hint_text(crate::ui::hint("Memory"))));
                                ui.horizontal_wrapped(|ui| { save=ui.add_enabled(!saving && !draft.trim().is_empty(),egui::Button::new(if saving {"Saving…"} else {"Save memory"})).clicked(); cancel=ui.add_enabled(!saving,egui::Button::new("Cancel")).clicked(); });
                            }
                            if save { if let Some((id,draft))=self.memory_edit.clone() { self.send(json!({"type":"edit_memory","memory_id":id,"text":draft})); if self.bridge.is_some() {self.memory_edit_saving=Some((id,draft.trim().to_owned()));} } }
                            else if cancel { self.memory_edit=None; }
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(memory["text"].as_str().unwrap_or(""));
                                match memory["origin"].as_str() {
                                    Some("voice") => { ui.small("From voice"); }
                                    Some("chat") => { ui.small("From Chat"); }
                                    _ => {}
                                }
                                if ui.button("Edit").clicked() { self.memory_edit=Some((id,memory["text"].as_str().unwrap_or("").to_owned())); }
                                if ui.button("Forget").clicked() { self.send(json!({"type":"forget","memory_id":id})); }
                            });
                        }
                    }
                    for (label,command) in [("Clear conversation","clear"),("Reset identity","reset_identity")] {if ui.button(label).clicked(){self.confirm=Some(command)}}
                    if let Some(command)=self.confirm {ui.label("This removes the selected local history. Continue?");ui.horizontal(|ui|{if ui.button("Confirm removal").clicked(){self.send(json!({"type":command}));self.confirm=None;}if ui.button("Cancel").clicked(){self.confirm=None;}});}


        ui.separator();
        ui.label(RichText::new("PROJECTS").font(ui::display_bold(13.0)));
        ui.label("Register a repository to run Codex jobs in separate worktrees. Des can already discover folders for terminal jobs.");
        if let Some(projects) = self.snapshot["projects"].as_array().cloned() {
            for project in projects {
                let (Some(name), Some(path)) = (project["name"].as_str(), project["path"].as_str()) else { continue };
                ui.horizontal_wrapped(|ui| {
                    ui.label(name).on_hover_text(path);
                    if ui.button("Remove access").clicked() {
                        self.send(json!({"type":"project_remove","name":name}));
                    }
                });
            }
        }
        ui.add(egui::TextEdit::singleline(&mut self.project_name).char_limit(64).hint_text("Project name"));
        ui.add(egui::TextEdit::singleline(&mut self.project_path).char_limit(4096).hint_text("Absolute folder path"));
        let have_project = !self.project_name.trim().is_empty() && !self.project_path.trim().is_empty();
        if ui.add_enabled(have_project, egui::Button::new("Register project")).clicked() {
            self.send(json!({"type":"project_register","name":self.project_name.trim(),"path":self.project_path.trim()}));
        }

        if let Some(jobs) = self.snapshot["project_jobs"].as_array().cloned().filter(|jobs| !jobs.is_empty()) {
            ui.collapsing("Background jobs", |ui| {
                for job in jobs {
                    let (Some(topic), Some(project), Some(state)) = (job["topic"].as_str(),
                        job["project"].as_str(), job["state"].as_str()) else { continue };
                    ui.label(format!("{topic} · {project} · {state}"));
                    ui.horizontal(|ui| {
                        if let Some(path) = job["path"].as_str() {
                            if ui.button("Open worktree").clicked() {
                                crate::files::request(ui.ctx(), PathBuf::from(path));
                            }
                        }
                        if matches!(state, "queued" | "running") && ui.button("Stop job").clicked() {
                            self.send(json!({"type":"project_stop","job":job["id"]}));
                        }
                    });
                }
            });
        }

        if let Some(jobs) = self.snapshot["terminal_jobs"].as_array().cloned().filter(|items| !items.is_empty()) {
            ui.collapsing("Running terminal jobs", |ui| {
                for job in jobs {
                    let (Some(id), Some(topic), Some(state)) = (job["id"].as_i64(), job["topic"].as_str(), job["state"].as_str()) else { continue };
                    ui.push_id(id, |ui| ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{topic} · {state}"));
                        if ui.add_enabled(state != "stopping", egui::Button::new("Stop job")).clicked() {
                            self.send(json!({"type":"stop_terminal_command","command":id}));
                        }
                    }));
                }
            });
        }
        if let Some(items) = self.snapshot["agenda"].as_array().cloned().filter(|items| !items.is_empty()) {
            ui.collapsing("Tasks and reminders", |ui| {
                for item in items {
                    let (Some(id), Some(description)) = (item["id"].as_i64(), item["description"].as_str()) else { continue };
                    ui.push_id(id, |ui| ui.horizontal_wrapped(|ui| {
                        ui.label(description);
                        if ui.button("Cancel").clicked() {
                            self.send(json!({"type":"cancel_reminder","item":id}));
                        }
                    }));
                }
            });
        }
        if let Some(items) = self.snapshot["routines"].as_array().filter(|items| !items.is_empty()) {
            ui.collapsing("Saved routines", |ui| {
                for name in items.iter().filter_map(Value::as_str) { ui.label(name); }
            });
        }
        ui.separator();
        ui.label(RichText::new("SHORTCUTS").font(ui::display_bold(13.0)));
        for (label,id) in [("Text conversation","desktop.companion"),("Summon voice","desktop.voice_companion"),("Keep talking","desktop.companion_keep"),("Mute microphone","desktop.companion_mute"),("Stop voice","desktop.companion_stop"),("Quiet mode","desktop.companion_quiet")] {
            ui.label(crate::shortcuts::hint(ui.ctx(),label,id));
        }
        ui.label("Change these mappings in Keyboard → Shortcuts.");
    }

    fn reset_connection_state(&mut self) {
        self.spoken_update_gate = None;
        self.requested_voice_list = false;
        self.memory_edit_saving=None;self.voice_screen_pending=false;self.desktop_text_request=None;
        self.voice=json!({"state":"off","muted":false});
        self.worker_ready=false;self.keep_requested=false;self.voice_requested=false;self.pending_voice=false;self.voice_level = None;
        if !self.snapshot.is_object() {self.snapshot=json!({});}
        self.snapshot["configured"]=json!(false);
        self.snapshot["voice_active"]=json!(false);
        self.snapshot["busy"]=json!(false);
        self.desktop_task = None;
        self.visual = visual::Visual::default();
        self.browser_input_task = None;
        self.browser_input_request = None;
        self.browser_input_ticket = None;
        self.desktop_text_request = None;
        self.desktop_voice_request = None;
        self.wake_allowed = false;
        self.pending_wake = None;
        self.snapshot["wake_state"] = json!("off");
    }

    fn connect(&mut self, ctx: &egui::Context) {
        if self.bridge.is_none() {
            self.reset_connection_state();
            match Bridge::start(ctx.clone()) {
                Ok(bridge)=>{self.bridge=Some(bridge);self.error.clear();},
                Err(error)=>self.error=error,
            }
        }
    }

    pub fn control(&mut self, action: des_common::ipc::CompanionAction) {
        use des_common::ipc::CompanionAction;
        match action {
            CompanionAction::Keep=>{if self.pending_voice || self.voice_requested {self.keep_requested=true;}else if self.bridge.is_some(){self.send(json!({"type":"voice_keep"}));}},
            CompanionAction::Mute=>{if self.bridge.is_some(){let muted=self.voice["muted"].as_bool().unwrap_or(false);self.send(json!({"type":"voice_mute","muted":!muted}));}},
            CompanionAction::Stop=>{
                self.pending_voice=false;self.voice_requested=false;self.keep_requested=false;
                self.pending_wake = None;
                self.stop_desktop();
                if self.bridge.is_some(){self.send(json!({"type":"voice_stop"}));}
            },
            CompanionAction::Quiet=>{if self.bridge.is_some(){self.send(json!({"type":"configure","social":false}));}},
        }
    }

    pub fn control_from_desktop(&mut self, ctx: &egui::Context, action: des_common::ipc::CompanionAction) {
        if matches!(action, des_common::ipc::CompanionAction::Quiet) && self.bridge.is_none() {
            self.connect(ctx);
        }
        self.control(action);
    }

    pub fn start_voice(&mut self, ctx: &egui::Context) {
        if self.voice_active(){return;}
        self.pending_wake = None;
        self.connect(ctx);
        if self.bridge.is_none() { return; }
        self.voice_level = None;
        self.pending_voice=true;self.keep_requested=false;self.voice_requested=true;self.voice_notice=None;
        self.start_pending_voice();
    }

    fn start_pending_voice(&mut self) {
        if self.pending_voice && self.worker_ready && self.snapshot.is_object() && (self.codex_voice() || self.snapshot["credential_loading"] != true) {
            self.pending_voice = false;
            self.send_voice_start(None);
        }
    }

    pub fn close(&mut self) {
        let active=self.open || self.voice_active() || self.desktop_text_request.is_some();
        self.set_wake_gate(false);
        self.stop_desktop();
        self.pending_voice=false;self.voice_requested=false;self.keep_requested=false;
        self.capture_requested=false;self.capture_pending=None;self.attachment=None;self.voice_screen_pending=false;
        if active && self.bridge.is_some(){self.send(json!({"type":"voice_stop"}));self.send(json!({"type":"cancel"}));}
        self.blur_text();
    }
    fn send(&mut self, mut value: Value) {
        self.next_id=self.next_id.wrapping_add(1); value["id"]=json!(self.next_id);
        if self.bridge.as_ref().is_none_or(|b|b.tx.try_send(value).is_err()) { self.bridge=None;self.reset_connection_state();self.error="Companion is busy or disconnected. Close and reopen to retry.".into(); }
    }

    fn set_wake_gate(&mut self, allowed: bool) {
        if !allowed {
            self.pending_wake = None;
            if self.snapshot["wake_state"] == "heard" {
                self.snapshot["wake_state"] = json!("paused");
            }
        }
        if self.bridge.is_some() && self.wake_allowed != allowed {
            self.wake_allowed = allowed;
            self.send(json!({"type":"wake_gate","allowed":allowed}));
        }
    }

    pub fn allow_spoken_updates(&mut self, allowed: bool) {
        if self.worker_ready && self.bridge.is_some() && self.spoken_update_gate != Some(allowed) {
            self.spoken_update_gate = Some(allowed);
            self.send(json!({"type":"spoken_update_gate","allowed":allowed}));
        }
    }

    pub fn sync_wake(&mut self, desktop_allowed: bool) {
        let allowed = desktop_allowed && self.worker_ready
            && self.snapshot["wake_enabled"].as_bool() == Some(true)
            && self.snapshot["enabled"].as_bool() == Some(true);
        self.set_wake_gate(allowed);
        if let Some(id) = self.pending_wake.take().filter(|_| self.wake_allowed && !self.voice_active()) {
            self.voice_level = None;
            self.voice_notice = None;
            self.voice_requested = true;
            self.send_voice_start(Some(id));
        }
    }

    fn send_voice_start(&mut self, wake_id: Option<u64>) {
        let mut command = json!({"type":"voice_start"});
        if let Some(id) = wake_id {
            command["wake_id"] = json!(id);
        }
        self.send(command);
        if self.bridge.is_some() && self.snapshot["desktop_enabled"].as_bool() == Some(true) {
            self.desktop_voice_request = Some(self.next_id);
        }
    }

    fn desktop_request_eligible(&self, event: &Value) -> bool {
        let client_id = event["client_id"].as_u64();
        client_id.is_some() && self.snapshot["desktop_enabled"].as_bool() == Some(true)
            && match event["source"].as_str() {
                Some("text") => client_id == self.desktop_text_request,
                Some("voice") => client_id == self.desktop_voice_request && self.voice_active(),
                _ => false,
            }
    }

    pub fn authorize_project(&mut self, desktop_available: bool) {
        let Some(event) = self.project_request.take() else { return; };
        let Some(task) = event["task"].as_u64() else { return; };
        let allowed = desktop_available && self.desktop_task.is_none()
            && self.desktop_request_eligible(&event)
            && (event["source"] != "voice" || self.voice["muted"] != true);
        self.visual.task = (allowed && event["visual"] == true).then_some(task);
        self.browser_input_task = (allowed && event["browser_input"] == true).then_some(task);
        self.browser_input_ticket = None;
        if allowed && event["source"] == "text" && event["followup"] != true {
            self.desktop_text_request = None;
        }
        self.send(json!({"type":"project_authorized","task":task,"allowed":allowed}));
    }

    pub fn browser_input_tick(&mut self, desktop: Option<&mut Desktop>, desktop_available: bool) {
        let Some(desktop) = desktop else {
            return;
        };
        for (ticket, accepted) in std::mem::take(&mut desktop.browser_results) {
            if self.browser_input_ticket == Some(ticket) {
                self.browser_input_ticket = None;
                self.send(json!({"type":"browser_input_result","ticket":ticket,"accepted":accepted && desktop_available}));
            }
        }
        let Some(event) = self.browser_input_request.take() else { return; };
        let Some(ticket) = event["ticket"].as_u64() else { return; };
        let authorized = desktop_available && self.browser_input_ticket.is_none()
            && self.browser_input_task.is_some() && self.browser_input_task == event["task"].as_u64()
            && self.desktop_request_eligible(&event)
            && (event["source"] != "voice" || self.voice["muted"] != true);
        if authorized && let Some(command) = browser_input_command(&event, ticket)
            && desktop.send(command).is_ok()
        {
            self.browser_input_ticket = Some(ticket);
            return;
        }
        self.send(json!({"type":"browser_input_result","ticket":ticket,"accepted":false}));
    }

    fn receive_desktop(&mut self, event: &Value) {
        let Some(id) = event["task"].as_u64() else { return; };
        let eligible = self.desktop_request_eligible(event);
        if self.desktop_task.as_ref().is_some_and(|task| task.id == id) {
            return;
        }
        let task = if eligible && self.desktop_task.is_none() {
            if event["source"] == "text" && event["followup"] != true { self.desktop_text_request = None; }
            Task::new(id, &event["actions"])
        } else {
            Err("The desktop request has stopped or is unavailable.")
        };
        match task {
            Ok(task) => {
                if task.will_focus_app() { self.blur_text(); }
                self.desktop_task = Some(task);
            }
            Err(summary) => self.send(json!({"type":"desktop_result","task":id,"summary":summary})),
        }
    }

    fn stop_desktop(&mut self) {
        self.desktop_text_request = None;
        self.desktop_voice_request = None;
        self.visual = visual::Visual::default();
        self.browser_input_task = None;
        self.browser_input_request = None;
        self.browser_input_ticket = None;
        if let Some(task) = self.desktop_task.take() {
            let id = task.id;
            let summary = task.stopped();
            if self.bridge.is_some() {
                self.send(json!({"type":"desktop_result","task":id,"summary":summary,"stopped":true}));
            }
        }
    }

    pub fn desktop_tick(&mut self, ctx: &egui::Context, desktop: Option<&mut Desktop>) {
        let result = self.desktop_task.as_mut().and_then(|task| task.tick(ctx, desktop).map(|summary| (task.id, summary, task.succeeded())));
        if let Some((id, summary, success)) = result {
            self.desktop_task = None;
            self.send(json!({"type":"desktop_result","task":id,"summary":summary,"success":success}));
        }
    }

    pub fn pump(&mut self, ctx: &egui::Context) {
        let events:Vec<_>=self.bridge.as_ref().map(|b|b.rx.try_iter().collect()).unwrap_or_default();
        for event in events { match event["type"].as_str().or(event["event"].as_str()) {
            Some("state")=>{ self.worker_ready=true;let state=event.get("snapshot").cloned().unwrap_or(event); if self.memory_edit_saving.as_ref().is_some_and(|(id,draft)|state["memories"].as_array().is_some_and(|memories|memories.iter().any(|memory|memory["id"].as_i64()==Some(*id) && memory["text"].as_str()==Some(draft.as_str())))) {self.memory_edit_saving=None;self.memory_edit=None;} if self.model.is_empty() {self.model=state["model"].as_str().unwrap_or("gpt-5.6-luna").into();} if !self.identity_dirty{self.identity=state["identity"].as_str().unwrap_or("").into();} self.snapshot=state; },
            Some("voice")=>{
                self.pending_voice=false;self.voice_requested=false;
                if event["state"].as_str()==Some("stopped") {
                    self.voice_screen_pending=false;
                    if let Some(message)=event["message"].as_str().filter(|m|!m.is_empty()) {self.voice_notice=Some(message.into());}
                }
                let ready=matches!(event["state"].as_str(),Some("listening"|"speaking"));
                if matches!(event["state"].as_str(),Some("stopping"|"stopped"|"expired"|"closed"|"error"|"idle")) {
                    self.desktop_voice_request = None;
                    if self.desktop_task.is_some() { self.stop_desktop(); }
                }
                let previous_source = self.audio_source();
                self.voice=event;
                if self.audio_source() != previous_source {
                    self.voice_level = None;
                }
                if ready && self.keep_requested {self.keep_requested=false;self.send(json!({"type":"voice_keep"}));}
            },
            Some("voice_screen_queued")=>{
                self.voice_screen_pending=false;self.attachment=None;
                let message = if self.desktop_voice_request.take().is_some() {
                    "Screen queued. Restart voice to use desktop actions again."
                } else { "Screen queued for the voice backend." };
                self.voice_notice=Some(message.into());
            },
            Some("desktop_request") => self.receive_desktop(&event),
            Some("wake_state") => {
                if let Some(state) = event["state"].as_str() {
                    self.snapshot["wake_state"] = json!(state);
                }
            },
            Some("wake_trigger") if self.wake_allowed => {
                self.pending_wake = event["wake_id"].as_u64();
            },
            Some("desktop_cancel") => {
                if self.desktop_task.as_ref().is_some_and(|task| Some(task.id) == event["task"].as_u64()) {
                    self.desktop_task = None;
                }
            },
            Some("project_request") => self.project_request = Some(event),
            Some("visual_request") => self.visual.request = Some(event),
            Some("browser_input") => self.browser_input_request = Some(event),
            Some("project_notice" | "terminal_attention") => {
                if let Some(message) = event["text"].as_str() {
                    let urgent = event["type"] == "terminal_attention";
                    if urgent || self.job_notices.len() < 8 {
                        self.job_notices.push((message.chars().take(400).collect(), urgent));
                    }
                }
            },
            Some("desktop_voice_result") => {
                if let Some(summary) = event["summary"].as_str() {
                    self.voice_notice = Some(summary.chars().take(360).collect());
                }
            },
            Some("transcript") => {
                let role = event["role"].as_str().unwrap_or("assistant");
                let delta = event["text"].as_str().unwrap_or("");
                if let Some(messages) = self.snapshot["messages"].as_array_mut() {
                    if event["is_new"] == false && messages.last().is_some_and(|m| m["role"] == role) {
                        let last = messages.last_mut().unwrap();
                        let text = last["text"].as_str().unwrap_or("").to_owned() + delta;
                        last["text"] = json!(text.chars().take(8000).collect::<String>());
                    } else {
                        if messages.len() >= 200 { messages.remove(0); }
                        messages.push(json!({"role":role, "text":delta}));
                    }
                }
            }
            Some("reply") if event["proactive"] != true => self.desktop_text_request = None,
            Some("error")=>{
                self.memory_edit_saving=None;self.voice_screen_pending=false;self.desktop_text_request=None;
                let voice_error=self.voice_requested || self.pending_voice;
                self.pending_voice=false;self.voice_requested=false;self.snapshot["busy"]=json!(false);
                self.error=event["message"].as_str().unwrap_or("Companion request failed.").into();
                if voice_error {self.voice_notice=Some(self.error.clone());}
            }, _=>{}
        } }
        if self.bridge.as_mut().is_some_and(|b|b.failed.load(Ordering::Acquire) || b.child.try_wait().ok().flatten().is_some()) { self.bridge=None;self.reset_connection_state();self.error="Companion stopped. Close and reopen to reconnect.".into(); }
        self.start_pending_voice();
        if let Some(sample) = self.bridge.as_ref().and_then(|bridge| bridge.level.lock().unwrap().take()) {
            if Some(sample.source) == self.audio_source() {
                self.voice_level = Some(sample);
            }
        }
        if !self.open { if let Some(id)=self.focus.take(){ctx.memory_mut(|m|m.request_focus(id));} }
    }

    pub fn background_tick(&mut self, ctx: &egui::Context, suppressed: bool) {
        if !self.social_probe_started && self.bridge.is_none() && self.error.is_empty() {
            self.social_probe_started = true;
            let (sender, receiver) = mpsc::channel();
            self.social_probe = Some(receiver);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let enabled = worker_path().and_then(|path| Command::new("python3").arg(path).arg("--social-probe")
                    .env_remove("OPENAI_API_KEY").stdin(Stdio::null()).stderr(Stdio::null()).output().ok())
                    .filter(|output| output.status.success())
                    .map_or(true, |output| match output.stdout.as_slice() { b"no\n" => false, _ => true });
                let _ = sender.send(enabled);
                ctx.request_repaint();
            });
        }
        if let Some(enabled) = self.social_probe.as_ref().and_then(|probe| probe.try_recv().ok()) {
            self.social_probe = None;
            if enabled && self.bridge.is_none() && self.error.is_empty() {
                self.connect(ctx);
                self.send(json!({"type":"status"}));
            }
        }
        if suppressed || self.open { return; }
        let now=std::time::Instant::now();
        if !ctx.input(|i|i.pointer.any_down()) && self.snapshot["enabled"].as_bool()==Some(true)
            && self.snapshot["social"].as_bool()==Some(true)
            && self.social_at.is_none_or(|last|now.duration_since(last).as_secs()>=1800) {
            self.social_at=Some(now);
            self.send(json!({"type":"social","suppressed":false}));
        }
    }

    pub fn voice_active(&self) -> bool {
        self.pending_voice || self.voice_requested || self.snapshot["voice_active"].as_bool().unwrap_or(false)
            || matches!(self.voice["state"].as_str(),Some("connecting"|"listening"|"speaking"|"stopping"))
    }

    fn audio_source(&self) -> Option<AudioSource> {
        match self.voice["state"].as_str() {
            Some("speaking") => Some(AudioSource::Output),
            Some("connecting") if self.voice["capturing"] == true => Some(AudioSource::Input),
            Some("listening") if self.voice["muted"] != true && self.voice["replaying"] != true => Some(AudioSource::Input),
            _ => None,
        }
    }

    fn panel_voice_state(&self) -> VoiceState {
        match self.voice["state"].as_str() {
            Some("stopping") => return VoiceState::Stopping,
            Some("speaking") => return VoiceState::Speaking,
            _ => {}
        }
        if self.voice["capturing"] == true {
            VoiceState::Capturing
        } else if self.pending_voice || self.voice_requested || self.voice["state"] == "connecting" {
            if self.voice["muted"] == true { VoiceState::Muted } else { VoiceState::Connecting }
        } else if self.voice_active() {
            if self.voice["muted"] == true {
                VoiceState::Muted
            } else if self.desktop_task.is_some() || self.voice["working"] == true || self.voice["replaying"] == true {
                VoiceState::Working
            } else {
                VoiceState::Listening
            }
        } else if self.wake_allowed && self.snapshot["wake_state"] == "heard" {
            VoiceState::Heard
        } else if self.worker_ready && (self.codex_voice() || self.snapshot["credential_loading"] != true)
            && (self.snapshot["enabled"] != true || (!self.codex_voice() && self.snapshot["configured"] != true))
        {
            VoiceState::Setup
        } else if matches!(self.voice["reason"].as_str(), Some("expired" | "remote_hangup" | "remote_closed" | "content")) {
            VoiceState::Ended
        } else if !self.error.is_empty() || self.voice["reason"].as_str().is_some_and(|reason| {
            !matches!(reason, "" | "stopped" | "cancelled" | "followup_complete" | "idle")
        }) {
            VoiceState::Unavailable
        } else {
            VoiceState::Ready
        }
    }

    pub fn voice_panel(&mut self, ui: &mut egui::Ui, theme: &Theme, height: f32, animate: bool, allowed: bool) {
        use crate::panels::card_head;
        use des_common::ipc::CompanionAction;

        let state = self.panel_voice_state();
        let muted = self.voice["muted"] == true;
        let active = self.voice_active();
        let live = self.voice["draining"] != true
            && (matches!(self.voice["state"].as_str(), Some("listening" | "speaking"))
                || self.voice["state"] == "connecting" && (self.voice["capturing"] == true || muted));
        let needs_setup = state == VoiceState::Setup;
        card_head(ui, "DES", |ui| {
            let label = ui::text(ui, state.label(), ui::mono(11.0), state.color(theme));
            match state {
                VoiceState::Capturing => { label.on_hover_text("You can speak now. Des is still connecting."); }
                VoiceState::Ended | VoiceState::Unavailable => {
                    if let Some(message) = self.voice["message"].as_str().filter(|message| !message.is_empty())
                        .or_else(|| (!self.error.is_empty()).then_some(self.error.as_str()))
                    {
                        label.on_hover_text(message);
                    }
                }
                _ => {}
            }
        });
        if height > 0.0 {
            let level = self.voice_level.as_ref().map_or(0.0, |sample| {
                sample.amount * (1.0 - sample.received.elapsed().as_secs_f32() / 0.24).max(0.0)
            });
            companion_panel::particles(ui, theme, height, state, level, animate);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().interact_size.y = companion_panel::CONTROLS_HEIGHT;
            ui.spacing_mut().button_padding.x = 4.0;
            let width = ((ui.available_width() - 8.0) / 3.0).floor();
            let button = |ui: &mut egui::Ui, label, enabled, selected| {
                ui.add_enabled(enabled, egui::Button::new(RichText::new(label).font(ui::display_bold(11.0)))
                    .selected(selected).min_size(egui::vec2(width, companion_panel::CONTROLS_HEIGHT)))
            };
            let talk_hint = if needs_setup { "Open Companion Settings" } else { "Start a voice conversation" };
            if button(ui, "Talk", allowed && !active, false).on_hover_text(talk_hint).clicked() {
                if needs_setup { self.settings_requested = true; } else { self.start_voice(ui.ctx()); }
            }
            if button(ui, if muted { "Unmute" } else { "Mute" }, allowed && live, muted)
                .on_hover_text(if muted { "Resume microphone" } else { "Mute microphone" }).clicked()
            {
                self.control(CompanionAction::Mute);
            }
            if button(ui, "Stop", allowed && (active || state == VoiceState::Heard), false)
                .on_hover_text("End the voice conversation").clicked()
            {
                self.control(CompanionAction::Stop);
            }
        });
    }

    /// Text chat occupies the shared bottom panel; it never opens a floating modal.
    pub fn panel_ui(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let rect=ui.max_rect();
        let escaped=self.open && ui.input_mut(|i|i.consume_key(egui::Modifiers::NONE,egui::Key::Escape));
        if escaped {
            self.blur_text();
        }
        let width=ui.available_width();
        let height=ui.available_height();
        ui.style_mut().wrap_mode=Some(egui::TextWrapMode::Wrap);
        if ui.input(|i|i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p|rect.contains(p))) {
            self.open=true;
        }
        let busy=self.snapshot["busy"].as_bool().unwrap_or(false);
        let active=self.voice_active();
        let enabled=self.snapshot["enabled"].as_bool().unwrap_or(false);
        let configured=self.snapshot["configured"].as_bool().unwrap_or(false);
        let loading=self.snapshot["credential_loading"].as_bool().unwrap_or(false);
        let ready=enabled && configured && !busy && !active;
        // What sits between the messages and the field: the attachment, or the reply
        // being thought about.
        let middle=self.attachment.is_some() || self.capture_pending.is_some();
        if busy { self.thinking_since.get_or_insert_with(std::time::Instant::now); } else { self.thinking_since=None; }
        let composer=46.0;
        let message_height=(height-composer-8.0-if middle{32.0}else{0.0}).max(16.0);
        let messages=self.snapshot["messages"].as_array().cloned().unwrap_or_default();
        egui::ScrollArea::vertical().id_salt("companion-chat-history")
            .max_height(message_height).min_scrolled_height(message_height)
            .auto_shrink([false,false]).stick_to_bottom(true).show(ui,|ui|{
                ui.spacing_mut().item_spacing.y=8.0;
                if !self.error.is_empty() { ui.label(RichText::new(&self.error).font(ui::display(12.5)).color(ui::CAUTION)); }
                if let Some(message) = self.voice_notice.as_ref().filter(|message| **message != self.error) {
                    ui.label(RichText::new(message).font(ui::display(12.5)).color(ui::SECONDARY));
                }
                if loading {
                    ui.label(RichText::new("Restoring saved key…").font(ui::mono(11.5)).color(ui::SECONDARY));
                } else if !enabled || !configured {
                    // Not set up: what the companion is, and the one step that is missing.
                    ui.horizontal(|ui|{
                        ui.spacing_mut().item_spacing.x=14.0;
                        let (badge,_)=ui.allocate_exact_size(egui::vec2(40.0,40.0),egui::Sense::hover());
                        ui.painter().rect_filled(badge,11.0,theme.main.gamma_multiply(0.16));
                        let c=badge.center();
                        ui.painter().line(vec![c+egui::vec2(-8.0,-7.0),c+egui::vec2(8.0,-7.0),c+egui::vec2(8.0,4.0),c+egui::vec2(-3.0,4.0),c+egui::vec2(-8.0,8.0),c+egui::vec2(-8.0,-7.0)],egui::Stroke::new(1.6_f32,theme.main));
                        ui.vertical(|ui|{
                            ui.spacing_mut().item_spacing.y=3.0;
                            ui.label(RichText::new("Ask about what is on your screen").font(ui::display_bold(14.5)).color(ui::TEXT));
                            let why=if !enabled{"The companion is off. Turn it on and add a key in its settings."}else{"Add an API key in Companion Settings to send text messages."};
                            ui.label(RichText::new(why).font(ui::mono(11.5)).color(ui::SECONDARY));
                        });
                        let label=if !enabled{"OPEN COMPANION SETTINGS"}else{"ADD A KEY"};
                        if ui::button(ui,theme,label,None,true).clicked() {self.settings_requested=true;self.blur_text();}
                    });
                } else if messages.is_empty() {
                    ui.label(RichText::new("Your conversation lives here. Ask anything about what is on your screen.").font(ui::display(12.5)).color(ui::SECONDARY));
                }
                let bubble=(width*0.66).max(160.0);
                for message in messages.iter().rev().take(40).collect::<Vec<_>>().into_iter().rev() {
                    let user=message["role"].as_str()==Some("user");
                    let text=message["text"].as_str().unwrap_or("");
                    if user {
                        // Yours, at the right.
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min),|ui|{
                            egui::Frame::new().fill(ui::TRACK).corner_radius(egui::CornerRadius{nw:12,ne:12,sw:12,se:4}).inner_margin(egui::Margin::symmetric(12,8)).show(ui,|ui|{
                                ui.set_max_width(bubble);
                                ui.label(RichText::new(text).font(ui::display(13.0)).color(ui::TEXT));
                            });
                        });
                    } else {
                        // The companion's, at the left, under its name, with a way to copy it.
                        ui.vertical(|ui|{
                            ui.spacing_mut().item_spacing.y=4.0;
                            ui.label(RichText::new("COMPANION").font(ui::mono(10.0)).color(theme.main));
                            egui::Frame::new().fill(ui::PANEL).stroke(egui::Stroke::new(1.0_f32,ui::LINE)).corner_radius(egui::CornerRadius{nw:12,ne:12,sw:4,se:12}).inner_margin(egui::Margin::symmetric(12,8)).show(ui,|ui|{
                                ui.set_max_width(bubble);
                                ui.add(egui::Label::new(RichText::new(text).font(ui::display(13.0)).color(ui::TEXT)).wrap());
                            });
                            if !text.is_empty() && ui::button(ui,theme,"COPY",None,false).on_hover_text("Copy this reply").clicked() { ui.ctx().copy_text(text.to_owned()); }
                        });
                    }
                }
                // While a reply is thought about, it takes shape where it will appear:
                // the companion's bubble, its three dots rising in turn.
                if busy {
                    ui.vertical(|ui|{
                        ui.spacing_mut().item_spacing.y=4.0;
                        ui.label(RichText::new("COMPANION").font(ui::mono(10.0)).color(theme.main));
                        ui.horizontal(|ui|{
                            ui.spacing_mut().item_spacing.x=10.0;
                            let (bubble,_)=ui.allocate_exact_size(egui::vec2(60.0,34.0),egui::Sense::hover());
                            let painter=ui.painter();
                            painter.rect_filled(bubble,egui::CornerRadius{nw:12,ne:12,sw:4,se:12},ui::PANEL);
                            painter.rect_stroke(bubble,egui::CornerRadius{nw:12,ne:12,sw:4,se:12},egui::Stroke::new(1.0_f32,ui::LINE),egui::StrokeKind::Inside);
                            let time=ui.input(|i|i.time) as f32;
                            for dot in 0..3 {
                                let (lift,strength)=if self.animate {
                                    let wave=((time*5.0-dot as f32*0.9).sin()*0.5+0.5).powi(2);
                                    (wave*4.0,0.35+0.65*wave)
                                } else {(0.0,0.6)};
                                let at=bubble.center()+egui::vec2((dot as f32-1.0)*11.0,-lift+1.0);
                                painter.circle_filled(at,3.2,theme.main.gamma_multiply(strength));
                            }
                            let seconds=self.thinking_since.map_or(0,|since|since.elapsed().as_secs());
                            let said=self.desktop_task.as_ref().map_or_else(
                                || if seconds<2 {"Thinking".to_string()} else {format!("Thinking · {seconds} s")},
                                |task| task.progress.clone());
                            ui.label(RichText::new(said).font(ui::mono(11.5)).color(ui::SECONDARY));
                            if ui::button(ui,theme,"STOP",None,false).on_hover_text("Stop the current request").clicked() {
                                self.stop_desktop();
                                if self.bridge.is_some() { self.send(json!({"type":"cancel"})); }
                            }
                        });
                    });
                    if self.animate { ui.ctx().request_repaint(); } else { ui.ctx().request_repaint_after(std::time::Duration::from_secs(1)); }
                }
            });
        ui.add_space(4.0);
        let mut remove_attachment = false;
        let mut share_screen = false;
        let mut attach = false;
        if middle {
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                ui.spacing_mut().item_spacing.x=8.0;
                if self.capture_pending.is_some() { ui.label(RichText::new("Capturing the screen…").font(ui::mono(11.5)).color(ui::SECONDARY)); }
                if let Some(attachment) = &self.attachment {
                    egui::Frame::new().stroke(egui::Stroke::new(1.0_f32,ui::LINE_STRONG)).corner_radius(12).inner_margin(egui::Margin::symmetric(8,3)).show(ui,|ui|{
                        ui.spacing_mut().item_spacing.x=8.0;
                        ui.add(egui::Image::new(&attachment.texture).max_size(egui::vec2(36.0,20.0)).corner_radius(3))
                            .on_hover_ui(|ui| { ui.label("Will send to OpenAI with your message"); ui.add(egui::Image::new(&attachment.texture).max_size(egui::vec2(320.0, 180.0))); });
                        ui.add(egui::Label::new(RichText::new(if active {"Screen attached · Share with voice sends it to OpenAI"} else {"Screen attached locally · Send will share it with OpenAI"}).font(ui::mono(11.0)).color(ui::SECONDARY)).truncate());
                        if active {
                            let label=if self.voice_screen_pending {"QUEUING…"} else {"SHARE WITH VOICE"};
                            if ui.add_enabled_ui(!self.voice_screen_pending,|ui|ui::button(ui,theme,label,None,true)).inner.on_hover_text("Send this preview to OpenAI for the current voice conversation").clicked() { share_screen = true; }
                        }
                        if ui.add_enabled_ui(!self.voice_screen_pending,|ui|ui::icon_button(ui,theme,ui::Icon::Close,20.0,false)).inner.on_hover_text("Remove the screen").clicked() { remove_attachment = true; }
                    });
                }
            });
        }
        if remove_attachment { self.attachment = None; }
        if share_screen {
            if let Some(image)=self.attachment.as_ref().map(|attachment|attachment.jpeg.clone()) {
                self.send(json!({"type":"voice_share_screen","image":image}));
                if self.bridge.is_some() {self.voice_screen_pending=true;}
            }
        }
        // The field: attach the screen at its start, send at its end.
        let input_id=egui::Id::new("companion-chat-input");
        let enter=ui.memory(|memory| memory.has_focus(input_id)) && !escaped
            && ui.input_mut(|input| input.modifiers.matches_exact(egui::Modifiers::NONE) && input.consume_key(egui::Modifiers::NONE,egui::Key::Enter));
        let (field,_)=ui.allocate_exact_size(egui::vec2(width,composer),egui::Sense::hover());
        let focused=ui.memory(|memory|memory.has_focus(input_id));
        let usable=enabled && configured;
        ui.painter().rect_filled(field,composer/2.0,ui::PANEL);
        ui.painter().rect_stroke(field,composer/2.0,egui::Stroke::new(1.0_f32,if focused && ui::keyboard_focus_visible(ui.ctx()){theme.main}else if usable{ui::LINE_STRONG}else{ui::LINE}),egui::StrokeKind::Inside);
        let mut row=ui.new_child(egui::UiBuilder::new().max_rect(field.shrink2(egui::vec2(6.0,5.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        row.spacing_mut().item_spacing.x=6.0;
        let can_attach=self.attachment.is_none() && self.capture_pending.is_none() && !self.voice_screen_pending;
        let attach_button=row.add_enabled_ui(can_attach,|ui|ui::icon_button(ui,theme,ui::Icon::Display,32.0,false)).inner;
        attach_button.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,can_attach,"Attach screen"));
        if attach_button.on_hover_text("Attach the screen to your next message").clicked() { attach = true; }
        let text_width=(row.available_width()-36.0-6.0).max(1.0);
        let edit=row.add_sized(egui::vec2(text_width,34.0),
            egui::TextEdit::multiline(&mut self.input).id(input_id).frame(false).desired_rows(1).vertical_align(egui::Align::Center)
                .font(ui::display(13.5)).char_limit(8000).hint_text(crate::ui::hint(if active{"Voice conversation active"}else{"Message…  Shift+Enter for a new line"})));
        if self.focus_input {edit.request_focus();self.focus_input=false;}
        if edit.has_focus() && !escaped {self.open=true;}
        let can_send=ready && !self.input.trim().is_empty();
        let (send_rect,send)=row.allocate_exact_size(egui::vec2(36.0,36.0),if can_send{egui::Sense::click()}else{egui::Sense::hover()});
        send.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,can_send,"Send"));
        row.painter().circle_filled(send_rect.center(),18.0,if can_send{theme.main}else{ui::TRACK});
        let c=send_rect.center();
        let ink=egui::Stroke::new(2.0_f32,if can_send{ui::GROUND}else{ui::LABEL});
        row.painter().line_segment([c-egui::vec2(6.0,0.0),c+egui::vec2(6.0,0.0)],ink);
        row.painter().line(vec![c+egui::vec2(1.0,-5.0),c+egui::vec2(6.0,0.0),c+egui::vec2(1.0,5.0)],ink);
        let send_clicked=send.on_hover_text("Send · Enter").clicked();
        if attach { self.capture_requested = true; }
        if enter {self.focus_input=true;}
        if ready && (send_clicked || enter) && !self.input.trim().is_empty() {
            let text=self.input.clone();
            let desktop = !self.terminal_draft && self.attachment.is_none() && self.snapshot["desktop_enabled"].as_bool() == Some(true);
            let mut command=json!({"type":"send","text":text,"desktop":desktop,
                                   "journal":!self.terminal_draft && self.attachment.is_none()});
            if let Some(attachment) = &self.attachment { command["image"] = json!(attachment.jpeg); }
            self.send(command);
            self.desktop_text_request = (desktop && self.bridge.is_some()).then_some(self.next_id);
            if self.bridge.is_some() {
                self.terminal_draft = false;
                self.input.clear();self.attachment=None;self.snapshot["busy"]=json!(true);
            }
        }
        if !self.open { ui.memory_mut(|m|{if m.focused()==Some(egui::Id::new("companion-chat-input")){m.surrender_focus(egui::Id::new("companion-chat-input"));}}); }
    }

    pub fn select_files(&mut self) {self.chat_selected=false;self.blur_text();}

    pub fn blur_text(&mut self) {self.open=false;self.focus_input=false;}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_explanation_is_a_reviewable_draft_and_is_not_sent() {
        let child = Command::new("python3").args(["-c", "import time; time.sleep(10)"]).spawn().unwrap();
        let (tx, commands) = mpsc::sync_channel(8);
        let (_events, rx) = mpsc::sync_channel(8);
        let bridge = Bridge { child, tx, rx, failed: Arc::new(AtomicBool::new(false)), level: Default::default() };
        let mut companion = Companion { bridge: Some(bridge), input: "Existing draft".into(), ..Default::default() };
        companion.prepare_terminal_explanation(&egui::Context::default(), &"x".repeat(9000));
        assert!(companion.open && companion.input.starts_with("Existing draft\n\nExplain this terminal output:"));
        assert!(companion.input.ends_with("[Output truncated]"));
        assert!(commands.try_iter().all(|command| command["type"] != "send"));
    }
    #[test]
    fn disabled_social_probe_does_not_start_companion_worker() {
        let (send, receive) = mpsc::channel();
        send.send(false).unwrap();
        let mut companion = Companion { social_probe_started:true, social_probe:Some(receive), ..Default::default() };
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| { companion.background_tick(ctx, false); });
        assert!(companion.bridge.is_none());
        assert!(companion.social_probe.is_none());
    }
    #[test]
    fn attachment_keeps_the_composer_visible_in_a_short_panel() {
        let ctx=egui::Context::default(); ui::install_fonts(&ctx,None,None);
        let texture=ctx.load_texture("fixture",egui::ColorImage::new([2,2],egui::Color32::WHITE),egui::TextureOptions::LINEAR);
        let mut companion=Companion {attachment:Some(ScreenAttachment{jpeg:String::new(),texture}),..Default::default()};
        let screen=egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(800.0,140.0));
        let mut input_rect=None;
        for _ in 0..2 { let _=ctx.run(egui::RawInput {screen_rect:Some(screen),..Default::default()},|ctx| {
            egui::CentralPanel::default().show(ctx,|ui|companion.panel_ui(ui,&Theme::load("signal")));
            input_rect=ctx.read_response(egui::Id::new("companion-chat-input")).map(|response|response.rect);
        }); }
        let rect=input_rect.expect("chat input");
        assert!(rect.bottom() <= screen.bottom(), "composer below short panel: {rect:?}");
    }

    #[test]
    fn screen_attachment_is_previewed_and_stale_captures_are_discarded() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.rgba");
        let mut companion = Companion::default();
        let id = companion.begin_capture();
        std::fs::write(&path, [255u8, 0, 0, 255, 0, 255, 0, 255]).unwrap();
        companion.receive_capture(&ctx, crate::capture::Shot { request: Some(id), mode: des_common::ipc::ShotMode::Screen, width: 2, height: 1, window: None, path: path.display().to_string() });
        assert!(!path.exists());
        let encoded = &companion.attachment.as_ref().unwrap().jpeg;
        assert!(base64::engine::general_purpose::STANDARD.decode(encoded).unwrap().starts_with(&[0xff, 0xd8, 0xff]));
        companion.close();
        assert!(companion.attachment.is_none());
        std::fs::write(&path, [0u8; 8]).unwrap();
        companion.receive_capture(&ctx, crate::capture::Shot { request: Some(id), mode: des_common::ipc::ShotMode::Screen, width: 2, height: 1, window: None, path: path.display().to_string() });
        assert!(companion.attachment.is_none());
        assert!(!path.exists());
    }

    #[test]
    fn invalid_screen_capture_is_removed_and_never_attached() {
        let ctx = egui::Context::default(); let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.rgba"); std::fs::write(&path, [0u8; 4]).unwrap();
        let mut companion = Companion::default(); let id = companion.begin_capture();
        companion.receive_capture(&ctx, crate::capture::Shot { request: Some(id), mode: des_common::ipc::ShotMode::Screen, width: 2, height: 2, window: None, path: path.display().to_string() });
        assert!(companion.attachment.is_none()); assert!(!companion.error.is_empty()); assert!(!path.exists());
    }

    #[test]
    fn companion_starts_disabled_and_closing_does_not_start_worker() {
        let mut companion=Companion::default();
        assert!(!companion.open);
        assert!(companion.bridge.is_none());
        assert!(!companion.snapshot["enabled"].as_bool().unwrap_or(false));
        companion.close();
        assert!(companion.bridge.is_none());
    }
    #[test]
    fn explicit_voice_summon_does_not_queue_a_social_request() {
        let child=Command::new("python3").args(["-c","import time; time.sleep(30)"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let (tx,commands)=mpsc::sync_channel(16);let (_events,rx)=mpsc::sync_channel(1);
        let bridge=Bridge {child,tx,rx,failed:Arc::new(AtomicBool::new(false)),level:Default::default()};
        let mut companion=Companion {bridge:Some(bridge),..Default::default()};
        companion.open(&egui::Context::default());companion.snapshot=json!({"credential_loading":false});companion.worker_ready=true;companion.start_voice(&egui::Context::default());companion.pump(&egui::Context::default());
        let commands:Vec<_>=commands.try_iter().map(|c|c["type"].as_str().unwrap().to_owned()).collect();
        assert_eq!(commands,vec!["status","voice_start"]);
    }
    #[test]
    fn saturated_control_queue_destroys_worker_instead_of_leaving_voice_active() {
        let child=Command::new("python3").args(["-c","import time; time.sleep(30)"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let pid=child.id();let (tx,_commands)=mpsc::sync_channel(1);tx.try_send(json!({"type":"status"})).unwrap();let (_events,rx)=mpsc::sync_channel(1);
        let bridge=Bridge {child,tx,rx,failed:Arc::new(AtomicBool::new(false)),level:Default::default()};
        let mut companion=Companion {open:true,bridge:Some(bridge),..Default::default()};
        companion.close();
        assert!(companion.bridge.is_none());assert!(!companion.open);
        assert!(!PathBuf::from(format!("/proc/{pid}")).exists(),"worker survived failed stop delivery");
    }
    #[test]
    fn disconnected_worker_clears_stale_voice_and_key_availability() {
        let child=Command::new("python3").args(["-c","pass"]).spawn().unwrap();
        let (tx,_commands)=mpsc::sync_channel(1);let (_events,rx)=mpsc::sync_channel(1);
        let bridge=Bridge {child,tx,rx,failed:Arc::new(AtomicBool::new(true)),level:Default::default()};
        let mut companion=Companion {bridge:Some(bridge),voice:json!({"state":"listening","muted":true}),snapshot:json!({"voice_active":true,"configured":true,"busy":true}),..Default::default()};
        companion.pump(&egui::Context::default());
        assert!(companion.bridge.is_none());
        assert!(!companion.snapshot["voice_active"].as_bool().unwrap_or(false));
        assert!(!companion.snapshot["configured"].as_bool().unwrap_or(false));
        assert!(!matches!(companion.voice["state"].as_str(),Some("listening"|"connecting"|"stopping")));
    }
    #[test]
    fn setup_can_render_in_settings_without_opening_a_conversation() {
        let ctx=egui::Context::default();
        ui::install_fonts(&ctx,None,None);
        let mut companion=Companion {error:"No worker in this test".into(),..Default::default()};
        let _=ctx.run(Default::default(),|ctx|{egui::CentralPanel::default().show(ctx,|ui|companion.settings_ui(ui,&Theme::load("signal")));});
        assert!(!companion.open);
        assert!(companion.bridge.is_none());
    }
}

#[cfg(test)]
mod panel_revision_tests {
    use super::*;
    #[test]
    #[ignore]
    fn native_chat_preview() {
        use winit::platform::x11::EventLoopBuilderExtX11;
        struct Preview { companion: Companion, frames: usize, output: std::path::PathBuf }
        impl eframe::App for Preview {
            fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                for event in ctx.input(|i| i.events.clone()) {
                    if let egui::Event::Screenshot { image, .. } = event {
                        let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
                        image::save_buffer(&self.output, &bytes, image.size[0] as u32, image.size[1] as u32, image::ColorType::Rgba8).unwrap();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                if self.companion.attachment.is_none() {
                    let texture = ctx.load_texture("preview-screen", egui::ColorImage::new([16, 9], egui::Color32::from_rgb(40, 60, 70)), egui::TextureOptions::LINEAR);
                    self.companion.attachment = Some(ScreenAttachment { jpeg: String::new(), texture });
                }
                egui::CentralPanel::default().frame(egui::Frame::new().fill(ui::GROUND).inner_margin(20.0)).show(ctx, |ui| self.companion.panel_ui(ui, &Theme::load("signal")));
                self.frames += 1;
                if self.frames == 12 { ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default())); }
                ctx.request_repaint();
            }
        }
        let output = std::path::PathBuf::from(std::env::var("DESUI_CHAT_PREVIEW").expect("preview output"));
        let companion = Companion { open: true, chat_selected: true, animate: true, snapshot: json!({"enabled": true, "configured": true, "busy": true, "messages": [
            {"role": "user", "text": "Why is my build failing?"},
            {"role": "assistant", "text": "[The companion's answer, a few lines, with the command it suggests.]"},
            {"role": "user", "text": "And how do I fix the second error?"}]}), ..Default::default() };
        let options = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_inner_size([1240.0, 250.0]), event_loop_builder: Some(Box::new(|builder| { builder.with_x11().with_any_thread(true); })), ..Default::default() };
        eframe::run_native("chat preview", options, Box::new(move |cc| {
            ui::install_fonts(&cc.egui_ctx, None, None);
            crate::apply_style(&cc.egui_ctx, &Theme::load("signal"));
            Ok(Box::new(Preview { companion, frames: 0, output }))
        })).unwrap();
    }
    #[test]
    fn chat_panel_fits_existing_bottom_panel_and_does_not_create_a_modal() {
        for width in [320.0,900.0] {
            let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
            let theme=Theme::load("signal");crate::apply_style(&ctx,&theme);
            let mut companion=Companion {open:true,chat_selected:true,error:"No worker in test".into(),..Default::default()};
            let rect=egui::Rect::from_min_size(egui::pos2(16.0,16.0),egui::vec2(width-32.0,170.0));
            for _ in 0..3 {let _=ctx.run(egui::RawInput {screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(width,240.0))),..Default::default()},|ctx|{
                egui::CentralPanel::default().show(ctx,|ui|{ui.scope_builder(egui::UiBuilder::new().max_rect(rect),|ui|companion.panel_ui(ui,&theme));});
            });}
            assert!(ctx.memory(|m|m.area_rect(egui::Id::new("cursor-companion"))).is_none());
            assert!(companion.open);
        }
    }
    #[test]
    fn escape_releases_chat_keyboard_but_preserves_selected_tab_and_draft() {
        let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
        let mut companion=Companion {open:true,chat_selected:true,input:"Unsent draft".into(),..Default::default()};
        let event=egui::Event::Key {key:egui::Key::Escape,physical_key:None,pressed:true,repeat:false,modifiers:egui::Modifiers::NONE};
        let _=ctx.run(egui::RawInput {events:vec![event],..Default::default()},|ctx|{egui::CentralPanel::default().show(ctx,|ui|companion.panel_ui(ui,&Theme::load("signal")));});
        assert!(!companion.open);assert!(companion.chat_selected);assert_eq!(companion.input,"Unsent draft");
        assert!(!ctx.input(|i|i.key_pressed(egui::Key::Escape)));
    }
}

#[cfg(test)]
mod panel_flow_tests {
    use super::*;
    fn fake_bridge() -> (Bridge,Receiver<Value>,SyncSender<Value>) {
        let child=Command::new("python3").args(["-c","import time; time.sleep(30)"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let (tx,commands)=mpsc::sync_channel(16);let (events,rx)=mpsc::sync_channel(8);
        (Bridge {child,tx,rx,failed:Arc::new(AtomicBool::new(false)),level:Default::default()},commands,events)
    }
    #[test]
    fn name_detection_requires_current_desktop_permission_before_starting_voice() {
        let (bridge, commands, events) = fake_bridge();
        let mut companion = Companion {
            bridge: Some(bridge), worker_ready: true,
            snapshot: json!({"wake_enabled":true,"enabled":true,"configured":true}),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        companion.sync_wake(true);
        assert_eq!(commands.try_recv().unwrap()["allowed"], true);
        events.send(json!({"type":"wake_trigger","wake_id":11})).unwrap();
        companion.pump(&ctx);
        companion.sync_wake(false);
        assert_eq!(commands.try_recv().unwrap()["allowed"], false);
        assert!(commands.try_recv().is_err());
        assert!(!companion.voice_active());

        companion.sync_wake(true);
        assert_eq!(commands.try_recv().unwrap()["allowed"], true);
        events.send(json!({"type":"wake_trigger","wake_id":12})).unwrap();
        companion.pump(&ctx);
        assert!(commands.try_recv().is_err());
        companion.sync_wake(true);
        assert_eq!(commands.try_recv().unwrap()["wake_id"], 12);
        assert!(companion.voice_active());
        assert!(!companion.open);
    }
    #[test]
    fn codex_desktop_requests_require_the_current_voice_client_and_setting() {
        let (bridge, commands, _) = fake_bridge();
        let mut companion = Companion {
            bridge: Some(bridge), worker_ready: true,
            snapshot: json!({"voice_provider":"codex","desktop_enabled":true,"voice_active":true}),
            ..Default::default()
        };
        companion.send_voice_start(None);
        let id = commands.try_recv().unwrap()["id"].clone();
        let request = json!({"source":"voice","client_id":id});
        assert!(companion.desktop_request_eligible(&request));
        assert!(!companion.desktop_request_eligible(&json!({"source":"voice","client_id":999})));
        companion.snapshot["desktop_enabled"] = json!(false);
        assert!(!companion.desktop_request_eligible(&request));
    }

    #[test]
    fn rolling_voice_transcript_keeps_new_speech_after_the_history_fills() {
        let (bridge, _, events) = fake_bridge();
        let history = (0..200).map(|i| json!({"role":"assistant","text":i.to_string()})).collect::<Vec<_>>();
        let mut companion = Companion { bridge: Some(bridge), snapshot: json!({"messages":history}), ..Default::default() };
        let ctx = egui::Context::default();
        events.send(json!({"type":"transcript","role":"user","text":"New","is_new":true})).unwrap();
        events.send(json!({"type":"transcript","role":"user","text":" request","is_new":false})).unwrap();
        companion.pump(&ctx);
        let rows = companion.snapshot["messages"].as_array().unwrap();
        assert_eq!(rows.len(),200);
        assert_eq!(rows[0]["text"],"1");
        assert_eq!(rows.last().unwrap()["text"],"New request");
    }

    #[test]
    fn desktop_tasks_require_a_current_user_request() {
        let (bridge, commands, events) = fake_bridge();
        let mut companion = Companion {
            bridge: Some(bridge), snapshot: json!({"desktop_enabled":true}),
            desktop_text_request: Some(42), ..Default::default()
        };
        let ctx = egui::Context::default();
        let request = json!({"type":"desktop_request", "task":1, "client_id":41, "source":"text",
            "actions":[{"action":"set_volume","app":null,"value":30}]});
        events.send(request.clone()).unwrap();
        companion.pump(&ctx);
        assert!(companion.desktop_task.is_none());
        assert_eq!(commands.try_recv().unwrap()["type"], "desktop_result");
        events.send(json!({ "client_id":42, "type":"desktop_request", "task":2, "source":"text",
            "actions":request["actions"] })).unwrap();
        companion.pump(&ctx);
        assert_eq!(companion.desktop_task.as_ref().unwrap().id, 2);
        companion.close();
        assert!(companion.desktop_task.is_none());
    }
    #[test]
    fn explicit_voice_waits_for_saved_key_load_then_starts_once_without_opening_chat() {
        let (bridge,commands,events)=fake_bridge();
        let mut companion=Companion {bridge:Some(bridge),worker_ready:true,snapshot:json!({"credential_loading":true}),..Default::default()};
        let ctx=egui::Context::default();
        companion.start_voice(&ctx);companion.pump(&ctx);
        assert!(commands.try_recv().is_err());
        events.send(json!({"type":"state","credential_loading":false,"enabled":true,"configured":true})).unwrap();
        companion.pump(&ctx);companion.pump(&ctx);
        assert_eq!(commands.try_iter().map(|c|c["type"].as_str().unwrap().to_owned()).collect::<Vec<_>>(),vec!["voice_start"]);
        assert!(!companion.open);assert!(!companion.chat_selected);
    }
    #[test]
    fn project_request_requires_the_current_user_request_and_an_available_desktop() {
        let (bridge, commands, events) = fake_bridge();
        let mut companion = Companion {
            bridge: Some(bridge), desktop_text_request: Some(42),
            snapshot: json!({"desktop_enabled":true}),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        events.send(json!({"type":"project_request","task":1,"client_id":41,"source":"text"})).unwrap();
        companion.pump(&ctx);
        companion.authorize_project(true);
        assert_eq!(commands.try_recv().unwrap()["allowed"], false);

        events.send(json!({"type":"project_request","task":2,"client_id":42,"source":"text"})).unwrap();
        companion.pump(&ctx);
        companion.authorize_project(false);
        assert_eq!(commands.try_recv().unwrap()["allowed"], false);

        events.send(json!({"type":"project_request","task":3,"client_id":42,"source":"text","followup":true})).unwrap();
        companion.pump(&ctx);
        companion.authorize_project(true);
        assert_eq!(commands.try_recv().unwrap()["allowed"], true);
        assert_eq!(companion.desktop_text_request, Some(42));

        events.send(json!({"type":"project_request","task":4,"client_id":42,"source":"text"})).unwrap();
        companion.pump(&ctx);
        companion.authorize_project(true);
        assert_eq!(commands.try_recv().unwrap()["allowed"], true);
        assert_eq!(companion.desktop_text_request, None);
    }

    #[test]
    fn talk_starts_without_a_status_round_trip_when_credentials_are_ready() {
        let (bridge, commands, _) = fake_bridge();
        let mut companion = Companion {
            bridge: Some(bridge), worker_ready: true,
            snapshot: json!({"enabled":true,"configured":true,"credential_loading":false}),
            ..Default::default()
        };
        companion.start_voice(&egui::Context::default());
        assert_eq!(commands.try_recv().unwrap()["type"], "voice_start");
        assert!(commands.try_recv().is_err());
    }
    #[test]
    fn stopping_during_saved_key_restore_revokes_the_pending_voice_start() {
        let (bridge,commands,events)=fake_bridge();
        let mut companion=Companion {bridge:Some(bridge),worker_ready:true,snapshot:json!({"credential_loading":true}),..Default::default()};
        let ctx=egui::Context::default();
        companion.start_voice(&ctx);
        companion.control(des_common::ipc::CompanionAction::Stop);
        events.send(json!({"type":"state","credential_loading":false,"enabled":true,"configured":true})).unwrap();
        companion.pump(&ctx);
        assert!(!commands.try_iter().any(|c|c["type"]=="voice_start"),"Stop must revoke the earlier voice request");
        assert!(!companion.voice_active());
    }
    #[test]
    fn shift_enter_inserts_a_newline_without_sending() {
        let (bridge,commands,_events)=fake_bridge();
        let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
        let mut companion=Companion {bridge:Some(bridge),open:true,chat_selected:true,focus_input:true,snapshot:json!({"enabled":true,"configured":true}),..Default::default()};
        let screen=egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(800.0,240.0));
        let run=|input, companion:&mut Companion| { let _=ctx.run(input,|ctx| {egui::CentralPanel::default().show(ctx,|ui|companion.panel_ui(ui,&Theme::load("signal")));}); };
        run(egui::RawInput {screen_rect:Some(screen),..Default::default()},&mut companion);
        run(egui::RawInput {screen_rect:Some(screen),events:vec![egui::Event::Text("hello".into())],..Default::default()},&mut companion);
        run(egui::RawInput {screen_rect:Some(screen),modifiers:egui::Modifiers::SHIFT,events:vec![egui::Event::Key {key:egui::Key::Enter,physical_key:None,pressed:true,repeat:false,modifiers:egui::Modifiers::SHIFT}],..Default::default()},&mut companion);
        assert_eq!(companion.input,"hello\n");
        assert!(!commands.try_iter().any(|item|item["type"]=="send"));
    }

    #[test]
    fn enter_sends_the_chat_draft_and_consumes_the_key() {
        let (bridge,commands,_events)=fake_bridge();
        let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
        let mut companion=Companion {bridge:Some(bridge),open:true,chat_selected:true,focus_input:true,snapshot:json!({"enabled":true,"configured":true}),..Default::default()};
        let frame=|ctx:&egui::Context,companion:&mut Companion,events|{
            let _=ctx.run(egui::RawInput {events,screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(800.0,240.0))),..Default::default()},|ctx|{
                egui::CentralPanel::default().show(ctx,|ui|companion.panel_ui(ui,&Theme::load("signal")));
            });
        };
        frame(&ctx,&mut companion,Vec::new());
        frame(&ctx,&mut companion,vec![egui::Event::Text("hello".into())]);
        assert_eq!(companion.input,"hello");
        frame(&ctx,&mut companion,vec![egui::Event::Key {key:egui::Key::Enter,physical_key:None,pressed:true,repeat:false,modifiers:egui::Modifiers::NONE}]);
        let sent=commands.try_iter().find(|c|c["type"]=="send").expect("Enter sends chat");
        assert_eq!(sent["text"],"hello");assert!(companion.input.is_empty());
        assert!(!ctx.input(|i|i.key_pressed(egui::Key::Enter)));
        frame(&ctx,&mut companion,Vec::new());
        frame(&ctx,&mut companion,vec![egui::Event::Text("next draft".into())]);
        assert_eq!(companion.input,"next draft");
    }
}
