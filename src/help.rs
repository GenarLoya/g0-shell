//! Ayuda de la línea de órdenes: `g0-shell help [orden]` y `g0-shell <orden> --help`.
//!
//! Se mira antes que cualquier orden, para que pedir ayuda nunca ejecute nada (`lock --help`
//! no debe bloquear la pantalla).

use crate::install;
use std::io::IsTerminal;

struct Command {
    name: &'static str,
    args: &'static str,
    summary: &'static str,
    /// Lo que va detrás del resumen en la ayuda propia de la orden.
    details: &'static str,
}

const fn c(name: &'static str, args: &'static str, summary: &'static str, details: &'static str) -> Command {
    Command { name, args, summary, details }
}

const GROUPS: &[(&str, &[Command])] = &[
    ("Service", &[
        c("restart", "", "Restart the shell", "Closes the running service and bar, starts them again and waits for the bar.\nA locked screen stays locked."),
        c("bar", "", "Run only the bar, without the service", "The service runs this for you; use it alone only for debugging."),
    ]),
    ("Desktop", &[
        c("launcher", "[mode]", "Open or close the launcher", "\
Modes:
  (none)        Apps, calculator, menus and web search
  clipboard     Clipboard history
  menus:power   Power menu
  menus:system  Shell utilities
  calc, runner, websearch, providerlist, files, symbols, windows, bookmarks
                A single provider, if elephant has it installed"),
        c("panel", "[main|wifi|bluetooth]", "Open or close the control panel", ""),
        c("walls", "", "Open or close the wallpaper picker", ""),
        c("screenshot", "", "Take a screenshot and edit it", "\
Keys:
  1 2 3               Region, screen or window (before capturing)
  P L A R O           Pen, line, arrow, rectangle, ellipse (hold Shift to constrain)
  Ctrl+Z              Undo (Ctrl+Shift+Z to redo)
  Ctrl+Enter, Ctrl+C  Copy
  Ctrl+S              Copy and save to the Screenshots folder
  Esc                 Back, or close"),
        c("wallpaper", "<set <path>|random>", "Change the wallpaper", "\
  set <path>  Use this image
  random      Pick another one from ~/.config/hypr/walls"),
        c("nightlight", "[on|off|toggle|status|<0-100>]", "Warm the screen colors to rest your eyes", "\
  on, off, toggle  Switch it (toggle is the default)
  <0-100>          Turn it on at this strength; 0 turns it off
  status           Print the current setting

It is remembered between sessions and does not show up in screenshots."),
        c("theme", "[command]", "Change or show the color theme", "\
Commands:
  apply [wallpaper]  Generate the colors again (default)
  set <aura|auto>    Fixed Aura palette, or colors from the wallpaper
  toggle             Switch between the two
  mode               Print the current mode
  show [wallpaper]   Print the palette of a wallpaper"),
    ]),
    ("Session", &[
        c("lock", "[--demo]", "Lock the screen", "  --demo  Lock for real, but unlock with the password \"demo\" (for testing)"),
        c("greeter", "[--demo|sync [wallpaper]]", "Login screen, started by greetd", "\
  --demo            Try it in a window; the password is \"demo\"
  sync [wallpaper]  Copy the current colors and wallpaper to the login screen"),
        c("splash", "", "Loading screen shown when the session starts", "The service runs this for you."),
    ]),
    ("Setup", &[
        c("install", "[--dry-run] [--yes] [step…]", "Set up this machine, or check what is missing", ""),
        c("update", "", "Reinstall g0-shell from GitHub", "\
Builds the latest version with cargo and puts it in ~/.local/bin; it takes a few minutes.
Does nothing if there are no new commits. It does not restart the shell."),
        c("dot", "<sync|git command…>", "Manage the dotfiles with git", "\
Runs git on ~/.g0-dotfiles, with your home as the work tree.

  sync     Pull and push commits; stops if the histories diverged
  <other>  Passed to git as is: status, diff, add <path>, commit, log…

Commands that would touch your whole home are refused: `clean`, and
`add -A`, `add .` or `stash -u` without paths. For git's own help: g0-shell dot help"),
        c("help", "[command]", "Show this help", ""),
    ]),
];

fn find(name: &str) -> Option<&'static Command> {
    GROUPS.iter().flat_map(|(_, list)| *list).find(|c| c.name == name)
}

/// Negrita solo en una terminal (y sin NO_COLOR).
fn bold(text: &str) -> String {
    if std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) {
        format!("\x1b[1m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn overview() -> String {
    let mut out = format!(
        "g0-shell {} — desktop shell for Hyprland\n\n{}\n  g0-shell            Start the shell (service and bar)\n  g0-shell <command>\n",
        env!("CARGO_PKG_VERSION"),
        bold("Usage")
    );
    for (title, list) in GROUPS {
        out += &format!("\n{}\n", bold(title));
        for c in *list {
            out += &format!("  {:<12}{}\n", c.name, c.summary);
        }
    }
    out + "\nRun `g0-shell <command> --help` for its options.\n"
}

fn of(c: &Command) -> String {
    let sep = if c.args.is_empty() { "" } else { " " };
    let mut out = format!("{}\n\n{} g0-shell {}{sep}{}\n", c.summary, bold("Usage:"), c.name, c.args);
    let details = if c.name == "install" { install::help() } else { c.details.to_string() };
    if !details.is_empty() {
        out += &format!("\n{}\n", details.trim_end());
    }
    out
}

/// Atiende lo que sea pedir ayuda, y las órdenes que no existen. Some = código de salida;
/// None = hay que ejecutar la orden.
pub fn handle(args: &[String]) -> Option<i32> {
    let flag = |a: &String| a == "--help" || a == "-h";
    let first = args.first()?;
    if first == "--version" || first == "-V" {
        println!("g0-shell {}", env!("CARGO_PKG_VERSION"));
        return Some(0);
    }
    if first == "help" || flag(first) {
        return Some(match args.get(1).filter(|a| !flag(a)) {
            None => show(&overview()),
            Some(name) => find(name).map_or_else(|| unknown(name), |c| show(&of(c))),
        });
    }
    // Órdenes internas, sin ayuda a propósito: solo sirven para pruebas.
    if ["lock-test", "launcher-peek", "launcher-fx"].contains(&first.as_str()) {
        return None;
    }
    let Some(command) = find(first) else { return Some(unknown(first)) };
    // En `dot`, lo que siga a la orden es de git (`dot commit --help`).
    let asked = if first == "dot" { args.get(1).is_none_or(flag) } else { args[1..].iter().any(flag) };
    asked.then(|| show(&of(command)))
}

fn show(text: &str) -> i32 {
    use std::io::Write;
    // Sin `print!`: con `| head` la tubería se cierra antes y entraría en pánico.
    let _ = std::io::stdout().write_all(text.as_bytes());
    0
}

fn unknown(name: &str) -> i32 {
    eprintln!("g0-shell: unknown command `{name}`\nRun `g0-shell help` to see them all.");
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str) -> Option<i32> {
        handle(&line.split_whitespace().map(str::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn asking_for_help_never_runs_the_command() {
        for (_, list) in GROUPS {
            for c in *list {
                assert_eq!(run(&format!("{} --help", c.name)), Some(0), "{}", c.name);
                assert_eq!(run(&format!("help {}", c.name)), Some(0), "{}", c.name);
            }
        }
        for line in ["help", "--help", "-h", "--version", "lock --demo -h", "install boot --help", "dot"] {
            assert_eq!(run(line), Some(0), "{line}");
        }
    }

    #[test]
    fn commands_pass_and_typos_fail() {
        for line in ["", "bar", "lock", "restart", "launcher menus:power", "dot commit --help", "dot status -h", "lock-test"] {
            assert_eq!(run(line), None, "{line}");
        }
        assert_eq!(run("instal"), Some(1));
        assert_eq!(run("help nope"), Some(1));
    }
}
