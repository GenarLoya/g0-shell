//! `g0-shell install`: deja lista toda la shell en una máquina (Arch Linux).
//!
//!   g0-shell install [--dry-run] [--yes] [paso…]
//!
//! Cada paso compara lo que hay con lo que debería haber, enseña solo lo que falta y
//! pregunta antes de aplicarlo: se puede repetir cuando se quiera. `--dry-run` no cambia
//! nada ni pide contraseña. Se ejecuta como usuario normal: usa sudo en cada orden que lo
//! necesita. De los archivos del sistema que modifica guarda una copia `.g0-bak`.

use crate::{dot, greeter::backend, service, themegen};
use std::{
    collections::HashSet,
    io::{IsTerminal, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const DOTFILES_URL: &str = "https://github.com/GenarLoya/g0-dotfiles.git";
const DOTFILES_BRANCH: &str = "gpui-shell";
const SYSTEM_BIN: &str = "/usr/local/bin/g0-shell";
const OLD_SYSTEM_BIN: &str = "/usr/local/bin/gpui-shell";
const GREETD_CONF: &str = "/etc/greetd/config.toml";
const POLKIT_RULE: &str = "/etc/polkit-1/rules.d/50-networkd-wheel.rules";
const THEMES: &str = "/usr/share/plymouth/themes";

const PACKAGES: &[&str] = &[
    // Escritorio y programas de los dotfiles.
    "git", "hyprland", "xdg-desktop-portal-gtk", "kitty", "fish", "starship", "nautilus", "micro",
    // Lo que la shell usa o ejecuta.
    "pipewire-audio", "pipewire-pulse", "libpulse", "wireplumber", "libnotify", "brightnessctl", "playerctl", "iwd",
    "bluez", "bluez-utils", "grim", "wl-clipboard", "xdg-user-dirs", "ttf-jetbrains-mono-nerd", "libxkbcommon",
    "vulkan-icd-loader",
    // Inicio de sesión y arranque.
    "greetd", "cage", "plymouth",
];
const AUR: &[&str] = &[
    "elephant-bin", "elephant-calc-bin", "elephant-clipboard-bin", "elephant-desktopapplications-bin",
    "elephant-menus-bin", "elephant-providerlist-bin", "elephant-runner-bin", "elephant-websearch-bin",
];
/// Arranque sin texto y con Plymouth.
const KERNEL_PARAMS: &[&str] = &["quiet", "loglevel=3", "vt.global_cursor_default=0", "splash"];

// ---------------------------------------------------------------- Acciones

enum Action {
    /// Un programa; `root`: con sudo.
    Run { what: String, root: bool, argv: Vec<String> },
    /// Un archivo del sistema (con sudo y copia del anterior).
    Write { path: PathBuf, content: Vec<u8> },
    /// Algo que hace el propio programa, como el usuario.
    Call { what: String, run: Box<dyn FnOnce() -> Result<(), String>> },
    /// No hay nada que aplicar, pero conviene saberlo.
    Note(String),
}

fn sudo(what: &str, argv: &[&str]) -> Action {
    Action::Run { what: what.into(), root: true, argv: argv.iter().map(|s| s.to_string()).collect() }
}

fn call(what: impl Into<String>, run: impl FnOnce() -> Result<(), String> + 'static) -> Action {
    Action::Call { what: what.into(), run: Box::new(run) }
}

fn exec(mut cmd: Command) -> Result<(), String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    match cmd.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{name}: {s}")),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

fn root_exec(args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new("sudo");
    cmd.args(args);
    exec(cmd)
}

/// Carpeta temporal solo de este usuario (nunca /tmp: otro podría cambiar el archivo antes
/// de que sudo lo copie).
fn staging() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| dot::home().join(".cache"));
    let dir = base.join(format!("g0-shell-install-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

fn write_root(path: &Path, content: &[u8]) -> Result<(), String> {
    let tmp = staging()?.join("file");
    std::fs::write(&tmp, content).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let (src, dst) = (tmp.to_string_lossy().into_owned(), path.to_string_lossy().into_owned());
    let exists = Command::new("sudo").args(["test", "-e", &dst]).status().is_ok_and(|s| s.success());
    if exists {
        // Sin pisar: la primera copia es la buena, la de antes de tocar nada.
        root_exec(&["cp", "--update=none", "--preserve=mode,timestamps", &dst, &format!("{dst}.g0-bak")])?;
        // Sobrescribir conserva dueño y permisos, y vale en la FAT de /boot (sin chmod).
        root_exec(&["cp", "--no-preserve=mode,ownership", &src, &dst])?;
    } else {
        root_exec(&["install", "-Dm644", &src, &dst])?;
    }
    // Un archivo de arranque a medias sería grave: comprobar lo escrito.
    root_exec(&["cmp", "-s", &src, &dst]).map_err(|_| format!("{dst} was not written correctly; the backup is at {dst}.g0-bak"))
}

impl Action {
    fn describe(&self) -> String {
        match self {
            Action::Run { what, root, argv } => {
                let line = argv.join(" ");
                let short: String = line.chars().take(110).collect();
                let dots = if short.len() < line.len() { "…" } else { "" };
                format!("• {what}\n      {}{short}{dots}", if *root { "sudo " } else { "" })
            }
            Action::Write { path, .. } => format!("• write {}", path.display()),
            Action::Call { what, .. } => format!("• {what}"),
            Action::Note(text) => format!("! {text}"),
        }
    }

    fn apply(self) -> Result<(), String> {
        match self {
            Action::Run { root, argv, .. } => {
                let mut cmd = if root { Command::new("sudo") } else { Command::new(&argv[0]) };
                cmd.args(if root { &argv[..] } else { &argv[1..] });
                exec(cmd)
            }
            Action::Write { path, content } => write_root(&path, &content),
            Action::Call { run, .. } => run(),
            Action::Note(_) => Ok(()),
        }
    }
}

// ---------------------------------------------------------------- Leer el sistema

struct Ctx {
    dry: bool,
}

enum Content {
    Is(Vec<u8>),
    Missing,
    /// Solo lo puede leer root y en `--dry-run` no se pide contraseña.
    Unknown,
}

impl Ctx {
    fn read(&self, path: &Path) -> Content {
        match std::fs::read(path) {
            Ok(data) => return Content::Is(data),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
            Err(_) => return Content::Missing,
        }
        if self.dry {
            return Content::Unknown;
        }
        match Command::new("sudo").arg("cat").arg(path).stderr(Stdio::null()).output() {
            Ok(o) if o.status.success() => Content::Is(o.stdout),
            _ => Content::Missing,
        }
    }

    /// Lo necesario para que `path` tenga `want`.
    fn ensure(&self, path: &str, want: &[u8]) -> Option<Action> {
        match self.read(Path::new(path)) {
            Content::Is(now) if now == want => None,
            Content::Unknown => Some(Action::Note(format!("{path}: only root can read it; it will be checked when installing"))),
            _ => Some(Action::Write { path: path.into(), content: want.to_vec() }),
        }
    }
}

fn output(cmd: &str, args: &[&str]) -> String {
    let out = Command::new(cmd).args(args).stderr(Stdio::null()).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

fn have(program: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|d| d.join(program).is_file())
}

fn enabled(unit: &str) -> bool {
    output("systemctl", &["is-enabled", unit]) == "enabled"
}

fn active(unit: &str) -> bool {
    output("systemctl", &["is-active", unit]) == "active"
}

fn me() -> String {
    output("id", &["-un"])
}

fn same_file(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    size(a).is_some() && size(a) == size(b) && std::fs::read(a).ok() == std::fs::read(b).ok()
}

fn state_file(name: &str) -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| dot::home().join(".local/state"));
    base.join("g0-shell").join(name)
}

// ---------------------------------------------------------------- Paquetes y binario

fn packages(_: &Ctx) -> Vec<Action> {
    if !have("pacman") {
        return vec![Action::Note(format!("no pacman: install by hand {} {}", PACKAGES.join(" "), AUR.join(" ")))];
    }
    // `pacman -T` imprime lo que falta (cuenta lo que otro paquete proporciona).
    let missing = |list: &[&str]| -> Vec<String> {
        let args: Vec<&str> = std::iter::once("-T").chain(list.iter().copied()).collect();
        output("pacman", &args).lines().map(str::to_string).collect()
    };
    let mut out = Vec::new();
    let repo = missing(PACKAGES);
    if !repo.is_empty() {
        let argv = ["pacman", "-S", "--needed"].iter().map(|s| s.to_string()).chain(repo).collect();
        out.push(Action::Run { what: "install packages".into(), root: true, argv });
    }
    let aur = missing(AUR);
    if !aur.is_empty() {
        out.push(match ["paru", "yay"].into_iter().find(|h| have(h)) {
            Some(helper) => {
                let argv = [helper, "-S", "--needed"].iter().map(|s| s.to_string()).chain(aur).collect();
                Action::Run { what: "install AUR packages".into(), root: false, argv }
            }
            None => Action::Note(format!("no paru or yay: install from the AUR {}", aur.join(" "))),
        });
    }
    out
}

fn binary(_: &Ctx) -> Vec<Action> {
    let exe = match std::env::current_exe() {
        Ok(p) if p.is_file() => p,
        _ => return vec![Action::Note("cannot find my own binary; run me again".into())],
    };
    let mut out = Vec::new();
    let user = dot::home().join(".local/bin/g0-shell");
    if !same_file(&exe, &user) {
        let (exe, dst) = (exe.clone(), user.clone());
        out.push(call(format!("copy the binary to {}", user.display()), move || {
            let dir = dst.parent().ok_or("path has no parent folder")?;
            let tmp = dir.join(".g0-shell.new");
            // Copiar aparte y renombrar: el que está en marcha no se puede sobrescribir.
            std::fs::create_dir_all(dir)
                .and_then(|_| std::fs::copy(&exe, &tmp))
                .and_then(|_| std::fs::rename(&tmp, &dst))
                .map_err(|e| format!("{}: {e}", dst.display()))
        }));
    }
    if !same_file(&exe, Path::new(SYSTEM_BIN)) {
        out.push(sudo("install the binary for the login screen", &["install", "-Dm755", &exe.to_string_lossy(), SYSTEM_BIN]));
    }
    out
}

// ---------------------------------------------------------------- Dotfiles

fn dotfiles(_: &Ctx) -> Vec<Action> {
    let (dir, old) = (dot::repo_dir(), dot::old_repo_dir());
    if dir.join("HEAD").is_file() {
        return Vec::new();
    }
    if old.join("HEAD").is_file() {
        return vec![call(format!("move {} to {}", old.display(), dir.display()), move || {
            std::fs::rename(&old, &dir).map_err(|e| e.to_string())
        })];
    }
    let backup = dot::home().join(".dotfiles-backup");
    vec![call(
        format!("clone {DOTFILES_URL} into {} (conflicting files are moved to {} first)", dir.display(), backup.display()),
        move || clone_dotfiles(DOTFILES_URL, DOTFILES_BRANCH, &dir, &backup),
    )]
}

/// Se prepara todo en una carpeta aparte y se renombra al final: si algo falla a medias,
/// repetir `install` vuelve a empezar.
fn clone_dotfiles(url: &str, branch: &str, dir: &Path, backup: &Path) -> Result<(), String> {
    let tmp = dir.with_file_name(".g0-dotfiles.part");
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    let mut clone = Command::new("git");
    clone.args(["clone", "--bare", "--branch", branch, url]).arg(&tmp);
    exec(clone)?;
    let git = |args: &[&str]| {
        let mut cmd = dot::git(&tmp);
        cmd.args(args);
        exec(cmd)
    };
    // Un clon bare no sigue las ramas del remoto: hace falta para `dot sync`.
    git(&["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"])?;
    git(&["config", "status.showUntrackedFiles", "no"])?;
    git(&["fetch", "--quiet", "origin"])?;
    git(&["branch", "--quiet", &format!("--set-upstream-to=origin/{branch}")])?;
    git(&["read-tree", "HEAD"])?;
    // Reconoce los archivos que ya son idénticos (falla si hay otros: es lo esperable).
    let _ = dot::git(&tmp).args(["update-index", "-q", "--refresh"]).stdout(Stdio::null()).status();
    // -z: rutas tal cual, sin comillas.
    let changed = dot::git(&tmp).args(["diff-files", "-z", "--name-only", "--diff-filter=MT"]).output().map_err(|e| e.to_string())?;
    if !changed.status.success() {
        return Err("could not compare your files with the dotfiles".into());
    }
    let home = dot::home();
    let mut moved = 0;
    for name in String::from_utf8_lossy(&changed.stdout).split('\0').filter(|n| !n.is_empty()) {
        let (from, mut to) = (home.join(name), backup.join(name));
        let mut n = 1;
        while to.symlink_metadata().is_ok() {
            to = backup.join(format!("{name}.{n}"));
            n += 1;
        }
        let parent = to.parent().ok_or("path has no parent folder")?;
        std::fs::create_dir_all(parent)
            .and_then(|_| std::fs::rename(&from, &to))
            .map_err(|e| format!("could not move {} aside: {e}", from.display()))?;
        moved += 1;
    }
    if moved > 0 {
        println!("  {moved} of your files were moved to {}", backup.display());
    }
    // Sin -f: si algo aún choca, git para sin pisarlo.
    git(&["checkout-index", "--all", "--quiet"]).or_else(|_| {
        // Los que ya eran idénticos hacen que checkout-index avise; el resto debe estar.
        match dot::read(&tmp, &["diff-files", "--name-only"]) {
            Some(left) if left.is_empty() => Ok(()),
            left => Err(format!("could not check out every file: {}", left.unwrap_or_default())),
        }
    })?;
    git(&["update-index", "-q", "--refresh"])?;
    // El repo sigue algún archivo de su propia carpeta (su .gitignore), así que el checkout
    // la ha creado: se pasa a la preparada antes de ponerla en su sitio.
    if dir.is_dir() {
        for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
            let to = tmp.join(entry.file_name());
            if to.exists() {
                return Err(format!("{} already exists and is not a repo; move it and try again", dir.display()));
            }
            std::fs::rename(entry.path(), to).map_err(|e| e.to_string())?;
        }
        std::fs::remove_dir(dir).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, dir).map_err(|e| format!("{}: {e}", dir.display()))
}

