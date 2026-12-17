//! What the AI panel reads from the database by itself (REQUIREMENTS.md AI-2,
//! AI-9): the schema it tells the AI about, EXPLAIN for the SQL a question is
//! about, and the row count that previews what a change would touch.
//!
//! EXPLAIN and counts run on a connection of their own, never the window's
//! console (an open transaction there would take them in), inside a read-only
//! transaction that is rolled back, under a time limit. (MySQL refuses EXPLAIN
//! of a change in a read-only transaction, so there it gets an ordinary one;
//! EXPLAIN without ANALYZE never runs what it plans.) The connection is closed
//! afterwards, so nothing set on it goes back to the pool. Only one statement
//! ever runs: SQL holding a `;` anywhere but at its end is refused, whatever
//! the tokenizer makes of it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use sqlx::{AssertSqlSafe, Column as _, Connection as _, Either, Row as _};

use super::browse::{self, TableInfo, TableRef};
use super::clause;
use super::query::{Outcome, cell, collect};
use super::{Failure, Flavor, ReadOnly, Session};
use crate::editor::sql::{self, Dialect, Kind, Token};

/// How long a check may run on the server.
const TIME_LIMIT: Duration = Duration::from_secs(15);
/// How long a lookup may, as it holds up what the AI wrote.
const LOOKUP_LIMIT: Duration = Duration::from_secs(2);
/// Plan rows kept; plans longer than this are cut.
const PLAN_ROWS: usize = 400;

/// A query plan, as the server prints it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub text: String,
    pub elapsed: Duration,
}

/// Runs EXPLAIN on one statement, without running it.
pub async fn explain(session: &Session, statement: &str) -> Result<Plan, Failure> {
    let dialect = session.dialect();
    let statement = explainable(statement, dialect)?;
    let sql = dialect.explain(statement);
    let started = Instant::now();
    let outcome = read_only(session, &sql, PLAN_ROWS, Check::Explain).await?;
    Ok(Plan { text: plan_text(&outcome, dialect), elapsed: started.elapsed() })
}

/// Runs a read-only query of OttoSQL's own and returns its first row, as text, or says why there's
/// none: its time limit ran out, or it failed.
pub(crate) async fn first_row(session: &Session, sql: &str) -> Result<Vec<Option<String>>, Unanswered> {
    let outcome = read_only_within(session, sql, 1, Check::Count, TIME_LIMIT).await?;
    let row = outcome.rows.into_iter().next().unwrap_or_default();
    Ok(row.into_iter().map(|v| v.map(String::from)).collect())
}

/// Runs a read-only `SELECT count(*) …` and reads the number it returns.
pub async fn count(session: &Session, query: &str) -> Result<u64, Failure> {
    let query = countable(query, session.dialect())?;
    let outcome = read_only(session, query, 1, Check::Count).await?;
    let first = outcome.rows.first().and_then(|row| row.first()).cloned().flatten();
    first
        .and_then(|value| value.trim().parse::<u64>().ok())
        .ok_or_else(|| Failure::plain("The count query didn't return a number."))
}

/// Runs a query for the filter panel's Ask under the short limit, keeping its
/// first `keep` rows. It may hold what the AI wrote, so it has to pass
/// [`select_only`], and it can only run on connections that can't write.
pub(super) async fn lookup(reader: &ReadOnly, query: &str, keep: usize) -> Result<Outcome, Failure> {
    let session = reader.as_session();
    let query = select_only(query, session.dialect())?;
    read_only_within(session, query, keep, Check::Count, LOOKUP_LIMIT).await.map_err(Failure::from)
}

/// Counts the rows of `child` whose `columns` hold `values`: the rows a
/// foreign key points from, at a row about to be deleted. The query is built
/// here, from quoted names and escaped values, so it needn't pass the checks
/// [`count`] puts on SQL from elsewhere; it runs read-only all the same.
pub async fn referencing(
    session: &Session,
    child: &browse::TableRef,
    columns: &[String],
    values: &[String],
) -> Result<u64, Failure> {
    let d = session.dialect();
    // Quoted even when numeric: each database reads a quoted literal as the column's type.
    let matches: Vec<String> = columns
        .iter()
        .zip(values)
        .map(|(c, v)| format!("{} = {}", d.quote(c), super::write::literal(d, Some(v), false)))
        .collect();
    let sql = format!("SELECT count(*) FROM {} WHERE {}", d.qualified(child), matches.join(" AND "));
    let outcome = read_only(session, &sql, 1, Check::Count).await?;
    let first = outcome.rows.first().and_then(|row| row.first()).cloned().flatten();
    first
        .and_then(|value| value.trim().parse::<u64>().ok())
        .ok_or_else(|| Failure::plain("The count didn't return a number."))
}

/// PostgreSQL's estimated total cost, from the top line of a text plan:
/// `Sort  (cost=912400.10..912400.11 rows=3 width=48)` gives 912400.11.
pub fn pg_cost(plan: &str) -> Option<f64> {
    let line = plan.lines().next()?;
    let rest = &line[line.find("cost=")? + "cost=".len()..];
    let total = &rest[rest.find("..")? + 2..];
    total.split(|c: char| !(c.is_ascii_digit() || c == '.')).next()?.parse().ok()
}

/// The statement, when EXPLAIN may be put in front of it: one statement that
/// reads or changes rows (EXPLAIN shows a change's plan without making it).
fn explainable(statement: &str, dialect: Dialect) -> Result<&str, Failure> {
    let statement = single(statement)?;
    let first = first_word(statement, dialect).unwrap_or_default().to_ascii_uppercase();
    const PLANNED: &[&str] =
        &["SELECT", "WITH", "INSERT", "UPDATE", "DELETE", "MERGE", "VALUES", "TABLE", "REPLACE"];
    if !PLANNED.contains(&first.as_str()) {
        return Err(Failure::plain("EXPLAIN only covers statements that read or change rows."));
    }
    no_side_effects(statement, dialect)?;
    Ok(statement)
}

