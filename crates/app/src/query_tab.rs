//! One query tab: a SQL editor on top, the result grid below, and a database
//! session of its own. Because every tab has its own session, tabs (and the
//! windows they live in) run queries independently of each other.

use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::{
    actions, div, prelude::*, px, App, Context, Entity, FocusHandle, Focusable, KeyBinding,
    MouseButton, MouseMoveEvent, SharedString, Window,
};
use tm_core::{sql, Command, ConnectionConfig, Dialect, Event, Session, TableRef};

use crate::editor::{EditorEvent, TextEditor};
use crate::grid::ResultGrid;
use crate::theme::theme;
use crate::ui::{button, format_count, format_duration, input_box, primary_button, separator};

actions!(
    query,
    [
        Run, RunAll, CancelQuery, Refresh, Reconnect, Commit, Revert, AddRow, DeleteRow, FocusFilter,
        SwitchPane
    ]
);

pub const CONTEXT: &str = "QueryTab";

pub fn init(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("ctrl-enter", Run, c),
        KeyBinding::new("ctrl-shift-enter", RunAll, c),
        KeyBinding::new("ctrl-f2", CancelQuery, c),
        KeyBinding::new("f5", Refresh, c),
        KeyBinding::new("ctrl-shift-r", Reconnect, c),
        KeyBinding::new("ctrl-s", Commit, c),
        KeyBinding::new("ctrl-shift-backspace", Revert, c),
        KeyBinding::new("alt-insert", AddRow, c),
        KeyBinding::new("ctrl-delete", DeleteRow, c),
        KeyBinding::new("ctrl-f", FocusFilter, c),
        KeyBinding::new("f6", SwitchPane, c),
    ]);
}

