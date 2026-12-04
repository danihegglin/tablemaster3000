//! A schema view: one schema of a connection with a SQL console and a table
//! data view visible at the same time.
//!
//! Both panes are ordinary [`QueryTab`]s with their own session, each scoped
//! to the schema (`search_path` / `USE` / `CURRENT_SCHEMA`), so a long query
//! in the console never blocks browsing data and unqualified names in the
//! console resolve in this schema. Open one view per schema and flip between
//! them with `Alt+1..9`, or tile them all in one window (the multiview).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    actions, canvas, div, prelude::*, px, relative, uniform_list, App, Bounds, Context, Entity,
    FocusHandle, Focusable, KeyBinding, MouseButton, MouseMoveEvent, Pixels, SharedString, Window,
};
use tm_core::{ConnectionConfig, TableInfo, TableKind, TableRef};

use crate::editor::{EditorEvent, TextEditor};
use crate::query_tab::QueryTab;
use crate::theme::theme;
use crate::ui::{button, input_box};

actions!(schema_view, [SwitchSchemaPane, ToggleTables]);

pub const CONTEXT: &str = "SchemaView";

pub fn init(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("f7", SwitchSchemaPane, c),
        KeyBinding::new("ctrl-shift-b", ToggleTables, c),
    ]);
}

pub struct SchemaView {
    pub config: ConnectionConfig,
    pub schema: String,
    pub console: Entity<QueryTab>,
    pub data: Entity<QueryTab>,
    tables: Vec<TableInfo>,
    filter: Entity<TextEditor>,
    show_tables: bool,
    /// Console above data instead of side by side.
    vertical: bool,
    compact: bool,
    /// Share of the space the console gets.
    split: f32,
    dragging: bool,
    panes: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
}

impl Focusable for SchemaView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SchemaView {
    pub fn new(config: ConnectionConfig, schema: String, tables: Vec<TableInfo>, cx: &mut Context<Self>) -> Self {
        let scope = Some(schema.clone());
        let console = cx.new(|cx| {
            let mut tab = QueryTab::new_scoped(config.clone(), scope.clone(), "Console".into(), cx);
            tab.empty_hint = format!("Console on {schema}").into();
            tab.edit_tools = false;
            tab
        });
        let data = cx.new(|cx| {
            let mut tab = QueryTab::new_scoped(config.clone(), scope.clone(), "Data".into(), cx);
            tab.empty_hint = "Pick a table to browse and edit it here.".into();
            tab
        });
        cx.observe(&console, |_, _, cx| cx.notify()).detach();
        cx.observe(&data, |_, _, cx| cx.notify()).detach();
        let filter = cx.new(|cx| TextEditor::single_line("Filter tables…", cx));
        cx.subscribe(&filter, |view, filter, event: &EditorEvent, cx| match event {
            EditorEvent::Changed => cx.notify(),
            EditorEvent::Cancel => filter.update(cx, |filter, cx| filter.set_text("", cx)),
            EditorEvent::Submit => {
                // Enter opens the first match.
                if let Some(name) = view.filtered(cx).first().map(|t| t.name.clone()) {
                    view.open_table_name(name, cx);
                }
            }
        })
        .detach();
        let mut view = Self {
            config,
            schema,
            console,
            data,
            tables,
            filter,
            show_tables: true,
            vertical: false,
            compact: false,
            split: 0.42,
            dragging: false,
            panes: Rc::new(Cell::new(Bounds::default())),
            focus: cx.focus_handle(),
        };
        view.set_compact(false, cx);
        view
    }

    /// Compact is the multiview tile layout: console above data, no table
    /// list and no toolbars, so several schemas fit in one window.
    pub fn set_compact(&mut self, compact: bool, cx: &mut Context<Self>) {
        self.compact = compact;
        self.vertical = compact;
        self.show_tables = !compact;
        self.split = if compact { 0.5 } else { 0.42 };
        self.console.update(cx, |tab, _| {
            tab.compact = compact;
            tab.set_editor_height(if compact { 66. } else { 200. });
        });
        self.data.update(cx, |tab, _| {
            tab.compact = compact;
            tab.show_editor = !compact;
            tab.set_editor_height(52.);
        });
        cx.notify();
    }

    pub fn set_tables(&mut self, tables: Vec<TableInfo>, cx: &mut Context<Self>) {
        self.tables = tables;
        cx.notify();
    }

    pub fn title(&self) -> String {
        format!("⊞ {}", self.schema)
    }

    pub fn is_running(&self, cx: &App) -> bool {
        self.console.read(cx).is_running() || self.data.read(cx).is_running()
    }

    pub fn has_pending_changes(&self, cx: &App) -> bool {
        self.console.read(cx).has_pending_changes(cx) || self.data.read(cx).has_pending_changes(cx)
    }

    pub fn focus_console(&self, window: &mut Window, cx: &App) {
        self.console.read(cx).focus_editor(window, cx);
    }

    /// Shows `table` (which should be in this schema) in the data pane.
    pub fn open_table(&mut self, table: TableRef, window: &mut Window, cx: &mut Context<Self>) {
        self.data.update(cx, |tab, cx| tab.open_table(table, cx));
        self.data.read(cx).focus_grid(window, cx);
        cx.notify();
    }

    fn open_table_name(&mut self, name: String, cx: &mut Context<Self>) {
        let table = TableRef { schema: self.schema.clone(), name };
        self.data.update(cx, |tab, cx| tab.open_table(table, cx));
        cx.notify();
    }

    fn filtered(&self, cx: &App) -> Vec<&TableInfo> {
        let needle = self.filter.read(cx).text().trim().to_lowercase();
        self.tables.iter().filter(|t| needle.is_empty() || t.name.to_lowercase().contains(&needle)).collect()
    }

