//! Native left-dock application controls and secondary-display app chooser.
mod rail_menu;
use rail_menu::{RailMenu, FavoriteDrag};
use crate::{app_icons::IconCache, apps::{self, AppEntry}, theme::Theme, ui::{self}};
use des_common::ipc::{Command, DesktopState, ShelfScope};
use eframe::egui::{self, Align2, Key, Modifiers, Rect, Sense, vec2};

#[cfg(test)]
use eframe::egui::pos2;
use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

#[derive(Debug)]
struct Item { id: Option<String>, label: String, entry: Option<usize>, windows: Vec<usize> }
fn normalized(id: &str) -> String { id.trim().to_lowercase().trim_end_matches(".desktop").to_string() }
pub(crate) fn entry_for(id: &str, entries: &[AppEntry]) -> Option<usize> {
    let key = normalized(id);
    if key.is_empty() { return None; }
    // Prefer the explicit window class over an executable shared by several launchers.
    entries.iter().position(|entry| entry.startup_wm_class.as_deref().is_some_and(|class| normalized(class) == key))
        .or_else(|| entries.iter().position(|entry| normalized(&entry.desktop_id) == key))
        .or_else(|| entries.iter().position(|entry| entry.exec.first().and_then(|exec| std::path::Path::new(exec).file_name()).is_some_and(|exec| normalized(&exec.to_string_lossy()) == key)))
}
/// How bright the attention dot is at `now` (seconds): a slow breath, or steady
/// without animation. Never fades out entirely, so it is always seen.
fn attention_alpha(now: f64, animate: bool) -> f32 {
    if !animate { return 1.0; }
    let phase = (now * std::f64::consts::TAU / 1.6).sin() as f32;
    0.65 + 0.35 * phase
}

#[cfg(test)]
fn items(entries: &[AppEntry],pins:&[String],state:&DesktopState)->Vec<Item>{items_on(entries,pins,state,None)}
fn items_on(entries: &[AppEntry], pins: &[String], state: &DesktopState, display:Option<usize>) -> Vec<Item> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for id in pins {
        if !seen.insert(id.clone()) { continue; }
        let entry = entries.iter().position(|entry| &entry.desktop_id == id);
        result.push(Item { id: Some(id.clone()), label: entry.map_or_else(|| id.trim_end_matches(".desktop").to_string(), |i| entries[i].name.clone()), entry, windows: Vec::new() });
        keys.push(format!("desktop:{id}"));
    }
    for (index, app) in state.apps.iter().enumerate() {
        if display.is_some_and(|screen|app.screen!=screen){continue;}
        let entry = entry_for(&app.app_id, entries);
        let missing_pin = pins.iter().find(|id| !app.app_id.is_empty() && normalized(id) == normalized(&app.app_id));
        let id = entry.map(|i| entries[i].desktop_id.clone()).or_else(|| missing_pin.cloned());
        let key = match &id {
            Some(id) => format!("desktop:{id}"),
            None if !app.app_id.is_empty() => format!("window:{}", normalized(&app.app_id)),
            None => format!("unknown:{index}"),
        };
        if let Some(i) = keys.iter().position(|existing| existing == &key) { result[i].windows.push(index); }
        else {
            keys.push(key);
            result.push(Item { id, label: entry.map_or_else(|| if app.app_id.is_empty() { app.title.clone() } else { app.app_id.clone() }, |i| entries[i].name.clone()), entry, windows: vec![index] });
        }
    }
    result
}

/// Keyboard ownership is transient; the ordinary panel does not capture keys.
#[derive(Default)]
struct Motion {keyboard:bool,closing_keyboard:bool}
impl Motion {
    fn update(&mut self) {self.closing_keyboard=false;}
    fn dismiss(&mut self) {self.closing_keyboard |= self.keyboard;self.keyboard=false;}
}

pub enum Action {
    Command(Command),
    Launch(AppEntry),
    Launcher,
    Unavailable(String),
    Pin(String, bool),
    MovePin(String, bool),
    DropPin { source: String, target: String },
}
#[derive(Default)]
pub struct Output {pub action:Option<Action>,pub overlay:Option<Rect>,pub keyboard:bool}

#[derive(Default)]
pub struct RailOutput {pub output:Output,pub expand:bool}

/// The few readings the collapsed system panel keeps in view, at the foot of the dock.
pub struct Vitals { pub cpu: f32, pub memory: f32, pub failed: usize }

