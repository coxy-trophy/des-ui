//! Guided placement is a preview until Apply. Window IDs keep the selection
//! tied to a particular window even when another one opens or closes.

use des_common::ipc::{Area, Place, SnapPreset, SnapView, SnapZone};
use smithay::{
    desktop::Window,
    utils::{Logical, Point, Rectangle, Size},
    wayland::compositor::with_states,
    wayland::shell::xdg::SurfaceCachedState,
};

use crate::{
    layout::{self, Ratios},
    overview::{Layout, OverviewKey, neighbour, pack},
    policy::App,
    state::DesComp,
};

type Rect = Rectangle<i32, Logical>;
const WINDOWS_PER_PAGE: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Zone(SnapPreset, usize),
    Window(u64),
    Apply,
    Skip,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub view: SnapView,
    pub choices: Vec<(Rect, Choice)>,
    pub selected_thumb: Option<usize>,
    pub previews: Vec<(Window, Rect)>,
}

pub struct Session {
    screen: usize,
    workspace: usize,
    anchor: u64,
    preset: Option<SnapPreset>,
    windows: [Option<u64>; 3],
    target: Option<usize>,
    pub pressed: Option<Choice>,
}

impl Session {
    pub fn new(screen: usize, workspace: usize, anchor: u64) -> Self {
        Self {
            screen,
            workspace,
            anchor,
            preset: None,
            windows: [None; 3],
            target: None,
            pressed: None,
        }
    }

    fn includes(&self, app: &App) -> bool {
        app.screen == self.screen
            && app.workspace == self.workspace
            && !app.pinned
            && app.dialog_of.is_none()
    }

    fn select_zone(&mut self, preset: SnapPreset, slot: usize) {
        self.preset = Some(preset);
        self.windows[slot] = Some(self.anchor);
        self.target = (0..preset.kind().slots()).find(|&next| next != slot);
    }

    fn assign(&mut self, id: Option<u64>) {
        let (Some(preset), Some(slot)) = (self.preset, self.target) else {
            return;
        };
        self.windows[slot] = id;
        self.target =
            ((slot + 1)..preset.kind().slots()).find(|&next| self.windows[next].is_none());
    }
}

pub fn window_fits(window: &Window, size: Size<i32, Logical>) -> bool {
    let minimum = if let Some(x11) = window.x11_surface() {
        x11.min_size().unwrap_or_default()
    } else if let Some(toplevel) = window.toplevel() {
        with_states(toplevel.wl_surface(), |states| {
            states
                .cached_state
                .get::<SurfaceCachedState>()
                .current()
                .min_size
        })
    } else {
        return false;
    };
    size.w >= minimum.w && size.h >= minimum.h
}

fn ratios(preset: SnapPreset) -> Ratios {
    let mut ratios = Ratios::default();
    let ratio = match preset {
        SnapPreset::WideLeft => 2.0 / 3.0,
        SnapPreset::WideRight => 1.0 / 3.0,
        _ => return ratios,
    };
    ratios.set(preset.kind(), 0, ratio);
    ratios
}

fn slots(preset: SnapPreset, area: Rect) -> Vec<Rect> {
    let kind = preset.kind();
    layout::slot_rects(kind, &ratios(preset), area, kind.slots())
}

fn available(preset: SnapPreset, area: Rect) -> bool {
    let column = layout::MIN_COLUMN;
    match preset {
        SnapPreset::Halves => area.size.w >= 2 * column + layout::GAP && area.size.h >= 220,
        SnapPreset::WideLeft | SnapPreset::WideRight | SnapPreset::Three => {
            area.size.w >= 3 * column + 2 * layout::GAP && area.size.h >= 220
        }
        SnapPreset::Stacked => area.size.w >= 220 && area.size.h >= 480,
    }
}

fn preview(rect: Rect, space: Rect, frame: Rect) -> Rect {
    let x = frame.size.w as f64 / space.size.w.max(1) as f64;
    let y = frame.size.h as f64 / space.size.h.max(1) as f64;
    let gap = 3;
    let left = ((rect.loc.x - space.loc.x) as f64 * x).round() as i32;
    let top = ((rect.loc.y - space.loc.y) as f64 * y).round() as i32;
    Rect::new(
        (frame.loc.x + left + gap, frame.loc.y + top + gap).into(),
        (
            ((rect.size.w as f64 * x).round() as i32 - 2 * gap).max(1),
            ((rect.size.h as f64 * y).round() as i32 - 2 * gap).max(1),
        )
            .into(),
    )
}

