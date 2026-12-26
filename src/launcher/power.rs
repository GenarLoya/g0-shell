//! Animaciones propias de cada acción del menú de apagado (menus:power). La acción se
//! ejecuta al terminar la animación; antes, Esc la cancela.
//!
//!   Suspend    la pantalla se duerme: oscurece despacio y unas "Z z z" flotan desde el
//!              icono; al volver, el negro se desvanece (despertar)
//!   Log out    dos puertas negras se cierran desde los lados con una costura de acento,
//!              y el icono de salida escapa volando hacia la derecha
//!   Reboot     la rueda acelera hasta girar desbocada, un spinner de puntos en el centro
//!              y fundido a negro
//!   Shut down  apagado de tele CRT: la imagen se aplasta en una línea brillante, la
//!              línea en un punto y el punto se apaga
//!
//! Si tras ejecutarla la sesión sigue viva (falló, o se canceló un diálogo), la capa
//! negra se quita sola.
//!
//! Ensayo sin ejecutar nada: `gpui-shell launcher-fx <sleep|exit|reboot|off>`.

use super::Theme;
use crate::elephant::Item;
use gpui::{AnyElement, Hsla, IntoElement, Styled, div, point, prelude::*, px};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fx {
    Sleep,
    Exit,
    Reboot,
    Off,
}

pub struct FxState {
    pub kind: Fx,
    pub start: Instant,
    pub item: Item,
    pub action: String,
    pub query: String,
    /// Cuándo se ejecutó la acción y cuándo empezó a desvanecerse el negro.
    pub activated: Option<Instant>,
    pub wake: Option<Instant>,
    /// Ensayo (`gpui-shell launcher-fx …`): solo la animación, sin ejecutar nada.
    pub dry: bool,
}

/// Lo que la rueda tiene que aplicar en este fotograma.
pub struct Frame {
    /// Opacidad de la rueda y la lengüeta.
    pub ui: f32,
    /// Giro extra de la rueda (en posiciones).
    pub spin: f32,
    /// Capas encima de todo.
    pub layers: Vec<AnyElement>,
    /// Sigue animándose (pedir otro fotograma).
    pub animating: bool,
}

/// Tras ejecutar Suspend: cuánto se queda en negro antes de despertar, y el fundido.
pub const SLEEP_HOLD_MS: f32 = 1500.;
pub const WAKE_MS: f32 = 500.;
/// Si la acción no cerró la sesión en este tiempo, quitar la capa.
pub const FALLBACK_MS: f32 = 8000.;

impl Fx {
    pub fn detect(item: &Item) -> Option<Fx> {
        if item.provider != "menus:power" {
            return None;
        }
        let t = format!("{} {}", item.text, item.identifier).to_lowercase();
        let has = |w: &[&str]| w.iter().any(|x| t.contains(x));
        if has(&["suspend", "sleep", "suspender"]) {
            Some(Fx::Sleep)
        } else if has(&["log out", "logout", "exit", "salir"]) {
            Some(Fx::Exit)
        } else if has(&["reboot", "restart", "reiniciar"]) {
            Some(Fx::Reboot)
        } else if has(&["shut", "power off", "poweroff", "apagar"]) {
            Some(Fx::Off)
        } else {
            None
        }
    }

    pub fn parse(s: &str) -> Option<Fx> {
        match s {
            "sleep" | "suspend" => Some(Fx::Sleep),
            "exit" | "logout" => Some(Fx::Exit),
            "reboot" => Some(Fx::Reboot),
            "off" | "shutdown" | "poweroff" => Some(Fx::Off),
            _ => None,
        }
    }

    pub fn ms(self) -> f32 {
        match self {
            Fx::Sleep => 1500.,
            Fx::Exit => 950.,
            Fx::Reboot => 1400.,
            Fx::Off => 1000.,
        }
    }
}

fn clamp01(t: f32) -> f32 {
    t.clamp(0., 1.)
}

fn ease_in(t: f32) -> f32 {
    clamp01(t).powi(3)
}

fn ease_in_out(t: f32) -> f32 {
    let t = clamp01(t);
    if t < 0.5 { 4. * t * t * t } else { 1. - (-2. * t + 2.).powi(3) / 2. }
}

fn black(a: f32) -> Hsla {
    Hsla { a: clamp01(a), ..gpui::black() }
}

