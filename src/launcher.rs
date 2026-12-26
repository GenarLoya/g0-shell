//! Launcher (sustituye a Walker): la interfaz es de gpui-shell, los datos y las acciones
//! los pone Elephant (elephant.rs).
//!
//!   gpui-shell launcher                 apps, calculadora, menús y búsqueda web
//!   gpui-shell launcher clipboard       historial del portapapeles (con vista previa)
//!   gpui-shell launcher menus:power     un menú de ~/.config/elephant/menus
//!
//! Prefijos (como en Walker): `:` clipboard  `=` calculadora  `>` comando  `@` web
//! `;` proveedores. El mismo atajo abre y cierra; con otro modo abierto, cambia de modo.
//!
//! Apps, prefijos y clipboard salen como gota líquida en el centro de la pantalla,
//! con el estilo del panel de control (launcher/drop.rs); el clipboard, con vista previa. El menú
//! de apagado es una rueda que sale de la izquierda, sin buscador y con una animación
//! por acción (launcher/wheel.rs, launcher/power.rs).
//!
//! Teclas: ↑ ↓ (Ctrl+J/K/N/P, Tab) mover · Enter acción principal · Esc cerrar; y las de
//! cada proveedor, que se ven abajo (Ctrl+P fijar, Ctrl+D borrar, Shift+Enter en terminal…).

use crate::{
    elephant::{self, Event, Item},
    theme::Theme,
};
use futures::StreamExt;
use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, Global, Hsla, IntoElement, KeyDownEvent, Render,
    ScrollDelta, ScrollEvent, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, layer_shell::*, point, prelude::*, px, size,
};
mod drop;
mod power;
mod wheel;

use std::{
    borrow::Cow,
    time::{Duration, Instant},
};

/// Saltos de Re Pág / Av Pág y píxeles de rueda del ratón por paso.
const PAGE: usize = 5;
const SCROLL_STEP: f32 = 48.;
const MAX_RESULTS: i32 = 60;

/// Prefijo -> proveedor (los de Walker).
const PREFIXES: [(&str, &str, &str); 9] = [
    (":", "clipboard", "Clipboard"),
    ("=", "calc", "Calculator"),
    (">", "runner", "Run"),
    ("@", "websearch", "Web"),
    (";", "providerlist", "Providers"),
    ("/", "files", "Files"),
    (".", "symbols", "Symbols"),
    ("$", "windows", "Windows"),
    ("%", "bookmarks", "Bookmarks"),
];
const DEFAULT: [&str; 4] = ["desktopapplications", "calc", "menus", "websearch"];

/// Qué tecla lanza cada acción: (acción, tecla, etiqueta, después).
#[derive(Clone, Copy, PartialEq)]
enum After {
    Close,
    Reload,
}

#[derive(Clone)]
struct Bind {
    action: Cow<'static, str>,
    /// "enter", "shift-enter", "ctrl-enter", "ctrl-p"...
    key: &'static str,
    label: &'static str,
    after: After,
}

const fn b(action: &'static str, key: &'static str, label: &'static str, after: After) -> Bind {
    Bind { action: Cow::Borrowed(action), key, label, after }
}

fn binds(provider: &str) -> Vec<Bind> {
    use After::*;
    match provider.split(':').next().unwrap_or("") {
        "desktopapplications" => vec![
            b("start", "enter", "open", Close),
            b("new_instance", "ctrl-enter", "new window", Close),
            b("pin", "ctrl-p", "pin", Reload),
            b("unpin", "ctrl-p", "unpin", Reload),
            b("edit", "ctrl-e", "edit", Close),
            b("erase_history", "ctrl-h", "forget", Reload),
        ],
        "clipboard" => vec![
            b("copy", "enter", "paste", Close),
            b("pin", "ctrl-p", "pin", Reload),
            b("unpin", "ctrl-p", "unpin", Reload),
            b("remove", "ctrl-d", "delete", Reload),
            b("edit", "ctrl-o", "edit", Close),
        ],
        "calc" => vec![
            b("copy", "enter", "copy", Close),
            b("save", "ctrl-s", "save", Reload),
            b("delete", "ctrl-d", "delete", Reload),
        ],
        "runner" => vec![
            b("run", "enter", "run", Close),
            b("runterminal", "shift-enter", "in terminal", Close),
            b("erase_history", "ctrl-h", "forget", Reload),
        ],
        "websearch" => vec![b("search", "enter", "search", Close), b("open_url", "enter", "open", Close)],
        "menus" => vec![
            b("menus:default", "enter", "run", Close),
            b("menus:open", "enter", "open", Close),
            b("erase_history", "ctrl-h", "forget", Reload),
        ],
        _ => vec![],
    }
}

