//! Captura de pantalla (`gpui-shell screenshot`, Mod+Shift+S).
//!
//! Congela la pantalla enfocada (grim) y la muestra a pantalla completa, oscurecida. Se
//! elige qué capturar y, sin moverlo de sitio, se dibuja encima, a mano o con formas:
//!
//!   1 / 2 / 3 (o el menú)   zona (por defecto), pantalla entera o ventana
//!   P L A R O               lápiz, línea, flecha, rectángulo, elipse
//!   Shift al dibujar        ángulos de 45°, cuadrado o círculo
//!   Ctrl+Enter / Capture    copia la imagen editada al portapapeles
//!   Ctrl+S                  además la guarda en Pictures/Screenshots
//!   Ctrl+Z / Ctrl+Shift+Z   deshacer / rehacer un trazo
//!   Esc / clic derecho      volver a elegir; otra vez, cerrar
//!
//! Lo que se ve y lo que se copia salen de los mismos puntos: en pantalla los traza la GPU
//! y al capturar se dibujan sobre los píxeles originales (`compose`).

use crate::{bar::FONT, theme::Theme};
use gpui::{
    App, Bounds, Context, CursorStyle, Entity, FocusHandle, FontWeight, Global, Hsla, IntoElement, KeyDownEvent,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Render, RenderImage,
    Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, canvas, div, fill,
    layer_shell::*, point, prelude::*, px, size,
};
use image::RgbaImage;
use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    time::Instant,
};

const DIM: f32 = 0.5;
const FADE_MS: f32 = 140.;
/// Más corto que esto es un clic, no una zona.
const MIN_SIDE: f32 = 4.;
const COLORS: [u32; 6] = [0xff3b30, 0xffcc00, 0x34c759, 0x0a84ff, 0xffffff, 0x000000];
const WIDTHS: [f32; 3] = [3., 6., 12.];
const BAR_H: f32 = 44.;
const BAR_GAP: f32 = 10.;
/// Ancho reservado para centrar la barra de herramientas sin que se salga.
const BAR_SPAN: f32 = 760.;

type Rect = Bounds<Pixels>;

// ---------------------------------------------------------------- Captura

struct Grab {
    pixels: Arc<RgbaImage>,
    image: Arc<RenderImage>,
    /// Ventanas visibles, de arriba abajo, en coordenadas de la pantalla.
    windows: Vec<Rect>,
}

fn json(args: &[&str]) -> Option<serde_json::Value> {
    serde_json::from_str(&crate::source::output("hyprctl", args)?).ok()
}

/// Imagen PPM (P6, 8 bits), lo que grim escribe más rápido.
fn parse_ppm(data: &[u8]) -> Option<RgbaImage> {
    let mut at = 0;
    let mut token = || {
        while data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while !data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        std::str::from_utf8(&data[start..at]).ok()
    };
    if token()? != "P6" {
        return None;
    }
    let (w, h): (u32, u32) = (token()?.parse().ok()?, token()?.parse().ok()?);
    if token()? != "255" {
        return None;
    }
    let body = &data[at + 1..];
    if body.len() < w as usize * h as usize * 3 {
        return None;
    }
    let rgba = body.chunks_exact(3).take(w as usize * h as usize).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    RgbaImage::from_raw(w, h, rgba)
}

/// Ventanas visibles en `monitor`: las del espacio especial y las flotantes, antes.
fn windows_on(monitor: &serde_json::Value) -> Vec<Rect> {
    let Some(serde_json::Value::Array(clients)) = json(&["clients", "-j"]) else { return Vec::new() };
    let special = monitor["specialWorkspace"]["id"].as_i64().filter(|id| *id != 0);
    let active = monitor["activeWorkspace"]["id"].as_i64();
    let (mx, my) = (monitor["x"].as_f64().unwrap_or(0.), monitor["y"].as_f64().unwrap_or(0.));
    let mut out: Vec<_> = clients
        .iter()
        .filter_map(|c| {
            let ws = c["workspace"]["id"].as_i64();
            let on_special = special.is_some() && ws == special;
            let pinned = c["pinned"].as_bool() == Some(true);
            let here = c["monitor"] == monitor["id"] && (on_special || pinned || ws == active);
            if !here || c["hidden"].as_bool() == Some(true) || c["mapped"].as_bool() == Some(false) {
                return None;
            }
            let n = |k: &str, i: usize| c[k][i].as_f64();
            let rect = Bounds::new(
                point(px((n("at", 0)? - mx) as f32), px((n("at", 1)? - my) as f32)),
                size(px(n("size", 0)? as f32), px(n("size", 1)? as f32)),
            );
            let tiled = c["floating"].as_bool() != Some(true);
            Some(((!on_special, !pinned, tiled, c["focusHistoryID"].as_i64()), rect))
        })
        .collect();
    out.sort_by_key(|(order, _)| *order);
    out.into_iter().map(|(_, r)| r).collect()
}