impl DesComp {
    fn snap_indices(&self, session: &Session, zones: &[Rect]) -> Option<Vec<Option<usize>>> {
        session
            .windows
            .iter()
            .take(zones.len())
            .zip(zones)
            .map(|(id, zone)| match id {
                None => Some(None),
                Some(id) => self
                    .apps
                    .iter()
                    .position(|app| {
                        app.window_id == *id
                            && session.includes(app)
                            && window_fits(&app.window, zone.size)
                    })
                    .map(Some),
            })
            .collect()
    }

    pub fn snap_layout(
        &self,
        session: &Session,
        display: Rect,
        page: usize,
        selected: usize,
    ) -> Option<Layout> {
        let anchor = self
            .apps
            .iter()
            .find(|app| app.window_id == session.anchor && session.includes(app))?;
        if self.workspace != session.workspace {
            return None;
        }
        let space = self.workspace_for(session.screen, false);
        let width = display.size.w;
        let height = display.size.h;
        let area = |x, y, w, h| Rect::new(display.loc + Point::from((x, y)), (w, h).into());
        let local = |r: Rect| -> Area {
            (
                r.loc.x - display.loc.x,
                r.loc.y - display.loc.y,
                r.size.w,
                r.size.h,
            )
        };
        let margin = (width / 16).clamp(12, 46);
        let content_width = width - 2 * margin;
        let cancel = area(width - margin - 86, 16, 86, 36);
        let mut view = SnapView {
            zones: Vec::new(),
            templates: Vec::new(),
            apply: None,
            skip: None,
            cancel: Some(local(cancel)),
            focus: None,
            page: 1,
            pages: 1,
        };
        let mut choices = Vec::new();
        let mut thumbs = Vec::new();
        let mut previews = Vec::new();
        let mut selected_thumb = None;

        if let Some(preset) = session.preset {
            if !available(preset, space) {
                return None;
            }
            let zones = slots(preset, space);
            let indices = self.snap_indices(session, &zones)?;
            let ready = session.target.is_none();
            let (frame_width, frame_height) = if ready {
                (
                    (content_width * 3 / 4).clamp(116, 800),
                    (height / 2).clamp(70, 490),
                )
            } else {
                (
                    (content_width / 2).clamp(116, 540),
                    (height / 3 - 48).clamp(70, 230),
                )
            };
            let top = if ready {
                (height - frame_height) / 2
            } else {
                82
            };
            let frame = area((width - frame_width) / 2, top, frame_width, frame_height);
            for (slot, zone) in zones.iter().enumerate() {
                let rect = preview(*zone, space, frame);
                if let Some(index) = indices[slot] {
                    let window = &self.apps[index].window;
                    let size = window.geometry().size;
                    let available = Rect::new(
                        rect.loc + Point::from((8, 8)),
                        ((rect.size.w - 16).max(1), (rect.size.h - 42).max(1)).into(),
                    );
                    let thumb = pack(available, &[size.w as f64 / size.h.max(1) as f64])[0];
                    previews.push((window.clone(), thumb));
                }
                view.zones.push(SnapZone {
                    area: local(rect),
                    app: indices[slot],
                    selected: session.target == Some(slot),
                    enabled: true,
                });
            }
            if let Some(slot) = session.target {
                let candidates = self
                    .apps
                    .iter()
                    .filter(|app| {
                        session.includes(app)
                            && !session.windows.contains(&Some(app.window_id))
                            && window_fits(&app.window, zones[slot].size)
                    })
                    .map(|app| app.window.clone())
                    .collect::<Vec<_>>();
                let ordered = self.recency.sort(&candidates);
                let pages = ordered.len().div_ceil(WINDOWS_PER_PAGE).max(1);
                let page = page.min(pages - 1);
                view.page = page + 1;
                view.pages = pages;
                let start = page * WINDOWS_PER_PAGE;
                let row = &ordered[start..(start + WINDOWS_PER_PAGE).min(ordered.len())];
                let y = frame.loc.y - display.loc.y + frame.size.h + 44;
                let thumb_area = area(margin, y, content_width, (height - y - 78).max(30));
                let aspects = row
                    .iter()
                    .map(|window| {
                        let size = window.geometry().size;
                        size.w as f64 / size.h.max(1) as f64
                    })
                    .collect::<Vec<_>>();
                for (window, rect) in row.iter().zip(pack(thumb_area, &aspects)) {
                    if let Some(index) = self.apps.iter().position(|app| &app.window == window) {
                        if choices.len() == selected {
                            selected_thumb = Some(thumbs.len());
                        }
                        choices.push((rect, Choice::Window(self.apps[index].window_id)));
                        thumbs.push((window.clone(), index, rect));
                    }
                }
            }
            let apply = area(width - margin - 110, height - 56, 110, 38);
            if session.target.is_some() {
                let skip = area(width - margin - 232, height - 56, 110, 38);
                view.skip = Some(local(skip));
                choices.push((skip, Choice::Skip));
            }
            view.apply = Some(local(apply));
            choices.push((apply, Choice::Apply));
        } else {
            let mut presets = SnapPreset::ALL
                .into_iter()
                .filter(|&preset| {
                    available(preset, space)
                        && slots(preset, space)
                            .iter()
                            .any(|zone| window_fits(&anchor.window, zone.size))
                })
                .collect::<Vec<_>>();
            if height > width {
                presets.sort_by_key(|preset| *preset != SnapPreset::Stacked);
            }
            let columns = if width >= 1050 { 3 } else { 2 };
            let rows = presets.len().div_ceil(columns).max(1) as i32;
            let card_width =
                ((content_width - (columns as i32 - 1) * 20) / columns as i32).min(260);
            let card_height = ((height - 114) / rows - 40).clamp(50, 156);
            for (index, preset) in presets.into_iter().enumerate() {
                let col = (index % columns) as i32;
                let row = (index / columns) as i32;
                let origin = (width - (card_width + 20) * columns as i32 + 20) / 2;
                let card = area(
                    origin + col * (card_width + 20),
                    88 + row * (card_height + 45),
                    card_width,
                    card_height,
                );
                view.templates.push((preset, local(card)));
                for (slot, zone) in slots(preset, space).into_iter().enumerate() {
                    let rect = preview(zone, space, card);
                    let enabled = window_fits(&anchor.window, zone.size);
                    view.zones.push(SnapZone {
                        area: local(rect),
                        app: None,
                        selected: enabled && choices.len() == selected,
                        enabled,
                    });
                    if enabled {
                        choices.push((rect, Choice::Zone(preset, slot)));
                    }
                }
            }
        }
        choices.push((cancel, Choice::Cancel));
        if let Some((rect, choice)) = choices.get(selected) {
            if matches!(choice, Choice::Apply | Choice::Skip | Choice::Cancel) {
                view.focus = Some(local(*rect));
            }
        }
        Some(Layout {
            display,
            thumbs,
            snap: Some(Frame {
                view,
                choices,
                selected_thumb,
                previews,
            }),
            ..Layout::default()
        })
    }