pub struct Dock {
    pub window_shelf: Option<ShelfScope>,
    entries: Vec<AppEntry>,
    scan: Option<Receiver<Vec<AppEntry>>>,
    scanned: Option<Instant>,
    icons: IconCache,
    motion: Motion,
    menu_open: bool,
    selection: usize,
    selection_key: Option<String>,
    revealed_selection: Option<(usize,Option<usize>,u32)>,
    coverage: Option<Rect>,
    search: String,
    expanded: HashSet<String>,
    selected_window: Option<usize>,
    display: usize,
    page: usize,
    composing: bool,
    rail_menu: Option<RailMenu>,
    pending_favorite: Option<String>,
}
impl Default for Dock {
    fn default() -> Self {
        Self { window_shelf:None, entries:Vec::new(), scan:None, scanned:None, icons:IconCache::new(), motion:Motion::default(), menu_open:false, selection:0, selection_key:None, revealed_selection:None, coverage:None, search:String::new(), expanded:HashSet::new(), selected_window:None, display:0, page:0, composing:false, rail_menu:None, pending_favorite:None }
    }
}
impl Dock {
    pub fn reveal_keyboard(&mut self) { self.revealed_selection=None;self.selected_window=None; self.motion.keyboard=true; self.motion.closing_keyboard=false; }
    pub fn dismiss_keyboard(&mut self,ctx:&egui::Context) {
        self.motion.dismiss();self.menu_open=false;self.clear_rail();
        ctx.memory_mut(|m|{m.close_popup();m.surrender_focus(egui::Id::new(("app-panel",self.display)).with("search"));});
    }
    pub fn chooser_has_keyboard(&self) -> bool { self.motion.keyboard || self.motion.closing_keyboard || self.menu_open }
    pub fn captures_keyboard(&self) -> bool { self.chooser_has_keyboard() || self.rail_menu.is_some() }
    /// Underlying shell screens render first, but must not consume dock/menu keys.
    pub fn reserve_keyboard(&self, ctx:&egui::Context) -> Vec<egui::Event> {
        if !self.captures_keyboard() { return Vec::new(); }
        ctx.input_mut(|input| {
            let mut keys=Vec::new();
            input.events.retain(|event| {
                if matches!(event,egui::Event::Ime(_)|egui::Event::Key { .. }|egui::Event::Text(_)|egui::Event::Paste(_)|egui::Event::Copy|egui::Event::Cut) {
                    keys.push(event.clone()); false
                } else { true }
            });
            keys
        })
    }
    pub fn reset(&mut self) { self.motion=Motion::default(); self.menu_open=false; self.coverage=None; self.clear_rail(); }
    fn refresh(&mut self, ctx:&egui::Context) {
        if let Some(scan) = &self.scan {
            match scan.try_recv() {
                Ok(entries) => { self.entries=entries; self.scan=None; self.scanned=Some(Instant::now()); }
                Err(mpsc::TryRecvError::Disconnected) => { self.scan=None; self.scanned=Some(Instant::now()); }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.scan.is_none() && self.scanned.is_none_or(|at| at.elapsed() > Duration::from_secs(30)) {
            let (tx,rx)=mpsc::sync_channel(1);
            let ctx=ctx.clone();
            std::thread::spawn(move || { let _=tx.send(apps::scan()); ctx.request_repaint(); });
            self.scan=Some(rx);
        }
    }
    /// Favorite and running-app dock in the collapsed left column. Blank space is
    /// deliberately left without an interaction target; expansion is click-only.
    pub fn rail_on(&mut self,ui:&mut egui::Ui,state:Option<&DesktopState>,pins:&[String],theme:&Theme,vitals:Option<&Vitals>)->RailOutput {
        let ctx=ui.ctx().clone();self.refresh(&ctx);
        let empty=DesktopState::default();let state=state.unwrap_or(&empty);
        let all=items_on(&self.entries,pins,state,None);
        let body=ui.max_rect();
        let header=(body.height()*0.4).min(164.0);let base_footer=(body.height()*0.3).min(88.0);
        let vitals_height=if vitals.is_some()&&body.height()>=480.0 {78.0}else{0.0};let footer=base_footer+vitals_height;
        let slot=44.0_f32.min((body.height()-header-footer).max(1.0));
        let capacity=((body.height()-header-footer)/slot).floor().max(1.0) as usize;
        let tile=|top:f32,height:f32|Rect::from_min_size(egui::pos2(body.left()+4.0,top),vec2((body.width()-8.0).max(1.0),height.max(1.0)));
        let mut result = RailOutput::default();
        let mut requested_menu = None;
        let mut hovered = None;
        if self.scanned.is_some() {
            if let Some(id) = self.pending_favorite.take() {
                if let Some(item) = all.iter().find(|item| item.id.as_ref() == Some(&id)) {
                    self.rail_click(item, state, &mut requested_menu, &mut result.output);
                }
            }
        }
        let expand=tile(body.top()+4.0,(header-8.0).min(36.0));
        let response=ui.interact(expand,ui.id().with("left-dock-expand"),Sense::click());
        if response.hovered(){ui.painter().rect_filled(expand,ui::CONTROL_RADIUS,theme.tint());}
        ui::paint_icon(ui.painter(),expand.shrink(6.0),ui::Icon::PanelLeft,ui::SECONDARY,false);
        response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,true,"Expand system panel"));
        result.expand=response.on_hover_text("Click to expand the system panel").clicked();
        if header>=80.0 {
            let clock=tile(expand.bottom()+8.0,(header-60.0).max(16.0));
            let response=ui.interact(clock,ui.id().with("left-dock-clock"),Sense::click());
            if response.hovered()||response.has_focus(){ui.painter().rect_filled(clock,ui::CONTROL_RADIUS,theme.tint());}
            crate::panels::collapsed_clock(ui,theme,clock.shrink2(vec2(2.0,4.0)));
            response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,true,"Expand system panel"));
            result.expand|=response.on_hover_text("Click to expand the system panel").clicked();
            let y=body.top()+header-8.0;
            ui.painter().line_segment([egui::pos2(body.left()+12.0,y),egui::pos2(body.right()-12.0,y)],egui::Stroke::new(1.0_f32,ui::LINE));
        }
        for (n,item) in all.iter().take(capacity).enumerate() {
            let rect=tile(body.top()+header+n as f32*slot,(slot-4.0).min(40.0));
            let favorite = item.id.as_ref().filter(|id| pins.contains(id));
            let sense = if favorite.is_some() { Sense::click_and_drag() } else { Sense::click() };
            let response = ui.interact(rect, ui.id().with(("left-running-app",item_key(item))), sense)
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if n > 0 && n == pins.len() {
                let y = rect.top() - 2.0;
                ui.painter().hline(rect.x_range().shrink(5.0), y, egui::Stroke::new(1.0_f32, ui::LINE_STRONG));
            }
            let active=state.focus.is_some_and(|index|item.windows.contains(&index));
            let pending = favorite.is_some() && favorite == self.pending_favorite.as_ref();
            if active || pending || response.hovered() || response.is_pointer_button_down_on() {
                let fill = if response.is_pointer_button_down_on() { theme.main.gamma_multiply(0.28) }
                    else if active || pending { theme.tint() } else { ui::TRACK };
                ui.painter().rect_filled(rect, ui::CONTROL_RADIUS, fill);
            }
            self.icons.paint(ui,Rect::from_center_size(rect.center(),vec2(26.0_f32.min(rect.width()),26.0_f32.min(rect.height()))),item.entry.and_then(|i|self.entries[i].icon.as_deref()));
            if active {ui.painter().rect_filled(Rect::from_min_size(rect.left_top()+vec2(-3.0,5.0),vec2(2.0,(rect.height()-10.0).max(1.0))),1.0,theme.main);}
            if !item.windows.is_empty() { ui.painter().circle_filled(rect.center_bottom()+vec2(0.0,-2.0),1.5,if active{theme.main}else{ui::SECONDARY}); }
            if item.windows.len()>1 {
                let count=if item.windows.len()>9 {"9+".to_owned()}else{item.windows.len().to_string()};
                let width=if item.windows.len()>9 {22.0}else{16.0};
                let badge=Rect::from_min_size(egui::pos2(rect.right()-width,rect.top()),vec2(width,16.0));
                ui.painter().rect_filled(badge,8.0,ui::PANEL);
                ui.painter().rect_stroke(badge,8.0,egui::Stroke::new(1.0_f32,ui::LINE_STRONG),egui::StrokeKind::Inside);
                ui.painter().text(badge.center(),Align2::CENTER_CENTER,count,ui::mono(10.0),ui::TEXT);
            }
            // Attention occupies the opposite corner so it never obscures the count.
            if item.windows.iter().any(|&i|state.apps[i].urgent) {ui.painter().circle_filled(rect.left_top()+vec2(3.0,3.0),2.5,theme.main);}
            let label = format!("{} · {}", item.label, rail_menu::status(item, favorite.is_some(), self.scanned.is_some()));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
            if let Some(id) = favorite {
                response.dnd_set_drag_payload(FavoriteDrag(id.clone()));
                if let Some(drag) = response.dnd_hover_payload::<FavoriteDrag>() {
                    if let Some(source) = pins.iter().position(|pin| pin == &drag.0).filter(|&i| i != n) {
                        let y = if source < n { rect.bottom() } else { rect.top() };
                        ui.painter().hline(rect.x_range(), y, egui::Stroke::new(2.0_f32, theme.main));
                        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                        if response.dnd_release_payload::<FavoriteDrag>().is_some() {
                            result.output.action = Some(Action::DropPin { source: drag.0.clone(), target: id.clone() });
                        }
                    }
                }
            }
            if response.secondary_clicked() {
                requested_menu = Some(RailMenu::Actions(item_key(item)));
            } else if response.clicked() {
                self.rail_click(item, state, &mut requested_menu, &mut result.output);
            }
            if response.hovered() && !ctx.input(|i| i.pointer.any_down()) {
                hovered = Some((rect, item));
            }
        }
        let footer_control=if all.len()>capacity {((base_footer-4.0)/2.0).clamp(1.0,36.0)}else{(base_footer-4.0).clamp(1.0,36.0)};
        if let Some(vitals)=vitals.filter(|_|vitals_height>0.0) {
            let rect=tile(body.bottom()-footer,vitals_height-10.0);
            result.expand|=vitals_corner(ui,theme,rect,vitals);
            let y=rect.bottom()+4.0;
            ui.painter().line_segment([egui::pos2(body.left()+12.0,y),egui::pos2(body.right()-12.0,y)],egui::Stroke::new(1.0_f32,ui::LINE));
        }
        let overflow = tile(body.bottom()-base_footer, footer_control);
        if all.len() > capacity {
            let response = ui.put(overflow, egui::Button::new("···").frame(false));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "More apps"));
            if response.on_hover_text("More apps").clicked() {
                requested_menu = Some(RailMenu::Overflow);
            }
        }
        let launcher=tile(body.bottom()-footer_control-2.0,footer_control);
        let response=ui.interact(launcher,ui.id().with("left-dock-launcher"),Sense::click());
        ui::paint_icon(ui.painter(),launcher.shrink(5.0),ui::Icon::Apps,if response.hovered(){theme.main}else{ui::SECONDARY},false);
        if response.clicked(){self.motion.dismiss();result.output.action=Some(Action::Launcher);}
        response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,true,"Open applications"));response.on_hover_text("Open applications");
        if result.expand || result.output.action.is_some() {
            self.rail_menu = None;
        } else if let Some(request) = requested_menu {
            self.pending_favorite = None;
            self.rail_menu = (self.rail_menu.as_ref() != Some(&request)).then_some(request);
        }
        if let Some(menu) = self.rail_menu.clone() {
            let position = menu.item().and_then(|key| all.iter().position(|item| item_key(item) == key));
            let available = match &menu {
                RailMenu::Overflow => all.len() > capacity,
                RailMenu::Windows(_) => position.is_some_and(|n| all[n].windows.len() >= 2),
                RailMenu::Actions(_) => position.is_some(),
            };
            if available {
                let anchor = position.filter(|n| *n < capacity)
                    .map(|n| tile(body.top()+header+n as f32*slot, (slot-4.0).min(40.0))).unwrap_or(overflow);
                self.show_rail_menu(ui, theme, menu, anchor, &all, position, capacity, pins, state, &mut result.output);
            } else {
                self.rail_menu = None;
            }
        } else if let Some((rect, item)) = hovered {
            if result.output.action.is_none() && !self.motion.keyboard && !ctx.input(|i| i.pointer.any_released()) {
                result.output.overlay = rail_menu::hover_label(ui, rect, item, item.id.as_ref().is_some_and(|id| pins.contains(id)), self.scanned.is_some());
            }
        }
        result.output.keyboard = self.rail_menu.is_some();
        result
    }

    /// Render the desktop application manager in its caller's right panel.
    /// The primary display includes every workspace and display.
    pub fn panel_on(&mut self, display:usize, ui:&mut egui::Ui, state:Option<&DesktopState>, pins:&[String], theme:&Theme, animate:bool)->Output {
        let ctx=ui.ctx().clone();self.display=display; self.refresh(&ctx); self.motion.update();
        let empty=DesktopState::default(); let state=state.unwrap_or(&empty);
        let mut all=items_on(&self.entries,pins,state,if display==0 {None}else{Some(display)});
        all.sort_by_key(|item|item.windows.is_empty());
        let mut query=self.search.trim().to_lowercase();
        all.retain(|item|query.is_empty() || item.label.to_lowercase().contains(&query) || item.windows.iter().any(|&index|state.apps[index].title.to_lowercase().contains(&query)));
        let body=ui.available_rect_before_wrap(); let id=egui::Id::new(("app-panel",display));
        let mut output=Output::default(); let mut popup_area:Option<Rect>=None;
        let mut menu_open=false; let mut key_action=None;
        if let Some(selected)=self.selection_key.as_ref().filter(|_|self.motion.keyboard) {
            if let Some(index)=all.iter().position(|item|item_key(item)==*selected){self.selection=index;}
        }
        self.selection=self.selection.min(all.len().saturating_sub(1));
        let popup_owns_keys=ctx.memory(|memory|memory.any_popup_open());
        if popup_owns_keys && ctx.input_mut(|input|input.consume_key(Modifiers::NONE,Key::Escape)) {
            ctx.memory_mut(|memory|memory.close_popup());
        }
        let mut ime_frame=self.composing;
        for event in ctx.input(|input|input.events.clone()) {if let egui::Event::Ime(ime)=event{ime_frame=true;self.composing=matches!(ime,egui::ImeEvent::Enabled|egui::ImeEvent::Preedit(_));}}
        if self.motion.keyboard && !popup_owns_keys && !ime_frame {
            let (up,down,right,left,enter,escape)=ctx.input_mut(|i|(
                i.consume_key(Modifiers::NONE,Key::ArrowUp),i.consume_key(Modifiers::NONE,Key::ArrowDown),
                i.consume_key(Modifiers::NONE,Key::ArrowRight),i.consume_key(Modifiers::NONE,Key::ArrowLeft),
                i.consume_key(Modifiers::NONE,Key::Enter),i.consume_key(Modifiers::NONE,Key::Escape)));
            if let Some(item)=all.get(self.selection) {
                if right && !item.windows.is_empty(){self.expanded.insert(item_key(item));self.selected_window=Some(0);}
                if left {self.selected_window=None;self.expanded.remove(&item_key(item));}
                if let Some(window)=self.selected_window.as_mut(){
                    *window=(*window).min(item.windows.len().saturating_sub(1));
                    if up {*window=window.saturating_sub(1);}
                    if down {*window=(*window+1).min(item.windows.len().saturating_sub(1));}
                } else {
                    if up {self.selection=self.selection.saturating_sub(1);}
                    if down {self.selection=(self.selection+1).min(all.len().saturating_sub(1));}
                }
            }
            if escape {self.dismiss_keyboard(&ctx);ctx.memory_mut(|m|m.surrender_focus(id.with("search")));}
            if enter {key_action=all.get(self.selection).and_then(|item| {
                if let Some(&index) = self.selected_window.and_then(|n| item.windows.get(n)) {
                    Some(Action::Command(Command::Activate(index)))
                } else {
                    self.panel_activation(display, item, state)
                }
            });}
        }
        let mut close_clicked=false;
        if display>0 {
            // On an extended display: say where what is chosen opens.
            ui.horizontal(|ui| {
                ui::tracked(ui,&format!("OPENS ON DISPLAY {}",display+1),ui::display_bold(12.0),theme.main,2.6);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui| {
                    if ui::keycap(ui,"ESC").on_hover_text("Close").clicked(){close_clicked=true;}
                });
            });
        } else {
            ui.horizontal(|ui| {
                ui::text(ui,"Open apps",ui::display_bold(15.0),ui::TEXT);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui| {
                    if ui::button(ui,theme,"Apps",None,false).on_hover_text("Applications launcher").clicked(){output.action=Some(Action::Launcher);}
                });
            });
        }
        if close_clicked {self.dismiss_keyboard(&ctx);}
        let search_before=self.search.clone();
        let search=ui::search_field(ui,theme,&mut self.search,id.with("search"),"Find app or window");
        if self.search!=search_before {
            self.selection=0;self.selection_key=None;self.selected_window=None;self.page=0;
            query=self.search.trim().to_lowercase();
            all=items_on(&self.entries,pins,state,if display==0{None}else{Some(display)});
            all.sort_by_key(|item|item.windows.is_empty());
            all.retain(|item|query.is_empty() || item.label.to_lowercase().contains(&query) || item.windows.iter().any(|&index|state.apps[index].title.to_lowercase().contains(&query)));
        }
        if search.has_focus(){self.motion.keyboard=true;}
        ui.add_space(5.0);
        let running=all.iter().filter(|item|!item.windows.is_empty()).count();
        ui::text(ui,&format!("{} running · {} pinned",running,all.iter().filter(|item|item.id.as_ref().is_some_and(|id|pins.contains(id))).count()),ui::display(11.0),ui::SECONDARY);
        let reveal=self.motion.keyboard && self.revealed_selection!=Some((self.selection,self.selected_window,body.width().to_bits()));
        let mut rows=Vec::new();
        for (n,item) in all.iter().enumerate() {
            rows.push((n,None));
            if self.expanded.contains(&item_key(item)) {rows.extend((0..item.windows.len()).map(|window|(n,Some(window))));}
        }
        // Applications on the display before this one, which Super O would bring here.
        let bring:Vec<usize>=if display>0 && query.is_empty() {crate::extended::bring_here(state,display).into_iter().take(4).collect()} else {Vec::new()};
        let bring_height=if bring.is_empty(){0.0}else{30.0+bring.len() as f32*(ui::CONTROL_HEIGHT+ui.spacing().item_spacing.y)};
        let capacity=page_capacity(ui.available_height()-bring_height,ui.spacing().item_spacing.y);
        let pages=rows.len().div_ceil(capacity.max(1)).max(1);
        if reveal {if let Some(position)=rows.iter().position(|&(n,window)|n==self.selection && window==self.selected_window){self.page=position/capacity.max(1);}}
        self.page=self.page.min(pages-1);
        if all.is_empty(){ui.label(if query.is_empty(){"No open apps or pinned applications"}else{"No matching apps or windows"});}
        let start=self.page*capacity;
        for &(n,visible_window) in rows.iter().skip(start).take(capacity) {
            let item=&all[n];
            if visible_window.is_none() {
                let (rect,response)=ui.allocate_exact_size(vec2(ui.available_width(),52.0),Sense::click());
                // Stable response IDs allow assistive clients and tests to identify app rows.
                let response=ui.interact(rect,id.with(("app",n)),Sense::click()).union(response);
                response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,ui.is_enabled(),&item.label));
                if response.gained_focus(){self.selection=n;self.selected_window=None;self.motion.keyboard=true;}
                let active=state.focus.is_some_and(|focus|item.windows.contains(&focus));
                let selected=self.motion.keyboard && self.selection==n;
                if response.hovered() || response.has_focus() || selected {ui.painter().rect_filled(rect,4.0,theme.tint());}
                if ui::shows_focus(&response) || selected {ui.painter().rect_stroke(rect,ui::CONTROL_RADIUS,egui::Stroke::new(1.0_f32,theme.main),egui::StrokeKind::Inside);}
                if active {ui.painter().rect_filled(Rect::from_min_size(rect.left_top(),vec2(2.5,rect.height())),1.0,theme.main);}
                let icon=Rect::from_min_size(rect.min+vec2(10.0,10.0),vec2(32.0,32.0));
                self.icons.paint(ui,icon,item.entry.and_then(|i|self.entries[i].icon.as_deref()));
                let label_rect=Rect::from_min_max(rect.min+vec2(51.0,7.0),rect.max-vec2(22.0,20.0));
                let mut child=ui.new_child(egui::UiBuilder::new().max_rect(label_rect));
                child.add(egui::Label::new(egui::RichText::new(&item.label).size(13.0).color(ui::TEXT)).truncate());
                let detail=format!("{}{}",if item.id.as_ref().is_some_and(|id|pins.contains(id)){"Pinned · "}else{""},group_detail(item,state,display));
                response.clone().on_hover_text(format!("{}\n{}",item.label,detail)).on_hover_cursor(egui::CursorIcon::PointingHand);
                let galley=ui.painter().layout_no_wrap(detail,ui::display(10.0),ui::SECONDARY);
                ui.painter().with_clip_rect(rect.shrink(4.0)).galley(rect.min+vec2(51.0,30.0),galley,ui::SECONDARY);
                if item.windows.len()>1 {ui.painter().text(rect.right_center()-vec2(11.0,0.0),Align2::CENTER_CENTER,if self.expanded.contains(&item_key(item)){"⌄"}else{"›"},ui::display(15.0),ui::SECONDARY);}
                if item.windows.iter().any(|&w|state.apps[w].urgent){ui.painter().circle_filled(rect.right_top()+vec2(-9.0,9.0),3.0,theme.main.gamma_multiply(attention_alpha(ctx.input(|i|i.time),animate)));if animate{ctx.request_repaint_after(Duration::from_millis(50));}}

                if response.clicked() {
                    self.selection=n;self.selected_window=None;
                    output.action = self.activation(display, item, state);
                    if output.action.is_none() {
                        let key = item_key(item);
                        if !self.expanded.remove(&key) { self.expanded.insert(key); }
                    }
                }
                if let Some(menu)=response.context_menu(|ui| {
                    ui.label(&item.label);
                    if let Some(entry)=item.entry {if ui.button("Open new window").clicked(){output.action=Some(Action::Launch(self.entries[entry].clone()));ui.close_menu();}}
                    if let Some(pin)=&item.id {
                        let pinned=pins.contains(pin);
                        if ui.button(if pinned{"Unpin application"}else{"Pin application"}).clicked(){output.action=Some(Action::Pin(pin.clone(),!pinned));ui.close_menu();}
                        if let Some(index)=pins.iter().position(|p|p==pin){
                            for (label,enabled,before) in [("Move up",index>0,true),("Move down",index+1<pins.len(),false)] {
                                if ui.add_enabled(enabled,egui::Button::new(label)).clicked(){output.action=Some(Action::MovePin(pin.clone(),before));ui.close_menu();}
                            }
                        }
                    }
                    if !item.windows.is_empty() && ui.button("Show window controls").clicked(){self.expanded.insert(item_key(item));ui.close_menu();}
                    if !item.windows.is_empty() && ui.button("Preview windows").clicked(){output.action=self.panel_activation(display,item,state);ui.close_menu();}
                }){menu_open=true;popup_area=Some(popup_area.map_or(menu.response.rect,|r|r.union(menu.response.rect)));}
            }
                if let Some(window_n)=visible_window {
                    if let Some(&index)=item.windows.get(window_n) {
                        let app=&state.apps[index];
                        ui.horizontal(|ui| {
                            ui.add_space(14.0);
                            let available=(ui.available_width()-ui::CONTROL_HEIGHT-ui.spacing().item_spacing.x).max(10.0);
                            let response=ui::list_button(ui,theme,&format!("{} · W{}{}",app.title,app.workspace+1,if app.screen!=display{format!(" · D{}",app.screen+1)}else{String::new()}),available);
                            if self.motion.keyboard && self.selection==n && self.selected_window==Some(window_n) {
                                ui.painter().rect_stroke(response.rect,3.0,egui::Stroke::new(1.0_f32,theme.main),egui::StrokeKind::Inside);

                            }
                            if response.clicked(){output.action=Some(Action::Command(Command::Activate(index)));}
                            if ui::icon_button(ui,theme,ui::Icon::Close,ui::CONTROL_HEIGHT,false).on_hover_text("Close window").clicked(){output.action=Some(Action::Command(Command::Close(index)));}
                            if let Some(menu)=response.context_menu(|ui| {
                                if ui.button("Activate").clicked(){output.action=Some(Action::Command(Command::Activate(index)));ui.close_menu();}
                                for workspace in 0..des_common::ipc::WORKSPACES {if ui.button(format!("Move to workspace {}",workspace+1)).clicked(){output.action=Some(Action::Command(Command::SendTo(index,workspace)));ui.close_menu();}}
                                if state.screens>1 && ui.button("Move to next display").clicked(){output.action=Some(Action::Command(Command::Move(index)));ui.close_menu();}
                                if app.screen == 0 && ui.button(if app.pinned{"Leave picture in picture"}else{"Picture in picture"}).clicked(){output.action=Some(Action::Command(if app.pinned{Command::Unpin}else{Command::Pin(index)}));ui.close_menu();}
                                if ui.button("Close window").clicked(){output.action=Some(Action::Command(Command::Close(index)));ui.close_menu();}
                            }) {menu_open=true;popup_area=Some(popup_area.map_or(menu.response.rect,|r|r.union(menu.response.rect)));}
                        });
                    }
                }
        }
        if !bring.is_empty() {
            ui.add_space(8.0);
            let from=state.apps[bring[0]].screen;
            ui::tracked(ui,&format!("ON DISPLAY {} · BRING HERE",from+1),ui::display_bold(11.0),ui::SECONDARY,2.2);
            for &index in &bring {
                let app=&state.apps[index];
                let title=if app.title.trim().is_empty(){app.app_id.clone()}else{app.title.clone()};
                let response=ui::list_button(ui,theme,&title,ui.available_width());
                if response.on_hover_text(format!("Move to display {}",display+1)).clicked(){output.action=Some(Action::Command(Command::Move(index)));}
            }
        }
        // Paging owns overflow: footer actions remain inside the side panel.
        let mut requested_page=None;
        ui.horizontal(|ui| {
            let previous=ui.add_enabled_ui(self.page>0,|ui|ui::button(ui,theme,"‹",None,false)).inner.on_hover_text("Previous applications");
            previous.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,self.page>0,"Previous applications"));
            if previous.clicked(){requested_page=Some(self.page-1);}
            ui::text(ui,&format!("{}/{}",self.page+1,pages),ui::mono(10.0),ui::SECONDARY);
            let next=ui.add_enabled_ui(self.page+1<pages,|ui|ui::button(ui,theme,"›",None,false)).inner.on_hover_text("Next applications");
            next.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,self.page+1<pages,"Next applications"));
            if next.clicked(){requested_page=Some(self.page+1);}
        });
        ui.horizontal(|ui| {
            if ui::button(ui, theme, "Terminal", None, false).clicked() {
                let command = if display == 0 { Command::Terminal } else { Command::TerminalOn(display) };
                output.action = Some(Action::Command(command));
            }
            if ui::button(ui,theme,"Overview",None,false).on_hover_text("Show all windows").clicked(){output.action=Some(Action::Command(Command::Overview));}
        });
        if let Some(page)=requested_page {
            self.page=page;
            if let Some(&(app,window))=rows.get(page*capacity) {
                self.selection=app;self.selected_window=window;
                self.selection_key=Some(item_key(&all[app]));
            }
            // Never dispatch a selection from the page that the user just left.
            key_action=None;
            if self.motion.keyboard {search.request_focus();}
        }
        if key_action.is_some(){output.action=key_action;}
        self.revealed_selection=Some((self.selection,self.selected_window,body.width().to_bits()));
        self.selection_key=all.get(self.selection).map(item_key);
        self.menu_open=menu_open;
        if output.action.is_some(){self.motion.dismiss();search.surrender_focus();}
        output.keyboard=self.motion.keyboard || self.menu_open;
        self.coverage=Some(body);
        output.overlay=(output.keyboard || self.motion.closing_keyboard).then(||popup_area.map_or(body,|r|body.union(r)));
        output
    }
}

