//! `gpui-shell` sin argumentos: el servicio de la shell.
//!
//! Levanta y vigila todo lo que la sesión necesita: el splash, elephant (motor
//! del launcher) y la barra (`gpui-shell bar`, que también dibuja el fondo). Lo que muere se relanza con
//! una espera creciente. Es un proceso ligero: sin GPUI ni hilos.
//!
//! - elephant sobrevive al servicio, y si ya corre en esta sesión se adopta.
//! - La barra y el splash mueren con el servicio (PR_SET_PDEATHSIG).
//! - `gpui-shell restart` lo cierra (con la barra) y arranca uno nuevo.
//! - Una conexión a Wayland sin usar avisa del fin de la sesión: se cierra todo y se sale.

use std::{
    io::{ErrorKind, Read},
    os::{
        fd::AsRawFd,
        unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const TICK: Duration = Duration::from_secs(1);
const MAX_WAIT: Duration = Duration::from_secs(60);
/// Si vivió al menos esto, el fallo se considera nuevo y la espera vuelve a empezar.
const STABLE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Se ejecuta una vez.
    Once,
    /// Programa externo: se relanza, se adopta si ya corre y sobrevive al servicio.
    Daemon,
    /// Parte de la shell: se relanza y muere con el servicio.
    Own,
}

enum Proc {
    Stopped { retry_at: Instant },
    Child(Child),
    Adopted(u32),
    /// Terminó (Once) o no está instalado.
    Finished,
}

struct Unit {
    name: &'static str,
    program: PathBuf,
    args: &'static [&'static str],
    kind: Kind,
    proc: Proc,
    started: Instant,
    fails: u32,
}

/// 1, 2, 4… segundos, hasta MAX_WAIT.
fn backoff(fails: u32) -> Duration {
    Duration::from_secs(1 << fails.saturating_sub(1).min(6)).min(MAX_WAIT)
}

