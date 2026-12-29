//! Selector de fondos "cuarto oscuro" (`gpui-shell walls`, Mod+Shift+W).
//!
//! Capa a pantalla completa bajo la barra (detrás de ella, `BarStrip`): el fondo seleccionado la llena (tapa las
//! ventanas), así que lo que se ve es el escritorio tal como va a quedar. Abajo, un
//! carrete infinito de miniaturas con efecto lupa (crecen al acercarse al centro) que se
//! mueve con un muelle. Con el tema en modo "auto" la barra real se recolorea en vivo con
//! la paleta del fondo seleccionado (themegen.rs).
//!
//! ← → / rueda    recorrer             Enter / clic en el central   poner el fondo
//! R              ruleta (da vueltas y se frena en uno al azar)
//! T              tema: Aura <-> según el fondo (se guarda al poner el fondo)
//! Espacio        ocultar/mostrar la interfaz      Esc / clic derecho   cerrar
//!
//! Esc no deja rastro: la vista previa vive en esta capa, el fondo real (wallpaper.rs) solo
//! cambia con Enter, con un círculo `grow` que nace donde está la miniatura.

use crate::{
    bar::FONT,
    theme::Theme,
    themegen::{self, Mode},
    wallpaper,
};
use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, FontWeight, Global, Hsla, IntoElement,
    KeyDownEvent, MouseButton, ObjectFit, Render, ScrollDelta, ScrollEvent, SharedString,
    Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions,
    div, img, layer_shell::*, linear_color_stop, linear_gradient, point, prelude::*, px, size,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// Miniaturas del carrete, en píxeles.
const ICON: (u32, u32) = (320, 180);

// Carrete: tamaño base de una miniatura, cuánto crece la central y separación.
const CARD_W: f32 = 128.;
const CARD_H: f32 = 72.;
const ZOOM: f32 = 0.9;
/// Anchura de la lupa (varianza de la campana, en miniaturas).
const LENS: f32 = 1.5;
const GAP: f32 = 14.;
const STRIP_H: f32 = 160.;
const STRIP_BOTTOM: f32 = 26.;
const MARGIN: f32 = 44.;

const OPEN_MS: f32 = 260.;
const CLOSE_MS: f32 = 240.;
const FADE_MS: f32 = 380.;
const SETTLE_MS: f32 = 1100.;
/// Muelle del carrete: normal y, para la ruleta, más blando (vueltas largas).
const SPRING: (f32, f32) = (230., 0.92);
const SPIN_SPRING: (f32, f32) = (34., 0.9);

struct Wall {
    path: PathBuf,
    icon: PathBuf,
    screen: PathBuf,
    name: SharedString,
    meta: SharedString,
    current: bool,
    /// Paleta "según el fondo", calculada en segundo plano.
    theme: Option<Theme>,
}

pub struct Walls {
    focus: FocusHandle,
    walls: Vec<Wall>,
    loaded: bool,
    /// Posición del carrete (en miniaturas, sin límites: el carrete es infinito), su
    /// velocidad y su destino.
    pos: f32,
    vel: f32,
    target: f32,
    spinning: bool,
    /// Fondo de la vista previa y el anterior (para el fundido).
    shown: Option<usize>,
    prev: Option<usize>,
    changed: Instant,
    opened: Instant,
    closing: Option<Instant>,
    last_frame: Option<Instant>,
    /// Interfaz visible (Espacio) y su opacidad animada.
    chrome: bool,
    chrome_k: f32,
    mode: Mode,
    mode_at_open: Mode,
    theme_at_open: Theme,
    scroll: f32,
    /// Alto de esta capa y de la pantalla entera (lo mide `BarStrip`).
    view_h: f32,
    screen_h: f32,
}

#[derive(Default)]
struct Open(Option<WindowHandle<Walls>>);
impl Global for Open {}

fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

/// Rebote suave al final (el carrete "aterriza").
fn ease_out_back(t: f32) -> f32 {
    let (c1, c3) = (1.2, 2.2);
    1. + c3 * (t - 1.).powi(3) + c1 * (t - 1.).powi(2)
}

