//! Shared wallpaper-backed surface materials. Foreground widgets retain ownership
//! of text, layout and input; this module only paints their background.
use eframe::egui::{self, Color32, Rect, Shape};
use des_common::appearance::{AppearanceSettings, SurfaceStyle};
use crate::{
    glass::{Backdrop, plate::{self, Finish, Plate}},
    ui, wallpaper::{WallpaperView, geometry},
};

#[derive(Clone)]
struct State { appearance: AppearanceSettings, wallpaper: Option<WallpaperView> }
fn key() -> egui::Id { egui::Id::new("des-ui-materials") }
pub fn publish(ctx: &egui::Context, appearance: AppearanceSettings, wallpaper: Option<WallpaperView>) {
    ctx.data_mut(|data| data.insert_temp(key(), State { appearance, wallpaper }));
}
/// The wallpaper as published for the surfaces, and how it is fitted, if any.
pub fn wallpaper(ctx: &egui::Context) -> Option<(WallpaperView, des_common::appearance::WallpaperFit)> {
    let state = ctx.data(|data| data.get_temp::<State>(key()))?;
    Some((state.wallpaper?, state.appearance.fit))
}
fn tone_key() -> egui::Id { egui::Id::new("des-ui-glass-tone") }
/// The colour of the lock screen's glass, which the desktop's Liquid Glass shares.
pub fn publish_tone(ctx: &egui::Context, tone: Color32) {
    ctx.data_mut(|data| data.insert_temp(tone_key(), tone));
}
fn tone(ctx: &egui::Context) -> Color32 {
    ctx.data(|data| data.get_temp(tone_key())).unwrap_or(crate::config::LockGlass::CLEAR)
}
/// Whether the desktop's frame is drawn as Liquid Glass. Its edges are lit, so a
/// plain outline is left off them; one that shows a state stays.
pub(crate) fn lit_edges(ctx: &egui::Context) -> bool {
    let state = ctx.data(|data| data.get_temp::<State>(key()));
    state.is_some_and(|state| state.wallpaper.is_some() && state.appearance.effective_style(true) == SurfaceStyle::Liquid)
        && plate::available(ctx)
}
/// The least opacity the appearance settings offer, in percent.
pub(crate) const CLEAREST: f32 = 35.0;
/// How a card that groups content on a panel is filled and edged. On Liquid Glass it
/// is a translucent fill the glass shows through, with a light hairline, so that it
/// reads as part of the glass and not as a dark plate laid on it. It is not glass
/// itself: glass is not stacked on glass. Elsewhere it is the opaque card.
pub(crate) fn card(ctx: &egui::Context) -> (Color32, egui::Stroke) {
    if lit_edges(ctx) {
        (Color32::from_rgba_unmultiplied(8, 11, 15, CARD_FILL), egui::Stroke::new(1.0_f32, Color32::from_white_alpha(22)))
    } else {
        (ui::PANEL, egui::Stroke::new(1.0_f32, ui::LINE))
    }
}
/// Where glass and the cards on it were painted in one pass of one viewport.
#[derive(Clone, Default)]
struct OnGlass { pass: u64, plates: Vec<Rect>, cards: Vec<Rect> }
fn on_glass_key(ctx: &egui::Context) -> egui::Id { egui::Id::new(("des-ui-on-glass", ctx.viewport_id())) }
fn note(ctx: &egui::Context, add: impl FnOnce(&mut OnGlass)) {
    // The key and the pass are read before the store is: egui's lock is not re-entrant.
    let (key, now) = (on_glass_key(ctx), ctx.cumulative_pass_nr());
    ctx.data_mut(|data| {
        let on_glass = data.get_temp_mut_or_default::<OnGlass>(key);
        if on_glass.pass != now { *on_glass = OnGlass { pass: now, ..Default::default() }; }
        add(on_glass);
    });
}
/// Notes a card painted with [`card`]'s fill, for [`lift_inks`].
pub(crate) fn note_card(ctx: &egui::Context, rect: Rect) {
    if lit_edges(ctx) { note(ctx, |on_glass| on_glass.cards.push(rect)); }
}

