//! The windows open when the app quits open again at its next launch, each
//! on its connection, database and schema (WIN-8), driven through the real
//! app over a temporary folder: one run saves them to `session.json`, the
//! next opens them from it.

mod common;

use std::time::{Duration, Instant};

use common::*;
use egui::accesskit::Toggled;
use egui::{Event, Role, ViewportId};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::last_session::{LastSession, Saved, SavedTab, SavedWindow, TableView};
use ottosql::menu::Command;
use ottosql::model::{ConnectionConfig, Environment};
use ottosql::secrets::SecretStore;
use ottosql::settings::Settings;

fn command(app: &mut App, command: Command, target: ViewportId) {
    let ctx = app.ctx.clone();
    app.state_mut().menu_command(command, target, &ctx);
    app.run_ok();
}

/// Steps the app for a while, for what shouldn't happen to have its chance.
fn idle(app: &mut App, for_: Duration) {
    let until = Instant::now() + for_;
    while Instant::now() < until {
        app.step();
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Two SQLite connections, sample and shop.
fn two_connections() -> (Fixture, ConnectionConfig, ConnectionConfig) {
    let fx = Fixture::new();
    let (sample_path, shop_path) = (fx.dir.path().join("sample.sqlite3"), fx.dir.path().join("shop.sqlite3"));
    sample_file(&sample_path, 100);
    shop_file(&shop_path);
    let (sample, shop) = (sqlite_connection("sample", &sample_path), sqlite_connection("shop", &shop_path));
    fx.seed(&[sample.clone(), shop.clone()]);
    (fx, sample, shop)
}

/// Writes `session.json` as a run that had these windows open would have.
fn saved(fx: &Fixture, windows: &[&ConnectionConfig]) {
    let window = |c: &&ConnectionConfig| SavedWindow::on(c.id);
    let saved = Saved { windows: windows.iter().map(window).collect(), front: None };
    let (mut last, _, _) = LastSession::load(fx.session_path());
    last.save(&saved).unwrap();
}

fn connections_of(saved: &Saved) -> Vec<uuid::Uuid> {
    saved.windows.iter().map(|w| w.connection).collect()
}

/// Quit with two windows open, and the next launch opens both, each
/// connected, the first in the app's first window.
#[test]
fn the_windows_open_at_quit_open_again() {
    let (fx, sample, _) = two_connections();
    let mut app = fx.reopening();
    assert_eq!(app.state().window_count(), 0, "nothing saved yet: Connections");
    connect(&mut app);
    command(&mut app, Command::NewWindow, ViewportId::ROOT);
    wait_until(&mut app, "two windows saved", |a| {
        a.state().window_count() == 2 && fx.saved_windows().windows.len() == 2
    });

    // Exit closes every window, one by one; they're saved as they were before.
    command(&mut app, Command::Exit, ViewportId::ROOT);
    wait_until(&mut app, "every window closed", |a| a.state().window_count() == 0);
    idle(&mut app, Duration::from_millis(1200));
    assert_eq!(connections_of(&fx.saved_windows()), [sample.id, sample.id]);
    drop(app);

    let mut app = fx.reopening();
    wait_until(&mut app, "both windows", |a| a.state().window_count() == 2);
    let mut titles = app.state().window_titles();
    titles.sort();
    assert_eq!(titles, ["sample", "sample (2)"]);
    assert!(app.state().workspace_viewports().contains(&ViewportId::ROOT));
    assert_eq!(app.state().connections_windows(), 0);
}

/// One that can't connect stays on Connections saying why, with its
/// connection picked, and is still saved; once it connects, it's a workspace.
#[test]
fn a_window_that_can_t_connect_waits_on_connections() {
    let (fx, sample, shop) = two_connections();
    saved(&fx, &[&sample, &shop]);
    let shop_path = fx.dir.path().join("shop.sqlite3");
    std::fs::remove_file(&shop_path).unwrap();

    let mut app = fx.reopening();
    wait_until(&mut app, "sample, and shop's failure", |a| {
        a.state().window_count() == 1 && painted(a).iter().any(|t| t.0.starts_with("No SQLite file at"))
    });
    assert_eq!(app.state().window_titles(), ["sample"]);
    assert_eq!(app.state().connections_windows(), 1);
    idle(&mut app, Duration::from_millis(1200));
    assert_eq!(connections_of(&fx.saved_windows()), [sample.id, shop.id]);

    shop_file(&shop_path);
    app.get_by_label("Connect").click_accesskit();
    wait_until(&mut app, "shop", |a| a.state().window_count() == 2);
    assert_eq!(app.state().connections_windows(), 0);
}

/// With Startup's Production setting off, a Production window waits on
/// Connections, its connection picked, until it's connected; with it on,
/// it connects as any other does.
#[test]
fn production_waits_to_be_connected_when_told_to() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, 10);
    let mut prod = sqlite_connection("billing", &db);
    prod.environment = Environment::Prod;
    fx.seed(&[prod.clone()]);
    saved(&fx, &[&prod]);
    let (mut settings, _) = Settings::load(fx.settings_path());
    settings.startup.reconnect_production = false;
    settings.save().unwrap();

    let mut app = fx.reopening();
    idle(&mut app, Duration::from_millis(500));
    assert_eq!((app.state().window_count(), app.state().connections_windows()), (0, 1));
    assert!(app.query_by_label("Connect").is_some());
    app.get_by_label("Connect").click_accesskit();
    wait_until(&mut app, "billing", |a| a.state().window_count() == 1);
    drop(app);

    settings.startup.reconnect_production = true;
    settings.save().unwrap();
    let mut app = fx.reopening();
    wait_until(&mut app, "billing, by itself", |a| a.state().window_count() == 1);
}

