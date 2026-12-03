//! The "new / edit connection" dialog.

use futures::StreamExt;
use gpui::{
    div, prelude::*, px, App, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    Window,
};
use tm_core::{ConnectionConfig, DbKind, Event, Session, SslMode};

use crate::editor::{self, EditorEvent, TextEditor};
use crate::theme::theme;
use crate::ui::{button, input_box, primary_button};

pub enum FormEvent {
    Save { config: ConnectionConfig, original: Option<usize>, connect: bool },
    Delete { original: usize },
    Cancel,
}

enum Test {
    Idle,
    Running,
    Ok(String),
    Failed(String),
}

pub struct ConnectionForm {
    original: Option<usize>,
    kind: DbKind,
    ssl: SslMode,
    name: Entity<TextEditor>,
    host: Entity<TextEditor>,
    port: Entity<TextEditor>,
    user: Entity<TextEditor>,
    password: Entity<TextEditor>,
    database: Entity<TextEditor>,
    test: Test,
    test_generation: u64,
}

impl EventEmitter<FormEvent> for ConnectionForm {}

impl Focusable for ConnectionForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

impl ConnectionForm {
    pub fn new(config: Option<(usize, ConnectionConfig)>, cx: &mut Context<Self>) -> Self {
        let (original, config) = match config {
            Some((ix, config)) => (Some(ix), config),
            None => (None, ConnectionConfig::new(DbKind::Postgres)),
        };
        let field = |placeholder: &str, value: String, masked: bool, cx: &mut Context<Self>| {
            let editor = cx.new(|cx| {
                let mut editor = TextEditor::single_line(placeholder, cx);
                if masked {
                    editor = editor.masked();
                }
                editor.set_text(value, cx);
                editor
            });
            cx.subscribe(&editor, |form, _, event: &EditorEvent, cx| match event {
                EditorEvent::Submit => form.save(true, cx),
                EditorEvent::Cancel => cx.emit(FormEvent::Cancel),
                EditorEvent::Changed => {}
            })
            .detach();
            editor
        };
        Self {
            original,
            kind: config.kind,
            ssl: config.ssl,
            name: field("optional label, e.g. prod-replica", config.name, false, cx),
            host: field("localhost", config.host, false, cx),
            port: field("port", config.port.to_string(), false, cx),
            user: field("user", config.user, false, cx),
            password: field("password", config.password, true, cx),
            database: field("database", config.database, false, cx),
            test: Test::Idle,
            test_generation: 0,
        }
    }

    fn fields(&self) -> [&Entity<TextEditor>; 6] {
        [&self.name, &self.host, &self.port, &self.user, &self.password, &self.database]
    }

    fn config(&self, cx: &App) -> ConnectionConfig {
        let text = |e: &Entity<TextEditor>| e.read(cx).text().trim().to_string();
        ConnectionConfig {
            name: text(&self.name),
            kind: self.kind,
            host: if text(&self.host).is_empty() { "localhost".into() } else { text(&self.host) },
            port: text(&self.port).parse().unwrap_or(self.kind.default_port()),
            user: text(&self.user),
            password: self.password.read(cx).text().to_string(),
            database: text(&self.database),
            ssl: self.ssl,
        }
    }

    fn set_kind(&mut self, kind: DbKind, cx: &mut Context<Self>) {
        // Follow the default port unless the user typed a different one.
        let port = self.port.read(cx).text().trim().to_string();
        if port.is_empty() || port == self.kind.default_port().to_string() {
            self.port.update(cx, |p, cx| p.set_text(kind.default_port().to_string(), cx));
        }
        self.kind = kind;
        cx.notify();
    }

