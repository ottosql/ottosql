//! Talking to databases: the test handshake, opening a session, and turning
//! driver errors into something a person can act on.

pub mod alter;
pub mod browse;
pub mod can;
pub mod check;
pub mod clause;
pub mod diagram;
pub mod dialect;
pub mod export;
pub mod held;
pub mod import;
pub mod query;
pub mod routines;
pub mod stop;
pub mod structure;
pub mod tables;
mod tunnel;
pub mod values;
pub mod write;

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sqlx::Connection as _;
use sqlx::Row as _;
use sqlx::mysql::{
    MySqlConnectOptions, MySqlConnection, MySqlDatabaseError, MySqlPool, MySqlPoolOptions, MySqlSslMode,
};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions, PgSslMode};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqlitePool, SqlitePoolOptions};

use self::tunnel::Tunnel;
use crate::model::{ConnectionConfig, Driver, MyTls, PgSsl, expand_home};

/// SQLite has no network round trip to wait on; this only bounds a locked file.
const SQLITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Four for browsing, plus one a window keeps for its queries.
const POOL_SIZE: u32 = 5;
/// What a [`ReadOnly`] holds at once: as many as browsing has.
const READERS: u32 = 4;

/// What a successful handshake learned about the server.
#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    /// "PostgreSQL 16.4", "MySQL 8.0.36", "SQLite 3.46.0"
    pub server: String,
    /// Extra facts worth a glance, e.g. "12 tables" for a SQLite file.
    pub detail: Option<String>,
    /// The database a server put the connection on: the one asked for, or
    /// PostgreSQL's default, the user's name. None for SQLite.
    pub database: Option<String>,
    pub elapsed: Duration,
}

impl Probe {
    /// "PostgreSQL 16.4 · 12 ms"
    pub fn summary(&self) -> String {
        let ms = match self.elapsed.as_millis() {
            0 => "<1 ms".to_owned(),
            ms => format!("{ms} ms"),
        };
        match &self.detail {
            Some(detail) => format!("{} · {detail} · {ms}", self.server),
            None => format!("{} · {ms}", self.server),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub message: String,
    pub hint: Option<String>,
    /// The SSH server's key, when it's that that stopped the connection.
    pub host_key: Option<HostKey>,
    /// The connection failed, not what was asked of it: lost, reset, refused or
    /// timed out, or ended by the server. A window then checks whether the
    /// server can still be reached (CONN-15).
    pub broken: bool,
}

/// An SSH server's key that isn't the one known for it, to be trusted or not.
#[derive(Clone, Debug, PartialEq)]
pub struct HostKey {
    pub fingerprint: String,
    /// Another key was known for it, rather than none.
    pub changed: bool,
}

impl Failure {
    pub fn new(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { message: message.into(), hint: Some(hint.into()), host_key: None, broken: false }
    }

    pub fn plain(message: impl Into<String>) -> Self {
        Self { message: message.into(), hint: None, host_key: None, broken: false }
    }

    /// A database error in its own words: the server's message, marked broken
    /// when it ended the connection; or, when the server couldn't be talked to
    /// at all, said plainly, with how under it (CONN-15).
    pub(crate) fn of(err: &sqlx::Error) -> Self {
        match err {
            _ if pooler_refused(err) => Self::pooler(),
            sqlx::Error::Database(db) => Self { broken: connection_failed(err), ..Self::plain(db.message()) },
            other if connection_failed(other) => {
                Self { broken: true, ..Self::new(UNREACHED, other.to_string()) }
            }
            other => Self::plain(other.to_string()),
        }
    }

    /// The same failure, marked broken when `err` is the connection's.
    pub(crate) fn broken_by(self, err: &sqlx::Error) -> Self {
        Self { broken: connection_failed(err), ..self }
    }

    /// A connection pooler between OttoSQL and the database, which it can't
    /// work through yet: never a lost connection, as trying again won't help.
    pub(crate) fn pooler() -> Self {
        Self::new(
            POOLER,
            "Connect to the database directly instead: on Neon, the host name without “-pooler”.",
        )
    }
}

/// What's said when the server couldn't be talked to at all.
pub const UNREACHED: &str = "Couldn't reach the server";

/// What's said when a connection pooler stands between OttoSQL and the database.
pub const POOLER: &str = "OttoSQL can't connect through a connection pooler yet";

/// A connection asked for read-only that came back without it: something
/// between OttoSQL and PostgreSQL dropped the setting, as a connection pooler
/// told to ignore it does.
#[derive(Debug)]
struct PoolerDropped;

impl std::fmt::Display for PoolerDropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the server didn't keep the read-only setting asked for")
    }
}

