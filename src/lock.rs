//! Pantalla de bloqueo con ext-session-lock (gpui_platform_linux parcheado: vendor/).
//!
//! Una ventana LayerShell con el namespace `gpui-session-lock` se convierte en superficie
//! de bloqueo: el compositor bloquea la sesión al crearla y solo la desbloquea cuando la
//! ventana se cierra limpiamente. Si el proceso muere sin cerrarla, la sesión sigue
//! bloqueada (Hyprland muestra su pantalla de "bloqueo muerto").
//!
//!   gpui-shell lock-test   bloquea, cuenta 5 s y desbloquea sola (prueba del parche)

use crate::{bar::FONT, theme::Theme};
use gpui::{
    App, Bounds, Context, FontWeight, Hsla, IntoElement, Render, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, div, layer_shell::*, point, prelude::*, px, size,
};
use gpui_platform::application;
use std::time::{Duration, Instant};

/// Debe coincidir con SESSION_LOCK_NAMESPACE de vendor/gpui_platform_linux.
const NAMESPACE: &str = "gpui-session-lock";
const TEST_SECS: u64 = 5;

/// Un pánico nunca debe desbloquear: el desenrollado soltaría la superficie y con ella el
/// bloqueo. Abortar deja la sesión bloqueada, que es lo seguro.
pub fn abort_on_panic() {
    std::panic::set_hook(Box::new(|info| {
        eprintln!("gpui-shell lock: pánico ({info}); aborto sin desbloquear");
        std::process::abort();
    }));
}

/// Una sola instancia de `name` (el bloqueo, el servicio). En el bloqueo: un segundo `gpui-shell lock` sale sin hacer nada (el
/// compositor rechazaría su bloqueo y se quedaría sin pantalla). El candado es un flock
/// sobre $XDG_RUNTIME_DIR/<name>; se suelta solo al morir el proceso.
pub fn single_instance(name: &str) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let file = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(dir.join(name)).ok()?;
    let ok = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    ok.then_some(file)
}

/// Opciones de la ventana de bloqueo (el tamaño lo decide el compositor: la pantalla).
pub fn lock_window_options() -> WindowOptions {
    WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: size(px(0.), px(0.)) })),
        app_id: Some("gpui-shell-lock".to_string()),
        window_background: WindowBackgroundAppearance::Opaque,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: NAMESPACE.to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            ..Default::default()
        }),
        ..Default::default()
    }
}

struct LockTest {
    start: Instant,
}

impl Render for LockTest {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>().clone();
        let left = TEST_SECS.saturating_sub(self.start.elapsed().as_secs());
        window.request_animation_frame();
        div()
            .size_full()
            .bg(gpui::black())
            .font_family(FONT)
            .text_color(t.fg)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(div().text_size(px(30.)).font_weight(FontWeight::EXTRA_BOLD).text_color(t.accent).child("\u{F033E} Session locked"))
            .child(div().text_size(px(14.)).child(format!("ext-session-lock test · unlocking in {left} s")))
            .child(div().text_size(px(11.)).text_color(Hsla { a: 0.7, ..t.gray }).child("If it does not unlock: Ctrl+Alt+F3 and follow Hyprland's instructions"))
    }
}

