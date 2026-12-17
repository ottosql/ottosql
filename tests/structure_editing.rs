//! Changing a table's structure in its structure view (WS-9 step 2), over the
//! SQLite shop: staged like cell edits, shown as the statements they'll run,
//! checked against the rows, and committed.

mod common;

use std::path::PathBuf;

use common::*;
use egui::{Event, Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::model::Environment;

fn shop() -> (Fixture, PathBuf, WorkspaceApp) {
    shop_sized(egui::vec2(1280.0, 800.0))
}

fn shop_sized(size: egui::Vec2) -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, size);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    (fx, db, app)
}

/// Opens a table on its structure, with its rows read too.
fn structure_of(app: &mut WorkspaceApp, table: &str) {
    double_click(app, Role::ListBoxOption, table);
    app.run_ok();
    if app.query_by_role_and_label(Role::Code, "DDL").is_none() {
        app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    }
    wait_until(app, "the DDL and the rows", |a| {
        a.query_by_role_and_label(Role::Code, "DDL").is_some()
            && a.query_by_role_and_label(Role::Button, "Add a column").is_some()
    });
}

/// Types into the cell editor that has focus, replacing what's there.
fn type_over(app: &mut WorkspaceApp, text: &str, then: Key) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text(text.into()));
    app.key_press(then);
    app.run_ok();
}

/// Opens a column's name for typing: Enter on its row.
fn edit_name(app: &mut WorkspaceApp, column: &str) {
    app.get_by_role_and_label(Role::Row, column).focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(app.query_by_label(&format!("Name of {column}")).is_some(), "the name editor opened");
}

fn preview(app: &mut WorkspaceApp) {
    if app.query_by_label("Hide SQL").is_none() {
        app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
        app.run_ok();
    }
}

fn shows(app: &WorkspaceApp, text: &str) -> bool {
    app.query_by_label_contains(text).is_some()
}

fn commit(app: &mut WorkspaceApp) {
    // Commit waits for its checks on the rows, and says so rather than queueing.
    wait_until(app, "the rows' checks", |a| a.query_by_label_contains("checking the rows").is_none());
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(app, "Committed");
}

fn columns(db: &std::path::Path, table: &str) -> Vec<String> {
    sqlite_column(db, &format!("SELECT name FROM pragma_table_info('{table}') ORDER BY cid"))
        .into_iter()
        .flatten()
        .collect()
}

fn staged(app: &WorkspaceApp) -> usize {
    app.state().workspace.as_ref().unwrap().staged_edits()
}

#[test]
fn staging_a_change_leaves_the_ddl_panel_as_narrow_as_it_was() {
    // A window where the panel starts at 260 pt, well under the 380 its header
    // needed when Now | After commit joined Copy and Open in SQL tab.
    let (_fx, _db, mut app) = shop_sized(egui::vec2(800.0, 760.0));
    structure_of(&mut app, "customers");
    let left = |a: &WorkspaceApp| a.get_by_role_and_label(Role::Code, "DDL").rect().left();
    let before = left(&app);
    edit_name(&mut app, "notes");
    type_over(&mut app, "internal_notes", Key::Enter);
    assert!(app.query_by_role_and_label(Role::RadioButton, "After commit").is_some());
    assert_eq!(left(&app), before);
}

#[test]
fn now_and_after_commit_go_once_the_ddl_panel_has_no_room_for_them() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    edit_name(&mut app, "notes");
    type_over(&mut app, "internal_notes", Key::Enter);
    let edge = |a: &WorkspaceApp| a.get_by_role_and_label(Role::Code, "DDL").rect().left();
    let now = |a: &WorkspaceApp| a.query_by_role_and_label(Role::RadioButton, "Now").map(|n| n.rect());
    assert!(now(&app).is_some());

    // Narrowing a bit at a time, it's in the panel or it's gone, and it does go.
    let mut shown = 0;
    let mut at = edge(&app);
    loop {
        drag_sideways(&mut app, egui::pos2(at, 400.0), 40.0);
        if edge(&app) == at {
            break;
        }
        at = edge(&app);
        if let Some(now) = now(&app) {
            shown += 1;
            assert!(now.left() >= at, "{now:?} runs out past the panel's edge at {at}");
        }
    }
    assert!(shown > 0);
    assert!(now(&app).is_none());
    assert!(app.query_by_role_and_label(Role::RadioButton, "After commit").is_none());
    let tab_edge = app.get_by_role_and_label(Role::Button, "Hide DDL").rect().right() + 12.0;
    assert!((tab_edge - at - 94.0).abs() < 2.0, "{at} against {tab_edge}");

    // What it was set to stays, and it's back with the room.
    drag_sideways(&mut app, egui::pos2(at, 400.0), -300.0);
    assert!(now(&app).is_some());
    assert!(app.query_by_role_and_label(Role::RadioButton, "After commit").is_some());
}

#[test]
fn commit_and_discard_wait_while_a_cell_is_being_typed_in() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    edit_name(&mut app, "notes");
    type_over(&mut app, "internal_notes", Key::Enter);
    // Half-way through typing a second name, ⌘S and Discard's keys go to the
    // editor: ⌘S does nothing there, and ⇧⌘⌫ deletes back to the line's start.
    edit_name(&mut app, "email");
    app.event(Event::Text("_address".into()));
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Backspace);
    app.run_ok();
    assert!(app.query_by_label("Name of email").is_some(), "still typing");
    assert!(app.query_by_label_contains("Discard 1 change").is_none());
    assert_eq!(staged(&app), 1);
    assert!(columns(&db, "customers").contains(&"notes".to_owned()));
    // Once the name's in, ⌘S commits both.
    type_over(&mut app, "email_address", Key::Enter);
    commit(&mut app);
    assert!(columns(&db, "customers").contains(&"email_address".to_owned()));
}

#[test]
fn a_rename_is_staged_shown_and_committed() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    edit_name(&mut app, "notes");
    type_over(&mut app, "internal_notes", Key::Enter);
    assert_eq!(staged(&app), 1);
    assert!(app.query_by_role_and_label(Role::Button, "Undo the rename of notes").is_some());
    preview(&mut app);
    assert!(shows(&app, "ALTER TABLE \"customers\" RENAME COLUMN \"notes\" TO \"internal_notes\";"));
    // The DDL as it will read after Commit.
    app.get_by_role_and_label(Role::RadioButton, "After commit").click();
    app.run_ok();
    let ddl = app.get_by_role_and_label(Role::Code, "DDL").accesskit_node().value().unwrap();
    assert!(ddl.contains("internal_notes TEXT -- internal; never shown to the customer"), "{ddl}");
    commit(&mut app);
    assert!(columns(&db, "customers").contains(&"internal_notes".to_owned()));
    // The view reads the table afresh.
    wait_until(&mut app, "the renamed column", |a| {
        a.query_by_role_and_label(Role::Row, "internal_notes").is_some()
    });
}

/// Typing in a cell moves no column and no row: its box runs over the cells after
/// it as it needs, and stays inside its row's lines (2026-12-10: the column
/// widened to 170 points, moving every one after it; the box, 30 points tall, ran
/// over the row's bottom line; and the next row moved while it was open).
#[test]
fn a_cell_s_box_moves_no_column_and_stays_in_its_row() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    let header = |app: &WorkspaceApp, text: &str| {
        painted(app).into_iter().find(|(t, ..)| t == text).unwrap_or_else(|| panic!("no {text}")).2
    };
    let (null, key) = (header(&app, "Null"), header(&app, "Key"));
    let next = |app: &WorkspaceApp| app.get_by_role_and_label(Role::Row, "tags").rect();
    let below = next(&app);
    edit_name(&mut app, "mrr");
    assert_eq!(next(&app), below, "the next row stays put");
    app.key_press(Key::Tab);
    app.run_ok();
    let editor = app.get_by_label("Type of mrr").rect();
    assert_eq!((header(&app, "Null"), header(&app, "Key")), (null, key), "the columns after it stay put");
    assert_eq!(next(&app), below, "the next row stays put");
    assert!(editor.right() > null.left(), "the box runs on over Null: {editor:?}");
    let row = app.get_by_role_and_label(Role::Row, "mrr").rect();
    assert!(
        editor.top() >= row.top() + 1.0 && editor.bottom() <= row.bottom() - 1.0,
        "{editor:?} in {row:?}"
    );

    // A long type takes the box further, still moving nothing.
    type_over(&mut app, "NUMERIC(20, 4) GENERATED ALWAYS AS (price * qty) STORED", Key::End);
    let longer = app.get_by_label("Type of mrr").rect();
    assert!(longer.right() > editor.right() && longer.height() == editor.height(), "{longer:?}");
    assert_eq!(header(&app, "Key"), key);
}

#[test]
fn a_new_type_rebuilds_the_sqlite_table_keeping_its_rows() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    edit_name(&mut app, "mrr");
    app.key_press(Key::Tab);
    app.run_ok();
    assert!(app.query_by_label("Type of mrr").is_some(), "Tab moves to the type");
    type_over(&mut app, "REAL", Key::Enter);
    preview(&mut app);
    assert!(shows(&app, "rebuilds the table with every change in it"));
    assert!(app.query_by_role_and_label(Role::Label, "REBUILD").is_some());
    commit(&mut app);
    let types = sqlite_column(&db, "SELECT type FROM pragma_table_info('customers') WHERE name = 'mrr'");
    assert_eq!(types, [Some("REAL".to_owned())]);
    let rows = sqlite_column(&db, "SELECT CAST(count(*) AS TEXT) FROM customers");
    assert_eq!(rows, [Some("2".to_owned())]);
    let trigger = sqlite_column(&db, "SELECT name FROM sqlite_schema WHERE type = 'trigger'");
    assert_eq!(trigger, [Some("customers_name_trim".to_owned())]);
}

