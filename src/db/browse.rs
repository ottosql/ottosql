//! Reading tables for the grid: the object list, a table's columns and key,
//! its row count, and pages of rows.
//!
//! Every value is fetched as text that the server itself formats (`::text` in
//! PostgreSQL, `CAST(... AS CHAR)` in MySQL), so any column type, including
//! arrays, JSON, intervals and custom enums, displays the way the database
//! prints it, and nothing above this module needs to know about types.

use std::time::Duration;

use sqlx::AssertSqlSafe;

use super::can::Can;
use super::check;
use super::clause::{self, RowsView};
pub use super::dialect::Dialect;
use super::stop::{self, Stop};
use super::{Failure, Flavor, ReadOnly, Session};

/// Longest value fetched for display, in characters. One more is fetched so
/// a cut value can be recognised; see [`is_cut`].
pub const CELL_CHARS: usize = 1000;
/// Past this, a row count falls back to the server's estimate.
const COUNT_LIMIT: Duration = Duration::from_secs(3);

/// One row, every value as display text; `None` is SQL NULL.
pub type Row = Box<[Option<Box<str>>]>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TableRef {
    /// The schema (PostgreSQL) or database (MySQL); `None` for SQLite.
    pub schema: Option<String>,
    pub name: String,
    pub is_view: bool,
}

#[derive(Clone, Debug)]
pub struct TableInfo {
    pub table: TableRef,
    /// "orders", or "billing.orders" outside the default schema.
    pub label: String,
    /// The server's cheap estimate, where it keeps one.
    pub estimated_rows: Option<u64>,
    /// A PostgreSQL materialized view, which `table.is_view` counts as a view.
    pub materialized: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub type_name: String,
    pub numeric: bool,
    /// MySQL binary columns are fetched as hex, since they aren't text.
    pub(super) binary: bool,
    /// MariaDB's vector, which only VEC_ToText makes text.
    pub(super) vector: bool,
}

impl Column {
    /// Whether it's read as hex, not text.
    pub fn is_binary(&self) -> bool {
        self.binary
    }
}

#[cfg(test)]
impl Column {
    /// A non-binary column, for tests elsewhere in the crate.
    pub(crate) fn for_tests(name: &str, type_name: &str, numeric: bool) -> Self {
        Column { name: name.into(), type_name: type_name.into(), numeric, binary: false, vector: false }
    }
}

/// A column of the primary key (or SQLite's rowid).
#[derive(Clone, Debug, PartialEq)]
pub struct KeyColumn {
    pub name: String,
    pub type_name: String,
    pub numeric: bool,
}

#[derive(Clone, Debug)]
pub struct Shape {
    pub columns: Vec<Column>,
    /// The primary key, or SQLite's rowid: pages are read in its order, and
    /// edited rows are found by it. Empty for views and keyless tables.
    pub key: Vec<KeyColumn>,
    pub rows: u64,
    /// False when counting took too long and `rows` is the server's estimate.
    pub rows_exact: bool,
    /// Why rows can't be edited, when they can't.
    pub read_only: Option<String>,
}

impl Shape {
    /// The key of a fetched row: its exact key values, which [`page`] appends
    /// after the displayed columns.
    pub fn row_key(&self, row: &[Option<Box<str>>]) -> Option<Vec<Option<String>>> {
        let start = self.columns.len();
        let key = row.get(start..start + self.key.len())?;
        Some(key.iter().map(|v| v.as_deref().map(str::to_owned)).collect())
    }
}

impl Session {
    pub fn dialect(&self) -> Dialect {
        match self {
            Session::Postgres(_) => Dialect::Postgres,
            Session::Mysql(..) => Dialect::Mysql,
            Session::Sqlite(_) => Dialect::Sqlite,
        }
    }

    /// What its database can do; what's offered, hidden or warned of follows it.
    pub fn can(&self) -> Can {
        Can::of(self.dialect())
    }

    /// The server's name, as messages and the AI give it: MariaDB's is its own.
    pub fn server(&self) -> &'static str {
        match self {
            Session::Postgres(_) => "PostgreSQL",
            Session::Mysql(_, flavor) => flavor.name(),
            Session::Sqlite(_) => "SQLite",
        }
    }
}

/// True when a fetched value was cut at [`CELL_CHARS`].
pub fn is_cut(value: &str) -> bool {
    value.chars().nth(CELL_CHARS).is_some()
}

const PG_TABLES: &str = "\
    SELECT n.nspname::text, c.relname::text, c.relkind::text, c.reltuples::bigint \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') \
      AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
      AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%' \
    ORDER BY n.nspname <> 'public', n.nspname, c.relname";

const MYSQL_TABLES: &str = "\
    SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(table_type AS CHAR), \
           table_rows, CAST(DATABASE() AS CHAR) \
    FROM information_schema.tables \
    WHERE table_schema = COALESCE(DATABASE(), table_schema) \
      AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
      AND table_type <> 'SEQUENCE' \
    ORDER BY table_schema, table_name";

const SQLITE_TABLES: &str = "\
    SELECT name, type FROM sqlite_schema \
    WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name";