/// Each application needs 52px plus native spacing; window rows are shorter.
/// The footer keeps its own 74px reservation even with hundreds of windows.
fn page_capacity(height:f32,spacing:f32)->usize {((height-74.0).max(0.0)/(52.0+spacing)).floor() as usize}

fn item_key(item:&Item)->String {item.id.clone().unwrap_or_else(||format!("{}:{:?}",item.label,item.windows))}
fn group_detail(item:&Item,state:&DesktopState,display:usize)->String {
    if item.windows.is_empty(){return "Ready to open".into();}
    let mut places=Vec::new();
    for &index in &item.windows {
        let app=&state.apps[index];
        let label=if app.screen==display{format!("W{}",app.workspace+1)}else{format!("W{} · D{}",app.workspace+1,app.screen+1)};
        if !places.contains(&label){places.push(label);}
    }
    format!("{} {} · {}",item.windows.len(),if item.windows.len()==1{"window"}else{"windows"},places.join(", "))
}

impl Dock {
    /// None asks the caller to show the complete title list on its own surface.
    fn activation(&self, display: usize, item: &Item, state: &DesktopState) -> Option<Action> {
        match item.windows.as_slice() {
            [] => Some(item.entry.map_or_else(|| Action::Unavailable(item.label.clone()), |i| Action::Launch(self.entries[i].clone()))),
            [window] => Some(Action::Command(Command::Activate(*window))),
            _ => {
                let support = self.window_shelf?;
                let scope = if display == 0 && support == ShelfScope::AllDisplays {
                    None
                } else {
                    Some(display)
                };
                let mut ids = Vec::new();
                for &index in &item.windows {
                    let app = state.apps.get(index)?;
                    if scope.is_some_and(|local| app.screen != local) { return None; }
                    if !ids.contains(&app.app_id) { ids.push(app.app_id.clone()); }
                }
                let command = Command::AppWindows(scope, ids);
                // The wire format bounds each ID as well as the whole request.
                Command::decode(&command.encode()).map(Action::Command)
            }
        }
    }

