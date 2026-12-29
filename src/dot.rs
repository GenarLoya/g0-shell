//! `g0-shell dot …`: git sobre el repo de dotfiles.
//!
//! El repo es bare (~/.g0-dotfiles) y su carpeta de trabajo es todo el home. Lo que se
//! escriba detrás de `dot` va tal cual a git, menos:
//!
//!   dot sync            trae y sube los commits; si las historias divergen, para
//!   clean, add -A,      bloqueados: para git "sin seguimiento" es el home entero
//!   stash -u sin rutas

use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

pub fn repo_dir() -> PathBuf {
    home().join(".g0-dotfiles")
}

/// Donde estaba antes de llamarse g0-dotfiles (`install` lo mueve).
pub fn old_repo_dir() -> PathBuf {
    home().join(".dotfiles")
}

fn current_repo() -> Option<PathBuf> {
    [repo_dir(), old_repo_dir()].into_iter().find(|d| d.join("HEAD").is_file())
}

/// git con el repo `dir` y el home como carpeta de trabajo.
pub fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("--git-dir").arg(dir).arg("--work-tree").arg(home());
    cmd
}

/// Salida de git (None si falla).
pub fn read(dir: &Path, args: &[&str]) -> Option<String> {
    let out = git(dir).args(args).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// Por qué no se deja pasar una orden (None = adelante). `at_home`: "." es el home entero.
fn blocked(args: &[String], at_home: bool) -> Option<&'static str> {
    // La orden, saltando las opciones globales de git.
    let mut i = 0;
    while let Some(a) = args.get(i).filter(|a| a.starts_with('-')) {
        i += if ["-c", "-C", "--git-dir", "--work-tree", "--namespace"].contains(&a.as_str()) { 2 } else { 1 };
    }
    let cmd = args.get(i)?.as_str();
    let rest = &args[i + 1..];
    let split = rest.iter().position(|a| a == "--");
    let (opts, after) = rest.split_at(split.unwrap_or(rest.len()));
    // Opción larga, o su letra en un grupo corto (-Af).
    let has = |long: &[&str], short: char| {
        opts.iter().any(|o| long.contains(&o.as_str()) || (o.starts_with('-') && !o.starts_with("--") && o.contains(short)))
    };
    let paths: Vec<&str> =
        opts.iter().filter(|o| !o.starts_with('-')).chain(after.iter().skip(1)).map(String::as_str).collect();
    let home = home();
    let whole_home = paths.iter().any(|p| (at_home && matches!(*p, "." | "./" | "*" | ":/")) || *p == ":/" || Path::new(p) == home);
    match cmd {
        "clean" => Some("`clean` would delete files across your whole home"),
        "add" | "stage" if whole_home || (has(&["--all"], 'A') && paths.is_empty()) => {
            Some("it would add your whole home; name the paths")
        }
        "stash" if has(&["--include-untracked", "--all"], 'u') || has(&[], 'a') => {
            // Las rutas de `stash push` van después de `--`.
            (after.len() < 2 || whole_home).then_some("it would stash (and remove) your whole home; name the paths after `--`")
        }
        _ => None,
    }
}

pub fn cli(args: &[String]) -> i32 {
    let Some(dir) = current_repo() else {
        eprintln!("g0-shell dot: {} does not exist; create it with `g0-shell install dotfiles`", repo_dir().display());
        return 1;
    };
    if args.first().is_some_and(|a| a == "sync") {
        return match sync(&dir) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("g0-shell dot sync: {e}");
                1
            }
        };
    }
    let at_home = std::env::current_dir().is_ok_and(|d| d == home());
    if let Some(why) = blocked(args, at_home) {
        eprintln!("g0-shell dot: refusing to run: {why}");
        return 1;
    }
    let e = git(&dir).args(args).exec();
    eprintln!("g0-shell dot: git: {e}");
    1
}

fn run(dir: &Path, args: &[&str]) -> Result<(), String> {
    match git(dir).args(args).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err(format!("`git {}` failed", args.join(" "))),
        Err(e) => Err(format!("git: {e}")),
    }
}

/// Trae y sube. Nunca mezcla ni descarta nada: lo que no sea un avance limpio lo decide
/// el usuario.
fn sync(dir: &Path) -> Result<(), String> {
    run(dir, &["fetch", "--quiet", "origin"])?;
    let counts = read(dir, &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"])
        .ok_or("the branch has no upstream (git push -u origin <branch>)")?;
    let mut n = counts.split_whitespace().map(|n| n.parse::<u32>().unwrap_or(0));
    let (ahead, behind) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
    let dirty = read(dir, &["status", "--short", "--untracked-files=no"]).unwrap_or_default();
    if ahead > 0 && behind > 0 {
        return Err(format!(
            "the histories diverged ({ahead} commits here, {behind} on the remote). Your call: `g0-shell dot rebase @{{u}}` or `g0-shell dot merge @{{u}}`"
        ));
    }
    if behind > 0 {
        // Si algún archivo local lo impide, git lo dice y no toca nada.
        run(dir, &["merge", "--ff-only", "@{upstream}"])?;
    }
    if ahead > 0 {
        run(dir, &["push"])?;
    }
    match (ahead, behind) {
        (0, 0) => println!("Dotfiles up to date."),
        (0, b) => println!("Pulled {b} commit(s)."),
        (a, _) => println!("Pushed {a} commit(s)."),
    }
    if !dirty.is_empty() {
        println!("Uncommitted changes:\n{dirty}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(line: &str) -> bool {
        let args: Vec<String> = line.split_whitespace().map(str::to_string).collect();
        blocked(&args, true).is_some()
    }

    #[test]
    fn dangerous_commands_are_blocked() {
        for bad in [
            "clean -fd", "-c a.b=c clean -n", "add -A", "add --all", "add .", "add -f -- .", "add -Av", "add -u .",
            "stash -u", "stash push -u", "stash push --include-untracked -m x", "stash -a", "stash push -u -- .",
        ] {
            assert!(stops(bad), "{bad}");
        }
        for good in [
            "status", "status -s", "add .config/hypr", "add -u", "add -A .config/hypr", "add -- .config/kitty/kitty.conf",
            "stash", "stash push -u -m x -- .config/hypr", "stash pop", "commit -am msg", "log --all", "diff", "push",
        ] {
            assert!(!stops(good), "{good}");
        }
    }
}
