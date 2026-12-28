//! Generador del tema de colores: barra, Hyprland,
//! Walker, Ghostty, kitty y Zed.
//!
//! Dos modos (se guarda en ~/.config/theme/mode):
//!   aura  -> paleta Aura fija: borra los archivos generados y cada programa usa sus
//!            valores por defecto (Aura, definidos en su propia config)
//!   auto  -> paleta calculada a partir del fondo de pantalla actual
//!
//! Uso (también desde la shell en marcha: panel, selector de fondos):
//!   gpui-shell theme apply [fondo]    regenera y recarga (en auto usa el fondo dado o el actual)
//!   gpui-shell theme set <aura|auto>  cambia de modo y aplica
//!   gpui-shell theme toggle           alterna aura <-> auto
//!   gpui-shell theme mode             imprime el modo actual
//!   gpui-shell theme show [fondo]     imprime la paleta calculada de un fondo (sin escribir nada)
//!
//! Archivos generados solo en modo auto, cada uno en la carpeta `.gen` (ignorada por
//! git) de la config de su programa. Si no existen, cada programa usa Aura:
//!   ~/.config/gpui-shell/.gen/colors.json          colores de la barra (la barra vigila el archivo)
//!   ~/.config/walker/themes/dynamic/.gen/colors.css
//!   ~/.config/hypr/.gen/colors.lua                 bordes de ventana
//!   ~/.config/ghostty/.gen/colors.ghostty          colores de la terminal
//!   ~/.config/kitty/.gen/colors.conf               colores de la terminal (kitty)
//!
//! Zed es la excepción: su settings.json usa siempre el tema "Dynamic", así que
//! ~/.config/zed/themes/dynamic.json (fuera de .gen: Zed solo lee themes/; también
//! ignorado por git) se escribe en los dos modos (en aura, copia de
//! themes/aura-blur.json con ese nombre). Zed recarga los temas al cambiar el archivo.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

// ---------------------------------------------------------------- Rutas

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn env_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| home().join(fallback))
}

fn config() -> PathBuf {
    env_dir("XDG_CONFIG_HOME", ".config")
}

fn mode_file() -> PathBuf {
    config().join("theme/mode")
}

fn cache() -> PathBuf {
    env_dir("XDG_CACHE_HOME", ".cache").join("theme")
}

fn generated() -> [PathBuf; 5] {
    let c = config();
    [
        c.join("walker/themes/dynamic/.gen/colors.css"),
        c.join("hypr/.gen/colors.lua"),
        c.join("ghostty/.gen/colors.ghostty"),
        crate::theme::Theme::path(),
        c.join("kitty/.gen/colors.conf"),
    ]
}

// ---------------------------------------------------------------- Color: sRGB <-> OKLCH

type Rgb = (f64, f64, f64);
/// (lightness, croma, tono en grados), perceptuales.
type Lch = (f64, f64, f64);

fn hex_to_rgb(h: &str) -> Rgb {
    let h = h.trim_start_matches('#');
    let c = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0) as f64 / 255.;
    (c(0), c(2), c(4))
}

fn rgb_to_hex((r, g, b): Rgb) -> String {
    // round_ties_even: igual que round() de Python.
    let c = |v: f64| (v.clamp(0., 1.) * 255.).round_ties_even() as u8;
    format!("#{:02x}{:02x}{:02x}", c(r), c(g), c(b))
}

fn lin(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn gam(c: f64) -> f64 {
    if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1. / 2.4) - 0.055 }
}

fn rgb_to_oklch((r, g, b): Rgb) -> Lch {
    let (r, g, b) = (lin(r), lin(g), lin(b));
    let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
    let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
    let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;
    let (l, m, s) = (l.cbrt(), m.cbrt(), s.cbrt());
    let ll = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let bb = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
    (ll, a.hypot(bb), bb.atan2(a).to_degrees().rem_euclid(360.))
}

fn oklch_to_rgb_raw(l: f64, c: f64, h: f64) -> Rgb {
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    (
        4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
        -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
        -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_,
    )
}