/// Tables and views the user can browse, default schema first.
pub async fn tables(session: &Session) -> Result<Vec<TableInfo>, Failure> {
    let list = match session {
        Session::Postgres(pool) => sqlx::query_as::<_, (String, String, String, i64)>(PG_TABLES)
            .fetch_all(pool)
            .await
            .map_err(failed)?
            .into_iter()
            .map(|(schema, name, kind, estimate)| TableInfo {
                label: if schema == "public" { name.clone() } else { format!("{schema}.{name}") },
                materialized: kind == "m",
                table: TableRef { schema: Some(schema), name, is_view: kind == "v" || kind == "m" },
                // reltuples is -1 until the table has been analysed.
                estimated_rows: u64::try_from(estimate).ok(),
            })
            .collect(),
        Session::Mysql(pool, _) => {
            sqlx::query_as::<_, (String, String, String, Option<u64>, Option<String>)>(MYSQL_TABLES)
                .fetch_all(pool)
                .await
                .map_err(failed)?
                .into_iter()
                .map(|(schema, name, kind, estimate, current)| TableInfo {
                    label: if current.as_deref() == Some(schema.as_str()) {
                        name.clone()
                    } else {
                        format!("{schema}.{name}")
                    },
                    table: TableRef { schema: Some(schema), name, is_view: kind == "VIEW" },
                    estimated_rows: estimate,
                    materialized: false,
                })
                .collect()
        }
        Session::Sqlite(pool) => sqlx::query_as::<_, (String, String)>(SQLITE_TABLES)
            .fetch_all(pool)
            .await
            .map_err(failed)?
            .into_iter()
            .map(|(name, kind)| TableInfo {
                label: name.clone(),
                table: TableRef { schema: None, name, is_view: kind == "view" },
                estimated_rows: None,
                materialized: false,
            })
            .collect(),
    };
    Ok(list)
}

const PG_DATABASES: &str = "\
    SELECT datname::text FROM pg_database \
    WHERE datallowconn AND NOT datistemplate AND has_database_privilege(datname, 'CONNECT') \
    ORDER BY datname";

/// The server's own databases, left out as the tables list leaves them out.
const MYSQL_DATABASES: &str = "\
    SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata \
    WHERE schema_name NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
    ORDER BY schema_name";

/// The other databases on the server a window could be opened on: those the
/// user may connect to. SQLite's file is its one database.
pub async fn databases(session: &Session) -> Result<Vec<String>, Failure> {
    match session {
        Session::Postgres(pool) => sqlx::query_scalar(PG_DATABASES).fetch_all(pool).await.map_err(failed),
        Session::Mysql(pool, _) => sqlx::query_scalar(MYSQL_DATABASES).fetch_all(pool).await.map_err(failed),
        Session::Sqlite(_) => Ok(Vec::new()),
    }
}

const PG_COLUMNS: &str = "\
    SELECT a.attname::text, format_type(a.atttypid, a.atttypmod) \
    FROM pg_attribute a \
    WHERE a.attrelid = $1::regclass AND a.attnum > 0 AND NOT a.attisdropped \
    ORDER BY a.attnum";

const PG_KEY: &str = "\
    SELECT a.attname::text, format_type(a.atttypid, a.atttypmod) \
    FROM pg_index i JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
    WHERE i.indrelid = $1::regclass AND i.indisprimary \
    ORDER BY array_position(i.indkey::int2[], a.attnum)";

const MYSQL_COLUMNS: &str = "\
    SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR), CAST(data_type AS CHAR) \
    FROM information_schema.columns \
    WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position";

const MYSQL_KEY: &str = "\
    SELECT CAST(column_name AS CHAR) FROM information_schema.key_column_usage \
    WHERE table_schema = ? AND table_name = ? AND constraint_name = 'PRIMARY' \
    ORDER BY ordinal_position";

/// A table's columns, without the row count, for autocomplete.
pub async fn columns(session: &Session, table: &TableRef) -> Result<Vec<Column>, Failure> {
    Ok(columns_and_key(session, table).await?.0)
}

/// A table's columns, key and row count.
pub async fn shape(session: &Session, table: &TableRef, estimate: Option<u64>) -> Result<Shape, Failure> {
    let (columns, key) = columns_and_key(session, table).await?;
    finish_shape(session, table, estimate, columns, key).await
}