impl std::error::Error for PoolerDropped {}

/// Whether `err` is a connection pooler's doing (tested with PgBouncer,
/// 2026-12-19). Browsing's connections ask PostgreSQL for read-only as they
/// connect (AI-11), which a pooler in transaction mode can't keep for them:
/// PgBouncer refuses any setting it doesn't track, or, told to, drops it
/// ([`PoolerDropped`]). One that passes it on but doesn't keep prepared
/// statements between transactions makes sqlx's own clash or go missing
/// (42P05, 26000). Refused, not worked around, until people ask (V1.md).
pub(crate) fn pooler_refused(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Configuration(e) => e.is::<PoolerDropped>(),
        sqlx::Error::Database(db) => {
            let message = db.message();
            message.starts_with("unsupported startup parameter")
                || (matches!(db.code().as_deref(), Some("42P05" | "26000")) && message.contains("\"sqlx_s_"))
        }
        _ => false,
    }
}

/// Whether the connection itself failed rather than the statement: lost,
/// reset, refused or timed out, or ended by the server (PostgreSQL's and
/// MySQL's connection errors, 08…; an operator or crash ending PostgreSQL's
/// session, 57P01–57P03; MySQL or MariaDB shutting down, 1053, or killing it, 1927).
/// Never a pooler's refusal, which another try won't change.
pub(crate) fn connection_failed(err: &sqlx::Error) -> bool {
    if pooler_refused(err) {
        return false;
    }
    match err {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(db) => {
            let code = db.code();
            let ended = code
                .as_deref()
                .is_some_and(|c| c.starts_with("08") || matches!(c, "57P01" | "57P02" | "57P03"));
            let mysql = db
                .try_downcast_ref::<MySqlDatabaseError>()
                .is_some_and(|e| matches!(e.number(), 1053 | 1927));
            ended || mysql
        }
        _ => false,
    }
}

/// One straight try at a connection with the pool's settings, within its time
/// limit. The pool takes a refused connection for a server starting up and
/// tries again until its time limit runs out (sqlx's `PoolInner::connect`); a
/// server that's down says so to this at once (found 2026-12-18, a real one
/// stopped: 10 to 30 s before the toolbar said so).
async fn try_once<DB: sqlx::Database>(pool: &sqlx::Pool<DB>) -> Result<DB::Connection, sqlx::Error> {
    use sqlx::ConnectOptions as _;
    let options = pool.connect_options();
    let limit = pool.options().get_acquire_timeout();
    tokio::time::timeout(limit, options.connect()).await.unwrap_or(Err(sqlx::Error::PoolTimedOut))
}

/// A new connection, made as the pool makes its own, through a pool of one
/// with its settings: its time limit, and the checks it runs on each it opens,
/// such as a read-only session's guard (AI-11), which a connection opened
/// straight from its settings would skip on MySQL and MariaDB (found
/// 2026-12-18, before it merged). Never one of the pool's, which may have gone
/// stale.
pub(crate) async fn fresh<DB: sqlx::Database>(pool: &sqlx::Pool<DB>) -> Result<DB::Connection, sqlx::Error> {
    // A server that's down says so at once to one straight try, where the pool
    // would keep trying until its time limit.
    let _ = try_once(pool).await?.close().await;
    let own = pool.options().clone().max_connections(1).connect_lazy_with((*pool.connect_options()).clone());
    let conn = own.acquire().await?.detach();
    own.close().await;
    Ok(conn)
}

/// A live connection pool, kept open while the connection shows as connected.
/// Cloning is cheap: clones share the same pool.
#[derive(Clone)]
pub enum Session {
    Postgres(PgPool),
    Mysql(MySqlPool, Flavor),
    Sqlite(SqlitePool),
}

/// The server behind a MySQL or MariaDB connection, as its version says, which
/// may not be the one picked for it. MariaDB answers MySQL's protocol and most
/// of its SQL, with its own ways in places: a statement's time limit, and some
/// of what its catalog says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flavor {
    #[default]
    Mysql,
    Mariadb,
}

