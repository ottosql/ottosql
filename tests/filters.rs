//! Filters on a table tab (WS-4, proposal 18): the SQL bar and the panel, over
//! SQLite files. What PostgreSQL and MySQL make of the same text is in
//! `live_servers.rs` and `live_workspace.rs`.

mod common;

use std::path::PathBuf;

use common::*;
use ottosql::model::Environment;
use egui::accesskit::SortDirection;
use egui::{Event, Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};

const ID: usize = 1;
const PLAN: usize = 4;
const MRR: usize = 7;

/// A workspace on the `customers` table of a sample with this many of them.
fn customers(rows: u64) -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, rows);
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
    double_click(&mut app, Role::ListBoxOption, "customers");
    wait_until(&mut app, "its rows", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, "customers").is_some()
            && s.cache.rows > 0
            && s.cache.loading == 0
    });
    app.run_ok();
    (fx, db, app)
}

/// Waits for whatever was asked for to be on screen.
fn settle(app: &mut WorkspaceApp) {
    wait_until(app, "the rows", |a| {
        let s = a.state().stats();
        !s.waiting && s.cache.loading == 0
    });
    app.run_ok();
}

fn drew(app: &WorkspaceApp, text: &str) -> bool {
    painted(app).iter().any(|(t, ..)| t.contains(text))
}

fn wait_drew(app: &mut WorkspaceApp, text: &str) {
    for _ in 0..800 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        app.step();
        if drew(app, text) {
            app.run_ok();
            return;
        }
    }
    panic!("never drew {text:?}");
}

/// The filters button.
fn flip_panel(app: &mut WorkspaceApp) {
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
}

fn field_value(app: &WorkspaceApp, label: &str) -> String {
    app.get_by_role_and_label(Role::TextInput, label).accesskit_node().value().unwrap_or_default().to_owned()
}

fn bar_shown(app: &WorkspaceApp) -> bool {
    app.query_by_role_and_label(Role::TextInput, "WHERE").is_some()
}

/// Types over a field in the bar.
fn set_field(app: &mut WorkspaceApp, label: &str, text: &str) {
    app.get_by_role_and_label(Role::TextInput, label).focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.key_press(Key::Backspace);
    app.run_ok();
    app.event(Event::Text(text.to_owned()));
    app.run_ok();
}

/// Types a filter in the bar and runs it.
fn run_filter(app: &mut WorkspaceApp, text: &str) {
    if !bar_shown(app) {
        flip_panel(app);
    }
    set_field(app, "WHERE", text);
    app.key_press(Key::Enter);
    app.run_ok();
    settle(app);
}

/// What the grid drew, a row at a time.
fn rows_drawn(app: &WorkspaceApp) -> Vec<Vec<String>> {
    let grid = app.get_by_role_and_label(Role::Grid, "customers").rect();
    let top = grid.top() + 30.0;
    let mut cells: Vec<_> = painted(app)
        .into_iter()
        .filter(|(text, _, r)| !text.is_empty() && r.center().y > top && grid.contains(r.center()))
        .collect();
    cells.sort_by(|a, b| a.2.center().y.total_cmp(&b.2.center().y).then(a.2.left().total_cmp(&b.2.left())));
    let mut rows: Vec<(f32, Vec<String>)> = Vec::new();
    for (text, _, r) in cells {
        match rows.last_mut() {
            Some((y, row)) if (*y - r.center().y).abs() < 6.0 => row.push(text),
            _ => rows.push((r.center().y, vec![text])),
        }
    }
    rows.into_iter().map(|(_, row)| row).collect()
}

fn column(app: &WorkspaceApp, at: usize) -> Vec<String> {
    rows_drawn(app).into_iter().filter_map(|mut row| (at < row.len()).then(|| row.swap_remove(at))).collect()
}

fn numbers(values: &[String]) -> Vec<f64> {
    values.iter().filter_map(|v| v.parse().ok()).collect()
}

