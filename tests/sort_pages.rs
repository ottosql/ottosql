//! Sorting by a column's header and moving through a table a page at a time
//! (WS-4, proposal 18), over SQLite files; PostgreSQL's and MySQL's own
//! behaviour is in `live_workspace.rs` and `live_servers.rs`.

mod common;

use std::path::PathBuf;

use common::*;
use egui::accesskit::SortDirection;
use egui::{Event, Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::model::Environment;
use ottosql::settings::{self, RowLimit};

/// A workspace over a sample database with `customers` rows, on its `customers` table.
fn customers(rows: u64) -> (Fixture, PathBuf, WorkspaceApp) {
    let (fx, db, mut app) = sample(rows);
    open(&mut app, "customers");
    (fx, db, app)
}

fn sample(rows: u64) -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, rows);
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
    (fx, db, app)
}

/// Opens a table, with its rows and its structure read: editing wants both.
fn open(app: &mut WorkspaceApp, table: &str) {
    double_click(app, Role::ListBoxOption, table);
    wait_until(app, "its rows", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, table).is_some() && s.cache.rows > 0 && s.cache.loading == 0
    });
    app.run_ok();
}

/// Waits for whatever was asked for to be on screen.
fn settle(app: &mut WorkspaceApp) {
    wait_until(app, "the rows", |a| {
        let s = a.state().stats();
        !s.waiting && s.cache.loading == 0
    });
    app.run_ok();
}

fn click_header(app: &mut WorkspaceApp, column: &str) {
    app.get_by_role_and_label(Role::ColumnHeader, column).click();
    app.run_ok();
    settle(app);
}

fn sort_of(app: &WorkspaceApp, column: &str) -> Option<SortDirection> {
    app.get_by_role_and_label(Role::ColumnHeader, column).accesskit_node().sort_direction()
}

/// What the grid drew, row by row: the row's number, then its values, left to right.
fn rows_drawn(app: &WorkspaceApp, table: &str) -> Vec<Vec<String>> {
    let grid = app.get_by_role_and_label(Role::Grid, table).rect();
    let top = grid.top() + 30.0;
    let mut cells: Vec<_> = painted(app)
        .into_iter()
        .filter(|(text, _, r)| {
            // Stop is in the note over the rows, not one of them.
            !text.is_empty()
                && text != "Stop"
                && r.center().y > top
                && grid.contains(r.center())
                && r.center().y < grid.bottom()
        })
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

/// A column of what the grid drew, by its place in the row (0 is the row's number).
fn column(app: &WorkspaceApp, table: &str, at: usize) -> Vec<String> {
    rows_drawn(app, table)
        .into_iter()
        .filter_map(|mut row| (at < row.len()).then(|| row.swap_remove(at)))
        .collect()
}

/// The sample's customers: number, id, email, name, plan, country, signed_up, mrr.
const ID: usize = 1;
const EMAIL: usize = 2;
const MRR: usize = 7;

fn numbers(values: &[String]) -> Vec<f64> {
    values.iter().map(|v| v.parse().unwrap_or_else(|_| panic!("{v} in {values:?}"))).collect()
}

fn pick_page_size(app: &mut WorkspaceApp, label: &str) {
    app.get_by_label("Rows per page").click();
    app.run_ok();
    app.query_all_by_label(label).last().expect(label).click();
    app.run_ok();
    settle(app);
}

fn next_page(app: &mut WorkspaceApp) {
    app.get_by_role_and_label(Role::Button, "Next page").click();
    app.run_ok();
    settle(app);
}

fn go_to_page(app: &mut WorkspaceApp, page: &str) {
    app.get_by_role_and_label(Role::TextInput, "Page").click();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text(page.into()));
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    settle(app);
}

fn disabled(app: &WorkspaceApp, label: &str) -> bool {
    app.get_by_role_and_label(Role::Button, label).accesskit_node().is_disabled()
}

