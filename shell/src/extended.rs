//! Locked secondary-display presentation and window movement helpers.

use crate::{theme::Theme, ui};
use des_common::ipc::DesktopState;
use eframe::egui::{self, pos2, vec2, Align2, Color32, Mesh, Pos2, Rect, Stroke, StrokeKind, Ui};

/// Whether moving the application at `index` (to the next display, as Super O does)
/// brings it to `screen`.
pub fn moves_here(state: &DesktopState, index: usize, screen: usize) -> bool {
    let Some(app) = state.apps.get(index) else { return false };
    state.screens > 1 && app.screen != screen && (app.screen + 1) % state.screens == screen
}

/// The applications elsewhere that Super O would bring to `screen`.
pub fn bring_here(state: &DesktopState, screen: usize) -> Vec<usize> {
    (0..state.apps.len()).filter(|&index| !state.apps[index].dialog && moves_here(state, index, screen)).collect()
}

fn scale_for(rect: Rect) -> f32 {
    (rect.width() / 1920.0).min(rect.height() / 1080.0).max(rect.width().min(rect.height()) / 1080.0).clamp(0.55, 2.0)
}

/// A soft dark pool behind the middle, so text reads over any wallpaper.
fn scrim(painter: &egui::Painter, rect: Rect, center: Pos2, radius: egui::Vec2, inner: f32, outer: f32, tint: Color32) {
    let color = |alpha: f32| Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), (alpha.clamp(0.0, 1.0) * 255.0) as u8);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, color(inner));
    let steps = 72;
    for step in 0..=steps {
        let angle = step as f32 / steps as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(center + vec2(angle.cos() * radius.x, angle.sin() * radius.y), color(outer));
    }
    for step in 0..steps as u32 { mesh.add_triangle(0, step + 1, step + 2); }
    painter.with_clip_rect(rect).add(mesh);
}

/// A band fading from `alpha` at one edge to nothing.
/// What an extended display shows while the screen is locked: the time and where to
/// unlock, and nothing of the session.
pub fn locked(ui: &mut Ui, theme: &Theme, screen: usize) {
    let rect = ui.max_rect();
    let painter = ui.painter().clone();
    let s = scale_for(rect);
    painter.rect_filled(rect, 0.0, ui::GROUND);
    let middle = pos2(rect.center().x, rect.top() + rect.height() * 0.44);
    scrim(&painter, rect, middle, vec2(760.0 * s, 520.0 * s), 0.11, 0.0, theme.main);
    let y = rect.top() + 52.0 * s;
    let left = rect.left() + 64.0 * s;
    let brand = ui::galley(ui, "DES-UI", ui::display_bold(15.0 * s), ui::SECONDARY, 4.5 * s);
    let brand_width = brand.size().x;
    painter.galley(pos2(left, y - brand.size().y / 2.0), brand, ui::SECONDARY);
    let chip_text = ui::galley(ui, "LOCKED", ui::mono(12.0 * s), ui::TEXT, 1.4 * s);
    let chip = Rect::from_min_size(pos2(left + brand_width + 16.0 * s, y - 14.0 * s), vec2(chip_text.size().x + 24.0 * s, 28.0 * s));
    painter.rect_stroke(chip, 14.0 * s, Stroke::new(1.0_f32, ui::LINE_STRONG), StrokeKind::Inside);
    painter.galley(chip.center() - chip_text.size() / 2.0, chip_text, ui::TEXT);
    painter.text(pos2(rect.right() - 64.0 * s, y), Align2::RIGHT_CENTER, format!("DISPLAY {}", screen + 1), ui::mono(13.0 * s), ui::SECONDARY);

    let now = chrono::Local::now();
    let clock = (rect.height() * 0.155).min(rect.width() * 0.15);
    let time = ui::galley(ui, &crate::region::hours_minutes(&now), ui::display(clock), Color32::from_rgb(0xF2, 0xF7, 0xF9), 1.0);
    let top = rect.top() + rect.height() * 0.25;
    let time_size = time.size();
    painter.galley(pos2(rect.center().x - time_size.x / 2.0, top), time, ui::TEXT);
    let date = ui::galley(ui, &now.format("%A %d %B").to_string().to_uppercase(), ui::display(20.0 * s), ui::SECONDARY, 6.0 * s);
    let date_top = top + time_size.y + 8.0 * s;
    let date_height = date.size().y;
    painter.galley(pos2(rect.center().x - date.size().x / 2.0, date_top), date, ui::SECONDARY);
    let ring = Rect::from_center_size(pos2(rect.center().x, date_top + date_height + 100.0 * s), vec2(88.0 * s, 88.0 * s));
    painter.circle_stroke(ring.center(), ring.width() / 2.0, Stroke::new(2.0_f32, theme.main));
    ui::paint_icon(&painter, ring.shrink(29.0 * s), ui::Icon::Lock, theme.main, true);
    let line_y = ring.bottom() + 34.0 * s;
    let label = ui::galley(ui, "Unlock on display 1", ui::display_bold(22.0 * s), ui::TEXT, 0.4);
    let arrow = 30.0 * s;
    let width = arrow + label.size().x;
    let start = rect.center().x - width / 2.0;
    let mid = line_y + label.size().y / 2.0;
    let stroke = Stroke::new(2.2_f32 * s, theme.main);
    painter.line_segment([pos2(start + 20.0 * s, mid), pos2(start, mid)], stroke);
    painter.line_segment([pos2(start, mid), pos2(start + 7.0 * s, mid - 7.0 * s)], stroke);
    painter.line_segment([pos2(start, mid), pos2(start + 7.0 * s, mid + 7.0 * s)], stroke);
    let label_height = label.size().y;
    painter.galley(pos2(start + arrow, line_y), label, ui::TEXT);
    painter.text(pos2(rect.center().x, line_y + label_height + 16.0 * s), Align2::CENTER_TOP,
        "Type your password on display 1. Nothing from your session is shown here.", ui::mono(13.0 * s), ui::SECONDARY);
}

#[cfg(test)]
mod tests {
    use super::*;
    use des_common::ipc::{AppInfo, Place};

    fn app(screen: usize, workspace: usize, place: Place) -> AppInfo {
        AppInfo { app_id: "app".into(), title: "App".into(), screen, place, workspace, pinned: false, urgent: false, dialog: false }
    }

    #[test]
    fn bringing_here_follows_the_next_display_rule() {
        let state = DesktopState { screens: 3, apps: vec![app(0, 0, Place::Main), app(1, 0, Place::Main), app(2, 0, Place::Main)], ..Default::default() };
        assert!(moves_here(&state, 0, 1));
        assert!(!moves_here(&state, 0, 2), "Super O sends display 1's apps to display 2 only");
        assert!(moves_here(&state, 2, 0));
        assert_eq!(bring_here(&state, 2), vec![1]);
        let one = DesktopState { screens: 1, ..state };
        assert!(!moves_here(&one, 0, 0));
    }
}