#[test]
fn not_null_waits_until_the_nulls_are_filled() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "plans");
    // The scale plan has no seat limit: its seats are NULL.
    app.get_by_role_and_label(Role::CheckBox, "seats allows NULL").click();
    app.run_ok();
    wait_until(&mut app, "the check of the rows", |a| {
        a.query_by_label_contains("can't commit yet").is_some()
    });
    assert!(app.get_by_role_and_label(Role::Button, "Commit").accesskit_node().is_disabled());
    let under = app.get_by_role_and_label(Role::Button, "Undo the NULL change of seats").accesskit_node();
    assert_eq!(under.description().as_deref(), Some("was NULL · ✕ 1 NULL"));
    preview(&mut app);
    assert!(shows(&app, "1 row of plans has NULL in seats: fill it in first, then make it NOT NULL."));
    // SQLite makes it by rebuilding the table, one statement for every change,
    // so it's taken back from the list.
    app.get_by_role_and_label(Role::Button, "Undo the NULL change of seats").click();
    app.run_ok();
    assert_eq!(staged(&app), 0);
}

#[test]
fn a_new_column_and_a_unique_index_are_added() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Button, "Add a column").click();
    app.run_ok();
    assert!(app.query_by_label("Name of the new column").is_some(), "its name opens for typing");
    type_over(&mut app, "vip", Key::Tab);
    assert!(app.query_by_label("Type of vip").is_some());
    type_over(&mut app, "BOOLEAN", Key::Tab);
    type_over(&mut app, "0", Key::Enter);
    app.get_by_role_and_label(Role::CheckBox, "vip allows NULL").click();
    app.run_ok();

    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    pick_column(&mut app, 1, "country");
    app.get_by_label("Unique").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Add index").click();
    app.run_ok();
    wait_until(&mut app, "the check for repeats", |a| {
        a.query_by_label_contains("checking the rows").is_none()
    });
    let index = app.get_by_role_and_label(Role::Button, "Undo index customers_country_key").accesskit_node();
    assert_eq!(index.description().as_deref(), Some("✓ no repeats"));
    preview(&mut app);
    assert!(shows(&app, "ALTER TABLE \"customers\" ADD COLUMN \"vip\" BOOLEAN DEFAULT 0 NOT NULL;"));
    assert!(shows(&app, "CREATE UNIQUE INDEX \"customers_country_key\" ON \"customers\" (\"country\");"));
    commit(&mut app);
    assert!(columns(&db, "customers").contains(&"vip".to_owned()));
    let unique = sqlite_column(
        &db,
        "SELECT CAST(\"unique\" AS TEXT) FROM pragma_index_list('customers') WHERE name = 'customers_country_key'",
    );
    assert_eq!(unique, [Some("1".to_owned())]);
}

#[test]
fn dropping_is_undone_with_cmd_z_and_a_trigger_s_column_waits() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Button, "Drop customers_plan_idx").click();
    app.run_ok();
    assert_eq!(staged(&app), 1);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    app.run_ok();
    assert_eq!(staged(&app), 0, "⌘Z takes it back");
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    app.run_ok();
    assert_eq!(staged(&app), 1, "⇧⌘Z puts it back");

    // The trigger trims names, so SQLite won't drop name while it's there.
    app.get_by_role_and_label(Role::Button, "Drop name").click();
    app.run_ok();
    assert!(shows(&app, "can't commit yet"));
    preview(&mut app);
    assert!(shows(&app, "Can't drop name yet: trigger customers_name_trim uses it"));
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    app.run_ok();
    // The triggers are further down: fold the columns, which says what's staged in them.
    app.get_by_role_and_label(Role::Button, "Columns").click();
    app.run_ok();
    let heading = app.get_by_role_and_label(Role::Button, "Columns").accesskit_node();
    assert_eq!(heading.description().as_deref(), Some("1 staged"));
    app.get_by_role_and_label(Role::Button, "Drop customers_name_trim").click();
    app.run_ok();
    assert!(!shows(&app, "can't commit yet"));
    commit(&mut app);
    assert!(!columns(&db, "customers").contains(&"name".to_owned()));
    let left = sqlite_column(
        &db,
        "SELECT name FROM sqlite_schema WHERE type IN ('index', 'trigger') AND sql IS NOT NULL ORDER BY name",
    );
    assert_eq!(left, [Some("customers_signed_up_idx".to_owned())]);
}

/// The button at a row's end sits on whole pixels with its mark in the middle, clear
/// of the scroll bar; a pale red box and a red ×, solid red pointed at; once dropped,
/// a pale green box and a ↺ turning anticlockwise (2026-12-10: the × sat half a pixel
/// off, the scroll bar lay over the box, the box was white with a grey ×, and the
/// arrow was redo's).
#[test]
fn a_row_s_drop_and_keep_buttons() {
    type Fills = Vec<(egui::Color32, egui::Rect)>;
    type Lines = Vec<(egui::Color32, [egui::Pos2; 2])>;
    fn drawn(app: &WorkspaceApp) -> (Fills, Lines, Vec<Vec<egui::Pos2>>) {
        fn walk(shape: &egui::Shape, out: &mut (Fills, Lines, Vec<Vec<egui::Pos2>>)) {
            match shape {
                egui::Shape::Rect(r) => out.0.push((r.fill, r.rect)),
                egui::Shape::LineSegment { points, stroke } => out.1.push((stroke.color, *points)),
                egui::Shape::Path(path) => out.2.push(path.points.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Default::default();
        app.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut out));
        out
    }
    let near = |a: egui::Pos2, b: egui::Pos2| (a - b).length() < 0.01;
    let filled = |fills: &Fills, color, rect: egui::Rect| {
        fills.iter().any(|(c, r)| *c == color && near(r.min, rect.min) && near(r.max, rect.max))
    };
    // Lines in `color` whose middle is `c`: the ×'s two.
    let crossing = |lines: &Lines, color, c| {
        lines.iter().filter(|(l, [a, b])| *l == color && near(*a + (*b - *a) / 2.0, c)).count()
    };

    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    let p = ottosql::theme::Palette::of(&app.ctx);
    app.get_by_role_and_label(Role::Row, "email").hover();
    app.run_ok();
    let button = app.get_by_role_and_label(Role::Button, "Drop email").rect();
    assert_eq!((button.min.x.fract(), button.min.y.fract()), (0.0, 0.0), "on whole pixels: {button:?}");
    let (boxed, c) = (button.expand(2.0), button.center());
    // The table is wider than its pane, so the button is at the pane's edge, short of
    // the scroll bar floating in the last 6 points before the DDL panel.
    let ddl = app.get_by_role_and_label(Role::Code, "DDL").rect();
    assert!(boxed.right() <= ddl.left() - 6.0, "the box ends at {boxed:?}, the DDL starts at {ddl:?}");
    let (fills, lines, _) = drawn(&app);
    assert!(filled(&fills, p.err_tint, boxed), "a pale red box");
    assert_eq!(crossing(&lines, p.err, c), 2, "a red × in its middle");

    app.get_by_role_and_label(Role::Button, "Drop email").hover();
    app.run_ok();
    let (fills, lines, _) = drawn(&app);
    assert!(filled(&fills, p.err, boxed), "solid red, pointed at");
    assert_eq!(crossing(&lines, p.surface, c), 2, "the × in the box's colour on it");

    app.get_by_role_and_label(Role::Button, "Drop email").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Row, "name").hover();
    app.run_ok();
    let (fills, _, paths) = drawn(&app);
    assert!(filled(&fills, p.ok_tint, boxed), "dropped: a pale green box to keep it");
    // The arrow's head is its first point: at the top left for ↺.
    let arrow = paths.iter().find(|points| points.len() == 11 && points.iter().all(|q| boxed.contains(*q)));
    let head = arrow.expect("the keep arrow")[0];
    assert!(head.x < c.x && head.y < c.y, "head at {head:?}, the middle at {c:?}");
    app.get_by_role_and_label(Role::Button, "Keep email").hover();
    app.run_ok();
    assert!(filled(&drawn(&app).0, p.ok, boxed), "solid green, pointed at");
}

