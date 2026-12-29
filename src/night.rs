//! Luz nocturna (protección ocular): menos azul en todas las pantallas.
//!
//! Usa hyprland-ctm-control-v1: el compositor aplica una matriz de color a cada salida, así
//! que no se dibuja nada encima, no gasta y no sale en las capturas. Si la barra se cierra,
//! Hyprland devuelve los colores normales; al arrancar se vuelve a poner lo guardado en
//! $XDG_STATE_HOME/g0-shell/nightlight ("on 45").
//!
//! El gestor del protocolo solo existe mientras está encendida: Hyprland admite uno a la
//! vez, y así apagada no estorba a otros programas (hyprsunset).

use gpui::{App, Global};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry::{self, WlRegistry},
    },
};

mod protocol {
    #![allow(clippy::all, non_upper_case_globals, non_camel_case_types, unused)]
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-ctm-control-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/hyprland-ctm-control-v1.xml");
}
use protocol::hyprland_ctm_control_manager_v1::{self as ctm, HyprlandCtmControlManagerV1 as Manager};

/// Temperaturas de los extremos: intensidad 0 % y 100 %.
const DAY: f64 = 6500.;
const WARM: f64 = 2500.;
const DEFAULT: u32 = 45;
/// Fundido: cambio de intensidad (0..1) por paso.
const FADE_STEP: f64 = 0.03;
const FRAME: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Setting {
    pub on: bool,
    /// Intensidad, 1..=100.
    pub level: u32,
}

impl Setting {
    fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        let on = match words.next()? {
            "on" => true,
            "off" => false,
            _ => return None,
        };
        let level = words.next()?.parse().ok().filter(|l| (1..=100).contains(l))?;
        Some(Setting { on, level })
    }

    /// Lo que resulta de una orden: on, off, toggle o una intensidad.
    fn command(self, arg: &str) -> Option<Self> {
        Some(match arg {
            "on" => Setting { on: true, ..self },
            "off" => Setting { on: false, ..self },
            "" | "toggle" => Setting { on: !self.on, ..self },
            n => match n.trim_end_matches('%').parse::<u32>().ok()? {
                0 => Setting { on: false, ..self },
                level @ 1..=100 => Setting { on: true, level },
                _ => return None,
            },
        })
    }

    fn target(self) -> f64 {
        if self.on { self.level as f64 / 100. } else { 0. }
    }
}

fn file() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::dot::home().join(".local/state"));
    base.join("g0-shell/nightlight")
}

fn load() -> Setting {
    let saved = std::fs::read_to_string(file()).ok().and_then(|t| Setting::parse(&t));
    saved.unwrap_or(Setting { on: false, level: DEFAULT })
}

fn kelvin(intensity: f64) -> f64 {
    DAY - intensity * (DAY - WARM)
}

/// Multiplicadores de rojo, verde y azul (aproximación de Tanner Helland al color de un
/// cuerpo negro), relativos a los de día para que 0 % sea exactamente neutro.
fn rgb(intensity: f64) -> [f64; 3] {
    let raw = |k: f64| {
        let t = k / 100.;
        [99.4708 * t.ln() - 161.1196, 138.5177 * (t - 10.).ln() - 305.0448]
    };
    let (now, day) = (raw(kelvin(intensity)), raw(DAY));
    [1., (now[0] / day[0]).clamp(0., 1.), (now[1] / day[1]).clamp(0., 1.)]
}

// ---------------------------------------------------------------- Wayland

struct Inner {
    setting: Setting,
    /// Intensidad puesta ahora mismo (se acerca a la pedida poco a poco).
    shown: f64,
    fading: bool,
    conn: Option<(Connection, WlRegistry, QueueHandle<Events>)>,
    /// Nombre y versión del gestor en el registro (None: el compositor no lo tiene).
    global: Option<(u32, u32)>,
    manager: Option<Manager>,
    outputs: Vec<(u32, WlOutput)>,
}

impl Inner {
    /// Manda a todas las pantallas la intensidad actual.
    fn send(&mut self) {
        let Some((conn, registry, qh)) = &self.conn else { return };
        if self.shown <= 0. {
            // Al destruirlo, el compositor vuelve a los colores normales.
            if let Some(m) = self.manager.take() {
                m.destroy();
            }
        } else {
            if self.manager.is_none() {
                self.manager = self.global.map(|(name, version)| registry.bind(name, version.min(2), qh, ()));
            }
            let Some(m) = &self.manager else { return };
            let [r, g, b] = rgb(self.shown);
            for (_, output) in &self.outputs {
                m.set_ctm_for_output(output, r, 0., 0., 0., g, 0., 0., 0., b);
            }
            m.commit();
        }
        let _ = conn.flush();
    }
}

#[derive(Clone)]
struct Night(Arc<Mutex<Inner>>);
impl Global for Night {}

impl Night {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lleva la intensidad puesta a la pedida; si ya hay un fundido en marcha, la recoge él.
    fn fade(&self) {
        if std::mem::replace(&mut self.lock().fading, true) {
            return;
        }
        let this = self.clone();
        std::thread::spawn(move || {
            loop {
                {
                    let mut i = this.lock();
                    let target = i.setting.target();
                    let delta = target - i.shown;
                    i.shown = if delta.abs() <= FADE_STEP { target } else { i.shown + FADE_STEP * delta.signum() };
                    i.send();
                    if i.shown == target {
                        i.fading = false;
                        return;
                    }
                }
                std::thread::sleep(FRAME);
            }
        });
    }
}

