//! Writing a file's rows into a table (proposal 22, WS-13), and the lookups
//! that check them first.
//!
//! The rows go in as one transaction, in INSERTs of up to [`BATCH`] rows, after
//! a new table's CREATE TABLE (in the same transaction, but on MySQL, which
//! commits a CREATE TABLE as it runs it). Each INSERT runs after a savepoint:
//! when the database refuses one, its rows are tried one at a time to find
//! the row it refused, and then nothing is kept. Values go as quoted text,
//! which each database reads as the column's type, as Commit's do.
//!
//! The lookups only read: on a [`ReadOnly`], in a transaction that can only
//! read, from SQL built here out of quoted values.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use sqlx::{AssertSqlSafe, Connection as _, Row as _};

use super::browse::{Dialect, TableRef};
use super::query::whole;
use super::write::literal;
use super::{Failure, ReadOnly, Session};

/// Rows in each INSERT.
pub const BATCH: usize = 500;
/// Values in each lookup.
const LOOKUP: usize = 500;

/// What happens to a row whose key the table holds already.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Conflict {
    /// The database refuses it, and nothing is kept.
    Stop,
    Skip,
    /// The row there takes the file's values.
    Update,
}

/// What to write.
#[derive(Clone, Debug)]
pub struct Load {
    pub table: TableRef,
    /// A new table's CREATE TABLE, run first.
    pub create: Option<String>,
    pub columns: Vec<String>,
    /// The columns a row already there is found by, for Skip and Update.
    pub key: Vec<String>,
    pub conflict: Conflict,
    /// Each row's number in the file, and its values in `columns`' order.
    pub rows: Vec<(u64, Vec<Option<String>>)>,
}

/// Why nothing was written.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    /// The file's row the database refused, when it was one row.
    pub row: Option<u64>,
    pub message: String,
    /// Stop was asked for.
    pub stopped: bool,
}

impl Refused {
    fn plain(message: impl Into<String>) -> Self {
        Refused { row: None, message: message.into(), stopped: false }
    }
}

/// One INSERT of these rows, as it runs.
pub fn insert_sql(d: Dialect, load: &Load, rows: &[(u64, Vec<Option<String>>)]) -> String {
    let names: Vec<String> = load.columns.iter().map(|c| d.quote(c)).collect();
    let values: Vec<String> = rows
        .iter()
        .map(|(_, row)| {
            let literals: Vec<String> = row.iter().map(|v| literal(d, v.as_deref(), false)).collect();
            format!("({})", literals.join(", "))
        })
        .collect();
    let mut sql = format!(
        "INSERT INTO {} ({}) VALUES\n  {}",
        d.qualified(&load.table),
        names.join(", "),
        values.join(",\n  ")
    );
    let others: Vec<&String> = load.columns.iter().filter(|c| !load.key.contains(c)).collect();
    let keys: Vec<String> = load.key.iter().map(|c| d.quote(c)).collect();
    match (load.conflict, d) {
        (Conflict::Stop, _) => {}
        (_, _) if load.key.is_empty() => {}
        (Conflict::Skip, Dialect::Mysql) => {
            sql.push_str(&format!("\nON DUPLICATE KEY UPDATE {} = {}", keys[0], keys[0]));
        }
        (Conflict::Update, Dialect::Mysql) if !others.is_empty() => {
            let sets: Vec<String> =
                others.iter().map(|c| format!("{} = VALUES({})", d.quote(c), d.quote(c))).collect();
            sql.push_str(&format!("\nON DUPLICATE KEY UPDATE {}", sets.join(", ")));
        }
        (Conflict::Update, Dialect::Mysql) => {
            sql.push_str(&format!("\nON DUPLICATE KEY UPDATE {} = {}", keys[0], keys[0]));
        }
        (Conflict::Update, Dialect::Postgres | Dialect::Sqlite) if !others.is_empty() => {
            let sets: Vec<String> =
                others.iter().map(|c| format!("{} = EXCLUDED.{}", d.quote(c), d.quote(c))).collect();
            sql.push_str(&format!("\nON CONFLICT ({}) DO UPDATE SET {}", keys.join(", "), sets.join(", ")));
        }
        (Conflict::Skip | Conflict::Update, Dialect::Postgres | Dialect::Sqlite) => {
            sql.push_str(&format!("\nON CONFLICT ({}) DO NOTHING", keys.join(", ")))
        }
    }
    sql
}

/// Runs `$sql`, a statement whose result doesn't matter.
macro_rules! exec {
    ($conn:expr, $sql:expr) => {
        sqlx::raw_sql(AssertSqlSafe(String::from($sql))).execute(&mut *$conn).await.map_err(refused)
    };
}