async fn columns_and_key(
    session: &Session,
    table: &TableRef,
) -> Result<(Vec<Column>, Vec<(String, String)>), Failure> {
    Ok(match session {
        Session::Postgres(pool) => {
            let name = Dialect::Postgres.qualified(table);
            let columns = sqlx::query_as::<_, (String, String)>(PG_COLUMNS)
                .bind(&name)
                .fetch_all(pool)
                .await
                .map_err(failed)?
                .into_iter()
                .map(|(name, type_name)| column(name, type_name, false))
                .collect();
            let key = sqlx::query_as::<_, (String, String)>(PG_KEY)
                .bind(&name)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
            (columns, key)
        }
        Session::Mysql(pool, flavor) => {
            let schema = table.schema.clone().unwrap_or_default();
            let columns = sqlx::query_as::<_, (String, String, String)>(MYSQL_COLUMNS)
                .bind(&schema)
                .bind(&table.name)
                .fetch_all(pool)
                .await
                .map_err(failed)?
                .into_iter()
                .map(|(name, column_type, data_type)| {
                    let binary = is_mysql_binary(&data_type);
                    let vector = *flavor == Flavor::Mariadb && data_type.eq_ignore_ascii_case("vector");
                    Column { vector, ..column(name, column_type, binary) }
                })
                .collect::<Vec<Column>>();
            let names = sqlx::query_scalar::<_, String>(MYSQL_KEY)
                .bind(&schema)
                .bind(&table.name)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
            let key = names
                .into_iter()
                .map(|name| {
                    let type_name = columns.iter().find(|c| c.name == name).map(|c| c.type_name.clone());
                    (name, type_name.unwrap_or_default())
                })
                .collect();
            (columns, key)
        }
        Session::Sqlite(pool) => {
            let info = sqlx::query_as::<_, (String, String, i64)>(
                "SELECT name, type, pk FROM pragma_table_info(?1) ORDER BY cid",
            )
            .bind(&table.name)
            .fetch_all(pool)
            .await
            .map_err(failed)?;
            let mut key: Vec<(i64, String, String)> = info
                .iter()
                .filter(|(_, _, pk)| *pk > 0)
                .map(|(name, type_name, pk)| (*pk, name.clone(), type_name.clone()))
                .collect();
            key.sort();
            let mut key: Vec<(String, String)> = key.into_iter().map(|(_, name, ty)| (name, ty)).collect();
            // A table without a declared key is a rowid table; rowid is its key.
            if key.is_empty() && !table.is_view {
                key.push(("rowid".into(), "INTEGER".into()));
            }
            let columns =
                info.into_iter().map(|(name, type_name, _)| column(name, type_name, false)).collect();
            (columns, key)
        }
    })
}

async fn finish_shape(
    session: &Session,
    table: &TableRef,
    estimate: Option<u64>,
    columns: Vec<Column>,
    key: Vec<(String, String)>,
) -> Result<Shape, Failure> {
    let key: Vec<KeyColumn> = key
        .into_iter()
        .map(|(name, type_name)| KeyColumn { numeric: is_numeric(&type_name), name, type_name })
        .collect();
    let read_only = if table.is_view {
        Some("Views can't be edited here yet.".to_owned())
    } else if key.is_empty() {
        Some("This table has no primary key, so its rows can't be told apart safely for editing.".to_owned())
    } else if key.iter().any(|k| columns.iter().any(|c| c.name == k.name && c.binary)) {
        Some("This table's primary key is binary, which can't be edited here yet.".to_owned())
    } else {
        None
    };

    let (rows, rows_exact) = match recount(session, table).await? {
        Some(rows) => (rows, true),
        None => (estimate.unwrap_or(0), false),
    };
    Ok(Shape { columns, key, rows, rows_exact, read_only })
}

/// Counts a table's rows, or those a filter leaves; `None` when that takes too
/// long, as it can for a large table.
pub async fn recount(session: &Session, table: &TableRef) -> Result<Option<u64>, Failure> {
    count_within_limit(session, table, "", &Stop::new(session.clone())).await
}

/// [`recount`] of the rows a filter leaves.
pub async fn recount_filtered(
    reader: &ReadOnly,
    table: &TableRef,
    filter: &str,
) -> Result<Option<u64>, Failure> {
    count_rows(reader, table, filter, &Stop::new(reader.as_session().clone())).await
}

/// How many rows a filter leaves, which `stop` can end early. It takes a
/// [`ReadOnly`] as [`filtered_page`] does, for the same reason.
pub async fn count_rows(
    reader: &ReadOnly,
    table: &TableRef,
    filter: &str,
    stop: &Stop,
) -> Result<Option<u64>, Failure> {
    let session = reader.as_session();
    check::filter_text(filter, session.dialect())?;
    count_within_limit(session, table, filter, stop).await
}

/// A count given up on is stopped, not just left: it would run on, holding a connection.
async fn count_within_limit(
    session: &Session,
    table: &TableRef,
    filter: &str,
    stop: &Stop,
) -> Result<Option<u64>, Failure> {
    let counting = count(session, table, filter, stop);
    tokio::pin!(counting);
    match tokio::time::timeout(COUNT_LIMIT, &mut counting).await {
        Ok(counted) => counted.map(Some),
        Err(_) => {
            let _ = stop.ask().await;
            let _ = tokio::time::timeout(COUNT_LIMIT, counting).await;
            Ok(None)
        }
    }
}

/// Does `$work` on `$conn` in a transaction from [`Dialect::begin_read_only`], rolled back after.
macro_rules! reading {
    ($conn:expr, $begin:expr, |$tx:ident| $work:expr) => {
        match sqlx::Connection::begin_with(&mut *$conn, $begin).await {
            Ok(mut $tx) => {
                let done = $work.await;
                let _ = $tx.rollback().await;
                done
            }
            Err(e) => Err(e),
        }
    };
}