// ---------------------------------------------------------------- Inicio de sesión

fn greeter(ctx: &Ctx) -> Vec<Action> {
    // En la simulación el binario aún no está: lo pondría el paso anterior.
    let mut out = Vec::new();
    // Con greetd activado y algo de esto ausente no habría forma gráfica de entrar.
    let missing: Vec<&str> = [("/usr/bin/greetd", "greetd"), ("/usr/bin/cage", "cage"), (SYSTEM_BIN, SYSTEM_BIN)]
        .iter()
        .filter(|(p, _)| !Path::new(p).is_file() && !(ctx.dry && *p == SYSTEM_BIN))
        .map(|(_, n)| *n)
        .collect();
    if !missing.is_empty() {
        return vec![Action::Note(format!("the login screen cannot be set up until these are installed: {}", missing.join(", ")))];
    }
    let user = me();
    let shared = Path::new(backend::SHARED_DIR);
    let mine = std::fs::metadata(shared).is_ok_and(|m| m.uid() == unsafe { libc::getuid() });
    if !mine {
        out.push(sudo(
            "folder for the login screen theme and wallpaper",
            &["install", "-d", "-m755", "-o", &user, backend::SHARED_DIR],
        ));
    }
    if !mine || !shared.join("wallpaper.png").is_file() {
        out.push(call("copy the current theme and wallpaper there", || backend::sync(None)));
    }
    out.extend(ctx.ensure(GREETD_CONF, include_bytes!("../assets/greetd.toml")));
    if !enabled("greetd.service") {
        // --force: sustituye a otro gestor de sesión (los dos usan display-manager.service).
        out.push(sudo("enable greetd on next boot", &["systemctl", "enable", "--force", "greetd.service"]));
    }
    if output("systemctl", &["get-default"]) != "graphical.target" {
        out.push(sudo("boot into graphical mode", &["systemctl", "set-default", "graphical.target"]));
    }
    if Path::new(OLD_SYSTEM_BIN).is_file() {
        out.push(sudo("remove the binary with the old name", &["rm", OLD_SYSTEM_BIN]));
    }
    out
}

