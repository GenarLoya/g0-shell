//! `gpui-shell splash`: pantalla de carga al iniciar sesión.
//!
//! Lo primero del autoarranque de Hyprland. Una capa a pantalla completa, por encima de
//! todo (barra incluida), con el fondo desenfocado y oscurecido del greeter
//! (/var/lib/gpui-greeter, o el color del tema si no existe) y tres puntos que laten.
//! Entra desde negro (el fondo de Hyprland mientras arranca), espera a que el escritorio
//! esté listo (awww con su fondo y la barra en pantalla) y se desvanece sobre él.

use crate::theme::Theme;
use gpui::{
    App, Bounds, Context, Hsla, IntoElement, Render, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, div, layer_shell::*, point, prelude::*, px, size,
};
use gpui_platform::application;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Entrada desde negro y salida sobre el escritorio.
const IN_MS: f32 = 350.;
const OUT_MS: f32 = 600.;
/// Se ve al menos esto (que no sea un parpadeo) y como mucho esto (si algo no arranca).
const MIN: Duration = Duration::from_millis(900);
const MAX: Duration = Duration::from_secs(10);
const SETTLE_MS: u64 = 350;

/// ¿Está el escritorio listo? El fondo puesto (awww) y la barra en pantalla.
fn desktop_ready() -> bool {
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let wallpaper = run("awww", &["query"]).contains("image:");
    let bar = run("hyprctl", &["layers", "-j"]).contains("\"namespace\": \"gpui-shell\"");
    wallpaper && bar
}

struct Splash {
    img: Option<Arc<gpui::RenderImage>>,
    started: Instant,
    /// Cuándo empezó a desvanecerse (el escritorio ya está listo).
    leaving: Option<Instant>,
    ready: Arc<AtomicBool>,
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Render for Splash {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let now = Instant::now();
        if self.leaving.is_none() && self.ready.load(Ordering::Relaxed) && now - self.started >= MIN {
            self.leaving = Some(now);
        }
        let ms = |t: Instant| (now - t).as_secs_f32() * 1000.;
        let fade_in = ease(ms(self.started) / IN_MS);
        let fade_out = self.leaving.map_or(1., |t| 1. - ease(ms(t) / OUT_MS));
        if self.leaving.is_some_and(|t| ms(t) >= OUT_MS + 30.) {
            cx.defer(|cx| cx.quit());
        }
        let t = cx.global::<Theme>();
        let (bg, accent) = (t.bg, t.accent);
        // Mientras entra, desde negro: el fondo del greeter por encima de un negro que
        // se aclara; al salir, todo se desvanece y deja ver el escritorio.
        let scene = fade_in;
        let secs = ms(self.started) / 1000.;
        let dots = (0..3).map(|i| {
            let phase = (secs * 1.6 - i as f32 * 0.18).fract();
            let k = (phase * std::f32::consts::TAU).sin() * 0.5 + 0.5;
            div()
                .size(px(8.))
                .rounded_full()
                .bg(Hsla { a: 0.35 + 0.65 * k, ..accent })
                .mt(px(-4. * k))
        });
        div().size_full().opacity(fade_out).bg(gpui::black()).child(
            div()
                .size_full()
                .relative()
                .opacity(scene)
                .bg(bg)
                .when_some(self.img.clone(), |d, img| {
                    d.child(div().absolute().size_full().child(gpui::img(img).size_full().object_fit(gpui::ObjectFit::Cover)))
                })
                .child(div().absolute().size_full().bg(Hsla { a: 0.45, ..bg }))
                .child(
                    div()
                        .absolute()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .children(dots),
                ),
        )
    }
}

pub fn run() -> i32 {
    let shared = std::path::Path::new(crate::greeter::backend::SHARED_DIR);
    let img = ["wallpaper-blur.png", "wallpaper.png"]
        .iter()
        .map(|f| shared.join(f))
        .find(|p| p.is_file())
        .and_then(|p| crate::greeter::backend::render_image(&p));
    let ready = Arc::new(AtomicBool::new(false));
    {
        // Sondeo en otro hilo: hyprctl y awww tardan unos milisegundos.
        let ready = ready.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            while !desktop_ready() && start.elapsed() < MAX {
                std::thread::sleep(Duration::from_millis(150));
            }
            // Un respiro: que la barra pinte su primer fotograma y awww termine de poner
            // el fondo antes de destapar.
            std::thread::sleep(Duration::from_millis(SETTLE_MS));
            ready.store(true, Ordering::Relaxed);
        });
    }
    application().run(move |cx: &mut App| {
        Theme::init(cx);
        let task = cx.open_window(
            WindowOptions {
                titlebar: None,
                window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: size(px(0.), px(0.)) })),
                app_id: Some("gpui-shell".to_string()),
                window_background: WindowBackgroundAppearance::Transparent,
                focus: false,
                kind: WindowKind::LayerShell(LayerShellOptions {
                    // Fuera de "gpui-shell*" (sin blur) y sin animación de capa (gpui-shell.lua).
                    namespace: "gpui-splash".to_string(),
                    layer: Layer::Overlay,
                    anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT,
                    // Por encima de la barra también.
                    exclusive_zone: Some(px(-1.)),
                    keyboard_interactivity: KeyboardInteractivity::None,
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |_, cx| cx.new(|_| Splash { img, started: Instant::now(), leaving: None, ready }),
        );
        cx.spawn(async move |cx| {
            if let Err(e) = task.await {
                eprintln!("gpui-shell splash: {e}");
                let _ = cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    0
}
