//! Integration tests against a live MySQL / MariaDB. Skipped unless
//! `TM_TEST_MYSQL` is set, e.g.
//!   TM_TEST_MYSQL=tm:tm@127.0.0.1:3306/tmdemo cargo test -p tm-core --test mysql
//! The test creates and drops its own table `tm_test_people`.

use tm_core::{connect, ConnectionConfig, DbKind, ExecEvent, TableRef};

fn config() -> Option<ConnectionConfig> {
    let url = std::env::var("TM_TEST_MYSQL").ok()?;
    let (creds, rest) = url.split_once('@')?;
    let (user, password) = creds.split_once(':')?;
    let (hostport, database) = rest.split_once('/')?;
    let (host, port) = hostport.split_once(':')?;
    let mut config = ConnectionConfig::new(DbKind::MySql);
    config.user = user.into();
    config.password = password.into();
    config.host = host.into();
    config.port = port.parse().ok()?;
    config.database = database.into();
    Some(config)
}

fn run(conn: &mut dyn tm_core::Connection, sql: &str, max_rows: u64) -> (Vec<String>, Vec<Vec<Option<String>>>, tm_core::ExecStats) {
    let mut names = Vec::new();
    let mut rows = Vec::new();
    let stats = conn
        .execute(sql, max_rows, &mut |event| {
            match event {
                ExecEvent::Columns(columns) => {
                    names = columns.iter().map(|c| format!("{}:{}", c.name, c.numeric)).collect();
                    rows.clear();
                }
                ExecEvent::Rows(chunk) => {
                    for r in 0..chunk.rows() {
                        rows.push((0..chunk.cols()).map(|c| chunk.get(r, c).map(str::to_owned)).collect());
                    }
                }
                ExecEvent::Message(_) => {}
            }
            true
        })
        .unwrap();
    (names, rows, stats)
}

#[test]
fn mysql_end_to_end() {
    let Some(config) = config() else {
        eprintln!("TM_TEST_MYSQL not set, skipping");
        return;
    };
    let database = config.database.clone();
    let mut conn = connect(&config).unwrap();
    assert!(conn.server_version().starts_with("MySQL"));

    let (_, _, stats) = run(
        conn.as_mut(),
        "DROP TABLE IF EXISTS tm_test_people; \
         CREATE TABLE tm_test_people (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(50) NOT NULL, score DECIMAL(8,2), note TEXT); \
         INSERT INTO tm_test_people (name, score, note) VALUES ('a;b', 1.5, NULL), ('O''Brien', 2.25, 'x'), ('c', NULL, 'y');",
        10,
    );
    assert_eq!(stats.statements, 3);
    assert_eq!(stats.affected, Some(3));

    let (names, rows, stats) = run(conn.as_mut(), "SELECT id, name, score, note FROM tm_test_people ORDER BY id", 100);
    assert_eq!(names, ["id:true", "name:false", "score:true", "note:false"]);
    assert_eq!(rows.len(), 3);
    assert!(!stats.truncated);
    assert_eq!(rows[0], vec![Some("1".into()), Some("a;b".into()), Some("1.50".into()), None]);
    assert_eq!(rows[1][1].as_deref(), Some("O'Brien"));

    // Row limit stops early and leaves the connection usable.
    let (_, rows, stats) = run(conn.as_mut(), "SELECT * FROM tm_test_people ORDER BY id", 2);
    assert_eq!(rows.len(), 2);
    assert!(stats.truncated);
    let (_, rows, _) = run(conn.as_mut(), "SELECT COUNT(*) FROM tm_test_people", 10);
    assert_eq!(rows[0][0].as_deref(), Some("3"));

    let err = conn.execute("SELECT * FROM tm_nope", 10, &mut |_| true).unwrap_err().to_string();
    assert!(err.contains("tm_nope"), "{err}");

    // Metadata.
    let schemas = conn.list_schemas().unwrap();
    let schema = schemas.iter().find(|s| s.name == database).expect("current database listed");
    assert!(schema.tables.iter().any(|t| t.name == "tm_test_people"));
    let table = TableRef { schema: database.clone(), name: "tm_test_people".into() };
    assert_eq!(conn.primary_key(&table).unwrap(), ["id"]);

    // Saved edits are atomic.
    let dialect = tm_core::Dialect::new(DbKind::MySql);
    let target = dialect.qualified(&table);
    let failed = conn.execute_transaction(&[
        format!("UPDATE {target} SET name = {} WHERE id = 1", dialect.quote_literal("back\\slash 'q'")),
        format!("UPDATE {target} SET id = 2 WHERE id = 3"),
    ]);
    assert!(failed.is_err());
    let (_, rows, _) = run(conn.as_mut(), "SELECT name FROM tm_test_people WHERE id = 1", 10);
    assert_eq!(rows[0][0].as_deref(), Some("a;b"), "rolled back");

    let changed = conn
        .execute_transaction(&[
            format!("UPDATE {target} SET name = {} WHERE id = 1", dialect.quote_literal("back\\slash 'q'")),
            format!("DELETE FROM {target} WHERE id = 3"),
            format!("INSERT INTO {target} (name) VALUES ('new')"),
        ])
        .unwrap();
    assert_eq!(changed, 3);
    let (_, rows, _) = run(conn.as_mut(), "SELECT name FROM tm_test_people ORDER BY id", 10);
    let names: Vec<_> = rows.iter().map(|r| r[0].clone().unwrap()).collect();
    assert_eq!(names, ["back\\slash 'q'", "O'Brien", "new"]);

    run(conn.as_mut(), "DROP TABLE tm_test_people", 10);
}
