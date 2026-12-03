//! Saved connections, persisted as JSON in the user's config directory.

use std::path::PathBuf;

use gpui::{App, Global};
use tm_core::ConnectionConfig;

pub struct Store {
    pub connections: Vec<ConnectionConfig>,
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

impl Store {
    pub fn load() -> Self {
        let path = config_path();
        let connections = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { connections, path }
    }

    /// Writes the list back. Passwords are stored as entered, so the file is
    /// created readable by the owner only.
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(json) = serde_json::to_vec_pretty(&self.connections) else { return };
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
