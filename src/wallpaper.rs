//! El fondo de pantalla (sustituye a awww): una capa `Background` por pantalla, dibujada
//! por la propia barra. Parado no gasta nada: solo pide fotogramas durante la transición.
//!
//!   gpui-shell wallpaper set <ruta>   pone ese fondo
//!   gpui-shell wallpaper random       pone uno al azar distinto del actual
//!
//! El fondo actual se recuerda en ~/.local/state/gpui-shell/wallpaper; lo leen también el
//! tema, el bloqueo y el greeter (`current`). De cada imagen se guarda en caché una copia
//! a tamaño de pantalla: decodificar un 5K en cada arranque tardaría demasiado. De los GIF
//! animados se muestra el primer fotograma.

use gpui::{
    App, Bounds, Context, DisplayId, Global, IntoElement, Pixels, Render, RenderImage, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, canvas, div,
    layer_shell::*, point, prelude::*, px, size,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

/// Fuera de "gpui-shell*" (sin blur). El splash espera a esta capa (splash.rs).
pub const NAMESPACE: &str = "gpui-wallpaper";
const GROW_MS: f32 = 1000.;
const EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];

type PxSize = (u32, u32);

// ---------------------------------------------------------------- Archivos

fn dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback))
}

fn state_file() -> PathBuf {
    dir("XDG_STATE_HOME", ".local/state").join("gpui-shell/wallpaper")
}

/// Fondos disponibles, por nombre.
pub fn list() -> Vec<PathBuf> {
    let walls = dir("XDG_CONFIG_HOME", ".config").join("hypr/walls");
    let mut out: Vec<PathBuf> = std::fs::read_dir(walls)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| p.extension().is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x))))
        .collect();
    out.sort();
    out
}

/// El fondo actual o, si aún no se eligió ninguno (o ya no existe), el primero.
pub fn current() -> Option<PathBuf> {
    std::fs::read_to_string(state_file())
        .ok()
        .map(|s| PathBuf::from(s.trim_end_matches('\n')))
        .filter(|p| p.is_file())
        .or_else(|| list().into_iter().next())
}

fn save(path: &Path) {
    let file = state_file();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&file, format!("{}\n", path.display())) {
        eprintln!("gpui-shell: no pude guardar {}: {e}", file.display());
    }
}

/// Copia de `src` que cubre w×h (recortada), en caché mientras el original no cambie.
/// `ext`: "png" sin pérdida (pantalla) o "jpg" (miniaturas).
pub fn fitted(src: &Path, (w, h): PxSize, ext: &str) -> Option<PathBuf> {
    let meta = std::fs::metadata(src).ok()?;
    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    // FNV-1a: estable entre versiones (el hash de la biblioteca estándar no lo garantiza).
    let key = format!("{}\0{}\0{mtime}", src.display(), meta.len());
    let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    let dir = dir("XDG_CACHE_HOME", ".cache").join("gpui-shell/walls");
    let out = dir.join(format!("{hash:016x}-{w}x{h}.{ext}"));
    if out.is_file() {
        return Some(out);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let img = image::open(src).map_err(|e| eprintln!("gpui-shell: {}: {e}", src.display())).ok()?;
    let img = img.resize_to_fill(w, h, image::imageops::FilterType::CatmullRom).to_rgb8();
    // Escribir aparte y renombrar: puede haber dos hilos o procesos con la misma.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let tmp = dir.join(format!(".{}-{}.{ext}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    if let Err(e) = img.save(&tmp).map_err(|e| e.to_string()).and_then(|_| std::fs::rename(&tmp, &out).map_err(|e| e.to_string())) {
        eprintln!("gpui-shell: {}: {e}", out.display());
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(out)
}

fn load(src: &Path, size: PxSize) -> Option<Arc<RenderImage>> {
    let copy = fitted(src, size, "png");
    crate::greeter::backend::render_image(copy.as_deref().unwrap_or(src))
}

// ---------------------------------------------------------------- Capa

struct Picture {
    path: PathBuf,
    image: Arc<RenderImage>,
}

struct Wallpaper {
    shown: Option<Picture>,
    /// El que entra: un círculo que crece sobre `shown`.
    entering: Option<(Picture, Instant)>,
    /// Lo último que se pidió cargar (también si falló: no se reintenta en bucle).
    requested: Option<(PathBuf, PxSize)>,
}

fn physical(window: &Window) -> PxSize {
    let (vp, k) = (window.viewport_size(), window.scale_factor());
    ((f32::from(vp.width) * k).round() as u32, (f32::from(vp.height) * k).round() as u32)
}

/// Como el de awww por defecto: arranca y frena suave.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Wallpaper {
    /// Carga el fondo que toca si no es el que ya hay (o si cambió el tamaño).
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = physical(window);
        let Some(path) = cx.global::<State>().path.clone() else { return };
        if size.0 < 2 || size.1 < 2 {
            return;
        }
        let want = (path, size);
        if self.requested.as_ref() == Some(&want) {
            return;
        }
        self.requested = Some(want.clone());
        cx.defer(move |cx| cx.global_mut::<State>().size = Some(size));
        let task = cx.background_executor().spawn({
            let (path, size) = want.clone();
            async move { load(&path, size) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let image = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Mientras se cargaba se eligió otro.
                if this.requested.as_ref() != Some(&want) {
                    return;
                }
                if let Some(image) = image {
                    this.enter(Picture { path: want.0, image }, window, cx);
                }
            });
        })
        .detach();
    }

    fn enter(&mut self, new: Picture, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx);
        // El primero, o el mismo a otro tamaño: sin transición.
        if self.shown.as_ref().is_none_or(|s| s.path == new.path) {
            self.replace(new, window, cx);
        } else {
            self.entering = Some((new, Instant::now()));
        }
        cx.notify();
    }

    /// Da por terminada la transición en curso.
    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((new, _)) = self.entering.take() {
            self.replace(new, window, cx);
        }
    }

    fn replace(&mut self, new: Picture, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.shown.replace(new) {
            // Sin esto la textura del anterior se quedaría en la GPU.
            cx.drop_image(old.image, Some(window));
        }
    }
}