#[test]
fn a_header_sorts_ascending_then_descending_then_not_at_all() {
    let (_fx, _db, mut app) = customers(5_000);
    let unsorted = numbers(&column(&app, "customers", ID));
    assert_eq!(unsorted[..3], [1.0, 2.0, 3.0]);
    assert_eq!(sort_of(&app, "mrr"), None);

    click_header(&mut app, "mrr");
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Ascending));
    let up = numbers(&column(&app, "customers", MRR));
    assert!(up.is_sorted(), "as numbers, not text: {up:?}");
    assert!(numbers(&column(&app, "customers", ID))[..3] != [1.0, 2.0, 3.0], "the rows themselves moved");
    // The rows are numbered by where they now are.
    assert_eq!(column(&app, "customers", 0)[..2], ["1", "2"]);

    click_header(&mut app, "mrr");
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Descending));
    let down = numbers(&column(&app, "customers", MRR));
    assert!(down.is_sorted_by(|a, b| a >= b), "{down:?}");

    click_header(&mut app, "mrr");
    assert_eq!(sort_of(&app, "mrr"), None);
    assert_eq!(numbers(&column(&app, "customers", ID))[..3], [1.0, 2.0, 3.0]);
}

#[test]
fn another_column_takes_the_sort_over() {
    let (_fx, _db, mut app) = customers(500);
    click_header(&mut app, "mrr");
    click_header(&mut app, "mrr");
    click_header(&mut app, "email");
    assert_eq!(sort_of(&app, "mrr"), None);
    assert_eq!(sort_of(&app, "email"), Some(SortDirection::Ascending), "it starts over, ascending");
    let emails = column(&app, "customers", EMAIL);
    assert!(emails.is_sorted(), "{emails:?}");
}

#[test]
fn rows_with_the_same_value_keep_the_key_s_order() {
    let (_fx, _db, mut app) = customers(1_000);
    // Many customers share a plan: within one, they run by id.
    click_header(&mut app, "plan");
    let ids = numbers(&column(&app, "customers", ID));
    assert!(ids.is_sorted(), "{ids:?}");
}

#[test]
fn the_pager_moves_through_the_table() {
    let (_fx, _db, mut app) = customers(5_000);
    let s = app.state().stats();
    assert_eq!((s.page, s.pages), (0, 5));
    assert_eq!(s.window, 0..1_000);
    assert!(disabled(&app, "Previous page"));
    assert!(!disabled(&app, "Next page"));

    next_page(&mut app);
    assert_eq!(app.state().stats().window, 1_000..2_000);
    // Numbers and values carry on from the page before.
    assert_eq!(column(&app, "customers", 0)[0], "1,001");
    assert_eq!(column(&app, "customers", ID)[0], "1001");
    assert!(!disabled(&app, "Previous page"));
    assert!(drew(&app, "rows 1,001–2,000 of 5,000"));

    go_to_page(&mut app, "5");
    assert_eq!(app.state().stats().window, 4_000..5_000);
    assert_eq!(column(&app, "customers", 0)[0], "4,001");
    assert!(disabled(&app, "Next page"));

    // Too far stops at the last page, and nonsense goes to the first.
    go_to_page(&mut app, "3");
    go_to_page(&mut app, "999");
    assert_eq!(app.state().stats().page, 4);
    go_to_page(&mut app, "abc");
    assert_eq!(app.state().stats().page, 0);
}

/// Whether the status bar's summary says this.
fn drew(app: &WorkspaceApp, text: &str) -> bool {
    painted(app).iter().any(|(t, ..)| t.contains(text))
}