/// A window closed before quitting stays closed; the last one, closing,
/// quits the app, and comes back.
#[test]
fn a_window_closed_first_stays_closed_and_the_last_comes_back() {
    let (fx, sample, _) = two_connections();
    let mut app = fx.reopening();
    connect(&mut app);
    command(&mut app, Command::NewWindow, ViewportId::ROOT);
    wait_until(&mut app, "two windows saved", |a| {
        a.state().window_count() == 2 && fx.saved_windows().windows.len() == 2
    });

    let second = app.state().workspace_viewports()[1];
    command(&mut app, Command::CloseWindow, second);
    wait_until(&mut app, "one window saved", |_| fx.saved_windows().windows.len() == 1);
    command(&mut app, Command::CloseWindow, ViewportId::ROOT);
    wait_until(&mut app, "no window", |a| a.state().window_count() == 0);
    idle(&mut app, Duration::from_millis(1200));
    assert_eq!(connections_of(&fx.saved_windows()), [sample.id]);
    drop(app);

    let mut app = fx.reopening();
    wait_until(&mut app, "the last window", |a| a.state().window_count() == 1);
    assert_eq!(app.state().window_titles(), ["sample"]);
}

/// Turned off in Settings → Startup, what's saved goes and nothing more is
/// saved, and the next launch opens on Connections.
#[test]
fn turning_reopening_off_forgets_the_windows() {
    let (fx, _, _) = two_connections();
    let mut app = fx.reopening();
    connect(&mut app);
    wait_until(&mut app, "the window saved", |_| fx.session_path().exists());

    command(&mut app, Command::Settings, ViewportId::ROOT);
    app.get_by_label("Startup").click_accesskit();
    app.run_ok();
    app.get_by_label("Reopen the windows and tabs open when you quit").click_accesskit();
    wait_until(&mut app, "the saved windows gone", |_| !fx.session_path().exists());
    command(&mut app, Command::NewWindow, ViewportId::ROOT);
    idle(&mut app, Duration::from_millis(1200));
    assert!(!fx.session_path().exists());
    assert!(!Settings::load(fx.settings_path()).0.startup.reopen);
    drop(app);

    let mut app = fx.reopening();
    idle(&mut app, Duration::from_millis(300));
    assert_eq!((app.state().window_count(), app.state().connections_windows()), (0, 1));
}

fn table(name: &str, view: TableView) -> SavedTab {
    SavedTab::Table { schema: None, name: name.into(), view, filter: String::new(), order: String::new() }
}

fn filtered(name: &str, filter: &str, order: &str) -> SavedTab {
    SavedTab::Table {
        schema: None,
        name: name.into(),
        view: TableView::Data,
        filter: filter.into(),
        order: order.into(),
    }
}

/// Writes `session.json` with one window on `connection`, holding `tabs`, the first in front.
fn saved_tabs(fx: &Fixture, connection: uuid::Uuid, tabs: Vec<SavedTab>) {
    let window = SavedWindow { tabs, active: Some(0), ..SavedWindow::on(connection) };
    let (mut last, _, _) = LastSession::load(fx.session_path());
    last.save(&Saved { windows: vec![window], front: None }).unwrap();
}

fn drew(app: &App, text: &str) -> bool {
    painted(app).iter().any(|t| t.0.contains(text))
}

fn field(app: &App, label: &str) -> String {
    let node = app.get_by_role_and_label(Role::TextInput, label);
    node.accesskit_node().value().unwrap_or_default().to_owned()
}

