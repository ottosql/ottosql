//! A new table (2026-12-12, design/new-table, A): Table → New Table… opens a tab
//! on its Structure, starting with an id; it's staged as any structure change
//! is, the DDL panel shows its CREATE TABLE, and Commit creates it, the tab
//! becoming the table's, on its Data. Over the SQLite shop.

mod common;

use std::path::PathBuf;

use common::*;
use egui::accesskit::Toggled;
use egui::{Event, Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::menu::Command;
use ottosql::model::Environment;

fn shop() -> (Fixture, PathBuf, WorkspaceApp) {
    shop_in(Theme::Light, 1.0)
}

fn shop_in(theme: Theme, scale: f32) -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    let mut app = workspace_sized(&db, theme, Environment::Local, scale, egui::vec2(1280.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    (fx, db, app)
}

/// Table → New Table…, as the menu bar passes it on.
fn new_table(app: &mut WorkspaceApp) {
    let ctx = app.ctx.clone();
    app.state_mut().workspace.as_mut().unwrap().menu_command(Command::NewTable, &ctx);
    app.run_ok();
}

fn ddl(app: &WorkspaceApp) -> String {
    app.get_by_role_and_label(Role::Code, "DDL").accesskit_node().value().unwrap_or_default()
}

fn name_box(app: &WorkspaceApp) -> egui_kittest::Node<'_> {
    app.get_by_role_and_label(Role::TextInput, "Name")
}

/// Types into whatever has the focus.
fn type_in(app: &mut WorkspaceApp, text: &str) {
    app.event(Event::Text(text.into()));
    app.run_ok();
}

fn columns(db: &std::path::Path, table: &str) -> Vec<String> {
    sqlite_column(db, &format!("SELECT name FROM pragma_table_info('{table}') ORDER BY cid"))
        .into_iter()
        .flatten()
        .collect()
}

#[test]
fn a_new_table_opens_on_its_structure_with_an_id_and_waits_for_a_name() {
    let (_fx, _db, mut app) = shop();
    new_table(&mut app);
    assert!(app.query_by_role_and_label(Role::Tab, "New table").is_some(), "its tab");
    assert!(name_box(&app).accesskit_node().is_focused(), "the name box is ready to type in");
    let ddl = ddl(&app);
    assert!(ddl.starts_with("CREATE TABLE … ("), "{ddl}");
    assert!(ddl.contains("id INTEGER PRIMARY KEY"), "SQLite's id is its rowid: {ddl}");
    assert!(app.query_by_label_contains("1 new table").is_some());
    assert!(app.query_by_label_contains("needs a name").is_some());
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "new table").is_some(), "listed, as NEW");
    assert!(app.get_by_role_and_label(Role::Button, "Commit").accesskit_node().is_disabled());
}

#[test]
fn committing_a_new_table_creates_it_and_its_tab_becomes_the_table_s() {
    let (_fx, db, mut app) = shop();
    new_table(&mut app);
    type_in(&mut app, "exam_attempt");
    assert!(app.query_by_role_and_label(Role::Tab, "exam_attempt").is_some(), "the tab follows the name");
    assert!(ddl(&app).starts_with("CREATE TABLE exam_attempt ("));
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Committed");
    assert_eq!(columns(&db, "exam_attempt"), ["id"]);
    // Its tab is the table's now, on its Data, and the list has it as a table.
    wait_until(&mut app, "the table in the list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "exam_attempt")
            .is_some_and(|n| n.accesskit_node().description().is_none())
    });
    assert!(app.query_by_role_and_label(Role::Tab, "exam_attempt").is_some());
    let data = app.get_by_role_and_label(Role::RadioButton, "Data").accesskit_node().toggled();
    assert_eq!(data, Some(Toggled::True), "on its Data");
}

/// Types into the cell editor that has focus, replacing what's there.
fn type_over(app: &mut WorkspaceApp, text: &str, then: Key) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text(text.into()));
    app.key_press(then);
    app.run_ok();
}

/// Adds a column, named and typed.
fn add_column(app: &mut WorkspaceApp, name: &str, type_name: &str) {
    app.get_by_role_and_label(Role::Button, "Add a column").click();
    app.run_ok();
    assert!(app.query_by_label("Name of the new column").is_some(), "its name opens for typing");
    type_over(app, name, Key::Tab);
    type_over(app, type_name, Key::Enter);
}

/// Picks an option in the list a combo box opened.
fn pick(app: &mut WorkspaceApp, option: &str) {
    let node = app
        .query_all_by_label(option)
        .find(|n| n.accesskit_node().role() == Role::Button)
        .unwrap_or_else(|| panic!("no option {option}"));
    node.click();
    app.run_ok();
}

