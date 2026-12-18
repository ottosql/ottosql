//! Drives the real connect screen headlessly through its accessibility tree.
//!
//! Set `OTTOSQL_RENDER_DIR=/some/dir` to also write light and dark PNGs of the
//! screen there (rendered with wgpu).

mod common;

use common::*;
use egui::Theme;
use egui::os::OperatingSystem;
use egui_kittest::kittest::Queryable;
use ottosql::library::Library;
use ottosql::model::{Driver, Environment, MyTls, PgSsl};
use ottosql::secrets::SecretStore;

/// The first launch opens on the sample, a shop on a SQLite file beside the
/// library, and Enter opens its tables, nothing typed (design/sample-database.html, A).
#[test]
fn the_first_launch_opens_on_the_sample() {
    let fx = Fixture::new();
    let (mut library, _) = Library::load(fx.library_path());
    ottosql::sample::add_shop(&mut library).unwrap();
    let mut harness = fx.harness(Theme::Light);
    let path = fx.library_path().with_file_name("sample.sqlite3");
    assert_eq!(harness.get_by_label("Database file").value(), Some(path.display().to_string()));
    harness.key_press(egui::Key::Enter);
    wait_until(&mut harness, "the shop's tables", |a| {
        a.state().window_count() == 1
            && ["customers", "orders", "order_items", "products"]
                .iter()
                .all(|t| a.query_by_role_and_label(egui::accesskit::Role::ListBoxOption, t).is_some())
    });
}

/// A first launch whose sample couldn't be made opens on a new PostgreSQL
/// form, and says so over it under its own heading, not the library's
/// (design/sample-failed-heading.html, B).
#[test]
fn a_sample_that_can_t_be_made_says_so_over_the_form() {
    let fx = Fixture::new();
    let harness = fx.harness_then(Theme::Light, OperatingSystem::Nix, 1.0, |app| {
        app.with_sample_failure(unopenable_sample())
    });
    assert!(harness.query_by_label("The sample database couldn't be made").is_some());
    let line = "SQLite: unable to open database file. OttoSQL tries again at the next launch.";
    assert!(harness.query_by_label(line).is_some());
    assert!(harness.query_by_label("The connection library needs attention").is_none());
    assert_eq!(harness.get_by_label("Port").value().as_deref(), Some("5432"));
}

/// What the first launch says when SQLite can't open the sample's file.
fn unopenable_sample() -> ottosql::sample::ShopFailure {
    ottosql::sample::ShopFailure {
        heading: "The sample database couldn't be made",
        reason: "SQLite: unable to open database file".into(),
    }
}

#[test]
fn empty_library_opens_on_a_new_postgres_form() {
    let fx = Fixture::new();
    let harness = fx.harness(Theme::Light);
    assert!(harness.query_by_label("No saved connections yet").is_some());
    assert_eq!(harness.get_by_label("Host").value().as_deref(), Some("localhost"));
    assert_eq!(harness.get_by_label("Port").value().as_deref(), Some("5432"));
    assert!(harness.query_by_label("SSL mode").is_some());
}

/// Picks a database from the dropdown at the top of the form.
fn pick_driver(harness: &mut App, label: &str) {
    harness.get_by_label("Driver").click();
    harness.run_ok();
    harness.get_by_label(label).click();
    harness.run_ok();
}

#[test]
fn switching_driver_reshapes_the_form() {
    let fx = Fixture::new();
    let mut harness = fx.harness(Theme::Light);
    assert_eq!(harness.get_by_label("Driver").value().as_deref(), Some("PostgreSQL"));

    pick_driver(&mut harness, "MySQL");
    assert_eq!(harness.get_by_label("Driver").value().as_deref(), Some("MySQL"));
    assert!(harness.query_by_label("SQLite").is_none(), "the list closes once one is picked");
    assert_eq!(harness.get_by_label("Port").value().as_deref(), Some("3306"));
    assert!(harness.query_by_label("TLS").is_some());

    // MariaDB has a choice of its own, with MySQL's settings.
    pick_driver(&mut harness, "MariaDB");
    assert_eq!(harness.get_by_label("Driver").value().as_deref(), Some("MariaDB"));
    assert_eq!(harness.get_by_label("Port").value().as_deref(), Some("3306"));
    assert!(harness.query_by_label("TLS").is_some());
    assert!(harness.query_by_label("Connect over SSH").is_some());

    pick_driver(&mut harness, "SQLite");
    assert!(harness.query_by_label("Host").is_none());
    assert!(harness.query_by_label("Database file").is_some());
    assert!(harness.query_by_label("Connect over SSH").is_none());
}

