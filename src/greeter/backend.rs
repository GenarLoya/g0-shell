//! Lo que hay detrás del greeter: usuarios, sesiones, fondo y el protocolo de greetd.
//!
//! greetd (https://sr.ht/~kennylevinsen/greetd) habla por el socket de $GREETD_SOCK con
//! mensajes JSON precedidos de su longitud (u32, orden nativo):
//!   create_session {username} -> auth_message* -> success -> start_session {cmd, env}
//! En modo prueba no se toca greetd: la contraseña "demo" entra y cualquier otra falla.

use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

/// Carpeta con el tema y el fondo que ve el greeter (el usuario `greeter` no puede leer
/// el ~/.config de nadie: `gpui-shell greeter sync` copia aquí los del usuario).
pub const SHARED_DIR: &str = "/var/lib/gpui-greeter";

#[derive(Clone)]
pub enum Backend {
    Demo,
    Greetd(PathBuf),
    /// Pantalla de bloqueo (`gpui-shell lock`): la contraseña se comprueba con PAM.
    /// `demo`: bloquea de verdad pero acepta "demo" (para probarlo en un Hyprland anidado).
    Lock { demo: bool },
}

impl Backend {
    /// greetd solo si se pidió (`--demo` no está) y greetd nos lanzó ($GREETD_SOCK).
    pub fn detect(demo: bool) -> Self {
        match std::env::var_os("GREETD_SOCK") {
            Some(sock) if !demo => Backend::Greetd(sock.into()),
            _ => Backend::Demo,
        }
    }

    /// Modo prueba: la contraseña es "demo" y los botones de apagado no hacen nada.
    pub fn is_demo(&self) -> bool {
        matches!(self, Backend::Demo | Backend::Lock { demo: true })
    }

    /// Pantalla de bloqueo (no hay sesión que elegir ni usuario que cambiar).
    pub fn is_lock(&self) -> bool {
        matches!(self, Backend::Lock { .. })
    }

    /// Se puede cerrar con Esc / Ctrl+Q (solo la ventana de prueba del greeter, nunca el bloqueo).
    pub fn can_quit(&self) -> bool {
        matches!(self, Backend::Demo)
    }

    /// Autentica y arranca la sesión. Bloquea: llamar desde un hilo de fondo.
    pub fn login(&self, user: &str, password: &str, session: &Session) -> Result<(), String> {
        match self {
            Backend::Demo | Backend::Lock { demo: true } => {
                std::thread::sleep(Duration::from_millis(700));
                if password == "demo" { Ok(()) } else { Err("Wrong password".into()) }
            }
            Backend::Lock { demo: false } => crate::pam::authenticate(user, password),
            Backend::Greetd(sock) => {
                let mut conn = UnixStream::connect(sock).map_err(|e| format!("greetd: {e}"))?;
                conn.set_read_timeout(Some(Duration::from_secs(30))).ok();
                let r = greetd_login(&mut conn, user, password, session);
                if r.is_err() {
                    let _ = request(&mut conn, json!({ "type": "cancel_session" }));
                }
                r
            }
        }
    }