/// Rows fetched per result set before the grid stops and says so.
pub fn max_rows() -> u64 {
    std::env::var("TM_MAX_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(1_000_000)
}

#[derive(Clone, PartialEq)]
pub enum Link {
    Connecting,
    Ready(String),
    Failed(String),
}

enum Outcome {
    None,
    Rows { truncated: bool, elapsed: Duration },
    Done { affected: Option<u64>, statements: usize, elapsed: Duration },
    Failed,
}

pub struct QueryTab {
    pub config: ConnectionConfig,
    /// The schema this tab's session is scoped to (its current schema), if any.
    pub schema: Option<String>,
    pub title: String,
    /// Hides the toolbar (and the editor when `show_editor` is off) so the tab
    /// fits in a tile of the multiview; every action stays on its key.
    pub compact: bool,
    pub show_editor: bool,
    /// Shows the row editing buttons. Off for consoles, whose results are
    /// never editable.
    pub edit_tools: bool,
    /// Shown in the empty result area before anything has run.
    pub empty_hint: SharedString,
    session: Session,
    session_generation: u64,
    link: Link,
    focus: FocusHandle,
    editor: Entity<TextEditor>,
    grid: Entity<ResultGrid>,
    filter: Entity<TextEditor>,
    run_id: u64,
    running: Option<Instant>,
    saving: bool,
    got_columns: bool,
    outcome: Outcome,
    error: Option<String>,
    /// Rows changed by the save that triggered the current reload.
    saved: Option<u64>,
    /// The table this tab was opened for, with the SQL that was generated.
    table: Option<(TableRef, String)>,
    pending_meta: Option<(TableRef, Vec<String>)>,
    last_run: Option<String>,
    editor_height: f32,
    resizing: bool,
    resize_anchor: f32,
}

impl Focusable for QueryTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl QueryTab {
    /// Opens a database session and forwards its events to this tab.
    /// `generation` lets the tab ignore events of a session it has replaced.
    fn open_session(
        config: &ConnectionConfig,
        schema: Option<String>,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Session {
        let (session, mut events) = Session::spawn_scoped(config.clone(), schema);
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let alive = this.update(cx, |tab, cx| {
                    if tab.session_generation != generation {
                        return false;
                    }
                    tab.handle(event, cx);
                    // Drain whatever else is already queued so a fast stream
                    // of chunks costs one repaint, not one per chunk.
                    while let Ok(Some(event)) = events.try_next() {
                        tab.handle(event, cx);
                    }
                    cx.notify();
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        session
    }

    /// Drops the current session and connects again, e.g. after the server
    /// went away. The editor text and the shown result stay.
    fn reconnect(&mut self, _: &Reconnect, _: &mut Window, cx: &mut Context<Self>) {
        self.session_generation += 1;
        self.session = Self::open_session(&self.config, self.schema.clone(), self.session_generation, cx);
        self.link = Link::Connecting;
        self.running = None;
        self.saving = false;
        self.error = None;
        self.outcome = Outcome::None;
        cx.notify();
    }

    pub fn new(config: ConnectionConfig, title: String, cx: &mut Context<Self>) -> Self {
        Self::new_scoped(config, None, title, cx)
    }

    /// A tab whose session runs with `schema` as its current schema.
    pub fn new_scoped(config: ConnectionConfig, schema: Option<String>, title: String, cx: &mut Context<Self>) -> Self {
        let session = Self::open_session(&config, schema.clone(), 0, cx);

        let editor = cx.new(TextEditor::sql);
        let grid = cx.new(ResultGrid::new);
        let filter = cx.new(|cx| TextEditor::single_line("Filter rows…", cx));
        cx.subscribe(&filter, |tab, filter, event: &EditorEvent, cx| match event {
            EditorEvent::Changed => {
                let text = filter.read(cx).text().to_string();
                tab.grid.update(cx, |grid, cx| grid.set_filter(&text, cx));
            }
            EditorEvent::Cancel => {
                filter.update(cx, |filter, cx| filter.set_text("", cx));
                tab.grid.update(cx, |grid, cx| grid.set_filter("", cx));
            }
            EditorEvent::Submit => {}
        })
        .detach();
        cx.observe(&grid, |_, _, cx| cx.notify()).detach();

        Self {
            config,
            schema,
            title,
            compact: false,
            show_editor: true,
            edit_tools: true,
            empty_hint: "Results appear here.".into(),
            session,
            session_generation: 0,
            link: Link::Connecting,
            focus: cx.focus_handle(),
            editor,
            grid,
            filter,
            run_id: 0,
            running: None,
            saving: false,
            got_columns: false,
            outcome: Outcome::None,
            error: None,
            saved: None,
            table: None,
            pending_meta: None,
            last_run: None,
            editor_height: 180.,
            resizing: false,
            resize_anchor: 0.,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some() || self.saving
    }

    pub fn has_pending_changes(&self, cx: &App) -> bool {
        self.grid.read(cx).pending_changes() > 0
    }

    pub fn focus_editor(&self, window: &mut Window, cx: &App) {
        if self.show_editor {
            window.focus(&self.editor.focus_handle(cx));
        } else {
            window.focus(&self.grid.focus_handle(cx));
        }
    }

    /// Whether keyboard focus is anywhere inside this tab.
    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    pub fn focus_grid(&self, window: &mut Window, cx: &App) {
        window.focus(&self.grid.focus_handle(cx));
    }

    pub fn set_editor_height(&mut self, height: f32) {
        self.editor_height = height;
    }

    /// The table the grid currently shows, if it was opened as a table.
    pub fn table(&self) -> Option<&TableRef> {
        self.table.as_ref().map(|(table, _)| table)
    }

    pub fn set_sql(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.set_text(text, cx));
    }

    /// Shows a table: generates the `SELECT`, runs it, and makes the grid
    /// editable when the table has a primary key.
    pub fn open_table(&mut self, table: TableRef, cx: &mut Context<Self>) {
        let text = Dialect::new(self.config.kind).select_all(&table);
        self.title = table.name.clone();
        self.set_sql(&text, cx);
        self.table = Some((table, text.clone()));
        self.execute(text, cx);
    }

    /// The table a statement can be edited against: it must still be the
    /// generated `SELECT * FROM table`, optionally narrowed or re-ordered.
    fn editable_source(&self, statement: &str) -> Option<TableRef> {
        let (table, generated) = self.table.as_ref()?;
        let rest = statement.trim().trim_end_matches(';').strip_prefix(generated.as_str())?;
        let rest = rest.trim().to_ascii_lowercase();
        let ok = rest.is_empty()
            || (["where ", "order by ", "limit ", "offset ", "fetch "].iter().any(|p| rest.starts_with(p))
                && !["join ", "union ", "group by ", "intersect ", "except "].iter().any(|p| rest.contains(p)));
        ok.then(|| table.clone())
    }

    fn execute(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        if self.running.is_some() {
            self.session.cancel();
        }
        let source = self.editable_source(&text);
        self.run_id += 1;
        self.running = Some(Instant::now());
        self.got_columns = false;
        self.error = None;
        self.saved = None;
        self.pending_meta = None;
        self.outcome = Outcome::None;
        self.last_run = Some(text.clone());
        self.grid.update(cx, |grid, _| grid.discard_edits());
        self.session.send(Command::Execute { id: self.run_id, sql: text, max_rows: max_rows(), source });
        cx.notify();
    }

    fn run(&mut self, _: &Run, _: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let text = if !editor.selection().is_empty() {
            editor.selected_text().to_string()
        } else {
            let text = editor.text();
            match sql::statement_at(text, editor.cursor()) {
                Some(range) => text[range].to_string(),
                None => return,
            }
        };
        self.execute(text, cx);
    }

    fn run_all(&mut self, _: &RunAll, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().to_string();
        self.execute(text, cx);
    }

    fn cancel_query(&mut self, _: &CancelQuery, _: &mut Window, _: &mut Context<Self>) {
        if self.running.is_some() {
            self.session.cancel();
        }
    }

    fn refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.last_run.clone() {
            self.execute(text, cx);
        }
    }

    fn commit(&mut self, _: &Commit, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let kind = self.config.kind;
        let statements = self.grid.update(cx, |grid, cx| grid.pending_statements(kind, cx));
        if statements.is_empty() {
            return;
        }
        self.run_id += 1;
        self.saving = true;
        self.error = None;
        self.session.send(Command::Transaction { id: self.run_id, statements });
        cx.notify();
    }

    fn revert(&mut self, _: &Revert, _: &mut Window, cx: &mut Context<Self>) {
        self.grid.update(cx, |grid, cx| grid.revert(cx));
    }

    fn add_row(&mut self, _: &AddRow, window: &mut Window, cx: &mut Context<Self>) {
        self.grid.update(cx, |grid, cx| grid.add_row(window, cx));
    }

    fn delete_row(&mut self, _: &DeleteRow, _: &mut Window, cx: &mut Context<Self>) {
        self.grid.update(cx, |grid, cx| grid.toggle_delete_rows(cx));
    }

    fn focus_filter(&mut self, _: &FocusFilter, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.filter.focus_handle(cx));
        self.filter.update(cx, |filter, cx| filter.select_all(cx));
    }

    fn switch_pane(&mut self, _: &SwitchPane, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.focus_handle(cx);
        if editor.is_focused(window) {
            window.focus(&self.grid.focus_handle(cx));
        } else {
            window.focus(&editor);
        }
    }

    fn handle(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Connected { version } => self.link = Link::Ready(version),
            Event::ConnectFailed(error) => {
                self.link = Link::Failed(error.clone());
                self.running = None;
                self.saving = false;
                self.error = Some(error);
            }
            Event::TableMeta { id, table, primary_key } if id == self.run_id => {
                self.pending_meta = Some((table, primary_key));
            }
            Event::Columns { id, columns } if id == self.run_id => {
                self.got_columns = true;
                let meta = self.pending_meta.clone();
                self.grid.update(cx, |grid, cx| {
                    grid.begin(columns, cx);
                    match meta {
                        Some((table, primary_key)) => grid.set_source(Some(table), primary_key),
                        None => grid.set_source(None, Vec::new()),
                    }
                });
            }
            Event::Rows { id, chunk } if id == self.run_id => {
                self.grid.update(cx, |grid, cx| grid.append(chunk, cx));
            }
            Event::Finished { id, result, elapsed } if id == self.run_id => {
                self.running = None;
                match result {
                    Ok(stats) if self.got_columns => {
                        self.grid.update(cx, |grid, cx| grid.finish(cx));
                        self.outcome = Outcome::Rows { truncated: stats.truncated, elapsed };
                    }
                    Ok(stats) => {
                        self.grid.update(cx, |grid, cx| grid.clear(cx));
                        self.outcome = Outcome::Done {
                            affected: stats.affected,
                            statements: stats.statements,
                            elapsed,
                        };
                    }
                    Err(error) => {
                        if !self.got_columns {
                            self.grid.update(cx, |grid, cx| grid.clear(cx));
                        }
                        self.outcome = Outcome::Failed;
                        self.error = Some(error);
                    }
                }
            }
            Event::TransactionDone { id, result } if id == self.run_id => {
                self.saving = false;
                match result {
                    Ok(rows) => {
                        // Reload so the grid shows what the database now holds
                        // (defaults, triggers, generated keys).
                        if let Some(text) = self.last_run.clone() {
                            self.execute(text, cx);
                        }
                        self.saved = Some(rows);
                    }
                    // Keep the pending edits so they can be fixed and retried.
                    Err(error) => self.error = Some(format!("Nothing was saved.\n{error}")),
                }
            }
            _ => {}
        }
    }

    fn status_text(&self, cx: &App) -> String {
        let grid = self.grid.read(cx);
        if self.saving {
            return "Saving changes…".into();
        }
        if let Some(started) = self.running {
            let rows = grid.total_rows();
            return if rows > 0 {
                format!("Fetching… {} rows ({})", format_count(rows as u64), format_duration(started.elapsed()))
            } else {
                "Running…".to_string()
            };
        }
        match &self.outcome {
            Outcome::None => match &self.link {
                Link::Connecting => "Connecting…".into(),
                Link::Ready(_) if self.compact => "Ready".into(),
                Link::Ready(_) => "Ready. Ctrl+Enter runs the statement under the cursor.".into(),
                Link::Failed(_) => "Connection failed".into(),
            },
            Outcome::Rows { truncated, elapsed } => {
                let total = grid.total_rows() as u64;
                let shown = grid.visible_rows() as u64;
                let mut text = if shown != total {
                    format!("{} of {} rows", format_count(shown), format_count(total))
                } else {
                    format!("{} rows", format_count(total))
                };
                if *truncated {
                    text.push_str(" (row limit reached, more available)");
                }
                text.push_str(&format!(" in {}", format_duration(*elapsed)));
                if let Some(saved) = self.saved {
                    text = format!("Saved {} rows · {text}", format_count(saved));
                }
                if grid.view_busy {
                    text.push_str(" · sorting…");
                }
                text
            }
            Outcome::Done { affected, statements, elapsed } => {
                let what = match affected {
                    Some(n) => format!("{} rows affected", format_count(*n)),
                    None => "Done".to_string(),
                };
                let statements = if *statements > 1 { format!(", {statements} statements") } else { String::new() };
                format!("{what}{statements} in {}", format_duration(*elapsed))
            }
            Outcome::Failed => "Query failed".to_string(),
        }
    }
}

impl Render for QueryTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // While a query runs, keep the elapsed time and row counter fresh.
        if self.running.is_some() {
            window.request_animation_frame();
        }
        let t = theme(cx);
        let (bg, panel, border, text, text_dim, error_color, accent, ok, warn) =
            (t.bg, t.panel, t.border, t.text, t.text_dim, t.error, t.accent, t.ok, t.warn);
        let grid = self.grid.read(cx);
        let editable = grid.editable();
        let pending = grid.pending_changes();
        let has_columns = !grid.columns().is_empty();
        let selection = grid.selection_summary();
        let source_note: Option<SharedString> = match (grid.source(), editable, has_columns) {
            (Some(table), true, _) => Some(format!("editing {}.{}", table.schema, table.name).into()),
            (Some(_), false, true) => Some("read-only: table has no primary key".into()),
            _ => None,
        };
        let running = self.running.is_some();
        let connected = matches!(self.link, Link::Ready(_));
        let status = self.status_text(cx);
        let this = cx.entity();

        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(34.))
            .px_2()
            .bg(panel)
            .border_b_1()
            .border_color(border)
            .overflow_hidden()
            .child(primary_button("run", "▶ Run", connected, cx, {
                let this = this.clone();
                move |_, window, cx| this.update(cx, |tab, cx| tab.run(&Run, window, cx))
            }))
            .child(button("stop", "■ Stop", running, cx, {
                let this = this.clone();
                move |_, window, cx| this.update(cx, |tab, cx| tab.cancel_query(&CancelQuery, window, cx))
            }))
            .child(button("refresh", "⟳", self.last_run.is_some() && !running, cx, {
                let this = this.clone();
                move |_, window, cx| this.update(cx, |tab, cx| tab.refresh(&Refresh, window, cx))
            }))
            .children((!connected || matches!(self.outcome, Outcome::Failed)).then(|| {
                let this = this.clone();
                button("reconnect", "Reconnect", !matches!(self.link, Link::Connecting), cx, move |_, window, cx| {
                    this.update(cx, |tab, cx| tab.reconnect(&Reconnect, window, cx))
                })
            }))
            .when(self.edit_tools, |s| s.child(separator(cx)))
            .when(self.edit_tools, |s| s.child(button("add-row", "+ Row", editable, cx, {
                let this = this.clone();
                move |_, window, cx| this.update(cx, |tab, cx| tab.add_row(&AddRow, window, cx))
            }))
            .child(button("delete-row", "− Row", editable, cx, {
                let this = this.clone();
                move |_, window, cx| this.update(cx, |tab, cx| tab.delete_row(&DeleteRow, window, cx))
            }))
            .child(primary_button(
                "commit",
                if pending > 0 { format!("✓ Save {pending}") } else { "✓ Save".to_string() },
                pending > 0 && !self.is_running(),
                cx,
                {
                    let this = this.clone();
                    move |_, window, cx| this.update(cx, |tab, cx| tab.commit(&Commit, window, cx))
                },
            ))
            .child(button("revert", "↶ Revert", pending > 0, cx, {
                let this = this.clone();
                move |_, window, cx| this.update(cx, |tab, cx| tab.revert(&Revert, window, cx))
            })))
            .child(div().flex_1())
            .child(input_box(cx).w(px(220.)).child(self.filter.clone()));

        let error_panel = self.error.clone().map(|error| {
            div()
                .id("error")
                .flex_none()
                .max_h(px(140.))
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .bg(panel)
                .border_b_1()
                .border_color(border)
                .text_color(error_color)
                .cursor_pointer()
                .on_click(cx.listener(|tab, _, _, cx| {
                    tab.error = None;
                    cx.notify();
                }))
                .children(error.lines().map(|line| div().child(SharedString::from(line.to_string()))))
        });

        let result_area = if has_columns {
            div().flex_1().min_h_0().child(self.grid.clone())
        } else {
            let (message, color) = match (&self.outcome, &self.link) {
                (_, Link::Failed(_)) => ("Could not connect. Check the connection settings in the sidebar.".to_string(), text_dim),
                (Outcome::Done { .. }, _) => (status.clone(), ok),
                (Outcome::Failed, _) => ("The query failed; see the message above.".to_string(), text_dim),
                _ if running => ("Running…".to_string(), text_dim),
                _ => (self.empty_hint.to_string(), text_dim),
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_color(color)
                .child(message)
        };

        let link_color = match self.link {
            Link::Ready(_) => ok,
            Link::Connecting => warn,
            Link::Failed(_) => error_color,
        };
        let name = match &self.schema {
            Some(schema) => format!("{} · {schema}", self.config.display_name()),
            None => self.config.display_name(),
        };
        let link_text: SharedString = match &self.link {
            // In a tile there is no room for the server version.
            Link::Ready(_) if self.compact => name.into(),
            Link::Ready(version) => format!("{name} · {version}").into(),
            Link::Connecting => format!("{name} · connecting…").into(),
            Link::Failed(_) => format!("{name} · disconnected").into(),
        };
        let status_bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(24.))
            .px_3()
            .bg(panel)
            .border_t_1()
            .border_color(border)
            .text_size(px(12.))
            .text_color(text_dim)
            .child(div().flex().items_center().gap_1p5().child(div().size(px(7.)).rounded_full().bg(link_color)).child(link_text))
            .child(div().text_color(if running { accent } else { text }).child(status))
            .children(source_note.map(|note| div().child(note)))
            .child(div().flex_1())
            .children(selection.map(|s| div().child(s)));

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(text)
            .on_action(cx.listener(Self::run))
            .on_action(cx.listener(Self::run_all))
            .on_action(cx.listener(Self::cancel_query))
            .on_action(cx.listener(Self::refresh))
            .on_action(cx.listener(Self::reconnect))
            .on_action(cx.listener(Self::commit))
            .on_action(cx.listener(Self::revert))
            .on_action(cx.listener(Self::add_row))
            .on_action(cx.listener(Self::delete_row))
            .on_action(cx.listener(Self::focus_filter))
            .on_action(cx.listener(Self::switch_pane))
            .on_mouse_move(cx.listener(|tab, event: &MouseMoveEvent, _, cx| {
                if tab.resizing {
                    if event.pressed_button == Some(MouseButton::Left) {
                        let y = f32::from(event.position.y);
                        tab.editor_height = (tab.editor_height + y - tab.resize_anchor).clamp(60., 900.);
                        tab.resize_anchor = y;
                        cx.notify();
                    } else {
                        tab.resizing = false;
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|tab, _, _, _| tab.resizing = false))
            .when(!self.compact, |s| s.child(toolbar))
            .when(self.show_editor, |s| {
                s.child(div().flex_none().h(px(self.editor_height)).py_1().child(self.editor.clone()))
            })
            .when(self.show_editor, |s| s.child(
                div()
                    .id("split")
                    .flex_none()
                    .h(px(5.))
                    .bg(panel)
                    .border_t_1()
                    .border_b_1()
                    .border_color(border)
                    .cursor_row_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|tab, event: &gpui::MouseDownEvent, _, _| {
                            tab.resizing = true;
                            tab.resize_anchor = f32::from(event.position.y);
                        }),
                    ),
            ))
            .children(error_panel)
            .child(result_area)
            .child(status_bar)
    }
}
