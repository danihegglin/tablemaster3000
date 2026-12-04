//! Core, UI-independent parts of TableMaster: the driver abstraction, the
//! compact result storage and the per-tab database session worker.

pub mod chunk;
pub mod config;
pub mod dialect;
pub mod driver;
pub mod session;
pub mod sql;

#[cfg(feature = "mysql")]
pub mod mysql_driver;
#[cfg(feature = "oracle")]
pub mod oracle_driver;
#[cfg(feature = "postgres")]
pub mod pg_driver;

pub use chunk::{Chunk, ChunkBuilder, CHUNK_ROWS};
pub use config::{ConnectionConfig, DbKind, SslMode};
pub use dialect::Dialect;
pub use driver::{
    connect, CancelFn, Column, Connection, ExecEvent, ExecStats, SchemaInfo, TableInfo, TableKind,
    TableRef,
};
pub use session::{Command, Event, Session};