    fn panel_activation(&mut self, display: usize, item: &Item, state: &DesktopState) -> Option<Action> {
        let action = self.activation(display, item, state);
        if action.is_none() { self.expanded.insert(item_key(item)); }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use des_common::ipc::{AppInfo, Place};
    fn entry(id:&str, class:Option<&str>) -> AppEntry {
        AppEntry { name: id.trim_end_matches(".desktop").into(), desktop_id:id.into(), icon:None, startup_wm_class:class.map(str::to_string), exec:vec![id.trim_end_matches(".desktop").into()], terminal:false, categories: Vec::new() }
    }
    fn window(id:&str, title:&str) -> AppInfo {
        AppInfo { app_id:id.into(), title:title.into(), screen:0, place:Place::Main, workspace:0, pinned:false,urgent:false, dialog: false }
    }
    #[test]
    fn a_favorite_clicked_during_the_initial_scan_opens_once_when_resolved() {
        let ctx = egui::Context::default();
        crate::ui::install_fonts(&ctx, None, None);
        let pins = vec!["editor.desktop".to_string()];
        let state = DesktopState::default();
        let mut dock = Dock::default();
        let (send, receive) = mpsc::sync_channel(1);
        dock.scan = Some(receive);
        let mut output = Output::default();
        let unresolved = items_on(&[], &pins, &state, None);
        dock.rail_click(&unresolved[0], &state, &mut None, &mut output);
        assert!(output.action.is_none());
        send.send(vec![entry(&pins[0], None)]).unwrap();
        let mut launches = Vec::new();
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let result = dock.rail_on(ui, Some(&state), &pins, &Theme::load("signal"), None);
                    if let Some(Action::Launch(app)) = result.output.action { launches.push(app.desktop_id); }
                });
            });
        }
        assert_eq!(launches, pins);
    }

    #[test]
    fn grouped_click_uses_all_aliases_and_never_shows_a_partial_shelf() {
        let pins = vec!["editor.desktop".to_string()];
        let mut state = DesktopState { screens: 2, apps: vec![
            window("Editor", "Draft"), window("editor.desktop", "Preferences"),
            window("", "Unnamed A"), window("", "Unnamed B"),
        ], ..Default::default() };
        state.apps[1].screen = 1;
        state.apps[1].dialog = true;
        let all = items_on(&[], &pins, &state, None);
        assert_eq!(all[0].windows, [0, 1]);
        assert_eq!(all[1].windows, [2]);
        assert_eq!(all[2].windows, [3]);
        let mut dock = Dock::default();
        for support in [None, Some(ShelfScope::Local), Some(ShelfScope::AllDisplays)] {
            dock.window_shelf = support;
            let mut menu = None;
            let mut output = Output::default();
            dock.rail_click(&all[0], &state, &mut menu, &mut output);
            if support == Some(ShelfScope::AllDisplays) {
                assert!(menu.is_none());
                assert!(matches!(output.action, Some(Action::Command(Command::AppWindows(None, ids)))
                    if ids == ["Editor", "editor.desktop"]));
            } else {
                assert!(output.action.is_none());
                assert!(matches!(menu, Some(RailMenu::Windows(_))));
            }
        }
        state.apps[0].screen = 1;
        assert!(matches!(dock.activation(1, &all[0], &state),
            Some(Action::Command(Command::AppWindows(Some(1), ids))) if ids.len() == 2));
        state.apps[0].app_id = "x".repeat(513);
        assert!(dock.panel_activation(1, &all[0], &state).is_none());
        assert!(dock.expanded.contains(&item_key(&all[0])));
    }

    #[test]
    fn the_attention_dot_breathes_but_never_vanishes(){
        assert_eq!(attention_alpha(12.3,false),1.0);
        let samples:Vec<f32>=(0..32).map(|i| attention_alpha(i as f64*0.05,true)).collect();
        assert!(samples.iter().all(|a| (0.29..=1.01).contains(a)));
        assert!(samples.iter().cloned().fold(f32::MAX,f32::min) < 0.4 && samples.iter().cloned().fold(0.0,f32::max) > 0.95);
    }
    #[test]
    fn display_docks_keep_shared_pins_but_only_their_own_window_indices(){
        let state=DesktopState{screens:2,apps:vec![
            des_common::ipc::AppInfo{app_id:"browser".into(),title:"Primary".into(),screen:0,place:des_common::ipc::Place::Main,workspace:0,pinned:false,urgent:false, dialog: false},
            des_common::ipc::AppInfo{app_id:"browser".into(),title:"Secondary".into(),screen:1,place:des_common::ipc::Place::Main,workspace:0,pinned:false,urgent:false, dialog: false},
        ],..Default::default()};
        let pins=vec!["browser.desktop".into()];
        let primary=items_on(&[],&pins,&state,Some(0));let secondary=items_on(&[],&pins,&state,Some(1));
        assert_eq!(primary.len(),1);assert_eq!(secondary.len(),1);
        assert_eq!(primary[0].windows,[0]);assert_eq!(secondary[0].windows,[1]);
        assert_eq!(primary[0].id,secondary[0].id);
    }





    #[test]
    fn keyboard_dismissal_releases_capture_on_next_frame_without_visibility_state() {
        let mut motion=Motion::default();motion.keyboard=true;
        motion.dismiss();assert!(!motion.keyboard);assert!(motion.closing_keyboard);
        motion.update();assert!(!motion.keyboard);assert!(!motion.closing_keyboard);
    }
    #[test]
    fn matches_real_app_identity_without_guessing_from_titles() {
        let entries = vec![entry("org.example.Editor.desktop", Some("EditorClass")),entry("firefox.desktop",None)];
        assert_eq!(entry_for("org.example.Editor",&entries),Some(0));
        assert_eq!(entry_for("editorclass",&entries),Some(0));
        assert_eq!(entry_for("Firefox",&entries),Some(1));
        assert_eq!(entry_for("",&entries),None);
        assert_eq!(entry_for("firefox - private document",&entries),None);
    }
    #[test]
    fn pins_keep_order_and_running_windows_group_without_duplicates() {
        let entries=vec![entry("firefox.desktop",None),entry("editor.desktop",Some("Editor"))];
        let state=DesktopState { apps:vec![window("Firefox","one"),window("firefox","two"),window("Editor","three"),window("","unknown")],..Default::default() };
        let pins=vec!["editor.desktop".into(),"firefox.desktop".into(),"editor.desktop".into(),"removed.desktop".into()];
        let all=items(&entries,&pins,&state);
        assert_eq!(all.len(),4);
        assert_eq!(all[0].id.as_deref(),Some("editor.desktop"));
        assert_eq!(all[0].windows,vec![2]);
        assert_eq!(all[1].windows,vec![0,1]);
        assert_eq!(all[2].entry,None);
        assert_eq!(all[2].id.as_deref(),Some("removed.desktop"));
        assert_eq!(all[3].windows,vec![3]);
    }


}


