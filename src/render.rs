// Dibujo de la tira: la cuerda, las pinzas y lo que cuelga. Independiente de Windows.
#![allow(dead_code)]
use crate::art::{self, paint_color, rgba, rrect};
use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};
use tiny_skia::*;

pub struct Fonts {
    pub reg: FontVec,
    pub bold: FontVec,
}

impl Fonts {
    pub fn load() -> Fonts {
        let tryload = |paths: &[&str]| -> Option<FontVec> {
            for p in paths {
                if let Ok(b) = std::fs::read(p) {
                    if let Ok(f) = FontVec::try_from_vec(b) {
                        return Some(f);
                    }
                }
            }
            None
        };
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let reg = tryload(&[&format!("{windir}\\Fonts\\segoeui.ttf")])
            .unwrap_or_else(|| FontVec::try_from_vec(include_bytes!("../assets/DejaVuSans.ttf").to_vec()).unwrap());
        let bold = tryload(&[&format!("{windir}\\Fonts\\seguisb.ttf"), &format!("{windir}\\Fonts\\segoeuib.ttf")])
            .unwrap_or_else(|| FontVec::try_from_vec(include_bytes!("../assets/DejaVuSans-Bold.ttf").to_vec()).unwrap());
        Fonts { reg, bold }
    }
}

pub fn text_width(font: &FontVec, px: f32, s: &str) -> f32 {
    let sf = font.as_scaled(PxScale::from(px));
    let mut w = 0.0;
    let mut prev = None;
    for c in s.chars() {
        let id = sf.glyph_id(c);
        if let Some(p) = prev {
            w += sf.kern(p, id);
        }
        w += sf.h_advance(id);
        prev = Some(id);
    }
    w
}

fn blend(pm: &mut Pixmap, x: i32, y: i32, col: [u8; 4], cov: f32) {
    if x < 0 || y < 0 || x >= pm.width() as i32 || y >= pm.height() as i32 {
        return;
    }
    let a = (col[3] as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let i = ((y as u32 * pm.width() + x as u32) * 4) as usize;
    let d = pm.data_mut();
    for k in 0..3 {
        d[i + k] = (col[k] as f32 * a + d[i + k] as f32 * (1.0 - a)).round().min(255.0) as u8;
    }
    d[i + 3] = (255.0 * a + d[i + 3] as f32 * (1.0 - a)).round().min(255.0) as u8;
}

/// Dibuja texto con la línea base en `y`. Devuelve la x final.
pub fn draw_text(pm: &mut Pixmap, font: &FontVec, px: f32, x: f32, y: f32, col: [u8; 4], s: &str) -> f32 {
    let scale = PxScale::from(px);
    let sf = font.as_scaled(scale);
    let mut pen = x;
    let mut prev = None;
    for c in s.chars() {
        let id = sf.glyph_id(c);
        if let Some(p) = prev {
            pen += sf.kern(p, id);
        }
        let g = id.with_scale_and_position(scale, point(pen, y));
        if let Some(og) = font.outline_glyph(g) {
            let b = og.px_bounds();
            og.draw(|gx, gy, cov| blend(pm, b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, col, cov));
        }
        pen += sf.h_advance(id);
        prev = Some(id);
    }
    pen
}

pub fn ellipsize(font: &FontVec, px: f32, s: &str, maxw: f32) -> String {
    if text_width(font, px, s) <= maxw {
        return s.to_string();
    }
    let mut out: String = String::new();
    for c in s.chars() {
        let mut t = out.clone();
        t.push(c);
        t.push('…');
        if text_width(font, px, &t) > maxw {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

pub fn wrap(font: &FontVec, px: f32, text: &str, maxw: f32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = vec![];
    for para in text.lines() {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if text_width(font, px, &cand) <= maxw {
                cur = cand;
            } else {
                if !cur.is_empty() {
                    lines.push(cur);
                }
                cur = if text_width(font, px, word) > maxw { ellipsize(font, px, word, maxw) } else { word.to_string() };
            }
            if lines.len() >= max_lines {
                break;
            }
        }
        if lines.len() >= max_lines {
            break;
        }
        lines.push(cur);
    }
    while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
    }
    lines
}

pub enum CardContent<'a> {
    Image(&'a Pixmap),
    Note { title: String, body: String },
    Link { host: String, path: String },
}

pub struct CardView<'a> {
    pub id: u64,
    pub content: CardContent<'a>,
    pub pinned: bool,
    pub title: String,
    pub hint: String,
}

pub struct SearchView {
    pub query: String,
    pub caret: bool,
    pub count: usize,
}

pub struct Scene<'a> {
    pub w: u32,
    pub h: u32,
    pub s: f32,
    pub cards: Vec<CardView<'a>>,
    pub hovered: Option<usize>,
    pub hover_close: bool,
    pub search: Option<SearchView>,
    pub toast: Option<String>,
    pub total_items: usize,
    pub scroll: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub cx: f32,
    pub x: f32,
    pub top: f32,
    pub w: f32,
    pub h: f32,
    pub angle: f32,
    pub peg_y: f32,
}

