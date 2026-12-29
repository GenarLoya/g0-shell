//! Greeter (pantalla de inicio de sesión) con la estética de gpui-shell.
//!
//!   gpui-shell greeter          con greetd ($GREETD_SOCK): inicia sesiones de verdad
//!   gpui-shell greeter --demo   modo prueba, en una ventana normal: no toca greetd, la
//!                               contraseña "demo" entra y cualquier otra falla
//!
//! Sin $GREETD_SOCK siempre es modo prueba, aunque no se pase --demo.
//!
//! Fondo: el wallpaper desenfocado y oscurecido. Arriba la hora; en el centro una gota
//! con la forma del launcher (nace estrecha y se estira con un rebote) con el usuario,
//! la contraseña y la sesión; abajo a la derecha el menú de apagado: cada opción pide
//! confirmación (por defecto, Cancelar).
//!
//! Teclas: escribir la contraseña · Enter entrar · ↑ ↓ usuario · Tab sesión · Ctrl+U o
//! Esc borrar · en prueba, Esc con el campo vacío (o Ctrl+Q) cierra · F11 pantalla completa.
//! Menú de apagado: F12 o clic · ↑ ↓ elegir · Enter · en la confirmación ← → y Enter · Esc atrás.
//! Menú de sesión (qué WM arrancar), al lado: F10 o clic · ↑ ↓ · Enter elige (Tab también cambia).

pub mod backend;

use crate::{bar::FONT, modules::clock, theme::Theme};
use backend::{Backend, Power, Session, User};
use gpui::{
    App, Bounds, Context, FocusHandle, FontWeight, Hsla, IntoElement, KeyDownEvent, MouseButton,
    ObjectFit, PathBuilder, Render, Window, WindowBounds, WindowOptions, canvas, div, img, point,
    prelude::*, px, size,
};
use gpui_platform::application;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const CARD_W: f32 = 380.;
const CARD_H: f32 = 250.;
const START_W: f32 = 44.;
const RADIUS: f32 = 22.;
const OPEN_MS: f32 = 620.;
const SHAKE_MS: f32 = 420.;

// Intro (ms desde que se abre): el punto se enciende, estalla, la pantalla se abre en
// círculo, caen los dígitos de la hora y el punto se estira hasta ser la tarjeta.
const DOT_IN: f32 = 380.;
const BURST_AT: f32 = 420.;
const REVEAL_MS: f32 = 880.;
const DIGITS_AT: f32 = 900.;
const CARD_AT: f32 = 1050.;
const FOOTER_AT: f32 = 1500.;
const INTRO_END: f32 = 2200.;
const SPARKS: usize = 34;
// Salida al entrar: lo mismo al revés y el punto implosiona.
const LEAVE_MS: f32 = 1150.;
// Al desbloquear no se cierra en negro: se aclara hasta el fondo nítido (el mismo que el
// escritorio de debajo), así el cambio al escritorio casi no se nota.
const UNLOCK_MS: f32 = 1050.;
// Al bloquear, lo mismo al revés: del fondo nítido (parece el escritorio sin ventanas) al
// desenfocado y oscuro; el punto se enciende y se estira hasta la tarjeta; caen los dígitos.
// Sin negro, ni estallido, ni círculo.
const LOCK_CLEAR_MS: f32 = 650.;
const LOCK_DOT_AT: f32 = 250.;
const LOCK_CARD_AT: f32 = 650.;
const LOCK_DIGITS_AT: f32 = 700.;
const LOCK_FOOTER_AT: f32 = 1000.;
const LOCK_INTRO_END: f32 = 1700.;

fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    let (c1, c3) = (1.3, 2.3);
    1. + c3 * (t - 1.).powi(3) + c1 * (t - 1.).powi(2)
}

fn ease_in_cubic(t: f32) -> f32 {
    t.clamp(0., 1.).powi(3)
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t < 0.5 { 4. * t * t * t } else { 1. - (-2. * t + 2.).powi(3) / 2. }
}

/// Progreso 0..1 de un tramo que empieza en `start` y dura `dur` (ms).
fn seg(t: f32, start: f32, dur: f32) -> f32 {
    ((t - start) / dur).clamp(0., 1.)
}

