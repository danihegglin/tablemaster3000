use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DbKind {
    Postgres,
    MySql,
    Oracle,
}

impl DbKind {
    pub const ALL: [DbKind; 3] = [DbKind::Postgres, DbKind::MySql, DbKind::Oracle];

    pub fn label(self) -> &'static str {
        match self {
            DbKind::Postgres => "PostgreSQL",
            DbKind::MySql => "MySQL",
            DbKind::Oracle => "Oracle",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            DbKind::Postgres => 5432,
            DbKind::MySql => 3306,
            DbKind::Oracle => 1521,
        }
    }

    /// Whether this build of TableMaster includes the driver.
    pub fn available(self) -> bool {
        match self {
            DbKind::Postgres => cfg!(feature = "postgres"),
            DbKind::MySql => cfg!(feature = "mysql"),
            DbKind::Oracle => cfg!(feature = "oracle"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SslMode {
    /// Plain TCP.
    #[default]
    Disable,
    /// TLS with certificate verification against the bundled web PKI roots.
    Require,
    /// TLS without certificate verification (self-signed internal servers).
    Insecure,
}

impl SslMode {
    pub const ALL: [SslMode; 3] = [SslMode::Disable, SslMode::Require, SslMode::Insecure];

    pub fn label(self) -> &'static str {
        match self {
            SslMode::Disable => "off",
            SslMode::Require => "verify",
            SslMode::Insecure => "no-verify",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub name: String,
    pub kind: DbKind,
    pub host: String,
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub password: String,
    /// Database name (PostgreSQL / MySQL) or service name (Oracle).
    #[serde(default)]
    pub database: String,
    #[serde(default)]
    pub ssl: SslMode,
}

impl ConnectionConfig {
    pub fn new(kind: DbKind) -> Self {
        Self {
            name: String::new(),
            kind,
            host: "localhost".into(),
            port: kind.default_port(),
            user: String::new(),
            password: String::new(),
            database: String::new(),
            ssl: SslMode::Disable,
        }
    }

    pub fn display_name(&self) -> String {
        if self.name.trim().is_empty() {
            format!("{}@{}/{}", self.user, self.host, self.database)
        } else {
            self.name.clone()
        }
    }
}