#[cfg(test)]
mod shelf_behavior_tests {
    use super::*;
    use des_common::ipc::{AppInfo,Place};
    #[test]
    fn clicking_a_group_opens_a_chooser_instead_of_advancing_the_focused_window() {
        let app=|id:&str,title:&str,workspace|AppInfo{app_id:id.into(),title:title.into(),workspace,screen:0,place:Place::Main,pinned:false,urgent:false, dialog: false};
        let state=DesktopState{apps:vec![app("browser","First",0),app("browser-beta","Second",3)],focus:Some(0),..Default::default()};
        let group=Item{id:None,label:"Browser".into(),entry:None,windows:vec![0,1]};
        let dock = Dock { window_shelf: Some(ShelfScope::Local), ..Default::default() };
        assert!(matches!(dock.activation(0,&group,&state),Some(Action::Command(Command::AppWindows(Some(0),ids))) if ids==["browser","browser-beta"]));
        let single=Item{windows:vec![1],..group};
        assert!(matches!(dock.activation(0,&single,&state),Some(Action::Command(Command::Activate(1)))));
    }

}

#[cfg(test)]
mod right_panel_tests {
    use super::*;
    use des_common::ipc::{AppInfo,Place};
    fn window(id:&str,title:&str)->AppInfo {AppInfo{app_id:id.into(),title:title.into(),screen:0,workspace:0,place:Place::Main,pinned:false,urgent:false, dialog: false}}
    #[test]
    fn pages_fit_short_panels_and_keep_footer_reachable() {
        for width in [192.0,240.0,340.0] {for height in [240.0,320.0,480.0] {
            let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
            let mut dock=Dock::default();dock.scanned=Some(Instant::now());
            let pins=(0..100).map(|n|format!("app-{n}.desktop")).collect::<Vec<_>>();
            let screen=Rect::from_min_size(pos2(0.0,0.0),vec2(width,height));
            let _=ctx.run(egui::RawInput{screen_rect:Some(screen),..Default::default()},|ctx|{
                egui::CentralPanel::default().show(ctx,|ui|{
                    dock.panel_on(0,ui,None,&pins,&Theme::load("signal"),false);
                    assert!(ui.min_rect().bottom()<=screen.bottom(),"footer exceeded {width}×{height}: {:?}",ui.min_rect());
                    assert!(ui.min_rect().right()<=screen.right(),"footer exceeded narrow panel");
                });
            });
            assert!(ctx.read_response(egui::Id::new(("app-panel",0usize)).with(("app",99usize))).is_none(),"off-page apps should not be rendered");
        }}
    }
    #[test]
    fn expanded_window_controls_fit_and_keep_shared_hit_targets() {
        for width in [192.0, 240.0, 300.0, 340.0] {
            let ctx=egui::Context::default(); ui::install_fonts(&ctx,None,None); ctx.enable_accesskit();
            let mut dock=Dock::default(); dock.scanned=Some(Instant::now());
            let state=DesktopState{apps:vec![window("browser","A long browser window title that must truncate"),window("browser","Second window")],..Default::default()};
            dock.expanded.insert(item_key(&items_on(&[],&[],&state,None)[0]));
            let screen=Rect::from_min_size(pos2(0.0,0.0),vec2(width,600.0));
            let rendered=ctx.run(egui::RawInput{screen_rect:Some(screen),..Default::default()},|ctx|{
                egui::CentralPanel::default().show(ctx,|ui|{
                    dock.panel_on(0,ui,Some(&state),&[],&Theme::load("signal"),false);
                    assert!(ui.min_rect().right()<=screen.right(),"expanded controls overflow at {width}");
                });
            });
            let tree=rendered.platform_output.accesskit_update.unwrap();
            let close=tree.nodes.iter().filter_map(|(_,node)|(node.label()==Some("Close")).then(||node.bounds()).flatten()).collect::<Vec<_>>();
            assert_eq!(close.len(),2);
            for bounds in close {assert_eq!(bounds.x1-bounds.x0,ui::CONTROL_HEIGHT as f64);assert_eq!(bounds.y1-bounds.y0,ui::CONTROL_HEIGHT as f64);}
        }
    }