fn sort_of(app: &WorkspaceApp, name: &str) -> Option<SortDirection> {
    app.get_by_role_and_label(Role::ColumnHeader, name).accesskit_node().sort_direction()
}

fn count_in(db: &std::path::Path, filter: &str) -> u64 {
    let sql = format!("SELECT CAST(count(*) AS TEXT) FROM customers WHERE {filter}");
    sqlite_column(db, &sql).remove(0).unwrap().parse().unwrap()
}

#[test]
fn filters_sits_beside_add_row_and_its_panel_brings_the_bar() {
    let (_fx, _db, mut app) = customers(50);
    let filters = app.get_by_role_and_label(Role::Button, "Where").rect();
    let add = app.get_by_role_and_label(Role::Button, "Insert").rect();
    assert!(filters.right() <= add.left(), "{filters:?} then {add:?}");
    assert!(!bar_shown(&app), "no bar until there's a filter");

    flip_panel(&mut app);
    assert!(bar_shown(&app));
    assert!(drew(&app, "PICK CONDITIONS"));
    // The panel sits under the bar, which stays in view.
    let bar = app.get_by_role_and_label(Role::TextInput, "WHERE").rect();
    let apply = app.get_by_role_and_label(Role::Button, "Apply").rect();
    assert!(apply.top() > bar.bottom());

    app.get_by_role_and_label(Role::Button, "Close").click();
    app.run_ok();
    assert!(!bar_shown(&app));

    // ⌘F does the same.
    app.key_press_modifiers(Modifiers::COMMAND, Key::F);
    app.run_ok();
    assert!(bar_shown(&app));
    app.key_press_modifiers(Modifiers::COMMAND, Key::F);
    app.run_ok();
    assert!(!bar_shown(&app));
}

#[test]
fn a_typed_filter_runs_counts_and_clears() {
    let (_fx, db, mut app) = customers(2_000);
    let matching = count_in(&db, "plan = 'scale'");
    run_filter(&mut app, "plan = 'scale'");

    assert!(column(&app, PLAN).iter().all(|plan| plan == "scale"), "{:?}", column(&app, PLAN));
    wait_drew(&mut app, &format!("{} of 2,000 rows match", thousands(matching)));
    assert!(drew(&app, &format!("of {}", thousands(matching))), "the status bar counts the same");
    assert!(bar_shown(&app));

    // Clear brings the whole table back, and the bar and panel go with the filter.
    flip_panel(&mut app);
    app.get_by_role_and_label(Role::Button, "Clear").click();
    app.run_ok();
    settle(&mut app);
    assert!(!bar_shown(&app));
    assert!(drew(&app, "table · 2,000 rows"));
    assert_eq!(numbers(&column(&app, ID))[..3], [1.0, 2.0, 3.0]);
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[test]
fn picked_conditions_write_the_bar_and_wait_for_apply() {
    let (_fx, db, mut app) = customers(500);
    flip_panel(&mut app);

    // The first column, by a number, at first.
    app.get_by_label("Value").focus();
    app.run_ok();
    app.event(Event::Text("10".into()));
    app.run_ok();
    assert_eq!(field_value(&app, "WHERE"), "id = 10");
    assert!(drew(&app, "↩ to run"));
    assert!(drew(&app, "table · 500 rows"), "not run yet");

    // Another column, with what suits it.
    app.get_by_role_and_label(Role::Button, "Add a condition").click();
    app.run_ok();
    assert!(
        app.query_by_role_and_label(Role::RadioButton, "Match all").is_some(),
        "appears at the second row"
    );
    let second = app.query_all_by_label("Column").nth(1).unwrap();
    second.click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "plan").click();
    app.run_ok();
    let values: Vec<_> = app.query_all_by_label("Value").collect();
    assert_eq!(values.len(), 2);
    values[1].focus();
    app.run_ok();
    app.event(Event::Text("scale".into()));
    app.run_ok();
    assert_eq!(field_value(&app, "WHERE"), "id = 10 AND plan = 'scale'");

    // Match any joins them differently.
    app.get_by_role_and_label(Role::RadioButton, "Match any").click();
    app.run_ok();
    assert_eq!(field_value(&app, "WHERE"), "id = 10 OR plan = 'scale'");

    // Apply runs it and closes the panel; the bar stays with the filter.
    app.get_by_role_and_label(Role::Button, "Apply").click();
    app.run_ok();
    settle(&mut app);
    assert!(!drew(&app, "PICK CONDITIONS"));
    assert!(bar_shown(&app));
    assert!(!drew(&app, "↩ to run"));
    let expected = count_in(&db, "id = 10 OR plan = 'scale'");
    wait_drew(&mut app, &format!("{} of 500 rows match", thousands(expected)));
    assert!(numbers(&column(&app, ID)).contains(&10.0));
}

