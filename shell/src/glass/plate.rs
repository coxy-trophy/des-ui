//! Bounded frosted and liquid wallpaper glass for the desktop frame and status groups.

use std::sync::{Arc, Mutex};

use eframe::{
    egui, egui_glow,
    glow::{self, HasContext},
};

use super::{Backdrop, Look, program, set_look};

#[derive(Clone, Copy)]
pub(crate) enum Finish {
    Panel,
    Strip,
    Card,
    /// The frame around the terminal and its bar.
    Workspace,
}

impl Finish {
    /// Edge displacement, sharp wallpaper in the body, and maximum body luminance.
    fn optics(self) -> [f32; 3] {
        match self {
            Self::Panel | Self::Workspace => [1.8, 0.06, 0.028],
            Self::Strip => [3.0, 0.33, 0.038],
            Self::Card => [2.2, 0.13, 0.025],
        }
    }

    /// Which of the lock screen's two glasses this is: 0 for the clear glass of its
    /// clock and bird, or 1 for the smoked glass of its notification tag and
    /// password field, or a mix of the two. The panels are clear: what they hold
    /// sits on cards of its own. The terminal and the status groups have their text
    /// directly on the glass, and an opened card is mostly text.
    fn control(self) -> f32 {
        match self {
            Self::Panel => 0.0,
            Self::Workspace | Self::Strip => 0.5,
            Self::Card => 1.0,
        }
    }
}

pub(crate) struct Plate {
    pub rect: egui::Rect,
    pub radius: f32,
    pub finish: Finish,
    pub liquid: bool,
    /// The glass's own colour, as on the lock screen.
    pub tone: egui::Color32,
    /// Whether frosted glass shows the wallpaper blurred. Liquid Glass does what
    /// the lock screen does.
    pub softened: bool,
    pub dim: f32,
    pub transmission: f32,
}

#[derive(Default)]
enum Gpu {
    #[default]
    Uninitialized,
    Ready {
        program: glow::Program,
        vao: glow::VertexArray,
        srgb: bool,
    },
    Unavailable,
}

fn gpu(ctx: &egui::Context) -> Arc<Mutex<Gpu>> {
    let key = egui::Id::new(("wallpaper-glass", ctx.viewport_id()));
    ctx.data_mut(|data| data.get_temp_mut_or_default::<Arc<Mutex<Gpu>>>(key).clone())
}

/// Whether glass can be drawn here, as far as is known: true until it has failed.
pub(crate) fn available(ctx: &egui::Context) -> bool {
    gpu(ctx).lock().is_ok_and(|gpu| !matches!(*gpu, Gpu::Unavailable))
}

/// What the lock screen's lengths are multiplied by on a screen this size. They are
/// for one 900 points tall; a portrait screen goes by its width.
fn scale(screen: egui::Vec2) -> f32 {
    screen.min_elem() / 900.0
}

