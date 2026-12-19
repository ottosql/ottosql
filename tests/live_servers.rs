//! Handshakes against real servers. Each test is skipped unless its
//! environment variable names a server, as `user:password@host:port[/database]`:
//!
//! ```sh
//! OTTOSQL_TEST_PG='postgres:secret@localhost:5432' cargo test --test live_servers
//! OTTOSQL_TEST_MYSQL='root:secret@localhost:3306/test' cargo test --test live_servers
//! OTTOSQL_TEST_MARIADB='root:secret@localhost:3307/test' cargo test --test live_servers
//! ```
//!
//! Most only read. Those that write make, change and drop tables of their own,
//! and run only with `OTTOSQL_TEST_WRITE=1`, against test servers: MySQL's named
//! by `OTTOSQL_TEST_MYSQL`, MariaDB's by `OTTOSQL_TEST_MARIADB` (each MySQL test
//! has a `mariadb_` twin), and PostgreSQL's by `OTTOSQL_TEST_PG_WRITE`, never by
//! `OTTOSQL_TEST_PG`, which may be a server with real data on it.

mod common;

use common::config_from_env;
use ottosql::db;
use ottosql::model::Driver;

/// What a MySQL test and its MariaDB twin connect as, by the server's variable.
fn mysql_kind(var: &str) -> Driver {
    if var == "OTTOSQL_TEST_MARIADB" { Driver::Mariadb } else { Driver::Mysql }
}

/// Whether a table is the server's own rather than one the write tests make
/// and drop as they run (theirs start `ottosql_`), which a test reading every
/// table could find half-made.
fn not_a_test_table(info: &db::browse::TableInfo) -> bool {
    !info.table.name.starts_with("ottosql_")
}

async fn handshake(var: &str, driver: Driver, expected_server: &str) {
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let probe = db::test(&config, Some(password.clone())).await.unwrap_or_else(|f| panic!("{f:?}"));
    assert!(probe.server.starts_with(expected_server), "{}", probe.server);
    eprintln!("test: {}", probe.summary());

    let (session, probe) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    eprintln!("open: {}", probe.summary());
    session.close().await;

    let wrong = db::test(&config, Some("definitely-not-the-password".into())).await.unwrap_err();
    assert_eq!(wrong.hint.as_deref(), Some("Check the user name and password."), "{wrong:?}");
}

#[tokio::test]
async fn postgres_handshake() {
    handshake("OTTOSQL_TEST_PG", Driver::Postgres, "PostgreSQL ").await;
}

/// An empty User goes as it is, and the server says what's missing (2026-12-18).
#[tokio::test]
async fn postgres_with_no_user_says_one_is_needed() {
    let Some((mut config, password)) = config_from_env("OTTOSQL_TEST_PG_WRITE", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG_WRITE not set; skipping");
        return;
    };
    config.server.user.clear();
    let refused = db::test(&config, Some(password)).await.unwrap_err();
    eprintln!("{refused:?}");
    assert!(refused.message.contains("no PostgreSQL user name"), "{refused:?}");
}

/// Through a connection pooler, which OttoSQL can't work through yet, Test and
/// Connect both say so plainly, and not as a lost connection to try again
/// (2026-12-19). `OTTOSQL_TEST_PG_POOLERS` names them, space-separated, each
/// as `user:password@host:port/database`: PgBouncer in transaction mode, as it
/// comes (it refuses the read-only setting browsing connects with), and told to
/// drop it (`ignore_startup_parameters = extra_float_digits, options`).
#[tokio::test]
async fn postgres_through_a_pooler_is_refused_plainly() {
    let Ok(specs) = std::env::var("OTTOSQL_TEST_PG_POOLERS") else {
        eprintln!("OTTOSQL_TEST_PG_POOLERS not set; skipping");
        return;
    };
    for spec in specs.split_whitespace() {
        let (config, password) = common::config_from_spec(spec, Driver::Postgres);
        let tested = db::test(&config, Some(password.clone())).await.unwrap_err();
        eprintln!("{}:{}: {tested:?}", config.server.host, config.server.port);
        assert_eq!((tested.message.as_str(), tested.broken), (db::POOLER, false), "{tested:?}");
        let Err(opened) = db::open(&config, Some(password)).await else {
            panic!("{}: opened through a pooler", config.server.port);
        };
        assert_eq!(opened, tested);
    }
}

#[tokio::test]
async fn mysql_handshake() {
    handshake("OTTOSQL_TEST_MYSQL", Driver::Mysql, "M").await;
}

#[tokio::test]
async fn mariadb_handshake() {
    handshake("OTTOSQL_TEST_MARIADB", Driver::Mariadb, "MariaDB ").await;
}

/// The databases a window can be opened on (WS-17): the one connected to among
/// them, none of the server's own, and the connection knows which it's on,
/// PostgreSQL's default being the user's when none is named.
#[tokio::test]
async fn the_server_lists_its_databases() {
    let servers = [
        ("OTTOSQL_TEST_PG_WRITE", Driver::Postgres),
        ("OTTOSQL_TEST_MYSQL", Driver::Mysql),
        ("OTTOSQL_TEST_MARIADB", Driver::Mariadb),
    ];
    for (var, driver) in servers {
        let Some((config, password)) = config_from_env(var, driver) else {
            eprintln!("{var} not set; skipping");
            continue;
        };
        let (session, probe) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
        assert_eq!(probe.database.as_deref(), Some(config.server.database.as_str()), "{var}");
        let list = db::browse::databases(&session).await.unwrap_or_else(|f| panic!("{f:?}"));
        assert!(list.contains(&config.server.database), "{var}: {list:?}");
        for own in ["mysql", "information_schema", "performance_schema", "sys", "template0", "template1"] {
            assert!(!list.iter().any(|d| d == own), "{var}: {own} in {list:?}");
        }
        session.close().await;
    }
    if let Some((mut config, password)) = config_from_env("OTTOSQL_TEST_PG_WRITE", Driver::Postgres) {
        config.server.database.clear();
        let (session, probe) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
        assert_eq!(probe.database.as_deref(), Some(config.server.user.as_str()));
        session.close().await;
    }
}

/// Picking MySQL for a MariaDB server, or MariaDB for a MySQL one, still works:
/// the server's version decides what's sent, and the name it goes by. Reading a
/// table's structure differs between them, so it shows.
#[tokio::test]
async fn the_server_not_the_pick_decides() {
    for (var, picked, server) in
        [("OTTOSQL_TEST_MARIADB", Driver::Mysql, "MariaDB"), ("OTTOSQL_TEST_MYSQL", Driver::Mariadb, "MySQL")]
    {
        let Some((config, password)) = config_from_env(var, picked) else {
            eprintln!("{var} not set; skipping");
            continue;
        };
        let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
        assert_eq!(session.server(), server);
        let tables = db::browse::tables(&session).await.unwrap_or_else(|f| panic!("{f:?}"));
        let customers = tables.iter().find(|t| t.table.name == "customers").expect("the customers fixture");
        db::structure::structure(&session, &customers.table).await.unwrap_or_else(|f| panic!("{f:?}"));
        session.close().await;
    }
}

async fn browse(var: &str, driver: Driver) {
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let tables = db::browse::tables(&session).await.unwrap_or_else(|f| panic!("{f:?}"));
    eprintln!("{} tables: {:?}", tables.len(), tables.iter().map(|t| &t.label).take(12).collect::<Vec<_>>());
    // Every table can be described and paged; only reads.
    for info in tables.iter().filter(|t| not_a_test_table(t)).take(20) {
        let shape = db::browse::shape(&session, &info.table, info.estimated_rows)
            .await
            .unwrap_or_else(|f| panic!("{}: {f:?}", info.label));
        let rows = db::browse::page(&session, &info.table, &shape, 0, 5, None)
            .await
            .unwrap_or_else(|f| panic!("{}: {f:?}", info.label));
        assert_eq!(rows.len() as u64, shape.rows.min(5), "{}", info.label);
        // Each value of the first row can be read whole, as a long one is for
        // the larger editor, in the tables it opens on.
        let editable = !shape.key.is_empty() && shape.read_only.is_none();
        if let Some(key) = rows.first().and_then(|row| shape.row_key(row)).filter(|_| editable) {
            for (col, column) in shape.columns.iter().enumerate() {
                let (length, text) = db::browse::full_value(&session, &info.table, &shape, &key, col, 1000)
                    .await
                    .unwrap_or_else(|f| panic!("{}.{}: {f:?}", info.label, column.name));
                assert_eq!(text.is_none(), rows[0][col].is_none(), "{}.{}", info.label, column.name);
                let chars = text.as_deref().map_or(0, |t| t.chars().count()) as u64;
                assert!(
                    length == chars || (length > 1000 && chars == 1000),
                    "{}.{}",
                    info.label,
                    column.name
                );
            }
        }
        eprintln!(
            "  {}: {} rows, key {:?}, columns {:?}",
            info.label,
            shape.rows,
            shape.key.iter().map(|k| &k.name).collect::<Vec<_>>(),
            shape.columns.iter().map(|c| format!("{} {}", c.name, c.type_name)).collect::<Vec<_>>()
        );
    }
    session.close().await;
}

#[tokio::test]
async fn postgres_browse() {
    browse("OTTOSQL_TEST_PG", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_browse() {
    browse("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_browse() {
    browse("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

/// Builds an UPDATE that sets every column of a real row to its current value,
/// and has PostgreSQL plan it with EXPLAIN, which checks every cast to every
/// column type (arrays, jsonb, enums, timestamps) without running anything.
#[tokio::test]
async fn postgres_update_sql_type_checks_without_writing() {
    use ottosql::db::browse;
    use ottosql::db::write::{self, Assignment, KeyValue};

    let Some((config, password)) = config_from_env("OTTOSQL_TEST_PG", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Postgres(pool) = &session else { panic!("not a PostgreSQL session") };
    let mut checked = 0;
    for info in browse::tables(&session).await.unwrap().into_iter().filter(not_a_test_table) {
        let shape = browse::shape(&session, &info.table, info.estimated_rows).await.unwrap();
        if shape.read_only.is_some() || shape.rows == 0 {
            continue;
        }
        let rows = browse::page(&session, &info.table, &shape, 0, 1, None).await.unwrap();
        let (row, key) = (&rows[0], shape.row_key(&rows[0]).unwrap());
        let set: Vec<Assignment<'_>> = shape
            .columns
            .iter()
            .zip(row.iter())
            .filter(|(_, value)| !value.as_deref().is_some_and(browse::is_cut))
            .map(|(c, value)| Assignment {
                column: &c.name,
                type_name: &c.type_name,
                numeric: c.numeric,
                value: value.as_deref(),
            })
            .collect();
        let key_values: Vec<KeyValue<'_>> = shape
            .key
            .iter()
            .zip(&key)
            .map(|(k, v)| KeyValue {
                column: &k.name,
                type_name: &k.type_name,
                numeric: k.numeric,
                value: v.as_deref().unwrap(),
            })
            .collect();
        let statement = write::update(session.dialect(), &info.table, &set, &key_values);
        let mut explain = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN {}", statement.sql)));
        for param in &statement.params {
            explain = explain.bind(param.clone());
        }
        explain.fetch_all(pool).await.unwrap_or_else(|e| panic!("{}: {e}\n{}", info.label, statement.sql));
        checked += 1;
    }
    eprintln!("planned an UPDATE of every column for {checked} tables");
    session.close().await;
}

/// Builds an INSERT of every column a real row has (but those the database
/// fills) and a DELETE of that row, and has PostgreSQL plan both with EXPLAIN,
/// which checks each cast to each column type without running anything. Each
/// EXPLAIN runs in a read-only transaction that is rolled back.
#[tokio::test]
async fn postgres_insert_and_delete_sql_type_checks_without_writing() {
    use ottosql::db::write::{self, Assignment, KeyValue};
    use ottosql::db::{browse, structure};
    use sqlx::Connection as _;

    let Some((config, password)) = config_from_env("OTTOSQL_TEST_PG", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Postgres(pool) = &session else { panic!("not a PostgreSQL session") };
    let mut checked = 0;
    for info in browse::tables(&session).await.unwrap().into_iter().filter(not_a_test_table) {
        let shape = browse::shape(&session, &info.table, info.estimated_rows).await.unwrap();
        if shape.read_only.is_some() || shape.rows == 0 {
            continue;
        }
        let s = structure::structure(&session, &info.table).await.unwrap();
        let rows = browse::page(&session, &info.table, &shape, 0, 1, None).await.unwrap();
        let (row, key) = (&rows[0], shape.row_key(&rows[0]).unwrap());
        let filled_by_database =
            |name: &str| s.columns.iter().any(|c| c.name == name && c.automatic.is_some());
        let values: Vec<Assignment<'_>> = shape
            .columns
            .iter()
            .zip(row.iter())
            .filter(|(c, value)| {
                !filled_by_database(&c.name) && !value.as_deref().is_some_and(browse::is_cut)
            })
            .map(|(c, value)| Assignment {
                column: &c.name,
                type_name: &c.type_name,
                numeric: c.numeric,
                value: value.as_deref(),
            })
            .collect();
        let key_values: Vec<KeyValue<'_>> = shape
            .key
            .iter()
            .zip(&key)
            .map(|(k, v)| KeyValue {
                column: &k.name,
                type_name: &k.type_name,
                numeric: k.numeric,
                value: v.as_deref().unwrap(),
            })
            .collect();
        for statement in [
            write::insert(session.dialect(), &info.table, &values),
            write::delete(session.dialect(), &info.table, &key_values),
        ] {
            let mut conn = pool.acquire().await.unwrap().detach();
            sqlx::raw_sql("BEGIN READ ONLY").execute(&mut conn).await.unwrap();
            let mut explain = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN {}", statement.sql)));
            for param in &statement.params {
                explain = explain.bind(param.clone());
            }
            let planned = explain.fetch_all(&mut conn).await;
            sqlx::raw_sql("ROLLBACK").execute(&mut conn).await.unwrap();
            let _ = conn.close().await;
            planned.unwrap_or_else(|e| panic!("{}: {e}\n{}", info.label, statement.sql));
            checked += 1;
        }
    }
    eprintln!("planned {checked} INSERTs and DELETEs");
    session.close().await;
}

/// Writes to the server, so it only runs with `OTTOSQL_TEST_WRITE=1`, and only
/// against a throwaway test server. It creates, edits and drops its own table.
async fn commit_round_trip(var: &str, driver: Driver) {
    use ottosql::db::browse;
    use ottosql::db::write;
    use ottosql::workspace::{ChangeSet, NewCell};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let json = if driver == Driver::Postgres { "jsonb" } else { "JSON" };
    let setup = [
        "DROP TABLE IF EXISTS ottosql_scratch".to_owned(),
        format!(
            "CREATE TABLE ottosql_scratch (id INT PRIMARY KEY, name VARCHAR(10) NOT NULL, score DECIMAL(6,2), meta {json})"
        ),
        "INSERT INTO ottosql_scratch VALUES (1, 'one', 1.50, NULL), (2, 'two', 2.50, NULL)".to_owned(),
    ];
    let exec = |sql: String| {
        let session = session.clone();
        async move {
            match &session {
                db::Session::Postgres(pool) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(drop)
                }
                db::Session::Mysql(pool, _) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(drop)
                }
                db::Session::Sqlite(pool) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(drop)
                }
            }
            .unwrap()
        }
    };
    for sql in setup {
        exec(sql).await;
    }
    let info = browse::tables(&session)
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.table.name == "ottosql_scratch")
        .unwrap();
    let shape = browse::shape(&session, &info.table, None).await.unwrap();
    let read = || async { browse::page(&session, &info.table, &shape, 0, 10, None).await.unwrap() };
    let rows = read().await;
    let key = |row: usize| shape.row_key(&rows[row]).unwrap();
    let col = |name: &str| shape.columns.iter().position(|c| c.name == name).unwrap();
    let original = |row: usize, name: &str| rows[row][col(name)].as_deref().map(str::to_owned);

    // Two rows, three columns, including a JSON value.
    let mut changes = ChangeSet::default();
    changes.stage(&info, &shape, key(0), col("name"), original(0, "name"), Some("renamed".into()));
    changes.stage(&info, &shape, key(1), col("score"), original(1, "score"), Some("7.25".into()));
    changes.stage(&info, &shape, key(1), col("meta"), original(1, "meta"), Some("{\"vip\": true}".into()));
    let statements: Vec<_> =
        changes.statements(session.dialect()).into_iter().flat_map(|t| t.statements).collect();
    write::apply(&session, &statements).await.unwrap_or_else(|f| panic!("{f:?}"));
    let after = read().await;
    assert_eq!(after[0][col("name")].as_deref(), Some("renamed"));
    assert_eq!(after[1][col("score")].as_deref(), Some("7.25"));
    assert!(after[1][col("meta")].as_deref().unwrap().contains("vip"));

    // Setting a value a row already has still counts as matching one row.
    write::apply(&session, &statements).await.unwrap_or_else(|f| panic!("no-op update: {f:?}"));

    // A failure part-way through leaves nothing behind: "too long" fails after
    // the first statement has run.
    let mut changes = ChangeSet::default();
    changes.stage(&info, &shape, key(0), col("name"), Some("renamed".into()), Some("again".into()));
    changes.stage(&info, &shape, key(1), col("name"), original(1, "name"), Some("x".repeat(40)));
    let statements: Vec<_> =
        changes.statements(session.dialect()).into_iter().flat_map(|t| t.statements).collect();
    let failure = write::apply(&session, &statements).await.unwrap_err();
    eprintln!("expected failure: {}", failure.message);
    assert_eq!(read().await[0][col("name")].as_deref(), Some("renamed"));

    // A row added and a row deleted, in one commit.
    let mut changes = ChangeSet::default();
    let given = |v: &str| NewCell::Set(Some(v.to_owned()));
    changes.add_row(
        &info,
        &shape,
        vec![given("3"), given("three"), given("3.50"), NewCell::Unset],
        vec![false; 4],
    );
    changes.delete_row(&info, &shape, key(1), Vec::new());
    let statements: Vec<_> =
        changes.statements(session.dialect()).into_iter().flat_map(|t| t.statements).collect();
    write::apply(&session, &statements).await.unwrap_or_else(|f| panic!("{f:?}"));
    let names: Vec<Option<String>> =
        read().await.iter().map(|row| row[col("name")].as_deref().map(str::to_owned)).collect();
    assert_eq!(names, [Some("renamed".to_owned()), Some("three".to_owned())]);

    // A new row's text too long for its column is refused, not cut short.
    let mut changes = ChangeSet::default();
    changes.add_row(
        &info,
        &shape,
        vec![given("4"), given(&"x".repeat(40)), NewCell::Unset, NewCell::Unset],
        vec![false; 4],
    );
    let statements: Vec<_> =
        changes.statements(session.dialect()).into_iter().flat_map(|t| t.statements).collect();
    let failure = write::apply(&session, &statements).await.unwrap_err();
    eprintln!("expected failure: {}", failure.message);
    assert_eq!(read().await.len(), 2);

    // An edit to a row deleted since it was read matches nothing: the commit
    // stops, and the edit that ran before it is rolled back.
    let mut changes = ChangeSet::default();
    changes.stage(&info, &shape, key(0), col("name"), Some("renamed".into()), Some("again".into()));
    changes.stage(&info, &shape, key(1), col("name"), original(1, "name"), Some("gone".into()));
    let statements: Vec<_> =
        changes.statements(session.dialect()).into_iter().flat_map(|t| t.statements).collect();
    let failure = write::apply(&session, &statements).await.unwrap_err();
    assert!(failure.message.ends_with("matched 0 rows, not 1"), "{}", failure.message);
    assert_eq!(read().await[0][col("name")].as_deref(), Some("renamed"));

    exec("DROP TABLE ottosql_scratch".to_owned()).await;
    session.close().await;
    eprintln!(
        "committed, re-committed unchanged values, rolled back a failing batch, added and deleted rows, \
         refused a new row too long and an edit to a deleted row"
    );
}

#[tokio::test]
async fn mysql_commit_round_trip() {
    commit_round_trip("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_commit_round_trip() {
    commit_round_trip("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

#[tokio::test]
async fn postgres_commit_round_trip() {
    commit_round_trip("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

/// Runs `sql` on a fresh console and returns the outcome; read-only callers only.
/// A filter's question is told where the table's keys point, on the servers
/// themselves, and what it writes through them runs as a table tab's filter.
async fn references_on_a_server(var: &str, driver: Driver, schema: &str) {
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let raw = |sql: &'static str| {
        let session = session.clone();
        async move {
            let mut console = session.console().await.unwrap();
            ottosql::db::query::run(&mut console, sql, Some(100))
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
        }
    };
    raw("DROP TABLE IF EXISTS ottosql_fk_branch").await;
    raw("DROP TABLE IF EXISTS ottosql_fk_subject").await;
    raw("CREATE TABLE ottosql_fk_subject (id varchar(32) PRIMARY KEY, name varchar(255) NOT NULL)").await;
    raw("CREATE TABLE ottosql_fk_branch (id varchar(32) PRIMARY KEY, subject_id varchar(32) NOT NULL, \
         reviewer_subject varchar(32), \
         FOREIGN KEY (subject_id) REFERENCES ottosql_fk_subject (id), \
         FOREIGN KEY (reviewer_subject) REFERENCES ottosql_fk_subject (id))")
    .await;
    raw("INSERT INTO ottosql_fk_subject VALUES ('sub_maths', 'Maths'), ('sub_art', 'Art')").await;
    raw("INSERT INTO ottosql_fk_branch VALUES ('a', 'sub_maths', NULL), ('b', 'sub_art', NULL)").await;

    let table = ottosql::db::browse::TableRef {
        schema: Some(schema.to_owned()),
        name: "ottosql_fk_branch".to_owned(),
        is_view: false,
    };
    let reader = session.read_only();
    let text = ottosql::db::check::references_text(&reader, &table, 20_000).await.unwrap();
    // In the server's order: the columns come with whichever key is first.
    assert!(text.contains("subject_id references ottosql_fk_subject (id)\n"), "{text}");
    assert!(text.contains("reviewer_subject references ottosql_fk_subject (id)\n"), "{text}");
    assert_eq!(text.matches("\n  id ").count(), 1, "{text}");
    assert_eq!(text.matches("\n  name ").count(), 1, "the table's columns only once: {text}");
    assert!(!text.contains("sub_maths") && !text.contains("Maths"), "no rows: {text}");

    let cut = ottosql::db::check::references_text(&reader, &table, 10).await.unwrap();
    assert_eq!(cut, "");
    reader.close().await;

    let mut console = session.console().await.unwrap();
    let written = "SELECT id FROM ottosql_fk_branch WHERE subject_id NOT IN \
                   (SELECT id FROM ottosql_fk_subject WHERE lower(name) = lower('maths'))";
    let found = ottosql::db::query::run(&mut console, written, Some(100)).await.unwrap();
    drop(console);
    assert_eq!(found.rows.len(), 1, "{found:?}");

    raw("DROP TABLE ottosql_fk_branch").await;
    raw("DROP TABLE ottosql_fk_subject").await;
    session.close().await;
}

#[tokio::test]
async fn postgres_references_for_a_filter() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    references_on_a_server("OTTOSQL_TEST_PG_WRITE", Driver::Postgres, "public").await;
}

#[tokio::test]
async fn mysql_references_for_a_filter() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    references_on_a_server("OTTOSQL_TEST_MYSQL", Driver::Mysql, "dbsql_test").await;
}

#[tokio::test]
async fn mariadb_references_for_a_filter() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    references_on_a_server("OTTOSQL_TEST_MARIADB", Driver::Mariadb, "dbsql_test").await;
}

/// A diagram's tables come from the server itself: what a table points at,
/// what points at it, a key on two columns and one on itself, each table's
/// columns with their types as lists show them and which are keys.
async fn diagram_on_a_server(var: &str, driver: Driver, schema: &str, int: &str) {
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let raw = |sql: &'static str| {
        let session = session.clone();
        async move {
            let mut console = session.console().await.unwrap();
            ottosql::db::query::run(&mut console, sql, Some(100))
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
        }
    };
    raw("DROP TABLE IF EXISTS ottosql_dg_mark").await;
    raw("DROP TABLE IF EXISTS ottosql_dg_lesson").await;
    raw("DROP TABLE IF EXISTS ottosql_dg_subject").await;
    raw("CREATE TABLE ottosql_dg_subject (id integer PRIMARY KEY, name varchar(40) NOT NULL, parent_id integer, \
         FOREIGN KEY (parent_id) REFERENCES ottosql_dg_subject (id))")
    .await;
    raw("CREATE TABLE ottosql_dg_lesson (id integer NOT NULL, part integer NOT NULL, subject_id integer, \
         title varchar(120), PRIMARY KEY (id, part), \
         FOREIGN KEY (subject_id) REFERENCES ottosql_dg_subject (id))")
    .await;
    raw("CREATE TABLE ottosql_dg_mark (id integer PRIMARY KEY, lesson_id integer, lesson_part integer, \
         FOREIGN KEY (lesson_id, lesson_part) REFERENCES ottosql_dg_lesson (id, part))")
    .await;

    let table = |name: &str| ottosql::db::browse::TableRef {
        schema: Some(schema.to_owned()),
        name: name.to_owned(),
        is_view: false,
    };
    let n = ottosql::db::diagram::neighbourhood(&session, &table("ottosql_dg_lesson"), "ottosql_dg_lesson")
        .await
        .unwrap_or_else(|f| panic!("{f:?}"));
    let labels: Vec<&str> = n.cards.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["ottosql_dg_lesson", "ottosql_dg_subject", "ottosql_dg_mark"]);
    let lesson: Vec<(&str, &str, bool, bool)> = n.cards[0]
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.type_name.as_str(), c.key, c.foreign))
        .collect();
    assert_eq!(
        lesson,
        [
            ("id", int, true, false),
            ("part", int, true, false),
            ("subject_id", int, false, true),
            ("title", "varchar(120)", false, false)
        ]
    );
    // The mark's key on two columns is one link of two pairs, pointing here.
    let mark = n.links.iter().find(|l| l.from == 2).unwrap();
    assert_eq!(
        (mark.columns.clone(), mark.to, mark.to_columns.clone()),
        (vec!["lesson_id".to_owned(), "lesson_part".to_owned()], 0, vec!["id".to_owned(), "part".to_owned()])
    );
    assert!(n.cards[2].columns.iter().filter(|c| c.foreign).count() == 2);

    let subject =
        ottosql::db::diagram::neighbourhood(&session, &table("ottosql_dg_subject"), "ottosql_dg_subject")
            .await
            .unwrap_or_else(|f| panic!("{f:?}"));
    // Its key on itself points home, once; the lesson points at it.
    assert_eq!(subject.links.iter().filter(|l| l.from == 0 && l.to == 0).count(), 1);
    assert_eq!(subject.cards.len(), 2);

    raw("DROP TABLE ottosql_dg_mark").await;
    raw("DROP TABLE ottosql_dg_lesson").await;
    raw("DROP TABLE ottosql_dg_subject").await;
    session.close().await;
}

