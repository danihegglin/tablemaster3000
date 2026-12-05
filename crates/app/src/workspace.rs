//! A window: connection sidebar on the left, query tabs on the right.
//!
//! Windows are cheap and independent. Any tab can be moved into a window of
//! its own, a table can be opened straight into a new window, and the
//! switcher jumps between all tabs of all windows.
//!
//! A tab is either a plain query tab or a schema view (console plus data view
//! for one schema). The tabs of a window can also be tiled so that several of
//! them, typically one schema view per schema, are visible at once.

use std::collections::HashSet;

use futures::StreamExt;
use gpui::{
    actions, div, prelude::*, px, size, uniform_list, AnyElement, AnyWindowHandle, App, Bounds, ClickEvent,
    Context, Entity, FocusHandle, Focusable, Global, KeyBinding, MouseButton, SharedString,
    Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions,
};
use tm_core::{Command, ConnectionConfig, Event, SchemaInfo, Session, TableKind, TableRef};

use crate::form::{ConnectionForm, FormEvent};
use crate::query_tab::QueryTab;
use crate::schema_view::SchemaView;
use crate::store::Store;
use crate::switcher::{Entry, Switcher, SwitcherEvent, Target};
use crate::theme::theme;
use crate::ui::button;

actions!(
    workspace,
    [
        NewTab, CloseTab, NextTab, PrevTab, NewWindow, MoveTabToNewWindow, ToggleSwitcher,
        ToggleSidebar, NewConnection, Dismiss, Quit, ToggleTiled, ActivateTab1, ActivateTab2,
        ActivateTab3, ActivateTab4, ActivateTab5, ActivateTab6, ActivateTab7, ActivateTab8, ActivateTab9
    ]
);

/// The most schema views "open all schemas" creates at once; each view holds
/// two sessions.
const MAX_MULTIVIEW: usize = 9;

pub const CONTEXT: &str = "Workspace";

pub fn init(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("ctrl-t", NewTab, c),
        KeyBinding::new("ctrl-w", CloseTab, c),
        KeyBinding::new("ctrl-tab", NextTab, c),
        KeyBinding::new("ctrl-pagedown", NextTab, c),
        KeyBinding::new("ctrl-shift-tab", PrevTab, c),
        KeyBinding::new("ctrl-pageup", PrevTab, c),
        KeyBinding::new("ctrl-shift-n", NewWindow, c),
        KeyBinding::new("ctrl-shift-m", MoveTabToNewWindow, c),
        KeyBinding::new("ctrl-p", ToggleSwitcher, c),
        KeyBinding::new("ctrl-b", ToggleSidebar, c),
        KeyBinding::new("ctrl-alt-n", NewConnection, c),
        KeyBinding::new("escape", Dismiss, c),
        KeyBinding::new("ctrl-shift-l", ToggleTiled, c),
        KeyBinding::new("alt-1", ActivateTab1, c),
        KeyBinding::new("alt-2", ActivateTab2, c),
        KeyBinding::new("alt-3", ActivateTab3, c),
        KeyBinding::new("alt-4", ActivateTab4, c),
        KeyBinding::new("alt-5", ActivateTab5, c),
        KeyBinding::new("alt-6", ActivateTab6, c),
        KeyBinding::new("alt-7", ActivateTab7, c),
        KeyBinding::new("alt-8", ActivateTab8, c),
        KeyBinding::new("alt-9", ActivateTab9, c),
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
    cx.set_global(Windows::default());
    cx.on_action(|_: &Quit, cx| cx.quit());
}

/// Every open window, so the switcher can list and activate them.
#[derive(Default)]
pub struct Windows(pub Vec<(AnyWindowHandle, WeakEntity<Workspace>)>);

impl Global for Windows {}

/// Opens a new window and lets `setup` populate it.
pub fn open_window(
    cx: &mut App,
    setup: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) {
    cx.update_global::<Windows, _>(|windows, _| windows.0.retain(|(_, ws)| ws.upgrade().is_some()));
    let count = cx.global::<Windows>().0.len();
    let mut bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
    // Cascade so a new window never hides exactly behind the previous one.
    let shift = px(32. * (count % 8) as f32);
    bounds.origin.x += shift;
    bounds.origin.y += shift;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("TableMaster".into()), ..Default::default() }),
        app_id: Some("tablemaster".into()),
        window_min_size: Some(size(px(640.), px(420.))),
        ..Default::default()
    };
    let result = cx.open_window(options, |window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(window, cx);
            setup(&mut workspace, window, cx);
            workspace
        });
        let handle = window.window_handle();
        cx.global_mut::<Windows>().0.push((handle, workspace.downgrade()));
        workspace
    });
    if let Err(error) = result {
        eprintln!("tablemaster: could not open a window: {error:#}");
    }
}

enum NodeState {
    Idle,
    Loading,
    Loaded,
    Failed(String),
}

/// A connection in the sidebar with its lazily loaded schema tree.
struct Node {
    id: u64,
    config: ConnectionConfig,
    saved: Option<usize>,
    session: Option<Session>,
    state: NodeState,
    schemas: Vec<SchemaInfo>,
    expanded: bool,
    open_schemas: HashSet<String>,
    /// "Open all schemas" was asked for before the schema list arrived.
    pending_multiview: bool,
}

/// What a tab shows.
#[derive(Clone)]
pub enum Tab {
    Query(Entity<QueryTab>),
    Schema(Entity<SchemaView>),
}

