//! Renaming, truncating and deleting a table from the tables list's menu
//! (WS-11), over the SQLite shop: customers has a key pointing at plans, and
//! the view scale_customers reads customers. Each is staged, shown in the
//! preview and run by Commit.
//!
//! Set `OTTOSQL_RENDER_DIR=/some/dir` to also write PNGs of the dialogs there.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use egui::{Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::model::Environment;

fn shop(environment: Environment) -> (Fixture, PathBuf, WorkspaceApp) {
    shop_scaled(environment, Theme::Light, 1.0)
}

fn shop_scaled(environment: Environment, theme: Theme, scale: f32) -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    let mut app = workspace_sized(&db, theme, environment, scale, egui::vec2(1100.0, 760.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    (fx, db, app)
}

/// Right-clicks a table in the list and picks a menu item.
fn menu(app: &mut WorkspaceApp, table: &str, item: &str) {
    app.get_by_role_and_label(Role::ListBoxOption, table).click_secondary();
    app.run_ok();
    app.get_by_label(item).click();
    app.run_ok();
}

/// Opens a dialog from the menu and waits for what it reads to arrive.
fn dialog(app: &mut WorkspaceApp, table: &str, item: &str) {
    menu(app, table, item);
    wait_until(app, "the dialog's facts", |a| a.query_by_label("WILL RUN").is_some());
}

fn button_enabled(app: &WorkspaceApp, label: &str) -> bool {
    !app.get_by_role_and_label(Role::Button, label).accesskit_node().is_disabled()
}

fn shows(app: &WorkspaceApp, text: &str) -> bool {
    app.query_by_label_contains(text).is_some()
}

fn commit(app: &mut WorkspaceApp) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(app, "Committed");
}

fn tables(db: &Path) -> Vec<String> {
    sqlite_column(db, "SELECT name FROM sqlite_schema WHERE type IN ('table', 'view') ORDER BY name")
        .into_iter()
        .flatten()
        .collect()
}

fn count(db: &Path, table: &str) -> String {
    sqlite_column(db, &format!("SELECT CAST(count(*) AS TEXT) FROM \"{table}\"")).remove(0).unwrap()
}

fn staged(app: &WorkspaceApp) -> usize {
    app.state().workspace.as_ref().expect("workspace").staged_edits()
}

#[test]
fn tables_have_the_menu_and_views_dont_yet() {
    let (_fx, _db, mut app) = shop(Environment::Local);
    app.get_by_role_and_label(Role::ListBoxOption, "plans").click_secondary();
    app.run_ok();
    for item in ["Rename…", "Truncate…", "Delete…"] {
        assert!(app.query_by_label(item).is_some(), "{item}");
    }
    // Three times its 12.5-point font from the end of its widest item, Import into…, to
    // the menu's edge, past an item's end, the menu's 6-point margin and its border.
    let text = painted(&app).into_iter().find(|(t, ..)| t == "Import into…").unwrap().2;
    let item = app.get_by_label("Rename…").rect();
    assert!((item.right() + 7.0 - text.right() - 37.5).abs() < 0.5, "{item:?} {text:?}");
    app.key_press(Key::Escape);
    app.run_ok();
    app.get_by_role_and_label(Role::ListBoxOption, "scale_customers").click_secondary();
    app.run_ok();
    assert!(app.query_by_label("Rename…").is_none(), "views get the menu later");
}

#[test]
fn a_rename_is_staged_until_commit_and_refuses_a_taken_name() {
    let (_fx, db, mut app) = shop(Environment::Local);
    dialog(&mut app, "documents", "Rename…");
    assert!(!button_enabled(&app, "Stage rename"), "the same name isn't a rename");
    assert!(shows(&app, "Runs when you commit"), "the button only stages, and says so beside it");
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.get_by_label("New name").type_text("plans");
    app.run_ok();
    assert!(shows(&app, "plans is taken."));
    assert!(!button_enabled(&app, "Stage rename"));

    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.get_by_label("New name").type_text("papers");
    app.run_ok();
    assert!(shows(&app, r#"ALTER TABLE "documents" RENAME TO "papers";"#));
    app.get_by_role_and_label(Role::Button, "Stage rename").click();
    app.run_ok();
    assert_eq!(staged(&app), 1);
    let row = app.get_by_role_and_label(Role::ListBoxOption, "documents");
    assert_eq!(row.accesskit_node().description().as_deref(), Some("staged: rename to papers"));
    assert!(tables(&db).contains(&"documents".to_owned()), "nothing runs before Commit");

    commit(&mut app);
    assert!(tables(&db).contains(&"papers".to_owned()));
    assert!(!tables(&db).contains(&"documents".to_owned()));
    wait_until(&mut app, "the list read again", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "papers").is_some()
    });
}

