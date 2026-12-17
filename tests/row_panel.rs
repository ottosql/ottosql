//! The row panel (WS-1, proposal 23): the row with the grid's cursor beside
//! the grid, one column under another, edited in place and staged as the
//! grid's edits are. Over the SQLite shop, whose file is read back after a commit.
//!
//! Set `OTTOSQL_RENDER_DIR=/some/dir` to also write PNGs of the panel.

mod common;

use std::path::PathBuf;

use common::*;
use egui::{Event, Key, Modifiers, OutputCommand, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::grid::Cell;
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

/// Opens a table and waits for its rows and its structure, which the panel's keys come from.
fn open(app: &mut WorkspaceApp, table: &str) {
    double_click(app, Role::ListBoxOption, table);
    wait_until(app, "the grid", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, table).is_some() && s.cache.rows > 0 && s.cache.loading == 0
    });
    for _ in 0..20 {
        app.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    app.run_ok();
}

/// Puts the panel away or brings it back, with ⌥⌘B.
fn flip(app: &mut WorkspaceApp) {
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT, Key::B);
    app.run_ok();
}

fn panel_open(app: &WorkspaceApp) -> bool {
    app.query_by_label("Filter columns").is_some()
}

/// Puts the grid's cursor on a cell, as clicking it would.
fn go(app: &mut WorkspaceApp, table: &str, row: usize, col: usize) {
    app.get_by_role_and_label(Role::Grid, table).focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    for _ in 0..row {
        app.key_press(Key::ArrowDown);
    }
    for _ in 0..col {
        app.key_press(Key::ArrowRight);
    }
    app.run_ok();
}

/// A value in the panel, which a click opens for typing.
fn value_of<'a>(app: &'a WorkspaceApp, column: &'a str) -> egui_kittest::Node<'a> {
    app.query_all_by_label(column)
        .find(|n| matches!(n.accesskit_node().role(), Role::Button | Role::Paragraph))
        .unwrap_or_else(|| panic!("no value for {column} in the row panel"))
}

/// What the panel shows for a column, as a screen reader hears it.
fn shown(app: &WorkspaceApp, column: &str) -> String {
    value_of(app, column).accesskit_node().value().unwrap_or_default().to_owned()
}

fn editor<'a>(app: &'a WorkspaceApp, column: &'a str) -> egui_kittest::Node<'a> {
    app.get_by_role_and_label(Role::MultilineTextInput, column)
}

fn staged(app: &WorkspaceApp) -> usize {
    app.state().workspace.as_ref().unwrap().staged_edits()
}

fn cursor(app: &WorkspaceApp) -> Option<Cell> {
    app.state().workspace.as_ref().unwrap().grid_cursor()
}

fn copied(app: &WorkspaceApp) -> Option<String> {
    app.output().platform_output.commands.iter().find_map(|c| match c {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn it_opens_per_tab_and_a_new_tab_starts_as_the_last_was_left() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    assert!(!panel_open(&app), "closed until asked for");
    assert!(app.query_by_label("Show row panel").is_some());
    flip(&mut app);
    assert!(panel_open(&app));
    assert!(app.query_by_label("Hide row panel").is_some());
    // No row yet: it says so.
    assert!(app.query_by_label("No row selected").is_some());

    // plans opens with it, as customers was left; put away there, it stays on customers.
    open(&mut app, "plans");
    assert!(panel_open(&app));
    app.get_by_label("Hide row panel").click();
    app.run_ok();
    for _ in 0..30 {
        app.step();
    }
    assert!(!panel_open(&app));
    app.get_by_role_and_label(Role::Tab, "customers").click();
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().active_tab(), Some("customers"));
    assert!(panel_open(&app));
}

#[test]
fn it_shows_the_row_with_the_grid_s_cursor_and_its_keys() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    flip(&mut app);
    go(&mut app, "customers", 1, 2);
    assert!(app.query_by_label("Row 2").is_some());
    assert_eq!(shown(&app, "email"), "alan@corp.io");
    // Trimmed by the shop's trigger as it went in.
    assert_eq!(shown(&app, "name"), "Alan Turing");
    assert_eq!(shown(&app, "notes"), "NULL");
    // Keys as Structure marks them.
    assert!(app.query_by_label("PK").is_some());
    assert!(app.query_by_role_and_label(Role::Link, "→ plans.name").is_some());
    // Filter columns narrows them by name.
    type_into(&mut app, "Filter columns", "SIGN");
    assert!(app.query_all_by_label("signed_up").any(|n| n.accesskit_node().role() == Role::Button));
    assert!(!app.query_all_by_label("email").any(|n| n.accesskit_node().role() == Role::Button));
}