/// La pantalla enfocada, tal como está ahora (bloquea: llamar fuera del hilo de la interfaz).
fn grab() -> Result<Grab, String> {
    let monitor = json(&["monitors", "-j"])
        .and_then(|v| v.as_array()?.iter().find(|m| m["focused"].as_bool() == Some(true)).cloned());
    let mut cmd = Command::new("grim");
    cmd.args(["-t", "ppm"]);
    if let Some(name) = monitor.as_ref().and_then(|m| m["name"].as_str()) {
        cmd.args(["-o", name]);
    }
    let out = cmd.arg("-").output().map_err(|e| format!("grim: {e}"))?;
    if !out.status.success() {
        return Err(format!("grim: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let pixels = parse_ppm(&out.stdout).ok_or("grim: unexpected image")?;
    // gpui quiere BGRA.
    let mut bgra = pixels.clone();
    for p in bgra.pixels_mut() {
        p.0.swap(0, 2);
    }
    Ok(Grab {
        pixels: Arc::new(pixels),
        image: Arc::new(RenderImage::new(vec![image::Frame::new(bgra)])),
        windows: monitor.as_ref().map(windows_on).unwrap_or_default(),
    })
}

// ---------------------------------------------------------------- Trazos

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Pen,
    Line,
    Arrow,
    Rect,
    Ellipse,
}

/// Herramientas con su icono y su tecla.
const TOOLS: [(Tool, &str, &str); 5] = [
    (Tool::Pen, "\u{F03EB}", "p"),
    (Tool::Line, "\u{F0374}", "l"),
    (Tool::Arrow, "\u{F005C}", "a"),
    (Tool::Rect, "\u{F0763}", "r"),
    (Tool::Ellipse, "\u{F0766}", "o"),
];

/// Final de una forma con Shift: a 45° (línea, flecha) o con los lados iguales.
fn constrain(tool: Tool, (ax, ay): (f32, f32), (bx, by): (f32, f32)) -> (f32, f32) {
    let (dx, dy) = (bx - ax, by - ay);
    match tool {
        Tool::Pen => (bx, by),
        Tool::Line | Tool::Arrow => {
            let step = std::f32::consts::FRAC_PI_4;
            let (sin, cos) = ((dy.atan2(dx) / step).round() * step).sin_cos();
            // La proyección: el extremo queda junto al ratón.
            let len = dx * cos + dy * sin;
            (ax + len * cos, ay + len * sin)
        }
        Tool::Rect | Tool::Ellipse => {
            let side = dx.abs().max(dy.abs());
            (ax + side.copysign(dx), ay + side.copysign(dy))
        }
    }
}

#[derive(Clone)]
struct Stroke {
    tool: Tool,
    /// Lápiz: todo el recorrido. Formas: principio y fin.
    points: Vec<(f32, f32)>,
    color: u32,
    width: f32,
}

impl Stroke {
    /// Los puntos del ratón, redondeando las esquinas (Chaikin, conserva los extremos).
    fn smooth(&self) -> Vec<(f32, f32)> {
        let mut pts = self.points.clone();
        for _ in 0..2 {
            if pts.len() < 3 {
                break;
            }
            let mut next = vec![pts[0]];
            for w in pts.windows(2) {
                let ((ax, ay), (bx, by)) = (w[0], w[1]);
                next.push((ax * 0.75 + bx * 0.25, ay * 0.75 + by * 0.25));
                next.push((ax * 0.25 + bx * 0.75, ay * 0.25 + by * 0.75));
            }
            next.push(pts[pts.len() - 1]);
            pts = next;
        }
        pts
    }

    /// Las líneas que hay que trazar (lo mismo en pantalla que al copiar).
    fn lines(&self) -> Vec<Vec<(f32, f32)>> {
        let (a, b) = (self.points[0], self.points[self.points.len() - 1]);
        match self.tool {
            Tool::Pen => vec![self.smooth()],
            Tool::Line => vec![vec![a, b]],
            Tool::Arrow => {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy);
                let head = (self.width * 3.5).max(14.).min(len * 0.6);
                let back = dy.atan2(dx) + std::f32::consts::PI;
                let barb = |turn: f32| (b.0 + head * (back + turn).cos(), b.1 + head * (back + turn).sin());
                vec![vec![a, b], vec![barb(0.55), b, barb(-0.55)]]
            }
            Tool::Rect => vec![vec![a, (b.0, a.1), b, (a.0, b.1), a]],
            Tool::Ellipse => {
                const N: usize = 96;
                let (cx, cy) = ((a.0 + b.0) / 2., (a.1 + b.1) / 2.);
                let (rx, ry) = ((b.0 - a.0) / 2., (b.1 - a.1) / 2.);
                let at = |i: usize| {
                    let (sin, cos) = ((i % N) as f32 / N as f32 * std::f32::consts::TAU).sin_cos();
                    (cx + rx * cos, cy + ry * sin)
                };
                vec![(0..=N).map(at).collect()]
            }
        }
    }

    /// Una forma sin tamaño (un clic) no se ve: no cuenta.
    fn is_empty(&self) -> bool {
        let (a, b) = (self.points[0], self.points[self.points.len() - 1]);
        self.tool != Tool::Pen && (b.0 - a.0).hypot(b.1 - a.1) < MIN_SIDE
    }

    fn paint(&self, window: &mut Window) {
        let color: Hsla = gpui::rgb(self.color).into();
        let lines = self.lines();
        let dot = |(x, y): (f32, f32)| {
            let r = self.width / 2.;
            let b = Bounds::new(point(px(x - r), px(y - r)), size(px(self.width), px(self.width)));
            fill(b, color).corner_radii(px(r))
        };
        let mut path = PathBuilder::stroke(px(self.width));
        path.style = gpui::PathStyle::Stroke(gpui::StrokeOptions {
            line_width: self.width,
            line_cap: gpui::LineCap::Round,
            line_join: gpui::LineJoin::Round,
            ..Default::default()
        });
        for line in &lines {
            for (i, (x, y)) in line.iter().enumerate() {
                let p = point(px(*x), px(*y));
                if i == 0 { path.move_to(p) } else { path.line_to(p) }
            }
        }
        match path.build() {
            Ok(path) if self.points.len() > 1 => window.paint_path(path, color),
            // Un clic sin mover: un punto.
            _ => window.paint_quad(dot(self.points[0])),
        }
    }

    /// Dibuja sobre `img`, que empieza en el píxel `origin` de la pantalla; `k`: píxeles
    /// por unidad lógica.
    fn rasterize(&self, img: &mut RgbaImage, origin: (f32, f32), k: f32) {
        let to_img = |line: Vec<(f32, f32)>| -> Vec<_> { line.iter().map(|(x, y)| (x * k - origin.0, y * k - origin.1)).collect() };
        let lines: Vec<Vec<(f32, f32)>> = self.lines().into_iter().map(to_img).collect();
        let r = self.width * k / 2.;
        let (w, h) = (img.width() as usize, img.height() as usize);
        // Cobertura del trazo entero antes de mezclar: donde se cruza no se suma dos veces.
        let mut cover = vec![0f32; w * h];
        let ends = lines.iter().flat_map(|l| {
            l.windows(2).map(|s| (s[0], s[1])).chain((l.len() == 1).then(|| (l[0], l[0])))
        });
        for ((ax, ay), (bx, by)) in ends {
            let lo = |a: f32, b: f32| (a.min(b) - r - 1.).floor().max(0.) as usize;
            let hi = |a: f32, b: f32, max: usize| ((a.max(b) + r + 1.).ceil().max(0.) as usize).min(max);
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            for y in lo(ay, by)..hi(ay, by, h) {
                for x in lo(ax, bx)..hi(ax, bx, w) {
                    let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                    let t = if len2 > 0. { (((cx - ax) * dx + (cy - ay) * dy) / len2).clamp(0., 1.) } else { 0. };
                    let d = (cx - ax - t * dx).hypot(cy - ay - t * dy);
                    let c = &mut cover[y * w + x];
                    *c = c.max((r + 0.5 - d).clamp(0., 1.));
                }
            }
        }
        let [_, red, green, blue] = self.color.to_be_bytes();
        for (p, c) in img.pixels_mut().zip(cover).filter(|(_, c)| *c > 0.) {
            for (v, ink) in p.0.iter_mut().zip([red, green, blue]) {
                *v = (*v as f32 + (ink as f32 - *v as f32) * c).round() as u8;
            }
        }
    }
}

/// `area` (unidades lógicas) en píxeles de la imagen: x, y, ancho, alto.
fn to_pixels(area: Rect, k: f32, (w, h): (u32, u32)) -> (u32, u32, u32, u32) {
    let at = |v: Pixels, max: u32| (f32::from(v) * k).round().clamp(0., max as f32) as u32;
    let (x0, y0) = (at(area.left(), w - 1), at(area.top(), h - 1));
    let (x1, y1) = (at(area.right(), w).max(x0 + 1), at(area.bottom(), h).max(y0 + 1));
    (x0, y0, x1 - x0, y1 - y0)
}

/// La zona elegida de la captura con los trazos encima, a resolución original.
fn compose(pixels: &RgbaImage, area: Rect, k: f32, strokes: &[Stroke]) -> RgbaImage {
    let (x, y, w, h) = to_pixels(area, k, pixels.dimensions());
    let mut out = image::imageops::crop_imm(pixels, x, y, w, h).to_image();
    for s in strokes {
        s.rasterize(&mut out, (x as f32, y as f32), k);
    }
    out
}

// ---------------------------------------------------------------- Salida

fn copy(png: &[u8]) -> Result<(), String> {
    // wl-copy se queda en segundo plano sirviendo la imagen hasta que se copie otra cosa.
    let mut child = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("wl-copy: {e}"))?;
    let sent = child.stdin.take().map(|mut i| i.write_all(png));
    let status = child.wait().map_err(|e| format!("wl-copy: {e}"))?;
    match sent {
        Some(Ok(())) if status.success() => Ok(()),
        _ => Err("wl-copy failed".into()),
    }
}