fn staged(app: &WorkspaceApp) -> usize {
    app.state().workspace.as_ref().unwrap().staged_edits()
}

fn shows(app: &WorkspaceApp, text: &str) -> bool {
    app.query_by_label_contains(text).is_some()
}

fn commit_disabled(app: &WorkspaceApp) -> bool {
    app.get_by_role_and_label(Role::Button, "Commit").accesskit_node().is_disabled()
}

fn press(app: &mut WorkspaceApp, modifiers: Modifiers, key: Key) {
    app.key_press_modifiers(modifiers, key);
    app.run_ok();
}

#[test]
fn a_new_table_s_columns_index_and_key_are_created_in_one_commit() {
    let (_fx, db, mut app) = shop();
    new_table(&mut app);
    type_in(&mut app, "subscriptions");
    add_column(&mut app, "plan_id", "INTEGER");
    add_column(&mut app, "started", "TEXT");
    app.get_by_role_and_label(Role::CheckBox, "started allows NULL").click();
    app.run_ok();

    app.get_by_role_and_label(Role::Button, "Add a foreign key").click();
    app.run_ok();
    app.get_by_label("Column 1").click();
    app.run_ok();
    pick(&mut app, "plan_id");
    app.get_by_label("Table it points at").click();
    app.run_ok();
    pick(&mut app, "plans");
    // The box is there from the start, greyed out while plans' columns are read: wait for it to open.
    wait_until(&mut app, "plans' structure", |a| {
        a.query_by_label("What plan_id points at").is_some_and(|n| !n.accesskit_node().is_disabled())
    });
    app.get_by_label("What plan_id points at").click();
    app.run_ok();
    pick(&mut app, "id");
    app.get_by_role_and_label(Role::Button, "Add key").click();
    app.run_ok();
    // The column says what it points at, as a table's own do, as well as the key's row.
    assert_eq!(app.query_all_by_role_and_label(Role::Link, "→ plans.id").count(), 2);

    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    app.get_by_role_and_label(Role::ComboBox, "Column 1").click();
    app.run_ok();
    pick(&mut app, "started");
    app.get_by_role_and_label(Role::Button, "Add index").click();
    app.run_ok();

    let ddl = ddl(&app);
    assert!(ddl.contains("    started TEXT NOT NULL,\n"), "{ddl}");
    assert!(
        ddl.contains("CONSTRAINT subscriptions_plan_id_fkey FOREIGN KEY (plan_id) REFERENCES plans (id)"),
        "{ddl}"
    );
    assert!(ddl.contains("CREATE INDEX subscriptions_started_idx ON subscriptions (started);"), "{ddl}");
    assert_eq!(staged(&app), 1, "one new table");
    press(&mut app, Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Committed");
    assert_eq!(columns(&db, "subscriptions"), ["id", "plan_id", "started"]);
    let sql = sqlite_column(&db, "SELECT sql FROM sqlite_schema WHERE name = 'subscriptions'");
    assert!(sql[0].as_deref().unwrap().contains("REFERENCES plans (id)"), "{sql:?}");
    let index = sqlite_column(&db, "SELECT name FROM pragma_index_list('subscriptions')");
    assert_eq!(index, [Some("subscriptions_started_idx".to_owned())]);
}

#[test]
fn pk_puts_a_column_in_the_primary_key_and_takes_it_out() {
    let (_fx, _db, mut app) = shop();
    new_table(&mut app);
    type_in(&mut app, "pairs");
    add_column(&mut app, "code", "TEXT");
    app.get_by_role_and_label(Role::CheckBox, "code in the primary key").click();
    app.run_ok();
    let ddl_now = ddl(&app);
    assert!(ddl_now.contains("\n    PRIMARY KEY (id, code)\n"), "{ddl_now}");
    // Its id isn't SQLite's rowid now, and is said not to be numbered.
    assert!(ddl_now.contains("    id INTEGER NOT NULL,\n"), "{ddl_now}");
    press(&mut app, Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    assert!(shows(&app, "so id won't be numbered"));
    assert!(!commit_disabled(&app), "a note, not a block");

    app.get_by_role_and_label(Role::CheckBox, "id in the primary key").click();
    app.run_ok();
    let ddl_now = ddl(&app);
    assert!(ddl_now.contains("    code TEXT NOT NULL PRIMARY KEY\n"), "{ddl_now}");
    let key = app.get_by_role_and_label(Role::CheckBox, "id in the primary key").accesskit_node();
    assert_eq!(key.toggled(), Some(Toggled::False));
}

#[test]
fn closing_a_new_table_s_tab_throws_it_away_asking_once_there_s_work_in_it() {
    let (_fx, _db, mut app) = shop();
    new_table(&mut app);
    // As it started: it goes without a question.
    press(&mut app, Modifiers::COMMAND, Key::W);
    assert!(app.query_by_role_and_label(Role::Tab, "New table").is_none());
    assert_eq!(staged(&app), 0);
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "new table").is_none(), "nor listed");

    new_table(&mut app);
    type_in(&mut app, "drafts");
    press(&mut app, Modifiers::COMMAND, Key::W);
    assert!(shows(&app, "Throw away drafts?"));
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Tab, "drafts").is_some(), "kept");
    press(&mut app, Modifiers::COMMAND, Key::W);
    app.get_by_role_and_label(Role::Button, "Throw Away").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Tab, "drafts").is_none());
    assert_eq!(staged(&app), 0);
}

