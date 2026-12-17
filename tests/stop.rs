//! Stopping a query, over a SQLite file: what the database layer does with a
//! query that would otherwise never end. PostgreSQL's and MySQL's own ways are
//! in `live_servers.rs`, and the buttons in `workspace.rs` and `sort_pages.rs`.

mod common;

use std::time::{Duration, Instant};

use common::*;
use ottosql::db::browse::{self, TableRef};
use ottosql::db::clause::RowsView;
use ottosql::db::stop::Stop;
use ottosql::db::{self, Session, query};

/// Counts for longer than any test would wait.
const ENDLESS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 100000000000) SELECT count(*) FROM c";

/// Far sooner than the query would end, with room for a busy machine.
const PROMPTLY: Duration = Duration::from_secs(5);

async fn session(fx: &Fixture) -> Session {
    let path = fx.dir.path().join("stop.sqlite3");
    // It makes a runtime of its own, which can't start inside this test's.
    let file = path.clone();
    std::thread::spawn(move || sqlite_file(&file)).join().unwrap();
    let config = sqlite_connection("stop", &path);
    let (session, _) = db::open(&config, None).await.unwrap();
    session
}

/// Asks `stop` once the query has had a moment to get going.
fn ask_soon(stop: &Stop) -> tokio::task::JoinHandle<Result<(), db::Failure>> {
    let stop = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        stop.ask().await
    })
}

#[tokio::test]
async fn a_statement_stops_and_its_connection_carries_on() {
    let fx = Fixture::new();
    let session = session(&fx).await;
    let mut console = session.console().await.unwrap();
    query::run(&mut console, "CREATE TEMP TABLE kept (x)", None).await.unwrap();

    let stop = Stop::new(session.clone());
    let asking = ask_soon(&stop);
    let started = Instant::now();
    let error = query::run_stoppable(&mut console, ENDLESS, None, &stop).await.unwrap_err();
    assert!(started.elapsed() < PROMPTLY, "took {:?}", started.elapsed());
    assert!(error.is_stopped(), "{error:?}");
    asking.await.unwrap().unwrap();

    // The same connection, as the temporary table shows, and it isn't left stopping everything.
    let outcome = query::run(&mut console, "SELECT count(*) FROM kept", None).await.unwrap();
    assert_eq!(outcome.total, 1);
    let next = Stop::new(session.clone());
    query::run_stoppable(&mut console, "SELECT count(*) FROM kept", None, &next).await.unwrap();
}

#[tokio::test]
async fn a_page_stops_and_the_pool_carries_on() {
    let fx = Fixture::new();
    let session = session(&fx).await;
    let mut console = session.console().await.unwrap();
    let setup = format!(
        "CREATE TABLE plain (id INTEGER PRIMARY KEY);
         INSERT INTO plain VALUES (1), (2);
         CREATE VIEW endless AS {};",
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 100000000000) SELECT x AS id FROM c"
    );
    query::run(&mut console, &setup, None).await.unwrap();
    drop(console);
    let plain = TableRef { schema: None, name: "plain".into(), is_view: false };
    let endless = TableRef { schema: None, name: "endless".into(), is_view: true };
    // Its one column has the same name, and the sort it needs is by that.
    let shape = browse::shape(&session, &plain, None).await.unwrap();

    let stop = Stop::new(session.clone());
    let asking = ask_soon(&stop);
    let started = Instant::now();
    assert!(browse::page(&session, &endless, &shape, 0, 5, Some(&stop)).await.is_err());
    assert!(started.elapsed() < PROMPTLY, "took {:?}", started.elapsed());
    asking.await.unwrap().unwrap();

    // More fetches than the pool has connections, so each one is shown to be fine.
    for _ in 0..8 {
        let again = Stop::new(session.clone());
        let rows =
            browse::page(&session, &plain, &shape, 0, 5, Some(&again)).await.unwrap();
        assert_eq!(rows.len(), 2);
    }

    // The same with a filter, which reads in a transaction of its own: stopping it ends
    // that too, so a connection isn't handed back with one still open.
    let reader = session.read_only();
    let view = RowsView { filter: "id > 0".into(), order: String::new() };
    let stop = Stop::new(session.clone());
    let asking = ask_soon(&stop);
    let started = Instant::now();
    assert!(browse::filtered_page(&reader, &endless, &shape, &view, 0, 5, Some(&stop)).await.is_err());
    assert!(started.elapsed() < PROMPTLY, "took {:?}", started.elapsed());
    asking.await.unwrap().unwrap();
    for _ in 0..8 {
        let again = Stop::new(session.clone());
        let rows = browse::filtered_page(&reader, &plain, &shape, &view, 0, 5, Some(&again)).await.unwrap();
        assert_eq!(rows.len(), 2);
    }
    reader.close().await;
}

#[tokio::test]
async fn a_stop_too_early_runs_nothing_and_one_too_late_ends_nothing() {
    let fx = Fixture::new();
    let session = session(&fx).await;
    let mut console = session.console().await.unwrap();
    query::run(&mut console, "CREATE TABLE t (id INTEGER PRIMARY KEY)", None).await.unwrap();

    // Asked before it starts: it doesn't run at all.
    let early = Stop::new(session.clone());
    early.ask().await.unwrap();
    let error =
        query::run_stoppable(&mut console, "INSERT INTO t VALUES (1)", None, &early).await.unwrap_err();
    assert!(error.is_stopped(), "{error:?}");
    assert_eq!(query::run(&mut console, "SELECT * FROM t", None).await.unwrap().total, 0);

    // Asked after it ended: the next thing on that connection isn't touched.
    let late = Stop::new(session.clone());
    query::run_stoppable(&mut console, "INSERT INTO t VALUES (2)", None, &late).await.unwrap();
    late.ask().await.unwrap();
    assert!(late.was_asked());
    assert_eq!(query::run(&mut console, "SELECT * FROM t", None).await.unwrap().total, 1);
}
