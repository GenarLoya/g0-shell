//! Reproductor (MPRIS vía playerctl): gota propia junto a las estadísticas, que solo está
//! mientras haya algo reproduciéndose o en pausa. Sigue al último reproductor activo.
//! Baja del borde de la pantalla al empezar y se recoge hacia él al terminar.
//!
//! Dentro van también las barras de audio (visualizer.rs), que se abren cuando suena.
//!
//! El botón pausa y reanuda; un clic en el resto abre la tarjeta: carátula, posición
//! (arrastrable) y controles.

use crate::{
    modules::visualizer::Visualizer,
    popup::{self, Content, Rect},
    source::{Tx, watch},
    theme::Theme,
};
use gpui::{
    AnyElement, Context, Entity, Hsla, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels,
    Render, RenderImage, SharedString, Window, canvas, div, img, prelude::*, px,
};
use std::{
    io::{BufRead, BufReader},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

const PLAY: &str = "\u{F040A}";
const PAUSE: &str = "\u{F03E4}";
const NEXT: &str = "\u{F04AD}";
const PREVIOUS: &str = "\u{F04AE}";
const MUSIC: &str = "\u{F075A}";

/// Campos separados por US y registros cerrados con RS: un título puede llevar de todo,
/// incluso saltos de línea. Con `position` en el formato, playerctl avisa cada segundo.
const FORMAT: &str = "{{playerInstance}}\x1f{{status}}\x1f{{title}}\x1f{{artist}}\x1f{{album}}\x1f{{mpris:artUrl}}\x1f{{mpris:length}}\x1f{{position}}\x1e";

const CARD_W: f32 = 300.;
const COVER: f32 = 72.;
/// Lo que tarda la gota en bajar o en recogerse (s).
const SLIDE: f32 = 0.35;
/// Píxeles de la carátula decodificada (el doble, para pantallas escaladas).
const COVER_PX: u32 = 144;

#[derive(Clone, Default, PartialEq, Debug)]
struct Track {
    /// Nombre en el bus, para que las órdenes vayan a este reproductor y no a otro.
    instance: String,
    playing: bool,
    title: SharedString,
    artist: SharedString,
    album: SharedString,
    art: String,
    /// En segundos; 0 = desconocido (emisiones en directo).
    length: f64,
    position: f64,
}

fn parse(record: &str) -> Option<Track> {
    let f: Vec<&str> = record.split('\x1f').collect();
    let &[instance, status, title, artist, album, art, length, position] = f.as_slice() else { return None };
    if status == "Stopped" {
        return None;
    }
    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let secs = |s: &str| s.parse::<f64>().unwrap_or(0.).max(0.) / 1e6;
    let title = clean(title);
    Some(Track {
        instance: instance.to_string(),
        playing: status == "Playing",
        // Sin título (algunas webs): al menos, qué programa suena.
        title: if title.is_empty() { instance.split('.').next().unwrap_or(instance).to_string() } else { title }.into(),
        artist: clean(artist).into(),
        album: clean(album).into(),
        art: art.to_string(),
        length: secs(length),
        position: secs(position),
    })
}

/// Hilo: `playerctl --follow`, un registro por cambio; línea vacía = no queda ninguno.
fn follow(tx: Tx<Option<Track>>) {
    while !tx.is_closed() {
        // Muere con este hilo (PDEATHSIG): no quedan huérfanos al cerrar la barra.
        let child = unsafe {
            Command::new("playerctl")
                .args(["--follow", "metadata", "--format", FORMAT])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                    Ok(())
                })
                .spawn()
        };
        // Sin playerctl instalado: mirar de vez en cuando.
        let Ok(mut child) = child else {
            std::thread::sleep(Duration::from_secs(30));
            continue;
        };
        let mut out = BufReader::new(child.stdout.take().expect("stdout"));
        let mut buf = Vec::new();
        while out.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
            let track = if buf == b"\n" {
                None
            } else if buf.ends_with(b"\x1e\n") {
                parse(&String::from_utf8_lossy(&buf[..buf.len() - 2]))
            } else {
                // Salto de línea dentro de un campo: el registro sigue.
                continue;
            };
            buf.clear();
            if tx.unbounded_send(track).is_err() {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = tx.unbounded_send(None);
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// `%20` y demás de una URL file://.
fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    out
}

/// Carátula recortada a un cuadrado. Bloquea (disco o red): llamar en segundo plano.
fn load_cover(url: &str) -> Option<Arc<RenderImage>> {
    let bytes = if let Some(path) = url.strip_prefix("file://") {
        use std::os::unix::ffi::OsStringExt;
        std::fs::read(std::ffi::OsString::from_vec(percent_decode(path))).ok()?
    } else if url.starts_with("https://") || url.starts_with("http://") {
        let out = Command::new("curl")
            .args(["-fsSL", "--proto", "=http,https", "--max-time", "8", "--max-filesize", "10M", "--", url])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)?
    } else {
        return None;
    };
    let image = image::load_from_memory(&bytes).ok()?;
    let mut rgba = image.resize_to_fill(COVER_PX, COVER_PX, image::imageops::FilterType::CatmullRom).to_rgba8();
    // GPUI espera BGRA.
    for p in rgba.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

pub struct Player {
    track: Option<Track>,
    /// Lo último que sonó: es lo que se pinta mientras la gota se recoge.
    shown: Track,
    /// 0..=1: cuánto ha bajado la gota.
    presence: f32,
    last_frame: Option<Instant>,
    slow: f32,
    cover: Option<Arc<RenderImage>>,
    visualizer: Entity<Visualizer>,
    rect: Rect,
    card: Content,
}

impl Player {
    pub fn new(cx: &mut Context<Self>) -> Self {
        watch(cx, "player", follow, Self::set_track);
        let me = cx.entity();
        let rect = popup::rect();
        let card = Content::new(move |cx| {
            let player = me.clone();
            cx.new(|cx| Card::new(player, cx)).into()
        })
        .liquid();
        // Depuración: G0_SHELL_DEBUG_PLAYER=s abre la tarjeta sola tras s segundos.
        popup::debug_pin("G0_SHELL_DEBUG_PLAYER", &rect, &card, cx);
        Player {
            track: None,
            shown: Track::default(),
            presence: 0.,
            last_frame: None,
            slow: crate::liquid::slow(),
            cover: None,
            visualizer: cx.new(Visualizer::new),
            rect,
            card,
        }
    }

    /// Avanza la animación de la gota: cuánto se ve (0 = nada, la barra no la pinta) y si
    /// hay que seguir pidiendo fotogramas.
    pub fn step(&mut self) -> (f32, bool) {
        let now = Instant::now();
        let dt = self.last_frame.map_or(0., |t| (now - t).as_secs_f32()).min(0.05);
        let goal = if self.track.is_some() { 1. } else { 0. };
        let d = dt / (SLIDE * self.slow);
        self.presence = if goal > self.presence { (self.presence + d).min(1.) } else { (self.presence - d).max(goal) };
        let moving = self.presence != goal;
        self.last_frame = moving.then_some(now);
        // Suave en los dos extremos, y la misma curva a la ida y a la vuelta: si cambia de
        // sentido a medias no hay salto.
        let p = self.presence;
        (p * p * (3. - 2. * p), moving)
    }

    fn set_track(&mut self, track: Option<Track>, cx: &mut Context<Self>) {
        if self.track == track {
            return;
        }
        self.track = track;
        let Some(track) = &self.track else {
            // `shown` y la carátula se quedan para la animación de salida.
            cx.notify();
            return;
        };
        let new = track.art.clone();
        let old = std::mem::replace(&mut self.shown, track.clone()).art;
        if old != new {
            self.set_cover(None, cx);
            if !new.is_empty() {
                cx.spawn(async move |this, cx| {
                    let url = new.clone();
                    let cover = cx.background_executor().spawn(async move { load_cover(&url) }).await;
                    let _ = this.update(cx, |this, cx| {
                        // Puede haber cambiado de canción mientras se descargaba.
                        if this.shown.art == new {
                            this.set_cover(cover, cx);
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Cambia la carátula y suelta la anterior de la memoria de la GPU.
    fn set_cover(&mut self, cover: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        if let Some(old) = std::mem::replace(&mut self.cover, cover) {
            cx.defer(move |cx| cx.drop_image(old, None));
        }
        cx.notify();
    }

    /// `playerctl` sobre el reproductor que se ve.
    fn control(&self, args: &[&str]) {
        let Some(t) = &self.track else { return };
        let child = Command::new("playerctl")
            .args(["-p", &t.instance])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match child {
            // Esperarlo en un hilo evita el zombi.
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
            }
            Err(e) => eprintln!("g0-shell: could not launch playerctl: {e}"),
        }
    }

    fn seek(&mut self, secs: f64, cx: &mut Context<Self>) {
        self.control(&["position", &format!("{secs:.2}")]);
        // Sin esperar al aviso: que la barra no vuelva atrás un instante al soltarla.
        if let Some(t) = &mut self.track {
            t.position = secs;
            self.shown.position = secs;
        }
        cx.notify();
    }
}

/// Carátula, o una nota si no hay.
fn cover(image: Option<Arc<RenderImage>>, size: f32, radius: f32, t: &Theme) -> AnyElement {
    match image {
        Some(i) => img(i).flex_none().size(px(size)).rounded(px(radius)).object_fit(ObjectFit::Cover).into_any_element(),
        None => div()
            .flex_none()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            .bg(Hsla { a: 0.15, ..t.accent })
            .text_size(px(size * 0.6))
            .text_color(t.accent)
            .child(MUSIC)
            .into_any_element(),
    }
}

impl Render for Player {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let track = self.shown.clone();
        // Recogiéndose: ya no hay nada que controlar.
        let active = self.track.is_some();
        let t = cx.global::<Theme>().clone();
        let (rect, card) = (self.rect.clone(), self.card.clone());
        popup::tracked(
            div()
                .id("player")
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .child(cover(self.cover.clone(), 16., 4., &t))
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(170.))
                        .truncate()
                        .when(!track.playing, |d| d.text_color(t.gray))
                        .child(track.title),
                )
                .when(!track.artist.is_empty(), |d| {
                    d.child(div().min_w_0().max_w(px(110.)).truncate().text_color(t.gray).child(track.artist))
                })
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .id("player-toggle")
                                .flex_none()
                                .px(px(2.))
                                .text_size(px(14.))
                                .text_color(t.accent)
                                .hover(|s| s.text_color(t.fg))
                                .child(if track.playing { PAUSE } else { PLAY })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        // Que no abra también la tarjeta.
                                        cx.stop_propagation();
                                        this.control(&["play-pause"]);
                                    }),
                                ),
                        )
                        // Al final: al abrirse no mueven el botón.
                        .child(self.visualizer.clone()),
                )
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    if active {
                        popup::pin(&rect, &card, window, cx);
                    }
                }),
            self.rect.clone(),
        )
        .min_w_0()
    }
}

