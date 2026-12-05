//! The switcher (Ctrl+P): one list of every query tab in every window, plus
//! the saved connections. Type to narrow it down, Enter jumps there, even
//! when "there" is another window.

use gpui::{
    div, prelude::*, px, AnyWindowHandle, App, Context, Entity, EventEmitter, FocusHandle,
    Focusable, SharedString, WeakEntity, Window,
};
use tm_core::ConnectionConfig;

use crate::editor::{self, EditorEvent, TextEditor};
use crate::theme::theme;
use crate::ui::input_box;
use crate::workspace::Workspace;

#[derive(Clone)]
pub enum Target {
    Tab { window: AnyWindowHandle, workspace: WeakEntity<Workspace>, tab: usize },
    Connection(ConnectionConfig),
    /// Open a schema view (console + data) for a schema of a connection.
    Schema { config: ConnectionConfig, schema: String },
}

#[derive(Clone)]
pub struct Entry {
    pub target: Target,
    pub label: String,
    pub detail: String,
    pub running: bool,
    pub current: bool,
}

pub enum SwitcherEvent {
    Dismiss,
    Choose(Target),
}

pub struct Switcher {
    query: Entity<TextEditor>,
    entries: Vec<Entry>,
    matches: Vec<usize>,
    selected: usize,
}

impl EventEmitter<SwitcherEvent> for Switcher {}

impl Focusable for Switcher {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl Switcher {
    pub fn new(entries: Vec<Entry>, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| TextEditor::single_line("Jump to a tab in any window, or open a connection…", cx));
        cx.subscribe(&query, |switcher, query, event: &EditorEvent, cx| match event {
            EditorEvent::Changed => {
                let text = query.read(cx).text().to_lowercase();
                switcher.filter(&text);
                cx.notify();
            }
            EditorEvent::Submit => {
                if let Some(&ix) = switcher.matches.get(switcher.selected) {
                    cx.emit(SwitcherEvent::Choose(switcher.entries[ix].target.clone()));
                }
            }
            EditorEvent::Cancel => cx.emit(SwitcherEvent::Dismiss),
        })
        .detach();
        let matches = (0..entries.len()).collect();
        // Start on the entry after the current tab: Ctrl+P, Enter flips to the
        // next context, like Alt+Tab.
        let tabs = entries.iter().filter(|e| matches!(e.target, Target::Tab { .. })).count();
        let selected = entries
            .iter()
            .position(|e| e.current)
            .map(|ix| if tabs > 1 { (ix + 1) % tabs } else { ix })
            .unwrap_or(0);
        Self { query, entries, matches, selected }
    }

    fn filter(&mut self, needle: &str) {
        let terms: Vec<&str> = needle.split_whitespace().collect();
        self.matches = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                let haystack = format!("{} {}", entry.label, entry.detail).to_lowercase();
                terms.iter().all(|term| haystack.contains(term))
            })
            .map(|(ix, _)| ix)
            .collect();
        self.selected = 0;
    }

    fn up(&mut self, _: &editor::Up, _: &mut Window, cx: &mut Context<Self>) {
        if !self.matches.is_empty() {
            self.selected = (self.selected + self.matches.len() - 1) % self.matches.len();
            cx.notify();
        }
    }

    fn down(&mut self, _: &editor::Down, _: &mut Window, cx: &mut Context<Self>) {
        if !self.matches.is_empty() {
            self.selected = (self.selected + 1) % self.matches.len();
            cx.notify();
        }
    }
}

impl Render for Switcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (elevated, border, text, dim, accent, selected_bg, hover) =
            (t.elevated, t.border, t.text, t.text_dim, t.accent, t.accent_dim, t.hover);
        let this = cx.entity();
        let rows = self.matches.iter().enumerate().take(40).map(|(position, &ix)| {
            let entry = &self.entries[ix];
            let target = entry.target.clone();
            let this = this.clone();
            let marker: SharedString = match (&entry.target, entry.running) {
                (Target::Connection(_), _) => "＋".into(),
                (Target::Schema { .. }, _) => "⊞".into(),
                (_, true) => "●".into(),
                (_, false) => "○".into(),
            };
            div()
                .id(("switch", ix))
                .flex()
                .items_center()
                .gap_2()
                .h(px(28.))
                .px_3()
                .rounded_md()
                .cursor_pointer()
                .when(position == self.selected, |s| s.bg(selected_bg))
                .when(position != self.selected, |s| s.hover(move |s| s.bg(hover)))
                .child(div().w(px(14.)).text_color(if entry.running { accent } else { dim }).child(marker))
                .child(div().child(SharedString::from(entry.label.clone())))
                .child(div().flex_1())
                .child(div().text_color(dim).text_size(px(12.)).child(SharedString::from(entry.detail.clone())))
                .on_click(move |_, _, cx| {
                    let target = target.clone();
                    this.update(cx, |_, cx| cx.emit(SwitcherEvent::Choose(target)))
                })
        });
        let empty = self.matches.is_empty().then(|| div().px_3().py_2().text_color(dim).child("Nothing matches."));

        div()
            .id("switcher")
            .w(px(620.))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .bg(elevated)
            .border_1()
            .border_color(border)
            .rounded_lg()
            .text_color(text)
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .child(input_box(cx).h(px(30.)).child(self.query.clone()))
            .child(
                div()
                    .id("switcher-list")
                    .flex()
                    .flex_col()
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .children(rows)
                    .children(empty),
            )
    }
}
