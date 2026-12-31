//! La barra: (estadísticas) (reproductor)      (workspaces)      (reloj | batería bandeja)
//!
//! Gotas que cuelgan del borde de arriba de la pantalla: pegadas a él con esquinas
//! cóncavas y redondeadas abajo, sobre una franja transparente. La bandeja abre el panel
//! de control (crate::panel); las estadísticas (crate::modules::stats) abren su gráfica y
//! el reproductor (crate::modules::player), que solo está si algo suena, sus controles.
//!
//! Pulsos: cada pocos segundos nace un destello en un punto al azar del borde de una
//! gota al azar y lo recorre (en una dirección al azar) hasta salir por un extremo.

use crate::{
    modules::{
        audio::Volume,
        bluetooth::Bluetooth,
        clock::Clock,
        player::Player,
        stats::Stats,
        system::{Battery, Cpu, Disk, Memory, Network},
        tray::Tray,
        workspaces::Workspaces,
    },
    shared::Shared,
    theme::Theme,
};
use gpui::{
    AnyView, Context, Div, Entity, FontWeight, Hsla, IntoElement, PathBuilder, Pixels, Point, Render, Window, canvas, div,
    point, prelude::*, px,
};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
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

/// Gotas de la barra (estadísticas, centro, derecha, reproductor).
const DROPS: usize = 4;
const PLAYER: usize = 3;
/// Pulsos: largo de la cola, velocidad (px/s) y espera entre uno y otro (s).
const TAIL: f32 = 46.;
const SPEED: (f32, f32) = (110., 190.);
const SPAWN: (f32, f32) = (1.2, 3.5);

struct Pulse {
    drop: usize,
    /// Posición de nacimiento a lo largo del borde (px) y dirección (±1).
    from: f32,
    dir: f32,
    speed: f32,
    born: Instant,
}

/// Estado de los pulsos, compartido con los lienzos de las gotas (que miden su borde).
#[derive(Default)]
struct Pulses {
    list: Vec<Pulse>,
    /// Largo del borde de cada gota, medido al pintarla.
    lengths: [f32; DROPS],
    next: Option<Instant>,
    /// Ya hay un despertador pendiente para el siguiente pulso.
    waking: bool,
    seed: u32,
}

impl Pulses {
    fn rand(&mut self) -> f32 {
        // xorshift: basta para posiciones y esperas.
        let mut x = self.seed;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.seed = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }

    fn between(&mut self, (a, b): (f32, f32)) -> f32 {
        a + (b - a) * self.rand()
    }

    /// Nace el siguiente si toca y se olvidan los que ya salieron; devuelve, por gota,
    /// (cabeza, dirección, intensidad) de los que siguen en el borde.
    fn tick(&mut self, now: Instant) -> [Vec<(f32, f32, f32)>; DROPS] {
        let next = *self.next.get_or_insert(now + Duration::from_secs(1));
        if now >= next {
            let drop = ((self.rand() * DROPS as f32) as usize).min(DROPS - 1);
            let len = self.lengths[drop];
            if len > 0. {
                let from = self.rand() * len;
                let dir = if self.rand() < 0.5 { -1. } else { 1. };
                let speed = self.between(SPEED);
                self.list.push(Pulse { drop, from, dir, speed, born: now });
            }
            let wait = self.between(SPAWN);
            self.next = Some(now + Duration::from_secs_f32(wait));
        }
        let lengths = self.lengths;
        self.list.retain(|p| {
            let head = p.from + p.dir * p.speed * (now - p.born).as_secs_f32();
            head > -TAIL && head < lengths[p.drop] + TAIL
        });
        let mut out: [Vec<(f32, f32, f32)>; DROPS] = Default::default();
        for p in &self.list {
            let t = (now - p.born).as_secs_f32();
            // Se enciende en 0,15 s.
            let alpha = (t / 0.15).min(1.);
            out[p.drop].push((p.from + p.dir * p.speed * t, p.dir, alpha));
        }
        out
    }
}