#[test]
fn a_value_typed_in_is_staged_as_a_grid_edit_and_commits() {
    let (_fx, db, mut app) = shop();
    open(&mut app, "customers");
    flip(&mut app);
    go(&mut app, "customers", 0, 0);
    value_of(&app, "country").click();
    app.run_ok();
    // The click moved the grid's cursor to the column.
    assert_eq!(cursor(&app), Some(Cell { row: 0, col: 4 }));
    let box_ = editor(&app, "country");
    box_.focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("DE".into()));
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(staged(&app), 1);
    assert_eq!(shown(&app, "country"), "DE");
    // ⌘Z takes it back, as a grid edit's would be.
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    app.run_ok();
    assert_eq!(staged(&app), 0);
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    app.run_ok();
    assert_eq!(staged(&app), 1);
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Committed");
    assert_eq!(sqlite_column(&db, "SELECT country FROM customers WHERE id = 1"), [Some("DE".to_owned())]);
}

#[test]
fn tab_moves_on_shift_return_breaks_the_line_and_escape_puts_it_back() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    flip(&mut app);
    go(&mut app, "customers", 1, 0);
    value_of(&app, "country").click();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("FR".into()));
    app.key_press(Key::Tab);
    app.run_ok();
    assert_eq!(staged(&app), 1, "Tab stages it");
    // On to signed_up, the next column, now open for typing.
    assert!(app.query_by_role_and_label(Role::MultilineTextInput, "signed_up").is_some());
    app.key_press(Key::Escape);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::MultilineTextInput, "signed_up").is_none());
    assert_eq!(staged(&app), 1, "Esc changes nothing");

    // Down the panel: found by name first.
    type_into(&mut app, "Filter columns", "notes");
    value_of(&app, "notes").click();
    app.run_ok();
    app.event(Event::Text("first".into()));
    app.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    app.event(Event::Text("second".into()));
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(shown(&app, "notes"), "first\nsecond");
}

#[test]
fn null_comes_from_its_button_and_alt_backspace_where_allowed() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    flip(&mut app);
    go(&mut app, "customers", 0, 0);
    value_of(&app, "country").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Set to NULL").click();
    app.run_ok();
    assert_eq!(shown(&app, "country"), "NULL");
    assert_eq!(staged(&app), 1);
    // email can't be NULL: its editor has no NULL button, and ⌥⌫ says why.
    value_of(&app, "email").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Button, "Set to NULL").is_none());
    app.key_press(Key::Escape);
    app.run_ok();
    value_of(&app, "email").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::ALT, Key::Backspace);
    app.run_ok();
    assert!(app.query_by_label_contains("email can't be NULL").is_some());
    assert_eq!(staged(&app), 1);
}

#[test]
fn a_new_row_is_filled_in_down_the_panel() {
    let (_fx, db, mut app) = shop();
    open(&mut app, "customers");
    flip(&mut app);
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::I);
    app.run_ok();
    // The grid's editor opens on the first column needed; the panel shows the row.
    app.key_press(Key::Escape);
    app.run_ok();
    assert!(app.query_by_label("New row").is_some());
    assert_eq!(shown(&app, "id"), "auto");
    assert_eq!(shown(&app, "email"), "required");
    assert_eq!(shown(&app, "signed_up"), "default");
    for (column, text) in [("email", "ada@mail.dev"), ("name", "Ada Lovelace"), ("plan", "starter")] {
        value_of(&app, column).click();
        app.run_ok();
        app.event(Event::Text(text.into()));
        app.key_press(Key::Enter);
        app.run_ok();
    }
    assert_eq!(shown(&app, "email"), "ada@mail.dev");
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Committed");
    assert_eq!(
        sqlite_column(&db, "SELECT name FROM customers WHERE email = 'ada@mail.dev'"),
        [Some("Ada Lovelace".to_owned())]
    );
}