fn ms(since: Instant) -> f32 {
    since.elapsed().as_secs_f32() * 1000.
}

/// Función error (Abramowitz-Stegun, error < 1.5e-7).
fn erf(x: f32) -> f32 {
    let t = 1. / (1. + 0.3275911 * x.abs());
    let y = 1.
        - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592)
            * t
            * (-x * x).exp();
    y.copysign(x)
}

/// Escala de una miniatura a `d` miniaturas del centro (campana).
fn lens(d: f32) -> f32 {
    1. + ZOOM * (-d * d / LENS).exp()
}

/// Centro horizontal de la miniatura a `d` del centro: la integral de los anchos, para
/// que al crecer empujen a las vecinas sin solaparse (como un dock).
fn lens_x(d: f32) -> f32 {
    let k = LENS.sqrt();
    d * (CARD_W + GAP) + CARD_W * ZOOM * k * std::f32::consts::PI.sqrt() / 2. * erf(d / k)
}

/// "castlevania-5120x2880-20690.jpg" -> ("castlevania 20690", "5120 × 2880 · 4.2 MB")
fn describe(path: &std::path::Path) -> (SharedString, SharedString) {
    let file = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut res = None;
    let words: Vec<&str> = file
        .split(['-', '_'])
        .filter(|w| {
            let is_res = w.split_once('x').is_some_and(|(a, b)| {
                (3..=5).contains(&a.len()) && (3..=5).contains(&b.len())
                    && a.chars().chain(b.chars()).all(|c| c.is_ascii_digit())
            });
            if is_res && res.is_none() {
                res = w.split_once('x').map(|(a, b)| format!("{a} × {b}"));
            }
            !is_res && !w.is_empty()
        })
        .collect();
    let mb = std::fs::metadata(path).map(|m| m.len() as f32 / 1_048_576.).unwrap_or(0.);
    let size = if mb >= 1. { format!("{mb:.1} MB") } else { format!("{:.0} KB", mb * 1024.) };
    let meta = match res {
        Some(r) => format!("{r}  ·  {size}"),
        None => size,
    };
    (words.join(" ").into(), meta.into())
}

/// Los fondos con sus copias reducidas (los originales son de 5K+ y tardan en cargarse).
/// Solo la primera vez hay que generarlas: se reparten entre unos pocos hilos.
fn read_walls(screen: (u32, u32)) -> Vec<Wall> {
    let paths = wallpaper::list();
    let current = wallpaper::current();
    let load = |path: &PathBuf| {
        let copy = wallpaper::fitted(path, screen, "png").unwrap_or_else(|| path.clone());
        let icon = wallpaper::fitted(path, ICON, "jpg").unwrap_or_else(|| copy.clone());
        let (name, meta) = describe(path);
        Wall { icon, screen: copy, name, meta, current: current.as_ref() == Some(path), theme: None, path: path.clone() }
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut walls: Vec<Wall> = std::thread::scope(|s| {
        let work = || {
            let mut out = Vec::new();
            while let Some(path) = paths.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                out.push(load(path));
            }
            out
        };
        let threads: Vec<_> = (0..4).map(|_| s.spawn(work)).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap_or_default()).collect()
    });
    walls.sort_by(|a, b| a.path.cmp(&b.path));
    walls
}

impl Walls {
    /// Alto de la franja de la barra: lo que le falta a esta capa para llenar la pantalla.
    fn bar_strip(&self) -> f32 {
        if self.screen_h > 0. && self.view_h > 0. { (self.screen_h - self.view_h).max(0.) } else { 0. }
    }

    /// Opacidad de todo el selector al abrir y cerrar.
    fn alpha(&self) -> f32 {
        let open = (ms(self.opened) / OPEN_MS).min(1.);
        let close = self.closing.map_or(0., |t| (ms(t) / CLOSE_MS).min(1.));
        ease_out_cubic(open) * (1. - ease_out_cubic(close))
    }

