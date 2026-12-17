//! Export (proposal 22): the dialog from the tables list's menu, ⇧⌘E and a
//! query's results; Save… to a file, Copy, and Copy as in the grid; over SQLite
//! samples. Save… goes to a path set ahead, as the system's dialog can't be
//! answered here.
//!
//! Set `OTTOSQL_RENDER_DIR=/some/dir` to also write PNGs of the dialog.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::*;
use egui::{Event, Key, Modifiers, OutputCommand, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::menu::Command;
use ottosql::model::Environment;

fn sample(customers: u64) -> (Fixture, PathBuf, WorkspaceApp) {
    sample_scaled(customers, Theme::Light, 1.0)
}

fn sample_scaled(customers: u64, theme: Theme, scale: f32) -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, customers);
    let mut app = workspace_sized(&db, theme, Environment::Local, scale, egui::vec2(1200.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
    (fx, db, app)
}

/// Right-clicks a table in the list and picks Export….
fn export_from_list(app: &mut WorkspaceApp, table: &str) {
    app.get_by_role_and_label(Role::ListBoxOption, table).click_secondary();
    app.run_ok();
    app.get_by_label("Export…").click();
    app.run_ok();
    wait_for(app, &format!("Export {table}"));
}

fn open_table(app: &mut WorkspaceApp, name: &str) {
    double_click(app, Role::ListBoxOption, name);
    wait_until(app, "the first page", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, name).is_some() && s.cache.rows > 0 && s.cache.loading == 0
    });
}

/// Picks a format, or another of the dialog's choices drawn as segments.
fn pick(app: &mut WorkspaceApp, segment: &str) {
    app.get_by_role_and_label(Role::RadioButton, segment).click();
    app.run_ok();
}

/// Waits for the preview to show something with `text` in it.
fn preview_has(app: &mut WorkspaceApp, text: &str) {
    wait_until(app, &format!("a preview with {text:?}"), |a| a.query_by_label_contains(text).is_some());
}

/// Saves to `path` and waits for the status bar to say it's done.
fn save_to(app: &mut WorkspaceApp, path: &Path) {
    app.state_mut().workspace.as_mut().unwrap().save_next_export_to(path.to_owned());
    app.get_by_role_and_label(Role::Button, "Save…").click();
    app.run_ok();
    wait_for(app, "Exported ");
}