#[test]
fn a_deleted_row_and_a_view_are_read_only() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    flip(&mut app);
    go(&mut app, "customers", 1, 1);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Backspace);
    app.run_ok();
    assert!(app.query_by_label("Deleted · row 2").is_some());
    assert_eq!(value_of(&app, "email").accesskit_node().role(), Role::Paragraph);
    value_of(&app, "email").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::MultilineTextInput, "email").is_none());

    open(&mut app, "scale_customers");
    go(&mut app, "scale_customers", 0, 0);
    assert!(app.query_by_label("Row 1 · read only").is_some());
    assert_eq!(value_of(&app, "email").accesskit_node().role(), Role::Paragraph);
}

#[test]
fn copy_takes_the_value_whole_and_null_as_nothing() {
    let (_fx, db, mut app) = shop();
    let long = "x".repeat(1_200);
    sqlite_run(&db, &format!("UPDATE customers SET notes = '{long}' WHERE id = 2"));
    open(&mut app, "customers");
    flip(&mut app);
    go(&mut app, "customers", 0, 1);
    // ⌘C on a value with the focus.
    value_of(&app, "email").focus();
    app.run_ok();
    app.event(Event::Copy);
    app.step();
    assert_eq!(copied(&app).as_deref(), Some("grace@mail.dev"));
    app.run_ok();
    assert!(app.query_by_label_contains("Copied 1 value").is_some());

    // A value cut for display is read whole first, by its row's key.
    go(&mut app, "customers", 1, 8);
    type_into(&mut app, "Filter columns", "notes");
    assert!(app.query_by_label("1k+").is_some());
    value_of(&app, "notes").hover();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Copy notes").click();
    let mut whole = None;
    for _ in 0..200 {
        app.step();
        if let Some(text) = copied(&app) {
            whole = Some(text);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(whole.map(|t| t.len()), Some(1_200));
}

#[test]
fn clicking_a_column_moves_the_cursor_and_following_a_key_opens_its_row() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    flip(&mut app);
    go(&mut app, "customers", 0, 1);
    app.get_by_role_and_label(Role::Label, "plan").click();
    app.run_ok();
    assert_eq!(cursor(&app), Some(Cell { row: 0, col: 3 }));

    app.get_by_role_and_label(Role::Link, "→ plans.name").click();
    app.run_ok();
    wait_until(&mut app, "plans, at Grace's plan", |a| {
        a.state().workspace.as_ref().unwrap().active_tab() == Some("plans")
            && a.query_by_label("Row 1").is_some()
    });
    // The filter is in the SQL bar, to read and take away; the row is in the panel.
    let bar = app
        .get_by_role_and_label(Role::TextInput, "WHERE")
        .accesskit_node()
        .value()
        .unwrap_or_default()
        .to_owned();
    assert!(bar.ends_with("= 'scale'"), "{bar}");
    assert_eq!(shown(&app, "name"), "scale");
    assert_eq!(cursor(&app), Some(Cell { row: 0, col: 1 }));
}

#[test]
fn the_gear_puts_names_over_values_for_every_table() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    flip(&mut app);
    assert!(ottosql::settings::row_side_by_side(&app.ctx));
    app.get_by_label("Row panel layout").click();
    app.run_ok();
    app.get_by_label("Stacked").click();
    app.run_ok();
    assert!(!ottosql::settings::row_side_by_side(&app.ctx));
    assert!(app.state().actions.contains(&ottosql::workspace::Action::SaveSettings));
}

