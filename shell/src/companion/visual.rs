//! A visual result belongs to the shell-authorized turn that requested it.
use super::*;
use des_common::{
    ipc::Command as Wire,
    visual::{Gesture, VIEW_TAG},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub(super) struct Visual {
    pub task: Option<u64>,
    pub request: Option<Value>,
    waiting: Option<(Value, Instant)>,
    capture: Option<Result<crate::capture::Shot, ()>>,
    // The mask from the observed frame, in thousandths of its display.
    mask: Option<[u16; 4]>,
    view_display: Option<u64>,
    view_ticket: Option<u64>,
}

impl Drop for Visual {
    fn drop(&mut self) {
        if let Some(Ok(shot)) = self.capture.take() {
            let _ = std::fs::remove_file(shot.path);
        }
    }
}

fn command(event: &Value, ticket: u64) -> Option<Wire> {
    if ticket == 0 || ticket >= 1 << 60 {
        return None;
    }
    if event["action"] == "observe" {
        if !event["chord"].is_null() {
            return None;
        }
        let screen = if event["display"].is_null() {
            Some(0)
        } else {
            Some(
                usize::try_from(event["display"].as_u64()?)
                    .ok()?
                    .checked_sub(1)?,
            )
        };
        if screen.is_some_and(|n| n >= 32) {
            return None;
        }
        return Some(Wire::VisualObserve {
            id: VIEW_TAG | ticket,
            screen,
        });
    }
    let gesture = if event["action"] == "shortcut" {
        if ["display", "x", "y", "end_x", "end_y"]
            .iter()
            .any(|field| !event[*field].is_null())
        {
            return None;
        }
        Gesture::shortcut(event["chord"].as_str()?)?
    } else {
        if !event["chord"].is_null() {
            return None;
        }
        let gesture = Gesture::parse(event["action"].as_str()?)?;
        if matches!(gesture, Gesture::Shortcut(_)) {
            return None;
        }
        gesture
    };
    let view = event["view"].as_u64().filter(|n| *n > 0 && *n < 1 << 60)?;
    let mut points = [0; 4];
    for (value, field) in points.iter_mut().zip(["x", "y", "end_x", "end_y"]) {
        if !event[field].is_null() {
            *value = u16::try_from(event[field].as_u64()?)
                .ok()
                .filter(|n| *n <= 1000)?;
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    Some(Wire::VisualInput {
        ticket,
        expires: now + 1200,
        view: VIEW_TAG | view,
        gesture,
        points,
    })
}

fn redact(image: &mut image::RgbImage, [x, y, u, v]: [u16; 4]) {
    let w = image.width();
    let h = image.height();
    let left = (u32::from(x) * w / 1000).saturating_sub(2);
    let top = (u32::from(y) * h / 1000).saturating_sub(2);
    let right = ((u32::from(u) * w).div_ceil(1000) + 2).min(w);
    let bottom = ((u32::from(v) * h).div_ceil(1000) + 2).min(h);
    for row in top..bottom {
        for col in left..right {
            image.put_pixel(col, row, image::Rgb([20, 20, 20]));
        }
    }
}

fn outside_mask(event: &Value, mask: Option<[u16; 4]>) -> bool {
    let Some([left, top, right, bottom]) = mask else {
        return true;
    };
    let pair = |x: &str, y: &str| Some((event[x].as_u64()?, event[y].as_u64()?));
    let Some((x, y)) = pair("x", "y") else {
        return false;
    };
    let (u, v) = pair("end_x", "end_y").unwrap_or((x, y));
    // The whole drag must stay clear. Coordinate rounding on scaled outputs can span a pixel.
    x.max(u) < u64::from(left).saturating_sub(2)
        || x.min(u) > u64::from(right) + 2
        || y.max(v) < u64::from(top).saturating_sub(2)
        || y.min(v) > u64::from(bottom) + 2
}

impl Visual {
    pub fn receive(&mut self, id: u64, shot: Option<crate::capture::Shot>) {
        let expected = self.waiting.as_ref().is_some_and(|(event, _)| {
            event["action"] == "observe"
                && event["ticket"]
                    .as_u64()
                    .is_some_and(|ticket| id == VIEW_TAG | ticket)
        });
        if expected && self.capture.is_none() {
            self.capture = Some(shot.ok_or(()));
        } else if let Some(shot) = shot {
            let _ = std::fs::remove_file(shot.path);
        }
    }
}

impl Companion {
    fn visual_allowed(&self, event: &Value, available: bool) -> bool {
        available
            && self.snapshot["visual_enabled"] == true
            && !self.show_key
            && self.visual.task.is_some()
            && self.visual.task == event["task"].as_u64()
            && self.desktop_request_eligible(event)
            && (event["source"] != "voice" || self.voice["muted"] != true)
    }

    pub fn visual_tick(
        &mut self,
        desktop: Option<&mut Desktop>,
        available: bool,
        primary_mask: Option<[u16; 4]>,
    ) {
        let Some(desktop) = desktop else {
            self.visual = Visual::default();
            return;
        };
        if let Some((event, deadline)) = self.visual.waiting.take() {
            let ticket = event["ticket"].as_u64().unwrap_or(0);
            let mask = if self.visual.view_display == Some(1) {
                primary_mask
            } else {
                None
            };
            let allowed = self.visual_allowed(&event, available)
                && Instant::now() < deadline
                && mask == self.visual.mask;
            let shot = self.visual.capture.take();
            let ack = desktop
                .browser_results
                .iter()
                .position(|(n, _)| *n == ticket)
                .map(|i| desktop.browser_results.remove(i).1);
            if shot.is_some() || ack.is_some() || !allowed {
                let mut result = json!({"type":"visual_result","ticket":ticket,"accepted":allowed && ack == Some(true)});
                if let Some(Ok(shot)) = shot {
                    if allowed && let Ok(mut image) = read_capture(&shot) {
                        if let Some(mask) = mask {
                            redact(&mut image, mask);
                        }
                        if let Ok(jpeg) = encode_capture(&image) {
                            result["accepted"] = json!(true);
                            result["image"] = json!(jpeg);
                            self.visual.view_ticket = Some(ticket);
                        }
                    }
                    let _ = std::fs::remove_file(shot.path);
                }
                self.visual.task = None;
                self.send(result);
            } else {
                self.visual.waiting = Some((event, deadline));
            }
        }
        if let Some(event) = self.visual.request.take() {
            let Some(ticket) = event["ticket"].as_u64() else {
                return;
            };
            let observe = event["action"] == "observe";
            if observe {
                self.visual.view_ticket = None;
                self.visual.view_display = Some(event["display"].as_u64().unwrap_or(1));
                self.visual.mask = if self.visual.view_display == Some(1) {
                    primary_mask
                } else {
                    None
                };
            }
            let mask = if self.visual.view_display == Some(1) {
                primary_mask
            } else {
                None
            };
            let grounded = observe
                || (self
                    .visual
                    .view_ticket
                    .take()
                    .is_some_and(|id| event["view"].as_u64() == Some(id))
                    && mask == self.visual.mask
                    && outside_mask(&event, mask));
            if grounded
                && self.visual.waiting.is_none()
                && self.visual_allowed(&event, available)
                && let Some(wire) = command(&event, ticket)
                && desktop.send(wire).is_ok()
            {
                self.visual.waiting = Some((event, Instant::now() + Duration::from_secs(5)));
            } else {
                self.send(json!({"type":"visual_result","ticket":ticket,"accepted":false}));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_protected_terminal_stays_out_of_pixels_clicks_keys_and_crossing_drags() {
        let region = [300, 300, 700, 700];
        let mut image = image::RgbImage::from_pixel(100, 100, image::Rgb([255, 255, 255]));
        redact(&mut image, region);
        assert_eq!(image.get_pixel(51, 51), &image::Rgb([20, 20, 20]));
        assert_eq!(image.get_pixel(10, 10), &image::Rgb([255, 255, 255]));
        assert!(!outside_mask(&json!({"x":500,"y":400}), Some(region)));
        assert!(!outside_mask(&json!({"action":"enter"}), Some(region)));
        assert!(!outside_mask(
            &json!({"x":30,"y":500,"end_x":850,"end_y":500}),
            Some(region)
        ));
        assert!(outside_mask(&json!({"x":100,"y":450}), Some(region)));
    }

    #[test]
    fn app_shortcuts_round_trip_without_accepting_global_keys_or_encoded_action_aliases() {
        let wire = command(&json!({"action":"shortcut","chord":"Ctrl+S","view":7}), 12).unwrap();
        assert_eq!(Wire::decode(&wire.encode()), Some(wire));
        for chord in [
            "Ctrl+Alt+Backspace",
            "Super+L",
            "Alt+Tab",
            "ctrl+print",
            "F13",
            "A",
        ] {
            assert!(command(&json!({"action":"shortcut","chord":chord,"view":7}), 12).is_none());
        }
        assert!(command(&json!({"action":"shortcut:Ctrl+S","view":7}), 12).is_none());
    }

    #[test]
    fn visual_command_binds_display_view_and_coordinates() {
        assert_eq!(
            command(&json!({"action":"observe","display":2}), 12),
            Some(Wire::VisualObserve {
                id: VIEW_TAG | 12,
                screen: Some(1)
            })
        );
        assert!(command(&json!({"action":"click","view":7,"x":1001}), 12).is_none());
        assert!(command(&json!({"action":"observe","display":0}), 12).is_none());
        assert!(command(&json!({"action":"click","view":null,"x":1,"y":1}), 12).is_none());
    }
}