    #[test]
    fn next_page_then_enter_activates_the_visible_app_or_expanded_window() {
        fn frame(dock:&mut Dock,ctx:&egui::Context,state:&DesktopState,events:Vec<egui::Event>)->(Output,egui::FullOutput) {
            let mut picked=Output::default();
            let rendered=ctx.run(egui::RawInput{screen_rect:Some(Rect::from_min_size(pos2(0.0,0.0),vec2(240.0,320.0))),events,..Default::default()},|ctx|{
                egui::CentralPanel::default().show(ctx,|ui|{picked=dock.panel_on(0,ui,Some(state),&[],&Theme::load("signal"),false);});
            });
            (picked,rendered)
        }
        for expanded in [false,true] {
            let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);ctx.enable_accesskit();
            let mut dock=Dock::default();dock.scanned=Some(Instant::now());dock.reveal_keyboard();
            let state=DesktopState{apps:(0..20).map(|n|window(&if expanded{"browser".into()}else{format!("app-{n}")},&format!("Window {n}"))).collect(),..Default::default()};
            if expanded {dock.expanded.insert(item_key(&items_on(&[],&[],&state,None)[0]));}
            ctx.memory_mut(|memory|memory.request_focus(egui::Id::new(("app-panel",0usize)).with("search")));
            let (_,rendered)=frame(&mut dock,&ctx,&state,vec![]);
            let tree=rendered.platform_output.accesskit_update.expect("accessibility tree");
            let bounds=tree.nodes.iter().find_map(|(_,node)|(node.label()==Some("Next applications")).then(||node.bounds()).flatten()).expect("next page button");
            let point=pos2(((bounds.x0+bounds.x1)*0.5) as f32,((bounds.y0+bounds.y1)*0.5) as f32);
            frame(&mut dock,&ctx,&state,vec![egui::Event::PointerMoved(point),egui::Event::PointerButton{pos:point,button:egui::PointerButton::Primary,pressed:true,modifiers:Modifiers::NONE}]);
            frame(&mut dock,&ctx,&state,vec![egui::Event::PointerButton{pos:point,button:egui::PointerButton::Primary,pressed:false,modifiers:Modifiers::NONE}]);
            assert_eq!(dock.page,1,"Next must change the visible page");
            let destination=if expanded {dock.selected_window.expect("page starts with an expanded window")} else {dock.selection};
            assert!(destination>0,"selection must leave the old page");
            let enter=egui::Event::Key{key:Key::Enter,physical_key:None,pressed:true,repeat:false,modifiers:Modifiers::NONE};
            let (picked,_)=frame(&mut dock,&ctx,&state,vec![enter]);
            assert!(matches!(picked.action,Some(Action::Command(Command::Activate(index))) if index==destination),"Enter must activate the destination page selection");
        }
    }
    #[test]
    fn page_budget_reserves_footer_and_scales_with_height() {
        assert_eq!(page_capacity(35.0,8.0),0);
        assert_eq!(page_capacity(194.0,8.0),2);
        for height in [100.0,200.0,400.0,800.0] {assert!(page_capacity(height,8.0) as f32*60.0+74.0<=height);}
    }
    #[test]
    fn native_rows_fit_narrow_and_wide_panels_without_idle_overlay() {
        for width in [192.0, 240.0, 340.0] {
            let ctx=egui::Context::default(); ui::install_fonts(&ctx,None,None);
            let mut dock=Dock::default(); dock.scanned=Some(Instant::now());
            let pins=vec!["one.desktop".into(),"two.desktop".into()];
            let _=ctx.run(egui::RawInput {screen_rect:Some(Rect::from_min_size(pos2(0.0,0.0),vec2(width,600.0))),..Default::default()},|ctx| {
                egui::CentralPanel::default().show(ctx,|ui| {
                    let output=dock.panel_on(0,ui,None,&pins,&Theme::load("signal"),false);
                    assert!(output.overlay.is_none()); assert!(!output.keyboard);
                });
            });
            let first=ctx.read_response(egui::Id::new(("app-panel",0usize)).with(("app",0usize))).unwrap();
            let second=ctx.read_response(egui::Id::new(("app-panel",0usize)).with(("app",1usize))).unwrap();
            assert_eq!(first.rect.height(),52.0); assert!(first.rect.width()<=width);
            assert!(second.rect.top()>=first.rect.bottom());
        }
    }    #[test]
    fn primary_groups_every_screen_and_details_expose_location() {
        let state=DesktopState{apps:vec![window("browser","one"),AppInfo{screen:1,workspace:3,..window("browser","two")}],screens:2,..Default::default()};
        let all=items_on(&[],&[],&state,None);
        assert_eq!(all.len(),1); assert_eq!(all[0].windows,[0,1]);
        assert!(group_detail(&all[0],&state,0).contains("2 windows"));
        assert!(group_detail(&all[0],&state,0).contains("D2"));
    }
    #[test]
    fn keyboard_escape_is_reserved_then_releases_without_an_action() {
        let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
        let mut dock=Dock::default();dock.scanned=Some(Instant::now());dock.reveal_keyboard();
        let input=egui::RawInput{events:vec![egui::Event::Key{key:Key::Escape,physical_key:None,pressed:true,repeat:false,modifiers:Modifiers::NONE}],..Default::default()};
        let _=ctx.run(input,|ctx|{
            let reserved=dock.reserve_keyboard(ctx);assert_eq!(reserved.len(),1);
            assert!(!ctx.input(|i|i.events.iter().any(|e|matches!(e,egui::Event::Key{..}))));
            ctx.input_mut(|i|i.events.extend(reserved));
            egui::CentralPanel::default().show(ctx,|ui|{
                let output=dock.panel_on(0,ui,None,&[],&Theme::load("signal"),false);
                assert!(!output.keyboard);assert!(output.action.is_none());
            });
        });
    }
    #[test]
    fn stale_keyboard_selection_is_bounded_by_search_results() {
        let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
        let mut dock=Dock::default();dock.scanned=Some(Instant::now());dock.reveal_keyboard();
        dock.selection=999;dock.search="missing".into();
        let _=ctx.run(Default::default(),|ctx|{
            egui::CentralPanel::default().show(ctx,|ui|{dock.panel_on(0,ui,None,&["browser.desktop".into()],&Theme::load("signal"),false);});
        });
        assert_eq!(dock.selection,0);
    }

    #[test]
    fn keyboard_selects_an_expanded_window_without_cycling_the_app() {
        let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
        let mut dock=Dock::default();dock.scanned=Some(Instant::now());dock.reveal_keyboard();
        let state=DesktopState{apps:vec![window("browser","one"),window("browser","two")],..Default::default()};
        let events=[Key::ArrowRight,Key::ArrowDown,Key::Enter].into_iter().map(|key|egui::Event::Key{key,physical_key:None,pressed:true,repeat:false,modifiers:Modifiers::NONE}).collect();
        let _=ctx.run(egui::RawInput{events,..Default::default()},|ctx|{
            egui::CentralPanel::default().show(ctx,|ui|{
                let output=dock.panel_on(0,ui,Some(&state),&[],&Theme::load("signal"),false);
                assert!(matches!(output.action,Some(Action::Command(Command::Activate(1)))));
            });
        });
    }
    #[test]
    fn long_vertical_list_pages_keyboard_selection_into_panel() {
        let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
        let mut dock=Dock::default();dock.scanned=Some(Instant::now());dock.reveal_keyboard();dock.selection=127;
        let pins=(0..128).map(|n|format!("app-{n}.desktop")).collect::<Vec<_>>();
        let screen=Rect::from_min_size(pos2(0.0,0.0),vec2(240.0,480.0));
        for n in 0..4 {let _=ctx.run(egui::RawInput{screen_rect:Some(screen),time:Some(n as f64*0.1),..Default::default()},|ctx|{
            egui::CentralPanel::default().show(ctx,|ui|{dock.panel_on(0,ui,None,&pins,&Theme::load("signal"),false);});
        });}
        let row=ctx.read_response(egui::Id::new(("app-panel",0usize)).with(("app",127usize))).unwrap();
        assert!(screen.intersects(row.rect),"last app must be reachable: {:?}",row.rect);
    }

    #[test]
    fn popup_owns_navigation_and_escape_returns_to_app_list() {
        let ctx=egui::Context::default();ui::install_fonts(&ctx,None,None);
        let mut dock=Dock::default();dock.scanned=Some(Instant::now());dock.reveal_keyboard();
        let pins=vec!["one.desktop".into(),"two.desktop".into()];
        let popup=egui::Id::new("test-app-popup");
        let events=[Key::ArrowDown,Key::Enter,Key::Escape].into_iter().map(|key|egui::Event::Key{key,physical_key:None,pressed:true,repeat:false,modifiers:Modifiers::NONE}).collect();
        let _=ctx.run(egui::RawInput{events,..Default::default()},|ctx|{
            ctx.memory_mut(|m|m.open_popup(popup));
            egui::CentralPanel::default().show(ctx,|ui|{
                let output=dock.panel_on(0,ui,None,&pins,&Theme::load("signal"),false);
                assert!(output.action.is_none());assert!(output.keyboard);
            });
            assert_eq!(dock.selection,0);assert!(!ctx.memory(|m|m.any_popup_open()));
        });
    }

}

