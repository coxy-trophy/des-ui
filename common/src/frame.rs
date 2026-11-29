//! Shared separated-panel geometry for shell drawing and native window placement.

use crate::{Panels, PanelBehavior, Rect, TOP_BAR_HEIGHT, STATUS_HEIGHT, COLLAPSED_SIDE_WIDTH};
use std::time::Duration;

pub const GAP: f32 = 8.0;
pub const RADIUS: f32 = 8.0;
const RIM: f32 = 4.0;
pub const MOVE_TIME: Duration = Duration::from_millis(180);

pub fn ease_out(progress: f32) -> f32 {
    1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(3)
}

/// A clock shared by the shell and compositor on this machine.
pub fn monotonic_ms() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    now.tv_sec as u64 * 1000 + now.tv_nsec as u64 / 1_000_000
}

/// The visible amount of each full-width side panel. Zero is the rail or hidden edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidePanels {
    pub left: f32,
    pub right: f32,
}

impl From<Panels> for SidePanels {
    fn from(panels: Panels) -> Self {
        Self { left: u8::from(panels.left) as f32, right: u8::from(panels.right) as f32 }
    }
}

/// The compositor publishes the transition once, along with its original start time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelSlide {
    pub from: SidePanels,
    pub to: Panels,
    pub started_ms: u64,
}