/// OKLCH -> hex, bajando el croma hasta que quepa en sRGB.
fn oklch(l: f64, mut c: f64, h: f64) -> String {
    let l = l.clamp(0., 1.);
    let inside = |(r, g, b): Rgb| [r, g, b].iter().all(|v| (-1e-4..=1. + 1e-4).contains(v));
    let mut rgb = None;
    while c > 0. {
        let v = oklch_to_rgb_raw(l, c, h);
        if inside(v) {
            rgb = Some(v);
            break;
        }
        c -= 0.004;
    }
    let (r, g, b) = rgb.unwrap_or_else(|| oklch_to_rgb_raw(l, 0., h));
    let g_ = |v: f64| gam(v.clamp(0., 1.));
    rgb_to_hex((g_(r), g_(g), g_(b)))
}

fn hue_dist(a: f64, b: f64) -> f64 {
    let d = (a - b).abs() % 360.;
    d.min(360. - d)
}

fn mix_hue(a: f64, b: f64, t: f64) -> f64 {
    let d = (b - a + 180.).rem_euclid(360.) - 180.;
    (a + d * t).rem_euclid(360.)
}

fn hex_lch(h: &str) -> Lch {
    rgb_to_oklch(hex_to_rgb(h))
}

/// Mismo tono, luminosidad +dl (OKLCH) y croma multiplicado por cmul.
fn shade(hx: &str, dl: f64, cmul: f64) -> String {
    let (l, c, h) = hex_lch(hx);
    oklch(l + dl, c * cmul, h)
}

/// Primer máximo según `key` (como max() de Python ante empates).
fn first_max<T: Copy>(items: &[T], key: impl Fn(&T) -> f64) -> Option<T> {
    let mut best: Option<(f64, T)> = None;
    for it in items {
        let k = key(it);
        if best.is_none_or(|(b, _)| k > b) {
            best = Some((k, *it));
        }
    }
    best.map(|(_, t)| t)
}

// ---------------------------------------------------------------- Paleta a partir de una imagen

/// [(peso, lch)] de los colores dominantes: la imagen reducida a 160 px y cuantizada a
/// 24 colores por corte de la mediana (lo que hacía ImageMagick con `-colors 24`).
fn image_colors(path: &Path) -> anyhow::Result<Vec<(f64, Lch)>> {
    let img = image::ImageReader::open(path)?.with_guessed_format()?.decode()?;
    let small = img.thumbnail(160, 160).to_rgb8();
    let px: Vec<[u8; 3]> = small.pixels().map(|p| p.0).collect();
    anyhow::ensure!(!px.is_empty(), "imagen vacía");
    let total = px.len() as f64;

    let mut boxes: Vec<Vec<[u8; 3]>> = vec![px];
    while boxes.len() < 24 {
        // La caja con más "volumen" (rango del canal más ancho por número de píxeles).
        let spread = |b: &Vec<[u8; 3]>| {
            (0..3)
                .map(|ch| {
                    let (lo, hi) = b.iter().fold((255u8, 0u8), |(lo, hi), p| (lo.min(p[ch]), hi.max(p[ch])));
                    (hi.saturating_sub(lo), ch)
                })
                .max()
                .unwrap_or((0, 0))
        };
        let Some((i, ch)) = boxes
            .iter()
            .enumerate()
            .filter(|(_, b)| b.len() > 1)
            .map(|(i, b)| {
                let (r, ch) = spread(b);
                (i, ch, r as f64 * (b.len() as f64).sqrt())
            })
            .filter(|&(_, _, score)| score > 0.)
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(i, ch, _)| (i, ch))
        else {
            break;
        };
        let mut b = boxes.swap_remove(i);
        b.sort_unstable_by_key(|p| p[ch]);
        let rest = b.split_off(b.len() / 2);
        boxes.push(b);
        boxes.push(rest);
    }

    Ok(boxes
        .iter()
        .filter(|b| !b.is_empty())
        .map(|b| {
            let n = b.len() as f64;
            let sum = b.iter().fold([0f64; 3], |mut s, p| {
                for ch in 0..3 {
                    s[ch] += p[ch] as f64;
                }
                s
            });
            // A 8 bits, como el histograma de ImageMagick.
            let c = |v: f64| (v / n).round() / 255.;
            (n / total, rgb_to_oklch((c(sum[0]), c(sum[1]), c(sum[2]))))
        })
        .collect())
}