#[tokio::test]
async fn postgres_diagram() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    diagram_on_a_server("OTTOSQL_TEST_PG_WRITE", Driver::Postgres, "public", "int4").await;
}

#[tokio::test]
async fn mysql_diagram() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    diagram_on_a_server("OTTOSQL_TEST_MYSQL", Driver::Mysql, "dbsql_test", "int").await;
}

#[tokio::test]
async fn mariadb_diagram() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    diagram_on_a_server("OTTOSQL_TEST_MARIADB", Driver::Mariadb, "dbsql_test", "int(11)").await;
}

/// Every table of a real database has a diagram: only catalogs are read.
#[tokio::test]
async fn postgres_diagram_of_every_table_reads_only() {
    let Some((config, password)) = config_from_env("OTTOSQL_TEST_PG", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let tables = db::browse::tables(&session).await.unwrap();
    let mut linked = 0;
    for info in tables.iter().filter(|t| !t.table.is_view && not_a_test_table(t)) {
        let n = db::diagram::neighbourhood(&session, &info.table, &info.label)
            .await
            .unwrap_or_else(|f| panic!("{}: {f:?}", info.label));
        assert!(n.cards.iter().all(|c| !c.columns.is_empty()), "{}: a card with no columns", info.label);
        assert!(n.links.iter().all(|l| l.columns.len() == l.to_columns.len() && l.to < n.cards.len()));
        linked += usize::from(n.cards.len() > 1);
    }
    eprintln!("diagrams of {} tables, {linked} linked to others", tables.len());
    session.close().await;
}

/// The values in a filter the AI wrote are looked up on the servers themselves:
/// each compares as the filter does, and one that takes too long says nothing.
async fn values_on_a_server(var: &str, driver: Driver, schema: &str, slow: &'static str) {
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let raw = |sql: &'static str| {
        let session = session.clone();
        async move {
            let mut console = session.console().await.unwrap();
            ottosql::db::query::run(&mut console, sql, Some(100))
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
        }
    };
    raw("DROP VIEW IF EXISTS ottosql_val_slow").await;
    raw("DROP TABLE IF EXISTS ottosql_val_branch").await;
    raw("DROP TABLE IF EXISTS ottosql_val_subject").await;
    raw("CREATE TABLE ottosql_val_subject (id varchar(32) PRIMARY KEY, name varchar(255) NOT NULL)").await;
    raw("CREATE TABLE ottosql_val_branch (id varchar(32) PRIMARY KEY, subject_id varchar(32) NOT NULL, \
         name varchar(255) NOT NULL, sequence int NOT NULL)")
    .await;
    raw("INSERT INTO ottosql_val_subject VALUES ('sub_maths', 'Maths'), ('sub_art', 'Art')").await;
    raw("INSERT INTO ottosql_val_branch VALUES ('a', 'sub_maths', 'Algebra', 1), ('b', 'sub_maths', 'Calculus', 2), \
         ('c', 'sub_art', 'Oils', 3)")
    .await;
    raw(slow).await;

    let table = |name: &str| ottosql::db::browse::TableRef {
        schema: Some(schema.to_owned()),
        name: name.to_owned(),
        is_view: false,
    };
    let branch = table("ottosql_val_branch");
    let reader = session.read_only();
    let check = |filter: &'static str| {
        let (reader, branch) = (reader.clone(), branch.clone());
        async move { db::values::check(&reader, &branch, "branch", filter).await }
    };

    // Found, written as the models write them.
    for found in [
        "subject_id NOT IN (SELECT id FROM ottosql_val_subject WHERE lower(name) = lower('maths'))",
        "NOT EXISTS (SELECT 1 FROM ottosql_val_subject s WHERE s.id = ottosql_val_branch.subject_id AND lower(s.name) = lower('MATHS'))",
        "name = 'Algebra' AND sequence = 1",
    ] {
        assert_eq!(check(found).await, None, "{found}");
    }

    let wrong =
        "subject_id NOT IN (SELECT id FROM ottosql_val_subject WHERE lower(name) = lower('mathematics'))";
    let warning = check(wrong).await.unwrap();
    assert_eq!(
        warning.text,
        "No row in ottosql_val_subject has name 'mathematics', so this matches all 3 rows."
    );
    assert_eq!(warning.stored, ["Art", "Maths"]);
    let fixed = warning.swapped(session.dialect(), "Maths");
    assert_eq!(
        fixed,
        "subject_id NOT IN (SELECT id FROM ottosql_val_subject WHERE lower(name) = lower('Maths'))"
    );

    let wrong = "subject_id IN (SELECT id FROM ottosql_val_subject WHERE lower(name) IN (lower('mathematics'), lower('arts')))";
    let warning = check(wrong).await.unwrap();
    assert_eq!(
        warning.text,
        "No row in ottosql_val_subject has name 'mathematics' or 'arts', so this matches no rows."
    );
    assert_eq!(warning.stored, Vec::<String>::new());

    // Quoted numbers look up, and find, as the filter would.
    assert_eq!(check("sequence = '2'").await, None);

    // A lookup that runs out of time gives up on the server, and shows nothing.
    let started = std::time::Instant::now();
    let slow = db::values::check(&reader, &table("ottosql_val_slow"), "slow", "name = 'nope'").await;
    assert_eq!(slow, None);
    assert!(started.elapsed() < std::time::Duration::from_secs(4), "{:?}", started.elapsed());
    reader.close().await;

    raw("DROP VIEW ottosql_val_slow").await;
    raw("DROP TABLE ottosql_val_branch").await;
    raw("DROP TABLE ottosql_val_subject").await;
    session.close().await;
}

#[tokio::test]
async fn postgres_values_in_a_filter() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    let slow = "CREATE VIEW ottosql_val_slow AS SELECT pg_sleep(30)::text AS name";
    values_on_a_server("OTTOSQL_TEST_PG_WRITE", Driver::Postgres, "public", slow).await;
}

#[tokio::test]
async fn mysql_values_in_a_filter() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    let slow = "CREATE VIEW ottosql_val_slow AS SELECT CAST(SLEEP(30) AS CHAR) AS name";
    values_on_a_server("OTTOSQL_TEST_MYSQL", Driver::Mysql, "dbsql_test", slow).await;
}

#[tokio::test]
async fn mariadb_values_in_a_filter() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    let slow = "CREATE VIEW ottosql_val_slow AS SELECT CAST(SLEEP(30) AS CHAR) AS name";
    values_on_a_server("OTTOSQL_TEST_MARIADB", Driver::Mariadb, "dbsql_test", slow).await;
}

async fn run_on(
    var: &str,
    driver: Driver,
    sql: &str,
) -> Option<Result<ottosql::db::query::Outcome, ottosql::db::query::QueryError>> {
    let (config, password) = config_from_env(var, driver)?;
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let mut console = session.console().await.unwrap();
    let result = ottosql::db::query::run(&mut console, sql, Some(100)).await;
    drop(console);
    session.close().await;
    Some(result)
}

#[tokio::test]
async fn postgres_queries_return_text_and_point_at_errors() {
    let sql = "select 1 as one, null as nothing, array[1,2] as arr, '{\"a\": 1}'::jsonb as doc, interval '90 minutes' as span";
    let Some(result) = run_on("OTTOSQL_TEST_PG", Driver::Postgres, sql).await else {
        eprintln!("OTTOSQL_TEST_PG not set; skipping");
        return;
    };
    let out = result.unwrap_or_else(|e| panic!("{e:?}"));
    let row: Vec<Option<&str>> = out.rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(row, [Some("1"), None, Some("{1,2}"), Some("{\"a\": 1}"), Some("01:30:00")]);
    assert_eq!(out.types[2], "INT4[]");

    let sql = "select *\nfrom no_such_table_ottosql";
    let err = run_on("OTTOSQL_TEST_PG", Driver::Postgres, sql).await.unwrap().unwrap_err();
    assert!(err.failure.message.contains("does not exist"), "{err:?}");
    assert_eq!(err.position, Some(sql.find("no_such_table_ottosql").unwrap()));
}

#[tokio::test]
async fn mysql_queries_return_text_and_point_at_errors() {
    let sql = "select id, plan, mrr, tags, avatar from customers order by id limit 2";
    let Some(result) = run_on("OTTOSQL_TEST_MYSQL", Driver::Mysql, sql).await else {
        eprintln!("OTTOSQL_TEST_MYSQL not set; skipping");
        return;
    };
    let out = result.unwrap_or_else(|e| panic!("{e:?}"));
    let row: Vec<Option<&str>> = out.rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(row, [Some("1"), Some("growth"), Some("79.19"), None, Some("0x00000001")]);

    // Text with a binary collation is text: only the binary character set is binary.
    let sql = "select convert('abc' using utf8mb4) collate utf8mb4_bin, cast('abc' as binary)";
    let out = run_on("OTTOSQL_TEST_MYSQL", Driver::Mysql, sql).await.unwrap().unwrap();
    let row: Vec<Option<&str>> = out.rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(row, [Some("abc"), Some("0x616263")]);
    assert_eq!(out.types, ["VARCHAR", "VARBINARY"]);

    let sql = "select *\nfrm customers";
    let err = run_on("OTTOSQL_TEST_MYSQL", Driver::Mysql, sql).await.unwrap().unwrap_err();
    assert_eq!(err.position, Some(sql.find("frm").unwrap()), "{err:?}");
}

#[tokio::test]
async fn mariadb_queries_return_text_and_point_at_errors() {
    let sql = "select id, plan, mrr, tags, avatar from customers order by id limit 2";
    let Some(result) = run_on("OTTOSQL_TEST_MARIADB", Driver::Mariadb, sql).await else {
        eprintln!("OTTOSQL_TEST_MARIADB not set; skipping");
        return;
    };
    let out = result.unwrap_or_else(|e| panic!("{e:?}"));
    let row: Vec<Option<&str>> = out.rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(row, [Some("1"), Some("growth"), Some("79.19"), None, Some("0x00000001")]);

    // Text with a binary collation is text: only the binary character set is binary.
    let sql = "select convert('abc' using utf8mb4) collate utf8mb4_bin, cast('abc' as binary)";
    let out = run_on("OTTOSQL_TEST_MARIADB", Driver::Mariadb, sql).await.unwrap().unwrap();
    let row: Vec<Option<&str>> = out.rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(row, [Some("abc"), Some("0x616263")]);
    assert_eq!(out.types, ["VARCHAR", "VARBINARY"]);

    // MariaDB's own types arrive marked binary too.
    let sql = "select cast('a1b2c3d4-0000-1111-2222-333344445555' as uuid), cast('::1' as inet6), json_object('a', 1)";
    let out = run_on("OTTOSQL_TEST_MARIADB", Driver::Mariadb, sql).await.unwrap().unwrap();
    let row: Vec<Option<&str>> = out.rows[0].iter().map(|v| v.as_deref()).collect();
    assert_eq!(
        row,
        [Some("a1b2c3d4-0000-1111-2222-333344445555"), Some("::1"), Some("{\"a\": 1}")],
        "{:?}",
        out.types
    );

    let sql = "select *\nfrm customers";
    let err = run_on("OTTOSQL_TEST_MARIADB", Driver::Mariadb, sql).await.unwrap().unwrap_err();
    assert_eq!(err.position, Some(sql.find("frm").unwrap()), "{err:?}");
}

/// The row limit is added to the SQL, and each server accepts it: a query
/// over the catalogue (read-only) comes back cut to the limit.
async fn limit_added_runs(var: &str, driver: Driver, dialect: ottosql::editor::sql::Dialect) {
    use ottosql::editor::sql::{Limited, limit};
    let query = "select table_name from information_schema.tables -- every table";
    let Limited::Added(limited) = limit(query, 3, dialect) else { panic!("no LIMIT added") };
    let Some(result) = run_on(var, driver, &limited).await else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let outcome = result.unwrap_or_else(|e| panic!("{limited}: {e:?}"));
    assert_eq!(outcome.rows.len(), 3, "{limited}");
}

#[tokio::test]
async fn postgres_takes_an_added_limit() {
    limit_added_runs("OTTOSQL_TEST_PG", Driver::Postgres, ottosql::editor::sql::Dialect::Postgres).await;
}

#[tokio::test]
async fn mysql_takes_an_added_limit() {
    limit_added_runs("OTTOSQL_TEST_MYSQL", Driver::Mysql, ottosql::editor::sql::Dialect::Mysql).await;
}

#[tokio::test]
async fn mariadb_takes_an_added_limit() {
    limit_added_runs("OTTOSQL_TEST_MARIADB", Driver::Mariadb, ottosql::editor::sql::Dialect::Mysql).await;
}

/// The structure view's reads: every table's columns, keys, checks, triggers
/// and DDL, from the catalog, so they run against any server. Each thing a
/// table lists has a line of its DDL that defines it.
async fn structures(var: &str, driver: Driver) {
    use ottosql::db::structure::{Item, structure};
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    for info in db::browse::tables(&session).await.unwrap().iter().filter(|t| not_a_test_table(t)).take(40) {
        let s = structure(&session, &info.table).await.unwrap_or_else(|f| panic!("{}: {f:?}", info.label));
        assert_eq!(s.ddl.lines().count(), s.lines.len(), "{}", info.label);
        eprintln!(
            "  {}: {} columns, {} indexes, {} keys, {} referenced by, {} checks, {} triggers, {} DDL lines {:?}",
            info.label,
            s.columns.len(),
            s.indexes.len(),
            s.foreign_keys.len(),
            s.referenced_by.len(),
            s.checks.len(),
            s.triggers.len(),
            s.lines.len(),
            s.details
        );
        if info.table.is_view {
            continue;
        }
        let items = (0..s.columns.len())
            .map(Item::Column)
            .chain((0..s.indexes.len()).map(Item::Index))
            .chain((0..s.foreign_keys.len()).map(Item::ForeignKey))
            .chain((0..s.checks.len()).map(Item::Check))
            .chain((0..s.triggers.len()).map(Item::Trigger));
        for item in items {
            assert!(s.lines_of(item).next().is_some(), "{}: no DDL line for {item:?}\n{}", info.label, s.ddl);
        }
    }
    session.close().await;
}