    pub fn snap_key(&mut self, key: OverviewKey) {
        let Some(overview) = self.overview.as_mut() else {
            return;
        };
        let Some(frame) = overview.layout.snap.as_ref() else {
            return;
        };
        let choice = match key {
            OverviewKey::Close => Some(Choice::Cancel),
            OverviewKey::Choose => frame
                .choices
                .get(overview.selected)
                .map(|(_, choice)| *choice),
            OverviewKey::Type(' ') if frame.view.skip.is_some() => Some(Choice::Skip),
            OverviewKey::Move(direction) => {
                let bounds = frame
                    .choices
                    .iter()
                    .map(|(rect, _)| *rect)
                    .collect::<Vec<_>>();
                overview.selected = neighbour(&bounds, overview.selected, direction);
                None
            }
            OverviewKey::Page(forward) => {
                overview.page = if forward {
                    (overview.page + 1).min(frame.view.pages - 1)
                } else {
                    overview.page.saturating_sub(1)
                };
                overview.selected = 0;
                None
            }
            _ => return,
        };
        if let Some(choice) = choice {
            self.select_snap(choice);
        } else {
            self.refresh_overview();
        }
    }

    pub fn snap_pointer(&mut self, pos: Point<f64, Logical>) {
        let Some(overview) = self.overview.as_mut() else {
            return;
        };
        let Some(frame) = overview.layout.snap.as_ref() else {
            return;
        };
        if let Some(index) = frame
            .choices
            .iter()
            .position(|(rect, _)| rect.to_f64().contains(pos))
        {
            if index != overview.selected {
                overview.selected = index;
                self.refresh_overview();
            }
        }
    }