#[test]
fn the_arrows_sit_around_the_page_number_and_hold_still() {
    let (_fx, _db, mut app) = customers(2_500);
    let place = |a: &WorkspaceApp, role, label: &str| a.get_by_role_and_label(role, label).rect();
    let word = |a: &WorkspaceApp, text: &str| {
        let status_bar = place(a, Role::Button, "Next page").center().y;
        painted(a)
            .into_iter()
            .find(|(t, _, r)| t == text && (r.center().y - status_bar).abs() < 8.0)
            .unwrap()
            .2
    };
    let previous = place(&app, Role::Button, "Previous page");
    let page = place(&app, Role::TextInput, "Page");
    let next = place(&app, Role::Button, "Next page");
    let (label, total, per_page) = (word(&app, "Page"), word(&app, "of 3"), word(&app, "per page"));

    // [rows] per page  Page [‹|1|›] of 3
    assert!(per_page.right() < label.left(), "{per_page:?} then {label:?}");
    assert!(label.right() < previous.left(), "{label:?} then {previous:?}");
    assert!((page.left() - previous.right()).abs() < 1.0, "joined: {previous:?} then {page:?}");
    assert!((next.left() - page.right()).abs() < 1.0, "joined: {page:?} then {next:?}");
    assert!(next.right() < total.left(), "{next:?} then {total:?}");

    // Turning the page leaves the arrows under the pointer.
    app.get_by_role_and_label(Role::Button, "Next page").click();
    app.run_ok();
    settle(&mut app);
    assert_eq!(place(&app, Role::Button, "Next page"), next);
    assert_eq!(place(&app, Role::Button, "Previous page"), previous);
    assert_eq!(
        app.get_by_role_and_label(Role::TextInput, "Page").accesskit_node().value().as_deref(),
        Some("2")
    );

    // The number can still be typed in.
    go_to_page(&mut app, "3");
    assert_eq!(numbers(&column(&app, "customers", ID))[0], 2_001.0);
    assert!(disabled(&app, "Next page"));
    assert!(!disabled(&app, "Previous page"));
}

#[test]
fn the_keys_turn_the_pages_and_stop_at_the_ends() {
    let (_fx, _db, mut app) = customers(2_500);
    let key = |app: &mut WorkspaceApp, key| {
        app.key_press_modifiers(Modifiers::COMMAND, key);
        app.run_ok();
        settle(app);
    };
    key(&mut app, Key::OpenBracket);
    assert_eq!(app.state().stats().page, 0, "there's nothing before the first");
    key(&mut app, Key::CloseBracket);
    assert_eq!(app.state().stats().page, 1);
    key(&mut app, Key::CloseBracket);
    key(&mut app, Key::CloseBracket);
    assert_eq!(app.state().stats().page, 2, "nor after the last");
    assert_eq!(app.state().stats().window, 2_000..2_500);
    key(&mut app, Key::OpenBracket);
    assert_eq!(app.state().stats().page, 1);
}

#[test]
fn a_new_page_starts_at_its_top_and_a_sort_on_the_first() {
    let (_fx, _db, mut app) = customers(5_000);
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowDown);
    wait_until(&mut app, "the page's last rows", |a| a.state().stats().visible.contains(&999));

    next_page(&mut app);
    assert_eq!(app.state().stats().visible.start, 0);

    go_to_page(&mut app, "3");
    click_header(&mut app, "name");
    let s = app.state().stats();
    assert_eq!((s.page, s.window.start), (0, 0));
}

#[test]
fn going_back_to_a_page_needs_no_fetch() {
    let (_fx, _db, mut app) = customers(3_000);
    next_page(&mut app);
    let fetched = app.state().stats().last_page;
    assert!(fetched.is_some());
    app.get_by_role_and_label(Role::Button, "Previous page").click();
    app.step();
    // There at once: nothing awaited, and nothing on its way.
    let s = app.state().stats();
    assert_eq!((s.page, s.waiting, s.cache.loading), (0, false, 0));
    assert_eq!(column(&app, "customers", ID)[0], "1");
}