#[test]
fn the_rows_read_the_bar_back_or_say_they_cant() {
    let (_fx, _db, mut app) = customers(50);
    run_filter(&mut app, "plan = 'scale' AND mrr > 100");
    flip_panel(&mut app);
    assert_eq!(app.query_all_by_label("Value").count(), 2);
    assert_eq!(
        app.query_all_by_label("Value").nth(1).unwrap().accesskit_node().value().as_deref(),
        Some("100"),
        "the second row holds what the bar says"
    );

    set_field(&mut app, "WHERE", "(plan = 'scale' OR mrr > 100) AND lower(name) LIKE '%a%'");
    assert!(drew(&app, "more than rows can show"));
    assert_eq!(app.query_all_by_label("Value").count(), 0);

    // Starting over leaves the bar empty, ready for rows.
    app.get_by_role_and_label(Role::Button, "Start over with rows").click();
    app.run_ok();
    assert_eq!(app.query_all_by_label("Value").count(), 1);
    assert_eq!(field_value(&app, "WHERE"), "");
}

#[test]
fn the_filter_s_count_shows_on_the_button_and_a_complex_one_shows_none() {
    let (_fx, _db, mut app) = customers(50);
    run_filter(&mut app, "plan = 'scale' AND mrr > 100");
    let button = app.get_by_role_and_label(Role::Button, "Where").rect();
    let badge = painted(&app).into_iter().any(|(t, _, r)| t == "2" && button.contains(r.center()));
    assert!(badge, "two conditions");

    run_filter(&mut app, "lower(plan) = 'scale'");
    let button = app.get_by_role_and_label(Role::Button, "Where").rect();
    assert!(!painted(&app).iter().any(|(t, _, r)| t.parse::<u32>().is_ok() && button.contains(r.center())));
}

#[test]
fn escape_takes_the_bar_back_to_what_s_running() {
    let (_fx, _db, mut app) = customers(50);
    run_filter(&mut app, "plan = 'scale'");
    set_field(&mut app, "WHERE", "plan = 'growth'");
    assert!(drew(&app, "↩ to run"));
    app.key_press(Key::Escape);
    app.run_ok();
    assert_eq!(field_value(&app, "WHERE"), "plan = 'scale'");
    assert!(!drew(&app, "↩ to run"));
}

#[test]
fn what_cant_run_says_so_and_the_rows_stay() {
    let (_fx, _db, mut app) = customers(50);
    let before = column(&app, ID);
    flip_panel(&mut app);

    // Caught before it goes anywhere.
    set_field(&mut app, "WHERE", "1 = 1; DROP TABLE customers");
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(drew(&app, "can't contain \";\""));
    assert!(drew(&app, "PICK CONDITIONS"), "the panel stays for it to be fixed");

    // The server's own words for the rest.
    set_field(&mut app, "WHERE", "nope = 1");
    assert!(!drew(&app, "can't contain"), "typing clears the complaint");
    app.key_press(Key::Enter);
    app.run_ok();
    wait_drew(&mut app, "no such column: nope");
    assert!(drew(&app, "Still showing the last results."));
    assert_eq!(column(&app, ID)[..3], before[..3]);
    assert!(drew(&app, "table · 50 rows"));

    set_field(&mut app, "WHERE", "plan = 'scale'");
    assert!(!drew(&app, "no such column"));
    app.key_press(Key::Enter);
    app.run_ok();
    settle(&mut app);
    assert!(!drew(&app, "Still showing"));
}