#[test]
fn the_view_menu_names_the_panel_on_the_right() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    let state = |app: &WorkspaceApp| app.state().workspace.as_ref().unwrap().menu_state(&app.ctx);
    assert!(state(&app).is_lit(ottosql::menu::Command::DdlPanel));
    assert_eq!(state(&app).name_of(ottosql::menu::Command::DdlPanel), Some("Show Row Panel"));
    flip(&mut app);
    assert_eq!(state(&app).name_of(ottosql::menu::Command::DdlPanel), Some("Hide Row Panel"));
}

#[test]
fn render_the_row_panel() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let name = if theme == Theme::Light { "light" } else { "dark" };
        let (_fx, db, mut app) = shop_in(theme, 2.0);
        ottosql::settings::set_row_side_by_side(&app.ctx, false);
        sqlite_run(
            &db,
            "UPDATE customers SET notes = 'Call notes, 12 Oct:\n- wants yearly billing\n- 14 seats now, maybe 30 by spring', tags = '[\"beta\", \"priority\"]' WHERE id = 2",
        );
        open(&mut app, "customers");
        flip(&mut app);
        go(&mut app, "customers", 1, 1);
        app.render().unwrap().save(out.join(format!("rows-stacked-{name}.png"))).unwrap();
        value_of(&app, "country").click();
        app.run_ok();
        app.key_press_modifiers(Modifiers::COMMAND, Key::A);
        app.event(Event::Text("FR".into()));
        app.key_press(Key::Enter);
        app.run_ok();
        value_of(&app, "name").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("rows-editing-{name}.png"))).unwrap();
        app.key_press(Key::Escape);
        app.run_ok();
        app.get_by_label("Row panel layout").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("rows-gear-{name}.png"))).unwrap();
        app.get_by_label("Side by side").click();
        app.run_ok();
        value_of(&app, "email").hover();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("rows-side-{name}.png"))).unwrap();
        ottosql::settings::set_row_side_by_side(&app.ctx, false);
        app.get_by_role_and_label(Role::Grid, "customers").focus();
        app.run_ok();
        app.key_press_modifiers(Modifiers::COMMAND, Key::I);
        app.run_ok();
        app.key_press(Key::Escape);
        app.run_ok();
        app.render().unwrap().save(out.join(format!("rows-new-{name}.png"))).unwrap();
    }
}

/// The README's first screenshot: customers with a few edits staged and a row deleted, and the
/// row panel open on an edited row; light and dark.
#[test]
fn render_readme_data() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        full_shop_file(&db, 2_000);
        let mut app = readme_workspace(&db, "shop", theme, 800.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        open(&mut app, "customers");
        // Columns: id, email, name, plan, country, …; the panel covers the rest.
        for (row, col, value) in [(1, 3, "scale"), (3, 4, "FR"), (8, 1, "grace@hopper.dev")] {
            go(&mut app, "customers", row, col);
            app.key_press(Key::Enter);
            app.run_ok();
            app.key_press_modifiers(Modifiers::COMMAND, Key::A);
            app.event(Event::Text(value.into()));
            app.key_press(Key::Enter);
            app.run_ok();
        }
        go(&mut app, "customers", 6, 0);
        app.key_press_modifiers(Modifiers::COMMAND, Key::Backspace);
        app.run_ok();
        flip(&mut app);
        go(&mut app, "customers", 1, 3);
        for_the_readme(&mut app);
        app.render().unwrap().save(out.join(readme_png("data", theme))).unwrap();
    }
}

/// The button that shows and hides the panel is lit while it shows, as
/// Filters is while its bar is open, and screen readers hear it as pressed
/// (P1, design/row-panel-button.html, 2026-11-13).
#[test]
fn the_panel_s_button_is_pressed_while_the_panel_shows() {
    use egui::accesskit::Toggled;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    let pressed = |app: &WorkspaceApp, label: &str| {
        app.get_by_role_and_label(Role::Button, label).accesskit_node().data().toggled()
    };
    assert!(!panel_open(&app));
    assert_eq!(pressed(&app, "Show row panel"), Some(Toggled::False));
    app.get_by_role_and_label(Role::Button, "Show row panel").click();
    app.run_ok();
    assert!(panel_open(&app));
    assert_eq!(pressed(&app, "Hide row panel"), Some(Toggled::True));
}