    /// Vista previa a tamaño de pantalla (w×h), con su borde superior en `top`: el fondo
    /// anterior debajo y el nuevo encima, que aparece con un fundido y se asienta (zoom de
    /// 4% a 0).
    fn preview(&self, w: f32, h: f32, top: f32) -> Vec<gpui::AnyElement> {
        let fade = ease_out_cubic((ms(self.changed) / FADE_MS).min(1.));
        let settle = ease_out_cubic((ms(self.changed) / SETTLE_MS).min(1.));
        let layer = |path: PathBuf, inset: f32, opacity: f32| {
            let side = inset * w / h.max(1.);
            img(path)
                .absolute()
                .top(px(top - inset))
                .left(px(-side))
                .w(px(w + 2. * side))
                .h(px(h + 2. * inset))
                .object_fit(ObjectFit::Cover)
                .opacity(opacity)
                .with_loading(|| div().into_any_element())
                .into_any_element()
        };
        let wall = |i: Option<usize>| i.and_then(|i| self.walls.get(i)).map(|w| w.screen.clone());
        let prev = wall(self.prev).map(|p| layer(p, 0., 1.));
        let shown = wall(self.shown).map(|p| layer(p, h * 0.04 * (1. - settle), fade));
        prev.into_iter().chain(shown).collect()
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Datos en segundo plano: primero la lista (rápida), luego las paletas.
        let screen = wallpaper::screen_size(cx);
        cx.spawn(async move |this, cx| {
            let walls = cx.background_executor().spawn(async move { read_walls(screen) }).await;
            let paths: Vec<PathBuf> = walls.iter().map(|w| w.path.clone()).collect();
            let start = walls.iter().position(|w| w.current).unwrap_or(0);
            if this
                .update(cx, |this, cx| {
                    this.walls = walls;
                    this.loaded = true;
                    this.pos = start as f32;
                    this.target = start as f32;
                    this.show(start, cx);
                    this.changed = Instant::now() - Duration::from_secs(5); // sin zoom al abrir
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            // Las paletas, del seleccionado hacia fuera: la que se ve llega antes.
            let n = paths.len();
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by_key(|&i| {
                let d = (i as i64 - start as i64).rem_euclid(n as i64);
                d.min(n as i64 - d)
            });
            for i in order {
                let path = paths[i].clone();
                let theme = cx
                    .background_executor()
                    .spawn(async move {
                        let p = themegen::palette(&path)?;
                        Theme::from_value(themegen::gpui_colors(&p, Mode::Auto))
                    })
                    .await;
                let alive = this.update(cx, |this, cx| {
                    if let Some(w) = this.walls.get_mut(i) {
                        w.theme = theme;
                    }
                    if this.shown == Some(i) {
                        this.preview_theme(cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        let mode = themegen::mode();
        Walls {
            focus,
            walls: Vec::new(),
            loaded: false,
            pos: 0.,
            vel: 0.,
            target: 0.,
            spinning: false,
            shown: None,
            prev: None,
            changed: Instant::now(),
            opened: Instant::now(),
            closing: None,
            last_frame: None,
            chrome: true,
            chrome_k: 1.,
            mode,
            mode_at_open: mode,
            theme_at_open: cx.global::<Theme>().clone(),
            scroll: 0.,
            view_h: 0.,
            screen_h: 0.,
        }
    }

    fn index(&self, j: i64) -> usize {
        j.rem_euclid(self.walls.len().max(1) as i64) as usize
    }

    fn selected(&self) -> Option<usize> {
        (!self.walls.is_empty()).then(|| self.index(self.target.round() as i64))
    }

    fn show(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.shown == Some(i) {
            return;
        }
        self.prev = self.shown;
        self.shown = Some(i);
        self.changed = Instant::now();
        self.preview_theme(cx);
    }

    /// Tema de la shell mientras se elige: el del fondo (auto) o Aura.
    fn preview_theme(&self, cx: &mut Context<Self>) {
        let theme = match self.mode {
            Mode::Aura => Some(Theme::default()),
            Mode::Auto => self.shown.and_then(|i| self.walls[i].theme.clone()),
        };
        if let Some(theme) = theme {
            cx.defer(move |cx| {
                cx.set_global(theme);
                cx.refresh_windows();
            });
        }
    }

    fn step(&mut self, by: i64, cx: &mut Context<Self>) {
        if self.walls.is_empty() {
            return;
        }
        self.spinning = false;
        self.target = self.target.round() + by as f32;
        cx.notify();
    }

    /// Ruleta: dos vueltas largas y se frena (con el muelle blando) en uno al azar.
    fn shuffle(&mut self, cx: &mut Context<Self>) {
        let n = self.walls.len();
        if n < 2 {
            return;
        }
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(7, |d| d.subsec_nanos() as usize);
        let hop = 1 + seed % (n - 1); // nunca el mismo
        self.target = self.target.round() + (2 * n + hop) as f32;
        self.spinning = true;
        cx.notify();
    }

    fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        self.mode = if self.mode == Mode::Auto { Mode::Aura } else { Mode::Auto };
        self.preview_theme(cx);
        cx.notify();
    }

    /// Pone el fondo seleccionado y cierra.
    fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(i) = self.selected().filter(|_| self.closing.is_none()) else { return };
        let path = self.walls[i].path.clone();
        if self.mode != self.mode_at_open {
            themegen::save_mode(self.mode);
        }
        // El círculo nace en la miniatura central.
        cx.defer(move |cx| wallpaper::set(path, Some(STRIP_BOTTOM + STRIP_H / 2.), cx));
        self.close(true, cx);
    }

    /// `keep`: deja el tema de la vista previa (se pone el fondo); si no, vuelve el de antes.
    fn close(&mut self, keep: bool, cx: &mut Context<Self>) {
        if self.closing.is_some() {
            return;
        }
        self.closing = Some(Instant::now());
        if !keep {
            let theme = self.theme_at_open.clone();
            cx.defer(move |cx| {
                cx.set_global(theme);
                cx.refresh_windows();
            });
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "left" | "h" | "up" | "k" => self.step(-1, cx),
            "right" | "l" | "down" | "j" | "tab" => self.step(1, cx),
            "pageup" => self.step(-5, cx),
            "pagedown" => self.step(5, cx),
            "enter" => self.apply(cx),
            "r" => self.shuffle(cx),
            "t" => self.toggle_mode(cx),
            "space" => {
                self.chrome = !self.chrome;
                cx.notify();
            }
            "escape" | "q" => self.close(false, cx),
            "home" | "end" => {
                // Ir al actual.
                if let Some(cur) = self.walls.iter().position(|w| w.current) {
                    let n = self.walls.len() as f32;
                    let base = self.target.round();
                    let d = (cur as f32 - base).rem_euclid(n);
                    self.spinning = false;
                    self.target = base + if d > n / 2. { d - n } else { d };
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let steps = match ev.delta {
            ScrollDelta::Lines(p) => {
                let v = if p.y.abs() >= p.x.abs() { -p.y } else { p.x };
                v.signum() as i64
            }
            ScrollDelta::Pixels(p) => {
                self.scroll += f32::from(if p.y.abs() >= p.x.abs() { -p.y } else { p.x });
                let n = (self.scroll / 40.).trunc();
                self.scroll -= n * 40.;
                n as i64
            }
        };
        if steps != 0 {
            self.step(steps, cx);
        }
    }

    /// Avanza las animaciones. Devuelve cuánto lleva el cierre (0..1).
    fn animate(&mut self, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        let now = Instant::now();
        let dt = self.last_frame.map_or(0., |t| (now - t).as_secs_f32()).min(1. / 30.);
        self.last_frame = Some(now);
        let mut busy = false;

        // Muelle del carrete (pasos pequeños: estable a cualquier tasa de refresco).
        let (k, damp) = if self.spinning { SPIN_SPRING } else { SPRING };
        let c = 2. * k.sqrt() * damp;
        let steps = (dt / 0.004).ceil().max(1.) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let a = k * (self.target - self.pos) - c * self.vel;
            self.vel += a * h;
            self.pos += self.vel * h;
        }
        if (self.pos - self.target).abs() < 0.002 && self.vel.abs() < 0.01 {
            self.pos = self.target;
            self.vel = 0.;
        } else {
            busy = true;
        }
        // La vista previa sigue a la selección; en la ruleta, solo al aterrizar.
        if self.spinning && (self.pos - self.target).abs() < 0.35 {
            self.spinning = false;
        }
        if !self.spinning {
            if let Some(i) = self.selected() {
                self.show(i, cx);
            }
        }

        let want = if self.chrome { 1. } else { 0. };
        self.chrome_k += (want - self.chrome_k) * (dt * 14.).min(1.);
        if (self.chrome_k - want).abs() < 0.005 {
            self.chrome_k = want;
        } else {
            busy = true;
        }

        let open = (ms(self.opened) / OPEN_MS).min(1.);
        let fade = ms(self.changed) / FADE_MS;
        let settle = ms(self.changed) / SETTLE_MS;
        let close = self.closing.map_or(0., |t| (ms(t) / CLOSE_MS).min(1.));
        if open < 1. || fade < 1. || settle < 1. || self.closing.is_some() {
            busy = true;
        }
        if fade >= 1. {
            self.prev = None;
        }
        if busy {
            window.request_animation_frame();
        }
        close
    }

    fn card(&self, j: i64, vw: f32, cy: f32, rise: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = cx.global::<Theme>();
        let i = self.index(j);
        let wall = &self.walls[i];
        let d = j as f32 - self.pos;
        let s = lens(d);
        let (w, h) = (CARD_W * s, CARD_H * s);
        let x = vw / 2. + lens_x(d) - w / 2.;
        let near = (1. - d.abs() * 1.4).clamp(0., 1.);
        // Se apagan hacia los lados y en los bordes de la pantalla.
        let edge = ((x + w / 2.).min(vw - x - w / 2.) / 140.).clamp(0., 1.);
        let opacity = (1. - d.abs() * 0.13).clamp(0.2, 1.) * edge;
        let ring = Hsla { a: near, ..t.accent };
        let selected = j == self.target.round() as i64;
        let dot = Hsla { a: if wall.current { 0.9 } else { 0. }, ..t.fg };

        div()
            .absolute()
            .left(px(x - 3.))
            .top(px(cy - h / 2. - 3. + rise))
            .w(px(w + 6.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(7.))
            .opacity(opacity)
            .child(
                div()
                    .p(px(3.))
                    .rounded(px(9. * s.sqrt() + 3.))
                    .bg(ring)
                    .shadow(vec![gpui::BoxShadow {
                        color: Hsla { a: 0.45 * (0.4 + near), ..gpui::black() },
                        offset: point(px(0.), px(6. + 8. * near)),
                        blur_radius: px(14. + 16. * near),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(
                        img(wall.icon.clone())
                            .w(px(w))
                            .h(px(h))
                            .rounded(px(9. * s.sqrt()))
                            .object_fit(ObjectFit::Cover)
                            .with_loading(|| div().into_any_element()),
                    ),
            )
            // Punto bajo el fondo que está puesto ahora.
            .child(div().size(px(5.)).rounded_full().bg(dot))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if selected {
                        this.apply(cx);
                    } else {
                        this.spinning = false;
                        this.target = j as f32;
                        cx.notify();
                    }
                }),
            )
    }
}

fn keycap(label: &'static str, fg: Hsla) -> impl IntoElement {
    div()
        .px(px(5.))
        .min_w(px(18.))
        .h(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(Hsla { a: 0.28, ..fg })
        .bg(Hsla { a: 0.06, ..fg })
        .text_size(px(10.))
        .child(label)
}

impl Render for Walls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = self.animate(window, cx);
        if close >= 1. {
            cx.defer(|cx| cx.set_global(Open(None)));
            window.on_next_frame(|window, _| window.remove_window());
            return div().into_any_element();
        }
        let t = cx.global::<Theme>().clone();
        let vp = window.viewport_size();
        let (vw, vh) = (f32::from(vp.width), f32::from(vp.height));
        let alpha = self.alpha();
        let chrome = self.chrome_k;
        // El carrete sube al abrir (con rebote) y baja al cerrar.
        let rise = (1. - ease_out_back((ms(self.opened) / 560.).min(1.))) * 90. + ease_out_cubic(close) * 70.
            + (1. - chrome) * 40.;
        let white = Hsla { h: 0., s: 0., l: 1., a: 1. };
        let dim = Hsla { a: 0.62, ..white };

        let mut root = div()
            .id("walls")
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(gpui::black())
            .opacity(alpha)
            .font_family(FONT)
            .text_color(white)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| this.on_scroll(ev, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.close(false, cx)));

        // La imagen ocupa la pantalla entera, como el fondo real; esta capa empieza bajo la
        // barra y la franja de detrás la pinta `BarStrip`.
        self.view_h = vh;
        let bar = self.bar_strip();
        root = root.children(self.preview(vw, vh + bar, -bar));
        // Precarga de las vecinas (invisibles), para que el fundido no espere al disco.
        if let Some(i) = self.selected() {
            let n = self.walls.len() as i64;
            for k in [-1i64, 1, 2, -2] {
                let w = &self.walls[(i as i64 + k).rem_euclid(n) as usize];
                root = root.child(img(w.screen.clone()).absolute().size(px(1.)).opacity(0.));
            }
        }

        if self.loaded && self.walls.is_empty() {
            return root
                .child(
                    div().size_full().flex().items_center().justify_center().text_color(dim).child(
                        "No wallpapers in ~/.config/hypr/walls",
                    ),
                )
                .into_any_element();
        }

        // Velo para leer el texto: degradado desde abajo.
        root = root.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(vh * 0.62))
                .opacity(chrome)
                .bg(linear_gradient(
                    0.,
                    linear_color_stop(Hsla { a: 0.88, ..gpui::black() }, 0.),
                    linear_color_stop(Hsla { a: 0., ..gpui::black() }, 1.),
                )),
        );

        // Carrete.
        let cy = vh - STRIP_BOTTOM - STRIP_H / 2. + 8.;
        if !self.walls.is_empty() {
            let n = self.walls.len() as i64;
            let reach = (n / 2).min(7);
            let base = self.pos.floor() as i64;
            let mut js: Vec<i64> = (base - reach..=base + reach + 1).collect();
            // Las del centro, encima.
            js.sort_by(|a, b| (*b as f32 - self.pos).abs().total_cmp(&(*a as f32 - self.pos).abs()));
            for j in js {
                root = root.child(self.card(j, vw, cy, rise, cx));
            }
        }

        // Ficha del seleccionado: número, nombre, datos y la paleta que tendrá la shell.
        if let Some(i) = self.selected() {
            let wall = &self.walls[i];
            let n = self.walls.len();
            let swatch_theme = match self.mode {
                Mode::Auto => wall.theme.clone(),
                Mode::Aura => Some(Theme::default()),
            };
            let swatches = div().flex().gap(px(6.)).children(
                swatch_theme
                    .map(|th| vec![th.accent, th.pink, th.orange, th.green, th.blue, th.red, th.gray])
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| {
                        div().size(px(14.)).rounded_full().bg(c).border_1().border_color(Hsla { a: 0.25, ..white })
                    }),
            );
            let mode_label = match self.mode {
                Mode::Auto => "Shell colors from this wallpaper",
                Mode::Aura => "Shell colors: Aura",
            };
            let info = div()
                .absolute()
                .left(px(MARGIN))
                .bottom(px(STRIP_BOTTOM + STRIP_H + 24. - rise * 0.6))
                .flex()
                .flex_col()
                .gap(px(6.))
                .opacity(chrome)
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.))
                        .font_weight(FontWeight::BOLD)
                        .child(div().text_size(px(13.)).text_color(t.accent).child(format!("{:02}", i + 1)))
                        .child(div().text_size(px(11.)).text_color(dim).child(format!("/ {n:02}")))
                        .when(wall.current, |d| {
                            d.child(
                                div()
                                    .ml(px(6.))
                                    .px(px(6.))
                                    .rounded(px(4.))
                                    .bg(Hsla { a: 0.22, ..t.accent })
                                    .text_color(t.accent)
                                    .text_size(px(10.))
                                    .child("CURRENT"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(34.))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .line_height(px(38.))
                        .child(wall.name.clone()),
                )
                .child(div().text_size(px(12.)).text_color(dim).child(wall.meta.clone()))
                .child(
                    div()
                        .mt(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(swatches)
                        .child(div().text_size(px(11.)).text_color(dim).child(mode_label))
                        .child(keycap("T", white)),
                );
            root = root.child(info);
        }

        // Teclas.
        let hint = |keys: Vec<&'static str>, what: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .children(keys.into_iter().map(|k| keycap(k, white)))
                .child(div().ml(px(2.)).child(what))
        };
        root = root.child(
            div()
                .absolute()
                .right(px(MARGIN))
                .bottom(px(STRIP_BOTTOM + STRIP_H + 24. - rise * 0.6))
                .flex()
                .flex_col()
                .items_end()
                .gap(px(6.))
                .text_size(px(11.))
                .text_color(dim)
                .opacity(chrome)
                .child(hint(vec!["←", "→"], "browse"))
                .child(hint(vec!["↵"], "set wallpaper"))
                .child(hint(vec!["R"], "spin the reel"))
                .child(hint(vec!["␣"], "hide interface"))
                .child(hint(vec!["Esc"], "close")),
        );

        root.into_any_element()
    }
}

/// La parte de la vista previa que queda detrás de la barra. El selector va por encima de
/// las ventanas pero empieza bajo la barra; esta capa va por debajo de ella, llena la
/// pantalla y solo pinta esa franja.
struct BarStrip {
    walls: gpui::WeakEntity<Walls>,
}

impl Render for BarStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vp = window.viewport_size();
        let (w, h) = (f32::from(vp.width), f32::from(vp.height));
        let Some(walls) = self.walls.upgrade() else { return div() };
        if walls.read(cx).screen_h != h {
            cx.defer(move |cx| {
                walls.update(cx, |w, cx| {
                    w.screen_h = h;
                    cx.notify();
                })
            });
            return div();
        }
        let walls = walls.read(cx);
        div()
            .relative()
            .w_full()
            .h(px(walls.bar_strip()))
            .overflow_hidden()
            .bg(gpui::black())
            .opacity(walls.alpha())
            .children(walls.preview(w, h, 0.))
    }
}

fn open_bar_strip(picker: WindowHandle<Walls>, cx: &mut App) {
    let Ok((walls, display)) = picker.update(cx, |_, window, cx| (cx.entity(), window.display(cx).map(|d| d.id()))) else {
        return;
    };
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: size(px(0.), px(0.)) })),
            app_id: Some("gpui-shell".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            focus: false,
            display_id: display,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "gpui-shell-walls".to_string(),
                layer: Layer::Bottom,
                anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT,
                exclusive_zone: Some(px(-1.)),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            window.set_input_region(Some(&[]));
            cx.new(|cx| {
                // Se anima al compás del selector y se cierra con él.
                cx.observe(&walls, |_, _, cx| cx.notify()).detach();
                cx.observe_release_in(&walls, window, |_, _, window, _| window.remove_window()).detach();
                BarStrip { walls: walls.downgrade() }
            })
        },
    )
    .detach();
}

/// Abre el selector, o lo cierra si ya está abierto.
pub fn toggle(cx: &mut App) {
    if let Some(h) = cx.try_global::<Open>().and_then(|o| o.0) {
        if h.update(cx, |w, _, cx| w.close(false, cx)).is_ok() {
            return;
        }
    }
    crate::popup::close_all(cx);
    let task = cx.open_window(
        WindowOptions {
            titlebar: None,
            // Tamaño 0 + anclada a los cuatro bordes = toda la pantalla (bajo la barra,
            // que tiene zona exclusiva).
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(0.), px(0.)),
            })),
            app_id: Some("gpui-shell".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "gpui-shell-walls".to_string(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT,
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Walls::new(window, cx)),
    );
    cx.spawn(async move |cx| {
        if let Ok(h) = task.await {
            cx.update(|cx| {
                cx.set_global(Open(Some(h)));
                open_bar_strip(h, cx);
            });
        }
    })
    .detach();
}
