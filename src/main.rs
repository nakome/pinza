#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod art;
mod model;
mod render;
#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    win::run();
    #[cfg(not(windows))]
    demo::run();
}

/// En Linux solo existe un modo de dibujo de prueba, para revisar el aspecto de la tira.
#[cfg(not(windows))]
mod demo {
    use crate::render::*;
    use tiny_skia::*;
    pub fn run() {
        let args: Vec<String> = std::env::args().collect();
        let out = args.get(1).cloned().unwrap_or("demo.png".into());
        let mode = args.get(2).cloned().unwrap_or_default();
        let s: f32 = args.get(3).and_then(|x| x.parse().ok()).unwrap_or(1.25);
        let f = Fonts::load();
        let mk = |w: u32, h: u32, c: [u8; 3]| {
            let mut p = Pixmap::new(w, h).unwrap();
            p.fill(Color::from_rgba8(c[0], c[1], c[2], 255));
            let mut pb = PathBuilder::new();
            pb.push_rect(Rect::from_xywh(0.0, 0.0, w as f32, h as f32 * 0.18).unwrap());
            p.fill_path(&pb.finish().unwrap(), &crate::art::paint_color(Color::from_rgba8(40, 40, 60, 255)), FillRule::Winding, Transform::identity(), None);
            p
        };
        let t1 = mk(400, 225, [230, 236, 245]);
        let t2 = mk(300, 290, [250, 230, 220]);
        let t3 = mk(400, 160, [220, 245, 230]);
        let mut cards = vec![
            CardView { id: 11, content: CardContent::Image(&t1), pinned: true, title: "Factura proveedor".into(), hint: "Clic: copiar · Doble clic: abrir · Arrastrar: soltar en otra app".into() },
            CardView { id: 12, content: CardContent::Image(&t2), pinned: false, title: "Captura de pantalla".into(), hint: "Clic: copiar · Doble clic: abrir".into() },
            CardView { id: 13, content: CardContent::Note { title: "Lista para el jueves".into(), body: "Llamar a la imprenta\nRevisar presupuesto de la clínica y confirmar cita con el técnico".into() }, pinned: false, title: "Lista para el jueves".into(), hint: "Nota".into() },
            CardView { id: 14, content: CardContent::Link { host: "github.com".into(), path: "/alejandrobujan/proyecto/releases".into() }, pinned: false, title: "github.com".into(), hint: "Enlace".into() },
            CardView { id: 15, content: CardContent::Image(&t3), pinned: false, title: "Imagen copiada".into(), hint: "".into() },
        ];
        if mode == "empty" {
            cards.clear();
        }
        let w = (1920.0 * s / 1.25) as u32;
        let sc = Scene {
            w,
            h: (STRIP_H * s) as u32,
            s,
            cards,
            hovered: if mode == "hover" { Some(2) } else { None },
            hover_close: false,
            search: if mode == "search" { Some(SearchView { query: "jueves".into(), caret: true, count: 1 }) } else { None },
            toast: None,
            total_items: 5,
            scroll: 0.0,
        };
        let pm = render(&sc, &f);
        // fondo de escritorio neutro para ver la transparencia
        let mut bg = Pixmap::new(pm.width(), pm.height()).unwrap();
        bg.fill(Color::from_rgba8(0x5B, 0x7F, 0xA6, 255));
        bg.draw_pixmap(0, 0, pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        bg.save_png(&out).unwrap();
        crate::art::app_icon(256).save_png(out.replace(".png", "_icon.png")).unwrap();
        crate::art::app_icon(32).save_png(out.replace(".png", "_icon32.png")).unwrap();
    }
}