/// The ink a dim one becomes on glass, where the surface behind is no longer near
/// black: one step brighter. Other colours are left alone.
fn lifted(ink: Color32) -> Option<Color32> {
    if ink == ui::LABEL { Some(ui::SECONDARY) }
    else if ink == ui::SECONDARY { Some(Color32::from_rgb(0xC2, 0xD0, 0xD8)) }
    else { None }
}
/// The one colour a piece of text is in, if it is in one.
fn text_ink(text: &egui::epaint::TextShape) -> Option<Color32> {
    if let Some(ink) = text.override_text_color { return Some(ink); }
    let mut inks = text.galley.job.sections.iter().map(|section| section.format.color);
    let first = inks.next()?;
    let ink = if first == Color32::PLACEHOLDER { text.fallback_color } else { first };
    inks.all(|other| other == first).then_some(ink)
}
/// Makes one painted shape read on glass: dim text and marks a step brighter, and
/// text on bare glass given the soft dark edge the lock screen gives its date.
fn lift(shape: &mut Shape, on_glass: &OnGlass) {
    let on = |rects: &[Rect], at: egui::Pos2| rects.iter().any(|rect| rect.contains(at));
    let ink = |colour: &mut Color32| if let Some(brighter) = lifted(*colour) { *colour = brighter; };
    match shape {
        Shape::Vec(shapes) => shapes.iter_mut().for_each(|shape| lift(shape, on_glass)),
        Shape::Text(text) => {
            let at = text.visual_bounding_rect().center();
            if !on(&on_glass.plates, at) || text.opacity_factor < 1.0 { return; }
            let Some(now) = text_ink(text) else { return };
            if let Some(brighter) = lifted(now) { text.override_text_color = Some(brighter); }
            // Any light ink, the accent included; dark text on a light chip is left.
            let light = now.a() == 255 && contrast([now.r(), now.g(), now.b()], [0, 0, 0]) >= 4.0;
            if light && !on(&on_glass.cards, at) {
                let mut shapes: Vec<Shape> = [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)].into_iter().map(|(x, y)| {
                    let mut edge = text.clone();
                    edge.pos += egui::vec2(x, y);
                    edge.override_text_color = Some(Color32::from_black_alpha(BARE_TEXT_EDGE));
                    Shape::Text(edge)
                }).collect();
                shapes.push(Shape::Text(text.clone()));
                *shape = Shape::Vec(shapes);
            }
        }
        Shape::LineSegment { points, stroke } => if on(&on_glass.plates, points[0]) { ink(&mut stroke.color) },
        Shape::Circle(circle) => if on(&on_glass.plates, circle.center) { ink(&mut circle.fill); ink(&mut circle.stroke.color) },
        Shape::Rect(rect) => if on(&on_glass.plates, rect.rect.center()) { ink(&mut rect.stroke.color) },
        Shape::Path(path) => if path.points.first().is_some_and(|at| on(&on_glass.plates, *at)) {
            ink(&mut path.fill);
            if let egui::epaint::ColorMode::Solid(colour) = &mut path.stroke.color { ink(colour); }
        },
        _ => {}
    }
}
/// How dark the edge under text on bare glass is, of 255. The lock screen's is 175
/// over an open picture; glass is already calmer than that.
const BARE_TEXT_EDGE: u8 = 120;

/// Run once everything in the pass is painted. On Liquid Glass, text and marks in
/// the shell's dim inks would sink into a surface that is no longer near black, so
/// what stands on glass is made to read there, as system materials do for what is
/// put on them. Nothing changes where no glass was painted.
pub(crate) fn lift_inks(ctx: &egui::Context) {
    let (key, now) = (on_glass_key(ctx), ctx.cumulative_pass_nr());
    let Some(on_glass) = ctx.data(|data| data.get_temp::<OnGlass>(key)).filter(|on_glass| on_glass.pass == now && !on_glass.plates.is_empty()) else { return };
    let layers: Vec<egui::LayerId> = ctx.memory(|memory| memory.layer_ids().collect());
    ctx.graphics_mut(|graphics| {
        for layer in layers {
            let Some(list) = graphics.get_mut(layer) else { continue };
            for index in 0..list.next_idx().0 {
                list.mutate_shape(egui::layers::ShapeIdx(index), |clipped| lift(&mut clipped.shape, &on_glass));
            }
        }
    });
}