impl PanelSlide {
    pub fn live_at(self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.started_ms) < MOVE_TIME.as_millis() as u64
    }

    pub fn at(self, now_ms: u64) -> SidePanels {
        let progress = ease_out(now_ms.saturating_sub(self.started_ms) as f32 / MOVE_TIME.as_millis() as f32);
        let to = SidePanels::from(self.to);
        SidePanels {
            left: self.from.left + (to.left - self.from.left) * progress,
            right: self.from.right + (to.right - self.from.right) * progress,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub center: Rect,
    pub workspace: Rect,
    pub header: Rect,
    pub left: Option<Rect>,
    pub right: Option<Rect>,
    pub bottom: Option<Rect>,
    pub keyboard: Option<Rect>,
}

impl Layout {
    pub fn new(width: f32, height: f32, panels: Panels, behavior: PanelBehavior) -> Self {
        Self::with_keyboard(width, height, panels, behavior, 0.0)
    }
    pub fn with_keyboard(width: f32, height: f32, panels: Panels, behavior: PanelBehavior, keyboard_height: f32) -> Self {
        Self::with_sides(width, height, panels, behavior, keyboard_height, panels.into())
    }

    pub fn with_sides(width: f32, height: f32, panels: Panels, behavior: PanelBehavior, keyboard_height: f32, sides: SidePanels) -> Self {
        let width=width.max(1.0); let height=height.max(STATUS_HEIGHT+1.0);
        let edge=GAP.min(width/8.0).min((height-STATUS_HEIGHT)/8.0);
        let open_edge = crate::side_width(width).min(width*0.4) + edge/2.0;
        let closed_edge = match behavior {
            PanelBehavior::Collapse => COLLAPSED_SIDE_WIDTH.min(width*0.4) + edge/2.0,
            PanelBehavior::Hide => edge,
        };
        let extent = |progress| closed_edge + (open_edge - closed_edge) * progress;
        let x = extent(sides.left);
        let end = width - extent(sides.right);
        let floor=(height-STATUS_HEIGHT-edge).max(edge+1.0);
        let keyboard_height = if keyboard_height.is_finite() { keyboard_height.max(0.0) } else { 0.0 };
        let keyboard = (keyboard_height > 0.0).then(|| {
            let size = keyboard_height.min(((floor-edge-TOP_BAR_HEIGHT-32.0).max(2.0)*0.55).max(1.0));
            Rect { x, y: floor-size, width: (end-x).max(1.0), height: size }
        });
        let content_floor = keyboard.map_or(floor, |rect| rect.y-edge);
        let bottom=panels.bottom.then(|| {
            let available=(content_floor-edge-TOP_BAR_HEIGHT-edge).max(2.0);
            let size=(crate::bottom_height(height)-edge*1.5).max(1.0).min(available*0.45);
            Rect{x,y:content_floor-size,width:(end-x).max(1.0),height:size}
        });
        let center_end=bottom.map_or(content_floor,|rect|rect.y-edge);
        let center=Rect{x,y:edge,width:(end-x).max(1.0),height:(center_end-edge).max(1.0)};
        let rim=RIM.min(center.width/4.0).min(center.height/4.0);
        let header_height=TOP_BAR_HEIGHT.min((center.height-rim-1.0).max(1.0));
        let workspace=Rect{x:center.x+rim,y:center.y+header_height,
            width:(center.width-2.0*rim).max(1.0),height:(center.height-header_height-rim).max(1.0)};
        let header=Rect{x:workspace.x,y:center.y+rim,width:workspace.width,
            height:(workspace.y-center.y-2.0*rim).max(1.0)};
        let open_width = (open_edge - 2.0 * edge).max(1.0);
        let closed_width = if behavior == PanelBehavior::Collapse { (closed_edge - 2.0 * edge).max(1.0) } else { 0.0 };
        let side = |progress, right| {
            let size = closed_width + (open_width - closed_width) * progress;
            (size > 0.0).then(|| Rect {
                x: if right { width-edge-size } else { edge },
                y: edge,
                width: size,
                height: (floor-edge).max(1.0),
            })
        };
        Self {center,workspace,header,bottom,keyboard,
            left: side(sides.left, false),
            right: side(sides.right, true)}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Panels, PanelBehavior, Rect, STATUS_HEIGHT};
    fn right(rect: Rect) -> f32 { rect.x + rect.width }
    fn bottom(rect: Rect) -> f32 { rect.y + rect.height }

    #[test]
    fn side_panel_reveal_moves_the_workspace_edge_and_reverses_from_its_current_position() {
        let open = Panels::default();
        let closed = Panels { left: false, ..open };
        let slide = PanelSlide { from: closed.into(), to: open, started_ms: 100 };
        let sample = 146;
        let reverse = PanelSlide { from: slide.at(sample), to: closed, started_ms: sample };
        assert_eq!(slide.at(sample), reverse.at(sample));
        assert_eq!(reverse.at(sample + 180), closed.into());
        assert!(!reverse.live_at(sample + 180));

        for behavior in [PanelBehavior::Collapse, PanelBehavior::Hide] {
            let before = Layout::new(1920.0, 1080.0, closed, behavior);
            let during = Layout::with_sides(1920.0, 1080.0, open, behavior, 0.0, slide.at(sample));
            let after = Layout::new(1920.0, 1080.0, open, behavior);
            assert!(before.workspace.x < during.workspace.x && during.workspace.x < after.workspace.x);
            assert_eq!(during.right, before.right);
            assert_eq!(during.left.unwrap().x, after.left.unwrap().x);
            assert!(right(during.left.unwrap()) < during.workspace.x);
        }
    }
    #[test]
    fn keyboard_reserves_only_the_center_and_never_overlaps_native_workspace() {
        for (width, height) in [(1920.0,1080.0),(1280.0,720.0),(640.0,480.0),(320.0,240.0)] {
            for bits in 0..8 {
                let panels = Panels::from_bits(bits).unwrap();
                let plain = Layout::new(width,height,panels,PanelBehavior::Collapse);
                let keys = Layout::with_keyboard(width,height,panels,PanelBehavior::Collapse,252.0);
                assert_eq!(plain.left, keys.left);
                assert_eq!(plain.right, keys.right);
                let keyboard = keys.keyboard.unwrap();
                assert_eq!(keyboard.x, keys.center.x);
                assert_eq!(keyboard.width, keys.center.width);
                assert!(bottom(keys.workspace) + GAP <= keyboard.y);
                if let Some(files) = keys.bottom { assert!(bottom(files) + GAP <= keyboard.y + 0.01); }
                assert!(bottom(keyboard) <= height-STATUS_HEIGHT-GAP+0.01);
                assert!(keys.workspace.height >= 1.0);
            }
        }
    }
    #[test]
    fn default_frame_has_eight_pixel_channels_and_an_inset_app() {
        let layout = Layout::new(1920.0, 1080.0, Panels::default(), PanelBehavior::Collapse);
        let left = layout.left.unwrap(); let right_panel = layout.right.unwrap(); let files = layout.bottom.unwrap();
        assert_eq!(layout.center.x - right(left), 8.0);
        assert_eq!(right_panel.x - right(layout.center), 8.0);
        assert!((files.y - bottom(layout.center) - 8.0).abs() < 0.01);
        assert_eq!(left.x, 8.0); assert_eq!(left.y, 8.0);
        assert_eq!(1920.0-right(right_panel), 8.0);
        assert_eq!(1080.0-STATUS_HEIGHT-bottom(files), 8.0);
        assert_eq!(layout.workspace.x-layout.center.x, 4.0);
        assert_eq!(right(layout.center)-right(layout.workspace), 4.0);
        assert_eq!(bottom(layout.center)-bottom(layout.workspace), 4.0);
        assert!(bottom(layout.header) <= layout.workspace.y);
    }
    #[test]
    fn collapse_rails_and_hidden_panels_keep_the_correct_ownership() {
        let panels = Panels::from_bits(0).unwrap();
        let rails = Layout::new(1280.0, 900.0, panels, PanelBehavior::Collapse);
        let hidden = Layout::new(1280.0, 900.0, panels, PanelBehavior::Hide);
        assert!(rails.left.is_some() && rails.right.is_some());
        assert!(hidden.left.is_none() && hidden.right.is_none() && hidden.bottom.is_none());
        assert!(hidden.workspace.width > rails.workspace.width);
        assert_eq!(hidden.center.x, 8.0);
    }
    #[test]
    fn collapsed_cards_have_a_full_width_click_target_and_keep_the_app_inset() {
        for width in [640.0, 1098.0, 1920.0] {
            let layout = Layout::new(width, 900.0, Panels::from_bits(0).unwrap(), PanelBehavior::Collapse);
            for rail in [layout.left.unwrap(), layout.right.unwrap()] {
                assert!(rail.width >= 44.0, "collapsed rail is too narrow: {rail:?}");
            }
            assert_eq!(layout.center.x - right(layout.left.unwrap()), GAP);
            assert_eq!(layout.workspace.x - layout.center.x, RIM);
        }
    }
    #[test]
    fn all_panel_states_stay_inside_small_and_fractional_display_bounds() {
        for (width,height) in [(320.0,240.0),(640.0,480.0),(1280.0,720.0),(1098.0,618.0),(1920.0,1080.0)] {
            for bits in 0..8 { for behavior in [PanelBehavior::Collapse,PanelBehavior::Hide] {
                let layout=Layout::new(width,height,Panels::from_bits(bits).unwrap(),behavior);
                for rect in [Some(layout.center),Some(layout.workspace),Some(layout.header),layout.left,layout.right,layout.bottom].into_iter().flatten() {
                    assert!(rect.width>=1.0 && rect.height>=1.0,"{rect:?}");
                    assert!(rect.x>=0.0 && rect.y>=0.0 && right(rect)<=width+0.01 && bottom(rect)<=height-STATUS_HEIGHT+0.01,"{width}x{height}: {rect:?}");
                }
            }}
        }
    }
}