    pub fn power(&self, action: Power) -> Result<(), String> {
        match self {
            Backend::Demo | Backend::Lock { demo: true } => Ok(()),
            Backend::Greetd(_) | Backend::Lock { demo: false } => std::process::Command::new("systemctl")
                .arg(action.verb())
                .spawn()
                .map(|_| ())
                .map_err(|e| e.to_string()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Power {
    Suspend,
    Reboot,
    Off,
}

impl Power {
    fn verb(self) -> &'static str {
        match self {
            Power::Suspend => "suspend",
            Power::Reboot => "reboot",
            Power::Off => "poweroff",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Power::Suspend => "Suspend",
            Power::Reboot => "Reboot",
            Power::Off => "Shut down",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Power::Suspend => "\u{F04B2}",
            Power::Reboot => "\u{F0709}",
            Power::Off => "\u{F0425}",
        }
    }
}

fn send(conn: &mut UnixStream, msg: &Value) -> Result<(), String> {
    let body = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    conn.write_all(&(body.len() as u32).to_ne_bytes()).map_err(|e| format!("greetd: {e}"))?;
    conn.write_all(&body).map_err(|e| format!("greetd: {e}"))
}

fn recv(conn: &mut UnixStream) -> Result<Value, String> {
    let mut len = [0u8; 4];
    conn.read_exact(&mut len).map_err(|e| format!("greetd: {e}"))?;
    let mut body = vec![0u8; u32::from_ne_bytes(len) as usize];
    conn.read_exact(&mut body).map_err(|e| format!("greetd: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("greetd: {e}"))
}

fn request(conn: &mut UnixStream, msg: Value) -> Result<Value, String> {
    send(conn, &msg)?;
    recv(conn)
}

/// "error" de greetd -> texto para mostrar.
fn error_text(v: &Value) -> String {
    match v["error_type"].as_str() {
        Some("auth_error") => "Wrong password".into(),
        _ => v["description"].as_str().unwrap_or("greetd error").to_string(),
    }
}

fn greetd_login(conn: &mut UnixStream, user: &str, password: &str, session: &Session) -> Result<(), String> {
    let mut reply = request(conn, json!({ "type": "create_session", "username": user }))?;
    let mut sent_password = false;
    loop {
        match reply["type"].as_str() {
            Some("success") => break,
            Some("error") => return Err(error_text(&reply)),
            Some("auth_message") => {
                let response = match reply["auth_message_type"].as_str() {
                    // PAM pide la contraseña (solo se la damos una vez).
                    Some("secret") if !sent_password => {
                        sent_password = true;
                        Value::String(password.to_string())
                    }
                    Some("secret") | Some("visible") => {
                        return Err(reply["auth_message"].as_str().unwrap_or("PAM asked for more input").to_string());
                    }
                    // info / error: solo hay que confirmarlos.
                    _ => Value::Null,
                };
                reply = request(conn, json!({ "type": "post_auth_message_response", "response": response }))?;
            }
            _ => return Err("Unexpected reply from greetd".into()),
        }
    }
    let reply = request(conn, json!({ "type": "start_session", "cmd": session.cmd, "env": [] }))?;
    match reply["type"].as_str() {
        Some("success") => Ok(()),
        _ => Err(error_text(&reply)),
    }
}

// ---------------------------------------------------------------- Sesiones y usuarios

#[derive(Clone, Debug)]
pub struct Session {
    pub name: String,
    pub cmd: Vec<String>,
}

/// Sesiones de /usr/share/wayland-sessions (Name y Exec de cada .desktop).
pub fn sessions() -> Vec<Session> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/usr/share/wayland-sessions") else { return out };
    let mut paths: Vec<PathBuf> = dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop")).collect();
    paths.sort();
    for p in paths {
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let (mut name, mut exec, mut hidden, mut in_entry) = (None, None, false, false);
        let mut try_exec: Option<String> = None;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                in_entry = line == "[Desktop Entry]";
                continue;
            }
            if !in_entry {
                continue;
            }
            if let Some(v) = line.strip_prefix("Name=") {
                name.get_or_insert(v.to_string());
            } else if let Some(v) = line.strip_prefix("Exec=") {
                exec = Some(v.to_string());
            } else if let Some(v) = line.strip_prefix("TryExec=") {
                try_exec = Some(v.to_string());
            } else if line == "NoDisplay=true" || line == "Hidden=true" {
                hidden = true;
            }
        }
        let (Some(name), Some(exec)) = (name, exec) else { continue };
        let cmd: Vec<String> = exec.split_whitespace().filter(|w| !w.starts_with('%')).map(str::to_string).collect();
        // TryExec (o, si no hay, el programa de Exec) debe existir: si no, la sesión no
        // arrancaría (p. ej. "Hyprland (uwsm-managed)" sin uwsm instalado).
        let program = try_exec.unwrap_or_else(|| cmd.first().cloned().unwrap_or_default());
        if !hidden && !cmd.is_empty() && installed(&program) {
            out.push(Session { name, cmd });
        }
    }
    // Por nombre: "Hyprland" antes que "Hyprland (uwsm-managed)".
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// ¿Existe el programa? Ruta absoluta, o un nombre que esté en $PATH.
fn installed(program: &str) -> bool {
    let exec = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file());
    if program.contains('/') {
        return exec(Path::new(program));
    }
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    std::env::split_paths(&path).any(|d| exec(&d.join(program)))
}

#[derive(Clone, Debug)]
pub struct User {
    pub login: String,
    /// Nombre del GECOS (o el login si no hay).
    pub name: String,
}

/// Usuarios normales de /etc/passwd (uid 1000..60000 con un shell de verdad).
pub fn users() -> Vec<User> {
    let text = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            let uid: u32 = f.get(2)?.parse().ok()?;
            let shell = f.get(6)?;
            if !(1000..60000).contains(&uid) || shell.ends_with("nologin") || shell.ends_with("false") {
                return None;
            }
            let gecos = f.get(4).and_then(|g| g.split(',').next()).filter(|g| !g.is_empty());
            Some(User { login: f[0].to_string(), name: gecos.unwrap_or(f[0]).to_string() })
        })
        .collect()
}

// ---------------------------------------------------------------- Tema y fondo

/// Carpeta de donde sale el tema: la compartida en modo greetd; la del usuario en prueba.
pub fn theme_file(backend: &Backend) -> PathBuf {
    match backend {
        Backend::Greetd(_) => Path::new(SHARED_DIR).join("colors.json"),
        Backend::Demo | Backend::Lock { .. } => crate::theme::Theme::path(),
    }
}