/// Resultados que no salen en la búsqueda normal: el menú de apagado (tiene su rueda,
/// Mod+Shift+Esc) y las opciones del fondo de pantalla.
fn hidden(item: &Item) -> bool {
    item.provider == "menus:power"
        || (item.provider.starts_with("menus")
            && format!("{} {}", item.text, item.subtext).to_lowercase().contains("wallpaper"))
}

/// Las teclas que aplican a `item` (solo las acciones que trae).
fn item_binds(item: &Item) -> Vec<Bind> {
    let mut v: Vec<Bind> = binds(&item.provider)
        .into_iter()
        .filter(|b| item.actions.iter().any(|a| *a == b.action))
        .collect();
    // Proveedor sin tabla (o acción desconocida): la primera acción con Enter.
    if !v.iter().any(|b| b.key == "enter") {
        if let Some(a) = item.actions.first() {
            v.insert(0, Bind { action: Cow::Owned(a.clone()), key: "enter", label: "select", after: After::Close });
        }
    }
    v
}

/// Pega en la ventana activa con Hyprland (`hl.dsp.send_shortcut`, Ctrl+V; Ctrl+Shift+V en terminales). Espera
/// a que el launcher se cierre (CLOSE_MS de la gota) y devuelva el teclado.
fn paste_into_active(image: bool) {
    use std::process::Command;
    std::thread::sleep(Duration::from_millis(320));
    let class = Command::new("hyprctl")
        .args(["activewindow", "-j"])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
        .and_then(|v| v["class"].as_str().map(str::to_lowercase))
        .unwrap_or_default();
    let terminal = ["ghostty", "kitty", "alacritty", "foot", "wezterm", "konsole", "terminal"]
        .iter()
        .any(|t| class.contains(t));
    // Imágenes: Ctrl+V también en terminales. La terminal solo pega texto, pero deja
    // pasar Ctrl+V al programa (Claude Code, etc.), que lee la imagen del portapapeles.
    let mods = if terminal && !image { "CTRL SHIFT" } else { "CTRL" };
    if let Err(e) = Command::new("hyprctl")
        .args(["dispatch", &format!("hl.dsp.send_shortcut({{ mods = \"{mods}\", key = \"V\" }})")])
        .output() {
        log::warn!("pegar: {e}");
    }
}

fn key_name(ev: &KeyDownEvent) -> String {
    let m = &ev.keystroke.modifiers;
    let mut s = String::new();
    if m.control {
        s += "ctrl-";
    }
    if m.alt {
        s += "alt-";
    }
    if m.shift {
        s += "shift-";
    }
    s + &ev.keystroke.key
}