macro_rules! count_on {
    ($pool:expr, $sql:expr, $stop:expr, $target:path, $reading:expr) => {{
        let mut conn = $pool.acquire().await.map_err(failed)?;
        if !$stop.watch($target(&mut conn).await.map_err(failed)?).await {
            return Err(stop::stopped());
        }
        let query = sqlx::query_scalar(AssertSqlSafe($sql));
        let n: Result<i64, sqlx::Error> = match $reading {
            Some(begin) => reading!(conn, begin, |tx| query.fetch_one(&mut *tx)),
            None => query.fetch_one(&mut *conn).await,
        };
        $stop.done().await;
        n.map_err(failed)?
    }};
}

/// Only [`recount`], with no filter, and [`count_rows`], on a [`ReadOnly`], come here.
async fn count(session: &Session, table: &TableRef, filter: &str, stop: &Stop) -> Result<u64, Failure> {
    let d = session.dialect();
    let mut sql = format!("SELECT count(*) FROM {}", d.qualified(table));
    if !filter.is_empty() {
        sql.push_str(&format!(" WHERE ({filter})"));
    }
    let reading = (!filter.is_empty()).then(|| d.begin_read_only());
    let n = match session {
        Session::Postgres(pool) => count_on!(pool, sql, stop, stop::postgres_target, reading),
        Session::Mysql(pool, _) => count_on!(pool, sql, stop, stop::mysql_target, reading),
        Session::Sqlite(pool) => count_on!(pool, sql, stop, stop::sqlite_target, reading),
    };
    Ok(n.max(0) as u64)
}

/// A value too long for the grid, read whole by its row's key: its length in
/// characters, and its text, cut at `limit` characters when it's longer. `None`
/// is NULL; an error when the row is gone.
pub async fn full_value(
    session: &Session,
    table: &TableRef,
    shape: &Shape,
    key: &[Option<String>],
    col: usize,
    limit: usize,
) -> Result<(u64, Option<String>), Failure> {
    let sql = value_sql(session.dialect(), table, shape, col, limit);
    let values: Vec<String> = key.iter().map(|v| v.clone().unwrap_or_default()).collect();
    let row: Option<(Option<i64>, Option<String>)> = match session {
        Session::Postgres(pool) => {
            let mut q = sqlx::query_as(AssertSqlSafe(sql));
            for v in &values {
                q = q.bind(v.clone());
            }
            q.fetch_optional(pool).await
        }
        Session::Mysql(pool, _) => {
            let mut q = sqlx::query_as(AssertSqlSafe(sql));
            for v in &values {
                q = q.bind(v.clone());
            }
            q.fetch_optional(pool).await
        }
        Session::Sqlite(pool) => {
            let mut q = sqlx::query_as(AssertSqlSafe(sql));
            for v in &values {
                q = q.bind(v.clone());
            }
            q.fetch_optional(pool).await
        }
    }
    .map_err(failed)?;
    let (length, text) = row.ok_or_else(|| Failure::plain("The row is gone; reload the table."))?;
    Ok((length.unwrap_or(0).max(0) as u64, text))
}

/// Rows `offset..offset + limit` by `sort` and then in key order, every value
/// as text: the displayed columns, then the key's exact values (see
/// [`Shape::row_key`]).
/// Fetches a page on a connection of its own. `stop`, for a fetch someone's
/// waiting on, can end it; finding what to stop takes the server one more question.
macro_rules! fetch_page {
    ($pool:expr, $sql:expr, $limit:expr, $offset:expr, $width:expr, $stop:expr, $target:path, $reading:expr) => {{
        let mut conn = $pool.acquire().await.map_err(failed)?;
        if let Some(stop) = $stop
            && !stop.watch($target(&mut conn).await.map_err(failed)?).await
        {
            return Err(stop::stopped());
        }
        let query = sqlx::query(AssertSqlSafe($sql)).bind($limit).bind($offset);
        let rows = match $reading {
            Some(begin) => reading!(conn, begin, |tx| query.fetch_all(&mut *tx)),
            None => query.fetch_all(&mut *conn).await,
        };
        if let Some(stop) = $stop {
            stop.done().await;
        }
        texts(&rows.map_err(failed)?, $width)
    }};
}

pub async fn page(
    session: &Session,
    table: &TableRef,
    shape: &Shape,
    offset: u64,
    limit: u64,
    stop: Option<&Stop>,
) -> Result<Vec<Row>, Failure> {
    page_on(session, table, shape, &RowsView::default(), offset, limit, stop, None).await
}

/// A page narrowed or ordered by what's written in the Filters bar, by a person
/// or the AI. There's no way to run that on a [`Session`] that can write: it takes
/// a [`ReadOnly`], its own read-only transaction and [`check::filter_text`] (AI-11).
pub async fn filtered_page(
    reader: &ReadOnly,
    table: &TableRef,
    shape: &Shape,
    view: &RowsView,
    offset: u64,
    limit: u64,
    stop: Option<&Stop>,
) -> Result<Vec<Row>, Failure> {
    let session = reader.as_session();
    let d = session.dialect();
    check::filter_text(&view.filter, d)?;
    check::filter_text(&view.order, d)?;
    page_on(session, table, shape, view, offset, limit, stop, Some(d.begin_read_only())).await
}