#[test]
fn cell_edits_and_schema_changes_commit_together() {
    let (_fx, db, mut app) = shop();
    // An edit in the rows first.
    double_click(&mut app, Role::ListBoxOption, "plans");
    wait_until(&mut app, "the grid", |a| {
        a.query_by_role_and_label(Role::Grid, "plans").is_some() && a.state().stats().cache.rows > 0
    });
    app.get_by_role_and_label(Role::Grid, "plans").focus();
    app.key_press(Key::ArrowRight);
    app.key_press(Key::ArrowRight);
    app.key_press(Key::Enter);
    app.run_ok();
    type_over(&mut app, "59", Key::Enter);
    assert_eq!(staged(&app), 1);
    // Then a rename, in the structure.
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::D);
    wait_until(&mut app, "the structure", |a| {
        a.query_by_role_and_label(Role::Button, "Add a column").is_some()
    });
    edit_name(&mut app, "monthly_price");
    type_over(&mut app, "price", Key::Enter);
    assert_eq!(staged(&app), 2);
    assert!(shows(&app, "2 changes pending in 1 table"));
    commit(&mut app);
    let price = sqlite_column(&db, "SELECT CAST(price AS TEXT) FROM plans WHERE name = 'starter'");
    assert_eq!(price, [Some("59".to_owned())]);
}

#[test]
fn a_check_is_run_against_the_rows_and_a_key_that_points_at_nothing_waits() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    fold(&mut app, "Columns");
    // A check, written with a column a click away.
    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    insert_column(&mut app, "email");
    app.event(Event::Text(" LIKE '%@%'".into()));
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Add check").click();
    app.run_ok();
    wait_until(&mut app, "the check of the rows", |a| {
        a.query_by_label_contains("checking the rows").is_none()
    });
    let check = app.get_by_role_and_label(Role::Button, "Undo check customers_email_check").accesskit_node();
    assert_eq!(check.description().as_deref(), Some("✓ every row passes"));

    // A key from country to plans: its id first, whose type doesn't match.
    app.get_by_role_and_label(Role::Button, "Add a foreign key").click();
    app.run_ok();
    app.get_by_label("Column 1").click();
    app.run_ok();
    pick(&mut app, "country");
    app.get_by_label("Table it points at").click();
    app.run_ok();
    pick(&mut app, "plans");
    wait_until(&mut app, "plans' structure", |a| a.query_by_label("What country points at").is_some());
    // Picked before plans' columns were read: its key is matched once they are.
    wait_until(&mut app, "the types compared", |a| {
        a.query_by_label_contains("a foreign key's columns need matching types").is_some()
    });
    assert!(shows(
        &app,
        "country is TEXT and plans.id is INTEGER: a foreign key's columns need matching types."
    ));
    assert!(app.get_by_role_and_label(Role::Button, "Add key").accesskit_node().is_disabled());
    app.get_by_label("What country points at").click();
    app.run_ok();
    pick(&mut app, "name");
    assert!(!app.get_by_role_and_label(Role::Button, "Add key").accesskit_node().is_disabled());
    app.get_by_role_and_label(Role::Button, "Add key").click();
    app.run_ok();
    // US and GB aren't plans.
    wait_until(&mut app, "the check for rows pointing at nothing", |a| {
        a.query_by_label_contains("checking the rows").is_none()
    });
    let key = app.get_by_role_and_label(Role::Button, "Undo key customers_country_fkey").accesskit_node();
    assert_eq!(key.description().as_deref(), Some("✕ 2 point at nothing"));
    assert!(shows(&app, "can't commit yet"));
    app.get_by_role_and_label(Role::Button, "Remove customers_country_fkey").click();
    app.run_ok();
    assert!(!shows(&app, "can't commit yet"));
    commit(&mut app);
    let sql = sqlite_column(&db, "SELECT sql FROM sqlite_schema WHERE name = 'customers'");
    let sql = sql[0].as_deref().unwrap();
    assert!(sql.contains("CONSTRAINT customers_email_check CHECK (email LIKE '%@%')"), "{sql}");
    assert!(!sql.contains("customers_country_fkey"), "{sql}");
}

/// Folds a section, to bring the ones under it into the window.
fn fold(app: &mut WorkspaceApp, section: &str) {
    app.get_by_role_and_label(Role::Button, section).click();
    app.run_ok();
}

fn to_tabs(app: &mut WorkspaceApp) {
    app.get_by_role_and_label(Role::RadioButton, "Tabs").click();
    app.run_ok();
}

fn open_tab(app: &mut WorkspaceApp, name: &str) {
    app.get_by_role_and_label(Role::Tab, name).click();
    app.run_ok();
}

fn tab_says(app: &WorkspaceApp, name: &str) -> String {
    app.get_by_role_and_label(Role::Tab, name).accesskit_node().description().unwrap_or_default().to_owned()
}

/// A tab with changes staged says how many, on hover too, and that moves no tab.
#[test]
fn a_tab_with_changes_staged_says_so() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    to_tabs(&mut app);
    let names = ["Columns", "Indexes", "Foreign keys", "Checks", "Triggers", "Referenced by"];
    let rects = |app: &WorkspaceApp| names.map(|n| app.get_by_role_and_label(Role::Tab, n).rect());
    let start = rects(&app);
    assert_eq!(tab_says(&app, "Indexes"), "3");

    open_tab(&mut app, "Indexes");
    app.get_by_role_and_label(Role::Button, "Drop customers_signed_up_idx").click();
    app.run_ok();
    assert_eq!(tab_says(&app, "Indexes"), "3, 1 staged");
    assert_eq!(tab_says(&app, "Columns"), "9", "the others say nothing");
    assert_eq!(rects(&app), start);

    app.get_by_role_and_label(Role::Tab, "Indexes").hover();
    for _ in 0..40 {
        app.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(app.query_by_label("1 staged").is_some(), "its tooltip");
}

/// A cell being typed in finishes, as it does anywhere else, before its tab goes.
#[test]
fn leaving_a_tab_finishes_the_cell_being_typed_in() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    to_tabs(&mut app);
    edit_name(&mut app, "notes");
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("internal_notes".into()));
    app.run_ok();

    open_tab(&mut app, "Indexes");
    let node = app.get_by_role_and_label(Role::Tab, "Indexes");
    assert_eq!(node.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert!(app.query_by_role_and_label(Role::Row, "customers_plan_idx").is_some());
    assert_eq!(tab_says(&app, "Columns"), "9, 1 staged", "the rename went in");

    open_tab(&mut app, "Columns");
    assert!(app.query_by_label("Name of notes").is_none(), "and isn't still open");
    assert!(app.query_by_role_and_label(Role::Row, "internal_notes").is_some());
}

/// `+` works from its tab; a builder left open waits there, without taking
/// the keys from the tab that's on show.
#[test]
fn a_tab_adds_to_its_section_and_keeps_a_builder_open() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    to_tabs(&mut app);
    app.get_by_role_and_label(Role::Button, "Add a column").click();
    app.run_ok();
    type_over(&mut app, "churned_at", Key::Enter);
    assert_eq!(tab_says(&app, "Columns"), "10, 1 staged");

    open_tab(&mut app, "Checks");
    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    assert!(app.query_by_label("Insert a column").is_some(), "its builder opened");
    let editing = |app: &WorkspaceApp| app.state().workspace.as_ref().unwrap().structure_editing();
    assert!(editing(&app));
    open_tab(&mut app, "Columns");
    assert!(app.query_by_label("Insert a column").is_none());
    assert!(!editing(&app), "the keys are the tab's on show");
    open_tab(&mut app, "Checks");
    assert!(app.query_by_label("Insert a column").is_some(), "it waited");
    assert!(editing(&app));
}

/// Picks an option in the open drop-down list.
fn pick(app: &mut WorkspaceApp, option: &str) {
    // A long list scrolls: this one may be out of sight, as it would be for anyone.
    for click in [false, true] {
        let node = app
            .query_all_by_label(option)
            .find(|n| n.accesskit_node().role() == Role::Button)
            .unwrap_or_else(|| panic!("no option {option}"));
        if click {
            node.click();
        } else {
            node.scroll_to_me();
        }
        app.run_ok();
    }
}

/// Picks a column to go in a check's expression.
fn insert_column(app: &mut WorkspaceApp, column: &str) {
    app.get_by_role_and_label(Role::ComboBox, "Insert a column").click();
    app.run_ok();
    pick(app, column);
}

fn expression(app: &WorkspaceApp) -> String {
    app.get_by_label("Expression").accesskit_node().value().unwrap_or_default().to_string()
}

/// Picks a column of an index or key, by its place.
fn pick_column(app: &mut WorkspaceApp, place: usize, column: &str) {
    app.get_by_role_and_label(Role::ComboBox, &format!("Column {place}")).click();
    app.run_ok();
    pick(app, column);
}

#[test]
fn keys_and_checks_drop_and_the_rebuild_lists_what_it_makes() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    fold(&mut app, "Columns");
    app.get_by_role_and_label(Role::Button, "Drop the key on plan").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Drop the check").click();
    app.run_ok();
    assert_eq!(staged(&app), 2);
    preview(&mut app);
    assert!(app.query_by_role_and_label(Role::Label, "REBUILD").is_some());
    // The rebuild makes both: one is taken back from its list.
    // It's under the rebuild's long statement.
    app.get_by_role_and_label(Role::Button, "Take back drop check mrr >= 0").scroll_to_me();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Take back drop check mrr >= 0").click();
    app.run_ok();
    assert_eq!(staged(&app), 1);
    commit(&mut app);
    let sql = sqlite_column(&db, "SELECT sql FROM sqlite_schema WHERE name = 'customers'");
    let sql = sql[0].as_deref().unwrap();
    assert!(!sql.contains("REFERENCES"), "{sql}");
    assert!(sql.contains("CHECK (mrr >= 0)"), "{sql}");
    let rows = sqlite_column(&db, "SELECT CAST(count(*) AS TEXT) FROM customers");
    assert_eq!(rows, [Some("2".to_owned())]);
}