fn keycap_label(key: &str) -> String {
    key.split('-')
        .map(|k| match k {
            "ctrl" => "Ctrl".to_string(),
            "shift" => "⇧".to_string(),
            "alt" => "Alt".to_string(),
            "enter" => "↵".to_string(),
            k => k.to_uppercase(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn ms(t: Instant) -> f32 {
    t.elapsed().as_secs_f32() * 1000.
}

// ---------------------------------------------------------------- Fechas del clipboard

/// "Sat, 26 Dec 2026 14:13:27 -0600" -> segundos Unix.
fn parse_date(s: &str) -> Option<i64> {
    let mut it = s.split_whitespace().skip(1);
    let day: i64 = it.next()?.parse().ok()?;
    let mon = it.next()?;
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .iter()
        .position(|m| *m == mon)? as i64
        + 1;
    let year: i64 = it.next()?.parse().ok()?;
    let mut hms = it.next()?.split(':').map(|x| x.parse::<i64>().ok());
    let (h, mi, se) = (hms.next()??, hms.next()??, hms.next()??);
    let tz = it.next()?;
    let sign = if tz.starts_with('-') { -1 } else { 1 };
    let tz: i64 = tz.trim_start_matches(['+', '-']).parse().ok()?;
    let offset = sign * ((tz / 100) * 3600 + (tz % 100) * 60);
    // Días desde 1970 (algoritmo de Howard Hinnant).
    let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + se - offset)
}

/// "hace 3 min", como `time_format = "relative"` de Walker.
fn relative(s: &str) -> String {
    let Some(t) = parse_date(s) else { return s.to_string() };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let d = (now - t).max(0);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", d / 60),
        3600..86400 => format!("{} h ago", d / 3600),
        86400..172800 => "yesterday".into(),
        _ => format!("{} days ago", d / 86400),
    }
}

// ---------------------------------------------------------------- Ventana

pub struct Launcher {
    focus: FocusHandle,
    /// Modo con el que se abrió (Backspace con la búsqueda vacía no lo deshace).
    home: Option<String>,
    /// Proveedor fijo (abierto con `launcher clipboard`, o elegido en la lista de
    /// proveedores); None = búsqueda normal con prefijos.
    locked: Option<String>,
    query: String,
    items: Vec<Item>,
    /// Consulta en curso: su número y si ya llegó algún resultado suyo.
    generation: u64,
    fresh: bool,
    loading: bool,
    sel: usize,
    /// Recarga tras fijar o borrar: conserva la selección y la rueda no gira.
    quiet: bool,
    opened: Instant,
    closing: Option<Instant>,
    caret: bool,
    scroll: f32,
    /// Rueda (wheel.rs): giro animado hacia `sel`, su velocidad, el último cambio de
    /// selección (latido), si se cerró lanzando algo y las explosiones de chispas.
    wpos: f32,
    wvel: f32,
    wlast: Option<Instant>,
    pulse: Instant,
    launched: bool,
    bursts: Vec<wheel::Burst>,
    /// Animación de una acción de apagado en curso (power.rs) y si ya hay que quitar la capa.
    fx: Option<power::FxState>,
    fx_remove: bool,
    /// Gota (drop.rs): primera fila visible, altura animada, su velocidad y el último
    /// fotograma; el ratón solo selecciona al moverse.
    top: usize,
    shown_h: f32,
    velocity: f32,
    last_frame: Option<Instant>,
    mouse_moved: bool,
}

#[derive(Default)]
struct Open(Option<(WindowHandle<Launcher>, Option<String>)>);
impl Global for Open {}

impl Launcher {
    fn new(locked: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Cursor que parpadea.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(530)).await;
                if this
                    .update(cx, |this, cx| {
                        this.caret = !this.caret;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let mut this = Launcher {
            focus,
            home: locked.clone(),
            locked,
            query: String::new(),
            items: Vec::new(),
            generation: 0,
            fresh: false,
            loading: false,
            sel: 0,
            quiet: false,
            opened: Instant::now(),
            closing: None,
            caret: true,
            scroll: 0.,
            wpos: -3.,
            wvel: 0.,
            wlast: None,
            pulse: Instant::now(),
            launched: false,
            bursts: Vec::new(),
            fx: None,
            fx_remove: false,
            top: 0,
            shown_h: 0.,
            velocity: 0.,
            last_frame: None,
            mouse_moved: false,
        };
        this.search(cx);
        this
    }

    /// Proveedores y texto que se le mandan a elephant para la consulta actual, y el
    /// nombre del modo si hay prefijo o proveedor fijo.
    fn request(&self) -> (Vec<String>, String, Option<&'static str>) {
        if let Some(p) = &self.locked {
            let name = PREFIXES.iter().find(|x| x.1 == p).map(|x| x.2).unwrap_or(if p.starts_with("menus:") {
                "Menu"
            } else {
                "Provider"
            });
            return (vec![p.clone()], self.query.clone(), Some(name));
        }
        if let Some((pre, prov, name)) = PREFIXES.iter().find(|(pre, _, _)| self.query.starts_with(pre)) {
            return (vec![prov.to_string()], self.query[pre.len()..].to_string(), Some(name));
        }
        if self.query.trim().is_empty() {
            return (vec!["desktopapplications".into()], String::new(), None);
        }
        (DEFAULT.iter().map(|s| s.to_string()).collect(), self.query.clone(), None)
    }

    fn mode(&self) -> Option<&str> {
        self.locked.as_deref().or_else(|| {
            PREFIXES.iter().find(|(pre, _, _)| self.query.starts_with(pre)).map(|(_, p, _)| *p)
        })
    }

    /// Lanza la consulta; los resultados reemplazan a los anteriores en cuanto llega el
    /// primero (así la lista no parpadea vacía mientras se escribe).
    fn search(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.fresh = false;
        self.loading = true;
        let (providers, text, _) = self.request();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        elephant::query(providers, text, MAX_RESULTS, tx);
        cx.spawn(async move |this, cx| {
            while let Some(ev) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    if this.generation != generation {
                        return false;
                    }
                    match ev {
                        // Búsqueda normal: sin el menú de apagado ni el tema del fondo.
                        Event::Item(item) if this.locked.is_none() && this.mode().is_none() && hidden(&item) => {}
                        Event::Item(item) => {
                            if !this.fresh {
                                this.fresh = true;
                                this.items.clear();
                                // Resultados nuevos: entran rodando desde arriba.
                                if !this.quiet {
                                    this.sel = 0;
                                    this.wpos = -2.4;
                                    this.wvel = 0.;
                                }
                            }
                            this.items.push(item);
                        }
                        Event::Done => {
                            this.loading = false;
                            if !this.fresh {
                                this.items.clear();
                            }
                            if this.quiet {
                                // Recarga: la misma posición (o la última, si se borró esa).
                                this.quiet = false;
                                this.sel = this.sel.min(this.items.len().saturating_sub(1));
                                this.wpos = this.sel as f32;
                                this.wvel = 0.;
                            } else if !this.fresh {
                                this.sel = 0;
                            }
                        }
                    }
                    cx.notify();
                    true
                });
                // Consulta vieja o ventana cerrada: soltar el canal corta el hilo.
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Recarga conservando la selección (tras fijar o borrar).
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.search(cx);
        self.quiet = true;
    }

    /// Menú de apagado: sin buscador (pocas opciones; escribir no hace nada).
    fn no_search(&self) -> bool {
        self.locked.as_deref() == Some("menus:power")
    }

    fn move_sel(&mut self, by: i64, cx: &mut Context<Self>) {
        let n = self.items.len() as i64;
        if n == 0 {
            return;
        }
        // Da la vuelta (selection_wrap de Walker).
        let old = self.sel;
        self.sel = (self.sel as i64 + by).rem_euclid(n) as usize;
        // Rueda (circular): wpos sigue al índice; al dar la vuelta se desplaza n posiciones,
        // que en una rueda circular es la misma imagen, así gira sin rebobinar.
        {
            let jump = self.sel as f32 - old as f32 - by as f32;
            self.wpos += jump;
        }
        self.pulse = Instant::now();
        cx.notify();
    }

    fn edit(&mut self, cx: &mut Context<Self>) {
        self.caret = true;
        self.search(cx);
        cx.notify();
    }

    /// Ejecuta `bind` sobre el resultado seleccionado.
    fn run(&mut self, bind: Bind, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(self.sel).cloned() else { return };
        // Acciones que se resuelven aquí: elegir proveedor y abrir un submenú.
        if item.provider == "providerlist" {
            self.locked = Some(item.identifier.clone());
            self.query.clear();
            return self.edit(cx);
        }
        if bind.action == "menus:open" {
            // identifier = "menus:<submenú>:<menú>:…"
            if let Some(sub) = item.identifier.split(':').nth(1) {
                self.locked = Some(format!("menus:{sub}"));
                self.query.clear();
                return self.edit(cx);
            }
        }
        let (_, text, _) = self.request();
        // Apagado, reinicio, suspensión, salir: primero su animación (power.rs; solo en la
        // rueda: desde la búsqueda de la gota se ejecutan sin más).
        if bind.after == After::Close && wheel_mode(self.home.as_deref()) {
            if let Some(kind) = power::Fx::detect(&item) {
                if self.fx.is_none() {
                    self.fx = Some(power::FxState {
                        kind,
                        start: Instant::now(),
                        item,
                        action: bind.action.to_string(),
                        query: text,
                        activated: None,
                        wake: None,
                        dry: false,
                    });
                    cx.notify();
                }
                return;
            }
        }
        let action = bind.action.clone();
        let after = bind.after;
        if after == After::Close {
            self.launched = true;
            self.close(cx);
        }
        // Clipboard: tras copiar, pegarlo directamente en la ventana de antes.
        let paste = item.provider == "clipboard" && action == "copy";
        let image = item.preview_type == "file";
        let task = cx.background_executor().spawn(async move {
            if let Err(e) = elephant::activate(&item, &action, &text) {
                log::warn!("elephant: activar {}: {e}", item.identifier);
            } else if paste {
                paste_into_active(image);
            }
        });
        if after == After::Reload {
            cx.spawn(async move |this, cx| {
                task.await;
                let _ = this.update(cx, |this, cx| this.reload(cx));
            })
            .detach();
        } else {
            task.detach();
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        // Durante una animación de apagado solo Esc (antes de ejecutarla) la para.
        if self.fx.is_some() {
            return;
        }
        if self.closing.is_none() {
            self.closing = Some(Instant::now());
            cx.notify();
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let name = key_name(ev);
        if let Some(fx) = &self.fx {
            // Arrepentirse: Esc antes de que se ejecute la acción.
            if name == "escape" && fx.activated.is_none() {
                self.fx = None;
                cx.notify();
            }
            return;
        }
        // Atajos del resultado seleccionado.
        if let Some(item) = self.items.get(self.sel) {
            if let Some(bind) = item_binds(item).into_iter().find(|b| b.key == name.as_str()) {
                return self.run(bind, cx);
            }
        }
        let ctrl = ev.keystroke.modifiers.control;
        let typing = !self.no_search();
        match name.as_str() {
            "escape" => self.close(cx),
            "down" | "tab" | "ctrl-j" | "ctrl-n" => self.move_sel(1, cx),
            "up" | "shift-tab" | "ctrl-k" | "ctrl-p" => self.move_sel(-1, cx),
            "pagedown" => self.move_sel(PAGE as i64, cx),
            "pageup" => self.move_sel(-(PAGE as i64), cx),
            "backspace" | "ctrl-backspace" | "ctrl-w" | "ctrl-u" | "ctrl-v" if !typing => {}
            "backspace" => {
                // Vacío con proveedor elegido en la lista: volver a la búsqueda normal.
                if self.query.is_empty() {
                    if self.locked.is_some() && !self.opened_locked() {
                        self.locked = None;
                        self.edit(cx);
                    }
                    return;
                }
                self.query.pop();
                self.edit(cx);
            }
            "ctrl-backspace" | "ctrl-w" => {
                let t = self.query.trim_end();
                let cut = t.rfind([' ', '/', '-', '.']).map_or(0, |i| i + 1);
                self.query.truncate(cut);
                self.edit(cx);
            }
            "ctrl-u" => {
                self.query.clear();
                self.edit(cx);
            }
            "ctrl-v" => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.query.push_str(t.lines().next().unwrap_or(""));
                    self.edit(cx);
                }
            }
            _ if !ctrl && typing => {
                if let Some(ch) = &ev.keystroke.key_char {
                    if !ch.chars().any(char::is_control) {
                        self.query.push_str(ch);
                        self.edit(cx);
                    }
                }
            }
            _ => {}
        }
    }

    fn opened_locked(&self) -> bool {
        self.home.is_some() && self.home == self.locked
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let steps = match ev.delta {
            ScrollDelta::Lines(p) => -p.y.signum() as i64,
            ScrollDelta::Pixels(p) => {
                self.scroll -= f32::from(p.y);
                let n = (self.scroll / SCROLL_STEP).trunc();
                self.scroll -= n * SCROLL_STEP;
                n as i64
            }
        };
        if steps != 0 {
            self.move_sel(steps, cx);
        }
    }
}

fn keycap(label: String, t: &Theme) -> impl IntoElement {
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
        .child(label)
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if wheel_mode(self.home.as_deref()) {
            self.render_wheel(window, cx)
        } else {
            self.render_drop(window, cx)
        }
    }
}

/// El menú de apagado va en la rueda; el resto, en la gota.
fn wheel_mode(mode: Option<&str>) -> bool {
    mode == Some("menus:power")
}

/// Al terminar de cerrarse: quita la ventana y, si sigue siendo la abierta, lo olvida
/// (al cambiar de gota a rueda, la vieja se cierra mientras la nueva ya está abierta).
fn forget(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    cx.defer(move |cx| {
        if cx.try_global::<Open>().and_then(|o| o.0.as_ref()).is_some_and(|(h, _)| h.window_id() == id) {
            cx.set_global(Open(None));
        }
    });
    window.on_next_frame(|window, _| window.remove_window());
}

/// Abre el launcher en `mode` (None = búsqueda normal). Si ya está abierto en ese modo lo
/// cierra; si está en otro, cambia de modo.
pub fn toggle(mode: Option<String>, cx: &mut App) {
    if let Some((h, open_mode)) = cx.try_global::<Open>().and_then(|o| o.0.clone()) {
        // Entre la gota y la rueda no se cambia en el sitio: se cierra una y se abre la otra.
        if wheel_mode(open_mode.as_deref()) != wheel_mode(mode.as_deref()) {
            let _ = h.update(cx, |l, _, cx| l.close(cx));
            cx.set_global(Open(None));
            return toggle(mode, cx);
        }
        let same = open_mode == mode;
        let m = mode.clone();
        let ok = h
            .update(cx, |l, _, cx| {
                if same {
                    l.close(cx);
                } else {
                    l.locked = m.clone();
                    l.home = m.clone();
                    l.query.clear();
                    l.edit(cx);
                }
            })
            .is_ok();
        if ok {
            if !same {
                cx.set_global(Open(Some((h, mode))));
            }
            return;
        }
    }
    open(mode, true, cx);
}

/// Prueba sin tocar el teclado (`gpui-shell launcher-peek [modo]`): abre la vista sin
/// tomar el teclado y la cierra sola a los 2,5 s.
pub fn peek(mode: Option<String>, cx: &mut App) {
    if cx.try_global::<Open>().and_then(|o| o.0.clone()).is_some() {
        return;
    }
    open(mode, false, cx);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(2500)).await;
        cx.update(|cx| {
            if let Some((h, _)) = cx.try_global::<Open>().and_then(|o| o.0.clone()) {
                let _ = h.update(cx, |l, _, cx| l.close(cx));
            }
        });
    })
    .detach();
}