impl Flavor {
    /// From the server's name as [`Probe::server`] gives it.
    fn of(server: &str) -> Flavor {
        if server.starts_with("MariaDB") { Flavor::Mariadb } else { Flavor::Mysql }
    }

    pub fn name(self) -> &'static str {
        match self {
            Flavor::Mysql => "MySQL",
            Flavor::Mariadb => "MariaDB",
        }
    }
}

impl Session {
    /// Whether the server takes a connection made now, with the pool's
    /// settings, at the first try, and let go: what a window asks when
    /// something failed as a lost connection does, or waits too long (CONN-15).
    pub async fn reaches(&self) -> bool {
        async fn took<C: sqlx::Connection>(conn: Result<C, sqlx::Error>) -> bool {
            let Ok(conn) = conn else { return false };
            let _ = conn.close().await;
            true
        }
        match self {
            Session::Postgres(pool) => took(try_once(pool).await).await,
            Session::Mysql(pool, _) => took(try_once(pool).await).await,
            Session::Sqlite(pool) => took(try_once(pool).await).await,
        }
    }

    pub async fn close(&self) {
        match self {
            Session::Postgres(pool) => pool.close().await,
            Session::Mysql(pool, _) => pool.close().await,
            Session::Sqlite(pool) => pool.close().await,
        }
    }

    /// The same database on connections of their own that it won't let change
    /// anything. Nothing connects until it's used. Before anything runs on a
    /// connection the database has to confirm it's read-only; if it doesn't, that
    /// connection fails and nothing is read. Call it on the runtime.
    pub fn read_only(&self) -> ReadOnly {
        ReadOnly(match self {
            Session::Postgres(pool) => {
                // Set as it connects, so no statement ever runs without it.
                let options = pg_read_only((*pool.connect_options()).clone());
                Session::Postgres(
                    pool.options()
                        .clone()
                        .max_connections(READERS)
                        .after_connect(|conn, _| {
                            Box::pin(async move {
                                // Unprepared: behind a pooler that doesn't keep prepared
                                // statements, a failing check here is retried until the
                                // pool's time limit and said as a lost connection, where
                                // the reads after it say what's wrong (2026-12-19).
                                let on: String = sqlx::raw_sql("SHOW transaction_read_only")
                                    .fetch_one(&mut *conn)
                                    .await?
                                    .try_get(0)?;
                                confirmed(on == "on")
                            })
                        })
                        .connect_lazy_with(options),
                )
            }
            Session::Mysql(pool, flavor) => {
                // MariaDB before 11.1 knows it only by its old name.
                let ask = match flavor {
                    Flavor::Mysql => "SELECT @@session.transaction_read_only",
                    Flavor::Mariadb => "SELECT @@session.tx_read_only",
                };
                Session::Mysql(
                    pool.options()
                        .clone()
                        .max_connections(READERS)
                        .after_connect(move |conn, _| {
                            Box::pin(async move {
                                sqlx::raw_sql("SET SESSION TRANSACTION READ ONLY")
                                    .execute(&mut *conn)
                                    .await?;
                                let on: i64 = sqlx::query_scalar(ask).fetch_one(&mut *conn).await?;
                                confirmed(on == 1)
                            })
                        })
                        .connect_lazy_with((*pool.connect_options()).clone()),
                    *flavor,
                )
            }
            Session::Sqlite(pool) => {
                // The file is opened read-only, so turning query_only off wouldn't help either.
                let options = (*pool.connect_options()).clone().read_only(true).pragma("query_only", "ON");
                Session::Sqlite(
                    pool.options()
                        .clone()
                        .max_connections(READERS)
                        .after_connect(|conn, _| {
                            Box::pin(async move {
                                let on: i64 =
                                    sqlx::query_scalar("PRAGMA query_only").fetch_one(&mut *conn).await?;
                                confirmed(on == 1)
                            })
                        })
                        .connect_lazy_with(options),
                )
            }
        })
    }
}

fn confirmed(read_only: bool) -> Result<(), sqlx::Error> {
    if read_only {
        Ok(())
    } else {
        Err(sqlx::Error::Configuration("The database didn't confirm this connection is read-only.".into()))
    }
}

/// A [`Session`] that can't change anything, which only [`Session::read_only`]
/// makes. Whatever takes one instead of a session has nothing to write with.
///
/// The Filters panel's guardrail (REQUIREMENTS.md AI-11) rests on this: all it
/// runs goes through one, Ask and ↩ alike. Make that stronger, never weaker.
#[derive(Clone)]
pub struct ReadOnly(Session);