fn polkit(ctx: &Ctx) -> Vec<Action> {
    let mut out: Vec<Action> = ctx.ensure(POLKIT_RULE, include_bytes!("../assets/50-networkd-wheel.rules")).into_iter().collect();
    if !output("id", &["-nG"]).split_whitespace().any(|g| g == "wheel") {
        out.push(Action::Note("you are not in the wheel group: the ethernet button will ask for a password".into()));
    }
    out
}

// ---------------------------------------------------------------- Arranque

/// El tema "g0": el spinner de Plymouth con el logo centrado, sobre negro.
fn theme_conf(spinner: &str) -> String {
    let keys = [
        ("ImageDir", format!("{THEMES}/g0")),
        ("WatermarkHorizontalAlignment", ".5".into()),
        ("WatermarkVerticalAlignment", ".5".into()),
        ("HorizontalAlignment", ".5".into()),
        ("VerticalAlignment", ".68".into()),
        ("UseFirmwareBackground", "false".into()),
        ("BackgroundStartColor", "0x000000".into()),
        ("BackgroundEndColor", "0x000000".into()),
        ("Transition", "none".into()),
    ];
    let mut lines: Vec<String> =
        spinner.lines().map(|l| if l.starts_with("Name=") { "Name=g0".into() } else { l.to_string() }).collect();
    for (key, value) in keys {
        let prefix = format!("{key}=");
        let mut found = false;
        for line in lines.iter_mut().filter(|l| l.starts_with(&prefix)) {
            *line = format!("{prefix}{value}");
            found = true;
        }
        if !found {
            if let Some(i) = lines.iter().position(|l| l == "[two-step]") {
                lines.insert(i + 1, format!("{prefix}{value}"));
            }
        }
    }
    lines.join("\n") + "\n"
}