fn open(mode: Option<String>, keyboard: bool, cx: &mut App) {
    crate::popup::close_all(cx);
    let locked = mode.clone();
    // La rueda, sin blur (su capa no casa con la regla de Hyprland); la gota, con blur
    // como la barra y sus paneles.
    let namespace = if wheel_mode(mode.as_deref()) { "gpui-shell-wheel" } else { "gpui-shell-launcher" };
    let task = cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(0.), px(0.)),
            })),
            app_id: Some("gpui-shell".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: namespace.to_string(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT,
                exclusive_zone: None,
                keyboard_interactivity: if keyboard {
                    KeyboardInteractivity::Exclusive
                } else {
                    KeyboardInteractivity::None
                },
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| Launcher::new(locked, window, cx)),
    );
    cx.spawn(async move |cx| {
        if let Ok(h) = task.await {
            cx.update(|cx| cx.set_global(Open(Some((h, mode)))));
        }
    })
    .detach();
}

/// Ensayo de una animación de apagado (`gpui-shell launcher-fx <sleep|exit|reboot|off>`):
/// abre el menú de apagado, selecciona la entrada y reproduce su animación sin ejecutarla.
pub fn preview_fx(name: &str, cx: &mut App) {
    let Some(kind) = power::Fx::parse(name) else { return };
    if cx.try_global::<Open>().and_then(|o| o.0.clone()).is_none() {
        toggle(Some("menus:power".into()), cx);
    }
    cx.spawn(async move |cx| {
        // Que la rueda termine de abrirse y lleguen los resultados.
        cx.background_executor().timer(Duration::from_millis(900)).await;
        cx.update(|cx| {
            let Some((h, _)) = cx.try_global::<Open>().and_then(|o| o.0.clone()) else { return };
            let _ = h.update(cx, |l, _, cx| {
                let Some(i) = l.items.iter().position(|it| power::Fx::detect(it) == Some(kind)) else { return };
                l.sel = i;
                l.wpos = i as f32;
                l.fx = Some(power::FxState {
                    kind,
                    start: Instant::now(),
                    item: l.items[i].clone(),
                    action: String::new(),
                    query: String::new(),
                    activated: None,
                    wake: None,
                    dry: true,
                });
                cx.notify();
            });
        });
    })
    .detach();
}
