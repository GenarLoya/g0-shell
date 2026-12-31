//! CPU, memoria, disco, batería y red: lectura directa de /proc y /sys (sin procesos externos).
//! Mismos cálculos, intervalos y formato que el antiguo status.sh de ironbar.

use crate::{
    popup::{self, Content, Rect},
    source::{level, output, poll},
    theme::Theme,
    widgets::{battery, icon, ring, status},
};
use gpui::{Context, IntoElement, MouseButton, Render, Window, div, prelude::*, px};
use std::{
    fs,
    time::{Duration, Instant},
};

fn row(children: impl IntoIterator<Item = gpui::AnyElement>) -> gpui::Div {
    div().flex().items_center().gap(px(6.)).children(children)
}

// ---------------------------------------------------------------- CPU

pub struct Cpu {
    pub(crate) pct: u32,
}

/// (idle, total) de la primera línea de /proc/stat.
fn cpu_times() -> Option<(u64, u64)> {
    let stat = fs::read_to_string("/proc/stat").ok()?;
    let v: Vec<u64> = stat
        .lines()
        .next()?
        .split_whitespace()
        .skip(1)
        .filter_map(|x| x.parse().ok())
        .collect();
    let idle = v.get(3)? + v.get(4).unwrap_or(&0);
    Some((idle, v.iter().sum()))
}

impl Cpu {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut prev = cpu_times();
        poll(
            cx,
            "cpu",
            Duration::from_secs(2),
            move || {
                let cur = cpu_times();
                let pct = match (prev, cur) {
                    (Some((i1, t1)), Some((i2, t2))) if t2 > t1 => {
                        (100 * ((t2 - t1) - (i2 - i1)) / (t2 - t1)) as u32
                    }
                    _ => 0,
                };
                prev = cur;
                pct
            },
            |this: &mut Self, pct, cx| {
                this.pct = pct;
                cx.notify();
            },
        );
        Cpu { pct: 0 }
    }
}

impl Render for Cpu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>();
        let l = level(self.pct, 11);
        status(
            Some("\u{F4BC}"),
            row([
                ring(self.pct, t.ramp_color(&t.cpu, l)).into_any_element(),
                format!("{}%", self.pct).into_any_element(),
            ]),
            cx,
        )
    }
}

// ---------------------------------------------------------------- Memoria

pub struct Memory {
    /// (% usado, GiB usados)
    pub(crate) used: (u32, f32),
}

fn meminfo() -> (u32, f32) {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let field = |name: &str| -> u64 {
        text.lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    };
    let total = field("MemTotal:");
    let used = total.saturating_sub(field("MemAvailable:"));
    if total == 0 {
        return (0, 0.);
    }
    ((100 * used / total) as u32, used as f32 / 1048576.)
}

impl Memory {
    pub fn new(cx: &mut Context<Self>) -> Self {
        poll(
            cx,
            "mem",
            Duration::from_secs(2),
            || {
                let (pct, gib) = meminfo();
                // Redondeado a lo que se muestra: no redibujar por cambios invisibles.
                (pct, (gib * 10.).round() / 10.)
            },
            |this: &mut Self, v, cx| {
                this.used = v;
                cx.notify();
            },
        );
        Memory { used: meminfo() }
    }
}

impl Render for Memory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>();
        let l = level(self.used.0, 11);
        status(
            Some("\u{EFC5}"),
            row([
                ring(self.used.0, t.ramp_color(&t.mem, l)).into_any_element(),
                format!("{:.1}G", self.used.1).into_any_element(),
            ]),
            cx,
        )
    }
}

// ---------------------------------------------------------------- Disco

/// Espacio del sistema de archivos raíz, en bytes.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct DiskUsage {
    pub(crate) used: u64,
    /// Libre para usuarios normales (sin los bloques reservados a root).
    pub(crate) free: u64,
}