#[test]
fn test_connection_runs_the_real_sqlite_handshake() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    sqlite_file(&db);
    let mut harness = fx.harness(Theme::Light);

    pick_driver(&mut harness, "SQLite");
    type_into(&mut harness, "Database file", &db.display().to_string());
    harness.get_by_label("Test connection").click();
    wait_for(&mut harness, "Opened shop.sqlite3 · SQLite 3.");
    assert!(harness.query_by_label_contains("3 tables").is_some());
}

#[test]
fn connect_saves_first_and_keeps_the_password_out_of_the_file() {
    let fx = Fixture::new();
    let mut harness = fx.harness(Theme::Light);
    let port = closed_port();

    set_text(&mut harness, "Host", "127.0.0.1");
    set_text(&mut harness, "Port", &port.to_string());
    assert_eq!(harness.get_by_label("Host").value().as_deref(), Some("127.0.0.1"));
    type_into(&mut harness, "User", "postgres");
    type_into(&mut harness, "Password", "hunter2");

    harness.get_by_label("Connect").click();
    wait_for(&mut harness, &format!("Connection refused by 127.0.0.1:{port}"));

    let text = std::fs::read_to_string(fx.library_path()).unwrap();
    assert!(text.contains("127.0.0.1"));
    assert!(!text.contains("hunter2"));
    let (library, _) = Library::load(fx.library_path());
    let saved = &library.connections()[0];
    assert!(saved.password_saved);
    assert_eq!(fx.secrets.get(saved.id).unwrap().as_deref(), Some("hunter2"));
    // The new connection now sits in the library with a failed status.
    assert!(harness.query_by_label("127.0.0.1 · postgres").is_some());
}

#[test]
fn leaving_a_dirty_form_asks_first() {
    let fx = Fixture::new();
    fx.seed(&[
        server("app · postgres", Driver::Postgres, Environment::Local, "localhost", "app"),
        server("app · mysql", Driver::Mysql, Environment::Dev, "db.dev.internal", "appdb"),
    ]);
    let mut harness = fx.harness(Theme::Light);

    type_into(&mut harness, "Database", "_v2");
    harness.get_by_label("app · mysql").click();
    harness.run_ok();
    assert!(harness.query_by_label("Unsaved changes").is_some());

    harness.get_by_label("Discard").click();
    harness.run_ok();
    assert!(harness.query_by_label("Unsaved changes").is_none());
    assert_eq!(harness.get_by_label("Host").value().as_deref(), Some("db.dev.internal"));
}

#[test]
fn invalid_port_is_named_on_save() {
    let fx = Fixture::new();
    let mut harness = fx.harness(Theme::Light);
    type_into(&mut harness, "Port", "x");
    harness.get_by_label("Save").click();
    harness.run_ok();
    assert!(harness.query_by_label("Port must be a number from 1 to 65535.").is_some());
    assert!(!fx.library_path().exists());
}

/// MySQL and MariaDB need a database, or every database's tables would be
/// in one list (decided 2026-11-13); PostgreSQL's default is the user's own.
#[test]
fn mysql_and_mariadb_name_their_database() {
    for driver in ["MySQL", "MariaDB"] {
        let fx = Fixture::new();
        let mut harness = fx.harness(Theme::Light);
        pick_driver(&mut harness, driver);
        harness.get_by_label("Save").click();
        harness.run_ok();
        assert!(harness.query_by_label("Database is required.").is_some(), "{driver}");
        assert!(!fx.library_path().exists(), "{driver}");
        type_into(&mut harness, "Database", "shop");
        harness.get_by_label("Save").click();
        harness.run_ok();
        assert!(fx.library_path().exists(), "{driver}");
        // The message went with the mistake.
        assert!(harness.query_by_label("Database is required.").is_none(), "{driver}");
    }
}

