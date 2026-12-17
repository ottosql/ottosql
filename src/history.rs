//! Query history (QRY-15, design/query-history, decided 2026-12-12): what ran,
//! kept on this computer in `history.sqlite` beside the connection list, per
//! connection, readable only by you, never sent anywhere and never read by the
//! AI. Kept: what query tabs run, failed and stopped runs too; each Commit
//! whole; each Import as one line. Never kept: the app's own reading.
//! Passwords in statements are left out as they're saved
//! ([`without_passwords`]), and a statement too big to keep is kept as a note
//! saying so.
//!
//! SQLite with full-text search (trigram), so search stays quick over years
//! of runs: slow search over history kept as files is the commonest complaint
//! about other tools' (reports/Query history in other tools.md).

use std::path::Path;
use std::sync::Arc;

use sqlx::Row as _;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::db::browse::Dialect;
use crate::editor::sql::{self, Kind};

/// The most SQL a run keeps; past it, a note says how much there was.
pub const KEEP_MOST: usize = 1 << 20;
/// What a password is kept as, without quotes: a statement opened again and
/// run fails, rather than setting the password to this.
pub const HIDDEN: &str = "XXXXXXXX";

/// Where a run came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// A query tab, named in the run's `tab`.
    Query,
    Commit,
    Import,
}

impl Source {
    fn key(self) -> &'static str {
        match self {
            Source::Query => "query",
            Source::Commit => "commit",
            Source::Import => "import",
        }
    }

    fn of(key: &str) -> Source {
        match key {
            "commit" => Source::Commit,
            "import" => Source::Import,
            _ => Source::Query,
        }
    }
}

/// What a run gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Rows came back.
    Rows(u64),
    /// Rows inserted, updated or deleted.
    Changed(u64),
    /// Done, with nothing to count: DDL.
    Done,
    /// A script: how many of its statements ran.
    Ran(u64),
    /// A Commit: how many changes it made.
    Changes(u64),
    /// An Import: how many rows went in.
    Added(u64),
    /// What the database said.
    Failed(String),
    Stopped,
}

impl Outcome {
    /// "3 rows", "12 changed", "failed".
    pub fn label(&self) -> String {
        let n = |count: &u64, one: &str, many: &str| {
            format!("{} {}", crate::grid::thousands(*count), if *count == 1 { one } else { many })
        };
        match self {
            Outcome::Rows(count) => n(count, "row", "rows"),
            Outcome::Changed(count) => format!("{} changed", crate::grid::thousands(*count)),
            Outcome::Done => "done".to_owned(),
            Outcome::Ran(count) => format!("{} ran", crate::grid::thousands(*count)),
            Outcome::Changes(count) => n(count, "change", "changes"),
            Outcome::Added(count) => format!("{} added", crate::grid::thousands(*count)),
            Outcome::Failed(_) => "failed".to_owned(),
            Outcome::Stopped => "stopped".to_owned(),
        }
    }

    pub fn failed(&self) -> bool {
        matches!(self, Outcome::Failed(_))
    }

    fn parts(&self) -> (&'static str, i64, &str) {
        let count = |n: &u64| i64::try_from(*n).unwrap_or(i64::MAX);
        match self {
            Outcome::Rows(n) => ("rows", count(n), ""),
            Outcome::Changed(n) => ("changed", count(n), ""),
            Outcome::Done => ("done", 0, ""),
            Outcome::Ran(n) => ("ran", count(n), ""),
            Outcome::Changes(n) => ("changes", count(n), ""),
            Outcome::Added(n) => ("added", count(n), ""),
            Outcome::Failed(error) => ("failed", 0, error),
            Outcome::Stopped => ("stopped", 0, ""),
        }
    }

    fn from_parts(kind: &str, count: i64, error: String) -> Outcome {
        let n = u64::try_from(count).unwrap_or(0);
        match kind {
            "rows" => Outcome::Rows(n),
            "changed" => Outcome::Changed(n),
            "ran" => Outcome::Ran(n),
            "changes" => Outcome::Changes(n),
            "added" => Outcome::Added(n),
            "failed" => Outcome::Failed(error),
            "stopped" => Outcome::Stopped,
            _ => Outcome::Done,
        }
    }
}