/// Los archivos del tema, a partir del spinner instalado.
fn theme_files() -> std::io::Result<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(Path::new(THEMES).join("spinner"))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        match name.as_str() {
            "watermark.png" => {}
            "spinner.plymouth" => {
                out.push(("g0.plymouth".into(), theme_conf(&std::fs::read_to_string(entry.path())?).into_bytes()))
            }
            _ if entry.path().is_file() => out.push((name, std::fs::read(entry.path())?)),
            _ => {}
        }
    }
    out.push(("watermark.png".into(), include_bytes!("../assets/plymouth-watermark.png").to_vec()));
    Ok(out)
}

/// mkinitcpio.conf con `plymouth` en HOOKS: tras kms, o tras udev/systemd. Ok(None) si ya
/// está; Err si la línea no se entiende.
fn add_hook(conf: &str) -> Result<Option<String>, &'static str> {
    let is_hooks = |l: &&str| l.trim_start().starts_with("HOOKS=") || l.trim_start().starts_with("HOOKS+=");
    let line = conf.lines().rfind(is_hooks).ok_or("it has no HOOKS")?;
    let inner = line.trim().strip_prefix("HOOKS=(").and_then(|l| l.strip_suffix(')')).ok_or("HOOKS is not on a single line")?;
    let mut hooks: Vec<&str> = inner.split_whitespace().collect();
    if hooks.contains(&"plymouth") {
        return Ok(None);
    }
    let after = ["kms", "udev", "systemd"].iter().find_map(|h| hooks.iter().position(|x| x == h));
    let mut at = after.ok_or("HOOKS has neither udev nor systemd")? + 1;
    // Siempre antes de pedir la contraseña del disco.
    if let Some(crypt) = hooks.iter().position(|h| matches!(*h, "encrypt" | "sd-encrypt")) {
        at = at.min(crypt);
    }
    hooks.insert(at, "plymouth");
    let new = format!("HOOKS=({})", hooks.join(" "));
    // Solo la última línea HOOKS, que es la que vale.
    let start = line.as_ptr() as usize - conf.as_ptr() as usize;
    Ok(Some(format!("{}{new}{}", &conf[..start], &conf[start + line.len()..])))
}

