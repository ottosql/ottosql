//! Shared set-up for the UI tests: an app over a temporary library and
//! in-memory secrets, plus helpers to drive it and wait on real I/O.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::os::OperatingSystem;
use egui::{Role, Theme, ThemePreference, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ottosql::ConnectApp;
use ottosql::last_session::{LastSession, Saved};
use ottosql::library::Library;
use ottosql::model::{ConnectionConfig, Draft, Driver, Environment};
use ottosql::secrets::{MemorySecrets, SecretStore};
use ottosql::settings::Settings;
use sqlx::Connection as _;

pub type App = Harness<'static, ConnectApp>;

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub secrets: Arc<MemorySecrets>,
}

impl Fixture {
    pub fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap(), secrets: Arc::default() }
    }

    pub fn library_path(&self) -> PathBuf {
        self.dir.path().join("connections.json")
    }

    pub fn settings_path(&self) -> PathBuf {
        Settings::beside(&self.library_path())
    }

    pub fn session_path(&self) -> PathBuf {
        LastSession::beside(&self.library_path())
    }

    /// The windows saved for the next launch to reopen.
    pub fn saved_windows(&self) -> Saved {
        LastSession::load(self.session_path()).1
    }

    pub fn seed(&self, configs: &[ConnectionConfig]) {
        let (mut library, _) = Library::load(self.library_path());
        for c in configs {
            library.upsert(c.clone());
        }
        library.save().unwrap();
    }

    pub fn harness(&self, theme: Theme) -> App {
        self.harness_on(theme, OperatingSystem::Nix)
    }

    pub fn harness_on(&self, theme: Theme, os: OperatingSystem) -> App {
        self.harness_with(theme, os, 1.0)
    }

    /// Drawn at `scale` pixels per point (2 for a Retina screen).
    pub fn harness_scaled(&self, theme: Theme, scale: f32) -> App {
        self.harness_with(theme, OperatingSystem::Nix, scale)
    }

    pub fn harness_with(&self, theme: Theme, os: OperatingSystem, scale: f32) -> App {
        self.launch(theme, os, scale, false, Box::new(|app| app))
    }

    /// The app as `harness_with` makes it, then given to `then` as `main` would
    /// before it opens: told the first launch's sample failed, say.
    pub fn harness_then(
        &self,
        theme: Theme,
        os: OperatingSystem,
        scale: f32,
        then: impl FnOnce(ConnectApp) -> ConnectApp + 'static,
    ) -> App {
        self.launch(theme, os, scale, false, Box::new(then))
    }

    /// The app as it launches for real: reopening the windows saved beside the
    /// library, and saving those open there (WIN-8).
    pub fn reopening(&self) -> App {
        self.launch(Theme::Light, OperatingSystem::Nix, 1.0, true, Box::new(|app| app))
    }

    /// The app with its passwords and AI keys in files beside the library,
    /// locked by `vault`: never the real Keychain.
    pub fn harness_with_files(&self, theme: Theme, scale: f32, vault: Arc<ottosql::vault::Vault>) -> App {
        use ottosql::ai::{self, ApiKeys};
        use ottosql::secrets::FileSecrets;
        let (library, warning) = Library::load(self.library_path());
        let (settings, _) = Settings::load(self.settings_path());
        let passwords = FileSecrets::beside(&self.library_path());
        let (secrets, _) = FileSecrets::open(passwords.clone(), vault.clone());
        let secrets: Arc<dyn SecretStore> = Arc::new(secrets);
        let mut harness = Harness::builder()
            .with_size(vec2(1100.0, 760.0))
            .with_pixels_per_point(scale)
            .with_theme(theme)
            .with_os(OperatingSystem::Nix)
            .build_eframe(move |cc| {
                ottosql::theme::install(&cc.egui_ctx);
                let (keys, _) = ApiKeys::open(ApiKeys::beside(&passwords), vault);
                ai::install(&cc.egui_ctx, ai::Service { keys, api: ai::Api::default() });
                ConnectApp::new(library, warning, secrets).with_settings(settings)
            });
        harness.ctx.set_theme(ThemePreference::from(theme));
        harness.run_ok();
        harness
    }

    fn launch(
        &self,
        theme: Theme,
        os: OperatingSystem,
        scale: f32,
        reopening: bool,
        then: Box<dyn FnOnce(ConnectApp) -> ConnectApp>,
    ) -> App {
        let (library, warning) = Library::load(self.library_path());
        let (settings, _) = Settings::load(self.settings_path());
        let last_session = reopening.then(|| {
            let (last_session, saved, _) = LastSession::load(self.session_path());
            let reopen = if settings.startup.reopen { saved.known(&library) } else { Saved::default() };
            (last_session, reopen)
        });
        let secrets: Arc<dyn SecretStore> = self.secrets.clone();
        let mut harness = Harness::builder()
            .with_size(vec2(1100.0, 760.0))
            .with_pixels_per_point(scale)
            .with_theme(theme)
            .with_os(os)
            .build_eframe(move |cc| {
                ottosql::theme::install(&cc.egui_ctx);
                let app = ConnectApp::new(library, warning, secrets).with_settings(settings);
                then(match last_session {
                    Some((last_session, reopen)) => app.with_last_session(last_session, reopen),
                    None => app,
                })
            });
        harness.ctx.set_theme(ThemePreference::from(theme));
        harness.run_ok();
        harness
    }
}

