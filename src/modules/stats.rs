//! Estadísticas de la barra: CPU, memoria, GPU (si la hay) y disco, siempre a la vista.
//!
//! Clic: tarjeta con la gráfica de los últimos minutos, una línea por estadística (con
//! el área de debajo sombreada) y la leyenda con los valores actuales. La historia se
//! muestrea aquí cada `EVERY`, aunque la gráfica esté cerrada, para tenerla al abrirla.
//! El disco apenas cambia en minutos: va fuera de la gráfica, en una barra propia debajo.

use crate::{
    modules::system::{Cpu, Disk, DiskUsage, Memory},
    popup::{self, Content, Rect},
    shared::Shared,
    source::{level, poll},
    theme::Theme,
    widgets::{ring, status},
};
use gpui::{
    Context, Entity, Hsla, IntoElement, MouseButton, PathBuilder, Render, Window, canvas, div, point, prelude::*, px,
};
use std::{collections::VecDeque, path::PathBuf, time::Duration};

/// Cada cuánto se toma una muestra y cuántas se guardan (90 × 2 s = 3 min).
const EVERY: Duration = Duration::from_secs(2);
const SAMPLES: usize = 90;
/// Tamaño de la gráfica.
const GRAPH_W: f32 = 300.;
const GRAPH_H: f32 = 110.;
/// Grosor de la barra del disco.
const DISK_H: f32 = 8.;
const GPU_ICON: &str = "\u{F08AE}";

/// Uso de la GPU (amdgpu: gpu_busy_percent en sysfs; otras no lo exponen así).
fn gpu_busy_path() -> Option<PathBuf> {
    std::fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .map(|e| e.path().join("device/gpu_busy_percent"))
        .find(|p| p.is_file())
}

fn read_pct(path: &PathBuf) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[derive(Clone, Copy, Default)]
struct Sample {
    cpu: f32,
    mem: f32,
    gpu: Option<f32>,
}

pub struct Stats {
    cpu: Entity<Cpu>,
    mem: Entity<Memory>,
    disk: Entity<Disk>,
    /// `None` si no hay GPU legible.
    gpu: Option<u32>,
    has_gpu: bool,
    history: VecDeque<Sample>,
    rect: Rect,
    graph: Content,
}

impl Stats {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let s = cx.global::<Shared>();
        let (cpu, mem, disk) = (s.cpu.clone(), s.mem.clone(), s.disk.clone());
        let gpu_path = gpu_busy_path();
        let has_gpu = gpu_path.is_some();
        if let Some(path) = gpu_path {
            poll(cx, "gpu", EVERY, move || read_pct(&path), |this: &mut Self, v, cx| {
                this.gpu = v;
                cx.notify();
            });
        }
        // Muestreo de la historia.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(EVERY).await;
                let alive = this.update(cx, |this, cx| {
                    let sample = Sample {
                        cpu: this.cpu.read(cx).pct as f32,
                        mem: this.mem.read(cx).used.0 as f32,
                        gpu: this.has_gpu.then(|| this.gpu.unwrap_or(0) as f32),
                    };
                    if this.history.len() == SAMPLES {
                        this.history.pop_front();
                    }
                    this.history.push_back(sample);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Depuración: G0_SHELL_DEBUG_STATS=s abre la gráfica sola tras s segundos (para
        // probarla sin ratón, con historia ya tomada).
        if let Some(secs) = std::env::var("G0_SHELL_DEBUG_STATS").ok().and_then(|v| v.parse::<u64>().ok()) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(secs)).await;
                let _ = cx.update(|cx| {
                    let Some(bar) = popup::bar(cx) else { return eprintln!("debug stats: no bar") };
                    let Ok((rect, graph)) = this.read_with(cx, |s, _| (s.rect.clone(), s.graph.clone())) else {
                        return eprintln!("debug stats: no entity");
                    };
                    eprintln!("debug stats: opening on {:?}", rect.get());
                    if let Err(e) = bar.update(cx, |_, window, cx| popup::pin(&rect, &graph, window, cx)) {
                        eprintln!("debug stats: {e}");
                    }
                });
            })
            .detach();
        }
        let me = cx.entity();
        Stats {
            cpu,
            mem,
            disk,
            gpu: None,
            has_gpu,
            history: VecDeque::with_capacity(SAMPLES),
            rect: popup::rect(),
            graph: Content::new(move |cx| {
                let stats = me.clone();
                cx.new(|cx| Graph::new(stats, cx)).into()
            })
            .liquid(),
        }
    }
}

impl Render for Stats {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>();
        let gpu = self.has_gpu.then(|| {
            let pct = self.gpu.unwrap_or(0);
            status(
                Some(GPU_ICON),
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(ring(pct, t.ramp_color(&t.cpu, level(pct, 11))))
                    .child(format!("{pct}%")),
                cx,
            )
        });
        let (rect, graph) = (self.rect.clone(), self.graph.clone());
        popup::tracked(
            div()
                .id("stats")
                .flex()
                .items_center()
                .gap(px(14.))
                .cursor_pointer()
                .child(self.mem.clone())
                .child(self.cpu.clone())
                .children(gpu)
                .child(self.disk.clone())
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    // Que el clic no llegue a la barra (que cerraría la gráfica recién abierta).
                    cx.stop_propagation();
                    popup::pin(&rect, &graph, window, cx);
                }),
            self.rect.clone(),
        )
    }
}