#[test]
fn a_column_moves_with_option_arrows() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    // SQLite's comments are its CREATE TABLE's "--": read only here.
    app.get_by_role_and_label(Role::Row, "email").focus();
    app.run_ok();
    assert!(app.query_by_label_contains("Add a comment").is_none());
    app.get_by_role_and_label(Role::Row, "notes").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::ALT, Key::ArrowUp);
    app.run_ok();
    app.key_press_modifiers(Modifiers::ALT, Key::ArrowUp);
    app.run_ok();
    assert_eq!(staged(&app), 1, "one move, however far");
    let undo = app.get_by_role_and_label(Role::Button, "Undo the move of notes").accesskit_node();
    assert_eq!(undo.description().as_deref(), Some("was 9th"));
    commit(&mut app);
    let order = columns(&db, "customers");
    assert_eq!(order[6..], ["notes", "mrr", "tags"]);
    let comment = sqlite_column(&db, "SELECT sql FROM sqlite_schema WHERE name = 'customers'");
    assert!(comment[0].as_deref().unwrap().contains("-- internal; never shown to the customer"));
}

#[test]
fn a_descending_index_and_a_type_picked_with_the_arrow_keys() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    pick_column(&mut app, 1, "country");
    app.get_by_role_and_label(Role::CheckBox, "country sorts descending").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Add index").click();
    app.run_ok();
    // The type's suggestions: ↓ to the first, Enter picks it.
    edit_name(&mut app, "mrr");
    app.key_press(Key::Tab);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("INT".into()));
    app.run_ok();
    app.key_press(Key::ArrowDown);
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    let undo = app.get_by_role_and_label(Role::Button, "Undo the type change of mrr").accesskit_node();
    assert_eq!(undo.description().as_deref(), Some("was NUMERIC"));
    preview(&mut app);
    assert!(shows(&app, "CREATE INDEX \"customers_country_idx\" ON \"customers\" (\"country\" DESC);"));
    assert!(shows(&app, "mrr INTEGER NOT NULL DEFAULT 0"));
}

/// The structure view at 2x with changes staged, light and dark.
/// Waits for the builder's Stage change to be ready: a key's target is read first.
fn stage_change(app: &mut WorkspaceApp) {
    wait_until(app, "Stage change to be ready", |a| {
        a.query_by_role_and_label(Role::Button, "Stage change")
            .is_some_and(|b| !b.accesskit_node().is_disabled())
    });
    app.get_by_role_and_label(Role::Button, "Stage change").click();
    app.run_ok();
}

/// Enter on an index opens it in its builder, filled in; a condition added
/// there is checked on the rows, staged as one change, and committed.
#[test]
fn an_index_opens_in_its_builder_and_takes_a_condition() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Row, "customers_plan_idx").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(shows(&app, "Change index"));
    assert_eq!(
        app.get_by_label("Index name").accesskit_node().value().as_deref(),
        Some("customers_plan_idx")
    );
    // SQLite has the one method: none is offered.
    assert!(app.query_by_label("Method").is_none());
    app.get_by_role_and_label(Role::Button, "Add a condition").click();
    app.run_ok();
    app.event(Event::Text("country IS NOT NULL".into()));
    app.run_ok();
    stage_change(&mut app);
    assert_eq!(staged(&app), 1, "a change is one");
    assert!(painted(&app).iter().any(|(t, ..)| t == "WHERE country IS NOT NULL"));
    wait_until(&mut app, "the rows' check", |a| {
        painted(a).iter().any(|(t, ..)| t.starts_with("✓ covers 2 of 2 rows"))
    });
    commit(&mut app);
    let sql = sqlite_column(&db, "SELECT sql FROM sqlite_schema WHERE name = 'customers_plan_idx'");
    assert_eq!(
        sql,
        [Some(
            "CREATE INDEX \"customers_plan_idx\" ON \"customers\" (\"plan\") WHERE country IS NOT NULL"
                .to_owned()
        )]
    );
}

/// A change staged is taken back with its undo, in one go.
#[test]
fn a_changed_index_is_undone_in_one_go() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Row, "customers_plan_idx").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    app.get_by_role_and_label(Role::CheckBox, "Unique").click();
    app.run_ok();
    stage_change(&mut app);
    assert_eq!(staged(&app), 1);
    // "undo" moves along its line as "checking the rows…" turns into what
    // they showed: a click is sent where it is.
    wait_until(&mut app, "the rows' check", |a| {
        painted(a).iter().any(|(t, ..)| t.starts_with("✓ no repeats"))
    });
    app.get_by_role_and_label(Role::Button, "Undo the change to customers_plan_idx").click();
    app.run_ok();
    assert_eq!(staged(&app), 0);
}

fn the_create_table(db: &std::path::Path, table: &str) -> String {
    sqlite_column(db, &format!("SELECT sql FROM sqlite_schema WHERE name = '{table}'"))
        .into_iter()
        .flatten()
        .next()
        .unwrap_or_default()
}

/// A unique key on SQLite (step 2 of design/unique-key-builder.html): it opens
/// with only its columns, SQLite naming its index itself; the table is rebuilt
/// with the key's columns changed, the rows checked first; and × drops it.
#[test]
fn a_sqlite_unique_key_changes_by_rebuilding_its_table() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Row, "sqlite_autoindex_customers_1").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(shows(&app, "Change unique key"));
    assert!(app.query_by_label("Key name").is_none() && app.query_by_label("Index name").is_none());
    assert!(app.query_by_role_and_label(Role::CheckBox, "Unique").is_none());
    assert!(app.query_by_role_and_label(Role::CheckBox, "email sorts descending").is_none());
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    app.get_by_role_and_label(Role::ComboBox, "Column 2").click();
    app.run_ok();
    app.query_all_by_label("name").find(|n| n.accesskit_node().role() == Role::Button).unwrap().click();
    app.run_ok();
    stage_change(&mut app);
    assert_eq!(staged(&app), 1);
    wait_until(&mut app, "the rows' check", |a| {
        painted(a).iter().any(|(t, ..)| t.starts_with("✓ no repeats"))
    });
    commit(&mut app);
    let create = the_create_table(&db, "customers");
    assert!(create.contains("email TEXT NOT NULL,"), "{create}");
    assert!(create.contains("UNIQUE (email, name)"), "{create}");

    wait_until(&mut app, "the key's row", |a| {
        a.query_by_role_and_label(Role::Button, "Drop sqlite_autoindex_customers_1").is_some()
    });
    app.get_by_role_and_label(Role::Button, "Drop sqlite_autoindex_customers_1").click();
    app.run_ok();
    assert!(!shows(&app, "Drop sqlite_autoindex_customers_1?"), "nothing points at it: no question");
    assert_eq!(staged(&app), 1);
    // The first commit's notice may still show: the file says when it's done.
    wait_until(&mut app, "the rows' checks", |a| a.query_by_label_contains("checking the rows").is_none());
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_until(&mut app, "the key dropped", |_| !the_create_table(&db, "customers").contains("UNIQUE"));
}

/// A SQLite unique key another table's key points at: dropping that key means
/// rebuilding that table too, so it's done there first, and this one waits.
#[test]
fn a_sqlite_unique_key_another_table_needs_waits_for_it() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("exams.sqlite3");
    std::fs::File::create(&db).unwrap();
    sqlite_run(
        &db,
        "CREATE TABLE exam_branch (id INTEGER PRIMARY KEY, code TEXT UNIQUE, branch TEXT);
         CREATE TABLE exam_result (id INTEGER PRIMARY KEY, code TEXT REFERENCES exam_branch(code));",
    );
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1280.0, 900.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "exam_result").is_some()
    });
    structure_of(&mut app, "exam_branch");
    let key = "sqlite_autoindex_exam_branch_1";
    app.get_by_role_and_label(Role::Row, key).focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    app.get_by_role_and_label(Role::ComboBox, "Column 2").click();
    app.run_ok();
    app.query_all_by_label("branch").find(|n| n.accesskit_node().role() == Role::Button).unwrap().click();
    app.run_ok();
    wait_for(&mut app, "exam_result's key on code points at code");
    assert!(shows(&app, "Drop that key in exam_result first."));
    assert!(app.query_by_role_and_label(Role::CheckBox, "Drop exam_result's key on code too").is_none());
    assert!(app.get_by_role_and_label(Role::Button, "Stage change").accesskit_node().is_disabled());
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();

    // × asks the same, and drops nothing until it's done there.
    app.get_by_role_and_label(Role::Button, &format!("Drop {key}")).click();
    app.run_ok();
    assert!(shows(&app, &format!("Drop {key}?")));
    assert!(shows(&app, "exam_result's key on code points at it. Drop that key in exam_result first."));
    assert!(app.get_by_role_and_label(Role::Button, "Stage drop").accesskit_node().is_disabled());
    assert_eq!(staged(&app), 0);
    app.get_by_role_and_label(Role::Button, "Open exam_result").click();
    app.run_ok();
    wait_until(&mut app, "exam_result open", |a| {
        a.query_by_role_and_label(Role::Tab, "exam_result").is_some()
    });
}