/// Añade a una línea de comandos los parámetros que falten (respeta los que ya tengan valor).
fn add_params(cmdline: &str) -> String {
    let mut out = cmdline.trim_end().to_string();
    for p in KERNEL_PARAMS {
        let key = p.split('=').next().unwrap_or(p);
        let has = cmdline.split_whitespace().any(|w| w == *p || (p.contains('=') && w.split('=').next() == Some(key)));
        if !has {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(p);
        }
    }
    out
}

/// Aplica `add_params` a lo que sigue a cada una de `keys` al principio de una línea.
fn edit_lines(text: &str, keys: &[&str]) -> String {
    let edit = |line: &str| {
        let body = line.trim_start();
        let indent = &line[..line.len() - body.len()];
        match keys.iter().find(|k| body.get(..k.len()).is_some_and(|b| b.eq_ignore_ascii_case(k))) {
            Some(k) => {
                let rest = &body[k.len()..];
                let value = rest.trim_start();
                let gap = &rest[..rest.len() - value.len()];
                format!("{indent}{}{gap}{}", &body[..k.len()], add_params(value))
            }
            None => line.to_string(),
        }
    };
    let mut out: Vec<String> = text.split('\n').map(edit).collect();
    if out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
        return out.join("\n") + "\n";
    }
    out.join("\n")
}

/// /etc/default/grub: dentro de las comillas de GRUB_CMDLINE_LINUX_DEFAULT.
fn edit_grub(text: &str) -> Option<String> {
    const KEY: &str = "GRUB_CMDLINE_LINUX_DEFAULT=";
    let line = text.lines().find(|l| l.starts_with(KEY))?;
    let value = &line[KEY.len()..];
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let inner = value.strip_prefix(quote)?.strip_suffix(quote)?;
    Some(text.replacen(line, &format!("{KEY}{quote}{}{quote}", add_params(inner)), 1))
}

/// ¿mkinitcpio genera imágenes unificadas (UKI)? Entonces los parámetros van dentro.
fn uses_uki() -> bool {
    let presets = std::fs::read_dir("/etc/mkinitcpio.d").into_iter().flatten().flatten();
    presets.filter_map(|e| std::fs::read_to_string(e.path()).ok()).any(|t| t.lines().any(|l| !l.starts_with('#') && l.contains("_uki=")))
}