/// Paleta completa (las mismas claves que la caché del antiguo theme.py).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Palette {
    pub bg: String,
    pub surface: String,
    pub border: String,
    pub fg: String,
    pub muted: String,
    pub accent: String,
    pub green: String,
    pub orange: String,
    pub pink: String,
    pub blue: String,
    pub cyan: String,
    pub red: String,
    pub inactive_border: String,
    pub cal_title: String,
    pub cal_header: String,
    pub cal_today: String,
    /// Degradados de los anillos (11 pasos, hex sin '#'; "" = color de texto).
    pub cpu: Vec<String>,
    pub mem: Vec<String>,
    pub bat: Vec<String>,
}

fn generate(path: &Path) -> anyhow::Result<Palette> {
    let colors = image_colors(path)?;
    // Tono de fondo: el color dominante con algo de croma (si todo es gris, el dominante).
    let tinted: Vec<_> = colors.iter().copied().filter(|(_, lch)| lch.1 > 0.02).collect();
    let pool = if tinted.is_empty() { &colors } else { &tinted };
    let (_, (_, base_c, base_h)) = first_max(pool, |x| x.0).unwrap_or((1., (0., 0., 0.)));

    // Acento: vistoso (croma) pero también presente (peso), ni muy oscuro ni casi blanco.
    let vivid: Vec<_> = colors
        .iter()
        .copied()
        .filter(|(_, (l, c, _))| *c > 0.04 && 0.25 < *l && *l < 0.95)
        .collect();
    let (ah, accent_c) = match first_max(&vivid, |(w, (_, c, _))| c.powf(1.5) * w.sqrt()) {
        Some((_, (_, ac, ah))) => (ah, (ac * 1.3).clamp(0.11, 0.19)),
        None => (base_h, 0.05), // imagen en blanco y negro: acento discreto
    };

    // Colores con nombre (rojo, verde...): tono "canónico" atraído hacia el color de la
    // imagen más cercano, para que conserven su significado pero combinen con el fondo.
    let named = |target_h: f64, l: f64, c: f64| {
        let mut best: Option<(f64, f64)> = None; // (clave, tono)
        for (w, lch) in &colors {
            let d = hue_dist(lch.2, target_h);
            if lch.1 > 0.04 && d < 40. {
                let key = d - w * 40.;
                if best.is_none_or(|(k, _)| key < k) {
                    best = Some((key, lch.2));
                }
            }
        }
        let h = best.map_or(target_h, |(_, h)| mix_hue(target_h, h, 0.6));
        oklch(l, c, h)
    };

    let bg_c = base_c.min(0.03);
    let orange = named(70., 0.86, 0.12);
    let pink = named(330., 0.78, 0.16);
    let red = named(25., 0.70, 0.18);
    let blue = named(220., 0.85, 0.12);
    let accent = oklch(0.72, accent_c, ah);

    // Degradado de a a b en n pasos (hex sin '#').
    let ramp = |a: &str, b: &str, n: usize| -> Vec<String> {
        let (a, b) = (hex_lch(a), hex_lch(b));
        (0..n)
            .map(|i| {
                let t = i as f64 / (n - 1) as f64;
                oklch(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, mix_hue(a.2, b.2, t))[1..].to_string()
            })
            .collect()
    };
    let (la, lr, lb) = (hex_lch(&accent), hex_lch(&red), hex_lch(&blue));
    let blank = || vec![String::new(), String::new()];
    let take = |mut v: Vec<String>, n: usize| {
        v.truncate(n);
        v
    };
    let mut cpu = blank();
    cpu.extend(take(ramp(&pink, &accent, 6), 5));
    cpu.extend(take(ramp(&accent, &oklch(la.0 - 0.12, la.1 + 0.03, la.2), 5), 4));
    let mut mem = blank();
    mem.extend(take(ramp(&oklch(lr.0 + 0.12, lr.1 * 0.5, lr.2), &red, 6), 5));
    mem.extend(take(ramp(&red, &oklch(lr.0 - 0.08, lr.1, lr.2), 5), 4));
    let mut bat = vec![blue[1..].to_string()];
    bat.extend(ramp(&blue, &oklch(lb.0 - 0.35, lb.1, lb.2), 10));

    Ok(Palette {
        bg: oklch(0.18, 0., base_h), // gris neutro, sin tinte del fondo de pantalla
        surface: oklch(0.215, 0., base_h),
        border: oklch(0.38, accent_c.min(0.06), ah),
        fg: oklch(0.94, bg_c.min(0.012), base_h),
        muted: oklch(0.55, bg_c.min(0.02), base_h),
        green: named(165., 0.88, 0.15),
        cyan: named(195., 0.85, 0.11),
        inactive_border: oklch(0.62, bg_c.clamp(0.03, 0.06), base_h),
        cal_title: oklch(0.93, 0.04, hex_lch(&orange).2),
        cal_header: orange.clone(),
        cal_today: pink.clone(),
        accent,
        orange,
        pink,
        blue,
        red,
        cpu,
        mem,
        bat,
    })
}