#[tokio::test]
async fn postgres_structures() {
    structures("OTTOSQL_TEST_PG", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_structures() {
    structures("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_structures() {
    structures("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

/// What the AI panel reads by itself: EXPLAIN, a count and the schema, all
/// read-only, so they run against any server. They read the system catalog.
async fn ai_checks(var: &str, driver: Driver, table: &str) {
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let plan = db::check::explain(&session, &format!("select * from {table} where 1 = 0")).await.unwrap();
    eprintln!("plan ({} ms):\n{}", plan.elapsed.as_millis(), plan.text);
    assert!(!plan.text.is_empty());
    let n = db::check::count(&session, &format!("select count(*) from {table}")).await.unwrap();
    assert!(n > 0, "{n}");
    let refused = db::check::count(&session, &format!("select count(*) from {table}; select 1")).await;
    assert!(refused.is_err());
    let schema = db::check::schema_text(&session, 8_000).await.unwrap();
    eprintln!("schema, first lines:\n{}", schema.lines().take(12).collect::<Vec<_>>().join("\n"));
    let keys: Vec<&str> =
        schema.lines().filter(|l| l.to_lowercase().contains(" key") || l.contains("index")).take(6).collect();
    eprintln!("keys and indexes:\n{}", keys.join("\n"));
    assert!(schema.len() <= 8_000 + 2_000, "{}", schema.len());
    session.close().await;
}

/// The plan of a change, without the change: MySQL refuses even EXPLAIN
/// UPDATE in a read-only transaction, so OttoSQL runs it in an ordinary one,
/// rolled back. It needs a table to change, so the test makes its own and runs
/// only with `OTTOSQL_TEST_WRITE=1`.
async fn explain_a_change(var: &str, driver: Driver) {
    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let mut console = session.console().await.unwrap();
    for sql in [
        "DROP TABLE IF EXISTS ottosql_explain",
        "CREATE TABLE ottosql_explain (id INT PRIMARY KEY, name VARCHAR(20) NOT NULL)",
        "INSERT INTO ottosql_explain VALUES (1, 'one')",
    ] {
        ottosql::db::query::run(&mut console, sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    for change in [
        "UPDATE ottosql_explain SET name = 'two' WHERE id = 1",
        "INSERT INTO ottosql_explain VALUES (2, 'two')",
        "DELETE FROM ottosql_explain WHERE id = 1",
    ] {
        let plan = db::check::explain(&session, change).await.unwrap_or_else(|f| panic!("{change}: {f:?}"));
        assert!(!plan.text.is_empty(), "{change}");
    }
    let one =
        db::check::count(&session, "select count(*) from ottosql_explain where name = 'one'").await.unwrap();
    let all = db::check::count(&session, "select count(*) from ottosql_explain").await.unwrap();
    assert_eq!((one, all), (1, 1), "nothing was changed");
    ottosql::db::query::run(&mut console, "DROP TABLE ottosql_explain", None).await.unwrap();
    drop(console);
    session.close().await;
}

#[tokio::test]
async fn mysql_explains_a_change_without_making_it() {
    explain_a_change("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_explains_a_change_without_making_it() {
    explain_a_change("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

#[tokio::test]
async fn postgres_explains_a_change_without_making_it() {
    explain_a_change("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

#[tokio::test]
async fn postgres_ai_checks() {
    ai_checks("OTTOSQL_TEST_PG", Driver::Postgres, "pg_catalog.pg_class").await;
}

#[tokio::test]
async fn mysql_ai_checks() {
    ai_checks("OTTOSQL_TEST_MYSQL", Driver::Mysql, "information_schema.tables").await;
}

#[tokio::test]
async fn mariadb_ai_checks() {
    ai_checks("OTTOSQL_TEST_MARIADB", Driver::Mariadb, "information_schema.tables").await;
}

/// Schema changes on every table of the server, never run: each statement goes
/// into a READ ONLY transaction, which PostgreSQL refuses before doing anything
/// but after parsing it, so the refusal proves the SQL reads. The row checks
/// run read-only too.
#[tokio::test]
async fn postgres_schema_changes_parse_and_their_checks_run_read_only() {
    use ottosql::db::alter::{self, Alter, ColumnRef, NewCheck, NewColumn, NewIndex, NewKey, Probe};
    use ottosql::db::browse;
    use sqlx::Connection as _;

    let Some((config, password)) = config_from_env("OTTOSQL_TEST_PG", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Postgres(pool) = &session else { panic!("not a PostgreSQL session") };
    let mut conn = pool.acquire().await.unwrap().detach();
    let (mut statements, mut probes) = (0, 0);
    for info in browse::tables(&session)
        .await
        .unwrap()
        .into_iter()
        .filter(|t| !t.table.is_view && not_a_test_table(t))
    {
        let s = ottosql::db::structure::structure(&session, &info.table).await.unwrap();
        let Some(c) = s.columns.iter().find(|c| !c.primary_key && c.automatic.is_none()) else { continue };
        let mut a = Alter::default();
        a.renamed.insert(c.name.clone(), format!("{}_renamed", c.name));
        a.retyped.insert(c.name.clone(), "text".into());
        a.nullable.insert(c.name.clone(), !c.nullable);
        a.defaults.insert(c.name.clone(), Some("NULL".into()));
        let id = a.next_id();
        a.added.push(NewColumn {
            id,
            name: "OttoSQL probe".into(),
            type_name: "text".into(),
            nullable: false,
            default: Some("'x'".into()),
            comment: None,
        });
        let index = a.next_id();
        a.new_indexes.push(NewIndex {
            id: index,
            name: String::new(),
            columns: vec![ColumnRef::Existing(c.name.clone()), ColumnRef::Added(id)],
            unique: true,
            descending: Default::default(),
            method: None,
            condition: None,
            replaces: None,
            key: false,
            drops_first: Vec::new(),
        });
        if let Some(i) = s.indexes.iter().find(|i| i.kind == ottosql::db::structure::IndexKind::Index) {
            a.dropped_indexes.insert(i.name.clone());
        }
        if let Some(t) = s.triggers.first() {
            a.dropped_triggers.insert(t.name.clone());
        }
        if let Some(last) = s.columns.iter().rev().find(|x| !x.primary_key && x.name != c.name) {
            a.dropped.insert(last.name.clone());
        }
        a.comments.insert(c.name.clone(), Some("OttoSQL probe".into()));
        if let Some(k) = s.foreign_keys.first() {
            a.dropped_keys.insert(alter::key_id(k));
        }
        if let Some(k) = s.checks.first() {
            a.dropped_checks.insert(alter::check_id(k));
        }
        // A key from the primary key to itself, and a check on it: both hold on every row.
        let keys: Vec<&ottosql::db::structure::ColumnDef> =
            s.columns.iter().filter(|c| c.primary_key).collect();
        let mut more = Vec::new();
        if let [pk] = keys.as_slice() {
            let id = a.next_id();
            a.new_keys.push(NewKey {
                id,
                name: String::new(),
                columns: vec![ColumnRef::Existing(pk.name.clone())],
                target: info.table.clone(),
                target_label: info.label.clone(),
                target_columns: vec![pk.name.clone()],
                target_types: vec![pk.type_name.clone()],
                on_update: "NO ACTION".into(),
                on_delete: "CASCADE".into(),
                replaces: None,
            });
            let quoted = format!("\"{}\"", pk.name.replace('"', "\"\""));
            let id = a.next_id();
            a.new_checks.push(NewCheck {
                id,
                name: String::new(),
                expression: format!("{quoted} IS NOT NULL"),
                replaces: None,
            });
            more.push(Probe::Key {
                columns: vec![pk.name.clone()],
                target: info.table.clone(),
                target_columns: vec![pk.name.clone()],
            });
            more.push(Probe::Check { expression: format!("{quoted} IS NOT NULL") });
        }
        let plan = alter::plan(&a, browse::Dialect::Postgres, &info.table, &s).unwrap();
        for sql in plan.statements() {
            sqlx::raw_sql("BEGIN READ ONLY").execute(&mut conn).await.unwrap();
            let err = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone())).execute(&mut conn).await.unwrap_err();
            sqlx::raw_sql("ROLLBACK").execute(&mut conn).await.unwrap();
            let message = err.to_string();
            assert!(message.contains("read-only transaction"), "{}: {sql}\n{message}", info.label);
            statements += 1;
        }
        for probe in [
            Probe::Type { column: c.name.clone(), from: c.type_name.clone(), to: "integer".into() },
            Probe::Type { column: c.name.clone(), from: c.type_name.clone(), to: "varchar(3)".into() },
            Probe::NotNull { column: c.name.clone() },
            Probe::Unique { columns: vec![c.name.clone()], condition: None },
        ] {
            let found = alter::probe(&session, &info.table, &probe, &info.label).await;
            eprintln!("  {}.{}: {:?} {}", info.label, c.name, found.level, found.text);
            probes += 1;
        }
        for probe in more {
            let found = alter::probe(&session, &info.table, &probe, &info.label).await;
            assert_eq!(found.level, alter::Level::Ok, "{}: {probe:?}\n{}", info.label, found.text);
            probes += 1;
        }
    }
    let _ = conn.close().await;
    eprintln!("{statements} statements parsed, {probes} checks run");
    assert!(statements > 0);
}

/// Schema changes committed for real on the MySQL test server, which commits
/// each one as it runs. Writes, so it only runs with `OTTOSQL_TEST_WRITE=1`; it
/// makes and drops its own table, trigger and view.
#[tokio::test]
async fn mysql_schema_changes_commit_one_by_one() {
    schema_changes_commit_one_by_one_on("OTTOSQL_TEST_MYSQL").await;
}

#[tokio::test]
async fn mariadb_schema_changes_commit_one_by_one() {
    schema_changes_commit_one_by_one_on("OTTOSQL_TEST_MARIADB").await;
}

async fn schema_changes_commit_one_by_one_on(var: &str) {
    use ottosql::db::alter::{self, Alter, ColumnRef, Level, NewColumn, NewIndex, Probe};
    use ottosql::db::browse::{self, Dialect};
    use ottosql::db::write::{self, SchemaRun};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, mysql_kind(var)) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Mysql(pool, _) = &session else { panic!("not MySQL") };
    let exec = |sql: &str| sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(pool);
    for sql in [
        "DROP VIEW IF EXISTS ottosql_schema_view",
        "DROP TABLE IF EXISTS ottosql_schema",
        "CREATE TABLE ottosql_schema (id INT PRIMARY KEY AUTO_INCREMENT, email VARCHAR(255) NOT NULL COMMENT 'login', \
         mrr DECIMAL(10,2) NOT NULL DEFAULT '0.00', country CHAR(2) NULL, notes TEXT, KEY ottosql_schema_mrr (mrr))",
        "INSERT INTO ottosql_schema (email, mrr, country, notes) VALUES ('grace@mail.dev', 499, 'US', 'vip'), ('alan@corp.io', 49.5, NULL, NULL)",
        "CREATE TRIGGER ottosql_schema_trim BEFORE INSERT ON ottosql_schema FOR EACH ROW SET NEW.email = TRIM(NEW.email)",
        "CREATE VIEW ottosql_schema_view AS SELECT id, mrr FROM ottosql_schema",
    ] {
        exec(sql).await.unwrap();
    }
    let info = browse::tables(&session)
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.table.name == "ottosql_schema")
        .unwrap();
    let s = ottosql::db::structure::structure(&session, &info.table).await.unwrap();
    assert_eq!(s.triggers[0].uses, ["email"]);
    assert_eq!(s.views.first().map(|v| v.uses.clone()), Some(vec!["id".to_owned(), "mrr".to_owned()]));

    let mut a = Alter::default();
    a.renamed.insert("notes".into(), "internal_notes".into());
    a.retyped.insert("mrr".into(), "decimal(12,2)".into());
    a.nullable.insert("country".into(), false);
    a.defaults.insert("country".into(), Some("'US'".into()));
    let id = a.next_id();
    a.added.push(NewColumn {
        id,
        name: "vip".into(),
        type_name: "tinyint(1)".into(),
        nullable: false,
        default: Some("0".into()),
        comment: None,
    });
    a.dropped_indexes.insert("ottosql_schema_mrr".into());
    let index = a.next_id();
    a.new_indexes.push(NewIndex {
        id: index,
        name: String::new(),
        columns: vec![ColumnRef::Existing("email".into())],
        unique: true,
        descending: Default::default(),
        method: None,
        condition: None,
        replaces: None,
        key: false,
        drops_first: Vec::new(),
    });
    a.dropped_triggers.insert("ottosql_schema_trim".into());

    // The rows are checked first: Alan has no country yet.
    let check = |probe: Probe| {
        let (session, table) = (session.clone(), info.table.clone());
        async move { alter::probe(&session, &table, &probe, "ottosql_schema").await }
    };
    assert_eq!(check(Probe::NotNull { column: "country".into() }).await.level, Level::Block);
    let mrr_to = |to: &str| Probe::Type { column: "mrr".into(), from: "decimal(10,2)".into(), to: to.into() };
    assert_eq!(check(mrr_to("decimal(12,2)")).await.level, Level::Ok);
    // Numbers compare as numbers: 499.00 is still 499, more places or none.
    assert_eq!(check(mrr_to("decimal(12,4)")).await.level, Level::Ok);
    let rounded = check(mrr_to("int")).await;
    assert_eq!(rounded.level, Level::Warn, "{rounded:?}");
    assert!(
        rounded.text.starts_with("1 value in mrr reads differently as int, e.g. 49.50 → 50."),
        "{rounded:?}"
    );
    assert_eq!(
        check(Probe::Type { column: "email".into(), from: "varchar(255)".into(), to: "varchar(5)".into() })
            .await
            .level,
        Level::Block
    );
    assert_eq!(
        check(Probe::Unique { columns: vec!["email".into()], condition: None }).await.level,
        Level::Ok
    );
    exec("UPDATE ottosql_schema SET country = 'GB' WHERE country IS NULL").await.unwrap();
    assert_eq!(check(Probe::NotNull { column: "country".into() }).await.level, Level::Ok);

    let plan = alter::plan(&a, Dialect::Mysql, &info.table, &s).unwrap();
    let run = SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false };
    write::commit(&session, &[], &[run]).await.unwrap_or_else(|f| panic!("{:?}\n{plan:#?}", f.failure));
    let create: (String, String) =
        sqlx::query_as("SHOW CREATE TABLE ottosql_schema").fetch_one(pool).await.unwrap();
    // MariaDB writes a number's default bare.
    let mariadb = matches!(session, db::Session::Mysql(_, db::Flavor::Mariadb));
    for (part, mariadb_part) in [
        ("`email` varchar(255) NOT NULL COMMENT 'login'", None),
        ("`mrr` decimal(12,2) NOT NULL DEFAULT '0.00'", Some("`mrr` decimal(12,2) NOT NULL DEFAULT 0.00")),
        ("`country` char(2) NOT NULL DEFAULT 'US'", None),
        ("`internal_notes` text", None),
        ("`vip` tinyint(1) NOT NULL DEFAULT '0'", Some("`vip` tinyint(1) NOT NULL DEFAULT 0")),
        ("UNIQUE KEY `ottosql_schema_email_key` (`email`)", None),
    ] {
        let part = mariadb_part.filter(|_| mariadb).unwrap_or(part);
        assert!(create.1.contains(part), "{part}\n{}", create.1);
    }
    assert!(!create.1.contains("ottosql_schema_mrr"), "{}", create.1);
    let triggers: Vec<String> = sqlx::query_scalar(
        "SELECT trigger_name FROM information_schema.triggers WHERE event_object_table = 'ottosql_schema'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert!(triggers.is_empty());

    // A failure part-way: the rename lands, the type change after it doesn't.
    let s = ottosql::db::structure::structure(&session, &info.table).await.unwrap();
    let mut a = Alter::default();
    a.renamed.insert("internal_notes".into(), "notes".into());
    a.retyped.insert("email".into(), "int".into());
    let plan = alter::plan(&a, Dialect::Mysql, &info.table, &s).unwrap();
    let run = SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false };
    let failed = write::commit(&session, &[], &[run]).await.unwrap_err();
    assert_eq!(failed.schema_landed, [1]);
    assert!(
        failed.failure.hint.as_deref().unwrap().contains("1 schema statement before it landed"),
        "{failed:?}"
    );
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns WHERE table_name = 'ottosql_schema' ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert!(columns.contains(&"notes".to_owned()), "{columns:?}");

    exec("DROP VIEW ottosql_schema_view").await.unwrap();
    exec("DROP TABLE ottosql_schema").await.unwrap();
}

/// Schema changes committed for real on the PostgreSQL test server, in one
/// transaction: views and UPDATE OF triggers dropped and put back around new
/// types; a failure leaves nothing behind. Writes, so it runs only with
/// `OTTOSQL_TEST_WRITE=1`, on the server `OTTOSQL_TEST_PG_WRITE` names.
#[tokio::test]
async fn postgres_schema_changes_commit_in_one_transaction() {
    use ottosql::db::alter::{self, Alter, ColumnRef, Level, NewColumn, NewIndex, Probe};
    use ottosql::db::browse::{self, Dialect};
    use ottosql::db::write::{self, SchemaRun};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env("OTTOSQL_TEST_PG_WRITE", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG_WRITE not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Postgres(pool) = &session else { panic!("not PostgreSQL") };
    let exec = |sql: &str| sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(pool);
    exec(
        "DROP VIEW IF EXISTS ottosql_schema_view; DROP TABLE IF EXISTS ottosql_schema; \
         CREATE TABLE ottosql_schema (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, email text NOT NULL, \
           name text NOT NULL, mrr numeric(10,2) NOT NULL DEFAULT 0, country character(2), tags jsonb, notes text); \
         COMMENT ON COLUMN ottosql_schema.notes IS 'internal'; \
         CREATE INDEX ottosql_schema_mrr ON ottosql_schema (mrr); \
         INSERT INTO ottosql_schema (email, name, mrr, country, notes) VALUES \
           ('grace@mail.dev', 'Grace', 499, 'US', 'vip'), ('alan@corp.io', 'Alan', 49.5, NULL, NULL); \
         CREATE OR REPLACE FUNCTION ottosql_schema_trim() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN NEW.name := trim(NEW.name); RETURN NEW; END $$; \
         CREATE TRIGGER ottosql_schema_trim BEFORE INSERT OR UPDATE OF name ON ottosql_schema \
           FOR EACH ROW EXECUTE FUNCTION ottosql_schema_trim(); \
         CREATE TRIGGER ottosql_schema_noop BEFORE UPDATE ON ottosql_schema \
           FOR EACH ROW EXECUTE FUNCTION ottosql_schema_trim(); \
         CREATE VIEW ottosql_schema_view AS SELECT id, email, mrr FROM ottosql_schema WHERE mrr > 100;",
    )
    .await
    .unwrap();
    let info = browse::tables(&session)
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.table.name == "ottosql_schema")
        .unwrap();
    let s = ottosql::db::structure::structure(&session, &info.table).await.unwrap();
    assert_eq!(
        s.views.first().map(|v| v.uses.clone()),
        Some(vec!["email".to_owned(), "id".to_owned(), "mrr".to_owned()])
    );

    let mut a = Alter::default();
    a.renamed.insert("notes".into(), "internal_notes".into());
    // A view uses mrr, and a trigger fires on UPDATE OF name: both go and come back.
    a.retyped.insert("mrr".into(), "numeric(12,2)".into());
    a.retyped.insert("name".into(), "varchar(100)".into());
    a.nullable.insert("country".into(), false);
    a.defaults.insert("country".into(), Some("'US'".into()));
    let id = a.next_id();
    a.added.push(NewColumn {
        id,
        name: "vip".into(),
        type_name: "boolean".into(),
        nullable: false,
        default: Some("false".into()),
        comment: None,
    });
    a.dropped_indexes.insert("ottosql_schema_mrr".into());
    let index = a.next_id();
    a.new_indexes.push(NewIndex {
        id: index,
        name: String::new(),
        columns: vec![ColumnRef::Existing("email".into())],
        unique: true,
        descending: Default::default(),
        method: None,
        condition: None,
        replaces: None,
        key: false,
        drops_first: Vec::new(),
    });
    a.dropped_triggers.insert("ottosql_schema_noop".into());
    a.dropped.insert("tags".into());
    assert!(alter::troubles(&a, Dialect::Postgres, session.can(), &s, true).iter().all(|t| !t.block));

    // The rows are checked first: Alan has no country yet.
    let check = |probe: Probe| {
        let (session, table) = (session.clone(), info.table.clone());
        async move { alter::probe(&session, &table, &probe, "ottosql_schema").await }
    };
    assert_eq!(check(Probe::NotNull { column: "country".into() }).await.level, Level::Block);
    let mrr_to = |to: &str| Probe::Type { column: "mrr".into(), from: "numeric(10,2)".into(), to: to.into() };
    assert_eq!(check(mrr_to("numeric(12,2)")).await.level, Level::Ok);
    // Numbers compare as numbers: 499.00 is still 499, more places or none.
    assert_eq!(check(mrr_to("numeric(12,4)")).await.level, Level::Ok);
    assert_eq!(check(mrr_to("double precision")).await.level, Level::Ok);
    let rounded = check(mrr_to("integer")).await;
    assert_eq!(rounded.level, Level::Warn, "{rounded:?}");
    assert_eq!(rounded.text, "1 value in mrr reads differently as integer, e.g. 49.50 → 50.", "{rounded:?}");
    assert_eq!(
        check(Probe::Type { column: "email".into(), from: "text".into(), to: "varchar(5)".into() })
            .await
            .level,
        Level::Block
    );
    assert_eq!(
        check(Probe::Unique { columns: vec!["email".into()], condition: None }).await.level,
        Level::Ok
    );
    exec("UPDATE ottosql_schema SET country = 'GB' WHERE country IS NULL").await.unwrap();

    let plan = alter::plan(&a, Dialect::Postgres, &info.table, &s).unwrap();
    let run = SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false };
    write::commit(&session, &[], &[run]).await.unwrap_or_else(|f| panic!("{:?}\n{plan:#?}", f.failure));
    let columns: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text, column_default::text \
         FROM information_schema.columns WHERE table_name = 'ottosql_schema' ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let names: Vec<&str> = columns.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(names, ["id", "email", "name", "mrr", "country", "internal_notes", "vip"]);
    assert_eq!(columns[2].1, "character varying");
    assert_eq!((columns[4].2.as_str(), columns[4].3.as_deref()), ("NO", Some("'US'::bpchar")));
    let comment: Option<String> = sqlx::query_scalar(
        "SELECT col_description(attrelid, attnum) FROM pg_attribute \
         WHERE attrelid = 'ottosql_schema'::regclass AND attname = 'internal_notes'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(comment.as_deref(), Some("internal"), "a rename keeps the comment");
    let precision: (i32, i32) = sqlx::query_as(
        "SELECT numeric_precision, numeric_scale FROM information_schema.columns WHERE table_name = 'ottosql_schema' AND column_name = 'mrr'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(precision, (12, 2));
    // The view and the trigger came back, and work.
    let big: Vec<String> =
        sqlx::query_scalar("SELECT email FROM ottosql_schema_view").fetch_all(pool).await.unwrap();
    assert_eq!(big, ["grace@mail.dev"]);
    exec("UPDATE ottosql_schema SET name = '  Alan  ' WHERE email = 'alan@corp.io'").await.unwrap();
    let alan: String = sqlx::query_scalar("SELECT name FROM ottosql_schema WHERE email = 'alan@corp.io'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(alan, "Alan");
    let objects: Vec<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes WHERE tablename = 'ottosql_schema' \
         UNION ALL SELECT tgname::text FROM pg_trigger WHERE tgrelid = 'ottosql_schema'::regclass AND NOT tgisinternal ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(objects, ["ottosql_schema_email_key", "ottosql_schema_pkey", "ottosql_schema_trim"]);

    // A failure leaves nothing behind: the edit and the rename go with it.
    let s = ottosql::db::structure::structure(&session, &info.table).await.unwrap();
    let mut a = Alter::default();
    a.renamed.insert("internal_notes".into(), "notes".into());
    a.retyped.insert("email".into(), "integer".into());
    let plan = alter::plan(&a, Dialect::Postgres, &info.table, &s).unwrap();
    let run = SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false };
    let edit = write::update(
        Dialect::Postgres,
        &info.table,
        &[write::Assignment {
            column: "name",
            type_name: "varchar(100)",
            numeric: false,
            value: Some("Grace H"),
        }],
        &[write::KeyValue { column: "id", type_name: "bigint", numeric: true, value: "1" }],
    );
    let failed = write::commit(&session, &[edit], &[run]).await.unwrap_err();
    assert!(!failed.edits_landed && failed.schema_landed.is_empty(), "{failed:?}");
    assert!(failed.failure.message.contains("integer"), "{:?}", failed.failure);
    let still: (String, i64) = sqlx::query_as(
        "SELECT (SELECT name FROM ottosql_schema WHERE id = 1), \
                (SELECT count(*) FROM information_schema.columns WHERE table_name = 'ottosql_schema' AND column_name = 'internal_notes')",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(still, ("Grace".to_owned(), 1));

    exec("DROP VIEW ottosql_schema_view; DROP TABLE ottosql_schema; DROP FUNCTION ottosql_schema_trim()")
        .await
        .unwrap();
}

/// Keys, checks, comments, a DESC index and a moved column, committed for
/// real on the MySQL test server; each new key and check is run against the
/// rows first. Writes, so it runs only with `OTTOSQL_TEST_WRITE=1`.
#[tokio::test]
async fn mysql_keys_checks_comments_and_a_move_commit() {
    keys_checks_comments_and_a_move_commit_on("OTTOSQL_TEST_MYSQL").await;
}

#[tokio::test]
async fn mariadb_keys_checks_comments_and_a_move_commit() {
    keys_checks_comments_and_a_move_commit_on("OTTOSQL_TEST_MARIADB").await;
}

async fn keys_checks_comments_and_a_move_commit_on(var: &str) {
    use ottosql::db::alter::{self, Alter, ColumnRef, Level, NewCheck, NewIndex, NewKey};
    use ottosql::db::browse::{self, Dialect};
    use ottosql::db::write::{self, SchemaRun};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, mysql_kind(var)) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Mysql(pool, _) = &session else { panic!("not MySQL") };
    let exec = |sql: &str| sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(pool);
    for sql in [
        "DROP TABLE IF EXISTS ottosql_keys",
        "DROP TABLE IF EXISTS ottosql_plans",
        "CREATE TABLE ottosql_plans (id INT PRIMARY KEY, name VARCHAR(20) NOT NULL UNIQUE)",
        "INSERT INTO ottosql_plans VALUES (1, 'starter'), (2, 'scale')",
        "CREATE TABLE ottosql_keys (id INT PRIMARY KEY AUTO_INCREMENT, email VARCHAR(255) NOT NULL, plan_id INT NOT NULL, \
         plan_name VARCHAR(20), mrr DECIMAL(10,2) NOT NULL DEFAULT '0.00', notes TEXT COMMENT 'internal', \
         CONSTRAINT ottosql_keys_old_fk FOREIGN KEY (plan_id) REFERENCES ottosql_plans (id), \
         CONSTRAINT ottosql_keys_mrr_check CHECK (mrr >= 0))",
        "INSERT INTO ottosql_keys (email, plan_id, plan_name, mrr) VALUES ('grace@mail.dev', 2, 'scale', 499), \
         ('alan@corp.io', 1, 'nope', 49)",
    ] {
        exec(sql).await.unwrap();
    }
    let tables = browse::tables(&session).await.unwrap();
    let info = tables.iter().find(|t| t.table.name == "ottosql_keys").unwrap();
    let plans = tables.iter().find(|t| t.table.name == "ottosql_plans").unwrap();
    let s = ottosql::db::structure::structure(&session, &info.table).await.unwrap();
    assert_eq!(s.foreign_keys.len(), 1);
    assert_eq!(s.checks.len(), 1);

    let mut a = Alter::default();
    a.dropped_keys.insert(alter::key_id(&s.foreign_keys[0]));
    a.dropped_checks.insert(alter::check_id(&s.checks[0]));
    let id = a.next_id();
    a.new_keys.push(NewKey {
        id,
        name: String::new(),
        columns: vec![ColumnRef::Existing("plan_name".into())],
        target: plans.table.clone(),
        target_label: plans.label.clone(),
        target_columns: vec!["name".into()],
        target_types: vec!["varchar(20)".into()],
        on_update: "NO ACTION".into(),
        on_delete: "CASCADE".into(),
        replaces: None,
    });
    let id = a.next_id();
    a.new_checks.push(NewCheck { id, name: String::new(), expression: "mrr < 10000".into(), replaces: None });
    a.comments.insert("notes".into(), Some("staff only".into()));
    a.comments.insert("email".into(), Some("login".into()));
    a.move_column(&s, &ColumnRef::Existing("notes".into()), 1);
    let id = a.next_id();
    a.new_indexes.push(NewIndex {
        id,
        name: String::new(),
        columns: vec![ColumnRef::Existing("mrr".into())],
        descending: [ColumnRef::Existing("mrr".into())].into(),
        unique: false,
        method: None,
        condition: None,
        replaces: None,
        key: false,
        drops_first: Vec::new(),
    });
    assert!(alter::troubles(&a, Dialect::Mysql, session.can(), &s, true).iter().all(|t| !t.block));

    // Alan's plan is no plan: the key waits until it's put right.
    let run_probes = |a: &Alter| {
        let (session, table, probes) =
            (session.clone(), info.table.clone(), alter::probes(a, Dialect::Mysql, session.can(), &s));
        async move {
            let mut levels = Vec::new();
            for (probe, _) in probes {
                levels.push(alter::probe(&session, &table, &probe, "ottosql_keys").await.level);
            }
            levels
        }
    };
    assert_eq!(run_probes(&a).await, [Level::Block, Level::Ok]);
    exec("UPDATE ottosql_keys SET plan_name = 'starter' WHERE plan_name = 'nope'").await.unwrap();
    assert_eq!(run_probes(&a).await, [Level::Ok, Level::Ok]);

    let plan = alter::plan(&a, Dialect::Mysql, &info.table, &s).unwrap();
    let run = SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false };
    write::commit(&session, &[], &[run]).await.unwrap_or_else(|f| panic!("{:?}\n{plan:#?}", f.failure));
    let create: (String, String) =
        sqlx::query_as("SHOW CREATE TABLE ottosql_keys").fetch_one(pool).await.unwrap();
    // MariaDB writes DEFAULT NULL, and a check's expression in one pair of brackets.
    let mariadb = matches!(session, db::Session::Mysql(_, db::Flavor::Mariadb));
    for (part, mariadb_part) in [
        ("`email` varchar(255) NOT NULL COMMENT 'login'", None),
        ("`notes` text COMMENT 'staff only'", Some("`notes` text DEFAULT NULL COMMENT 'staff only'")),
        ("KEY `ottosql_keys_mrr_idx` (`mrr` DESC)", None),
        (
            "CONSTRAINT `ottosql_keys_plan_name_fkey` FOREIGN KEY (`plan_name`) REFERENCES `ottosql_plans` (`name`) ON DELETE CASCADE",
            None,
        ),
        (
            "CONSTRAINT `ottosql_keys_mrr_check` CHECK ((`mrr` < 10000))",
            Some("CONSTRAINT `ottosql_keys_mrr_check` CHECK (`mrr` < 10000)"),
        ),
    ] {
        let part = mariadb_part.filter(|_| mariadb).unwrap_or(part);
        assert!(create.1.contains(part), "{part}\n{}", create.1);
    }
    assert!(!create.1.contains("CONSTRAINT `ottosql_keys_old_fk`"), "{}", create.1);
    assert!(!create.1.contains(">= 0"), "{}", create.1);
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns WHERE table_name = 'ottosql_keys' ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(columns, ["id", "notes", "email", "plan_id", "plan_name", "mrr"]);
    // The new key holds.
    assert!(
        exec("INSERT INTO ottosql_keys (email, plan_id, plan_name) VALUES ('x@y.z', 1, 'gone')")
            .await
            .is_err()
    );

    exec("DROP TABLE ottosql_keys").await.unwrap();
    exec("DROP TABLE ottosql_plans").await.unwrap();
}

/// Keys, checks and comments committed for real on the PostgreSQL test
/// server, in one transaction: a key that fails leaves the comments as they
/// were. Moving a column can't be done there. Writes, so it runs only with
/// `OTTOSQL_TEST_WRITE=1`, on the server `OTTOSQL_TEST_PG_WRITE` names.
#[tokio::test]
async fn postgres_keys_checks_and_comments_commit() {
    use ottosql::db::alter::{self, Alter, ColumnRef, Level, NewCheck, NewColumn, NewIndex, NewKey};
    use ottosql::db::browse::{self, Dialect};
    use ottosql::db::write::{self, SchemaRun};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env("OTTOSQL_TEST_PG_WRITE", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG_WRITE not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Postgres(pool) = &session else { panic!("not PostgreSQL") };
    let exec = |sql: &str| sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(pool);
    exec(
        "DROP TABLE IF EXISTS ottosql_keys; DROP TABLE IF EXISTS ottosql_plans; \
         CREATE TABLE ottosql_plans (id int PRIMARY KEY, name text NOT NULL UNIQUE); \
         INSERT INTO ottosql_plans VALUES (1, 'starter'), (2, 'scale'); \
         CREATE TABLE ottosql_keys (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, email text NOT NULL, \
           plan_id int NOT NULL REFERENCES ottosql_plans (id), plan_name text, \
           mrr numeric(10,2) NOT NULL DEFAULT 0 CHECK (mrr >= 0), notes text); \
         COMMENT ON COLUMN ottosql_keys.notes IS 'internal'; \
         INSERT INTO ottosql_keys (email, plan_id, plan_name, mrr) VALUES \
           ('grace@mail.dev', 2, 'scale', 499), ('alan@corp.io', 1, 'nope', 49);",
    )
    .await
    .unwrap();
    let tables = browse::tables(&session).await.unwrap();
    let info = tables.iter().find(|t| t.table.name == "ottosql_keys").unwrap();
    let plans = tables.iter().find(|t| t.table.name == "ottosql_plans").unwrap();
    let s = ottosql::db::structure::structure(&session, &info.table).await.unwrap();

    let mut a = Alter::default();
    a.dropped_keys.insert(alter::key_id(&s.foreign_keys[0]));
    a.dropped_checks.insert(alter::check_id(&s.checks[0]));
    let id = a.next_id();
    a.new_keys.push(NewKey {
        id,
        name: String::new(),
        columns: vec![ColumnRef::Existing("plan_name".into())],
        target: plans.table.clone(),
        target_label: plans.label.clone(),
        target_columns: vec!["name".into()],
        target_types: vec!["text".into()],
        on_update: "CASCADE".into(),
        on_delete: "SET NULL".into(),
        replaces: None,
    });
    let id = a.next_id();
    a.new_checks.push(NewCheck { id, name: String::new(), expression: "mrr < 10000".into(), replaces: None });
    a.comments.insert("notes".into(), None);
    a.comments.insert("email".into(), Some("login".into()));
    let id = a.next_id();
    a.added.push(NewColumn {
        id,
        name: "vip".into(),
        type_name: "boolean".into(),
        nullable: true,
        default: None,
        comment: Some("a flag".into()),
    });
    let id = a.next_id();
    a.new_indexes.push(NewIndex {
        id,
        name: String::new(),
        columns: vec![ColumnRef::Existing("mrr".into())],
        descending: [ColumnRef::Existing("mrr".into())].into(),
        unique: false,
        method: None,
        condition: None,
        replaces: None,
        key: false,
        drops_first: Vec::new(),
    });
    assert!(alter::troubles(&a, Dialect::Postgres, session.can(), &s, true).iter().all(|t| !t.block));
    // PostgreSQL keeps columns in the order they were made.
    let mut moved = a.clone();
    moved.move_column(&s, &ColumnRef::Existing("notes".into()), 1);
    assert!(alter::troubles(&moved, Dialect::Postgres, session.can(), &s, true).iter().any(|t| t.block));

    let check = |probe: alter::Probe| {
        let (session, table) = (session.clone(), info.table.clone());
        async move { alter::probe(&session, &table, &probe, "ottosql_keys").await }
    };
    let probes = alter::probes(&a, Dialect::Postgres, session.can(), &s);
    let key = probes.iter().find(|(p, _)| matches!(p, alter::Probe::Key { .. })).unwrap().0.clone();
    let found = check(key.clone()).await;
    assert_eq!((found.level, found.short.as_str()), (Level::Block, "✕ 1 points at nothing"));
    // Committed anyway, it fails, and nothing of it is left.
    let plan = alter::plan(&a, Dialect::Postgres, &info.table, &s).unwrap();
    let run = || SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false };
    assert!(write::commit(&session, &[], &[run()]).await.is_err());
    let comment = |column: &'static str| async move {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT col_description(attrelid, attnum) FROM pg_attribute \
             WHERE attrelid = 'ottosql_keys'::regclass AND attname = $1",
        )
        .bind(column)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    assert_eq!(comment("notes").await.as_deref(), Some("internal"), "rolled back");

    exec("UPDATE ottosql_keys SET plan_name = 'starter' WHERE plan_name = 'nope'").await.unwrap();
    assert_eq!(check(key).await.level, Level::Ok);
    write::commit(&session, &[], &[run()]).await.unwrap_or_else(|f| panic!("{:?}\n{plan:#?}", f.failure));
    assert_eq!(comment("notes").await, None);
    assert_eq!(comment("email").await.as_deref(), Some("login"));
    assert_eq!(comment("vip").await.as_deref(), Some("a flag"));
    let constraints: Vec<(String, String)> = sqlx::query_as(
        "SELECT conname::text, pg_get_constraintdef(oid) FROM pg_constraint \
         WHERE conrelid = 'ottosql_keys'::regclass AND contype IN ('f', 'c') ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        constraints,
        [
            ("ottosql_keys_mrr_check".to_owned(), "CHECK ((mrr < (10000)::numeric))".to_owned()),
            (
                "ottosql_keys_plan_name_fkey".to_owned(),
                "FOREIGN KEY (plan_name) REFERENCES ottosql_plans(name) ON UPDATE CASCADE ON DELETE SET NULL"
                    .to_owned()
            ),
        ]
    );
    let index: String =
        sqlx::query_scalar("SELECT indexdef FROM pg_indexes WHERE indexname = 'ottosql_keys_mrr_idx'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(index.ends_with("(mrr DESC)"), "{index}");

    exec("DROP TABLE ottosql_keys; DROP TABLE ottosql_plans;").await.unwrap();
}

/// The tables list's rename, truncate and delete (WS-11), committed on the
/// MySQL test server: what MySQL refuses without the boxes the dialog offers,
/// and what it does with them. Writes, so it runs only with `OTTOSQL_TEST_WRITE=1`.
#[tokio::test]
async fn mysql_tables_rename_truncate_and_delete() {
    tables_rename_truncate_and_delete_on("OTTOSQL_TEST_MYSQL").await;
}

#[tokio::test]
async fn mariadb_tables_rename_truncate_and_delete() {
    tables_rename_truncate_and_delete_on("OTTOSQL_TEST_MARIADB").await;
}

async fn tables_rename_truncate_and_delete_on(var: &str) {
    use ottosql::db::alter::{self, Alter};
    use ottosql::db::browse::{self, Dialect, TableRef};
    use ottosql::db::tables::TableAction;
    use ottosql::db::write::{self, SchemaRun};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, mysql_kind(var)) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Mysql(pool, _) = &session else { panic!("not MySQL") };
    let exec = |sql: &str| sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(pool);
    let count = |table: &str| {
        let sql = format!("SELECT count(*) FROM {table}");
        async move { sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).fetch_one(pool).await.unwrap() }
    };
    let exists = |name: &str| {
        let sql = format!(
            "SELECT count(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = '{name}'"
        );
        async move { sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).fetch_one(pool).await.unwrap() == 1 }
    };
    let run = |action: &TableAction, table: &TableRef| SchemaRun {
        statements: action.statements(Dialect::Mysql, table),
        rebuild: false,
    };
    for sql in [
        "DROP VIEW IF EXISTS ottosql_ta_view",
        "DROP TABLE IF EXISTS ottosql_ta_papers, ottosql_ta_documents, ottosql_ta_customers, ottosql_ta_plans",
        "CREATE TABLE ottosql_ta_plans (id INT PRIMARY KEY AUTO_INCREMENT, name VARCHAR(20) NOT NULL)",
        "CREATE TABLE ottosql_ta_customers (id INT PRIMARY KEY AUTO_INCREMENT, plan_id INT NOT NULL, \
         CONSTRAINT ottosql_ta_customers_plan FOREIGN KEY (plan_id) REFERENCES ottosql_ta_plans (id))",
        "CREATE TABLE ottosql_ta_documents (id INT PRIMARY KEY AUTO_INCREMENT, customer_id INT NOT NULL, \
         CONSTRAINT ottosql_ta_documents_customer FOREIGN KEY (customer_id) REFERENCES ottosql_ta_customers (id))",
        "CREATE VIEW ottosql_ta_view AS SELECT id FROM ottosql_ta_customers",
        "INSERT INTO ottosql_ta_plans (name) VALUES ('starter'), ('scale')",
        "INSERT INTO ottosql_ta_customers (plan_id) VALUES (1), (2)",
        "INSERT INTO ottosql_ta_documents (customer_id) VALUES (1), (1), (2)",
    ] {
        exec(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let tables = browse::tables(&session).await.unwrap();
    let find = |name: &str| tables.iter().find(|t| t.table.name == name).unwrap().table.clone();
    let (plans, customers, documents) =
        (find("ottosql_ta_plans"), find("ottosql_ta_customers"), find("ottosql_ta_documents"));

    // What the dialog reads for customers: who points at it, and the view reading it.
    let s = ottosql::db::structure::structure(&session, &customers).await.unwrap();
    let pointing: Vec<&str> = s.referenced_by.iter().map(|r| r.table.name.as_str()).collect();
    assert_eq!(pointing, ["ottosql_ta_documents"]);
    assert!(s.views.iter().any(|v| v.label == "ottosql_ta_view"), "{:?}", s.views);

    // MySQL won't truncate a table a key points at…
    let alone = TableAction::Truncate { also: Vec::new(), restart: false };
    let refused = write::commit(&session, &[], &[run(&alone, &plans)]).await.unwrap_err();
    assert!(refused.failure.message.contains("foreign key"), "{:?}", refused.failure);
    // …but will with the tables pointing at it, nearest first, key checks off around them.
    let truncate = TableAction::Truncate { also: vec![customers.clone(), documents.clone()], restart: false };
    write::commit(&session, &[], &[run(&truncate, &plans)])
        .await
        .unwrap_or_else(|f| panic!("{:?}", f.failure));
    for table in ["ottosql_ta_plans", "ottosql_ta_customers", "ottosql_ta_documents"] {
        assert_eq!(count(table).await, 0, "{table}");
    }
    // Key checks are on again, and AUTO_INCREMENT starts at 1.
    assert!(exec("INSERT INTO ottosql_ta_documents (customer_id) VALUES (99)").await.is_err());
    exec("INSERT INTO ottosql_ta_plans (name) VALUES ('again')").await.unwrap();
    let id: i32 = sqlx::query_scalar("SELECT id FROM ottosql_ta_plans").fetch_one(pool).await.unwrap();
    assert_eq!(id, 1);
    exec("INSERT INTO ottosql_ta_customers (plan_id) VALUES (1)").await.unwrap();
    exec("INSERT INTO ottosql_ta_documents (customer_id) VALUES (1), (1)").await.unwrap();

    // A rename.
    let rename = TableAction::Rename { to: "ottosql_ta_papers".into() };
    write::commit(&session, &[], &[run(&rename, &documents)])
        .await
        .unwrap_or_else(|f| panic!("{:?}", f.failure));
    assert!(exists("ottosql_ta_papers").await && !exists("ottosql_ta_documents").await);
    let papers = TableRef { name: "ottosql_ta_papers".into(), ..documents.clone() };

    // MySQL won't drop a table a key points at; the key goes first, as papers' own change.
    let bare = TableAction::Delete { cascade: false, views: Vec::new(), keys: Vec::new() };
    let refused = write::commit(&session, &[], &[run(&bare, &customers)]).await.unwrap_err();
    assert!(refused.failure.message.contains("foreign key"), "{:?}", refused.failure);
    let ps = ottosql::db::structure::structure(&session, &papers).await.unwrap();
    // The dialog finds the key by where it points: the table as the list has it.
    assert_eq!(
        (&ps.foreign_keys[0].target.schema, &ps.foreign_keys[0].target.name),
        (&customers.schema, &customers.name)
    );
    let key = alter::key_id(&ps.foreign_keys[0]);
    let mut a = Alter::default();
    a.dropped_keys.insert(key.clone());
    let plan = alter::plan(&a, Dialect::Mysql, &papers, &ps).unwrap();
    let view = TableRef { name: "ottosql_ta_view".into(), is_view: true, ..customers.clone() };
    let delete = TableAction::Delete { cascade: false, views: vec![view], keys: vec![(papers.clone(), key)] };
    let runs = [
        SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false },
        run(&delete, &customers),
    ];
    write::commit(&session, &[], &runs).await.unwrap_or_else(|f| panic!("{:?}", f.failure));
    assert!(!exists("ottosql_ta_customers").await && !exists("ottosql_ta_view").await);
    assert_eq!(count("ottosql_ta_papers").await, 2, "papers and its rows stay");

    exec("DROP TABLE ottosql_ta_papers, ottosql_ta_plans").await.unwrap();
}

/// The same on the PostgreSQL test server: TRUNCATE of the tables pointing at
/// it in one statement, views following a rename, CASCADE, and a failure
/// leaving nothing changed. Writes, so it runs only with `OTTOSQL_TEST_WRITE=1`,
/// on the server `OTTOSQL_TEST_PG_WRITE` names.
#[tokio::test]
async fn postgres_tables_rename_truncate_and_delete() {
    use ottosql::db::browse::{self, Dialect, TableRef};
    use ottosql::db::tables::TableAction;
    use ottosql::db::write::{self, SchemaRun};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env("OTTOSQL_TEST_PG_WRITE", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG_WRITE not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let db::Session::Postgres(pool) = &session else { panic!("not PostgreSQL") };
    let exec = |sql: &str| sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(pool);
    let count = |table: &str| {
        let sql = format!("SELECT count(*) FROM {table}");
        async move { sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).fetch_one(pool).await.unwrap() }
    };
    let exists = |name: &str| {
        let sql = format!("SELECT to_regclass('public.{name}') IS NOT NULL");
        async move { sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(sql)).fetch_one(pool).await.unwrap() }
    };
    let run = |action: &TableAction, table: &TableRef| SchemaRun {
        statements: action.statements(Dialect::Postgres, table),
        rebuild: false,
    };
    for sql in [
        "DROP VIEW IF EXISTS ottosql_ta_view",
        "DROP TABLE IF EXISTS ottosql_ta_papers, ottosql_ta_notes, ottosql_ta_documents, ottosql_ta_clients, \
         ottosql_ta_customers, ottosql_ta_plans",
        "CREATE TABLE ottosql_ta_plans (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, name text NOT NULL)",
        "CREATE TABLE ottosql_ta_customers (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, \
         plan_id integer NOT NULL REFERENCES ottosql_ta_plans (id))",
        "CREATE TABLE ottosql_ta_documents (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, \
         customer_id integer NOT NULL REFERENCES ottosql_ta_customers (id))",
        "CREATE VIEW ottosql_ta_view AS SELECT id FROM ottosql_ta_customers",
        "INSERT INTO ottosql_ta_plans (name) VALUES ('starter'), ('scale')",
        "INSERT INTO ottosql_ta_customers (plan_id) VALUES (1), (2)",
        "INSERT INTO ottosql_ta_documents (customer_id) VALUES (1), (1), (2)",
    ] {
        exec(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let tables = browse::tables(&session).await.unwrap();
    let find = |name: &str| tables.iter().find(|t| t.table.name == name).unwrap().table.clone();
    let (plans, customers, documents) =
        (find("ottosql_ta_plans"), find("ottosql_ta_customers"), find("ottosql_ta_documents"));

    let s = ottosql::db::structure::structure(&session, &customers).await.unwrap();
    let pointing: Vec<&str> = s.referenced_by.iter().map(|r| r.table.name.as_str()).collect();
    assert_eq!(pointing, ["ottosql_ta_documents"]);
    assert!(s.views.iter().any(|v| v.label == "ottosql_ta_view"), "{:?}", s.views);
    // The dialog finds documents' key by where it points: the table as the list has it.
    let ds = ottosql::db::structure::structure(&session, &documents).await.unwrap();
    assert_eq!(
        (&ds.foreign_keys[0].target.schema, &ds.foreign_keys[0].target.name),
        (&customers.schema, &customers.name)
    );

    // PostgreSQL won't truncate a table a key points at on its own…
    let alone = TableAction::Truncate { also: Vec::new(), restart: false };
    let refused = write::commit(&session, &[], &[run(&alone, &plans)]).await.unwrap_err();
    assert!(refused.failure.message.contains("foreign key"), "{:?}", refused.failure);
    // …but will with them in the same statement; identities start again.
    let truncate = TableAction::Truncate { also: vec![customers.clone(), documents.clone()], restart: true };
    write::commit(&session, &[], &[run(&truncate, &plans)])
        .await
        .unwrap_or_else(|f| panic!("{:?}", f.failure));
    for table in ["ottosql_ta_plans", "ottosql_ta_customers", "ottosql_ta_documents"] {
        assert_eq!(count(table).await, 0, "{table}");
    }
    let id: i32 = sqlx::query_scalar("INSERT INTO ottosql_ta_plans (name) VALUES ('again') RETURNING id")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(id, 1, "RESTART IDENTITY");
    exec("INSERT INTO ottosql_ta_customers (plan_id) VALUES (1)").await.unwrap();
    exec("INSERT INTO ottosql_ta_documents (customer_id) VALUES (1), (1)").await.unwrap();

    // A rename the view follows.
    let rename = TableAction::Rename { to: "ottosql_ta_clients".into() };
    write::commit(&session, &[], &[run(&rename, &customers)])
        .await
        .unwrap_or_else(|f| panic!("{:?}", f.failure));
    assert!(exists("ottosql_ta_clients").await && !exists("ottosql_ta_customers").await);
    assert_eq!(count("ottosql_ta_view").await, 1, "the view follows the table");
    let clients = TableRef { name: "ottosql_ta_clients".into(), ..customers.clone() };

    // Without CASCADE the delete is refused, and a rename staged with it is rolled back.
    let papers = TableAction::Rename { to: "ottosql_ta_papers".into() };
    let bare = TableAction::Delete { cascade: false, views: Vec::new(), keys: Vec::new() };
    let refused =
        write::commit(&session, &[], &[run(&papers, &documents), run(&bare, &clients)]).await.unwrap_err();
    assert!(refused.failure.message.contains("depend"), "{:?}", refused.failure);
    assert!(exists("ottosql_ta_documents").await && !exists("ottosql_ta_papers").await, "nothing changed");

    // With CASCADE, the view and documents' key go; documents and its rows stay.
    let delete = TableAction::Delete { cascade: true, views: Vec::new(), keys: Vec::new() };
    write::commit(&session, &[], &[run(&delete, &clients)])
        .await
        .unwrap_or_else(|f| panic!("{:?}", f.failure));
    assert!(!exists("ottosql_ta_clients").await && !exists("ottosql_ta_view").await);
    assert_eq!(count("ottosql_ta_documents").await, 2);
    let keys: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint WHERE conrelid = 'public.ottosql_ta_documents'::regclass AND contype = 'f'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(keys, 0);

    exec("DROP TABLE ottosql_ta_documents, ottosql_ta_plans").await.unwrap();
}

/// An index, a foreign key and a check changed where they're listed, all
/// committed at once: on PostgreSQL the index gains a condition and the check
/// is renamed in place; on MySQL the index is changed in one statement and the
/// check dropped and added again. Writes tables of its own: only with
/// `OTTOSQL_TEST_WRITE=1`, on the server `var` names.
/// Writes to the server, so it only runs with `OTTOSQL_TEST_WRITE=1`, against a
/// test server. Pages come back in the sort asked for, by the column's own
/// type, with the key breaking ties as a number and no row repeated or missed
/// between pages; NULLs go where each server puts them.
async fn sorted_pages(var: &str, driver: Driver) {
    use ottosql::db::browse;
    use ottosql::db::clause::RowsView;

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let exec = |sql: String| {
        let session = session.clone();
        async move {
            match &session {
                db::Session::Postgres(pool) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(drop)
                }
                db::Session::Mysql(pool, _) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(drop)
                }
                db::Session::Sqlite(pool) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(drop)
                }
            }
            .unwrap()
        }
    };
    exec("DROP TABLE IF EXISTS ottosql_sorted".to_owned()).await;
    exec("CREATE TABLE ottosql_sorted (id INT PRIMARY KEY, score INT, grp INT NOT NULL)".to_owned()).await;
    let rows: Vec<String> = (1..=25)
        .map(|n| {
            let score = if n == 7 { "NULL".to_owned() } else { (100 - n).to_string() };
            format!("({n}, {score}, {})", n % 2)
        })
        .collect();
    exec(format!("INSERT INTO ottosql_sorted VALUES {}", rows.join(", "))).await;
    let info = browse::tables(&session)
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.table.name == "ottosql_sorted")
        .unwrap();
    let shape = browse::shape(&session, &info.table, None).await.unwrap();
    let sort = |column: &str, direction: &str| RowsView {
        filter: String::new(),
        order: format!("{column} {direction}"),
    };
    let reader = session.read_only();
    let read = |view: Option<RowsView>, offset, limit| {
        let (reader, info, shape) = (&reader, &info, &shape);
        async move {
            let rows = browse::filtered_page(
                reader,
                &info.table,
                shape,
                &view.unwrap_or_default(),
                offset,
                limit,
                None,
            )
            .await
            .unwrap();
            rows.iter()
                .map(|row| row.iter().map(|v| v.as_deref().map(str::to_owned)).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        }
    };
    let ids = |rows: &[Vec<Option<String>>]| {
        rows.iter().map(|r| r[0].as_deref().unwrap().parse::<u32>().unwrap()).collect::<Vec<_>>()
    };

    // With no sort, the key's order, as numbers.
    let first = read(None, 0, 12).await;
    assert_eq!(ids(&first), (1..=12).collect::<Vec<_>>());

    // By a number, both ways; NULLs first going up on MySQL, going down on PostgreSQL.
    let up = read(Some(sort("score", "ASC")), 0, 25).await;
    let down = read(Some(sort("score", "DESC")), 0, 25).await;
    let (nulls_up, nulls_down) = if driver == Driver::Postgres { (24, 0) } else { (0, 24) };
    assert_eq!(up[nulls_up][1], None, "{up:?}");
    assert_eq!(down[nulls_down][1], None, "{down:?}");
    let known: Vec<u32> = up.iter().filter_map(|r| r[1].as_deref()).map(|v| v.parse().unwrap()).collect();
    assert!(known.is_sorted(), "as numbers: {known:?}");
    assert_eq!(known.first(), Some(&75));

    // Ties run by the key, and pages add up to the whole, with nothing twice.
    let mut paged = Vec::new();
    for page in 0..3 {
        paged.extend(ids(&read(Some(sort("grp", "DESC")), page * 10, 10).await));
    }
    let expected: Vec<u32> = (1..=25).filter(|n| n % 2 == 1).chain((1..=25).filter(|n| n % 2 == 0)).collect();
    assert_eq!(paged, expected);

    // Sorted by the key itself, descending.
    let by_key = read(Some(sort("id", "DESC")), 0, 3).await;
    assert_eq!(ids(&by_key), [25, 24, 23]);

    exec("DROP TABLE ottosql_sorted".to_owned()).await;
    session.close().await;
}

/// Filters and typed sorts as each server reads them: a bare name in the ORDER
/// BY is the table's column, not the text displayed for it, and what the rows
/// write is valid there. Writes, so it runs only with `OTTOSQL_TEST_WRITE=1`.
async fn filtered_pages(var: &str, driver: Driver) {
    use db::browse;
    use db::clause::RowsView;
    use db::query;
    use db::stop::Stop;

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let mut admin = session.console().await.unwrap();
    let setup = [
        "DROP TABLE IF EXISTS ottosql_filtered".to_owned(),
        "CREATE TABLE ottosql_filtered (id INT PRIMARY KEY, name VARCHAR(40), score INT, joined DATE)"
            .to_owned(),
        format!(
            "INSERT INTO ottosql_filtered VALUES {}",
            (1..=120)
                .map(|n| {
                    let name = if n % 3 == 0 { "Scale's Ltd" } else { "growth co" };
                    let score = if n % 10 == 0 { "NULL".to_owned() } else { n.to_string() };
                    format!("({n}, '{}', {score}, '2026-01-{:02}')", name.replace('\'', "''"), n % 28 + 1)
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ];
    for sql in &setup {
        query::run(&mut admin, sql, None).await.unwrap_or_else(|e| panic!("{e:?}"));
    }
    let info = browse::tables(&session)
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.table.name == "ottosql_filtered")
        .unwrap();
    let shape = browse::shape(&session, &info.table, None).await.unwrap();
    let view = |filter: &str, order: &str| RowsView { filter: filter.into(), order: order.into() };
    let reader = session.read_only();
    let ids = |view: RowsView, offset, limit| {
        let (reader, info, shape) = (&reader, &info, &shape);
        async move {
            let rows = browse::filtered_page(reader, &info.table, shape, &view, offset, limit, None)
                .await
                .unwrap_or_else(|f| panic!("{view:?}: {f:?}"));
            rows.iter().map(|r| r[0].as_deref().unwrap().parse::<u32>().unwrap()).collect::<Vec<_>>()
        }
    };
    let count = |filter: &'static str| {
        let (session, reader) = (&session, &reader);
        let table = &info.table;
        async move {
            browse::count_rows(reader, table, filter, &Stop::new(session.clone()))
                .await
                .unwrap_or_else(|f| panic!("{filter}: {f:?}"))
                .unwrap()
        }
    };

    // A bare name sorts by the column's own type: 120, 119 and not 99, 98.
    assert_eq!(ids(view("", "id DESC"), 0, 3).await, [120, 119, 118]);
    assert_eq!(ids(view("", "score DESC, id"), 0, 2).await.len(), 2);
    // An expression, and quoted names, go as written.
    let quoted = if driver == Driver::Postgres { "\"id\" DESC" } else { "`id` DESC" };
    assert_eq!(ids(view("", quoted), 0, 1).await, [120]);
    assert_eq!(ids(view("", "id * -1"), 0, 1).await, [120]);

    // What the rows write, on this server, with its count.
    let like = if driver == Driver::Postgres { "ILIKE" } else { "LIKE" };
    let contains = format!("name {like} '%SCALE%'");
    assert_eq!(ids(view(&contains, ""), 0, 200).await.len(), 40);
    assert_eq!(ids(view("name = 'Scale''s Ltd'", "id DESC"), 0, 2).await, [120, 117]);
    assert_eq!(ids(view("score > 100 AND score <= 103", ""), 0, 10).await, [101, 102, 103]);
    assert_eq!(ids(view("score IS NULL", "id"), 0, 2).await, [10, 20]);
    assert_eq!(ids(view("id BETWEEN 5 AND 6", ""), 0, 10).await, [5, 6]);
    assert_eq!(ids(view("joined BETWEEN '2026-01-02' AND '2026-01-02'", "id"), 0, 2).await, [1, 29]);
    assert_eq!(ids(view("id = 1 OR id = 3", "id DESC"), 0, 10).await, [3, 1]);
    assert_eq!(count("name = 'Scale''s Ltd'").await, 40);
    assert_eq!(count("score IS NULL").await, 12);
    assert_eq!(count("").await, 120);
    // Pages of a filter's rows: nothing repeats or goes missing.
    let mut paged = Vec::new();
    for page in 0..5 {
        paged.extend(ids(view("score IS NOT NULL", "score DESC"), page * 25, 25).await);
    }
    paged.sort_unstable();
    paged.dedup();
    assert_eq!(paged.len(), 108);

    // The server's own words, for what it won't take.
    let bad = browse::filtered_page(&reader, &info.table, &shape, &view("nope = 1", ""), 0, 5, None).await;
    assert!(bad.is_err(), "{bad:?}");

    query::run(&mut admin, "DROP TABLE ottosql_filtered", None).await.unwrap();
}

#[tokio::test]
async fn postgres_filters_and_typed_sorts() {
    filtered_pages("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_filters_and_typed_sorts() {
    filtered_pages("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_filters_and_typed_sorts() {
    filtered_pages("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

/// A slow statement and a page stuck behind a lock both end soon after Stop,
/// which only the server can do. Writes, so it runs only with `OTTOSQL_TEST_WRITE=1`.
async fn stopping(var: &str, driver: Driver, slow: &str, lock: &[&str], unlock: &str) {
    use std::time::{Duration, Instant};

    use db::browse;
    use db::query;
    use db::stop::Stop;

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let ask_soon = |stop: &Stop| {
        let stop = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stop.ask().await
        })
    };
    let mut admin = session.console().await.unwrap();
    for sql in [
        "DROP TABLE IF EXISTS ottosql_stopped",
        "CREATE TABLE ottosql_stopped (id INT PRIMARY KEY)",
        "INSERT INTO ottosql_stopped VALUES (1), (2)",
    ] {
        query::run(&mut admin, sql, None).await.unwrap_or_else(|e| panic!("{e:?}"));
    }
    let info = browse::tables(&session)
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.table.name == "ottosql_stopped")
        .unwrap();
    let shape = browse::shape(&session, &info.table, None).await.unwrap();

    // A statement: the console stays usable, and it's the same connection.
    let mut console = session.console().await.unwrap();
    query::run(&mut console, "CREATE TEMPORARY TABLE ottosql_stop_kept (x INT)", None).await.unwrap();
    let stop = Stop::new(session.clone());
    let asking = ask_soon(&stop);
    let started = Instant::now();
    let result = query::run_stoppable(&mut console, slow, None, &stop).await;
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    asking.await.unwrap().unwrap_or_else(|f| panic!("{f:?}"));
    // MySQL's SLEEP answers 1 when it's cut short, where other statements fail.
    if driver == Driver::Postgres {
        assert!(result.unwrap_err().is_stopped());
    }
    query::run(&mut console, "SELECT * FROM ottosql_stop_kept", None)
        .await
        .unwrap_or_else(|e| panic!("{e:?}"));

    // A page: it waits on the lock until the server is told otherwise.
    for sql in lock {
        query::run(&mut admin, sql, None).await.unwrap_or_else(|e| panic!("{e:?}"));
    }
    let stop = Stop::new(session.clone());
    let asking = ask_soon(&stop);
    let started = Instant::now();
    let page = browse::page(&session, &info.table, &shape, 0, 5, Some(&stop)).await;
    assert!(page.is_err(), "{page:?}");
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    asking.await.unwrap().unwrap_or_else(|f| panic!("{f:?}"));
    query::run(&mut admin, unlock, None).await.unwrap_or_else(|e| panic!("{e:?}"));

    // Stopping one that's ended touches nothing, and the pool still works.
    let late = Stop::new(session.clone());
    let rows = browse::page(&session, &info.table, &shape, 0, 5, Some(&late)).await.unwrap();
    assert_eq!(rows.len(), 2);
    late.ask().await.unwrap();
    assert_eq!(browse::page(&session, &info.table, &shape, 0, 5, None).await.unwrap().len(), 2);

    // A filtered page reads in a transaction of its own: stopping it ends that too,
    // so its connections carry on, more of them than the pool holds.
    let reader = session.read_only();
    let view = ottosql::db::clause::RowsView { filter: "1 = 1".into(), order: String::new() };
    for sql in lock {
        query::run(&mut admin, sql, None).await.unwrap_or_else(|e| panic!("{e:?}"));
    }
    let stop = Stop::new(session.clone());
    let asking = ask_soon(&stop);
    let started = Instant::now();
    let page = browse::filtered_page(&reader, &info.table, &shape, &view, 0, 5, Some(&stop)).await;
    assert!(page.is_err(), "{page:?}");
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    asking.await.unwrap().unwrap_or_else(|f| panic!("{f:?}"));
    query::run(&mut admin, unlock, None).await.unwrap_or_else(|e| panic!("{e:?}"));
    for _ in 0..8 {
        let again = Stop::new(session.clone());
        let rows = browse::filtered_page(&reader, &info.table, &shape, &view, 0, 5, Some(&again)).await;
        assert_eq!(rows.unwrap_or_else(|f| panic!("{f:?}")).len(), 2);
    }
    reader.close().await;

    query::run(&mut admin, "DROP TABLE ottosql_stopped", None).await.unwrap();
}

#[tokio::test]
async fn postgres_stop_ends_a_statement_and_a_page_on_the_server() {
    let lock = ["BEGIN", "LOCK TABLE ottosql_stopped IN ACCESS EXCLUSIVE MODE"];
    stopping("OTTOSQL_TEST_PG_WRITE", Driver::Postgres, "SELECT pg_sleep(30)", &lock, "ROLLBACK").await;
}

#[tokio::test]
async fn mysql_stop_ends_a_statement_and_a_page_on_the_server() {
    stopping(
        "OTTOSQL_TEST_MYSQL",
        Driver::Mysql,
        "SELECT SLEEP(30)",
        &["LOCK TABLES ottosql_stopped WRITE"],
        "UNLOCK TABLES",
    )
    .await;
}

#[tokio::test]
async fn mariadb_stop_ends_a_statement_and_a_page_on_the_server() {
    stopping(
        "OTTOSQL_TEST_MARIADB",
        Driver::Mariadb,
        "SELECT SLEEP(30)",
        &["LOCK TABLES ottosql_stopped WRITE"],
        "UNLOCK TABLES",
    )
    .await;
}

#[tokio::test]
async fn postgres_pages_come_back_sorted() {
    sorted_pages("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_pages_come_back_sorted() {
    sorted_pages("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_pages_come_back_sorted() {
    sorted_pages("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

async fn changes_in_place(var: &str, driver: Driver) {
    use ottosql::db::alter::{self, Alter, ColumnRef, Level, NewCheck, NewIndex, NewKey, Probe};
    use ottosql::db::browse::{self, Dialect};
    use ottosql::db::write::{self, SchemaRun};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let d = session.dialect();
    let setup = [
        "DROP TABLE IF EXISTS ottosql_edits",
        "DROP TABLE IF EXISTS ottosql_regions",
        "CREATE TABLE ottosql_regions (code VARCHAR(20) PRIMARY KEY)",
        "INSERT INTO ottosql_regions VALUES ('eu'), ('us')",
        "CREATE TABLE ottosql_edits (id INT PRIMARY KEY, code VARCHAR(20) NOT NULL, region VARCHAR(20), \
         deleted_at TIMESTAMP NULL, mrr NUMERIC(10,2) NOT NULL DEFAULT 0, \
         CONSTRAINT ottosql_edits_region_fk FOREIGN KEY (region) REFERENCES ottosql_regions (code) ON DELETE SET NULL, \
         CONSTRAINT ottosql_edits_mrr_check CHECK (mrr >= 0))",
        "CREATE INDEX ottosql_edits_code_idx ON ottosql_edits (code)",
        "INSERT INTO ottosql_edits (id, code, region, deleted_at, mrr) VALUES (1, 'a', 'eu', NULL, 10), \
         (2, 'b', 'us', NULL, 20), (3, 'a', NULL, '2026-01-01 00:00:00', 0)",
    ];
    let run = |sql: &str| {
        let sql = sql.to_owned();
        let session = &session;
        async move {
            match session {
                db::Session::Postgres(pool) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(|_| ())
                }
                db::Session::Mysql(pool, _) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(|_| ())
                }
                db::Session::Sqlite(pool) => {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.map(|_| ())
                }
            }
        }
    };
    for sql in setup {
        run(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let tables = browse::tables(&session).await.unwrap();
    let info = tables.iter().find(|t| t.table.name == "ottosql_edits").unwrap();
    let s = ottosql::db::structure::structure(&session, &info.table).await.unwrap();
    let index = s.indexes.iter().find(|i| i.name == "ottosql_edits_code_idx").unwrap();
    assert_eq!(index.plain_columns(), Some(vec![("code".to_owned(), false)]));

    let mut a = Alter::default();
    // The index: on PostgreSQL unique among the rows not deleted ('a' repeats
    // only with a deleted one); MySQL has no conditions, so there it sorts backwards.
    let pg = d == Dialect::Postgres;
    let condition = pg.then(|| "deleted_at IS NULL".to_owned());
    let code = ColumnRef::Existing("code".into());
    a.dropped_indexes.insert(index.name.clone());
    let id = a.next_id();
    a.new_indexes.push(NewIndex {
        id,
        name: index.name.clone(),
        columns: vec![code.clone()],
        descending: if pg { Default::default() } else { [code.clone()].into() },
        unique: pg,
        method: index.method.clone(),
        condition: condition.clone(),
        replaces: Some(index.name.clone()),
        key: false,
        drops_first: Vec::new(),
    });
    // The key: CASCADE now.
    let k = &s.foreign_keys[0];
    a.dropped_keys.insert(alter::key_id(k));
    let id = a.next_id();
    a.new_keys.push(NewKey {
        id,
        name: k.name.clone().unwrap(),
        columns: vec![ColumnRef::Existing("region".into())],
        target: k.target.clone(),
        target_label: k.target_label.clone(),
        target_columns: k.target_columns.clone(),
        target_types: vec!["varchar(20)".into()],
        on_update: k.on_update.clone(),
        on_delete: "CASCADE".into(),
        replaces: Some(alter::key_id(k)),
    });
    // The check: a new name only.
    let c = s.checks.iter().find(|c| c.name.as_deref() == Some("ottosql_edits_mrr_check")).unwrap();
    a.dropped_checks.insert(alter::check_id(c));
    let id = a.next_id();
    a.new_checks.push(NewCheck {
        id,
        name: "ottosql_edits_mrr_positive".into(),
        expression: c.expression.clone(),
        replaces: Some(alter::check_id(c)),
    });
    assert_eq!(a.count(), 3);
    let troubles = alter::troubles(&a, d, session.can(), &s, true);
    assert!(troubles.iter().all(|t| !t.block), "{troubles:#?}");

    // The rows are checked first, read-only.
    for (probe, _) in alter::probes(&a, d, session.can(), &s) {
        let found = alter::probe(&session, &info.table, &probe, &info.label).await;
        assert_eq!(found.level, Level::Ok, "{probe:?}: {}", found.text);
        if let Probe::Covers { .. } = probe {
            assert_eq!(found.short, "✓ covers 2 of 3 rows");
        }
    }
    let plan = alter::plan(&a, d, &info.table, &s).unwrap();
    let sql: Vec<&String> = plan.statements().collect();
    eprintln!("{sql:#?}");
    match d {
        Dialect::Postgres => {
            assert!(
                sql.iter().any(|q| q.contains("RENAME CONSTRAINT \"ottosql_edits_mrr_check\"")),
                "{sql:?}"
            );
            assert!(sql.iter().any(|q| q.ends_with("WHERE (deleted_at IS NULL)")), "{sql:?}");
        }
        _ => {
            assert!(
                sql.iter().any(|q| q.contains(
                    "DROP INDEX `ottosql_edits_code_idx`, ADD INDEX `ottosql_edits_code_idx` (`code` DESC)"
                )),
                "{sql:?}"
            );
            assert!(sql.iter().any(|q| q.contains("DROP CONSTRAINT `ottosql_edits_mrr_check`")), "{sql:?}");
        }
    }
    let schema = SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false };
    write::commit(&session, &[], &[schema]).await.unwrap_or_else(|f| panic!("{:?}\n{plan:#?}", f.failure));

    let after = ottosql::db::structure::structure(&session, &info.table).await.unwrap();
    let index = after.indexes.iter().find(|i| i.name == "ottosql_edits_code_idx").unwrap();
    assert_eq!(index.unique, pg);
    assert_eq!(index.condition, condition, "{index:?}");
    assert_eq!(index.plain_columns(), Some(vec![("code".to_owned(), !pg)]));
    assert_eq!(after.foreign_keys[0].on_delete, "CASCADE");
    let names: Vec<Option<&str>> = after.checks.iter().map(|c| c.name.as_deref()).collect();
    assert!(
        names.contains(&Some("ottosql_edits_mrr_positive"))
            && !names.contains(&Some("ottosql_edits_mrr_check")),
        "{names:?}"
    );
    run("DROP TABLE ottosql_edits").await.unwrap();
    run("DROP TABLE ottosql_regions").await.unwrap();
    session.close().await;
}

#[tokio::test]
async fn postgres_changes_an_index_key_and_check_in_place() {
    changes_in_place("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_changes_an_index_key_and_check_in_place() {
    changes_in_place("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_changes_an_index_key_and_check_in_place() {
    changes_in_place("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

/// The filter panel's Ask, with each of its two guards on its own: the server
/// refuses what the check would have stopped, and the check stops what the server
/// wouldn't have to see.
async fn read_only_on_a_server(
    var: &str,
    driver: Driver,
    schema: &str,
    wipe: &'static str,
    flip: &'static str,
    own: &'static str,
) {
    use ottosql::db::{browse, clause::RowsView, stop::Stop};

    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let run = |session: db::Session, sql: &'static str| async move {
        let mut console = session.console().await.unwrap();
        ottosql::db::query::run(&mut console, sql, Some(100)).await
    };
    let raw = |sql: &'static str| {
        let session = session.clone();
        async move { run(session, sql).await.unwrap_or_else(|e| panic!("{sql}: {e:?}")) }
    };
    let rows = || async {
        raw("SELECT count(*) FROM ottosql_ro_rows").await.rows[0][0].as_deref().map(str::to_owned)
    };

    raw("DROP FUNCTION IF EXISTS ottosql_ro_wipe").await;
    raw("DROP FUNCTION IF EXISTS ottosql_ro_flip").await;
    raw("DROP FUNCTION IF EXISTS ottosql_ro_own").await;
    raw("DROP TABLE IF EXISTS ottosql_ro_rows").await;
    raw("CREATE TABLE ottosql_ro_rows (id int PRIMARY KEY, name varchar(32) NOT NULL)").await;
    raw("INSERT INTO ottosql_ro_rows VALUES (1, 'a'), (2, 'b'), (3, 'c')").await;
    raw(wipe).await;
    raw(flip).await;
    raw(own).await;
    let three = Some("3".to_owned());

    let reader = session.read_only();
    let table = ottosql::db::browse::TableRef {
        schema: Some(schema.to_owned()),
        name: "ottosql_ro_rows".to_owned(),
        is_view: false,
    };

    // The server's guard, with nothing checking the statement first.
    let found = run(reader.as_session().clone(), "SELECT count(*) FROM ottosql_ro_rows").await;
    assert_eq!(found.unwrap().rows[0][0].as_deref(), Some("3"));
    for write in [
        "INSERT INTO ottosql_ro_rows VALUES (4, 'd')",
        "UPDATE ottosql_ro_rows SET name = 'x'",
        "DELETE FROM ottosql_ro_rows",
        "TRUNCATE TABLE ottosql_ro_rows",
        "DROP TABLE ottosql_ro_rows",
        "CREATE TABLE ottosql_ro_more (a int)",
        "SELECT ottosql_ro_wipe()",
    ] {
        let result = run(reader.as_session().clone(), write).await;
        assert!(result.is_err(), "{write}: {result:?}");
    }
    assert_eq!(rows().await, three);

    // The check's guard: the function is never called, as nothing says it only reads.
    let warning = db::values::check(&reader, &table, "rows", "name = 'nope' OR ottosql_ro_wipe() = 1").await;
    assert_eq!(warning.unwrap().text, "No row in rows has name 'nope'.");
    assert_eq!(rows().await, three);

    // The whole path, on what it's for.
    let warning = db::values::check(&reader, &table, "rows", "name = 'nope'").await.unwrap();
    assert_eq!(warning.text, "No row in rows has name 'nope', so this matches no rows.");
    assert_eq!(warning.stored, ["a", "b", "c"]);
    ottosql::db::check::references_text(&reader, &table, 20_000).await.unwrap();
    assert_eq!(rows().await, three);

    // Pressing ↩, as the same function by way of a filter, a sort and a count.
    let shape = browse::shape(&session, &table, None).await.unwrap();
    let view = |filter: &str, order: &str| RowsView { filter: filter.into(), order: order.into() };
    let page = |filter: &'static str, order: &'static str| {
        let (reader, table, shape, view) = (&reader, &table, &shape, &view);
        async move { browse::filtered_page(reader, table, shape, &view(filter, order), 0, 5, None).await }
    };
    for (filter, order) in
        [("ottosql_ro_wipe() = 1", ""), ("id IN (SELECT ottosql_ro_wipe())", ""), ("", "ottosql_ro_wipe()")]
    {
        assert!(page(filter, order).await.is_err(), "{filter} {order}");
        assert_eq!(rows().await, three);
    }
    let stop = Stop::new(session.clone());
    assert!(browse::count_rows(&reader, &table, "ottosql_ro_wipe() = 1", &stop).await.is_err());
    assert_eq!(rows().await, three);

    // With the connections' read-only default switched off by a function of someone's own,
    // on more of them than the pool holds, each read's own transaction still refuses.
    for _ in 0..8 {
        let _ = page("ottosql_ro_flip() = 1", "").await;
    }
    for _ in 0..8 {
        assert!(page("ottosql_ro_wipe() = 1", "").await.is_err());
    }
    assert_eq!(rows().await, three);

    // A function of someone's own that only reads runs, and so do the plain ones.
    assert_eq!(page("ottosql_ro_own() = 1", "").await.unwrap().len(), 3);
    assert_eq!(page("lower(name) = 'a'", "name DESC").await.unwrap().len(), 1);
    reader.close().await;

    // The window's own connections can still write: being read-only doesn't spread.
    raw("DELETE FROM ottosql_ro_rows WHERE id = 3").await;
    assert_eq!(rows().await, Some("2".to_owned()));

    raw("DROP FUNCTION ottosql_ro_wipe").await;
    raw("DROP FUNCTION ottosql_ro_flip").await;
    raw("DROP FUNCTION ottosql_ro_own").await;
    raw("DROP TABLE ottosql_ro_rows").await;
    session.close().await;
}

#[tokio::test]
async fn postgres_ask_only_reads() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    let wipe = "CREATE FUNCTION ottosql_ro_wipe() RETURNS int LANGUAGE plpgsql AS \
                $$ BEGIN DELETE FROM ottosql_ro_rows; RETURN 1; END $$";
    let flip = "CREATE FUNCTION ottosql_ro_flip() RETURNS int LANGUAGE plpgsql AS \
                $$ BEGIN PERFORM set_config('default_transaction_read_only', 'off', false); RETURN 1; END $$";
    let own = "CREATE FUNCTION ottosql_ro_own() RETURNS int LANGUAGE sql AS 'SELECT 1'";
    read_only_on_a_server("OTTOSQL_TEST_PG_WRITE", Driver::Postgres, "public", wipe, flip, own).await;
}

#[tokio::test]
async fn mysql_ask_only_reads() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    let wipe = "CREATE FUNCTION ottosql_ro_wipe() RETURNS int DETERMINISTIC MODIFIES SQL DATA \
                BEGIN DELETE FROM ottosql_ro_rows; RETURN 1; END";
    let flip = "CREATE FUNCTION ottosql_ro_flip() RETURNS int DETERMINISTIC NO SQL \
                BEGIN SET SESSION TRANSACTION READ WRITE; RETURN 1; END";
    let own = "CREATE FUNCTION ottosql_ro_own() RETURNS int DETERMINISTIC NO SQL RETURN 1";
    read_only_on_a_server("OTTOSQL_TEST_MYSQL", Driver::Mysql, "dbsql_test", wipe, flip, own).await;
}

#[tokio::test]
async fn mariadb_ask_only_reads() {
    if std::env::var_os("OTTOSQL_TEST_WRITE").is_none() {
        return;
    }
    let wipe = "CREATE FUNCTION ottosql_ro_wipe() RETURNS int DETERMINISTIC MODIFIES SQL DATA \
                BEGIN DELETE FROM ottosql_ro_rows; RETURN 1; END";
    let flip = "CREATE FUNCTION ottosql_ro_flip() RETURNS int DETERMINISTIC NO SQL \
                BEGIN SET SESSION TRANSACTION READ WRITE; RETURN 1; END";
    let own = "CREATE FUNCTION ottosql_ro_own() RETURNS int DETERMINISTIC NO SQL RETURN 1";
    read_only_on_a_server("OTTOSQL_TEST_MARIADB", Driver::Mariadb, "dbsql_test", wipe, flip, own).await;
}

/// Export (proposal 22) on a server: a table read whole on the read-only
/// connections, written as SQL INSERTs that load back into a copy as it was,
/// and as JSON with numbers, booleans and JSON as themselves. Writes tables of
/// its own, so it runs only with `OTTOSQL_TEST_WRITE=1`.
async fn export_round_trip(var: &str, driver: Driver, schema: &str, columns: &str, values: &str) {
    use ottosql::db::browse::TableRef;
    use ottosql::db::export::{Rows, read};
    use ottosql::export::{Column, Format, Kind, Options, to_text};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let run = |sql: String| {
        let session = session.clone();
        async move {
            let mut console = session.console().await.unwrap();
            db::query::run(&mut console, &sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"))
        }
    };
    for name in ["ottosql_exp", "ottosql_exp_copy"] {
        run(format!("DROP TABLE IF EXISTS {name}")).await;
        run(format!("CREATE TABLE {name} ({columns})")).await;
    }
    let long = "it's a \\ path, \"quoted\"\n".repeat(200);
    run(format!(
        "INSERT INTO ottosql_exp VALUES {}",
        values.replace(
            "LONG",
            &long.replace('\\', if driver != Driver::Postgres { "\\\\" } else { "\\" }).replace('\'', "''")
        )
    ))
    .await;

    let reader = session.read_only();
    let stop = db::stop::Stop::new(reader.as_session().clone());
    let table =
        |name: &str| TableRef { schema: Some(schema.to_owned()), name: name.to_owned(), is_view: false };
    let whole = |name: &str| {
        let (session, reader, stop, table) = (session.clone(), reader.clone(), stop.clone(), table(name));
        async move {
            let shape = db::browse::shape(&session, &table, None).await.unwrap();
            let rows =
                Rows::Table { table, shape: shape.clone(), view: Default::default(), offset: 0, limit: None };
            let mut got = Vec::new();
            read(&reader, &rows, &stop, |row| {
                got.push(row);
                Ok(())
            })
            .await
            .unwrap_or_else(|f| panic!("{f:?}"));
            (shape, got)
        }
    };
    let (shape, rows) = whole("ottosql_exp").await;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().flatten().flatten().any(|v| v == &long), "the long value whole");

    let d = session.dialect();
    let columns: Vec<Column> = shape
        .columns
        .iter()
        .map(|c| Column { name: c.name.clone(), kind: Kind::of(&c.type_name, c.is_binary()) })
        .collect();
    let into = db::browse::TableRef { schema: None, name: "ottosql_exp_copy".into(), is_view: false };
    let options = Options { format: Format::Sql, into: d.identifier(&into.name), ..Default::default() };
    let sql = to_text(&options, d, &columns, &rows);
    run(sql.clone()).await;
    let (_, copied) = whole("ottosql_exp_copy").await;
    assert_eq!(copied, rows, "{sql}");

    let json = to_text(&Options { format: Format::Json, ..Default::default() }, d, &columns, &rows);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap_or_else(|e| panic!("{e}: {json}"));
    // MariaDB's json is longtext, so its value is text.
    let mariadb = matches!(session, db::Session::Mysql(_, db::Flavor::Mariadb));
    assert!(json[0]["id"].is_number() && json[0]["doc"].is_object() != mariadb, "{}", json[0]);

    // Run again, a query that only reads; one whose function writes is refused by the server.
    let mut again = Vec::new();
    let query = Rows::Query { sql: "SELECT id FROM ottosql_exp ORDER BY id".into() };
    read(&reader, &query, &stop, |row| {
        again.push(row);
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(again, [[Some("1".to_owned())], [Some("2".to_owned())]]);
    if driver == Driver::Postgres {
        run("CREATE OR REPLACE FUNCTION ottosql_exp_write() RETURNS int LANGUAGE sql AS \
             'INSERT INTO ottosql_exp (id) VALUES (99) RETURNING 1'"
            .into())
        .await;
        let writes = Rows::Query { sql: "SELECT ottosql_exp_write()".into() };
        let refused = read(&reader, &writes, &stop, |_| Ok(())).await.unwrap_err();
        assert!(refused.message.contains("read-only"), "{refused:?}");
        run("DROP FUNCTION ottosql_exp_write()".into()).await;
    }
    assert_eq!(whole("ottosql_exp").await.1.len(), 2, "nothing was added");

    reader.close().await;
    for name in ["ottosql_exp", "ottosql_exp_copy"] {
        run(format!("DROP TABLE {name}")).await;
    }
    session.close().await;
}

#[tokio::test]
async fn postgres_exports_and_loads_back() {
    export_round_trip(
        "OTTOSQL_TEST_PG_WRITE",
        Driver::Postgres,
        "public",
        "id int PRIMARY KEY, flag boolean, doc jsonb, raw bytea, price numeric(10,2), note text, at timestamptz",
        "(1, true, '{\"b\": [1, 2], \"a\": \"x\"}', '\\x00ff', 499.00, 'LONG', '2026-11-03 10:00:00+00'), \
         (2, NULL, '{}', NULL, NULL, '', NULL)",
    )
    .await;
}

#[tokio::test]
async fn mysql_exports_and_loads_back() {
    export_round_trip(
        "OTTOSQL_TEST_MYSQL",
        Driver::Mysql,
        "dbsql_test",
        "id int PRIMARY KEY, flag tinyint(1), doc json, raw varbinary(8), price decimal(10,2), note text, at datetime(3)",
        "(1, 1, '{\"b\": [1, 2], \"a\": \"x\"}', 0x00FF, 499.00, 'LONG', '2026-11-03 10:00:00.123'), \
         (2, NULL, '{}', NULL, NULL, '', NULL)",
    )
    .await;
}

#[tokio::test]
async fn mariadb_exports_and_loads_back() {
    export_round_trip(
        "OTTOSQL_TEST_MARIADB",
        Driver::Mariadb,
        "dbsql_test",
        "id int PRIMARY KEY, flag tinyint(1), doc json, raw varbinary(8), price decimal(10,2), note text, at datetime(3)",
        "(1, 1, '{\"b\": [1, 2], \"a\": \"x\"}', 0x00FF, 499.00, 'LONG', '2026-11-03 10:00:00.123'), \
         (2, NULL, '{}', NULL, NULL, '', NULL)",
    )
    .await;
}

/// Import (WS-13) on a server: the lookups the checks make, and the write, a
/// transaction that keeps nothing when the server refuses a row (and names
/// it), skips or updates a row already there, and makes a new table. Writes
/// tables of its own, so it runs only with `OTTOSQL_TEST_WRITE=1`.
async fn import_on_a_server(var: &str, driver: Driver, schema: &str, id: &str) {
    use std::sync::atomic::AtomicBool;

    use ottosql::db::browse::TableRef;
    use ottosql::db::import::{Conflict, Load, present, write};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let run = |sql: String| {
        let session = session.clone();
        async move {
            let mut console = session.console().await.unwrap();
            db::query::run(&mut console, &sql, Some(100)).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"))
        }
    };
    for name in ["ottosql_imp_new", "ottosql_imp", "ottosql_imp_plans"] {
        run(format!("DROP TABLE IF EXISTS {name}")).await;
    }
    run("CREATE TABLE ottosql_imp_plans (name varchar(40) PRIMARY KEY)".into()).await;
    run("INSERT INTO ottosql_imp_plans VALUES ('starter'), ('growth')".into()).await;
    run(format!(
        "CREATE TABLE ottosql_imp ({id}, email varchar(255) NOT NULL UNIQUE, plan varchar(40), \
         mrr numeric(10,2) CHECK (mrr >= 0), FOREIGN KEY (plan) REFERENCES ottosql_imp_plans(name))"
    ))
    .await;
    run("INSERT INTO ottosql_imp (email, plan, mrr) VALUES ('grace@mail.dev', 'growth', 149)".into()).await;

    let table =
        |name: &str| TableRef { schema: Some(schema.to_owned()), name: name.to_owned(), is_view: false };
    let reader = session.read_only();
    let asked = vec![vec!["growth".to_owned()], vec!["premium".to_owned()], vec!["it's".to_owned()]];
    let found = present(&reader, &table("ottosql_imp_plans"), &["name".into()], &asked).await.unwrap();
    assert_eq!(found, std::collections::HashSet::from([vec!["growth".to_owned()]]));
    let keys = vec![vec!["grace@mail.dev".to_owned()], vec!["ada@engine.org".to_owned()]];
    let there = present(&reader, &table("ottosql_imp"), &["email".into()], &keys).await.unwrap();
    assert_eq!(there.len(), 1);

    let load = |conflict, rows: &[(u64, &str, &str, &str)]| Load {
        table: table("ottosql_imp"),
        create: None,
        columns: vec!["email".into(), "plan".into(), "mrr".into()],
        key: vec!["email".into()],
        conflict,
        rows: rows
            .iter()
            .map(|(n, e, p, m)| (*n, vec![Some(e.to_string()), Some(p.to_string()), Some(m.to_string())]))
            .collect(),
    };
    let count = || async move {
        let out = run("SELECT count(*) FROM ottosql_imp".into()).await;
        out.rows[0][0].as_deref().unwrap_or_default().to_owned()
    };
    let go = AtomicBool::new(false);
    // The server refuses row 3 (its CHECK) and row 4 (its key): nothing is kept, and each is named.
    for (bad, why) in
        [((3, "b@x.io", "starter", "-1"), "check"), ((3, "b@x.io", "premium", "1"), "foreign key")]
    {
        let refused =
            write(&session, &load(Conflict::Stop, &[(2, "a@x.io", "growth", "10"), bad]), &go, |_| {})
                .await
                .unwrap_err();
        assert_eq!(refused.row, Some(3), "{why}: {refused:?}");
        assert_eq!(count().await, "1", "{why}: a@x.io went too");
    }
    let rows = [(2, "grace@mail.dev", "growth", "999"), (3, "ada@engine.org", "starter", "49")];
    let refused = write(&session, &load(Conflict::Stop, &rows), &go, |_| {}).await.unwrap_err();
    assert_eq!(refused.row, Some(2), "{refused:?}");
    write(&session, &load(Conflict::Skip, &rows), &go, |_| {}).await.unwrap();
    assert_eq!(count().await, "2");
    let mrr = run("SELECT mrr FROM ottosql_imp WHERE email = 'grace@mail.dev'".into()).await;
    assert_eq!(mrr.rows[0][0].as_deref(), Some("149.00"), "skipped");
    write(&session, &load(Conflict::Update, &rows), &go, |_| {}).await.unwrap();
    let mrr = run("SELECT mrr FROM ottosql_imp WHERE email = 'grace@mail.dev'".into()).await;
    assert_eq!(mrr.rows[0][0].as_deref(), Some("999.00"), "updated");
    assert_eq!(count().await, "2");

    // A new table, made in the same go.
    let mut fresh = load(Conflict::Stop, &[(2, "x@y.z", "growth", "1.5")]);
    fresh.table = TableRef { schema: None, name: "ottosql_imp_new".into(), is_view: false };
    fresh.key.clear();
    fresh.create =
        Some("CREATE TABLE ottosql_imp_new (email varchar(255), plan varchar(40), mrr numeric(10,2))".into());
    assert_eq!(write(&session, &fresh, &go, |_| {}).await.unwrap(), 1);
    let out = run("SELECT email, mrr FROM ottosql_imp_new".into()).await;
    assert_eq!(out.rows[0][1].as_deref(), Some("1.50"));

    reader.close().await;
    for name in ["ottosql_imp_new", "ottosql_imp", "ottosql_imp_plans"] {
        run(format!("DROP TABLE {name}")).await;
    }
    session.close().await;
}

#[tokio::test]
async fn postgres_imports_all_or_nothing() {
    let id = "id int GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY";
    import_on_a_server("OTTOSQL_TEST_PG_WRITE", Driver::Postgres, "public", id).await;
}

#[tokio::test]
async fn mysql_imports_all_or_nothing() {
    import_on_a_server(
        "OTTOSQL_TEST_MYSQL",
        Driver::Mysql,
        "dbsql_test",
        "id int AUTO_INCREMENT PRIMARY KEY",
    )
    .await;
}

#[tokio::test]
async fn mariadb_imports_all_or_nothing() {
    import_on_a_server(
        "OTTOSQL_TEST_MARIADB",
        Driver::Mariadb,
        "dbsql_test",
        "id int AUTO_INCREMENT PRIMARY KEY",
    )
    .await;
}

/// Runs each statement of `sql` as the query tab splits it, on one connection,
/// and gives the last one's first value.
async fn run_script(
    console: &mut ottosql::db::query::Console,
    sql: &str,
    d: ottosql::editor::sql::Dialect,
) -> Option<String> {
    let mut last = None;
    for range in ottosql::editor::sql::statements(sql, d) {
        let statement = &sql[range];
        let out = db::query::run(console, statement, Some(100))
            .await
            .unwrap_or_else(|e| panic!("{statement}: {e:?}"));
        last = out.rows.first().and_then(|r| r.first().cloned()).flatten().map(String::from);
    }
    last
}

/// Functions, procedures and sequences, listed and read for their tabs (WS-1,
/// proposal 24), and the SQL their tabs write run back: the definition made
/// again, and each call.
#[tokio::test]
async fn postgres_functions_procedures_and_sequences() {
    use ottosql::db::routines::{self, Kind, Returns};
    use ottosql::editor::sql::Dialect;

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        return;
    }
    let Some((config, password)) = config_from_env("OTTOSQL_TEST_PG_WRITE", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG_WRITE not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let mut console = session.console().await.unwrap();
    let setup = "\
        DROP TABLE IF EXISTS ottosql_rt_t CASCADE;
        DROP FUNCTION IF EXISTS ottosql_rt_tax(numeric, text), ottosql_rt_mrr(bigint), ottosql_rt_mrr(text),
            ottosql_rt_top(integer), ottosql_rt_touch() CASCADE;
        DROP PROCEDURE IF EXISTS ottosql_rt_archive(date, integer);
        DROP SEQUENCE IF EXISTS ottosql_rt_seq;
        CREATE TABLE ottosql_rt_t (id serial PRIMARY KEY, n bigint, updated_at timestamptz);
        CREATE SEQUENCE ottosql_rt_seq START 1000 MINVALUE 1000;
        ALTER TABLE ottosql_rt_t ALTER n SET DEFAULT nextval('ottosql_rt_seq');
        CREATE FUNCTION ottosql_rt_tax(amount numeric, country text DEFAULT 'DE') RETURNS numeric
            LANGUAGE sql IMMUTABLE AS $$ SELECT round(amount * (1 + CASE country WHEN 'DE' THEN 0.19 ELSE 0 END), 2) $$;
        COMMENT ON FUNCTION ottosql_rt_tax(numeric, text) IS 'The gross price';
        CREATE FUNCTION ottosql_rt_mrr(bigint) RETURNS numeric LANGUAGE sql STABLE AS $$ SELECT 1::numeric $$;
        CREATE FUNCTION ottosql_rt_mrr(text) RETURNS numeric LANGUAGE sql STABLE AS $$ SELECT 2::numeric $$;
        CREATE FUNCTION ottosql_rt_top(n integer DEFAULT 10) RETURNS TABLE(id integer, n bigint)
            LANGUAGE sql STABLE AS $$ SELECT t.id, t.n FROM ottosql_rt_t t LIMIT ottosql_rt_top.n $$;
        CREATE FUNCTION ottosql_rt_touch() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN NEW.updated_at := now(); RETURN NEW; END $$;
        CREATE TRIGGER ottosql_rt_touch BEFORE UPDATE ON ottosql_rt_t FOR EACH ROW EXECUTE FUNCTION ottosql_rt_touch();
        CREATE PROCEDURE ottosql_rt_archive(IN before date, INOUT moved integer DEFAULT NULL)
            LANGUAGE plpgsql AS $$ BEGIN moved := 0; END $$;
        INSERT INTO ottosql_rt_t DEFAULT VALUES;";
    run_script(&mut console, setup, Dialect::Postgres).await;

    let list = routines::list(&session).await.unwrap_or_else(|f| panic!("{f:?}"));
    let mine: Vec<(Kind, String)> =
        list.iter().filter(|o| o.name.starts_with("ottosql_rt_")).map(|o| (o.kind, o.title())).collect();
    assert_eq!(
        mine,
        [
            (Kind::Procedure, "ottosql_rt_archive".to_owned()),
            (Kind::Function, "ottosql_rt_mrr(bigint)".to_owned()),
            (Kind::Function, "ottosql_rt_mrr(text)".to_owned()),
            (Kind::Sequence, "ottosql_rt_seq".to_owned()),
            (Kind::Function, "ottosql_rt_tax".to_owned()),
            (Kind::Function, "ottosql_rt_top".to_owned()),
            (Kind::Function, "ottosql_rt_touch".to_owned()),
        ],
        "the serial column's own sequence is left out"
    );
    let find = |name: &str| list.iter().find(|o| o.title() == name).unwrap().clone();

    let tax = routines::routine(&session, &find("ottosql_rt_tax")).await.unwrap_or_else(|f| panic!("{f:?}"));
    assert_eq!(
        tax.args.iter().map(|a| (a.name.as_str(), a.mode, a.default.as_deref())).collect::<Vec<_>>(),
        [("amount", "IN", None), ("country", "IN", Some("'DE'::text"))]
    );
    assert_eq!(tax.returns, Returns::Type("numeric".into()));
    assert!(
        tax.facts.contains(&("Volatility", "immutable".into()))
            && tax.facts.contains(&("Comment", "The gross price".into())),
        "{:?}",
        tax.facts
    );
    assert!(
        tax.definition.as_deref().unwrap().starts_with("CREATE OR REPLACE FUNCTION public.ottosql_rt_tax(")
    );
    let call = tax.call.clone().unwrap();
    assert_eq!(call.sql, "SELECT ottosql_rt_tax(amount => NULL, country => 'DE'::text);");
    // Made again from Open in SQL tab's SQL, unchanged; then called, the NULL typed over.
    run_script(&mut console, tax.open_sql.as_deref().unwrap(), Dialect::Postgres).await;
    let mut typed = call.sql.clone();
    typed.replace_range(call.first.unwrap(), "100");
    assert_eq!(run_script(&mut console, &typed, Dialect::Postgres).await.as_deref(), Some("119.00"));

    let top = routines::routine(&session, &find("ottosql_rt_top")).await.unwrap();
    assert_eq!(
        top.returns,
        Returns::Table(vec![("id".into(), "integer".into()), ("n".into(), "bigint".into())])
    );
    assert_eq!(top.call.as_ref().unwrap().sql, "SELECT * FROM ottosql_rt_top(n => 10);");
    assert_eq!(
        run_script(&mut console, &top.call.unwrap().sql, Dialect::Postgres).await.as_deref(),
        Some("1")
    );

    let touch = routines::routine(&session, &find("ottosql_rt_touch")).await.unwrap();
    assert_eq!(touch.call, None, "a trigger's function can't be called");
    assert_eq!(
        touch.used_by.iter().map(|t| (t.name.as_str(), t.label.as_str())).collect::<Vec<_>>(),
        [("ottosql_rt_touch", "ottosql_rt_t")]
    );

    let archive = routines::routine(&session, &find("ottosql_rt_archive")).await.unwrap();
    assert_eq!(archive.returns, Returns::Nothing);
    let call = archive.call.unwrap().sql;
    assert_eq!(call, "CALL ottosql_rt_archive(before => NULL, moved => NULL::integer);");
    assert_eq!(run_script(&mut console, &call, Dialect::Postgres).await.as_deref(), Some("0"));

    let seq = routines::sequence(&session, &find("ottosql_rt_seq")).await.unwrap_or_else(|f| panic!("{f:?}"));
    assert_eq!(seq.next, Some(1001), "the row inserted took 1000");
    assert!(
        seq.ddl.contains("START WITH 1000")
            && seq.ddl.contains("MINVALUE 1000")
            && seq.ddl.contains("NO MAXVALUE"),
        "{}",
        seq.ddl
    );
    assert_eq!(seq.used_by.iter().map(|u| u.label.as_str()).collect::<Vec<_>>(), ["ottosql_rt_t.n"]);

    run_script(
        &mut console,
        "DROP TABLE ottosql_rt_t CASCADE; DROP FUNCTION ottosql_rt_tax(numeric, text), ottosql_rt_mrr(bigint), \
         ottosql_rt_mrr(text), ottosql_rt_top(integer), ottosql_rt_touch(); DROP PROCEDURE ottosql_rt_archive(date, integer); \
         DROP SEQUENCE ottosql_rt_seq;",
        Dialect::Postgres,
    )
    .await;
}

/// MySQL's: read with SHOW CREATE, made again from Open in SQL tab's DROP and
/// CREATE (its BEGIN … END body one statement, as the query tab splits it),
/// and called, a procedure's OUT argument read back.
#[tokio::test]
async fn mysql_functions_and_procedures() {
    functions_and_procedures_on("OTTOSQL_TEST_MYSQL").await;
}

#[tokio::test]
async fn mariadb_functions_and_procedures() {
    functions_and_procedures_on("OTTOSQL_TEST_MARIADB").await;
}

async fn functions_and_procedures_on(var: &str) {
    use ottosql::db::routines::{self, Kind, Returns};
    use ottosql::editor::sql::Dialect;

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        return;
    }
    let Some((config, password)) = config_from_env(var, mysql_kind(var)) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let mut console = session.console().await.unwrap();
    let setup = "\
        DROP FUNCTION IF EXISTS ottosql_rt_tax;
        DROP PROCEDURE IF EXISTS ottosql_rt_archive;
        CREATE FUNCTION ottosql_rt_tax(amount DECIMAL(10,2), country CHAR(2)) RETURNS DECIMAL(10,2)
            DETERMINISTIC COMMENT 'The gross price'
        BEGIN
            DECLARE rate DECIMAL(4,2);
            SET rate = CASE country WHEN 'DE' THEN 0.19 ELSE 0 END;
            RETURN ROUND(amount * (1 + rate), 2);
        END;
        CREATE PROCEDURE ottosql_rt_archive(IN cutoff DATE, OUT moved INT) READS SQL DATA
        BEGIN
            IF cutoff IS NULL THEN SET moved = 0; ELSE SET moved = 1; END IF;
        END;";
    run_script(&mut console, setup, Dialect::Mysql).await;

    let list = routines::list(&session).await.unwrap_or_else(|f| panic!("{f:?}"));
    let mine: Vec<(Kind, &str)> = list
        .iter()
        .filter(|o| o.name.starts_with("ottosql_rt_"))
        .map(|o| (o.kind, o.label.as_str()))
        .collect();
    assert_eq!(mine, [(Kind::Procedure, "ottosql_rt_archive"), (Kind::Function, "ottosql_rt_tax")]);
    let find = |name: &str| list.iter().find(|o| o.label == name).unwrap().clone();

    let tax = routines::routine(&session, &find("ottosql_rt_tax")).await.unwrap_or_else(|f| panic!("{f:?}"));
    assert_eq!(
        tax.args.iter().map(|a| (a.name.as_str(), a.type_name.as_str())).collect::<Vec<_>>(),
        [("amount", "decimal(10,2)"), ("country", "char(2)")]
    );
    assert_eq!(tax.returns, Returns::Type("decimal(10,2)".into()));
    assert!(tax.facts.contains(&("Deterministic", "yes".into())), "{:?}", tax.facts);
    assert!(tax.definition.as_deref().unwrap().starts_with("CREATE DEFINER="));
    let open = tax.open_sql.clone().unwrap();
    // Defined by this account, so nothing to say about whose rights it runs with.
    assert!(open.starts_with("DROP FUNCTION IF EXISTS ottosql_rt_tax;\nCREATE FUNCTION"), "{open}");
    assert_eq!(ottosql::editor::sql::statements(&open, Dialect::Mysql).len(), 2, "the body stays whole");
    run_script(&mut console, &open, Dialect::Mysql).await;
    let call = tax.call.unwrap();
    assert_eq!(call.sql, "SELECT ottosql_rt_tax(/* amount */ NULL, /* country */ NULL);");
    let typed = call.sql.replacen("NULL", "100", 1).replacen("NULL", "'DE'", 1);
    assert_eq!(run_script(&mut console, &typed, Dialect::Mysql).await.as_deref(), Some("119.00"));

    let archive = routines::routine(&session, &find("ottosql_rt_archive")).await.unwrap();
    let call = archive.call.unwrap().sql;
    assert_eq!(call, "CALL ottosql_rt_archive(/* cutoff */ NULL, @moved);\nSELECT @moved;");
    assert_eq!(run_script(&mut console, &call, Dialect::Mysql).await.as_deref(), Some("0"));
    run_script(&mut console, &archive.open_sql.unwrap(), Dialect::Mysql).await;

    run_script(
        &mut console,
        "DROP FUNCTION ottosql_rt_tax; DROP PROCEDURE ottosql_rt_archive;",
        Dialect::Mysql,
    )
    .await;
}

/// Every function, procedure and sequence on a server, read for its tab. Only
/// reads, so it runs against `OTTOSQL_TEST_PG`, which may have real data.
async fn reads_every_routine(var: &str, driver: Driver) {
    use ottosql::db::routines::{self, Kind};

    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let list = routines::list(&session).await.unwrap_or_else(|f| panic!("{f:?}"));
    let mut read = 0;
    for object in list.iter().filter(|o| !o.name.starts_with("ottosql_")) {
        match object.kind {
            Kind::Sequence => {
                routines::sequence(&session, object)
                    .await
                    .unwrap_or_else(|f| panic!("{}: {f:?}", object.title()));
            }
            _ => {
                let r = routines::routine(&session, object)
                    .await
                    .unwrap_or_else(|f| panic!("{}: {f:?}", object.title()));
                // Each call it writes is one statement, as the query tab splits it.
                if let Some(call) = r.call {
                    let d = session.dialect();
                    let n = ottosql::editor::sql::statements(&call.sql, d).len();
                    assert!(n >= 1, "{}", call.sql);
                }
            }
        }
        read += 1;
    }
    let count = |k: Kind| list.iter().filter(|o| o.kind == k).count();
    eprintln!(
        "{var}: read {read} of {} ({} functions, {} procedures, {} sequences)",
        list.len(),
        count(Kind::Function),
        count(Kind::Procedure),
        count(Kind::Sequence)
    );
    session.close().await;
}

#[tokio::test]
async fn postgres_reads_every_routine() {
    reads_every_routine("OTTOSQL_TEST_PG", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_reads_every_routine() {
    reads_every_routine("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_reads_every_routine() {
    reads_every_routine("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

/// MariaDB's own: its types read as text in the grid, a vector (11.7 and
/// later) by VEC_ToText; its sequences listed as sequences, not tables, and
/// read for their tab; a table with system versioning listed and read.
/// Writes, so it runs only with `OTTOSQL_TEST_WRITE=1`.
#[tokio::test]
async fn mariadb_types_sequences_and_versioned_tables() {
    use ottosql::db::browse;

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        return;
    }
    let Some((config, password)) = config_from_env("OTTOSQL_TEST_MARIADB", Driver::Mariadb) else {
        eprintln!("OTTOSQL_TEST_MARIADB not set; skipping");
        return;
    };
    let (session, probe) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    assert_eq!(session.server(), "MariaDB");
    let run = |sql: String| {
        let session = session.clone();
        async move {
            let mut console = session.console().await.unwrap();
            db::query::run(&mut console, &sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"))
        }
    };
    let version: Vec<u32> =
        probe.server.trim_start_matches("MariaDB ").split('.').map(|n| n.parse().unwrap_or(0)).collect();
    let vectors = version.as_slice() >= [11, 7].as_slice();
    run("DROP TABLE IF EXISTS ottosql_maria_types, ottosql_maria_versioned, ottosql_maria_numbered".into())
        .await;
    run("DROP SEQUENCE IF EXISTS ottosql_maria_seq, ottosql_maria_cached, ottosql_maria_copy".into()).await;
    let (vector, vector_value) =
        if vectors { (", v vector(2)", ", VEC_FromText('[1,2.5]')") } else { ("", "") };
    run(format!("CREATE TABLE ottosql_maria_types (id int PRIMARY KEY, u uuid, ip inet6, j json{vector})"))
        .await;
    run(format!(
        "INSERT INTO ottosql_maria_types VALUES \
         (1, 'a1b2c3d4-0000-1111-2222-333344445555', '::1', '{{\"a\": 1}}'{vector_value})"
    ))
    .await;
    run("CREATE SEQUENCE ottosql_maria_seq START WITH 100 INCREMENT BY 5 NOCACHE".into()).await;
    run("CREATE SEQUENCE ottosql_maria_cached".into()).await;
    run("CREATE TABLE ottosql_maria_numbered \
         (id bigint DEFAULT (NEXT VALUE FOR ottosql_maria_seq) PRIMARY KEY, note text)"
        .into())
    .await;
    run("CREATE TABLE ottosql_maria_versioned (id int PRIMARY KEY, name text) WITH SYSTEM VERSIONING".into())
        .await;
    run("INSERT INTO ottosql_maria_versioned VALUES (1, 'one')".into()).await;

    let tables = browse::tables(&session).await.unwrap();
    let find = |name: &str| tables.iter().find(|t| t.table.name == name).map(|t| t.table.clone());
    assert!(find("ottosql_maria_seq").is_none(), "a sequence isn't a table");
    let types = find("ottosql_maria_types").unwrap();
    let shape = browse::shape(&session, &types, None).await.unwrap();
    let rows = browse::page(&session, &types, &shape, 0, 10, None).await.unwrap();
    let mut expected =
        vec![Some("1"), Some("a1b2c3d4-0000-1111-2222-333344445555"), Some("::1"), Some("{\"a\": 1}")];
    if vectors {
        expected.push(Some("[1,2.5]"));
    }
    let row: Vec<Option<&str>> = rows[0].iter().take(expected.len()).map(|v| v.as_deref()).collect();
    assert_eq!(row, expected);
    // The json column's check is its own, in its line.
    let s = db::structure::structure(&session, &types).await.unwrap();
    assert_eq!(s.checks.len(), 1);
    assert!(s.checks[0].in_column && s.checks[0].expression == "json_valid(`j`)", "{:?}", s.checks);
    assert!(s.lines_of(db::structure::Item::Check(0)).next().is_some(), "{}", s.ddl);

    // Its sequences are listed as sequences, and read for their tab.
    use db::routines::Kind;
    let listed = db::routines::list(&session).await.unwrap_or_else(|f| panic!("{f:?}"));
    let seq = listed.iter().find(|o| o.name == "ottosql_maria_seq").expect("listed").clone();
    assert_eq!((seq.kind, seq.label.as_str()), (Kind::Sequence, "ottosql_maria_seq"));
    let read = db::routines::sequence(&session, &seq).await.unwrap_or_else(|f| panic!("{f:?}"));
    assert_eq!((read.type_name.as_str(), read.next), ("bigint", Some(100)));
    assert!(read.facts.contains(&("Step", "5".into())), "{:?}", read.facts);
    assert_eq!(read.used_by.len(), 1, "{:?}", read.used_by);
    assert_eq!(read.used_by[0].label, "ottosql_maria_numbered.id");
    assert!(read.used_by[0].default.starts_with("nextval("), "{}", read.used_by[0].default);
    assert!(
        read.ddl.starts_with("CREATE SEQUENCE `ottosql_maria_seq`\n    start with 100\n"),
        "{}",
        read.ddl
    );
    assert!(read.ddl.ends_with(';'), "{}", read.ddl);
    assert_eq!(read.source, "from SHOW CREATE SEQUENCE");
    // Laid out a clause to a line, it still runs.
    run(read.ddl.replace("`ottosql_maria_seq`", "`ottosql_maria_copy`")).await;
    run("DROP SEQUENCE ottosql_maria_copy".into()).await;
    // A cached one hands out a lot at a time, so its next value isn't known.
    run("SELECT NEXTVAL(ottosql_maria_cached)".into()).await;
    let cached = listed.iter().find(|o| o.name == "ottosql_maria_cached").expect("listed");
    let read = db::routines::sequence(&session, cached).await.unwrap_or_else(|f| panic!("{f:?}"));
    assert_eq!(read.next, None);
    assert!(read.facts.contains(&("Next not cached", "1,001".into())), "{:?}", read.facts);
    run("DROP SEQUENCE ottosql_maria_cached".into()).await;
    let gone = db::routines::sequence(&session, cached).await.unwrap_err();
    assert_eq!(gone.message, "ottosql_maria_cached isn't there any more");

    let versioned = find("ottosql_maria_versioned").unwrap();
    let shape = browse::shape(&session, &versioned, None).await.unwrap();
    let rows = browse::page(&session, &versioned, &shape, 0, 10, None).await.unwrap();
    assert_eq!(rows[0][..2], [Some("1".into()), Some("one".into())]);

    run("DROP TABLE ottosql_maria_types, ottosql_maria_versioned, ottosql_maria_numbered".into()).await;
    run("DROP SEQUENCE ottosql_maria_seq".into()).await;
    session.close().await;
}

/// The AI's schema mark holds while only rows change, and moves with the
/// schema: a new index, column or foreign key, a dropped index. Writes, so only
/// with `OTTOSQL_TEST_WRITE=1`, in a database of its own (`ottosql_mark`), where
/// no other test is changing tables as it reads (2026-12-11).
async fn schema_mark_round_trip(var: &str, driver: Driver) {
    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    async fn exec(session: &db::Session, sql: &str) {
        let safe = sqlx::AssertSqlSafe(sql.to_owned());
        match session {
            db::Session::Postgres(pool) => sqlx::raw_sql(safe).execute(pool).await.map(drop),
            db::Session::Mysql(pool, _) => sqlx::raw_sql(safe).execute(pool).await.map(drop),
            db::Session::Sqlite(_) => unreachable!(),
        }
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let postgres = driver == Driver::Postgres;
    let (admin, _) = db::open(&config, Some(password.clone())).await.unwrap_or_else(|f| panic!("{f:?}"));
    let drop_database = if postgres {
        "DROP DATABASE IF EXISTS ottosql_mark WITH (FORCE)"
    } else {
        "DROP DATABASE IF EXISTS ottosql_mark"
    };
    exec(&admin, drop_database).await;
    exec(&admin, "CREATE DATABASE ottosql_mark").await;
    let mut own = config.clone();
    own.server.database = "ottosql_mark".into();
    let (session, _) = db::open(&own, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    exec(&session, "CREATE TABLE ottosql_mark (id INT PRIMARY KEY, name VARCHAR(20))").await;
    exec(&session, "CREATE TABLE ottosql_mark_child (id INT PRIMARY KEY, parent INT)").await;
    exec(&session, "CREATE INDEX ottosql_mark_child_parent ON ottosql_mark_child (parent)").await;
    let mark = || async { db::check::schema_mark(&session).await.unwrap_or_else(|f| panic!("{f:?}")) };
    let first = mark().await;
    assert!(first.is_some(), "{var}");
    assert_eq!(mark().await, first, "{var}: read twice");
    exec(&session, "INSERT INTO ottosql_mark VALUES (1, 'a'), (2, 'b')").await;
    exec(&session, if postgres { "ANALYZE ottosql_mark" } else { "ANALYZE TABLE ottosql_mark" }).await;
    assert_eq!(mark().await, first, "{var}: rows and ANALYZE");
    let drop_index = if postgres {
        "DROP INDEX ottosql_mark_name"
    } else {
        "DROP INDEX ottosql_mark_name ON ottosql_mark"
    };
    for change in [
        "CREATE INDEX ottosql_mark_name ON ottosql_mark (name)",
        "ALTER TABLE ottosql_mark ADD COLUMN note VARCHAR(10)",
        // On a column that has an index already, so only the key is new.
        "ALTER TABLE ottosql_mark_child ADD CONSTRAINT ottosql_mark_fk FOREIGN KEY (parent) REFERENCES ottosql_mark (id)",
        drop_index,
    ] {
        let before = mark().await;
        exec(&session, change).await;
        assert_ne!(mark().await, before, "{var}: {change}");
    }
    session.close().await;
    exec(&admin, drop_database).await;
    admin.close().await;
}

#[tokio::test]
async fn postgres_schema_mark_moves_with_the_schema() {
    schema_mark_round_trip("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_schema_mark_moves_with_the_schema() {
    schema_mark_round_trip("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_schema_mark_moves_with_the_schema() {
    schema_mark_round_trip("OTTOSQL_TEST_MARIADB", mysql_kind("OTTOSQL_TEST_MARIADB")).await;
}

/// A new table (2026-12-12), as its tab makes one, created on each server: its
/// id numbered by the database, a key to another table, a unique and a plain
/// index, a check and a comment, all in one commit.
#[tokio::test]
async fn postgres_creates_a_new_table() {
    new_table_on("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_creates_a_new_table() {
    new_table_on("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_creates_a_new_table() {
    new_table_on("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

async fn new_table_on(var: &str, driver: Driver) {
    use std::collections::BTreeSet;

    use ottosql::db::alter::{self, Alter, ColumnRef, NewCheck, NewColumn, NewIndex, NewKey, NewTable};
    use ottosql::db::browse::{self, TableRef};
    use ottosql::db::write::{self, SchemaRun};

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let exec = |sql: &str| {
        let (session, sql) = (session.clone(), sql.to_owned());
        async move {
            let sql = sqlx::AssertSqlSafe(sql);
            match &session {
                db::Session::Postgres(pool) => sqlx::raw_sql(sql).execute(pool).await.map(|_| ()),
                db::Session::Mysql(pool, _) => sqlx::raw_sql(sql).execute(pool).await.map(|_| ()),
                db::Session::Sqlite(pool) => sqlx::raw_sql(sql).execute(pool).await.map(|_| ()),
            }
        }
    };
    for sql in [
        "DROP TABLE IF EXISTS ottosql_new_attempt",
        "DROP TABLE IF EXISTS ottosql_new_exam",
        "CREATE TABLE ottosql_new_exam (id bigint PRIMARY KEY)",
        "INSERT INTO ottosql_new_exam (id) VALUES (7)",
    ] {
        exec(sql).await.unwrap_or_else(|e| panic!("{var}: {sql}: {e}"));
    }
    let dialect = session.dialect();
    let tables = browse::tables(&session).await.unwrap();
    let exam = tables.iter().find(|t| t.table.name == "ottosql_new_exam").unwrap().clone();

    // As the tab builds it.
    let mut a = Alter::default();
    a.create = Some(NewTable { name: "ottosql_new_attempt".into(), ..NewTable::default() });
    let column = |a: &mut Alter,
                  name: &str,
                  type_name: &str,
                  nullable: bool,
                  default: Option<&str>,
                  comment: Option<&str>| {
        let id = a.next_id();
        a.added.push(NewColumn {
            id,
            name: name.into(),
            type_name: type_name.into(),
            nullable,
            default: default.map(str::to_owned),
            comment: comment.map(str::to_owned),
        });
        id
    };
    let id = column(&mut a, "id", "bigint", false, None, None);
    let exam_id = column(&mut a, "exam_id", "bigint", false, None, None);
    let started = column(&mut a, "started_at", "timestamp", false, Some("CURRENT_TIMESTAMP"), None);
    let score = column(&mut a, "score", "numeric(5,2)", true, None, Some("out of 100"));
    let code = column(&mut a, "code", "varchar(20)", true, None, None);
    {
        let t = a.create.as_mut().unwrap();
        t.primary = vec![id];
        t.numbered = Some(id);
    }
    let key = a.next_id();
    a.new_keys.push(NewKey {
        id: key,
        name: String::new(),
        columns: vec![ColumnRef::Added(exam_id)],
        target: exam.table.clone(),
        target_label: exam.label.clone(),
        target_columns: vec!["id".into()],
        target_types: vec!["bigint".into()],
        on_update: "NO ACTION".into(),
        on_delete: "CASCADE".into(),
        replaces: None,
    });
    let check = a.next_id();
    a.new_checks.push(NewCheck {
        id: check,
        name: String::new(),
        expression: "score BETWEEN 0 AND 100".into(),
        replaces: None,
    });
    for (columns, unique, key) in
        [(vec![exam_id, started], true, false), (vec![score], false, false), (vec![code], true, true)]
    {
        let index = a.next_id();
        a.new_indexes.push(NewIndex {
            id: index,
            name: String::new(),
            columns: columns.into_iter().map(ColumnRef::Added).collect(),
            descending: BTreeSet::new(),
            unique,
            method: None,
            condition: None,
            replaces: None,
            key,
            drops_first: Vec::new(),
        });
    }
    let made = TableRef { name: "ottosql_new_attempt".into(), ..exam.table.clone() };
    let empty = ottosql::db::structure::Structure::default();
    let can = session.can();
    assert!(alter::troubles(&a, dialect, can, &empty, false).iter().all(|t| !t.block), "{var}");
    let plan = alter::plan(&a, dialect, &made, &empty).unwrap();
    let run = SchemaRun { statements: plan.statements().cloned().collect(), rebuild: false };
    write::commit(&session, &[], &[run])
        .await
        .unwrap_or_else(|f| panic!("{var}: {:?}\n{plan:#?}", f.failure));

    // What the server has now.
    let s = ottosql::db::structure::structure(&session, &made).await.unwrap_or_else(|f| panic!("{f:?}"));
    let names: Vec<&str> = s.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "exam_id", "started_at", "score", "code"], "{var}");
    let first = &s.columns[0];
    assert!(first.primary_key && first.automatic.is_some(), "{var}: {first:?}");
    assert!(!s.columns[1].nullable && s.columns[3].nullable, "{var}");
    assert_eq!(s.columns[3].comment.as_deref(), Some("out of 100"), "{var}");
    assert_eq!(s.foreign_keys.len(), 1, "{var}");
    let fk = &s.foreign_keys[0];
    assert_eq!(
        (fk.columns.as_slice(), fk.target.name.as_str(), fk.on_delete.as_str()),
        (&["exam_id".to_owned()][..], "ottosql_new_exam", "CASCADE"),
        "{var}"
    );
    assert!(
        s.checks.iter().any(|c| c.name.as_deref() == Some("ottosql_new_attempt_score_check")),
        "{var}: {:?}",
        s.checks
    );
    let indexes: Vec<(&str, bool)> = s.indexes.iter().map(|i| (i.name.as_str(), i.unique)).collect();
    for wanted in [
        ("ottosql_new_attempt_exam_id_started_at_key", true),
        ("ottosql_new_attempt_score_idx", false),
        ("ottosql_new_attempt_code_key", true),
    ] {
        assert!(indexes.contains(&wanted), "{var}: {wanted:?} in {indexes:?}");
    }
    // The id numbers itself, and the check and key hold.
    exec(
        "INSERT INTO ottosql_new_attempt (exam_id, started_at, score) \
         VALUES (7, '2026-01-01 10:00:00', 50), (7, '2026-01-01 11:00:00', 90.5)",
    )
    .await
    .unwrap_or_else(|e| panic!("{var}: {e}"));
    let late = "INSERT INTO ottosql_new_attempt (exam_id, started_at, score) VALUES";
    assert!(exec(&format!("{late} (7, '2026-01-02 10:00:00', 101)")).await.is_err(), "{var}: the check");
    assert!(exec(&format!("{late} (8, '2026-01-03 10:00:00', 1)")).await.is_err(), "{var}: the key");
    assert!(exec(&format!("{late} (7, '2026-01-01 10:00:00', 1)")).await.is_err(), "{var}: the unique index");
    let ids: Vec<i64> = match &session {
        db::Session::Postgres(pool) => sqlx::query_scalar("SELECT id FROM ottosql_new_attempt ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap(),
        db::Session::Mysql(pool, _) => sqlx::query_scalar("SELECT id FROM ottosql_new_attempt ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap(),
        db::Session::Sqlite(_) => unreachable!(),
    };
    assert_eq!(ids.len(), 2, "{var}: {ids:?}");
    assert!(ids[0] < ids[1], "{var}: numbered {ids:?}");
    for sql in ["DROP TABLE ottosql_new_attempt", "DROP TABLE ottosql_new_exam"] {
        exec(sql).await.unwrap();
    }
    session.close().await;
}

/// A check that runs past its time limit says so, and lets the change commit: it doesn't block
/// it, or say the values don't convert. The table is held by another connection, so every check
/// waits out its 15 s, as one on a big table would. Writes, so it only runs with
/// `OTTOSQL_TEST_WRITE=1`; it makes and drops its own two tables.
#[tokio::test]
async fn postgres_checks_out_of_time_dont_block() {
    checks_out_of_time_dont_block_on("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_checks_out_of_time_dont_block() {
    checks_out_of_time_dont_block_on("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_checks_out_of_time_dont_block() {
    checks_out_of_time_dont_block_on("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}

async fn checks_out_of_time_dont_block_on(var: &str, driver: Driver) {
    use ottosql::db::alter::{self, Level, Probe};
    use ottosql::db::browse;

    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let postgres = matches!(session, db::Session::Postgres(_));
    let (number, int) = if postgres { ("numeric(10,2)", "integer") } else { ("decimal(10,2)", "int") };
    let setup = [
        "DROP TABLE IF EXISTS ottosql_slow".to_owned(),
        "DROP TABLE IF EXISTS ottosql_slow_parent".to_owned(),
        "CREATE TABLE ottosql_slow_parent (id integer PRIMARY KEY)".to_owned(),
        "INSERT INTO ottosql_slow_parent VALUES (1), (2)".to_owned(),
        format!(
            "CREATE TABLE ottosql_slow (id integer PRIMARY KEY, parent_id integer, total {number}, note text)"
        ),
        "INSERT INTO ottosql_slow VALUES (1, 1, 19.99, 'a'), (2, 2, 100.00, NULL)".to_owned(),
    ];
    // Another connection holds the table until it's let go.
    let (mut holder, lock, unlock) = match &session {
        db::Session::Postgres(pool) => {
            let mut c = pool.acquire().await.unwrap().detach();
            for sql in &setup {
                sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone())).execute(&mut c).await.unwrap();
            }
            (Holder::Pg(c), "BEGIN; LOCK TABLE ottosql_slow IN ACCESS EXCLUSIVE MODE", "ROLLBACK")
        }
        db::Session::Mysql(pool, _) => {
            let mut c = pool.acquire().await.unwrap().detach();
            for sql in &setup {
                sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone())).execute(&mut c).await.unwrap();
            }
            (Holder::My(c), "LOCK TABLES ottosql_slow WRITE", "UNLOCK TABLES")
        }
        db::Session::Sqlite(_) => unreachable!(),
    };
    holder.run(lock).await;

    let tables = browse::tables(&session).await.unwrap();
    let table = tables.iter().find(|t| t.table.name == "ottosql_slow").unwrap().table.clone();
    let parent = tables.iter().find(|t| t.table.name == "ottosql_slow_parent").unwrap().table.clone();
    let probes = [
        Probe::Type { column: "total".into(), from: number.into(), to: int.into() },
        Probe::NotNull { column: "note".into() },
        Probe::Unique { columns: vec!["parent_id".into()], condition: None },
        Probe::Covers { condition: "total > 0".into() },
        Probe::Key { columns: vec!["parent_id".into()], target: parent, target_columns: vec!["id".into()] },
        Probe::Check { expression: "total >= 0".into() },
    ];
    let started = std::time::Instant::now();
    let found = futures_util::future::join_all(
        probes.iter().map(|p| alter::probe(&session, &table, p, "ottosql_slow")),
    )
    .await;
    let waited = started.elapsed();
    holder.run(unlock).await;
    holder.close().await;

    for (probe, f) in probes.iter().zip(&found) {
        eprintln!("{probe:?}: {:?} {} | {}", f.level, f.short, f.text);
    }
    assert!(waited >= std::time::Duration::from_secs(14), "every check waited out its limit: {waited:?}");
    for (probe, f) in probes.iter().zip(&found) {
        assert_eq!(f.level, Level::Warn, "{probe:?}: {}", f.text);
        assert_eq!(f.short, "! not checked", "{probe:?}: {}", f.text);
        assert!(
            f.text.starts_with("Not checked: reading the rows took longer than 15 s."),
            "{probe:?}: {}",
            f.text
        );
    }
    assert!(
        found[0].text.contains("The database refuses a value that doesn't convert to"),
        "{}",
        found[0].text
    );

    for sql in ["DROP TABLE ottosql_slow", "DROP TABLE ottosql_slow_parent"] {
        match &session {
            db::Session::Postgres(pool) => sqlx::raw_sql(sql).execute(pool).await.map(|_| ()),
            db::Session::Mysql(pool, _) => sqlx::raw_sql(sql).execute(pool).await.map(|_| ()),
            db::Session::Sqlite(_) => unreachable!(),
        }
        .unwrap();
    }
}

/// A connection of its own, holding a table for a test.
enum Holder {
    Pg(sqlx::PgConnection),
    My(sqlx::MySqlConnection),
}

impl Holder {
    async fn run(&mut self, sql: &'static str) {
        match self {
            Holder::Pg(c) => sqlx::raw_sql(sql).execute(c).await.map(|_| ()),
            Holder::My(c) => sqlx::raw_sql(sql).execute(c).await.map(|_| ()),
        }
        .unwrap();
    }

    async fn close(self) {
        use sqlx::Connection as _;
        let _ = match self {
            Holder::Pg(c) => c.close().await,
            Holder::My(c) => c.close().await,
        };
    }
}

/// A query console's failures: one the SQL caused (a duplicate key) leaves it
/// as it was, inside its transaction; one that ends the connection (killed
/// from another) counts as broken. And a console given up is closed, so the
/// server rolls its transaction back: never handed on, where MySQL's next
/// START TRANSACTION committed it (found 2026-12-18).
async fn console_failures_on(var: &str, driver: Driver) {
    use ottosql::db::query::run;
    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping the write test");
        return;
    }
    let Some((config, password)) = config_from_env(var, driver) else {
        eprintln!("{var} not set; skipping");
        return;
    };
    let (session, _) = db::open(&config, Some(password)).await.unwrap_or_else(|f| panic!("{f:?}"));
    let text = |outcome: ottosql::db::query::Outcome| {
        outcome.rows[0][0].as_deref().map(str::to_owned).unwrap_or_default()
    };
    let mut console = session.console().await.unwrap();
    for sql in [
        "DROP TABLE IF EXISTS ottosql_console_kept",
        "CREATE TABLE ottosql_console_kept (id INT PRIMARY KEY, v INT)",
        "INSERT INTO ottosql_console_kept VALUES (1, 1)",
        "BEGIN",
        "UPDATE ottosql_console_kept SET v = 2 WHERE id = 1",
    ] {
        run(&mut console, sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    let duplicate =
        run(&mut console, "INSERT INTO ottosql_console_kept VALUES (1, 3)", None).await.unwrap_err();
    assert!(!duplicate.failure.broken, "{duplicate:?}");

    // Given up mid-transaction: closed, and rolled back, however the pool's
    // connections are used after.
    console.discard();
    let read = "SELECT CAST(v AS CHAR(10)) FROM ottosql_console_kept WHERE id = 1";
    for _ in 0..4 {
        let mut next = session.console().await.unwrap();
        // CHAR(10) is padded on PostgreSQL.
        assert_eq!(text(run(&mut next, read, None).await.unwrap()).trim(), "1");
    }

    // Killed from another connection: broken.
    let mut victim = session.console().await.unwrap();
    let id = if driver == Driver::Postgres { "SELECT pg_backend_pid()" } else { "SELECT CONNECTION_ID()" };
    let id = text(run(&mut victim, id, None).await.unwrap());
    let mut other = session.console().await.unwrap();
    let kill = if driver == Driver::Postgres {
        format!("SELECT pg_terminate_backend({id})")
    } else {
        format!("KILL {id}")
    };
    run(&mut other, &kill, None).await.unwrap();
    let gone = run(&mut victim, "SELECT 1", None).await.unwrap_err();
    assert!(gone.failure.broken, "{gone:?}");
    victim.discard();
    run(&mut other, "DROP TABLE ottosql_console_kept", None).await.unwrap();
    drop(other);
    session.close().await;
}

#[tokio::test]
async fn postgres_console_failures() {
    console_failures_on("OTTOSQL_TEST_PG_WRITE", Driver::Postgres).await;
}

#[tokio::test]
async fn mysql_console_failures() {
    console_failures_on("OTTOSQL_TEST_MYSQL", Driver::Mysql).await;
}

#[tokio::test]
async fn mariadb_console_failures() {
    console_failures_on("OTTOSQL_TEST_MARIADB", Driver::Mariadb).await;
}