#[allow(clippy::too_many_arguments)]
async fn page_on(
    session: &Session,
    table: &TableRef,
    shape: &Shape,
    view: &RowsView,
    offset: u64,
    limit: u64,
    stop: Option<&Stop>,
    reading: Option<&'static str>,
) -> Result<Vec<Row>, Failure> {
    let sql = page_sql(session.dialect(), table, shape, view);
    let width = shape.columns.len() + shape.key.len();
    let (limit, offset) = (limit as i64, offset as i64);
    match session {
        Session::Postgres(pool) => {
            fetch_page!(pool, sql, limit, offset, width, stop, stop::postgres_target, reading)
        }
        Session::Mysql(pool, _) => {
            fetch_page!(pool, sql, limit, offset, width, stop, stop::mysql_target, reading)
        }
        Session::Sqlite(pool) => {
            fetch_page!(pool, sql, limit, offset, width, stop, stop::sqlite_target, reading)
        }
    }
}

fn texts<R>(rows: &[R], width: usize) -> Result<Vec<Row>, Failure>
where
    R: sqlx::Row,
    usize: sqlx::ColumnIndex<R>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    rows.iter()
        .map(|row| {
            (0..width)
                .map(|i| row.try_get::<Option<String>, _>(i).map(|v| v.map(String::into_boxed_str)))
                .collect::<Result<Row, _>>()
                .map_err(failed)
        })
        .collect()
}

/// The SQL that reads one value by its row's key: its length in characters,
/// and its first `limit` characters.
fn value_sql(d: Dialect, table: &TableRef, shape: &Shape, col: usize, limit: usize) -> String {
    let text = d.as_text(&d.quote(&shape.columns[col].name));
    let wheres: Vec<String> = shape
        .key
        .iter()
        .enumerate()
        .map(|(i, k)| format!("{} = {}", d.quote(&k.name), d.parameter(i + 1, Some(&k.type_name))))
        .collect();
    format!(
        "SELECT {}, {} FROM {} WHERE {}",
        d.text_length(&text),
        d.text_prefix(&text, limit),
        d.qualified(table),
        wheres.join(" AND ")
    )
}

fn page_sql(d: Dialect, table: &TableRef, shape: &Shape, view: &RowsView) -> String {
    let mut columns: Vec<String> =
        shape.columns.iter().map(|c| d.column_preview(c, CELL_CHARS + 1)).collect();
    // A key column's exact value, never cut, so the row can be found again.
    columns.extend(shape.key.iter().map(|k| d.as_text(&d.quote(&k.name))));
    // Named apart from the table's columns. An ORDER BY's bare name means what's selected under
    // that name first, and PostgreSQL names `"id"::text` id, which sorts as text: 1, 10, 100, 11, 2.
    let columns: Vec<String> =
        columns.iter().enumerate().map(|(i, column)| format!("{column} AS ottosql_{i}")).collect();
    format!(
        "SELECT {} FROM {}{} LIMIT {} OFFSET {}",
        columns.join(", "),
        d.qualified(table),
        rows(d, table, shape, view),
        d.parameter(1, None),
        d.parameter(2, None)
    )
}

/// The WHERE and ORDER BY of a table's rows as they're shown: the filter, the
/// sort, then the key, which breaks ties so no row repeats or goes missing
/// between pages.
fn rows(d: Dialect, table: &TableRef, shape: &Shape, view: &RowsView) -> String {
    let from = d.qualified(table);
    let filter = if view.filter.is_empty() { String::new() } else { format!(" WHERE ({})", view.filter) };
    let mut terms = Vec::new();
    if !view.order.is_empty() {
        terms.push(view.order.clone());
    }
    let sorted = clause::order_terms(&view.order, d);
    let sorted_by = |name: &str| sorted.iter().flatten().any(|(column, _)| column.eq_ignore_ascii_case(name));
    terms.extend(
        shape.key.iter().filter(|k| !sorted_by(&k.name)).map(|k| format!("{from}.{}", d.quote(&k.name))),
    );
    let order = if terms.is_empty() { String::new() } else { format!(" ORDER BY {}", terms.join(", ")) };
    format!("{filter}{order}")
}

/// A table's rows as they're shown, every value whole as text, for export:
/// `limit` of them from `offset`, or all.
pub(super) fn whole_sql(
    d: Dialect,
    table: &TableRef,
    shape: &Shape,
    view: &RowsView,
    offset: u64,
    limit: Option<u64>,
) -> String {
    let columns: Vec<String> = shape
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{} AS ottosql_{i}", d.column_text(c)))
        .collect();
    let mut sql =
        format!("SELECT {} FROM {}{}", columns.join(", "), d.qualified(table), rows(d, table, shape, view));
    match (limit, offset) {
        (Some(limit), offset) => sql.push_str(&format!(" LIMIT {limit} OFFSET {offset}")),
        // SQLite and MySQL only take an OFFSET after a LIMIT.
        (None, 0) => {}
        (None, offset) => sql.push_str(&format!(" {}", d.offset_without_limit(offset))),
    }
    sql
}