// ---------------------------------------------------------------- Estado y fondo actual

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Aura,
    Auto,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Aura => "aura",
            Mode::Auto => "auto",
        }
    }

    fn parse(s: &str) -> Option<Mode> {
        match s.trim() {
            "aura" => Some(Mode::Aura),
            "auto" => Some(Mode::Auto),
            _ => None,
        }
    }
}

pub fn mode() -> Mode {
    std::fs::read_to_string(mode_file()).ok().and_then(|s| Mode::parse(&s)).unwrap_or(Mode::Aura)
}

/// Guarda el modo sin aplicar nada (el que lo llama aplica después).
pub fn save_mode(mode: Mode) {
    let path = mode_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, format!("{}\n", mode.name())) {
        eprintln!("gpui-shell: no pude guardar {}: {e}", path.display());
    }
}

pub fn current_wallpaper() -> Option<PathBuf> {
    let out = Command::new("awww").arg("query").output().ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.split_once("image: ").map(|(_, p)| PathBuf::from(p.trim())))
}

/// Paleta de un fondo, con caché por nombre, tamaño y fecha. Lee también la caché de
/// theme.py (v5: mismas claves), para que los fondos de siempre no cambien de color.
pub fn palette(wall: &Path) -> Option<Palette> {
    let meta = std::fs::metadata(wall).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let name = wall.file_name()?.to_string_lossy();
    let stem = format!("{name}.{}.{mtime}", meta.len());
    let dir = cache();
    for version in ["rs1", "v5"] {
        let key = dir.join(format!("{stem}.{version}.json"));
        if let Some(p) = std::fs::read_to_string(&key).ok().and_then(|s| serde_json::from_str(&s).ok()) {
            return Some(p);
        }
    }
    let p = match generate(wall) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("gpui-shell: no pude leer los colores de {}: {e}", wall.display());
            return None;
        }
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(format!("{stem}.rs1.json")), serde_json::to_string(&p).unwrap_or_default());
    Some(p)
}

fn palette_for(mode: Mode, wall: Option<&Path>) -> Option<Palette> {
    if mode != Mode::Auto {
        return None; // Aura: los valores por defecto de cada config
    }
    let wall = wall.map(Path::to_path_buf).or_else(current_wallpaper)?;
    wall.is_file().then(|| palette(&wall)).flatten()
}

// ---------------------------------------------------------------- Salidas por programa