/// Lo que llega del compositor: pantallas que se conectan o se van.
struct Events(Night);

impl Dispatch<WlRegistry, ()> for Events {
    fn event(this: &mut Self, registry: &WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let mut i = this.0.lock();
        match ev {
            wl_registry::Event::Global { name, interface, version } => {
                if interface == WlOutput::interface().name {
                    i.outputs.push((name, registry.bind(name, 1, qh, ())));
                    // Una pantalla nueva empieza con colores normales.
                    if i.manager.is_some() {
                        i.send();
                    }
                } else if interface == Manager::interface().name {
                    i.global = Some((name, version));
                }
            }
            wl_registry::Event::GlobalRemove { name } => i.outputs.retain(|(n, _)| *n != name),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for Events {
    fn event(_: &mut Self, _: &WlOutput, _: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<Manager, ()> for Events {
    fn event(_: &mut Self, _: &Manager, ev: ctm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            ctm::Event::Blocked => {
                eprintln!("g0-shell: night light blocked: another program (hyprsunset?) controls the screen colors")
            }
        }
    }
}

fn connect(night: &Night) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let mut queue = conn.new_event_queue::<Events>();
    let qh = queue.handle();
    let registry = conn.display().get_registry(&qh, ());
    let mut events = Events(night.clone());
    queue.roundtrip(&mut events).map_err(|e| e.to_string())?;
    night.lock().conn = Some((conn, registry, qh));
    if night.lock().global.is_none() {
        return Err("the compositor does not support it".into());
    }
    if night.lock().setting.on {
        night.fade();
    }
    loop {
        queue.blocking_dispatch(&mut events).map_err(|e| e.to_string())?;
    }
}

// ---------------------------------------------------------------- Uso

pub fn init(cx: &mut App) {
    let inner = Inner {
        setting: load(),
        shown: 0.,
        fading: false,
        conn: None,
        global: None,
        manager: None,
        outputs: Vec::new(),
    };
    let night = Night(Arc::new(Mutex::new(inner)));
    cx.set_global(night.clone());
    std::thread::spawn(move || {
        if let Err(e) = connect(&night) {
            eprintln!("g0-shell: night light: {e}");
            night.lock().conn = None;
        }
    });
}

/// None si este compositor no puede (el panel no enseña el control).
pub fn setting(cx: &App) -> Option<Setting> {
    let i = cx.global::<Night>().lock();
    (i.conn.is_some() && i.global.is_some()).then_some(i.setting)
}

/// `on`, `off`, `toggle` o una intensidad de 0 a 100.
pub fn command(arg: &str, cx: &mut App) {
    let night = cx.global::<Night>().clone();
    let new = {
        let mut i = night.lock();
        let Some(new) = i.setting.command(arg) else { return };
        i.setting = new;
        new
    };
    night.fade();
    let f = file();
    let _ = f.parent().map(std::fs::create_dir_all);
    if let Err(e) = std::fs::write(&f, format!("{} {}\n", if new.on { "on" } else { "off" }, new.level)) {
        eprintln!("g0-shell: could not save {}: {e}", f.display());
    }
    cx.refresh_windows();
}

/// Comprueba la orden antes de mandarla a la barra. Some = código de salida.
pub fn cli(args: &[String]) -> Option<i32> {
    match args {
        [a] if a == "status" => {
            let s = load();
            println!("{} ({}%, {:.0} K)", if s.on { "on" } else { "off" }, s.level, kelvin(s.level as f64 / 100.));
            Some(0)
        }
        [] => None,
        [a] if load().command(a).is_some() => None,
        _ => {
            eprintln!("usage: g0-shell nightlight [on|off|toggle|status|<0-100>]");
            Some(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_neutral_at_zero_and_get_warmer() {
        assert_eq!(rgb(0.), [1., 1., 1.]);
        let mut last = rgb(0.);
        for n in 1..=100 {
            let c = rgb(n as f64 / 100.);
            assert!(c[0] == 1. && c[1] < last[1] && c[2] < last[2], "{n}: {c:?}");
            assert!(c[2] < c[1] && c[2] > 0.1 && c[1] > 0.5, "{n}: {c:?}");
            last = c;
        }
    }

    #[test]
    fn commands_and_saved_state() {
        let off = Setting { on: false, level: 45 };
        assert_eq!(off.command("toggle"), Some(Setting { on: true, level: 45 }));
        assert_eq!(off.command("70%"), Some(Setting { on: true, level: 70 }));
        assert_eq!(Setting { on: true, level: 70 }.command("0"), Some(Setting { on: false, level: 70 }));
        assert_eq!(off.command("101"), None);
        assert_eq!(off.command("warm"), None);
        assert_eq!(Setting::parse("on 70\n"), Some(Setting { on: true, level: 70 }));
        assert_eq!(Setting::parse("on 0"), None);
        assert_eq!(off.target(), 0.);
    }
}
