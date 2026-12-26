//! Lanzador: icono que abre el launcher (crate::launcher).

use gpui::{App, IntoElement, ParentElement, Styled, div, prelude::*, px};

pub fn launcher(_cx: &App) -> impl IntoElement {
    div()
        .id("launcher")
        .px(px(3.))
        .cursor_pointer()
        .child("\u{F08C7}")
        .on_click(|_, _, cx| crate::launcher::toggle(None, cx))
}
