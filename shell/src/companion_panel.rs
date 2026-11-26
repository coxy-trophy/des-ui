//! The right-panel voice visual projects a depth-sorted shell of points.
use std::{f32::consts::TAU, time::Duration};

use eframe::egui::{self, Color32, Pos2, Sense, Ui, vec2};

use crate::{theme::Theme, ui};

pub const CONTROLS_HEIGHT: f32 = 27.0;

const MINT: Color32 = Color32::from_rgb(85, 244, 203);
const ICE: Color32 = Color32::from_rgb(156, 231, 252);
const VIOLET: Color32 = Color32::from_rgb(157, 150, 252);
const GROUND: Color32 = Color32::from_rgb(7, 12, 20);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VoiceState {
    Ready,
    Setup,
    Heard,
    Connecting,
    Capturing,
    Listening,
    Working,
    Speaking,
    Muted,
    Stopping,
    Unavailable,
    Ended,
}

impl VoiceState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Setup => "Set up",
            Self::Heard => "Heard you",
            Self::Connecting => "Connecting",
            Self::Capturing => "Capturing",
            Self::Listening => "Listening",
            Self::Working => "Working",
            Self::Speaking => "Speaking",
            Self::Muted => "Muted",
            Self::Stopping => "Stopping",
            Self::Unavailable => "Unavailable",
            Self::Ended => "Ended",
        }
    }

    pub fn color(self, theme: &Theme) -> Color32 {
        match self {
            Self::Ready | Self::Stopping | Self::Ended => ui::SECONDARY,
            Self::Heard | Self::Capturing | Self::Listening => MINT,
            Self::Working | Self::Connecting => VIOLET,
            Self::Speaking => ICE,
            Self::Muted | Self::Unavailable | Self::Setup => ui::CAUTION,
        }
        .lerp_to_gamma(theme.main, 0.08)
    }

    fn moving(self) -> bool {
        matches!(self, Self::Heard | Self::Connecting | Self::Capturing | Self::Listening | Self::Working | Self::Speaking)
    }
}

pub fn particles(ui: &mut Ui, theme: &Theme, height: f32, state: VoiceState, level: f32, animate: bool) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, ui::CONTROL_RADIUS, GROUND);

    let moving = animate && state.moving();
    let time = ui.input(|input| input.time);
    let phase_id = ui.id().with("particle-shell-phase");
    let (previous_time, mut phase) = ui.data(|data| data.get_temp::<(f64, f32)>(phase_id)).unwrap_or((time, 0.0));
    if moving {
        phase = (phase + (time - previous_time).clamp(0.0, 0.06) as f32) % (TAU * 20.0);
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
    ui.data_mut(|data| data.insert_temp(phase_id, (time, phase)));
    let phase = if animate { phase } else { 0.0 };

    let pulse = 0.65 + 0.35 * (phase * 2.0).sin();
    let energy = if moving {
        match state {
            VoiceState::Speaking | VoiceState::Capturing | VoiceState::Listening => level,
            _ => 0.35 * pulse,
        }
    } else {
        0.0
    };
    let center = rect.center();
    let radius = rect.size().min_elem() * 0.32;
    let color = state.color(theme);
    glow(&painter, center, radius * 1.65, color.gamma_multiply(0.11 + energy * 0.13));
    for i in 0..54 {
        let x = fraction(i, 0.618_034);
        let y = fraction(i, 0.754_878);
        let strength = fraction(i, 0.569_84);
        let at = rect.min + vec2(6.0 + (rect.width() - 12.0) * x, 6.0 + (rect.height() - 12.0) * y);
        painter.circle_filled(at, 0.32 + strength * 0.34, ICE.gamma_multiply(0.06 + strength * 0.17));
    }

    let (sin, cos) = (phase * 0.4 + 0.4).sin_cos();
    let (tilt_sin, tilt_cos) = (-0.25_f32).sin_cos();
    const DOTS: usize = 278;
    let mut points = Vec::with_capacity(DOTS);
    for i in 0..DOTS {
        let y = 1.0 - (i as f32 + 0.5) * 2.0 / DOTS as f32;
        let ring = (1.0 - y * y).sqrt();
        let (phi_sin, phi_cos) = (i as f32 * 2.399_963).sin_cos();
        let (x, z) = (ring * phi_cos, ring * phi_sin);
        let wave = (0.5 + 0.5 * (y * 8.0 + phase * 2.5).cos()).powi(5) * energy;
        let scale = 1.0 + wave * 0.19;
        let across = x * cos + z * sin;
        let forward = z * cos - x * sin;
        let height = y * tilt_cos - forward * tilt_sin;
        let depth = (forward * tilt_cos + y * tilt_sin) * scale;
        let perspective = radius * scale * 3.9 / (3.9 - depth);
        points.push((depth, center + vec2(across, height) * perspective, fraction(i, 0.754_878), wave));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (depth, at, seed, wave) in points {
        let front = ((depth + 1.0) / 2.0).clamp(0.0, 1.0);
        let color = if seed > 0.71 { VIOLET } else if seed > 0.25 { MINT } else { ICE };
        let brightness = (0.14 + front * 0.69 + wave * 0.24) * (0.75 + seed * 0.25);
        let size = (0.38 + front * 0.97 + wave * 0.68) * (radius / 48.0).clamp(0.65, 1.25);
        if seed > 0.93 && front > 0.60 {
            glow(&painter, at, size * 5.0, color.gamma_multiply(brightness * 0.41));
        }
        painter.circle_filled(at, size, color.gamma_multiply(brightness.min(1.0)));
    }
}

fn fraction(index: usize, step: f32) -> f32 {
    (0.38 + index as f32 * step).fract()
}

fn glow(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    const STEPS: u32 = 20;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, color);
    for i in 0..STEPS {
        let angle = i as f32 * TAU / STEPS as f32;
        mesh.colored_vertex(center + vec2(angle.cos(), angle.sin()) * radius, Color32::TRANSPARENT);
        mesh.add_triangle(0, i + 1, (i + 1) % STEPS + 1);
    }
    painter.add(mesh);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_motion_tracks_voice_and_stays_still_with_reduced_motion() {
        let ctx = egui::Context::default();
        let theme = Theme::load("signal");
        let frame = |time, state, level, animate| {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(190.0, 185.0))),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| particles(ui, &theme, 150.0, state, level, animate));
            }).shapes.into_iter().filter_map(|shape| match shape.shape {
                egui::Shape::Circle(dot) => Some((dot.center, dot.radius, dot.fill)),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let silent = frame(1.0, VoiceState::Speaking, 0.0, true);
        let speaking = frame(1.04, VoiceState::Speaking, 0.9, true);
        assert!(silent.len() >= 278);
        assert_ne!(silent, speaking);
        let quiet_motion = frame(1.08, VoiceState::Speaking, 0.0, false);
        assert_eq!(quiet_motion, frame(1.12, VoiceState::Speaking, 1.0, false));
        let idle = frame(1.16, VoiceState::Ready, 0.0, true);
        assert_eq!(idle, frame(1.66, VoiceState::Ready, 0.0, true));
    }
}