/// Dibuja `image` (a tamaño de ventana) recortada a un círculo. GPUI no recorta a formas
/// que se salen de la ventana, así que va por filas de un píxel; las filas que ya cubren
/// todo el ancho se juntan en una.
fn paint_circle(window: &mut Window, area: Bounds<Pixels>, image: &Arc<RenderImage>, center: (f32, f32), r: f32) {
    let k = window.scale_factor();
    let (w, h) = (f32::from(area.size.width) * k, f32::from(area.size.height) * k);
    let mut paint = |x0: f32, x1: f32, y0: f32, y1: f32| {
        let at = |x: f32, y: f32| point(area.origin.x + px(x / k), area.origin.y + px(y / k));
        let _ = window.paint_image(
            Bounds::from_corners(at(x0, y0), at(x1, y1)),
            area,
            Default::default(),
            image.clone(),
            0,
            false,
        );
    };
    let (cx, cy) = center;
    let mut full: Option<f32> = None;
    let (first, last) = ((cy - r).floor().max(0.) as u32, (cy + r).ceil().min(h) as u32);
    for row in first..last {
        let y = row as f32;
        let dy = y + 0.5 - cy;
        let half = (r * r - dy * dy).max(0.).sqrt();
        let (x0, x1) = ((cx - half).round().max(0.), (cx + half).round().min(w));
        if x0 <= 0. && x1 >= w {
            full.get_or_insert(y);
            continue;
        }
        if let Some(top) = full.take() {
            paint(0., w, top, y);
        }
        if x1 > x0 {
            paint(x0, x1, y, y + 1.);
        }
    }
    if let Some(top) = full {
        paint(0., w, top, last as f32);
    }
}

impl Render for Wallpaper {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(window, cx);
        if self.entering.as_ref().is_some_and(|(_, t)| t.elapsed().as_secs_f32() * 1000. >= GROW_MS) {
            self.settle(window, cx);
        }
        let shown = self.shown.as_ref().map(|p| p.image.clone());
        let entering = self.entering.as_ref().map(|(p, t)| (p.image.clone(), ease(t.elapsed().as_secs_f32() * 1000. / GROW_MS)));
        if entering.is_some() {
            window.request_animation_frame();
        }
        let rise = cx.global::<State>().rise;
        div().size_full().bg(gpui::black()).child(
            canvas(
                |_, _, _| {},
                move |area, _, window, _| {
                    if let Some(image) = shown {
                        let _ = window.paint_image(area, area, Default::default(), image, 0, false);
                    }
                    let Some((image, t)) = entering else { return };
                    let k = window.scale_factor();
                    let (w, h) = (f32::from(area.size.width) * k, f32::from(area.size.height) * k);
                    let (cx, cy) = (w / 2., rise.map_or(h / 2., |r| h - r * k));
                    // Hasta la esquina más lejana.
                    let reach = (w / 2.).hypot(cy.max(h - cy));
                    paint_circle(window, area, &image, (cx, cy), reach * t);
                },
            )
            .size_full(),
        )
    }
}

// ---------------------------------------------------------------- Estado

struct State {
    path: Option<PathBuf>,
    /// Altura desde abajo (px lógicos) donde nace el círculo; None = el centro.
    rise: Option<f32>,
    /// Tamaño en píxeles de la última pantalla pintada.
    size: Option<PxSize>,
    windows: Vec<(DisplayId, Option<WindowHandle<Wallpaper>>)>,
}
impl Global for State {}

