//! Integration tests against a live PostgreSQL loaded with `scripts/demo-db.sql`.
//! They are skipped unless `TM_TEST_PG` is set, e.g.
//!   TM_TEST_PG=tm:tm@localhost:5432/tmdemo cargo test -p tm-core

use tm_core::{connect, Column, ConnectionConfig, DbKind, ExecEvent, TableRef};

fn config() -> Option<ConnectionConfig> {
    let url = std::env::var("TM_TEST_PG").ok()?;
    let (creds, rest) = url.split_once('@')?;
    let (user, password) = creds.split_once(':')?;
    let (hostport, database) = rest.split_once('/')?;
    let (host, port) = hostport.split_once(':')?;
    let mut config = ConnectionConfig::new(DbKind::Postgres);
    config.user = user.into();
    config.password = password.into();
    config.host = host.into();
    config.port = port.parse().ok()?;
    config.database = database.into();
    Some(config)
}

struct Collected {
    columns: Vec<Column>,
    rows: Vec<Vec<Option<String>>>,
}

fn run(conn: &mut dyn tm_core::Connection, sql: &str, max_rows: u64) -> (Collected, tm_core::ExecStats) {
    let mut out = Collected { columns: vec![], rows: vec![] };
    let stats = conn
        .execute(sql, max_rows, &mut |event| {
            match event {
                ExecEvent::Columns(c) => {
                    out.columns = c;
                    out.rows.clear();
                }
                ExecEvent::Rows(chunk) => {
                    for r in 0..chunk.rows() {
                        out.rows.push((0..chunk.cols()).map(|c| chunk.get(r, c).map(str::to_owned)).collect());
                    }
                }
                ExecEvent::Message(_) => {}
            }
            true
        })
        .unwrap();
    (out, stats)
}

#[test]
fn postgres_end_to_end() {
    let Some(config) = config() else {
        eprintln!("TM_TEST_PG not set, skipping");
        return;
    };
    let mut conn = connect(&config).unwrap();
    assert!(conn.server_version().starts_with("PostgreSQL"));

    // Cursor path: types, NULLs, row limit.
    let (out, stats) = run(conn.as_mut(), "select id, name, notes from shop.customers order by id", 1000);
    assert_eq!(out.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "name", "notes"]);
    assert!(out.columns[0].numeric && !out.columns[1].numeric);
    assert_eq!(out.rows.len(), 1000);
    assert!(stats.truncated);
    assert_eq!(out.rows[0][0].as_deref(), Some("1"));
    assert_eq!(out.rows[4][2], None, "every fifth note is NULL");

    // Whole result when under the limit.
    let (out, stats) = run(conn.as_mut(), "select * from shop.customers;", 1_000_000);
    assert_eq!(out.rows.len(), 5000);
    assert!(!stats.truncated);

    // Multi-statement script: last result set wins, DML counts are summed.
    let (out, stats) = run(
        conn.as_mut(),
        "create temp table t(a int); insert into t values (1),(2),(3); select count(*) from t;",
        100,
    );
    assert_eq!(out.rows, vec![vec![Some("3".to_string())]]);
    assert_eq!(stats.affected, Some(3));

    // Errors are readable and leave the connection usable.
    let err = conn.execute("select * from nope", 10, &mut |_| true).unwrap_err().to_string();
    assert!(err.contains("relation \"nope\" does not exist"), "{err}");
    let (out, _) = run(conn.as_mut(), "select 1", 10);
    assert_eq!(out.rows.len(), 1);

    // Data-modifying CTE falls back from the cursor path.
    let (out, _) = run(conn.as_mut(), "with x as (insert into t values (9) returning a) select a from x", 10);
    assert_eq!(out.rows, vec![vec![Some("9".to_string())]]);

    // A transaction the user opened stays open across a cursor query.
    run(conn.as_mut(), "begin", 10);
    run(conn.as_mut(), "insert into t values (100)", 10);
    let (out, _) = run(conn.as_mut(), "select count(*) from t", 10);
    assert_eq!(out.rows[0][0].as_deref(), Some("5"));
    run(conn.as_mut(), "rollback", 10);
    let (out, _) = run(conn.as_mut(), "select count(*) from t", 10);
    assert_eq!(out.rows[0][0].as_deref(), Some("4"));

    // Metadata.
    let schemas = conn.list_schemas().unwrap();
    let shop = schemas.iter().find(|s| s.name == "shop").expect("shop schema");
    assert!(shop.tables.iter().any(|t| t.name == "orders"));
    assert!(shop.tables.iter().any(|t| t.name == "order_totals" && t.kind == tm_core::TableKind::View));
    let table = |name: &str| TableRef { schema: "shop".into(), name: name.into() };
    assert_eq!(conn.primary_key(&table("orders")).unwrap(), ["id"]);
    assert!(conn.primary_key(&table("audit_log")).unwrap().is_empty());

    // Saved edits are atomic: the failing statement rolls the first one back.
    let before = run(conn.as_mut(), "select name from shop.customers where id = 1", 10).0.rows;
    let result = conn.execute_transaction(&[
        "update shop.customers set name = 'changed' where id = 1".to_string(),
        "update shop.customers set id = 2 where id = 3".to_string(),
    ]);
    assert!(result.is_err());
    let after = run(conn.as_mut(), "select name from shop.customers where id = 1", 10).0.rows;
    assert_eq!(before, after);
    assert_eq!(
        conn.execute_transaction(&["update shop.customers set vip = vip where id <= 2".to_string()]).unwrap(),
        2
    );
}

/// Runs one statement on a session and returns the first column of every row.
fn session_query(session: &tm_core::Session, events: &mut futures::channel::mpsc::UnboundedReceiver<tm_core::Event>, sql: &str) -> Result<Vec<Option<String>>, String> {
    use futures::StreamExt;
    session.send(tm_core::Command::Execute { id: 1, sql: sql.into(), max_rows: 1000, source: None });
    let mut values = Vec::new();
    futures::executor::block_on(async {
        while let Some(event) = events.next().await {
            match event {
                tm_core::Event::ConnectFailed(error) => return Err(error),
                tm_core::Event::Rows { chunk, .. } => values.extend((0..chunk.rows()).map(|r| chunk.get(r, 0).map(str::to_owned))),
                tm_core::Event::Finished { result, .. } => return result.map(|_| values),
                _ => {}
            }
        }
        Err("session ended".into())
    })
}

#[test]
fn postgres_schema_scoped_session() {
    let Some(config) = config() else {
        eprintln!("TM_TEST_PG not set, skipping");
        return;
    };
    let (session, mut events) = tm_core::Session::spawn_scoped(config.clone(), Some("shop".into()));
    assert_eq!(session_query(&session, &mut events, "select current_schema()").unwrap(), [Some("shop".to_string())]);
    // Unqualified names resolve in the scoped schema.
    let count = session_query(&session, &mut events, "select count(*) from customers").unwrap();
    assert!(count[0].as_deref().unwrap().parse::<u64>().unwrap() > 0);
    // The scope survives the cursor path's own transactions.
    assert_eq!(session_query(&session, &mut events, "select current_schema()").unwrap(), [Some("shop".to_string())]);

    let (session, mut events) = tm_core::Session::spawn_scoped(config, Some("public".into()));
    assert_eq!(session_query(&session, &mut events, "show search_path").unwrap(), [Some("public".to_string())]);
}