fn save(png: &[u8]) -> Result<PathBuf, String> {
    let pictures = crate::source::output("xdg-user-dir", &["PICTURES"])
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Pictures"));
    let dir = pictures.join("Screenshots");
    let stamp = crate::source::output("date", &["+%Y-%m-%d_%H-%M-%S"]).ok_or("date failed")?;
    let file = dir.join(format!("{}.png", stamp.trim()));
    std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&file, png))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

fn notify(title: &str, body: &str, ok: bool) {
    let _ = Command::new("notify-send")
        .args(["-a", "Screenshot", "-u", if ok { "low" } else { "critical" }, title, body])
        .status();
}

fn deliver(img: RgbaImage, keep: bool) {
    let mut png = Vec::new();
    let encoded = img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).map_err(|e| e.to_string());
    let done = encoded.and_then(|_| {
        // Guardar primero: si falla el portapapeles, la imagen no se pierde.
        let file = if keep { Some(save(&png)?) } else { None };
        copy(&png)?;
        Ok(file)
    });
    match done {
        Ok(Some(file)) => notify("Screenshot copied and saved", &file.to_string_lossy(), true),
        Ok(None) => notify("Screenshot copied", &format!("{} × {}", img.width(), img.height()), true),
        Err(e) => notify("Screenshot failed", &e, false),
    }
}

