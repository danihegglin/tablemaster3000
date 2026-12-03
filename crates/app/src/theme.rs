//! Colors, metrics and fonts. One dark theme for now; everything visual
//! reads from here so a second theme is a matter of swapping this table.

use gpui::{font, px, rgb, rgba, App, Font, Global, Hsla, Pixels};

pub struct Theme {
    pub bg: Hsla,
    pub panel: Hsla,
    pub elevated: Hsla,
    pub border: Hsla,
    pub grid_line: Hsla,
    pub text: Hsla,
    pub text_dim: Hsla,
    pub text_faint: Hsla,
    pub accent: Hsla,
    pub accent_dim: Hsla,
    pub selection: Hsla,
    pub row_alt: Hsla,
    pub hover: Hsla,
    pub error: Hsla,
    pub warn: Hsla,
    pub ok: Hsla,
    pub null: Hsla,
    pub edited: Hsla,
    pub deleted: Hsla,
    pub inserted: Hsla,
    pub syn_keyword: Hsla,
    pub syn_string: Hsla,
    pub syn_number: Hsla,
    pub syn_comment: Hsla,
    pub mono: Font,
    pub ui: Font,
}

impl Global for Theme {}

pub const FONT_SIZE: Pixels = px(13.);

const MONO_CANDIDATES: &[&str] = &[
    "JetBrains Mono",
    "Fira Code",
    "Cascadia Code",
    "Source Code Pro",
    "IBM Plex Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Noto Sans Mono",
    "Ubuntu Mono",
    "Menlo",
    "Consolas",
];

const UI_CANDIDATES: &[&str] = &[
    "Inter",
    "Cantarell",
    "Noto Sans",
    "Ubuntu",
    "DejaVu Sans",
    "Liberation Sans",
    "Segoe UI",
    "Helvetica Neue",
];

fn pick(available: &[String], candidates: &[&str], fallback: &str) -> Font {
    let name = candidates
        .iter()
        .find(|c| available.iter().any(|a| a == *c))
        .copied()
        .unwrap_or(fallback);
    font(name.to_string())
}

pub fn init(cx: &mut App) {
    let available = cx.text_system().all_font_names();
    let mono = pick(&available, MONO_CANDIDATES, "monospace");
    let ui = pick(&available, UI_CANDIDATES, ".SystemUIFont");
    cx.set_global(Theme {
        bg: rgb(0x1b1d23).into(),
        panel: rgb(0x21242b).into(),
        elevated: rgb(0x2c313a).into(),
        border: rgb(0x363b46).into(),
        grid_line: rgb(0x2b2f38).into(),
        text: rgb(0xd7dae0).into(),
        text_dim: rgb(0x9aa1ad).into(),
        text_faint: rgb(0x6b7280).into(),
        accent: rgb(0x4d9fff).into(),
        accent_dim: rgb(0x2f5f99).into(),
        selection: rgba(0x4d9fff40).into(),
        row_alt: rgba(0xffffff06).into(),
        hover: rgba(0xffffff0d).into(),
        error: rgb(0xf47067).into(),
        warn: rgb(0xe5c07b).into(),
        ok: rgb(0x8cc265).into(),
        null: rgb(0x5c6370).into(),
        edited: rgba(0xe5c07b33).into(),
        deleted: rgba(0xf4706733).into(),
        inserted: rgba(0x8cc26533).into(),
        syn_keyword: rgb(0xc678dd).into(),
        syn_string: rgb(0x98c379).into(),
        syn_number: rgb(0xd19a66).into(),
        syn_comment: rgb(0x6b7280).into(),
        mono,
        ui,
    });
}

pub fn theme(cx: &App) -> &Theme {
    cx.global::<Theme>()
}
