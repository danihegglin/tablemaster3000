//! PostgreSQL driver.
//!
//! Row queries are run through a server-side cursor and fetched in growing
//! batches. That gives three things the grid needs: the first rows show up
//! after one small round trip no matter how big the result is, memory use is
//! bounded by the row limit instead of the table size, and stopping early is
//! a cheap `CLOSE` rather than a cancelled query. Values arrive in text
//! format (simple query protocol), so every type the server can print works.

use std::sync::Arc;

use anyhow::{anyhow, Context as _, Result};
use tokio::runtime::{Builder, Runtime};
use tokio_postgres::error::SqlState;
use tokio_postgres::{CancelToken, Client, NoTls, SimpleQueryMessage};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::chunk::ChunkBuilder;
use crate::config::{ConnectionConfig, DbKind, SslMode};
use crate::driver::{
    collect_rows, group_schemas, CancelFn, Column, Connection, Emit, ExecEvent, ExecStats,
    SchemaInfo, TableRef,
};
use crate::sql::{first_keyword, is_row_query, split_statements};

const CURSOR: &str = "_tablemaster_cur";
const FIRST_FETCH: u64 = 256;
const MAX_FETCH: u64 = 8192;

pub struct PgConnection {
    runtime: Runtime,
    client: Client,
    tls: Option<MakeRustlsConnect>,
    version: String,
    /// The user opened a transaction themselves (`BEGIN`); we must not wrap
    /// cursors in our own transaction or commit on their behalf.
    in_user_transaction: bool,
}

impl PgConnection {
    pub fn connect(config: &ConnectionConfig) -> Result<Self> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let mut pg = tokio_postgres::Config::new();
        pg.host(&config.host)
            .port(config.port)
            .user(&config.user)
            .application_name("TableMaster")
            .connect_timeout(std::time::Duration::from_secs(15));
        if !config.password.is_empty() {
            pg.password(&config.password);
        }
        if !config.database.is_empty() {
            pg.dbname(&config.database);
        }

        let (client, tls) = match config.ssl {
            SslMode::Disable => {
                pg.ssl_mode(tokio_postgres::config::SslMode::Disable);
                let (client, connection) =
                    runtime.block_on(pg.connect(NoTls)).map_err(describe)?;
                runtime.spawn(connection);
                (client, None)
            }
            mode => {
                pg.ssl_mode(tokio_postgres::config::SslMode::Require);
                let tls = MakeRustlsConnect::new(tls_config(mode == SslMode::Insecure)?);
                let (client, connection) =
                    runtime.block_on(pg.connect(tls.clone())).map_err(describe)?;
                runtime.spawn(connection);
                (client, Some(tls))
            }
        };

