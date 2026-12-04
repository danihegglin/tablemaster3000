//! One database session = one worker thread owning one [`Connection`].
//!
//! The UI talks to it with [`Command`]s and receives [`Event`]s on an async
//! channel, so nothing database related ever blocks a frame. Every query tab
//! owns its own session, which is what lets many tabs and windows run queries
//! at the same time.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};

use crate::config::ConnectionConfig;
use crate::driver::{connect, CancelFn, Column, ExecEvent, ExecStats, SchemaInfo, TableRef};
use crate::Chunk;

pub enum Command {
    Execute {
        id: u64,
        sql: String,
        max_rows: u64,
        /// When the query is a plain "open this table", the worker also looks
        /// up the primary key so the grid can be edited.
        source: Option<TableRef>,
    },
    /// Saved edits: run all statements in one transaction.
    Transaction { id: u64, statements: Vec<String> },
    LoadSchemas,
}

pub enum Event {
    Connected { version: String },
    ConnectFailed(String),
    Columns { id: u64, columns: Vec<Column> },
    Rows { id: u64, chunk: Arc<Chunk> },
    Message { id: u64, text: String },
    TableMeta { id: u64, table: TableRef, primary_key: Vec<String> },
    Finished { id: u64, result: Result<ExecStats, String>, elapsed: Duration },
    TransactionDone { id: u64, result: Result<u64, String> },
    Schemas(Result<Vec<SchemaInfo>, String>),
}

pub struct Session {
    commands: mpsc::Sender<Command>,
    cancel: Arc<Mutex<Option<CancelFn>>>,
    abort: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
}

/// Closing a tab while its query is still running cancels that query, so the
/// worker thread and the server-side work do not linger.
impl Drop for Session {
    fn drop(&mut self) {
        if self.busy.load(Ordering::SeqCst) {
            self.cancel();
        }
    }
}

impl Session {
    /// Starts the worker thread; the connection is established in the
    /// background and reported with [`Event::Connected`] / [`Event::ConnectFailed`].
    pub fn spawn(config: ConnectionConfig) -> (Session, UnboundedReceiver<Event>) {
        Self::spawn_scoped(config, None)
    }

    /// Like [`Session::spawn`], but right after connecting the session makes
    /// `schema` its current schema (`search_path` on PostgreSQL, `USE` on
    /// MySQL, `CURRENT_SCHEMA` on Oracle), so unqualified names resolve there.
    /// Failing to switch is reported as [`Event::ConnectFailed`].
    pub fn spawn_scoped(
        config: ConnectionConfig,
        schema: Option<String>,
    ) -> (Session, UnboundedReceiver<Event>) {
        let (event_tx, event_rx) = unbounded();
        let (command_tx, command_rx) = mpsc::channel();
        let cancel = Arc::new(Mutex::new(None));
        let abort = Arc::new(AtomicBool::new(false));
        let busy = Arc::new(AtomicBool::new(false));
        let session = Session {
            commands: command_tx,
            cancel: cancel.clone(),
            abort: abort.clone(),
            busy: busy.clone(),
        };
        std::thread::Builder::new()
            .name(format!("tm-session-{}", config.display_name()))
            .spawn(move || worker(config, schema, command_rx, event_tx, cancel, abort, busy))
            .expect("failed to spawn session thread");
        (session, event_rx)
    }

    pub fn send(&self, command: Command) {
        self.abort.store(false, Ordering::SeqCst);
        let _ = self.commands.send(command);
    }

    /// Cancels the running statement, if any.
    pub fn cancel(&self) {
        self.abort.store(true, Ordering::SeqCst);
        if let Some(cancel) = self.cancel.lock().unwrap().clone() {
            cancel();
        }
    }
}

fn worker(
    config: ConnectionConfig,
    schema: Option<String>,
    commands: mpsc::Receiver<Command>,
    events: UnboundedSender<Event>,
    cancel: Arc<Mutex<Option<CancelFn>>>,
    abort: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
) {
    let mut conn = match connect(&config) {
        Ok(conn) => conn,
        Err(err) => {
            let _ = events.unbounded_send(Event::ConnectFailed(format!("{err:#}")));
            return;
        }
    };
    if let Some(schema) = schema.filter(|s| !s.is_empty()) {
        let statement = crate::Dialect::new(config.kind).use_schema(&schema);
        if let Err(err) = conn.execute(&statement, 0, &mut |_| true) {
            let error = format!("Could not switch to schema {schema}: {err:#}");
            let _ = events.unbounded_send(Event::ConnectFailed(error));
            return;
        }
    }
    *cancel.lock().unwrap() = conn.cancel_fn();
    if events.unbounded_send(Event::Connected { version: conn.server_version() }).is_err() {
        return;
    }

    // The loop ends when the owning tab drops its `Session` (sender side).
    while let Ok(command) = commands.recv() {
        busy.store(true, Ordering::SeqCst);
        let alive = handle(conn.as_mut(), command, &events, &abort);
        busy.store(false, Ordering::SeqCst);
        if !alive {
            return;
        }
    }
}

/// Runs one command; returns `false` once the UI side is gone.
fn handle(
    conn: &mut dyn crate::driver::Connection,
    command: Command,
    events: &UnboundedSender<Event>,
    abort: &AtomicBool,
) -> bool {
    {
        match command {
            Command::Execute { id, sql, max_rows, source } => {
                let started = Instant::now();
                if let Some(table) = source {
                    let primary_key = conn.primary_key(&table).unwrap_or_default();
                    let _ = events.unbounded_send(Event::TableMeta { id, table, primary_key });
                }
                let mut emit = |event: ExecEvent| {
                    let event = match event {
                        ExecEvent::Columns(columns) => Event::Columns { id, columns },
                        ExecEvent::Rows(chunk) => Event::Rows { id, chunk: Arc::new(chunk) },
                        ExecEvent::Message(text) => Event::Message { id, text },
                    };
                    events.unbounded_send(event).is_ok() && !abort.load(Ordering::SeqCst)
                };
                let result = conn.execute(&sql, max_rows, &mut emit).map_err(|e| format!("{e:#}"));
                let finished = Event::Finished { id, result, elapsed: started.elapsed() };
                events.unbounded_send(finished).is_ok()
            }
            Command::Transaction { id, statements } => {
                let result = conn.execute_transaction(&statements).map_err(|e| format!("{e:#}"));
                events.unbounded_send(Event::TransactionDone { id, result }).is_ok()
            }
            Command::LoadSchemas => {
                let result = conn.list_schemas().map_err(|e| format!("{e:#}"));
                events.unbounded_send(Event::Schemas(result)).is_ok()
            }
        }
    }
}
