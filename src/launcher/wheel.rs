//! La rueda: vista del launcher para la búsqueda normal (apps, calculadora, menús, web).
//!
//! Un disco enorme con el centro fuera de la pantalla, a la izquierda: solo asoma su
//! borde. Los resultados van montados en ese borde como en un dial; el seleccionado queda
//! en el punto más saliente ("las 3 en punto"), el más grande (efecto lupa), y a su
//! derecha una lengüeta con la búsqueda, el nombre y las teclas.
//!
//! Animaciones: al abrir, el disco estalla desde el borde con rebote, los iconos salen
//! disparados en cascada, dos ondas de choque y chispas; al girar, la rueda rota con un
//! muelle y el seleccionado late; al lanzar, su icono sale volando y explota mientras la
//! rueda se recoge.

use super::{Launcher, Theme, item_binds, keycap, keycap_label, ms};
use crate::bar::FONT;
use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, Hsla, IntoElement, KeyDownEvent, MouseButton,
    ObjectFit, ScrollEvent, SharedString, StyledText, Window, div, img, point, prelude::*, px,
};
use std::time::Instant;

/// x del borde del dial (centro de los iconos en el punto más saliente).
const REACH: f32 = 150.;
/// El disco sobresale esto por fuera de los iconos.
const RIM: f32 = 32.;
const ICON: f32 = 30.;
const ZOOM: f32 = 0.95;
const LENS: f32 = 1.4;
/// Separación entre iconos a lo largo del borde (sin lupa).
const SPACING: f32 = 44.;

const OPEN_MS: f32 = 560.;
const CLOSE_MS: f32 = 300.;
const LAUNCH_MS: f32 = 420.;
const STAGGER_MS: f32 = 34.;
const BURST_MS: f32 = 720.;
const WAVE_MS: f32 = 700.;
const SPRING: (f32, f32) = (190., 0.8);

/// Explosión de chispas: dónde, cuándo, abanico (ángulo central y apertura) y semilla.
pub struct Burst {
    at: Instant,
    x: f32,
    y: f32,
    dir: f32,
    spread: f32,
    seed: u32,
    count: u32,
    reach: f32,
}

fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

fn ease_in_cubic(t: f32) -> f32 {
    t.clamp(0., 1.).powi(3)
}

/// Pasa de 1 y vuelve: el golpe de "explosión".
fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    let (c1, c3) = (1.9, 2.9);
    1. + c3 * (t - 1.).powi(3) + c1 * (t - 1.).powi(2)
}

fn erf(x: f32) -> f32 {
    let t = 1. / (1. + 0.3275911 * x.abs());
    let y = 1.
        - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592)
            * t
            * (-x * x).exp();
    y.copysign(x)
}

fn lens(d: f32) -> f32 {
    1. + ZOOM * (-d * d / LENS).exp()
}


/// Distancia a lo largo del borde desde el seleccionado hasta el que está a `d`
/// (integral de los tamaños: al crecer empujan a los vecinos, como un dock).
fn arc(d: f32) -> f32 {
    let k = LENS.sqrt();
    d * SPACING + ICON * ZOOM * k * std::f32::consts::PI.sqrt() / 2. * erf(d / k)
}

/// Pseudoaleatorio estable en 0..1.
fn rand(seed: u32, k: u32) -> f32 {
    let mut x = seed.wrapping_mul(747796405).wrapping_add(k.wrapping_mul(2891336453)).wrapping_add(1);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^= x >> 16;
    (x & 0xffffff) as f32 / 0xffffff as f32
}

fn circle(cx: f32, cy: f32, r: f32) -> gpui::Div {
    div().absolute().left(px(cx - r)).top(px(cy - r)).size(px(2. * r)).rounded_full()
}

