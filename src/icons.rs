//! Iconos de aplicaciones por nombre (especificación freedesktop, simplificada).
//!
//! Tema: el de GNOME (gsettings icon-theme) y los que hereda, luego hicolor y, al final,
//! /usr/share/pixmaps. Dentro de cada tema se prefiere SVG escalable y, si no, el PNG más
//! grande. Los resultados se guardan en memoria (también los que no se encuentran).

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

struct Theme {
    /// Carpetas del tema en cada carpeta base, de mejor a peor (escalables primero).
    dirs: Vec<PathBuf>,
}

fn bases() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut v = vec![
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share")).join("icons"),
        home.join(".icons"),
    ];
    let data = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    v.extend(data.split(':').filter(|s| !s.is_empty()).map(|d| PathBuf::from(d).join("icons")));
    v
}

/// Lee index.theme: (carpetas con su tamaño y si son escalables, temas heredados).
fn index(name: &str, bases: &[PathBuf]) -> Option<(Vec<(String, u32, bool)>, Vec<String>)> {
    let text = bases.iter().find_map(|b| std::fs::read_to_string(b.join(name).join("index.theme")).ok())?;
    let mut dirs: Vec<String> = Vec::new();
    let mut inherits = Vec::new();
    let mut info: HashMap<String, (u32, bool)> = HashMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(s) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = s.to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if section == "Icon Theme" {
            match k {
                "Directories" | "ScaledDirectories" => {
                    dirs.extend(v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from))
                }
                "Inherits" => inherits.extend(v.split(',').map(|s| s.trim().to_string())),
                _ => {}
            }
        } else {
            let e = info.entry(section.clone()).or_insert((0, false));
            match k {
                "Size" => e.0 = v.parse().unwrap_or(0),
                "Type" => e.1 |= v == "Scalable",
                _ => {}
            }
        }
    }
    let list = dirs
        .into_iter()
        // Los simbólicos son monocromos: solo si no hay otra cosa (van al final).
        .map(|d| {
            let (size, scalable) = info.get(&d).copied().unwrap_or((0, false));
            (d, size, scalable)
        })
        .collect();
    Some((list, inherits))
}

fn themes() -> &'static Vec<Theme> {
    static THEMES: OnceLock<Vec<Theme>> = OnceLock::new();
    THEMES.get_or_init(|| {
        let bases = bases();
        let current = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "icon-theme"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().trim_matches('\'').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Adwaita".into());
        let mut queue = vec![current];
        let mut seen = Vec::new();
        let mut out = Vec::new();
        while let Some(name) = (!queue.is_empty()).then(|| queue.remove(0)) {
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            let Some((mut dirs, inherits)) = index(&name, &bases) else { continue };
            // Escalables, luego de mayor a menor; los simbólicos al final.
            dirs.sort_by_key(|(d, size, scalable)| {
                (d.contains("symbolic"), !scalable, std::cmp::Reverse(*size))
            });
            let mut paths = Vec::new();
            for (d, _, _) in &dirs {
                for b in &bases {
                    let p = b.join(&name).join(d);
                    if p.is_dir() {
                        paths.push(p);
                    }
                }
            }
            out.push(Theme { dirs: paths });
            queue.extend(inherits);
            if queue.is_empty() && !seen.iter().any(|s| s == "hicolor") {
                queue.push("hicolor".into());
            }
        }
        out
    })
}

fn find(name: &str) -> Option<PathBuf> {
    let try_dir = |dir: &Path| {
        ["svg", "png"].iter().map(|ext| dir.join(format!("{name}.{ext}"))).find(|p| p.is_file())
    };
    for theme in themes() {
        if let Some(p) = theme.dirs.iter().find_map(|d| try_dir(d)) {
            return Some(p);
        }
    }
    ["/usr/share/pixmaps"].iter().find_map(|d| {
        ["svg", "png", "xpm"].iter().map(|ext| Path::new(d).join(format!("{name}.{ext}"))).find(|p| p.is_file())
    })
}

/// Ruta del icono `name` (nombre del tema o ruta absoluta).
pub fn lookup(name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.starts_with('/') {
        return Path::new(name).is_file().then(|| PathBuf::from(name));
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<PathBuf>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok().and_then(|c| c.get(name).cloned()) {
        return hit;
    }
    let found = find(name);
    if let Ok(mut c) = cache.lock() {
        c.insert(name.to_string(), found.clone());
    }
    found
}