fn copied_now(app: &WorkspaceApp) -> Option<String> {
    app.output().platform_output.commands.iter().find_map(|c| match c {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

/// Steps until something's put on the clipboard; Copy reads in the background.
fn wait_copied(app: &mut WorkspaceApp) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        app.step();
        if let Some(text) = copied_now(app) {
            app.run_ok();
            return text;
        }
        assert!(Instant::now() < deadline, "nothing was copied");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn button_enabled(app: &WorkspaceApp, label: &str) -> bool {
    !app.get_by_role_and_label(Role::Button, label).accesskit_node().is_disabled()
}

#[test]
fn a_table_from_the_list_saves_whole_and_only_once_it_s_whole() {
    let (fx, db, mut app) = sample(30);
    let long = "x".repeat(5000);
    sqlite_run(&db, &format!("UPDATE customers SET notes = '{long}' WHERE id = 3"));
    export_from_list(&mut app, "customers");
    wait_for(&mut app, "All 30 rows");
    preview_has(&mut app, "id,email,name,plan,country,signed_up,mrr,tags,notes");
    assert!(app.query_by_label("The selected rows").is_none(), "not open, so nothing's selected");

    let out = fx.dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let path = out.join("customers.csv");
    save_to(&mut app, &path);
    assert!(app.query_by_label_contains("Exported 30 rows to customers.csv").is_some());
    assert!(
        app.query_by_role_and_label(Role::Button, "Show in Finder").is_some()
            || app.query_by_role_and_label(Role::Button, "Show in Explorer").is_some()
            || app.query_by_role_and_label(Role::Button, "Show in Folder").is_some()
    );

    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 31, "a header and 30 rows");
    assert!(lines[3].starts_with("3,") && lines[3].ends_with(&long), "{}", &lines[3][..80]);
    let left: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["customers.csv"], "no temporary file is left");
}

#[test]
fn the_rows_a_filter_leaves_go_in_the_order_shown() {
    let (fx, _db, mut app) = sample(40);
    open_table(&mut app, "customers");
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    for (field, text) in [("WHERE", "id <= 5"), ("ORDER BY", "id DESC")] {
        app.get_by_role_and_label(Role::TextInput, field).focus();
        app.run_ok();
        app.event(Event::Text(text.to_owned()));
        app.run_ok();
    }
    app.key_press(Key::Enter);
    wait_until(&mut app, "the filter's rows", |a| a.state().stats().rows == 5 && !a.state().stats().waiting);

    let lit = |app: &WorkspaceApp| {
        app.state().workspace.as_ref().unwrap().menu_state(&app.ctx).is_lit(Command::Export)
    };
    assert!(lit(&app), "File → Export… is there for the tab in front");
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::E);
    app.run_ok();
    wait_for(&mut app, "The 5 rows the filter leaves");
    assert!(app.query_by_label_contains("WHERE id <= 5 ORDER BY id DESC").is_some());
    assert!(!lit(&app), "not again while it's open");
    pick(&mut app, "JSON");
    preview_has(&mut app, "[\n  {\"id\": 5,");

    let path = fx.dir.path().join("five.json");
    save_to(&mut app, &path);
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let ids: Vec<i64> = json.as_array().unwrap().iter().map(|row| row["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [5, 4, 3, 2, 1]);
    assert!(json[0]["mrr"].is_number(), "numbers as numbers: {}", json[0]);
}

#[test]
fn copy_puts_the_rows_on_the_clipboard() {
    let (_fx, _db, mut app) = sample(10);
    export_from_list(&mut app, "plans");
    pick(&mut app, "Markdown");
    preview_has(&mut app, "| id | name | monthly_price | seats |");
    app.get_by_role_and_label(Role::Button, "Copy").click();
    let text = wait_copied(&mut app);
    assert_eq!(
        text,
        "| id | name | monthly_price | seats |\n|---:|---|---:|---:|\n| 1 | starter | 49 | 3 |\n\
         | 2 | growth | 149 | 10 |\n| 3 | scale | 499 |  |\n"
    );
    wait_for(&mut app, "Copied 3 rows as Markdown");
}

#[test]
fn sql_can_start_with_the_table_s_create_table_and_loads_back() {
    let (fx, _db, mut app) = sample(10);
    export_from_list(&mut app, "plans");
    pick(&mut app, "SQL");
    app.get_by_label("Start with CREATE TABLE").click();
    // Only the frames that take the click, which ask for the structure: its
    // answer comes in a later one. Running on until things settled let a
    // quick answer in first, now and then (until 2026-12-11).
    app.step();
    assert!(!button_enabled(&app, "Copy"), "not before the table's structure is read");
    wait_until(&mut app, "the table's structure", |a| button_enabled(a, "Copy"));
    app.get_by_role_and_label(Role::Button, "Copy").click();
    let sql = wait_copied(&mut app);
    assert!(sql.starts_with("CREATE TABLE"), "{sql}");
    assert!(sql.contains("INSERT INTO \"plans\" (\"id\", \"name\", \"monthly_price\", \"seats\") VALUES\n  (1, 'starter', 49, 3),"), "{sql}");

    let copy = fx.dir.path().join("copy.sqlite3");
    // An empty file is an empty SQLite database.
    std::fs::File::create(&copy).unwrap();
    sqlite_run(&copy, &sql);
    let names = sqlite_column(&copy, "SELECT name || ':' || ifnull(seats, 'NULL') FROM plans ORDER BY id");
    let names: Vec<String> = names.into_iter().flatten().collect();
    assert_eq!(names, ["starter:3", "growth:10", "scale:NULL"]);
}

fn query(app: &mut WorkspaceApp, sql: &str) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    app.event(Event::Text(sql.to_owned()));
    app.run_ok();
    app.key_press(Key::Escape);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    app.run_ok();
}

#[test]
fn a_query_s_rows_go_as_fetched_or_all_of_them_run_again() {
    let (fx, _db, mut app) = sample(1200);
    query(&mut app, "select id, email from customers order by id");
    wait_for(&mut app, "LIMIT 1,000 added");
    app.get_by_role_and_label(Role::Button, "Export…").click();
    app.run_ok();
    wait_for(&mut app, "Export the result");
    assert!(app.query_by_label("The 1,000 rows fetched").is_some());
    preview_has(&mut app, "id,email\n1,");

    let fetched = fx.dir.path().join("fetched.csv");
    save_to(&mut app, &fetched);
    assert_eq!(std::fs::read_to_string(&fetched).unwrap().lines().count(), 1001);

    app.get_by_role_and_label(Role::Button, "Export…").click();
    app.run_ok();
    wait_for(&mut app, "It runs the query again with no row limit, read-only.");
    app.get_by_label("All of them").click();
    app.run_ok();
    let all = fx.dir.path().join("all.csv");
    save_to(&mut app, &all);
    let text = std::fs::read_to_string(&all).unwrap();
    assert_eq!(text.lines().count(), 1201);
    assert!(text.ends_with(&format!("1200,{}\n", text.lines().last().unwrap().split(',').nth(1).unwrap())));
    assert!(app.query_by_label_contains("Exported 1,200 rows to all.csv").is_some());
}

#[test]
fn copy_as_in_the_grid_writes_the_selection_as_shown() {
    let (_fx, _db, mut app) = sample(10);
    open_table(&mut app, "plans");
    app.get_by_role_and_label(Role::Grid, "plans").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    app.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
    app.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
    app.run_ok();
    // Right-clicking in the selection keeps it.
    let at = painted(&app).into_iter().find(|(t, ..)| t == "growth").unwrap().2.center();
    app.event(Event::PointerMoved(at));
    app.run_ok();
    for pressed in [true, false] {
        let button = egui::PointerButton::Secondary;
        app.event(Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
    }
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Copy as").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "JSON").click();
    app.step();
    let copied = copied_now(&app);
    assert_eq!(
        copied.as_deref(),
        Some("[\n  {\"id\": 1, \"name\": \"starter\"},\n  {\"id\": 2, \"name\": \"growth\"}\n]\n")
    );
    app.run_ok();
    assert!(app.query_by_label("Copied 2 rows as JSON").is_some());
}

#[test]
fn nothing_to_export_leaves_the_item_grey() {
    let (_fx, _db, mut app) = sample(10);
    let lit = |app: &WorkspaceApp| {
        app.state().workspace.as_ref().unwrap().menu_state(&app.ctx).is_lit(Command::Export)
    };
    assert!(!lit(&app), "no tab, nothing picked");
    app.get_by_role_and_label(Role::ListBoxOption, "plans").click();
    app.run_ok();
    assert!(lit(&app), "the table picked in the list");
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    assert!(!lit(&app), "a query tab before it's run");
}

#[test]
fn copy_waits_on_a_name_for_sql_and_cancel_closes() {
    let (_fx, _db, mut app) = sample(10);
    export_from_list(&mut app, "plans");
    pick(&mut app, "SQL");
    app.get_by_label("Into table").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.key_press(Key::Backspace);
    app.run_ok();
    assert!(!button_enabled(&app, "Save…") && !button_enabled(&app, "Copy"), "INSERTs need a table");
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();
    assert!(app.query_by_label("Export plans").is_none());
}

#[test]
fn the_dialog_stays_put_as_formats_are_picked() {
    let (_fx, _db, mut app) = sample(10);
    export_from_list(&mut app, "customers");
    preview_has(&mut app, "id,email");
    let mut places = Vec::new();
    for format in ["JSON", "SQL", "Markdown", "CSV"] {
        pick(&mut app, format);
        places.push((format, app.get_by_role_and_label(Role::Button, "Save…").rect()));
    }
    let first = places[0].1;
    for (format, at) in &places {
        assert!((at.top() - first.top()).abs() < 0.5, "{format}: {at:?}, JSON: {first:?}");
    }
}

#[test]
fn render_the_export_dialog() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let name = if theme == Theme::Light { "light" } else { "dark" };
        let (fx, _db, mut app) = sample_scaled(1200, theme, 2.0);
        open_table(&mut app, "customers");
        app.get_by_role_and_label(Role::Button, "Where").click();
        app.run_ok();
        app.get_by_role_and_label(Role::TextInput, "WHERE").focus();
        app.run_ok();
        app.event(Event::Text("plan = 'scale'".to_owned()));
        app.key_press(Key::Enter);
        wait_until(&mut app, "the filter's rows", |a| {
            !a.state().stats().waiting && a.state().stats().rows < 1200
        });
        app.get_by_role_and_label(Role::Grid, "customers").focus();
        app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::E);
        app.run_ok();
        preview_has(&mut app, "id,email,name");
        app.render().unwrap().save(out.join(format!("export-csv-{name}.png"))).unwrap();
        pick(&mut app, "JSON");
        app.render().unwrap().save(out.join(format!("export-json-{name}.png"))).unwrap();
        pick(&mut app, "SQL");
        app.render().unwrap().save(out.join(format!("export-sql-{name}.png"))).unwrap();
        pick(&mut app, "CSV");
        save_to(&mut app, &fx.dir.path().join("customers.csv"));
        app.render().unwrap().save(out.join(format!("export-done-{name}.png"))).unwrap();

        query(&mut app, "select id, email, plan, mrr from customers order by id");
        wait_for(&mut app, "LIMIT 1,000 added");
        app.get_by_role_and_label(Role::Button, "Export…").click();
        app.run_ok();
        wait_for(&mut app, "Export the result");
        app.render().unwrap().save(out.join(format!("export-query-{name}.png"))).unwrap();
    }
}