// ---------------------------------------------------------------- Tarjeta

struct Card {
    player: Entity<Player>,
    /// Lo último que se vio: es lo que se pinta mientras la tarjeta se cierra.
    track: Track,
    bar: Rect,
    /// Fracción mientras se arrastra la posición.
    drag: Option<f32>,
}

impl Card {
    fn new(player: Entity<Player>, cx: &mut Context<Self>) -> Self {
        cx.observe(&player, |this, player, cx| {
            match &player.read(cx).track {
                Some(t) => {
                    // Otra canción: lo que se arrastraba ya no vale.
                    if (&t.instance, &t.title) != (&this.track.instance, &this.track.title) {
                        this.drag = None;
                    }
                    this.track = t.clone();
                }
                // Se cerró el reproductor: la tarjeta se va con la gota.
                None => cx.defer(popup::close_all),
            }
            cx.notify();
        })
        .detach();
        let track = player.read(cx).track.clone().unwrap_or_default();
        Card { player, track, bar: popup::rect(), drag: None }
    }

    fn drag_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let b = self.bar.get();
        if self.track.length > 0. && b.size.width > px(0.) {
            self.drag = Some(((x - b.left()) / b.size.width).clamp(0., 1.));
            cx.notify();
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(frac) = self.drag.take() {
            let secs = frac as f64 * self.track.length;
            self.player.update(cx, |p, cx| p.seek(secs, cx));
        }
    }
}