#[test]
fn the_page_size_is_picked_remembered_and_keeps_you_near_the_same_rows() {
    let (_fx, _db, mut app) = customers(5_000);
    go_to_page(&mut app, "3");
    assert_eq!(app.state().stats().window, 2_000..3_000);

    pick_page_size(&mut app, "100 rows");
    let s = app.state().stats();
    assert_eq!(s.window, 2_000..2_100, "the same first row");
    assert_eq!((s.page, s.pages), (20, 50));
    assert_eq!(column(&app, "customers", 0)[0], "2,001");

    // New tabs start with the last one picked.
    assert_eq!(settings::running(&app.ctx).page_size, RowLimit(Some(100)));
    open(&mut app, "plans");
    assert!(drew(&app, "100 rows"), "the plans tab starts at the last size picked");

    // Each tab keeps its own, and its own page.
    pick_page_size(&mut app, "500 rows");
    app.get_by_role_and_label(Role::Tab, "customers").click();
    app.run_ok();
    settle(&mut app);
    assert_eq!(app.state().stats().window, 2_000..2_100);
}

#[test]
fn every_page_size_is_offered_with_1_000_to_start_with() {
    assert_eq!(settings::Running::default().page_size, RowLimit(Some(1_000)));
    let (_fx, _db, mut app) = customers(10);
    app.get_by_label("Rows per page").click();
    app.run_ok();
    for label in
        ["100 rows", "500 rows", "5,000 rows", "10,000 rows", "50,000 rows", "100,000 rows", "No limit"]
    {
        assert!(app.query_by_label(label).is_some(), "{label}");
    }
}

#[test]
fn with_no_limit_the_rows_scroll_without_pages() {
    let (_fx, _db, mut app) = customers(5_000);
    go_to_page(&mut app, "3");
    pick_page_size(&mut app, "No limit");
    assert_eq!(app.state().stats().window, 0..5_000);
    assert_eq!(column(&app, "customers", 0)[0], "1");
    assert!(app.query_by_role_and_label(Role::Button, "Next page").is_none());
    assert!(app.query_by_role_and_label(Role::TextInput, "Page").is_none());
    assert!(!drew(&app, "per page"));

    // All the way down, fetching as it goes, with memory kept flat.
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowDown);
    wait_until(&mut app, "the very last rows", |a| {
        let s = a.state().stats();
        s.visible.contains(&4_999) && s.cache.loading == 0
    });
    assert!(app.state().stats().cache.rows <= 8_000);
    assert_eq!(column(&app, "customers", ID).last().unwrap(), "5000");

    // The keys have no pages to turn.
    app.key_press_modifiers(Modifiers::COMMAND, Key::CloseBracket);
    app.run_ok();
    assert_eq!(app.state().stats().page, 0);

    // A sort still works, and a page size picks up near where you'd scrolled to.
    click_header(&mut app, "mrr");
    assert!(numbers(&column(&app, "customers", MRR)).is_sorted());
    click_header(&mut app, "mrr");
    click_header(&mut app, "mrr");
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowDown);
    wait_until(&mut app, "the very last rows", |a| a.state().stats().visible.contains(&4_999));
    settle(&mut app);
    pick_page_size(&mut app, "1,000 rows");
    assert_eq!(app.state().stats().page, 4);
}

#[test]
fn a_page_past_the_grid_s_own_rows_still_edits_the_right_ones() {
    let (_fx, db, mut app) = customers(2_500);
    next_page(&mut app);

    // The first row here is the table's 1,001st.
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    app.key_press(Key::ArrowRight); // email
    app.key_press(Key::Enter);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("page.two@example.com".into()));
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().staged_edits(), 1);

    // The second: deleted by its own key.
    app.key_press(Key::Escape);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press(Key::ArrowDown);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Backspace);
    app.run_ok();
    app.run_ok();

    // It keeps through a sort and a move to another page.
    go_to_page(&mut app, "1");
    click_header(&mut app, "name");
    click_header(&mut app, "name");
    click_header(&mut app, "name");
    go_to_page(&mut app, "2");
    assert_eq!(column(&app, "customers", EMAIL)[0], "page.two@example.com");

    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.run_ok();
    wait_for(&mut app, "Committed");
    assert_eq!(
        sqlite_column(&db, "SELECT email FROM customers WHERE id = 1001"),
        [Some("page.two@example.com".to_owned())]
    );
    assert_eq!(
        sqlite_column(&db, "SELECT email FROM customers WHERE id = 1002"),
        Vec::<Option<String>>::new()
    );
    assert_eq!(sqlite_column(&db, "SELECT CAST(count(*) AS TEXT) FROM customers"), [Some("2499".to_owned())]);
}

