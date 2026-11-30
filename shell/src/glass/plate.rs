//! Bounded frosted and liquid wallpaper glass for the desktop frame and status groups.

use std::sync::{Arc, Mutex};

use eframe::{
    egui, egui_glow,
    glow::{self, HasContext},
};

use super::{Backdrop, Look, program};

#[derive(Clone, Copy)]
pub(crate) enum Finish {
    Panel,
    Strip,
    Card,
}

impl Finish {
    /// Edge displacement, sharp wallpaper in the body, and maximum body luminance.
    fn optics(self) -> [f32; 3] {
        match self {
            Self::Panel => [1.8, 0.06, 0.028],
            Self::Strip => [3.0, 0.33, 0.038],
            Self::Card => [2.2, 0.13, 0.025],
        }
    }

    /// Bevel width, glass thickness and backdrop gap in logical points.
    fn lens(self) -> [f32; 3] {
        match self {
            Self::Panel => [18.0, 24.0, 32.0],
            Self::Strip => [13.0, 18.0, 28.0],
            Self::Card => [16.0, 21.0, 28.0],
        }
    }
}

pub(crate) struct Plate {
    pub rect: egui::Rect,
    pub radius: f32,
    pub finish: Finish,
    pub liquid: bool,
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
    let key = egui::Id::new(("wallpaper-glass", ctx.viewport_id()));
    let gpu = ctx.data_mut(|data| data.get_temp_mut_or_default::<Arc<Mutex<Gpu>>>(key).clone());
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
                gl.uniform_3_f32_slice(location("lens").as_ref(), &plate.finish.lens());
                gl.uniform_3_f32(location("glass").as_ref(), look.index, look.absorption, look.depth);
            }
            for (name, value) in [
                ("srgb", if srgb { 1.0 } else { 0.0 }),
                (
                    "radius",
                    plate.radius.min(rect.width().min(rect.height()) / 2.0),
                ),
                ("ppp", info.pixels_per_point),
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
uniform sampler2D sharp, soft;
uniform vec4 bounds;
uniform vec2 size, screen_size;
uniform vec3 optics, lens, glass;
uniform bool liquid;
uniform float radius, ppp, dim, transmission, opacity;

vec3 frosted_plate(vec2 at, vec2 normal, float d) {
    float bevel = 1.0 - smoothstep(0.0, optics.x + 1.0, -d);
    vec2 through = at + normal * (optics.x * bevel * bevel) / screen_size;
    vec3 paper = mix(sample_(soft, through), sample_(sharp, through), optics.y) * (1.0 - dim);
    vec3 body = frosted_body(paper, vec3(0.036, 0.055, 0.075), transmission, optics.z);

    if (d > -1.35) {
        float lit = max(dot(normal, vec2(-0.7071)), 0.0);
        float rim = 1.0 - smoothstep(0.0, 1.35, -d);
        vec3 reflected = sample_(soft, at - normal * 8.0 / screen_size);
        body += rim * (0.022 + 0.12 * lit) * (vec3(0.60, 0.73, 0.86) + 0.25 * reflected);
    }
    return body;
}

// The lock uses the same squircle profile in its CPU distance fields.
float bevel_height(float t) {
    float x = 1.0 - clamp(t, 0.0, 1.0);
    return pow(1.0 - x * x * x, 1.0 / 3.0);
}

// Roll off bright wallpaper gradually so the interior keeps its tonal detail
// while secondary labels stay legible. Scale in linear light to preserve hue.
vec3 liquid_tone(vec3 paper, vec3 tint, float amount, float ceiling) {
    vec3 colour = linear_rgb(mix(tint, paper, amount));
    return gamma(colour * (ceiling / (0.04 + luminance(colour))));
}

vec3 liquid_plate(vec2 at, vec2 outward, float distance) {
    vec3 tint = vec3(0.036, 0.055, 0.075);
    float width = min(lens.x, min(size.x, size.y) * 0.5);
    float blocked = 1.0 - transmission;
    float amount = 1.0 - blocked * blocked;
    vec3 body = liquid_tone(sample_(soft, at) * (1.0 - dim), tint, amount, 0.037);
    if (distance >= width || amount <= 0.0) return body;

    float slope = width * (bevel_height((distance + 0.5) / width)
                           - bevel_height((distance - 0.5) / width));
    vec3 n = normalize(vec3(outward * slope * glass.z, 1.0));
    float slab = lens.y * bevel_height(distance / width);
    // One ray bends all three channels together. Limit extreme grazing shifts
    // smoothly so high-frequency detail does not bunch up at the silhouette.
    float through, path;
    vec2 shift = trace_glass(n, glass.x, slab, lens.z, glass.y, through, path).xy;
    vec2 relative = shift / (0.75 * lens.z);
    vec2 refracted_at = at + shift * inversesqrt(1.0 + dot(relative, relative)) / screen_size;
    vec3 bent = mix(sample_(sharp, refracted_at), sample_(soft, refracted_at), 0.22);
    vec2 reflected_at = at + reflect(vec3(0.0, 0.0, -1.0), n).xy * (0.25 * lens.z) / screen_size;
    vec3 reflected = sample_(soft, reflected_at);
    vec3 seen = mix(reflected, bent, 0.30 + 0.70 * through);

    // Fade the optical highlight into the body before the text.
    float bevel = 1.0 - smoothstep(1.0, width, distance);
    float rim = 1.0 - smoothstep(0.0, 1.7, distance);
    float facing = 0.25 + 0.75 * max(dot(outward, vec2(-0.7071)), 0.0);
    vec3 clear = liquid_tone(seen * (1.0 - dim), tint, amount, 0.055);
    return mix(body, clear, bevel) + vec3(0.105 * rim * facing);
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