impl Unit {
    fn new(name: &'static str, program: impl Into<PathBuf>, args: &'static [&'static str], kind: Kind) -> Self {
        let now = Instant::now();
        Unit { name, program: program.into(), args, kind, proc: Proc::Stopped { retry_at: now }, started: now, fails: 0 }
    }

    /// Comprueba el proceso y lo lanza si toca.
    fn tick(&mut self) {
        match &mut self.proc {
            Proc::Finished => return,
            Proc::Child(child) => match child.try_wait() {
                Ok(None) => return,
                Ok(Some(status)) => self.exited(&status.to_string()),
                Err(e) => self.exited(&e.to_string()),
            },
            Proc::Adopted(pid) => {
                if is_running(*pid, self.name) {
                    return;
                }
                self.exited("proceso adoptado");
            }
            Proc::Stopped { .. } => {}
        }
        if matches!(self.proc, Proc::Stopped { retry_at } if Instant::now() >= retry_at) {
            self.start();
        }
    }

    fn exited(&mut self, why: &str) {
        if self.kind == Kind::Once {
            self.proc = Proc::Finished;
            return;
        }
        if self.started.elapsed() >= STABLE {
            self.fails = 0;
        }
        self.retry(why);
    }

    fn retry(&mut self, why: &str) {
        self.fails += 1;
        let wait = backoff(self.fails);
        eprintln!("gpui-shell: {} terminó ({why}); se relanza en {} s", self.name, wait.as_secs());
        self.proc = Proc::Stopped { retry_at: Instant::now() + wait };
    }

    fn start(&mut self) {
        self.started = Instant::now();
        if self.kind == Kind::Daemon {
            if let Some(pid) = find_running(self.name) {
                eprintln!("gpui-shell: {} ya está en marcha (pid {pid})", self.name);
                self.proc = Proc::Adopted(pid);
                return;
            }
        }
        let mut cmd = Command::new(&self.program);
        cmd.args(self.args).stdin(Stdio::null());
        if self.kind == Kind::Own || self.name == "splash" {
            let parent = std::process::id() as libc::pid_t;
            // Seguro tras el fork: solo prctl y getppid.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // El servicio murió entre el fork y el prctl.
                    if libc::getppid() != parent {
                        return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                    }
                    Ok(())
                })
            };
        } else {
            // Grupo propio: un Ctrl+C al servicio en una terminal no los alcanza.
            cmd.process_group(0);
        }
        match cmd.spawn() {
            Ok(child) => self.proc = Proc::Child(child),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                eprintln!("gpui-shell: {} no está instalado; sigo sin él", self.program.display());
                self.proc = Proc::Finished;
            }
            Err(e) => self.retry(&e.to_string()),
        }
    }

    fn pid(&self) -> Option<u32> {
        match &self.proc {
            Proc::Child(child) => Some(child.id()),
            Proc::Adopted(pid) if is_running(*pid, self.name) => Some(*pid),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- Procesos en marcha

/// ¿Sigue vivo ese pid y es ese programa? (Un zombi no tiene `exe`.)
fn is_running(pid: u32, name: &str) -> bool {
    let dir = PathBuf::from(format!("/proc/{pid}"));
    std::fs::read_to_string(dir.join("comm")).is_ok_and(|c| c.trim_end() == name) && dir.join("exe").read_link().is_ok()
}

/// ¿Es de otra sesión gráfica? Solo si declara una variable de sesión distinta.
fn other_session(environ: &[u8]) -> bool {
    ["WAYLAND_DISPLAY", "HYPRLAND_INSTANCE_SIGNATURE"].iter().any(|var| {
        let prefix = format!("{var}=");
        let theirs = environ.split(|b| *b == 0).find_map(|kv| kv.strip_prefix(prefix.as_bytes()));
        let ours = std::env::var(var).ok();
        theirs.is_some_and(|t| ours.is_some_and(|o| o.as_bytes() != t))
    })
}

/// Procesos `name` del mismo usuario y de esta sesión.
fn running(name: &str) -> Vec<u32> {
    let uid = unsafe { libc::getuid() };
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|entry| {
        let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
        let ok = is_running(pid, name)
            && entry.metadata().is_ok_and(|m| m.uid() == uid)
            && std::fs::read(entry.path().join("environ")).is_ok_and(|e| !other_session(&e));
        ok.then_some(pid)
    })
    .collect()
}

fn find_running(name: &str) -> Option<u32> {
    running(name).into_iter().next()
}

// ---------------------------------------------------------------- Sesión

fn connect_wayland() -> std::io::Result<UnixStream> {
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
    // Si WAYLAND_DISPLAY es una ruta absoluta, `join` se queda con ella.
    let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
    let conn = UnixStream::connect(Path::new(&dir).join(display))?;
    conn.set_nonblocking(true)?;
    Ok(conn)
}

/// Espera un TICK; true si el compositor cerró la conexión (fin de la sesión).
fn session_ended(conn: &mut UnixStream) -> bool {
    let mut fd = libc::pollfd { fd: conn.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    if unsafe { libc::poll(&mut fd, 1, TICK.as_millis() as libc::c_int) } <= 0 {
        return false;
    }
    match conn.read(&mut [0u8; 256]) {
        Ok(n) => n == 0,
        Err(e) => !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted),
    }
}

pub fn run() -> i32 {
    let Some(_lock) = crate::lock::single_instance("gpui-shell-service") else {
        eprintln!("gpui-shell: el servicio ya está en marcha");
        return 1;
    };
    let mut session = match connect_wayland() {
        Ok(conn) => conn,
        Err(e) => {
            eprintln!("gpui-shell: no hay sesión de Wayland: {e}");
            return 1;
        }
    };
    // La ruta se resuelve ahora: si luego se reinstala el binario, se relanza el nuevo.
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("gpui-shell: no encuentro mi binario: {e}");
            return 1;
        }
    };

    let mut units = Vec::new();
    // Splash solo en frío: al reiniciar la shell a media sesión elephant ya está.
    if find_running("elephant").is_none() {
        units.push(Unit::new("splash", &exe, &["splash"], Kind::Once));
    }
    units.push(Unit::new("elephant", "elephant", &[], Kind::Daemon));
    // Modo oscuro para apps GTK/libadwaita.
    const DARK: &[&str] = &["set", "org.gnome.desktop.interface", "color-scheme", "prefer-dark"];
    units.push(Unit::new("gsettings", "gsettings", DARK, Kind::Once));
    units.push(Unit::new("bar", &exe, &["bar"], Kind::Own));

    loop {
        units.iter_mut().for_each(Unit::tick);
        if session_ended(&mut session) {
            break;
        }
    }
    eprintln!("gpui-shell: la sesión terminó; cierro todo");
    for pid in units.iter().filter_map(Unit::pid) {
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
    0
}