#[test]
fn duplicating_on_a_later_page_copies_that_page_s_row() {
    let (_fx, _db, mut app) = customers(2_500);
    next_page(&mut app);
    let names = column(&app, "customers", 3);
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    app.key_press(Key::ArrowDown);
    app.key_press(Key::ArrowDown);
    app.key_press_modifiers(Modifiers::COMMAND, Key::D);
    app.run_ok();
    wait_until(&mut app, "the copy", |a| a.state().workspace.as_ref().unwrap().staged_edits() > 0);
    app.run_ok();
    let first = rows_drawn(&app, "customers").remove(0);
    assert_eq!(first[0], "+");
    assert!(first.contains(&names[2]), "{first:?} should have {}", names[2]);
}

#[test]
fn a_null_on_a_later_page_stays_or_goes_empty_on_its_own_row() {
    let (_fx, db, mut app) = sample(2_500);
    sqlite_run(&db, "UPDATE customers SET notes = NULL WHERE id IN (1500, 1499)");
    open(&mut app, "customers");
    click_header(&mut app, "id");
    click_header(&mut app, "id");
    next_page(&mut app);

    // The page's first row, 1500: its notes' editor, left as it was.
    select_row(&mut app, 0);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowRight);
    app.key_press(Key::Enter);
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().staged_edits(), 0);

    // The second, 1499: set to empty from its menu.
    let email = sqlite_column(&db, "SELECT email FROM customers WHERE id = 1499").remove(0).unwrap();
    let cells = painted(&app);
    let y = cells.iter().find(|(t, ..)| *t == email).unwrap().2.center().y;
    let at = cells
        .iter()
        .filter(|(t, _, r)| t == "NULL" && (r.center().y - y).abs() < 6.0)
        .max_by(|a, b| a.2.left().total_cmp(&b.2.left()))
        .unwrap()
        .2
        .center();
    app.event(Event::PointerMoved(at));
    app.run_ok();
    for pressed in [true, false] {
        let button = egui::PointerButton::Secondary;
        app.event(Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
    }
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Set to empty").click();
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().staged_edits(), 1);

    commit(&mut app);
    assert_eq!(sqlite_column(&db, "SELECT notes FROM customers WHERE id = 1500"), [None]);
    assert_eq!(sqlite_column(&db, "SELECT notes FROM customers WHERE id = 1499"), [Some(String::new())]);
}

/// Selects a row of the page shown, by its place there.
fn select_row(app: &mut WorkspaceApp, row: usize) {
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    for _ in 0..row {
        app.key_press(Key::ArrowDown);
    }
    app.run_ok();
}

fn commit(app: &mut WorkspaceApp) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.run_ok();
    wait_for(app, "Committed");
}

#[test]
fn a_commit_that_deletes_rows_counts_them_again() {
    let (_fx, _db, mut app) = customers(2_001);
    assert_eq!(app.state().stats().pages, 3);
    assert!(drew(&app, "table · 2,001 rows"));

    select_row(&mut app, 1);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Backspace);
    app.run_ok();
    commit(&mut app);
    wait_until(&mut app, "the new count", |a| a.state().stats().rows == 2_000);
    app.run_ok();
    // Everywhere the number shows, and no empty page left to go to.
    assert_eq!(app.state().stats().pages, 2);
    assert!(drew(&app, "table · 2,000 rows"));
    assert!(drew(&app, "rows 1–1,000 of 2,000"));
    assert!(drew(&app, "of 2"));
}

