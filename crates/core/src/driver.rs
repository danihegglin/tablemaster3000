//! The driver abstraction. A driver is a blocking [`Connection`] that runs on
//! its own worker thread (see [`crate::session`]); it streams result rows to
//! the caller in [`Chunk`]s so the UI can paint while data is still arriving.
//!
//! Adding a database means implementing [`Connection`] and wiring it into
//! [`connect`]; nothing in the UI is database specific beyond [`crate::Dialect`].

use std::sync::Arc;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::chunk::Chunk;
use crate::config::{ConnectionConfig, DbKind};

/// Asks the server to cancel whatever the connection is currently running.
/// Callable from any thread.
pub type CancelFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    pub type_name: String,
    /// Numeric columns are right-aligned in the grid.
    pub numeric: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TableRef {
    pub schema: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableKind {
    Table,
    View,
}

#[derive(Clone, Debug)]
pub struct TableInfo {
    pub name: String,
    pub kind: TableKind,
}

#[derive(Clone, Debug)]
pub struct SchemaInfo {
    pub name: String,
    pub tables: Vec<TableInfo>,
}

pub enum ExecEvent {
    /// A new result set starts; previous rows belong to an earlier statement.
    Columns(Vec<Column>),
    Rows(Chunk),
    /// Informational output (command tags, notices).
    Message(String),
}

#[derive(Clone, Debug, Default)]
pub struct ExecStats {
    /// Rows fetched for the last result set.
    pub rows: u64,
    /// Rows affected by statements that returned no result set.
    pub affected: Option<u64>,
    /// The row limit was hit and the rest of the result was not fetched.
    pub truncated: bool,
    pub statements: usize,
}

/// `emit` returns `false` when the consumer is gone or the run was cancelled;
/// drivers stop fetching as soon as they see that.
pub type Emit<'a> = &'a mut dyn FnMut(ExecEvent) -> bool;

pub trait Connection: Send {
    fn kind(&self) -> DbKind;

    fn server_version(&self) -> String;

    fn cancel_fn(&self) -> Option<CancelFn>;

    /// Runs `sql` (one or more statements) and streams the result.
    /// At most `max_rows` rows are fetched per result set.
    fn execute(&mut self, sql: &str, max_rows: u64, emit: Emit) -> Result<ExecStats>;

    fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>>;

    /// Primary key column names in key order; empty when the table has none.
    fn primary_key(&mut self, table: &TableRef) -> Result<Vec<String>>;

    /// Runs the statements atomically and returns the total affected rows.
    fn execute_transaction(&mut self, statements: &[String]) -> Result<u64> {
        let dialect = crate::Dialect::new(self.kind());
        let mut sink = |_: ExecEvent| true;
        if let Some(begin) = dialect.begin() {
            self.execute(begin, 0, &mut sink)?;
        }
        let mut affected = 0;
        for statement in statements {
            match self.execute(statement, 0, &mut sink) {
                Ok(stats) => affected += stats.affected.unwrap_or(0),
                Err(err) => {
                    let _ = self.execute(dialect.rollback(), 0, &mut sink);
                    return Err(err);
                }
            }
        }
        self.execute(dialect.commit(), 0, &mut sink)?;
        Ok(affected)
    }
}

/// Runs a metadata query and collects all rows in memory.
pub fn collect_rows(conn: &mut dyn Connection, sql: &str) -> Result<Vec<Vec<Option<String>>>> {
    let mut rows = Vec::new();
    conn.execute(sql, u64::MAX, &mut |event| {
        if let ExecEvent::Rows(chunk) = event {
            for r in 0..chunk.rows() {
                rows.push((0..chunk.cols()).map(|c| chunk.get(r, c).map(str::to_owned)).collect());
            }
        }
        true
    })?;
    Ok(rows)
}

/// Groups `(schema, table, kind)` rows (kind starting with 'v'/'V' is a view)
/// into the tree shown in the sidebar. Rows with a NULL table keep empty
/// schemas visible.
pub fn group_schemas(rows: Vec<Vec<Option<String>>>) -> Vec<SchemaInfo> {
    let mut schemas: Vec<SchemaInfo> = Vec::new();
    for row in rows {
        let mut it = row.into_iter();
        let Some(Some(schema)) = it.next() else { continue };
        let table = it.next().flatten();
        let kind = it.next().flatten().unwrap_or_default();
        if schemas.last().map(|s| s.name != schema).unwrap_or(true) {
            schemas.push(SchemaInfo { name: schema, tables: Vec::new() });
        }
        if let Some(name) = table {
            let kind = if kind.to_ascii_lowercase().starts_with('v') {
                TableKind::View
            } else {
                TableKind::Table
            };
            schemas.last_mut().unwrap().tables.push(TableInfo { name, kind });
        }
    }
    schemas
}

pub fn connect(config: &ConnectionConfig) -> Result<Box<dyn Connection>> {
    match config.kind {
        #[cfg(feature = "postgres")]
        DbKind::Postgres => Ok(Box::new(crate::pg_driver::PgConnection::connect(config)?)),
        #[cfg(feature = "mysql")]
        DbKind::MySql => Ok(Box::new(crate::mysql_driver::MySqlConnection::connect(config)?)),
        #[cfg(feature = "oracle")]
        DbKind::Oracle => Ok(Box::new(crate::oracle_driver::OracleConnection::connect(config)?)),
        #[allow(unreachable_patterns)]
        other => bail!(
            "This build of TableMaster does not include the {} driver (rebuild with the `{}` feature).",
            other.label(),
            format!("{other:?}").to_lowercase()
        ),
    }
}