pub const STRIP_H: f32 = 252.0;
const GAP: f32 = 22.0;
const KNOT_GAP: f32 = 30.0;
const MARGIN: f32 = 34.0;
const PEG_H: f32 = 30.0;

pub fn cord_y(x: f32, w: f32, s: f32) -> f32 {
    let t = (x / w.max(1.0)).clamp(0.0, 1.0);
    (16.0 + 22.0 * 4.0 * t * (1.0 - t)) * s
}

pub fn card_size(c: &CardContent) -> (f32, f32) {
    match c {
        CardContent::Image(p) => {
            let (tw, th) = (p.width().max(1) as f32, p.height().max(1) as f32);
            let k = (170.0 / tw).min(118.0 / th);
            ((tw * k).clamp(64.0, 170.0), (th * k).clamp(44.0, 118.0))
        }
        _ => (152.0, 112.0),
    }
}

fn angle_for(id: u64) -> f32 {
    let h = id.wrapping_mul(0x9E3779B97F4A7C15) >> 59; // 0..31
    ((h % 9) as f32 - 4.0) * 0.6
}

pub struct Layout {
    pub slots: Vec<Slot>,
    pub knot_x: Option<f32>,
    pub total: f32,
    pub avail: f32,
}

pub fn layout(sc: &Scene) -> Layout {
    let s = sc.s;
    let w = sc.w as f32;
    let n = sc.cards.len();
    let pinned = sc.cards.iter().take_while(|c| c.pinned).count();
    let sizes: Vec<(f32, f32)> = sc.cards.iter().map(|c| {
        let (a, b) = card_size(&c.content);
        (a * s, b * s)
    }).collect();
    let mut total: f32 = sizes.iter().map(|z| z.0).sum::<f32>() + GAP * s * (n.saturating_sub(1)) as f32;
    let has_knot = pinned > 0 && pinned < n;
    if has_knot {
        total += KNOT_GAP * s;
    }
    let avail = w - 2.0 * MARGIN * s;
    let mut x = if total <= avail { (w - total) / 2.0 } else { MARGIN * s - sc.scroll };
    let mut slots = vec![];
    let mut knot_x = None;
    for (i, c) in sc.cards.iter().enumerate() {
        if has_knot && i == pinned {
            knot_x = Some(x - GAP * s / 2.0 + KNOT_GAP * s / 2.0 - 2.0 * s);
            x += KNOT_GAP * s;
        }
        let (cw, ch) = sizes[i];
        let cx = x + cw / 2.0;
        let peg_y = cord_y(cx, w, s);
        slots.push(Slot { cx, x, top: peg_y + 6.0 * s, w: cw, h: ch, angle: angle_for(c.id), peg_y });
        x += cw + GAP * s;
    }
    Layout { slots, knot_x, total, avail }
}

/// Punto (en coordenadas de la tira) -> (índice de tarjeta, ¿sobre la ×?)
pub fn hit_test(sc: &Scene, lay: &Layout, px: f32, py: f32) -> Option<(usize, bool)> {
    let s = sc.s;
    let order: Vec<usize> = match sc.hovered {
        Some(h) if h < lay.slots.len() => std::iter::once(h).chain((0..lay.slots.len()).filter(|&i| i != h)).collect(),
        _ => (0..lay.slots.len()).collect(),
    };
    for i in order {
        let sl = &lay.slots[i];
        let a = -sl.angle.to_radians();
        let (dx, dy) = (px - sl.cx, py - sl.peg_y);
        let rx = sl.cx + dx * a.cos() - dy * a.sin();
        let ry = sl.peg_y + dx * a.sin() + dy * a.cos();
        let pad = 3.0 * s;
        if rx >= sl.x - pad && rx <= sl.x + sl.w + pad && ry >= sl.peg_y - 12.0 * s && ry <= sl.top + sl.h + pad {
            let (bx, by) = (sl.x + sl.w - 13.0 * s, sl.top + 13.0 * s);
            let close = (rx - bx).powi(2) + (ry - by).powi(2) <= (11.0 * s).powi(2);
            return Some((i, close));
        }
    }
    None
}