impl DiskUsage {
    /// % usado como `df`: sobre usado + disponible, redondeado hacia arriba.
    pub(crate) fn pct(&self) -> u32 {
        let total = self.used as u128 + self.free as u128;
        if total == 0 { 0 } else { (100 * self.used as u128).div_ceil(total) as u32 }
    }
}

pub struct Disk {
    /// `None` si no se pudo leer.
    pub(crate) usage: Option<DiskUsage>,
}

fn disk_usage() -> Option<DiskUsage> {
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c"/".as_ptr(), &mut st) } != 0 {
        return None;
    }
    let block = st.f_frsize as u64;
    Some(DiskUsage {
        used: (st.f_blocks as u64).saturating_sub(st.f_bfree as u64) * block,
        free: st.f_bavail as u64 * block,
    })
}

/// Bytes por segundo leídos y escritos, sumando los discos físicos.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct DiskRate {
    pub(crate) read: f32,
    pub(crate) write: f32,
}

/// (bytes leídos, bytes escritos) desde el arranque. Solo discos con dispositivo real
/// en /sys/block: ni particiones (se contarían dos veces) ni zram, loop o dm.
fn disk_bytes() -> Option<(u64, u64)> {
    let mut total = (0, 0);
    for dir in fs::read_dir("/sys/block").ok()?.flatten().map(|e| e.path()) {
        if !dir.join("device").exists() {
            continue;
        }
        let Ok(stat) = fs::read_to_string(dir.join("stat")) else { continue };
        let v: Vec<u64> = stat.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        // Sectores de 512 bytes, sea cual sea el sector real del disco.
        if let (Some(r), Some(w)) = (v.get(2), v.get(6)) {
            total.0 += r * 512;
            total.1 += w * 512;
        }
    }
    Some(total)
}

/// Lector del flujo de disco: cada llamada da la media desde la anterior.
pub(crate) fn disk_rate() -> impl FnMut() -> DiskRate + Send + 'static {
    let mut prev = (Instant::now(), disk_bytes());
    move || {
        let cur = (Instant::now(), disk_bytes());
        let secs = (cur.0 - prev.0).as_secs_f32();
        let rate = match (prev.1, cur.1) {
            // saturating: al desconectar un disco la suma baja.
            (Some((r1, w1)), Some((r2, w2))) if secs > 0.1 => DiskRate {
                read: r2.saturating_sub(r1) as f32 / secs,
                write: w2.saturating_sub(w1) as f32 / secs,
            },
            _ => DiskRate::default(),
        };
        prev = cur;
        rate
    }
}

impl Disk {
    pub fn new(cx: &mut Context<Self>) -> Self {
        poll(cx, "disk", Duration::from_secs(30), disk_usage, |this: &mut Self, v, cx| {
            this.usage = v;
            cx.notify();
        });
        Disk { usage: disk_usage() }
    }
}

impl Render for Disk {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>();
        let pct = self.usage.map(|u| u.pct());
        let ring = pct.map(|p| ring(p, t.ramp_color(&t.mem, level(p, 11))).into_any_element());
        let text = pct.map_or("–".to_string(), |p| format!("{p}%"));
        status(
            Some("\u{F02CA}"),
            row(ring.into_iter().chain([text.into_any_element()])),
            cx,
        )
    }
}

// ---------------------------------------------------------------- Batería

#[derive(Clone, PartialEq)]
pub(crate) struct BatState {
    pub(crate) capacity: u32,
    pub(crate) status: String,
}

pub struct Battery {
    pub(crate) state: Option<BatState>,
}

fn battery_dir() -> Option<std::path::PathBuf> {
    let mut dirs: Vec<_> = fs::read_dir("/sys/class/power_supply")
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("BAT")))
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

fn read_battery(dir: &std::path::Path) -> Option<BatState> {
    let read = |f: &str| fs::read_to_string(dir.join(f)).ok().map(|s| s.trim().to_string());
    Some(BatState {
        capacity: read("capacity")?.parse().ok()?,
        status: read("status")?,
    })
}