fn column(name: String, type_name: String, binary: bool) -> Column {
    let numeric = is_numeric(&type_name);
    Column { name, type_name, numeric, binary, vector: false }
}

/// Number-like types, which the grid right-aligns.
pub(crate) fn is_numeric(type_name: &str) -> bool {
    const PREFIXES: [&str; 15] = [
        "int",
        "integer",
        "smallint",
        "bigint",
        "tinyint",
        "mediumint",
        "numeric",
        "decimal",
        "real",
        "double",
        "float",
        "money",
        "serial",
        "bigserial",
        "smallserial",
    ];
    let t = type_name.trim().to_ascii_lowercase();
    // Prefix plus a boundary, so "interval" and "point" don't count as int.
    PREFIXES.iter().any(|p| {
        t.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(['(', ' ', '4', '8', '2']))
    })
}

/// Dates, times and timestamps, by type name: PostgreSQL's, MySQL's (and
/// its `year`) and SQLite's declared ones. Not intervals, ranges or arrays.
/// Whether a column holds plain text, where an empty string is a value of its
/// own. One with no type is SQLite's, and takes anything.
pub(crate) fn is_textual(type_name: &str) -> bool {
    const PREFIXES: [&str; 13] = [
        "char",
        "character",
        "varchar",
        "nchar",
        "nvarchar",
        "native character",
        "varying character",
        "text",
        "tinytext",
        "mediumtext",
        "longtext",
        "citext",
        "clob",
    ];
    let t = type_name.trim().to_ascii_lowercase();
    t.is_empty()
        || (!t.ends_with("[]")
            && PREFIXES.iter().any(|p| {
                t.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(['(', ' ']))
            }))
}

pub(crate) fn is_temporal(type_name: &str) -> bool {
    const PREFIXES: [&str; 7] = ["date", "datetime", "time", "timetz", "timestamp", "timestamptz", "year"];
    let t = type_name.trim().to_ascii_lowercase();
    !t.ends_with("[]")
        && PREFIXES
            .iter()
            .any(|p| t.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(['(', ' '])))
}

