//! Connections over SSH, against a real SSH server: `scripts/ssh-test-env.sh` starts
//! one, with a PostgreSQL and a MySQL that only it can reach, so whatever connects
//! here has come through the tunnel. Skipped unless `OTTOSQL_TEST_SSH` names the
//! folder it made its keys in.
//!
//! These run with a home folder of their own and no SSH agent, so your `~/.ssh` and
//! your agent are never touched.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::*;
use egui::Theme;
use egui_kittest::kittest::Queryable;
use ottosql::db::browse::{self, TableRef};
use ottosql::db::clause::RowsView;
use ottosql::db::query;
use ottosql::db::stop::Stop;
use ottosql::db::{self, Failure, Session, values};
use ottosql::library::Library;
use ottosql::model::{ConnectionConfig, Draft, Driver, MyTls, PgSsl};

const SERVER: &str = "ottosql-ssh-server";
const PASSWORD: &str = "dbsql-test";

/// One at a time: some of these stop the server, or count who's on it.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();

fn keys() -> Option<PathBuf> {
    let keys = PathBuf::from(std::env::var_os("OTTOSQL_TEST_SSH")?);
    HOME.get_or_init(|| {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join(".ssh")).unwrap();
        // SAFETY: first thing these tests do, once; nothing else here sets them.
        unsafe {
            std::env::set_var("HOME", home.path());
            std::env::remove_var("SSH_AUTH_SOCK");
        }
        home
    });
    Some(keys)
}