/// Pseudoaleatorio fijo por índice (las chispas salen igual cada vez).
fn hash(i: usize) -> f32 {
    ((i as f32 * 12.9898).sin() * 43758.547).fract().abs()
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn ms(t: Instant) -> f32 {
    t.elapsed().as_secs_f32() * 1000.
}

enum State {
    Idle,
    Busy(Instant),
    Failed(String, Instant),
    /// Entró: la gota se recoge y la pantalla funde a negro (en prueba, vuelve a empezar).
    Leaving(Instant),
    /// Mensaje breve (botones de apagado en prueba).
    Note(String, Instant),
}

/// Menús de abajo a la derecha: sesión (WM) y apagado.
enum Menu {
    Closed,
    /// Qué sesión arrancar: se elige sin confirmar (no ejecuta nada hasta entrar).
    Sessions { sel: usize, at: Instant },
    Open { sel: usize, at: Instant },
    /// ¿Seguro? `yes` = el botón de la acción tiene el foco (empieza en Cancelar).
    Confirm { action: Power, yes: bool, at: Instant },
}

const ACTIONS: [Power; 3] = [Power::Suspend, Power::Reboot, Power::Off];
const MENU_W: f32 = 236.;
/// Distancia del borde derecho al menú de sesión (lo que ocupan F12, el botón de apagado
/// y el hueco entre los dos grupos): así sale encima de su botón.
const SESSION_MENU_RIGHT: f32 = 24. + 27. + 8. + 42. + 18.;

pub struct Greeter {
    menu: Menu,
    backend: Backend,
    focus: FocusHandle,
    users: Vec<User>,
    user: usize,
    sessions: Vec<Session>,
    session: usize,
    password: String,
    state: State,
    opened: Instant,
    caret: bool,
    wallpaper: Option<PathBuf>,
    blurred: Option<PathBuf>,
    /// Bloqueo: fondo nítido y desenfocado ya decodificados (la entrada empieza en el nítido).
    sharp_img: Option<std::sync::Arc<gpui::RenderImage>>,
    blurred_img: Option<std::sync::Arc<gpui::RenderImage>>,
    hostname: String,
}

impl Greeter {
    fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let mut users = backend::users();
        if users.is_empty() {
            users.push(User { login: std::env::var("USER").unwrap_or_else(|_| "user".into()), name: String::new() });
        }
        // En prueba empieza en el usuario actual.
        let me = std::env::var("USER").unwrap_or_default();
        // Bloqueo: solo el usuario de la sesión (no se puede cambiar).
        if backend.is_lock() {
            users.retain(|u| u.login == me);
            if users.is_empty() {
                users.push(User { login: me.clone(), name: String::new() });
            }
        }
        let user = users.iter().position(|u| u.login == me).unwrap_or(0);
        let mut sessions = backend::sessions();
        if sessions.is_empty() {
            sessions.push(Session { name: "Hyprland".into(), cmd: vec!["Hyprland".into()] });
        }
        let wallpaper = backend::wallpaper(&backend);
        let hostname = std::fs::read_to_string("/etc/hostname").unwrap_or_default().trim().to_string();

        // Cursor que parpadea y reloj (cada 530 ms basta para los dos).
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(530)).await;
                if this.update(cx, |this, cx| {
                    this.caret = !this.caret;
                    cx.notify();
                }).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Bloqueo: las dos versiones del fondo antes del primer fotograma (con caché tarda
        // unos milisegundos; la primera vez, lo que cueste decodificar el original).
        let (sharp_img, blurred_img) = match wallpaper.as_deref().filter(|_| backend.is_lock()) {
            Some(src) => (
                backend::screen_copy(src).and_then(|p| backend::render_image(&p)),
                backend::blurred(src).and_then(|p| backend::render_image(&p)),
            ),
            None => (None, None),
        };

        // Fondo desenfocado en un hilo (redimensionar y desenfocar tarda un poco).
        if let Some(src) = wallpaper.clone().filter(|_| blurred_img.is_none()) {
            cx.spawn(async move |this, cx| {
                let out = cx.background_executor().spawn(async move { backend::blurred(&src) }).await;
                let _ = this.update(cx, |this, cx| {
                    this.blurred = out;
                    cx.notify();
                });
            })
            .detach();
        }

        Greeter {
            menu: Menu::Closed,
            backend,
            focus,
            users,
            user,
            sessions,
            session: 0,
            password: String::new(),
            state: State::Idle,
            opened: Instant::now(),
            caret: true,
            wallpaper,
            blurred: None,
            sharp_img,
            blurred_img,
            hostname,
        }
    }

    fn busy(&self) -> bool {
        matches!(self.state, State::Busy(_) | State::Leaving(_))
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.state = State::Busy(Instant::now());
        let (backend, user, password, session) = (
            self.backend.clone(),
            self.users[self.user].login.clone(),
            self.password.clone(),
            self.sessions[self.session].clone(),
        );
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { backend.login(&user, &password, &session) }).await;
            let _ = this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(()) => State::Leaving(Instant::now()),
                    Err(e) => {
                        this.password.clear();
                        State::Failed(e, Instant::now())
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn power(&mut self, action: Power, cx: &mut Context<Self>) {
        self.menu = Menu::Closed;
        if self.busy() {
            return;
        }
        self.state = match self.backend.power(action) {
            Ok(()) if self.backend.is_demo() => State::Note(format!("{} (demo: does nothing)", action.label()), Instant::now()),
            Ok(()) => State::Note(format!("{}…", action.label()), Instant::now()),
            Err(e) => State::Failed(e, Instant::now()),
        };
        cx.notify();
    }

    fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = match self.menu {
            Menu::Open { .. } | Menu::Confirm { .. } => Menu::Closed,
            _ => Menu::Open { sel: 0, at: Instant::now() },
        };
        cx.notify();
    }

    fn toggle_sessions(&mut self, cx: &mut Context<Self>) {
        self.menu = match self.menu {
            Menu::Sessions { .. } => Menu::Closed,
            _ => Menu::Sessions { sel: self.session, at: Instant::now() },
        };
        cx.notify();
    }

    fn pick_session(&mut self, i: usize, cx: &mut Context<Self>) {
        self.session = i.min(self.sessions.len() - 1);
        self.menu = Menu::Closed;
        cx.notify();
    }

    fn ask(&mut self, action: Power, cx: &mut Context<Self>) {
        self.menu = Menu::Confirm { action, yes: false, at: Instant::now() };
        cx.notify();
    }

    /// Teclas con el menú abierto (se las come todas).
    fn menu_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let n_sessions = self.sessions.len();
        match &mut self.menu {
            Menu::Closed => {}
            Menu::Sessions { sel, .. } => match key {
                "escape" | "f10" => self.menu = Menu::Closed,
                "up" => *sel = (*sel + n_sessions - 1) % n_sessions,
                "down" | "tab" => *sel = (*sel + 1) % n_sessions,
                "enter" => {
                    let i = *sel;
                    return self.pick_session(i, cx);
                }
                _ => {}
            },
            Menu::Open { sel, .. } => match key {
                "escape" | "f12" => self.menu = Menu::Closed,
                "up" => *sel = (*sel + ACTIONS.len() - 1) % ACTIONS.len(),
                "down" | "tab" => *sel = (*sel + 1) % ACTIONS.len(),
                "enter" => {
                    let action = ACTIONS[*sel];
                    return self.ask(action, cx);
                }
                _ => {}
            },
            Menu::Confirm { action, yes, .. } => match key {
                // Atrás: al menú, con la misma opción elegida.
                "escape" => {
                    let sel = ACTIONS.iter().position(|a| a == action).unwrap_or(0);
                    self.menu = Menu::Open { sel, at: Instant::now() };
                }
                "left" | "right" | "tab" => *yes = !*yes,
                "enter" => {
                    let (action, yes) = (*action, *yes);
                    if yes {
                        return self.power(action, cx);
                    }
                    self.menu = Menu::Closed;
                }
                _ => {}
            },
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        if key == "f11" {
            window.toggle_fullscreen();
            return;
        }
        if !matches!(self.menu, Menu::Closed) {
            return self.menu_key(key, cx);
        }
        if key == "f12" && !self.busy() {
            return self.toggle_menu(cx);
        }
        if key == "f10" && !self.busy() && !self.backend.is_lock() {
            return self.toggle_sessions(cx);
        }
        if self.backend.can_quit() && ((m.control && key == "q") || (key == "escape" && self.password.is_empty())) {
            cx.quit();
            return;
        }
        if self.busy() {
            return;
        }
        if matches!(self.state, State::Failed(..) | State::Note(..)) {
            self.state = State::Idle;
        }
        match key {
            "enter" => return self.submit(cx),
            "escape" => self.password.clear(),
            "u" if m.control => self.password.clear(),
            "backspace" => {
                self.password.pop();
            }
            "tab" => {
                let n = self.sessions.len();
                self.session = if m.shift { (self.session + n - 1) % n } else { (self.session + 1) % n };
            }
            "up" | "down" => {
                let n = self.users.len();
                self.user = if key == "up" { (self.user + n - 1) % n } else { (self.user + 1) % n };
                self.password.clear();
            }
            _ if !m.control && !m.alt => {
                if let Some(ch) = &ev.keystroke.key_char {
                    if !ch.chars().any(char::is_control) {
                        self.password.push_str(ch);
                    }
                }
            }
            _ => {}
        }
        self.caret = true;
        cx.notify();
    }
}