/// How opaque a card's fill is on Liquid Glass, of 255.
const CARD_FILL: u8 = 170;
/// How much of the lock screen's glass Liquid Glass is at this surface opacity: all
/// of it at the least the settings offer, none at 100%.
fn liquid_clarity(opacity: f32) -> f32 {
    ((100.0 - opacity) / (100.0 - CLEAREST)).clamp(0.0, 1.0)
}
#[derive(Clone, Copy)]
pub enum Role { Background, Panel, Terminal, Floating, Notification }
pub fn opacity(settings: &AppearanceSettings, role: Role) -> f32 {
    if settings.effective_style(false) == SurfaceStyle::Solid { return 1.0; }
    (settings.opacity / 100.0).max(match role { Role::Terminal => 0.35, Role::Notification => 0.9, _ => 0.75 })
}
fn contrast(foreground: [u8; 3], background: [u8; 3]) -> f32 {
    let luminance = |rgb: [u8; 3]| rgb.into_iter().zip([0.2126, 0.7152, 0.0722]).map(|(channel, weight)| {
        let value = channel as f32 / 255.0;
        weight * if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    }).sum::<f32>();
    (luminance(foreground) + 0.05) / (luminance(background) + 0.05)
}
fn readable_opacity(settings: &AppearanceSettings, role: Role, peak: [u8; 3]) -> f32 {
    let base = match role { Role::Terminal | Role::Background => ui::GROUND, _ => ui::PANEL };
    let mut low = opacity(settings, role); let mut high = 1.0;
    let readable = |alpha: f32| {
        let base = [base.r(), base.g(), base.b()];
        let background = std::array::from_fn(|i| (base[i] as f32 * alpha + peak[i] as f32 * (1.0 - settings.dim / 100.0) * (1.0 - alpha)).ceil() as u8);
        // Terminal glyphs use the bright terminal palette; applying the faint
        // chrome-label floor here made the entire workspace effectively opaque.
        let ink = if matches!(role, Role::Terminal) { [180, 192, 204] }
            else { [ui::LABEL.r(), ui::LABEL.g(), ui::LABEL.b()] };
        contrast(ink, background) >= 4.5
    };
    if readable(low) { return low; }
    for _ in 0..10 { let mid = (low + high) / 2.0; if readable(mid) { high = mid; } else { low = mid; } }
    (high * 255.0).ceil() / 255.0
}

/// The rounded shapes floating surfaces were painted with this frame, so that the
/// compositor can show applications past their corners where they are lifted above
/// them (`Command::Rounded`).
fn rounded_key() -> egui::Id { egui::Id::new("material-rounded-shapes") }

/// Notes a rounded surface painted this frame.
pub fn record(ctx: &egui::Context, rect: Rect, radius: f32) {
    if radius > 0.0 && rect.is_positive() {
        ctx.data_mut(|data| data.get_temp_mut_or_default::<Vec<(Rect, f32)>>(rounded_key()).push((rect, radius)));
    }
}

/// The rounded surfaces painted since this was last called.
pub fn take_recorded(ctx: &egui::Context) -> Vec<(Rect, f32)> {
    ctx.data_mut(|data| std::mem::take(data.get_temp_mut_or_default::<Vec<(Rect, f32)>>(rounded_key())))
}

/// What to tell the compositor of rounded surfaces in the areas lifted above the
/// applications. An area counts only when the rounded surfaces inside it reach its
/// edges (within `SLACK`, the margin areas are padded with): then nothing else is
/// in it and it can be drawn as those surfaces alone. Any other area, a full-screen
/// modal, say, or one with something unrounded beside the surfaces, is left out and
/// drawn whole. In whole pixels, rounded outward.
pub fn rounded_shapes(areas: &[Rect], recorded: &[(Rect, f32)]) -> Vec<(i32, i32, i32, i32, i32)> {
    const SLACK: f32 = 12.0;
    let mut out = Vec::new();
    for area in areas {
        let inside: Vec<&(Rect, f32)> = recorded.iter().filter(|(rect, _)| area.expand(0.5).contains_rect(*rect)).collect();
        let Some(reach) = inside.iter().map(|(rect, _)| *rect).reduce(|all, rect| all.union(rect)) else { continue };
        if !reach.expand(SLACK).contains_rect(*area) {
            continue;
        }
        for (rect, radius) in inside {
            let (left, top) = (rect.left().floor() as i32, rect.top().floor() as i32);
            let shape = (left, top, rect.right().ceil() as i32 - left, rect.bottom().ceil() as i32 - top, radius.round() as i32);
            if !out.contains(&shape) {
                out.push(shape);
            }
        }
    }
    out.truncate(des_common::ipc::MAX_ROUNDED);
    out
}