/// Tables to point keys at: `course_topic` has two keys already, and
/// `enrollment` has none, with columns named after what they'd point at.
fn courses() -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("courses.sqlite3");
    std::fs::File::create(&db).unwrap();
    sqlite_run(
        &db,
        "CREATE TABLE course (id INTEGER PRIMARY KEY, slug TEXT UNIQUE);
         CREATE TABLE topic (id INTEGER PRIMARY KEY, code TEXT UNIQUE);
         CREATE TABLE audit_log (note TEXT);
         CREATE TABLE pair (course_id INTEGER, topic_id INTEGER, PRIMARY KEY (course_id, topic_id));
         CREATE TABLE course_topic (
             id INTEGER PRIMARY KEY,
             course_id INTEGER REFERENCES course(id) ON DELETE CASCADE,
             topic_id INTEGER REFERENCES topic(id) ON DELETE CASCADE
         );
         CREATE TABLE enrollment (id INTEGER PRIMARY KEY, course_id INTEGER, topic_id INTEGER, note TEXT);",
    );
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1280.0, 900.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "enrollment").is_some()
    });
    (fx, db, app)
}

fn add_key(app: &mut WorkspaceApp) {
    app.get_by_role_and_label(Role::Button, "Add a foreign key").click();
    app.run_ok();
    assert!(app.query_by_label("Key name").is_some());
}

/// Picks the table a key points at, and waits for its columns to be read.
fn point_at(app: &mut WorkspaceApp, table: &str) {
    app.get_by_label("Table it points at").click();
    app.run_ok();
    pick(app, table);
    wait_until(app, "the table's columns", |a| !painted(a).iter().any(|(t, ..)| t == "reading…"));
}

fn keys_of(db: &std::path::Path, table: &str) -> Vec<Option<String>> {
    sqlite_column(
        db,
        &format!(
            "SELECT \"from\" || ' -> ' || \"table\" || '.' || \"to\" || ' ' || on_delete
             FROM pragma_foreign_key_list('{table}') ORDER BY id DESC, seq"
        ),
    )
}

#[test]
fn changing_a_key_opens_its_editor_under_that_key() {
    let (_fx, _db, mut app) = courses();
    structure_of(&mut app, "course_topic");
    let first = "the key on course_id";
    let second = "the key on topic_id";
    app.get_by_role_and_label(Role::Row, first).focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(shows(&app, "Change foreign key"));
    let name = app.get_by_label("Key name").rect();
    let (row, next) = (
        app.get_by_role_and_label(Role::Row, first).rect(),
        app.get_by_role_and_label(Role::Row, second).rect(),
    );
    assert!(row.bottom() <= name.top() && name.bottom() <= next.top(), "{row:?} {name:?} {next:?}");
    // It keeps what the key has.
    assert!(shows(&app, "Deleting a course row also deletes the rows here that point at it."));
    wait_until(&mut app, "the table it points at", |a| {
        !a.get_by_role_and_label(Role::Button, "Stage change").accesskit_node().is_disabled()
    });
}

/// An index or check being changed opens under its own row too, and a new one after them all.
#[test]
fn changing_an_index_or_a_check_opens_under_it() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    let rows = |app: &WorkspaceApp, names: &[&str]| -> Vec<egui::Rect> {
        names.iter().map(|n| app.get_by_role_and_label(Role::Row, n).rect()).collect()
    };
    let indexes = ["customers_plan_idx", "customers_signed_up_idx"];
    let (first, second) = {
        let rects = rows(&app, &indexes);
        if rects[0].top() < rects[1].top() { (indexes[0], indexes[1]) } else { (indexes[1], indexes[0]) }
    };
    double_click(&mut app, Role::Row, first);
    assert!(shows(&app, "Change index"));
    let name = app.get_by_label("Index name").rect();
    let (row, next) = (rows(&app, &[first])[0], rows(&app, &[second])[0]);
    assert!(row.bottom() <= name.top() && name.bottom() <= next.top(), "{row:?} {name:?} {next:?}");
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();

    app.get_by_role_and_label(Role::Row, "mrr >= 0").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(shows(&app, "Change check"));
    let row = rows(&app, &["mrr >= 0"])[0];
    assert!(row.bottom() <= app.get_by_label("Check name").rect().top());
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();

    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    let name = app.get_by_label("Index name").rect();
    assert!(rows(&app, &[first, second]).iter().all(|r| r.bottom() <= name.top()));
}

#[test]
fn adding_a_key_opens_at_the_end_of_the_list() {
    let (_fx, _db, mut app) = courses();
    structure_of(&mut app, "course_topic");
    add_key(&mut app);
    let name = app.get_by_label("Key name").rect();
    for row in ["the key on topic_id", "the key on course_id"] {
        assert!(app.get_by_role_and_label(Role::Row, row).rect().bottom() <= name.top(), "{row}");
    }
}

#[test]
fn adding_a_key_starts_blank_and_nothing_moves_as_it_is_filled_in() {
    let (_fx, db, mut app) = courses();
    structure_of(&mut app, "enrollment");
    add_key(&mut app);
    let place = |app: &WorkspaceApp| {
        [
            app.get_by_label("Column 1").rect(),
            app.get_by_label("What column 1 points at").rect(),
            app.get_by_role_and_label(Role::ComboBox, "On delete").rect(),
            app.get_by_role_and_label(Role::Button, "Add key").rect(),
        ]
    };
    let before = place(&app);
    // The grey button and the empty dropdowns say what's left; no line says it too.
    assert!(!shows(&app, "Still needs"));
    assert!(shows(&app, "Pick a table to see what these rules do."));
    assert!(app.get_by_role_and_label(Role::Button, "Add key").accesskit_node().is_disabled());

    // Picking the table does the rest: a column named after it, and its primary key.
    point_at(&mut app, "course");
    app.run_ok();
    assert!(!app.get_by_role_and_label(Role::Button, "Add key").accesskit_node().is_disabled());
    assert!(shows(&app, "A course row can't be deleted while rows here point at it."));
    assert_eq!(app.get_by_label("Key name").accesskit_node().value().as_deref(), Some(""));
    let after = [
        app.get_by_label("Column 1").rect(),
        app.get_by_label("What course_id points at").rect(),
        app.get_by_role_and_label(Role::ComboBox, "On delete").rect(),
        app.get_by_role_and_label(Role::Button, "Add key").rect(),
    ];
    assert_eq!(before, after, "nothing moved");

    let on_update = app.get_by_role_and_label(Role::ComboBox, "On update").rect();
    app.get_by_role_and_label(Role::ComboBox, "On delete").click();
    app.run_ok();
    pick(&mut app, "CASCADE");
    assert!(shows(&app, "Deleting a course row also deletes the rows here that point at it."));
    assert_eq!(app.get_by_role_and_label(Role::ComboBox, "On update").rect(), on_update, "nothing moved");
    app.get_by_role_and_label(Role::Button, "Add key").click();
    app.run_ok();
    wait_until(&mut app, "the rows' check", |a| a.query_by_label_contains("checking the rows").is_none());
    commit(&mut app);
    assert_eq!(keys_of(&db, "enrollment"), [Some("course_id -> course.id CASCADE".to_owned())]);
}

/// In a small window with the DDL panel open, everything stays in the pane.
#[test]
fn the_key_editor_stays_in_a_narrow_pane() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("courses.sqlite3");
    std::fs::File::create(&db).unwrap();
    sqlite_run(
        &db,
        "CREATE TABLE course (id INTEGER PRIMARY KEY, slug TEXT UNIQUE);
         CREATE TABLE enrollment (id INTEGER PRIMARY KEY, course_id INTEGER, updated_by_someone TEXT);",
    );
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(980.0, 900.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "enrollment").is_some()
    });
    structure_of(&mut app, "enrollment");
    add_key(&mut app);
    point_at(&mut app, "course");
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    let edge = app.get_by_role_and_label(Role::Code, "DDL").rect().left();
    let ends = |app: &WorkspaceApp, words: &str| {
        let cells = painted(app);
        let (_, _, rect) =
            cells.iter().find(|(t, ..)| t.contains(words)).unwrap_or_else(|| panic!("{words}"));
        assert!(rect.right() <= edge, "{words} ends at {}; the pane at {edge}", rect.right());
    };
    app.get_by_label("Column 2").click();
    app.run_ok();
    pick(&mut app, "updated_by_someone");
    wait_until(&mut app, "the types compared", |a| {
        painted(a).iter().any(|(t, ..)| t.contains("need matching types"))
    });
    for label in ["Key name", "Column 1", "What course_id points at", "What updated_by_someone points at"] {
        let right = app.get_by_label(label).rect().right();
        assert!(right <= edge, "{label} ends at {right}; the pane at {edge}");
    }
    for (role, label) in
        [(Role::ComboBox, "On delete"), (Role::ComboBox, "On update"), (Role::Button, "Cancel")]
    {
        let right = app.get_by_role_and_label(role, label).rect().right();
        assert!(right <= edge, "{label} ends at {right}; the pane at {edge}");
    }
    // Words wrap to the pane.
    ends(&app, "need matching types");
    ends(&app, "can't be deleted");
}