#[test]
fn deleting_the_last_page_s_rows_lands_on_the_new_last_page() {
    let (_fx, _db, mut app) = customers(1_001);
    go_to_page(&mut app, "2");
    assert_eq!(app.state().stats().window, 1_000..1_001);

    select_row(&mut app, 0);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Backspace);
    app.run_ok();
    commit(&mut app);
    wait_until(&mut app, "the page before", |a| a.state().stats().rows == 1_000);
    settle(&mut app);
    let s = app.state().stats();
    assert_eq!((s.page, s.pages, s.window), (0, 1, 0..1_000));
    assert_eq!(column(&app, "customers", 0)[0], "1");
}

#[test]
fn a_commit_that_adds_a_row_can_reach_it() {
    let (_fx, _db, mut app) = customers(1_000);
    assert_eq!(app.state().stats().pages, 1);

    // A copy of the first row, with an email of its own.
    select_row(&mut app, 0);
    app.key_press_modifiers(Modifiers::COMMAND, Key::D);
    app.run_ok();
    select_row(&mut app, 0);
    app.key_press(Key::ArrowRight);
    app.key_press(Key::Enter);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("added@example.com".into()));
    app.key_press(Key::Enter);
    app.run_ok();
    commit(&mut app);
    wait_until(&mut app, "the new count", |a| a.state().stats().rows == 1_001);
    settle(&mut app);
    assert_eq!(app.state().stats().pages, 2);
    go_to_page(&mut app, "2");
    assert_eq!(column(&app, "customers", EMAIL)[0], "added@example.com");
}

#[test]
fn new_rows_stay_at_the_top_of_every_page() {
    let (_fx, _db, mut app) = customers(2_500);
    next_page(&mut app);
    app.get_by_role_and_label(Role::Button, "Insert").click();
    app.run_ok();
    assert_eq!(column(&app, "customers", 0)[0], "+");
    next_page(&mut app);
    let numbers = column(&app, "customers", 0);
    assert_eq!(numbers[..2], ["+", "2,001"]);
    assert_eq!(app.state().stats().window, 2_000..2_500);
}

#[test]
fn the_newest_request_wins() {
    let (_fx, _db, mut app) = customers(5_000);
    // Asked for one after the other, with no time for the first to come.
    app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
    app.step();
    app.get_by_role_and_label(Role::ColumnHeader, "email").click();
    app.run_ok();
    settle(&mut app);
    assert_eq!(sort_of(&app, "mrr"), None);
    assert_eq!(sort_of(&app, "email"), Some(SortDirection::Ascending));
    assert!(column(&app, "customers", EMAIL).is_sorted());

    // And pages asked for in a row add up.
    app.key_press_modifiers(Modifiers::COMMAND, Key::CloseBracket);
    app.key_press_modifiers(Modifiers::COMMAND, Key::CloseBracket);
    app.run_ok();
    settle(&mut app);
    assert_eq!(app.state().stats().page, 2);
}

/// Holds a lock on a SQLite file that makes other connections' reads wait:
/// a slow query, on demand.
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

fn wait_for_note(app: &mut WorkspaceApp, note: &str) {
    for _ in 0..400 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        app.step();
        if drew(app, note) {
            return;
        }
    }
    panic!("no {note:?}");
}