// ---------------------------------------------------------------- Interfaz

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Region,
    Screen,
    Window,
}

struct Shot {
    grab: Grab,
    focus: FocusHandle,
    opened: Instant,
    mode: Mode,
    mouse: Point<Pixels>,
    /// Esquina donde empezó la zona que se está arrastrando.
    from: Option<Point<Pixels>>,
    /// Zona elegida: a partir de aquí se dibuja.
    area: Option<Rect>,
    strokes: Vec<Stroke>,
    undone: Vec<Stroke>,
    drawing: bool,
    tool: Tool,
    color: usize,
    width: usize,
}

#[derive(Default)]
struct Open {
    handle: Option<WindowHandle<Shot>>,
    /// Capturando: la ventana aún no existe.
    pending: bool,
}
impl Global for Open {}

impl Shot {
    fn select(&mut self, mode: Mode, window: &Window, cx: &mut Context<Self>) {
        self.mode = mode;
        self.from = None;
        if mode == Mode::Screen {
            self.edit(Bounds::new(point(px(0.), px(0.)), window.viewport_size()));
        }
        cx.notify();
    }

    fn edit(&mut self, area: Rect) {
        self.area = Some(area);
        self.from = None;
        self.strokes.clear();
        self.undone.clear();
        self.drawing = false;
    }

