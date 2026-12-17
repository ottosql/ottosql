//! Running SQL a person typed. Each data window runs its queries on one
//! dedicated connection, its console, so a BEGIN in one run and a COMMIT in
//! the next land on the same connection, as do SET and temporary tables.
//!
//! The SQL goes to the server exactly as written. Results come back as text
//! the server formats (PostgreSQL and MySQL send query results as text; SQLite
//! converts on read), so any type displays the way the database prints it.

use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use sqlx::mysql::{MySql, MySqlDatabaseError};
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgDatabaseError, PgErrorPosition, Postgres};
use sqlx::sqlite::Sqlite;
use sqlx::{AssertSqlSafe, Column as _, Either, Row as _, TypeInfo as _, ValueRef as _};

use super::browse::{CELL_CHARS, Row};
use super::stop::{self, Stop, Target};
use super::{Failure, Session};

/// A connection set aside for one window's queries.
pub struct Console {
    connection: Connection,
    target: Target,
    /// The schema put first on its search path, for the window's picked one;
    /// None while it's the server's own path (WS-18).
    first: Option<String>,
}

enum Connection {
    Postgres(PoolConnection<Postgres>),
    Mysql(PoolConnection<MySql>),
    Sqlite(PoolConnection<Sqlite>),
}

impl Session {
    /// Takes a connection from the pool to keep for queries.
    pub async fn console(&self) -> Result<Console, Failure> {
        let taken = async {
            Ok::<_, sqlx::Error>(match self {
                Session::Postgres(pool) => {
                    let mut conn = pool.acquire().await?;
                    let target = stop::postgres_target(&mut conn).await?;
                    Console { connection: Connection::Postgres(conn), target, first: None }
                }
                Session::Mysql(pool, _) => {
                    let mut conn = pool.acquire().await?;
                    let target = stop::mysql_target(&mut conn).await?;
                    Console { connection: Connection::Mysql(conn), target, first: None }
                }
                Session::Sqlite(pool) => {
                    let mut conn = pool.acquire().await?;
                    let target = stop::sqlite_target(&mut conn).await?;
                    Console { connection: Connection::Sqlite(conn), target, first: None }
                }
            })
        }
        .await;
        taken.map_err(|e| Failure::new(e.to_string(), "Couldn't get a connection to run queries on."))
    }
}

impl Console {
    /// Puts `schema` first on the search path, before the server's own, so a
    /// name without a schema means the window's picked one (WS-18); `None`
    /// puts the server's own back. Only PostgreSQL has a path to follow.
    pub async fn follow_schema(&mut self, schema: Option<&str>) -> Result<(), Failure> {
        if self.first.as_deref() == schema {
            return Ok(());
        }
        let Connection::Postgres(conn) = &mut self.connection else { return Ok(()) };
        let set = async {
            sqlx::query("RESET search_path").execute(&mut **conn).await?;
            if let Some(schema) = schema {
                sqlx::query("SELECT set_config('search_path', format('%I, %s', $1::text, current_setting('search_path')), false)")
                    .bind(schema)
                    .execute(&mut **conn)
                    .await?;
            }
            Ok::<_, sqlx::Error>(())
        };
        set.await
            .map_err(|e| Failure::new(e.to_string(), "Couldn't switch the query connection's schema."))?;
        self.first = schema.map(str::to_owned);
        Ok(())
    }
}

/// What a statement produced.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// Column names, when the statement returned rows.
    pub columns: Vec<String>,
    /// Each column's type, as the server names it.
    pub types: Vec<String>,
    /// The rows kept, up to the cap asked for; values as display text.
    pub rows: Vec<Row>,
    /// How many rows came back in all.
    pub total: u64,
    /// Rows inserted, updated or deleted.
    pub affected: u64,
    pub elapsed: Duration,
}

/// A failed run, and where in the SQL the server says it went wrong.
#[derive(Clone, Debug, PartialEq)]
pub struct QueryError {
    pub failure: Failure,
    /// A byte offset into the SQL that ran.
    pub position: Option<usize>,
    /// Whether changing the SQL could fix it: a syntax error, a name that
    /// doesn't exist, a wrong type. Not a lost connection, a missing
    /// permission or a broken constraint. The AI's Fix is offered for these.
    pub fixable: bool,
}

impl QueryError {
    fn stopped() -> Self {
        Self { failure: stop::stopped(), position: None, fixable: false }
    }