#[test]
fn the_rows_stay_until_the_new_ones_come_and_the_last_asked_for_wins() {
    let (_fx, db, mut app) = customers(2_000);
    let lock = Locked::new(&db);

    app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
    wait_for_note(&mut app, "Sorting by mrr");
    // The arrow shows what was asked; the rows are still the old ones.
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Ascending));
    assert!(app.state().stats().waiting);
    assert_eq!(numbers(&column(&app, "customers", ID))[..3], [1.0, 2.0, 3.0]);

    // They can't be edited meanwhile: the edit would land on rows about to go.
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.step();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press(Key::Enter);
    app.step();
    app.step();
    assert!(drew(&app, "Other rows are on their way"));

    // Asking for something else replaces it.
    app.get_by_role_and_label(Role::ColumnHeader, "email").click();
    wait_for_note(&mut app, "Sorting by email");
    assert_eq!(sort_of(&app, "mrr"), None);
    assert_eq!(sort_of(&app, "email"), Some(SortDirection::Ascending));

    lock.release();
    settle(&mut app);
    assert!(!drew(&app, "Sorting by"));
    assert!(column(&app, "customers", EMAIL).is_sorted(), "only the last one asked for shows");
    assert_eq!(sort_of(&app, "email"), Some(SortDirection::Ascending));
}

#[test]
fn stop_gives_up_on_a_slow_sort_and_leaves_things_as_they_were() {
    let (_fx, db, mut app) = customers(2_000);
    let lock = Locked::new(&db);
    app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
    wait_for_note(&mut app, "Sorting by mrr");

    app.get_by_role_and_label(Role::Button, "Stop").click();
    app.step();
    app.step();
    app.step();
    assert!(!drew(&app, "Sorting by"));
    assert!(!app.state().stats().waiting, "editing's back");
    assert!(app.query_by_role_and_label(Role::Button, "Stop").is_none());
    assert_eq!(sort_of(&app, "mrr"), None, "the arrow goes back");
    assert_eq!(numbers(&column(&app, "customers", ID))[..3], [1.0, 2.0, 3.0]);
    assert!(drew(&app, "Stopped. These are the rows from before."));

    // Its late answer changes nothing, and the same sort can be asked for again.
    lock.release();
    settle(&mut app);
    assert_eq!(sort_of(&app, "mrr"), None);
    assert_eq!(numbers(&column(&app, "customers", ID))[..3], [1.0, 2.0, 3.0]);
    click_header(&mut app, "mrr");
    assert_eq!(sort_of(&app, "mrr"), Some(SortDirection::Ascending));
    assert!(numbers(&column(&app, "customers", MRR)).is_sorted());
}

#[test]
fn command_period_stops_a_slow_page_and_otherwise_does_nothing() {
    let (_fx, db, mut app) = customers(2_500);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Period);
    app.step();
    app.step();
    assert!(!drew(&app, "Stopped."), "nothing to stop");

    let lock = Locked::new(&db);
    app.key_press_modifiers(Modifiers::COMMAND, Key::CloseBracket);
    wait_for_note(&mut app, "Fetching page 2");
    app.key_press_modifiers(Modifiers::COMMAND, Key::Period);
    app.step();
    app.step();
    assert!(!app.state().stats().waiting);
    assert!(drew(&app, "Stopped."));
    assert_eq!(numbers(&column(&app, "customers", ID))[0], 1.0, "still on page 1");
    lock.release();
}

#[test]
fn an_answer_to_a_sort_given_up_on_is_dropped() {
    let (_fx, db, mut app) = customers(2_000);
    let lock = Locked::new(&db);

    // Ascending, descending and off, with neither answer in: back to the rows on screen.
    for _ in 0..3 {
        app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
        app.step();
        app.step();
    }
    assert!(!app.state().stats().waiting);
    assert_eq!(sort_of(&app, "mrr"), None);

    // Their answers come in anyway, and must not land in the rows shown.
    lock.release();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        app.step();
    }
    assert_eq!(numbers(&column(&app, "customers", ID))[..3], [1.0, 2.0, 3.0]);
}

#[test]
fn the_status_bar_leaves_out_the_frame_time() {
    let (_fx, _db, app) = customers(50);
    assert!(drew(&app, "fetched in"), "what it does say");
    assert!(!painted(&app).iter().any(|(t, ..)| t.starts_with("frame ")));
}