    /// Esc: de dibujar a elegir, y de elegir a cerrar.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.area.take().is_none() && self.from.take().is_none() {
            window.remove_window();
            return;
        }
        self.strokes.clear();
        self.undone.clear();
        self.drawing = false;
        if self.mode == Mode::Screen {
            self.mode = Mode::Region;
        }
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        self.drawing = false;
        self.undone.extend(self.strokes.pop());
        cx.notify();
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        self.strokes.extend(self.undone.pop());
        cx.notify();
    }

    /// Píxeles de la captura por unidad lógica.
    fn ratio(&self, window: &Window) -> f32 {
        self.grab.pixels.width() as f32 / f32::from(window.viewport_size().width).max(1.)
    }

    fn capture(&mut self, keep: bool, window: &mut Window) {
        let Some(area) = self.area else { return };
        let (pixels, k, strokes) = (self.grab.pixels.clone(), self.ratio(window), std::mem::take(&mut self.strokes));
        std::thread::spawn(move || deliver(compose(&pixels, area, k, &strokes), keep));
        window.remove_window();
    }

    /// Lo que se ve sin oscurecer: la zona elegida, la que se arrastra o la ventana de debajo.
    fn target(&self) -> Option<Rect> {
        if self.area.is_some() {
            return self.area;
        }
        match self.mode {
            Mode::Region => self.from.map(|a| {
                let b = self.mouse;
                Bounds::from_corners(point(a.x.min(b.x), a.y.min(b.y)), point(a.x.max(b.x), a.y.max(b.y)))
            }),
            Mode::Window => self.grab.windows.iter().find(|w| w.contains(&self.mouse)).copied(),
            Mode::Screen => None,
        }
    }

    fn on_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.mouse = ev.position;
        let screen = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
        if let Some(area) = self.area {
            if area.contains(&ev.position) {
                self.undone.clear();
                self.drawing = true;
                let start = (ev.position.x.into(), ev.position.y.into());
                self.strokes.push(Stroke {
                    tool: self.tool,
                    points: if self.tool == Tool::Pen { vec![start] } else { vec![start, start] },
                    color: COLORS[self.color],
                    width: WIDTHS[self.width],
                });
            }
        } else if self.mode == Mode::Window {
            if let Some(w) = self.target() {
                self.edit(w.intersect(&screen));
            }
        } else {
            self.from = Some(ev.position);
        }
        cx.notify();
    }

    /// Lleva el trazo en curso hasta el ratón.
    fn extend(&mut self, shift: bool, cx: &mut Context<Self>) {
        let to = (f32::from(self.mouse.x), f32::from(self.mouse.y));
        let Some(s) = self.strokes.last_mut() else { return };
        if s.tool != Tool::Pen {
            s.points[1] = if shift { constrain(s.tool, s.points[0], to) } else { to };
        } else if s.points.last().is_some_and(|(a, b)| (to.0 - a).hypot(to.1 - b) >= 1.) {
            s.points.push(to);
        } else {
            return;
        }
        cx.notify();
    }

    fn on_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.mouse = ev.position;
        if self.drawing {
            self.extend(ev.modifiers.shift, cx);
        } else if self.area.is_none() && (self.from.is_some() || self.mode == Mode::Window) {
            cx.notify();
        }
    }

    fn on_up(&mut self, ev: &MouseUpEvent, cx: &mut Context<Self>) {
        self.mouse = ev.position;
        if std::mem::take(&mut self.drawing) && self.strokes.last().is_some_and(Stroke::is_empty) {
            self.strokes.pop();
        }
        if self.from.is_some() {
            let zone = self.target().filter(|r| f32::from(r.size.width.min(r.size.height)) >= MIN_SIDE);
            match zone {
                Some(r) => self.edit(r),
                None => self.from = None,
            }
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (ev.keystroke.key.as_str(), &ev.keystroke.modifiers);
        match key {
            "escape" => self.back(window, cx),
            "enter" | "c" if m.control => self.capture(false, window),
            "s" if m.control => self.capture(true, window),
            "z" if m.control && m.shift => self.redo(cx),
            "z" if m.control => self.undo(cx),
            "1" if self.area.is_none() => self.select(Mode::Region, window, cx),
            "2" if self.area.is_none() => self.select(Mode::Screen, window, cx),
            "3" if self.area.is_none() => self.select(Mode::Window, window, cx),
            _ if self.area.is_some() && !m.control => {
                if let Some((tool, ..)) = TOOLS.iter().find(|(_, _, k)| *k == key) {
                    self.tool = *tool;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ Barras

    /// Marco de las barras flotantes: los clics no llegan a la captura.
    fn toolbar(&self, x: f32, y: f32, t: &Theme) -> (gpui::Div, gpui::Div) {
        let slot = div().absolute().left(px(x)).top(px(y)).w(px(BAR_SPAN)).flex().justify_center();
        let bar = div()
            .h(px(BAR_H))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(12.))
            .bg(Hsla { a: 0.96, ..t.bg })
            .border_1()
            .border_color(t.border())
            .shadow_lg()
            .occlude()
            .cursor(CursorStyle::Arrow)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        (slot, bar)
    }

    fn button(&self, id: &'static str, active: bool, t: &Theme) -> gpui::Stateful<gpui::Div> {
        let hover = Hsla { a: 0.10, ..t.fg };
        div()
            .id(id)
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(px(8.))
            .cursor(CursorStyle::PointingHand)
            .when(active, |d| d.bg(t.accent).text_color(t.bg))
            .when(!active, |d| d.hover(move |s| s.bg(hover)))
    }

    fn mode_bar(&self, vw: f32, vh: f32, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (slot, bar) = self.toolbar((vw - BAR_SPAN) / 2., vh - BAR_H - 40., t);
        let modes = [
            ("m-region", Mode::Region, "\u{F0489}", "Region", "1"),
            ("m-screen", Mode::Screen, "\u{F0379}", "Screen", "2"),
            ("m-window", Mode::Window, "\u{F05AF}", "Window", "3"),
        ];
        slot.child(bar.children(modes.map(|(id, mode, icon, name, key)| {
            let active = self.mode == mode;
            self.button(id, active, t)
                .child(div().text_size(px(15.)).child(icon))
                .child(name)
                .child(div().text_size(px(10.)).opacity(0.6).child(key))
                .on_click(cx.listener(move |this, _, window, cx| this.select(mode, window, cx)))
        })))
    }

    fn edit_bar(&self, area: Rect, vw: f32, vh: f32, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (top, bottom) = (f32::from(area.top()), f32::from(area.bottom()));
        // Debajo de la zona; si no cabe, encima; si tampoco, dentro.
        let y = if bottom + BAR_GAP + BAR_H <= vh - 4. {
            bottom + BAR_GAP
        } else if top - BAR_GAP - BAR_H >= 4. {
            top - BAR_GAP - BAR_H
        } else {
            bottom - BAR_GAP * 2. - BAR_H
        };
        let x = (f32::from(area.center().x) - BAR_SPAN / 2.).clamp(0., (vw - BAR_SPAN).max(0.));
        let (slot, bar) = self.toolbar(x, y, t);
        let line = || div().w(px(1.)).h(px(20.)).mx(px(4.)).bg(Hsla { a: 0.15, ..t.fg });
        let ring = |on: bool| if on { t.accent } else { gpui::transparent_black() };
        let cell = |id: (&'static str, usize), on: bool| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(ring(on))
                .cursor(CursorStyle::PointingHand)
        };
        let tools = TOOLS.iter().enumerate().map(|(i, (tool, icon, _))| {
            let on = self.tool == *tool;
            cell(("tool", i), on)
                .text_size(px(16.))
                .when(on, |d| d.text_color(t.accent))
                .child(*icon)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tool = *tool;
                    cx.notify();
                }))
        });
        let tools: Vec<_> = tools.collect();
        let colors = COLORS.iter().enumerate().map(|(i, c)| {
            cell(("color", i), self.color == i)
                .child(div().size(px(18.)).rounded_full().bg(gpui::rgb(*c)).border_1().border_color(Hsla { a: 0.25, ..t.fg }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.color = i;
                    cx.notify();
                }))
        });
        let colors: Vec<_> = colors.collect();
        let widths = WIDTHS.iter().enumerate().map(|(i, w)| {
            cell(("width", i), self.width == i)
                .child(div().size(px(w + 2.)).rounded_full().bg(t.fg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.width = i;
                    cx.notify();
                }))
        });
        let widths: Vec<_> = widths.collect();
        let icon = |g: &'static str| div().text_size(px(15.)).child(g);
        slot.child(
            bar.children(tools)
                .child(line())
                .children(colors)
                .child(line())
                .children(widths)
                .child(line())
                .child(
                    self.button("undo", false, t)
                        .when(self.strokes.is_empty(), |d| d.opacity(0.35))
                        .child(icon("\u{F054C}"))
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                )
                .child(
                    self.button("back", false, t)
                        .child(icon("\u{F0156}"))
                        .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                )
                .child(
                    self.button("capture", true, t)
                        .font_weight(FontWeight::BOLD)
                        .child("Capture")
                        .child(div().text_size(px(10.)).opacity(0.7).child("Ctrl ↵"))
                        .on_click(cx.listener(|this, _, window, _| this.capture(false, window))),
                ),
        )
    }
}

