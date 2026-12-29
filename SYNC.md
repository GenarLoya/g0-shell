# Sincronizar los dotfiles en otra PC (instrucciones para un agente)

Objetivo: dejar esta máquina con los mismos dotfiles que la PC principal (usuario
`genarold`, Arch Linux, Hyprland con config en Lua y la barra `gpui-shell`).

Lee todo antes de empezar. Responde al usuario en español.

## Reglas

- **No ejecutes `sudo`.** Cuando algo lo necesite, dale al usuario el comando exacto y
  espera a que lo ejecute él.
- La shell del usuario es **fish**: cualquier comando que le des debe ir en sintaxis fish.
  Tú puedes ejecutar en bash.
- **No borres ni sobrescribas archivos del usuario** sin moverlos antes a
  `~/.dotfiles-backup/` (conservando la ruta) y sin avisarle.
- No cierres procesos que no hayas lanzado tú, salvo la barra (paso 5).
- No ejecutes `cargo fmt` en `~/.config/gpui-shell`.
- **Nunca uses `git stash -u`, `git clean` ni `git add -A` en este repo sin limitar las rutas.**
  El work-tree es todo `$HOME`, así que para git "untracked" es todo el home.

## El repo

Es un repo bare:

- Repo: `~/.dotfiles`
- Work-tree: `$HOME`
- Rama: `gpui-shell`
- Remoto: `https://github.com/GenarLoya/g0Dots-bare.git`

Para operar con él:

```bash
dot() { git --git-dir="$HOME/.dotfiles" --work-tree="$HOME" "$@"; }
```

Para el usuario, en fish, el atajo persistente es:
`alias --save dot 'git --git-dir=$HOME/.dotfiles --work-tree=$HOME'`.

## 1. Comprobar el estado

```bash
test -d ~/.dotfiles && echo existe || echo no-existe
pacman -Qq hyprland kitty rustup 2>&1
```

## 2a. Si `~/.dotfiles` ya existe

```bash
dot fetch origin
dot status -s
dot status -s -uall -- $(dot ls-tree -d --name-only origin/gpui-shell .config/ | tr '\n' ' ')
```

Si hay cambios locales, enséñaselos al usuario y pregúntale si los guardas. Para guardarlos,
haz un stash limitado a las carpetas del repo. Excluye `.config/gpui-shell/target`:

```bash
dot stash push -u -m "local antes de sincronizar" -- <carpetas de la lista anterior>
```

Luego:

```bash
dot checkout gpui-shell
dot pull --ff-only origin gpui-shell
```

Si `--ff-only` falla porque las historias divergen, **para y pregunta al usuario**. No hagas
reset ni merge por tu cuenta.

## 2b. Si no existe

```bash
git clone --bare https://github.com/GenarLoya/g0Dots-bare.git ~/.dotfiles
dot config status.showUntrackedFiles no
dot checkout gpui-shell
```

Si el checkout se queja de archivos que ya existen, muévelos a `~/.dotfiles-backup/`
(conservando la ruta relativa al home), vuelve a intentarlo y dile al usuario qué moviste.

Al terminar, `dot log --oneline -1` debe coincidir con `dot log --oneline -1 origin/gpui-shell`.

## 3. Paquetes

Los dotfiles no instalan paquetes. Comprueba con `pacman -Qq <paquete>` qué falta y pásale
al usuario un único `sudo pacman -S --needed ...` con lo que falte. Los paquetes de AUR se
instalan con su helper (`paru`/`yay`, si tiene alguno).

- **Repos oficiales:** `hyprland` `kitty` `rustup` `pipewire-pulse` `wireplumber`
  `libnotify` `brightnessctl` `playerctl` `iwd` `grim` `wl-clipboard`
  `libxkbcommon` `vulkan-icd-loader`
- **AUR:** `elephant-bin` y sus proveedores (`elephant-calc-bin`, `elephant-clipboard-bin`,
  `elephant-desktopapplications-bin`, `elephant-menus-bin`, `elephant-providerlist-bin`,
  `elephant-runner-bin`, `elephant-websearch-bin`)
- **Solo para greeter y arranque (opcional, paso 6):** `greetd` `cage` `plymouth`

Rust: si `cargo` no existe tras instalar rustup, ejecuta `rustup default stable` (no necesita
sudo).

## 4. Compilar e instalar gpui-shell

```bash
cd ~/.config/gpui-shell
cargo build --release
install -Dm755 target/release/gpui-shell ~/.local/bin/gpui-shell
```

La primera compilación tarda varios minutos. El crate `vendor/gpui_platform_linux` es una
copia parcheada (ext-session-lock) referenciada desde `[patch.crates-io]` en `Cargo.toml`:
no la cambies por la versión de crates.io.

Si falla por una librería del sistema que falta, identifica el paquete y pídeselo al usuario.

## 5. Aplicar (solo si hay una sesión de Hyprland abierta)

```bash
~/.local/bin/gpui-shell theme apply   # genera colores en las carpetas .gen (no están en git)
~/.local/bin/gpui-shell restart       # arranca o reinicia la shell con el binario nuevo
hyprctl reload
```

Si no hay sesión gráfica, no hace falta: `~/.config/hypr/modules/autostart.lua` lanza
`gpui-shell` al iniciar Hyprland, y este servicio levanta y vigila el splash, la barra
(que también dibuja el fondo de pantalla) y `elephant`. Dile al usuario que, al
entrar, ejecute `gpui-shell theme apply` una vez.

`gpui-shell restart` cierra el servicio y la barra y arranca uno nuevo, que adopta `elephant` si
ya corre. También se cierran el lanzador o los menús que estén abiertos; el bloqueo no se toca.

## 6. Configuración del sistema (necesita sudo; dásela al usuario, opcional)

El repo no cubre nada de esto. Pregunta al usuario qué quiere replicar.

**Binario del greeter y del bloqueo** (hay que repetirlo tras cada recompilación):

```fish
sudo install -Dm755 ~/.local/bin/gpui-shell /usr/local/bin/gpui-shell
```

**greetd** (`/etc/greetd/config.toml`, después `sudo systemctl enable greetd`):

```toml
[terminal]
vt = 1

[default_session]
command = "systemd-cat -t gpui-greeter cage -s -m last -- /usr/local/bin/gpui-shell greeter"
user = "greeter"
```

El `systemd-cat` manda los avisos de libseat/cage al journal en vez de pintarlos en la TTY.

**Plymouth** (tema `g0`):

1. Añade `plymouth` justo después de `kms` en `HOOKS` de `/etc/mkinitcpio.conf`.
2. Ejecuta `sudo ~/.config/plymouth/install-theme.sh`. Sin sudo se niega a correr. Regenera
   el initramfs con `plymouth-set-default-theme -R g0`.

**Línea de comandos del kernel:** añadir `quiet loglevel=3 vt.global_cursor_default=0 splash`
en la entrada del bootloader. En la PC principal es Limine (`/boot/EFI/BOOT/limine.conf`).
Comprueba antes qué bootloader usa esta máquina y no edites nada sin confirmación.

## 7. Informe final

Dile al usuario en pocas líneas:

- en qué commit quedó (`dot log --oneline -1`)
- qué archivos se movieron a `~/.dotfiles-backup/` o se guardaron en el stash
- si la compilación terminó y dónde quedó el binario
- qué comandos con sudo le quedan pendientes