fn home_ssh(file: &str) -> PathBuf {
    HOME.get().unwrap().path().join(".ssh").join(file)
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn server_fingerprint() -> String {
    let line = docker(&["exec", SERVER, "ssh-keygen", "-lf", "/etc/ssh/ssh_host_ed25519_key.pub"]);
    line.split_whitespace().nth(1).unwrap().to_owned()
}

fn server_key() -> String {
    let line = docker(&["exec", SERVER, "cat", "/etc/ssh/ssh_host_ed25519_key.pub"]);
    line.split_whitespace().take(2).collect::<Vec<_>>().join(" ")
}

fn signed_in_on_server() -> usize {
    docker(&["exec", SERVER, "sh", "-c", "pgrep -f '[s]shd: otto' | wc -l"]).trim().parse().unwrap()
}

fn draft(driver: Driver, keys: &Path) -> Draft {
    let mut d = Draft::new();
    d.set_driver(driver);
    (d.host, d.user) = match driver {
        Driver::Mysql => ("ottosql-ssh-mysql".to_owned(), "root".to_owned()),
        _ => ("ottosql-ssh-pg".to_owned(), "postgres".to_owned()),
    };
    d.database = "dbsql_test".to_owned();
    d.ssh_enabled = true;
    d.ssh_host = "127.0.0.1".to_owned();
    d.ssh_port = "2222".to_owned();
    d.ssh_user = "otto".to_owned();
    d.ssh_identity = keys.join("plain").display().to_string();
    d.ssh_trusted_key = server_fingerprint();
    d
}

fn config(d: &Draft) -> ConnectionConfig {
    d.to_config(false).unwrap()
}

async fn test(d: &Draft, secret: Option<&str>) -> Result<db::Probe, Failure> {
    db::test_with(&config(d), Some(PASSWORD.to_owned()), secret.map(str::to_owned)).await
}

async fn open(d: &Draft) -> Session {
    let opened = db::open_with(&config(d), Some(PASSWORD.to_owned()), None).await;
    opened.unwrap_or_else(|f| panic!("{f:?}")).0
}

async fn run(session: &Session, sql: &str) -> Result<query::Outcome, query::QueryError> {
    let mut console = session.console().await.unwrap();
    query::run(&mut console, sql, Some(200)).await
}

/// What it says when it should fail.
async fn says(d: &Draft, secret: Option<&str>) -> String {
    test(d, secret).await.expect_err("it should fail").message
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_s_key_has_to_be_trusted() {
    let Some(keys) = keys() else { return };
    let _serial = SERIAL.lock().await;
    let fingerprint = server_fingerprint();
    let mut d = draft(Driver::Postgres, &keys);

    // Nothing known: refused, with the fingerprint to compare and to trust.
    d.ssh_trusted_key.clear();
    let failure = test(&d, None).await.unwrap_err();
    assert_eq!(failure.message, "OttoSQL doesn't know the SSH server 127.0.0.1 yet");
    assert!(failure.hint.unwrap().contains(&fingerprint));
    let key = failure.host_key.unwrap();
    assert_eq!(key.fingerprint, fingerprint);
    assert!(!key.changed);

    // Trusted: that's all it takes.
    d.ssh_trusted_key = key.fingerprint;
    test(&d, None).await.unwrap();

    // Trusted, and now it's another key: refused, and said to be a change.
    d.ssh_trusted_key = "SHA256:not-this-one".to_owned();
    let failure = test(&d, None).await.unwrap_err();
    assert_eq!(failure.message, "This SSH server's key has changed");
    assert!(failure.host_key.unwrap().changed);

    // In ~/.ssh/known_hosts, as for anyone who has used the server: nothing's asked.
    d.ssh_trusted_key.clear();
    let hosts = home_ssh("known_hosts");
    std::fs::write(&hosts, format!("[127.0.0.1]:2222 {}\n", server_key())).unwrap();
    test(&d, None).await.unwrap();
    let written = std::fs::read_to_string(&hosts).unwrap();
    assert_eq!(written.lines().count(), 1, "the file is read, never written");

    // Known there as something else: refused.
    let other = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";
    std::fs::write(&hosts, format!("[127.0.0.1]:2222 {other}\n")).unwrap();
    let failure = test(&d, None).await.unwrap_err();
    assert_eq!(failure.message, "This SSH server's key has changed");
    std::fs::remove_file(&hosts).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_in() {
    let Some(keys) = keys() else { return };
    let _serial = SERIAL.lock().await;
    let key = |name: &str| keys.join(name).display().to_string();
    let mut d = draft(Driver::Postgres, &keys);
    let refused = "The SSH server at 127.0.0.1 refused this sign-in";

    // Identity files.
    test(&d, None).await.unwrap();
    d.ssh_identity = key("rsa");
    test(&d, None).await.unwrap();
    d.ssh_identity = key("locked");
    test(&d, Some("open-sesame")).await.unwrap();
    assert_eq!(says(&d, None).await, "This identity file needs its passphrase");
    assert_eq!(says(&d, Some("wrong")).await, "That passphrase doesn't open the identity file");
    d.ssh_identity = key("stranger");
    assert_eq!(says(&d, None).await, refused);
    d.ssh_identity = key("plain.pub");
    assert_eq!(says(&d, None).await, "That's the public half of the key");
    d.ssh_identity = key("no-such-file");
    assert!(says(&d, None).await.starts_with("There's no identity file at"));

    // The wrong user, with the right key.
    d.ssh_identity = key("plain");
    d.ssh_user = "nobody-here".to_owned();
    assert_eq!(says(&d, None).await, refused);
    d.ssh_user = "otto".to_owned();

    // A passphrase is for the key. Nothing the server's told is ever a password attempt.
    let attempts = || {
        let logs = Command::new("docker").args(["logs", SERVER]).output().unwrap();
        String::from_utf8_lossy(&logs.stderr).matches("Failed password").count()
    };
    let before = attempts();
    d.ssh_identity = key("stranger");
    assert_eq!(says(&d, Some("a-passphrase-not-a-password")).await, refused);
    assert_eq!(attempts(), before, "the passphrase went to the server");

    // A password, with no identity file, and no agent or usual keys to try first.
    d.ssh_identity.clear();
    test(&d, Some("otto-password")).await.unwrap();
    let wrong = test(&d, Some("wrong")).await.unwrap_err();
    assert_eq!(wrong.message, refused);
    assert!(wrong.hint.unwrap().contains("and the password"));
    let none = test(&d, None).await.unwrap_err();
    assert_eq!(none.message, refused);
    assert!(none.hint.unwrap().contains("SSH agent and the keys in ~/.ssh"));

    // The usual key, in the usual place. One needing a passphrase is passed over.
    std::fs::copy(keys.join("locked"), home_ssh("id_ed25519")).unwrap();
    assert_eq!(says(&d, None).await, refused);
    std::fs::copy(keys.join("plain"), home_ssh("id_ed25519")).unwrap();
    test(&d, None).await.unwrap();
    std::fs::remove_file(home_ssh("id_ed25519")).unwrap();

    // An agent.
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent.sock");
    let mut agent = Command::new("ssh-agent").args(["-D", "-a"]).arg(&socket).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let added =
        Command::new("ssh-add").env("SSH_AUTH_SOCK", &socket).arg(keys.join("plain")).output().unwrap();
    assert!(added.status.success(), "{added:?}");
    // SAFETY: these tests run one at a time, and only this one looks at it.
    unsafe { std::env::set_var("SSH_AUTH_SOCK", &socket) };
    let through_agent = test(&d, None).await;
    unsafe { std::env::remove_var("SSH_AUTH_SOCK") };
    let _ = agent.kill();
    let _ = agent.wait();
    through_agent.unwrap();
}

/// All a window does, by way of the tunnel.
async fn all_of_it(driver: Driver, schema: &str, slow: &str) {
    let Some(keys) = keys() else { return };
    let _serial = SERIAL.lock().await;
    let d = draft(driver, &keys);
    let session = open(&d).await;
    const TABLE: &str = "ottosql_over_ssh";

    let raw = |sql: String| {
        let session = session.clone();
        async move { run(&session, &sql).await.unwrap_or_else(|e| panic!("{sql}: {e:?}")) }
    };
    raw(format!("DROP TABLE IF EXISTS {TABLE}")).await;
    raw(format!("CREATE TABLE {TABLE} (id int PRIMARY KEY, name varchar(32) NOT NULL)")).await;
    raw(format!("INSERT INTO {TABLE} VALUES (1, 'Algebra'), (2, 'Geometry'), (3, 'Calculus')")).await;

    // Browsing, with more going on at once than the pool has connections.
    let table = TableRef { schema: Some(schema.to_owned()), name: TABLE.to_owned(), is_view: false };
    let shape = browse::shape(&session, &table, None).await.unwrap_or_else(|f| panic!("{f:?}"));
    assert!(browse::tables(&session).await.unwrap().iter().any(|t| t.table.name == TABLE));
    let pages = (0..12).map(|_| browse::page(&session, &table, &shape, 0, 10, None));
    for page in futures_util::future::join_all(pages).await {
        assert_eq!(page.unwrap_or_else(|f| panic!("{f:?}")).len(), 3);
    }

    // A change goes in, and is there to read.
    raw(format!("UPDATE {TABLE} SET name = 'Trigonometry' WHERE id = 3")).await;
    let found = raw(format!("SELECT name FROM {TABLE} WHERE id = 3")).await;
    assert_eq!(found.rows[0][0].as_deref(), Some("Trigonometry"));

    // The Filters panel's guardrail holds, through the tunnel (AI-11).
    let reader = session.read_only();
    let view = RowsView { filter: "lower(name) = 'algebra'".to_owned(), order: "id DESC".to_owned() };
    let rows = browse::filtered_page(&reader, &table, &shape, &view, 0, 10, None).await;
    assert_eq!(rows.unwrap_or_else(|f| panic!("{f:?}")).len(), 1);
    let stop = Stop::new(session.clone());
    let counted = browse::count_rows(&reader, &table, "id > 1", &stop).await;
    assert_eq!(counted.unwrap_or_else(|f| panic!("{f:?}")), Some(2));
    assert!(run(reader.as_session(), &format!("DELETE FROM {TABLE}")).await.is_err(), "it can't write");
    let warning = values::check(&reader, &table, "rows", "name = 'nope'").await.unwrap();
    assert_eq!(warning.text, "No row in rows has name 'nope', so this matches no rows.");
    db::check::references_text(&reader, &table, 20_000).await.unwrap();
    reader.close().await;

    // Stop's own connection gets through too, and the console carries on.
    let mut console = session.console().await.unwrap();
    let stop = Stop::new(session.clone());
    let asking = {
        let stop = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stop.ask().await
        })
    };
    let started = Instant::now();
    let _ = query::run_stoppable(&mut console, slow, None, &stop).await;
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    asking.await.unwrap().unwrap_or_else(|f| panic!("{f:?}"));
    query::run(&mut console, "SELECT 1", None).await.unwrap_or_else(|e| panic!("{e:?}"));
    drop(console);

    raw(format!("DROP TABLE {TABLE}")).await;
    session.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_over_ssh() {
    all_of_it(Driver::Postgres, "public", "SELECT pg_sleep(30)").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mysql_over_ssh() {
    all_of_it(Driver::Mysql, "dbsql_test", "SELECT SLEEP(30)").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_says_which_part_failed() {
    let Some(keys) = keys() else { return };
    let _serial = SERIAL.lock().await;

    // The SSH server.
    let mut d = draft(Driver::Postgres, &keys);
    d.ssh_port = "2223".to_owned();
    assert_eq!(says(&d, None).await, "Connection refused by the SSH server at 127.0.0.1:2223");
    let mut d = draft(Driver::Postgres, &keys);
    d.ssh_host = "no-such-host.invalid".to_owned();
    assert_eq!(says(&d, None).await, "Couldn't find the SSH server no-such-host.invalid");

    // The database, from where the SSH server is.
    let mut d = draft(Driver::Postgres, &keys);
    d.port = "9".to_owned();
    assert_eq!(says(&d, None).await, "The SSH server couldn't reach ottosql-ssh-pg:9");
    let mut d = draft(Driver::Postgres, &keys);
    d.host = "no-such-database.invalid".to_owned();
    assert_eq!(says(&d, None).await, "The SSH server couldn't reach no-such-database.invalid:5432");

    // The database, itself: its own words, as without SSH.
    let d = draft(Driver::Postgres, &keys);
    let wrong = db::test_with(&config(&d), Some("wrong".to_owned()), None).await.unwrap_err();
    assert!(wrong.message.contains("password authentication failed"), "{wrong:?}");
    assert_eq!(wrong.hint.as_deref(), Some("Check the user name and password."));

    // A server that takes the connection and says nothing, within the time allowed.
    let mut d = draft(Driver::Postgres, &keys);
    d.timeout = "2".to_owned();
    docker(&["pause", SERVER]);
    let started = Instant::now();
    let silent = says(&d, None).await;
    docker(&["unpause", SERVER]);
    assert_eq!(silent, "The SSH server at 127.0.0.1:2222 didn't answer within 2 s");
    assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_connection_comes_back() {
    let Some(keys) = keys() else { return };
    let _serial = SERIAL.lock().await;
    let session = open(&draft(Driver::Postgres, &keys)).await;
    assert_eq!(run(&session, "SELECT 1").await.unwrap().rows.len(), 1);

    // Dropped with a query running: that query fails, and soon.
    let running = {
        let session = session.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            (run(&session, "SELECT pg_sleep(20)").await.is_err(), started.elapsed())
        })
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    docker(&["exec", SERVER, "pkill", "-f", "sshd: otto"]);
    let (failed, took) = running.await.unwrap();
    assert!(failed, "it can't have finished");
    assert!(took < Duration::from_secs(5), "took {took:?}");

    // The next thing asked dials again.
    let mut again = run(&session, "SELECT 2").await;
    if again.is_err() {
        again = run(&session, "SELECT 2").await;
    }
    assert_eq!(again.unwrap_or_else(|e| panic!("{e:?}")).rows.len(), 1);
    session.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_ends_it() {
    let Some(keys) = keys() else { return };
    let _serial = SERIAL.lock().await;
    let settled = async || {
        let deadline = Instant::now() + Duration::from_secs(8);
        while signed_in_on_server() > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        signed_in_on_server()
    };
    assert_eq!(settled().await, 0, "something's left from before");

    let session = open(&draft(Driver::Postgres, &keys)).await;
    run(&session, "SELECT 1").await.unwrap();
    assert!(signed_in_on_server() > 0, "it should be on the server");
    let Session::Postgres(pool) = &session else { unreachable!() };
    let port = pool.connect_options().get_port();
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());

    session.close().await;
    drop(session);
    assert_eq!(settled().await, 0, "still signed in after closing");
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "its port is still open");
}

/// TLS still runs end to end inside the tunnel, as far as it can without a name to check.
#[tokio::test(flavor = "multi_thread")]
async fn tls_inside_the_tunnel() {
    let Some(keys) = keys() else { return };
    let _serial = SERIAL.lock().await;
    let mut d = draft(Driver::Postgres, &keys);
    d.pg_ssl = PgSsl::Require;
    let session = open(&d).await;
    let ssl = "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
    let on = run(&session, ssl).await.unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(on.rows[0][0].as_deref(), Some("t"));
    session.close().await;

    d.pg_ssl = PgSsl::Disable;
    let session = open(&d).await;
    let off = run(&session, ssl).await.unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(off.rows[0][0].as_deref(), Some("f"));
    session.close().await;

    // A certificate no authority signed: the check still happens, in there.
    d.pg_ssl = PgSsl::VerifyCa;
    let refused = says(&d, None).await;
    assert!(refused.contains("invalid peer certificate"), "{refused}");

    let mut d = draft(Driver::Mysql, &keys);
    d.my_tls = MyTls::Required;
    let session = open(&d).await;
    let cipher = "SHOW SESSION STATUS LIKE 'Ssl_cipher'";
    let on = run(&session, cipher).await.unwrap_or_else(|e| panic!("{e:?}"));
    assert!(on.rows[0][1].as_deref().is_some_and(|c| !c.is_empty()), "{on:?}");
    session.close().await;
}

/// The form, from nothing to a saved connection that can be opened.
#[test]
fn the_form_trusts_a_server_and_connects() {
    let Some(keys) = keys() else { return };
    let _serial = SERIAL.blocking_lock();
    let fx = Fixture::new();
    let mut harness = fx.harness(Theme::Light);

    set_text(&mut harness, "Host", "ottosql-ssh-pg");
    set_text(&mut harness, "Database", "dbsql_test");
    type_into(&mut harness, "User", "postgres");
    type_into(&mut harness, "Password", PASSWORD);
    harness.get_by_label("Connect over SSH").click();
    harness.run_ok();
    set_text(&mut harness, "SSH host", "127.0.0.1");
    set_text(&mut harness, "SSH port", "2222");
    type_into(&mut harness, "SSH user", "otto");
    type_into(&mut harness, "Identity file", &keys.join("locked").display().to_string());
    type_into(&mut harness, "Password or key passphrase", "open-sesame");

    harness.get_by_label("Test connection").click();
    wait_for(&mut harness, "OttoSQL doesn't know the SSH server 127.0.0.1 yet");
    assert!(harness.query_by_label_contains(&server_fingerprint()).is_some());

    // Trusting it tries again, and it stays trusted once it's saved.
    harness.get_by_label("Trust this server").click();
    wait_for(&mut harness, "Connected");
    assert!(harness.query_by_label("Trust this server").is_none());
    harness.get_by_label("Save").click();
    harness.run_ok();

    let (library, _) = Library::load(fx.library_path());
    let saved = &library.connections()[0];
    assert_eq!(saved.ssh.trusted_key, server_fingerprint());
    assert!(saved.ssh.secret_saved);
}