/// `gpui-shell lock-test`.
pub fn run_test() -> i32 {
    abort_on_panic();
    application().run(|cx: &mut App| {
        Theme::init(cx);
        let task = cx.open_window(lock_window_options(), |_, cx| cx.new(|_| LockTest { start: Instant::now() }));
        cx.spawn(async move |cx| {
            let handle = match task.await {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("gpui-shell lock-test: no pude bloquear: {e}");
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            cx.background_executor().timer(Duration::from_secs(TEST_SECS)).await;
            // Cerrar la ventana = destruir la superficie = unlock_and_destroy.
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            // Dar tiempo a que el unlock llegue al compositor antes de salir.
            cx.background_executor().timer(Duration::from_millis(400)).await;
            eprintln!("gpui-shell lock-test: desbloqueado");
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    0
}

/// reveal.lua (~/.config/hypr/modules) cargado en Hyprland: las ventanas se desvanecen
/// al bloquear y vuelven al desbloquear. Lo decide `conceal_then`.
// ---------------------------------------------------------------- Fundido de las ventanas

// Al bloquear las ventanas se desvanecen y al desbloquear vuelven, igual en cualquier
// compositor (Hyprland, niri...): encima de ellas y debajo de la barra, un velo con el
// fondo de pantalla aparece y desaparece.

/// Al bloquear: lo que tardan las ventanas en desvanecerse antes de que entre el bloqueo.
const CONCEAL_MS: u64 = 300;
/// Al desbloquear: lo que tardan en volver a ser opacas.
const REVEAL_MS: u64 = 550;

/// El velo: el fondo de pantalla (la misma copia que muestra el bloqueo, nítida) con una
/// opacidad que va de `from` a `to` en `ms`.
struct Veil {
    img: Option<std::sync::Arc<gpui::RenderImage>>,
    from: f32,
    to: f32,
    start: Instant,
    ms: u64,
}

impl Veil {
    fn alpha(&self) -> f32 {
        let t = (self.start.elapsed().as_secs_f32() * 1000. / self.ms.max(1) as f32).min(1.);
        // Suave en los dos extremos.
        let e = t * t * (3. - 2. * t);
        self.from + (self.to - self.from) * e
    }

    fn fade(&mut self, to: f32, ms: u64, cx: &mut Context<Self>) {
        self.from = self.alpha();
        self.to = to;
        self.ms = ms;
        self.start = Instant::now();
        cx.notify();
    }
}

impl Render for Veil {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let a = self.alpha();
        if (a - self.to).abs() > 1e-3 {
            window.request_animation_frame();
        }
        // El velo respeta la zona de la barra (arriba): la imagen se coloca a tamaño de
        // pantalla, subida lo que mide esa franja, para que coincida con el fondo real.
        let vp = window.viewport_size();
        let screen = window.display(cx).map(|d| d.bounds().size).unwrap_or(vp);
        let dy = (screen.height - vp.height).max(px(0.));
        let bg = cx.global::<Theme>().bg;
        div().size_full().relative().overflow_hidden().child(match self.img.clone() {
            Some(i) => div()
                .absolute()
                .top(-dy)
                .left(px(0.))
                .w(screen.width)
                .h(screen.height)
                .opacity(a)
                .child(gpui::img(i).size_full().object_fit(gpui::ObjectFit::Cover))
                .into_any_element(),
            None => div().absolute().size_full().bg(Hsla { a, ..bg }).into_any_element(),
        })
    }
}

thread_local! {
    static VEIL_WINDOW: std::cell::RefCell<Option<gpui::WindowHandle<Veil>>> = const { std::cell::RefCell::new(None) };
}

fn veil() -> Option<gpui::WindowHandle<Veil>> {
    VEIL_WINDOW.with(|v| *v.borrow())
}

/// Bloquear: el velo con `wallpaper` (la copia del fondo que usa el bloqueo) cubre las
/// ventanas y después llama a `then`, que abre el bloqueo.
pub fn conceal_then(cx: &mut App, wallpaper: Option<std::path::PathBuf>, then: impl FnOnce(&mut App) + 'static) {
    let img = wallpaper.as_deref().and_then(crate::greeter::backend::render_image);
    let task = cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: size(px(0.), px(0.)) })),
            app_id: Some("gpui-shell".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            focus: false,
            kind: WindowKind::LayerShell(LayerShellOptions {
                // Fuera de "gpui-shell*": las reglas de blur de esas capas taparían las ventanas.
                namespace: "gpui-veil".to_string(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::RIGHT | Anchor::BOTTOM | Anchor::LEFT,
                // Respeta la zona de la barra: la barra queda a la vista, como en Hyprland.
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |_, cx| cx.new(|_| Veil { img, from: 0., to: 1., start: Instant::now(), ms: CONCEAL_MS }),
    );
    cx.spawn(async move |cx| {
        match task.await {
            Ok(handle) => {
                VEIL_WINDOW.with(|v| *v.borrow_mut() = Some(handle));
                // El velo ya está en pantalla: que se complete el fundido y luego el bloqueo.
                let _ = handle.update(cx, |veil, _, cx| veil.fade(1., CONCEAL_MS, cx));
                cx.background_executor().timer(Duration::from_millis(CONCEAL_MS)).await;
            }
            Err(e) => eprintln!("gpui-shell lock: sin velo ({e}); bloqueo sin fundido"),
        }
        let _ = cx.update(then);
    })
    .detach();
}

/// Desbloquear: se cierran las superficies de bloqueo (al cerrarse la última se suelta el
/// bloqueo) y el velo, ya opaco debajo, se desvanece; después el programa termina.
pub fn unlock(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let veil = veil();
        let veil_id = veil.map(|v| gpui::AnyWindowHandle::from(v).window_id());
        for w in cx.windows() {
            if Some(w.window_id()) != veil_id {
                let _ = w.update(cx, |_, window, _| window.remove_window());
            }
        }
        if let Some(veil) = veil {
            let _ = veil.update(cx, |v, _, cx| v.fade(0., REVEAL_MS, cx));
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(REVEAL_MS + 50)).await;
                let _ = cx.update(|cx| {
                    let _ = veil.update(cx, |_, window, _| window.remove_window());
                    cx.quit();
                });
            })
            .detach();
        }
    });
}