/// Colores de la barra, con la forma de colors.json.
pub fn gpui_colors(p: &Palette, mode: Mode) -> Value {
    json!({
        "mode": mode.name(),
        "bg": p.bg, "fg": p.fg, "gray": p.muted, "accent": p.accent,
        "green": p.green, "orange": p.orange, "pink": p.pink, "blue": p.blue,
        "red": p.red, "cal_title": p.cal_title, "cal_header": p.cal_header,
        "cal_today": p.cal_today, "cpu": p.cpu, "mem": p.mem, "bat": p.bat,
    })
}

fn render(p: &Palette, mode: Mode) -> Vec<(PathBuf, String)> {
    let m = mode.name();
    let head = format!("/* Generado por gpui-shell theme (modo {m}). No editar. */\n");
    let walker_css = head
        + &[
            ("window_bg_color", p.bg.clone()),
            ("surface_color", p.surface.clone()),
            ("accent_bg_color", p.accent.clone()),
            ("border_color", format!("alpha({}, 0.8)", p.border)),
            ("theme_fg_color", p.fg.clone()),
            ("muted_fg_color", p.muted.clone()),
            ("error_bg_color", p.red.clone()),
            ("error_fg_color", p.bg.clone()),
            ("success_color", p.green.clone()),
        ]
        .iter()
        .map(|(k, v)| format!("@define-color {k:<16} {v};\n"))
        .collect::<String>();
    let hypr_lua = format!(
        "-- Generado por gpui-shell theme (modo {m}). No editar.\nreturn {{\n    active_border = \"{}\",\n    inactive_border = \"{}\",\n}}\n",
        p.accent, p.inactive_border
    );
    let mut ansi = vec![&p.surface, &p.red, &p.green, &p.orange, &p.blue, &p.pink, &p.cyan, &p.fg, &p.muted];
    // 9-15: los brillantes, iguales a los normales.
    ansi.extend([&p.red, &p.green, &p.orange, &p.blue, &p.pink, &p.cyan, &p.fg]);
    let mut ghostty = format!(
        "# Generado por gpui-shell theme (modo {m}). No editar.\nbackground = {}\nforeground = {}\ncursor-color = {}\nselection-background = {}\nselection-foreground = {}\n",
        p.bg, p.fg, p.accent, p.border, p.fg
    );
    for (i, c) in ansi.iter().enumerate() {
        ghostty += &format!("palette = {i}={c}\n");
    }
    let mut kitty = format!(
        "# Generado por gpui-shell theme (modo {m}). No editar.\nbackground {}\nforeground {}\ncursor {}\nselection_background {}\nselection_foreground {}\n",
        p.bg, p.fg, p.accent, p.border, p.fg
    );
    for (i, c) in ansi.iter().enumerate() {
        kitty += &format!("color{i} {c}\n");
    }
    let gpui = serde_json::to_string_pretty(&gpui_colors(p, mode)).unwrap_or_default() + "\n";
    generated().into_iter().zip([walker_css, hypr_lua, ghostty, gpui, kitty]).collect()
}

fn write_if_changed(path: &Path, text: &str) -> bool {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Escribir aparte y renombrar: quien vigila el archivo nunca lo ve a medias.
    let tmp = path.with_file_name(format!("{}.tmp", path.file_name().unwrap_or_default().to_string_lossy()));
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).is_ok()
}