impl Tab {
    pub fn title(&self, cx: &App) -> String {
        match self {
            Tab::Query(tab) => tab.read(cx).title.clone(),
            Tab::Schema(view) => view.read(cx).title(),
        }
    }

    pub fn config(&self, cx: &App) -> ConnectionConfig {
        match self {
            Tab::Query(tab) => tab.read(cx).config.clone(),
            Tab::Schema(view) => view.read(cx).config.clone(),
        }
    }

    pub fn is_running(&self, cx: &App) -> bool {
        match self {
            Tab::Query(tab) => tab.read(cx).is_running(),
            Tab::Schema(view) => view.read(cx).is_running(cx),
        }
    }

    pub fn has_pending_changes(&self, cx: &App) -> bool {
        match self {
            Tab::Query(tab) => tab.read(cx).has_pending_changes(cx),
            Tab::Schema(view) => view.read(cx).has_pending_changes(cx),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &App) {
        match self {
            Tab::Query(tab) => tab.read(cx).focus_editor(window, cx),
            Tab::Schema(view) => view.read(cx).focus_console(window, cx),
        }
    }

    fn set_compact(&self, compact: bool, cx: &mut App) {
        match self {
            Tab::Query(tab) => tab.update(cx, |tab, cx| {
                tab.compact = compact;
                cx.notify();
            }),
            Tab::Schema(view) => view.update(cx, |view, cx| view.set_compact(compact, cx)),
        }
    }

    fn element(&self) -> AnyElement {
        match self {
            Tab::Query(tab) => tab.clone().into_any_element(),
            Tab::Schema(view) => view.clone().into_any_element(),
        }
    }

    fn schema_view(&self, config: &ConnectionConfig, schema: &str, cx: &App) -> Option<Entity<SchemaView>> {
        match self {
            Tab::Schema(view) => {
                let v = view.read(cx);
                (&v.config == config && v.schema == schema).then(|| view.clone())
            }
            Tab::Query(_) => None,
        }
    }
}

#[derive(Clone)]
enum Row {
    Connection { node: usize },
    Note { text: SharedString, error: bool },
    Schema { node: usize, schema: usize },
    Table { node: usize, schema: usize, table: usize },
}

enum Modal {
    Form(Entity<ConnectionForm>, #[allow(dead_code)] Subscription),
    Switcher(Entity<Switcher>, #[allow(dead_code)] Subscription),
}

pub struct Workspace {
    focus: FocusHandle,
    tabs: Vec<(Tab, Subscription)>,
    /// Show every tab at once in a grid (the multiview) instead of one.
    tiled: bool,
    handle: AnyWindowHandle,
    active: usize,
    nodes: Vec<Node>,
    next_node_id: u64,
    next_query: usize,
    sidebar_visible: bool,
    modal: Option<Modal>,
    last_title: String,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Workspace {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<Store>(|workspace, cx| {
            workspace.sync_nodes(cx);
            cx.notify();
        })
        .detach();
        let mut workspace = Self {
            focus: cx.focus_handle(),
            tabs: Vec::new(),
            tiled: false,
            handle: window.window_handle(),
            active: 0,
            nodes: Vec::new(),
            next_node_id: 0,
            next_query: 1,
            sidebar_visible: true,
            modal: None,
            last_title: String::new(),
        };
        workspace.sync_nodes(cx);
        window.focus(&workspace.focus);
        workspace
    }

    // --- sidebar -------------------------------------------------------------

    /// Brings the sidebar in line with the saved connections, keeping loaded
    /// trees for connections that did not change.
    fn sync_nodes(&mut self, cx: &mut Context<Self>) {
        let saved = cx.global::<Store>().connections.clone();
        let mut old: Vec<Node> = std::mem::take(&mut self.nodes);
        for (ix, config) in saved.into_iter().enumerate() {
            let node = match old.iter().position(|n| n.config == config) {
                Some(pos) => {
                    let mut node = old.remove(pos);
                    node.saved = Some(ix);
                    node
                }
                None => self.new_node(config, Some(ix)),
            };
            self.nodes.push(node);
        }
        // Connections given on the command line stay for this window.
        for node in old.into_iter().filter(|n| n.saved.is_none()) {
            self.nodes.push(node);
        }
    }

    fn new_node(&mut self, config: ConnectionConfig, saved: Option<usize>) -> Node {
        self.next_node_id += 1;
        Node {
            id: self.next_node_id,
            config,
            saved,
            session: None,
            state: NodeState::Idle,
            schemas: Vec::new(),
            expanded: false,
            open_schemas: HashSet::new(),
            pending_multiview: false,
        }
    }

    /// Makes sure `config` is listed, and returns its position.
    pub fn ensure_node(&mut self, config: &ConnectionConfig) -> usize {
        if let Some(ix) = self.nodes.iter().position(|n| &n.config == config) {
            return ix;
        }
        let node = self.new_node(config.clone(), None);
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    fn load_schemas(&mut self, node_ix: usize, cx: &mut Context<Self>) {
        let node = &mut self.nodes[node_ix];
        node.state = NodeState::Loading;
        let id = node.id;
        if node.session.is_none() {
            let (session, mut events) = Session::spawn(node.config.clone());
            node.session = Some(session);
            cx.spawn(async move |this, cx| {
                while let Some(event) = events.next().await {
                    let alive = this.update(cx, |workspace, cx| {
                        let Some(node) = workspace.nodes.iter_mut().find(|n| n.id == id) else { return false };
                        match event {
                            Event::ConnectFailed(error) => {
                                node.state = NodeState::Failed(error);
                                node.session = None;
                            }
                            Event::Schemas(Ok(schemas)) => {
                                // Open the only / default schema right away.
                                if node.open_schemas.is_empty() {
                                    let first = schemas
                                        .iter()
                                        .find(|s| !s.tables.is_empty())
                                        .or(schemas.first())
                                        .map(|s| s.name.clone());
                                    node.open_schemas.extend(first);
                                }
                                node.schemas = schemas;
                                node.state = NodeState::Loaded;
                                let config = node.config.clone();
                                workspace.refresh_schema_views(&config, cx);
                            }
                            Event::Schemas(Err(error)) => node.state = NodeState::Failed(error),
                            _ => {}
                        }
                        cx.notify();
                        let node = workspace.nodes.iter_mut().find(|n| n.id == id);
                        match node {
                            Some(node) if node.pending_multiview && !matches!(node.state, NodeState::Loading) => {
                                node.pending_multiview = false;
                                matches!(node.state, NodeState::Loaded)
                            }
                            _ => false,
                        }
                    });
                    match alive {
                        Err(_) => break,
                        Ok(true) => {
                            let Ok(handle) = this.read_with(cx, |workspace, _| workspace.handle) else { break };
                            let _ = cx.update_window(handle, |_, window, cx| {
                                let _ = this.update(cx, |workspace, cx| {
                                    if let Some(node) = workspace.nodes.iter().position(|n| n.id == id) {
                                        workspace.open_multiview(node, window, cx);
                                    }
                                });
                            });
                        }
                        Ok(false) => {}
                    }
                }
            })
            .detach();
        }
        if let Some(session) = &self.nodes[node_ix].session {
            session.send(Command::LoadSchemas);
        }
        cx.notify();
    }

    pub fn toggle_node(&mut self, node_ix: usize, cx: &mut Context<Self>) {
        let node = &mut self.nodes[node_ix];
        node.expanded = !node.expanded;
        if node.expanded && !matches!(node.state, NodeState::Loaded | NodeState::Loading) {
            self.load_schemas(node_ix, cx);
        }
        cx.notify();
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (n, node) in self.nodes.iter().enumerate() {
            rows.push(Row::Connection { node: n });
            if !node.expanded {
                continue;
            }
            match &node.state {
                NodeState::Idle | NodeState::Loading => {
                    rows.push(Row::Note { text: "connecting…".into(), error: false })
                }
                NodeState::Failed(error) => {
                    let first = error.lines().next().unwrap_or("connection failed").to_string();
                    rows.push(Row::Note { text: first.into(), error: true });
                }
                NodeState::Loaded => {
                    if node.schemas.is_empty() {
                        rows.push(Row::Note { text: "no schemas".into(), error: false });
                    }
                    for (s, schema) in node.schemas.iter().enumerate() {
                        rows.push(Row::Schema { node: n, schema: s });
                        if node.open_schemas.contains(&schema.name) {
                            for t in 0..schema.tables.len() {
                                rows.push(Row::Table { node: n, schema: s, table: t });
                            }
                        }
                    }
                }
            }
        }
        rows
    }

    fn render_row(&self, row: Row, ix: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = theme(cx);
        let (text, dim, faint, hover, error_color, accent, ok) =
            (t.text, t.text_dim, t.text_faint, t.hover, t.error, t.accent, t.ok);
        let base = div()
            .id(("side", ix))
            .flex()
            .items_center()
            .gap_1p5()
            .h(px(24.))
            .w_full()
            .pr_2()
            .whitespace_nowrap()
            .overflow_hidden();
        match row {
            Row::Connection { node } => {
                let n = &self.nodes[node];
                let dot = match n.state {
                    NodeState::Loaded => ok,
                    NodeState::Failed(_) => error_color,
                    _ => faint,
                };
                base.pl_2()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .text_color(text)
                    .child(div().w(px(10.)).text_color(dim).child(if n.expanded { "▾" } else { "▸" }))
                    .child(div().size(px(7.)).flex_none().rounded_full().bg(dot))
                    .child(div().flex_1().overflow_hidden().child(SharedString::from(n.config.display_name())))
                    .child(div().text_size(px(11.)).text_color(faint).child(n.config.kind.label()))
                    .child(
                        div()
                            .id(("multiview", ix))
                            .px_1()
                            .rounded_sm()
                            .text_color(dim)
                            .hover(move |s| s.bg(hover).text_color(text))
                            .child("⊞")
                            .on_click(cx.listener(move |workspace, _, window, cx| {
                                cx.stop_propagation();
                                workspace.open_multiview(node, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .id(("edit", ix))
                            .px_1()
                            .rounded_sm()
                            .text_color(dim)
                            .hover(move |s| s.bg(hover).text_color(text))
                            .child("✎")
                            .on_click(cx.listener(move |workspace, _, window, cx| {
                                cx.stop_propagation();
                                workspace.edit_connection(node, window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |workspace, event: &ClickEvent, window, cx| {
                        if event.click_count() >= 2 {
                            let config = workspace.nodes[node].config.clone();
                            workspace.new_query(config, window, cx);
                        } else {
                            workspace.toggle_node(node, cx);
                        }
                    }))
                    .into_any_element()
            }
            Row::Note { text: note, error } => base
                .pl(px(30.))
                .text_color(if error { error_color } else { faint })
                .child(note)
                .into_any_element(),
            Row::Schema { node, schema } => {
                let n = &self.nodes[node];
                let s = &n.schemas[schema];
                let open = n.open_schemas.contains(&s.name);
                let name = s.name.clone();
                base.pl(px(22.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .text_color(text)
                    .child(div().w(px(10.)).text_color(dim).child(if open { "▾" } else { "▸" }))
                    .child(div().flex_1().child(SharedString::from(s.name.clone())))
                    .child(div().text_size(px(11.)).text_color(faint).child(s.tables.len().to_string()))
                    .child({
                        let name = name.clone();
                        div()
                            .id(("schema-view", ix))
                            .px_1()
                            .rounded_sm()
                            .text_color(dim)
                            .hover(move |s| s.bg(hover).text_color(text))
                            .child("⊞")
                            .on_click(cx.listener(move |workspace, _, window, cx| {
                                cx.stop_propagation();
                                workspace.open_schema_view(node, &name, window, cx);
                            }))
                    })
                    .on_click(cx.listener(move |workspace, event: &ClickEvent, window, cx| {
                        if event.click_count() >= 2 {
                            workspace.open_schema_view(node, &name, window, cx);
                            return;
                        }
                        let open = &mut workspace.nodes[node].open_schemas;
                        if !open.remove(&name) {
                            open.insert(name.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Row::Table { node, schema, table } => {
                let n = &self.nodes[node];
                let s = &n.schemas[schema];
                let info = &s.tables[table];
                let table_ref = TableRef { schema: s.name.clone(), name: info.name.clone() };
                let middle = table_ref.clone();
                let is_view = info.kind == TableKind::View;
                base.pl(px(40.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .text_color(text)
                    .child(
                        div()
                            .w(px(12.))
                            .text_size(px(11.))
                            .text_color(if is_view { dim } else { accent })
                            .child(if is_view { "◇" } else { "▦" }),
                    )
                    .child(div().flex_1().overflow_hidden().child(SharedString::from(info.name.clone())))
                    // Double-click opens the table here; Ctrl+click or a
                    // middle click opens it in a window of its own.
                    .on_click(cx.listener(move |workspace, event: &ClickEvent, window, cx| {
                        let config = workspace.nodes[node].config.clone();
                        if event.modifiers().control || event.modifiers().platform {
                            open_table_window(config, table_ref.clone(), cx);
                        } else if event.click_count() >= 2 {
                            // Into the data view of this schema's view when one
                            // is open here, otherwise into a tab of its own.
                            let view = workspace.tabs.iter().position(|(tab, _)| {
                                tab.schema_view(&config, &table_ref.schema, cx).is_some()
                            });
                            match view {
                                Some(ix) => workspace.open_in_schema_view(ix, table_ref.clone(), window, cx),
                                None => workspace.open_table(config, table_ref.clone(), window, cx),
                            }
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |workspace, _, _, cx| {
                            let config = workspace.nodes[node].config.clone();
                            open_table_window(config, middle.clone(), cx);
                        }),
                    )
                    .into_any_element()
            }
        }
    }

    // --- tabs ----------------------------------------------------------------

    pub fn add_tab(&mut self, tab: Entity<QueryTab>, window: &mut Window, cx: &mut Context<Self>) {
        self.add_item(Tab::Query(tab), window, cx);
    }

    pub fn add_item(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        tab.set_compact(self.tiled, cx);
        let subscription = match &tab {
            Tab::Query(entity) => cx.observe(entity, |_, _, cx| cx.notify()),
            Tab::Schema(entity) => cx.observe(entity, |_, _, cx| cx.notify()),
        };
        self.tabs.push((tab, subscription));
        self.activate(self.tabs.len() - 1, window, cx);
    }

    pub fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = ix;
            self.tabs[ix].0.focus(window, cx);
            cx.notify();
        }
    }

    /// Opens (or jumps to) the console + data view of one schema.
    pub fn open_schema_view(&mut self, node_ix: usize, schema: &str, window: &mut Window, cx: &mut Context<Self>) {
        let config = self.nodes[node_ix].config.clone();
        if let Some(ix) = self.tabs.iter().position(|(tab, _)| tab.schema_view(&config, schema, cx).is_some()) {
            self.activate(ix, window, cx);
            return;
        }
        let tables = self.nodes[node_ix]
            .schemas
            .iter()
            .find(|s| s.name == schema)
            .map(|s| s.tables.clone())
            .unwrap_or_default();
        let schema = schema.to_string();
        let view = cx.new(|cx| SchemaView::new(config, schema, tables, cx));
        self.add_item(Tab::Schema(view), window, cx);
    }

    /// Opens a schema view for every schema of the connection (up to
    /// [`MAX_MULTIVIEW`]) and tiles them, so all schemas are visible at once.
    /// When this window already holds other work, the multiview gets a window
    /// of its own (sidebar hidden, so the tiles get the whole width).
    pub fn open_multiview(&mut self, node_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let config = self.nodes[node_ix].config.clone();
        let other_work = self.tabs.iter().any(|(tab, _)| match tab {
            Tab::Schema(view) => view.read(cx).config != config,
            Tab::Query(_) => true,
        });
        if other_work {
            cx.defer(move |cx| {
                open_window(cx, move |workspace, window, cx| {
                    let node = workspace.ensure_node(&config);
                    workspace.sidebar_visible = false;
                    workspace.open_multiview(node, window, cx);
                });
            });
            return;
        }
        let node = &mut self.nodes[node_ix];
        if !matches!(node.state, NodeState::Loaded) {
            node.pending_multiview = true;
            if !node.expanded {
                self.toggle_node(node_ix, cx);
            } else if !matches!(self.nodes[node_ix].state, NodeState::Loading) {
                self.load_schemas(node_ix, cx);
            }
            return;
        }
        let names: Vec<String> = node.schemas.iter().map(|s| s.name.clone()).take(MAX_MULTIVIEW).collect();
        let first = self.tabs.len();
        for name in &names {
            self.open_schema_view(node_ix, name, window, cx);
        }
        self.set_tiled(true, cx);
        // Start on the first schema rather than the last one opened.
        let config = self.nodes[node_ix].config.clone();
        let target = names
            .first()
            .and_then(|name| self.tabs.iter().position(|(tab, _)| tab.schema_view(&config, name, cx).is_some()))
            .unwrap_or(first);
        self.activate(target, window, cx);
    }

    fn open_in_schema_view(&mut self, ix: usize, table: TableRef, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((Tab::Schema(view), _)) = self.tabs.get(ix) {
            let view = view.clone();
            self.active = ix;
            view.update(cx, |view, cx| view.open_table(table, window, cx));
            cx.notify();
        }
    }

    /// Hands a freshly loaded schema tree to the open schema views.
    fn refresh_schema_views(&mut self, config: &ConnectionConfig, cx: &mut Context<Self>) {
        let Some(node) = self.nodes.iter().find(|n| &n.config == config) else { return };
        for (tab, _) in &self.tabs {
            if let Tab::Schema(view) = tab {
                let (same, schema) = {
                    let v = view.read(cx);
                    (&v.config == config, v.schema.clone())
                };
                if let Some(info) = node.schemas.iter().find(|s| same && s.name == schema) {
                    let tables = info.tables.clone();
                    view.update(cx, |view, cx| view.set_tables(tables, cx));
                }
            }
        }
    }

    fn set_tiled(&mut self, tiled: bool, cx: &mut Context<Self>) {
        self.tiled = tiled;
        for (tab, _) in &self.tabs {
            tab.set_compact(tiled, cx);
        }
        cx.notify();
    }

    fn toggle_tiled(&mut self, _: &ToggleTiled, window: &mut Window, cx: &mut Context<Self>) {
        self.set_tiled(!self.tiled, cx);
        if let Some((tab, _)) = self.tabs.get(self.active) {
            tab.focus(window, cx);
        }
    }

    pub fn new_query(&mut self, config: ConnectionConfig, window: &mut Window, cx: &mut Context<Self>) -> Entity<QueryTab> {
        let title = format!("Query {}", self.next_query);
        self.next_query += 1;
        let tab = cx.new(|cx| QueryTab::new(config, title, cx));
        self.add_tab(tab.clone(), window, cx);
        tab
    }

    pub fn open_table(&mut self, config: ConnectionConfig, table: TableRef, window: &mut Window, cx: &mut Context<Self>) {
        let tab = cx.new(|cx| {
            let mut tab = QueryTab::new(config, table.name.clone(), cx);
            tab.open_table(table, cx);
            tab
        });
        self.add_tab(tab, window, cx);
    }

    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        drop(self.tabs.remove(ix));
        if self.active > ix || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            window.focus(&self.focus);
        } else {
            self.activate(self.active, window, cx);
        }
        cx.notify();
    }

    /// The connection new tabs and windows should use: the active tab's, or
    /// the only / first connection in the sidebar.
    fn current_config(&self, cx: &App) -> Option<ConnectionConfig> {
        self.tabs
            .get(self.active)
            .map(|(tab, _)| tab.config(cx))
            .or_else(|| self.nodes.iter().find(|n| n.expanded).map(|n| n.config.clone()))
            .or_else(|| self.nodes.first().map(|n| n.config.clone()))
    }

    fn new_tab(&mut self, _: &NewTab, window: &mut Window, cx: &mut Context<Self>) {
        match self.current_config(cx) {
            Some(config) => {
                self.new_query(config, window, cx);
            }
            None => self.new_connection(&NewConnection, window, cx),
        }
    }

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            window.remove_window();
        } else {
            self.close(self.active, window, cx);
        }
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.activate((self.active + 1) % self.tabs.len(), window, cx);
        }
    }

    fn prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.activate((self.active + self.tabs.len() - 1) % self.tabs.len(), window, cx);
        }
    }

    fn new_window(&mut self, _: &NewWindow, _: &mut Window, cx: &mut Context<Self>) {
        let config = self.current_config(cx);
        cx.defer(move |cx| {
            open_window(cx, move |workspace, window, cx| {
                if let Some(config) = config {
                    let node = workspace.ensure_node(&config);
                    workspace.toggle_node(node, cx);
                    workspace.new_query(config, window, cx);
                }
            });
        });
    }

    /// Detaches the active tab, with its session, results and unsaved edits,
    /// into a new window.
    fn move_tab_to_new_window(&mut self, _: &MoveTabToNewWindow, window: &mut Window, cx: &mut Context<Self>) {
        if self.active >= self.tabs.len() {
            return;
        }
        let (tab, _) = self.tabs.remove(self.active);
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        if self.tabs.is_empty() {
            window.focus(&self.focus);
        } else {
            self.activate(self.active, window, cx);
        }
        cx.notify();
        cx.defer(move |cx| {
            open_window(cx, move |workspace, window, cx| {
                let config = tab.config(cx);
                workspace.ensure_node(&config);
                workspace.add_item(tab, window, cx);
            });
        });
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        cx.notify();
    }

    // --- modals --------------------------------------------------------------

    fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.take().is_some() {
            match self.tabs.get(self.active) {
                Some((tab, _)) => tab.focus(window, cx),
                None => window.focus(&self.focus),
            }
            cx.notify();
        }
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.is_some() {
            self.close_modal(window, cx);
        } else {
            cx.propagate();
        }
    }

    fn new_connection(&mut self, _: &NewConnection, window: &mut Window, cx: &mut Context<Self>) {
        self.show_form(None, window, cx);
    }

    fn edit_connection(&mut self, node: usize, window: &mut Window, cx: &mut Context<Self>) {
        let node = &self.nodes[node];
        let existing = node.saved.map(|ix| (ix, node.config.clone()));
        self.show_form(existing, window, cx);
    }

    fn show_form(&mut self, existing: Option<(usize, ConnectionConfig)>, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| ConnectionForm::new(existing, cx));
        let subscription = cx.subscribe_in(&form, window, |workspace, _, event: &FormEvent, window, cx| {
            match event {
                FormEvent::Cancel => {}
                FormEvent::Delete { original } => {
                    cx.update_global::<Store, _>(|store, _| {
                        if *original < store.connections.len() {
                            store.connections.remove(*original);
                            store.save();
                        }
                    });
                }
                FormEvent::Save { config, original, connect } => {
                    cx.update_global::<Store, _>(|store, _| {
                        match original {
                            Some(ix) if *ix < store.connections.len() => store.connections[*ix] = config.clone(),
                            _ => store.connections.push(config.clone()),
                        }
                        store.save();
                    });
                    workspace.sync_nodes(cx);
                    if *connect {
                        let node = workspace.ensure_node(config);
                        if !workspace.nodes[node].expanded {
                            workspace.toggle_node(node, cx);
                        }
                        workspace.modal = None;
                        workspace.new_query(config.clone(), window, cx);
                        return;
                    }
                }
            }
            workspace.close_modal(window, cx);
        });
        window.focus(&form.focus_handle(cx));
        self.modal = Some(Modal::Form(form, subscription));
        cx.notify();
    }

    fn toggle_switcher(&mut self, _: &ToggleSwitcher, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.modal, Some(Modal::Switcher(..))) {
            self.close_modal(window, cx);
            return;
        }
        let this = cx.entity();
        let here = window.window_handle();
        let mut entries = Vec::new();
        let windows = cx.global::<Windows>().0.clone();
        let mut number = 0;
        for (handle, weak) in windows {
            let Some(workspace) = weak.upgrade() else { continue };
            number += 1;
            // `self` is mid-update and cannot be read through its handle.
            let describe = |tabs: &[(Tab, Subscription)], active: usize, entries: &mut Vec<Entry>| {
                for (ix, (tab, _)) in tabs.iter().enumerate() {
                    entries.push(Entry {
                        target: Target::Tab { window: handle, workspace: weak.clone(), tab: ix },
                        label: tab.title(cx),
                        detail: format!("window {number} · {}", tab.config(cx).display_name()),
                        running: tab.is_running(cx),
                        current: handle == here && ix == active,
                    });
                }
            };
            if workspace == this {
                describe(&self.tabs, self.active, &mut entries);
            } else {
                let other = workspace.read(cx);
                describe(&other.tabs, other.active, &mut entries);
            }
        }
        // Schemas without a view in this window yet: Enter opens one.
        for node in &self.nodes {
            for schema in &node.schemas {
                let open = self.tabs.iter().any(|(tab, _)| tab.schema_view(&node.config, &schema.name, cx).is_some());
                if !open {
                    entries.push(Entry {
                        target: Target::Schema { config: node.config.clone(), schema: schema.name.clone() },
                        label: format!("Schema view: {}", schema.name),
                        detail: node.config.display_name(),
                        running: false,
                        current: false,
                    });
                }
            }
        }
        for node in &self.nodes {
            entries.push(Entry {
                target: Target::Connection(node.config.clone()),
                label: format!("New query on {}", node.config.display_name()),
                detail: node.config.kind.label().to_string(),
                running: false,
                current: false,
            });
        }

        let switcher = cx.new(|cx| Switcher::new(entries, cx));
        let subscription = cx.subscribe_in(&switcher, window, |workspace, _, event: &SwitcherEvent, window, cx| {
            match event {
                SwitcherEvent::Dismiss => {}
                SwitcherEvent::Choose(Target::Schema { config, schema }) => {
                    workspace.modal = None;
                    let node = workspace.ensure_node(config);
                    workspace.open_schema_view(node, &schema.clone(), window, cx);
                    return;
                }
                SwitcherEvent::Choose(Target::Connection(config)) => {
                    workspace.modal = None;
                    workspace.new_query(config.clone(), window, cx);
                    return;
                }
                SwitcherEvent::Choose(Target::Tab { window: target, workspace: weak, tab }) => {
                    if *target == window.window_handle() {
                        workspace.modal = None;
                        workspace.activate(*tab, window, cx);
                        return;
                    }
                    let (target, weak, tab) = (*target, weak.clone(), *tab);
                    cx.defer(move |cx| {
                        let _ = target.update(cx, |_, window, cx| {
                            window.activate_window();
                            if let Some(other) = weak.upgrade() {
                                other.update(cx, |other, cx| other.activate(tab, window, cx));
                            }
                        });
                    });
                }
            }
            workspace.close_modal(window, cx);
        });
        window.focus(&switcher.focus_handle(cx));
        self.modal = Some(Modal::Switcher(switcher, subscription));
        cx.notify();
    }

    fn title(&self, cx: &App) -> String {
        match self.tabs.get(self.active) {
            Some((tab, _)) => {
                format!("{} · {} · TableMaster", tab.title(cx), tab.config(cx).display_name())
            }
            None => "TableMaster".to_string(),
        }
    }
}

impl Workspace {
    /// The multiview: every tab in a grid, the active one outlined.
    fn render_tiles(&self, cx: &mut Context<Self>) -> gpui::Div {
        let t = theme(cx);
        let (border, accent, gutter) = (t.border, t.accent, t.panel);
        let n = self.tabs.len();
        let cols = if n <= 3 { n } else { (n as f32).sqrt().ceil() as usize };
        let rows: Vec<Vec<usize>> = (0..n).collect::<Vec<_>>().chunks(cols.max(1)).map(|c| c.to_vec()).collect();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(3.))
            .p(px(3.))
            .bg(gutter)
            .children(rows.into_iter().map(|row| {
                div().flex().flex_1().min_h_0().gap(px(3.)).children(row.into_iter().map(|ix| {
                    let active = ix == self.active;
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .border_1()
                        .border_color(if active { accent } else { border })
                        // Clicking into a tile makes it the active tab without
                        // moving focus away from what was clicked.
                        // (capture phase: the editor and grid stop the bubble).
                        .capture_any_mouse_down(cx.listener(move |workspace, _, _, cx| {
                            if workspace.active != ix {
                                workspace.active = ix;
                                cx.notify();
                            }
                        }))
                        .child(self.tabs[ix].0.element())
                }))
            }))
    }
}

/// Opens `table` in a brand-new window.
fn open_table_window(config: ConnectionConfig, table: TableRef, cx: &mut App) {
    cx.defer(move |cx| {
        open_window(cx, move |workspace, window, cx| {
            workspace.ensure_node(&config);
            workspace.sidebar_visible = false;
            workspace.open_table(config, table, window, cx);
        });
    });
}

const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+Enter", "run the statement under the cursor (or the selection)"),
    ("Ctrl+Shift+Enter", "run the whole editor"),
    ("Ctrl+P", "switcher: jump to any tab in any window"),
    ("Ctrl+T / Ctrl+W", "new tab / close tab"),
    ("Ctrl+Shift+N", "new window on the same connection"),
    ("Ctrl+Shift+M", "move this tab into its own window"),
    ("⊞ on a schema", "console + data view for that schema; ⊞ on a connection: all schemas"),
    ("Alt+1..9 / Ctrl+Shift+L", "jump to tab 1..9 / tile all tabs side by side"),
    ("F7", "in a schema view: switch between console and data"),
    ("Ctrl+click a table", "open it in a new window"),
    ("Enter or double-click a cell", "edit it; Ctrl+S saves, Delete sets NULL"),
    ("Ctrl+F", "filter the loaded rows; click a header to sort"),
    ("F6 / Ctrl+B", "switch editor and grid / toggle sidebar"),
];

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.title(cx);
        if title != self.last_title {
            window.set_window_title(&title);
            self.last_title = title;
        }

        let t = theme(cx);
        let (bg, panel, border, text, dim, faint, hover, accent, warn, ui_font) =
            (t.bg, t.panel, t.border, t.text, t.text_dim, t.text_faint, t.hover, t.accent, t.warn, t.ui.clone());
        let this = cx.entity();

        let sidebar = self.sidebar_visible.then(|| {
            let rows = self.rows();
            let count = rows.len();
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(260.))
                .h_full()
                .bg(panel)
                .border_r_1()
                .border_color(border)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(34.))
                        .pl_3()
                        .pr_2()
                        .border_b_1()
                        .border_color(border)
                        .child(div().flex_1().text_size(px(11.)).text_color(dim).child("CONNECTIONS"))
                        .child(button("add-connection", "+ New", true, cx, {
                            let this = this.clone();
                            move |_, window, cx| {
                                this.update(cx, |workspace, cx| workspace.new_connection(&NewConnection, window, cx))
                            }
                        })),
                )
                .child(if count == 0 {
                    div()
                        .p_3()
                        .text_color(faint)
                        .child("No connections yet. Add one to get started.")
                        .into_any_element()
                } else {
                    uniform_list(
                        "sidebar",
                        count,
                        cx.processor(move |workspace, range: std::ops::Range<usize>, _, cx| {
                            range
                                .filter_map(|ix| rows.get(ix).cloned().map(|row| workspace.render_row(row, ix, cx)))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .into_any_element()
                })
        });

        let tab_bar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(34.))
            .bg(panel)
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .id("tabs")
                    .flex()
                    .flex_1()
                    .h_full()
                    .overflow_x_scroll()
                    .children(self.tabs.iter().enumerate().map(|(ix, (tab, _))| {
                        let active = ix == self.active;
                        let marker = if tab.is_running(cx) {
                            Some(("●", accent))
                        } else if tab.has_pending_changes(cx) {
                            Some(("●", warn))
                        } else {
                            None
                        };
                        div()
                            .id(("tab", ix))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1p5()
                            .h_full()
                            .pl_3()
                            .pr_1p5()
                            .border_r_1()
                            .border_color(border)
                            .cursor_pointer()
                            .text_color(if active { text } else { dim })
                            .relative()
                            .when(active, |s| {
                                s.bg(bg).child(div().absolute().left_0().right_0().bottom_0().h(px(2.)).bg(accent))
                            })
                            .when(!active, |s| s.hover(move |s| s.bg(hover)))
                            .children(marker.map(|(glyph, color)| div().text_size(px(9.)).text_color(color).child(glyph)))
                            .children((ix < 9).then(|| {
                                div().text_size(px(10.)).text_color(faint).child(format!("{}", ix + 1))
                            }))
                            .child(SharedString::from(tab.title(cx)))
                            .child(
                                div()
                                    .id(("close", ix))
                                    .px_1()
                                    .rounded_sm()
                                    .text_color(faint)
                                    .hover(move |s| s.bg(hover).text_color(text))
                                    .child("×")
                                    .on_click(cx.listener(move |workspace, _, window, cx| {
                                        cx.stop_propagation();
                                        workspace.close(ix, window, cx);
                                    })),
                            )
                            .on_click(cx.listener(move |workspace, _, window, cx| workspace.activate(ix, window, cx)))
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |workspace, _, window, cx| workspace.close(ix, window, cx)),
                            )
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .child(button("tile", if self.tiled { "▣ Single" } else { "⊞ Tile" }, self.tabs.len() > 1 || self.tiled, cx, {
                        let this = this.clone();
                        move |_, window, cx| this.update(cx, |workspace, cx| workspace.toggle_tiled(&ToggleTiled, window, cx))
                    }))
                    .child(button("new-tab", "+", true, cx, {
                        let this = this.clone();
                        move |_, window, cx| this.update(cx, |workspace, cx| workspace.new_tab(&NewTab, window, cx))
                    }))
                    .child(button("detach", "⇱ Detach", !self.tabs.is_empty(), cx, {
                        let this = this.clone();
                        move |_, window, cx| {
                            this.update(cx, |workspace, cx| {
                                workspace.move_tab_to_new_window(&MoveTabToNewWindow, window, cx)
                            })
                        }
                    }))
                    .child(button("new-window", "❐ Window", true, cx, {
                        let this = this.clone();
                        move |_, window, cx| this.update(cx, |workspace, cx| workspace.new_window(&NewWindow, window, cx))
                    }))
                    .child(button("switcher", "⌕ Ctrl+P", true, cx, {
                        let this = this.clone();
                        move |_, window, cx| {
                            this.update(cx, |workspace, cx| workspace.toggle_switcher(&ToggleSwitcher, window, cx))
                        }
                    })),
            );

        let content = match self.tabs.get(self.active) {
            Some(_) if self.tiled => self.render_tiles(cx),
            Some((tab, _)) => div().flex_1().min_h_0().child(tab.element()),
            None => div().flex_1().min_h_0().flex().items_center().justify_center().child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(18.)).pb_2().child("TableMaster"))
                    .child(
                        div()
                            .pb_3()
                            .text_color(dim)
                            .child("Double-click a connection for a query tab, or a table to browse and edit it."),
                    )
                    .children(SHORTCUTS.iter().map(|(keys, what)| {
                        div()
                            .flex()
                            .gap_3()
                            .child(div().w(px(220.)).text_color(text).child(*keys))
                            .child(div().text_color(dim).child(*what))
                    })),
            ),
        };

        let modal = self.modal.as_ref().map(|modal| {
            let child = match modal {
                Modal::Form(form, _) => form.clone().into_any_element(),
                Modal::Switcher(switcher, _) => switcher.clone().into_any_element(),
            };
            div()
                .id("modal")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .pt(px(90.))
                .bg(gpui::rgba(0x00000080))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|workspace, _, window, cx| workspace.close_modal(window, cx)),
                )
                .child(
                    div()
                        // Clicks inside the dialog must not close it.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(child),
                )
        });

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .flex()
            .size_full()
            .bg(bg)
            .text_color(text)
            .text_size(px(13.))
            .font(ui_font)
            .on_action(cx.listener(Self::new_tab))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::prev_tab))
            .on_action(cx.listener(Self::new_window))
            .on_action(cx.listener(Self::move_tab_to_new_window))
            .on_action(cx.listener(Self::toggle_switcher))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::new_connection))
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::toggle_tiled))
            .on_action(cx.listener(|w, _: &ActivateTab1, window, cx| w.activate(0, window, cx)))
            .on_action(cx.listener(|w, _: &ActivateTab2, window, cx| w.activate(1, window, cx)))
            .on_action(cx.listener(|w, _: &ActivateTab3, window, cx| w.activate(2, window, cx)))
            .on_action(cx.listener(|w, _: &ActivateTab4, window, cx| w.activate(3, window, cx)))
            .on_action(cx.listener(|w, _: &ActivateTab5, window, cx| w.activate(4, window, cx)))
            .on_action(cx.listener(|w, _: &ActivateTab6, window, cx| w.activate(5, window, cx)))
            .on_action(cx.listener(|w, _: &ActivateTab7, window, cx| w.activate(6, window, cx)))
            .on_action(cx.listener(|w, _: &ActivateTab8, window, cx| w.activate(7, window, cx)))
            .on_action(cx.listener(|w, _: &ActivateTab9, window, cx| w.activate(8, window, cx)))
            .children(sidebar)
            .child(div().flex().flex_col().flex_1().min_w_0().h_full().child(tab_bar).child(content))
            .children(modal)
    }
}