#[test]
fn no_rows_is_a_filter_not_an_empty_table() {
    let (_fx, _db, mut app) = customers(50);
    run_filter(&mut app, "plan = 'enterprise'");
    wait_drew(&mut app, "0 of 50 rows match");
    assert!(bar_shown(&app));
    set_field(&mut app, "WHERE", "");
    app.key_press(Key::Enter);
    app.run_ok();
    settle(&mut app);
    assert!(drew(&app, "table · 50 rows"));
}

#[test]
fn a_header_writes_the_order_by_and_the_arrows_read_it() {
    let (_fx, _db, mut app) = customers(200);
    // A sort alone leaves the bar away: the arrow says so.
    app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
    app.run_ok();
    settle(&mut app);
    assert!(!bar_shown(&app));
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Ascending));

    // There, with a filter: what the header wrote.
    run_filter(&mut app, "plan = 'scale'");
    assert_eq!(field_value(&app, "ORDER BY"), "mrr ASC");
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Ascending));
    assert!(numbers(&column(&app, MRR)).is_sorted());

    // Typed, it runs as written; a header click takes it back to one column.
    set_field(&mut app, "ORDER BY", "plan, mrr DESC");
    app.key_press(Key::Enter);
    app.run_ok();
    settle(&mut app);
    assert_eq!(sort_of(&app, "plan"), Some(SortDirection::Ascending));
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Descending));
    let mrr = numbers(&column(&app, MRR));
    assert!(mrr.windows(2).all(|w| w[0] >= w[1]), "{mrr:?}");

    // A header's click leaves a half-typed filter alone.
    set_field(&mut app, "WHERE", "half typed");
    app.get_by_role_and_label(Role::ColumnHeader, "id").click();
    app.run_ok();
    settle(&mut app);
    assert_eq!(field_value(&app, "ORDER BY"), "id ASC");
    assert_eq!(field_value(&app, "WHERE"), "half typed");
    assert!(column(&app, PLAN).iter().all(|plan| plan == "scale"), "the filter that ran still runs");
    assert_eq!(sort_of(&app, "mrr"), None);
}

#[test]
fn an_order_by_typed_with_no_filter_goes_with_the_bar() {
    let (_fx, _db, mut app) = customers(50);
    flip_panel(&mut app);
    set_field(&mut app, "ORDER BY", "mrr DESC");
    assert!(drew(&app, "↩ to run"));
    app.get_by_role_and_label(Role::Button, "Close").click();
    app.run_ok();
    assert!(!bar_shown(&app));
    assert_eq!(sort_of(&app, "mrr"), None);
    flip_panel(&mut app);
    assert_eq!(field_value(&app, "ORDER BY"), "");

    // Run, it stays as a sort after the bar's gone.
    set_field(&mut app, "ORDER BY", "mrr DESC");
    app.key_press(Key::Enter);
    app.run_ok();
    settle(&mut app);
    assert!(!bar_shown(&app));
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Descending));
}

#[test]
fn clearing_the_filter_leaves_the_sort_and_the_other_way_round() {
    let (_fx, _db, mut app) = customers(50);
    app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
    app.run_ok();
    settle(&mut app);
    run_filter(&mut app, "plan = 'scale'");

    app.get_by_role_and_label(Role::Button, "Clear the sort").click();
    app.run_ok();
    settle(&mut app);
    assert_eq!(sort_of(&app, "mrr"), None);
    assert_eq!(field_value(&app, "WHERE"), "plan = 'scale'");

    app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
    app.run_ok();
    settle(&mut app);
    app.get_by_role_and_label(Role::Button, "Clear the filter").click();
    app.run_ok();
    settle(&mut app);
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Ascending));
    assert!(drew(&app, "table · 50 rows"));
}

