//! La barra: (estadísticas)      (workspaces + visualizador)      (reloj | batería bandeja)
//!
//! Gotas que cuelgan del borde de arriba de la pantalla: pegadas a él con esquinas
//! cóncavas y redondeadas abajo, sobre una franja transparente. La bandeja abre el panel
//! de control (crate::panel); las estadísticas (crate::modules::stats) abren su gráfica.

use crate::{
    modules::{
        audio::Volume,
        bluetooth::Bluetooth,
        clock::Clock,
        stats::Stats,
        system::{Battery, Cpu, Memory, Network},
        tray::Tray,
        visualizer::Visualizer,
        workspaces::Workspaces,
    },
    shared::Shared,
    theme::Theme,
};
use gpui::{
    AnyView, Context, Div, FontWeight, Hsla, IntoElement, PathBuilder, Pixels, Point, Render, Window, canvas, div,
    point, prelude::*, px,
};

/// Alto de la ventana de la barra (zona reservada) y de cada gota.
pub const HEIGHT: f32 = 26.;
pub const FONT: &str = "JetBrainsMono Nerd Font";
/// Esquina cóncava con la que cada gota se une al borde de arriba.
const FILLET: f32 = 8.;
/// Margen a los lados (deja sitio a la esquina cóncava de las gotas de los extremos).
pub const SIDE: f32 = FILLET + 3.;
/// Entre gota y gota (las dos esquinas cóncavas y algo de aire).
const GAP: f32 = 2. * FILLET + 6.;
/// Separación entre una gota y la tarjeta que abre debajo (panel, calendario).
pub const POPUP_GAP: f32 = 6.;

pub struct Bar {
    stats: AnyView,
    /// Los workspaces dentro del visualizador de audio (la gota del centro).
    center: AnyView,
    clock: AnyView,
    tray: AnyView,
}

/// Contorno de una gota de `w` de ancho, inset `i` px: pegada arriba (con esquinas
/// cóncavas hacia fuera) y redondeada abajo.
fn drop_outline(path: &mut PathBuilder, o: Point<Pixels>, w: f32, h: f32, i: f32) {
    let p = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
    let (x0, x1, y1) = (i, w - i, h - i);
    let f = FILLET;
    let r = ((y1) / 2.).min((x1 - x0) / 2.).max(0.);
    path.move_to(p(x0 - f, 0.));
    path.curve_to(p(x0, f), p(x0, 0.));
    path.line_to(p(x0, y1 - r));
    path.curve_to(p(x0 + r, y1), p(x0, y1));
    path.line_to(p(x1 - r, y1));
    path.curve_to(p(x1, y1 - r), p(x1, y1));
    path.line_to(p(x1, f));
    path.curve_to(p(x1 + f, 0.), p(x1, 0.));
    path.close();
}

/// Gota: el fondo de la barra con un borde fino (salvo arriba, donde toca la pantalla).
fn drop(bg: Hsla, border: Hsla) -> Div {
    div()
        .relative()
        .h(px(HEIGHT))
        .flex()
        .items_center()
        .px(px(10.))
        .child(
            canvas(
                |_, _, _| (),
                move |b, _, window, _| {
                    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                    let mut body = PathBuilder::fill();
                    drop_outline(&mut body, b.origin, w, h, 1.);
                    if let Ok(path) = body.build() {
                        window.paint_path(path, bg);
                    }
                    // Borde: el contorno menos el de dentro (relleno par-impar).
                    let mut ring = PathBuilder::fill();
                    drop_outline(&mut ring, b.origin, w, h, 0.);
                    drop_outline(&mut ring, b.origin, w, h, 1.);
                    if let Ok(path) = ring.build() {
                        window.paint_path(path, border);
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}

impl Bar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Una sola entidad por fuente de datos, compartida con la bandeja y el panel.
        let shared = Shared {
            cpu: cx.new(Cpu::new),
            mem: cx.new(Memory::new),
            bat: cx.new(Battery::new),
            vol: cx.new(Volume::new),
            net: cx.new(Network::new),
            bt: cx.new(Bluetooth::new),
        };
        cx.set_global(shared);
        Bar {
            stats: cx.new(Stats::new).into(),
            center: {
                let workspaces: AnyView = cx.new(Workspaces::new).into();
                cx.new(|cx| Visualizer::new(workspaces, cx)).into()
            },
            clock: cx.new(Clock::new).into(),
            tray: cx.new(Tray::new).into(),
        }
    }
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // La batería va junto a la bandeja.
        let battery: AnyView = cx.global::<Shared>().bat.clone().into();
        let t = cx.global::<Theme>();
        let (bg, border) = (t.bar_bg(), t.border());

        div()
            .size_full()
            .flex()
            .items_start()
            .px(px(SIDE))
            .font_family(FONT)
            .text_size(px(12.))
            .font_weight(FontWeight::BOLD)
            .text_color(t.fg)
            // Un clic en cualquier parte de la barra cierra los popups abiertos (los
            // módulos con menú paran la propagación para gestionar el suyo).
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| crate::popup::close_all(cx))
            .on_mouse_down(gpui::MouseButton::Right, |_, _, cx| crate::popup::close_all(cx))
            .whitespace_nowrap()
            // Lados con flex_1 (base 0): los workspaces quedan en el centro exacto.
            .child(
                div().flex_1().flex().child(drop(bg, border).child(self.stats.clone())),
            )
            .child(div().flex_none().px(px(GAP / 2.)).child(drop(bg, border).px(px(6.)).child(self.center.clone())))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .gap(px(GAP))
                    .child(
                        drop(bg, border)
                            .gap(px(10.))
                            .child(self.clock.clone())
                            .child(div().w(px(1.)).h(px(12.)).bg(Hsla { a: 0.25, ..t.fg }))
                            .child(battery)
                            .child(self.tray.clone()),
                    ),
            )
    }
}
