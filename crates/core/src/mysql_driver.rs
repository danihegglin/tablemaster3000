//! MySQL / MariaDB driver, built on the blocking `mysql` crate. Results are
//! streamed row by row off the wire (`query_iter`), never buffered whole.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use mysql::consts::ColumnType;
use mysql::prelude::Queryable;
use mysql::{Conn, Opts, OptsBuilder, SslOpts, Value};

use crate::chunk::ChunkBuilder;
use crate::config::{ConnectionConfig, DbKind, SslMode};
use crate::driver::{
    collect_rows, group_schemas, CancelFn, Column, Connection, Emit, ExecEvent, ExecStats,
    SchemaInfo, TableRef,
};
use crate::sql::split_statements;

pub struct MySqlConnection {
    conn: Conn,
    opts: Opts,
    version: String,
}

impl MySqlConnection {
    pub fn connect(config: &ConnectionConfig) -> Result<Self> {
        let ssl = match config.ssl {
            SslMode::Disable => None,
            SslMode::Require => Some(SslOpts::default()),
            SslMode::Insecure => Some(
                SslOpts::default()
                    .with_danger_accept_invalid_certs(true)
                    .with_danger_skip_domain_validation(true),
            ),
        };
        let builder = OptsBuilder::new()
            .ip_or_hostname(Some(config.host.clone()))
            .tcp_port(config.port)
            .user(Some(config.user.clone()))
            .pass(if config.password.is_empty() { None } else { Some(config.password.clone()) })
            .db_name(if config.database.is_empty() { None } else { Some(config.database.clone()) })
            .tcp_connect_timeout(Some(Duration::from_secs(15)))
            .ssl_opts(ssl);
        let opts = Opts::from(builder);
        let conn = Conn::new(opts.clone()).map_err(|e| anyhow!("{e}"))?;
        let (major, minor, patch) = conn.server_version();
        Ok(Self { conn, opts, version: format!("MySQL {major}.{minor}.{patch}") })
    }
}

fn is_numeric(column_type: ColumnType) -> bool {
    use ColumnType::*;
    matches!(
        column_type,
        MYSQL_TYPE_TINY
            | MYSQL_TYPE_SHORT
            | MYSQL_TYPE_LONG
            | MYSQL_TYPE_LONGLONG
            | MYSQL_TYPE_INT24
            | MYSQL_TYPE_FLOAT
            | MYSQL_TYPE_DOUBLE
            | MYSQL_TYPE_DECIMAL
            | MYSQL_TYPE_NEWDECIMAL
            | MYSQL_TYPE_YEAR
    )
}

fn push_value(builder: &mut ChunkBuilder, value: &Value) {
    match value {
        Value::NULL => builder.push(None),
        Value::Bytes(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => builder.push(Some(text)),
            Err(_) => builder.push(Some(&String::from_utf8_lossy(bytes))),
        },
        Value::Int(v) => builder.push(Some(&v.to_string())),
        Value::UInt(v) => builder.push(Some(&v.to_string())),
        Value::Float(v) => builder.push(Some(&v.to_string())),
        Value::Double(v) => builder.push(Some(&v.to_string())),
        // Only the binary protocol produces these, but be complete.
        other => builder.push(Some(other.as_sql(true).trim_matches('\''))),
    }
}

impl Connection for MySqlConnection {
    fn kind(&self) -> DbKind {
        DbKind::MySql
    }

    fn server_version(&self) -> String {
        self.version.clone()
    }

    fn cancel_fn(&self) -> Option<CancelFn> {
        let opts = self.opts.clone();
        let id = self.conn.connection_id();
        Some(Arc::new(move || {
            let opts = opts.clone();
            std::thread::spawn(move || {
                if let Ok(mut side) = Conn::new(opts) {
                    let _ = side.query_drop(format!("KILL QUERY {id}"));
                }
            });
        }))
    }

    fn execute(&mut self, sql: &str, max_rows: u64, emit: Emit) -> Result<ExecStats> {
        let opts = self.opts.clone();
        let connection_id = self.conn.connection_id();
        let mut stats = ExecStats::default();
        let mut affected = 0u64;
        let mut saw_command_without_rows = false;
        let mut keep_going = true;

        for range in split_statements(sql) {
            let statement = &sql[range];
            let mut result = self.conn.query_iter(statement).map_err(|e| anyhow!("{e}"))?;
            stats.statements += 1;
            while let Some(set) = result.iter() {
                let columns = set.columns();
                let columns = columns.as_ref();
                if columns.is_empty() {
                    affected += set.affected_rows();
                    saw_command_without_rows = true;
                    continue;
                }
                let ncols = columns.len();
                let described = columns
                    .iter()
                    .map(|c| Column {
                        name: c.name_str().into_owned(),
                        type_name: format!("{:?}", c.column_type())
                            .trim_start_matches("MYSQL_TYPE_")
                            .to_ascii_lowercase(),
                        numeric: is_numeric(c.column_type()),
                    })
                    .collect();
                keep_going &= emit(ExecEvent::Columns(described));
                stats.rows = 0;
                stats.truncated = false;
                let mut builder = ChunkBuilder::new(ncols);
                for row in set {
                    let row = row.map_err(|e| anyhow!("{e}"))?;
                    for i in 0..ncols {
                        match row.as_ref(i) {
                            Some(value) => push_value(&mut builder, value),
                            None => builder.push(None),
                        }
                    }
                    stats.rows += 1;
                    if builder.is_full() {
                        keep_going &= emit(ExecEvent::Rows(builder.take()));
                    }
                    if stats.rows >= max_rows || !keep_going {
                        stats.truncated = true;
                        break;
                    }
                }
                if !builder.is_empty() {
                    emit(ExecEvent::Rows(builder.take()));
                }
                if stats.truncated {
                    // The rest of the result is still on the wire; ask the
                    // server to stop producing it instead of reading it all.
                    // This is done synchronously: a kill that arrived late
                    // would hit the *next* statement on this connection.
                    if let Ok(mut side) = Conn::new(opts.clone()) {
                        let _ = side.query_drop(format!("KILL QUERY {connection_id}"));
                    }
                    break;
                }
            }
            drop(result);
            if stats.truncated {
                break;
            }
        }
        if saw_command_without_rows {
            stats.affected = Some(affected);
        }
        Ok(stats)
    }

    fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>> {
        let rows = collect_rows(
            self,
            "SELECT s.schema_name, t.table_name, \
                    CASE WHEN t.table_type LIKE '%VIEW%' THEN 'v' ELSE 't' END \
             FROM information_schema.schemata s \
             LEFT JOIN information_schema.tables t ON t.table_schema = s.schema_name \
             WHERE s.schema_name NOT IN ('information_schema','mysql','performance_schema','sys') \
             ORDER BY s.schema_name, t.table_name",
        )?;
        Ok(group_schemas(rows))
    }

    fn primary_key(&mut self, table: &TableRef) -> Result<Vec<String>> {
        let dialect = crate::Dialect::new(DbKind::MySql);
        let rows = collect_rows(
            self,
            &format!(
                "SELECT column_name FROM information_schema.key_column_usage \
                 WHERE constraint_name = 'PRIMARY' AND table_schema = {} AND table_name = {} \
                 ORDER BY ordinal_position",
                dialect.quote_literal(&table.schema),
                dialect.quote_literal(&table.name)
            ),
        )?;
        Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
    }
}