pub struct Bar {
    pulses: Rc<RefCell<Pulses>>,
    stats: AnyView,
    player: Entity<Player>,
    /// La gota del centro.
    workspaces: AnyView,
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

/// Borde de una gota como polilínea (centro del trazo del borde) y su largo acumulado.
fn border_points(w: f32, h: f32) -> Vec<(f32, f32, f32)> {
    let (x0, x1, y1) = (0.5, w - 0.5, h - 0.5);
    let f = FILLET;
    let r = (y1 / 2.).min((x1 - x0) / 2.).max(0.);
    let mut pts: Vec<(f32, f32)> = vec![(x0 - f, 0.)];
    let quad = |pts: &mut Vec<(f32, f32)>, ctrl: (f32, f32), to: (f32, f32)| {
        let from = *pts.last().unwrap();
        for k in 1..=10 {
            let t = k as f32 / 10.;
            let u = 1. - t;
            pts.push((
                u * u * from.0 + 2. * u * t * ctrl.0 + t * t * to.0,
                u * u * from.1 + 2. * u * t * ctrl.1 + t * t * to.1,
            ));
        }
    };
    quad(&mut pts, (x0, 0.), (x0, f));
    pts.push((x0, y1 - r));
    quad(&mut pts, (x0, y1), (x0 + r, y1));
    pts.push((x1 - r, y1));
    quad(&mut pts, (x1, y1), (x1, y1 - r));
    pts.push((x1, f));
    quad(&mut pts, (x1, 0.), (x1 + f, 0.));
    let mut acc = 0.;
    let mut out = Vec::with_capacity(pts.len());
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i > 0 {
            let (px_, py_) = pts[i - 1];
            acc += ((x - px_).powi(2) + (y - py_).powi(2)).sqrt();
        }
        out.push((x, y, acc));
    }
    out
}

/// Trozo del borde entre los largos `a` y `b` (a < b), recortado a sus extremos.
fn border_slice(pts: &[(f32, f32, f32)], a: f32, b: f32) -> Vec<(f32, f32)> {
    let len = pts.last().map_or(0., |p| p.2);
    let (a, b) = (a.clamp(0., len), b.clamp(0., len));
    if b - a < 0.3 {
        return Vec::new();
    }
    let at = |s: f32| {
        let i = pts.partition_point(|p| p.2 < s).clamp(1, pts.len() - 1);
        let (p0, p1) = (pts[i - 1], pts[i]);
        let k = if p1.2 > p0.2 { (s - p0.2) / (p1.2 - p0.2) } else { 0. };
        (p0.0 + (p1.0 - p0.0) * k, p0.1 + (p1.1 - p0.1) * k)
    };
    let mut out = vec![at(a)];
    out.extend(pts.iter().filter(|p| p.2 > a && p.2 < b).map(|p| (p.0, p.1)));
    out.push(at(b));
    out
}

