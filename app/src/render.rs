// Drawing of inputs, transitions, overlays and meters.

use crate::gt::Cue;
use crate::model::{Effect, FULL, Input, Kind, Overlay, Position, Telestroke};
use eframe::egui::{self, pos2, Align2, Color32, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};

// Colours sampled from the screenshot of the running original (reference/picture-1.png).
// (The blue values in the layout code — 26,60,117 / 40,81,155 — are design-time defaults that
// the original's theme replaces at run time.)
/// Top bar, bottom bar and status line #0A0F14.
pub const WINDOW: Color32 = Color32::from_rgb(0x0a, 0x0f, 0x14);
/// Main background #1E2328.
pub const PANEL: Color32 = Color32::from_rgb(0x1e, 0x23, 0x28);
pub const BG: Color32 = PANEL;
/// Button fill #404B56 (transition buttons); top-bar buttons #293038.
pub const BTN: Color32 = Color32::from_rgb(0x40, 0x4b, 0x56);
pub const BTN_DARK: Color32 = Color32::from_rgb(0x29, 0x30, 0x38);
pub const BTN_HOVER: Color32 = Color32::from_rgb(0x55, 0x63, 0x71);
/// Original's MouseOverBackColor 39,90,176 (used for "busy/active" blue).
pub const HOVER: Color32 = Color32::from_rgb(39, 90, 176);
/// Transition/Cut/FTB/overlay button hover 45,216,255 (used for "on" overlay buttons).
pub const CYAN: Color32 = Color32::from_rgb(45, 216, 255);
/// Active red 208,24,24.
pub const ACTIVE_RED: Color32 = Color32::from_rgb(208, 24, 24);
/// Divider #293038.
pub const EDGE: Color32 = Color32::from_rgb(0x29, 0x30, 0x38);
pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xea);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x9a, 0xa2, 0xaa);
/// config PreviewColour = DarkOrange
pub const PREVIEW: Color32 = Color32::from_rgb(0xff, 0x8c, 0x00);
/// config ActiveColour = DarkGreen
pub const OUTPUT: Color32 = Color32::from_rgb(0x00, 0x64, 0x00);

pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

