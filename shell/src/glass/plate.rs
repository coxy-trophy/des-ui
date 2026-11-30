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
                gl.uniform_4_f32(location("glass").as_ref(), look.index, look.dispersion, look.absorption, look.depth);
                gl.uniform_2_f32(location("film").as_ref(), look.film_nm, look.iridescence);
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
uniform vec3 optics, lens;
uniform vec4 glass;
uniform vec2 film;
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

vec3 liquid_plate(vec2 at, vec2 outward, float distance) {
    vec3 tint = vec3(0.036, 0.055, 0.075);
    float width = min(lens.x, min(size.x, size.y) * 0.5);
    float amount = clamp(transmission * 1.9, 0.0, 1.0);
    // Reserve the bright optical detail for the perimeter. The flat body is
    // kept below the contrast ceiling for the shell's smallest labels.
    vec3 body = frosted_body(sample_(soft, at) * (1.0 - dim), tint, amount, 0.0095);
    if (distance >= width || amount <= 0.0) return body;

    float slope = width * (bevel_height((distance + 0.5) / width)
                           - bevel_height((distance - 0.5) / width));
    vec3 n = normalize(vec3(outward * slope * glass.w, 1.0));
    float slab = lens.y * bevel_height(distance / width);
    vec3 ior = glass_indices(glass.x, glass.y);
    float tr, tg, tb, pr, pg, pb;
    vec3 red = trace_glass(n, ior.r, slab, lens.z, glass.z, tr, pr);
    vec3 green = trace_glass(n, ior.g, slab, lens.z, glass.z, tg, pg);
    vec3 blue = trace_glass(n, ior.b, slab, lens.z, glass.z, tb, pb);
    vec3 bent = vec3(sample_(sharp, at + red.xy / screen_size).r * tr,
                     sample_(sharp, at + green.xy / screen_size).g * tg,
                     sample_(sharp, at + blue.xy / screen_size).b * tb);
    vec3 coating = glass_film(n.z, film.x, film.y);
    vec2 reflected_at = at + reflect(vec3(0.0, 0.0, -1.0), n).xy * lens.z / screen_size;
    vec3 reflected = sample_(sharp, reflected_at);
    vec3 reflection = vec3(red.z, green.z, blue.z) + coating * (1.0 - n.z);
    vec3 seen = bent * (1.0 - 0.6 * coating) + reflected * reflection;

    // A broader bevel gives the wallpaper room to bend. Its brightest part
    // stays near the silhouette, fading into the tinted body before the text.
    float bevel = 1.0 - smoothstep(1.0, width, distance);
    float rim = 1.0 - smoothstep(0.0, 1.7, distance);
    float facing = 0.25 + 0.75 * max(dot(outward, vec2(-0.7071)), 0.0);
    vec3 clear = frosted_body(seen * (1.0 - dim * 0.42), tint, amount, 0.095);
    return mix(body, clear, bevel) + rim * facing * vec3(0.19, 0.22, 0.26);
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
