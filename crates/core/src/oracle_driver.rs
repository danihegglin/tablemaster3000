//! Oracle driver (cargo feature `oracle`), built on the `oracle` crate
//! (ODPI-C). ODPI-C loads Oracle Instant Client dynamically at runtime, so
//! the binary still starts on machines without it; connecting then fails
//! with a clear "cannot locate Oracle Client library" error.

use std::sync::Arc;

use anyhow::{anyhow, Result};

use crate::chunk::ChunkBuilder;
use crate::config::{ConnectionConfig, DbKind};
use crate::driver::{
    collect_rows, group_schemas, CancelFn, Column, Connection, Emit, ExecEvent, ExecStats,
    SchemaInfo, TableRef,
};
use crate::sql::split_statements;

pub struct OracleConnection {
    conn: Arc<oracle::Connection>,
    version: String,
}

impl OracleConnection {
    pub fn connect(config: &ConnectionConfig) -> Result<Self> {
        let connect_string = format!("//{}:{}/{}", config.host, config.port, config.database);
        let mut conn = oracle::Connection::connect(&config.user, &config.password, connect_string)
            .map_err(|e| anyhow!("{e}"))?;
        // Match the other drivers: every statement commits unless the user
        // manages transactions explicitly.
        conn.set_autocommit(true);
        let version = conn
            .server_version()
            .map(|(version, _banner)| format!("Oracle {version}"))
            .unwrap_or_else(|_| "Oracle".into());
        Ok(Self { conn: Arc::new(conn), version })
    }
}

/// `BEGIN ... END;`, `DECLARE ...` and `CREATE [OR REPLACE] <stored code>`.
fn is_plsql_block(sql: &str) -> bool {
    let upper = sql.trim_start().to_ascii_uppercase();
    let mut words = upper.split_whitespace();
    match words.next() {
        Some("BEGIN") | Some("DECLARE") => true,
        Some("CREATE") => words
            .filter(|w| !matches!(*w, "OR" | "REPLACE" | "EDITIONABLE" | "NONEDITIONABLE"))
            .next()
            .is_some_and(|w| matches!(w, "FUNCTION" | "PROCEDURE" | "PACKAGE" | "TRIGGER" | "TYPE")),
        _ => false,
    }
}

impl Connection for OracleConnection {
    fn kind(&self) -> DbKind {
        DbKind::Oracle
    }

    fn server_version(&self) -> String {
        self.version.clone()
    }

    fn cancel_fn(&self) -> Option<CancelFn> {
        let conn = self.conn.clone();
        Some(Arc::new(move || {
            let _ = conn.break_execution();
        }))
    }

    fn execute(&mut self, sql: &str, max_rows: u64, emit: Emit) -> Result<ExecStats> {
        let mut stats = ExecStats::default();
        let mut affected = 0u64;
        let mut saw_command_without_rows = false;
        let mut keep_going = true;

        // A PL/SQL block contains semicolons of its own and is sent whole.
        let ranges = if is_plsql_block(sql) {
            let trimmed = sql.trim();
            let start = sql.len() - sql.trim_start().len();
            vec![start..start + trimmed.len()]
        } else {
            split_statements(sql)
        };
        for range in ranges {
            let statement = &sql[range];
            let mut prepared = self
                .conn
                .statement(statement)
                .fetch_array_size(1000)
                .build()
                .map_err(|e| anyhow!("{e}"))?;
            stats.statements += 1;
            if !prepared.is_query() {
                prepared.execute(&[]).map_err(|e| anyhow!("{e}"))?;
                affected += prepared.row_count().unwrap_or(0);
                saw_command_without_rows = true;
                continue;
            }

            let rows = prepared.query(&[]).map_err(|e| anyhow!("{e}"))?;
            let columns: Vec<Column> = rows
                .column_info()
                .iter()
                .map(|c| {
                    let type_name = c.oracle_type().to_string().to_ascii_lowercase();
                    let numeric = type_name.starts_with("number")
                        || type_name.starts_with("float")
                        || type_name.starts_with("binary_")
                        || type_name.starts_with("int");
                    Column { name: c.name().to_string(), type_name, numeric }
                })
                .collect();
            let ncols = columns.len();
            keep_going &= emit(ExecEvent::Columns(columns));
            stats.rows = 0;
            stats.truncated = false;
            let mut builder = ChunkBuilder::new(ncols);
            for row in rows {
                let row = row.map_err(|e| anyhow!("{e}"))?;
                for i in 0..ncols {
                    let value: Option<String> = row.get(i).map_err(|e| anyhow!("{e}"))?;
                    builder.push(value.as_deref());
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
                break;
            }
        }
        if saw_command_without_rows {
            stats.affected = Some(affected);
        }
        Ok(stats)
    }

    fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>> {
        // Hide the schemas Oracle itself maintains.
        let rows = collect_rows(
            self,
            "SELECT owner, name, kind FROM ( \
               SELECT t.owner, t.table_name AS name, 't' AS kind FROM all_tables t \
               UNION ALL \
               SELECT v.owner, v.view_name AS name, 'v' AS kind FROM all_views v \
             ) o \
             WHERE o.owner NOT IN (SELECT username FROM all_users WHERE oracle_maintained = 'Y') \
             ORDER BY owner, name",
        )?;
        Ok(group_schemas(rows))
    }

    fn primary_key(&mut self, table: &TableRef) -> Result<Vec<String>> {
        let dialect = crate::Dialect::new(DbKind::Oracle);
        let rows = collect_rows(
            self,
            &format!(
                "SELECT cc.column_name FROM all_constraints c \
                 JOIN all_cons_columns cc \
                   ON cc.owner = c.owner AND cc.constraint_name = c.constraint_name \
                 WHERE c.constraint_type = 'P' AND c.owner = {} AND c.table_name = {} \
                 ORDER BY cc.position",
                dialect.quote_literal(&table.schema),
                dialect.quote_literal(&table.name)
            ),
        )?;
        Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::is_plsql_block;

    #[test]
    fn detects_plsql() {
        assert!(is_plsql_block("  begin null; end;"));
        assert!(is_plsql_block("DECLARE x number; BEGIN x := 1; END;"));
        assert!(is_plsql_block("create or replace procedure p as begin null; end;"));
        assert!(!is_plsql_block("create table t (a number); select 1 from dual"));
        assert!(!is_plsql_block("select 1 from dual"));
    }
}