pub fn server(name: &str, driver: Driver, env: Environment, host: &str, db: &str) -> ConnectionConfig {
    let mut d = Draft::new();
    d.name = name.into();
    d.set_driver(driver);
    d.environment = env;
    d.host = host.into();
    d.user = "app".into();
    d.database = db.into();
    d.to_config(false).unwrap()
}

pub fn sqlite_connection(name: &str, path: &Path) -> ConnectionConfig {
    let mut d = Draft::new();
    d.name = name.into();
    d.set_driver(Driver::Sqlite);
    d.path = path.display().to_string();
    d.to_config(false).unwrap()
}

/// A SQLite file with three empty tables.
pub fn sqlite_file(path: &Path) {
    block_on(async {
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(path).create_if_missing(true);
        let mut conn = sqlx::sqlite::SqliteConnection::connect_with(&opts).await.unwrap();
        for table in ["customers", "orders", "invoices"] {
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE TABLE {table} (id INTEGER PRIMARY KEY)")))
                .execute(&mut conn)
                .await
                .unwrap();
        }
        conn.close().await.unwrap();
    });
}

/// The sample database with `customers` rows.
pub fn sample_file(path: &Path, customers: u64) {
    block_on(async { ottosql::sample::create_sqlite(path, customers).await.unwrap() });
}

/// A shop with more to its structure than the sample: keys both ways, checks,
/// indexes, a trigger, comments and a view, as in the structure view's mockup.
pub const SHOP: &str = "
CREATE TABLE plans (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    monthly_price NUMERIC NOT NULL CHECK (monthly_price > 0),
    seats INTEGER -- NULL means unlimited
);
CREATE TABLE customers (
    id INTEGER PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    plan TEXT NOT NULL REFERENCES plans(name) ON UPDATE CASCADE,
    country TEXT,
    signed_up DATE NOT NULL DEFAULT (date('now')),
    mrr NUMERIC NOT NULL DEFAULT 0 CHECK (mrr >= 0),
    tags JSON,
    notes TEXT -- internal; never shown to the customer
);
CREATE INDEX customers_plan_idx ON customers (plan);
CREATE INDEX customers_signed_up_idx ON customers (signed_up DESC);
CREATE TRIGGER customers_name_trim AFTER INSERT ON customers
BEGIN
    UPDATE customers SET name = trim(NEW.name) WHERE id = NEW.id;
END;
CREATE TABLE documents (id INTEGER PRIMARY KEY, title TEXT NOT NULL, body TEXT NOT NULL);
CREATE VIEW scale_customers AS SELECT id, email, mrr FROM customers WHERE plan = 'scale';
INSERT INTO plans (name, monthly_price, seats) VALUES ('starter', 49, 3), ('growth', 149, 10), ('scale', 499, NULL);
INSERT INTO customers (email, name, plan, country, mrr)
    VALUES ('grace@mail.dev', 'Grace Hopper', 'scale', 'US', 499), ('alan@corp.io', '  Alan Turing ', 'growth', 'GB', 149);