/// Pinta la captura, el oscurecido alrededor de `hole` y los trazos; y escucha el ratón en
/// toda la ventana (un trazo sigue aunque pase por encima de una barra).
fn surface(this: Entity<Shot>, image: Arc<RenderImage>, hole: Option<Rect>, dim: f32, strokes: Vec<Stroke>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |all, _, window, _| {
            let _ = window.paint_image(all, all, Default::default(), image, 0, false);
            if let Some(hole) = hole {
                window.with_content_mask(Some(gpui::ContentMask { bounds: hole }), |window| {
                    strokes.iter().for_each(|s| s.paint(window));
                });
            }
            let hole = hole.unwrap_or(Bounds::new(all.origin, size(px(0.), px(0.))));
            let shade = Hsla { a: dim, ..gpui::black() };
            let band = |x0, y0, x1, y1| fill(Bounds::from_corners(point(x0, y0), point(x1, y1)), shade);
            let (l, r, t, b) = (hole.left(), hole.right(), hole.top(), hole.bottom());
            window.paint_layer(|window| {
                window.paint_quad(band(all.left(), all.top(), all.right(), t));
                window.paint_quad(band(all.left(), b, all.right(), all.bottom()));
                window.paint_quad(band(all.left(), t, l, b));
                window.paint_quad(band(r, t, all.right(), b));
            });
            let entity = this.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase.bubble() {
                    entity.update(cx, |s, cx| s.on_move(ev, cx));
                }
            });
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase.bubble() && ev.button == MouseButton::Left {
                    this.update(cx, |s, cx| s.on_up(ev, cx));
                }
            });
        },
    )
    .absolute()
    .size_full()
}