// ---------------------------------------------------------------- Reinicio

/// ¿Es el servicio o la barra? Los demás `gpui-shell` (el bloqueo sobre todo) no se tocan.
fn is_shell(cmdline: &[u8]) -> bool {
    let args: Vec<&[u8]> = cmdline.strip_suffix(b"\0").unwrap_or(cmdline).split(|b| *b == 0).skip(1).collect();
    args.is_empty() || args == [b"bar"]
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// `gpui-shell restart`: cierra el servicio y la barra y arranca un servicio nuevo, suelto
/// de esta terminal. Si no había ninguno en marcha, solo lo arranca.
pub fn restart() -> i32 {
    // Antes de cerrar nada: sin Wayland el nuevo no podría arrancar.
    if let Err(e) = connect_wayland() {
        eprintln!("gpui-shell: no hay sesión de Wayland: {e}");
        return 1;
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("gpui-shell: no encuentro mi binario: {e}");
            return 1;
        }
    };
    let me = std::process::id();
    let shell: Vec<u32> = running("gpui-shell")
        .into_iter()
        .filter(|pid| *pid != me && std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| is_shell(&c)))
        .collect();
    let signal = |sig| shell.iter().filter(|p| is_running(**p, "gpui-shell")).for_each(|p| unsafe {
        libc::kill(*p as libc::pid_t, sig);
    });
    let gone = || !shell.iter().any(|p| is_running(*p, "gpui-shell"));
    signal(libc::SIGTERM);
    if !wait_until(Duration::from_secs(3), gone) {
        signal(libc::SIGKILL);
        if !wait_until(Duration::from_secs(2), gone) {
            eprintln!("gpui-shell: la shell anterior no se cierra");
            return 1;
        }
    }
    let mut cmd = Command::new(exe);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(home) = std::env::var_os("HOME") {
        cmd.current_dir(home);
    }
    // Sesión propia: cerrar la terminal no se lo lleva.
    unsafe {
        cmd.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("gpui-shell: no pude arrancar el servicio: {e}");
            return 1;
        }
    };
    // Listo cuando la barra atiende órdenes.
    let mut died = false;
    let ready = wait_until(Duration::from_secs(10), || {
        died = matches!(child.try_wait(), Ok(Some(_)));
        died || UnixStream::connect(crate::socket_path()).is_ok()
    });
    if died || !ready {
        eprintln!("gpui-shell: el servicio {}", if died { "terminó al arrancar" } else { "arrancó, pero la barra no responde" });
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_only_touches_service_and_bar() {
        assert!(is_shell(b"/home/u/.local/bin/gpui-shell\0"));
        assert!(is_shell(b"gpui-shell\0bar\0"));
        for other in [&b"gpui-shell\0lock\0"[..], b"gpui-shell\0restart\0", b"gpui-shell\0greeter\0--demo\0"] {
            assert!(!is_shell(other));
        }
    }

    #[test]
    fn backoff_grows_and_caps() {
        let secs: Vec<u64> = [1, 2, 3, 6, 7, 50].iter().map(|f| backoff(*f).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 32, 60, 60]);
    }
}