/// Writes the rows in `$tx`, each INSERT after a savepoint; returns how many
/// went in, or why none did.
macro_rules! write_in {
    ($tx:expr, $d:expr, $load:expr, $stop:expr, $progress:expr) => {{
        let mut done = 0u64;
        for batch in $load.rows.chunks(BATCH) {
            if $stop.load(Ordering::Relaxed) {
                return Err(Refused { row: None, message: "Stopped.".into(), stopped: true });
            }
            exec!($tx, "SAVEPOINT ottosql_import")?;
            let sql = insert_sql($d, $load, batch);
            if let Err(whole_batch) = exec!($tx, sql) {
                exec!($tx, "ROLLBACK TO SAVEPOINT ottosql_import")?;
                for row in batch {
                    if let Err(one) = exec!($tx, insert_sql($d, $load, std::slice::from_ref(row))) {
                        return Err(Refused { row: Some(row.0), ..one });
                    }
                }
                return Err(whole_batch);
            }
            exec!($tx, "RELEASE SAVEPOINT ottosql_import")?;
            done += batch.len() as u64;
            $progress(done);
        }
        done
    }};
}

/// Writes the rows, all or none: a row refused, or `stop` set between
/// INSERTs, and nothing is kept (but MySQL's new table). `progress` hears
/// how many rows have gone in so far.
pub async fn write(
    session: &Session,
    load: &Load,
    stop: &AtomicBool,
    progress: impl Fn(u64),
) -> Result<u64, Refused> {
    let d = session.dialect();
    match session {
        Session::Postgres(pool) => {
            let mut tx = pool.begin().await.map_err(refused)?;
            if let Some(create) = &load.create {
                exec!(tx, create.as_str())?;
            }
            let done = write_in!(tx, d, load, stop, progress);
            tx.commit().await.map_err(refused)?;
            Ok(done)
        }
        Session::Sqlite(pool) => {
            let mut tx = pool.begin().await.map_err(refused)?;
            if let Some(create) = &load.create {
                exec!(tx, create.as_str())?;
            }
            let done = write_in!(tx, d, load, stop, progress);
            tx.commit().await.map_err(refused)?;
            Ok(done)
        }
        Session::Mysql(pool, _) => {
            // MySQL commits a CREATE TABLE as it runs it, so it goes first, on its own.
            if let Some(create) = &load.create {
                let mut conn = pool.acquire().await.map_err(refused)?;
                exec!(conn, create.as_str())?;
            }
            let mut tx = pool.begin().await.map_err(refused)?;
            let done = write_in!(tx, d, load, stop, progress);
            tx.commit().await.map_err(refused)?;
            Ok(done)
        }
    }
}

/// The database's words, with PostgreSQL's detail ("Key (email)=(x) already exists.").
fn refused(err: sqlx::Error) -> Refused {
    let sqlx::Error::Database(db) = &err else { return Refused::plain(err.to_string()) };
    let detail = db.try_downcast_ref::<sqlx::postgres::PgDatabaseError>().and_then(|pg| pg.detail());
    match detail {
        Some(detail) => Refused::plain(format!("{} {detail}", db.message())),
        None => Refused::plain(db.message()),
    }
}

/// Runs a lookup built here on a connection of its own that can only read, in
/// a read-only transaction, and returns its rows as text.
macro_rules! lookup_on {
    ($pool:expr, $sql:expr, $begin:expr, $mysql:expr) => {{
        let mut conn = $pool.acquire().await.map_err(failed)?.detach();
        let rows = async {
            sqlx::raw_sql($begin).execute(&mut conn).await?;
            let rows = sqlx::raw_sql(AssertSqlSafe($sql)).fetch_all(&mut conn).await?;
            Ok::<_, sqlx::Error>(
                rows.iter()
                    .map(|row| (0..row.len()).map(|i| whole(row, i, $mysql).unwrap_or_default()).collect())
                    .collect::<Vec<Vec<String>>>(),
            )
        }
        .await;
        let _ = conn.close().await;
        rows.map_err(failed)?
    }};
}

/// Which of `tuples` `table` holds in `columns`, compared as the database
/// prints its values (PostgreSQL), or as it compares them (MySQL and SQLite).
pub async fn present(
    reader: &ReadOnly,
    table: &TableRef,
    columns: &[String],
    tuples: &[Vec<String>],
) -> Result<HashSet<Vec<String>>, Failure> {
    let session = reader.as_session();
    let d = session.dialect();
    let mut found = HashSet::new();
    for chunk in tuples.chunks(LOOKUP) {
        let sql = present_sql(d, table, columns, chunk);
        let rows = match session {
            Session::Postgres(pool) => lookup_on!(pool, sql, "BEGIN READ ONLY", false),
            Session::Mysql(pool, _) => lookup_on!(pool, sql, "START TRANSACTION READ ONLY", true),
            Session::Sqlite(pool) => lookup_on!(pool, sql, "BEGIN", false),
        };
        found.extend(rows);
    }
    Ok(found)
}