impl Battery {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Sin batería (sobremesa) el módulo no se muestra ni sondea.
        let Some(dir) = battery_dir() else {
            return Battery { state: None };
        };
        let first = read_battery(&dir);
        poll(
            cx,
            "bat",
            Duration::from_secs(5),
            move || read_battery(&dir),
            |this: &mut Self, v, cx| {
                this.state = v;
                cx.notify();
            },
        );
        Battery { state: first }
    }
}

impl Render for Battery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(s) = &self.state else {
            return div().into_any_element();
        };
        let t = cx.global::<Theme>();
        // La pila ya hace de icono: sin prefijo.
        let l = level(s.capacity, 11);
        let charging = s.status == "Charging";
        status(
            None,
            row([
                battery(s.capacity, charging, t.ramp_color(&t.bat, l), t.fg, 10.).into_any_element(),
                format!("{}%", s.capacity).into_any_element(),
            ]),
            cx,
        )
        .into_any_element()
    }
}

// ---------------------------------------------------------------- Red

/// Iconos de red (Nerd Font, los mismos que el antiguo status.sh).
pub(crate) const NET_OFF: &str = "\u{F092E}";
const NET_ETH: &str = "\u{F0200}";
const NET_WIFI: [&str; 5] = ["\u{F092F}", "\u{F091F}", "\u{F0922}", "\u{F0925}", "\u{F0928}"];

pub struct Network {
    /// Icono actual (sin conexión, cable o nivel de wifi).
    pub(crate) icon: &'static str,
    rect: Rect,
    tooltip: Content,
}

/// Tooltip: "interfaz ip/máscara" de la ruta por defecto (como `ip -br addr`).
fn ip_text() -> String {
    let Some(iface) = default_iface() else {
        return "No connection".into();
    };
    output("ip", &["-br", "addr", "show", "dev", &iface])
        .and_then(|s| {
            let f: Vec<&str> = s.split_whitespace().collect();
            Some(format!("{} {}", f.first()?, f.get(2).unwrap_or(&"")))
        })
        .unwrap_or(iface)
}

/// Interfaz de la ruta por defecto (primera línea de /proc/net/route con destino 0).
fn default_iface() -> Option<String> {
    fs::read_to_string("/proc/net/route")
        .ok()?
        .lines()
        .skip(1)
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .find(|f| f.get(1) == Some(&"00000000"))
        .map(|f| f[0].to_string())
}

/// Calidad wifi 0..70 de /proc/net/wireless (None si la interfaz no es wifi).
fn wifi_quality(iface: &str) -> Option<u32> {
    let text = fs::read_to_string("/proc/net/wireless").ok()?;
    text.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .find(|f| f.first() == Some(&format!("{iface}:").as_str()))
        .and_then(|f| f.get(2)?.trim_end_matches('.').parse::<f32>().ok())
        .map(|q| q as u32)
}

impl Network {
    pub fn new(cx: &mut Context<Self>) -> Self {
        poll(
            cx,
            "net",
            Duration::from_secs(3),
            || match default_iface() {
                None => NET_OFF,
                Some(iface) => match wifi_quality(&iface) {
                    Some(q) => NET_WIFI[level((q * 100 / 70).min(100), 5)],
                    None => NET_ETH,
                },
            },
            |this: &mut Self, v, cx| {
                this.icon = v;
                cx.notify();
            },
        );
        Network {
            icon: NET_OFF,
            rect: popup::rect(),
            tooltip: popup::text(ip_text),
        }
    }
}

impl Render for Network {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (rect, tooltip) = (self.rect.clone(), self.tooltip.clone());
        popup::tracked(
            div()
                .id("network")
                .cursor_pointer()
                .on_hover(move |h, window, cx| popup::hover(*h, &rect, &tooltip, window, cx))
                .on_mouse_down(MouseButton::Left, {
                    let rect = self.rect.clone();
                    move |_, window, cx| {
                        cx.stop_propagation();
                        popup::toggle_panel(&rect, window, cx);
                    }
                })
                .child(icon(self.icon, self.icon != NET_OFF, cx)),
            self.rect.clone(),
        )
    }
}