impl Greeter {
    /// Capas de la intro y de la salida, por encima de todo.
    fn effects(
        &self,
        t_ms: f32,
        leave: Option<f32>,
        // Estallido de la intro (ondas, chispas, golpe del punto): no en el bloqueo.
        burst: bool,
        reveal: f32,
        dot: f32,
        diag: f32,
        (mx, my): (f32, f32),
        (vw, vh): (f32, f32),
        t: &Theme,
    ) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let palette = [t.accent, t.pink, t.blue, t.green, t.orange];

        // Máscara: rectángulo menos un círculo (relleno par-impar = agujero).
        if reveal < diag {
            let r = reveal.max(0.);
            out.push(
                canvas(
                    |_, _, _| (),
                    move |b, _, window, _| {
                        let o = b.origin;
                        let p = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
                        let mut path = PathBuilder::fill();
                        path.move_to(p(0., 0.));
                        path.line_to(p(vw, 0.));
                        path.line_to(p(vw, vh));
                        path.line_to(p(0., vh));
                        path.close();
                        if r > 0.5 {
                            let n = 96;
                            for i in 0..=n {
                                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                                let q = p(mx + r * a.cos(), my + r * a.sin());
                                if i == 0 { path.move_to(q) } else { path.line_to(q) }
                            }
                            path.close();
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, gpui::black());
                        }
                    },
                )
                .absolute()
                .size_full()
                .into_any_element(),
            );
        }
        let ring = |r: f32, w: f32, color: Hsla| {
            div()
                .absolute()
                .left(px(mx - r))
                .top(px(my - r))
                .size(px(2. * r))
                .rounded_full()
                .border(px(w))
                .border_color(color)
                .into_any_element()
        };
        // Borde luminoso del agujero mientras se abre o se cierra.
        if reveal > 1. && reveal < diag {
            let a = 0.7 * (1. - reveal / diag).sqrt();
            out.push(ring(reveal, 2., Hsla { a, ..t.accent }));
        }
        // Estallido: dos ondas y las chispas.
        if leave.is_none() && burst {
            for (delay, w, top_a) in [(0., 3., 0.85), (140., 1.5, 0.5)] {
                let k = seg(t_ms, BURST_AT + delay, 950.);
                if k > 0. && k < 1. {
                    let r = 8. + diag * 1.05 * ease_out_cubic(k);
                    out.push(ring(r, w, Hsla { a: top_a * (1. - k), ..t.accent }));
                }
            }
            let k = seg(t_ms, BURST_AT, 1000.);
            if k > 0. && k < 1. {
                for i in 0..SPARKS {
                    let ang = i as f32 * 2.399_963 + hash(i) * 0.6; // ángulo áureo + ruido
                    let speed = 0.45 + hash(i + 97) * 0.75;
                    let d = 10. + ease_out_cubic(k) * speed * diag * 0.75;
                    let size = (2. + hash(i + 31) * 3.5) * (1. - k * 0.7);
                    let color = palette[i % palette.len()];
                    let a = (1. - k).powf(1.4);
                    // Estela: dos puntos más tenues detrás.
                    for (j, (back, fade)) in [(0., 1.), (0.06, 0.45), (0.12, 0.2)].into_iter().enumerate() {
                        let dd = d * (1. - back);
                        let s = size * (1. - j as f32 * 0.25);
                        out.push(
                            div()
                                .absolute()
                                .left(px(mx + dd * ang.cos() - s / 2.))
                                .top(px(my + dd * ang.sin() - s / 2.))
                                .size(px(s))
                                .rounded_full()
                                .bg(Hsla { a: a * fade, ..color })
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        // El punto con su halo (late; al estallar da un golpe más grande).
        if dot > 0.01 {
            let since = leave.unwrap_or(t_ms);
            let beat = 1. + 0.12 * (since / 110.).sin();
            let kick = if leave.is_none() && burst { 1. + 0.8 * (1. - seg(t_ms, BURST_AT, 260.)) * (t_ms > BURST_AT) as u8 as f32 } else { 1. };
            for (r, a) in [(46., 0.06), (28., 0.14), (16., 0.3), (7., 1.)] {
                let r = r * dot * if a < 1. { beat * kick } else { 1. };
                out.push(
                    div()
                        .absolute()
                        .left(px(mx - r))
                        .top(px(my - r))
                        .size(px(2. * r))
                        .rounded_full()
                        .bg(Hsla { a, ..t.accent })
                        .into_any_element(),
                );
            }
        }
        out
    }
}

fn keycap(label: &str, t: &Theme) -> impl IntoElement {
    div()
        .px(px(5.))
        .h(px(17.))
        .min_w(px(17.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(Hsla { a: 0.25, ..t.fg })
        .bg(Hsla { a: 0.05, ..t.fg })
        .text_size(px(9.5))
        .text_color(t.fg)
        .child(label.to_string())
}

impl Render for Greeter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>().clone();
        let vp = window.viewport_size();
        let (vw, vh) = (f32::from(vp.width), f32::from(vp.height));

        // ------------------------------------------------ Animaciones
        let t_ms = ms(self.opened);
        let leave = match self.state {
            State::Leaving(at) => Some(ms(at)),
            _ => None,
        };
        let l = leave.unwrap_or(0.);
        let leaving = leave.is_some();
        let unlocking = leaving && self.backend.is_lock();
        let leave_ms = if unlocking { UNLOCK_MS } else { LEAVE_MS };
        // Línea de tiempo de la entrada: la del bloqueo es la salida al revés.
        let locking = self.backend.is_lock();
        let (card_at, digits_at, footer_at, intro_end) = if locking {
            (LOCK_CARD_AT, LOCK_DIGITS_AT, LOCK_FOOTER_AT, LOCK_INTRO_END)
        } else {
            (CARD_AT, DIGITS_AT, FOOTER_AT, INTRO_END)
        };
        let mut animating = t_ms < intro_end || leaving;
        let (mx, my) = (vw / 2., vh / 2.);
        let diag = (vw * vw + vh * vh).sqrt() / 2. + 4.;

        // La tarjeta nace del punto del centro (crece hacia los lados y en vertical, con
        // rebote) y baja a su sitio; al entrar se recoge en el punto otra vez.
        let open = seg(t_ms, card_at, OPEN_MS);
        let (mut pw, mut ph) = (ease_out_cubic((open * 1.15).min(1.)), ease_out_back(open));
        let mut place = ease_out_cubic(open);
        let mut content_o = ((open - 0.45) / 0.55).clamp(0., 1.);
        let mut shake = 0.;
        if leaving {
            let c = 1. - ease_out_cubic(seg(l, 0., 380.));
            pw = pw.min(c);
            ph = ph.min(c);
            place = place.min(c);
            content_o = content_o.min(((c - 0.5) * 2.).clamp(0., 1.));
        }
        let card_visible = open > 0. && !(leaving && l >= 380.);

        // Radio del agujero por el que se ve el fondo (más allá de `diag`, no hay máscara).
        let mut reveal = if locking { diag } else { diag * ease_in_out_cubic(seg(t_ms, BURST_AT, REVEAL_MS)) };
        if leaving && !unlocking {
            reveal = reveal.min(diag * (1. - ease_in_cubic(seg(l, 380., 520.))));
        }
        // El punto del centro: se enciende al principio y vuelve al recogerse la tarjeta.
        let dot = if unlocking {
            // El punto aparece al recogerse la tarjeta y se desvanece (sin implosión).
            if l >= 330. { 1. - ease_out_cubic(seg(l, 420., 380.)) } else { 0. }
        } else if leaving {
            if l >= 330. { 1. - ease_in_cubic(seg(l, 920., 200.)) } else { 0. }
        } else if locking && t_ms < card_at {
            // Se enciende suave (lo contrario de cómo se apaga al desbloquear).
            ease_out_cubic(seg(t_ms, LOCK_DOT_AT, 380.))
        } else if t_ms < card_at {
            ease_out_back(seg(t_ms, 0., DOT_IN))
        } else {
            0.
        };
        // Zoom del fondo: se asienta tras el estallido; se acerca otra vez al salir.
        let zoom = 1. + if locking { 0. } else { 0.18 * (1. - ease_out_cubic(seg(t_ms, BURST_AT, 1600.))) } + if leaving && !unlocking { 0.12 * ease_in_cubic(seg(l, 380., 520.)) } else { 0. };
        // Desbloqueo: se va la capa oscura y el fondo desenfocado pasa a nítido.
        let clear = if unlocking {
            ease_in_out_cubic(seg(l, 330., 650.))
        } else if locking {
            1. - ease_in_out_cubic(seg(t_ms, 0., LOCK_CLEAR_MS))
        } else {
            0.
        };
        let fade_out = if leaving { 1. - seg(l, 0., 300.) } else { 1. };
        let footer_o = seg(t_ms, footer_at, 400.) * fade_out;

        match &self.state {
            State::Failed(_, at) => {
                let k = ms(*at) / SHAKE_MS;
                if k < 1. {
                    shake = (k * std::f32::consts::PI * 6.).sin() * 14. * (1. - k);
                    animating = true;
                }
            }
            State::Busy(_) => animating = true,
            State::Leaving(_) if l >= leave_ms => {
                if self.backend.is_lock() {
                    // Desbloquear (también en --demo): cerrar todas las superficies de
                    // bloqueo (una por pantalla). Al cerrarse la última, gpui levanta el
                    // bloqueo y el programa termina.
                    cx.defer(crate::lock::unlock);
                } else if self.backend.is_demo() {
                    // Prueba: vuelve a empezar (con la intro) como si se hubiera cerrado la sesión.
                    self.password.clear();
                    self.state = State::Note("Logged in (demo)".into(), Instant::now());
                    self.opened = Instant::now();
                } else {
                    cx.quit();
                }
            }
            State::Note(_, at) if ms(*at) > 2500. => self.state = State::Idle,
            _ => {}
        }
        if animating {
            window.request_animation_frame();
        }

        // ------------------------------------------------ Reloj
        let tm = clock::now_tm();
        let time = clock::format_tm("%H:%M", &tm);
        let date = clock::format_tm("%A, %d %B", &tm);
        let date_o = seg(t_ms, digits_at + 350., 400.) * fade_out;
        let clock_y = vh * 0.13;
        // Cada dígito cae por su cuenta (con rebote) y al salir sale volando hacia arriba.
        let digits = time.chars().enumerate().map(|(i, ch)| {
            let k = seg(t_ms, digits_at + i as f32 * 70., 520.);
            let fly = if leaving { ease_in_cubic(seg(l, i as f32 * 40., 380.)) } else { 0. };
            let y = -(1. - ease_out_back(k)) * 56. - fly * 70.;
            div().relative().top(px(y)).opacity((k * 1.6).min(1.) * (1. - fly)).child(ch.to_string())
        });

        // ------------------------------------------------ Gota
        let bw = lerp(START_W, CARD_W, pw);
        let bh = lerp(START_W, CARD_H, ph).max(0.);
        let cx0 = ((vw - bw) / 2. + shake).round();
        // Ventana baja (no cabe la hora encima): sin reloj y la tarjeta en el centro.
        let compact = vh < CARD_H + 300.;
        let rest_cy = if compact { my.round() } else { (vh * 0.56).round() };
        let center_y = lerp(my, rest_cy, place);
        let top = (center_y - bh / 2.).round();

        let user = &self.users[self.user];
        let initial: String = user.name.chars().next().or(user.login.chars().next()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let display = if user.name.is_empty() { user.login.clone() } else { user.name.clone() };
        let many_users = self.users.len() > 1;

        let caret_color = if self.caret && !self.busy() { t.accent } else { gpui::transparent_black() };
        let dots: String = "•".repeat(self.password.chars().count().min(24));
        let failed = matches!(self.state, State::Failed(..));
        let field_border = if failed { Hsla { a: 0.7, ..t.red } } else { Hsla { a: 0.35, ..t.accent } };

        // Puntos que laten mientras greetd responde.
        let busy_dots = |since: Instant| {
            let phase = ms(since) / 180.;
            div().flex().gap(px(5.)).children((0..3).map(move |i| {
                let a = 0.3 + 0.7 * ((phase - i as f32).sin() * 0.5 + 0.5);
                div().size(px(6.)).rounded_full().bg(Hsla { a, ..t.accent })
            }))
        };

        let status: gpui::AnyElement = match &self.state {
            State::Busy(since) => busy_dots(*since).into_any_element(),
            State::Failed(msg, _) => div().text_color(t.red).child(msg.clone()).into_any_element(),
            State::Note(msg, _) => div().text_color(t.green).child(msg.clone()).into_any_element(),
            _ => div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(t.gray)
                .child(keycap("↵", &t))
                .child(if self.backend.is_lock() { "unlock" } else { "log in" })
                .when(many_users, |d| d.child(div().w(px(6.))).child(keycap("↑↓", &t)).child("user"))
                .into_any_element(),
        };

        let avatar = div()
            .size(px(68.))
            .rounded_full()
            .bg(Hsla { a: 0.18, ..t.accent })
            .border_2()
            .border_color(Hsla { a: 0.5, ..t.accent })
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(28.))
            .font_weight(FontWeight::EXTRA_BOLD)
            .text_color(t.accent)
            .child(initial);

        let arrow = |glyph: &'static str, id: &'static str, by: i64| {
            div()
                .id(id)
                .cursor_pointer()
                .px(px(6.))
                .text_color(t.gray)
                .hover(|d| d.text_color(t.fg))
                .child(glyph)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let n = this.users.len() as i64;
                    this.user = (this.user as i64 + by).rem_euclid(n) as usize;
                    this.password.clear();
                    cx.notify();
                }))
        };

        let field = div()
            .w_full()
            .h(px(44.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(12.))
            .bg(Hsla { a: 0.06, ..t.fg })
            .border_1()
            .border_color(field_border)
            .child(div().text_size(px(15.)).text_color(t.gray).child("\u{F033E}"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(self.password.is_empty(), |d| {
                        d.child(div().w(px(2.)).h(px(18.)).rounded(px(1.)).bg(caret_color)).child(
                            div().ml(px(2.)).font_weight(FontWeight::NORMAL).text_color(Hsla { a: 0.7, ..t.gray }).child("Password"),
                        )
                    })
                    .when(!self.password.is_empty(), |d| {
                        d.child(div().text_size(px(16.)).text_color(t.fg).child(dots))
                            .child(div().ml(px(2.)).w(px(2.)).h(px(18.)).rounded(px(1.)).bg(caret_color))
                    }),
            );

        let content = div()
            .w(px(CARD_W))
            .h(px(CARD_H))
            .px(px(30.))
            .pt(px(26.))
            .pb(px(18.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.))
            .child(avatar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .text_size(px(17.))
                    .when(many_users, |d| d.child(arrow("\u{F0141}", "prev-user", -1)))
                    .child(display)
                    .when(many_users, |d| d.child(arrow("\u{F0142}", "next-user", 1))),
            )
            .child(field)
            .child(div().h(px(18.)).flex().items_center().text_size(px(11.)).font_weight(FontWeight::NORMAL).child(status));

        // ------------------------------------------------ Menú de apagado
        let menu_open = matches!(self.menu, Menu::Open { .. } | Menu::Confirm { .. });
        let sessions_open = matches!(self.menu, Menu::Sessions { .. });
        let session = &self.sessions[self.session];
        let session_button = div()
            .id("session")
            .cursor_pointer()
            .h(px(42.))
            .px(px(16.))
            .rounded_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(if sessions_open { Hsla { a: 0.25, ..t.accent } } else { t.bar_bg() })
            .border_1()
            .border_color(t.border())
            .text_size(px(12.))
            .text_color(if sessions_open { t.accent } else { t.fg })
            .hover(|d| d.bg(Hsla { a: 0.25, ..t.accent }).text_color(t.accent))
            .child(div().text_size(px(16.)).child("\u{F01C4}"))
            .child(session.name.clone())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sessions(cx)));
        let power_button = div()
            .id("power")
            .cursor_pointer()
            .size(px(42.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if menu_open { Hsla { a: 0.25, ..t.accent } } else { t.bar_bg() })
            .border_1()
            .border_color(t.border())
            .text_size(px(17.))
            .text_color(if menu_open { t.accent } else { t.fg })
            .hover(|d| d.bg(Hsla { a: 0.25, ..t.accent }).text_color(t.accent))
            .child(Power::Off.glyph())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(cx)));

        // La gota del menú: crece desde el botón, hacia arriba.
        let menu_at = match self.menu {
            Menu::Open { at, .. } | Menu::Confirm { at, .. } | Menu::Sessions { at, .. } => Some(at),
            Menu::Closed => None,
        };
        let menu_k = menu_at.map_or(0., |at| (ms(at) / 360.).min(1.));
        if menu_at.is_some() && menu_k < 1. {
            window.request_animation_frame();
        }
        let menu_body: Option<gpui::AnyElement> = match self.menu {
            Menu::Closed => None,
            Menu::Sessions { sel, .. } => Some(
                div()
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().px(px(12.)).pt(px(6.)).pb(px(4.)).text_size(px(10.5)).text_color(t.gray).child("Session"))
                    .children(self.sessions.iter().enumerate().map(|(i, s)| {
                        let selected = i == sel;
                        let current = i == self.session;
                        div()
                            .id(("session-opt", i))
                            .cursor_pointer()
                            .h(px(40.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .rounded(px(10.))
                            .when(selected, |d| d.bg(Hsla { a: 0.16, ..t.accent }))
                            .child(div().w(px(20.)).text_size(px(16.)).text_color(if selected { t.accent } else { t.gray }).child("\u{F01C4}"))
                            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.5)).child(s.name.clone()))
                            .when(current, |d| d.child(div().text_color(t.green).child("\u{F012C}")))
                            .when(selected && !current, |d| d.child(keycap("↵", &t)))
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                if let Menu::Sessions { sel, .. } = &mut this.menu {
                                    if *sel != i {
                                        *sel = i;
                                        cx.notify();
                                    }
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_session(i, cx)))
                    }))
                    .into_any_element(),
            ),
            Menu::Open { sel, .. } => Some(
                div()
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(ACTIONS.iter().enumerate().map(|(i, &action)| {
                        let selected = i == sel;
                        div()
                            .id(("power-opt", i))
                            .cursor_pointer()
                            .h(px(40.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .rounded(px(10.))
                            .when(selected, |d| d.bg(Hsla { a: 0.16, ..t.accent }))
                            .child(div().w(px(20.)).text_size(px(16.)).text_color(if selected { t.accent } else { t.gray }).child(action.glyph()))
                            .child(div().flex_1().text_size(px(12.5)).child(action.label()))
                            .when(selected, |d| d.child(keycap("↵", &t)))
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                if let Menu::Open { sel, .. } = &mut this.menu {
                                    if *sel != i {
                                        *sel = i;
                                        cx.notify();
                                    }
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| this.ask(action, cx)))
                    }))
                    .into_any_element(),
            ),
            Menu::Confirm { action, yes, .. } => {
                // Apagar y reiniciar, en rojo; suspender, con el acento.
                let tint = if action == Power::Suspend { t.accent } else { t.red };
                let question = match action {
                    Power::Suspend => "Suspend the computer?",
                    Power::Reboot => "Reboot the computer?",
                    Power::Off => "Shut down the computer?",
                };
                let button = |label: &'static str, id: &'static str, focused: bool, color: Hsla, confirm: bool| {
                    div()
                        .id(id)
                        .cursor_pointer()
                        .flex_1()
                        .h(px(34.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(if focused { Hsla { a: 0.8, ..color } } else { t.border() })
                        .bg(Hsla { a: if focused { 0.22 } else { 0.06 }, ..color })
                        .text_color(if focused { color } else { t.fg })
                        .text_size(px(12.))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if confirm {
                                this.power(action, cx);
                            } else {
                                this.menu = Menu::Closed;
                                cx.notify();
                            }
                        }))
                };
                Some(
                    div()
                        .p(px(14.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .size(px(44.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(Hsla { a: 0.16, ..tint })
                                .text_size(px(20.))
                                .text_color(tint)
                                .child(action.glyph()),
                        )
                        .child(div().text_size(px(13.)).child(question))
                        .when(self.backend.is_demo(), |d| {
                            d.child(div().text_size(px(10.5)).font_weight(FontWeight::NORMAL).text_color(t.gray).child("Demo mode: nothing runs"))
                        })
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .gap(px(8.))
                                .child(button("Cancel", "power-no", !yes, t.fg, false))
                                .child(button(action.label(), "power-yes", yes, tint, true)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(10.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(t.gray)
                                .child(keycap("←→", &t))
                                .child("choose")
                                .child(keycap("↵", &t))
                                .child("confirm")
                                .child(keycap("Esc", &t))
                                .child("back"),
                        )
                        .into_any_element(),
                )
            }
        };
        let menu = menu_body.map(|body| {
            let e = ease_out_back(menu_k);
            let o = ((menu_k - 0.25) / 0.5).clamp(0., 1.);
            div()
                .id("power-menu")
                .absolute()
                .bottom(px(72.))
                .right(px(if sessions_open { SESSION_MENU_RIGHT } else { 24. }))
                .w(px(if sessions_open { MENU_W + 24. } else { MENU_W }))
                .rounded(px(16.))
                .bg(t.bar_bg())
                .border_1()
                .border_color(t.border())
                .shadow_lg()
                .overflow_hidden()
                .opacity(o)
                // Nace pegada al botón y sube con un rebote.
                .mb(px((1. - e) * -18.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(body)
        });

        let background: Option<gpui::ImageSource> = match &self.blurred_img {
            Some(i) => Some(i.clone().into()),
            None => self.blurred.clone().or_else(|| self.wallpaper.clone()).map(Into::into),
        };
        let sharp: Option<gpui::ImageSource> = match &self.sharp_img {
            Some(i) => Some(i.clone().into()),
            None => self.wallpaper.clone().map(Into::into),
        };

        div()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.on_key(ev, window, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    // Clic fuera del menú de apagado: cerrarlo.
                    if !matches!(this.menu, Menu::Closed) {
                        this.menu = Menu::Closed;
                        cx.notify();
                    }
                }),
            )
            .bg(t.bg)
            .font_family(FONT)
            .text_size(px(12.))
            .font_weight(FontWeight::BOLD)
            .text_color(t.fg)
            .overflow_hidden()
            // Fondo: el wallpaper desenfocado, oscurecido con el color de la barra.
            .when_some(background, |d, p| {
                d.child(
                    img(p)
                        .absolute()
                        .left(px(-(vw * (zoom - 1.)) / 2.))
                        .top(px(-(vh * (zoom - 1.)) / 2.))
                        .w(px(vw * zoom))
                        .h(px(vh * zoom))
                        .object_fit(ObjectFit::Cover),
                )
            })
            .when(clear > 0., |d| {
                d.when_some(sharp, |d, p| {
                    d.child(div().absolute().size_full().opacity(clear).child(img(p).size_full().object_fit(ObjectFit::Cover)))
                })
            })
            .child(div().absolute().size_full().bg(Hsla { a: 0.45 * (1. - clear), ..t.bg }))
            // Reloj.
            .when(!compact, |d| d.child(
                div()
                    .absolute()
                    .top(px(clock_y))
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(div().flex().text_size(px(88.)).line_height(px(96.)).font_weight(FontWeight::EXTRA_BOLD).children(digits))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::NORMAL).text_color(t.fg).opacity(0.75 * date_o).child(date)),
            ))
            // Gota con el formulario.
            .child(
                div()
                    .absolute()
                    .top(px(top))
                    .left(px(cx0))
                    .w(px(bw))
                    .h(px(bh))
                    .when(!card_visible, |d| d.opacity(0.))
                    .rounded(px(RADIUS.min(bh / 2.).min(bw / 2.)))
                    .bg(t.bar_bg())
                    .border_1()
                    .border_color(t.border())
                    .shadow_lg()
                    .overflow_hidden()
                    .child(div().absolute().top(px((bh - CARD_H) / 2.)).left(px((bw - CARD_W) / 2.)).opacity(content_o).child(content)),
            )
            // Abajo: equipo (y aviso de prueba) a la izquierda, apagado a la derecha.
            .child(
                div()
                    .absolute()
                    .bottom(px(22.))
                    .left(px(26.))
                    .opacity(footer_o)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(11.))
                    .text_color(t.gray)
                    .child(div().text_color(t.accent).child("\u{F0379}"))
                    .child(self.hostname.clone())
                    .when(self.backend.is_demo(), |d| {
                        d.child(
                            div()
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .bg(Hsla { a: 0.2, ..t.orange })
                                .text_color(t.orange)
                                .child(if self.backend.can_quit() { "DEMO · password: demo · Esc quits" } else { "DEMO · password: demo" }),
                        )
                    }),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(18.))
                    .right(px(24.))
                    .opacity(footer_o)
                    .flex()
                    .items_center()
                    .gap(px(18.))
                    .text_size(px(10.5))
                    .text_color(t.gray)
                    .when(!self.backend.is_lock(), |d| {
                        d.child(div().flex().items_center().gap(px(8.)).child(keycap("F10", &t)).child(session_button))
                    })
                    .child(div().flex().items_center().gap(px(8.)).child(keycap("F12", &t)).child(power_button)),
            )
            .children(menu)
            // Intro y salida: máscara negra con un agujero redondo, ondas, chispas y el punto.
            .children(self.effects(t_ms, leave, !locking, reveal, dot, diag, (mx, my), (vw, vh), &t))
    }
}