fn present_sql(d: Dialect, table: &TableRef, columns: &[String], tuples: &[Vec<String>]) -> String {
    let vs: Vec<String> = (0..columns.len()).map(|i| format!("v{i}")).collect();
    let matches: Vec<String> = columns
        .iter()
        .zip(&vs)
        .map(|(c, v)| match d {
            Dialect::Postgres => format!("x.{}::text = t.{v}", d.quote(c)),
            Dialect::Mysql | Dialect::Sqlite => format!("x.{} = t.{v}", d.quote(c)),
        })
        .collect();
    let exists = format!("EXISTS (SELECT 1 FROM {} x WHERE {})", d.qualified(table), matches.join(" AND "));
    let tuple = |t: &Vec<String>| t.iter().map(|v| literal(d, Some(v), false)).collect::<Vec<_>>();
    match d {
        Dialect::Mysql => {
            let rows: Vec<String> = tuples
                .iter()
                .enumerate()
                .map(|(n, t)| {
                    let values = tuple(t);
                    let named: Vec<String> = if n == 0 {
                        values.iter().zip(&vs).map(|(value, v)| format!("{value} AS {v}")).collect()
                    } else {
                        values
                    };
                    format!("SELECT {}", named.join(", "))
                })
                .collect();
            format!("SELECT t.{} FROM ({}) AS t WHERE {exists}", vs.join(", t."), rows.join(" UNION ALL "))
        }
        Dialect::Postgres | Dialect::Sqlite => {
            let rows: Vec<String> = tuples.iter().map(|t| format!("({})", tuple(t).join(", "))).collect();
            let values = rows.join(", ");
            match d {
                Dialect::Postgres => format!(
                    "SELECT t.{} FROM (VALUES {values}) AS t({}) WHERE {exists}",
                    vs.join(", t."),
                    vs.join(", ")
                ),
                Dialect::Mysql | Dialect::Sqlite => format!(
                    "WITH t({}) AS (VALUES {values}) SELECT {} FROM t WHERE {exists}",
                    vs.join(", "),
                    vs.join(", ")
                ),
            }
        }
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

    async fn shop() -> (tempfile::TempDir, Session) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("i.sqlite3");
        crate::sample::create_sqlite(&path, 5).await.unwrap();
        let mut d = Draft::new();
        d.set_driver(Driver::Sqlite);
        d.path = path.display().to_string();
        let (session, _) = crate::db::open(&d.to_config(false).unwrap(), None).await.unwrap();
        let Session::Sqlite(pool) = &session else { unreachable!() };
        sqlx::raw_sql("CREATE UNIQUE INDEX plans_name ON plans (name)").execute(pool).await.unwrap();
        (dir, session)
    }

    fn plans(rows: &[(u64, &str, &str)], conflict: Conflict) -> Load {
        Load {
            table: TableRef { schema: None, name: "plans".into(), is_view: false },
            create: None,
            columns: vec!["name".into(), "monthly_price".into()],
            key: vec!["name".into()],
            conflict,
            rows: rows
                .iter()
                .map(|(n, name, price)| (*n, vec![Some(name.to_string()), Some(price.to_string())]))
                .collect(),
        }
    }

    async fn prices(session: &Session) -> Vec<(String, String)> {
        let Session::Sqlite(pool) = session else { unreachable!() };
        sqlx::query_as("SELECT name, CAST(monthly_price AS TEXT) FROM plans ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn rows_go_in_together_or_not_at_all() {
        let (_dir, session) = shop().await;
        let stop = AtomicBool::new(false);
        let many: Vec<(u64, String, String)> =
            (0..1200).map(|i| (i + 2, format!("p{i}"), "9".to_owned())).collect();
        let rows: Vec<(u64, &str, &str)> =
            many.iter().map(|(n, a, b)| (*n, a.as_str(), b.as_str())).collect();
        let seen = std::sync::Mutex::new(Vec::new());
        let n = write(&session, &plans(&rows, Conflict::Stop), &stop, |done| seen.lock().unwrap().push(done))
            .await
            .unwrap();
        assert_eq!(n, 1200);
        assert_eq!(*seen.lock().unwrap(), [500, 1000, 1200]);
        assert_eq!(prices(&session).await.len(), 1203);

        // Row 4 is a plan already there: the database refuses it, and names the row.
        let (_dir, session) = shop().await;
        let rows = [(2, "gold", "999"), (3, "silver", "599"), (4, "growth", "1")];
        let refused = write(&session, &plans(&rows, Conflict::Stop), &stop, |_| {}).await.unwrap_err();
        assert_eq!(refused.row, Some(4), "{refused:?}");
        assert!(refused.message.contains("UNIQUE"), "{refused:?}");
        assert_eq!(prices(&session).await.len(), 3, "nothing kept");
    }

    #[tokio::test]
    async fn a_row_already_there_is_skipped_or_updated() {
        let (_dir, session) = shop().await;
        let stop = AtomicBool::new(false);
        let rows = [(2, "gold", "999"), (3, "growth", "199")];
        write(&session, &plans(&rows, Conflict::Skip), &stop, |_| {}).await.unwrap();
        let now = prices(&session).await;
        assert!(
            now.contains(&("growth".into(), "149".into())) && now.contains(&("gold".into(), "999".into()))
        );
        write(&session, &plans(&rows, Conflict::Update), &stop, |_| {}).await.unwrap();
        assert!(prices(&session).await.contains(&("growth".into(), "199".into())));
    }

    #[tokio::test]
    async fn a_new_table_and_stop() {
        let (_dir, session) = shop().await;
        let mut load = plans(&[(2, "a", "1")], Conflict::Stop);
        load.table.name = "fresh".into();
        load.create = Some("CREATE TABLE \"fresh\" (\"name\" TEXT, \"monthly_price\" NUMERIC)".into());
        load.key.clear();
        assert_eq!(write(&session, &load, &AtomicBool::new(false), |_| {}).await.unwrap(), 1);
        load.table.name = "fresher".into();
        load.create = Some("CREATE TABLE \"fresher\" (\"name\" TEXT, \"monthly_price\" NUMERIC)".into());
        let stopped = write(&session, &load, &AtomicBool::new(true), |_| {}).await.unwrap_err();
        assert!(stopped.stopped);
        let Session::Sqlite(pool) = &session else { unreachable!() };
        let tables: Vec<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_schema WHERE name LIKE 'fresh%'")
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(tables, ["fresh"], "the stopped one's CREATE TABLE went with it");
    }

    #[tokio::test]
    async fn lookups_find_what_the_table_holds() {
        let (_dir, session) = shop().await;
        let reader = session.read_only();
        let plans = TableRef { schema: None, name: "plans".into(), is_view: false };
        let asked: Vec<Vec<String>> =
            ["growth", "premium", "it's"].iter().map(|v| vec![v.to_string()]).collect();
        let found = present(&reader, &plans, &["name".into()], &asked).await.unwrap();
        assert_eq!(found, HashSet::from([vec!["growth".to_owned()]]));
        let ids: Vec<Vec<String>> = ["1", "7"].iter().map(|v| vec![v.to_string()]).collect();
        let found = present(&reader, &plans, &["id".into()], &ids).await.unwrap();
        assert_eq!(found, HashSet::from([vec!["1".to_owned()]]));
        let pairs =
            vec![vec!["1".to_owned(), "starter".to_owned()], vec!["2".to_owned(), "starter".to_owned()]];
        let found = present(&reader, &plans, &["id".into(), "name".into()], &pairs).await.unwrap();
        assert_eq!(found, HashSet::from([pairs[0].clone()]));
    }

    #[test]
    fn inserts_say_what_to_do_with_a_row_already_there() {
        let rows = [(2, "gold", "999")];
        let pg = |c| insert_sql(Dialect::Postgres, &plans(&rows, c), &plans(&rows, c).rows);
        assert_eq!(
            pg(Conflict::Stop),
            "INSERT INTO \"plans\" (\"name\", \"monthly_price\") VALUES\n  ('gold', '999')"
        );
        assert!(pg(Conflict::Skip).ends_with("\nON CONFLICT (\"name\") DO NOTHING"));
        assert!(pg(Conflict::Update).ends_with(
            "\nON CONFLICT (\"name\") DO UPDATE SET \"monthly_price\" = EXCLUDED.\"monthly_price\""
        ));
        let my = |c| insert_sql(Dialect::Mysql, &plans(&rows, c), &plans(&rows, c).rows);
        assert!(my(Conflict::Skip).ends_with("\nON DUPLICATE KEY UPDATE `name` = `name`"));
        assert!(
            my(Conflict::Update)
                .ends_with("\nON DUPLICATE KEY UPDATE `monthly_price` = VALUES(`monthly_price`)")
        );
    }
}