pub fn content_bottom(sc: &Scene, lay: &Layout) -> f32 {
    let mut b = lay.slots.iter().map(|sl| sl.top + sl.h).fold(60.0 * sc.s, f32::max);
    if sc.cards.is_empty() {
        b = b.max(120.0 * sc.s);
    }
    if sc.search.is_some() {
        b = sc.h as f32;
    }
    b
}

fn render_card(c: &CardView, sc: &Scene, f: &Fonts, w: f32, h: f32, hovered: bool, hover_close: bool) -> Pixmap {
    let s = sc.s;
    let m = 12.0 * s;
    let mut pm = Pixmap::new((w + 2.0 * m).ceil() as u32, (h + 2.0 * m).ceil() as u32).unwrap();
    let id = Transform::identity();
    // sombra suave en capas
    for k in 0..4 {
        let e = (k as f32 + 1.0) * 1.6 * s;
        let p = rrect(m - e * 0.5, m + e * 0.6, w + e, h + e * 0.6, 9.0 * s + e);
        pm.fill_path(&p, &paint_color(rgba(0, 0, 0, if hovered { 22 } else { 16 })), FillRule::Winding, id, None);
    }
    let frame = rrect(m, m, w, h, 8.0 * s);
    match &c.content {
        CardContent::Image(thumb) => {
            pm.fill_path(&frame, &paint_color(rgba(255, 255, 255, 250)), FillRule::Winding, id, None);
            let inset = 5.0 * s;
            let (iw, ih) = (w - 2.0 * inset, h - 2.0 * inset);
            let inner = rrect(m + inset, m + inset, iw, ih, 4.0 * s);
            let (tw, th) = (thumb.width() as f32, thumb.height() as f32);
            let k = (iw / tw).max(ih / th);
            let ox = m + inset + (iw - tw * k) / 2.0;
            let oy = m + inset + (ih - th * k) / 2.0;
            let pat = Pattern::new(thumb.as_ref(), SpreadMode::Pad, FilterQuality::Bicubic, 1.0, Transform::from_row(k, 0.0, 0.0, k, ox, oy));
            let mut p = Paint::default();
            p.shader = pat;
            p.anti_alias = true;
            pm.fill_path(&inner, &p, FillRule::Winding, id, None);
            pm.stroke_path(&inner, &paint_color(rgba(0, 0, 0, 30)), &Stroke { width: 1.0 * s, ..Default::default() }, id, None);
        }
        CardContent::Note { title, body } => {
            if let Some(g) = LinearGradient::new(Point::from_xy(0.0, m), Point::from_xy(0.0, m + h), vec![
                GradientStop::new(0.0, rgba(0xFF, 0xF9, 0xDB, 252)),
                GradientStop::new(1.0, rgba(0xFF, 0xF1, 0xB8, 252)),
            ], SpreadMode::Pad, id) {
                let mut p = Paint::default();
                p.shader = g;
                p.anti_alias = true;
                pm.fill_path(&frame, &p, FillRule::Winding, id, None);
            }
            let pad = 11.0 * s;
            let tw = w - 2.0 * pad;
            let t = ellipsize(&f.bold, 13.5 * s, title, if hovered { tw - 18.0 * s } else { tw });
            draw_text(&mut pm, &f.bold, 13.5 * s, m + pad, m + pad + 12.0 * s, [0x3B, 0x32, 0x1E, 255], &t);
            let lines = wrap(&f.reg, 11.5 * s, body, tw, 5);
            let mut y = m + pad + 30.0 * s;
            for l in lines {
                if y > m + h - 8.0 * s {
                    break;
                }
                draw_text(&mut pm, &f.reg, 11.5 * s, m + pad, y, [0x5A, 0x50, 0x3A, 255], &l);
                y += 15.0 * s;
            }
        }
        CardContent::Link { host, path } => {
            pm.fill_path(&frame, &paint_color(rgba(255, 255, 255, 252)), FillRule::Winding, id, None);
            // franja superior azul con un globo terráqueo dibujado
            let band = rrect(m, m, w, 42.0 * s, 8.0 * s);
            let mut bm = Mask::new(pm.width(), pm.height()).unwrap();
            bm.fill_path(&frame, FillRule::Winding, true, id);
            pm.fill_path(&band, &paint_color(rgba(0xDB, 0xEA, 0xFE, 255)), FillRule::Winding, id, Some(&bm));
            let rect = PathBuilder::from_rect(Rect::from_xywh(m, m + 30.0 * s, w, 12.0 * s).unwrap());
            pm.fill_path(&rect, &paint_color(rgba(0xDB, 0xEA, 0xFE, 255)), FillRule::Winding, id, Some(&bm));
            let (gx, gy, gr) = (m + 24.0 * s, m + 21.0 * s, 11.0 * s);
            let blue = rgba(0x1D, 0x4E, 0xD8, 255);
            let st = Stroke { width: 1.6 * s, ..Default::default() };
            pm.stroke_path(&art::circle(gx, gy, gr), &paint_color(blue), &st, id, None);
            let mut pb = PathBuilder::new();
            pb.push_oval(Rect::from_xywh(gx - gr * 0.45, gy - gr, gr * 0.9, gr * 2.0).unwrap());
            pb.move_to(gx - gr, gy);
            pb.line_to(gx + gr, gy);
            pb.move_to(gx - gr * 0.85, gy - gr * 0.5);
            pb.line_to(gx + gr * 0.85, gy - gr * 0.5);
            pb.move_to(gx - gr * 0.85, gy + gr * 0.5);
            pb.line_to(gx + gr * 0.85, gy + gr * 0.5);
            pm.stroke_path(&pb.finish().unwrap(), &paint_color(blue), &Stroke { width: 1.2 * s, ..Default::default() }, id, None);
            draw_text(&mut pm, &f.bold, 11.0 * s, m + 42.0 * s, m + 25.0 * s, [0x1D, 0x4E, 0xD8, 255], "Enlace");
            let pad = 11.0 * s;
            let tw = w - 2.0 * pad;
            let hh = ellipsize(&f.bold, 13.5 * s, host, tw);
            draw_text(&mut pm, &f.bold, 13.5 * s, m + pad, m + 64.0 * s, [0x11, 0x18, 0x27, 255], &hh);
            let lines = wrap(&f.reg, 11.0 * s, &path.replace('/', " /").trim().replace(" /", "/"), tw, 2);
            let mut y = m + 82.0 * s;
            for l in lines.iter().take(2) {
                let l = ellipsize(&f.reg, 11.0 * s, l, tw);
                draw_text(&mut pm, &f.reg, 11.0 * s, m + pad, y, [0x6B, 0x72, 0x80, 255], &l);
                y += 14.0 * s;
            }
        }
    }
    pm.stroke_path(&frame, &paint_color(rgba(0, 0, 0, 34)), &Stroke { width: 1.0 * s, ..Default::default() }, id, None);
    if hovered {
        let (bx, by, br) = (m + w - 13.0 * s, m + 13.0 * s, 9.5 * s);
        pm.fill_path(&art::circle(bx, by, br), &paint_color(if hover_close { rgba(0xDC, 0x26, 0x26, 235) } else { rgba(0x1F, 0x29, 0x37, 200) }), FillRule::Winding, id, None);
        let d = 3.8 * s;
        let mut pb = PathBuilder::new();
        pb.move_to(bx - d, by - d);
        pb.line_to(bx + d, by + d);
        pb.move_to(bx + d, by - d);
        pb.line_to(bx - d, by + d);
        pm.stroke_path(&pb.finish().unwrap(), &paint_color(rgba(255, 255, 255, 255)), &Stroke { width: 1.8 * s, line_cap: LineCap::Round, ..Default::default() }, id, None);
    }
    pm
}