#[test]
fn prod_tag_explains_the_guard() {
    let fx = Fixture::new();
    let mut harness = fx.harness(Theme::Light);
    harness.get_by_label("Prod").click();
    harness.run_ok();
    // In Staging's words: nothing it doesn't do (Safe Mode isn't built, SEC-5).
    let note = "Prod: writes on this connection will require confirmation before they run.";
    assert!(harness.query_by_label(note).is_some());
}

/// The mockup's library, with the SQLite file real so it can actually connect.
#[test]
fn render_screens() {
    let Some(out) = render_dir() else { return };
    let fx = Fixture::new();
    let shop = fx.dir.path().join("shop.sqlite3");
    sqlite_file(&shop);

    let mut mysql = server("app · mysql", Driver::Mysql, Environment::Dev, "db.dev.internal", "appdb");
    mysql.server.my_tls = MyTls::Required;
    let mut analytics = server(
        "analytics · postgres",
        Driver::Postgres,
        Environment::Staging,
        "pg.staging.internal",
        "analytics",
    );
    analytics.server.pg_ssl = PgSsl::VerifyFull;
    let mut pg = server("app · postgres", Driver::Postgres, Environment::Local, "localhost", "app");
    pg.server.user = "alice".into();
    // Not 5432: a real server may be listening there, and this render wants a refusal.
    pg.server.port = closed_port();
    fx.seed(&[
        pg,
        mysql,
        sqlite_connection("shop.sqlite", &shop),
        analytics,
        server("orders · mysql", Driver::Mysql, Environment::Prod, "mysql.prod.internal", "orders"),
    ]);

    for theme in [Theme::Light, Theme::Dark] {
        let mut harness = fx.harness(theme);
        let name = if theme == Theme::Light { "light" } else { "dark" };

        harness.get_by_label("shop.sqlite").click();
        harness.run_ok();
        harness.get_by_label("Test connection").click();
        wait_for(&mut harness, "Opened shop.sqlite3");
        harness.render().unwrap().save(out.join(format!("connect-sqlite-{name}.png"))).unwrap();

        harness.get_by_label("app · postgres").click();
        harness.run_ok();
        harness.get_by_label("Test connection").click();
        wait_for(&mut harness, "Connection refused");
        harness.render().unwrap().save(out.join(format!("connect-postgres-{name}.png"))).unwrap();

        harness.get_by_label("orders · mysql").click();
        harness.run_ok();
        harness.get_by_label("Connect over SSH").click();
        harness.run_ok();
        harness.render().unwrap().save(out.join(format!("connect-mysql-prod-{name}.png"))).unwrap();
    }
}

/// A wide window, so the bands either side of Connections' column show the
/// spark, at 2x.
#[test]
fn render_the_bands() {
    let Some(out) = render_dir() else { return };
    let fx = Fixture::new();
    fx.seed(&[server("app · postgres", Driver::Postgres, Environment::Staging, "localhost", "app")]);
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let mut harness = fx.harness_scaled(theme, 2.0);
        harness.set_size(egui::vec2(1600.0, 900.0));
        harness.run_ok();
        harness.render().unwrap().save(out.join(format!("connect-bands-{name}.png"))).unwrap();
    }
}

/// PostgreSQL's User asks for a name, and the form won't go on without one:
/// there's no default to stand in (2026-12-18; "postgres" showed before, and
/// the computer's login name went). A database it doesn't need: the user's own.
#[test]
fn an_empty_postgres_user_asks_for_a_name() {
    let fx = Fixture::new();
    let mut harness = fx.harness(Theme::Light);
    assert!(painted(&harness).iter().any(|(text, ..)| text == "<your username>"));
    harness.get_by_label("Save").click();
    harness.run_ok();
    assert!(harness.query_by_label("User is required.").is_some());
    assert!(!fx.library_path().exists());
    type_into(&mut harness, "User", "postgres");
    harness.get_by_label("Save").click();
    harness.run_ok();
    assert!(fx.library_path().exists(), "saved without a database");
    assert!(harness.query_by_label("User is required.").is_none(), "the message went with the mistake");
}

