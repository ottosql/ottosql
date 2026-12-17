//! Stopping a query while it runs. The connection running it is busy, so the
//! asking comes from outside it: PostgreSQL and MySQL hear it on a connection
//! of their own, and SQLite checks a flag as it goes.
//!
//! A [`Stop`] only acts while its query runs. It holds what it would stop
//! under a lock that the query's end waits for, so the connection can't move
//! on to other work between the asking and the server hearing, and a Stop that
//! comes late ends nothing else.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sqlx::mysql::MySqlConnection;
use sqlx::postgres::PgConnection;
use sqlx::sqlite::SqliteConnection;
use sqlx::{AssertSqlSafe, ConnectOptions as _, Connection as _};
use tokio::sync::Mutex;

use super::{Failure, Session};

/// SQLite checks whether to carry on once in this many steps of its machine.
const SQLITE_CHECK_EVERY: i32 = 1_000;
/// How long the server gets to hear it before we say it may still be running.
const ASK_LIMIT: Duration = Duration::from_secs(5);
/// A stopped statement's message; [`stopped`] pairs it with what to say about it.
pub(super) const STOPPED: &str = "Stopped.";

pub(super) fn stopped() -> Failure {
    Failure::new(STOPPED, "The database stopped it before it finished.")
}

/// Which connection a query runs on, as its server knows it.
#[derive(Clone, Debug)]
pub enum Target {
    Postgres(i32),
    Mysql(u64),
    Sqlite(Arc<AtomicBool>),
}

pub(super) async fn postgres_target(conn: &mut PgConnection) -> Result<Target, sqlx::Error> {
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *conn).await?;
    Ok(Target::Postgres(pid))
}

pub(super) async fn mysql_target(conn: &mut MySqlConnection) -> Result<Target, sqlx::Error> {
    let id: u64 = sqlx::query_scalar("SELECT CONNECTION_ID()").fetch_one(&mut *conn).await?;
    Ok(Target::Mysql(id))
}

pub(super) async fn sqlite_target(conn: &mut SqliteConnection) -> Result<Target, sqlx::Error> {
    let flag = Arc::new(AtomicBool::new(false));
    let seen = flag.clone();
    conn.lock_handle().await?.set_progress_handler(SQLITE_CHECK_EVERY, move || !seen.load(Ordering::Relaxed));
    Ok(Target::Sqlite(flag))
}

/// The way to stop one piece of work. Clones share it.
#[derive(Clone)]
pub struct Stop {
    session: Session,
    asked: Arc<AtomicBool>,
    target: Arc<Mutex<Option<Target>>>,
}

impl Stop {
    pub fn new(session: Session) -> Self {
        Self { session, asked: Arc::default(), target: Arc::default() }
    }

    pub fn was_asked(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// A query's about to run on `target`. False if it's already been asked
    /// to stop, and shouldn't run at all.
    pub(super) async fn watch(&self, target: Target) -> bool {
        let mut watched = self.target.lock().await;
        if self.was_asked() {
            return false;
        }
        *watched = Some(target);
        true
    }

    /// The query's over. Waits for a Stop on its way to the server to get
    /// there, and only then may the connection do anything else.
    pub(super) async fn done(&self) {
        if let Some(Target::Sqlite(flag)) = self.target.lock().await.take() {
            flag.store(false, Ordering::Relaxed);
        }
    }

    /// Stops the query if one's running, and any it would have gone on to.
    /// Fails if the server couldn't be told, when it may still be running.
    pub async fn ask(&self) -> Result<(), Failure> {
        if self.asked.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let target = self.target.lock().await;
        let Some(target) = target.as_ref() else { return Ok(()) };
        match tokio::time::timeout(ASK_LIMIT, tell_server(&self.session, target)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(Failure::new(e.to_string(), "The query may still be running on the server.")),
            Err(_) => Err(Failure::new(
                "The server didn't answer in time.",
                "The query may still be running on the server.",
            )),
        }
    }
}

/// On a connection of its own: the pool may be full of the queries being
/// stopped, and asking there would wait for them.
async fn tell_server(session: &Session, target: &Target) -> Result<(), sqlx::Error> {
    match (session, target) {
        (_, Target::Sqlite(flag)) => {
            flag.store(true, Ordering::Relaxed);
            Ok(())
        }
        (Session::Postgres(pool), Target::Postgres(pid)) => {
            let mut conn = pool.connect_options().connect().await?;
            sqlx::query("SELECT pg_cancel_backend($1)").bind(*pid).execute(&mut conn).await?;
            conn.close().await
        }
        (Session::Mysql(pool, _), Target::Mysql(id)) => {
            let mut conn = pool.connect_options().connect().await?;
            sqlx::raw_sql(AssertSqlSafe(format!("KILL QUERY {id}"))).execute(&mut conn).await?;
            conn.close().await
        }
        _ => Ok(()),
    }
}