/// Parámetros del kernel, donde los guarde esta máquina.
fn cmdline(ctx: &Ctx, rebuild: &mut bool) -> Vec<Action> {
    let mut out = Vec::new();
    let (mut found, mut unknown) = (false, false);
    let mut consider = |path: &Path, edit: &dyn Fn(&str) -> Option<String>| -> bool {
        match ctx.read(path) {
            Content::Is(data) => {
                let text = String::from_utf8_lossy(&data).into_owned();
                let Some(new) = edit(&text) else { return false };
                found = true;
                let changed = new != text;
                if changed {
                    out.push(Action::Write { path: path.into(), content: new.into_bytes() });
                }
                changed
            }
            Content::Unknown => {
                unknown = true;
                false
            }
            Content::Missing => false,
        }
    };
    if uses_uki() {
        *rebuild |= consider(Path::new("/etc/kernel/cmdline"), &|t| Some(add_params(t) + "\n"));
    }
    let grub = consider(Path::new("/etc/default/grub"), &edit_grub);
    // Solo si tienen alguna línea de parámetros (con UKI no la llevan).
    let with_keys = |keys: &'static [&'static str]| {
        move |t: &str| {
            let has = t.lines().any(|l| keys.iter().any(|k| l.trim_start().to_ascii_lowercase().starts_with(k)));
            has.then(|| edit_lines(t, keys))
        }
    };
    let limine = with_keys(&["cmdline:", "kernel_cmdline:"]);
    for boot in ["/boot", "/efi", "/boot/efi"] {
        for conf in ["limine.conf", "limine/limine.conf", "EFI/BOOT/limine.conf", "EFI/limine/limine.conf"] {
            consider(&Path::new(boot).join(conf), &limine);
        }
        let entries = Path::new(boot).join("loader/entries");
        for entry in list_dir(ctx, &entries).into_iter().filter(|n| n.ends_with(".conf")) {
            consider(&entries.join(entry), &with_keys(&["options "]));
        }
    }
    if grub {
        out.push(sudo("regenerate the GRUB menu", &["grub-mkconfig", "-o", "/boot/grub/grub.cfg"]));
    }
    if !found {
        out.push(Action::Note(if unknown {
            "kernel parameters: only root can read them; they will be checked when installing".into()
        } else {
            format!("unknown boot loader: add by hand `{}`", KERNEL_PARAMS.join(" "))
        }));
    }
    out
}

fn list_dir(ctx: &Ctx, dir: &Path) -> Vec<String> {
    match std::fs::read_dir(dir) {
        Ok(d) => d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && !ctx.dry => {
            output("sudo", &["ls", "-1", &dir.to_string_lossy()]).lines().map(str::to_string).collect()
        }
        Err(_) => Vec::new(),
    }
}

fn boot(ctx: &Ctx) -> Vec<Action> {
    let files = match theme_files() {
        Ok(f) => f,
        Err(_) => return vec![Action::Note("the boot screen cannot be set up until plymouth is installed".into())],
    };
    let mut out = Vec::new();
    let pending = state_file("initramfs-pending");
    let mut rebuild = pending.exists();

    let dst = Path::new(THEMES).join("g0");
    if files.iter().any(|(name, data)| std::fs::read(dst.join(name)).ok().as_ref() != Some(data)) {
        rebuild = true;
        out.push(call(format!("install the Plymouth theme in {} (with sudo)", dst.display()), move || {
            let dir = staging()?.join("theme");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let mut args: Vec<String> = ["install", "-Dm644", "-t"].iter().map(|s| s.to_string()).collect();
            args.push(dst.to_string_lossy().into_owned());
            for (name, data) in files {
                let path = dir.join(name);
                std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
                args.push(path.to_string_lossy().into_owned());
            }
            root_exec(&args.iter().map(String::as_str).collect::<Vec<_>>())
        }));
    }
    if output("plymouth-set-default-theme", &[]) != "g0" {
        rebuild = true;
        out.push(sudo("use that theme", &["plymouth-set-default-theme", "g0"]));
    }
    let mkinitcpio = Path::new("/etc/mkinitcpio.conf");
    if let Ok(conf) = std::fs::read_to_string(mkinitcpio) {
        // Un archivo de conf.d puede redefinir HOOKS: entonces manda él.
        let mut drop_ins: Vec<PathBuf> =
            std::fs::read_dir("/etc/mkinitcpio.conf.d").into_iter().flatten().flatten().map(|e| e.path()).collect();
        drop_ins.sort();
        let (path, conf) = drop_ins
            .into_iter()
            .rev()
            .filter_map(|p| std::fs::read_to_string(&p).ok().map(|t| (p, t)))
            .find(|(_, t)| t.lines().any(|l| l.trim_start().starts_with("HOOKS")))
            .unwrap_or((mkinitcpio.to_path_buf(), conf));
        match add_hook(&conf) {
            Ok(None) => {}
            Ok(Some(new)) => {
                rebuild = true;
                out.push(Action::Write { path, content: new.into_bytes() });
            }
            Err(why) => out.push(Action::Note(format!("{}: {why}; add `plymouth` by hand", path.display()))),
        }
    }
    out.extend(cmdline(ctx, &mut rebuild));
    if rebuild && have("mkinitcpio") {
        // La marca queda si se interrumpe a medias: la próxima vez se regenera igualmente.
        let mark = pending.clone();
        out.insert(0, call("mark the boot image as pending", move || {
            let dir = mark.parent().ok_or("path has no parent folder")?;
            std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&mark, "")).map_err(|e| e.to_string())
        }));
        out.push(sudo("rebuild the boot image", &["mkinitcpio", "-P"]));
        out.push(call("remove the mark", move || std::fs::remove_file(&pending).map_err(|e| e.to_string())));
    } else if rebuild {
        out.push(Action::Note("no mkinitcpio: rebuild the boot image yourself to include Plymouth".into()));
    }
    out
}