    pub fn snap_button(&mut self, pos: Point<f64, Logical>, pressed: bool) {
        let Some(overview) = self.overview.as_mut() else {
            return;
        };
        let (Some(frame), Some(session)) = (overview.layout.snap.as_ref(), overview.snap.as_mut())
        else {
            return;
        };
        let at = frame
            .choices
            .iter()
            .find(|(rect, _)| rect.to_f64().contains(pos))
            .map(|(_, choice)| *choice);
        if pressed {
            session.pressed = at;
        } else if let Some(choice) = session.pressed.take().filter(|choice| Some(*choice) == at) {
            self.select_snap(choice);
        }
    }

    fn select_snap(&mut self, choice: Choice) {
        if choice == Choice::Cancel {
            self.close_overview_now();
            self.refresh_pointer_focus(false);
            return;
        }
        if choice == Choice::Apply {
            self.apply_snap();
            return;
        }
        let Some(overview) = self.overview.as_mut() else {
            return;
        };
        let Some(session) = overview.snap.as_mut() else {
            return;
        };
        match choice {
            Choice::Zone(preset, slot) => session.select_zone(preset, slot),
            Choice::Window(id) => session.assign(Some(id)),
            Choice::Skip => session.assign(None),
            Choice::Apply | Choice::Cancel => return,
        }
        overview.page = 0;
        overview.selected = 0;
        self.refresh_overview();
    }

    fn apply_snap(&mut self) {
        let Some(session) = self
            .overview
            .as_mut()
            .and_then(|overview| overview.snap.take())
        else {
            return;
        };
        self.close_overview_now();
        let Some(preset) = session.preset else { return };
        if self.workspace != session.workspace || session.screen >= self.screens.len() {
            return;
        }
        let area = self.workspace_for(session.screen, false);
        if !available(preset, area) {
            return;
        }
        let Some(indices) = self.snap_indices(&session, &slots(preset, area)) else {
            return;
        };
        let Some(anchor_slot) = session
            .windows
            .iter()
            .position(|id| *id == Some(session.anchor))
        else {
            return;
        };
        for app in self.apps.iter_mut().filter(|app| session.includes(app)) {
            app.place = Place::Hidden;
        }
        for (slot, index) in indices.into_iter().enumerate() {
            if let Some(index) = index {
                self.apps[index].place = Place::of_slot(slot);
                self.apps[index].over = None;
            }
        }
        let mode = &mut self.modes[session.screen];
        let kind = preset.kind();
        let chosen = ratios(preset);
        mode.layout = kind;
        mode.ratios
            .restore(kind, chosen.primary(kind), chosen.secondary(kind));
        mode.fullscreen = false;
        mode.focus_slot = anchor_slot;
        self.focus_screen = session.screen;
        self.arrange();
        self.refresh_pointer_focus(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_keeps_the_anchor_and_skipped_slots_in_place() {
        let mut session = Session::new(1, 0, 42);
        session.select_zone(SnapPreset::Three, 1);
        assert_eq!(session.target, Some(0));
        session.assign(None);
        assert_eq!(session.target, Some(2));
        session.assign(Some(7));
        assert_eq!(session.windows, [None, Some(42), Some(7)]);
        assert_eq!(session.target, None);
    }

    #[test]
    fn templates_follow_the_display_shape() {
        let portrait = Rect::new((-480, 0).into(), (480, 860).into());
        assert!(available(SnapPreset::Stacked, portrait));
        assert!(!available(SnapPreset::Halves, portrait));
        assert_eq!(slots(SnapPreset::Stacked, portrait)[1].loc.y, 431);
        let wide = Rect::from_size((1200, 800).into());
        let split = slots(SnapPreset::WideLeft, wide);
        assert!(available(SnapPreset::Three, wide));
        assert_eq!(split[0].size.w, 798);
    }
}