pub fn shapes(ctx: &egui::Context, rect: Rect, radius: f32, role: Role) -> Vec<Shape> {
    if matches!(role, Role::Floating | Role::Notification) {
        record(ctx, rect, radius);
    }
    let state = ctx.data(|data| data.get_temp::<State>(key()));
    let Some(state) = state else { return vec![Shape::rect_filled(rect, radius, match role { Role::Terminal | Role::Background => ui::GROUND, _ => ui::PANEL })]; };
    shapes_for(ctx.screen_rect(), rect, radius, role, &state)
}
fn shapes_for(screen: Rect, rect: Rect, radius: f32, role: Role, state: &State) -> Vec<Shape> {
    let base = match role { Role::Terminal | Role::Background => ui::GROUND, _ => ui::PANEL };
    let mut shapes = vec![Shape::rect_filled(rect, radius, base)];
    let background = matches!(role, Role::Background);
    if !background && state.appearance.effective_style(false) == SurfaceStyle::Solid { return shapes; }
    let Some(wallpaper) = &state.wallpaper else { return shapes; };
    let texture = wallpaper.texture(state.appearance.blur > 0.0);
    // Always align all samples to the original wallpaper, including when the
    // smaller blur texture's dimensions round to a slightly different ratio.
    let (dest, uv) = geometry(screen, wallpaper.texture(false).size_vec2(), state.appearance.fit);
    let visible = rect.intersect(dest);
    if visible.is_positive() {
        let local_min = (visible.min - dest.min) / dest.size();
        let local_max = (visible.max - dest.min) / dest.size();
        let sample = Rect::from_min_max(uv.min + local_min * uv.size(), uv.min + local_max * uv.size());
        shapes.push(egui::epaint::RectShape::filled(visible, radius, Color32::WHITE).with_texture(texture.id(), sample).into());
        shapes.push(Shape::rect_filled(visible, radius, Color32::from_black_alpha((state.appearance.dim * 2.55).round() as u8)));
    }
    if !background {
        let alpha = (readable_opacity(&state.appearance, role, wallpaper.peak()) * 255.0).ceil().min(255.0) as u8;
        shapes.push(Shape::rect_filled(rect, radius, Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha)));
    }
    shapes
}
pub fn paint(ctx: &egui::Context, painter: &egui::Painter, rect: Rect, radius: f32, role: Role) {
    // A terminal inside the glass workspace frame stands on that glass.
    if matches!(role, Role::Terminal) && glass_workspace(ctx).is_some_and(|frame| frame.expand(0.5).contains_rect(rect)) {
        return;
    }
    painter.add(Shape::Vec(shapes(ctx, rect, radius, role)));
}

fn workspace_key(ctx: &egui::Context) -> egui::Id { egui::Id::new(("glass-workspace", ctx.viewport_id())) }
/// The workspace frame painted as Liquid Glass in this pass, if it was.
fn glass_workspace(ctx: &egui::Context) -> Option<Rect> {
    // The key and the pass are read before the store is: egui's lock is not re-entrant.
    let (key, now) = (workspace_key(ctx), ctx.cumulative_pass_nr());
    let (pass, frame) = ctx.data(|data| data.get_temp::<(u64, Rect)>(key))?;
    (pass == now).then_some(frame)
}

/// Paints the frame the terminal and its bar are in: Liquid Glass when that is the
/// style and can be drawn, else the panel surface as before.
pub(crate) fn workspace(painter: &egui::Painter, rect: Rect, radius: f32) {
    let ctx = painter.ctx();
    if lit_edges(ctx) {
        painter.add(Shape::Vec(chrome(painter, rect, radius, Finish::Workspace, None)));
        let (key, now) = (workspace_key(ctx), ctx.cumulative_pass_nr());
        ctx.data_mut(|data| data.insert_temp(key, (now, rect)));
    } else {
        paint(ctx, painter, rect, radius, Role::Panel);
    }
}

