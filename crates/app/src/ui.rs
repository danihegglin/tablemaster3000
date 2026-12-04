//! Small shared building blocks for the chrome around the editor and grid.

use gpui::{div, prelude::*, px, App, ClickEvent, Div, SharedString, Stateful, Window};

use crate::theme::theme;

pub fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    enabled: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let t = theme(cx);
    let base = div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .h(px(24.))
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(t.border)
        .text_size(px(12.))
        .child(label.into());
    if enabled {
        let hover = t.hover;
        let active = t.accent_dim;
        base.text_color(t.text)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(active))
            .on_click(on_click)
    } else {
        base.text_color(t.text_faint)
    }
}

pub fn primary_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    enabled: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let t = theme(cx);
    let button = button(id, label, enabled, cx, on_click);
    if enabled {
        button.bg(t.accent_dim).border_color(t.accent)
    } else {
        button
    }
}

/// A bordered box that hosts a single-line editor.
pub fn input_box(cx: &App) -> Div {
    let t = theme(cx);
    div()
        .h(px(26.))
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(t.border)
        .bg(t.bg)
        .text_size(px(13.))
}

pub fn separator(cx: &App) -> Div {
    div().w(px(1.)).h(px(16.)).mx_1().bg(theme(cx).border)
}

pub fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn format_duration(d: std::time::Duration) -> String {
    let ms = d.as_secs_f64() * 1000.;
    if ms < 1000. {
        format!("{ms:.0} ms")
    } else if ms < 60_000. {
        format!("{:.2} s", ms / 1000.)
    } else {
        format!("{}m {:.0}s", (ms / 60_000.).floor(), (ms % 60_000.) / 1000.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1000), "1,000");
        assert_eq!(format_count(2_000_000), "2,000,000");
    }
}