    /// Whether it ended because someone asked it to, rather than failing.
    pub fn is_stopped(&self) -> bool {
        self.failure.message == stop::STOPPED
    }
}

/// Streams a statement's results into an [`Outcome`]. A macro, because the
/// three connection types share no trait that streams generically.
macro_rules! collect {
    ($executor:expr, $sql:expr, $keep:expr, $mysql:expr) => {{
        let mut outcome = Outcome::default();
        let mut stream = sqlx::raw_sql(AssertSqlSafe($sql.to_owned())).fetch_many($executor);
        let mut result = Ok(());
        loop {
            match stream.try_next().await {
                Ok(Some(Either::Left(done))) => outcome.affected += done.rows_affected(),
                Ok(Some(Either::Right(row))) => {
                    if outcome.columns.is_empty() {
                        outcome.columns = row.columns().iter().map(|c| c.name().to_owned()).collect();
                        outcome.types = $crate::db::query::types(row.columns());
                    }
                    outcome.total += 1;
                    // Read everything (the server sends it anyway); keep only the first rows.
                    if $keep.is_none_or(|keep: usize| outcome.rows.len() < keep) {
                        outcome.rows.push((0..row.len()).map(|i| cell(&row, i, $mysql)).collect());
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        result.map(|()| outcome)
    }};
}
pub(super) use collect;

/// Runs `sql` on the console, keeping the first `keep` rows (all with `None`)
/// and counting the rest.
pub async fn run(console: &mut Console, sql: &str, keep: Option<usize>) -> Result<Outcome, QueryError> {
    let started = Instant::now();
    let mut outcome = match &mut console.connection {
        Connection::Postgres(conn) => collect!(&mut **conn, sql, keep, false),
        Connection::Mysql(conn) => collect!(&mut **conn, sql, keep, true),
        Connection::Sqlite(conn) => collect!(&mut **conn, sql, keep, false),
    }
    .map_err(|e| query_error(e, sql))?;
    outcome.elapsed = started.elapsed();
    Ok(outcome)
}

/// [`run`], which `stop` can end early. A statement that fails once it's been
/// asked to stop has stopped: the server's own words for that differ by database.
pub async fn run_stoppable(
    console: &mut Console,
    sql: &str,
    keep: Option<usize>,
    stop: &Stop,
) -> Result<Outcome, QueryError> {
    if !stop.watch(console.target.clone()).await {
        return Err(QueryError::stopped());
    }
    let result = run(console, sql, keep).await;
    let asked = stop.was_asked();
    stop.done().await;
    match result {
        Err(_) if asked => Err(QueryError::stopped()),
        result => result,
    }
}

/// A column's type by the name it's shown and read by.
pub(super) trait Shown {
    fn shown(&self) -> String;
}

impl Shown for sqlx::mysql::MySqlTypeInfo {
    /// MySQL marks text with a `_bin` collation binary, as it does MariaDB's
    /// json, uuid and inet; only the binary character set is.
    fn shown(&self) -> String {
        let name = self.name();
        if <String as sqlx::Type<MySql>>::compatible(self) {
            name.replace("BINARY", "CHAR").replace("BLOB", "TEXT")
        } else {
            name.to_owned()
        }
    }
}

impl Shown for sqlx::postgres::PgTypeInfo {
    fn shown(&self) -> String {
        self.name().to_owned()
    }
}

impl Shown for sqlx::sqlite::SqliteTypeInfo {
    fn shown(&self) -> String {
        self.name().to_owned()
    }
}

/// The columns' types, as [`Shown`].
pub(super) fn types<C: sqlx::Column>(columns: &[C]) -> Vec<String>
where
    <C::Database as sqlx::Database>::TypeInfo: Shown,
{
    columns.iter().map(|c| c.type_info().shown()).collect()
}

/// One value as display text: NULL stays `None`, binary shows as hex (MySQL)
/// or a size (SQLite), and long text is cut like the grid's.
pub(super) fn cell<R>(row: &R, i: usize, mysql: bool) -> Option<Box<str>>
where
    R: sqlx::Row,
    usize: sqlx::ColumnIndex<R>,
    for<'r> String: sqlx::Decode<'r, R::Database>,
    for<'r> Vec<u8>: sqlx::Decode<'r, R::Database>,
    <R::Database as sqlx::Database>::TypeInfo: Shown,
{
    let cut: String = value(row, i, mysql, Some(CELL_CHARS + 1))?.chars().take(CELL_CHARS + 1).collect();
    Some(cut.into_boxed_str())
}

/// One value whole, for export: binary as hex (`0x…`) on every database.
pub(super) fn whole<R>(row: &R, i: usize, mysql: bool) -> Option<String>
where
    R: sqlx::Row,
    usize: sqlx::ColumnIndex<R>,
    for<'r> String: sqlx::Decode<'r, R::Database>,
    for<'r> Vec<u8>: sqlx::Decode<'r, R::Database>,
    <R::Database as sqlx::Database>::TypeInfo: Shown,
{
    value(row, i, mysql, None)
}

/// A value as text. With a `cut`, only that much is needed, and SQLite's
/// binary is only described.
fn value<R>(row: &R, i: usize, mysql: bool, cut: Option<usize>) -> Option<String>
where
    R: sqlx::Row,
    usize: sqlx::ColumnIndex<R>,
    for<'r> String: sqlx::Decode<'r, R::Database>,
    for<'r> Vec<u8>: sqlx::Decode<'r, R::Database>,
    <R::Database as sqlx::Database>::TypeInfo: Shown,
{
    let raw = row.try_get_raw(i).ok()?;
    if raw.is_null() {
        return None;
    }
    let type_name = raw.type_info().shown().to_ascii_uppercase();
    let binary = type_name.contains("BLOB") || type_name.contains("BINARY") || (mysql && type_name == "BIT");
    let text = if binary {
        None
    } else {
        // The value arrives as text, so it decodes as a string whatever its type.
        row.try_get_unchecked::<String, _>(i).ok()
    };
    Some(text.unwrap_or_else(|| {
        let bytes = row.try_get_unchecked::<Vec<u8>, _>(i).unwrap_or_default();
        match cut {
            Some(_) if !mysql => format!("(blob, {} bytes)", bytes.len()),
            _ => {
                let take = cut.map_or(bytes.len(), |n| n / 2 + 1);
                let hex: String = bytes.iter().take(take).map(|b| format!("{b:02X}")).collect();
                format!("0x{hex}")
            }
        }
    }))
}

/// The server's message, and where it points: PostgreSQL gives a character
/// position, MySQL a line ("at line 2"), SQLite the token (`near "selec"`).
fn query_error(err: sqlx::Error, sql: &str) -> QueryError {
    let sqlx::Error::Database(db) = &err else {
        return QueryError { failure: Failure::plain(err.to_string()), position: None, fixable: false };
    };
    let message = db.message().to_owned();
    let position = if let Some(pg) = db.try_downcast_ref::<PgDatabaseError>() {
        match pg.position() {
            // 1-based, counted in characters.
            Some(PgErrorPosition::Original(n)) => sql.char_indices().nth(n.saturating_sub(1)).map(|(b, _)| b),
            _ => None,
        }
    } else if db.try_downcast_ref::<MySqlDatabaseError>().is_some() {
        mysql_line(&message).and_then(|line| line_start(sql, line))
    } else {
        sqlite_near(&message).and_then(|token| sql.find(&token))
    };
    let hint = match db.code().as_deref() {
        Some("42P01") | Some("42S02") => Some("Check the table name and the schema it's in.".to_owned()),
        Some("42703") | Some("42S22") => Some("Check the column name.".to_owned()),
        _ => None,
    };
    let fixable = if let Some(my) = db.try_downcast_ref::<MySqlDatabaseError>() {
        // MySQL files "access denied" under 42000 too; its numbers tell them apart.
        const DENIED: [u16; 6] = [1044, 1045, 1142, 1143, 1227, 1370];
        sql_state_fixable(my.code()) && !DENIED.contains(&my.number())
    } else if db.try_downcast_ref::<PgDatabaseError>().is_some() {
        sql_state_fixable(db.code().as_deref())
    } else {
        // SQLite: SQLITE_ERROR, its plain error, covers syntax and unknown names.
        db.code().as_deref() == Some("1")
    };
    QueryError { failure: Failure { message, hint, host_key: None }, position, fixable }
}

/// SQLSTATE classes a change to the SQL can fix: 42 (syntax, unknown or
/// ambiguous names, wrong types), 22 (bad values in the SQL) and 21 (a
/// subquery with too many rows); except 42501, a missing privilege.
fn sql_state_fixable(code: Option<&str>) -> bool {
    code.is_some_and(|c| (c.starts_with("42") && c != "42501") || c.starts_with("22") || c.starts_with("21"))
}

/// "… near 'x' at line 3" -> 3
fn mysql_line(message: &str) -> Option<usize> {
    let rest = &message[message.rfind(" at line ")? + " at line ".len()..];
    rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// `near "selec": syntax error` -> "selec"
fn sqlite_near(message: &str) -> Option<String> {
    let rest = &message[message.find("near \"")? + "near \"".len()..];
    Some(rest[..rest.find('"')?].to_owned())
}

fn line_start(sql: &str, line: usize) -> Option<usize> {
    if line <= 1 {
        return Some(0);
    }
    sql.match_indices('\n').nth(line - 2).map(|(i, _)| i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Draft, Driver};

    async fn sqlite_console() -> (tempfile::TempDir, Session, Console) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("q.sqlite3");
        crate::sample::create_sqlite(&path, 25).await.unwrap();
        let mut d = Draft::new();
        d.set_driver(Driver::Sqlite);
        d.path = path.display().to_string();
        let (session, _) = crate::db::open(&d.to_config(false).unwrap(), None).await.unwrap();
        let console = session.console().await.unwrap();
        (dir, session, console)
    }

    #[tokio::test]
    async fn rows_come_back_as_text_with_columns_and_totals() {
        let (_dir, _session, mut console) = sqlite_console().await;
        let out = run(
            &mut console,
            "select id, name, mrr, notes, x'00ff' as raw from customers order by id",
            Some(10),
        )
        .await
        .unwrap();
        assert_eq!(out.columns, ["id", "name", "mrr", "notes", "raw"]);
        assert_eq!((out.total, out.rows.len()), (25, 10));
        assert_eq!(out.rows[0][0].as_deref(), Some("1"));
        assert_eq!(out.rows[0][3], None);
        assert_eq!(out.rows[0][4].as_deref(), Some("(blob, 2 bytes)"));
    }

    #[tokio::test]
    async fn writes_report_rows_affected_and_the_console_keeps_its_transaction() {
        let (_dir, session, mut console) = sqlite_console().await;
        run(&mut console, "begin", None).await.unwrap();
        let out = run(&mut console, "update plans set seats = 99", None).await.unwrap();
        assert_eq!((out.affected, out.total), (3, 0));
        // Not committed: another connection still sees the old values.
        let Session::Sqlite(pool) = &session else { unreachable!() };
        let seats: i64 =
            sqlx::query_scalar("select seats from plans where id = 1").fetch_one(pool).await.unwrap();
        assert_eq!(seats, 3);
        run(&mut console, "rollback", None).await.unwrap();
    }

    #[tokio::test]
    async fn sql_mistakes_are_fixable_and_broken_constraints_arent() {
        let (_dir, _session, mut console) = sqlite_console().await;
        for sql in ["selct 1", "select nope from customers", "select * from nowhere"] {
            assert!(run(&mut console, sql, None).await.unwrap_err().fixable, "{sql}");
        }
        let err = run(&mut console, "insert into plans (id, name, monthly_price) values (1, 'x', 1)", None)
            .await
            .unwrap_err();
        assert!(!err.fixable, "{err:?}");
        assert!(sql_state_fixable(Some("42703")) && sql_state_fixable(Some("22P02")));
        assert!(!sql_state_fixable(Some("42501")) && !sql_state_fixable(Some("23505")));
    }

    #[tokio::test]
    async fn sqlite_errors_point_at_the_token() {
        let (_dir, _session, mut console) = sqlite_console().await;
        let sql = "select id\nfrom customers\nwhere id = 1\nlimt 5";
        let err = run(&mut console, sql, None).await.unwrap_err();
        assert_eq!(err.position, Some(sql.find("limt").unwrap()), "{err:?}");
    }

    #[test]
    fn mysql_and_sqlite_positions_are_read_from_messages() {
        assert_eq!(mysql_line("You have an error in your SQL syntax; ... near 'frm t' at line 2"), Some(2));
        assert_eq!(line_start("select 1\nfrm t", 2), Some(9));
        assert_eq!(sqlite_near("near \"selec\": syntax error").as_deref(), Some("selec"));
    }
}