pub(crate) fn shape(
    painter: &egui::Painter,
    screen: egui::Rect,
    wallpaper: Backdrop,
    plate: Plate,
) -> egui::Shape {
    let rect = plate.rect;
    if !rect.is_positive() || !screen.is_positive() || painter.opacity() <= 0.0 {
        return egui::Shape::Noop;
    }
    let ctx = painter.ctx();
    let gpu = gpu(ctx);
    let pack = |r: egui::Rect| [r.left(), r.top(), r.width(), r.height()];
    let normalize = |r: egui::Rect| {
        let p = (r.min - screen.min) / screen.size();
        let size = r.size() / screen.size();
        [p.x, p.y, size.x, size.y]
    };
    let area = pack(wallpaper.uv);
    let dest = normalize(wallpaper.dest);
    let bounds = normalize(rect);
    let layer_opacity = painter.opacity();
    let callback = egui_glow::CallbackFn::new(move |info, renderer| {
        let Ok(mut gpu) = gpu.lock() else { return };
        let gl = renderer.gl();
        if matches!(*gpu, Gpu::Uninitialized) {
            let version = egui_glow::ShaderVersion::get(gl);
            // SAFETY: egui calls this with its current OpenGL context.
            *gpu = unsafe {
                if version.is_new_shader_interface() {
                    match program(gl, version.version_declaration(), FRAGMENT) {
                        Ok(program) => match gl.create_vertex_array() {
                            Ok(vao) => Gpu::Ready {
                                program,
                                vao,
                                srgb: version == egui_glow::ShaderVersion::Es300
                                    || gl.supported_extensions().iter().any(|e| e.contains("sRGB")),
                            },
                            Err(_) => {
                                gl.delete_program(program);
                                Gpu::Unavailable
                            }
                        },
                        Err(why) => {
                            eprintln!("des-ui: desktop glass unavailable: {why}");
                            Gpu::Unavailable
                        }
                    }
                } else {
                    Gpu::Unavailable
                }
            };
        }

        let Gpu::Ready { program, vao, srgb } = *gpu else {
            return;
        };
        let (Some(sharp), Some(soft)) = (
            renderer.texture(wallpaper.sharp),
            renderer.texture(wallpaper.soft),
        ) else {
            return;
        };
        // Egui has set the viewport and scissor and enabled premultiplied blending.
        // Its painter restores the GL state after the callback.
        unsafe {
            gl.use_program(Some(program));
            gl.bind_vertex_array(Some(vao));
            let location = |name| gl.get_uniform_location(program, name);
            for (unit, (name, texture)) in
                [("sharp", sharp), ("soft", soft)].into_iter().enumerate()
            {
                gl.active_texture(glow::TEXTURE0 + unit as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.uniform_1_i32(location(name).as_ref(), unit as i32);
            }
            let rect_size = rect.size();
            let screen_size = screen.size();
            gl.uniform_4_f32_slice(location("dest").as_ref(), &dest);
            gl.uniform_4_f32_slice(location("area").as_ref(), &area);
            gl.uniform_4_f32_slice(location("bounds").as_ref(), &bounds);
            gl.uniform_2_f32(location("size").as_ref(), rect_size.x, rect_size.y);
            gl.uniform_2_f32(
                location("screen_size").as_ref(),
                screen_size.x,
                screen_size.y,
            );
            gl.uniform_3_f32_slice(location("optics").as_ref(), &plate.finish.optics());
            if plate.liquid {
                let look = Look::default();
                let scale = scale(screen_size);
                let tone = [plate.tone.r(), plate.tone.g(), plate.tone.b()].map(|channel| channel as f32 / 255.0);
                set_look(gl, program, tone, look, scale);
                let bevel = (look.bevel * scale).min(rect_size.min_elem() * 0.5);
                gl.uniform_2_f32(location("profile").as_ref(), bevel, look.curve);
            }
            for (name, value) in [
                ("srgb", if srgb { 1.0 } else { 0.0 }),
                (
                    "radius",
                    plate.radius.min(rect.width().min(rect.height()) / 2.0),
                ),
                ("ppp", info.pixels_per_point),
                ("control", plate.finish.control()),
                ("softened", if plate.softened { 1.0 } else { 0.0 }),
                ("dim", plate.dim),
                ("transmission", plate.transmission),
                ("opacity", layer_opacity),
            ] {
                gl.uniform_1_f32(location(name).as_ref(), value);
            }
            gl.uniform_1_i32(location("liquid").as_ref(), i32::from(plate.liquid));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
            gl.active_texture(glow::TEXTURE0);
        }
    });

    egui::Shape::Callback(egui::PaintCallback {
        rect,
        callback: Arc::new(callback),
    })
}

const FRAGMENT: &str = r#"
in vec2 uv;
out vec4 color;
uniform vec4 bounds;
uniform vec2 size, screen_size;
uniform vec2 profile; // the bevel's width and curve
uniform vec3 optics;
uniform bool liquid;
uniform float radius, ppp, softened, control, dim, transmission, opacity;

vec3 frosted_plate(vec2 at, vec2 normal, float d) {
    float bevel = 1.0 - smoothstep(0.0, optics.x + 1.0, -d);
    vec2 through = at + normal * (optics.x * bevel * bevel) / screen_size;
    vec3 paper = mix(back(through, softened), sample_(sharp, through), optics.y) * (1.0 - dim);
    vec3 body = frosted_body(paper, vec3(0.036, 0.055, 0.075), transmission, optics.z);

    if (d > -1.35) {
        float lit = max(dot(normal, vec2(-0.7071)), 0.0);
        float rim = 1.0 - smoothstep(0.0, 1.35, -d);
        vec3 reflected = back(at - normal * 8.0 / screen_size, softened);
        body += rim * (0.022 + 0.12 * lit) * (vec3(0.60, 0.73, 0.86) + 0.25 * reflected);
    }
    return body;
}

// The squircle the lock's distance fields are shaped into (`bevel_region`).
float bevel_height(float distance) {
    float t = clamp(distance / profile.x, 0.0, 1.0);
    return pow(1.0 - pow(1.0 - t, profile.y), 1.0 / profile.y);
}

// Only the shape is worked out here; `glass_surface` draws the glass, as it does on
// the lock screen. The slope is the one the lock's fields hold: across a pixel
// either side, from the middle of the pixel.
vec3 liquid_plate(vec2 at, vec2 outward, float distance) {
    float pixel = 1.0 / ppp;
    float inside = distance + 0.5 * pixel;
    float slope = (bevel_height(inside + pixel) - bevel_height(max(inside - pixel, 0.0))) * 0.5 * profile.x * ppp;
    vec3 n = normalize(vec3(outward * slope * depth, 1.0));
    // Over bright wallpaper clear glass turns to the smoked kind, by the measure the
    // lock screen smokes its clock with, so that what is on it stays readable.
    float smoked = max(control, smoothstep(0.15, 0.42, luminance(linear_rgb(sample_(soft, at)))));
    vec3 seen = glass_surface(at, 1.0 / screen_size, n, bevel_height(inside), outward, inside, smoked);
    // The appearance settings: wallpaper dimming, then the surface's own opacity.
    return mix(vec3(0.036, 0.055, 0.075), seen * (1.0 - dim), transmission);
}

void main() {
    vec2 local = vec2(uv.x, 1.0 - uv.y);
    vec2 at = bounds.xy + local * bounds.zw;
    vec2 from_center = (local - 0.5) * size;
    vec2 q = abs(from_center) - size * 0.5 + radius;
    vec2 corner = max(q, 0.0);
    float corner_length = length(corner);
    float d = corner_length + min(max(q.x, q.y), 0.0) - radius;
    float coverage = clamp(0.5 - d * ppp, 0.0, 1.0);
    if (coverage <= 0.0) discard;

    vec2 axis = q.x > q.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0);
    vec2 outward = sign(from_center) * (corner_length > 0.0 ? corner / corner_length : axis);
    vec3 body = liquid ? liquid_plate(at, outward, max(-d, 0.0)) : frosted_plate(at, outward, d);
    float alpha = coverage * opacity;
    color = vec4(body * alpha, alpha);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_follow_the_lock_screens_scale() {
        assert_eq!(scale(egui::vec2(1600.0, 900.0)), 1.0);
        assert_eq!(scale(egui::vec2(1920.0, 1080.0)), 1.2);
        // A portrait display goes by its width, so its panels are not all bevel.
        assert_eq!(scale(egui::vec2(1080.0, 1920.0)), 1.2);
    }

    #[test]
    fn only_surfaces_without_bare_text_are_clear_glass() {
        assert_eq!(Finish::Panel.control(), 0.0);
        assert_eq!(Finish::Card.control(), 1.0);
        for finish in [Finish::Workspace, Finish::Strip] {
            assert!(finish.control() > 0.0 && finish.control() < 1.0);
        }
    }

    #[test]
    fn the_desktop_draws_glass_with_the_lock_screens_function() {
        assert!(FRAGMENT.contains("glass_surface("));
        // Nothing of the look is written again here: no lens, light or tint of its own.
        for own in ["trace_glass(", "fresnel(", "glass_film(", "lens_light(", "lens_marks("] {
            assert!(!FRAGMENT.contains(own), "{own}");
        }
        assert!(super::super::FRAGMENT.contains("glass_surface("));
    }
}