";

/// The shop's tables, keys and checks, with `customers` of the sample's rows in place of its two:
/// what the README's screenshots show.
pub fn full_shop_file(path: &Path, customers: u64) {
    let rows = path.with_file_name("sample-rows.sqlite3");
    sample_file(&rows, customers);
    shop_file(path);
    sqlite_run(
        path,
        &format!(
            "ATTACH DATABASE '{}' AS s; DELETE FROM customers; \
             INSERT INTO customers SELECT * FROM s.customers; DETACH DATABASE s;",
            rows.display()
        ),
    );
}

/// A workspace on `db` for the README's screenshots: a connection called `name`, in `theme`, at
/// 2x, 1280 points wide and `height` tall (800 but where more has to fit).
pub fn readme_workspace(db: &Path, name: &str, theme: Theme, height: f32) -> WorkspaceApp {
    workspace_with(sqlite_connection(name, db), None, theme, 2.0, vec2(1280.0, height))
}

/// The file a README screenshot is saved as: `readme-<name>.png` in light, `readme-<name>-dark.png`
/// in dark, for the README's `<picture>`s to choose between.
pub fn readme_png(name: &str, theme: Theme) -> String {
    match theme {
        Theme::Light => format!("readme-{name}.png"),
        Theme::Dark => format!("readme-{name}-dark.png"),
    }
}

/// Readies a render for the README: a Mac's key labels, and the pointer gone, so nothing is
/// hovered and no pointer is drawn.
pub fn for_the_readme<S>(app: &mut Harness<'_, S>) {
    app.ctx.set_os(OperatingSystem::Mac);
    app.event(egui::Event::PointerGone);
    for _ in 0..3 {
        app.step();
    }
    app.run_ok();
}

/// The first column of each row `sql` returns, from the SQLite file at `path`, as text.
pub fn sqlite_column(path: &Path, sql: &str) -> Vec<Option<String>> {
    block_on(async {
        let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path);
        let mut conn = sqlx::SqliteConnection::connect_with(&options).await.unwrap();
        let rows: Vec<(Option<String>,)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql.to_owned())).fetch_all(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        rows.into_iter().map(|(v,)| v).collect()
    })
}

/// Runs `sql` on the SQLite file at `path`, to set up a test.
pub fn sqlite_run(path: &Path, sql: &str) {
    block_on(async {
        let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path);
        let mut conn = sqlx::SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    })
}

pub fn shop_file(path: &Path) {
    sql_on_file(path, SHOP);
}

/// Runs SQL on a SQLite file, making it if it isn't there.
pub fn sql_on_file(path: &Path, sql: &'static str) {
    block_on(async {
        let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path).create_if_missing(true);
        let mut conn = sqlx::SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::raw_sql(sql).execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    });
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(future)
}

/// The live server the environment variable `var` names, as
/// `user:password@host:port[/database]`: a saved-connection shape and its password.
pub fn config_from_env(var: &str, driver: Driver) -> Option<(ConnectionConfig, String)> {
    Some(config_from_spec(&std::env::var(var).ok()?, driver))
}

/// A live server named as `user:password@host:port[/database]`: a
/// saved-connection shape and its password.
pub fn config_from_spec(spec: &str, driver: Driver) -> (ConnectionConfig, String) {
    let (credentials, address) = spec.rsplit_once('@').expect("expected user:password@host:port");
    let (user, password) = credentials.split_once(':').unwrap_or((credentials, ""));
    let (host_port, database) = address.split_once('/').unwrap_or((address, ""));
    let (host, port) = host_port.rsplit_once(':').expect("expected host:port");

    let mut draft = Draft::new();
    draft.set_driver(driver);
    draft.host = host.into();
    draft.port = port.into();
    draft.user = user.into();
    draft.database = database.into();
    (draft.to_config(false).unwrap(), password.to_owned())
}

/// Steps the UI until a label containing `text` appears; I/O runs on real threads.
pub fn wait_for<S>(harness: &mut Harness<'_, S>, text: &str) {
    wait_until(harness, &format!("“{text}”"), |h| h.query_all_by_label_contains(text).next().is_some());
}