fn fade(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

fn vgrad(p: &Painter, r: Rect, top: Color32, bottom: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(r.left_top(), top);
    m.colored_vertex(r.right_top(), top);
    m.colored_vertex(r.right_bottom(), bottom);
    m.colored_vertex(r.left_bottom(), bottom);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(Shape::mesh(m));
}

fn hgrad(p: &Painter, r: Rect, left: Color32, right: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(r.left_top(), left);
    m.colored_vertex(r.right_top(), right);
    m.colored_vertex(r.right_bottom(), right);
    m.colored_vertex(r.left_bottom(), left);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(Shape::mesh(m));
}

fn hsv(h: f32, s: f32, v: f32) -> Color32 {
    egui::ecolor::Hsva::new(h.rem_euclid(1.0), s, v, 1.0).into()
}

pub fn checker(p: &Painter, r: Rect) {
    p.rect_filled(r, 0.0, Color32::from_rgb(0x30, 0x30, 0x30));
    let s = 8.0;
    let mut y = r.top();
    let mut row = 0;
    while y < r.bottom() {
        let mut x = r.left() + if row % 2 == 0 { 0.0 } else { s };
        while x < r.right() {
            let c = Rect::from_min_max(pos2(x, y), pos2((x + s).min(r.right()), (y + s).min(r.bottom())));
            p.rect_filled(c, 0.0, Color32::from_rgb(0x3c, 0x3c, 0x3c));
            x += s * 2.0;
        }
        y += s;
        row += 1;
    }
}

/// Rectangle an input takes inside `r` for a position (MatrixPosition @0x2bc778: scale about the
/// centre by zoom, then move by pan × half the size; positive Pan Y moves up).
pub fn place_rect(r: Rect, pos: &Position) -> Rect {
    let c = r.center() + Vec2::new(pos.pan_x * r.width() / 2.0, -pos.pan_y * r.height() / 2.0);
    Rect::from_center_size(c, r.size() * pos.zoom.max(0.0))
}

/// The visible part of a placed picture after cropping.
pub fn crop_rect(sr: Rect, pos: &Position) -> Rect {
    let [x1, y1, x2, y2] = pos.crop;
    Rect::from_min_max(
        sr.min + Vec2::new(x1.min(x2) * sr.width(), y1.min(y2) * sr.height()),
        sr.min + Vec2::new(x2.max(x1) * sr.width(), y2.max(y1) * sr.height()),
    )
}

/// Draws one input in `r` with its Position, crop and Layers, at opacity `a`.
/// `all` is the input list (layers refer to other inputs).
pub fn draw_source(p: &Painter, r: Rect, inp: &Input, a: f32, t: f64, all: &[Input]) {
    draw_layered(p, r, inp, a, t, all, 0, Cue::Rest);
}

pub fn draw_gt_stinger(p: &Painter, r: Rect, inp: &Input, t: f64, all: &[Input], cue: Cue<'_>) {
    draw_layered(p, r, inp, 1.0, t, all, 0, cue);
}

/// Input box picture with "Disable Effects on Input Previews": the input's own picture only,
/// without its Position, crop or Layers.
pub fn draw_plain(p: &Painter, r: Rect, inp: &Input, t: f64) {
    draw_raw(p, r, inp, 1.0, t, Cue::Rest);
}

fn draw_layered(p: &Painter, r: Rect, inp: &Input, a: f32, t: f64, all: &[Input], depth: u32, cue: Cue) {
    let set = matches!(inp.kind, Kind::VirtualSet { .. });
    let viewport = if set { p.with_clip_rect(r) } else { p.clone() };
    let p = &viewport;
    let r = if let Kind::VirtualSet { camera, previous, changed_at } = inp.kind {
        let view = |camera| match camera {
            1 => (1.42, 0.28),
            2 => (1.42, -0.28),
            _ => (1.0, 0.0),
        };
        let (from_zoom, from_x) = view(previous);
        let (to_zoom, to_x) = view(camera);
        let x = ((t - changed_at) / 0.45).clamp(0.0, 1.0) as f32;
        let mix = x * x * (3.0 - 2.0 * x);
        let center = r.center() + egui::vec2(r.width() * (from_x + (to_x - from_x) * mix), 0.0);
        Rect::from_center_size(center, r.size() * (from_zoom + (to_zoom - from_zoom) * mix))
    } else { r };
    let sr = place_rect(r, &inp.place);
    let clip = crop_rect(sr, &inp.place).intersect(p.clip_rect());
    if clip.width() > 0.0 && clip.height() > 0.0 {
        draw_raw(&p.with_clip_rect(clip), sr, inp, a, t, cue);
    }
    // Layers 1–10 on top, in order (an input can't be its own layer; two levels deep at most).
    if depth >= 2 {
        return;
    }
    for (index, l) in inp.layers.iter().enumerate().filter(|(_, l)| l.on) {
        let Some(li) = l.input.filter(|id| *id != inp.id).and_then(|id| all.iter().find(|i| i.id == id)) else { continue };
        let placed = place_rect(r, &l.place);
        let lr = Rect::from_center_size(placed.center(), placed.size() * egui::vec2(l.scale[0], l.scale[1]));
        let lc = crop_rect(lr, &l.place).intersect(p.clip_rect());
        if lc.width() > 0.0 && lc.height() > 0.0 {
            let layer = p.with_clip_rect(lc);
            let mut opacity = a;
            if index == 0 && matches!(inp.kind, Kind::Mix { .. }) {
                if let Some((old, until)) = inp.mix_fade.filter(|(_, until)| t < *until) {
                    if let Some(previous) = all.iter().find(|input| input.id == old && input.id != inp.id) {
                        draw_layered(&layer, lr, previous, a, t, all, depth + 1, Cue::Rest);
                        opacity *= (1.0 - (until - t) * 2.0).clamp(0.0, 1.0) as f32;
                    }
                }
            }
            draw_layered(&layer, lr, li, opacity, t, all, depth + 1, Cue::Rest);
        }
        // Layer Designer > Border: a frame around the layer's visible rectangle.
        if l.border && l.border_width > 0.0 && lc.width() > 0.0 && lc.height() > 0.0 {
            let [cr, cg, cb] = l.border_colour;
            let width = (lc.width() * l.border_width).clamp(1.0, lc.width() * 0.5);
            let border = p.clip_rect().intersect(lc);
            if border.width() > 0.0 && border.height() > 0.0 {
                p.rect_stroke(border, 0.0, egui::Stroke::new(width, fade(Color32::from_rgb(cr, cg, cb), a)),
                    egui::StrokeKind::Inside);
            }
        }
    }
}

/// Letterboxes `r` to a display aspect ratio (Input Settings > General > Aspect Ratio).
fn fit_aspect(r: Rect, ar: f32) -> Rect {
    if !(ar.is_finite() && ar > 0.05) {
        return r;
    }
    let mut w = r.width();
    let mut h = w / ar;
    if h > r.height() {
        h = r.height();
        w = h * ar;
    }
    Rect::from_center_size(r.center(), Vec2::new(w, h))
}

/// Teleprompter: the script laid out at the chosen size, scrolled `pos` lines so the line being
/// read sits on the reading line, optionally mirrored or flipped for a prompter glass.
fn draw_prompter(p: &Painter, r: Rect, cfg: &crate::model::Prompter, pos: f32, a: f32) {
    let p = p.with_clip_rect(p.clip_rect().intersect(r));
    let [br, bg, bb] = cfg.background;
    p.rect_filled(r, 0.0, fade(Color32::from_rgb(br, bg, bb), a));
    let (w, h) = (r.width(), r.height());
    if w < 4.0 || h < 4.0 {
        return;
    }
    let font = (h * cfg.size.clamp(0.01, 0.5)).max(6.0);
    let line_h = font * cfg.line_spacing.clamp(1.0, 3.0);
    let margin = w * cfg.margin.clamp(0.0, 0.4);
    let wrap = (w - 2.0 * margin).max(font);
    let [tr, tg, tb] = cfg.text_colour;
    let mut job = egui::text::LayoutJob::simple(cfg.text.clone(), FontId::proportional(font),
        Color32::from_rgb(tr, tg, tb), wrap);
    job.halign = if cfg.centre { egui::Align::Center } else { egui::Align::Min };
    if let Some(section) = job.sections.first_mut() {
        section.format.line_height = Some(line_h);
    }
    let galley = p.layout_job(job);
    // The renderer is the only one that knows how the script wraps: tell the scroll how long it is.
    cfg.measured.store((galley.rows.len() as f32).to_bits(), std::sync::atomic::Ordering::Relaxed);

    let guide_y = r.top() + h * cfg.guide_pos.clamp(0.05, 0.9);
    let origin = pos2(if cfg.centre { r.center().x } else { r.left() + margin }, guide_y - pos.max(0.0) * line_h);
    let centre = r.center();
    // Mirrored positions: reflect a point or a rectangle about the picture's centre.
    let flip_x = |x: f32| if cfg.mirror_x { 2.0 * centre.x - x } else { x };
    let flip_y = |y: f32| if cfg.flip_y { 2.0 * centre.y - y } else { y };
    if cfg.guide {
        let (y0, y1) = (flip_y(guide_y), flip_y(guide_y + line_h));
        let band = Rect::from_min_max(pos2(r.left(), y0.min(y1)), pos2(r.right(), y0.max(y1)));
        p.rect_filled(band, 0.0, fade(Color32::from_white_alpha(28), a));
        let tick = font * 0.5;
        for (x, dir) in [(r.left(), 1.0), (r.right(), -1.0)] {
            let c = pos2(x, band.center().y);
            p.add(Shape::convex_polygon(
                vec![c + Vec2::new(0.0, -tick * 0.5), c + Vec2::new(dir * tick * 0.8, 0.0), c + Vec2::new(0.0, tick * 0.5)],
                fade(Color32::from_rgb(0xff, 0xb4, 0x20), a), Stroke::NONE));
        }
    }

    // The galley's glyph meshes are drawn directly so they can be reflected; rows outside the
    // picture are skipped, which keeps long scripts cheap.
    let size = p.ctx().fonts(|fonts| fonts.font_image_size());
    let norm = Vec2::new(1.0 / size[0].max(1) as f32, 1.0 / size[1].max(1) as f32);
    let visible = p.clip_rect().expand(2.0);
    let mut mesh = Mesh::default();
    for row in &galley.rows {
        if row.visuals.mesh.is_empty() {
            continue;
        }
        let b = row.visuals.mesh_bounds.translate(origin.to_vec2());
        let (y0, y1) = (flip_y(b.top()), flip_y(b.bottom()));
        if y0.max(y1) < visible.top() || y0.min(y1) > visible.bottom() {
            continue;
        }
        let base = mesh.vertices.len() as u32;
        mesh.indices.extend(row.visuals.mesh.indices.iter().map(|i| i + base));
        mesh.vertices.extend(row.visuals.mesh.vertices.iter().map(|v| egui::epaint::Vertex {
            pos: pos2(flip_x(origin.x + v.pos.x), flip_y(origin.y + v.pos.y)),
            uv: pos2(v.uv.x * norm.x, v.uv.y * norm.y),
            color: v.color.gamma_multiply(a),
        }));
    }
    p.add(Shape::mesh(mesh));
}

/// Draws the input's own picture filling `r` with opacity `a`.
fn draw_raw(p: &Painter, r: Rect, inp: &Input, a: f32, t: f64, cue: Cue) {
    if a <= 0.0 {
        return;
    }
    // cboAspectRatio: force the picture's display shape inside its position rectangle.
    let r = if inp.aspect > 0.0 { fit_aspect(r, inp.aspect) } else { r };
    let h = r.height();
    let w = r.width();
    match &inp.kind {
        Kind::VirtualSet { .. } => {
            p.rect_filled(r, 0.0, fade(Color32::from_rgb(16, 24, 36), a));
            let wall = Rect::from_min_max(r.lerp_inside(egui::vec2(0.06, 0.09)), r.lerp_inside(egui::vec2(0.94, 0.79)));
            p.rect_filled(wall, 0.0, fade(Color32::from_rgb(30, 59, 80), a));
            let floor = Rect::from_min_max(r.lerp_inside(egui::vec2(0.0, 0.79)), r.max);
            p.rect_filled(floor, 0.0, fade(Color32::from_rgb(24, 29, 36), a));
        }
        Kind::Colour(c) => {
            p.rect_filled(r, 0.0, fade(*c, a));
        }
        Kind::Blank | Kind::Mix { .. } => {}
        Kind::Bars => {
            let cols = [
                Color32::from_rgb(191, 191, 191),
                Color32::from_rgb(191, 191, 0),
                Color32::from_rgb(0, 191, 191),
                Color32::from_rgb(0, 191, 0),
                Color32::from_rgb(191, 0, 191),
                Color32::from_rgb(191, 0, 0),
                Color32::from_rgb(0, 0, 191),
            ];
            let bw = w / 7.0;
            for (k, c) in cols.iter().enumerate() {
                let br = Rect::from_min_size(pos2(r.left() + bw * k as f32, r.top()), Vec2::new(bw + 0.5, h * 0.67));
                p.rect_filled(br, 0.0, fade(*c, a));
            }
            let mid = [cols[6], Color32::from_rgb(19, 19, 19), cols[4], Color32::from_rgb(19, 19, 19), cols[2], Color32::from_rgb(19, 19, 19), cols[0]];
            for (k, c) in mid.iter().enumerate() {
                let br = Rect::from_min_size(pos2(r.left() + bw * k as f32, r.top() + h * 0.67), Vec2::new(bw + 0.5, h * 0.08));
                p.rect_filled(br, 0.0, fade(*c, a));
            }
            let low = Rect::from_min_max(pos2(r.left(), r.top() + h * 0.75), r.right_bottom());
            p.rect_filled(low, 0.0, fade(Color32::from_rgb(16, 16, 16), a));
            let wr = Rect::from_min_size(pos2(r.left() + bw * 1.25, low.top()), Vec2::new(bw * 1.25, low.height()));
            p.rect_filled(wr, 0.0, fade(Color32::from_rgb(235, 235, 235), a));
        }
        Kind::GtTitle { document, texts, .. } => {
            if let Some(document) = document {
                // Fields that just changed animate together, each with its own data-change cue.
                let mut data: Vec<(Cue<'_>, &str)> = if matches!(cue, Cue::Rest | Cue::In(1.0)) {
                    inp.gt_changes.iter().filter_map(|change| {
                        document.data_cue((t - change.started).max(0.0) as f32, &change.field)
                            .map(|data_cue| (data_cue, change.previous.as_str()))
                    }).collect()
                } else { Vec::new() };
                if let (Some((page, started)), true) = (inp.gt_page, matches!(cue, Cue::Rest | Cue::In(1.0))) {
                    if let Some(seconds) = document.page_seconds(page) {
                        let age = (t - started).max(0.0) as f32;
                        if age < seconds { data.push((Cue::Page(age / seconds, page), "")); }
                    }
                }
                let offsets = match &inp.timing {
                    Some(source) if source.enabled => {
                        inp.timing_run.offsets(t, document.row_pitch().unwrap_or(0.0), source.slide_ms)
                    }
                    _ => Default::default(),
                };
                document.draw_with(p, r, a, texts, cue, &data, &offsets, t);
            }
        }
        Kind::Title { text, sub } => {
            let bar = Rect::from_min_max(pos2(r.left() + w * 0.06, r.top() + h * 0.72), pos2(r.left() + w * 0.62, r.top() + h * 0.86));
            hgrad(p, bar, fade(Color32::from_rgb(0x12, 0x36, 0x7a), a), fade(Color32::from_rgb(0x1c, 0x5c, 0xc0), a * 0.9));
            let accent = Rect::from_min_size(bar.left_top(), Vec2::new(w * 0.008, bar.height()));
            p.rect_filled(accent, 0.0, fade(Color32::from_rgb(0xff, 0xb4, 0x20), a));
            let sbar = Rect::from_min_max(pos2(bar.left(), bar.bottom()), pos2(bar.left() + w * 0.46, bar.bottom() + h * 0.06));
            p.rect_filled(sbar, 0.0, fade(Color32::from_rgba_unmultiplied(10, 10, 14, 220), a));
            p.text(pos2(bar.left() + w * 0.025, bar.center().y), Align2::LEFT_CENTER, text, FontId::proportional((h * 0.075).max(6.0)), fade(Color32::WHITE, a));
            p.text(pos2(sbar.left() + w * 0.025, sbar.center().y), Align2::LEFT_CENTER, sub, FontId::proportional((h * 0.038).max(5.0)), fade(Color32::from_rgb(0xdd, 0xdd, 0xdd), a));
        }
        Kind::Clock => {
            vgrad(p, r, fade(Color32::from_rgb(0x08, 0x08, 0x10), a), fade(Color32::from_rgb(0x16, 0x16, 0x26), a));
            p.text(r.center() - Vec2::new(0.0, h * 0.06), Align2::CENTER_CENTER, clock(t), FontId::monospace((h * 0.2).max(8.0)), fade(Color32::from_rgb(0xff, 0xd0, 0x40), a));
            p.text(r.center() + Vec2::new(0.0, h * 0.14), Align2::CENTER_CENTER, "SHOW TIME", FontId::proportional((h * 0.06).max(5.0)), fade(TEXT_DIM, a));
        }
        Kind::Teleprompter(cfg) => draw_prompter(p, r, cfg, inp.pos, a),
        Kind::Camera(seed) => {
            let sd = *seed as f32;
            let tint = (sd * 0.27) % 1.0;
            // studio backdrop
            vgrad(p, r, fade(hsv(0.6 + tint * 0.3, 0.45, 0.42), a), fade(hsv(0.62 + tint * 0.3, 0.55, 0.16), a));
            let floor = Rect::from_min_max(pos2(r.left(), r.top() + h * 0.72), r.right_bottom());
            vgrad(p, floor, fade(Color32::from_rgb(0x2a, 0x22, 0x1c), a), fade(Color32::from_rgb(0x12, 0x0e, 0x0c), a));
            // light spots
            for k in 0..3 {
                let cx = r.left() + w * (0.2 + 0.3 * k as f32);
                p.circle_filled(pos2(cx, r.top() + h * 0.12), h * 0.05, fade(Color32::from_rgba_unmultiplied(255, 250, 220, 40), a));
            }
            // desk
            let desk = Rect::from_min_max(pos2(r.left() + w * 0.18, r.top() + h * 0.66), pos2(r.left() + w * 0.82, r.top() + h * 0.8));
            p.rect_filled(desk, h * 0.02, fade(Color32::from_rgb(0x3a, 0x3e, 0x48), a));
            // person(s), slight sway
            let people = if seed % 2 == 0 { 2 } else { 1 };
            for k in 0..people {
                let sway = ((t * 0.9 + sd as f64 + k as f64 * 2.0).sin() as f32) * w * 0.01;
                let cx = if people == 1 { r.center().x } else { r.left() + w * (0.36 + 0.28 * k as f32) } + sway;
                let shirt = hsv(0.05 + 0.4 * ((sd + k as f32) * 0.37 % 1.0), 0.5, 0.55);
                let body = Rect::from_center_size(pos2(cx, r.top() + h * 0.6), Vec2::new(w * 0.16, h * 0.26));
                p.rect_filled(body, h * 0.06, fade(shirt, a));
                p.circle_filled(pos2(cx, r.top() + h * 0.38), h * 0.085, fade(Color32::from_rgb(0xd8, 0xa8, 0x84), a));
                p.circle_filled(pos2(cx, r.top() + h * 0.34), h * 0.07, fade(Color32::from_rgb(0x3a, 0x26, 0x1a), a));
            }
            p.text(r.left_top() + Vec2::new(w * 0.03, h * 0.04), Align2::LEFT_TOP, format!("CAM {seed}"), FontId::proportional((h * 0.06).max(5.0)), fade(Color32::from_white_alpha(160), a));
        }
        Kind::Video { hue } => {
            let ph = inp.pos * 0.05;
            hgrad(p, r, fade(hsv(*hue + ph, 0.7, 0.55), a), fade(hsv(*hue + 0.15 + ph, 0.8, 0.25), a));
            // moving shapes driven by the play position
            for k in 0..5 {
                let kf = k as f32;
                let x = r.left() + w * ((inp.pos * 0.07 + kf * 0.23).rem_euclid(1.2) - 0.1);
                let y = r.top() + h * (0.3 + 0.4 * ((inp.pos * 0.6 + kf * 1.3).sin() * 0.5 + 0.5));
                p.circle_filled(pos2(x, y), h * (0.05 + 0.03 * kf), fade(Color32::from_rgba_unmultiplied(255, 255, 255, 40), a));
            }
            p.text(r.center(), Align2::CENTER_CENTER, &inp.title, FontId::proportional((h * 0.11).max(6.0)), fade(Color32::from_white_alpha(230), a));
        }
        Kind::AudioFile { .. } | Kind::Device { .. } | Kind::VideoFile { .. } | Kind::Replay { .. } | Kind::ImageFile { .. } | Kind::VideoList { .. } | Kind::Desktop | Kind::ImageSequence { .. } | Kind::Photos { .. } | Kind::Presentation { .. } | Kind::Web { .. } | Kind::VideoDelay { .. } => {
            let keyed = inp.key.on || inp.colour_fx.luma.enabled || !inp.colour_fx.mask_path.is_empty()
                || matches!(inp.kind, Kind::ImageFile { .. } | Kind::ImageSequence { .. } | Kind::Web { transparent: true, .. });
            match inp.tex {
                Some((tex, [tw, th])) if tw > 0 && th > 0 => {
                    // Letterbox a picture into the frame.
                    let fit = |tw: usize, th: usize| {
                        let ar = tw as f32 / th.max(1) as f32;
                        let mut fw = w;
                        let mut fh = w / ar;
                        if fh > h {
                            fh = h;
                            fw = h * ar;
                        }
                        Rect::from_center_size(r.center(), Vec2::new(fw, fh))
                    };
                    let uv = if inp.mirror {
                        Rect::from_min_max(pos2(1.0, 0.0), pos2(0.0, 1.0))
                    } else {
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
                    };
                    if !keyed {
                        p.rect_filled(r, 0.0, fade(Color32::BLACK, a));
                    }
                    let a = a.clamp(0.0, 1.0);
                    match inp.prev_tex {
                        // Photos: old picture underneath, new one fading in (500 ms Fade).
                        Some((ptex, [pw, ph], k)) if k < 1.0 => {
                            p.image(ptex, fit(pw, ph), uv, Color32::WHITE.gamma_multiply(a));
                            p.image(tex, fit(tw, th), uv, Color32::WHITE.gamma_multiply(a * k));
                        }
                        _ => {
                            p.image(tex, fit(tw, th), uv, Color32::WHITE.gamma_multiply(a));
                        }
                    }
                }
                _ => {
                    p.rect_filled(r, 0.0, fade(Color32::from_rgb(0x0c, 0x14, 0x26), a));
                    let msg = if !inp.status.is_empty() { &inp.status } else if matches!(&inp.kind,
                        Kind::Device { link, .. } if link.starts_with("audio:"))
                    {
                        "Audio Input"
                    } else if matches!(&inp.kind, Kind::Replay { .. }) {
                        "No replay event yet"
                    } else { "Starting…" };
                    p.text(r.center() - Vec2::new(0.0, h * 0.06), Align2::CENTER_CENTER, &inp.title, FontId::proportional((h * 0.08).max(7.0)), fade(Color32::WHITE, a));
                    p.text(r.center() + Vec2::new(0.0, h * 0.06), Align2::CENTER_CENTER, msg, FontId::proportional((h * 0.05).max(6.0)), fade(TEXT_DIM, a));
                }
            }
        }
        Kind::Image(seed) => {
            let sd = *seed as f32;
            vgrad(p, r, fade(hsv(0.55 + sd * 0.05, 0.35, 0.85), a), fade(hsv(0.08 + sd * 0.02, 0.45, 0.95), a));
            p.circle_filled(pos2(r.left() + w * 0.75, r.top() + h * 0.32), h * 0.1, fade(Color32::from_rgb(0xff, 0xf0, 0xb0), a));
            let mount = |pts: Vec<Pos2>, c: Color32| {
                p.add(Shape::convex_polygon(pts, fade(c, a), egui::Stroke::NONE));
            };
            mount(vec![pos2(r.left(), r.bottom()), pos2(r.left() + w * 0.3, r.top() + h * 0.45), pos2(r.left() + w * 0.62, r.bottom())], Color32::from_rgb(0x4a, 0x5a, 0x7a));
            mount(vec![pos2(r.left() + w * 0.35, r.bottom()), pos2(r.left() + w * 0.7, r.top() + h * 0.5), pos2(r.right(), r.bottom())], Color32::from_rgb(0x33, 0x40, 0x5c));
            let band = Rect::from_min_max(pos2(r.left(), r.top() + h * 0.08), pos2(r.right(), r.top() + h * 0.22));
            p.rect_filled(band, 0.0, fade(Color32::from_rgba_unmultiplied(0, 0, 0, 90), a));
            p.text(band.center(), Align2::CENTER_CENTER, "We'll be right back", FontId::proportional((h * 0.07).max(5.0)), fade(Color32::WHITE, a));
        }
        Kind::Telestrator { strokes } => {
            // Transparent drawing layer: only the strokes are painted, so the input can be used
            // as an overlay like the original's browser Telestrator.
            draw_strokes(p, r, strokes, a);
        }
    }
}

/// Paints the Telestrator's freehand lines into `r` (points are 0..1 in the frame).
pub fn draw_strokes(p: &Painter, r: Rect, strokes: &[Telestroke], a: f32) {
    for stroke in strokes {
        let colour = fade(Color32::from_rgb(stroke.colour[0], stroke.colour[1], stroke.colour[2]), a);
        let width = (stroke.width * r.height()).max(1.0);
        let at = |point: &[f32; 2]| pos2(r.left() + point[0] * r.width(), r.top() + point[1] * r.height());
        if stroke.points.len() == 1 {
            p.circle_filled(at(&stroke.points[0]), width / 2.0, colour);
            continue;
        }
        for pair in stroke.points.windows(2) {
            p.line_segment([at(&pair[0]), at(&pair[1])], Stroke::new(width, colour));
        }
        // Round joints so fast strokes do not show gaps.
        for point in &stroke.points[1..stroke.points.len() - 1] {
            p.circle_filled(at(point), width / 2.0, colour);
        }
    }
}

fn scaled(r: Rect, k: f32) -> Rect {
    Rect::from_center_size(r.center(), r.size() * k.max(0.0))
}

fn draw_in(p: &Painter, clip: Rect, r: Rect, inp: Option<&Input>, a: f32, t: f64, all: &[Input]) {
    if let Some(i) = inp {
        let c = clip.intersect(p.clip_rect());
        if c.width() <= 0.0 || c.height() <= 0.0 {
            return;
        }
        draw_source(&p.with_clip_rect(c), r, i, a, t, all);
    }
}

/// Output picture during a transition from `a` to `b` at progress `k` (0..1).
pub fn draw_transition(p: &Painter, r: Rect, a: Option<&Input>, b: Option<&Input>, e: Effect, k: f32, t: f64, all: &[Input]) {
    let k = k.clamp(0.0, 1.0);
    let w = r.width();
    let h = r.height();
    let ease = k * k * (3.0 - 2.0 * k);
    match e {
        Effect::Fade | Effect::Merge => {
            draw_in(p, r, r, a, 1.0, t, all);
            draw_in(p, r, r, b, k, t, all);
        }
        Effect::Cut => draw_in(p, r, r, b, 1.0, t, all),
        Effect::Zoom => {
            draw_in(p, r, r, a, 1.0, t, all);
            draw_in(p, r, scaled(r, ease), b, k.sqrt(), t, all);
        }
        Effect::CrossZoom => {
            // The old picture stays opaque under the new one that fades in, as in a Fade: fading
            // both out of black made the middle of the transition dark and muddy.
            draw_in(p, r, scaled(r, 1.0 + ease), a, 1.0, t, all);
            draw_in(p, r, scaled(r, 2.0 - ease), b, k, t, all);
        }
        Effect::Wipe => {
            draw_in(p, r, r, a, 1.0, t, all);
            draw_in(p, Rect::from_min_max(r.min, pos2(r.left() + w * ease, r.bottom())), r, b, 1.0, t, all);
        }
        Effect::WipeReverse => {
            draw_in(p, r, r, a, 1.0, t, all);
            draw_in(p, Rect::from_min_max(pos2(r.right() - w * ease, r.top()), r.max), r, b, 1.0, t, all);
        }
        Effect::VerticalWipe => {
            draw_in(p, r, r, a, 1.0, t, all);
            draw_in(p, Rect::from_min_max(r.min, pos2(r.right(), r.top() + h * ease)), r, b, 1.0, t, all);
        }
        Effect::VerticalWipeReverse => {
            draw_in(p, r, r, a, 1.0, t, all);
            draw_in(p, Rect::from_min_max(pos2(r.left(), r.bottom() - h * ease), r.max), r, b, 1.0, t, all);
        }
        Effect::Slide => {
            draw_in(p, r, r.translate(Vec2::new(-w * ease, 0.0)), a, 1.0, t, all);
            draw_in(p, r, r.translate(Vec2::new(w * (1.0 - ease), 0.0)), b, 1.0, t, all);
        }
        Effect::SlideReverse => {
            draw_in(p, r, r.translate(Vec2::new(w * ease, 0.0)), a, 1.0, t, all);
            draw_in(p, r, r.translate(Vec2::new(-w * (1.0 - ease), 0.0)), b, 1.0, t, all);
        }
        Effect::VerticalSlide => {
            draw_in(p, r, r.translate(Vec2::new(0.0, -h * ease)), a, 1.0, t, all);
            draw_in(p, r, r.translate(Vec2::new(0.0, h * (1.0 - ease))), b, 1.0, t, all);
        }
        Effect::VerticalSlideReverse => {
            draw_in(p, r, r.translate(Vec2::new(0.0, h * ease)), a, 1.0, t, all);
            draw_in(p, r, r.translate(Vec2::new(0.0, -h * (1.0 - ease))), b, 1.0, t, all);
        }
        Effect::Fly | Effect::FlyRotate => {
            draw_in(p, r, r, a, 1.0, t, all);
            let start = Rect::from_center_size(pos2(r.right() - w * 0.1, r.top() + h * 0.1), r.size() * 0.05);
            let cur = Rect::from_min_max(start.min.lerp(r.min, ease), start.max.lerp(r.max, ease));
            draw_in(p, r, cur, b, k.sqrt(), t, all);
        }
        Effect::Cube | Effect::CubeZoom => {
            let z = if e == Effect::CubeZoom { 1.0 - 0.2 * (k * std::f32::consts::PI).sin() } else { 1.0 };
            let rr = scaled(r, z);
            let split = rr.left() + rr.width() * (1.0 - ease);
            let ar = Rect::from_min_max(rr.min, pos2(split, rr.bottom()));
            let br = Rect::from_min_max(pos2(split, rr.top()), rr.max);
            draw_in(p, ar, ar, a, 1.0 - 0.4 * ease, t, all);
            draw_in(p, br, br, b, 0.6 + 0.4 * ease, t, all);
        }
        Effect::BarnDoor => {
            draw_in(p, r, r, b, 1.0, t, all);
            let half = w / 2.0;
            let left = Rect::from_min_max(r.min, pos2(r.left() + half, r.bottom())).translate(Vec2::new(-half * ease, 0.0));
            let right = Rect::from_min_max(pos2(r.left() + half, r.top()), r.max).translate(Vec2::new(half * ease, 0.0));
            draw_in(p, left.intersect(r), r.translate(Vec2::new(-half * ease, 0.0)), a, 1.0, t, all);
            draw_in(p, right.intersect(r), r.translate(Vec2::new(half * ease, 0.0)), a, 1.0, t, all);
        }
        Effect::RollerDoor => {
            draw_in(p, r, r, a, 1.0, t, all);
            draw_in(p, r, r.translate(Vec2::new(0.0, -h * (1.0 - ease))), b, 1.0, t, all);
        }
    }
}

pub fn draw_overlay(p: &Painter, r: Rect, inp: &Input, ch: &Overlay, t: f64, all: &[Input]) {
    let k = (ch.level / FULL).clamp(0.0, 1.0);
    if inp.kind.gt_seconds(!ch.on).is_some() {
        let cue = if ch.on { Cue::In(k) } else { Cue::Out(1.0 - k) };
        draw_layered(p, r, inp, 1.0, t, all, 0, cue);
        return;
    }
    match ch.effect {
        Effect::Zoom => draw_in(p, r, scaled(r, k), Some(inp), k, t, all),
        Effect::Wipe => draw_in(p, Rect::from_min_max(r.min, pos2(r.left() + r.width() * k, r.bottom())), r, Some(inp), 1.0, t, all),
        Effect::Slide => draw_in(p, r, r.translate(Vec2::new(-r.width() * (1.0 - k), 0.0)), Some(inp), 1.0, t, all),
        Effect::VerticalSlide => draw_in(p, r, r.translate(Vec2::new(0.0, r.height() * (1.0 - k))), Some(inp), 1.0, t, all),
        _ => draw_in(p, r, r, Some(inp), k, t, all),
    }
}

pub fn meter(p: &Painter, r: Rect, level: f32) {
    p.rect_filled(r, 1.0, Color32::from_rgb(0x10, 0x10, 0x10));
    let segs = 24;
    let gap = 1.0;
    let sh = (r.height() - gap * (segs as f32 - 1.0)) / segs as f32;
    let lit = (level.clamp(0.0, 1.0) * segs as f32).round() as i32;
    for k in 0..segs {
        let y = r.bottom() - (k as f32 + 1.0) * sh - k as f32 * gap;
        let seg = Rect::from_min_size(pos2(r.left() + 2.0, y), Vec2::new(r.width() - 4.0, sh));
        let frac = k as f32 / segs as f32;
        let col = if frac > 0.85 {
            Color32::from_rgb(0xe0, 0x30, 0x30)
        } else if frac > 0.65 {
            Color32::from_rgb(0xe8, 0xc8, 0x30)
        } else {
            Color32::from_rgb(0x30, 0xc8, 0x40)
        };
        p.rect_filled(seg, 0.0, if (k as i32) < lit { col } else { col.gamma_multiply(0.12) });
    }
    // Peak hold: the highest level of the last moments stays marked for 1.5 s, then falls, so a
    // short peak is not missed between two glances.
    let now = p.ctx().input(|input| input.time);
    let id = egui::Id::new(("meter-peak", r.min.x.round() as i32, r.min.y.round() as i32, r.width().round() as i32));
    let stored = p.ctx().data(|data| data.get_temp::<(f32, f64)>(id)).unwrap_or((0.0, now));
    let (peak, shown) = peak_hold(stored, level.clamp(0.0, 1.0), now);
    p.ctx().data_mut(|data| data.insert_temp(id, peak));
    if shown > 0.03 {
        let y = r.bottom() - shown * r.height();
        let col = if shown > 0.85 { Color32::from_rgb(0xff, 0x50, 0x50) } else if shown > 0.65 { Color32::from_rgb(0xff, 0xe0, 0x50) } else { Color32::from_rgb(0x70, 0xf0, 0x80) };
        p.rect_filled(Rect::from_min_max(pos2(r.left() + 1.0, y - 1.0), pos2(r.right() - 1.0, y + 1.0)), 0.0, col);
    }
}

/// Seconds a peak stays marked, and how fast (meter height per second) the mark falls after.
const PEAK_HOLD: f64 = 1.5;
const PEAK_FALL: f32 = 0.6;

/// The peak-hold state `(peak, when)` after a new `level` at `now`, and where the mark is shown.
pub(crate) fn peak_hold((peak, at): (f32, f64), level: f32, now: f64) -> ((f32, f64), f32) {
    let fall = ((now - at - PEAK_HOLD).max(0.0) as f32) * PEAK_FALL;
    let shown = (peak - fall).max(level);
    if level >= peak - fall { ((level, now), level) } else { ((peak, at), shown) }
}

#[cfg(test)]
#[test]
fn a_peak_stays_marked_then_falls() {
    let (state, shown) = peak_hold((0.0, 0.0), 0.9, 10.0);
    assert_eq!(shown, 0.9);
    let (state, shown) = peak_hold(state, 0.2, 11.0);
    assert_eq!(shown, 0.9, "held for 1.5 s");
    let (state, shown) = peak_hold(state, 0.2, 12.0);
    assert!((shown - 0.6).abs() < 1e-3, "then falls: {shown}");
    let (_, shown) = peak_hold(state, 0.2, 20.0);
    assert_eq!(shown, 0.2, "never below the level");
    let (_, shown) = peak_hold(((0.5, 0.0), 0.0).0, 0.7, 0.1);
    assert_eq!(shown, 0.7, "a higher level is the new peak");
}