/// The query, when it only reads: one SELECT (or WITH … SELECT) that names
/// nothing that writes, locks or waits.
fn countable(query: &str, dialect: Dialect) -> Result<&str, Failure> {
    let query = single(query)?;
    let first = first_word(query, dialect).unwrap_or_default().to_ascii_uppercase();
    let refused = || Failure::plain("The count query wasn't read-only, so it wasn't run.");
    if !(first == "SELECT" || first == "WITH") || sql::is_write(query, dialect) {
        return Err(refused());
    }
    const WRITES: &[&str] = &["INTO", "INSERT", "UPDATE", "DELETE", "MERGE", "LOCK"];
    let tokens = sql::tokens(query, dialect);
    if tokens
        .iter()
        .filter(|t| t.kind == Kind::Keyword || t.kind == Kind::Word)
        .any(|t| WRITES.iter().any(|w| w.eq_ignore_ascii_case(&query[t.range.clone()])))
    {
        return Err(refused());
    }
    no_side_effects(query, dialect)?;
    Ok(query)
}

/// Functions that act on the server, the session or the file system, or
/// just wait, even inside a SELECT.
const ACTING: &[&str] = &[
    "pg_sleep",
    "pg_sleep_for",
    "pg_sleep_until",
    "sleep",
    "benchmark",
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_read_file",
    "pg_read_binary_file",
    "pg_ls_dir",
    "pg_stat_file",
    "lo_import",
    "lo_export",
    "dblink",
    "dblink_exec",
    "load_file",
    "set_config",
    "setval",
    "nextval",
    "pg_advisory_lock",
    "pg_advisory_xact_lock",
    "get_lock",
    "load_extension",
    "writefile",
    "readfile",
];

/// What can stand before a bracket without being a call.
const NOT_CALLS: &[&str] = &[
    "AGAINST",
    "ALL",
    "AND",
    "ANY",
    "ARRAY",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "DISTINCT",
    "ELSE",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "FILTER",
    "FROM",
    "GLOB",
    "GROUP",
    "HAVING",
    "ILIKE",
    "IN",
    "INTERSECT",
    "IS",
    "JOIN",
    "LIKE",
    "LIMIT",
    "MATCH",
    "NOT",
    "OFFSET",
    "ON",
    "OR",
    "OVER",
    "REGEXP",
    "RLIKE",
    "ROW",
    "SELECT",
    "SIMILAR",
    "SOME",
    "THEN",
    "TO",
    "UNION",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
];

/// Calls that only work out a value, across the three databases. Anything else
/// might be a function of someone's own, which can do what it likes.
const READING_CALLS: &[&str] = &[
    "abs",
    "adddate",
    "age",
    "avg",
    "bit",
    "btrim",
    "cast",
    "ceil",
    "ceiling",
    "char",
    "char_length",
    "character",
    "character_length",
    "coalesce",
    "concat",
    "concat_ws",
    "convert",
    "count",
    "curdate",
    "current_date",
    "current_time",
    "current_timestamp",
    "curtime",
    "date",
    "date_add",
    "date_format",
    "date_part",
    "date_sub",
    "date_trunc",
    "datediff",
    "datetime",
    "day",
    "dayname",
    "dayofmonth",
    "dayofweek",
    "decimal",
    "extract",
    "floor",
    "from_unixtime",
    "greatest",
    "hour",
    "if",
    "ifnull",
    "iif",
    "initcap",
    "instr",
    "interval",
    "isnull",
    "json_contains",
    "json_extract",
    "json_unquote",
    "julianday",
    "last_day",
    "least",
    "left",
    "length",
    "localtimestamp",
    "locate",
    "lower",
    "lpad",
    "ltrim",
    "make_date",
    "make_interval",
    "max",
    "min",
    "minute",
    "mod",
    "month",
    "monthname",
    "now",
    "nullif",
    "numeric",
    "octet_length",
    "position",
    "power",
    "quarter",
    "regexp_like",
    "regexp_replace",
    "regexp_substr",
    "replace",
    "reverse",
    "right",
    "round",
    "rpad",
    "rtrim",
    "second",
    "sign",
    "split_part",
    "sqrt",
    "str_to_date",
    "strftime",
    "strpos",
    "subdate",
    "substr",
    "substring",
    "sum",
    "time",
    "timestamp",
    "timestampadd",
    "timestampdiff",
    "timestamptz",
    "to_char",
    "to_date",
    "to_timestamp",
    "translate",
    "trim",
    "trunc",
    "truncate",
    "unix_timestamp",
    "unixepoch",
    "upper",
    "varchar",
    "week",
    "weekday",
    "year",
];

/// A query whose results are exported can be run again for all its rows when
/// it only reads (proposal 22): one statement that changes nothing and calls
/// nothing in [`ACTING`]. It runs on a [`ReadOnly`] all the same.
pub fn rerunnable(statement: &str, dialect: Dialect) -> Result<&str, Failure> {
    let statement = single(statement)?;
    if sql::is_write(statement, dialect) {
        return Err(Failure::plain("It changes data, so it isn't run again."));
    }
    no_side_effects(statement, dialect)?;
    Ok(statement)
}