/// A run, to be kept.
#[derive(Clone, Debug, PartialEq)]
pub struct NewRun {
    pub connection: Uuid,
    pub source: Source,
    /// The query tab it ran in: "Query 1".
    pub tab: String,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub sql: String,
    pub outcome: Outcome,
    pub ms: u64,
    /// One line for a Commit or Import: "1,204 rows into customers, from signups.csv".
    pub about: String,
}

/// A run as kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: i64,
    pub connection: Uuid,
    /// Milliseconds since 1970.
    pub at: i64,
    /// The local day it ran, 2026-12-12, and its time, 14:32:07.
    pub day: String,
    pub clock: String,
    /// 0 for Sunday.
    pub weekday: u8,
    /// Days before today: 0 today, 1 yesterday.
    pub days_ago: i64,
    pub source: Source,
    pub tab: String,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub sql: String,
    pub outcome: Outcome,
    pub ms: u64,
    pub about: String,
}

/// Which runs to show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub connection: Uuid,
    /// One database's alone (`Some(None)` for SQLite's, which has no name);
    /// `None` for all of the connection's.
    pub database: Option<Option<String>>,
    /// Looked for in the SQL, the error and the line about it.
    pub text: String,
    pub source: Option<Source>,
    pub failed: bool,
    /// Ran this many days ago or since: 0 today.
    pub within_days: Option<u32>,
}

pub struct History {
    pool: SqlitePool,
    /// Made the first time it's needed: the tables, and whether full-text search is there.
    ready: OnceCell<Result<bool, String>>,
    /// Goes up with each change, so what shows it knows to read it again.
    version: std::sync::atomic::AtomicU64,
    /// The file, or `None` in memory.
    path: Option<std::path::PathBuf>,
}

impl History {
    /// `history.sqlite` in the same folder as the connection list.
    pub fn beside(library: &Path) -> std::path::PathBuf {
        library.with_file_name("history.sqlite")
    }

    /// History kept at `path`, made readable only by you; nothing is read
    /// until it's first needed.
    pub fn open(path: &Path) -> Self {
        // Made owner-only before SQLite makes it; its journal files follow.
        if !path.exists() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(false);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let _ = options.open(path);
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(std::time::Duration::from_secs(5));
        // No idle or lifetime limits: those start a task, which needs a runtime,
        // and it's opened before one is running. A local file needs neither.
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_lazy_with(options);
        Self { pool, ready: OnceCell::new(), version: Default::default(), path: Some(path.to_owned()) }
    }

    /// History in memory, gone when it is: for tests.
    pub fn in_memory() -> Self {
        let options = SqliteConnectOptions::new().in_memory(true);
        // One connection, or each would be a database of its own.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_lazy_with(options);
        Self { pool, ready: OnceCell::new(), version: Default::default(), path: None }
    }

    /// Where it's kept, unless in memory.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Goes up with each run kept, deleted or cleared.
    pub fn version(&self) -> u64 {
        self.version.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn changed(&self) {
        self.version.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// The tables, made once; whether full-text search is there.
    async fn ready(&self) -> Result<bool, String> {
        self.ready
            .get_or_init(|| async {
                sqlx::raw_sql(
                    "CREATE TABLE IF NOT EXISTS runs (
                        id INTEGER PRIMARY KEY,
                        connection TEXT NOT NULL,
                        at INTEGER NOT NULL,
                        source TEXT NOT NULL,
                        tab TEXT NOT NULL DEFAULT '',
                        db TEXT,
                        schema_name TEXT,
                        sql TEXT NOT NULL,
                        outcome TEXT NOT NULL,
                        count INTEGER NOT NULL DEFAULT 0,
                        error TEXT NOT NULL DEFAULT '',
                        ms INTEGER NOT NULL DEFAULT 0,
                        about TEXT NOT NULL DEFAULT ''
                    );
                    CREATE INDEX IF NOT EXISTS runs_by_time ON runs (connection, at DESC);",
                )
                .execute(&self.pool)
                .await
                .map_err(|e| format!("couldn't make the history: {e}"))?;
                // Searching inside words, as typed: the trigram tokenizer.
                let fts = sqlx::raw_sql(
                    "CREATE VIRTUAL TABLE IF NOT EXISTS runs_text USING fts5(
                        sql, error, about, content='runs', content_rowid='id', tokenize='trigram'
                    );
                    CREATE TRIGGER IF NOT EXISTS runs_text_in AFTER INSERT ON runs BEGIN
                        INSERT INTO runs_text (rowid, sql, error, about) VALUES (new.id, new.sql, new.error, new.about);
                    END;
                    CREATE TRIGGER IF NOT EXISTS runs_text_out AFTER DELETE ON runs BEGIN
                        INSERT INTO runs_text (runs_text, rowid, sql, error, about)
                            VALUES ('delete', old.id, old.sql, old.error, old.about);
                    END;",
                )
                .execute(&self.pool)
                .await
                .is_ok();
                Ok(fts)
            })
            .await
            .clone()
    }