impl ReadOnly {
    /// Its connections, for what reads through a session.
    pub fn as_session(&self) -> &Session {
        &self.0
    }

    pub async fn close(&self) {
        self.0.close().await;
    }
}

/// Runs the real handshake on a throwaway connection and reports what it found.
pub async fn test(cfg: &ConnectionConfig, password: Option<String>) -> Result<Probe, Failure> {
    test_with(cfg, password, None).await
}

/// [`test`], with the SSH password or key passphrase if it needs one.
pub async fn test_with(
    cfg: &ConnectionConfig,
    password: Option<String>,
    ssh_secret: Option<String>,
) -> Result<Probe, Failure> {
    preflight(cfg)?;
    let started = Instant::now();
    let tunnel = Tunnel::for_connection(cfg, ssh_secret).await?;
    probe(cfg, password.as_deref(), tunnel.as_ref(), started).await
}

/// The connection settings, pointed at the tunnel if there is one.
fn routed(cfg: &ConnectionConfig, tunnel: Option<&Tunnel>) -> ConnectionConfig {
    let mut route = cfg.clone();
    if let Some(tunnel) = tunnel {
        route.server.host = "127.0.0.1".to_owned();
        route.server.port = tunnel.port();
    }
    route
}

async fn probe(
    cfg: &ConnectionConfig,
    pw: Option<&str>,
    tunnel: Option<&Tunnel>,
    started: Instant,
) -> Result<Probe, Failure> {
    let route = routed(cfg, tunnel);
    let (server, detail, database) = bounded(cfg, async {
        Ok(match cfg.driver {
            Driver::Postgres => {
                // Read-only as browsing's connections are (Session::read_only), and
                // checked first, unprepared, so a connection pooler in between, which
                // refuses the setting or drops it, is found here and not as a lost
                // connection once the window's open.
                let mut conn = PgConnection::connect_with(&pg_read_only(pg_options(&route, pw))).await?;
                let on: String =
                    sqlx::raw_sql("SHOW transaction_read_only").fetch_one(&mut conn).await?.try_get(0)?;
                if on != "on" {
                    let _ = conn.close().await;
                    return Err(sqlx::Error::Configuration(Box::new(PoolerDropped)));
                }
                let version = pg_version(&mut conn).await?;
                let database: String =
                    sqlx::query_scalar("SELECT current_database()::text").fetch_one(&mut conn).await?;
                let _ = conn.close().await;
                (version, None, Some(database))
            }
            Driver::Mysql | Driver::Mariadb => {
                let mut conn = MySqlConnection::connect_with(&mysql_options(&route, pw)).await?;
                let version = mysql_version(&mut conn).await?;
                let database: Option<String> =
                    sqlx::query_scalar("SELECT CAST(DATABASE() AS CHAR)").fetch_one(&mut conn).await?;
                let _ = conn.close().await;
                (version, None, database)
            }
            Driver::Sqlite => {
                let mut conn = SqliteConnection::connect_with(&sqlite_options(cfg)).await?;
                let version = sqlite_version(&mut conn).await?;
                let tables = sqlite_tables(&mut conn).await?;
                let _ = conn.close().await;
                (version, Some(tables), None)
            }
        })
    })
    .await?;
    Ok(Probe { server, detail, database, elapsed: started.elapsed() })
}

/// Opens a small pool for the workspace.
///
/// The handshake runs on a direct connection first: a pool retries failed
/// connects until its acquire timeout, which would turn an instant
/// "connection refused" into a slow, vague timeout. Once that succeeds the
/// pool itself connects lazily.
pub async fn open(cfg: &ConnectionConfig, password: Option<String>) -> Result<(Session, Probe), Failure> {
    open_with(cfg, password, None).await
}