fn white(a: f32) -> Hsla {
    Hsla { h: 0., s: 0., l: 1., a: clamp01(a) }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> gpui::Div {
    div().absolute().left(px(x)).top(px(y)).w(px(w.max(0.))).h(px(h.max(0.)))
}

fn glow(color: Hsla, blur: f32) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// Un fotograma de la animación. `origin`: el icono seleccionado; `n`: resultados.
pub fn frame(fx: &FxState, origin: (f32, f32), vw: f32, vh: f32, n: usize, t: &Theme) -> Frame {
    let k = clamp01(fx.start.elapsed().as_secs_f32() * 1000. / fx.kind.ms());
    let done = fx.activated.is_some();
    let mut layers: Vec<AnyElement> = Vec::new();
    let full = |a: f32| rect(0., 0., vw, vh).bg(black(a)).into_any_element();
    let (ox, oy) = origin;
    let mut ui: f32;
    let mut spin = 0.;

    match fx.kind {
        Fx::Sleep => {
            ui = 1. - ease_in(k);
            let mut dark = ease_in_out(k);
            if let Some(w) = fx.wake {
                dark = 1. - ease_in_out(w.elapsed().as_secs_f32() * 1000. / WAKE_MS);
                ui = 0.;
            }
            layers.push(full(dark));
            // Z z z: suben balanceándose, crecen y se apagan.
            if !done {
                for z in 0..5 {
                    let start = z as f32 * 0.14;
                    let l = clamp01((k - start) / 0.6);
                    if l <= 0. || l >= 1. {
                        continue;
                    }
                    let x = ox + 18. + l * 70. + (l * 7. + z as f32).sin() * 12.;
                    let y = oy - 10. - l * 190.;
                    let size = 13. + z as f32 * 5. + l * 12.;
                    let a = (l * std::f32::consts::PI).sin();
                    let color = if z % 2 == 0 { t.accent } else { t.fg };
                    layers.push(
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(y))
                            .text_size(px(size))
                            .font_weight(gpui::FontWeight::EXTRA_BOLD)
                            .text_color(Hsla { a, ..color })
                            .child(if z % 2 == 0 { "Z" } else { "z" })
                            .into_any_element(),
                    );
                }
            }
        }
        Fx::Exit => {
            ui = 1. - ease_in(k * 1.3);
            // El icono escapa hacia la derecha, con estela.
            if let Some(g) = fx.item.glyph() {
                for trail in 0..6 {
                    let tk = clamp01(k - trail as f32 * 0.035);
                    let x = ox + ease_in(tk) * (vw - ox + 80.);
                    let a = (1. - trail as f32 / 6.) * (1. - tk * 0.3);
                    layers.push(
                        div()
                            .absolute()
                            .left(px(x - 16.))
                            .top(px(oy - 18.))
                            .text_size(px(30.))
                            .text_color(Hsla { a: a * if trail == 0 { 1. } else { 0.35 }, ..t.accent })
                            .child(g.to_string())
                            .into_any_element(),
                    );
                }
            }
            // Puertas: se cierran desde los lados hasta juntarse.
            let half = vw / 2. * ease_in_out(clamp01((k - 0.15) / 0.85));
            layers.push(rect(0., 0., half, vh).bg(black(1.)).into_any_element());
            layers.push(rect(vw - half, 0., half, vh).bg(black(1.)).into_any_element());
            // Costuras de acento en los bordes de las puertas; al cerrar, un destello.
            let seam = if k < 1. { 0.9 } else { 0. };
            for x in [half - 2., vw - half] {
                layers.push(rect(x, 0., 2., vh).bg(Hsla { a: seam, ..t.accent }).shadow(glow(Hsla { a: 0.7 * seam, ..t.accent }, 18.)).into_any_element());
            }
        }
        Fx::Reboot => {
            // La rueda acelera: varias vueltas, cada vez más rápido.
            spin = ease_in(k) * (n.max(4) as f32) * 3.;
            ui = 1. - ease_in(clamp01((k - 0.45) / 0.55));
            layers.push(full(ease_in_out(clamp01((k - 0.35) / 0.65))));
            // Spinner de puntos en el centro de la pantalla.
            let (cx, cy) = (vw / 2., vh / 2.);
            let appear = clamp01(k / 0.3);
            let collapse = clamp01((k - 0.85) / 0.15);
            let radius = 46. * (1. - ease_in(collapse));
            let turn = k * k * 26.;
            for d in 0..12 {
                let ang = turn + d as f32 / 12. * std::f32::consts::TAU;
                let tail = d as f32 / 11.;
                let size = (3. + 5. * tail) * (1. - collapse * 0.6);
                let (x, y) = (cx + radius * ang.cos(), cy + radius * ang.sin());
                layers.push(
                    rect(x - size / 2., y - size / 2., size, size)
                        .rounded_full()
                        .bg(Hsla { a: appear * (0.25 + 0.75 * tail), ..t.accent })
                        .shadow(glow(Hsla { a: 0.5 * appear * tail, ..t.accent }, 12.))
                        .into_any_element(),
                );
            }
            if done {
                layers.push(full(1.));
            }
        }
        Fx::Off => {
            ui = 1.;
            let k1 = clamp01(k / 0.5);
            let k2 = clamp01((k - 0.5) / 0.3);
            let k3 = clamp01((k - 0.8) / 0.2);
            let cy = vh / 2.;
            if k < 0.5 {
                // La imagen se aplasta: se cierra desde arriba y abajo y lo que queda brilla.
                let gap = (vh / 2.) * (1. - ease_in_out(k1)) + 1.5;
                layers.push(rect(0., cy - gap, vw, 2. * gap).bg(white(0.65 * ease_in(k1))).into_any_element());
                layers.push(rect(0., 0., vw, cy - gap).bg(black(1.)).into_any_element());
                layers.push(rect(0., cy + gap, vw, vh - cy - gap).bg(black(1.)).into_any_element());
            } else {
                layers.push(full(1.));
                // La línea se encoge hasta un punto…
                let w = (vw * (1. - ease_in(k2))).max(6.);
                let a = 1. - k3;
                layers.push(
                    rect(vw / 2. - w / 2., cy - 1.5, w, 3.)
                        .rounded_full()
                        .bg(white(a))
                        .shadow(glow(Hsla { a: 0.8 * a, ..t.accent }, 22.))
                        .into_any_element(),
                );
                // …y el punto se apaga.
                if k3 > 0. {
                    let r = 5. * (1. - k3);
                    layers.push(rect(vw / 2. - r, cy - r, 2. * r, 2. * r).rounded_full().bg(white(1. - k3)).into_any_element());
                }
            }
            if done {
                layers.push(full(1.));
            }
        }
    }
    if done && fx.kind != Fx::Sleep {
        layers.push(full(1.));
    }
    let waking = fx.wake.is_some_and(|w| w.elapsed().as_secs_f32() * 1000. < WAKE_MS);
    Frame { ui: clamp01(ui), spin, layers, animating: k < 1. || waking }
}