    /// Keeps a run: its passwords left out, and its SQL as a note if it's too big.
    pub async fn record(&self, run: NewRun, dialect: Dialect) -> Result<i64, String> {
        self.ready().await?;
        let sql = kept_sql(&run.sql, dialect);
        let (kind, count, error) = run.outcome.parts();
        let error = without_passwords(error, dialect);
        let id = sqlx::query(
            "INSERT INTO runs (connection, at, source, tab, db, schema_name, sql, outcome, count, error, ms, about)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(run.connection.to_string())
        .bind(now_ms())
        .bind(run.source.key())
        .bind(&run.tab)
        .bind(&run.database)
        .bind(&run.schema)
        .bind(&sql)
        .bind(kind)
        .bind(count)
        .bind(&error)
        .bind(i64::try_from(run.ms).unwrap_or(i64::MAX))
        .bind(&run.about)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("couldn't keep it in history: {e}"))?
        .last_insert_rowid();
        self.changed();
        Ok(id)
    }

    /// The conditions and their values for `filter`.
    fn conditions(filter: &Filter, fts: bool) -> (String, Vec<Value>) {
        let mut sql = String::from("connection = ?");
        let mut values = vec![Value::Text(filter.connection.to_string())];
        if let Some(database) = &filter.database {
            sql.push_str(" AND db IS ?");
            values.push(database.clone().map_or(Value::Null, Value::Text));
        }
        if let Some(source) = filter.source {
            sql.push_str(" AND source = ?");
            values.push(Value::Text(source.key().to_owned()));
        }
        if filter.failed {
            sql.push_str(" AND outcome = 'failed'");
        }
        if let Some(days) = filter.within_days {
            sql.push_str(" AND date(at / 1000, 'unixepoch', 'localtime') >= date('now', 'localtime', ?)");
            values.push(Value::Text(format!("-{days} days")));
        }
        let text = filter.text.trim();
        if !text.is_empty() {
            // The trigram index needs three characters; fewer are looked for one by one.
            if fts && text.chars().count() >= 3 {
                sql.push_str(" AND id IN (SELECT rowid FROM runs_text WHERE runs_text MATCH ?)");
                values.push(Value::Text(format!("\"{}\"", text.replace('"', "\"\""))));
            } else {
                let like =
                    format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
                sql.push_str(
                    " AND (sql LIKE ? ESCAPE '\\' OR error LIKE ? ESCAPE '\\' OR about LIKE ? ESCAPE '\\')",
                );
                values.extend([Value::Text(like.clone()), Value::Text(like.clone()), Value::Text(like)]);
            }
        }
        (sql, values)
    }