/// [`open`], with the SSH password or key passphrase if it needs one.
pub async fn open_with(
    cfg: &ConnectionConfig,
    password: Option<String>,
    ssh_secret: Option<String>,
) -> Result<(Session, Probe), Failure> {
    preflight(cfg)?;
    let started = Instant::now();
    let tunnel = Tunnel::for_connection(cfg, ssh_secret).await?;
    let pw = password.as_deref();
    let probe = probe(cfg, pw, tunnel.as_ref(), started).await?;
    let route = routed(cfg, tunnel.as_ref());
    let limit = time_limit(cfg);
    // The pool's options hold the tunnel, so it lasts exactly as long as the pool.
    let kept = Arc::new(tunnel);
    let session = match cfg.driver {
        Driver::Postgres => Session::Postgres(
            PgPoolOptions::new()
                .max_connections(POOL_SIZE)
                .acquire_timeout(limit)
                .after_connect(move |_, _| {
                    let _kept = &kept;
                    Box::pin(async { Ok(()) })
                })
                .connect_lazy_with(pg_options(&route, pw)),
        ),
        Driver::Mysql | Driver::Mariadb => Session::Mysql(
            MySqlPoolOptions::new()
                .max_connections(POOL_SIZE)
                .acquire_timeout(limit)
                .after_connect(move |_, _| {
                    let _kept = &kept;
                    Box::pin(async { Ok(()) })
                })
                .connect_lazy_with(mysql_options(&route, pw)),
            Flavor::of(&probe.server),
        ),
        Driver::Sqlite => Session::Sqlite(
            SqlitePoolOptions::new()
                .max_connections(POOL_SIZE)
                .acquire_timeout(limit)
                .connect_lazy_with(sqlite_options(cfg)),
        ),
    };
    Ok((session, probe))
}