/// `gpui-shell greeter [--demo]`.
pub fn run(args: &[String]) -> i32 {
    if args.first().is_some_and(|a| a == "sync") {
        return match backend::sync(args.get(1).map(std::path::Path::new)) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("gpui-shell greeter sync: {e}");
                1
            }
        };
    }
    let demo = args.iter().any(|a| a == "--demo");
    let backend = Backend::detect(demo);
    if !demo && backend.is_demo() {
        eprintln!("gpui-shell greeter: sin $GREETD_SOCK, arranco en modo prueba");
    }
    unsafe { libc::setlocale(libc::LC_TIME, c"".as_ptr()) };
    application().run(move |cx: &mut App| {
        cx.set_global(Theme::load_from(&backend::theme_file(&backend)));
        let real = !backend.is_demo();
        let bounds = Bounds::centered(None, size(px(1280.), px(760.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                titlebar: None,
                window_bounds: Some(if real { WindowBounds::Fullscreen(bounds) } else { WindowBounds::Windowed(bounds) }),
                app_id: Some("gpui-greeter".to_string()),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| Greeter::new(backend, window, cx)),
        );
        cx.spawn(async move |cx| {
            if let Err(e) = opened.await {
                eprintln!("gpui-shell greeter: no pude abrir la ventana: {e}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    0
}

/// Pantalla negra para las demás pantallas mientras está bloqueado.
struct LockBackdrop;

impl Render for LockBackdrop {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(gpui::black())
    }
}

/// `gpui-shell lock [--demo]`: bloquea la sesión (ext-session-lock) con la interfaz del
/// greeter. La primera pantalla lleva el formulario; las demás quedan en negro.
pub fn run_lock(args: &[String]) -> i32 {
    let demo = args.iter().any(|a| a == "--demo");
    crate::lock::abort_on_panic();
    let Some(_guard) = crate::lock::single_instance("gpui-shell-lock") else {
        eprintln!("gpui-shell lock: ya hay un bloqueo en marcha");
        return 0;
    };
    unsafe { libc::setlocale(libc::LC_TIME, c"".as_ptr()) };
    let backend = Backend::Lock { demo };
    // Preparar las copias del fondo (nítida y desenfocada) antes de pedir el bloqueo: así
    // la pantalla no se queda en negro mientras se decodifica el original.
    let screen = backend::wallpaper(&backend).and_then(|src| {
        let _ = backend::blurred(&src);
        backend::screen_copy(&src)
    });
    application().run(move |cx: &mut App| {
        Theme::init(cx);
        // Primero las ventanas se desvanecen (el velo); luego el bloqueo.
        crate::lock::conceal_then(cx, screen, move |cx| open_locks(cx, backend));
        // Prueba (solo con --demo): GPUI_SHELL_DEMO_UNLOCK=segundos desbloquea sola.
        if let Some(secs) = std::env::var("GPUI_SHELL_DEMO_UNLOCK").ok().and_then(|v| v.parse::<f32>().ok()).filter(|_| demo) {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_secs_f32(secs)).await;
                let _ = cx.update(crate::lock::unlock);
            })
            .detach();
        }
    });
    0
}

/// Una superficie de bloqueo por pantalla: la primera con el formulario.
fn open_locks(cx: &mut App, backend: Backend) {
    let mut displays = cx.displays();
    if displays.is_empty() {
        eprintln!("gpui-shell lock: no hay pantallas");
    }
    let first = displays.first().map(|d| d.id());
    displays.sort_by_key(|d| Some(d.id()) != first);
    for (i, display) in displays.into_iter().enumerate() {
        let mut options = crate::lock::lock_window_options();
        options.display_id = Some(display.id());
        let backend = backend.clone();
        // Solo importa si falla: sin superficie de bloqueo no hay nada que hacer.
        let failed = |e: anyhow::Error, cx: &mut gpui::AsyncApp| {
            eprintln!("gpui-shell lock: no pude bloquear: {e}");
            // El velo, si lo hay, se va con el proceso.
            cx.update(|cx| cx.quit());
        };
        if i == 0 {
            let task = cx.open_window(options, move |window, cx| cx.new(|cx| Greeter::new(backend, window, cx)));
            cx.spawn(async move |cx| {
                if let Err(e) = task.await {
                    failed(e, cx);
                }
            })
        } else {
            let task = cx.open_window(options, |_, cx| cx.new(|_| LockBackdrop));
            cx.spawn(async move |cx| {
                if let Err(e) = task.await {
                    failed(e, cx);
                }
            })
        }
        .detach();
    }
}
