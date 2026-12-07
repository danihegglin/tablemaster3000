//! Saved connections, persisted as JSON in the user's config directory.
//!
//! Development builds also list the example databases from
//! `example-db/docker-compose.yml`, so `cargo run` has something to connect to
//! without any setup. Those entries are never written to the file unless the
//! user edits them.

use std::path::PathBuf;

use gpui::{App, Global};
use tm_core::{ConnectionConfig, DbKind};

pub struct Store {
    pub connections: Vec<ConnectionConfig>,
    /// Example connections added at startup; skipped by `save` while unchanged.
    examples: Vec<ConnectionConfig>,
    path: Option<PathBuf>,
}

impl Global for Store {}

fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("tablemaster").join("connections.json"))
}

/// Whether to list the example databases: on in debug builds, off in release
/// builds, and `TM_EXAMPLE_DB=0` / `TM_EXAMPLE_DB=1` overrides either.
fn examples_enabled() -> bool {
    match std::env::var("TM_EXAMPLE_DB") {
        Ok(value) => !matches!(value.trim(), "" | "0" | "false" | "off" | "no"),
        Err(_) => cfg!(debug_assertions),
    }
}

/// The connections served by `example-db/docker-compose.yml`.
pub fn example_connections() -> Vec<ConnectionConfig> {
    let example = |name: &str, kind: DbKind, port: u16, database: &str| ConnectionConfig {
        name: name.into(),
        host: "127.0.0.1".into(),
        port,
        user: "tm".into(),
        password: "tm".into(),
        database: database.into(),
        ..ConnectionConfig::new(kind)
    };
    [
        example("Example PG", DbKind::Postgres, 15432, "tmexample"),
        example("Example MariaDB", DbKind::MySql, 13306, "shop"),
    ]
    .into_iter()
    .filter(|config| config.kind.available())
    .collect()
}

/// Puts the examples first, except those whose name a saved connection
/// already uses (an example the user edited and saved, for instance).
fn with_examples(saved: Vec<ConnectionConfig>, examples: &[ConnectionConfig]) -> Vec<ConnectionConfig> {
    let mut connections: Vec<ConnectionConfig> = examples
        .iter()
        .filter(|example| !saved.iter().any(|c| c.name == example.name))
        .cloned()
        .collect();
    connections.extend(saved);
    connections
}

impl Store {
    pub fn load() -> Self {
        let path = config_path();
        let saved: Vec<ConnectionConfig> = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let examples = if examples_enabled() { example_connections() } else { Vec::new() };
        let connections = with_examples(saved, &examples);
        Self { connections, examples, path }
    }

    /// The connections that belong in the file: everything except examples
    /// the user has not changed.
    fn persisted(&self) -> Vec<&ConnectionConfig> {
        self.connections.iter().filter(|c| !self.examples.contains(c)).collect()
    }

    /// Writes the list back. Passwords are stored as entered, so the file is
    /// created readable by the owner only.
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(json) = serde_json::to_vec_pretty(&self.persisted()) else { return };
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path);
            if let Ok(mut file) = file {
                let _ = file.write_all(&json);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = std::fs::write(path, json);
        }
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(Store::load());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(connections: Vec<ConnectionConfig>) -> Store {
        let examples = example_connections();
        Store { connections: with_examples(connections, &examples), examples, path: None }
    }

    #[test]
    fn examples_are_listed_but_not_saved() {
        let mut mine = ConnectionConfig::new(DbKind::Postgres);
        mine.name = "mine".into();
        let store = store(vec![mine.clone()]);
        assert_eq!(store.connections.len(), example_connections().len() + 1);
        assert_eq!(store.persisted(), vec![&mine]);
    }

    #[test]
    fn edited_example_is_saved_and_not_duplicated() {
        let mut edited = example_connections().remove(0);
        edited.password = "changed".into();
        let mut store = store(Vec::new());
        store.connections[0] = edited.clone();
        assert_eq!(store.persisted(), vec![&edited]);

        // Next start: the saved copy replaces the built-in one.
        let store = self::store(vec![edited.clone()]);
        assert_eq!(store.connections.iter().filter(|c| c.name == edited.name).count(), 1);
    }
}