impl Render for Shot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>().clone();
        let vp = window.viewport_size();
        let (vw, vh) = (f32::from(vp.width), f32::from(vp.height));
        let shown = (self.opened.elapsed().as_secs_f32() * 1000. / FADE_MS).min(1.);
        if shown < 1. {
            window.request_animation_frame();
        }
        let target = self.target();
        let mut root = div()
            .id("screenshot")
            .size_full()
            .relative()
            .font_family(FONT)
            .text_size(px(13.))
            .text_color(t.fg)
            .cursor(CursorStyle::Crosshair)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.on_key(ev, window, cx)))
            // Pulsar o soltar Shift sin mover el ratón también cuenta.
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
                if this.drawing {
                    this.extend(ev.modifiers.shift, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| this.on_down(ev, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, window, cx| this.back(window, cx)))
            .child(surface(cx.entity(), self.grab.image.clone(), target, DIM * shown, self.strokes.clone()));

        if let Some(r) = target {
            let (_, _, w, h) = to_pixels(r, self.ratio(window), self.grab.pixels.dimensions());
            let edge = px(2.);
            root = root
                .child(
                    div()
                        .absolute()
                        .left(r.left() - edge)
                        .top(r.top() - edge)
                        .w(r.size.width + edge * 2.)
                        .h(r.size.height + edge * 2.)
                        .border_2()
                        .border_color(t.accent),
                )
                .child(
                    div()
                        .absolute()
                        .left(r.left().max(px(4.)))
                        .top(if r.top() > px(30.) { r.top() - px(28.) } else { r.top() + px(6.) })
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .bg(Hsla { a: 0.9, ..t.bg })
                        .text_size(px(11.))
                        // En pantalla entera taparía el dibujo sin aportar nada.
                        .when(self.area.is_some() && r.size == vp, |d| d.hidden())
                        .child(format!("{w} × {h}")),
                );
        }
        match self.area {
            Some(area) => root.child(self.edit_bar(area, vw, vh, &t, cx)),
            None if self.from.is_none() => root.child(self.mode_bar(vw, vh, &t, cx)),
            None => root,
        }
    }
}