/// The + for another column comes after the last pair, on its line, and no table
/// names head the columns (2026-12-10: the + sat beside this table's name, over
/// the pairs, with the other table's name beside it).
#[test]
fn another_column_is_a_plus_after_the_last_pair() {
    let (_fx, _db, mut app) = courses();
    structure_of(&mut app, "enrollment");
    add_key(&mut app);
    assert!(!painted(&app).iter().any(|(t, ..)| t == "ENROLLMENT" || t == "THE TABLE IT POINTS AT"));
    let after_the_last = |app: &WorkspaceApp, n: usize| {
        let plus = app.get_by_role_and_label(Role::Button, "Another column").rect();
        let target = app.get_by_label(&format!("What column {n} points at")).rect();
        assert!(plus.left() > target.right(), "{plus:?} after {target:?}");
        assert!((plus.center().y - target.center().y).abs() < 1.5, "{plus:?} on the line of {target:?}");
    };
    after_the_last(&app, 1);
    // Rules come straight after the pair.
    // (A narrow pane puts a pair on two lines, the target last.)
    let target = app.get_by_label("What column 1 points at").rect();
    let rules = app.get_by_role_and_label(Role::ComboBox, "On delete").rect();
    assert!(rules.top() - target.bottom() < 12.0, "{target:?} {rules:?}");

    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    after_the_last(&app, 2);

    // With every column in the key, there's none to offer.
    let live = 4;
    for _ in 2..live {
        app.get_by_role_and_label(Role::Button, "Another column").click();
        app.run_ok();
    }
    assert!(app.query_by_role_and_label(Role::Button, "Another column").is_none());
}

/// A column's type is inside its dropdown, at its right end, and its sort order
/// right after the dropdown; no table name heads the columns, and the + for
/// another comes after the last (2026-12-10: the type had a slot of its own after
/// the dropdown, as wide as the longest type, pushing the order away).
#[test]
fn an_index_column_s_type_is_inside_its_dropdown() {
    let (_fx, _db, mut app) = courses();
    structure_of(&mut app, "enrollment");
    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    assert!(!painted(&app).iter().any(|(t, ..)| t == "ENROLLMENT"));
    pick_column(&mut app, 1, "course_id");
    let combo = app.get_by_label("Column 1").rect();
    let order = app.get_by_role_and_label(Role::CheckBox, "course_id sorts descending").rect();
    let cells = painted(&app);
    let (_, _, kind) =
        cells.iter().find(|(t, _, r)| t == "INTEGER" && combo.contains(r.center())).expect("its type");
    assert!(kind.right() < combo.right() - 16.0, "before the chevron: {kind:?} in {combo:?}");
    assert!(order.left() - combo.right() < 12.0, "the order right after it: {combo:?}, {order:?}");
    let plus = app.get_by_role_and_label(Role::Button, "Another column").rect();
    assert!(plus.left() > order.right() && (plus.center().y - combo.center().y).abs() < 1.5, "{plus:?}");
}

/// An index's builder and a key's open together: their columns' dropdowns each
/// have an id of their own (2026-12-10: their first ones had the same, and egui
/// painted its warning over them).
#[test]
fn an_index_and_a_key_built_together_keep_their_dropdowns_apart() {
    let (_fx, _db, mut app) = courses();
    structure_of(&mut app, "enrollment");
    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    add_key(&mut app);
    // Sharing an id, the two were one to screen readers too.
    assert_eq!(app.query_all_by_label("Column 1").count(), 2, "a Column 1 each, with ids of their own");
    let warned = painted(&app).into_iter().find(|(t, ..)| t.contains("widget ID") || t.contains("ID clash"));
    assert!(warned.is_none(), "{warned:?}");
}

/// An index's columns are a row each: their order is the index's, each with its
/// sort order, kept when its column is swapped for another.
#[test]
fn an_index_keeps_its_columns_in_their_rows_order() {
    let (_fx, db, mut app) = courses();
    structure_of(&mut app, "enrollment");
    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    assert!(!shows(&app, "Still needs"));
    assert!(app.get_by_role_and_label(Role::Button, "Add index").accesskit_node().is_disabled());

    // Picked later in the table's order first: rows, not the table, say the order.
    pick_column(&mut app, 1, "topic_id");
    assert!(!app.get_by_role_and_label(Role::Button, "Add index").accesskit_node().is_disabled());
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    assert!(
        app.get_by_role_and_label(Role::Button, "Add index").accesskit_node().is_disabled(),
        "waiting for the second column"
    );
    pick_column(&mut app, 2, "course_id");
    app.get_by_role_and_label(Role::CheckBox, "course_id sorts descending").click();
    app.run_ok();
    assert!(painted(&app).iter().any(|(t, ..)| t == "descending"));
    // What's used isn't offered again.
    app.get_by_role_and_label(Role::ComboBox, "Column 1").click();
    app.run_ok();
    assert!(!app.query_all_by_label("course_id").any(|n| n.accesskit_node().role() == Role::Button));
    app.key_press(Key::Escape);
    app.run_ok();
    // Another column in its row keeps the row's order.
    pick_column(&mut app, 2, "note");
    assert!(painted(&app).iter().any(|(t, ..)| t == "descending"));
    app.get_by_role_and_label(Role::Button, "Add index").click();
    app.run_ok();
    wait_until(&mut app, "the rows' check", |a| a.query_by_label_contains("checking the rows").is_none());
    commit(&mut app);
    let sql = sqlite_column(&db, "SELECT sql FROM sqlite_schema WHERE name = 'enrollment_topic_id_note_idx'");
    assert_eq!(
        sql,
        [Some(
            "CREATE INDEX \"enrollment_topic_id_note_idx\" ON \"enrollment\" (\"topic_id\", \"note\" DESC)"
                .to_owned()
        )]
    );
}

/// The condition is a link beside the options until it's wanted, so it takes no
/// row of its own, and then a box under them, with no label.
#[test]
fn an_index_s_condition_is_a_link_until_it_s_wanted() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    let unique = app.get_by_role_and_label(Role::CheckBox, "Unique").rect();
    let link = app.get_by_role_and_label(Role::Button, "Add a condition").rect();
    assert!(unique.right() <= link.left(), "{unique:?} {link:?}");
    assert!((unique.center().y - link.center().y).abs() < 2.0, "{unique:?} {link:?}");
    assert!(!painted(&app).iter().any(|(t, ..)| t == "Where"));
    // Measured each time: the panel scrolls to keep the editor's buttons in view.
    let gap = |app: &WorkspaceApp| {
        let unique = app.get_by_role_and_label(Role::CheckBox, "Unique").rect();
        app.get_by_role_and_label(Role::Button, "Add index").rect().top() - unique.bottom()
    };
    let without = gap(&app);
    assert!(without < 20.0, "no row is kept for it: {without}");

    app.get_by_role_and_label(Role::Button, "Add a condition").click();
    app.run_ok();
    let unique = app.get_by_role_and_label(Role::CheckBox, "Unique").rect();
    let field = app.get_by_label("Condition").rect();
    assert!(unique.bottom() <= field.top(), "{unique:?} {field:?}");
    assert_eq!(unique.left(), field.left(), "under the options");
    assert!(app.query_by_role_and_label(Role::Button, "Add a condition").is_none());
    assert!(!painted(&app).iter().any(|(t, ..)| t == "Where"));

    app.get_by_role_and_label(Role::Button, "Remove").click();
    app.run_ok();
    assert!(app.query_by_label("Condition").is_none());
    assert_eq!(gap(&app), without, "back as it was");
}

/// The list leads with an index's columns, says what kind it is, and ends with its name.
#[test]
fn the_list_of_indexes_leads_with_the_columns() {
    let (_fx, db, mut app) = courses();
    sqlite_run(&db, "CREATE UNIQUE INDEX enrollment_one ON enrollment (course_id) WHERE note IS NULL;");
    structure_of(&mut app, "enrollment");
    let row = app.get_by_role_and_label(Role::Row, "enrollment_one").rect();
    let cells = painted(&app);
    let at = |text: &str| {
        cells
            .iter()
            .find(|(t, _, r)| t == text && row.contains(r.center()))
            .unwrap_or_else(|| panic!("{text}"))
            .clone()
    };
    let (columns, condition, kind, name) =
        (at("course_id"), at("WHERE note IS NULL"), at("unique index"), at("enrollment_one"));
    assert!(columns.2.left() < condition.2.left() && condition.2.left() < kind.2.left());
    assert!(kind.2.left() < name.2.left());
    assert_ne!(columns.1.color, name.1.color, "the name is quiet");
    // SQLite has the one method, so neither it nor a separate Unique is a column.
    for heading in ["Method", "Unique"] {
        assert!(!cells.iter().any(|(t, ..)| t == heading), "{heading}");
    }
}

/// In a small window with the DDL panel open, the index and check editors stay in the pane.
#[test]
fn the_index_and_check_editors_stay_in_a_narrow_pane() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("courses.sqlite3");
    std::fs::File::create(&db).unwrap();
    sqlite_run(
        &db,
        "CREATE TABLE enrollment (id INTEGER PRIMARY KEY, course_id INTEGER, updated_by_someone TEXT);",
    );
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(980.0, 900.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "enrollment").is_some()
    });
    structure_of(&mut app, "enrollment");
    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    pick_column(&mut app, 1, "updated_by_someone");
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Add a condition").click();
    app.run_ok();
    let edge = app.get_by_role_and_label(Role::Code, "DDL").rect().left();
    for label in ["Index name", "Column 1", "Column 2", "Condition", "Add index", "Remove", "Remove column 2"]
    {
        let right = app.get_by_label(label).rect().right();
        assert!(right <= edge, "{label} ends at {right}; the pane at {edge}");
    }
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();

    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    assert!(app.get_by_role_and_label(Role::Button, "Add check").accesskit_node().is_disabled());
    for label in ["Check name", "Expression", "Add check", "Insert a column"] {
        let right = app.get_by_label(label).rect().right();
        assert!(right <= edge, "{label} ends at {right}; the pane at {edge}");
    }
}

