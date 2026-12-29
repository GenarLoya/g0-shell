//! g0-shell — la shell del escritorio, en GPUI.
//!
//! Sin argumentos es el servicio que levanta y vigila todo (service.rs). `g0-shell bar`
//! es la barra superior: superficie layer-shell anclada arriba de borde a borde, con namespace "g0-shell"
//! (Hyprland le aplica blur: ~/.config/hypr/modules/g0-shell.lua).

mod bar;
mod dot;
mod elephant;
mod greeter;
mod help;
mod icons;
mod install;
mod launcher;
mod liquid;
mod lock;
mod modules;
mod net;
mod night;
mod notify;
mod pam;
mod panel;
mod popup;
mod screenshot;
mod service;
mod shared;
mod splash;
mod source;
mod theme;
mod themegen;
mod update;
mod wallpaper;
mod walls;
mod widgets;

use gpui::{
    App, Bounds, Size, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    layer_shell::*, point, prelude::*, px,
};
use gpui_platform::application;

/// Socket de órdenes: `g0-shell panel [main|wifi|bluetooth]`, `g0-shell walls` o
/// `g0-shell launcher [modo]` habla con la barra que
/// está en marcha (atajos de Hyprland).
fn socket_path() -> std::path::PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    std::path::PathBuf::from(dir).join("g0-shell.sock")
}

fn send_command(args: &[String]) -> ! {
    use std::io::Write;
    let line = args.join(" ");
    match std::os::unix::net::UnixStream::connect(socket_path()) {
        Ok(mut s) => {
            let _ = writeln!(s, "{line}");
            std::process::exit(0)
        }
        Err(e) => {
            eprintln!("g0-shell is not running: {e}");
            std::process::exit(1)
        }
    }
}