/// El fondo: en greetd, /var/lib/gpui-greeter/wallpaper.*; en prueba, el que muestra awww.
pub fn wallpaper(backend: &Backend) -> Option<PathBuf> {
    match backend {
        Backend::Greetd(_) => std::fs::read_dir(SHARED_DIR)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.file_stem().is_some_and(|s| s == "wallpaper")),
        Backend::Demo | Backend::Lock { .. } => {
            // Para pruebas (p. ej. en un Hyprland anidado, donde awww no responde).
            if let Some(p) = std::env::var_os("GPUI_SHELL_WALLPAPER") {
                return Some(PathBuf::from(p));
            }
            let out = std::process::Command::new("awww").arg("query").output().ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            let path = text.lines().next()?.split("image: ").nth(1)?.trim();
            Some(PathBuf::from(path))
        }
    }
}

/// Versión desenfocada del fondo (pequeña: gpui la estira y queda aún más suave).
/// Se guarda junto al original si se puede y si no en /tmp; devuelve su ruta.
pub fn blurred(src: &Path) -> Option<PathBuf> {
    // `greeter sync` ya lo deja hecho al lado del fondo compartido.
    let pre = src.with_file_name(format!("{}-blur.png", src.file_stem()?.to_string_lossy()));
    if src.starts_with(SHARED_DIR) && pre.is_file() {
        return Some(pre);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let stem = src.file_stem()?.to_string_lossy().to_string();
    let out = dir.join(format!("gpui-greeter-{stem}-blur.png"));
    let fresh = |o: &Path| {
        let m = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        matches!((m(o), m(src)), (Some(a), Some(b)) if a >= b)
    };
    if fresh(&out) {
        return Some(out);
    }
    let img = image::open(src).ok()?;
    let small = img.resize(480, 480, image::imageops::FilterType::Triangle);
    let soft = image::imageops::blur(&small.to_rgba8(), 6.);
    soft.save(&out).ok()?;
    Some(out)
}

/// Copia del fondo al tamaño de la pantalla (cabe en 1920×1920), en caché junto al
/// desenfocado: un 5K tarda demasiado en decodificarse para el primer fotograma.
pub fn screen_copy(src: &Path) -> Option<PathBuf> {
    if src.starts_with(SHARED_DIR) {
        return Some(src.to_path_buf()); // `greeter sync` ya lo guarda a tamaño de pantalla
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let stem = src.file_stem()?.to_string_lossy().to_string();
    let out = dir.join(format!("gpui-greeter-{stem}-screen.png"));
    let m = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if matches!((m(&out), m(src)), (Some(a), Some(b)) if a >= b) {
        return Some(out);
    }
    let img = image::open(src).ok()?;
    img.resize(1920, 1920, image::imageops::FilterType::Triangle).save(&out).ok()?;
    Some(out)
}

/// Imagen ya decodificada para gpui (BGRA): se ve desde el primer fotograma.
pub fn render_image(path: &Path) -> Option<std::sync::Arc<gpui::RenderImage>> {
    let mut rgba = image::open(path).ok()?.to_rgba8();
    for px in rgba.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(std::sync::Arc::new(gpui::RenderImage::new(vec![image::Frame::new(rgba)])))
}

/// `gpui-shell greeter sync [fondo]`: copia el tema y el fondo (a tamaño de pantalla y
/// desenfocado) a /var/lib/gpui-greeter, de donde los lee el greeter, que corre como
/// otro usuario. `theme apply` lo llama solo cuando esa carpeta existe.
pub fn sync(wall: Option<&Path>) -> Result<(), String> {
    let dir = Path::new(SHARED_DIR);
    if !dir.is_dir() {
        return Err(format!("{SHARED_DIR} no existe"));
    }
    let put = |name: &str, write: &dyn Fn(&Path) -> Result<(), String>| {
        let tmp = dir.join(format!(".{name}.tmp"));
        write(&tmp)?;
        std::fs::rename(&tmp, dir.join(name)).map_err(|e| format!("{name}: {e}"))
    };
    let theme = crate::theme::Theme::path();
    if theme.is_file() {
        put("colors.json", &|t| std::fs::copy(&theme, t).map(|_| ()).map_err(|e| format!("colors.json: {e}")))?;
    }
    let wall = match wall {
        Some(w) => Some(w.to_path_buf()),
        None => wallpaper(&Backend::Lock { demo: true }),
    };
    if let Some(src) = wall.filter(|w| w.is_file()) {
        let img = image::open(&src).map_err(|e| format!("{}: {e}", src.display()))?;
        let screen = img.resize(1920, 1920, image::imageops::FilterType::Triangle);
        let small = screen.resize(480, 480, image::imageops::FilterType::Triangle);
        let soft = image::imageops::blur(&small.to_rgba8(), 6.);
        let png = image::ImageFormat::Png;
        put("wallpaper.png", &|t| screen.save_with_format(t, png).map_err(|e| e.to_string()))?;
        put("wallpaper-blur.png", &|t| soft.save_with_format(t, png).map_err(|e| e.to_string()))?;
        // Fondos de otras versiones (wallpaper.jpg…) confundirían a `wallpaper()`.
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.file_stem().is_some_and(|s| s == "wallpaper") && p.extension().is_some_and(|x| x != "png") {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    Ok(())
}