/// Problems we can name before touching the network.
fn preflight(cfg: &ConnectionConfig) -> Result<(), Failure> {
    match cfg.driver {
        Driver::Sqlite => {
            let path = expand_home(&cfg.file.path);
            if !path.is_file() {
                return Err(Failure::new(
                    format!("No SQLite file at {}", cfg.file.path),
                    "Pick an existing database file with Browse.",
                ));
            }
        }
        Driver::Postgres | Driver::Mysql | Driver::Mariadb => {
            if cfg.ssh.enabled {
                if cfg.server.host.starts_with('/') {
                    return Err(Failure::new(
                        "A Unix socket can't be reached over SSH",
                        "Enter the database's host and port as the SSH server sees them.",
                    ));
                }
                // Over SSH the database is reached at 127.0.0.1, which no certificate names.
                let names_checked = match cfg.driver {
                    Driver::Postgres => cfg.server.pg_ssl == PgSsl::VerifyFull,
                    Driver::Mysql | Driver::Mariadb => cfg.server.my_tls == MyTls::VerifyIdentity,
                    Driver::Sqlite => false,
                };
                if names_checked {
                    return Err(Failure::new(
                        "Checking the certificate's host name doesn't work over SSH",
                        "Choose the setting that checks the certificate only, one step less strict.",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn time_limit(cfg: &ConnectionConfig) -> Duration {
    match cfg.driver {
        Driver::Sqlite => SQLITE_TIMEOUT,
        Driver::Postgres | Driver::Mysql | Driver::Mariadb => {
            Duration::from_secs(cfg.server.timeout_secs.into())
        }
    }
}

async fn bounded<T>(
    cfg: &ConnectionConfig,
    work: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, Failure> {
    let limit = time_limit(cfg);
    match tokio::time::timeout(limit, work).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(describe(&err, cfg)),
        Err(_) => Err(timed_out(cfg, limit)),
    }
}

/// `options` asking that every transaction be read-only, from the moment it connects.
fn pg_read_only(options: PgConnectOptions) -> PgConnectOptions {
    options.options([("default_transaction_read_only", "on")])
}

fn pg_options(cfg: &ConnectionConfig, password: Option<&str>) -> PgConnectOptions {
    let s = &cfg.server;
    let mut opts = PgConnectOptions::new_without_pgpass()
        .port(s.port)
        .application_name(crate::APP_NAME)
        .ssl_mode(match s.pg_ssl {
            PgSsl::Disable => PgSslMode::Disable,
            PgSsl::Prefer => PgSslMode::Prefer,
            PgSsl::Require => PgSslMode::Require,
            PgSsl::VerifyCa => PgSslMode::VerifyCa,
            PgSsl::VerifyFull => PgSslMode::VerifyFull,
        });
    // A host starting with '/' is a Unix socket directory, as in libpq.
    opts = if s.host.starts_with('/') { opts.socket(&s.host) } else { opts.host(&s.host) };
    // What's typed, even nothing (the form asks for one, but a connection saved
    // before it did may have none): left unset, sqlx would sign in as $PGUSER or
    // the computer's login name, which the form doesn't show (decided 2026-12-18).
    opts = opts.username(&s.user);
    if let Some(pw) = password.filter(|p| !p.is_empty()) {
        opts = opts.password(pw);
    }
    if !s.database.is_empty() {
        opts = opts.database(&s.database);
    }
    opts
}

fn mysql_options(cfg: &ConnectionConfig, password: Option<&str>) -> MySqlConnectOptions {
    let s = &cfg.server;
    let mut opts = MySqlConnectOptions::new().port(s.port).ssl_mode(match s.my_tls {
        MyTls::Disabled => MySqlSslMode::Disabled,
        MyTls::Preferred => MySqlSslMode::Preferred,
        MyTls::Required => MySqlSslMode::Required,
        MyTls::VerifyCa => MySqlSslMode::VerifyCa,
        MyTls::VerifyIdentity => MySqlSslMode::VerifyIdentity,
    });
    opts = if s.host.starts_with('/') { opts.socket(&s.host) } else { opts.host(&s.host) };
    if !s.user.is_empty() {
        opts = opts.username(&s.user);
    }
    if let Some(pw) = password.filter(|p| !p.is_empty()) {
        opts = opts.password(pw);
    }
    if !s.database.is_empty() {
        opts = opts.database(&s.database);
    }
    opts
}

fn sqlite_options(cfg: &ConnectionConfig) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(expand_home(&cfg.file.path))
        .read_only(cfg.file.read_only)
        .foreign_keys(cfg.file.foreign_keys)
        .create_if_missing(false)
}

async fn pg_version<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
) -> Result<String, sqlx::Error> {
    let raw: String = sqlx::query_scalar("SHOW server_version").fetch_one(executor).await?;
    // "16.4 (Homebrew)" -> "16.4"
    let version = raw.split_whitespace().next().unwrap_or(&raw);
    Ok(format!("PostgreSQL {version}"))
}

async fn mysql_version<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::MySql>,
) -> Result<String, sqlx::Error> {
    let raw: String = sqlx::query_scalar("SELECT VERSION()").fetch_one(executor).await?;
    Ok(mysql_server_name(&raw))
}

/// "8.0.36-0ubuntu0.22.04.1" -> "MySQL 8.0.36"; "11.4.2-MariaDB-ubu2404" -> "MariaDB 11.4.2"
fn mysql_server_name(raw: &str) -> String {
    let version = raw.split('-').next().unwrap_or(raw);
    if raw.contains("MariaDB") { format!("MariaDB {version}") } else { format!("MySQL {version}") }
}

async fn sqlite_version<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
) -> Result<String, sqlx::Error> {
    let version: String = sqlx::query_scalar("SELECT sqlite_version()").fetch_one(executor).await?;
    Ok(format!("SQLite {version}"))
}

async fn sqlite_tables<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
) -> Result<String, sqlx::Error> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_one(executor)
    .await?;
    Ok(if count == 1 { "1 table".into() } else { format!("{count} tables") })
}

fn target(cfg: &ConnectionConfig) -> String {
    match cfg.driver {
        Driver::Sqlite => cfg.file.path.clone(),
        Driver::Postgres | Driver::Mysql | Driver::Mariadb => {
            format!("{}:{}", cfg.server.host, cfg.server.port)
        }
    }
}

fn timed_out(cfg: &ConnectionConfig, limit: Duration) -> Failure {
    Failure::new(
        format!("No response from {} after {} s", target(cfg), limit.as_secs()),
        "Check the host and port, and that no firewall or VPN is in the way.",
    )
}

/// Turns a driver error into a sentence naming the likely cause.
fn describe(err: &sqlx::Error, cfg: &ConnectionConfig) -> Failure {
    if pooler_refused(err) {
        return Failure::pooler();
    }
    let where_ = target(cfg);
    match err {
        sqlx::Error::Io(io) => describe_io(io, cfg),
        sqlx::Error::Tls(e) => Failure::new(
            format!("TLS handshake with {where_} failed: {e}"),
            "The server may not offer TLS, or its certificate doesn't match the host. Try a less strict SSL mode.",
        ),
        sqlx::Error::PoolTimedOut => timed_out(cfg, time_limit(cfg)),
        sqlx::Error::Database(db) => {
            let message = db.message().to_owned();
            let mysql_number = db.try_downcast_ref::<MySqlDatabaseError>().map(|e| e.number());
            match (db.code().as_deref(), mysql_number) {
                // invalid_password / invalid_authorization_specification; ER_ACCESS_DENIED_ERROR
                (Some("28P01" | "28000"), _) | (_, Some(1045)) => {
                    Failure::new(message, "Check the user name and password.")
                }
                // invalid_catalog_name; ER_BAD_DB_ERROR
                (Some("3D000"), _) | (_, Some(1049)) => Failure::new(
                    message,
                    "Check the database name, or leave it empty to use the server's default.",
                ),
                // SQLITE_NOTADB
                (Some("26"), _) if cfg.driver == Driver::Sqlite => {
                    Failure::new(message, "This file doesn't look like a SQLite database.")
                }
                _ => Failure::plain(message),
            }
        }
        other => Failure::plain(other.to_string()),
    }
}

fn describe_io(io: &io::Error, cfg: &ConnectionConfig) -> Failure {
    let where_ = target(cfg);
    match io.kind() {
        io::ErrorKind::ConnectionRefused => Failure::new(
            format!("Connection refused by {where_}"),
            "Nothing is listening there. Is the server running, and is the port right?",
        ),
        io::ErrorKind::TimedOut => timed_out(cfg, time_limit(cfg)),
        _ => {
            let text = io.to_string();
            let unresolved =
                ["lookup address", "nodename nor servname", "Name or service not known", "No such host"]
                    .iter()
                    .any(|needle| text.contains(needle));
            if unresolved {
                Failure::new(
                    format!("Couldn't resolve host “{}”", cfg.server.host),
                    "Check the spelling, or connect to the VPN the host lives behind.",
                )
            } else {
                Failure::plain(format!("Couldn't reach {where_}: {text}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Draft;

    fn sqlite_cfg(path: &std::path::Path) -> ConnectionConfig {
        let mut d = Draft::new();
        d.set_driver(Driver::Sqlite);
        d.path = path.display().to_string();
        d.to_config(false).unwrap()
    }

    /// A pooler that dropped the read-only setting is said as a pooler, never as
    /// a lost connection to try again; a timeout still is one.
    #[test]
    fn a_dropped_read_only_setting_is_a_pooler_not_a_lost_connection() {
        let dropped = sqlx::Error::Configuration(Box::new(PoolerDropped));
        assert!(pooler_refused(&dropped));
        assert!(!connection_failed(&dropped));
        let said = Failure::of(&dropped);
        assert_eq!((said.message.as_str(), said.broken), (POOLER, false));
        assert_eq!(describe(&dropped, &sqlite_cfg(std::path::Path::new("/x.db"))), said);
        assert!(!pooler_refused(&sqlx::Error::PoolTimedOut));
        assert!(Failure::of(&sqlx::Error::PoolTimedOut).broken);
        assert!(!pooler_refused(&confirmed(false).unwrap_err()));
    }

    /// Refused by SQLite itself, whatever's asked and in whichever journal mode.
    #[tokio::test]
    async fn a_read_only_session_can_t_change_the_file() {
        for journal in ["DELETE", "WAL"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("read-only.sqlite3");
            crate::sample::create_sqlite(&path, 25).await.unwrap();
            let opts = SqliteConnectOptions::new().filename(&path);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PRAGMA journal_mode = {journal}")))
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();

            let (session, _) = open(&sqlite_cfg(&path), None).await.unwrap();
            let reader = session.read_only();
            let Session::Sqlite(pool) = reader.as_session() else { unreachable!() };
            let count = "SELECT count(*) FROM customers";
            let rows: i64 = sqlx::query_scalar(count).fetch_one(pool).await.unwrap();
            assert_eq!(rows, 25, "{journal}");
            let before = std::fs::read(&path).unwrap();

            for write in [
                "INSERT INTO customers (id) VALUES (1000)",
                "UPDATE customers SET name = 'x'",
                "DELETE FROM customers",
                "DROP TABLE customers",
                "CREATE TABLE more (a)",
            ] {
                assert!(sqlx::raw_sql(write).execute(pool).await.is_err(), "{journal}: {write}");
            }
            // Asking it to stop being read-only doesn't help: the file's open that way.
            let mut conn = pool.acquire().await.unwrap();
            sqlx::raw_sql("PRAGMA query_only = OFF").execute(&mut *conn).await.unwrap();
            assert!(sqlx::raw_sql("DELETE FROM customers").execute(&mut *conn).await.is_err(), "{journal}");
            drop(conn);

            reader.close().await;
            assert_eq!(std::fs::read(&path).unwrap(), before, "{journal}");

            // The window's own connections are as they were.
            let Session::Sqlite(pool) = &session else { unreachable!() };
            sqlx::raw_sql("DELETE FROM customers WHERE id = 1").execute(pool).await.unwrap();
            let rows: i64 = sqlx::query_scalar(count).fetch_one(pool).await.unwrap();
            assert_eq!(rows, 24, "{journal}");
            session.close().await;
        }
    }

    #[test]
    fn mysql_versions_are_named() {
        assert_eq!(mysql_server_name("8.0.36-0ubuntu0.22.04.1"), "MySQL 8.0.36");
        assert_eq!(mysql_server_name("11.4.2-MariaDB-ubu2404"), "MariaDB 11.4.2");
        assert_eq!(mysql_server_name("8.4.2"), "MySQL 8.4.2");
    }

    #[tokio::test]
    async fn sqlite_probe_reports_version_and_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop.sqlite3");
        let opts = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query("CREATE TABLE orders (id INTEGER PRIMARY KEY)").execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();

        let probe = test(&sqlite_cfg(&path), None).await.unwrap();
        assert!(probe.server.starts_with("SQLite 3."), "{}", probe.server);
        assert_eq!(probe.detail.as_deref(), Some("1 table"));

        let (session, _) = open(&sqlite_cfg(&path), None).await.unwrap();
        session.close().await;
    }

    #[tokio::test]
    async fn missing_sqlite_file_is_caught_before_connecting() {
        let dir = tempfile::tempdir().unwrap();
        let err = test(&sqlite_cfg(&dir.path().join("nope.db")), None).await.unwrap_err();
        assert!(err.message.starts_with("No SQLite file at"));
    }

    #[tokio::test]
    async fn refused_port_names_the_cause() {
        // Bind then drop a listener to get a port nothing is listening on.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut d = Draft::new();
        d.host = "127.0.0.1".into();
        d.port = port.to_string();
        d.user = "otto".into();
        d.timeout = "10".into();
        let cfg = d.to_config(false).unwrap();
        let err = test(&cfg, None).await.unwrap_err();
        assert_eq!(err.message, format!("Connection refused by 127.0.0.1:{port}"));

        // Opening must fail just as fast and as precisely, not retry until the pool's 10 s timeout.
        // Windows says a connection was refused only after about 2 s of its own retries, so the
        // bound sits between that and the timeout.
        let started = Instant::now();
        let err = open(&cfg, None).await.err().unwrap();
        assert_eq!(err.message, format!("Connection refused by 127.0.0.1:{port}"));
        assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
    }

    /// A user goes as typed; an empty one, saved before the form asked for
    /// one, as it is, not as $PGUSER or the computer's login name (2026-12-18).
    #[test]
    fn the_user_goes_as_typed_even_empty() {
        let mut d = Draft::new();
        d.user = "otto".into();
        let mut cfg = d.to_config(false).unwrap();
        assert_eq!(pg_options(&cfg, None).get_username(), "otto");
        cfg.server.user.clear();
        assert_eq!(pg_options(&cfg, None).get_username(), "");
    }

    #[tokio::test]
    async fn what_can_t_work_over_ssh_says_so_before_trying() {
        let refused = |change: fn(&mut Draft)| async move {
            let mut d = Draft::new();
            d.user = "otto".into();
            d.ssh_enabled = true;
            d.ssh_host = "127.0.0.1".into();
            d.ssh_port = "1".into();
            change(&mut d);
            test(&d.to_config(false).unwrap(), None).await.unwrap_err().message
        };
        let socket = refused(|d| d.host = "/var/run/postgresql".into()).await;
        assert_eq!(socket, "A Unix socket can't be reached over SSH");
        let name = "Checking the certificate's host name doesn't work over SSH";
        assert_eq!(refused(|d| d.pg_ssl = PgSsl::VerifyFull).await, name);
        let mysql = |d: &mut Draft| {
            d.set_driver(Driver::Mysql);
            d.database = "shop".into();
            d.my_tls = MyTls::VerifyIdentity;
        };
        assert_eq!(refused(mysql).await, name);
        // The less strict ones get as far as trying.
        let tried = refused(|d| d.pg_ssl = PgSsl::VerifyCa).await;
        assert!(tried.starts_with("Connection refused by the SSH server"), "{tried}");
    }
}