/// "3:07" o "1:02:45".
fn clock(secs: f64) -> String {
    let s = secs as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>().clone();
        let image = self.player.read(cx).cover.clone();
        let track = self.track.clone();
        let line = |text: SharedString, color: Hsla| div().w_full().truncate().text_color(color).child(text);

        let button = |id: &'static str, glyph: &'static str, size: f32, command: &'static str| {
            let player = self.player.clone();
            div()
                .id(id)
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .text_size(px(size))
                .hover(|s| s.bg(Hsla { a: 0.15, ..t.accent }).text_color(t.accent))
                .child(glyph)
                .on_mouse_down(MouseButton::Left, move |_, _, cx| player.read(cx).control(&[command]))
        };

        let progress = (track.length > 0.).then(|| {
            let frac = self.drag.unwrap_or((track.position / track.length).clamp(0., 1.) as f32);
            let bar = self.bar.clone();
            div()
                .flex()
                .flex_col()
                .child(
                    // Más alta que la línea, para acertar con el ratón.
                    div()
                        .id("player-position")
                        .h(px(16.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, cx| this.drag_to(ev.position.x, cx)),
                        )
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(4.))
                                .rounded_full()
                                .bg(Hsla { a: 0.25, ..t.gray })
                                .child(div().h_full().w(gpui::relative(frac)).rounded_full().bg(t.accent))
                                .child(canvas(move |b, _, _| bar.set(b), |_, _, _, _| {}).absolute().size_full()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(10.))
                        .text_color(t.gray)
                        .child(clock(frac as f64 * track.length))
                        .child(clock(track.length)),
                )
        });

        div()
            .id("player-card")
            .w(px(CARD_W))
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.drag.is_some() {
                    this.drag_to(ev.position.x, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.release(cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(cover(image, COVER, 8., &t))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(line(track.title, t.fg).text_size(px(14.)))
                            .when(!track.artist.is_empty(), |d| d.child(line(track.artist, t.accent)))
                            .when(!track.album.is_empty(), |d| d.child(line(track.album, t.gray))),
                    ),
            )
            .children(progress)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .child(button("player-previous", PREVIOUS, 18., "previous"))
                    .child(button("player-play", if track.playing { PAUSE } else { PLAY }, 24., "play-pause"))
                    .child(button("player-next", NEXT, 18., "next")),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_record() {
        let t = parse("spotify\x1fPlaying\x1fUna\ncanción\x1fAlguien\x1fDisco\x1fhttps://x/y\x1f200000000\x1f30500000").unwrap();
        assert_eq!((t.title.as_ref(), t.artist.as_ref(), t.playing), ("Una canción", "Alguien", true));
        assert_eq!((t.length, t.position), (200., 30.5));
    }

    #[test]
    fn missing_fields() {
        let t = parse("firefox.instance_1_23\x1fPaused\x1f\x1f\x1f\x1f\x1f\x1f").unwrap();
        assert_eq!((t.title.as_ref(), t.playing, t.length), ("firefox", false, 0.));
        assert_eq!(parse("mpv\x1fStopped\x1fx\x1f\x1f\x1f\x1f\x1f"), None);
        assert_eq!(parse("garbage"), None);
    }

    #[test]
    fn decodes_file_urls() {
        assert_eq!(percent_decode("/a%20b/%C3%B1.png"), "/a b/ñ.png".as_bytes());
        assert_eq!(percent_decode("/100%/%zz%4"), b"/100%/%zz%4");
    }

    #[test]
    fn formats_times() {
        assert_eq!((clock(187.9), clock(3765.)), ("3:07".to_string(), "1:02:45".to_string()));
    }
}