/// Paints the shared desktop glass in the supplied bounds. An opaque theme,
/// missing wallpaper, or an unavailable renderer uses the original surface.
pub(crate) fn chrome(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    finish: Finish,
    solid: Option<Color32>,
) -> Vec<Shape> {
    let ctx = painter.ctx();
    let state = ctx.data(|data| data.get_temp::<State>(key()));
    // The terminal's own glass is left out: its text is the terminal's to colour.
    if !matches!(finish, Finish::Workspace) && lit_edges(ctx) {
        note(ctx, |on_glass| on_glass.plates.push(rect));
    }
    chrome_for(painter, ctx.screen_rect(), rect, radius, finish, solid, state.as_ref())
}

fn chrome_for(
    painter: &egui::Painter,
    screen: Rect,
    rect: Rect,
    radius: f32,
    finish: Finish,
    solid: Option<Color32>,
    state: Option<&State>,
) -> Vec<Shape> {
    let fallback = || Shape::rect_filled(rect, radius, solid.unwrap_or(ui::PANEL));
    let Some(state) = state else { return vec![fallback()] };
    let appearance = &state.appearance;
    let style = appearance.effective_style(true);
    if style == SurfaceStyle::Solid {
        return vec![fallback()];
    }
    let Some(wallpaper) = &state.wallpaper else { return vec![fallback()] };
    let sharp = wallpaper.texture(false);
    // Always the soft copy, as on the lock screen: with no blur set it is only small.
    let soft = wallpaper.texture(true);
    let (dest, uv) = geometry(screen, sharp.size_vec2(), appearance.fit);
    let backdrop = Backdrop { sharp: sharp.id(), soft: soft.id(), dest, uv };
    let transmission = (1.0 - appearance.opacity / 100.0) * match finish {
        Finish::Panel | Finish::Workspace => 0.90,
        Finish::Strip => 1.12,
        Finish::Card => 0.78,
    };
    let liquid = style == SurfaceStyle::Liquid;
    // Liquid Glass at the slider's least opacity is as clear as the lock screen's.
    let transmission = if liquid { liquid_clarity(appearance.opacity) } else { transmission };
    let mut shapes = Vec::new();
    // The status groups bring their own shadow.
    if liquid && matches!(finish, Finish::Panel | Finish::Workspace) && plate::available(painter.ctx()) {
        let strength = (crate::glass::Look::default().shadow * 255.0).round() as u8;
        shapes.push(egui::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(strength) }.as_shape(rect, radius).into());
    }
    shapes.extend(shapes_for(screen, rect, radius, Role::Panel, state));
    shapes.push(plate::shape(painter, screen, backdrop, Plate {
        rect, radius, finish, liquid, tone: tone(painter.ctx()), softened: appearance.blur > 0.0,
        dim: appearance.dim / 100.0, transmission,
    }));
    shapes
}

/// Paint a content-sized native frame with the shared backdrop, behind its widgets.
/// The frame retains native menu/modal geometry and clipping ownership.
pub fn surface<R>(ui: &mut egui::Ui, frame: egui::Frame, role: Role, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    let background = ui.painter().add(Shape::Noop);
    let radius = frame.corner_radius.nw as f32;
    let response = frame.fill(Color32::TRANSPARENT).show(ui, add);
    ui.painter().set(background, Shape::Vec(shapes(ui.ctx(), response.response.rect, radius, role)));
    response
}

