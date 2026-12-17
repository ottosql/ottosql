//! Windows, driven through the real app: each shows Connections or a
//! connection's workspace (design/one-window.html, decided 2026-11-13).
//!
//! Under the test harness egui can't open native windows, so it draws each
//! window besides the first inside it; the app's own bookkeeping (how many
//! windows show what, whether the first is still open) is checked directly.

mod common;

use common::*;
use egui::{Key, Modifiers, Role, ViewportId};
use egui_kittest::kittest::Queryable;
use ottosql::menu::Command;
use ottosql::model::Driver;
use ottosql::secrets::SecretStore;

fn command(app: &mut App, command: Command, target: ViewportId) {
    let ctx = app.ctx.clone();
    app.state_mut().menu_command(command, target, &ctx);
    app.run_ok();
}

/// Presses the first window's Connections button, the plug at its top left.
fn plug(app: &mut App) {
    app.get_all_by_role_and_label(Role::Button, "Connections").next().unwrap().click_accesskit();
    app.run_ok();
}

/// Two saved connections, so a second window can connect to the other.
fn app_with_two() -> (Fixture, App) {
    let fx = Fixture::new();
    let (sample, shop) = (fx.dir.path().join("sample.sqlite3"), fx.dir.path().join("shop.sqlite3"));
    sample_file(&sample, 100);
    shop_file(&shop);
    fx.seed(&[sqlite_connection("sample", &sample), sqlite_connection("shop", &shop)]);
    let app = fx.harness(egui::Theme::Light);
    (fx, app)
}

#[test]
fn connect_turns_the_window_into_the_workspace() {
    let (_fx, mut app) = app_with_sample();
    assert_eq!((app.state().connections_windows(), app.state().window_count()), (1, 0));
    connect(&mut app);
    // The first window itself: nothing else opened.
    assert_eq!(app.state().workspace_viewports(), [ViewportId::ROOT]);
    assert_eq!(app.state().connections_windows(), 0);
    assert!(app.query_by_label("Connect").is_none());
    assert!(app.state().first_window_open());
}

#[test]
fn double_clicking_a_connection_connects() {
    let (_fx, mut app) = app_with_sample();
    double_click(&mut app, Role::ListBoxOption, "sample");
    wait_until(&mut app, "the workspace", |a| {
        a.state().window_count() == 1 && a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
}

#[test]
fn the_connections_button_opens_connections_in_a_new_window() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    plug(&mut app);
    wait_until(&mut app, "Connections", |a| a.state().connections_windows() == 1);
    assert_eq!(app.state().workspace_viewports(), [ViewportId::ROOT]);
    // Every time, even with one open already.
    plug(&mut app);
    wait_until(&mut app, "more Connections", |a| a.state().connections_windows() == 2);

    // Its connection is open already, so Open brings that window forward,
    // and this one stays on Connections. The window is drawn over the
    // workspace here, so press Open the way a screen reader would.
    app.get_all_by_label("Open").next().unwrap().click_accesskit();
    app.step();
    let commands = &app.output().viewport_output[&ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::Focus), "{commands:?}");
    assert_eq!((app.state().window_count(), app.state().connections_windows()), (1, 2));
}

#[test]
fn connecting_from_another_window_on_connections_fills_it() {
    let (_fx, mut app) = app_with_two();
    connect(&mut app);
    plug(&mut app);
    wait_until(&mut app, "Connections", |a| a.state().connections_windows() == 1);
    app.get_by_role_and_label(Role::ListBoxOption, "shop").click_accesskit();
    app.run_ok();
    app.get_by_label("Connect").click_accesskit();
    wait_until(&mut app, "shop's workspace", |a| a.state().window_count() == 2);
    let windows = app.state().workspace_viewports();
    assert_eq!(windows[0], ViewportId::ROOT);
    assert_ne!(windows[1], ViewportId::ROOT);
    assert_eq!(app.state().connections_windows(), 0);
}

/// In Connections' column the form is narrower, and a connected
/// connection's line in its footer ("connected · SQLite … · 1 window") is cut
/// short rather than drawn under Save (seen 2026-11-13).
#[test]
fn the_footer_s_status_stops_short_of_its_buttons() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    plug(&mut app);
    wait_until(&mut app, "Connections", |a| a.state().connections_windows() == 1);
    let texts = painted(&app);
    let status = texts.iter().find(|(t, ..)| t.starts_with("connected ·")).expect("the status line").2;
    let save = texts.iter().find(|(t, ..)| t == "Save").expect("Save").2;
    assert!(status.right() <= save.left(), "{status:?} runs into {save:?}");
}