/// Escucha órdenes en el socket y las aplica en el hilo de la interfaz.
fn listen(cx: &mut App) {
    use futures::StreamExt;
    use std::io::BufRead;
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let Ok(listener) = std::os::unix::net::UnixListener::bind(&path) else {
        log::warn!("could not create {}", path.display());
        return;
    };
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<String>();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            if std::io::BufReader::new(stream).read_line(&mut line).is_ok() {
                let _ = tx.unbounded_send(line.trim().to_string());
            }
        }
    });
    cx.spawn(async move |cx| {
        while let Some(line) = rx.next().await {
            let mut words = line.split_whitespace();
            match words.next() {
                Some("panel") => {
                    if let Some(view) = panel::View::parse(words.next().unwrap_or("")) {
                        cx.update(|cx| popup::command_panel(view, cx));
                    }
                }
                // Luz nocturna (night.rs).
                Some("nightlight") => {
                    let arg = words.next().unwrap_or("").to_string();
                    cx.update(|cx| night::command(&arg, cx));
                }
                // Selector de fondos (walls.rs).
                Some("walls") => cx.update(walls::toggle),
                // Captura de pantalla con editor (screenshot.rs).
                Some("screenshot") => cx.update(screenshot::toggle),
                // Fondo de pantalla (wallpaper.rs): la ruta puede llevar espacios.
                Some("wallpaper") => {
                    let args = line["wallpaper".len()..].trim().to_string();
                    cx.update(|cx| wallpaper::command(&args, cx));
                }
                // Prueba del launcher sin tomar el teclado (se cierra sola).
                Some("launcher-peek") => {
                    let mode = words.next().map(str::to_string);
                    cx.update(|cx| launcher::peek(mode, cx));
                }
                // Ensayo de una animación de apagado (sin ejecutar nada).
                Some("launcher-fx") => {
                    let name = words.next().unwrap_or("").to_string();
                    cx.update(|cx| launcher::preview_fx(&name, cx));
                }
                // Launcher (launcher.rs): `launcher [clipboard|menus:power|…]`.
                Some("launcher") => {
                    let mode = words.next().map(str::to_string);
                    cx.update(|cx| launcher::toggle(mode, cx));
                }
                _ => {}
            }
        }
    })
    .detach();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `g0-shell help`, `g0-shell <orden> --help` y las órdenes que no existen (help.rs).
    if let Some(code) = help::handle(&args) {
        std::process::exit(code);
    }
    // Una vista mal escrita se perdería en silencio al otro lado del socket.
    if args.first().is_some_and(|a| a == "panel") && args.get(1).is_some_and(|v| panel::View::parse(v).is_none()) {
        eprintln!("usage: g0-shell panel [main|wifi|bluetooth]");
        std::process::exit(1);
    }
    // `g0-shell theme …`: el generador del tema, sin hablar con la barra.
    if args.first().is_some_and(|a| a == "theme") {
        std::process::exit(themegen::cli(&args[1..]));
    }
    // `g0-shell dot …`: git sobre los dotfiles. `g0-shell install`: prepara la máquina.
    if args.first().is_some_and(|a| a == "dot") {
        std::process::exit(dot::cli(&args[1..]));
    }
    if args.first().is_some_and(|a| a == "install") {
        std::process::exit(install::cli(&args[1..]));
    }
    // `g0-shell update`: reinstala el binario desde GitHub (update.rs).
    if args.first().is_some_and(|a| a == "update") {
        std::process::exit(update::cli(&args[1..]));
    }
    // `g0-shell lock [--demo]`: pantalla de bloqueo (greeter/ + lock.rs + pam.rs).
    if args.first().is_some_and(|a| a == "lock") {
        std::process::exit(greeter::run_lock(&args[1..]));
    }
    // `g0-shell lock-test`: prueba del bloqueo (lock.rs): bloquea 5 s y desbloquea sola.
    if args.first().is_some_and(|a| a == "lock-test") {
        std::process::exit(lock::run_test());
    }
    // `g0-shell splash`: pantalla de carga al iniciar sesión (splash.rs).
    if args.first().is_some_and(|a| a == "splash") {
        std::process::exit(splash::run());
    }
    // `g0-shell greeter [--demo]`: pantalla de inicio de sesión (greeter/).
    if args.first().is_some_and(|a| a == "greeter") {
        std::process::exit(greeter::run(&args[1..]));
    }
    // `g0-shell`: el servicio, que levanta y vigila todo, barra incluida (service.rs).
    if args.is_empty() {
        std::process::exit(service::run());
    }
    // `g0-shell restart`: cierra servicio y barra y los vuelve a arrancar.
    if args == ["restart"] {
        std::process::exit(service::restart());
    }
    // `g0-shell bar`: la barra, sola. El resto son órdenes para la que está en marcha.
    if args.first().is_some_and(|a| a == "wallpaper") {
        match wallpaper::cli_args(&args) {
            Ok(args) => send_command(&args),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    if args.first().is_some_and(|a| a == "nightlight") {
        if let Some(code) = night::cli(&args[1..]) {
            std::process::exit(code);
        }
    }
    if args != ["bar"] {
        send_command(&args);
    }
    // Nombres de mes/día del reloj según LC_TIME del entorno.
    unsafe { libc::setlocale(libc::LC_TIME, c"".as_ptr()) };

    application().run(|cx: &mut App| {
        theme::Theme::init(cx);
        wallpaper::init(cx);
        net::init(cx);
        night::init(cx);
        notify::init(cx);
        listen(cx);

        let handle = cx.open_window(
            WindowOptions {
                titlebar: None,
                // Ancho 0 + anclaje izquierda/derecha = el compositor la estira de borde a borde.
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(0.), px(0.)),
                    size: Size::new(px(0.), px(bar::HEIGHT)),
                })),
                app_id: Some("g0-shell".to_string()),
                window_background: WindowBackgroundAppearance::Transparent,
                kind: WindowKind::LayerShell(LayerShellOptions {
                    namespace: "g0-shell".to_string(),
                    layer: Layer::Top,
                    anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                    exclusive_zone: Some(px(bar::HEIGHT)),
                    keyboard_interactivity: KeyboardInteractivity::None,
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(bar::Bar::new),
        );

        // Depuración: G0_SHELL_DEBUG_PANEL="x0,x1" abre el panel al arrancar como si se
        // hubiera pulsado un módulo entre esas x (para probarlo sin ratón).
        let debug = std::env::var("G0_SHELL_DEBUG_PANEL").ok().and_then(|v| {
            let (a, b) = v.split_once(',')?;
            Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?))
        });
        cx.spawn(async move |cx| {
            let Ok(handle) = handle.await else { return };
            cx.update(|cx| popup::register_bar(handle.into(), cx));
            let Some((x0, x1)) = debug else { return };
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            let _ = handle.update(cx, |_, window, cx| {
                let rect = popup::rect();
                rect.set(gpui::Bounds::from_corners(point(px(x0), px(0.)), point(px(x1), px(bar::HEIGHT))));
                popup::toggle_panel(&rect, window, cx);
            });
            // G0_SHELL_DEBUG_PANEL_KILL=ms: lo destruye tras ese tiempo (simula popup_done).
            if let Some(ms) = std::env::var("G0_SHELL_DEBUG_PANEL_KILL").ok().and_then(|v| v.parse().ok()) {
                cx.background_executor().timer(std::time::Duration::from_millis(ms)).await;
                cx.update(popup::debug_destroy_menu);
            }
        })
        .detach();
    });
}