#[test]
fn right_clicking_a_value_filters_by_it() {
    let (_fx, _db, mut app) = customers(50);
    let plan = column(&app, PLAN)[0].clone();
    let cells = painted(&app);
    let grid = app.get_by_role_and_label(Role::Grid, "customers").rect();
    let at = cells.iter().find(|(t, _, r)| *t == plan && grid.contains(r.center())).unwrap().2.center();
    app.event(Event::PointerMoved(at));
    app.run_ok();
    for pressed in [true, false] {
        let button = egui::PointerButton::Secondary;
        app.event(Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
    }
    app.run_ok();
    // The values wait in a submenu, so the menu stays short.
    let condition = format!("plan = '{plan}'");
    assert!(app.query_by_role_and_label(Role::Button, &condition).is_none());
    app.get_by_role_and_label(Role::Button, "Filter").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, &condition).click();
    app.run_ok();
    settle(&mut app);
    assert_eq!(field_value(&app, "WHERE"), format!("plan = '{plan}'"));
    assert!(column(&app, PLAN).iter().all(|p| *p == plan));
}

/// With the mouse, as it's used: hovering opens the submenu, a click in it
/// filters and closes both menus.
#[test]
fn the_filter_submenu_opens_on_hover_and_a_click_filters() {
    let (_fx, _db, mut app) = customers(50);
    let plan = column(&app, PLAN)[0].clone();
    let cells = painted(&app);
    let grid = app.get_by_role_and_label(Role::Grid, "customers").rect();
    let at = cells.iter().find(|(t, _, r)| *t == plan && grid.contains(r.center())).unwrap().2.center();
    app.event(Event::PointerMoved(at));
    app.run_ok();
    for pressed in [true, false] {
        let button = egui::PointerButton::Secondary;
        app.event(Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
    }
    app.run_ok();
    let condition = format!("plan = '{plan}'");
    assert!(!drew(&app, &condition), "the values wait until asked for");

    let filter = app.get_by_role_and_label(Role::Button, "Filter").rect().center();
    app.event(Event::PointerMoved(filter));
    app.run_ok();
    assert!(drew(&app, &condition), "hovering opens the submenu");

    let value = app.get_by_role_and_label(Role::Button, &condition).rect().center();
    app.event(Event::PointerMoved(value));
    app.run_ok();
    assert!(drew(&app, &condition), "it stays open on the way there");
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        app.event(Event::PointerButton { pos: value, button, pressed, modifiers: Modifiers::NONE });
        app.step();
    }
    app.run_ok();
    settle(&mut app);
    assert_eq!(field_value(&app, "WHERE"), condition);
    assert!(column(&app, PLAN).iter().all(|p| *p == plan));
    assert!(app.query_by_role_and_label(Role::Button, "Filter").is_none(), "both menus closed");
    assert!(app.query_by_role_and_label(Role::Button, "Set to NULL").is_none(), "both menus closed");
}

#[test]
fn a_filter_s_rows_have_pages_of_their_own() {
    let (_fx, db, mut app) = customers(5_000);
    let matching = count_in(&db, "plan = 'starter'");
    assert!(matching > 1_000, "{matching}");
    // On page 2 of the table.
    app.key_press_modifiers(Modifiers::COMMAND, Key::CloseBracket);
    app.run_ok();
    settle(&mut app);
    // A filter starts at its first page, with as many as it needs.
    run_filter(&mut app, "plan = 'starter'");
    wait_drew(&mut app, &format!("{} of 5,000 rows match", thousands(matching)));
    assert!(drew(&app, &format!("of {}", matching.div_ceil(1_000))), "pages of the filter's rows");
    assert!(drew(&app, &format!("rows 1–1,000 of {}", thousands(matching))));
    app.key_press_modifiers(Modifiers::COMMAND, Key::CloseBracket);
    app.run_ok();
    settle(&mut app);
    assert!(drew(&app, &format!("rows 1,001–2,000 of {}", thousands(matching))));
    assert!(column(&app, PLAN).iter().all(|plan| plan == "starter"));
}