impl Launcher {
    fn burst(&mut self, x: f32, y: f32, dir: f32, spread: f32, count: u32, reach: f32) {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.subsec_nanos());
        self.bursts.push(Burst { at: Instant::now(), x, y, dir, spread, seed, count, reach });
    }

    pub(super) fn render_wheel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.global::<Theme>().clone();
        let vp = window.viewport_size();
        let (vw, vh) = (f32::from(vp.width), f32::from(vp.height));
        let r = (vh * 0.44).clamp(220., 460.);
        let (ccx, ccy) = (REACH - r, vh / 2.);

        // ---- Tiempo y muelle del giro.
        let now = Instant::now();
        let dt = self.wlast.map_or(0., |l| (now - l).as_secs_f32()).min(1. / 30.);
        let first = self.wlast.is_none();
        self.wlast = Some(now);
        let target = self.sel as f32;
        let (k, damp) = SPRING;
        let c = 2. * k.sqrt() * damp;
        let steps = (dt / 0.004).ceil().max(1.) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let a = k * (target - self.wpos) - c * self.wvel;
            self.wvel += a * h;
            self.wpos += self.wvel * h;
        }
        let mut busy = true;
        if (self.wpos - target).abs() < 0.001 && self.wvel.abs() < 0.01 {
            self.wpos = target;
            self.wvel = 0.;
            busy = false;
        }

        // Animación de una acción de apagado: al terminar, ejecutarla.
        if self.fx_remove {
            super::forget(window, cx);
            return div().into_any_element();
        }
        self.run_fx_if_done(cx);
        let fx = self.fx.as_ref().map(|f| super::power::frame(f, (REACH, ccy), vw, vh, self.items.len(), &t));
        let saved_pos = self.wpos;
        if let Some(f) = &fx {
            self.wpos += f.spin;
            if f.animating {
                busy = true;
            }
        }

        // Explosión de apertura: ondas y chispas desde el borde izquierdo.
        if first {
            self.burst(0., ccy, 0., 1.35, 26, vw * 0.42);
        }

        let open_t = ms(self.opened);
        let open = ease_out_back(open_t / OPEN_MS);
        let close_ms = if self.launched { LAUNCH_MS } else { CLOSE_MS };
        let close_t = self.closing.map_or(0., |t| ms(t) / close_ms);
        if close_t >= 1. {
            super::forget(window, cx);
            return div().into_any_element();
        }
        let collapse = 1. - ease_in_cubic(close_t);
        let scale = open * collapse;
        self.bursts.retain(|b| ms(b.at) < BURST_MS);
        if open_t < OPEN_MS + 400. || self.closing.is_some() || !self.bursts.is_empty() || ms(self.pulse) < 400. {
            busy = true;
        }
        if busy {
            window.request_animation_frame();
        }

        let n = self.items.len();
        let sel_item = self.items.get(self.sel).cloned();
        let accent = t.accent;
        // Sin blur detrás: el disco deja ver lo de abajo; la lengüeta, algo más tapada
        // para que se lea.
        let disc_bg = Hsla { a: 0.5, ..t.bg };
        let panel_bg = Hsla { a: 0.82, ..t.bg };

        let mut root = div()
            .id("wheel")
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(FONT)
            .text_color(t.fg)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| this.on_scroll(ev, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close(cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.close(cx)));

        // ---- Ondas de choque (detrás de todo).
        for (delay, color, width) in [(0., accent, 3.), (110., t.pink, 2.)] {
            let k = ((open_t - delay) / WAVE_MS).clamp(0., 1.);
            if k > 0. && k < 1. {
                let rad = 40. + ease_out_cubic(k) * (r + vw * 0.35);
                root = root.child(
                    circle(0., ccy, rad).border(px(width * (1. - k) + 0.5)).border_color(Hsla { a: 0.7 * (1. - k), ..color }),
                );
            }
        }

        // ---- El disco: cuerpo, aro exterior y pista de los iconos.
        let disc_r = (r + RIM) * scale;
        if disc_r > 1. {
            root = root.child(
                circle(ccx, ccy, disc_r)
                    .bg(disc_bg)
                    .border_1()
                    .border_color(t.border())
                    .shadow(vec![gpui::BoxShadow {
                        color: Hsla { a: 0.5, ..gpui::black() },
                        offset: point(px(10.), px(0.)),
                        blur_radius: px(60.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            );
            // Pista fina por donde ruedan los iconos y otra interior.
            for (rr, a) in [(r, 0.10), (r - ICON * 1.15, 0.05)] {
                root = root.child(circle(ccx, ccy, rr * scale).border_1().border_color(Hsla { a, ..t.fg }));
            }
            // Marcas del dial: giran con la rueda (dan sensación de rotación).
            let tick_step = 0.045;
            let base = (self.wpos * SPACING / r) / tick_step;
            let first_tick = base.floor() as i64 - 40;
            for j in first_tick..first_tick + 80 {
                let ang = (j as f32 - base) * tick_step;
                if ang.abs() > 1.45 {
                    continue;
                }
                let rr = (r + RIM * 0.62) * scale;
                let (x, y) = (ccx + rr * ang.cos(), ccy + rr * ang.sin());
                let major = j.rem_euclid(5) == 0;
                let near = (1. - ang.abs() / 1.45).powf(0.6);
                let sz = if major { 3.5 } else { 2. };
                root = root.child(
                    circle(x, y, sz / 2.).bg(Hsla { a: (if major { 0.45 } else { 0.22 }) * near * collapse, ..t.fg }),
                );
            }
        }

        // ---- Iconos sobre el borde.
        // Rueda circular: n posiciones seguidas centradas en la selección, cada resultado
        // una sola vez (j = posición virtual, sin límites; i = índice real).
        let ni = n as i64;
        let base = self.wpos.round() as i64 - ni / 2;
        let mut order: Vec<i64> = (base..base + ni).collect();
        order.sort_by(|a, b| {
            (*b as f32 - self.wpos).abs().total_cmp(&(*a as f32 - self.wpos).abs())
        });
        let launch = self.launched.then(|| ease_out_cubic(close_t));
        let mut sel_pos = (REACH, ccy);
        let mut idle_layers: Vec<AnyElement> = Vec::new();
        for j in order {
            let i = j.rem_euclid(ni.max(1)) as usize;
            let d = j as f32 - self.wpos;
            let ang = arc(d) / r;
            if ang.abs() > 1.5 {
                continue;
            }
            // Cascada: cada icono sale un poco después que el anterior (desde el centro).
            let delay = d.abs() * STAGGER_MS;
            let mut grow = ease_out_back((open_t - delay) / (OPEN_MS * 0.8));
            if self.closing.is_some() && !(self.launched && i == self.sel) {
                grow *= collapse;
            }
            if grow <= 0.01 {
                continue;
            }
            let selected = i == self.sel;
            let mut s = lens(d) * grow.min(1.15);
            let rr = r * grow;
            let (mut x, y) = (ccx + rr * ang.cos(), ccy + rr * ang.sin());
            let mut alpha = ((1. - d.abs() * 0.12).clamp(0.15, 1.) * grow.min(1.)).min(1.);
            if selected {
                sel_pos = (x, y);
                // Latido al cambiar de selección.
                let p = (ms(self.pulse) / 380.).clamp(0., 1.);
                s *= 1. + 0.16 * (1. - p) * (p * std::f32::consts::PI).sin().max(0.) * 2.;
                if let Some(l) = launch {
                    // Sale volando hacia la derecha, crece y se desvanece.
                    x += l * 320.;
                    s *= 1. + l * 1.8;
                    alpha *= 1. - ease_in_cubic(close_t);
                }
            }
            let item = &self.items[i];
            // Opción de apagado seleccionada: su animación en pequeño y en bucle.
            let idle = (selected && self.fx.is_none())
                .then(|| super::power::Fx::detect(item))
                .flatten()
                .map(|kind| super::power::idle(kind, ms(self.pulse), (x, y), ICON * s, &t));
            if let Some(idle) = &idle {
                x += idle.dx;
                s *= idle.scale;
                alpha *= idle.alpha;
            }
            let size = ICON * s;
            let icon = if let Some(g) = item.glyph() {
                div().text_size(px(size * 0.62)).text_color(accent).child(g.to_string()).into_any_element()
            } else if let Some(p) = &item.icon_path {
                img(p.clone()).size(px(size)).object_fit(ObjectFit::Contain).into_any_element()
            } else {
                let g = match item.provider.split(':').next().unwrap_or("") {
                    "calc" => "\u{F00EC}",
                    "websearch" => "\u{F059F}",
                    "runner" => "\u{F018D}",
                    "menus" => "\u{F035C}",
                    _ => "\u{F08C6}",
                };
                div().text_size(px(size * 0.6)).text_color(t.gray).child(g).into_any_element()
            };
            let ring = selected.then(|| {
                let rs = size + 18.;
                circle(size / 2., size / 2., rs / 2.)
                    .border(px(2.))
                    .border_color(Hsla { a: alpha, ..accent })
                    .bg(Hsla { a: 0.12 * alpha, ..accent })
                    .shadow(vec![gpui::BoxShadow {
                        color: Hsla { a: 0.55 * alpha, ..accent },
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(26.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
            });
            if let Some(idle) = idle {
                idle_layers.extend(idle.layers);
            }
            let pinned = item.state.iter().any(|st| st == "pinned").then(|| {
                circle(size * 0.88, size * 0.12, 4.5).bg(accent).border_1().border_color(t.bg)
            });
            let enter = item_binds(item).into_iter().find(|b| b.key == "enter");
            root = root.child(
                div()
                    .absolute()
                    .left(px(x - size / 2.))
                    .top(px(y - size / 2.))
                    .size(px(size))
                    .opacity(alpha)
                    .children(ring)
                    .child(div().absolute().size_full().flex().items_center().justify_center().child(icon))
                    .children(pinned)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if this.sel == i {
                                if let Some(b) = enter.clone() {
                                    this.run(b, cx);
                                }
                            } else {
                                // Girar hacia donde está (no dar la vuelta entera).
                                this.wpos -= (j - i as i64) as f32;
                                this.sel = i;
                                this.pulse = Instant::now();
                                cx.notify();
                            }
                        }),
                    ),
            );
        }

        if !idle_layers.is_empty() {
            // Bucle: siempre hay otro fotograma mientras esté seleccionada.
            window.request_animation_frame();
            root = root.children(std::mem::take(&mut idle_layers));
        }

        // Explosión al lanzar: una sola vez, en el icono seleccionado.
        if self.launched && self.bursts.iter().all(|b| b.count != 34) && close_t < 0.2 {
            self.burst(sel_pos.0, sel_pos.1, 0., std::f32::consts::PI, 34, 190.);
        }

        // ---- Chispas.
        let palette = [accent, t.pink, t.orange, t.blue, t.green, t.fg];
        for b in &self.bursts {
            let k = (ms(b.at) / BURST_MS).clamp(0., 1.);
            for j in 0..b.count {
                let a = b.dir + (rand(b.seed, j) * 2. - 1.) * b.spread;
                let dist = (0.35 + 0.65 * rand(b.seed, j + 999)) * b.reach * ease_out_cubic(k);
                let (x, y) = (b.x + dist * a.cos(), b.y + dist * a.sin() + 40. * k * k);
                let size = (2. + 5. * rand(b.seed, j + 77)) * (1. - k * 0.7);
                let color = palette[(rand(b.seed, j + 5) * palette.len() as f32) as usize % palette.len()];
                root = root.child(circle(x, y, size / 2.).bg(Hsla { a: (1. - k).powf(1.4), ..color }));
            }
        }

        // ---- Lengüeta: búsqueda, nombre, datos y teclas del seleccionado.
        let card_open = ease_out_cubic((open_t - 120.) / 380.) * collapse;
        if card_open > 0.01 {
            let x0 = REACH + RIM + 18.;
            let slide = (1. - card_open) * -60.;
            let caret_color = if self.caret { accent } else { gpui::transparent_black() };
            let (_, _, mode_name) = self.request();
            let mode = self.mode().map(str::to_string);
            // Lo escrito sin el prefijo (el prefijo ya lo dice el chip).
            let typed = match (&self.locked, mode_name) {
                (None, Some(_)) => {
                    let pre = super::PREFIXES.iter().find(|(p, _, _)| self.query.starts_with(p)).map_or(0, |p| p.0.len());
                    self.query[pre..].to_string()
                }
                _ => self.query.clone(),
            };
            let placeholder = match mode.as_deref() {
                Some("clipboard") => "Search clipboard",
                Some("calc") => "Calculate",
                Some("runner") => "Run a command",
                Some("websearch") => "Search the web",
                Some("providerlist") => "Pick a provider",
                Some(m) if m.starts_with("menus:") => "Filter",
                _ => "Type to search",
            };
            let search = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(15.))
                .child(div().text_color(t.gray).child("\u{F0349}"))
                .when_some(mode_name, |d, name| {
                    d.child(
                        div()
                            .px(px(7.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(Hsla { a: 0.2, ..accent })
                            .text_color(accent)
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .child(name),
                    )
                })
                .when(typed.is_empty(), |d| {
                    d.child(div().w(px(2.)).h(px(18.)).bg(caret_color))
                        .child(div().text_color(Hsla { a: 0.7, ..t.gray }).child(placeholder))
                })
                .when(!typed.is_empty(), |d| {
                    d.child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_color(t.fg).child(typed.clone()))
                        .child(div().w(px(2.)).h(px(18.)).flex_none().bg(caret_color))
                })
                .child(div().flex_1())
                .when(n > 0, |d| {
                    d.child(div().text_size(px(11.)).text_color(t.gray).child(format!("{:02} / {:02}", self.sel + 1, n)))
                });

            let no_search = self.no_search();
            let (name, sub) = match &sel_item {
                Some(it) => {
                    let first = it.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
                    (first, it.subtext.clone())
                }
                None if self.loading => ("…".to_string(), String::new()),
                None => ("No results".to_string(), "Try another search, or a prefix below".to_string()),
            };
            // Letras que coinciden con la búsqueda, en color de acento.
            let mut highlights = Vec::new();
            if let Some(f) = sel_item.as_ref().and_then(|it| it.fuzzyinfo.as_ref()).filter(|f| f.field == "text") {
                let idx: Vec<(usize, char)> = name.char_indices().collect();
                if f.positions.iter().all(|&p| p >= 0 && (p as usize) < idx.len()) {
                    for &p in &f.positions {
                        let (start, ch) = idx[p as usize];
                        highlights.push((start..start + ch.len_utf8(), HighlightStyle { color: Some(accent), ..Default::default() }));
                    }
                    highlights.sort_by_key(|(r, _)| r.start);
                }
            }
            let title = StyledText::new(SharedString::from(name)).with_highlights(highlights);
            let pinned = sel_item.as_ref().is_some_and(|it| it.state.iter().any(|s| s == "pinned"));
            let binds: Vec<(String, &'static str)> = sel_item
                .as_ref()
                .map(|it| {
                    item_binds(it)
                        .into_iter()
                        .map(|b| (keycap_label(b.key), b.label))
                        .collect()
                })
                .unwrap_or_default();
            let pair = |(k, label): (String, &'static str)| {
                div().flex().items_center().gap(px(5.)).child(keycap(k, &t)).child(label)
            };
            let prefixes = (self.query.is_empty() && mode.is_none()).then(|| {
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(10.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(t.border())
                    .text_size(px(10.))
                    .text_color(t.gray)
                    .children(
                        [(":", "clipboard"), ("=", "calc"), (">", "run"), ("@", "web"), (";", "all")]
                            .into_iter()
                            .map(|(p, l)| pair((p.to_string(), l))),
                    )
            });
            let card_w = 340.;
            let card = div()
                    .w(px(card_w))
                    .opacity(card_open)
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(16.))
                    .rounded(px(16.))
                    .bg(panel_bg)
                    .border_1()
                    .border_color(t.border())
                    .shadow(vec![gpui::BoxShadow {
                        color: Hsla { a: 0.4, ..gpui::black() },
                        offset: point(px(0.), px(14.)),
                        blur_radius: px(40.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // El menú de apagado no tiene buscador: solo la opción y sus teclas.
                    .when(!no_search, |d| d.child(search).child(div().h(px(1.)).bg(t.border())))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(24.))
                                            .line_height(px(30.))
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(title),
                                    )
                                    .when(pinned, |d| d.child(div().text_color(accent).child("\u{F0403}"))),
                            )
                            .when(!sub.is_empty(), |d| {
                                d.child(div().text_size(px(11.)).text_color(t.gray).whitespace_nowrap().overflow_hidden().text_ellipsis().child(sub))
                            }),
                    )
                    .when(!binds.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(12.))
                                .text_size(px(10.5))
                                .text_color(t.gray)
                                .children(binds.into_iter().map(pair)),
                        )
                    })
                    .children(prefixes);
            // Columna de toda la altura: la lengüeta queda centrada en el seleccionado.
            root = root.child(
                div()
                    .absolute()
                    .left(px(x0 + slide))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(card),
            );
        }

        self.wpos = saved_pos;
        match fx {
            Some(f) => div()
                .size_full()
                .relative()
                .child(root.opacity(f.ui))
                .children(f.layers)
                .into_any_element(),
            None => root.into_any_element(),
        }
    }

    /// Terminada la animación de apagado, ejecuta la acción; luego, según el caso,
    /// despierta (Suspend) o quita la capa si la sesión sigue viva.
    fn run_fx_if_done(&mut self, cx: &mut Context<Self>) {
        use super::power::{FALLBACK_MS, Fx, SLEEP_HOLD_MS};
        let Some(fx) = self.fx.as_mut() else { return };
        if fx.activated.is_some() || fx.start.elapsed().as_secs_f32() * 1000. < fx.kind.ms() {
            return;
        }
        fx.activated = Some(Instant::now());
        let (item, action, query, kind, dry) = (fx.item.clone(), fx.action.clone(), fx.query.clone(), fx.kind, fx.dry);
        if !dry {
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = crate::elephant::activate(&item, &action, &query) {
                        log::warn!("elephant: activate {}: {e}", item.identifier);
                    }
                })
                .detach();
        }
        // En el ensayo, el negro dura poco (y Suspend "despierta" igual que de verdad).
        let wait = match (kind, dry) {
            (Fx::Sleep, _) => SLEEP_HOLD_MS * if dry { 0.5 } else { 1. },
            (_, true) => 700.,
            _ => FALLBACK_MS,
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(wait as u64)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(fx) = this.fx.as_mut() {
                    if kind == Fx::Sleep {
                        fx.wake = Some(Instant::now());
                    } else {
                        this.fx_remove = true;
                    }
                }
                cx.notify();
            });
            if kind == Fx::Sleep {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(super::power::WAKE_MS as u64 + 50))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.fx_remove = true;
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