pub fn init(cx: &mut App) {
    cx.set_global(State { path: current(), rise: None, size: None, windows: Vec::new() });
    sync_displays(cx);
    cx.observe_displays(|_, cx| sync_displays(cx)).detach();
}

/// Una capa por pantalla: abre las que falten y olvida las de pantallas desconectadas.
fn sync_displays(cx: &mut App) {
    let ids: Vec<DisplayId> = cx.displays().iter().map(|d| d.id()).collect();
    let windows = std::mem::take(&mut cx.global_mut::<State>().windows);
    let (keep, gone): (Vec<_>, Vec<_>) = windows.into_iter().partition(|(id, _)| ids.contains(id));
    for handle in gone.into_iter().filter_map(|(_, h)| h) {
        // Puede que el compositor ya la haya cerrado.
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    let missing: Vec<DisplayId> = ids.into_iter().filter(|id| !keep.iter().any(|(k, _)| k == id)).collect();
    let state = cx.global_mut::<State>();
    state.windows = keep;
    state.windows.extend(missing.iter().map(|id| (*id, None)));
    for id in missing {
        open(id, cx);
    }
}

fn open(id: DisplayId, cx: &mut App) {
    let task = cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: size(px(0.), px(0.)) })),
            app_id: Some("gpui-shell".to_string()),
            window_background: WindowBackgroundAppearance::Opaque,
            focus: false,
            display_id: Some(id),
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: NAMESPACE.to_string(),
                layer: Layer::Background,
                anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT,
                // También por debajo de la barra.
                exclusive_zone: Some(px(-1.)),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            // El ratón la atraviesa: el escritorio es cosa del compositor.
            window.set_input_region(Some(&[]));
            cx.new(|_| Wallpaper { shown: None, entering: None, requested: None })
        },
    );
    cx.spawn(async move |cx| {
        let handle = task.await;
        cx.update(|cx| match handle {
            Ok(handle) => {
                let slot = cx.global_mut::<State>().windows.iter_mut().find(|(k, _)| *k == id);
                match slot {
                    Some(slot) => slot.1 = Some(handle),
                    // La pantalla se desconectó mientras se abría.
                    None => {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                }
            }
            Err(e) => {
                eprintln!("gpui-shell: no pude abrir la capa del fondo: {e}");
                cx.global_mut::<State>().windows.retain(|(k, _)| *k != id);
            }
        });
    })
    .detach();
}

/// Tamaño de las copias "de pantalla" que usa el fondo (para que el selector comparta caché).
pub fn screen_size(cx: &App) -> PxSize {
    cx.try_global::<State>().and_then(|s| s.size).unwrap_or((1920, 1080))
}

/// Pone un fondo y, en modo auto, recalcula los colores con él. `rise`: a qué altura
/// desde abajo nace el círculo (None = en el centro).
pub fn set(path: PathBuf, rise: Option<f32>, cx: &mut App) {
    save(&path);
    let state = cx.global_mut::<State>();
    state.path = Some(path.clone());
    state.rise = rise;
    let windows: Vec<_> = state.windows.iter().filter_map(|(_, h)| *h).collect();
    for handle in windows {
        let _ = handle.update(cx, |_, _, cx| cx.notify());
    }
    std::thread::spawn(move || crate::themegen::apply(Some(&path), None, false));
}

/// Órdenes del socket: `set <ruta>` (puede llevar espacios) o `random`.
pub fn command(args: &str, cx: &mut App) {
    if let Some(path) = args.strip_prefix("set ") {
        let path = PathBuf::from(path);
        if path.is_file() {
            set(path, None, cx);
        }
    } else if args == "random" {
        let now = cx.global::<State>().path.clone();
        let others: Vec<PathBuf> = list().into_iter().filter(|p| Some(p) != now.as_ref()).collect();
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() as usize);
        if let Some(path) = others.get(seed / 1000 % others.len().max(1)) {
            set(path.clone(), None, cx);
        }
    }
}

/// `gpui-shell wallpaper …` en la terminal: comprueba y completa la ruta antes de mandar
/// la orden a la barra.
pub fn cli_args(args: &[String]) -> Result<Vec<String>, String> {
    match args {
        [w, cmd] if cmd == "random" => Ok(vec![w.clone(), cmd.clone()]),
        [w, cmd, path] if cmd == "set" => {
            let full = std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
            Ok(vec![w.clone(), cmd.clone(), full.to_string_lossy().into_owned()])
        }
        _ => Err("uso: gpui-shell wallpaper <set <ruta>|random>".into()),
    }
}