#[test]
fn a_commit_counts_a_filter_s_rows_and_the_table_s_again() {
    let (_fx, db, mut app) = customers(200);
    let matching = count_in(&db, "plan = 'scale'");
    run_filter(&mut app, "plan = 'scale'");
    wait_drew(&mut app, &format!("{} of 200 rows match", thousands(matching)));

    // Delete the first row shown.
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Backspace);
    app.run_ok();
    wait_until(&mut app, "the staged delete", |a| a.state().workspace.as_ref().unwrap().staged_edits() > 0);
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.run_ok();
    wait_drew(&mut app, "Committed");
    wait_drew(&mut app, &format!("{} of 199 rows match", thousands(matching - 1)));
}

/// Holds a lock on a SQLite file that makes other connections' reads wait.
struct Locked {
    runtime: tokio::runtime::Runtime,
    connection: sqlx::SqliteConnection,
}

impl Locked {
    fn new(db: &std::path::Path) -> Self {
        use sqlx::Connection as _;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut connection =
            runtime.block_on(sqlx::SqliteConnection::connect(&format!("sqlite:{}", db.display()))).unwrap();
        runtime.block_on(sqlx::raw_sql("BEGIN EXCLUSIVE").execute(&mut connection)).unwrap();
        Self { runtime, connection }
    }

    fn release(mut self) {
        self.runtime.block_on(sqlx::raw_sql("COMMIT").execute(&mut self.connection)).unwrap();
    }
}

#[test]
fn stop_leaves_a_slow_filter_in_the_bar_to_change() {
    let (_fx, db, mut app) = customers(200);
    flip_panel(&mut app);
    set_field(&mut app, "WHERE", "plan = 'scale'");
    let lock = Locked::new(&db);
    app.key_press(Key::Enter);
    wait_drew(&mut app, "Filtering");
    assert!(app.state().stats().waiting);

    app.get_by_role_and_label(Role::Button, "Stop").click();
    app.step();
    app.step();
    app.step();
    assert!(!app.state().stats().waiting);
    assert!(drew(&app, "table · 200 rows"), "the whole table, as before");
    assert_eq!(field_value(&app, "WHERE"), "plan = 'scale'");
    assert!(drew(&app, "↩ to run"));
    lock.release();
    settle(&mut app);
    assert!(drew(&app, "table · 200 rows"), "its late answer changes nothing");
}

#[test]
fn a_view_filters_too() {
    let (_fx, _db, mut app) = customers(200);
    double_click(&mut app, Role::ListBoxOption, "scale_customers");
    wait_until(&mut app, "its rows", |a| a.query_by_role_and_label(Role::Grid, "scale_customers").is_some());
    settle(&mut app);
    assert!(app.query_by_role_and_label(Role::Button, "Insert").is_none());
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    set_field(&mut app, "WHERE", "mrr > 300");
    app.key_press(Key::Enter);
    app.run_ok();
    settle(&mut app);
    wait_drew(&mut app, "rows match");
}

#[test]
fn structure_has_no_filters_and_a_filter_keeps_while_it_s_up() {
    let (_fx, _db, mut app) = customers(50);
    run_filter(&mut app, "plan = 'scale'");
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    app.run_ok();
    wait_until(&mut app, "the structure", |a| a.query_by_role_and_label(Role::Code, "DDL").is_some());
    assert!(app.query_by_role_and_label(Role::Button, "Where").is_none());
    assert!(!bar_shown(&app));
    app.get_by_role_and_label(Role::RadioButton, "Data").click();
    app.run_ok();
    assert_eq!(field_value(&app, "WHERE"), "plan = 'scale'");
    assert!(column(&app, PLAN).iter().all(|plan| plan == "scale"));
}