/// Gota: el fondo de la barra con un borde fino (salvo arriba, donde toca la pantalla)
/// y los pulsos que lo recorren.
fn drop(bg: Hsla, border: Hsla, glow: Hsla, idx: usize, pulses: Vec<(f32, f32, f32)>, state: Rc<RefCell<Pulses>>) -> Div {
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
                    // Pulsos: cabeza brillante y cola que se apaga, en trozos.
                    let pts = border_points(w, h);
                    state.borrow_mut().lengths[idx] = pts.last().map_or(0., |p| p.2);
                    const STEPS: usize = 10;
                    for &(head, dir, alpha) in &pulses {
                        for k in 0..STEPS {
                            let s0 = head - dir * TAIL * k as f32 / STEPS as f32;
                            let s1 = head - dir * TAIL * (k + 1) as f32 / STEPS as f32;
                            let seg = border_slice(&pts, s0.min(s1), s0.max(s1));
                            if seg.len() < 2 {
                                continue;
                            }
                            let fade = (1. - k as f32 / STEPS as f32).powi(2) * alpha;
                            for (width, a) in [(3.5, 0.25), (1.5, 1.)] {
                                let mut line = PathBuilder::stroke(px(width));
                                line.move_to(point(b.origin.x + px(seg[0].0), b.origin.y + px(seg[0].1)));
                                for &(x, y) in &seg[1..] {
                                    line.line_to(point(b.origin.x + px(x), b.origin.y + px(y)));
                                }
                                if let Ok(path) = line.build() {
                                    window.paint_path(path, Hsla { a: glow.a * fade * a, ..glow });
                                }
                            }
                        }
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
            disk: cx.new(Disk::new),
            bat: cx.new(Battery::new),
            vol: cx.new(Volume::new),
            net: cx.new(Network::new),
            bt: cx.new(Bluetooth::new),
        };
        cx.set_global(shared);
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos()) | 1;
        // Su gota aparece y desaparece con él.
        let player = cx.new(Player::new);
        cx.observe(&player, |_, _, cx| cx.notify()).detach();
        Bar {
            player,
            pulses: Rc::new(RefCell::new(Pulses { seed, ..Default::default() })),
            stats: cx.new(Stats::new).into(),
            workspaces: cx.new(Workspaces::new).into(),
            clock: cx.new(Clock::new).into(),
            tray: cx.new(Tray::new).into(),
        }
    }
}

impl Render for Bar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // La batería va junto a la bandeja.
        let battery: AnyView = cx.global::<Shared>().bat.clone().into();
        let (presence, sliding) = self.player.update(cx, |p, _| p.step());
        let t = cx.global::<Theme>();
        let (bg, border, glow) = (t.bar_bg(), t.border(), t.accent);
        if sliding {
            window.request_animation_frame();
        }
        if presence == 0. {
            // Sin gota no hay borde: ni nacen pulsos en ella ni siguen los que tuviera.
            self.pulses.borrow_mut().lengths[PLAYER] = -TAIL;
        }
        let [p0, p1, p2, p3] = self.pulses.borrow_mut().tick(Instant::now());
        if [&p0, &p1, &p2, &p3].iter().all(|p| p.is_empty()) {
            // Sin pulsos a la vista: volver a pintar cuando toque el siguiente (un solo
            // despertador a la vez).
            let mut st = self.pulses.borrow_mut();
            if !st.waking {
                st.waking = true;
                let wait = st.next.map(|n| n.saturating_duration_since(Instant::now()));
                let pulses = self.pulses.clone();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait.unwrap_or(Duration::from_secs(1))).await;
                    pulses.borrow_mut().waking = false;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        } else {
            window.request_animation_frame();
        }
        let st = &self.pulses;
        let drop = |idx: usize, p: Vec<(f32, f32, f32)>| drop(bg, border, glow, idx, p, st.clone());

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
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap(px(GAP))
                    .child(drop(0, p0).flex_none().child(self.stats.clone()))
                    // Si falta sitio encoge ella (recortando el título), no las demás.
                    .when(presence > 0., |d| {
                        d.child(
                            drop(PLAYER, p3)
                                .min_w_0()
                                .top(px(-HEIGHT * (1. - presence)))
                                .opacity(presence)
                                .child(self.player.clone()),
                        )
                    }),
            )
            .child(div().flex_none().px(px(GAP / 2.)).child(drop(1, p1).px(px(6.)).child(self.workspaces.clone())))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .gap(px(GAP))
                    .child(
                        drop(2, p2)
                            .gap(px(10.))
                            .child(self.clock.clone())
                            .child(div().w(px(1.)).h(px(12.)).bg(Hsla { a: 0.25, ..t.fg }))
                            .child(battery)
                            .child(self.tray.clone()),
                    ),
            )
    }
}