    fn switch_pane(&mut self, _: &SwitchSchemaPane, window: &mut Window, cx: &mut Context<Self>) {
        if self.console.read(cx).contains_focus(window, cx) {
            self.data.read(cx).focus_editor(window, cx);
        } else {
            self.console.read(cx).focus_editor(window, cx);
        }
    }

    fn toggle_tables(&mut self, _: &ToggleTables, _: &mut Window, cx: &mut Context<Self>) {
        self.show_tables = !self.show_tables;
        cx.notify();
    }
}

impl Render for SchemaView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (bg, panel, border, text, dim, faint, hover, accent, selected_bg) =
            (t.bg, t.panel, t.border, t.text, t.text_dim, t.text_faint, t.hover, t.accent, t.accent_dim);
        let this = cx.entity();
        let current = self.data.read(cx).table().map(|t| t.name.clone());
        let vertical = self.vertical;

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px_2()
            .bg(panel)
            .border_b_1()
            .border_color(border)
            .whitespace_nowrap()
            .overflow_hidden()
            .child(div().text_color(accent).child("⊞"))
            .child(div().text_color(text).child(SharedString::from(self.schema.clone())))
            .child(div().text_size(px(11.)).text_color(faint).child(SharedString::from(format!(
                "{} tables · {}",
                self.tables.len(),
                self.config.display_name()
            ))))
            .children(current.clone().map(|name| {
                div().text_size(px(12.)).text_color(dim).child(SharedString::from(format!("data: {name}")))
            }))
            .child(div().flex_1())
            .child(button("tables", if self.show_tables { "☰ Hide tables" } else { "☰ Tables" }, true, cx, {
                let this = this.clone();
                move |_, window, cx| this.update(cx, |view, cx| view.toggle_tables(&ToggleTables, window, cx))
            }))
            .child(button("orientation", if vertical { "⇆ Side by side" } else { "⇅ Stacked" }, true, cx, {
                let this = this.clone();
                move |_, _, cx| {
                    this.update(cx, |view, cx| {
                        view.vertical = !view.vertical;
                        cx.notify();
                    })
                }
            }));

        let table_list = self.show_tables.then(|| {
            let names: Vec<(String, bool)> =
                self.filtered(cx).into_iter().map(|t| (t.name.clone(), t.kind == TableKind::View)).collect();
            let count = names.len();
            let current = current.clone();
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(190.))
                .h_full()
                .bg(panel)
                .border_r_1()
                .border_color(border)
                .child(div().flex_none().p_1().child(input_box(cx).child(self.filter.clone())))
                .child(if count == 0 {
                    div().p_2().text_color(faint).child("No tables").into_any_element()
                } else {
                    uniform_list(
                        "schema-tables",
                        count,
                        cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                            range
                                .filter_map(|ix| names.get(ix).cloned().map(|n| (ix, n)))
                                .map(|(ix, (name, is_view))| {
                                    let selected = current.as_deref() == Some(name.as_str());
                                    div()
                                        .id(("schema-table", ix))
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .h(px(24.))
                                        .px_2()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .cursor_pointer()
                                        .text_color(text)
                                        .when(selected, |s| s.bg(selected_bg))
                                        .when(!selected, |s| s.hover(move |s| s.bg(hover)))
                                        .child(
                                            div()
                                                .w(px(12.))
                                                .text_size(px(11.))
                                                .text_color(if is_view { dim } else { accent })
                                                .child(if is_view { "◇" } else { "▦" }),
                                        )
                                        .child(SharedString::from(name.clone()))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            let table = TableRef { schema: view.schema.clone(), name: name.clone() };
                                            view.open_table(table, window, cx);
                                        }))
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .into_any_element()
                })
        });

        let panes = self.panes.clone();
        let divider = div()
            .id("schema-split")
            .flex_none()
            .bg(panel)
            .border_color(border)
            .when(vertical, |s| s.h(px(5.)).w_full().border_t_1().border_b_1().cursor_row_resize())
            .when(!vertical, |s| s.w(px(5.)).h_full().border_l_1().border_r_1().cursor_col_resize())
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, _| view.dragging = true));

        let first = div()
            .flex_none()
            .min_w_0()
            .min_h_0()
            .when(vertical, |s| s.w_full().h(relative(self.split)))
            .when(!vertical, |s| s.h_full().w(relative(self.split)))
            .child(self.console.clone());
        let second = div().flex_1().min_w_0().min_h_0().child(self.data.clone());

        let split_area = div()
            .relative()
            .flex()
            .when(vertical, |s| s.flex_col())
            .flex_1()
            .min_w_0()
            .min_h_0()
            // Remember where the panes are so dragging the divider can turn
            // the mouse position into a ratio.
            .child(
                canvas(move |bounds, _, _| panes.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(first)
            .child(divider)
            .child(second);

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .on_action(cx.listener(Self::switch_pane))
            .on_action(cx.listener(Self::toggle_tables))
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                if !view.dragging {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    view.dragging = false;
                    return;
                }
                let bounds = view.panes.get();
                let (offset, extent) = if view.vertical {
                    (event.position.y - bounds.origin.y, bounds.size.height)
                } else {
                    (event.position.x - bounds.origin.x, bounds.size.width)
                };
                if f32::from(extent) > 0. {
                    view.split = (f32::from(offset) / f32::from(extent)).clamp(0.12, 0.88);
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _, _, _| view.dragging = false))
            .child(header)
            .child(div().flex().flex_1().min_h_0().children(table_list).child(split_area))
    }
}
