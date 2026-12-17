//! Reading rows whole for export (proposal 22): a table's, those the Filters bar
//! leaves in the order it shows them, a run of them by place, or a query's, run
//! again. All of it reads on a [`ReadOnly`], in a transaction that can only
//! read, as one SELECT streamed a row at a time, so a table of any size fits.
//! Filter and sort text passes [`check::filter_text`], as the Filters panel's
//! does (AI-11); a query has to pass [`check::rerunnable`].

use futures_util::TryStreamExt;
use sqlx::{AssertSqlSafe, Connection as _, Row as _};

use super::browse::{self, Shape, TableRef};
use super::check;
use super::clause::RowsView;
use super::query::whole;
use super::stop::{self, Stop};
use super::{Failure, ReadOnly, Session};

/// Which rows to read.
#[derive(Clone, Debug)]
pub enum Rows {
    /// A table's, filtered and sorted as `view` says: `limit` of them from
    /// `offset`, or all.
    Table { table: TableRef, shape: Shape, view: RowsView, offset: u64, limit: Option<u64> },
    /// What a query returns, all of it.
    Query { sql: String },
}

/// Hands each row `$rows` streams to `$each`, as `$values` turns it into text.
macro_rules! each_row {
    ($rows:expr, $stop:expr, $each:expr, |$row:ident| $values:expr) => {{
        let mut rows = $rows;
        let mut read = 0u64;
        while let Some($row) = rows.try_next().await.map_err(failed)? {
            if $stop.was_asked() {
                return Err(stop::stopped());
            }
            $each($values)?;
            read += 1;
        }
        Ok(read)
    }};
}

/// Streams `$sql` on a connection of its own, which is closed after, so
/// nothing left on it goes back to the pool. `$raw` runs it as written (a
/// query's own SQL, whose values come as their own types); otherwise every
/// column is text already.
macro_rules! stream {
    ($pool:expr, $sql:expr, $raw:expr, $d:expr, $mysql:expr, $stop:expr, $target:path, $each:expr) => {{
        let mut conn = $pool.acquire().await.map_err(failed)?.detach();
        let result = async {
            if !$stop.watch($target(&mut conn).await.map_err(failed)?).await {
                return Err(stop::stopped());
            }
            sqlx::raw_sql($d.begin_read_only()).execute(&mut conn).await.map_err(failed)?;
            let sql = AssertSqlSafe($sql.clone());
            if $raw {
                each_row!(sqlx::raw_sql(sql).fetch(&mut conn), $stop, $each, |row| {
                    (0..row.len()).map(|i| whole(&row, i, $mysql)).collect()
                })
            } else {
                each_row!(sqlx::query(sql).fetch(&mut conn), $stop, $each, |row| {
                    (0..row.len())
                        .map(|i| row.try_get::<Option<String>, _>(i))
                        .collect::<Result<_, _>>()
                        .map_err(failed)?
                })
            }
        }
        .await;
        let asked = $stop.was_asked();
        $stop.done().await;
        let _ = conn.close().await;
        match result {
            Err(_) if asked => Err(stop::stopped()),
            result => result,
        }
    }};
}

/// Reads the rows, handing each to `each` as it comes, until they're done,
/// `stop` is asked, or `each` fails. Returns how many were read.
pub async fn read(
    reader: &ReadOnly,
    rows: &Rows,
    stop: &Stop,
    mut each: impl FnMut(Vec<Option<String>>) -> Result<(), Failure>,
) -> Result<u64, Failure> {
    let session = reader.as_session();
    let d = session.dialect();
    let (sql, raw) = match rows {
        Rows::Table { table, shape, view, offset, limit } => {
            check::filter_text(&view.filter, d)?;
            check::filter_text(&view.order, d)?;
            (browse::whole_sql(d, table, shape, view, *offset, *limit), false)
        }
        Rows::Query { sql } => (check::rerunnable(sql, d)?.to_owned(), true),
    };
    match session {
        Session::Postgres(pool) => stream!(pool, sql, raw, d, false, stop, stop::postgres_target, each),
        Session::Mysql(pool, _) => stream!(pool, sql, raw, d, true, stop, stop::mysql_target, each),
        Session::Sqlite(pool) => stream!(pool, sql, raw, d, false, stop, stop::sqlite_target, each),
    }
}