#[test]
fn discarding_takes_a_new_table_and_its_tab_away() {
    let (_fx, _db, mut app) = shop();
    new_table(&mut app);
    type_in(&mut app, "drafts");
    app.get_by_role_and_label(Role::Button, "Discard").click();
    app.run_ok();
    app.get_all_by_label("Discard").last().unwrap().click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Tab, "drafts").is_none());
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "drafts").is_none());
}

#[test]
fn a_name_typed_is_one_undo_and_undoing_the_new_table_closes_its_tab() {
    let (_fx, _db, mut app) = shop();
    new_table(&mut app);
    type_in(&mut app, "exam");
    type_in(&mut app, "_attempt");
    press(&mut app, Modifiers::NONE, Key::Escape);
    assert!(!name_box(&app).accesskit_node().is_focused());
    press(&mut app, Modifiers::COMMAND, Key::Z);
    assert!(app.query_by_role_and_label(Role::Tab, "New table").is_some(), "the whole name, at once");
    assert_eq!(name_box(&app).accesskit_node().value().as_deref(), Some(""));
    press(&mut app, Modifiers::COMMAND, Key::Z);
    assert!(app.query_by_role_and_label(Role::Tab, "New table").is_none(), "no new table, no tab");
    assert_eq!(staged(&app), 0);
    // And back.
    press(&mut app, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Tab, "New table").is_some());
    press(&mut app, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    assert!(app.query_by_role_and_label(Role::Tab, "exam_attempt").is_some());
}

#[test]
fn a_name_another_table_has_can_t_commit() {
    let (_fx, _db, mut app) = shop();
    new_table(&mut app);
    type_in(&mut app, "PLANS");
    assert!(commit_disabled(&app), "SQLite's names aren't told apart by case");
    press(&mut app, Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    assert!(shows(&app, "There's a table named PLANS already"));
    type_in(&mut app, "_2");
    assert!(!commit_disabled(&app));
}

#[test]
fn the_menu_follows_a_new_table_s_tab_and_its_tab_isn_t_kept() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    let state = |app: &WorkspaceApp| app.state().workspace.as_ref().unwrap().menu_state(&app.ctx);
    assert!(state(&app).is_lit(NewTable), "with nothing open");
    new_table(&mut app);
    press(&mut app, Modifiers::NONE, Key::Escape);
    let s = state(&app);
    assert!(s.is_lit(AddColumn) && s.is_lit(AddIndex) && s.is_lit(AddForeignKey) && s.is_lit(AddCheck));
    assert!(!s.is_lit(Flip) && !s.is_lit(RenameTable) && !s.is_lit(DeleteTable) && !s.is_lit(Export));
    let ctx = app.ctx.clone();
    app.state_mut().workspace.as_mut().unwrap().menu_command(AddColumn, &ctx);
    app.run_ok();
    app.run_ok();
    assert!(app.query_by_label("Name of the new column").is_some(), "Table → Add to Structure → Column");
    // It's staged, and what's staged isn't kept between launches: nor is its tab.
    let (tabs, _) = app.state().workspace.as_ref().unwrap().tabs_to_keep();
    assert!(tabs.is_empty(), "{tabs:?}");
    // A table opened after it is still the one in front when they're kept.
    double_click(&mut app, Role::ListBoxOption, "plans");
    app.run_ok();
    let (tabs, active) = app.state().workspace.as_ref().unwrap().tabs_to_keep();
    assert_eq!((tabs.len(), active), (1, Some(0)));
}

#[test]
fn render_a_new_table() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let (_fx, _db, mut app) = shop_in(theme, 2.0);
        new_table(&mut app);
        app.render().unwrap().save(out.join(format!("new-table-opened-{name}.png"))).unwrap();
        type_in(&mut app, "exam_attempt");
        app.key_press(Key::Tab);
        app.run_ok();
        app.render().unwrap().save(out.join(format!("new-table-named-{name}.png"))).unwrap();
    }
}