/// The processor and memory as two short gauges, and failed services as an amber
/// count; amber only when something needs a look. A click opens the system panel.
fn vitals_corner(ui:&mut egui::Ui,theme:&Theme,rect:egui::Rect,vitals:&Vitals)->bool {
    let response=ui.interact(rect,ui.id().with("left-dock-vitals"),Sense::click());
    let failed=if vitals.failed>0 {format!(", {} failed {}",vitals.failed,if vitals.failed==1{"service"}else{"services"})}else{String::new()};
    let label=format!("Processor {:.0}%, memory {:.0}%{failed}",vitals.cpu,vitals.memory);
    response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,true,&label));
    if response.hovered()||response.has_focus(){ui.painter().rect_filled(rect,ui::CONTROL_RADIUS,theme.tint());}
    let painter=ui.painter();
    let well=|x:f32,value:f32|{
        let track=egui::Rect::from_min_size(egui::pos2(x-3.0,rect.top()+8.0),vec2(6.0,30.0));
        painter.rect_filled(track,3.0,ui::TRACK);
        let frac=(value/100.0).clamp(0.0,1.0);
        let ink=if frac>ui::CAUTION_ABOVE {ui::CAUTION}else{theme.main};
        painter.rect_filled(egui::Rect::from_min_max(egui::pos2(track.left(),track.bottom()-track.height()*frac),track.max),3.0,ink);
    };
    well(rect.center().x-7.0,vitals.cpu);well(rect.center().x+7.0,vitals.memory);
    painter.text(egui::pos2(rect.center().x,rect.top()+46.0),Align2::CENTER_CENTER,"CPU MEM",ui::mono(8.5),ui::SECONDARY);
    if vitals.failed>0 {
        let at=egui::pos2(rect.center().x,rect.top()+60.0);
        painter.circle_filled(at-vec2(6.0,0.0),3.0,ui::CAUTION);
        painter.text(at+vec2(2.0,0.0),Align2::LEFT_CENTER,vitals.failed.min(99).to_string(),ui::mono(9.5),ui::CAUTION);
    }
    response.on_hover_text(format!("{label}\nClick to expand the system panel")).clicked()
}