/// A table tab runs the filter and sort it had again, once its columns are
/// known, as ↩ in the bar does: it counts what matches, and is saved again
/// as it is.
#[test]
fn a_table_tab_runs_its_filter_and_sort_again() {
    let (fx, sample, _) = two_connections();
    let db = fx.dir.path().join("sample.sqlite3");
    let count = "SELECT CAST(COUNT(*) AS TEXT) FROM customers WHERE plan = 'scale'";
    let matching = sqlite_column(&db, count)[0].clone().unwrap();
    let tab = filtered("customers", "plan = 'scale'", "id DESC");
    saved_tabs(&fx, sample.id, vec![tab.clone()]);

    let mut app = fx.reopening();
    let line = format!("table · {matching} of 100 rows match");
    wait_until(&mut app, "the filter run", |a| drew(a, &line));
    assert_eq!((field(&app, "WHERE"), field(&app, "ORDER BY")), ("plan = 'scale'".into(), "id DESC".into()));
    assert_eq!(app.state().window_tabs(), [(vec![tab], Some(0))]);
}

/// What the bar wouldn't run, a reopened tab doesn't either: it stays in the
/// bar saying why (AI-11). A sort by a column gone since goes.
#[test]
fn a_filter_the_bar_would_refuse_isn_t_run() {
    let (fx, sample, _) = two_connections();
    let db = fx.dir.path().join("sample.sqlite3");
    saved_tabs(
        &fx,
        sample.id,
        vec![filtered("customers", "1 = 1; DROP TABLE plans", ""), filtered("plans", "", "gone_column DESC")],
    );

    let mut app = fx.reopening();
    wait_until(&mut app, "the refusal", |a| a.query_by_label_contains("can't contain \";\"").is_some());
    assert!(!drew(&app, "100 of 100 rows match"));
    assert_eq!(sqlite_column(&db, "SELECT name FROM sqlite_master WHERE name = 'plans'").len(), 1);

    app.get_by_role_and_label(Role::Tab, "plans").click();
    wait_until(&mut app, "plans read", |a| a.state().window_tabs_asleep() == [0]);
    wait_until(&mut app, "plans' sort dropped", |a| {
        a.state().window_tabs()[0].0[1] == filtered("plans", "", "")
    });
}

fn query(number: u64, sql: &str) -> SavedTab {
    SavedTab::Query { number, sql: sql.into(), limit: ottosql::settings::RowLimit(Some(1000)) }
}

/// Each tab opens again as it was: a table on the view it showed, a query
/// with its SQL, the one in front in front. Only that one reads anything;
/// the others do when first shown. Saved as they change, so a launch after
/// the app ended without quitting has them too.
#[test]
fn tabs_open_again_each_as_it_was() {
    let (fx, _, _) = two_connections();
    let mut app = fx.reopening();
    connect(&mut app);
    double_click(&mut app, Role::ListBoxOption, "customers");
    wait_until(&mut app, "customers", |a| a.query_by_role_and_label(Role::Grid, "customers").is_some());
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    app.run_ok();
    // Opens on Structure, as the tab in front is; back to its rows.
    double_click(&mut app, Role::ListBoxOption, "plans");
    app.get_by_role_and_label(Role::RadioButton, "Data").click();
    app.run_ok();
    command(&mut app, Command::NewQuery, ViewportId::ROOT);
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    app.event(Event::Text("select 42 as answer".into()));
    app.run_ok();

    let tabs = vec![
        table("customers", TableView::Structure),
        table("plans", TableView::Data),
        SavedTab::Query {
            number: 1,
            sql: "select 42 as answer".into(),
            limit: ottosql::settings::running(&app.ctx).row_limit,
        },
    ];
    let saved_tabs = |fx: &Fixture| fx.saved_windows().windows.first().map(|w| (w.tabs.clone(), w.active));
    wait_until(&mut app, "the tabs saved", |_| saved_tabs(&fx) == Some((tabs.clone(), Some(2))));
    drop(app);

    // The query in front; the tables wait to be shown.
    let mut app = fx.reopening();
    wait_until(&mut app, "the tabs", |a| a.state().window_tabs_asleep() == [2]);
    assert_eq!(app.state().window_tabs(), [(tabs, Some(2))]);
    assert!(app.query_by_role_and_label(Role::Tab, "Query 1").is_some());

    // Shown, a table reads itself, on the view it had.
    app.get_by_role_and_label(Role::Tab, "customers").click();
    wait_until(&mut app, "customers read", |a| a.state().window_tabs_asleep() == [1]);
    let structure = app.get_by_role_and_label(Role::RadioButton, "Structure").accesskit_node().toggled();
    assert_eq!(structure, Some(Toggled::True));
}

