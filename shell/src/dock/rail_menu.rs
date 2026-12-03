//! The collapsed dock shows one anchored surface at a time. Its painted frame
//! is also the rectangle the compositor lifts above native windows.
use super::*;
use crate::material;
use egui::{Color32, Frame, Pos2, Response, Stroke, Ui};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum RailMenu {
    Windows(String),
    Actions(String),
    Overflow,
}

impl RailMenu {
    pub(super) fn item(&self) -> Option<&str> {
        match self {
            Self::Windows(key) | Self::Actions(key) => Some(key),
            Self::Overflow => None,
        }
    }
}

pub(super) struct FavoriteDrag(pub String);

pub(super) fn status(item: &Item, pinned: bool, scanned: bool) -> String {
    match (item.windows.len(), pinned) {
        (0, _) if item.entry.is_none() && scanned => "Unavailable · Pinned".into(),
        (0, _) => "Pinned".into(),
        (1, false) => "1 window".into(),
        (1, true) => "Pinned · 1 window".into(),
        (n, true) => format!("Pinned · {n} windows"),
        (n, false) => format!("{n} windows"),
    }
}

fn frame(margin: i8) -> Frame {
    Frame::NONE
        .inner_margin(margin)
        .corner_radius(ui::SURFACE_RADIUS as u8)
        .stroke(Stroke::new(1.0_f32, ui::LINE_STRONG))
}

pub(super) fn hover_label(
    ui: &Ui,
    tile: Rect,
    item: &Item,
    pinned: bool,
    scanned: bool,
) -> Option<Rect> {
    let ctx = ui.ctx();
    let wait =
        ctx.style().interaction.tooltip_delay - ctx.input(|i| i.pointer.time_since_last_movement());
    if wait > 0.0 {
        ctx.request_repaint_after_secs(wait);
        return None;
    }
    let at = tile.right_center() + vec2(8.0, 0.0);
    let label = egui::Area::new(ui.id().with(("rail-label", item_key(item))))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fade_in(false)
        .default_width(0.0)
        .pivot(Align2::LEFT_CENTER)
        .fixed_pos(at)
        .show(ctx, |ui| {
            material::surface(ui, frame(8), material::Role::Floating, |ui| {
                ui.set_max_width(224.0);
                ui.label(
                    egui::RichText::new(&item.label)
                        .font(ui::display_bold(13.0))
                        .color(ui::TEXT),
                );
                ui.label(
                    egui::RichText::new(status(item, pinned, scanned))
                        .font(ui::display(11.0))
                        .color(ui::SECONDARY),
                );
            });
            ui.is_visible()
        });
    label.inner.then_some(label.response.rect)
}

// A single hit target includes the complete wrapped title and its location.
// The painter reserves their actual height, including on narrow displays.
fn row(ui: &mut Ui, theme: &Theme, title: &str, detail: Option<&str>) -> Response {
    let width = ui.available_width();
    let text_width = (width - 18.0).max(1.0);
    let title_line = ui
        .painter()
        .layout(title.into(), ui::display(13.0), ui::TEXT, text_width);
    let subtitle = detail.map(|label| {
        ui.painter()
            .layout(label.into(), ui::display(11.0), ui::SECONDARY, text_width)
    });
    let title_height = title_line.size().y;
    let content_height = title_height + subtitle.as_ref().map_or(0.0, |line| line.size().y + 2.0);
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, (content_height + 12.0).max(ui::CONTROL_HEIGHT)),
        Sense::click(),
    );
    if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
        ui.painter().rect_filled(
            rect,
            ui::CONTROL_RADIUS,
            if response.is_pointer_button_down_on() {
                theme.tint()
            } else {
                ui::TRACK
            },
        );
    }
    if ui::shows_focus(&response) {
        ui.painter().rect_stroke(
            rect,
            ui::CONTROL_RADIUS,
            Stroke::new(1.0_f32, theme.main),
            egui::StrokeKind::Inside,
        );
    }
    let at = Pos2::new(rect.left() + 9.0, rect.center().y - content_height / 2.0);
    ui.painter().galley(at, title_line, Color32::WHITE);
    if let Some(line) = subtitle {
        ui.painter()
            .galley(at + vec2(0.0, title_height + 2.0), line, Color32::WHITE);
    }
    let name = detail.map_or_else(|| title.to_owned(), |d| format!("{title}, {d}"));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn window_rows(ui: &mut Ui, theme: &Theme, state: &DesktopState, item: &Item) -> Option<Action> {
    let elsewhere = item
        .windows
        .iter()
        .any(|&i| state.apps[i].workspace != state.workspace);
    let other_display = item.windows.iter().any(|&i| state.apps[i].screen != 0);
    for &index in &item.windows {
        let app = &state.apps[index];
        let mut details = Vec::new();
        if elsewhere {
            details.push(format!("Workspace {}", app.workspace + 1));
        }
        if other_display {
            details.push(format!("Display {}", app.screen + 1));
        }
        if state.focus == Some(index) {
            details.push("Active window".into());
        }
        let location = details.join(" · ");
        let title = if app.title.trim().is_empty() {
            &item.label
        } else {
            &app.title
        };
        if ui
            .push_id((index, title), |ui| {
                row(
                    ui,
                    theme,
                    title,
                    (!location.is_empty()).then_some(location.as_str()),
                )
            })
            .inner
            .clicked()
        {
            return Some(Action::Command(Command::Activate(index)));
        }
    }
    None
}