/// What the filter panel's Ask may run on the database, stricter than
/// [`countable`] as nobody has seen it before it runs: one statement that's a
/// plain SELECT, taking no locks, whose only calls are in [`READING_CALLS`].
/// Anything else, or anything that can't be read for certain, isn't run.
fn select_only(query: &str, dialect: Dialect) -> Result<&str, Failure> {
    let query = countable(query, dialect)?;
    let refused = || Failure::plain("That isn't only a SELECT, so it wasn't run.");
    // A server may read a backslash in a string differently from the tokens below.
    if query.contains('\\') {
        return Err(refused());
    }
    let tokens: Vec<Token> =
        sql::tokens(query, dialect).into_iter().filter(|t| t.kind != Kind::Space).collect();
    let text = |at: usize| tokens.get(at).map_or("", |t: &Token| &query[t.range.clone()]);
    let is = |at: usize, word: &str| text(at).eq_ignore_ascii_case(word);
    // MySQL runs what's in /*! ... */.
    if !is(0, "SELECT") || tokens.iter().any(|t| t.kind == Kind::Comment) {
        return Err(refused());
    }
    for (at, token) in tokens.iter().enumerate() {
        if is(at, "FOR") && (is(at + 1, "SHARE") || is(at + 1, "KEY")) {
            return Err(refused());
        }
        if text(at + 1) != "(" || matches!(token.kind, Kind::Punct | Kind::Number) {
            continue;
        }
        let word = text(at);
        let plain = matches!(token.kind, Kind::Word | Kind::Keyword);
        // `other.lower(` or `"lower"(` isn't the one that's known.
        let of_a_schema = at > 0 && text(at - 1) == ".";
        let known = NOT_CALLS.iter().chain(READING_CALLS).any(|k| k.eq_ignore_ascii_case(word));
        if !(plain && known && !of_a_schema) {
            return Err(Failure::plain(format!("It calls {word}, which isn't run from here.")));
        }
    }
    Ok(query)
}

/// Calls a filter may not make, beyond [`ACTING`]: these run SQL handed to them
/// as text, or a command on the server. See [`filter_text`].
const FILTER_ACTING: &[&str] = &[
    "query_to_xml",
    "query_to_xml_and_xmlschema",
    "query_to_xmlschema",
    "sys_eval",
    "sys_exec",
    "ts_rewrite",
    "ts_stat",
];

/// What's in the Filters bar, whoever wrote it, before ↩ runs it (AI-11). The
/// connection is read-only, but a call can get round that, and a list can't know
/// every call: so this names what's known to, and someone's own functions still
/// run, read-only. Only calls count, so a column called `sleep` is fine.
pub(super) fn filter_text(text: &str, dialect: Dialect) -> Result<(), Failure> {
    if let Some(problem) = clause::problem(text) {
        return Err(Failure::plain(problem));
    }
    let tokens: Vec<Token> =
        sql::tokens(text, dialect).into_iter().filter(|t| t.kind != Kind::Space).collect();
    for pair in tokens.windows(2) {
        let [name, bracket] = pair else { continue };
        if &text[bracket.range.clone()] != "("
            || !matches!(name.kind, Kind::Word | Kind::Keyword | Kind::Quoted | Kind::Str)
        {
            continue;
        }
        let word = text[name.range.clone()].trim_matches(['"', '`', '[', ']', '\'']);
        let listed = ACTING.iter().chain(FILTER_ACTING).any(|f| f.eq_ignore_ascii_case(word));
        // dblink's are many, and connect elsewhere. A backslash may be spelling a name in U&"...".
        if listed || word.to_ascii_lowercase().starts_with("dblink") || word.contains('\\') {
            return Err(Failure::plain(format!("It calls {word}, which isn't run from here.")));
        }
    }
    Ok(())
}

fn no_side_effects(statement: &str, dialect: Dialect) -> Result<(), Failure> {
    for token in sql::tokens(statement, dialect) {
        if !matches!(token.kind, Kind::Word | Kind::Keyword | Kind::Quoted) {
            continue;
        }
        let word = statement[token.range].trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']');
        if ACTING.iter().any(|f| f.eq_ignore_ascii_case(word)) {
            return Err(Failure::plain(format!("It calls {word}, which isn't run from here.")));
        }
    }
    Ok(())
}

/// One statement without its trailing `;`, or a refusal.
fn single(sql: &str) -> Result<&str, Failure> {
    let trimmed = sql.trim();
    let trimmed = trimmed.strip_suffix(';').unwrap_or(trimmed).trim_end();
    if trimmed.is_empty() {
        Err(Failure::plain("There's no SQL to check."))
    } else if trimmed.contains(';') {
        Err(Failure::plain("Only one statement at a time is checked."))
    } else {
        Ok(trimmed)
    }
}

fn first_word(statement: &str, dialect: Dialect) -> Option<&str> {
    sql::tokens(statement, dialect)
        .into_iter()
        .find(|t| matches!(t.kind, Kind::Keyword | Kind::Word))
        .map(|t| &statement[t.range])
}

/// Runs a statement whose result doesn't matter, such as BEGIN. A macro, as
/// a generic function over executors can't be sent to the runtime.
macro_rules! exec {
    ($conn:expr, $sql:expr) => {
        sqlx::raw_sql(AssertSqlSafe(String::from($sql))).execute($conn).await.map_err(failed)?
    };
}

/// Runs one checked statement in a transaction that is rolled back, on a
/// connection of its own, keeping the first `keep` rows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    Explain,
    Count,
}

async fn read_only(session: &Session, sql: &str, keep: usize, check: Check) -> Result<Outcome, Failure> {
    read_only_within(session, sql, keep, check, TIME_LIMIT).await.map_err(Failure::from)
}

/// Why a read-only check gave no answer.
#[derive(Debug)]
pub(crate) enum Unanswered {
    /// It ran past its time limit: the server stopped it, or no answer came back in time.
    TookTooLong(Duration),
    Failed(Failure),
}

impl From<Failure> for Unanswered {
    fn from(failure: Failure) -> Self {
        Unanswered::Failed(failure)
    }
}

impl From<Unanswered> for Failure {
    fn from(why: Unanswered) -> Self {
        match why {
            Unanswered::TookTooLong(limit) => {
                Failure::plain(format!("It took longer than {} s.", limit.as_secs()))
            }
            Unanswered::Failed(failure) => failure,
        }
    }
}