#[test]
fn a_truncate_waits_for_the_tables_pointing_at_it() {
    let (_fx, db, mut app) = shop(Environment::Local);
    dialog(&mut app, "plans", "Truncate…");
    // The rows are counted after the dialog opens; it says "every row" until then.
    wait_until(&mut app, "the row count", |a| {
        shows(a, "SQLite has no TRUNCATE, so this deletes every row: 3 rows.")
    });
    assert!(shows(&app, "customers has a key pointing at plans, and with foreign keys on"));
    assert!(!button_enabled(&app, "Stage truncate"), "the box isn't ticked for you");
    app.get_by_label("Empty customers first").click();
    app.run_ok();
    assert!(button_enabled(&app, "Stage truncate"));
    assert!(shows(&app, r#"DELETE FROM "customers";"#));
    app.get_by_role_and_label(Role::Button, "Stage truncate").click();
    app.run_ok();
    let customers = app.get_by_role_and_label(Role::ListBoxOption, "customers");
    assert_eq!(
        customers.accesskit_node().description().as_deref(),
        Some("staged: truncate"),
        "emptied with plans"
    );

    commit(&mut app);
    assert_eq!((count(&db, "plans"), count(&db, "customers")), ("0".to_owned(), "0".to_owned()));
}

#[test]
fn a_staged_truncate_is_taken_back_from_the_menu_or_by_undo() {
    let (_fx, db, mut app) = shop(Environment::Local);
    dialog(&mut app, "documents", "Truncate…");
    app.get_by_role_and_label(Role::Button, "Stage truncate").click();
    app.run_ok();
    assert_eq!(staged(&app), 1);
    // Taken back from the menu.
    menu(&mut app, "documents", "Take back the truncate");
    assert_eq!(staged(&app), 0);
    // Staged again, then undone with ⌘Z.
    dialog(&mut app, "documents", "Truncate…");
    app.get_by_role_and_label(Role::Button, "Stage truncate").click();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    app.run_ok();
    assert_eq!(staged(&app), 0);
    assert_eq!(tables(&db).len(), 4);
}

#[test]
fn a_delete_drops_the_key_pointing_at_it_first() {
    let (_fx, db, mut app) = shop(Environment::Local);
    dialog(&mut app, "plans", "Delete…");
    assert!(shows(&app, "customers has a key pointing at it, and with foreign keys on, SQLite won't drop"));
    assert!(!button_enabled(&app, "Stage delete"));
    app.get_by_label("Drop customers' key to it first").click();
    app.run_ok();
    assert!(shows(&app, "-- customers is rebuilt without its key to plans"));
    app.get_by_role_and_label(Role::Button, "Stage delete").click();
    app.run_ok();
    // The key's drop is customers' own schema change; the delete is plans'.
    assert_eq!(staged(&app), 2);

    commit(&mut app);
    assert!(!tables(&db).contains(&"plans".to_owned()));
    assert_eq!(count(&db, "customers"), "2", "customers and its rows stay");
    assert!(sqlite_column(&db, "SELECT \"table\" FROM pragma_foreign_key_list('customers')").is_empty());
}

#[test]
fn a_delete_can_take_the_views_reading_it_too() {
    let (_fx, db, mut app) = shop(Environment::Local);
    dialog(&mut app, "customers", "Delete…");
    assert!(shows(&app, "The view scale_customers uses customers. SQLite leaves it"));
    assert!(button_enabled(&app, "Stage delete"), "a view left broken doesn't stop SQLite");
    app.get_by_label("Delete the view scale_customers too").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Stage delete").click();
    app.run_ok();
    let view = app.get_by_role_and_label(Role::ListBoxOption, "scale_customers");
    assert_eq!(view.accesskit_node().description().as_deref(), Some("staged: delete"));

    commit(&mut app);
    assert_eq!(tables(&db), ["documents", "plans"]);
}

#[test]
fn on_prod_a_delete_asks_for_the_tables_name_and_commit_says_what_goes() {
    let (_fx, db, mut app) = shop(Environment::Prod);
    dialog(&mut app, "documents", "Delete…");
    assert!(!button_enabled(&app, "Stage delete"));
    type_into(&mut app, "Type documents to confirm", "documen");
    assert!(!button_enabled(&app, "Stage delete"));
    app.get_by_label("Type documents to confirm").type_text("ts");
    app.run_ok();
    assert!(button_enabled(&app, "Stage delete"));
    app.get_by_role_and_label(Role::Button, "Stage delete").click();
    app.run_ok();

    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.run_ok();
    assert!(shows(&app, "will be written in one transaction, deleting documents."));
    app.get_all_by_label("Commit").last().unwrap().click();
    wait_for(&mut app, "Committed");
    assert!(!tables(&db).contains(&"documents".to_owned()));
}

/// A dialog fits what it says, even after a fuller one: it keeps the size
/// it last had, and its buttons once filled the rest of it.
#[test]
fn a_dialog_fits_what_it_says_after_a_fuller_one() {
    let (_fx, _db, mut app) = shop(Environment::Local);
    // documents' structure is read the first time, so the next time its dialog
    // has all it says at once, at the size the fuller one for plans left.
    for table in ["documents", "plans"] {
        dialog(&mut app, table, "Delete…");
        app.key_press(Key::Escape);
        app.run_ok();
    }
    dialog(&mut app, "documents", "Delete…");
    let last = app.query_by_label_contains("Part of the commit's transaction").unwrap().rect();
    let cancel = app.get_by_role_and_label(Role::Button, "Cancel").rect();
    assert!(cancel.top() - last.bottom() < 24.0, "empty space above the buttons: {last:?} {cancel:?}");
}

/// The three dialogs for plans, and the list with each staged, at 2x.
#[test]
fn render_table_actions() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let name = if theme == Theme::Light { "light" } else { "dark" };
        let (_fx, _db, mut app) = shop_scaled(Environment::Prod, theme, 2.0);
        dialog(&mut app, "plans", "Delete…");
        app.get_by_label("Drop customers' key to it first").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("table-delete-{name}.png"))).unwrap();
        app.key_press(Key::Escape);
        app.run_ok();
        dialog(&mut app, "plans", "Truncate…");
        app.render().unwrap().save(out.join(format!("table-truncate-{name}.png"))).unwrap();
        app.key_press(Key::Escape);
        app.run_ok();
        dialog(&mut app, "documents", "Rename…");
        app.key_press_modifiers(Modifiers::COMMAND, Key::A);
        app.get_by_label("New name").type_text("papers");
        app.run_ok();
        app.render().unwrap().save(out.join(format!("table-rename-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Stage rename").click();
        app.run_ok();
        dialog(&mut app, "customers", "Delete…");
        app.get_by_label("Delete the view scale_customers too").click();
        type_into(&mut app, "Type customers to confirm", "customers");
        app.get_by_role_and_label(Role::Button, "Stage delete").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("table-staged-{name}.png"))).unwrap();
    }
}

/// Delete, Truncate and Rename show the connection's tag after their title on
/// Staging and Prod, as Commit's question does, and nothing on Local; Prod's
/// box for the table's name says only what to type (2026-12-11: "This is a
/// Prod connection. Type plans to confirm").
#[test]
fn table_dialogs_show_the_connection_s_tag() {
    for env in [Environment::Local, Environment::Staging, Environment::Prod] {
        let dialogs = [("documents", "Rename…"), ("plans", "Truncate…"), ("documents", "Delete…")];
        for (table, item) in dialogs {
            let (_fx, _db, mut app) = shop(env);
            dialog(&mut app, table, item);
            let tag = app.query_by_role_and_label(Role::Label, env.label());
            assert_eq!(tag.is_some(), env.is_guarded(), "{env:?} {item}");
            assert!(!shows(&app, "connection"), "{env:?} {item}: said in words");
            if env == Environment::Prod && item != "Rename…" {
                assert!(app.query_by_label(&format!("Type {table} to confirm")).is_some(), "{item}");
            }
        }
    }
}
