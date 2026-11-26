//! The right-panel voice visual projects a depth-sorted shell of points.
use std::{f32::consts::TAU, time::Duration};

use eframe::egui::{self, Color32, Pos2, Sense, Ui, vec2};

use crate::{theme::Theme, ui};

pub const CONTROLS_HEIGHT: f32 = 27.0;

const MINT: Color32 = Color32::from_rgb(85, 244, 203);
const ICE: Color32 = Color32::from_rgb(156, 231, 252);
const VIOLET: Color32 = Color32::from_rgb(157, 150, 252);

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

    let moving = animate && state.moving();
    let time = ui.input(|input| input.time);
    let phase_id = ui.id().with("particle-shell-phase");
    let (previous_time, mut phase, mut envelope) = ui.data(|data| data.get_temp::<(f64, f32, f32)>(phase_id))
        .unwrap_or((time, 0.0, 0.0));
    let speaking = moving && state == VoiceState::Speaking;
    if moving {
        let delta = (time - previous_time).clamp(0.0, 0.06) as f32;
        let target = level.clamp(0.0, 1.0).sqrt();
        let response = if target > envelope { 0.032 } else { 0.11 };
        envelope += (target - envelope) * (1.0 - (-delta / response).exp());
        phase = (phase + delta * (1.0 + if speaking { envelope * 2.0 } else { 0.0 })) % (TAU * 20.0);
        let frame = if speaking { 16 } else { 33 };
        ui.ctx().request_repaint_after(Duration::from_millis(frame));
    } else {
        envelope = 0.0;
    }
    ui.data_mut(|data| data.insert_temp(phase_id, (time, phase, envelope)));
    let phase = if animate { phase } else { 0.0 };
    let energy = if moving {
        match state {
            VoiceState::Speaking => envelope,
            VoiceState::Capturing | VoiceState::Listening => envelope * 0.55,
            _ => 0.15 * (0.65 + 0.35 * (phase * 2.0).sin()),
        }
    } else {
        0.0
    };
    let center = rect.center();
    let radius = rect.size().min_elem() * (0.30 + if speaking { energy * 0.075 } else { 0.0 });
    let (sin, cos) = (phase * 0.48 + 0.4).sin_cos();
    let tilt = -0.25 + if speaking { energy * 0.45 * (phase * 0.85).sin() } else { 0.0 };
    let (tilt_sin, tilt_cos) = tilt.sin_cos();
    const DOTS: usize = 278;
    let mut points = Vec::with_capacity(DOTS);
    for i in 0..DOTS {
        let y = 1.0 - (i as f32 + 0.5) * 2.0 / DOTS as f32;
        let ring = (1.0 - y * y).sqrt();
        let (phi_sin, phi_cos) = (i as f32 * 2.399_963).sin_cos();
        let (x, z) = (ring * phi_cos, ring * phi_sin);
        let ripple = y * 9.5 + phase * 5.0 + (x * 4.0 + z * 2.0).sin();
        let wave = (0.5 + 0.5 * ripple.cos()).powi(3) * energy;
        let scale = 1.0 + wave * if speaking { 0.32 } else { 0.18 };
        let across = x * cos + z * sin;
        let forward = z * cos - x * sin;
        let height = y * tilt_cos - forward * tilt_sin;
        let depth = (forward * tilt_cos + y * tilt_sin) * scale;
        let perspective = radius * scale * 3.9 / (3.9 - depth);
        points.push((depth, center + vec2(across, height) * perspective, fraction(i, 0.754_878), wave));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let accent = state.color(theme);
    for (depth, at, seed, wave) in points {
        let front = ((depth + 1.0) / 2.0).clamp(0.0, 1.0);
        let color = if seed > 0.71 { VIOLET } else if seed > 0.25 { MINT } else { ICE };
        let color = color.lerp_to_gamma(accent, wave * 0.65);
        let brightness = (0.15 + front * 0.67 + wave * 0.56) * (0.75 + seed * 0.25);
        let size = (0.42 + front * 0.99 + wave * 1.20) * (radius / 48.0).clamp(0.65, 1.25);
        if front > 0.58 && (seed > 0.93 || wave > 0.47) {
            glow(&painter, at, size * 3.8, color.gamma_multiply((brightness * 0.46).min(1.0)));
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
        assert_eq!(silent.len(), 278);
        assert_eq!(speaking.len(), 278);
        let diam = |dots: &[(Pos2, f32, Color32)]| {
            let left = dots.iter().map(|dot| dot.0.x).fold(f32::INFINITY, f32::min);
            let right = dots.iter().map(|dot| dot.0.x).fold(f32::NEG_INFINITY, f32::max);
            right - left
        };
        assert!(diam(&speaking) > diam(&silent) * 1.1);
        let quiet_motion = frame(1.08, VoiceState::Speaking, 0.0, false);
        assert_eq!(quiet_motion, frame(1.12, VoiceState::Speaking, 1.0, false));
        let idle = frame(1.16, VoiceState::Ready, 0.0, true);
        assert_eq!(idle, frame(1.66, VoiceState::Ready, 0.0, true));
    }
}