/// A query's error, or its time limit run out: PostgreSQL's statement_timeout (query_canceled,
/// 57014), MySQL's max_execution_time (ER_QUERY_TIMEOUT, 3024) or MariaDB's max_statement_time
/// (ER_STATEMENT_TIMEOUT, 1969).
fn unanswered(err: sqlx::Error, within: Duration) -> Unanswered {
    if let sqlx::Error::Database(db) = &err {
        let mysql = db.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>().map(|e| e.number());
        if db.code().as_deref() == Some("57014") || matches!(mysql, Some(3024 | 1969)) {
            return Unanswered::TookTooLong(within);
        }
    }
    Unanswered::Failed(failed(err))
}

async fn read_only_within(
    session: &Session,
    sql: &str,
    keep: usize,
    check: Check,
    within: Duration,
) -> Result<Outcome, Unanswered> {
    let limit = within.as_millis();
    let work = async {
        match session {
            Session::Postgres(pool) => {
                let mut conn = pool.acquire().await.map_err(failed)?.detach();
                let result = async {
                    exec!(&mut conn, "BEGIN READ ONLY");
                    exec!(&mut conn, &format!("SET LOCAL statement_timeout = {limit}"));
                    let outcome =
                        collect!(&mut conn, sql, Some(keep), false).map_err(|e| unanswered(e, within));
                    exec!(&mut conn, "ROLLBACK");
                    outcome
                }
                .await;
                let _ = conn.close().await;
                result
            }
            Session::Mysql(pool, flavor) => {
                let mut conn = pool.acquire().await.map_err(failed)?.detach();
                let result = async {
                    let limit = match flavor {
                        Flavor::Mysql => format!("SET SESSION max_execution_time = {limit}"),
                        // MariaDB's is in seconds, and stops any statement, not only a SELECT.
                        Flavor::Mariadb => {
                            format!("SET SESSION max_statement_time = {}", within.as_secs_f64())
                        }
                    };
                    exec!(&mut conn, &limit);
                    // MySQL refuses even EXPLAIN UPDATE in a read-only
                    // transaction. EXPLAIN never runs the statement, so it
                    // goes in an ordinary one, rolled back all the same.
                    let begin = match check {
                        Check::Explain => "START TRANSACTION",
                        Check::Count => "START TRANSACTION READ ONLY",
                    };
                    exec!(&mut conn, begin);
                    let outcome =
                        collect!(&mut conn, sql, Some(keep), true).map_err(|e| unanswered(e, within));
                    exec!(&mut conn, "ROLLBACK");
                    outcome
                }
                .await;
                let _ = conn.close().await;
                result
            }
            Session::Sqlite(pool) => {
                let mut conn = pool.acquire().await.map_err(failed)?.detach();
                let result = async {
                    exec!(&mut conn, "PRAGMA query_only = ON");
                    exec!(&mut conn, "BEGIN");
                    let outcome =
                        collect!(&mut conn, sql, Some(keep), false).map_err(|e| unanswered(e, within));
                    exec!(&mut conn, "ROLLBACK");
                    outcome
                }
                .await;
                let _ = conn.close().await;
                result
            }
        }
    };
    // The server's own limit should stop it first; this covers a stuck network.
    tokio::time::timeout(within + within / 3, work).await.map_err(|_| Unanswered::TookTooLong(within))?
}

fn failed(err: sqlx::Error) -> Failure {
    match err {
        sqlx::Error::Database(db) => Failure::plain(db.message()),
        other => Failure::plain(other.to_string()),
    }
}