#[test]
fn render_filters() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 2_000);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1200.0, 700.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        double_click(&mut app, Role::ListBoxOption, "customers");
        wait_until(&mut app, "its rows", |a| a.state().stats().cache.rows > 0);
        app.run_ok();
        let run = |app: &mut WorkspaceApp, label: &str, text: &str| {
            set_field(app, label, text);
            app.key_press(Key::Enter);
            app.run_ok();
            settle(app);
        };
        flip_panel(&mut app);
        run(&mut app, "ORDER BY", "mrr DESC");
        flip_panel(&mut app);
        run(&mut app, "WHERE", "plan = 'scale' AND mrr > 300");
        wait_drew(&mut app, "rows match");
        app.render().unwrap().save(out.join(format!("filters-running-{name}.png"))).unwrap();
        flip_panel(&mut app);
        app.render().unwrap().save(out.join(format!("filters-panel-{name}.png"))).unwrap();
        set_field(&mut app, "WHERE", "nope = 1");
        app.key_press(Key::Enter);
        wait_drew(&mut app, "no such column");
        app.render().unwrap().save(out.join(format!("filters-error-{name}.png"))).unwrap();
    }
}

/// A quick tap: press and release in one frame, as a trackpad or a slow frame
/// gives them. The press raises the panel while the click opens the dropdown.
fn tap_at(app: &mut WorkspaceApp, pos: egui::Pos2) {
    app.event(Event::PointerMoved(pos));
    app.run_ok();
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        let event = Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        app.input_mut().events.push(event);
    }
    app.step();
    app.run_ok();
}

#[test]
fn a_dropdown_opens_over_the_panel_every_time() {
    let (_fx, _db, mut app) = customers(50);
    flip_panel(&mut app);
    let apply = app.get_by_role_and_label(Role::Button, "Apply").rect().center();
    let panel = app.ctx.layer_id_at(apply).unwrap();
    let condition = app.get_by_label("Condition").rect().center();
    // Beside "+", inside the panel, where nothing answers a click.
    let add = app.get_by_role_and_label(Role::Button, "Add a condition").rect();
    let blank = add.right_center() + egui::vec2(60.0, 0.0);

    for time in 1..=3 {
        tap_at(&mut app, condition);
        let item = app.get_by_role_and_label(Role::Button, "≠").rect().center();
        let top = app.ctx.layer_id_at(item).unwrap();
        assert_ne!(top, panel, "the panel covers the dropdown, opening it time {time}");
        // Closing it with a click in the panel is what raises the panel.
        tap_at(&mut app, blank);
        assert!(app.query_by_role_and_label(Role::Button, "≠").is_none());
    }
}

#[test]
fn the_bar_holds_still_when_it_has_something_to_run() {
    let (_fx, _db, mut app) = customers(50);
    run_filter(&mut app, "plan = 'scale'");
    let place = |a: &WorkspaceApp| {
        let order = a.get_by_role_and_label(Role::TextInput, "ORDER BY").rect();
        let clear = a.get_by_role_and_label(Role::Button, "Clear the filter").rect();
        (order.left(), clear.right())
    };
    let before = place(&app);
    assert!(!drew(&app, "↩ to run"));
    set_field(&mut app, "WHERE", "plan = 'growth'");
    assert!(drew(&app, "↩ to run"));
    assert_eq!(place(&app), before, "the ORDER BY and the × stay where they were");
}

/// A filter and a sort running, and something in the panel not run yet.
fn with_everything(app: &mut WorkspaceApp) {
    app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
    app.run_ok();
    settle(app);
    run_filter(app, "plan = 'scale' OR mrr > 100");
    flip_panel(app);
    assert_eq!(field_value(app, "ORDER BY"), "mrr ASC");
    assert_eq!(app.query_by_role_and_label(Role::RadioButton, "Match any").map(|_| ()), Some(()));
}

fn nothing_left(app: &WorkspaceApp) {
    assert!(drew(app, "table · 50 rows"));
    assert_eq!(sort_of(app, "mrr"), None);
    assert_eq!(numbers(&column(app, ID))[..3], [1.0, 2.0, 3.0]);
}