/// A column goes in where the cursor is, with the cursor after it. It used to go
/// at the end with the cursor left behind, so what was typed next landed before it.
#[test]
fn a_column_goes_in_at_the_cursor_and_typing_carries_on() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    fold(&mut app, "Columns");
    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    // Into an empty box, which then has the focus.
    insert_column(&mut app, "mrr");
    assert_eq!(expression(&app), "mrr");
    app.event(Event::Text(" > 0 AND ".into()));
    app.run_ok();
    insert_column(&mut app, "plan");
    app.event(Event::Text(" <> ''".into()));
    app.run_ok();
    assert_eq!(expression(&app), "mrr > 0 AND plan <> ''");

    // At the start, kept apart from what follows.
    app.get_by_label("Expression").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.run_ok();
    app.key_press(Key::Home);
    app.run_ok();
    insert_column(&mut app, "name");
    assert_eq!(expression(&app), "name mrr > 0 AND plan <> ''");

    // In place of what's selected.
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.run_ok();
    insert_column(&mut app, "email");
    assert_eq!(expression(&app), "email");
}

/// A name that needs quoting goes in quoted.
#[test]
fn a_column_that_needs_quotes_goes_in_with_them() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("q.sqlite3");
    std::fs::File::create(&db).unwrap();
    sqlite_run(&db, "CREATE TABLE t (id INTEGER PRIMARY KEY, \"per cent\" INTEGER);");
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1280.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "t").is_some()
    });
    structure_of(&mut app, "t");
    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    insert_column(&mut app, "per cent");
    assert_eq!(expression(&app), "\"per cent\"");
}

/// What an empty box shows comes from the table, not another one's columns.
#[test]
fn hints_use_the_table_s_own_columns() {
    let hint_for = |sql: &str, table: &str| {
        let fx = Fixture::new();
        let db = fx.dir.path().join("h.sqlite3");
        std::fs::File::create(&db).unwrap();
        sqlite_run(&db, sql);
        let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1280.0, 800.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, table).is_some()
        });
        structure_of(&mut app, table);
        app.get_by_role_and_label(Role::Button, "Add a check").click();
        app.run_ok();
        let field = app.get_by_label("Expression").rect();
        let cells = painted(&app);
        let check = cells.iter().find(|(_, _, r)| field.contains(r.center())).unwrap().0.clone();
        app.get_by_role_and_label(Role::Button, "Cancel").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Add an index").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Add a condition").click();
        app.run_ok();
        let field = app.get_by_label("Condition").rect();
        let cells = painted(&app);
        let condition = cells.iter().find(|(_, _, r)| field.contains(r.center())).unwrap().0.clone();
        (check, condition)
    };
    // A number, and a column that says rows can be soft-deleted.
    let (check, condition) =
        hint_for("CREATE TABLE a (id INTEGER PRIMARY KEY, price NUMERIC, deleted_at TEXT);", "a");
    assert_eq!((check.as_str(), condition.as_str()), ("price >= 0", "deleted_at IS NULL"));
    // Keys are passed over: text, and a column that can be empty.
    let (check, condition) = hint_for(
        "CREATE TABLE p (id INTEGER PRIMARY KEY);
         CREATE TABLE b (id INTEGER PRIMARY KEY, p_id INTEGER REFERENCES p(id), code TEXT NOT NULL, note TEXT);",
        "b",
    );
    assert_eq!((check.as_str(), condition.as_str()), ("code <> ''", "note IS NOT NULL"));
}

/// A long expression wraps and its box grows; a short one's is as tall as the
/// name's, with the dropdown beside it. Enter still adds the check.
#[test]
fn a_long_expression_wraps_and_enter_still_adds_it() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    fold(&mut app, "Columns");
    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    let short = app.get_by_label("Expression").rect();
    let insert = app.get_by_role_and_label(Role::ComboBox, "Insert a column").rect();
    assert_eq!(short.height(), app.get_by_label("Check name").rect().height());
    assert!(
        short.right() <= insert.left() && (short.top() - insert.top()).abs() < 1.0,
        "{short:?} {insert:?}"
    );

    app.get_by_label("Expression").focus();
    app.run_ok();
    let long = "mrr >= 0 AND mrr < 1000000 AND plan IS NOT NULL AND country IS NOT NULL AND name <> '' AND email <> ''";
    app.event(Event::Text(long.into()));
    app.run_ok();
    let tall = app.get_by_label("Expression").rect();
    assert!(tall.height() > short.height() + 10.0, "{short:?} {tall:?}");
    assert_eq!(expression(&app), long);

    app.key_press(Key::Enter);
    app.run_ok();
    assert!(app.query_by_label("Expression").is_none(), "Enter added it");
    assert_eq!(staged(&app), 1);
}

/// The list leads with the check itself, and ends with its name.
#[test]
fn the_list_of_checks_leads_with_the_expression() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    let row = app.get_by_role_and_label(Role::Row, "mrr >= 0").rect();
    let cells = painted(&app);
    let in_row: Vec<_> = cells.iter().filter(|(_, _, r)| row.contains(r.center())).collect();
    let expression = in_row.iter().find(|(t, ..)| t == "mrr >= 0").unwrap();
    let name = in_row.iter().find(|(t, ..)| t == "unnamed").unwrap();
    assert!(expression.2.left() < name.2.left());
    assert_ne!(expression.1.color, name.1.color, "the name is quiet");
}

/// A column that already has a key to the table isn't suggested for another.
#[test]
fn a_column_already_linked_to_the_table_is_not_picked() {
    let (_fx, _db, mut app) = courses();
    structure_of(&mut app, "course_topic");
    add_key(&mut app);
    point_at(&mut app, "course");
    assert!(painted(&app).iter().any(|(t, ..)| t == "pick a column"), "none picked for you");
    assert!(app.get_by_role_and_label(Role::Button, "Add key").accesskit_node().is_disabled());
    assert!(!painted(&app).iter().any(|(t, ..)| t.contains("already points")));
}

/// Only a column named after the table is picked for you, and only when adding.
#[test]
fn a_column_is_only_picked_when_its_name_says_so() {
    let (_fx, _db, mut app) = courses();
    structure_of(&mut app, "enrollment");
    add_key(&mut app);
    point_at(&mut app, "audit_log");
    assert!(painted(&app).iter().any(|(t, ..)| t == "pick a column"), "none picked for you");
    assert!(shows(&app, "audit_log has no primary key or unique columns to point at."));
    assert!(shows(&app, "An audit_log row can't be deleted while rows here point at it."));
    assert!(app.get_by_role_and_label(Role::Button, "Add key").accesskit_node().is_disabled());
}

#[test]
fn a_key_on_two_columns_keeps_their_order() {
    let (_fx, db, mut app) = courses();
    structure_of(&mut app, "enrollment");
    add_key(&mut app);
    point_at(&mut app, "pair");
    app.get_by_label("Column 1").click();
    app.run_ok();
    pick(&mut app, "course_id");
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    assert!(
        app.get_by_role_and_label(Role::Button, "Add key").accesskit_node().is_disabled(),
        "waiting for the second column"
    );
    app.get_by_label("Column 2").click();
    app.run_ok();
    // A column already in the key isn't offered again.
    assert!(!app.query_all_by_label("course_id").any(|n| n.accesskit_node().role() == Role::Button));
    pick(&mut app, "note");
    app.get_by_role_and_label(Role::Button, "Remove note").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    app.get_by_label("Column 2").click();
    app.run_ok();
    pick(&mut app, "topic_id");
    app.get_by_role_and_label(Role::Button, "Add key").click();
    app.run_ok();
    wait_until(&mut app, "the rows' check", |a| a.query_by_label_contains("checking the rows").is_none());
    commit(&mut app);
    assert_eq!(
        keys_of(&db, "enrollment"),
        [
            Some("course_id -> pair.course_id NO ACTION".to_owned()),
            Some("topic_id -> pair.topic_id NO ACTION".to_owned())
        ]
    );
}

/// The list leads with the link and the rule that matters, and ends with the name.
#[test]
fn the_list_of_keys_leads_with_the_link() {
    let (_fx, _db, mut app) = shop();
    structure_of(&mut app, "customers");
    let cells = painted(&app);
    let row = app.get_by_role_and_label(Role::Row, "the key on plan").rect();
    let at = |text: &str| {
        cells
            .iter()
            .find(|(t, _, r)| t == text && row.contains(r.center()))
            .unwrap_or_else(|| panic!("{text}"))
            .clone()
    };
    let (link, cascade, no_action, name) = (at("plan"), at("CASCADE"), at("NO ACTION"), at("unnamed"));
    // customers.plan is ON UPDATE CASCADE, ON DELETE NO ACTION: On delete comes first.
    assert!(link.2.left() < no_action.2.left() && no_action.2.left() < cascade.2.left());
    assert!(cascade.2.left() < name.2.left());
    assert_ne!(cascade.1.color, no_action.1.color, "NO ACTION steps back");
}