/// The editor uses the exact desktop painter with a preview-local screen origin.
pub fn preview(painter: &egui::Painter, rect: Rect, appearance: &AppearanceSettings, wallpaper: Option<&WallpaperView>) {
    let state = State { appearance: appearance.clone(), wallpaper: wallpaper.cloned() };
    let content = rect.shrink(12.0_f32.min(rect.width() * 0.1));
    let strip_height = 26.0;
    let frame = Rect::from_min_max(content.min, content.right_bottom() - egui::vec2(0.0, strip_height + 8.0));
    let panel_width = frame.width() * 0.34;
    let panel = Rect::from_min_size(frame.min, egui::vec2(panel_width, frame.height()));
    let terminal = Rect::from_min_max(panel.right_top() + egui::vec2(8.0, 0.0), frame.right_bottom());
    let strip = Rect::from_center_size(
        content.center_bottom() - egui::vec2(0.0, strip_height / 2.0),
        egui::vec2(content.width() * 0.44, strip_height),
    );
    painter.add(Shape::Vec(shapes_for(rect, rect, 0.0, Role::Background, &state)));
    let radius = des_common::frame::RADIUS;
    painter.add(Shape::Vec(chrome_for(painter, rect, panel, radius, Finish::Panel, None, Some(&state))));
    painter.add(Shape::Vec(shapes_for(rect, terminal, radius, Role::Terminal, &state)));
    painter.add(Shape::Vec(chrome_for(painter, rect, strip, strip_height / 2.0, Finish::Strip, None, Some(&state))));
    for (region, label) in [(panel, "Panel"), (terminal, "Terminal"), (strip, "Status strip")] {
        let painter = painter.with_clip_rect(region);
        painter.text(region.center(), egui::Align2::CENTER_CENTER, label, ui::display(12.0), ui::TEXT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wallpaper_terminal_keeps_visible_depth_instead_of_forcing_ninety_percent_ink() {
        let settings = AppearanceSettings { style: SurfaceStyle::Frosted, opacity: 55.0, dim: 20.0, ..Default::default() };
        let alpha = readable_opacity(&settings, Role::Terminal, [255; 3]);
        assert!(alpha < 0.7, "wallpaper is buried under the terminal: {alpha}");
        let background = [6, 8, 11].map(|v| (v as f32 * alpha + 204.0 * (1.0 - alpha)).ceil() as u8);
        assert!(contrast([180, 192, 204], background) >= 4.5);
        let opaque = AppearanceSettings { reduce_transparency: true, ..settings };
        assert_eq!(opacity(&opaque, Role::Terminal), 1.0);
    }
    #[test]
    fn material_small_labels_remain_readable_over_white_wallpaper() {
        let mut settings = AppearanceSettings::default();
        settings.style = SurfaceStyle::Frosted;
        settings.dim = 0.0; settings.opacity = 75.0;
        let alpha = readable_opacity(&settings, Role::Panel, [255; 3]);
        let background = [10, 14, 18].map(|channel| (channel as f32 * alpha + 255.0 * (1.0 - alpha)).round() as u8);
        assert!(contrast([ui::LABEL.r(), ui::LABEL.g(), ui::LABEL.b()], background) >= 4.5);
        assert_eq!(readable_opacity(&settings, Role::Panel, [0; 3]), 0.75);
    }
    #[test]
    fn material_readability_and_reduced_transparency() {
        let mut settings = AppearanceSettings::default();
        settings.style = SurfaceStyle::Frosted;
        settings.opacity = 75.0;
        assert_eq!(opacity(&settings, Role::Panel), 0.75);
        assert_eq!(opacity(&settings, Role::Terminal), 0.75);
        assert_eq!(opacity(&settings, Role::Notification), 0.9);
        settings.reduce_transparency = true;
        assert_eq!(opacity(&settings, Role::Floating), 1.0);
    }
    #[test]
    fn dim_inks_on_glass_go_one_step_brighter_and_bare_text_gets_an_edge() {
        use eframe::egui::{pos2, vec2};
        let ctx = egui::Context::default();
        let on_glass = OnGlass { pass: 0, plates: vec![Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 200.0))], cards: vec![Rect::from_min_size(pos2(0.0, 100.0), vec2(200.0, 100.0))] };
        let mut made = Vec::new();
        let _ = ctx.run(Default::default(), |ctx| {
            let text = |at: egui::Pos2, colour: Color32| {
                let galley = ctx.fonts(|fonts| fonts.layout_no_wrap("reading".into(), egui::FontId::monospace(12.0), colour));
                Shape::Text(egui::epaint::TextShape::new(at, galley, colour))
            };
            made = vec![text(pos2(10.0, 10.0), ui::LABEL), text(pos2(10.0, 150.0), ui::LABEL), text(pos2(10.0, 150.0), Color32::RED), text(pos2(400.0, 10.0), ui::LABEL)];
        });
        for shape in &mut made { lift(shape, &on_glass); }
        // Bare glass: four edges and the text, a step brighter.
        let Shape::Vec(bare) = &made[0] else { panic!("no edge under text on bare glass") };
        assert_eq!(bare.len(), 5);
        let Shape::Text(top) = &bare[4] else { panic!() };
        assert_eq!(top.override_text_color, Some(ui::SECONDARY));
        // On a card: brighter, and no edge.
        let Shape::Text(on_card) = &made[1] else { panic!("text on a card was given an edge") };
        assert_eq!(on_card.override_text_color, Some(ui::SECONDARY));
        // A colour that means something, and text off the glass, are left alone.
        for untouched in [&made[2], &made[3]] {
            let Shape::Text(text) = untouched else { panic!() };
            assert_eq!(text.override_text_color, None);
        }
        let mut line = Shape::line_segment([pos2(5.0, 5.0), pos2(9.0, 5.0)], egui::Stroke::new(1.0_f32, ui::SECONDARY));
        lift(&mut line, &on_glass);
        let Shape::LineSegment { stroke, .. } = line else { panic!() };
        assert_eq!(stroke.color, lifted(ui::SECONDARY).unwrap());
        assert_eq!(lifted(ui::TEXT), None);
    }
    #[test]
    fn liquid_glass_is_the_lock_screens_at_the_clearest_setting() {
        assert_eq!(liquid_clarity(CLEAREST), 1.0);
        assert_eq!(liquid_clarity(100.0), 0.0);
        assert!((liquid_clarity(67.5) - 0.5).abs() < 1e-6);
        assert_eq!(liquid_clarity(0.0), 1.0);
    }
    #[test]
    fn glass_edges_are_lit_only_for_liquid_glass_over_a_wallpaper() {
        let ctx = egui::Context::default();
        assert!(!lit_edges(&ctx), "nothing published");
        let liquid = AppearanceSettings { style: SurfaceStyle::Liquid, ..Default::default() };
        publish(&ctx, liquid, None);
        assert!(!lit_edges(&ctx), "no wallpaper");
        assert!(glass_workspace(&ctx).is_none());
    }
    #[test]
    fn material_without_image_stays_opaque_and_does_not_schedule_motion() {
        let ctx = egui::Context::default();
        publish(&ctx, AppearanceSettings::default(), None);
        assert_eq!(shapes(&ctx, Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(20.0, 20.0)), 0.0, Role::Panel).len(), 1);
    }
}