#[test]
fn a_second_window_gets_its_own_session() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    app.get_by_label("New window").click();
    wait_until(&mut app, "a second window", |a| a.state().window_count() == 2);
    // Both windows list the tables, each from its own connection pool.
    wait_until(&mut app, "both table lists", |a| {
        a.query_all_by_role_and_label(Role::ListBoxOption, "customers").count() == 2
    });
}

/// Two windows, each with a Query 1: a selection made in one stays while both
/// redraw (2026-12-10: their editors kept one cursor between them, so the other
/// window's redraw undid every selection, by mouse or by keyboard).
#[test]
fn two_windows_query_1s_keep_their_own_selections() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    app.get_by_label("New window").click();
    wait_until(&mut app, "both table lists", |a| {
        a.query_all_by_role_and_label(Role::ListBoxOption, "customers").count() == 2
    });
    for at in app.state().workspace_viewports() {
        command(&mut app, Command::NewQuery, at);
    }
    assert_eq!(app.query_all_by_label("SQL editor").count(), 2, "a Query 1 each");
    for (n, sql) in ["SELECT 1;", "SELECT 2;"].into_iter().enumerate() {
        app.get_all_by_label("SQL editor").nth(n).unwrap().focus();
        app.run_ok();
        app.event(egui::Event::Text(sql.to_owned()));
        app.run_ok();
    }
    // Select the first's line with ⌘⇧←, as from the keyboard.
    app.get_all_by_label("SQL editor").next().unwrap().focus();
    app.run_ok();
    app.key_press(Key::End);
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::ArrowLeft);
    app.run_ok();
    for _ in 0..5 {
        app.step();
    }
    assert!(app.query_by_label_contains("Run selection").is_some(), "the selection stayed");
}

#[test]
fn closing_the_last_window_quits() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    wait_until(&mut app, "the window to close", |a| a.state().window_count() == 0);
    assert!(!app.state().first_window_open());
    assert_eq!(app.state().connections_windows(), 0);
}

#[test]
fn disconnect_turns_the_window_back_to_connections() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    command(&mut app, Command::Disconnect, ViewportId::ROOT);
    wait_until(&mut app, "Connections", |a| a.state().connections_windows() == 1);
    assert_eq!(app.state().window_count(), 0);
    // With the connection picked, ready to connect again.
    assert!(app.query_by_label("Connect").is_some());
    assert!(app.query_by_label_contains("0 connected").is_some());
    assert!(app.state().first_window_open());
}

#[test]
fn disconnecting_from_connections_turns_every_window_on_it_back() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    app.get_by_label("New window").click();
    wait_until(&mut app, "a second window", |a| a.state().window_count() == 2);
    plug(&mut app);
    wait_until(&mut app, "Connections", |a| a.state().connections_windows() == 1);
    app.get_by_label("Disconnect").click_accesskit();
    wait_until(&mut app, "the windows on Connections", |a| a.state().window_count() == 0);
    assert_eq!(app.state().connections_windows(), 3);
}

#[test]
fn staged_edits_are_not_dropped_without_asking() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    double_click(&mut app, Role::ListBoxOption, "plans");
    wait_until(&mut app, "the plans grid", |a| a.query_by_role_and_label(Role::Grid, "plans").is_some());
    wait_until(&mut app, "the first page", |a| a.state().window_stats()[0].cache.rows > 0);
    app.get_by_role_and_label(Role::Grid, "plans").click();
    app.key_press(Key::Enter);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(egui::Event::Text("changed".into()));
    app.key_press(Key::Enter);
    app.run_ok();

    // ⌘W closes the table's tab, keeping its edits; with no tab left it
    // closes the window, which asks first. Cancel keeps it.
    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Grid, "plans").is_none());
    assert!(app.query_by_label("Close this window?").is_none());
    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();
    assert!(app.query_by_label("Close this window?").is_some());
    app.get_by_label("Cancel").click();
    app.run_ok();
    assert_eq!(app.state().window_count(), 1);

    // Disconnecting asks too, in the window, then turns it back to Connections.
    command(&mut app, Command::Disconnect, ViewportId::ROOT);
    assert!(app.query_by_label("Disconnect “sample”?").is_some());
    app.get_by_label("Disconnect").click();
    wait_until(&mut app, "Connections", |a| a.state().connections_windows() == 1);
    assert_eq!(app.state().window_count(), 0);
}