#[test]
fn rows_that_can_t_be_read_leave_the_ones_on_screen() {
    let (_fx, db, mut app) = customers(2_000);
    click_header(&mut app, "name");
    let shown = column(&app, "customers", ID);
    let lock = Locked::new(&db);

    // SQLite gives up on a locked file after a few seconds.
    app.get_by_role_and_label(Role::ColumnHeader, "mrr").click();
    app.step();
    app.step();
    assert!(app.state().stats().waiting);
    wait_until(&mut app, "the sort to fail", |a| !a.state().stats().waiting);
    app.run_ok();
    assert!(drew(&app, "locked"), "the server's message, in the status bar");
    assert!(app.query_by_role_and_label(Role::TextInput, "WHERE").is_none(), "with no bar brought up for it");
    assert_eq!(column(&app, "customers", ID), shown);
    // The header's back to how the rows are sorted.
    assert_eq!(sort_of(&app, "mrr"), None);
    assert_eq!(sort_of(&app, "name"), Some(SortDirection::Ascending));
    lock.release();

    click_header(&mut app, "mrr");
    assert!(numbers(&column(&app, "customers", MRR)).is_sorted());
}

#[test]
fn a_sort_keeps_when_the_table_is_read_again_unless_its_column_goes() {
    let (_fx, db, mut app) = customers(50);
    click_header(&mut app, "name");
    click_header(&mut app, "notes");
    assert_eq!(sort_of(&app, "notes"), Some(SortDirection::Ascending));

    // Drop the sorted column from the structure view.
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    wait_until(&mut app, "the structure", |a| {
        a.query_by_role_and_label(Role::Button, "Drop notes").is_some()
    });
    app.get_by_role_and_label(Role::Button, "Drop notes").click();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.run_ok();
    wait_for(&mut app, "Committed");
    assert!(
        sqlite_column(&db, "SELECT name FROM pragma_table_info('customers') WHERE name = 'notes'").is_empty()
    );

    // Its rows still read, in the key's order.
    app.get_by_role_and_label(Role::RadioButton, "Data").click();
    app.run_ok();
    wait_until(&mut app, "the rows again", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, "customers").is_some()
            && s.cache.rows > 0
            && s.cache.loading == 0
    });
    app.run_ok();
    assert_eq!(column(&app, "customers", ID)[0], "1");
    assert!(app.query_by_role_and_label(Role::ColumnHeader, "notes").is_none());
}

#[test]
fn query_results_don_t_sort_from_their_headers() {
    let (_fx, _db, mut app) = sample(10);
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    for ch in "select id, name from customers".chars() {
        app.event(Event::Text(ch.to_string()));
        app.step();
    }
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    wait_for(&mut app, "10 rows · ");
    app.run_ok();
    assert!(painted(&app).iter().any(|(t, ..)| t.starts_with("name")), "the results' headers are there");
    assert!(app.query_by_role(Role::ColumnHeader).is_none(), "and none of them sorts");
}

#[test]
fn render_a_slow_sort() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 2_000);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1300.0, 760.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        open(&mut app, "customers");
        let lock = Locked::new(&db);
        app.get_by_role_and_label(Role::ColumnHeader, "email").click();
        wait_for_note(&mut app, "Sorting by email");
        app.render().unwrap().save(out.join(format!("pages-slow-{name}.png"))).unwrap();
        lock.release();
    }
}

#[test]
fn render_sort_and_pages() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 50_000);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1300.0, 760.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        open(&mut app, "customers");
        app.run_ok();
        app.render().unwrap().save(out.join(format!("pages-first-{name}.png"))).unwrap();

        click_header(&mut app, "mrr");
        click_header(&mut app, "mrr");
        next_page(&mut app);
        next_page(&mut app);
        app.run_ok();
        app.render().unwrap().save(out.join(format!("pages-sorted-{name}.png"))).unwrap();

        pick_page_size(&mut app, "No limit");
        app.run_ok();
        app.render().unwrap().save(out.join(format!("pages-no-limit-{name}.png"))).unwrap();
    }
}