/// A table dropped since has no tab, and with the tab that was in front
/// gone, the last one comes to the front. A query tab keeps its number,
/// and the next is numbered after it.
#[test]
fn a_table_gone_since_has_no_tab() {
    let (fx, sample, _) = two_connections();
    let window = SavedWindow {
        tabs: vec![table("gone", TableView::Data), query(3, "select 1"), table("plans", TableView::Diagram)],
        active: Some(0),
        ..SavedWindow::on(sample.id)
    };
    let (mut last, _, _) = LastSession::load(fx.session_path());
    last.save(&Saved { windows: vec![window], front: None }).unwrap();

    let mut app = fx.reopening();
    wait_until(&mut app, "the tabs", |a| a.query_by_role_and_label(Role::Tab, "plans").is_some());
    let expected = vec![query(3, "select 1"), table("plans", TableView::Diagram)];
    assert_eq!(app.state().window_tabs(), [(expected, Some(1))]);
    wait_until(&mut app, "plans read, in front", |a| a.state().window_tabs_asleep() == [0]);

    command(&mut app, Command::NewQuery, ViewportId::ROOT);
    let (tabs, _) = &app.state().window_tabs()[0];
    assert!(matches!(tabs.last(), Some(SavedTab::Query { number: 4, .. })), "{tabs:?}");
}

/// Runs `sql` on the test server `OTTOSQL_TEST_PG_WRITE` names.
fn run_sql(sql: &str) {
    use sqlx::Connection as _;
    let spec = std::env::var("OTTOSQL_TEST_PG_WRITE").unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut conn = sqlx::PgConnection::connect(&format!("postgres://{spec}")).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    });
}

struct DropSchema;

impl Drop for DropSchema {
    fn drop(&mut self) {
        run_sql("DROP SCHEMA IF EXISTS ottosql_reopen CASCADE; DROP TABLE IF EXISTS ottosql_reopen_public;");
    }
}

/// On a server, each window reopens on the database it was on, whatever the
/// connection names, and on its schema. Needs the test PostgreSQL server:
/// `OTTOSQL_TEST_WRITE=1` and `OTTOSQL_TEST_PG_WRITE`.
#[test]
fn a_window_reopens_on_its_database_and_schema() {
    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping");
        return;
    }
    let Some((mut config, password)) =
        config_from_env("OTTOSQL_TEST_PG_WRITE", ottosql::model::Driver::Postgres)
    else {
        eprintln!("OTTOSQL_TEST_PG_WRITE not set; skipping");
        return;
    };
    config.name = "test · postgres".into();
    config.password_saved = true;
    let fx = Fixture::new();
    fx.secrets.set(config.id, &password).unwrap();
    fx.seed(&[config.clone()]);
    // Public may be empty while other tests run: a table there too, so there are two schemas.
    run_sql(
        "DROP SCHEMA IF EXISTS ottosql_reopen CASCADE; DROP TABLE IF EXISTS ottosql_reopen_public;
         CREATE SCHEMA ottosql_reopen; CREATE TABLE ottosql_reopen.t (id int);
         CREATE TABLE ottosql_reopen_public (id int);",
    );
    let _dropped = DropSchema;

    let on = |database: &str, schema: Option<&str>| SavedWindow {
        database: Some(database.into()),
        schema: schema.map(Into::into),
        ..SavedWindow::on(config.id)
    };
    let t = SavedTab::Table {
        schema: Some("ottosql_reopen".into()),
        name: "t".into(),
        view: TableView::Data,
        filter: String::new(),
        order: String::new(),
    };
    let in_schema = SavedWindow {
        tabs: vec![t.clone()],
        active: Some(0),
        ..on(&config.server.database, Some("ottosql_reopen"))
    };
    let saved = Saved { windows: vec![on("postgres", None), in_schema], front: Some(1) };
    LastSession::load(fx.session_path()).0.save(&saved).unwrap();

    let mut app = fx.reopening();
    let test_db = format!("test · postgres / {}", config.server.database);
    let schema_of = |a: &App| {
        let titles = a.state().window_titles();
        titles.iter().position(|t| *t == test_db).and_then(|i| a.state().window_schemas()[i].clone())
    };
    wait_until(&mut app, "both windows, one on its schema", |a| {
        a.state().window_count() == 2 && schema_of(a).is_some()
    });
    let mut titles = app.state().window_titles();
    titles.sort();
    assert_eq!(titles, [test_db.clone(), "test · postgres / postgres".to_owned()]);
    assert_eq!(schema_of(&app).as_deref(), Some("ottosql_reopen"));
    // Its table tab too, in that schema, read as it's in front.
    let index = app.state().window_titles().iter().position(|t| *t == test_db).unwrap();
    wait_until(&mut app, "its table tab", |a| a.query_by_role_and_label(Role::Tab, "t").is_some());
    assert_eq!(app.state().window_tabs()[index], (vec![t], Some(0)));
    assert_eq!(app.state().window_tabs_asleep()[index], 0);
}