/// A plan as text: PostgreSQL's lines as they are, MySQL's table as rows of
/// `column: value`, SQLite's steps indented under their parents.
fn plan_text(outcome: &Outcome, dialect: Dialect) -> String {
    let value =
        |row: &[Option<Box<str>>], i: usize| row.get(i).cloned().flatten().unwrap_or_else(|| "NULL".into());
    let mut lines: Vec<String> = match dialect {
        Dialect::Postgres => outcome.rows.iter().map(|row| value(row, 0).into()).collect(),
        Dialect::Mysql => outcome
            .rows
            .iter()
            .map(|row| {
                outcome
                    .columns
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| row.get(*i).is_some_and(Option::is_some))
                    .map(|(i, name)| format!("{name}: {}", value(row, i)))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .collect(),
        Dialect::Sqlite => {
            // id, parent, notused, detail
            let mut depth: BTreeMap<String, usize> = BTreeMap::new();
            outcome
                .rows
                .iter()
                .map(|row| {
                    let (id, parent) = (value(row, 0).to_string(), value(row, 1).to_string());
                    let level = depth.get(&parent).map_or(0, |d| d + 1);
                    depth.insert(id, level);
                    format!("{}{}", "  ".repeat(level), value(row, 3))
                })
                .collect()
        }
    };
    if outcome.total as usize > outcome.rows.len() {
        lines.push(format!("… {} more lines", outcome.total as usize - outcome.rows.len()));
    }
    lines.join("\n")
}

/// Where a table's foreign keys point, as the AI is told it when writing a filter
/// on that table: each key, and the columns of the table it points at. Names and
/// types, no rows. Keys past `budget` characters are left out.
pub async fn references_text(reader: &ReadOnly, table: &TableRef, budget: usize) -> Result<String, Failure> {
    let session = reader.as_session();
    let keys = super::structure::structure(session, table).await?.foreign_keys;
    let mut out = String::new();
    let mut told = BTreeSet::new();
    for key in keys {
        let target = match key.target_columns.as_slice() {
            [] => key.target_label.clone(),
            columns => format!("{} ({})", key.target_label, columns.join(", ")),
        };
        let mut block = format!("{} references {target}\n", key.columns.join(", "));
        // A second key to the same table needs no second list.
        if told.insert(key.target_label.clone()) {
            for column in browse::columns(session, &key.target).await.unwrap_or_default() {
                block.push_str(&format!("  {} {}\n", column.name, column.type_name));
            }
        }
        if out.len() + block.len() > budget {
            break;
        }
        out.push_str(&block);
    }
    Ok(out)
}

/// The schema as the AI is told it: the server, then each table with its
/// columns, keys and indexes, cut once it passes `budget` characters (the
/// rest of the tables are then only named).
pub async fn schema_text(session: &Session, budget: usize) -> Result<String, Failure> {
    let tables = browse::tables(session).await?;
    let mut out = format!("{}\n\n", server_version(session).await?);
    let details = match session {
        Session::Postgres(pool) => {
            let columns = sqlx::query_as::<_, (String, String, String, String, bool)>(PG_COLUMNS)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
            let constraints = sqlx::query_as::<_, (String, String, String)>(PG_CONSTRAINTS)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
            let indexes = sqlx::query_as::<_, (String, String, String)>(PG_INDEXES)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
            let mut details = Details::default();
            for (schema, table, column, type_name, not_null) in columns {
                let null = if not_null { " not null" } else { "" };
                details.add((schema, table), format!("{column} {type_name}{null}"));
            }
            for (schema, table, definition) in constraints {
                details.add((schema, table), definition);
            }
            for (schema, table, definition) in indexes {
                details.add((schema, table), definition);
            }
            details
        }
        Session::Mysql(pool, _) => {
            let columns =
                sqlx::query_as::<_, (String, String, String, String, String, String)>(MYSQL_COLUMNS)
                    .fetch_all(pool)
                    .await
                    .map_err(failed)?;
            let foreign = sqlx::query_as::<_, (String, String, String, String, String)>(MYSQL_FOREIGN)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
            let indexes = sqlx::query_as::<_, (String, String, String, i64, String)>(MYSQL_INDEXES)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
            let mut details = Details::default();
            let mut keys: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
            for (schema, table, column, type_name, nullable, key) in columns {
                let null = if nullable == "NO" { " not null" } else { "" };
                if key == "PRI" {
                    keys.entry((schema.clone(), table.clone())).or_default().push(column.clone());
                }
                details.add((schema, table), format!("{column} {type_name}{null}"));
            }
            for (table, columns) in keys {
                details.add(table, format!("primary key ({})", columns.join(", ")));
            }
            for (schema, table, column, target, target_column) in foreign {
                details.add(
                    (schema, table),
                    format!("foreign key ({column}) references {target}({target_column})"),
                );
            }
            for (schema, table, name, non_unique, columns) in indexes {
                let unique = if non_unique == 0 { "unique " } else { "" };
                details.add((schema, table), format!("{unique}index {name} ({columns})"));
            }
            details
        }
        Session::Sqlite(pool) => {
            // SQLite keeps each table's CREATE statement, which says it all.
            let rows = sqlx::query_as::<_, (String, Option<String>, String)>(
                "SELECT tbl_name, sql, type FROM sqlite_schema \
                 WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL \
                 ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'view' THEN 1 WHEN 'index' THEN 2 ELSE 3 END, name",
            )
            .fetch_all(pool)
            .await
            .map_err(failed)?;
            let mut details = Details::default();
            for (table, sql, _) in rows {
                if let Some(sql) = sql {
                    details.add((String::new(), table), sql);
                }
            }
            details
        }
    };
    let mut cut = Vec::new();
    for info in &tables {
        let key = (info.table.schema.clone().unwrap_or_default(), info.table.name.clone());
        let lines = details.0.get(&key).map(Vec::as_slice).unwrap_or_default();
        let block = table_block(info, lines, session.dialect());
        if out.len() + block.len() > budget {
            cut.push(info.label.as_str());
        } else {
            out.push_str(&block);
        }
    }
    if !cut.is_empty() {
        out.push_str(&format!(
            "({} more tables, named here without their columns: {})\n",
            cut.len(),
            cut.join(", ")
        ));
    }
    Ok(out)
}

/// The schema as `schema_text` wrote it, without the tables' sizes, which
/// move with the rows: two schemas alike here are the same schema.
pub fn schema_shape(text: &str) -> String {
    text.lines()
        .map(|line| match line.rfind(", about ") {
            Some(at)
                if line.ends_with(" rows)")
                    && line[at + 8..line.len() - 6].bytes().all(|b| b.is_ascii_digit()) =>
            {
                format!("{})", &line[..at])
            }
            _ => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A short mark that changes whenever the schema `schema_text` reads does,
/// read far faster than the schema itself; the same mark means the schema
/// read before is still the schema. It may change when the schema hasn't (a
/// TRUNCATE gives a table new storage), never the other way round.
pub async fn schema_mark(session: &Session) -> Result<Option<String>, Failure> {
    let mark: String = match session {
        Session::Postgres(pool) => sqlx::query_scalar(PG_MARK).fetch_one(pool).await,
        Session::Mysql(pool, _) => sqlx::query_scalar(MYSQL_MARK).fetch_one(pool).await,
        // A count SQLite moves on with every change to its schema.
        Session::Sqlite(pool) => {
            sqlx::query_scalar::<_, i64>("PRAGMA schema_version").fetch_one(pool).await.map(|v| v.to_string())
        }
    }
    .map_err(failed)?;
    Ok(Some(mark))
}

/// Each table's lines, by (schema, table).
#[derive(Default)]
struct Details(BTreeMap<(String, String), Vec<String>>);

impl Details {
    fn add(&mut self, table: (String, String), line: String) {
        self.0.entry(table).or_default().push(line);
    }
}

fn table_block(info: &TableInfo, lines: &[String], dialect: Dialect) -> String {
    match dialect {
        // SQLite's lines are its CREATE statements, as written.
        Dialect::Sqlite => return lines.iter().map(|l| format!("{l};\n")).collect::<String>() + "\n",
        Dialect::Postgres | Dialect::Mysql => {}
    }
    let kind = match (info.table.is_view, info.materialized) {
        (true, true) => "materialized view",
        (true, false) => "view",
        (false, _) => "table",
    };
    let rows = match info.estimated_rows {
        Some(n) if !info.table.is_view => format!(", about {n} rows"),
        _ => String::new(),
    };
    let mut block = format!("{} ({kind}{rows})\n", info.label);
    for line in lines {
        block.push_str("  ");
        block.push_str(line);
        block.push('\n');
    }
    block.push('\n');
    block
}

async fn server_version(session: &Session) -> Result<String, Failure> {
    let version: String = match session {
        Session::Postgres(pool) => sqlx::query_scalar("SELECT version()").fetch_one(pool).await,
        Session::Mysql(pool, flavor) => {
            sqlx::query_scalar("SELECT CAST(CONCAT(?, ' ', VERSION()) AS CHAR)")
                .bind(flavor.name())
                .fetch_one(pool)
                .await
        }
        Session::Sqlite(pool) => {
            sqlx::query_scalar("SELECT 'SQLite ' || sqlite_version()").fetch_one(pool).await
        }
    }
    .map_err(failed)?;
    Ok(version)
}

const PG_COLUMNS: &str = "\
    SELECT n.nspname::text, c.relname::text, a.attname::text, format_type(a.atttypid, a.atttypmod), a.attnotnull \
    FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND a.attnum > 0 AND NOT a.attisdropped \
      AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
      AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%' \
    ORDER BY 1, 2, a.attnum";

const PG_CONSTRAINTS: &str = "\
    SELECT n.nspname::text, c.relname::text, pg_get_constraintdef(con.oid) \
    FROM pg_constraint con JOIN pg_class c ON c.oid = con.conrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE con.contype IN ('p', 'u', 'f') AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
    ORDER BY 1, 2, con.contype DESC, con.conname";

/// Indexes that no constraint above already stands for.
const PG_INDEXES: &str = "\
    SELECT n.nspname::text, t.relname::text, pg_get_indexdef(i.indexrelid) \
    FROM pg_index i JOIN pg_class t ON t.oid = i.indrelid JOIN pg_namespace n ON n.oid = t.relnamespace \
    WHERE NOT EXISTS (SELECT 1 FROM pg_constraint con WHERE con.conindid = i.indexrelid) \
      AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg_toast%' \
    ORDER BY 1, 2, 3";

/// How many rows the catalogs `schema_text` reads hold for this database's
/// own schemas, and the sum of their row versions (xmin): any change to a
/// table, column, key or index adds, drops or rewrites one of those rows.
const PG_MARK: &str = "\
    SELECT concat_ws(' ', \
      (SELECT count(*) || ':' || coalesce(sum(c.xmin::text::bigint), 0) \
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
           AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%'), \
      (SELECT count(*) || ':' || coalesce(sum(a.xmin::text::bigint), 0) \
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE a.attnum > 0 AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
           AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%'), \
      (SELECT count(*) || ':' || coalesce(sum(con.xmin::text::bigint), 0) \
         FROM pg_constraint con JOIN pg_namespace n ON n.oid = con.connamespace \
         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')), \
      (SELECT count(*) || ':' || coalesce(sum(i.xmin::text::bigint), 0) \
         FROM pg_index i JOIN pg_class c ON c.oid = i.indrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
           AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%'))";

/// MySQL keeps no version of its schema to read, so this sums a checksum of
/// each table, column, index column and foreign key `schema_text` would read.
const MYSQL_MARK: &str = "\
    SELECT CAST(CONCAT_WS(' ', \
      (SELECT CONCAT(COUNT(*), ':', COALESCE(SUM(CRC32(CONCAT_WS(',', table_schema, table_name, column_name, \
                     column_type, is_nullable, column_key))), 0)) \
         FROM information_schema.columns WHERE table_schema = COALESCE(DATABASE(), table_schema) \
           AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')), \
      (SELECT CONCAT(COUNT(*), ':', COALESCE(SUM(CRC32(CONCAT_WS(',', table_schema, table_name, index_name, \
                     column_name, seq_in_index, non_unique))), 0)) \
         FROM information_schema.statistics WHERE table_schema = COALESCE(DATABASE(), table_schema) \
           AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')), \
      (SELECT CONCAT(COUNT(*), ':', COALESCE(SUM(CRC32(CONCAT_WS(',', table_schema, table_name, constraint_name, \
                     column_name, referenced_table_name, referenced_column_name))), 0)) \
         FROM information_schema.key_column_usage \
         WHERE referenced_table_name IS NOT NULL AND table_schema = COALESCE(DATABASE(), table_schema) \
           AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')), \
      (SELECT CONCAT(COUNT(*), ':', COALESCE(SUM(CRC32(CONCAT_WS(',', table_schema, table_name, table_type))), 0)) \
         FROM information_schema.tables WHERE table_schema = COALESCE(DATABASE(), table_schema) \
           AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys'))) AS CHAR)";

const MYSQL_COLUMNS: &str = "\
    SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(column_name AS CHAR), \
           CAST(column_type AS CHAR), CAST(is_nullable AS CHAR), CAST(column_key AS CHAR) \
    FROM information_schema.columns \
    WHERE table_schema = COALESCE(DATABASE(), table_schema) \
      AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
    ORDER BY table_schema, table_name, ordinal_position";

const MYSQL_FOREIGN: &str = "\
    SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(column_name AS CHAR), \
           CAST(referenced_table_name AS CHAR), CAST(referenced_column_name AS CHAR) \
    FROM information_schema.key_column_usage \
    WHERE referenced_table_name IS NOT NULL AND table_schema = COALESCE(DATABASE(), table_schema) \
      AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
    ORDER BY table_schema, table_name, constraint_name, ordinal_position";

const MYSQL_INDEXES: &str = "\
    SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(index_name AS CHAR), \
           CAST(MAX(non_unique) AS SIGNED), \
           CAST(GROUP_CONCAT(column_name ORDER BY seq_in_index SEPARATOR ', ') AS CHAR) \
    FROM information_schema.statistics \
    WHERE index_name <> 'PRIMARY' AND table_schema = COALESCE(DATABASE(), table_schema) \
      AND table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
    GROUP BY table_schema, table_name, index_name \
    ORDER BY table_schema, table_name, index_name";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Draft, Driver};

    /// The schema the AI reads: a table's lines under its name and kind, with
    /// its size; SQLite's are its own CREATE statements, as written.
    #[test]
    fn each_database_s_tables_are_laid_out_for_the_ai() {
        let info = TableInfo {
            table: TableRef { schema: None, name: "orders".into(), is_view: false },
            label: "orders".into(),
            estimated_rows: Some(120),
            materialized: false,
        };
        let lines = ["id bigint".to_owned(), "total numeric".to_owned()];
        for d in [Dialect::Postgres, Dialect::Mysql] {
            assert_eq!(
                table_block(&info, &lines, d),
                "orders (table, about 120 rows)\n  id bigint\n  total numeric\n\n"
            );
        }
        assert_eq!(table_block(&info, &lines, Dialect::Sqlite), "id bigint;\ntotal numeric;\n\n");
    }

    async fn sample() -> (tempfile::TempDir, Session) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("check.sqlite3");
        crate::sample::create_sqlite(&path, 25).await.unwrap();
        let mut d = Draft::new();
        d.set_driver(Driver::Sqlite);
        d.path = path.display().to_string();
        let (session, _) = crate::db::open(&d.to_config(false).unwrap(), None).await.unwrap();
        (dir, session)
    }

    #[test]
    fn what_the_ask_button_may_run_is_only_a_select() {
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            for fine in [
                "SELECT (SELECT 1 FROM subject WHERE lower(name) = lower('maths') LIMIT 1), (SELECT 1 FROM t WHERE a = 'b' LIMIT 1)",
                "SELECT DISTINCT name FROM subject WHERE name IS NOT NULL ORDER BY 1 LIMIT 9",
                "SELECT (SELECT count(*) FROM t), (SELECT count(*) FROM t WHERE (a NOT IN (SELECT id FROM s WHERE b LIKE '%x%') AND coalesce(c, 0) > 1 AND (d = 1 OR NOT (e = 2))))",
                "SELECT count(*) FROM t WHERE created > date_trunc('month', now()) AND b IN ('x', 'y')",
                // Words in a value are only words.
                "SELECT 1 FROM t WHERE a = 'delete pg_sleep(30) drop'",
            ] {
                assert_eq!(select_only(fine, d).map_err(|f| f.message), Ok(fine), "{d:?}");
            }
            for refused in [
                // Anything but a SELECT.
                "DELETE FROM t",
                "UPDATE t SET a = 1",
                "INSERT INTO t VALUES (1)",
                "REPLACE INTO t VALUES (1)",
                "DROP TABLE t",
                "TRUNCATE t",
                "ALTER TABLE t ADD c int",
                "CREATE TABLE x (a int)",
                "GRANT ALL ON t TO me",
                "SET a = 1",
                "CALL p()",
                "COPY t TO '/tmp/x'",
                "PRAGMA query_only = OFF",
                "ATTACH 'x' AS y",
                "EXPLAIN ANALYZE DELETE FROM t",
                "BEGIN",
                "WITH x AS (SELECT 1) SELECT * FROM x",
                "WITH d AS (DELETE FROM t RETURNING id) SELECT * FROM d",
                // A SELECT with something else in it.
                "SELECT 1; DELETE FROM t",
                "SELECT 1 FROM (DELETE FROM t RETURNING id) x",
                "SELECT * INTO copy FROM t",
                "SELECT 1 INTO OUTFILE '/tmp/x'",
                "SELECT * FROM t FOR UPDATE",
                "SELECT * FROM t FOR NO KEY UPDATE",
                "SELECT * FROM t FOR SHARE",
                "SELECT * FROM t FOR KEY SHARE",
                "SELECT * FROM t LOCK IN SHARE MODE",
                // Calls nobody's vouched for: they might do anything, or send rows anywhere.
                "SELECT pg_terminate_backend(1)",
                "SELECT 1 FROM t WHERE dblink('host=x', 'select 1') IS NULL",
                "SELECT query_to_xml('delete from t', true, true, '')",
                "SELECT my_own_function(a) FROM t",
                "SELECT 1 FROM generate_series(1, 3)",
                "SELECT sleep (30)",
                "SELECT pg_catalog.pg_sleep(1)",
                "SELECT someone.lower('x')",
                "SELECT \"lower\"('x')",
                "SELECT `lower`('x')",
                "SELECT 'lower'('x')",
                "SELECT 1 OPERATOR(pg_catalog.+) 2",
                // What a server might read differently from us.
                "SELECT 1 /* a */",
                "SELECT 1 /*! , sleep(30) */",
                "SELECT 1 -- a",
                "SELECT 'a\\' OR sleep(30) OR '",
                "SELECT E'a\\'' OR pg_sleep(30) = '",
            ] {
                assert!(select_only(refused, d).is_err(), "{d:?}: {refused}");
            }
        }
    }

    #[test]
    fn what_the_filters_bar_may_call() {
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            for fine in [
                "",
                "plan = 'scale' AND mrr > 300",
                "lower(name) = 'x' OR coalesce(mrr, 0) > 1",
                // Only calls count: a name, or words in a value, are only that.
                "sleep > 8",
                "benchmark = 1 AND dblink_id = 3",
                "name = 'dblink_exec(1) and pg_sleep(30)'",
                // Someone's own function runs, read-only.
                "my_own_function(id) = 1",
                "id DESC",
                "my_rank(id) DESC, name",
            ] {
                assert_eq!(filter_text(fine, d).map_err(|f| f.message), Ok(()), "{d:?}: {fine}");
            }
            for refused in [
                "pg_sleep(1) IS NULL",
                "PG_SLEEP (1) IS NULL",
                "pg_catalog.pg_sleep(1) IS NULL",
                "set_config('default_transaction_read_only', 'off', false) = 'off'",
                "pg_terminate_backend(1)",
                "dblink('host=x', 'select 1') IS NULL",
                "dblink_exec('host=x', 'delete from t') = 'x'",
                "dblink_connect('host=x') = 'OK'",
                "dblink_send_query('c', 'delete from t') = 1",
                "query_to_xml('select 1', true, true, '') IS NULL",
                "ts_stat('select 1') IS NULL",
                "load_file('/etc/passwd') IS NULL",
                "load_extension('x') = 1",
                "id IN (SELECT dblink_exec('x', 'y'))",
                "sleep(30) DESC",
                // What can't be one clause.
                "a = 1; DELETE FROM t",
                "a = 1 -- b",
                "a = 1 /* b */",
                "a = 1)",
            ] {
                assert!(filter_text(refused, d).is_err(), "{d:?}: {refused}");
            }
        }
        for refused in [
            "\"pg_sleep\"(1) IS NULL",
            "\"DBLINK_EXEC\"('x', 'y') = 'z'",
            "U&\"dblink\\005fexec\"('x', 'y') = 'z'",
        ] {
            assert!(filter_text(refused, Dialect::Postgres).is_err(), "{refused}");
        }
    }

    #[tokio::test]
    async fn explain_shows_the_plan_without_running_a_change() {
        let (_dir, session) = sample().await;
        let plan = explain(&session, "delete from customers where id < 10;").await.unwrap();
        assert!(plan.text.to_lowercase().contains("customers"), "{}", plan.text);
        let Session::Sqlite(pool) = &session else { unreachable!() };
        let left: i64 = sqlx::query_scalar("select count(*) from customers").fetch_one(pool).await.unwrap();
        assert_eq!(left, 25);
    }

    #[tokio::test]
    async fn counts_come_back_and_only_reads_are_counted() {
        let (_dir, session) = sample().await;
        assert_eq!(count(&session, "select count(*) from customers where id <= 12").await.unwrap(), 12);
        for refused in [
            "delete from customers",
            "select count(*) from customers; delete from customers",
            "select 1; ",
            "with d as (delete from customers returning 1) select count(*) from d",
            "select count(*) into totals from customers",
            "select count(*) from customers for update",
            "select pg_sleep(30)",
        ] {
            let result = count(&session, refused).await;
            if refused == "select 1; " {
                assert_eq!(result.unwrap(), 1, "a trailing ; is fine");
            } else {
                assert!(result.is_err(), "{refused} should be refused");
            }
        }
        let Session::Sqlite(pool) = &session else { unreachable!() };
        let left: i64 = sqlx::query_scalar("select count(*) from customers").fetch_one(pool).await.unwrap();
        assert_eq!(left, 25);
    }

    #[test]
    fn explain_never_reaches_analyze() {
        assert!(explainable("analyze select 1", Dialect::Postgres).is_err());
        assert!(explainable("explain analyze delete from t", Dialect::Postgres).is_err());
        assert!(explainable("select 1; drop table t", Dialect::Postgres).is_err());
        assert!(explainable("create index i on t (a)", Dialect::Postgres).is_err());
        assert_eq!(explainable("  select 1 ;\n", Dialect::Postgres).unwrap(), "select 1");
    }

    #[tokio::test]
    async fn the_schema_names_tables_columns_and_keys() {
        let (_dir, session) = sample().await;
        let text = schema_text(&session, 100_000).await.unwrap();
        assert!(text.starts_with("SQLite 3."), "{text}");
        assert!(text.contains("CREATE TABLE customers"), "{text}");
        let short = schema_text(&session, 60).await.unwrap();
        assert!(short.contains("more tables, named here without their columns: "), "{short}");
    }

    /// The mark holds while only rows change, and moves with the schema.
    #[tokio::test]
    async fn the_schema_mark_moves_with_the_schema_not_the_rows() {
        let (_dir, session) = sample().await;
        let Session::Sqlite(pool) = &session else { unreachable!() };
        let before = schema_mark(&session).await.unwrap();
        assert!(before.is_some());
        sqlx::raw_sql("INSERT INTO plans VALUES (4, 'extra', 5, 3)").execute(pool).await.unwrap();
        assert_eq!(schema_mark(&session).await.unwrap(), before);
        sqlx::raw_sql("CREATE INDEX plans_seats ON plans (seats)").execute(pool).await.unwrap();
        assert_ne!(schema_mark(&session).await.unwrap(), before);
    }

    /// Two schemas whose tables differ only in their sizes are the same.
    #[test]
    fn a_schema_s_shape_leaves_out_the_tables_sizes() {
        let one =
            "PostgreSQL 18\n\npublic.t (table, about 120 rows)\n  id int\n\npublic.v (view)\n  id int\n";
        let two = one.replace("about 120 rows", "about 9 rows");
        assert_eq!(schema_shape(one), schema_shape(&two));
        assert_eq!(
            schema_shape(one),
            "PostgreSQL 18\n\npublic.t (table)\n  id int\n\npublic.v (view)\n  id int"
        );
        assert_ne!(schema_shape(one), schema_shape(&one.replace("id int", "id bigint")));
        // A name that only reads like a size stays.
        assert!(schema_shape("t (table, about x rows)").contains("about x rows"));
    }

    #[test]
    fn pg_costs_are_read_from_the_top_line() {
        let plan = "Sort  (cost=912400.10..912400.11 rows=3 width=48)\n  ->  Seq Scan on customers";
        assert_eq!(pg_cost(plan), Some(912400.11));
        assert_eq!(pg_cost("Result"), None);
    }
}