fn quiet(cmd: &str, args: &[&str]) {
    let _ = Command::new(cmd).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

fn reload_apps(changed: &[PathBuf]) {
    let [_, hypr_lua, ghostty, _, kitty] = generated();
    if changed.contains(&hypr_lua) && std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        // En vivo, sin recargar toda la config: vuelve a ejecutar theme.lua, que lee
        // colors.lua o, si no existe, usa Aura.
        quiet("hyprctl", &["eval", r#"dofile(os.getenv("HOME") .. "/.config/hypr/modules/theme.lua")"#]);
    }
    if changed.contains(&ghostty) {
        // Ghostty recarga su config (y colors.ghostty) en todas sus ventanas con SIGUSR2.
        quiet("pkill", &["-USR2", "-x", "ghostty"]);
    }
    if changed.contains(&kitty) {
        // kitty recarga kitty.conf (y con él colors.conf) con SIGUSR1.
        quiet("pkill", &["-USR1", "-x", "kitty"]);
    }
    // Walker y gpui-shell vigilan sus archivos del tema y recargan solos.
}

// ---------------------------------------------------------------- Zed

const ZED_NAME: &str = "Dynamic";

fn render_zed(p: &Palette) -> String {
    let (bg, surface, fg, muted, acc) = (&p.bg, &p.surface, &p.fg, &p.muted, &p.accent);
    let elevated = shade(surface, 0.03, 1.);
    let (hover, selected) = (shade(surface, 0.04, 1.), shade(surface, 0.08, 1.));
    let faint = shade(muted, -0.1, 1.);
    let (red, green, orange, blue, pink, cyan) = (&p.red, &p.green, &p.orange, &p.blue, &p.pink, &p.cyan);
    let a = |c: &str, alpha: &str| format!("{c}{alpha}");
    let clear = "#00000000";

    let mut st = Map::new();
    let mut put = |k: &str, v: String| {
        st.insert(k.to_string(), Value::String(v));
    };
    for (k, v) in [
        ("background", surface.clone()),
        ("background.appearance", "opaque".into()),
        ("border", shade(bg, 0.07, 1.)),
        ("border.variant", shade(bg, 0.05, 1.)),
        ("border.focused", acc.clone()),
        ("border.selected", acc.clone()),
        ("border.transparent", clear.into()),
        ("border.disabled", shade(bg, 0.05, 1.)),
        ("elevated_surface.background", elevated),
        ("surface.background", surface.clone()),
        ("element.background", surface.clone()),
        ("element.hover", hover.clone()),
        ("element.active", selected.clone()),
        ("element.selected", selected.clone()),
        ("element.disabled", surface.clone()),
        ("ghost_element.background", clear.into()),
        ("ghost_element.hover", hover.clone()),
        ("ghost_element.active", selected.clone()),
        ("ghost_element.selected", selected.clone()),
        ("ghost_element.disabled", clear.into()),
        ("drop_target.background", a(acc, "33")),
        ("text", fg.clone()),
        ("text.muted", muted.clone()),
        ("text.placeholder", faint.clone()),
        ("text.disabled", faint.clone()),
        ("text.accent", acc.clone()),
        ("icon", fg.clone()),
        ("icon.muted", muted.clone()),
        ("icon.placeholder", faint.clone()),
        ("icon.disabled", faint.clone()),
        ("icon.accent", acc.clone()),
        ("status_bar.background", surface.clone()),
        ("title_bar.background", surface.clone()),
        ("title_bar.inactive_background", surface.clone()),
        ("toolbar.background", bg.clone()),
        ("tab_bar.background", surface.clone()),
        ("tab.inactive_background", surface.clone()),
        ("tab.active_background", bg.clone()),
        ("panel.background", surface.clone()),
        ("panel.focused_border", acc.clone()),
        ("pane.focused_border", acc.clone()),
        ("pane_group.border", shade(bg, 0.07, 1.)),
        ("scrollbar.thumb.background", a(fg, "1a")),
        ("scrollbar.thumb.hover_background", a(fg, "33")),
        ("scrollbar.thumb.border", clear.into()),
        ("scrollbar.track.background", clear.into()),
        ("scrollbar.track.border", clear.into()),
        ("search.match_background", a(acc, "40")),
        ("editor.background", bg.clone()),
        ("editor.foreground", fg.clone()),
        ("editor.gutter.background", bg.clone()),
        ("editor.subheader.background", surface.clone()),
        ("editor.active_line.background", a(fg, "0d")),
        ("editor.highlighted_line.background", a(acc, "1a")),
        ("editor.line_number", faint.clone()),
        ("editor.active_line_number", fg.clone()),
        ("editor.invisible", a(muted, "66")),
        ("editor.wrap_guide", a(fg, "0d")),
        ("editor.active_wrap_guide", a(fg, "1a")),
        ("editor.document_highlight.read_background", a(acc, "1a")),
        ("editor.document_highlight.write_background", a(acc, "26")),
        ("link_text.hover", acc.clone()),
        ("terminal.background", bg.clone()),
        ("terminal.foreground", fg.clone()),
        ("terminal.ansi.black", surface.clone()),
        ("terminal.ansi.bright_black", muted.clone()),
        ("terminal.ansi.white", fg.clone()),
        ("terminal.ansi.bright_white", fg.clone()),
    ] {
        put(k, v);
    }
    for (name, c) in [("red", red), ("green", green), ("yellow", orange), ("blue", blue), ("magenta", pink), ("cyan", cyan)] {
        put(&format!("terminal.ansi.{name}"), c.clone());
        put(&format!("terminal.ansi.bright_{name}"), c.clone());
    }
    for (name, c) in [
        ("error", red), ("warning", orange), ("success", green), ("info", blue), ("hint", muted),
        ("modified", orange), ("created", green), ("deleted", red), ("conflict", orange),
        ("renamed", blue), ("hidden", muted), ("ignored", muted), ("unreachable", muted),
        ("predictive", muted),
    ] {
        put(name, c.clone());
        put(&format!("{name}.background"), a(c, "1a"));
        put(&format!("{name}.border"), a(c, "4d"));
    }
    st.insert(
        "players".into(),
        Value::Array(
            [acc, blue, green, orange, pink, cyan, red]
                .iter()
                .map(|c| json!({"cursor": c, "background": c, "selection": a(c, "3d")}))
                .collect(),
        ),
    );

    let tok = |color: &str, style: Option<&str>, weight: Option<u32>| {
        json!({"color": color, "font_style": style, "font_weight": weight})
    };
    let punct = shade(fg, -0.25, 0.5);
    let mut syn = Map::new();
    for (k, v) in [
        ("comment", tok(muted, Some("italic"), None)),
        ("comment.doc", tok(muted, Some("italic"), None)),
        ("keyword", tok(acc, None, None)),
        ("preproc", tok(pink, None, None)),
        ("label", tok(acc, None, None)),
        ("string", tok(green, None, None)),
        ("string.escape", tok(cyan, None, None)),
        ("string.regex", tok(cyan, None, None)),
        ("string.special", tok(cyan, None, None)),
        ("string.special.symbol", tok(orange, None, None)),
        ("text.literal", tok(green, None, None)),
        ("number", tok(orange, None, None)),
        ("boolean", tok(orange, None, None)),
        ("constant", tok(orange, None, None)),
        ("variant", tok(orange, None, None)),
        ("attribute", tok(orange, None, None)),
        ("function", tok(blue, None, None)),
        ("constructor", tok(cyan, None, None)),
        ("type", tok(cyan, None, None)),
        ("enum", tok(cyan, None, None)),
        ("property", tok(red, None, None)),
        ("tag", tok(pink, None, None)),
        ("variable", tok(fg, None, None)),
        ("variable.special", tok(pink, None, None)),
        ("primary", tok(fg, None, None)),
        ("embedded", tok(fg, None, None)),
        ("operator", tok(cyan, None, None)),
        ("punctuation", tok(&punct, None, None)),
        ("punctuation.bracket", tok(&punct, None, None)),
        ("punctuation.delimiter", tok(&punct, None, None)),
        ("punctuation.list_marker", tok(acc, None, None)),
        ("punctuation.special", tok(pink, None, None)),
        ("title", tok(acc, None, Some(700))),
        ("emphasis", tok(acc, Some("italic"), None)),
        ("emphasis.strong", tok(orange, None, Some(700))),
        ("link_text", tok(blue, None, None)),
        ("link_uri", tok(cyan, Some("italic"), None)),
        ("hint", tok(muted, Some("italic"), None)),
        ("predictive", tok(&faint, Some("italic"), None)),
    ] {
        syn.insert(k.into(), v);
    }
    st.insert("syntax".into(), Value::Object(syn));

    let theme = json!({
        "$schema": "https://zed.dev/schema/themes/v0.2.0.json",
        "name": ZED_NAME,
        "author": "gpui-shell theme (generado, no editar)",
        "themes": [{"name": ZED_NAME, "appearance": "dark", "style": st}],
    });
    serde_json::to_string_pretty(&theme).unwrap_or_default() + "\n"
}

/// El tema Aura propio (aura-blur.json) con el nombre "Dynamic".
fn zed_aura() -> Option<String> {
    let text = std::fs::read_to_string(config().join("zed/themes/aura-blur.json")).ok()?;
    let mut theme: Value = serde_json::from_str(&text).ok()?;
    theme["name"] = ZED_NAME.into();
    let first = theme["themes"].as_array()?.first()?.clone();
    theme["themes"] = Value::Array(vec![first]);
    theme["themes"][0]["name"] = ZED_NAME.into();
    Some(serde_json::to_string_pretty(&theme).ok()? + "\n")
}

// ---------------------------------------------------------------- Aplicar

/// Regenera y recarga. `wall`: el fondo nuevo (si no, el actual).
pub fn apply(wall: Option<&Path>, mode_: Option<Mode>, notify: bool) {
    let mode_ = mode_.unwrap_or_else(mode);
    let p = palette_for(mode_, wall);
    let changed: Vec<PathBuf> = match &p {
        None => generated()
            .into_iter()
            .filter(|f| f.exists() && std::fs::remove_file(f).is_ok())
            .collect(),
        Some(p) => render(p, mode_).into_iter().filter(|(path, text)| write_if_changed(path, text)).map(|(p, _)| p).collect(),
    };
    if !changed.is_empty() {
        reload_apps(&changed);
    }
    // Zed vigila sus temas y recarga solo.
    if let Some(zed) = p.as_ref().map(render_zed).or_else(zed_aura) {
        write_if_changed(&config().join("zed/themes/dynamic.json"), &zed);
    }
    // El greeter (otro usuario) lee tema y fondo de su carpeta compartida.
    if Path::new(crate::greeter::backend::SHARED_DIR).is_dir() {
        if let Err(e) = crate::greeter::backend::sync(wall) {
            eprintln!("greeter sync: {e}");
        }
    }
    if notify {
        let (title, body) = match &p {
            None => ("Theme: Aura".to_string(), String::new()),
            Some(p) => ("Theme: from wallpaper".to_string(), format!("Accent {}", p.accent)),
        };
        quiet("notify-send", &["-a", "Theme", "-i", "preferences-desktop-theme", &title, &body]);
    }
}

pub fn set_mode(m: Mode) {
    save_mode(m);
    apply(None, Some(m), true);
}

pub fn toggle() {
    set_mode(if mode() == Mode::Aura { Mode::Auto } else { Mode::Aura });
}

/// `gpui-shell theme …`: devuelve el código de salida.
pub fn cli(args: &[String]) -> i32 {
    let cmd = args.first().map_or("apply", String::as_str);
    let arg = args.get(1).map(PathBuf::from);
    match cmd {
        "apply" => apply(arg.as_deref(), None, false),
        "set" => match args.get(1).and_then(|s| Mode::parse(s)) {
            Some(m) => set_mode(m),
            None => {
                eprintln!("uso: gpui-shell theme set <aura|auto>");
                return 1;
            }
        },
        "toggle" => toggle(),
        "mode" => println!("{}", mode().name()),
        "show" => {
            let Some(p) = palette_for(Mode::Auto, arg.as_deref()) else {
                eprintln!("No wallpaper");
                return 1;
            };
            let Value::Object(map) = serde_json::to_value(&p).unwrap_or_default() else { return 1 };
            for (k, v) in map {
                if let Value::String(hex) = v {
                    let (r, g, b) = hex_to_rgb(&hex);
                    let c = |v: f64| (v * 255.).round() as u8;
                    println!("\x1b[48;2;{};{};{}m    \x1b[0m {k:<16} {hex}", c(r), c(g), c(b));
                }
            }
        }
        _ => {
            eprintln!("uso: gpui-shell theme <apply [fondo]|set <aura|auto>|toggle|mode|show [fondo]>");
            return 1;
        }
    }
    0
}