fn pill(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, s: f32, dark: bool) {
    let id = Transform::identity();
    for k in 0..3 {
        let e = (k as f32 + 1.0) * 1.5 * s;
        pm.fill_path(&rrect(x - e * 0.5, y + e * 0.5, w + e, h + e * 0.5, h / 2.0 + e), &paint_color(rgba(0, 0, 0, 14)), FillRule::Winding, id, None);
    }
    let p = rrect(x, y, w, h, h / 2.0);
    pm.fill_path(&p, &paint_color(if dark { rgba(0x1F, 0x29, 0x37, 238) } else { rgba(255, 255, 255, 246) }), FillRule::Winding, id, None);
    pm.stroke_path(&p, &paint_color(rgba(0, 0, 0, 30)), &Stroke { width: 1.0 * s, ..Default::default() }, id, None);
}

pub fn render(sc: &Scene, f: &Fonts) -> Pixmap {
    let (w, h, s) = (sc.w, sc.h, sc.s);
    let mut pm = Pixmap::new(w, h).unwrap();
    let id = Transform::identity();
    let lay = layout(sc);
    let wf = w as f32;
    // la cuerda
    let mut pb = PathBuilder::new();
    let steps = 48;
    for i in 0..=steps {
        let x = wf * i as f32 / steps as f32;
        let y = cord_y(x, wf, s);
        if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
    }
    let cord = pb.finish().unwrap();
    pm.stroke_path(&cord, &paint_color(rgba(0, 0, 0, 45)), &Stroke { width: 4.5 * s, ..Default::default() }, Transform::from_translate(0.0, 2.5 * s), None);
    pm.stroke_path(&cord, &paint_color(rgba(0x7A, 0x66, 0x50, 255)), &Stroke { width: 3.4 * s, ..Default::default() }, id, None);
    let mut dash = Stroke { width: 1.3 * s, ..Default::default() };
    dash.dash = StrokeDash::new(vec![4.0 * s, 3.0 * s], 0.0);
    pm.stroke_path(&cord, &paint_color(rgba(0xE3, 0xD0, 0xAE, 230)), &dash, Transform::from_translate(0.0, -0.4 * s), None);
    if let Some(kx) = lay.knot_x {
        let ky = cord_y(kx, wf, s);
        pm.fill_path(&art::circle(kx, ky + 1.0 * s, 5.5 * s), &paint_color(rgba(0, 0, 0, 50)), FillRule::Winding, Transform::from_translate(0.0, 1.5 * s), None);
        pm.fill_path(&art::circle(kx, ky, 5.5 * s), &paint_color(rgba(0x6B, 0x57, 0x42, 255)), FillRule::Winding, id, None);
        pm.fill_path(&art::circle(kx - 1.5 * s, ky - 1.5 * s, 2.0 * s), &paint_color(rgba(0xE3, 0xD0, 0xAE, 200)), FillRule::Winding, id, None);
    }
    // tarjetas: primero las normales, la señalada al final para que quede encima
    let mut order: Vec<usize> = (0..lay.slots.len()).filter(|&i| Some(i) != sc.hovered).collect();
    if let Some(hv) = sc.hovered {
        if hv < lay.slots.len() {
            order.push(hv);
        }
    }
    let m = 12.0 * s;
    for i in order {
        let sl = lay.slots[i];
        if sl.x + sl.w < -20.0 * s || sl.x > wf + 20.0 * s {
            continue;
        }
        let hv = Some(i) == sc.hovered;
        let card = render_card(&sc.cards[i], sc, f, sl.w, sl.h, hv, hv && sc.hover_close);
        let rot = Transform::from_rotate_at(sl.angle, sl.cx, sl.peg_y);
        let lift = if hv {
            Transform::from_translate(-sl.cx, -sl.peg_y).post_scale(1.05, 1.05).post_translate(sl.cx, sl.peg_y)
        } else {
            id
        };
        let ts = Transform::from_translate(sl.x - m, sl.top - m).post_concat(lift).post_concat(rot);
        pm.draw_pixmap(0, 0, card.as_ref(), &PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() }, ts, None);
        let ph = PEG_H * s;
        art::draw_peg(&mut pm, sl.cx, sl.peg_y - 0.45 * ph, ph, sc.cards[i].pinned, rot);
    }
    // etiqueta bajo la tarjeta señalada
    if let Some(hv) = sc.hovered {
        if let (Some(sl), Some(c)) = (lay.slots.get(hv), sc.cards.get(hv)) {
            let (l1, l2) = match &sc.toast {
                Some(t) => (t.clone(), String::new()),
                None => (c.title.clone(), c.hint.clone()),
            };
            let l1 = ellipsize(&f.bold, 12.5 * s, &l1, 300.0 * s);
            let tw = text_width(&f.bold, 12.5 * s, &l1).max(if l2.is_empty() { 0.0 } else { text_width(&f.reg, 11.0 * s, &l2) });
            let pw = tw + 26.0 * s;
            let ph = if l2.is_empty() { 26.0 * s } else { 40.0 * s };
            let px = (sl.cx - pw / 2.0).clamp(6.0 * s, wf - pw - 6.0 * s);
            let py = sl.top + sl.h * 1.05 + 10.0 * s;
            let dark = sc.toast.is_some();
            pill(&mut pm, px, py, pw, ph, s, dark);
            let tc = if dark { [255, 255, 255, 255] } else { [0x11, 0x18, 0x27, 255] };
            draw_text(&mut pm, &f.bold, 12.5 * s, px + 13.0 * s, py + 17.5 * s, tc, &l1);
            if !l2.is_empty() {
                draw_text(&mut pm, &f.reg, 11.0 * s, px + 13.0 * s, py + 32.0 * s, [0x6B, 0x72, 0x80, 255], &l2);
            }
        }
    }
    // cuerda vacía
    if sc.cards.is_empty() && sc.search.as_ref().map(|q| q.query.trim().is_empty()).unwrap_or(true) {
        let l1 = "Aquí se cuelgan tus capturas y lo que copies";
        let l2 = "Win+Mayús+S captura · Ctrl+Alt+T muestra u oculta · Ctrl+Alt+F busca";
        let tw = text_width(&f.bold, 13.0 * s, l1).max(text_width(&f.reg, 11.5 * s, l2));
        let pw = tw + 36.0 * s;
        let px = (wf - pw) / 2.0;
        let py = 62.0 * s;
        pill(&mut pm, px, py, pw, 46.0 * s, s, false);
        draw_text(&mut pm, &f.bold, 13.0 * s, px + 18.0 * s, py + 19.0 * s, [0x11, 0x18, 0x27, 255], l1);
        draw_text(&mut pm, &f.reg, 11.5 * s, px + 18.0 * s, py + 36.0 * s, [0x6B, 0x72, 0x80, 255], l2);
    }
    // caja de búsqueda
    if let Some(q) = &sc.search {
        let bw = 380.0 * s;
        let bh = 36.0 * s;
        let bx = (wf - bw) / 2.0;
        let by = h as f32 - bh - 10.0 * s;
        pill(&mut pm, bx, by, bw, bh, s, false);
        // lupa
        let (lx, ly) = (bx + 20.0 * s, by + bh / 2.0 - 1.0 * s);
        let grey = rgba(0x6B, 0x72, 0x80, 255);
        pm.stroke_path(&art::circle(lx, ly, 6.0 * s), &paint_color(grey), &Stroke { width: 1.8 * s, ..Default::default() }, id, None);
        let mut pb = PathBuilder::new();
        pb.move_to(lx + 4.3 * s, ly + 4.3 * s);
        pb.line_to(lx + 8.8 * s, ly + 8.8 * s);
        pm.stroke_path(&pb.finish().unwrap(), &paint_color(grey), &Stroke { width: 2.0 * s, line_cap: LineCap::Round, ..Default::default() }, id, None);
        let tx = bx + 36.0 * s;
        let base = by + bh / 2.0 + 5.0 * s;
        let right = if q.query.trim().is_empty() {
            String::new()
        } else if q.count == 1 {
            "1 resultado".into()
        } else {
            format!("{} resultados", q.count)
        };
        let rw = text_width(&f.reg, 11.5 * s, &right);
        draw_text(&mut pm, &f.reg, 11.5 * s, bx + bw - rw - 18.0 * s, base - 0.5 * s, [0x6B, 0x72, 0x80, 255], &right);
        let maxw = bw - 60.0 * s - rw - 10.0 * s;
        let endx = if q.query.is_empty() {
            draw_text(&mut pm, &f.reg, 13.5 * s, tx, base, [0x9C, 0xA3, 0xAF, 255], "Buscar en la cuerda…");
            tx
        } else {
            let mut shown = q.query.clone();
            while text_width(&f.reg, 13.5 * s, &shown) > maxw && !shown.is_empty() {
                shown.remove(0);
            }
            draw_text(&mut pm, &f.reg, 13.5 * s, tx, base, [0x11, 0x18, 0x27, 255], &shown)
        };
        if q.caret {
            let r = PathBuilder::from_rect(Rect::from_xywh(endx + 1.0 * s, by + 9.0 * s, 1.5 * s, bh - 18.0 * s).unwrap());
            pm.fill_path(&r, &paint_color(rgba(0x0F, 0x76, 0x6E, 255)), FillRule::Winding, id, None);
        }
        if sc.cards.is_empty() && !q.query.trim().is_empty() {
            let l = format!("Nada en la cuerda coincide con «{}»", q.query.trim());
            let tw = text_width(&f.reg, 12.5 * s, &l);
            let px = (wf - tw - 30.0 * s) / 2.0;
            pill(&mut pm, px, 64.0 * s, tw + 30.0 * s, 28.0 * s, s, false);
            draw_text(&mut pm, &f.reg, 12.5 * s, px + 15.0 * s, 82.5 * s, [0x37, 0x41, 0x51, 255], &l);
        }
    }
    pm
}