// ---------------------------------------------------------------- Servicios y final

fn services(_: &Ctx) -> Vec<Action> {
    let mut out = Vec::new();
    if !enabled("bluetooth.service") {
        out.push(sudo("enable Bluetooth", &["systemctl", "enable", "--now", "bluetooth.service"]));
    }
    if !enabled("iwd.service") {
        // Cambiar quién lleva el WiFi puede dejar sin red: con otro activo, lo decide el usuario.
        let other = ["NetworkManager.service", "wpa_supplicant.service", "connman.service"].into_iter().find(|u| active(u));
        out.push(match other {
            Some(unit) => Action::Note(format!("the WiFi panel needs iwd, but {unit} manages the network: leaving it as is")),
            None => sudo("enable iwd (WiFi)", &["systemctl", "enable", "--now", "iwd.service"]),
        });
    }
    out
}

fn finish(_: &Ctx) -> Vec<Action> {
    let mut out = Vec::new();
    let machine = dot::home().join(".config/machine");
    let (env, example) = (machine.join("machine.env"), machine.join("machine.env.example"));
    if !env.exists() && example.is_file() {
        out.push(call(format!("create {} (adjust it: keyboard, font size)", env.display()), move || {
            std::fs::copy(&example, &env).map(|_| ()).map_err(|e| e.to_string())
        }));
    }
    out.push(call("apply the colors", || {
        themegen::apply(None, None, false);
        Ok(())
    }));
    out.push(if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        call("restart the shell", || if service::restart() == 0 { Ok(()) } else { Err("the shell did not start".into()) })
    } else {
        Action::Note("no graphical session: the shell will start with Hyprland".into())
    });
    out
}

// ---------------------------------------------------------------- Línea de órdenes

type Step = (&'static str, &'static str, fn(&Ctx) -> Vec<Action>);
/// En este orden: cada paso puede necesitar lo que deja el anterior.
const STEPS: &[Step] = &[
    ("packages", "Packages", packages),
    ("binary", "Binary", binary),
    ("dotfiles", "Dotfiles", dotfiles),
    ("greeter", "Login screen (greetd)", greeter),
    ("polkit", "Permissions (polkit)", polkit),
    ("boot", "Boot (Plymouth and kernel)", boot),
    ("services", "Services", services),
    ("finish", "Colors and shell", finish),
];

/// Para help.rs: las opciones y los pasos.
pub fn help() -> String {
    let mut out = String::from(
        "Compares this machine with what the shell needs, shows only what is missing and asks\n\
         before each step. Safe to run again. Run it as your user: it calls sudo when needed.\n\n\
         Options:\n  \
         -n, --dry-run  Show the changes without applying them\n  \
         -y, --yes      Apply everything without asking\n\n\
         Steps (all by default):\n",
    );
    for (id, title, _) in STEPS {
        out += &format!("  {id:<10} {title}\n");
    }
    out
}

