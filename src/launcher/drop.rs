//! Gota: vista del launcher para apps, prefijos y clipboard, con el estilo líquido del
//! panel de control y del calendario. Aparece flotando en el centro de la pantalla, con
//! las esquinas redondeadas y del mismo color que la barra. Nace estrecha y se estira
//! hacia los lados y hacia abajo con un rebote; el buscador queda fijo arriba, la altura
//! sigue a los resultados con un muelle y al cerrarse se recoge hacia arriba.
//!
//! Dentro: buscador, filas (icono o miniatura, título con las coincidencias resaltadas,
//! subtítulo), vista previa a la derecha en el clipboard y las teclas abajo.

use super::{Launcher, Theme, item_binds, keycap, keycap_label, ms, relative};
use crate::{bar::FONT, elephant::Item};
use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, Hsla, IntoElement, KeyDownEvent, MouseButton,
    ObjectFit, ScrollEvent, SharedString, StyledText, Window, div, img, prelude::*, px,
};
use std::time::Instant;

/// Ancho del cuerpo: búsqueda normal y clipboard (filas + vista previa).
const W: f32 = 540.;
const CLIP_W: f32 = 780.;
const PREVIEW_W: f32 = 340.;
/// Ancho con el que nace.
const START_W: f32 = 44.;
const RADIUS: f32 = 18.;
const ROW_H: f32 = 46.;
/// Filas visibles a la vez.
pub const VISIBLE: usize = 8;
const INPUT_H: f32 = 54.;
const FOOTER_H: f32 = 38.;
const OPEN_MS: f32 = 460.;
const CLOSE_MS: f32 = 240.;
const SPRING_K: f32 = 320.;
const SPRING_DAMP: f32 = 0.78;

fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    let (c1, c3) = (1.3, 2.3);
    1. + c3 * (t - 1.).powi(3) + c1 * (t - 1.).powi(2)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl Launcher {
    /// Que la selección quede entre las filas visibles.
    pub(super) fn keep_visible(&mut self) {
        if self.sel < self.top {
            self.top = self.sel;
        } else if self.sel >= self.top + VISIBLE {
            self.top = self.sel + 1 - VISIBLE;
        }
        let max_top = self.items.len().saturating_sub(VISIBLE);
        self.top = self.top.min(max_top);
    }

    /// Progreso de la gota: (ancho 0..1, alto 0..1, opacidad del contenido); None si ya
    /// terminó de cerrarse.
    fn drop_progress(&mut self, target_h: f32, window: &mut Window) -> Option<(f32, f32, f32)> {
        let now = Instant::now();
        let t = (ms(self.opened) / OPEN_MS).min(1.);
        let (mut w, mut h, mut o) = (ease_out_cubic((t * 1.15).min(1.)), ease_out_back(t), ((t - 0.4) / 0.6).clamp(0., 1.));
        let mut animating = t < 1.;
        if let Some(c) = self.closing {
            let k = (ms(c) / CLOSE_MS).min(1.);
            if k >= 1. {
                return None;
            }
            let e = 1. - ease_out_cubic(k);
            w = w.min(e);
            h = h.min(e);
            o = o.min(((1. - k) * 2. - 1.).clamp(0., 1.));
            animating = true;
        }
        let first = self.last_frame.is_none();
        let dt = self.last_frame.map_or(0., |l| (now - l).as_secs_f32()).min(1. / 30.);
        self.last_frame = Some(now);
        if first {
            self.shown_h = target_h;
        }
        let c = 2. * SPRING_K.sqrt() * SPRING_DAMP;
        let steps = (dt / 0.004).ceil().max(1.) as u32;
        let step = dt / steps as f32;
        for _ in 0..steps {
            let a = SPRING_K * (target_h - self.shown_h) - c * self.velocity;
            self.velocity += a * step;
            self.shown_h += self.velocity * step;
        }
        if (self.shown_h - target_h).abs() < 0.3 && self.velocity.abs() < 4. {
            self.shown_h = target_h;
            self.velocity = 0.;
        } else {
            animating = true;
        }
        if animating {
            window.request_animation_frame();
        }
        Some((w, h, o))
    }

    fn drop_row(&self, i: usize, item: &Item, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = i == self.sel;
        let clip = item.provider == "clipboard";
        let image = clip && item.preview_type == "file";
        let text: String = if image {
            "Image".into()
        } else if clip {
            let first = item.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            let more = item.text.trim().lines().count() > 1;
            format!("{first}{}", if more { " …" } else { "" })
        } else {
            item.text.clone()
        };
        let sub = if clip { relative(&item.subtext) } else { item.subtext.clone() };

        // Coincidencias resaltadas (posiciones = índices de carácter del texto).
        let mut highlights = Vec::new();
        if let Some(f) = item.fuzzyinfo.as_ref().filter(|f| f.field == "text" && !image) {
            let idx: Vec<(usize, char)> = text.char_indices().collect();
            if f.positions.iter().all(|&p| p >= 0 && (p as usize) < idx.len()) {
                for &p in &f.positions {
                    let (start, ch) = idx[p as usize];
                    highlights.push((
                        start..start + ch.len_utf8(),
                        HighlightStyle { color: Some(t.accent), ..Default::default() },
                    ));
                }
                highlights.sort_by_key(|(r, _)| r.start);
            }
        }
        let title = StyledText::new(SharedString::from(text)).with_highlights(highlights);

        let icon = if image {
            img(std::path::PathBuf::from(&item.preview)).size(px(30.)).rounded(px(6.)).object_fit(ObjectFit::Cover).into_any_element()
        } else if clip {
            // Ficha con la inicial, en un color propio por elemento.
            let palette = [t.accent, t.pink, t.orange, t.blue, t.green];
            let hash = item.identifier.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
            let tint = palette[hash as usize % palette.len()];
            let initial: String = item.text.trim().chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "·".into());
            div()
                .size(px(28.))
                .rounded(px(7.))
                .bg(Hsla { a: 0.18, ..tint })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_color(tint)
                .child(initial)
                .into_any_element()
        } else if let Some(g) = item.glyph() {
            div().text_size(px(20.)).text_color(t.accent).child(g.to_string()).into_any_element()
        } else if let Some(p) = &item.icon_path {
            img(p.clone()).size(px(28.)).object_fit(ObjectFit::Contain).into_any_element()
        } else {
            let g = match item.provider.split(':').next().unwrap_or("") {
                "calc" => "\u{F00EC}",
                "websearch" => "\u{F059F}",
                "runner" => "\u{F018D}",
                "menus" => "\u{F035C}",
                _ => "\u{F08C6}",
            };
            div().text_size(px(19.)).text_color(t.gray).child(g).into_any_element()
        };
        let pinned = item.state.iter().any(|s| s == "pinned");
        let hint = selected.then(|| item_binds(item).into_iter().find(|b| b.key == "enter")).flatten();

        div()
            .id(("row", i))
            .h(px(ROW_H))
            .mx(px(8.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(12.))
            .rounded(px(12.))
            .when(selected, |d| d.bg(Hsla { a: 0.16, ..t.accent }))
            .when(!selected, |d| d.hover(|d| d.bg(Hsla { a: 0.05, ..t.fg })))
            .child(div().w(px(30.)).h(px(30.)).flex_none().flex().items_center().justify_center().child(icon))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(div().text_size(px(13.)).whitespace_nowrap().text_ellipsis().overflow_hidden().child(title))
                    .when(!sub.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(t.gray)
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .overflow_hidden()
                                .child(sub),
                        )
                    }),
            )
            .when(pinned, |d| d.child(div().text_color(t.accent).child("\u{F0403}")))
            .when_some(hint, |d, b| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(px(10.5))
                        .text_color(t.gray)
                        .child(b.label)
                        .child(keycap("↵".into(), t)),
                )
            })
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                // Solo al mover el ratón (no cuando la lista aparece debajo de él).
                if this.mouse_moved && this.sel != i {
                    this.sel = i;
                    this.pulse = Instant::now();
                    cx.notify();
                }
                this.mouse_moved = true;
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.sel = i;
                if let Some(bind) = this.items.get(i).and_then(|it| item_binds(it).into_iter().find(|b| b.key == "enter")) {
                    this.run(bind, cx);
                }
            }))
    }

    pub(super) fn render_drop(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.global::<Theme>().clone();
        let clip = self.mode() == Some("clipboard");
        let body_w = if clip { CLIP_W } else { W };
        let rows = self.items.len().min(VISIBLE);
        let list_h = if rows == 0 { ROW_H } else { rows as f32 * ROW_H } + 16.;
        let target_h = INPUT_H + 1. + list_h + FOOTER_H;
        let Some((pw, ph, opacity)) = self.drop_progress(target_h, window) else {
            super::forget(window, cx);
            return div().into_any_element();
        };
        let vp = window.viewport_size();
        let (vw, vh) = (f32::from(vp.width), f32::from(vp.height));
        let bw = lerp(START_W, body_w, pw);
        let (x0, x1) = (((vw - bw) / 2.).round(), ((vw + bw) / 2.).round());
        let h = (self.shown_h * ph).max(0.);
        let fill = t.bar_bg();
        // Centrada en vertical según su altura máxima: el buscador no se mueve aunque
        // cambie el número de resultados.
        let max_h = INPUT_H + 1. + VISIBLE as f32 * ROW_H + 16. + FOOTER_H;
        let y0 = ((vh - max_h) / 2.).max(0.).round();

        let (_, typed, mode_name) = self.request();
        let typed = if self.locked.is_some() { self.query.clone() } else { typed };
        let placeholder = match self.mode() {
            Some("clipboard") => "Search clipboard",
            Some("calc") => "Calculate",
            Some("runner") => "Run command",
            Some("websearch") => "Search the web",
            Some("providerlist") => "Choose a provider",
            Some(m) if m.starts_with("menus") => "Filter",
            _ => "Search apps",
        };

        // Buscador.
        let caret_color = if self.caret { t.accent } else { gpui::transparent_black() };
        let caret = || div().w(px(2.)).h(px(18.)).rounded(px(1.)).bg(caret_color);
        let input = div()
            .h(px(INPUT_H))
            .px(px(20.))
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(15.))
            .child(div().text_size(px(17.)).text_color(t.gray).child("\u{F0349}"))
            .when_some(mode_name, |d, name| {
                d.child(
                    div()
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .bg(Hsla { a: 0.2, ..t.accent })
                        .text_color(t.accent)
                        .text_size(px(11.))
                        .child(name),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(typed.is_empty(), |d| {
                        d.child(caret())
                            .child(div().ml(px(2.)).font_weight(FontWeight::NORMAL).text_color(Hsla { a: 0.7, ..t.gray }).child(placeholder))
                    })
                    .when(!typed.is_empty(), |d| d.child(typed.clone()).child(caret())),
            )
            .when(!self.items.is_empty(), |d| {
                d.child(div().text_size(px(11.)).text_color(t.gray).child(format!("{} / {}", self.sel + 1, self.items.len())))
            });

        // Filas.
        self.keep_visible();
        let mut list = div()
            .id("list")
            .h(px(list_h))
            .py(px(8.))
            .flex()
            .flex_col()
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| this.on_scroll(ev, cx)));
        if self.items.is_empty() && !self.loading {
            list = list.child(
                div().h(px(ROW_H)).flex().items_center().justify_center().text_color(t.gray).text_size(px(12.)).child("No results"),
            );
        }
        let end = (self.top + VISIBLE).min(self.items.len());
        let visible: Vec<(usize, Item)> = (self.top..end).map(|i| (i, self.items[i].clone())).collect();
        for (i, item) in &visible {
            list = list.child(self.drop_row(*i, item, &t, cx));
        }
        let scrollbar = (self.items.len() > VISIBLE).then(|| {
            let n = self.items.len() as f32;
            let track = list_h - 20.;
            let thumb = (track * VISIBLE as f32 / n).max(18.);
            let y = 10. + (track - thumb) * self.top as f32 / (n - VISIBLE as f32).max(1.);
            div().absolute().right(px(3.)).top(px(y)).w(px(3.)).h(px(thumb)).rounded_full().bg(Hsla { a: 0.25, ..t.fg })
        });

        // Vista previa (clipboard).
        let selected = self.items.get(self.sel).cloned();
        let preview = selected.as_ref().filter(|_| clip).map(|item| {
            let body = if item.preview_type == "file" {
                img(std::path::PathBuf::from(&item.preview)).size_full().object_fit(ObjectFit::Contain).rounded(px(8.)).into_any_element()
            } else {
                let text: String = item.preview.chars().take(3000).collect();
                div()
                    .size_full()
                    .overflow_hidden()
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(t.fg)
                    .children(text.lines().take(40).map(|l| {
                        div().whitespace_nowrap().overflow_hidden().child(if l.is_empty() { " ".to_string() } else { l.to_string() })
                    }))
                    .into_any_element()
            };
            div()
                .w(px(PREVIEW_W))
                .h(px(list_h))
                .flex_none()
                .p(px(10.))
                .child(div().size_full().p(px(12.)).rounded(px(12.)).bg(Hsla { a: 0.06, ..t.fg }).overflow_hidden().child(body))
        });

        // Pie: teclas del seleccionado (y los prefijos en la búsqueda normal).
        let keys: Vec<(String, &'static str)> = selected
            .as_ref()
            .map(|it| item_binds(it).into_iter().filter(|b| b.key != "enter").map(|b| (keycap_label(b.key), b.label)).collect())
            .unwrap_or_default();
        let pair = |(k, label): (String, &'static str)| div().flex().items_center().gap(px(5.)).child(keycap(k, &t)).child(label);
        let prefixes = (self.locked.is_none() && self.mode().is_none()).then(|| {
            div().flex().items_center().gap(px(10.)).children(
                [(":", "clipboard"), ("=", "calc"), (">", "run"), ("@", "web"), (";", "all")]
                    .into_iter()
                    .map(|(k, l)| pair((k.to_string(), l))),
            )
        });
        let footer = div()
            .h(px(FOOTER_H))
            .px(px(18.))
            .flex()
            .items_center()
            .gap(px(14.))
            .border_t_1()
            .border_color(t.border())
            .text_size(px(10.5))
            .font_weight(FontWeight::NORMAL)
            .text_color(t.gray)
            .children(keys.into_iter().map(pair))
            .child(div().flex_1())
            .children(prefixes)
            .when(clip || self.locked.is_some(), |d| d.child(pair(("Esc".into(), "close"))));

        let content = div()
            .w(px(body_w))
            .flex()
            .flex_col()
            .child(input)
            .child(div().mx(px(14.)).h(px(1.)).bg(t.border()))
            .child(div().flex().child(div().relative().flex_1().min_w_0().child(list).children(scrollbar)).children(preview))
            .child(footer);

        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            // Clic fuera de la gota: cerrar.
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close(cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.close(cx)))
            .font_family(FONT)
            .text_size(px(12.))
            .font_weight(FontWeight::BOLD)
            .text_color(t.fg)
            // Contenido, recortado a la gota mientras crece; aparece al final.
            .child(
                div()
                    .id("drop")
                    .absolute()
                    .top(px(y0))
                    .left(px(x0))
                    .w(px(x1 - x0))
                    .h(px(h))
                    .when(h < 0.5, |d| d.opacity(0.))
                    .rounded(px(RADIUS.min(h / 2.).min((x1 - x0) / 2.)))
                    .bg(fill)
                    .border_1()
                    .border_color(t.border())
                    .overflow_hidden()
                    // Clic dentro: no cierra.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // El contenido queda en su sitio final (centrado, buscador arriba) y la
                    // gota lo va descubriendo al crecer.
                    .child(
                        div()
                            .absolute()
                            .top(px(0.))
                            .left(px(((x1 - x0) - body_w) / 2.))
                            .opacity(opacity)
                            .child(content),
                    ),
            )
            .into_any_element()
    }
}