    fn save(&mut self, connect: bool, cx: &mut Context<Self>) {
        cx.emit(FormEvent::Save { config: self.config(cx), original: self.original, connect });
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        self.test = Test::Running;
        self.test_generation += 1;
        let generation = self.test_generation;
        let (session, mut events) = Session::spawn(self.config(cx));
        cx.spawn(async move |this, cx| {
            let result = match events.next().await {
                Some(Event::Connected { version }) => Test::Ok(version),
                Some(Event::ConnectFailed(error)) => Test::Failed(error),
                _ => Test::Failed("The connection attempt ended unexpectedly.".into()),
            };
            drop(session);
            this.update(cx, |form, cx| {
                if form.test_generation == generation {
                    form.test = result;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn focus_next(&mut self, _: &editor::Tab, window: &mut Window, cx: &mut Context<Self>) {
        let fields = self.fields();
        let current = fields.iter().position(|f| f.focus_handle(cx).is_focused(window)).unwrap_or(0);
        let next = fields[(current + 1) % fields.len()].clone();
        window.focus(&next.focus_handle(cx));
        next.update(cx, |field, cx| field.select_all(cx));
    }
}

impl Render for ConnectionForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (elevated, border, text, dim, accent, accent_dim, hover, ok, error, faint) =
            (t.elevated, t.border, t.text, t.text_dim, t.accent, t.accent_dim, t.hover, t.ok, t.error, t.text_faint);
        let this = cx.entity();

        let label = move |s: &'static str| div().w(px(92.)).flex_none().text_color(dim).child(s);
        let row = |name: &'static str, field: &Entity<TextEditor>, cx: &App| {
            div()
                .flex()
                .items_center()
                .child(label(name))
                .child(input_box(cx).flex_1().child(field.clone()))
        };
        let segment = |id: SharedString, text: &'static str, selected: bool, enabled: bool| {
            let base = div()
                .id(id)
                .px_2()
                .h(px(24.))
                .flex()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(if selected { accent } else { border })
                .child(text);
            if !enabled {
                base.text_color(faint)
            } else if selected {
                base.bg(accent_dim)
            } else {
                base.cursor_pointer().hover(move |s| s.bg(hover))
            }
        };

        let kinds = DbKind::ALL.map(|kind| {
            let this = this.clone();
            segment(format!("kind-{kind:?}").into(), kind.label(), self.kind == kind, kind.available())
                .when(kind.available(), |s| {
                    s.on_click(move |_, _, cx| this.update(cx, |form, cx| form.set_kind(kind, cx)))
                })
        });
        let ssl_modes = SslMode::ALL.map(|mode| {
            let this = this.clone();
            segment(format!("ssl-{mode:?}").into(), mode.label(), self.ssl == mode, true).on_click(move |_, _, cx| {
                this.update(cx, |form, cx| {
                    form.ssl = mode;
                    cx.notify();
                })
            })
        });

        let test_line = match &self.test {
            Test::Idle => div(),
            Test::Running => div().text_color(dim).child("Connecting…"),
            Test::Ok(version) => div().text_color(ok).child(format!("Connected: {version}")),
            Test::Failed(message) => div().text_color(error).child(message.clone()),
        };
        let database_label = if self.kind == DbKind::Oracle { "Service" } else { "Database" };
        let oracle_note = (self.kind == DbKind::Oracle).then(|| {
            div().text_color(dim).text_size(px(12.)).child(if DbKind::Oracle.available() {
                "Oracle needs Oracle Instant Client installed on this machine."
            } else {
                "This build does not include the Oracle driver."
            })
        });

        div()
            .id("connection-form")
            .w(px(460.))
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .bg(elevated)
            .border_1()
            .border_color(border)
            .rounded_lg()
            .text_color(text)
            .on_action(cx.listener(Self::focus_next))
            .child(
                div()
                    .text_size(px(15.))
                    .pb_1()
                    .child(if self.original.is_some() { "Edit connection" } else { "New connection" }),
            )
            .child(div().flex().items_center().child(label("Database")).child(div().flex().gap_1().children(kinds)))
            .child(row("Name", &self.name, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(label("Host"))
                    .child(input_box(cx).flex_1().child(self.host.clone()))
                    .child(div().px_2().text_color(dim).child("Port"))
                    .child(input_box(cx).w(px(72.)).child(self.port.clone())),
            )
            .child(row("User", &self.user, cx))
            .child(row("Password", &self.password, cx))
            .child(row(database_label, &self.database, cx))
            .child(div().flex().items_center().child(label("TLS")).child(div().flex().gap_1().children(ssl_modes)))
            .children(oracle_note)
            .child(div().min_h(px(20.)).text_size(px(12.)).child(test_line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .children(self.original.map(|original| {
                        let this = this.clone();
                        button("delete", "Delete", true, cx, move |_, _, cx| {
                            this.update(cx, |_, cx| cx.emit(FormEvent::Delete { original }))
                        })
                    }))
                    .child(button("test", "Test", true, cx, {
                        let this = this.clone();
                        move |_, _, cx| this.update(cx, |form, cx| form.test(cx))
                    }))
                    .child(div().flex_1())
                    .child(button("cancel", "Cancel", true, cx, {
                        let this = this.clone();
                        move |_, _, cx| this.update(cx, |_, cx| cx.emit(FormEvent::Cancel))
                    }))
                    .child(button("save", "Save", true, cx, {
                        let this = this.clone();
                        move |_, _, cx| this.update(cx, |form, cx| form.save(false, cx))
                    }))
                    .child(primary_button("connect", "Save & connect", true, cx, {
                        let this = this.clone();
                        move |_, _, cx| this.update(cx, |form, cx| form.save(true, cx))
                    })),
            )
    }
}