/// A foreign key's rule and a check's expression change in their builders;
/// SQLite makes both by rebuilding the table.
#[test]
fn a_key_and_a_check_change_in_their_builders() {
    let (_fx, db, mut app) = shop();
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Row, "the key on plan").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(shows(&app, "Change foreign key"));
    app.get_by_role_and_label(Role::ComboBox, "On delete").click();
    app.run_ok();
    app.get_by_label("SET NULL").click();
    app.run_ok();
    stage_change(&mut app);

    double_click(&mut app, Role::Row, "mrr >= 0");
    assert!(shows(&app, "Change check"));
    app.get_by_label("Expression").focus();
    app.run_ok();
    type_over(&mut app, "mrr >= 0 AND mrr < 100000", Key::Enter);
    assert_eq!(staged(&app), 2);
    commit(&mut app);
    let rules =
        sqlite_column(&db, "SELECT on_update || ' ' || on_delete FROM pragma_foreign_key_list('customers')");
    assert_eq!(rules, [Some("CASCADE SET NULL".to_owned())]);
    let sql = sqlite_column(&db, "SELECT sql FROM sqlite_schema WHERE name = 'customers'");
    assert!(sql[0].as_deref().unwrap().contains("mrr < 100000"), "{sql:?}");
}

/// A SQLite unique key another table's key points at, changed and then ×'d;
/// at 2x, light and dark.
#[test]
fn render_sqlite_unique_key_waits() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("exams.sqlite3");
        std::fs::File::create(&db).unwrap();
        sqlite_run(
            &db,
            "CREATE TABLE exam_branch (id INTEGER PRIMARY KEY, code TEXT UNIQUE, branch TEXT);
             CREATE TABLE exam_result (id INTEGER PRIMARY KEY, code TEXT REFERENCES exam_branch(code));",
        );
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1100.0, 640.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "exam_result").is_some()
        });
        structure_of(&mut app, "exam_branch");
        app.get_by_role_and_label(Role::Row, "sqlite_autoindex_exam_branch_1").focus();
        app.run_ok();
        app.key_press(Key::Enter);
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Another column").click();
        app.run_ok();
        app.get_by_role_and_label(Role::ComboBox, "Column 2").click();
        app.run_ok();
        app.query_all_by_label("branch").find(|n| n.accesskit_node().role() == Role::Button).unwrap().click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Stage change").scroll_to_me();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("sqlite-unique-key-change-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Cancel").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Drop sqlite_autoindex_exam_branch_1").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Stage drop").scroll_to_me();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("sqlite-unique-key-drop-{name}.png"))).unwrap();
    }
}

/// An index changed in its builder, with a condition; then changed rows and
/// their SQL; at 2x, light and dark.
#[test]
fn render_changes_in_place() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        shop_file(&db);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1280.0, 900.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        structure_of(&mut app, "customers");
        app.get_by_role_and_label(Role::Row, "customers_plan_idx").focus();
        app.run_ok();
        app.key_press(Key::Enter);
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Add a condition").click();
        app.run_ok();
        app.event(Event::Text("country IS NOT NULL".into()));
        app.run_ok();
        app.render().unwrap().save(out.join(format!("change-index-{name}.png"))).unwrap();
        stage_change(&mut app);
        app.get_by_role_and_label(Role::Row, "mrr >= 0").scroll_to_me();
        app.run_ok();
        double_click(&mut app, Role::Row, "mrr >= 0");
        app.get_by_label("Expression").focus();
        app.run_ok();
        type_over(&mut app, "mrr >= 0 AND mrr < 100000", Key::Enter);
        wait_until(&mut app, "the rows' check", |a| {
            painted(a).iter().any(|(t, ..)| t.starts_with("✓ covers"))
        });
        preview(&mut app);
        app.get_by_role_and_label(Role::Row, "customers_plan_idx").scroll_to_me();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("changed-rows-{name}.png"))).unwrap();
    }
}

#[test]
fn render_structure_editing() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        shop_file(&db);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1280.0, 800.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        structure_of(&mut app, "customers");
        edit_name(&mut app, "notes");
        type_over(&mut app, "internal_notes", Key::Enter);
        edit_name(&mut app, "mrr");
        app.key_press(Key::Tab);
        app.run_ok();
        type_over(&mut app, "REAL", Key::Enter);
        app.get_by_role_and_label(Role::CheckBox, "country allows NULL").click();
        app.get_by_role_and_label(Role::Button, "Drop customers_signed_up_idx").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Add a column").click();
        app.run_ok();
        type_over(&mut app, "churned_at", Key::Enter);
        app.get_by_role_and_label(Role::RadioButton, "After commit").click();
        preview(&mut app);
        for _ in 0..30 {
            app.step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let name = if theme == Theme::Light { "light" } else { "dark" };
        app.render().unwrap().save(out.join(format!("structure-editing-{name}.png"))).unwrap();
        // Mid-edit, with the type's suggestions open.
        edit_name(&mut app, "country");
        app.key_press(Key::Tab);
        app.run_ok();
        app.key_press_modifiers(Modifiers::COMMAND, Key::A);
        app.event(Event::Text("IN".into()));
        app.run_ok();
        app.render().unwrap().save(out.join(format!("structure-typing-{name}.png"))).unwrap();
    }
}

/// Round 2 at 2x, light and dark: a moved column, a new check, the key
/// builder with types that don't match, a descending index, and the
/// rebuild's list of what it makes.
#[test]
fn render_structure_round_2() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        shop_file(&db);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1280.0, 800.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        structure_of(&mut app, "customers");
        let name = if theme == Theme::Light { "light" } else { "dark" };
        app.get_by_role_and_label(Role::Row, "notes").focus();
        app.run_ok();
        app.key_press_modifiers(Modifiers::ALT, Key::ArrowUp);
        app.run_ok();
        app.key_press_modifiers(Modifiers::ALT, Key::ArrowUp);
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Add an index").click();
        app.run_ok();
        pick_column(&mut app, 1, "country");
        app.get_by_role_and_label(Role::Button, "Another column").click();
        app.run_ok();
        pick_column(&mut app, 2, "signed_up");
        app.get_by_role_and_label(Role::CheckBox, "signed_up sorts descending").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("structure-round2-index-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Add index").click();
        app.run_ok();
        fold(&mut app, "Columns");
        fold(&mut app, "Indexes");
        app.get_by_role_and_label(Role::Button, "Add a check").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Add email to the expression").click();
        app.run_ok();
        app.event(Event::Text(" LIKE '%@%'".into()));
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Add check").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Drop the key on plan").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Add a foreign key").click();
        app.run_ok();
        app.get_by_label("Column 1").click();
        app.run_ok();
        pick(&mut app, "country");
        app.get_by_label("Table it points at").click();
        app.run_ok();
        pick(&mut app, "plans");
        wait_until(&mut app, "the types compared", |a| {
            a.query_by_label_contains("a foreign key's columns need matching types").is_some()
        });
        for _ in 0..20 {
            app.step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        app.render().unwrap().save(out.join(format!("structure-round2-key-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Cancel").click();
        app.run_ok();
        fold(&mut app, "Columns");
        fold(&mut app, "Indexes");
        preview(&mut app);
        app.get_by_role_and_label(Role::Button, "Take back move notes").scroll_to_me();
        for _ in 0..20 {
            app.step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        app.render().unwrap().save(out.join(format!("structure-round2-preview-{name}.png"))).unwrap();
    }
}

#[test]
fn render_ddl_at_its_narrowest() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        shop_file(&db);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1100.0, 640.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        structure_of(&mut app, "customers");
        let edge = app.get_by_role_and_label(Role::Code, "DDL").rect().left();
        drag_sideways(&mut app, egui::pos2(edge, 400.0), 1000.0);
        let name = if theme == Theme::Light { "light" } else { "dark" };
        app.render().unwrap().save(out.join(format!("structure-ddl-narrowest-{name}.png"))).unwrap();
        edit_name(&mut app, "notes");
        type_over(&mut app, "internal_notes", Key::Enter);
        app.render().unwrap().save(out.join(format!("structure-ddl-narrowest-staged-{name}.png"))).unwrap();
    }
}

#[test]
fn render_ddl_header_when_narrow() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        // At its narrowest, and narrow enough to cut where the DDL comes from.
        for width in [800.0, 860.0, 1000.0] {
            let fx = Fixture::new();
            let db = fx.dir.path().join("shop.sqlite3");
            shop_file(&db);
            let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(width, 600.0));
            wait_until(&mut app, "the tables list", |a| {
                a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
            });
            structure_of(&mut app, "customers");
            edit_name(&mut app, "notes");
            type_over(&mut app, "internal_notes", Key::Enter);
            app.get_by_role_and_label(Role::RadioButton, "After commit").click();
            app.run_ok();
            let name = if theme == Theme::Light { "light" } else { "dark" };
            app.render().unwrap().save(out.join(format!("structure-ddl-{width}-{name}.png"))).unwrap();
        }
    }
}