fn is_mysql_binary(data_type: &str) -> bool {
    matches!(
        data_type.to_ascii_lowercase().as_str(),
        "binary"
            | "varbinary"
            | "tinyblob"
            | "blob"
            | "mediumblob"
            | "longblob"
            | "bit"
            | "geometry"
            | "point"
            | "linestring"
            | "polygon"
    )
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

    #[test]
    fn numeric_types_are_recognised_without_false_friends() {
        for t in
            ["integer", "bigint", "numeric(10,2)", "double precision", "int(11)", "INTEGER", "int8", "float4"]
        {
            assert!(is_numeric(t), "{t}");
        }
        for t in ["interval", "point", "text", "timestamp with time zone", "character varying(255)", ""] {
            assert!(!is_numeric(t), "{t}");
        }
    }

    #[test]
    fn dates_and_times_are_recognised_without_false_friends() {
        for t in [
            "date",
            "timestamp(3) with time zone",
            "time without time zone",
            "timestamptz",
            "TIMETZ",
            "datetime(6)",
            "year",
            "DATETIME",
        ] {
            assert!(is_temporal(t), "{t}");
        }
        for t in
            ["interval", "daterange", "tsrange", "date[]", "timestamp with time zone[]", "text", "dated", ""]
        {
            assert!(!is_temporal(t), "{t}");
        }
    }

    #[test]
    fn postgres_types_are_labelled_by_their_short_names() {
        for (long, short) in [
            ("timestamp with time zone", "timestamptz"),
            ("timestamp(3) with time zone", "timestamptz(3)"),
            ("timestamp without time zone", "timestamp"),
            ("timestamp(0) without time zone", "timestamp(0)"),
            ("time with time zone", "timetz"),
            ("time without time zone", "time"),
            ("character varying(255)", "varchar(255)"),
            ("character varying", "varchar"),
            ("character(2)", "char(2)"),
            ("bit varying(8)", "varbit(8)"),
            ("timestamp with time zone[]", "timestamptz[]"),
            ("character varying(20)[][]", "varchar(20)[][]"),
            ("smallint", "int2"),
            ("integer", "int4"),
            ("bigint", "int8"),
            ("real", "float4"),
            ("double precision", "float8"),
            ("boolean", "bool"),
            ("integer[]", "int4[]"),
            // The driver's names, in query results, are these already.
            ("int4", "int4"),
            ("float8", "float8"),
            ("bpchar", "char"),
            // Kept: not a built-in long name.
            ("numeric(12,2)", "numeric(12,2)"),
            ("character_set", "character_set"),
            ("\"Mood\"", "\"Mood\""),
            ("interval", "interval"),
        ] {
            assert_eq!(Dialect::Postgres.type_label(long), short, "{long}");
        }
        // MySQL's and SQLite's are left as they are.
        assert_eq!(Dialect::Mysql.type_label("datetime(3)"), "datetime(3)");
        assert_eq!(Dialect::Sqlite.type_label("timestamp with time zone"), "timestamp with time zone");
    }

    #[test]
    fn identifiers_are_quoted_per_dialect() {
        let t = TableRef { schema: Some("sales".into()), name: "or\"ders".into(), is_view: false };
        assert_eq!(Dialect::Postgres.qualified(&t), "\"sales\".\"or\"\"ders\"");
        let t = TableRef { schema: Some("app".into()), name: "or`ders".into(), is_view: false };
        assert_eq!(Dialect::Mysql.qualified(&t), "`app`.`or``ders`");
        let t = TableRef { schema: None, name: "orders".into(), is_view: false };
        assert_eq!(Dialect::Sqlite.qualified(&t), "\"orders\"");
    }

    /// What each database is sent to read a page, a table whole from an offset,
    /// and one value: binary and MySQL's vectors as text, the key whole.
    #[test]
    fn each_database_reads_values_as_text_its_own_way() {
        let vector = Column { vector: true, ..column("v".into(), "vector".into(), false) };
        let shape = Shape {
            columns: vec![
                column("id".into(), "int".into(), false),
                column("raw".into(), "blob".into(), true),
                vector,
            ],
            key: vec![KeyColumn { name: "id".into(), type_name: "int".into(), numeric: true }],
            rows: 0,
            rows_exact: true,
            read_only: None,
        };
        let t = TableRef { schema: Some("app".into()), name: "files".into(), is_view: false };
        let view = RowsView { filter: String::new(), order: String::new() };
        let (pg, my, lite) = (Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite);

        assert_eq!(
            page_sql(pg, &t, &shape, &view),
            r#"SELECT left("id"::text, 1001) AS ottosql_0, left("raw"::text, 1001) AS ottosql_1, left("v"::text, 1001) AS ottosql_2, "id"::text AS ottosql_3 FROM "app"."files" ORDER BY "app"."files"."id" LIMIT $1 OFFSET $2"#
        );
        assert_eq!(
            page_sql(my, &t, &shape, &view),
            "SELECT LEFT(CAST(`id` AS CHAR CHARACTER SET utf8mb4), 1001) AS ottosql_0, CONCAT('0x', LEFT(HEX(`raw`), 1001)) AS ottosql_1, LEFT(VEC_ToText(`v`), 1001) AS ottosql_2, CAST(`id` AS CHAR CHARACTER SET utf8mb4) AS ottosql_3 FROM `app`.`files` ORDER BY `app`.`files`.`id` LIMIT ? OFFSET ?"
        );
        assert_eq!(
            page_sql(lite, &t, &shape, &view),
            r#"SELECT CASE typeof("id") WHEN 'blob' THEN '(blob, ' || length("id") || ' bytes)' ELSE substr(CAST("id" AS TEXT), 1, 1001) END AS ottosql_0, CASE typeof("raw") WHEN 'blob' THEN '(blob, ' || length("raw") || ' bytes)' ELSE substr(CAST("raw" AS TEXT), 1, 1001) END AS ottosql_1, CASE typeof("v") WHEN 'blob' THEN '(blob, ' || length("v") || ' bytes)' ELSE substr(CAST("v" AS TEXT), 1, 1001) END AS ottosql_2, CAST("id" AS TEXT) AS ottosql_3 FROM "files" ORDER BY "files"."id" LIMIT ? OFFSET ?"#
        );

        // Whole, from an offset with no limit, which MySQL and SQLite only take after one.
        assert_eq!(
            whole_sql(pg, &t, &shape, &view, 40, None),
            r#"SELECT "id"::text AS ottosql_0, "raw"::text AS ottosql_1, "v"::text AS ottosql_2 FROM "app"."files" ORDER BY "app"."files"."id" OFFSET 40"#
        );
        assert_eq!(
            whole_sql(my, &t, &shape, &view, 40, None),
            "SELECT CAST(`id` AS CHAR CHARACTER SET utf8mb4) AS ottosql_0, CONCAT('0x', HEX(`raw`)) AS ottosql_1, VEC_ToText(`v`) AS ottosql_2 FROM `app`.`files` ORDER BY `app`.`files`.`id` LIMIT 18446744073709551615 OFFSET 40"
        );
        assert_eq!(
            whole_sql(lite, &t, &shape, &view, 40, None),
            r#"SELECT CASE typeof("id") WHEN 'blob' THEN '0x' || hex("id") ELSE CAST("id" AS TEXT) END AS ottosql_0, CASE typeof("raw") WHEN 'blob' THEN '0x' || hex("raw") ELSE CAST("raw" AS TEXT) END AS ottosql_1, CASE typeof("v") WHEN 'blob' THEN '0x' || hex("v") ELSE CAST("v" AS TEXT) END AS ottosql_2 FROM "files" ORDER BY "files"."id" LIMIT -1 OFFSET 40"#
        );
        for d in [pg, my, lite] {
            assert!(whole_sql(d, &t, &shape, &view, 40, Some(10)).ends_with(" LIMIT 10 OFFSET 40"));
            assert!(!whole_sql(d, &t, &shape, &view, 0, None).contains("OFFSET"));
        }

        // One value, whole, by its key.
        assert_eq!(
            value_sql(pg, &t, &shape, 1, 5000),
            r#"SELECT char_length("raw"::text)::int8, left("raw"::text, 5000) FROM "app"."files" WHERE "id" = CAST($1 AS int)"#
        );
        assert_eq!(
            value_sql(my, &t, &shape, 1, 5000),
            "SELECT CHAR_LENGTH(CAST(`raw` AS CHAR CHARACTER SET utf8mb4)), LEFT(CAST(`raw` AS CHAR CHARACTER SET utf8mb4), 5000) FROM `app`.`files` WHERE `id` = ?"
        );
        assert_eq!(
            value_sql(lite, &t, &shape, 1, 5000),
            r#"SELECT length(CAST("raw" AS TEXT)), substr(CAST("raw" AS TEXT), 1, 5000) FROM "files" WHERE "id" = ?"#
        );
    }

    #[test]
    fn page_sql_orders_by_key_and_casts_to_text() {
        let shape = Shape {
            columns: vec![
                column("id".into(), "integer".into(), false),
                column("email".into(), "text".into(), false),
            ],
            key: vec![KeyColumn { name: "id".into(), type_name: "integer".into(), numeric: true }],
            rows: 0,
            rows_exact: true,
            read_only: None,
        };
        let t = TableRef { schema: Some("public".into()), name: "users".into(), is_view: false };
        let view = |filter: &str, order: &str| RowsView { filter: filter.into(), order: order.into() };
        assert_eq!(
            page_sql(Dialect::Postgres, &t, &shape, &view("", "")),
            "SELECT left(\"id\"::text, 1001) AS ottosql_0, left(\"email\"::text, 1001) AS ottosql_1, \
             \"id\"::text AS ottosql_2 \
             FROM \"public\".\"users\" ORDER BY \"public\".\"users\".\"id\" LIMIT $1 OFFSET $2"
        );

        // A sort goes first as written, with the key after it to break ties.
        let tail = |filter: &str, order: &str| {
            let sql = page_sql(Dialect::Postgres, &t, &shape, &view(filter, order));
            sql[sql.find("\"users\"").unwrap() + 7..].to_owned()
        };
        assert_eq!(
            tail("", "email DESC"),
            " ORDER BY email DESC, \"public\".\"users\".\"id\" LIMIT $1 OFFSET $2"
        );
        // Sorted by the key, it isn't named twice.
        assert_eq!(tail("", "id ASC"), " ORDER BY id ASC LIMIT $1 OFFSET $2");
        assert_eq!(tail("", "ID DESC NULLS LAST"), " ORDER BY ID DESC NULLS LAST LIMIT $1 OFFSET $2");
        // An expression might not hold the key, so it still breaks ties.
        assert_eq!(
            tail("", "lower(email)"),
            " ORDER BY lower(email), \"public\".\"users\".\"id\" LIMIT $1 OFFSET $2"
        );
        // A filter goes in brackets, so its OR can't undo what's around it.
        assert_eq!(
            tail("a = 1 OR b = 2", "email"),
            " WHERE (a = 1 OR b = 2) ORDER BY email, \"public\".\"users\".\"id\" LIMIT $1 OFFSET $2"
        );
    }

    #[test]
    fn a_table_with_no_key_has_only_its_sort() {
        let shape = Shape {
            columns: vec![column("email".into(), "text".into(), false)],
            key: Vec::new(),
            rows: 0,
            rows_exact: true,
            read_only: None,
        };
        let t = TableRef { schema: None, name: "logs".into(), is_view: true };
        let plain = RowsView::default();
        assert!(page_sql(Dialect::Mysql, &t, &shape, &plain).ends_with("FROM `logs` LIMIT ? OFFSET ?"));
        let sorted = RowsView { filter: String::new(), order: "email ASC".into() };
        assert!(
            page_sql(Dialect::Mysql, &t, &shape, &sorted)
                .ends_with("FROM `logs` ORDER BY email ASC LIMIT ? OFFSET ?")
        );
    }

    #[test]
    fn text_columns_are_told_from_the_rest() {
        for t in [
            "text",
            "TEXT",
            "varchar(40)",
            "character varying",
            "character varying(20)",
            "char(2)",
            "longtext",
            "citext",
            "NVARCHAR(10)",
            "",
        ] {
            assert!(is_textual(t), "{t}");
        }
        for t in [
            "integer",
            "numeric(10,2)",
            "date",
            "timestamptz",
            "json",
            "jsonb",
            "uuid",
            "boolean",
            "bytea",
            "text[]",
            "enum('a','b')",
            "inet",
        ] {
            assert!(!is_textual(t), "{t}");
        }
    }

    #[test]
    fn cut_values_are_recognised() {
        assert!(!is_cut(&"x".repeat(CELL_CHARS)));
        assert!(is_cut(&"x".repeat(CELL_CHARS + 1)));
    }
}