/// Steps the UI until `ready` holds, failing after 15 seconds.
pub fn wait_until<'a, S>(harness: &mut Harness<'a, S>, what: &str, ready: impl Fn(&Harness<'a, S>) -> bool) {
    wait_until_within(harness, what, Duration::from_secs(15), ready);
}

/// [`wait_until`], failing after `limit`.
pub fn wait_until_within<'a, S>(
    harness: &mut Harness<'a, S>,
    what: &str,
    limit: Duration,
    ready: impl Fn(&Harness<'a, S>) -> bool,
) {
    let deadline = Instant::now() + limit;
    loop {
        harness.step();
        if ready(harness) {
            harness.run_ok();
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn type_into<S>(harness: &mut Harness<'_, S>, label: &str, text: &str) {
    harness.get_by_label(label).focus();
    harness.run_ok();
    harness.get_by_label(label).type_text(text);
    harness.run_ok();
}

/// Two clicks in quick succession. Each queued event takes a step of its
/// own, and steps are a quarter second apart, too slow for a double-click;
/// so the clock stands still while the clicks go in.
pub fn double_click<S>(harness: &mut Harness<'_, S>, role: egui::accesskit::Role, label: &str) {
    let node = harness.get_by_role_and_label(role, label);
    node.click();
    node.click();
    let now = harness.ctx.input(|i| i.time);
    harness.input_mut().time = Some(now);
    harness.step();
    harness.input_mut().time = None;
    harness.run_ok();
}

/// Presses at `from`, drags sideways by `dx` in steps, and lets go.
pub fn drag_sideways<S>(harness: &mut Harness<'_, S>, from: egui::Pos2, dx: f32) {
    let button = egui::PointerButton::Primary;
    let modifiers = egui::Modifiers::NONE;
    harness.event(egui::Event::PointerMoved(from));
    harness.run_ok();
    harness.event(egui::Event::PointerButton { pos: from, button, pressed: true, modifiers });
    harness.run_ok();
    for step in 1..=5 {
        harness.event(egui::Event::PointerMoved(from + egui::vec2(dx * step as f32 / 5.0, 0.0)));
        harness.run_ok();
    }
    let to = from + egui::vec2(dx, 0.0);
    harness.event(egui::Event::PointerButton { pos: to, button, pressed: false, modifiers });
    harness.run_ok();
}

pub fn set_text<S>(harness: &mut Harness<'_, S>, label: &str, text: &str) {
    harness.get_by_label(label).focus();
    harness.run_ok();
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    harness.run_ok();
    harness.get_by_label(label).type_text(text);
    harness.run_ok();
}

pub fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Each piece of text the last frame painted: what it says, how (its first
/// section's font and color) and where.
pub fn painted<S>(harness: &Harness<'_, S>) -> Vec<(String, egui::TextFormat, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::TextFormat, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                if let Some(section) = text.galley.job.sections.first() {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    out.push((text.galley.job.text.clone(), section.format.clone(), rect));
                }
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &harness.output().shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

/// The share of a tab its definition or DDL panel takes, the panel's code
/// labelled `code`: the line under the panel's header against the line under
/// the strip above it, which runs the tab's width.
pub fn definition_share(app: &WorkspaceApp, code: &str) -> f32 {
    fn walk(shape: &egui::Shape, out: &mut Vec<(f32, f32, f32)>) {
        match shape {
            egui::Shape::LineSegment { points: [a, b], .. } if a.y == b.y && (b.x - a.x).abs() > 200.0 => {
                out.push((a.y, a.x.min(b.x), a.x.max(b.x)))
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut lines = Vec::new();
    app.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut lines));
    let (copy, definition) = (
        app.get_by_role_and_label(Role::Button, "Copy").rect(),
        app.get_by_role_and_label(Role::Code, code).rect(),
    );
    // The last line above each: the strip's above Copy, the header's above the definition.
    let above = |y: f32| *lines.iter().filter(|l| l.0 < y).max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    let (strip, header) = (above(copy.top()), above(definition.top() + 1.0));
    (header.2 - header.1) / (strip.2 - strip.1)
}

/// Where to write PNG renders, when `OTTOSQL_RENDER_DIR` asks for them.
pub fn render_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("OTTOSQL_RENDER_DIR")?);
    std::fs::create_dir_all(&dir).unwrap();
    Some(dir)
}

/// A workspace on its own, filling the harness, as a data window shows it.
pub struct Standalone {
    pub workspace: Option<ottosql::workspace::Workspace>,
    /// What the workspace asked of its window, in order.
    pub actions: Vec<ottosql::workspace::Action>,
    config: ConnectionConfig,
    session: Option<ottosql::db::Session>,
    /// Last, so the workspace above drops while the runtime still runs.
    pub runtime: tokio::runtime::Runtime,
}

pub type WorkspaceApp = Harness<'static, Standalone>;

impl Standalone {
    pub fn stats(&self) -> ottosql::workspace::GridStats {
        self.workspace.as_ref().expect("workspace").stats()
    }
}

/// A workspace connected to the SQLite file at `db`, tagged Local.
pub fn workspace_on(db: &Path, theme: Theme) -> WorkspaceApp {
    workspace_tagged(db, theme, Environment::Local)
}

/// A workspace connected to the SQLite file at `db`, tagged `environment`.
pub fn workspace_tagged(db: &Path, theme: Theme, environment: Environment) -> WorkspaceApp {
    workspace_scaled(db, theme, environment, 1.0)
}

/// The same, drawn at `scale` pixels per point (2 for a Retina screen).
pub fn workspace_scaled(db: &Path, theme: Theme, environment: Environment, scale: f32) -> WorkspaceApp {
    workspace_sized(db, theme, environment, scale, vec2(1100.0, 760.0))
}

/// The same, in a window of `size` points.
pub fn workspace_sized(
    db: &Path,
    theme: Theme,
    environment: Environment,
    scale: f32,
    size: egui::Vec2,
) -> WorkspaceApp {
    let mut config = sqlite_connection("sample", db);
    config.environment = environment;
    workspace_with(config, None, theme, scale, size)
}

/// A workspace on any connection: a live server's, given its password.
pub fn workspace_with(
    config: ConnectionConfig,
    password: Option<String>,
    theme: Theme,
    scale: f32,
    size: egui::Vec2,
) -> WorkspaceApp {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (session, _) = runtime.block_on(ottosql::db::open(&config, password)).unwrap();
    let state = Standalone { runtime, config, session: Some(session), workspace: None, actions: Vec::new() };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(scale)
        .with_theme(theme)
        .with_context_setup(ottosql::theme::install)
        .build_ui_state(
            |ui, s: &mut Standalone| {
                if s.workspace.is_none() {
                    let session = s.session.take().expect("session");
                    let handle = s.runtime.handle().clone();
                    s.workspace = Some(ottosql::workspace::Workspace::new(
                        &s.config,
                        session,
                        handle,
                        ui.ctx(),
                        egui::ViewportId::ROOT,
                    ));
                }
                let p = ottosql::theme::Palette::of(ui.ctx());
                if let Some(action) = s.workspace.as_mut().expect("workspace").ui(ui, &p) {
                    s.actions.push(action);
                }
                // Font colors, when switched on, as the app's windows do.
                ottosql::font_colors::recolor(ui.ctx());
            },
            state,
        );
    harness.ctx.set_theme(ThemePreference::from(theme));
    harness.run_ok();
    harness
}

/// The first column of the first row `sql` returns from the SQLite file, as text.
pub fn query_text(db: &Path, sql: &str) -> Option<String> {
    let sql = sql.to_owned();
    let path = db.to_owned();
    block_on(async move {
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(path);
        let mut conn = sqlx::sqlite::SqliteConnection::connect_with(&opts).await.unwrap();
        let value: Option<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_one(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        value
    })
}

/// An app whose library holds one SQLite connection to a sample database.
pub fn app_with_sample() -> (Fixture, App) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, 100);
    fx.seed(&[sqlite_connection("sample", &db)]);
    let app = fx.harness(Theme::Light);
    (fx, app)
}

pub fn connect(app: &mut App) {
    app.get_by_label("Connect").click();
    wait_until(app, "a data window", |a| {
        a.state().window_count() == 1 && a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
}

/// A TCP proxy in front of a server, for tests of a connection that drops.
/// [`Proxy::freeze`] stops passing anything on the connections already made,
/// without closing them, as a laptop asleep or a VPN switched leaves them;
/// connections made after go through. [`Proxy::cut`] closes them, as a server
/// restarting does, and [`Proxy::refuse`] turns new ones away, as one that's
/// down does. Its threads end with the test.
pub struct Proxy {
    pub port: u16,
    /// How many connections it's taken, numbered from 0 as they came.
    taken: Arc<std::sync::atomic::AtomicU64>,
    /// Connections numbered below it pass nothing.
    frozen_below: Arc<std::sync::atomic::AtomicU64>,
    refusing: Arc<std::sync::atomic::AtomicBool>,
    /// Whether it's listening: not while it refuses.
    listening: Arc<std::sync::atomic::AtomicBool>,
    /// Both ends of every connection passed, to cut.
    open: Arc<std::sync::Mutex<Vec<std::net::TcpStream>>>,
}

impl Proxy {
    pub fn to(host: &str, port: u16) -> Self {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = Self {
            port: listener.local_addr().unwrap().port(),
            taken: Arc::new(AtomicU64::new(0)),
            frozen_below: Arc::new(AtomicU64::new(0)),
            refusing: Arc::new(AtomicBool::new(false)),
            listening: Arc::new(AtomicBool::new(true)),
            open: Arc::default(),
        };
        let (counting, frozen, refusing, listens, open, host) = (
            proxy.taken.clone(),
            proxy.frozen_below.clone(),
            proxy.refusing.clone(),
            proxy.listening.clone(),
            proxy.open.clone(),
            host.to_owned(),
        );
        let own = proxy.port;
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let mut listener = Some(listener);
            loop {
                // Refusing, it stops listening: connecting is refused, as to a
                // server that's down (which sqlx's pool keeps trying, unlike a
                // connection taken and closed). Then it listens again.
                if refusing.load(Ordering::SeqCst) {
                    listener = None;
                    listens.store(false, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let Some(listening) = &listener else {
                    match TcpListener::bind(("127.0.0.1", own)) {
                        Ok(again) => {
                            again.set_nonblocking(true).unwrap();
                            listener = Some(again);
                            listens.store(true, Ordering::SeqCst);
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                    continue;
                };
                let client = match listening.accept() {
                    Ok((client, _)) => client,
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                };
                client.set_nonblocking(false).unwrap();
                let number = counting.fetch_add(1, Ordering::SeqCst);
                let Ok(server) = TcpStream::connect((host.as_str(), port)) else { continue };
                open.lock().unwrap().extend([client.try_clone().unwrap(), server.try_clone().unwrap()]);
                let ways = [(client.try_clone().unwrap(), server.try_clone().unwrap()), (server, client)];
                for (mut from, mut to) in ways {
                    let frozen = frozen.clone();
                    std::thread::spawn(move || {
                        let mut buffer = [0u8; 16 * 1024];
                        while let Ok(n) = from.read(&mut buffer) {
                            if n == 0 {
                                break;
                            }
                            // Frozen: what came is held, and the line stays open.
                            while number < frozen.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(50));
                            }
                            if to.write_all(&buffer[..n]).is_err() {
                                break;
                            }
                        }
                        let _ = to.shutdown(std::net::Shutdown::Write);
                    });
                }
            }
        });
        proxy
    }

    /// Stops passing anything on every connection made so far.
    pub fn freeze(&self) {
        use std::sync::atomic::Ordering;
        self.frozen_below.store(self.taken.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    /// Closes every connection made so far.
    pub fn cut(&self) {
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Turns new connections away, as a server that's down does: they're
    /// refused, as nothing listens. Or lets them through again, once it's
    /// listening, so a connection made next gets through.
    pub fn refuse(&self, refusing: bool) {
        use std::sync::atomic::Ordering;
        self.refusing.store(refusing, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_secs(5);
        while self.listening.load(Ordering::SeqCst) == refusing && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