/// Avance en bucle, en pequeño, sobre el icono seleccionado del menú de apagado.
pub struct Idle {
    /// Desplazamiento horizontal, escala y opacidad del icono.
    pub dx: f32,
    pub scale: f32,
    pub alpha: f32,
    pub layers: Vec<AnyElement>,
}

/// `t`: ms desde que se seleccionó; (x, y): centro del icono; `size`: su tamaño.
pub fn idle(kind: Fx, t: f32, (x, y): (f32, f32), size: f32, theme: &Theme) -> Idle {
    let tau = std::f32::consts::TAU;
    let mut out = Idle { dx: 0., scale: 1., alpha: 1., layers: Vec::new() };
    // Entrada suave del efecto al seleccionar.
    let fade = clamp01(t / 250.);
    match kind {
        Fx::Sleep => {
            // Respira y suelta "z" que suben.
            out.scale = 1. + 0.05 * (t / 1600. * tau).sin() * fade;
            for z in 0..3 {
                let l = ((t / 1800. + z as f32 / 3.) % 1.).max(0.);
                let a = (l * std::f32::consts::PI).sin() * fade;
                let zx = x + size * 0.35 + l * 26. + (l * 9. + z as f32).sin() * 4.;
                let zy = y - size * 0.3 - l * 46.;
                out.layers.push(
                    div()
                        .absolute()
                        .left(px(zx))
                        .top(px(zy))
                        .text_size(px(9. + l * 8.))
                        .font_weight(gpui::FontWeight::EXTRA_BOLD)
                        .text_color(Hsla { a, ..if z == 1 { theme.fg } else { theme.accent } })
                        .child("z")
                        .into_any_element(),
                );
            }
        }
        Fx::Exit => {
            // Amaga con salir: avanza, vuelve con rebote; deja una estela tenue.
            let l = (t / 1400.) % 1.;
            let push = if l < 0.45 { (l / 0.45).powi(2) } else { (1. - (l - 0.45) / 0.55).powi(3) };
            out.dx = push * size * 0.45 * fade;
            for k in 1..4 {
                let a = 0.22 * push * fade * (1. - k as f32 / 4.);
                let gx = x + out.dx - k as f32 * 7. - size / 2.;
                out.layers.push(
                    rect(gx, y - size * 0.3, size * 0.12, size * 0.6)
                        .rounded_full()
                        .bg(Hsla { a, ..theme.accent })
                        .into_any_element(),
                );
            }
        }
        Fx::Reboot => {
            // Puntos que orbitan, con cola, alrededor del icono.
            let r = size * 0.78;
            let turn = t / 900. * tau;
            for d in 0..8 {
                let tail = d as f32 / 7.;
                let ang = turn + tail * 1.9;
                let s = 2. + 3. * tail;
                let (px_, py) = (x + r * ang.cos(), y + r * ang.sin());
                out.layers.push(
                    rect(px_ - s / 2., py - s / 2., s, s)
                        .rounded_full()
                        .bg(Hsla { a: fade * (0.2 + 0.8 * tail), ..theme.accent })
                        .into_any_element(),
                );
            }
        }
        Fx::Off => {
            // Parpadeo de tele vieja y, cada tanto, una línea que barre el icono.
            let l = (t / 1700.) % 1.;
            if (0.62..0.70).contains(&l) || (0.74..0.77).contains(&l) {
                out.alpha = 0.35;
            }
            if l > 0.62 && l < 0.82 {
                let k = (l - 0.62) / 0.2;
                let ly = y - size * 0.55 + k * size * 1.1;
                out.layers.push(
                    rect(x - size * 0.6, ly, size * 1.2, 2.)
                        .bg(white(0.8 * (1. - k) * fade))
                        .shadow(glow(Hsla { a: 0.6 * (1. - k) * fade, ..theme.accent }, 8.))
                        .into_any_element(),
                );
            }
        }
    }
    out
}