#[cfg(test)]
mod rounded_tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect { Rect::from_min_size(pos2(x, y), vec2(w, h)) }

    #[test]
    fn a_lifted_area_made_of_rounded_surfaces_is_sent_as_them() {
        // Two toasts, the area around them padded by a pixel or so.
        let toasts = [(rect(1500.0, 52.0, 360.0, 96.0), 14.0), (rect(1500.0, 156.0, 360.0, 80.0), 14.0)];
        let area = rect(1499.0, 51.0, 362.0, 186.0);
        assert_eq!(rounded_shapes(&[area], &toasts), vec![(1500, 52, 360, 96, 14), (1500, 156, 360, 80, 14)]);
        // The quick settings pop-up, fractional, rounded outward.
        let quick = [(rect(1100.4, 600.6, 300.2, 380.0), 10.0)];
        assert_eq!(rounded_shapes(&[rect(1100.0, 600.0, 302.0, 382.0)], &quick), vec![(1100, 600, 301, 381, 10)]);
    }

    #[test]
    fn an_area_with_more_than_its_rounded_surfaces_is_left_whole() {
        // A full-screen modal with a card in it: the card does not reach the edges.
        let card = [(rect(700.0, 300.0, 500.0, 400.0), 10.0)];
        assert!(rounded_shapes(&[rect(0.0, 0.0, 1920.0, 1080.0)], &card).is_empty());
        // Toasts with the "+2 more" pill below them: the pill is not a recorded surface.
        let toasts = [(rect(1500.0, 52.0, 360.0, 96.0), 14.0)];
        assert!(rounded_shapes(&[rect(1499.0, 51.0, 362.0, 150.0)], &toasts).is_empty());
        // Nothing rounded at all, or a surface outside every lifted area.
        assert!(rounded_shapes(&[rect(0.0, 0.0, 100.0, 100.0)], &[]).is_empty());
        assert!(rounded_shapes(&[rect(0.0, 0.0, 100.0, 100.0)], &[(rect(400.0, 400.0, 50.0, 50.0), 10.0)]).is_empty());
    }

    #[test]
    fn the_dock_margin_is_within_the_slack() {
        let popup = [(rect(80.0, 500.0, 292.0, 200.0), 6.0)];
        let area = rect(70.0, 490.0, 313.0, 221.0); // the popup's content expanded by 10
        assert_eq!(rounded_shapes(&[area], &popup).len(), 1);
    }
}
