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

/// Un solo bloqueo a la vez: un segundo `gpui-shell lock` sale sin hacer nada (el
/// compositor rechazaría su bloqueo y se quedaría sin pantalla). El candado es un flock
/// sobre $XDG_RUNTIME_DIR/gpui-shell-lock; se suelta solo al morir el proceso.
pub fn single_instance() -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let file = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(dir.join("gpui-shell-lock")).ok()?;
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