// ---------------------------------------------------------------- Gráfica

struct Graph {
    stats: Entity<Stats>,
}

impl Graph {
    fn new(stats: Entity<Stats>, cx: &mut Context<Self>) -> Self {
        cx.observe(&stats, |_, _, cx| cx.notify()).detach();
        Graph { stats }
    }
}

/// Línea de una serie (0..=100) de derecha a izquierda (la muestra más nueva a la
/// derecha) y el área de debajo.
fn paint_series(window: &mut Window, o: gpui::Point<gpui::Pixels>, values: &[f32], color: Hsla) {
    if values.len() < 2 {
        return;
    }
    let step = GRAPH_W / (SAMPLES - 1) as f32;
    let x0 = GRAPH_W - step * (values.len() - 1) as f32;
    let pt = |i: usize, v: f32| point(o.x + px(x0 + step * i as f32), o.y + px(GRAPH_H * (1. - v.clamp(0., 100.) / 100.)));
    let mut area = PathBuilder::fill();
    area.move_to(point(o.x + px(x0), o.y + px(GRAPH_H)));
    for (i, v) in values.iter().enumerate() {
        area.line_to(pt(i, *v));
    }
    area.line_to(point(o.x + px(GRAPH_W), o.y + px(GRAPH_H)));
    area.close();
    if let Ok(path) = area.build() {
        window.paint_path(path, Hsla { a: 0.12, ..color });
    }
    let mut line = PathBuilder::stroke(px(1.6));
    line.move_to(pt(0, values[0]));
    for (i, v) in values.iter().enumerate().skip(1) {
        line.line_to(pt(i, *v));
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, color);
    }
}

/// Bytes en GiB o TiB, como `df -h`.
fn size(bytes: u64) -> String {
    let gib = bytes as f64 / (1u64 << 30) as f64;
    if gib >= 1024. { format!("{:.1}T", gib / 1024.) } else { format!("{gib:.0}G") }
}

/// Sección del disco: nombre, valores y barra de ocupación (roja si queda poco).
fn disk_section(u: DiskUsage, t: &Theme) -> impl IntoElement {
    let pct = u.pct();
    let color = if pct >= 90 { t.red } else { t.orange };
    // Mínimo visible: que un disco casi vacío no parezca una barra sin dibujar.
    let fill = (GRAPH_W * pct.min(100) as f32 / 100.).max(DISK_H);
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .pt(px(10.))
        .border_t_1()
        .border_color(t.border())
        .child(
            div()
                .flex()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(div().text_color(t.gray).child("Disk"))
                        .child(format!("{pct}% · {} / {}", size(u.used), size(u.used + u.free))),
                )
                .child(div().text_color(t.gray).child(format!("{} free", size(u.free)))),
        )
        .child(
            div()
                .w(px(GRAPH_W))
                .h(px(DISK_H))
                .rounded_full()
                .bg(Hsla { a: 0.2, ..color })
                .child(div().w(px(fill)).h_full().rounded_full().bg(color)),
        )
}

impl Render for Graph {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>().clone();
        let s = self.stats.read(cx);
        let (cpu_c, mem_c, gpu_c) = (t.accent, t.blue, t.green);
        let cpu: Vec<f32> = s.history.iter().map(|h| h.cpu).collect();
        let mem: Vec<f32> = s.history.iter().map(|h| h.mem).collect();
        let gpu: Vec<f32> = s.history.iter().filter_map(|h| h.gpu).collect();
        let now_cpu = s.cpu.read(cx).pct;
        let (mem_pct, mem_gib) = s.mem.read(cx).used;
        let now_gpu = s.has_gpu.then(|| s.gpu.unwrap_or(0));
        let disk = s.disk.read(cx).usage;
        let grid = t.border();

        let legend = |color: Hsla, name: &'static str, value: String| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(color))
                .child(div().text_color(t.gray).child(name))
                .child(value)
        };

        div()
            .w(px(GRAPH_W))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .gap(px(16.))
                    .child(legend(cpu_c, "CPU", format!("{now_cpu}%")))
                    .child(legend(mem_c, "RAM", format!("{mem_pct}% · {mem_gib:.1}G")))
                    .when_some(now_gpu, |d, g| d.child(legend(gpu_c, "GPU", format!("{g}%")))),
            )
            .child(
                div().w(px(GRAPH_W)).h(px(GRAPH_H)).child(
                    canvas(
                        |_, _, _| (),
                        move |b, _, window, _| {
                            let o = b.origin;
                            // Rejilla: 25, 50 y 75 %.
                            for k in [0.25, 0.5, 0.75] {
                                let y = o.y + px(GRAPH_H * k);
                                let mut l = PathBuilder::stroke(px(1.));
                                l.move_to(point(o.x, y));
                                l.line_to(point(o.x + px(GRAPH_W), y));
                                if let Ok(path) = l.build() {
                                    window.paint_path(path, grid);
                                }
                            }
                            paint_series(window, o, &gpu, gpu_c);
                            paint_series(window, o, &mem, mem_c);
                            paint_series(window, o, &cpu, cpu_c);
                        },
                    )
                    .size_full(),
                ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(10.))
                    .text_color(t.gray)
                    .child("3 min")
                    .child("now"),
            )
            .children(disk.map(|u| disk_section(u, &t)))
    }
}