        let mut this = Self { runtime, client, tls, version: String::new(), in_user_transaction: false };
        this.version = collect_rows(&mut this, "SHOW server_version")
            .ok()
            .and_then(|rows| rows.into_iter().next()?.into_iter().next()?)
            .map(|v| format!("PostgreSQL {v}"))
            .unwrap_or_else(|| "PostgreSQL".into());
        Ok(this)
    }

    fn batch(&self, sql: &str) -> Result<()> {
        self.runtime.block_on(self.client.batch_execute(sql)).map_err(describe)
    }

    /// Streams a single row-returning statement through a cursor.
    /// Returns `Ok(None)` when the statement cannot be used with a cursor and
    /// the caller should fall back to the plain path.
    fn execute_with_cursor(
        &mut self,
        statement: &str,
        max_rows: u64,
        emit: Emit,
    ) -> Result<Option<ExecStats>> {
        // Preparing first gives us the column types and reports syntax errors
        // before any transaction is opened.
        let prepared = self.runtime.block_on(self.client.prepare(statement)).map_err(describe)?;
        let columns: Vec<Column> = prepared
            .columns()
            .iter()
            .map(|c| {
                let type_name = c.type_().name().to_string();
                let numeric = matches!(
                    type_name.as_str(),
                    "int2" | "int4" | "int8" | "float4" | "float8" | "numeric" | "oid" | "money"
                );
                Column { name: c.name().to_string(), type_name, numeric }
            })
            .collect();
        drop(prepared);
        if columns.is_empty() {
            return Ok(None);
        }

        let own_transaction = !self.in_user_transaction;
        if own_transaction {
            self.batch("BEGIN")?;
        }
        let declare = format!("DECLARE {CURSOR} NO SCROLL CURSOR FOR {statement}");
        if let Err(err) = self.runtime.block_on(self.client.batch_execute(&declare)) {
            if own_transaction {
                let _ = self.batch("ROLLBACK");
            }
            // e.g. data-modifying CTEs cannot be declared as a cursor.
            if err.code() == Some(&SqlState::FEATURE_NOT_SUPPORTED) && own_transaction {
                return Ok(None);
            }
            return Err(describe(err));
        }

        let ncols = columns.len();
        let mut stats = ExecStats { statements: 1, ..Default::default() };
        let mut keep_going = emit(ExecEvent::Columns(columns));
        let mut builder = ChunkBuilder::new(ncols);
        let mut fetch = FIRST_FETCH;
        let outcome: Result<()> = (|| {
            while keep_going {
                let want = fetch.min(max_rows.saturating_sub(stats.rows).max(1));
                let messages = self
                    .runtime
                    .block_on(self.client.simple_query(&format!("FETCH FORWARD {want} FROM {CURSOR}")))
                    .map_err(describe)?;
                let mut got = 0u64;
                for message in &messages {
                    if let SimpleQueryMessage::Row(row) = message {
                        for i in 0..ncols {
                            builder.push(row.get(i));
                        }
                        got += 1;
                        if builder.is_full() {
                            keep_going &= emit(ExecEvent::Rows(builder.take()));
                        }
                    }
                }
                if !builder.is_empty() {
                    keep_going &= emit(ExecEvent::Rows(builder.take()));
                }
                stats.rows += got;
                if got < want {
                    break;
                }
                if stats.rows >= max_rows {
                    stats.truncated = true;
                    break;
                }
                fetch = (fetch * 4).min(MAX_FETCH);
            }
            Ok(())
        })();

        if !keep_going {
            stats.truncated = true;
        }
        match outcome {
            Ok(()) => {
                let _ = self.batch(&format!("CLOSE {CURSOR}"));
                if own_transaction {
                    self.batch("COMMIT")?;
                }
                Ok(Some(stats))
            }
            Err(err) => {
                if own_transaction {
                    let _ = self.batch("ROLLBACK");
                }
                Err(err)
            }
        }
    }

    /// Sends the text as-is (possibly several statements) and reports every
    /// result set; used for DDL/DML, scripts and anything cursor-unfriendly.
    fn execute_plain(&mut self, sql: &str, max_rows: u64, emit: Emit) -> Result<ExecStats> {
        let messages = self.runtime.block_on(self.client.simple_query(sql));
        // Track explicit transaction control even when a later statement of
        // the script failed.
        for range in split_statements(sql) {
            let statement = &sql[range];
            match first_keyword(statement).as_str() {
                "BEGIN" | "START" => self.in_user_transaction = true,
                "COMMIT" | "END" | "ABORT" => self.in_user_transaction = false,
                "ROLLBACK" => {
                    let upper = statement.to_ascii_uppercase();
                    if !upper.contains(" TO ") {
                        self.in_user_transaction = false;
                    }
                }
                _ => {}
            }
        }
        let messages = messages.map_err(describe)?;

        let mut stats = ExecStats::default();
        let mut builder: Option<ChunkBuilder> = None;
        let mut affected = 0u64;
        let mut saw_command_without_rows = false;
        let mut keep_going = true;
        for message in messages {
            match message {
                SimpleQueryMessage::RowDescription(columns) => {
                    let columns: Vec<Column> = columns
                        .iter()
                        .map(|c| Column { name: c.name().to_string(), type_name: String::new(), numeric: false })
                        .collect();
                    builder = Some(ChunkBuilder::new(columns.len()));
                    stats.rows = 0;
                    stats.truncated = false;
                    keep_going &= emit(ExecEvent::Columns(columns));
                }
                SimpleQueryMessage::Row(row) => {
                    let Some(builder) = builder.as_mut() else { continue };
                    if stats.rows >= max_rows || !keep_going {
                        stats.truncated = true;
                        continue;
                    }
                    for i in 0..row.len() {
                        builder.push(row.get(i));
                    }
                    stats.rows += 1;
                    if builder.is_full() {
                        keep_going &= emit(ExecEvent::Rows(builder.take()));
                    }
                }
                SimpleQueryMessage::CommandComplete(count) => {
                    stats.statements += 1;
                    match builder.as_mut() {
                        Some(b) => {
                            if !b.is_empty() {
                                keep_going &= emit(ExecEvent::Rows(b.take()));
                            }
                        }
                        None => {
                            affected += count;
                            saw_command_without_rows = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if saw_command_without_rows {
            stats.affected = Some(affected);
        }
        Ok(stats)
    }
}

impl Connection for PgConnection {
    fn kind(&self) -> DbKind {
        DbKind::Postgres
    }

    fn server_version(&self) -> String {
        self.version.clone()
    }

    fn cancel_fn(&self) -> Option<CancelFn> {
        let token: CancelToken = self.client.cancel_token();
        let tls = self.tls.clone();
        Some(Arc::new(move || {
            let token = token.clone();
            let tls = tls.clone();
            // Cancellation opens a short-lived side connection; do it off the
            // caller's (UI) thread.
            std::thread::spawn(move || {
                let Ok(runtime) = Builder::new_current_thread().enable_all().build() else { return };
                let _ = match tls {
                    Some(tls) => runtime.block_on(token.cancel_query(tls)),
                    None => runtime.block_on(token.cancel_query(NoTls)),
                };
            });
        }))
    }

    fn execute(&mut self, sql: &str, max_rows: u64, emit: Emit) -> Result<ExecStats> {
        let statements = split_statements(sql);
        if statements.len() == 1 && max_rows > 0 {
            let statement = &sql[statements[0].clone()];
            if is_row_query(statement) {
                if let Some(stats) = self.execute_with_cursor(statement, max_rows, emit)? {
                    return Ok(stats);
                }
            }
        }
        self.execute_plain(sql, max_rows, emit)
    }

    fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>> {
        let rows = collect_rows(
            self,
            "SELECT n.nspname, c.relname, CASE WHEN c.relkind IN ('v','m') THEN 'v' ELSE 't' END \
             FROM pg_catalog.pg_namespace n \
             LEFT JOIN pg_catalog.pg_class c \
               ON c.relnamespace = n.oid AND c.relkind IN ('r','p','v','m','f') \
             WHERE n.nspname NOT IN ('pg_catalog','information_schema') \
               AND n.nspname NOT LIKE 'pg\\_toast%' AND n.nspname NOT LIKE 'pg\\_temp%' \
             ORDER BY (n.nspname = 'public') DESC, n.nspname, c.relname",
        )?;
        Ok(group_schemas(rows))
    }

    fn primary_key(&mut self, table: &TableRef) -> Result<Vec<String>> {
        let lit = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let rows = collect_rows(
            self,
            &format!(
                "SELECT a.attname \
                 FROM pg_catalog.pg_index i \
                 JOIN pg_catalog.pg_class c ON c.oid = i.indrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = ANY(i.indkey) \
                 WHERE i.indisprimary AND n.nspname = {} AND c.relname = {} \
                 ORDER BY array_position(i.indkey::int2[], a.attnum)",
                lit(&table.schema),
                lit(&table.name)
            ),
        )?;
        Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
    }
}

/// Turns a tokio-postgres error into the message a person wants to read.
fn describe(err: tokio_postgres::Error) -> anyhow::Error {
    if let Some(db) = err.as_db_error() {
        let mut text = format!("{}: {}", db.severity(), db.message());
        if let Some(detail) = db.detail() {
            text.push_str(&format!("\nDetail: {detail}"));
        }
        if let Some(hint) = db.hint() {
            text.push_str(&format!("\nHint: {hint}"));
        }
        if let Some(tokio_postgres::error::ErrorPosition::Original(pos)) = db.position() {
            text.push_str(&format!("\nPosition: {pos}"));
        }
        text.push_str(&format!("\nSQLSTATE {}", db.code().code()));
        anyhow!(text)
    } else {
        let mut text = err.to_string();
        let mut source = std::error::Error::source(&err);
        while let Some(inner) = source {
            text.push_str(&format!(": {inner}"));
            source = inner.source();
        }
        anyhow!(text)
    }
}

fn tls_config(insecure: bool) -> Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .context("TLS setup failed")?;
    if insecure {
        Ok(builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(insecure::NoVerify(provider)))
            .with_no_client_auth())
    } else {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Ok(builder.with_root_certificates(roots).with_no_client_auth())
    }
}

mod insecure {
    use std::sync::Arc;

    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, Error, SignatureScheme};

    /// Accepts any server certificate. Only used for `SslMode::Insecure`,
    /// which the user has to pick explicitly.
    #[derive(Debug)]
    pub struct NoVerify(pub Arc<CryptoProvider>);

    impl ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }
}