/// Captura la pantalla y abre el editor; si ya está abierto, lo cierra.
pub fn toggle(cx: &mut App) {
    let open = cx.default_global::<Open>();
    if open.pending {
        return;
    }
    if let Some(h) = open.handle.take() {
        if h.update(cx, |_, window, _| window.remove_window()).is_ok() {
            return;
        }
    }
    cx.default_global::<Open>().pending = true;
    let task = cx.background_executor().spawn(async { grab() });
    cx.spawn(async move |cx| {
        let opened = match task.await {
            Ok(grab) => {
                let window = cx.update(|cx| {
                    // Después de capturar: un menú abierto sale en la imagen.
                    crate::popup::close_all(cx);
                    open_window(grab, cx)
                });
                window.await.map_err(|e| e.to_string())
            }
            Err(e) => Err(e),
        };
        let error = cx.update(|cx| {
            let open = cx.default_global::<Open>();
            open.pending = false;
            match opened {
                Ok(h) => {
                    open.handle = Some(h);
                    None
                }
                Err(e) => Some(e),
            }
        });
        if let Some(e) = error {
            std::thread::spawn(move || notify("Screenshot failed", &e, false));
        }
    })
    .detach();
}

fn open_window(grab: Grab, cx: &mut App) -> gpui::Task<gpui::Result<WindowHandle<Shot>>> {
    let task = cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: size(px(0.), px(0.)) })),
            app_id: Some("gpui-shell".to_string()),
            window_background: WindowBackgroundAppearance::Opaque,
            // Sin display_id: el compositor usa la pantalla enfocada, la que se capturó.
            kind: WindowKind::LayerShell(LayerShellOptions {
                // Sin blur ni animación de capa (gpui-shell.lua).
                namespace: "gpui-screenshot".to_string(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT,
                exclusive_zone: Some(px(-1.)),
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                Shot {
                    grab,
                    focus,
                    opened: Instant::now(),
                    mode: Mode::Region,
                    mouse: point(px(-1.), px(-1.)),
                    from: None,
                    area: None,
                    strokes: Vec::new(),
                    undone: Vec::new(),
                    drawing: false,
                    tool: Tool::Pen,
                    color: 0,
                    width: 1,
                }
            })
        },
    );
    cx.spawn(async move |_| Ok(task.await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ppm() {
        let img = parse_ppm(b"P6\n2 1\n255\n\x01\x02\x03\x0a\x20\x09").unwrap();
        assert_eq!(img.dimensions(), (2, 1));
        assert_eq!(img.get_pixel(1, 0).0, [10, 32, 9, 255]);
        assert!(parse_ppm(b"P6\n2 2\n255\n\x01").is_none());
        assert!(parse_ppm(b"").is_none());
    }

    /// Recorte y trazo en su sitio, también con la pantalla escalada (k = 2).
    #[test]
    fn compose_crops_and_draws() {
        let screen = RgbaImage::from_fn(200, 100, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        let area = Bounds::new(point(px(20.), px(10.)), size(px(50.), px(30.)));
        let line = Stroke { tool: Tool::Line, points: vec![(25., 20.), (60., 20.)], color: 0x0000ff, width: 4. };
        let out = compose(&screen, area, 2., &[line]);
        assert_eq!(out.dimensions(), (100, 60));
        assert_eq!(out.get_pixel(0, 0).0, [40, 20, 0, 255]);
        // y = 20 lógico -> 40 px de pantalla -> 20 px del recorte; grosor 8 px.
        assert_eq!(out.get_pixel(50, 20).0, [0, 0, 255, 255]);
        assert_eq!(out.get_pixel(50, 17).0, [0, 0, 255, 255]);
        assert_eq!(out.get_pixel(50, 26).0, [90, 46, 0, 255]);
    }

    #[test]
    fn shift_constrains() {
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01;
        assert!(near(constrain(Tool::Line, (10., 10.), (110., 18.)), (110., 10.)));
        assert!(near(constrain(Tool::Arrow, (0., 0.), (50., 48.)), (49., 49.)));
        assert!(near(constrain(Tool::Rect, (100., 100.), (40., 130.)), (40., 160.)));
        assert!(near(constrain(Tool::Ellipse, (0., 0.), (-20., -50.)), (-50., -50.)));
    }
}