/// The first launch on a new computer: the sample, the window at the size it
/// first opens at, on a Mac, at 2x; then a new PostgreSQL form, connected to
/// with User empty.
#[test]
fn render_a_first_launch() {
    let Some(out) = render_dir() else { return };
    let fx = Fixture::new();
    let (mut library, _) = Library::load(fx.library_path());
    ottosql::sample::add_shop(&mut library).unwrap();
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let mut harness = fx.harness_with(theme, OperatingSystem::Mac, 2.0);
        harness.set_size(egui::vec2(1200.0, 800.0));
        harness.run_ok();
        harness.render().unwrap().save(out.join(format!("connect-first-launch-{name}.png"))).unwrap();
        harness.get_by_label("New connection").click();
        harness.run_ok();
        harness.get_by_label("Connect").click();
        harness.run_ok();
        harness.render().unwrap().save(out.join(format!("connect-user-required-{name}.png"))).unwrap();
    }
}

/// The first launch, its sample not made, at 2x.
#[test]
fn render_a_sample_that_can_t_be_made() {
    let Some(out) = render_dir() else { return };
    let fx = Fixture::new();
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let mut harness = fx.harness_then(theme, OperatingSystem::Mac, 2.0, |app| {
            app.with_sample_failure(unopenable_sample())
        });
        harness.set_size(egui::vec2(1200.0, 800.0));
        harness.run_ok();
        harness.render().unwrap().save(out.join(format!("connect-sample-failed-{name}.png"))).unwrap();
    }
}

/// A form with SSH switched on, saved, as a connection to come back to.
fn saved_over_ssh(fx: &Fixture) -> App {
    let mut harness = fx.harness(Theme::Light);
    type_into(&mut harness, "User", "postgres");
    harness.get_by_label("Connect over SSH").click();
    harness.run_ok();
    set_text(&mut harness, "SSH host", "ssh.example.com");
    type_into(&mut harness, "SSH user", "otto");
    type_into(&mut harness, "Password", "the-database-password");
    type_into(&mut harness, "Password or key passphrase", "the-ssh-passphrase");
    harness.get_by_label("Save").click();
    harness.run_ok();
    harness
}

#[test]
fn ssh_says_ssh_and_nothing_else() {
    let fx = Fixture::new();
    let mut harness = fx.harness(Theme::Light);
    harness.get_by_label("Connect over SSH").click();
    harness.run_ok();
    for field in ["SSH host", "SSH port", "SSH user", "Identity file", "Password or key passphrase"] {
        assert!(harness.query_by_label(field).is_some(), "{field}");
    }
    assert!(harness.query_by_label("Bastion host").is_none());

    // The user and the secret side by side, and the identity file the whole way across,
    // with its button to choose one.
    let rect = |label: &str| harness.get_by_label(label).rect();
    let (user, secret) = (rect("SSH user"), rect("Password or key passphrase"));
    let (identity, choose) = (rect("Identity file"), rect("Choose identity file"));
    assert_eq!(user.top(), secret.top());
    assert!(user.right() < secret.left());
    assert!(identity.top() > secret.bottom());
    assert_eq!(identity.left(), user.left());
    assert_eq!(choose.right().round(), secret.right().round());
    assert!(identity.right() <= choose.left());

    // A host is needed, and it says which.
    type_into(&mut harness, "User", "postgres");
    harness.get_by_label("Save").click();
    harness.run_ok();
    assert!(harness.query_by_label("SSH host is required when SSH is on.").is_some());
}

/// Two secrets, each under its own name, and neither in the connection list.
#[test]
fn an_ssh_secret_is_kept_apart_from_the_password() {
    let fx = Fixture::new();
    let harness = saved_over_ssh(&fx);
    drop(harness);

    let (library, _) = Library::load(fx.library_path());
    let saved = &library.connections()[0];
    assert!(saved.password_saved && saved.ssh.secret_saved);
    assert_eq!(fx.secrets.get(saved.id).unwrap().as_deref(), Some("the-database-password"));
    let ssh = ottosql::model::ssh_secret_id(saved.id);
    assert_eq!(fx.secrets.get(ssh).unwrap().as_deref(), Some("the-ssh-passphrase"));
    let list = std::fs::read_to_string(fx.library_path()).unwrap();
    assert!(!list.contains("the-ssh-passphrase") && !list.contains("the-database-password"));
}