#[cfg(test)] mod left_rail_tests {
    use super::*;
    use des_common::ipc::{AppInfo,Place};
    fn state()->DesktopState {DesktopState{apps:(0..2).map(|i|AppInfo{app_id:"example".into(),title:format!("Window {i}"),screen:0,place:Place::Main,workspace:i,pinned:false,urgent:false,dialog:false}).collect(),..Default::default()}}
    #[test] fn expand_button_and_clock_open_full_panel_but_app_does_not() {
        for (y,wanted) in [(22.0,true),(90.0,true),(180.0,false)] {
            let ctx=egui::Context::default();crate::ui::install_fonts(&ctx,None,None);
            let mut dock=Dock::default();dock.scanned=Some(Instant::now());
            let mut expanded=false;
            for frame in 0..3 {
                let mut events=vec![egui::Event::PointerMoved(pos2(22.0,y))];
                if frame>0 {events.push(egui::Event::PointerButton{pos:pos2(22.0,y),button:egui::PointerButton::Primary,pressed:frame==1,modifiers:Modifiers::NONE});}
                let input=egui::RawInput{screen_rect:Some(Rect::from_min_size(pos2(0.0,0.0),vec2(600.0,600.0))),time:Some(frame as f64*0.05),events,..Default::default()};
                let _=ctx.run(input,|ctx|{egui::CentralPanel::default().show(ctx,|ui|{
                    let mut rail=ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(0.0,0.0),vec2(44.0,500.0))));
                    expanded|=dock.rail_on(&mut rail,Some(&state()),&[],&Theme::load("signal"),None).expand;
                });});
            }
            assert_eq!(expanded,wanted,"expansion ownership at y={y}");
        }
    }
    #[test] fn hovering_clock_app_and_unused_space_never_expands_panel() {
        let ctx=egui::Context::default();crate::ui::install_fonts(&ctx,None,None);
        let mut dock=Dock::default();dock.scanned=Some(Instant::now());
        let mut hover=Vec::new();
        for (time,y) in [(0.0,22.0),(1.0,22.0),(2.0,90.0),(3.0,90.0),(4.0,180.0),(5.0,180.0),(6.0,260.0),(7.0,260.0)] {
            let input=egui::RawInput{screen_rect:Some(Rect::from_min_size(pos2(0.0,0.0),vec2(600.0,600.0))),time:Some(time),events:vec![egui::Event::PointerMoved(pos2(22.0,y))],..Default::default()};
            let _=ctx.run(input,|ctx|{egui::CentralPanel::default().show(ctx,|ui|{
                let mut rail=ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(0.0,0.0),vec2(44.0,500.0))));
                hover.push(dock.rail_on(&mut rail,Some(&state()),&[],&Theme::load("signal"),None).expand);
            });});
        }
        assert!(hover.iter().all(|expanded| !expanded),"hover must never open the system panel");
    }
}