/// Opens plans in the window `at` (its list is the last drawn), stages a new
/// row there, and closes the tab, which keeps the row: under the harness
/// every window draws in one, where two windows' tabs would clash.
fn stage_a_row(app: &mut App, at: ViewportId) {
    // Every window's list has its tables first: a new window's comes a moment
    // after the window, and until then the last "plans" is an older window's,
    // under the new one's still empty list, where a double-click opens nothing
    // (2026-12-11: the test then waited 15 seconds for a page, now and then).
    let windows = app.state().workspace_viewports().len();
    wait_until(app, "every window's tables", |a| {
        a.query_all_by_role_and_label(Role::ListBoxOption, "plans").count() == windows
    });
    let node = app.get_all_by_role_and_label(Role::ListBoxOption, "plans").last().unwrap();
    node.click();
    node.click();
    let now = app.ctx.input(|i| i.time);
    app.input_mut().time = Some(now);
    app.step();
    app.input_mut().time = None;
    app.run_ok();
    let index = app.state().workspace_viewports().iter().position(|v| *v == at).unwrap();
    wait_until(app, "the first page", |a| a.state().window_stats()[index].cache.rows > 0);
    // Add Row needs the table's structure too, read beside its rows: until
    // it's in, the app says to try again in a moment and stages nothing.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while app.state().window_edits()[index] == 0 {
        assert!(std::time::Instant::now() < deadline, "the table's structure never came");
        command(app, Command::AddRow, at);
        if app.state().window_edits()[index] == 0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    command(app, Command::CloseTab, at);
    assert!(app.query_by_role_and_label(Role::Grid, "plans").is_none());
    assert_eq!(app.state().window_edits()[index], 1);
}

/// Quit (Exit off macOS) asks in a window holding staged edits before any
/// window closes; Cancel leaves every window open, its edits still staged,
/// and Discard and quit closes them all (found 2026-11-14: macOS's own Quit
/// didn't ask at all).
#[test]
fn quitting_asks_about_staged_edits_before_closing_anything() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    stage_a_row(&mut app, ViewportId::ROOT);
    command(&mut app, Command::NewWindow, ViewportId::ROOT);
    wait_until(&mut app, "a second window", |a| a.state().window_count() == 2);
    let second = app.state().workspace_viewports()[1];

    // From the window without edits.
    command(&mut app, Command::Exit, second);
    assert!(app.query_by_label("Quit OttoSQL?").is_some());
    let lost = "1 staged edit hasn't been written to the database and will be lost.";
    assert!(app.query_by_label(lost).is_some());
    assert_eq!(app.state().window_count(), 2, "nothing closed yet");
    app.get_by_label("Cancel").click();
    app.run_ok();
    assert!(app.query_by_label("Quit OttoSQL?").is_none());
    assert_eq!(app.state().window_edits(), [1, 0]);

    command(&mut app, Command::Exit, second);
    app.get_by_label("Discard and quit").click();
    wait_until(&mut app, "every window closed", |a| a.state().window_count() == 0);
    assert!(!app.state().first_window_open());
}

/// macOS asking to quit (the Dock, logout, shutdown): with nothing staged
/// it's told "now", as before; with edits staged, "not yet", and the app asks
/// as Quit does; once that's answered, macOS may quit it (quit_hook).
#[test]
fn quitting_from_the_dock_asks_as_quit_does() {
    use ottosql::quit_hook::{Reply, ask};
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    app.run_ok();
    assert_eq!(ask(&app.ctx), Reply::Now, "nothing staged: quits at once");
    app.run_ok();
    assert!(app.query_by_label("Quit OttoSQL?").is_none());

    stage_a_row(&mut app, ViewportId::ROOT);
    app.run_ok();
    assert_eq!(ask(&app.ctx), Reply::NotYet);
    wait_until(&mut app, "the question", |a| a.query_by_label("Quit OttoSQL?").is_some());
    assert_eq!(app.state().window_count(), 1, "nothing closed yet");
    app.get_by_label("Cancel").click();
    app.run_ok();
    assert_eq!(app.state().window_edits(), [1]);
    // Asked again, it asks again.
    assert_eq!(ask(&app.ctx), Reply::NotYet);
    wait_until(&mut app, "the question", |a| a.query_by_label("Quit OttoSQL?").is_some());
    app.get_by_label("Discard and quit").click();
    wait_until(&mut app, "every window closed", |a| a.state().window_count() == 0);
    assert_eq!(ask(&app.ctx), Reply::Now, "the app's own Quit has asked");
}