fn app_actions(
    ui: &mut Ui,
    theme: &Theme,
    dock: &Dock,
    state: &DesktopState,
    pins: &[String],
    item: &Item,
    next: &mut Option<RailMenu>,
) -> Option<Action> {
    if let Some(index) = item.entry {
        let label = if item.windows.is_empty() {
            "Open"
        } else {
            "Open new window"
        };
        if row(ui, theme, label, None).clicked() {
            return Some(Action::Launch(dock.entries[index].clone()));
        }
    }
    if item.windows.len() > 1 && row(ui, theme, "Choose window", None).clicked() {
        if let Some(action) = dock.activation(0, item, state) { return Some(action); }
        *next = Some(RailMenu::Windows(item_key(item)));
    }
    if let Some(id) = &item.id {
        if item.entry.is_some() || item.windows.len() > 1 {
            ui.separator();
        }
        if let Some(n) = pins.iter().position(|pin| pin == id) {
            if row(ui, theme, "Unpin from dock", None).clicked() {
                return Some(Action::Pin(id.clone(), false));
            }
            if n > 0 && row(ui, theme, "Move up", None).clicked() {
                return Some(Action::MovePin(id.clone(), true));
            }
            if n + 1 < pins.len() && row(ui, theme, "Move down", None).clicked() {
                return Some(Action::MovePin(id.clone(), false));
            }
        } else if pins.len() < 128 && row(ui, theme, "Pin to dock", None).clicked() {
            return Some(Action::Pin(id.clone(), true));
        } else if pins.len() >= 128 {
            ui.label("Dock favorites are full");
        }
    } else if item.entry.is_none() {
        ui.label("No installed launcher for this app");
    }
    None
}

impl Dock {
    pub(crate) fn clear_rail(&mut self) {
        self.rail_menu = None;
        self.pending_favorite = None;
    }

    pub(super) fn rail_click(
        &mut self,
        item: &Item,
        state: &DesktopState,
        menu: &mut Option<RailMenu>,
        output: &mut Output,
    ) {
        self.motion.dismiss();
        self.pending_favorite = None;
        if item.windows.is_empty() && item.entry.is_none() && self.scanned.is_none() {
            self.pending_favorite = item.id.clone();
        } else {
            output.action = self.activation(0, item, state);
            if output.action.is_none() { *menu = Some(RailMenu::Windows(item_key(item))); }
        }
    }

    pub(super) fn show_rail_menu(
        &mut self,
        ui: &Ui,
        theme: &Theme,
        menu: RailMenu,
        anchor: Rect,
        all: &[Item],
        position: Option<usize>,
        capacity: usize,
        pins: &[String],
        state: &DesktopState,
        output: &mut Output,
    ) {
        let ctx = ui.ctx();
        let bounds = ctx.screen_rect().shrink(4.0);
        let width = (bounds.right() - anchor.right() - 28.0).clamp(60.0, 266.0);
        let at = anchor.right_top() + vec2(6.0, 0.0);
        let item = position.map(|i| &all[i]);
        let mut next = None;
        let mut close = false;
        let surface = egui::Area::new(ui.id().with(("rail-menu", &menu)))
            .order(egui::Order::Foreground)
            .movable(false)
            .constrain_to(bounds)
            .fade_in(false)
            .default_width(width + 18.0)
            .fixed_pos(at)
            .show(ctx, |ui| {
                let painted = material::surface(ui, frame(8), material::Role::Floating, |ui| {
                    // Area remembers its last content size. Give scrolling lists their
                    // screen budget again when switching from a shorter menu.
                    ui.set_width(width);
                    ui.set_max_height(bounds.height() - 20.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        if let Some(item) = item {
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                            self.icons.paint(
                                ui,
                                rect,
                                item.entry.and_then(|i| self.entries[i].icon.as_deref()),
                            );
                        }
                        let title = item.map_or("More apps", |item| item.label.as_str());
                        ui.label(
                            egui::RichText::new(title)
                                .font(ui::display_bold(15.0))
                                .color(ui::TEXT),
                        );
                    });
                    ui.add_space(4.0);
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .id_salt((
                            "rail-menu-rows",
                            menu.item(),
                            matches!(menu, RailMenu::Windows(_)),
                        ))
                        .max_height((bounds.height() - 80.0).clamp(48.0, 360.0))
                        .show(ui, |ui| match (&menu, item) {
                            (RailMenu::Windows(_), Some(item)) => {
                                output.action = window_rows(ui, theme, state, item);
                            }
                            (RailMenu::Actions(_), Some(item)) => {
                                output.action =
                                    app_actions(ui, theme, self, state, pins, item, &mut next);
                            }
                            (RailMenu::Overflow, _) => {
                                for item in all.iter().skip(capacity) {
                                    let detail = status(
                                        item,
                                        item.id.as_ref().is_some_and(|id| pins.contains(id)),
                                        self.scanned.is_some(),
                                    );
                                    let response = ui
                                        .push_id(item_key(item), |ui| {
                                            row(ui, theme, &item.label, Some(&detail))
                                        })
                                        .inner;
                                    if response.secondary_clicked() {
                                        next = Some(RailMenu::Actions(item_key(item)));
                                    } else if response.clicked() {
                                        self.rail_click(item, state, &mut next, output);
                                        close = next.is_none();
                                    }
                                }
                            }
                            _ => {}
                        });
                })
                .response
                .rect;
                // The first sizing pass has no pixels to lift above a client.
                ui.is_visible().then_some(painted.intersect(bounds))
            });
        let outside = surface.response.clicked_elsewhere()
            && !ctx.input(|i| i.pointer.interact_pos().is_some_and(|p| anchor.contains(p)));
        if output.action.is_some()
            || close
            || outside
            || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.rail_menu = None;
            ctx.request_repaint();
        } else {
            if let Some(next) = next {
                self.rail_menu = Some(next);
                ctx.request_repaint();
            }
            output.overlay = surface.inner;
        }
    }
}