    /// The runs `filter` picks, newest first, `limit` of them after `offset`.
    pub async fn runs(&self, filter: &Filter, offset: i64, limit: i64) -> Result<Vec<Run>, String> {
        let fts = self.ready().await?;
        let (conditions, values) = Self::conditions(filter, fts);
        let text = format!(
            "SELECT id, connection, at,
                    date(at / 1000, 'unixepoch', 'localtime'), time(at / 1000, 'unixepoch', 'localtime'),
                    CAST(strftime('%w', at / 1000, 'unixepoch', 'localtime') AS INTEGER),
                    CAST(julianday(date('now', 'localtime')) - julianday(date(at / 1000, 'unixepoch', 'localtime')) AS INTEGER),
                    source, tab, db, schema_name, sql, outcome, count, error, ms, about
             FROM runs WHERE {conditions} ORDER BY at DESC, id DESC LIMIT ? OFFSET ?"
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(text));
        for value in values {
            query = value.bind(query);
        }
        let rows = query
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("couldn't read the history: {e}"))?;
        Ok(rows
            .into_iter()
            .map(|row| Run {
                id: row.get(0),
                connection: Uuid::parse_str(row.get::<&str, _>(1)).unwrap_or_default(),
                at: row.get(2),
                day: row.get(3),
                clock: row.get(4),
                weekday: u8::try_from(row.get::<i64, _>(5)).unwrap_or(0),
                days_ago: row.get(6),
                source: Source::of(row.get::<&str, _>(7)),
                tab: row.get(8),
                database: row.get(9),
                schema: row.get(10),
                sql: row.get(11),
                outcome: Outcome::from_parts(row.get::<&str, _>(12), row.get(13), row.get(14)),
                ms: u64::try_from(row.get::<i64, _>(15)).unwrap_or(0),
                about: row.get(16),
            })
            .collect())
    }

    /// How many runs `filter` picks, and how many the connection has in all.
    pub async fn count(&self, filter: &Filter) -> Result<(i64, i64), String> {
        let fts = self.ready().await?;
        let (conditions, values) = Self::conditions(filter, fts);
        let mut query =
            sqlx::query(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM runs WHERE {conditions}")));
        for value in values {
            query = value.bind(query);
        }
        let picked: i64 =
            query.fetch_one(&self.pool).await.map_err(|e| format!("couldn't count the history: {e}"))?.get(0);
        let all: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE connection = ?")
            .bind(filter.connection.to_string())
            .fetch_one(&self.pool)
            .await
            .map_err(|e| format!("couldn't count the history: {e}"))?;
        Ok((picked, all))
    }

    /// Takes these runs out of history.
    pub async fn delete(&self, ids: &[i64]) -> Result<(), String> {
        self.ready().await?;
        for id in ids {
            sqlx::query("DELETE FROM runs WHERE id = ?")
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(|e| format!("couldn't delete it from history: {e}"))?;
        }
        self.changed();
        Ok(())
    }

    /// Clears every connection's runs, or those older than `days`.
    pub async fn clear(&self, older_than_days: Option<u32>) -> Result<u64, String> {
        self.ready().await?;
        let result = match older_than_days {
            Some(days) => sqlx::query(
                "DELETE FROM runs WHERE date(at / 1000, 'unixepoch', 'localtime') < date('now', 'localtime', ?)",
            )
            .bind(format!("-{days} days"))
            .execute(&self.pool)
            .await,
            None => sqlx::query("DELETE FROM runs").execute(&self.pool).await,
        };
        let gone = result.map_err(|e| format!("couldn't clear the history: {e}"))?.rows_affected();
        self.changed();
        Ok(gone)
    }

    /// A connection's runs, as it's deleted.
    pub async fn forget_connection(&self, connection: Uuid) -> Result<(), String> {
        self.ready().await?;
        sqlx::query("DELETE FROM runs WHERE connection = ?")
            .bind(connection.to_string())
            .execute(&self.pool)
            .await
            .map_err(|e| format!("couldn't clear its history: {e}"))?;
        self.changed();
        Ok(())
    }

    /// How many runs are kept, and their size in bytes.
    pub async fn size(&self) -> Result<(i64, i64), String> {
        self.ready().await?;
        let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM runs")
            .fetch_one(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        let bytes: i64 =
            sqlx::query_scalar("SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()")
                .fetch_one(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        Ok((runs, bytes))
    }

    /// Gives back the room cleared runs took, so the file's size says so.
    pub async fn compact(&self) -> Result<(), String> {
        self.ready().await?;
        sqlx::query("VACUUM")
            .execute(&self.pool)
            .await
            .map_err(|e| format!("couldn't compact the history: {e}"))?;
        self.changed();
        Ok(())
    }
}

/// A value to bind, as the conditions need them.
enum Value {
    Text(String),
    Null,
}

impl Value {
    fn bind<'q>(
        self,
        query: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
    ) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
        match self {
            Value::Text(text) => query.bind(text),
            Value::Null => query.bind(None::<String>),
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

/// The SQL a run keeps: its passwords left out, or a note if it's too big.
fn kept_sql(sql: &str, dialect: Dialect) -> String {
    if sql.len() > KEEP_MOST {
        let mb = sql.len() as f64 / (1024.0 * 1024.0);
        return format!("-- Not kept: {mb:.1} MB of SQL, more than history keeps.");
    }
    without_passwords(sql, dialect)
}

/// `sql` with every password in it left out, as [`HIDDEN`] without quotes:
/// after PASSWORD (`ALTER USER … PASSWORD '…'`, `SET PASSWORD … = '…'`,
/// `PASSWORD('…')`), IDENTIFIED … BY, and `password=` inside a string, as in
/// a connection string.
pub fn without_passwords(sql: &str, dialect: Dialect) -> String {
    let tokens = sql::tokens(sql, dialect);
    let significant: Vec<&sql::Token> =
        tokens.iter().filter(|t| !matches!(t.kind, Kind::Space | Kind::Comment)).collect();
    let text = |t: &sql::Token| &sql[t.range.clone()];
    let word = |t: &sql::Token, w: &str| {
        matches!(t.kind, Kind::Keyword | Kind::Word) && text(t).eq_ignore_ascii_case(w)
    };
    let mut hidden: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, t) in significant.iter().enumerate() {
        let after = |from: usize| significant.get(from).copied();
        if word(t, "PASSWORD") {
            match after(i + 1) {
                // PASSWORD '…', and MariaDB's PASSWORD('…').
                Some(next) if next.kind == Kind::Str => hidden.push(next.range.clone()),
                Some(next) if text(next) == "(" => {
                    if let Some(s) = after(i + 2).filter(|s| s.kind == Kind::Str) {
                        hidden.push(s.range.clone());
                    }
                }
                // SET PASSWORD = '…', SET PASSWORD FOR 'user'@'host' = '…'.
                _ => {
                    let rest = &significant[i + 1..];
                    let end = rest.iter().position(|s| text(s) == ";").unwrap_or(rest.len());
                    if let Some(eq) = rest[..end].iter().position(|s| text(s) == "=")
                        && let Some(s) = rest.get(eq + 1).filter(|s| s.kind == Kind::Str)
                    {
                        hidden.push(s.range.clone());
                    }
                }
            }
        }
        // IDENTIFIED BY '…', IDENTIFIED WITH plugin BY '…'.
        if word(t, "IDENTIFIED") {
            let rest = &significant[i + 1..];
            let end = rest.iter().position(|s| matches!(text(s), ";" | ",")).unwrap_or(rest.len());
            if let Some(by) = rest[..end].iter().position(|s| word(s, "BY"))
                && let Some(s) = rest.get(by + 1).filter(|s| s.kind == Kind::Str)
            {
                hidden.push(s.range.clone());
            }
        }
    }
    let mut out = String::with_capacity(sql.len());
    let mut at = 0;
    for t in &tokens {
        if hidden.contains(&t.range) {
            out.push_str(&sql[at..t.range.start]);
            out.push_str(HIDDEN);
            at = t.range.end;
        } else if t.kind == Kind::Str {
            // password=… inside a string: a connection string's.
            out.push_str(&sql[at..t.range.start]);
            out.push_str(&hide_in_string(&sql[t.range.clone()]));
            at = t.range.end;
        }
    }
    out.push_str(&sql[at..]);
    out
}

/// A string's `password=value` with the value left out.
fn hide_in_string(literal: &str) -> String {
    let lower = literal.to_ascii_lowercase();
    let mut out = String::with_capacity(literal.len());
    let mut at = 0;
    let mut from = 0;
    while let Some(found) = lower[from..].find("password") {
        let start = from + found;
        let mut i = start + "password".len();
        let bytes = literal.as_bytes();
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            let value_end = (i..bytes.len())
                .find(|&k| matches!(bytes[k], b' ' | b'\'' | b';' | b'&' | b'"'))
                .unwrap_or(bytes.len());
            if value_end > i {
                out.push_str(&literal[at..i]);
                out.push_str(HIDDEN);
                at = value_end;
            }
            from = value_end.max(i);
        } else {
            from = start + "password".len();
        }
    }
    out.push_str(&literal[at..]);
    out
}

fn history_id() -> egui::Id {
    egui::Id::unique("ottosql-history")
}

/// Makes `history` the app's, for every window.
pub fn install(ctx: &egui::Context, history: Arc<History>) {
    ctx.data_mut(|d| d.insert_temp(history_id(), history));
}

/// The app's history; one in memory when none was installed (tests).
pub fn get(ctx: &egui::Context) -> Arc<History> {
    ctx.data_mut(|d| d.get_temp_mut_or_insert_with(history_id(), || Arc::new(History::in_memory())).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(connection: Uuid, sql: &str, outcome: Outcome) -> NewRun {
        NewRun {
            connection,
            source: Source::Query,
            tab: "Query 1".into(),
            database: Some("main".into()),
            schema: None,
            sql: sql.into(),
            outcome,
            ms: 4,
            about: String::new(),
        }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    #[test]
    fn passwords_are_left_out_without_quotes() {
        let d = Dialect::Postgres;
        assert_eq!(
            without_passwords("ALTER USER bob PASSWORD 'hunter2';", d),
            "ALTER USER bob PASSWORD XXXXXXXX;"
        );
        assert_eq!(
            without_passwords("CREATE ROLE app LOGIN ENCRYPTED PASSWORD 'p@ss' VALID UNTIL '2027-01-01'", d),
            "CREATE ROLE app LOGIN ENCRYPTED PASSWORD XXXXXXXX VALID UNTIL '2027-01-01'"
        );
        let m = Dialect::Mysql;
        assert_eq!(
            without_passwords("CREATE USER 'bob'@'%' IDENTIFIED BY 'hunter2';", m),
            "CREATE USER 'bob'@'%' IDENTIFIED BY XXXXXXXX;"
        );
        assert_eq!(
            without_passwords("ALTER USER bob IDENTIFIED WITH caching_sha2_password BY 's3cret'", m),
            "ALTER USER bob IDENTIFIED WITH caching_sha2_password BY XXXXXXXX"
        );
        assert_eq!(
            without_passwords("SET PASSWORD FOR 'bob'@'localhost' = 'hunter2'", m),
            "SET PASSWORD FOR 'bob'@'localhost' = XXXXXXXX"
        );
        assert_eq!(
            without_passwords("SET PASSWORD = PASSWORD('old')", m),
            "SET PASSWORD = PASSWORD(XXXXXXXX)"
        );
        // A connection string's.
        assert_eq!(
            without_passwords(
                "SELECT * FROM dblink('host=db user=app password=hunter2 dbname=x', 'select 1')",
                d
            ),
            "SELECT * FROM dblink('host=db user=app password=XXXXXXXX dbname=x', 'select 1')"
        );
        // Nothing else is touched: a column called password, a string about one.
        let plain = "SELECT password, 'reset your password' FROM users WHERE id = 1";
        assert_eq!(without_passwords(plain, d), plain);
    }

    #[test]
    fn runs_are_kept_newest_first_and_found_by_their_text() {
        rt().block_on(async {
            let history = History::in_memory();
            assert_eq!(history.ready().await, Ok(true), "SQLite's full-text search, with trigrams, is there");
            let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
            let d = Dialect::Sqlite;
            history
                .record(run(a, "select * from customers where email like '%@acme.io'", Outcome::Rows(41)), d)
                .await
                .unwrap();
            history
                .record(
                    run(
                        a,
                        "select plan from customers grup by plan",
                        Outcome::Failed("near \"grup\": syntax error".into()),
                    ),
                    d,
                )
                .await
                .unwrap();
            history.record(run(b, "select 1", Outcome::Rows(1)), d).await.unwrap();
            let mut commit =
                run(a, "UPDATE customers SET plan = 'growth' WHERE id = 412;", Outcome::Changes(14));
            commit.source = Source::Commit;
            history.record(commit, d).await.unwrap();

            let all = Filter { connection: a, ..Filter::default() };
            let runs = history.runs(&all, 0, 100).await.unwrap();
            assert_eq!(runs.len(), 3, "the other connection's aren't among them");
            assert_eq!(runs[0].source, Source::Commit, "newest first");
            assert_eq!(runs[0].days_ago, 0);
            assert_eq!(runs[2].outcome, Outcome::Rows(41));
            assert_eq!(history.count(&all).await.unwrap(), (3, 3));

            // Inside words, as typed: three letters and more by the index, fewer one by one.
            let find = |text: &str| Filter { text: text.into(), ..all.clone() };
            assert_eq!(history.runs(&find("acme"), 0, 100).await.unwrap().len(), 1);
            assert_eq!(history.runs(&find("CME.I"), 0, 100).await.unwrap().len(), 1, "case aside");
            assert_eq!(history.runs(&find("syntax"), 0, 100).await.unwrap().len(), 1, "errors too");
            assert_eq!(history.runs(&find("gr"), 0, 100).await.unwrap().len(), 2, "grup and growth");
            assert_eq!(history.runs(&find("50%"), 0, 100).await.unwrap().len(), 0);
            let failed = Filter { failed: true, ..all.clone() };
            assert_eq!(history.runs(&failed, 0, 100).await.unwrap()[0].outcome.label(), "failed");
            let commits = Filter { source: Some(Source::Commit), ..all.clone() };
            assert_eq!(history.count(&commits).await.unwrap(), (1, 3));
            let today = Filter { within_days: Some(0), ..all.clone() };
            assert_eq!(history.runs(&today, 0, 100).await.unwrap().len(), 3);
            let elsewhere = Filter { database: Some(Some("other".into())), ..all.clone() };
            assert!(history.runs(&elsewhere, 0, 100).await.unwrap().is_empty());
            let here = Filter { database: Some(Some("main".into())), ..all.clone() };
            assert_eq!(history.runs(&here, 0, 100).await.unwrap().len(), 3);
            let nameless = Filter { database: Some(None), ..all.clone() };
            assert!(history.runs(&nameless, 0, 100).await.unwrap().is_empty());
            let before = history.version();

            // Deleted, cleared, forgotten.
            let first = runs[0].id;
            history.delete(&[first]).await.unwrap();
            assert!(history.version() > before, "a change says so");
            assert_eq!(history.count(&all).await.unwrap(), (2, 2));
            assert_eq!(history.runs(&find("growth"), 0, 100).await.unwrap().len(), 0, "gone from search too");
            history.forget_connection(b).await.unwrap();
            assert_eq!(history.size().await.unwrap().0, 2);
            assert_eq!(history.clear(Some(30)).await.unwrap(), 0, "none older than 30 days");
            assert_eq!(history.clear(None).await.unwrap(), 2);
        });
    }

    #[test]
    fn a_password_and_too_much_sql_are_not_kept() {
        rt().block_on(async {
            let history = History::in_memory();
            let a = Uuid::new_v4();
            let d = Dialect::Postgres;
            history.record(run(a, "ALTER USER bob PASSWORD 'hunter2'", Outcome::Done), d).await.unwrap();
            let big = format!("select '{}'", "x".repeat(KEEP_MOST));
            history.record(run(a, &big, Outcome::Rows(1)), d).await.unwrap();
            let runs = history.runs(&Filter { connection: a, ..Filter::default() }, 0, 10).await.unwrap();
            assert!(runs[0].sql.starts_with("-- Not kept: 1.0 MB of SQL"), "{}", &runs[0].sql[..60]);
            assert_eq!(runs[1].sql, "ALTER USER bob PASSWORD XXXXXXXX");
            let found = Filter { connection: a, text: "hunter".into(), ..Filter::default() };
            assert!(history.runs(&found, 0, 10).await.unwrap().is_empty());
        });
    }

    /// Opened from the app's start, before any runtime runs.
    #[test]
    fn it_opens_outside_a_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let _file = History::open(&History::beside(&dir.path().join("connections.json")));
        let _memory = History::in_memory();
    }

    /// The file is made readable only by you, and kept across opening it again.
    #[cfg(unix)]
    #[test]
    fn the_file_is_yours_alone_and_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = History::beside(&dir.path().join("connections.json"));
        let a = Uuid::new_v4();
        rt().block_on(async {
            let history = History::open(&path);
            history.record(run(a, "select 1", Outcome::Rows(1)), Dialect::Sqlite).await.unwrap();
            history.pool.close().await;
        });
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        rt().block_on(async {
            let history = History::open(&path);
            let runs = history.runs(&Filter { connection: a, ..Filter::default() }, 0, 10).await.unwrap();
            assert_eq!(runs.len(), 1);
        });
    }
}