/// With edits in two windows, each asks in turn; Cancel in the second
/// keeps the first's edits too, though it had said they could go.
#[test]
fn each_window_with_staged_edits_asks_in_turn() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    stage_a_row(&mut app, ViewportId::ROOT);
    command(&mut app, Command::NewWindow, ViewportId::ROOT);
    wait_until(&mut app, "a second window", |a| a.state().window_count() == 2);
    let second = app.state().workspace_viewports()[1];
    stage_a_row(&mut app, second);

    command(&mut app, Command::Exit, ViewportId::ROOT);
    assert_eq!(app.query_all_by_label("Quit OttoSQL?").count(), 1, "one window asks at a time");
    app.get_by_label("Discard and quit").click();
    wait_until(&mut app, "the second to ask", |a| a.query_by_label("Quit OttoSQL?").is_some());
    assert_eq!(app.state().window_count(), 2);
    app.get_by_label("Cancel").click();
    app.run_ok();
    assert_eq!(app.state().window_edits(), [1, 1]);

    // Both say yes: then the app quits.
    command(&mut app, Command::Exit, ViewportId::ROOT);
    app.get_by_label("Discard and quit").click();
    wait_until(&mut app, "the second to ask", |a| a.query_by_label("Quit OttoSQL?").is_some());
    app.get_by_label("Discard and quit").click();
    wait_until(&mut app, "every window closed", |a| a.state().window_count() == 0);
}

#[test]
fn the_first_window_is_like_every_other() {
    let builder = ottosql::app::first_window(None, None);
    // macOS can take the app's name in its menu bar from this first title.
    if cfg!(target_os = "macos") {
        assert_eq!(builder.title.as_deref(), Some("OttoSQL"));
    }
    // All three buttons, and the size every window opens at.
    assert_eq!(
        (builder.minimize_button, builder.maximize_button, builder.titlebar_buttons_shown),
        (None, None, None)
    );
    let other = ottosql::app::app_window("sample", None, None);
    assert_eq!((builder.inner_size, builder.min_inner_size), (other.inner_size, other.min_inner_size));
}

#[test]
fn the_settings_window_has_a_close_button_and_nothing_else() {
    let builder = ottosql::app::settings_window(egui::vec2(820.0, 600.0));
    assert_eq!(builder.minimize_button, Some(false));
    assert_eq!(builder.maximize_button, Some(false));
    assert_eq!(builder.titlebar_buttons_shown, Some(false));
    assert_eq!((builder.resizable, builder.min_inner_size), (Some(true), Some(egui::vec2(820.0, 600.0))));
}

#[test]
fn every_window_carries_the_app_icon() {
    let icon = ottosql::app::app_icon();
    assert_eq!((icon.width, icon.height), (512, 512));
    assert_eq!(icon.rgba.len(), 512 * 512 * 4);
    // Outside the rounded plate it's transparent; opaque corners show as a
    // white square around the icon in the macOS Dock.
    for pixel in [0, 511, 512 * 511, 512 * 512 - 1] {
        assert_eq!(icon.rgba[pixel * 4 + 3], 0, "pixel {pixel} isn't transparent");
    }
    for builder in [ottosql::app::first_window(None, None), ottosql::app::window_builder("sample")] {
        assert!(builder.icon.is_some_and(|i| i.width == 512));
    }
}

/// A PostgreSQL connection on the test server, its password saved, when
/// `OTTOSQL_TEST_PG_WRITE` names one. Only read from.
fn app_on_postgres() -> Option<(Fixture, App)> {
    let Some((mut config, password)) = config_from_env("OTTOSQL_TEST_PG_WRITE", Driver::Postgres) else {
        eprintln!("OTTOSQL_TEST_PG_WRITE not set; skipping");
        return None;
    };
    config.name = "test · postgres".into();
    config.password_saved = true;
    let fx = Fixture::new();
    fx.secrets.set(config.id, &password).unwrap();
    fx.seed(&[config]);
    let app = fx.harness(egui::Theme::Light);
    Some((fx, app))
}