fn failed(err: sqlx::Error) -> Failure {
    match err {
        sqlx::Error::Database(db) => Failure::plain(db.message()),
        other => Failure::plain(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Draft, Driver};

    async fn sample() -> (tempfile::TempDir, Session, ReadOnly) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e.sqlite3");
        crate::sample::create_sqlite(&path, 25).await.unwrap();
        let mut d = Draft::new();
        d.set_driver(Driver::Sqlite);
        d.path = path.display().to_string();
        let (session, _) = crate::db::open(&d.to_config(false).unwrap(), None).await.unwrap();
        let reader = session.read_only();
        (dir, session, reader)
    }

    async fn table_rows(
        session: &Session,
        reader: &ReadOnly,
        view: RowsView,
        offset: u64,
        limit: Option<u64>,
    ) -> Result<Vec<Vec<Option<String>>>, Failure> {
        let table = TableRef { schema: None, name: "customers".into(), is_view: false };
        let shape = browse::shape(session, &table, None).await.unwrap();
        let mut got = Vec::new();
        let rows = Rows::Table { table, shape, view, offset, limit };
        read(reader, &rows, &Stop::new(reader.as_session().clone()), |row| {
            got.push(row);
            Ok(())
        })
        .await?;
        Ok(got)
    }

    #[tokio::test]
    async fn a_table_is_read_whole_in_the_order_shown() {
        let (_dir, session, reader) = sample().await;
        let Session::Sqlite(pool) = &session else { unreachable!() };
        let long = "x".repeat(5000);
        sqlx::query("UPDATE customers SET notes = ?1 WHERE id = 3").bind(&long).execute(pool).await.unwrap();
        sqlx::query("UPDATE customers SET notes = x'00ff' WHERE id = 4").execute(pool).await.unwrap();

        let all = table_rows(&session, &reader, RowsView::default(), 0, None).await.unwrap();
        assert_eq!(all.len(), 25);
        let notes = 8;
        assert_eq!(all[2][notes].as_deref(), Some(long.as_str()), "not cut at 1,000 characters");
        assert_eq!(all[3][notes].as_deref(), Some("0x00FF"), "binary as hex");

        let view = RowsView { filter: "id > 20".into(), order: "id DESC".into() };
        let some = table_rows(&session, &reader, view.clone(), 0, None).await.unwrap();
        let ids: Vec<&str> = some.iter().filter_map(|r| r[0].as_deref()).collect();
        assert_eq!(ids, ["25", "24", "23", "22", "21"]);
        let placed = table_rows(&session, &reader, view, 1, Some(2)).await.unwrap();
        let ids: Vec<&str> = placed.iter().filter_map(|r| r[0].as_deref()).collect();
        assert_eq!(ids, ["24", "23"]);
        let skipped = table_rows(&session, &reader, RowsView::default(), 23, None).await.unwrap();
        assert_eq!(skipped.len(), 2, "an offset with no limit");
    }

    #[tokio::test]
    async fn a_filter_is_checked_as_the_filters_panel_s_is() {
        let (_dir, session, reader) = sample().await;
        let view = RowsView { filter: "load_extension('x') IS NULL".into(), order: String::new() };
        let refused = table_rows(&session, &reader, view, 0, None).await.unwrap_err();
        assert!(refused.message.contains("load_extension"), "{refused:?}");
    }

    #[tokio::test]
    async fn a_query_runs_again_only_when_it_only_reads() {
        let (_dir, session, reader) = sample().await;
        let mut got = Vec::new();
        let stop = Stop::new(reader.as_session().clone());
        let sql = "SELECT id, x'0a0b' AS raw FROM customers WHERE id <= 3 ORDER BY id;";
        let n = read(&reader, &Rows::Query { sql: sql.into() }, &stop, |row| {
            got.push(row);
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(n, 3);
        assert_eq!(got[0], [Some("1".to_owned()), Some("0x0A0B".to_owned())]);

        for sql in ["DELETE FROM customers", "SELECT 1; SELECT 2", "SELECT load_extension('x')"] {
            let rows = Rows::Query { sql: sql.into() };
            assert!(read(&reader, &rows, &stop, |_| Ok(())).await.is_err(), "{sql}");
        }
        let Session::Sqlite(pool) = &session else { unreachable!() };
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM customers").fetch_one(pool).await.unwrap();
        assert_eq!(count, 25);
    }

    #[tokio::test]
    async fn a_failing_write_stops_the_read() {
        let (_dir, session, reader) = sample().await;
        let table = TableRef { schema: None, name: "customers".into(), is_view: false };
        let shape = browse::shape(&session, &table, None).await.unwrap();
        let rows = Rows::Table { table, shape, view: RowsView::default(), offset: 0, limit: None };
        let mut seen = 0;
        let failed = read(&reader, &rows, &Stop::new(session.clone()), |_| {
            seen += 1;
            if seen == 3 { Err(Failure::plain("disk full")) } else { Ok(()) }
        })
        .await
        .unwrap_err();
        assert_eq!((failed.message.as_str(), seen), ("disk full", 3));
    }
}
