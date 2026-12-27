//! Visualizador de audio en la gota del centro: mientras suena algo, la gota se ensancha
//! y a los dos lados de los workspaces suben desde el fondo de la gota barras de
//! frecuencia redondeadas arriba (en espejo: graves junto a los puntos, agudos hacia
//! fuera). Con silencio bajan y la gota vuelve a su tamaño.
//!
//! Audio: `pw-record` captura el monitor de la salida por defecto (lo que suena) en mono
//! f32 a 44,1 kHz; cada ~33 ms se calcula la energía de `BANDS` bandas logarítmicas con
//! Goertzel sobre una ventana de Hann. Si pw-record muere, se reintenta.

use crate::{source::watch, theme::Theme};
use gpui::{AnyView, Context, Hsla, IntoElement, Render, Window, div, prelude::*, px};
use std::{
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const RATE: f32 = 44100.;
/// Muestras por análisis (ventana) y por actualización (~33 ms).
const WINDOW: usize = 2048;
const HOP: usize = 1470;
/// Bandas por lado y su rango.
const BANDS: usize = 10;
const F_LO: f32 = 50.;
const F_HI: f32 = 9000.;
/// Por debajo de este nivel (RMS) es silencio; tras `QUIET` de silencio se recoge.
const SILENCE: f32 = 2e-4;
const QUIET: Duration = Duration::from_millis(1500);
/// Barras: ancho, separación y alto máximo (la gota mide crate::bar::HEIGHT).
const BAR_W: f32 = 4.;
const BAR_GAP: f32 = 3.;
const LEVEL_MAX: f32 = 16.;
/// Del fondo de la gota (su borde) a la base de las barras.
const BOTTOM: f32 = 3.;

/// Niveles 0..=1 por banda, o `None` si hay silencio.
type Levels = Option<[f32; BANDS]>;

fn analyze(buf: &[f32], hann: &[f32], freqs: &[f32; BANDS]) -> Levels {
    let rms = (buf.iter().map(|x| x * x).sum::<f32>() / buf.len() as f32).sqrt();
    if rms < SILENCE {
        return None;
    }
    let mut out = [0.; BANDS];
    for (o, f) in out.iter_mut().zip(freqs) {
        // Goertzel en la frecuencia central de la banda.
        let w = 2. * std::f32::consts::PI * f / RATE;
        let c = 2. * w.cos();
        let (mut s1, mut s2) = (0f32, 0f32);
        for (x, h) in buf.iter().zip(hann) {
            let s = x * h + c * s1 - s2;
            s2 = s1;
            s1 = s;
        }
        let power = (s1 * s1 + s2 * s2 - c * s1 * s2).max(0.);
        let mag = power.sqrt() / (WINDOW as f32 / 4.);
        // A dB y a 0..1 (de -55 dB a -5 dB), realzando los agudos 1,5 dB por octava
        // (la música tiene mucha más energía en los graves).
        let db = 20. * (mag + 1e-9).log10() + 1.5 * (f / F_LO).log2();
        *o = ((db + 55.) / 50.).clamp(0., 1.);
    }
    Some(out)
}

/// Hilo del audio: lanza pw-record y manda niveles mientras haya alguien escuchando.
fn capture(tx: crate::source::Tx<Levels>) {
    let hann: Vec<f32> = (0..WINDOW)
        .map(|i| 0.5 - 0.5 * (2. * std::f32::consts::PI * i as f32 / (WINDOW - 1) as f32).cos())
        .collect();
    let freqs: [f32; BANDS] = std::array::from_fn(|i| F_LO * (F_HI / F_LO).powf(i as f32 / (BANDS - 1) as f32));
    if std::env::var_os("GPUI_SHELL_VIZ_DEMO").is_some() {
        return demo(tx, &hann, &freqs);
    }
    loop {
        if tx.is_closed() {
            return;
        }
        let child = Command::new("pw-record")
            .args(["--raw", "-P", "{ stream.capture.sink = true node.name = gpui-shell-visualizer }"])
            .args(["--rate", "44100", "--channels", "1", "--format", "f32", "--latency", "20ms", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else {
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        let mut out = child.stdout.take().expect("stdout");
        let mut ring = vec![0f32; WINDOW];
        let mut bytes = vec![0u8; HOP * 4];
        let mut was_quiet = true;
        while out.read_exact(&mut bytes).is_ok() {
            ring.rotate_left(HOP);
            for (dst, b) in ring[WINDOW - HOP..].iter_mut().zip(bytes.chunks_exact(4)) {
                *dst = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
            let levels = analyze(&ring, &hann, &freqs);
            // En silencio, un solo aviso (no despertar a la barra 30 veces por segundo).
            if levels.is_none() && was_quiet {
                continue;
            }
            was_quiet = levels.is_none();
            if tx.unbounded_send(levels).is_err() {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Prueba sin altavoces (GPUI_SHELL_VIZ_DEMO=1): bombo a 2 Hz, un barrido de 200 Hz a
/// 6 kHz y ruido, por el mismo análisis que el audio de verdad.
fn demo(tx: crate::source::Tx<Levels>, hann: &[f32], freqs: &[f32; BANDS]) {
    let mut ring = vec![0f32; WINDOW];
    let (mut n, mut seed) = (0u64, 12345u32);
    loop {
        ring.rotate_left(HOP);
        for dst in ring[WINDOW - HOP..].iter_mut() {
            let t = n as f32 / RATE;
            n += 1;
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5;
            let kick = (-(t * 2.).fract() * 9.).exp() * (2. * std::f32::consts::PI * 60. * t).sin();
            let sweep_f = 200. * 30f32.powf((t / 4.).fract());
            let sweep = 0.2 * (2. * std::f32::consts::PI * sweep_f * t).sin();
            *dst = 0.5 * kick + sweep + 0.02 * noise;
        }
        if tx.unbounded_send(analyze(&ring, hann, freqs)).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_secs_f32(HOP as f32 / RATE));
    }
}

pub struct Visualizer {
    workspaces: AnyView,
    /// Lo último que llegó del audio y lo que se dibuja (suavizado).
    target: [f32; BANDS],
    shown: [f32; BANDS],
    /// Cuándo sonó algo por última vez.
    last_sound: Option<Instant>,
    /// 0..=1: cuánto se ha abierto la gota.
    presence: f32,
    last_frame: Option<Instant>,
}

impl Visualizer {
    pub fn new(workspaces: AnyView, cx: &mut Context<Self>) -> Self {
        watch(cx, "visualizer", capture, |this: &mut Self, levels, cx| {
            match levels {
                Some(l) => {
                    this.target = l;
                    this.last_sound = Some(Instant::now());
                }
                None => this.target = [0.; BANDS],
            }
            cx.notify();
        });
        Visualizer {
            workspaces,
            target: [0.; BANDS],
            shown: [0.; BANDS],
            last_sound: None,
            presence: 0.,
            last_frame: None,
        }
    }

    /// Avanza la animación; `true` si hay que seguir pidiendo fotogramas.
    fn step(&mut self) -> bool {
        let now = Instant::now();
        let dt = self.last_frame.map(|t| (now - t).as_secs_f32()).unwrap_or(0.).min(0.05);
        self.last_frame = Some(now);
        let playing = self.last_sound.is_some_and(|t| t.elapsed() < QUIET);
        // La gota se abre rápido y se recoge algo más despacio.
        let goal = if playing { 1. } else { 0. };
        let speed = if playing { 5. } else { 3. };
        self.presence += (goal - self.presence) * (1. - (-speed * dt).exp());
        if (goal - self.presence).abs() < 0.002 {
            self.presence = goal;
        }
        let mut moving = self.presence != goal;
        for (s, t) in self.shown.iter_mut().zip(self.target) {
            // Sube enseguida y cae como una gota que se escurre.
            let k = if t > *s { 1. - (-28. * dt).exp() } else { 1. - (-7. * dt).exp() };
            *s += (t - *s) * k;
            if (t - *s).abs() > 0.004 {
                moving = true;
            }
        }
        if !moving {
            self.last_frame = None;
        }
        moving || playing
    }
}

impl Render for Visualizer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.step() {
            window.request_animation_frame();
        }
        let accent = cx.global::<Theme>().accent;
        let ease = 1. - (1. - self.presence).powi(3);
        // Un lado: las barras en orden desde los puntos hacia fuera (`outward_right`) o al
        // revés; el ancho crece con la presencia y las recorta mientras se abre.
        let side = |outward_right: bool| {
            let mut bars: Vec<_> = self
                .shown
                .iter()
                .map(|v| {
                    let v = v * ease;
                    // Al menos el ancho: así la punta siempre es un semicírculo.
                    let h = BAR_W + (LEVEL_MAX - BAR_W) * v;
                    div()
                        .flex_none()
                        .relative()
                        .w(px(BAR_W))
                        .h(px(crate::bar::HEIGHT))
                        .child(
                            div()
                                .absolute()
                                .bottom(px(BOTTOM))
                                .w_full()
                                .h(px(h))
                                .rounded_t(px(BAR_W / 2.))
                                .rounded_b(px(1.))
                                .bg(Hsla { a: (0.4 + 0.6 * v) * ease, ..accent }),
                        )
                })
                .collect();
            if !outward_right {
                bars.reverse();
            }
            let full = BANDS as f32 * (BAR_W + BAR_GAP);
            div()
                .flex_none()
                .h(px(crate::bar::HEIGHT))
                .w(px(full * ease))
                .overflow_hidden()
                .flex()
                .justify_center()
                .gap(px(BAR_GAP))
                .children(bars)
        };
        div().flex().items_center().child(side(false)).child(self.workspaces.clone()).child(side(true))
    }
}
