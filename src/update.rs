//! `g0-shell update`: reinstala el binario desde GitHub con cargo, en ~/.local/bin.
//! Solo eso: ni reinicia la shell ni toca el sistema.

use crate::dot::home;
use std::process::Command;

const URL: &str = "https://github.com/GenarLoya/g0-shell";

pub fn cli(args: &[String]) -> i32 {
    if let Some(a) = args.first() {
        eprintln!("g0-shell update: unexpected argument `{a}`");
        return 1;
    }
    let root = home().join(".local");
    let mut cmd = Command::new("cargo");
    cmd.args(["install", "--git", URL, "--locked", "--root"]).arg(&root);
    // Un binario que cargo no instaló (copiado a mano) no lo pisa sin --force. Si lo
    // conoce, mejor sin él: así no recompila cuando no hay commits nuevos.
    let known = std::fs::read_to_string(root.join(".crates.toml")).is_ok_and(|t| t.contains("\"g0-shell "));
    if !known {
        cmd.arg("--force");
    }
    match cmd.status() {
        Ok(s) if s.success() => {
            println!("\nTo use the new version:\n  g0-shell install binary   Update the login screen too (asks for sudo)\n  g0-shell restart          Restart the shell");
            0
        }
        Ok(s) => {
            eprintln!("g0-shell update: cargo failed; the installed version was not changed");
            s.code().unwrap_or(1)
        }
        Err(e) => {
            eprintln!("g0-shell update: could not run cargo ({e}); install rustup and run `rustup default stable`");
            1
        }
    }
}