/// Picks `database` from the first window's list of the server's databases.
fn pick_database(app: &mut App, database: &str) {
    app.get_by_role_and_label(Role::ComboBox, "dbsql_test").click_accesskit();
    wait_until(app, "the list", |a| a.query_by_role_and_label(Role::MenuItemRadio, database).is_some());
    app.get_by_role_and_label(Role::MenuItemRadio, database).click_accesskit();
    app.run_ok();
}

/// Picking another of the server's databases opens a window on it, titled
/// with it, and the window it was picked in stays on its own; picking it
/// again brings that window forward, and Connect still finds the first
/// (WS-17, design/database-picker.html, decided 2026-11-13).
#[test]
fn another_database_opens_in_a_window_of_its_own() {
    let Some((_fx, mut app)) = app_on_postgres() else { return };
    app.get_by_label("Connect").click();
    wait_until(&mut app, "a data window", |a| a.state().window_count() == 1);
    assert_eq!(app.state().window_titles(), ["test · postgres / dbsql_test"]);

    pick_database(&mut app, "postgres");
    wait_until(&mut app, "a second window", |a| a.state().window_count() == 2);
    assert_eq!(app.state().window_titles(), ["test · postgres / dbsql_test", "test · postgres / postgres"]);
    assert!(app.query_by_role_and_label(Role::ComboBox, "postgres").is_some());

    // Again: the window on it comes forward; no other opens.
    pick_database(&mut app, "postgres");
    for _ in 0..20 {
        app.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(app.state().window_count(), 2);

    // Connect, from Connections, brings forward the window on the database
    // the connection names, not the one opened on another.
    plug(&mut app);
    wait_until(&mut app, "Connections", |a| a.state().connections_windows() == 1);
    app.get_all_by_label("Open").next().unwrap().click_accesskit();
    app.step();
    let commands = &app.output().viewport_output[&ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::Focus), "{commands:?}");
    assert_eq!(app.state().window_count(), 2);
}

/// New window on a database with more than one schema starts on the schema
/// the window it came from shows (WS-18).
#[test]
fn a_new_window_starts_on_the_schema_of_the_one_it_came_from() {
    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping");
        return;
    }
    let Some((_fx, mut app)) = app_on_postgres() else { return };
    let sql = |sql: &str| {
        use sqlx::Connection as _;
        let spec = std::env::var("OTTOSQL_TEST_PG_WRITE").unwrap();
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let mut conn = sqlx::PgConnection::connect(&format!("postgres://{spec}")).await.unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(&mut conn).await.unwrap();
            conn.close().await.unwrap();
        });
    };
    // Public may be empty while other tests run: a table there too, so there are two schemas.
    sql("DROP SCHEMA IF EXISTS ottosql_win CASCADE; DROP TABLE IF EXISTS ottosql_win_public;
         CREATE SCHEMA ottosql_win; CREATE TABLE ottosql_win.t (id int); CREATE TABLE ottosql_win_public (id int);");
    struct Drop_(Box<dyn Fn()>);
    impl Drop for Drop_ {
        fn drop(&mut self) {
            (self.0)();
        }
    }
    let _gone = Drop_(Box::new(move || {
        sql("DROP SCHEMA IF EXISTS ottosql_win CASCADE; DROP TABLE IF EXISTS ottosql_win_public;")
    }));

    app.get_by_label("Connect").click();
    wait_until(&mut app, "the schema list", |a| {
        a.query_by_role_and_label(Role::ComboBox, "public").is_some()
    });
    app.get_by_role_and_label(Role::ComboBox, "public").click_accesskit();
    app.run_ok();
    app.get_by_role_and_label(Role::MenuItemRadio, "ottosql_win").click_accesskit();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "New window").click_accesskit();
    wait_until(&mut app, "a second window on its schema", |a| {
        a.state().window_count() == 2 && a.state().window_schemas()[1].is_some()
    });
    let win = Some("ottosql_win".to_owned());
    assert_eq!(app.state().window_schemas(), [win.clone(), win]);
}