fn confirm() -> bool {
    print!("  Apply? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}

pub fn cli(args: &[String]) -> i32 {
    let (mut dry, mut yes, mut only) = (false, false, HashSet::new());
    for a in args {
        match a.as_str() {
            "--dry-run" | "-n" => dry = true,
            "--yes" | "-y" => yes = true,
            id if STEPS.iter().any(|(s, ..)| *s == id) => {
                only.insert(id);
            }
            _ => {
                eprintln!("g0-shell install: unknown option or step `{a}`\nRun `g0-shell install --help` to see them.");
                return 1;
            }
        }
    }
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("g0-shell install: run it as your user, without sudo (it asks for it when needed)");
        return 1;
    }
    if !dry && !yes && !std::io::stdin().is_terminal() {
        eprintln!("g0-shell install: cannot ask without a terminal; use --dry-run or --yes");
        return 1;
    }
    let ctx = Ctx { dry };
    let mut code = 0;
    for (_, title, plan) in STEPS.iter().filter(|(id, ..)| only.is_empty() || only.contains(id)) {
        println!("\n== {title}");
        // Se calcula al llegar: depende de lo que hayan dejado los pasos anteriores.
        let actions = plan(&ctx);
        if actions.is_empty() {
            println!("  ✓ nothing to do");
            continue;
        }
        for a in &actions {
            println!("  {}", a.describe());
        }
        if dry || actions.iter().all(|a| matches!(a, Action::Note(_))) {
            continue;
        }
        if !yes && !confirm() {
            println!("  skipped");
            continue;
        }
        let result = actions.into_iter().try_for_each(Action::apply);
        if let Ok(dir) = staging() {
            let _ = std::fs::remove_dir_all(dir);
        }
        match result {
            Ok(()) => println!("  ✓ done"),
            Err(e) => {
                // Los pasos siguientes comprueban por sí mismos si tienen lo que necesitan.
                eprintln!("  ✗ {e}\n  (the rest of this step was not applied; you can run `g0-shell install` again)");
                code = 1;
            }
        }
    }
    if dry {
        println!("\nDry run: nothing was changed.");
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_goes_after_kms_and_before_encrypt() {
        let conf = "# HOOKS=(base)\nMODULES=()\nHOOKS=(base udev autodetect kms keyboard encrypt filesystems)\n# fin\n";
        let new = add_hook(conf).unwrap().unwrap();
        assert_eq!(new, "# HOOKS=(base)\nMODULES=()\nHOOKS=(base udev autodetect kms plymouth keyboard encrypt filesystems)\n# fin\n");
        assert!(add_hook(&new).unwrap().is_none());
        assert!(add_hook("HOOKS=(base systemd sd-encrypt kms)").unwrap().unwrap().contains("systemd plymouth sd-encrypt"));
        assert!(add_hook("HOOKS=(base udev\n kms)\n").is_err());
        assert!(add_hook("MODULES=()\n").is_err());
    }

    #[test]
    fn params_are_added_once() {
        let new = add_params("root=UUID=x rw loglevel=4\n");
        assert_eq!(new, "root=UUID=x rw loglevel=4 quiet vt.global_cursor_default=0 splash");
        assert_eq!(add_params(&new), new);
    }

    #[test]
    fn bootloader_files() {
        let limine = "timeout: 3\n\n/Arch\n    protocol: linux\n    cmdline: root=x rw\n    module_path: boot():/i.img\n";
        let new = edit_lines(limine, &["cmdline:", "kernel_cmdline:"]);
        assert_eq!(new, limine.replace("root=x rw", "root=x rw quiet loglevel=3 vt.global_cursor_default=0 splash"));
        let entry = "title Arch\noptions root=x rw\n";
        assert!(edit_lines(entry, &["options "]).ends_with("options root=x rw quiet loglevel=3 vt.global_cursor_default=0 splash\n"));
        let grub = "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX_DEFAULT=\"loglevel=3 quiet\"\nGRUB_CMDLINE_LINUX=\"\"\n";
        let new = edit_grub(grub).unwrap();
        assert!(new.contains("GRUB_CMDLINE_LINUX_DEFAULT=\"loglevel=3 quiet vt.global_cursor_default=0 splash\"\nGRUB_CMDLINE_LINUX=\"\""));
        assert_eq!(edit_grub(&new).unwrap(), new);
    }

    #[test]
    fn theme_overrides_and_adds_keys() {
        let conf = theme_conf("[Plymouth Theme]\nName[es]=Spinner\nName=Spinner\n\n[two-step]\nVerticalAlignment=.7\n");
        assert!(conf.contains("Name[es]=Spinner\nName=g0\n"));
        assert_eq!(conf.matches("\nVerticalAlignment=").count(), 1);
        assert!(conf.contains("\nVerticalAlignment=.68\n") && conf.contains("\nUseFirmwareBackground=false\n"));
    }
}