#[test]
fn reset_clears_everything_and_leaves_the_panel_open() {
    let (_fx, _db, mut app) = customers(50);
    with_everything(&mut app);
    app.get_by_role_and_label(Role::Button, "Reset").click();
    app.run_ok();
    settle(&mut app);
    assert!(drew(&app, "PICK CONDITIONS"), "the panel stays");
    assert_eq!(field_value(&app, "WHERE"), "");
    assert_eq!(field_value(&app, "ORDER BY"), "");
    assert_eq!(app.query_all_by_label("Value").count(), 1, "one row, empty");
    assert!(app.query_by_role_and_label(Role::RadioButton, "Match any").is_none());
    assert!(!drew(&app, "↩ to run"));
    // The rows behind it are the whole table's, in its own order.
    assert!(drew(&app, "table · 50 rows"));
    assert_eq!(sort_of(&app, "mrr"), None);
}

#[test]
fn clear_is_reset_and_close() {
    let (_fx, _db, mut app) = customers(50);
    with_everything(&mut app);
    app.get_by_role_and_label(Role::Button, "Clear").click();
    app.run_ok();
    settle(&mut app);
    assert!(!drew(&app, "PICK CONDITIONS"), "the panel's gone");
    assert!(!bar_shown(&app), "and the bar with it");
    nothing_left(&app);
    // Opened again, nothing's waiting there.
    flip_panel(&mut app);
    assert_eq!(field_value(&app, "WHERE"), "");
    assert_eq!(field_value(&app, "ORDER BY"), "");
}

#[test]
fn the_x_closes_and_changes_nothing() {
    let (_fx, _db, mut app) = customers(50);
    with_everything(&mut app);
    // At the panel's top right, over the rows' own ×s.
    let close = app.get_by_role_and_label(Role::Button, "Close").rect();
    let apply = app.get_by_role_and_label(Role::Button, "Apply").rect();
    let reset = app.get_by_role_and_label(Role::Button, "Reset").rect();
    assert!(close.bottom() < app.query_all_by_label("Value").next().unwrap().rect().top(), "{close:?}");
    assert!((close.right() - apply.right()).abs() < 2.0, "{close:?} against {apply:?}");
    assert!(reset.right() <= apply.left(), "Reset beside Apply: {reset:?} then {apply:?}");

    app.get_by_role_and_label(Role::Button, "Close").click();
    app.run_ok();
    assert!(!drew(&app, "PICK CONDITIONS"));
    assert_eq!(field_value(&app, "WHERE"), "plan = 'scale' OR mrr > 100", "the filter still runs");
    assert_eq!(field_value(&app, "ORDER BY"), "mrr ASC");
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Ascending));
}

#[test]
fn the_add_button_sits_beside_its_heading_with_no_row_of_its_own() {
    let (_fx, _db, mut app) = customers(50);
    flip_panel(&mut app);
    let heading = painted(&app).into_iter().find(|(t, ..)| t == "PICK CONDITIONS").unwrap().2;
    let add = app.get_by_role_and_label(Role::Button, "Add a condition").rect();
    let value = app.get_by_label("Value").rect();
    assert!(add.left() >= heading.right() && add.left() - heading.right() < 16.0, "{heading:?} then {add:?}");
    assert!((add.center().y - heading.center().y).abs() < 2.0, "{heading:?} beside {add:?}");
    assert!(add.bottom() < value.top(), "{add:?} over {value:?}");
    // Nothing's under the last row but the panel's own foot.
    let reset = app.get_by_role_and_label(Role::Button, "Reset").rect();
    assert!(reset.top() - value.bottom() < 40.0, "{value:?} then {reset:?}");

    // It adds a row, ready to type in.
    app.get_by_role_and_label(Role::Button, "Add a condition").click();
    app.run_ok();
    assert_eq!(app.query_all_by_label("Value").count(), 2);
    app.event(Event::Text("7".into()));
    app.run_ok();
    assert_eq!(field_value(&app, "WHERE"), "id = 7");

    // With a filter too much for rows, there are none to add to.
    set_field(&mut app, "WHERE", "lower(plan) = 'x'");
    assert!(drew(&app, "more than rows can show"));
    assert!(app.query_by_role_and_label(Role::Button, "Add a condition").is_none());
}