#[test]
fn clearing_an_ssh_secret_forgets_it_and_deleting_forgets_both() {
    let fx = Fixture::new();
    let mut harness = saved_over_ssh(&fx);
    let (library, _) = Library::load(fx.library_path());
    let id = library.connections()[0].id;
    let ssh = ottosql::model::ssh_secret_id(id);

    // Typed and emptied, it's gone; the database's password stays.
    harness.get_by_label("Password or key passphrase").focus();
    harness.run_ok();
    harness.get_by_label("Password or key passphrase").type_text("x");
    harness.run_ok();
    harness.key_press(egui::Key::Backspace);
    harness.run_ok();
    harness.get_by_label("Save").click();
    harness.run_ok();
    assert_eq!(fx.secrets.get(ssh).unwrap(), None);
    assert!(fx.secrets.get(id).unwrap().is_some());
    let (library, _) = Library::load(fx.library_path());
    assert!(!library.connections()[0].ssh.secret_saved);
    drop(harness);

    // Deleting takes whatever's left of both.
    let fx = Fixture::new();
    let mut harness = saved_over_ssh(&fx);
    let (library, _) = Library::load(fx.library_path());
    let id = library.connections()[0].id;
    harness.get_by_label("localhost · postgres").click_secondary();
    harness.run_ok();
    harness.get_by_label("Delete…").click();
    harness.run_ok();
    harness.get_by_label("Delete").click();
    harness.run_ok();
    assert_eq!(fx.secrets.get(id).unwrap(), None);
    assert_eq!(fx.secrets.get(ottosql::model::ssh_secret_id(id)).unwrap(), None);
}

/// The room after a menu's widest item never takes it past 150 points: Open in new
/// window is nearly that long, so its menu is 150 wide, an item and the menu's 6-point
/// margins and border.
#[test]
fn a_connections_menu_stops_at_150_points() {
    let fx = Fixture::new();
    fx.seed(&[server("staging", Driver::Postgres, Environment::Dev, "localhost", "postgres")]);
    let mut harness = fx.harness(Theme::Light);
    harness.get_by_role_and_label(egui::accesskit::Role::ListBoxOption, "staging").click_secondary();
    harness.run_ok();
    let item = harness.get_by_label("Duplicate").rect();
    assert!((item.width() + 14.0 - 150.0).abs() < 0.5, "{item:?}");
}

/// Shortcut labels follow the platform: ⌘N and ↩ on macOS, Ctrl+N and Enter elsewhere.
#[test]
fn render_platform_labels() {
    let Some(out) = render_dir() else { return };
    let fx = Fixture::new();
    for (os, name) in [(OperatingSystem::Mac, "mac"), (OperatingSystem::Windows, "windows")] {
        let mut harness = fx.harness_on(Theme::Light, os);
        harness.render().unwrap().save(out.join(format!("labels-{name}.png"))).unwrap();
    }
}

/// The database dropdown, open, and the library at 2x: the marks are drawn,
/// so they should be sharp.
#[test]
fn render_driver_picker() {
    let Some(out) = render_dir() else { return };
    let fx = Fixture::new();
    fx.seed(&[
        server("app · postgres", Driver::Postgres, Environment::Local, "localhost", "app"),
        server("app · mysql", Driver::Mysql, Environment::Dev, "db.dev.internal", "appdb"),
        sqlite_connection("shop.sqlite", &fx.dir.path().join("shop.sqlite3")),
        server("catalog · mariadb", Driver::Mariadb, Environment::Dev, "maria.dev.internal", "catalog"),
        server("orders · mysql", Driver::Mysql, Environment::Prod, "mysql.prod.internal", "orders"),
    ]);
    for theme in [Theme::Light, Theme::Dark] {
        let mut harness = fx.harness_scaled(theme, 2.0);
        harness.get_by_label("Driver").click();
        harness.run_ok();
        let name = if theme == Theme::Light { "light" } else { "dark" };
        harness.render().unwrap().save(out.join(format!("driver-picker-{name}.png"))).unwrap();
    }
}
