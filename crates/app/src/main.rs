//! TableMaster: a fast, multi-window SQL table editor built on GPUI.

mod editor;
mod form;
mod grid;
mod query_tab;
mod schema_view;
mod store;
mod switcher;
mod theme;
mod ui;
mod workspace;

use gpui::{App, Application};
use tm_core::{ConnectionConfig, DbKind, SslMode};

const USAGE: &str = "\
TableMaster, a SQL table editor

Usage: tablemaster [URL]...

Each URL opens a window connected to that database:
  postgres://user:password@host:5432/database
  mysql://user:password@host:3306/database
  oracle://user:password@host:1521/service
Append ?sslmode=require or ?sslmode=no-verify for TLS.

Without arguments the saved connections are shown.";

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() && text.is_char_boundary(i + 1) && text.is_char_boundary(i + 3) {
            if let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `scheme://user:password@host:port/database?sslmode=...`.
fn parse_url(url: &str) -> Result<ConnectionConfig, String> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| format!("not a database URL: {url}"))?;
    let kind = match scheme.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" | "pg" => DbKind::Postgres,
        "mysql" | "mariadb" => DbKind::MySql,
        "oracle" => DbKind::Oracle,
        other => return Err(format!("unsupported database type: {other}")),
    };
    let mut config = ConnectionConfig::new(kind);
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, database) = rest.split_once('/').unwrap_or((rest, ""));
    // The password may contain '@'; the host cannot.
    let (credentials, hostport) = match authority.rsplit_once('@') {
        Some((credentials, hostport)) => (Some(credentials), hostport),
        None => (None, authority),
    };
    if let Some(credentials) = credentials {
        let (user, password) = credentials.split_once(':').unwrap_or((credentials, ""));
        config.user = percent_decode(user);
        config.password = percent_decode(password);
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (host, port.parse().map_err(|_| format!("bad port in {url}"))?)
        }
        _ => (hostport, kind.default_port()),
    };
    if !host.is_empty() {
        config.host = host.to_string();
    }
    config.port = port;
    config.database = percent_decode(database);
    for pair in query.split('&') {
        if let Some(("sslmode" | "ssl", value)) = pair.split_once('=') {
            config.ssl = match value {
                "disable" | "off" | "false" => SslMode::Disable,
                "no-verify" | "insecure" => SslMode::Insecure,
                _ => SslMode::Require,
            };
        }
    }
    Ok(config)
}

fn main() {
    let mut configs = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            "-V" | "--version" => {
                println!("tablemaster {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            url => match parse_url(url) {
                Ok(config) => configs.push(config),
                Err(error) => {
                    eprintln!("tablemaster: {error}\n\n{USAGE}");
                    std::process::exit(2);
                }
            },
        }
    }

    Application::new().run(move |cx: &mut App| {
        theme::init(cx);
        store::init(cx);
        editor::init(cx);
        grid::init(cx);
        query_tab::init(cx);
        schema_view::init(cx);
        workspace::init(cx);

        // Closing the last window ends the app.
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        if configs.is_empty() {
            workspace::open_window(cx, |_, _, _| {});
        } else {
            for config in configs {
                workspace::open_window(cx, move |workspace, window, cx| {
                    let node = workspace.ensure_node(&config);
                    workspace.toggle_node(node, cx);
                    workspace.new_query(config, window, cx);
                });
            }
        }
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        let c = parse_url("postgres://tm:p%40ss@db.internal:6432/shop?sslmode=no-verify").unwrap();
        assert_eq!((c.kind, c.user.as_str(), c.password.as_str()), (DbKind::Postgres, "tm", "p@ss"));
        assert_eq!((c.host.as_str(), c.port, c.database.as_str()), ("db.internal", 6432, "shop"));
        assert_eq!(c.ssl, SslMode::Insecure);

        let c = parse_url("mysql://root@localhost/app").unwrap();
        assert_eq!((c.kind, c.port, c.password.as_str()), (DbKind::MySql, 3306, ""));

        let c = parse_url("oracle://scott:tiger@ora/XEPDB1").unwrap();
        assert_eq!((c.kind, c.port, c.database.as_str()), (DbKind::Oracle, 1521, "XEPDB1"));

        assert!(parse_url("sqlite://x").is_err());
        assert!(parse_url("nonsense").is_err());
    }
}
