//! A window: connection sidebar on the left, query tabs on the right.
//!
//! Windows are cheap and independent. Any tab can be moved into a window of
//! its own, a table can be opened straight into a new window, and the
//! switcher jumps between all tabs of all windows.

use std::collections::HashSet;

use futures::StreamExt;
use gpui::{
    actions, div, prelude::*, px, size, uniform_list, AnyWindowHandle, App, Bounds, ClickEvent,
    Context, Entity, FocusHandle, Focusable, Global, KeyBinding, MouseButton, SharedString,
    Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions,
};
use tm_core::{Command, ConnectionConfig, Event, SchemaInfo, Session, TableKind, TableRef};

use crate::form::{ConnectionForm, FormEvent};
use crate::query_tab::QueryTab;
use crate::store::Store;
use crate::switcher::{Entry, Switcher, SwitcherEvent, Target};
use crate::theme::theme;
use crate::ui::button;

actions!(
    workspace,
    [
        NewTab, CloseTab, NextTab, PrevTab, NewWindow, MoveTabToNewWindow, ToggleSwitcher,
        ToggleSidebar, NewConnection, Dismiss, Quit
    ]
);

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
    tabs: Vec<(Entity<QueryTab>, Subscription)>,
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
                        let Some(node) = workspace.nodes.iter_mut().find(|n| n.id == id) else { return };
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
                            }
                            Event::Schemas(Err(error)) => node.state = NodeState::Failed(error),
                            _ => {}
                        }
                        cx.notify();
                    });
                    if alive.is_err() {
                        break;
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
                    .on_click(cx.listener(move |workspace, _, _, cx| {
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
                            workspace.open_table(config, table_ref.clone(), window, cx);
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
        let subscription = cx.observe(&tab, |_, _, cx| cx.notify());
        self.tabs.push((tab, subscription));
        self.activate(self.tabs.len() - 1, window, cx);
    }

    pub fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = ix;
            self.tabs[ix].0.read(cx).focus_editor(window, cx);
            cx.notify();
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
            .map(|(tab, _)| tab.read(cx).config.clone())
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
                let config = tab.read(cx).config.clone();
                workspace.ensure_node(&config);
                workspace.add_tab(tab, window, cx);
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
                Some((tab, _)) => tab.read(cx).focus_editor(window, cx),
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
            let describe = |tabs: &[(Entity<QueryTab>, Subscription)], active: usize, entries: &mut Vec<Entry>| {
                for (ix, (tab, _)) in tabs.iter().enumerate() {
                    let tab = tab.read(cx);
                    entries.push(Entry {
                        target: Target::Tab { window: handle, workspace: weak.clone(), tab: ix },
                        label: tab.title.clone(),
                        detail: format!("window {number} · {}", tab.config.display_name()),
                        running: tab.is_running(),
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
                let tab = tab.read(cx);
                format!("{} · {} · TableMaster", tab.title, tab.config.display_name())
            }
            None => "TableMaster".to_string(),
        }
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
                        let state = tab.read(cx);
                        let active = ix == self.active;
                        let marker = if state.is_running() {
                            Some(("●", accent))
                        } else if state.has_pending_changes(cx) {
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
                            .child(SharedString::from(state.title.clone()))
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
            Some((tab, _)) => div().flex_1().min_h_0().child(tab.clone()),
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
            .children(sidebar)
            .child(div().flex().flex_col().flex_1().min_w_0().h_full().child(tab_bar).child(content))
            .children(modal)
    }
}
