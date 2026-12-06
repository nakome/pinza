// Dibujo propio de Pinza: la pinza de la ropa y el icono de la aplicación.
// Se usa tanto en la app como en build.rs (para generar el .ico), así que solo depende de tiny-skia.
#![allow(dead_code)]
use tiny_skia::*;

pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

pub fn paint_color(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

pub fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.5523 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish().unwrap_or_else(|| PathBuilder::from_rect(Rect::from_xywh(x, y, w.max(1.0), h.max(1.0)).unwrap()))
}

pub fn circle(cx: f32, cy: f32, r: f32) -> Path {
    PathBuilder::from_circle(cx, cy, r.max(0.1)).unwrap()
}

fn line(pm: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: Color, ts: Transform) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(p) = pb.finish() {
        let st = Stroke { width: w, line_cap: LineCap::Round, ..Default::default() };
        pm.stroke_path(&p, &paint_color(c), &st, ts, None);
    }
}

/// Pinza de la ropa vista de frente. `top` es el extremo superior, `h` la altura total.
/// El muelle queda a 0,45·h, que es donde debe pasar la cuerda.
pub fn draw_peg(pm: &mut Pixmap, cx: f32, top: f32, h: f32, grey: bool, ts: Transform) {
    let w = h * 0.30;
    let (c1, c2, edge) = if grey {
        (rgba(0xA7, 0xAD, 0xB5, 255), rgba(0x5B, 0x62, 0x6C, 255), rgba(0x3A, 0x3F, 0x46, 255))
    } else {
        (rgba(0xF3, 0xC9, 0x8B, 255), rgba(0xC4, 0x86, 0x47, 255), rgba(0x86, 0x56, 0x28, 255))
    };
    // sombra
    let sh = rrect(cx - w / 2.0 + h * 0.035, top + h * 0.05, w, h, w * 0.42);
    pm.fill_path(&sh, &paint_color(rgba(0, 0, 0, 60)), FillRule::Winding, ts, None);
    // cuerpo de madera (o gris si está fijada)
    let body = rrect(cx - w / 2.0, top, w, h, w * 0.42);
    if let Some(g) = LinearGradient::new(
        Point::from_xy(cx - w / 2.0, top),
        Point::from_xy(cx + w / 2.0, top),
        vec![GradientStop::new(0.0, c1), GradientStop::new(1.0, c2)],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let mut p = Paint::default();
        p.shader = g;
        p.anti_alias = true;
        pm.fill_path(&body, &p, FillRule::Winding, ts, None);
    }
    let st = Stroke { width: (h * 0.03).max(0.7), ..Default::default() };
    pm.stroke_path(&body, &paint_color(edge), &st, ts, None);
    // ranura entre las dos mitades
    let mut e2 = edge;
    e2.set_alpha(0.55);
    line(pm, cx, top + h * 0.07, cx, top + h * 0.33, (h * 0.025).max(0.6), e2, ts);
    line(pm, cx, top + h * 0.58, cx, top + h * 0.93, (h * 0.025).max(0.6), e2, ts);
    // muelle de acero
    let sy = top + h * 0.36;
    let shh = h * 0.18;
    let spring = rrect(cx - w * 0.70, sy, w * 1.40, shh, shh * 0.5);
    if let Some(g) = LinearGradient::new(
        Point::from_xy(0.0, sy),
        Point::from_xy(0.0, sy + shh),
        vec![
            GradientStop::new(0.0, rgba(0xF1, 0xF3, 0xF6, 255)),
            GradientStop::new(1.0, rgba(0x88, 0x8F, 0x99, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let mut p = Paint::default();
        p.shader = g;
        p.anti_alias = true;
        pm.fill_path(&spring, &p, FillRule::Winding, ts, None);
    }
    let st2 = Stroke { width: (h * 0.022).max(0.6), ..Default::default() };
    pm.stroke_path(&spring, &paint_color(rgba(0x50, 0x56, 0x5E, 255)), &st2, ts, None);
    for i in 1..4 {
        let x = cx - w * 0.70 + w * 1.40 * i as f32 / 4.0;
        line(pm, x, sy + shh * 0.2, x, sy + shh * 0.8, (h * 0.016).max(0.5), rgba(0x5E, 0x64, 0x6D, 200), ts);
    }
}

/// Icono de la aplicación: una pinza sujetando una foto en una cuerda, sobre fondo turquesa.
pub fn app_icon(size: u32) -> Pixmap {
    let mut pm = Pixmap::new(size, size).unwrap();
    let s = size as f32 / 256.0;
    let id = Transform::identity();
    let bg = rrect(8.0 * s, 8.0 * s, 240.0 * s, 240.0 * s, 56.0 * s);
    if let Some(g) = LinearGradient::new(
        Point::from_xy(8.0 * s, 8.0 * s),
        Point::from_xy(248.0 * s, 248.0 * s),
        vec![
            GradientStop::new(0.0, rgba(0x14, 0xB8, 0xA6, 255)),
            GradientStop::new(1.0, rgba(0x0B, 0x5E, 0x6B, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let mut p = Paint::default();
        p.shader = g;
        p.anti_alias = true;
        pm.fill_path(&bg, &p, FillRule::Winding, id, None);
    }
    // cuerda
    let mut pb = PathBuilder::new();
    pb.move_to(8.0 * s, 58.0 * s);
    pb.quad_to(128.0 * s, 118.0 * s, 248.0 * s, 58.0 * s);
    let cord = pb.finish().unwrap();
    let mask_stroke = Stroke { width: (9.0 * s).max(1.2), line_cap: LineCap::Butt, ..Default::default() };
    let mut clip = Mask::new(size, size).unwrap();
    clip.fill_path(&bg, FillRule::Winding, true, id);
    pm.stroke_path(&cord, &paint_color(rgba(0, 0, 0, 50)), &Stroke { width: (9.0 * s).max(1.2), ..Default::default() }, Transform::from_translate(0.0, 4.0 * s), Some(&clip));
    pm.stroke_path(&cord, &paint_color(rgba(0xFF, 0xF7, 0xE8, 255)), &mask_stroke, id, Some(&clip));
    // foto colgada (ligeramente girada)
    let rot = Transform::from_rotate_at(-7.0, 128.0 * s, 88.0 * s);
    let card = rrect(62.0 * s, 98.0 * s, 132.0 * s, 124.0 * s, 14.0 * s);
    pm.fill_path(&card, &paint_color(rgba(0, 0, 0, 70)), FillRule::Winding, rot.pre_translate(0.0, 6.0 * s), None);
    pm.fill_path(&card, &paint_color(rgba(255, 255, 255, 255)), FillRule::Winding, rot, None);
    let inner = rrect(74.0 * s, 110.0 * s, 108.0 * s, 98.0 * s, 7.0 * s);
    pm.fill_path(&inner, &paint_color(rgba(0xBF, 0xE9, 0xFF, 255)), FillRule::Winding, rot, None);
    let mut innermask = Mask::new(size, size).unwrap();
    innermask.fill_path(&inner, FillRule::Winding, true, rot);
    pm.fill_path(&circle(156.0 * s, 132.0 * s, 11.0 * s), &paint_color(rgba(0xFA, 0xCC, 0x15, 255)), FillRule::Winding, rot, Some(&innermask));
    let mut m1 = PathBuilder::new();
    m1.move_to(70.0 * s, 212.0 * s);
    m1.line_to(112.0 * s, 150.0 * s);
    m1.line_to(150.0 * s, 212.0 * s);
    m1.close();
    pm.fill_path(&m1.finish().unwrap(), &paint_color(rgba(0x0E, 0xA5, 0xE9, 255)), FillRule::Winding, rot, Some(&innermask));
    let mut m2 = PathBuilder::new();
    m2.move_to(120.0 * s, 212.0 * s);
    m2.line_to(152.0 * s, 166.0 * s);
    m2.line_to(190.0 * s, 212.0 * s);
    m2.close();
    pm.fill_path(&m2.finish().unwrap(), &paint_color(rgba(0x03, 0x69, 0xA1, 255)), FillRule::Winding, rot, Some(&innermask));
    // la pinza, con el muelle sobre la cuerda
    let ph = 112.0 * s;
    draw_peg(&mut pm, 128.0 * s, 88.0 * s - 0.45 * ph, ph, false, rot);
    pm
}
