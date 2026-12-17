//! The workspace and its data grid, driven headlessly against real SQLite
//! files built by `ottosql::sample`. Each test shows a workspace on its own,
//! as a data window does.
//!
//! The grid spike's pass marks are checked here: half a million rows scroll
//! with flat memory, the first page arrives fast, and frames stay cheap.
//! Run with `--nocapture` to see the measured numbers.

mod common;

use std::time::{Duration, Instant};

use common::*;
use egui::{Event, FontId, Key, Modifiers, OutputCommand, Role, Theme};
use egui_kittest::kittest::Queryable;
use ottosql::model::Environment;
use ottosql::workspace::{Action, MAX_PAGES, PAGE_ROWS};

/// A workspace over a sample database with `customers` rows.
fn workspace(customers: u64, theme: Theme) -> (Fixture, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, customers);
    let mut app = workspace_on(&db, theme);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
    (fx, app)
}

/// Double-clicks a table in the list, which opens its tab or brings it forward.
fn open_table(app: &mut WorkspaceApp, name: &str) {
    double_click(app, Role::ListBoxOption, name);
    // The grid for *this* table, with its first page in: the stats belong to
    // the tab in front, so a previous table's would pass too early.
    wait_until(app, "the first page", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, name).is_some() && s.cache.rows > 0 && s.cache.loading == 0
    });
}

/// Gives the grid keyboard focus without a pointer click: two quick clicks in
/// the same spot, even on different tables' grids, would read as a
/// double-click and open a cell editor.
fn focus_grid(app: &mut WorkspaceApp, name: &str) {
    app.get_by_role_and_label(Role::Grid, name).focus();
    app.run_ok();
}

/// Opens `table` and types `text` into the cell `down` rows and `right`
/// columns from its top-left, staging it.
fn edit_cell(app: &mut WorkspaceApp, table: &str, down: usize, right: usize, text: &str) {
    if app.query_by_role_and_label(Role::Grid, table).is_none() {
        open_table(app, table);
    }
    focus_grid(app, table);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    for _ in 0..down {
        app.key_press(Key::ArrowDown);
    }
    for _ in 0..right {
        app.key_press(Key::ArrowRight);
    }
    app.key_press(Key::Enter);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text(text.into()));
    app.key_press(Key::Enter);
    app.run_ok();
}

fn staged(app: &WorkspaceApp) -> usize {
    app.state().workspace.as_ref().unwrap().staged_edits()
}

fn staged_in(app: &WorkspaceApp, table: &str) -> usize {
    app.state().workspace.as_ref().unwrap().staged_in(table)
}

fn selected_in_list(app: &WorkspaceApp, table: &str) -> bool {
    use egui_kittest::kittest::NodeT;
    // egui reports a selected option as toggled on.
    let node = app.get_by_role_and_label(Role::ListBoxOption, table);
    node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

fn tabs(app: &WorkspaceApp) -> Vec<String> {
    app.state().workspace.as_ref().unwrap().tab_titles().into_iter().map(str::to_owned).collect()
}

fn active_tab(app: &WorkspaceApp) -> Option<String> {
    app.state().workspace.as_ref().unwrap().active_tab().map(str::to_owned)
}

/// A workspace over a 100-row sample, and the database file's path.
fn sample_workspace(environment: Environment) -> (Fixture, std::path::PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, 100);
    let mut app = workspace_tagged(&db, Theme::Light, environment);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    (fx, db, app)
}

#[test]
fn lists_tables_and_asks_for_one() {
    let (_fx, app) = workspace(100, Theme::Light);
    for table in ["customers", "documents", "plans"] {
        assert!(app.query_by_role_and_label(Role::ListBoxOption, table).is_some(), "{table}");
    }
    assert!(app.query_by_label_contains("Double-click a table on the left to open it").is_some());
}

#[test]
fn tables_and_views_sit_under_headings_that_fold() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    let heading =
        |app: &WorkspaceApp, label: &str| app.query_by_role_and_label(Role::Button, label).is_some();
    let row =
        |app: &WorkspaceApp, name: &str| app.query_by_role_and_label(Role::ListBoxOption, name).is_some();
    assert!(heading(&app, "Tables · 3") && heading(&app, "Views · 1"));
    // The views come after the tables.
    let (tables, views) = (
        app.get_by_role_and_label(Role::Button, "Tables · 3").rect(),
        app.get_by_role_and_label(Role::ListBoxOption, "scale_customers").rect(),
    );
    assert!(views.top() > tables.top());

    // A click folds a heading, and another unfolds it.
    app.get_by_role_and_label(Role::Button, "Views · 1").click();
    app.run_ok();
    assert!(!row(&app, "scale_customers") && row(&app, "plans"));
    // A filter shows what matches, folded or not; a heading with no match goes.
    app.get_by_label("Filter tables and views").focus();
    app.get_by_label("Filter tables and views").type_text("scale");
    app.run_ok();
    assert!(row(&app, "scale_customers") && heading(&app, "Views · 1 of 1"));
    assert!(!app.query_all_by_label_contains("Tables ·").any(|_| true));
    app.get_by_label("Filter tables and views").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.key_press(Key::Backspace);
    app.run_ok();
    assert!(!row(&app, "scale_customers"));
    app.get_by_role_and_label(Role::Button, "Views · 1").click();
    app.run_ok();
    assert!(row(&app, "scale_customers"));
}

/// The list's filter has a ×, as the Where bar has, while there's text in it:
/// it empties the filter and the whole list comes back, and the cursor stays
/// in the filter, so what's typed next filters again.
#[test]
fn the_list_s_filter_clears_with_its_cross() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    let filter = "Filter tables and views";
    let cross =
        |app: &WorkspaceApp| app.query_by_role_and_label(Role::Button, "Clear the list's filter").is_some();
    let row =
        |app: &WorkspaceApp, name: &str| app.query_by_role_and_label(Role::ListBoxOption, name).is_some();
    assert!(!cross(&app), "nothing to clear yet");

    app.get_by_label(filter).focus();
    app.get_by_label(filter).type_text("scale");
    app.run_ok();
    assert!(cross(&app) && !row(&app, "plans"));
    app.get_by_role_and_label(Role::Button, "Clear the list's filter").click();
    app.run_ok();
    assert_eq!(app.get_by_label(filter).value().as_deref(), Some(""));
    assert!(row(&app, "plans") && row(&app, "customers"));
    assert!(!cross(&app), "gone with the text");

    assert!(app.get_by_label(filter).is_focused(), "the cursor still in the filter");
    app.get_by_label(filter).type_text("pl");
    app.run_ok();
    assert!(row(&app, "plans") && !row(&app, "customers"));
}

/// The lines and shapes drawn wholly inside `square`, each with its colour:
/// an icon's, as text isn't among them.
fn shapes_in(app: &WorkspaceApp, square: egui::Rect) -> Vec<(&'static str, egui::Color32)> {
    fn walk(shape: &egui::Shape, square: egui::Rect, out: &mut Vec<(&'static str, egui::Color32)>) {
        let solid = |c: &egui::epaint::ColorMode| match c {
            egui::epaint::ColorMode::Solid(c) => *c,
            _ => egui::Color32::PLACEHOLDER,
        };
        let kind = match shape {
            egui::Shape::Vec(shapes) => return shapes.iter().for_each(|s| walk(s, square, out)),
            egui::Shape::Rect(r) => ("rect", r.stroke.color),
            egui::Shape::Circle(c) => ("circle", if c.fill.a() > 0 { c.fill } else { c.stroke.color }),
            egui::Shape::Path(p) => ("path", solid(&p.stroke.color)),
            egui::Shape::LineSegment { stroke, .. } => ("line", stroke.color),
            _ => return,
        };
        if square.contains_rect(shape.visual_bounding_rect()) {
            out.push(kind);
        }
    }
    let mut shapes = Vec::new();
    app.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, square, &mut shapes));
    shapes
}

#[test]
fn tables_and_views_have_an_icon_before_the_name() {
    let (_fx, _db, app) = sample_workspace(Environment::Local);
    // The shapes drawn in a row's icon square, under its heading's first letter, and
    // where its name starts.
    let row = |name: &str| {
        let rect = app.get_by_role_and_label(Role::ListBoxOption, name).rect();
        let square = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 29.0, rect.center().y),
            egui::vec2(15.0, 15.0),
        );
        let shapes = shapes_in(&app, square);
        let text = painted(&app).into_iter().find(|(t, ..)| t == name).unwrap().2;
        let colours: std::collections::HashSet<_> = shapes.iter().map(|(_, c)| *c).collect();
        (shapes.into_iter().map(|(k, _)| k).collect::<Vec<_>>(), colours, text.left() - rect.left())
    };
    let p = ottosql::theme::Palette::light();
    // A table is a full grid, lines across and down a frame (table-icons.html),
    // in blue; a view, an eye, in green (list-icon-colors.html, 2026-12-12).
    let (table, colours, at) = row("plans");
    assert!(table.contains(&"rect") && !table.contains(&"circle"), "{table:?}");
    assert_eq!(table.iter().filter(|k| **k == "line").count(), 4, "two across, two down: {table:?}");
    assert_eq!(colours, [p.kind_table].into(), "the table's blue");
    assert!((at - 43.0).abs() < 0.5, "{at}");
    let (view, colours, at) = row("scale_customers");
    assert!(view.contains(&"path") && view.contains(&"circle") && !view.contains(&"rect"), "{view:?}");
    assert_eq!(colours, [p.kind_view].into(), "the view's green");
    assert!((at - 43.0).abs() < 0.5, "{at}");
}

/// The picked view's icon in a table tab's switch takes its kind's colour from
/// the tables list, a table's blue or a view's green; the others keep the
/// words' colour (2026-12-12).
#[test]
fn the_picked_view_s_icon_takes_the_list_s_colour() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    open_table(&mut app, "plans");
    let p = ottosql::theme::Palette::light();
    let blue = p.kind_table;
    // The icon is the segment's left end: what's drawn there, shorter than the segment.
    let icon = |app: &WorkspaceApp, view: &str| {
        let segment = app.get_by_role_and_label(Role::RadioButton, view).rect();
        let left =
            egui::Rect::from_min_size(segment.min, egui::vec2(segment.width() / 2.0, segment.height()));
        let shapes = shapes_in(app, left.shrink2(egui::vec2(0.0, 1.0)));
        assert!(!shapes.is_empty(), "{view}'s icon");
        shapes.into_iter().map(|(_, c)| c).collect::<std::collections::HashSet<_>>()
    };
    assert_eq!(icon(&app, "Data"), [blue].into());
    assert!(!icon(&app, "Structure").contains(&blue));
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    app.run_ok();
    assert_eq!(icon(&app, "Structure"), [blue].into());
    assert!(!icon(&app, "Data").contains(&blue));
    // A view's tab: its green.
    double_click(&mut app, Role::ListBoxOption, "scale_customers");
    wait_until(&mut app, "the view's tab", |a| {
        let view = a.query_all_by_label_contains("view · ").next().is_some();
        view && a.query_by_role_and_label(Role::RadioButton, "Diagram").is_none()
    });
    app.get_by_role_and_label(Role::RadioButton, "Data").click();
    app.run_ok();
    assert_eq!(icon(&app, "Data"), [p.kind_view].into());
}

/// A table with no rows says so, with the two ways to fill it, Insert Row and
/// Import…; once a row is staged the grid isn't empty and the note goes. A view
/// with none says it returns none (design/empty-table.html, B, 2026-12-13).
#[test]
fn an_empty_table_says_so_and_offers_insert_and_import() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, 10);
    sqlite_run(&db, "CREATE TABLE waitlist (id INTEGER PRIMARY KEY, email TEXT NOT NULL)");
    sqlite_run(&db, "CREATE VIEW nobody AS SELECT * FROM customers WHERE 1 = 0");
    let mut app = workspace_on(&db, Theme::Light);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "waitlist").is_some()
    });
    double_click(&mut app, Role::ListBoxOption, "waitlist");
    wait_until(&mut app, "the note", |a| a.query_by_label("This table is empty.").is_some());

    // Import… opens Import into…, for this table; the file is set ahead, as the
    // system's dialog can't be answered here.
    let csv = fx.dir.path().join("signups.csv");
    std::fs::write(&csv, "email,name\na@x.io,A\n").unwrap();
    app.state_mut().workspace.as_mut().unwrap().import_next_from(csv);
    app.get_by_role_and_label(Role::Button, "Import…").click();
    app.run_ok();
    wait_until(&mut app, "Import into waitlist", |a| {
        a.query_all_by_label_contains("1 · The file").next().is_some()
    });
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();

    app.get_by_role_and_label(Role::Button, "Insert Row").click();
    app.run_ok();
    app.run_ok();
    assert!(app.query_by_label("This table is empty.").is_none(), "a row's staged in the grid");

    double_click(&mut app, Role::ListBoxOption, "nobody");
    wait_until(&mut app, "the view's note", |a| a.query_by_label("This view returns no rows.").is_some());
    assert!(app.query_by_role_and_label(Role::Button, "Insert Row").is_none(), "a view takes no rows");
}

#[test]
fn render_an_empty_table() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 10);
        sqlite_run(&db, "CREATE TABLE waitlist (id INTEGER PRIMARY KEY, email TEXT NOT NULL, joined DATE)");
        let mut app = workspace_scaled(&db, theme, Environment::Local, 2.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "waitlist").is_some()
        });
        double_click(&mut app, Role::ListBoxOption, "waitlist");
        wait_until(&mut app, "the note", |a| a.query_by_label("This table is empty.").is_some());
        app.render().unwrap().save(out.join(format!("empty-table-{name}.png"))).unwrap();
    }
}

/// The list's filter with text in it, and its ×; hovered, as the pointer
/// would be on its way to clicking it.
#[test]
fn render_the_list_filter_s_cross() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 10);
        let mut app = workspace_scaled(&db, theme, Environment::Local, 2.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        app.get_by_label("Filter tables and views").focus();
        app.get_by_label("Filter tables and views").type_text("pl");
        app.run_ok();
        app.render().unwrap().save(out.join(format!("list-filter-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Clear the list's filter").hover();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("list-filter-hover-{name}.png"))).unwrap();
    }
}

#[test]
fn a_click_selects_a_table_and_a_double_click_opens_it_in_a_tab() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    app.get_by_role_and_label(Role::ListBoxOption, "plans").click();
    app.run_ok();
    assert!(selected_in_list(&app, "plans"));
    assert!(tabs(&app).is_empty(), "a single click only selects");

    open_table(&mut app, "plans");
    open_table(&mut app, "customers");
    assert_eq!(tabs(&app), ["plans", "customers"]);
    assert_eq!(active_tab(&app).as_deref(), Some("customers"));
    assert!(selected_in_list(&app, "customers"));

    // An open table's tab comes forward rather than opening twice.
    open_table(&mut app, "plans");
    assert_eq!(tabs(&app), ["plans", "customers"]);
    assert_eq!(active_tab(&app).as_deref(), Some("plans"));
}

#[test]
fn enter_opens_the_table_in_focus() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    app.get_by_role_and_label(Role::ListBoxOption, "documents").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(tabs(&app), ["documents"]);
    wait_until(&mut app, "the documents grid", |a| {
        a.query_by_role_and_label(Role::Grid, "documents").is_some()
    });
}

#[test]
fn each_table_tab_keeps_its_place() {
    let (_fx, mut app) = workspace(5_000, Theme::Light);
    open_table(&mut app, "customers");
    focus_grid(&mut app, "customers");
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowDown);
    wait_until(&mut app, "the last rows", |a| {
        let s = a.state().stats();
        s.visible.contains(&999) && s.cache.loading == 0
    });

    open_table(&mut app, "plans");
    assert_eq!(app.state().stats().visible.start, 0);
    app.get_by_role_and_label(Role::Tab, "customers").click();
    app.run_ok();
    app.run_ok();
    assert!(app.state().stats().visible.contains(&999), "{:?}", app.state().stats().visible);
}

#[test]
fn closing_the_tab_in_front_brings_its_neighbour_forward() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    for table in ["plans", "customers", "documents"] {
        open_table(&mut app, table);
    }
    app.get_by_role_and_label(Role::Tab, "customers").click();
    app.run_ok();
    app.get_by_label("Close customers").click();
    app.run_ok();
    assert_eq!(tabs(&app), ["plans", "documents"]);
    assert_eq!(active_tab(&app).as_deref(), Some("documents"), "the one after it");
    app.get_by_label("Close documents").click();
    app.run_ok();
    assert_eq!(active_tab(&app).as_deref(), Some("plans"), "the one before, when it was last");
}

#[test]
fn command_w_closes_tabs_then_the_window_and_staged_edits_stay() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    edit_cell(&mut app, "plans", 0, 1, "trial");
    query(&mut app, "select 1");
    assert_eq!(tabs(&app), ["plans", "Query 1"]);

    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();
    assert!(tabs(&app).is_empty());
    assert!(app.state().actions.is_empty(), "closing tabs leaves the window open");
    assert_eq!(staged_in(&app, "plans"), 1, "the table's edits outlive its tab");
    assert!(app.query_by_label("1 change pending in 1 table").is_some());

    // Reopened, the table shows its staged value.
    open_table(&mut app, "plans");
    focus_grid(&mut app, "plans");
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    app.key_press(Key::ArrowRight);
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(app.get_by_label("name, row 1").value().as_deref(), Some("trial"));
    app.key_press(Key::Escape);
    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();

    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();
    assert_eq!(app.state().actions, [Action::Close]);
}

#[test]
fn half_a_million_rows_scroll_in_flat_memory() {
    let (_fx, mut app) = workspace(500_000, Theme::Light);
    // With No limit, they all scroll, without pages.
    let mut running = ottosql::settings::running(&app.ctx);
    running.page_size = ottosql::settings::RowLimit(None);
    ottosql::settings::set_running(&app.ctx, running);
    let opened = Instant::now();
    open_table(&mut app, "customers");
    let first_page = app.state().stats().first_page.unwrap();
    eprintln!("first page: {first_page:?} (table opened and counted in {:?})", opened.elapsed());
    assert_eq!(app.state().stats().rows, 500_000);
    assert!(first_page < Duration::from_millis(500), "first page took {first_page:?}");

    // Jump to the very last row with the keyboard.
    focus_grid(&mut app, "customers");
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowDown);
    wait_until(&mut app, "the last page", |a| {
        let s = a.state().stats();
        s.visible.contains(&499_999) && s.cache.loading == 0
    });

    // Page back up through the table, timing each frame's UI work.
    let mut frames = Vec::new();
    for _ in 0..80 {
        app.key_press(Key::PageUp);
        let started = Instant::now();
        app.step();
        frames.push(started.elapsed());
    }
    frames.sort();
    let mean = frames.iter().sum::<Duration>() / frames.len() as u32;
    let worst = *frames.last().unwrap();
    eprintln!(
        "frame CPU while paging: mean {mean:?}, p95 {:?}, worst {worst:?}",
        frames[frames.len() * 95 / 100]
    );

    // Then all the way back to the top.
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    wait_until(&mut app, "the first rows again", |a| {
        let s = a.state().stats();
        s.visible.start == 0 && s.cache.loading == 0
    });
    let s = app.state().stats();
    eprintln!("cache after the round trip: {} rows in {} pages", s.cache.rows, s.cache.pages);
    assert!(s.cache.rows <= MAX_PAGES * PAGE_ROWS as usize);
    assert!(mean < Duration::from_millis(16), "mean frame {mean:?}");
}

#[test]
fn editing_a_cell_stages_it_and_escape_cancels() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    open_table(&mut app, "plans");
    focus_grid(&mut app, "plans");
    // Top-left, then one right: plans.name of the first row.
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    app.key_press(Key::ArrowRight);
    app.key_press(Key::Enter);
    app.run_ok();
    let editor = app.get_by_label("name, row 1");
    assert_eq!(editor.value().as_deref(), Some("starter"), "the editor opens on the current value");

    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("trial".into()));
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(app.query_by_label("1 change pending in 1 table").is_some());
    assert_eq!(app.state().workspace.as_ref().unwrap().staged_edits(), 1);

    // Edit the next row, then think better of it.
    app.key_press(Key::ArrowDown);
    app.key_press(Key::Enter);
    app.run_ok();
    app.event(Event::Text("-oops".into()));
    app.key_press(Key::Escape);
    app.run_ok();
    assert!(app.query_by_label("1 change pending in 1 table").is_some());
}

#[test]
fn copy_puts_tab_separated_rows_on_the_clipboard() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    open_table(&mut app, "plans");
    focus_grid(&mut app, "plans");
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    app.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
    app.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
    app.run_ok();
    app.event(Event::Copy);
    app.step();
    let copied = app.output().platform_output.commands.iter().find_map(|c| match c {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(copied.as_deref(), Some("1\tstarter\n2\tgrowth\n"));
}

#[test]
fn toolbar_and_shortcuts_ask_the_window() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    app.get_by_label("Connections").click();
    app.run_ok();
    app.get_by_label("New window").click();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();
    assert_eq!(app.state().actions, [Action::ShowLibrary, Action::NewWindow, Action::Close]);
}

/// New query is the word SQL, with no plus, left of New window's square icon
/// button, the two the same height (2026-11-14; icons, then a drawn SQL, before).
#[test]
fn new_query_in_the_toolbar_opens_a_query_tab() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    let (sql, window) = (app.get_by_label("New query").rect(), app.get_by_label("New window").rect());
    assert!(sql.right() <= window.left() && (sql.center().y - window.center().y).abs() < 1.0);
    assert_eq!((sql.height(), window.size()), (32.0, egui::vec2(32.0, 32.0)));
    let drawn: Vec<String> = painted(&app).into_iter().map(|(t, ..)| t).collect();
    assert!(drawn.iter().any(|t| t == "SQL"), "{drawn:?}");
    assert!(!drawn.iter().any(|t| t == "+ SQL" || t == "+" || t == "Window"), "{drawn:?}");
    app.get_by_label("New query").click();
    app.run_ok();
    assert_eq!(tabs(&app), ["Query 1"]);
    assert!(app.state().actions.is_empty());
}

/// A new query tab has the caret in its editor, from the toolbar's SQL or ⌘T
/// alike: type straight away, no click first (2026-12-11).
#[test]
fn a_new_query_tab_is_ready_to_type_in() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    for (n, sql) in ["select 1", "select 2"].into_iter().enumerate() {
        if n == 0 {
            app.get_by_label("New query").click();
        } else {
            app.key_press_modifiers(Modifiers::COMMAND, Key::T);
        }
        app.run_ok();
        assert!(app.get_by_label("SQL editor").is_focused(), "Query {}", n + 1);
        app.event(Event::Text(sql.to_owned()));
        app.run_ok();
        assert_eq!(app.state().workspace.as_ref().unwrap().editor_text(), Some(sql));
    }
    assert_eq!(tabs(&app), ["Query 1", "Query 2"]);
}

/// Back to a query tab, the caret is where it was left: here before the SQL,
/// not after it (2026-12-11).
#[test]
fn a_query_tab_come_back_to_has_its_caret_where_it_was() {
    let (_fx, mut app) = workspace(100, Theme::Light);
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.event(Event::Text("select 1".to_owned()));
    app.key_press(Key::Home);
    app.run_ok();
    open_table(&mut app, "customers");
    assert!(app.query_by_label("SQL editor").is_none());
    app.get_by_role_and_label(Role::Tab, "Query 1").click();
    app.run_ok();
    assert!(app.get_by_label("SQL editor").is_focused());
    app.event(Event::Text("-- ".to_owned()));
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().editor_text(), Some("-- select 1"));
}

/// In a narrow window the strip's text gives way to Where and + Insert rather
/// than run under them: the switch's key first, then what the table is
/// (2026-11-14).
#[test]
fn the_strip_s_text_never_runs_under_its_buttons() {
    for width in [1000.0, 900.0, 820.0] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        shop_file(&db);
        let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(width, 300.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        open_table(&mut app, "customers");
        let button = app.get_by_role_and_label(Role::Button, "Where").rect();
        let drawn = painted(&app);
        let under: Vec<_> = drawn
            .iter()
            .filter(|(t, _, r)| !t.is_empty() && button.y_range().contains(r.center().y))
            .filter(|(_, _, r)| r.left() < button.left() && r.right() > button.left())
            .collect();
        assert!(under.is_empty(), "at {width}: {under:?}");
        if width == 1000.0 {
            assert!(drawn.iter().any(|(t, ..)| t == "table · 2 rows"), "room for all of it");
        }
    }
}

#[test]
fn staged_edits_span_tables_and_survive_switching_between_them() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    edit_cell(&mut app, "plans", 0, 1, "trial");
    edit_cell(&mut app, "customers", 0, 2, "Ada L.");
    assert_eq!((staged_in(&app, "plans"), staged_in(&app, "customers")), (1, 1));
    assert!(app.query_by_label("2 changes pending in 2 tables").is_some());

    // Back on plans, the staged value is still there: the editor opens on it.
    open_table(&mut app, "plans");
    focus_grid(&mut app, "plans");
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    app.key_press(Key::ArrowRight);
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(app.get_by_label("name, row 1").value().as_deref(), Some("trial"));
    app.key_press(Key::Escape);
    app.run_ok();
    assert_eq!(staged(&app), 2);
}

#[test]
fn preview_shows_the_sql_grouped_by_table() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    edit_cell(&mut app, "plans", 0, 1, "trial");
    edit_cell(&mut app, "customers", 1, 3, "scale");
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    app.run_ok();
    assert!(app.query_by_label("UPDATE \"plans\" SET \"name\" = 'trial' WHERE \"id\" = 1;").is_some());
    assert!(app.query_by_label("UPDATE \"customers\" SET \"plan\" = 'scale' WHERE \"id\" = 2;").is_some());
    assert!(app.query_by_label_contains("PLANS · 1 STATEMENT").is_some());
}

#[test]
fn commit_writes_every_table_in_one_transaction() {
    let (_fx, db, mut app) = sample_workspace(Environment::Local);
    edit_cell(&mut app, "plans", 0, 1, "trial");
    edit_cell(&mut app, "customers", 0, 2, "Ada L.");
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Committed 2 changes in 2 tables");
    assert_eq!(staged(&app), 0);
    assert_eq!(query_text(&db, "SELECT name FROM plans WHERE id = 1").as_deref(), Some("trial"));
    assert_eq!(query_text(&db, "SELECT name FROM customers WHERE id = 1").as_deref(), Some("Ada L."));
}

#[test]
fn a_failing_statement_commits_nothing_and_keeps_the_edits() {
    let (_fx, db, mut app) = sample_workspace(Environment::Local);
    // Row 1's rename runs first and succeeds; row 2's new id collides with row 1's.
    edit_cell(&mut app, "plans", 0, 1, "trial");
    edit_cell(&mut app, "plans", 1, 0, "1");
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Commit failed: UNIQUE constraint failed");
    assert_eq!(staged(&app), 2);
    assert_eq!(query_text(&db, "SELECT name FROM plans WHERE id = 1").as_deref(), Some("starter"));
}

#[test]
fn an_edit_to_a_row_deleted_since_it_was_read_commits_nothing() {
    let (_fx, db, mut app) = sample_workspace(Environment::Local);
    let name = query_text(&db, "SELECT name FROM customers WHERE id = 1");
    edit_cell(&mut app, "customers", 0, 2, "Ada L.");
    edit_cell(&mut app, "customers", 1, 2, "Alan T.");
    // Someone else deletes the second row before the commit.
    sqlite_run(&db, "DELETE FROM customers WHERE id = 2");
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "matched 0 rows, not 1");
    assert_eq!(staged(&app), 2);
    assert_eq!(query_text(&db, "SELECT name FROM customers WHERE id = 1"), name);
}

#[test]
fn discard_asks_then_throws_everything_away() {
    let (_fx, db, mut app) = sample_workspace(Environment::Local);
    edit_cell(&mut app, "plans", 0, 1, "trial");
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Backspace);
    app.run_ok();
    assert!(app.query_by_label("Discard 1 change?").is_some());
    app.get_all_by_label("Discard").last().unwrap().click();
    app.run_ok();
    assert_eq!(staged(&app), 0);
    assert_eq!(query_text(&db, "SELECT name FROM plans WHERE id = 1").as_deref(), Some("starter"));
}

/// A long statement wraps in Preview SQL, a long word in it too, rather than
/// running off the side, where it couldn't be read: the panel only scrolls
/// up and down.
#[test]
fn a_long_statement_wraps_in_the_preview() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    edit_cell(&mut app, "plans", 0, 1, &"x".repeat(400));
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    app.run_ok();
    let statement = app.query_by_label_contains(r#"UPDATE "plans" SET "name" = 'xxx"#).unwrap().rect();
    assert!(statement.right() <= 1100.0, "{statement:?}");
    assert!(statement.height() > 40.0, "wrapped onto several lines: {statement:?}");
}

#[test]
fn staging_and_prod_ask_before_committing() {
    let (_fx, db, mut app) = sample_workspace(Environment::Prod);
    edit_cell(&mut app, "plans", 0, 1, "trial");
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.run_ok();
    assert!(app.query_by_label("Commit 1 change to “sample”?").is_some());
    assert_eq!(query_text(&db, "SELECT name FROM plans WHERE id = 1").as_deref(), Some("starter"));
    app.get_all_by_label("Commit").last().unwrap().click();
    wait_for(&mut app, "Committed 1 change in 1 table");
    assert_eq!(query_text(&db, "SELECT name FROM plans WHERE id = 1").as_deref(), Some("trial"));
}

/// Commit's and Run's questions say what kind of connection it is with its
/// tag after the title, as the toolbar shows it, not in words (2026-12-11:
/// "This is a Staging connection." began their text).
#[test]
fn the_questions_show_the_connection_s_tag() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Staging);
    let words = |app: &WorkspaceApp| painted(app).into_iter().any(|(t, ..)| t.contains("Staging connection"));
    let tagged = |app: &WorkspaceApp, title: &str| {
        let title = app.get_by_label(title).rect();
        let tag = app.get_by_role_and_label(Role::Label, "Staging").rect();
        assert!(
            tag.left() > title.right() && (tag.center().y - title.center().y).abs() < 2.0,
            "{title:?} {tag:?}"
        );
    };
    edit_cell(&mut app, "plans", 0, 1, "trial");
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.run_ok();
    tagged(&app, "Commit 1 change to “sample”?");
    // The toolbar's and the question's.
    assert_eq!(painted(&app).iter().filter(|(t, ..)| t == "STAGING").count(), 2);
    assert!(!words(&app));
    app.get_by_label("Cancel").click();
    app.run_ok();
    query(&mut app, "update plans set seats = 7");
    run(&mut app);
    tagged(&app, "Run this on “sample”?");
    assert!(app.query_by_label_contains("The statement changes data or schema:").is_some());
    assert!(!words(&app));
}

#[test]
fn views_say_why_they_cant_be_edited() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    open_table(&mut app, "scale_customers");
    focus_grid(&mut app, "scale_customers");
    app.key_press(Key::Enter);
    app.run_ok();
    assert!(app.query_by_label("Views can't be edited here yet.").is_some());
    assert_eq!(staged(&app), 0);
}

/// "2019-02-07", as the sample's dates read.
fn is_date(text: &str) -> bool {
    text.len() == 10 && text.as_bytes()[4] == b'-' && text.as_bytes()[7] == b'-'
}

/// Dates line up as numbers do, in the number font, but read from the left
/// as text does (GRID-6).
#[test]
fn dates_are_drawn_in_the_number_font_from_the_left() {
    let (_fx, mut app) = workspace(20, Theme::Light);
    open_table(&mut app, "customers");
    let look = ottosql::fonts::look(&app.ctx);
    let texts = painted(&app);
    let header = texts.iter().find(|(text, ..)| text.starts_with("signed_up")).expect("signed_up's header");
    let dates: Vec<_> = texts.iter().filter(|(text, ..)| is_date(text)).collect();
    assert!(dates.len() >= 10, "{} dates drawn", dates.len());
    for (text, format, rect) in dates {
        assert_eq!(format.font_id, look.number, "{text}");
        assert!((rect.left() - header.2.left()).abs() < 0.5, "{text} isn't under its header's start");
    }
    // Text stays in the table's font.
    let plan = texts.iter().find(|(text, ..)| text == "starter").expect("a plan");
    assert_eq!(plan.1.font_id, look.cell);
}

/// Row numbers are in the number font, a little smaller, NULL in the
/// table's font, in italics, and column names in the table's font; none in
/// the interface's or the labels' font.
#[test]
fn row_numbers_null_and_column_names_are_drawn_in_the_tables_fonts() {
    let (_fx, mut app) = workspace(20, Theme::Light);
    open_table(&mut app, "customers");
    let look = ottosql::fonts::look(&app.ctx);
    let texts = painted(&app);
    let id = texts.iter().find(|(text, ..)| text.starts_with("id")).expect("id's header");
    let numbers: Vec<_> = texts
        .iter()
        .filter(|(text, _, rect)| text.parse::<u64>().is_ok() && rect.right() < id.2.left())
        .collect();
    assert!(numbers.len() >= 10, "{} row numbers drawn", numbers.len());
    for (text, format, _) in numbers {
        assert_eq!(format.font_id, FontId::new(look.cell.size - 2.0, look.number.family.clone()), "{text}");
    }
    // A header's first part is its column's name.
    assert_eq!(id.1.font_id, FontId::new(look.cell.size - 0.5, look.cell.family.clone()));
    let nulls: Vec<_> = texts.iter().filter(|(text, ..)| text == "NULL").collect();
    assert!(!nulls.is_empty(), "no NULL drawn");
    for (_, format, _) in nulls {
        assert_eq!(format.font_id, FontId::new(look.cell.size - 1.0, look.cell.family.clone()));
        assert!(format.italics);
    }
}

/// With column types off, headers show names alone, centred over their
/// columns, and a type shows on resting over its name; with them on, names
/// start from the left, as values do, and nothing pops up.
#[test]
fn headers_without_types_are_centred_with_the_type_on_hover() {
    let (_fx, mut app) = workspace(20, Theme::Light);
    open_table(&mut app, "customers");
    let email = |app: &WorkspaceApp, header: &str| {
        let texts = painted(app);
        let name =
            texts.iter().find(|(t, ..)| t == header).unwrap_or_else(|| panic!("{header} isn't drawn")).2;
        let value = texts.iter().find(|(t, ..)| t.contains('@')).expect("an email").2;
        (name, value)
    };
    let shows_type = |app: &WorkspaceApp| painted(app).iter().any(|(t, ..)| t == "TEXT");
    let (name, value) = email(&app, "emailTEXT");
    assert!((name.left() - value.left()).abs() < 0.5, "from the left");
    app.event(Event::PointerMoved(name.center()));
    app.run_ok();
    assert!(!shows_type(&app), "no tooltip while the type is in the header");

    let table = ottosql::settings::TableText { column_types: false, ..Default::default() };
    ottosql::fonts::apply(&app.ctx, &Default::default(), &table, &Default::default());
    app.run_ok();
    let (name, value) = email(&app, "email");
    assert!(name.left() > value.left() + 20.0, "{name:?} isn't centred over {value:?}");
    app.event(Event::PointerMoved(name.center() + egui::vec2(1.0, 0.0)));
    app.run_ok();
    assert!(shows_type(&app), "resting over email shows its type");
}

/// The row numbers of the rows the last frame filled with `color`.
fn rows_filled(app: &WorkspaceApp, color: egui::Color32) -> Vec<u64> {
    fn walk(shape: &egui::Shape, color: egui::Color32, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(r) if r.fill == color => out.push(r.rect),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, color, out)),
            _ => {}
        }
    }
    let mut fills = Vec::new();
    for clipped in &app.output().shapes {
        walk(&clipped.shape, color, &mut fills);
    }
    let texts = painted(app);
    // The leftmost number in each filled row is its row number, in the gutter.
    fills
        .iter()
        .filter_map(|fill| {
            let numbers =
                texts.iter().filter(|(t, _, r)| t.parse::<u64>().is_ok() && fill.contains(r.center()));
            let first = numbers.min_by(|a, b| a.2.left().total_cmp(&b.2.left()))?;
            first.0.parse().ok()
        })
        .collect()
}

/// Row stripes, on by default, shade every other row, the second, the
/// fourth…; switched off in Settings → Data table, none is.
#[test]
fn row_stripes_shade_every_other_row() {
    let (_fx, mut app) = workspace(20, Theme::Light);
    open_table(&mut app, "customers");
    let stripe = ottosql::theme::Palette::light().stripe;
    let shaded = rows_filled(&app, stripe);
    assert!(shaded.len() >= 5, "{shaded:?}");
    assert!(shaded.iter().all(|n| n % 2 == 0), "{shaded:?}");
    assert_eq!(shaded[..3], [2, 4, 6]);

    let table = ottosql::settings::TableText { row_stripes: false, ..Default::default() };
    ottosql::fonts::apply(&app.ctx, &Default::default(), &table, &Default::default());
    app.run_ok();
    assert_eq!(rows_filled(&app, stripe), Vec::<u64>::new());
}

/// Dates beside numbers and text in the customers table, at 2x.
#[test]
fn render_dates() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 40);
        let mut app = workspace_scaled(&db, theme, Environment::Local, 2.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        open_table(&mut app, "customers");
        app.render().unwrap().save(out.join(format!("dates-{name}.png"))).unwrap();
        // With column types off.
        let table = ottosql::settings::TableText { column_types: false, ..Default::default() };
        ottosql::fonts::apply(&app.ctx, &Default::default(), &table, &Default::default());
        app.run_ok();
        app.render().unwrap().save(out.join(format!("no-types-{name}.png"))).unwrap();
        // Resting over a header shows its type.
        let header =
            painted(&app).into_iter().find(|(t, ..)| t == "signed_up").expect("signed_up's header").2;
        app.event(Event::PointerMoved(header.center()));
        app.run_ok();
        app.render().unwrap().save(out.join(format!("no-types-hover-{name}.png"))).unwrap();
        // Row stripes (on by default) and types, the pointer over a shaded row.
        ottosql::fonts::apply(&app.ctx, &Default::default(), &Default::default(), &Default::default());
        let row =
            painted(&app).into_iter().find(|(t, ..)| t.starts_with("katherine.lovelace3")).expect("row 3").2;
        app.event(Event::PointerMoved(row.center() + egui::vec2(0.0, row.height() * 2.0)));
        app.run_ok();
        app.render().unwrap().save(out.join(format!("stripes-{name}.png"))).unwrap();
    }
}

/// The workspace with a big table open, a selection and a staged edit.
#[test]
fn render_workspace() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let (_fx, mut app) = workspace(500_000, theme);
        let name = if theme == Theme::Light { "light" } else { "dark" };
        // Staged edits in two tables, then back on customers with a selection.
        edit_cell(&mut app, "plans", 0, 1, "trial");
        edit_cell(&mut app, "customers", 3, 1, "ada@lovelace.dev");
        edit_cell(&mut app, "customers", 4, 3, "scale");
        app.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
        app.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
        app.run_ok();
        app.render().unwrap().save(out.join(format!("workspace-{name}.png"))).unwrap();

        app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
        app.run_ok();
        app.render().unwrap().save(out.join(format!("workspace-sql-{name}.png"))).unwrap();
    }
}

/// Opens a query tab and types `sql` into its editor.
fn query(app: &mut WorkspaceApp, sql: &str) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    for ch in sql.chars() {
        if ch == '\n' {
            // egui makes newlines from the Enter key, not from typed text; and
            // Enter would accept an open autocomplete offer, so close it first.
            app.key_press(Key::Escape);
            app.key_press(Key::Enter);
        } else {
            app.event(Event::Text(ch.to_string()));
        }
        app.run_ok();
    }
    // Close any autocomplete offer, so ⌘↩ isn't taken as a choice.
    app.key_press(Key::Escape);
    app.run_ok();
}

fn run(app: &mut WorkspaceApp) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    app.run_ok();
}

#[test]
fn a_query_tab_runs_sql_and_shows_rows() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select name, seats from plans order by id");
    run(&mut app);
    wait_for(&mut app, "3 rows · ");
    assert!(app.query_by_role_and_label(Role::Grid, "Query results").is_some());
    assert_eq!(app.state().workspace.as_ref().unwrap().query_tabs(), 1);
}

#[test]
fn dates_in_query_results_are_drawn_in_the_number_font() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select name, signed_up from customers order by id limit 5");
    run(&mut app);
    wait_for(&mut app, "5 rows · ");
    let look = ottosql::fonts::look(&app.ctx);
    let texts = painted(&app);
    let dates: Vec<_> = texts.iter().filter(|(text, ..)| is_date(text)).collect();
    assert_eq!(dates.len(), 5);
    for (text, format, _) in dates {
        assert_eq!(format.font_id, look.number, "{text}");
    }
}

#[test]
fn errors_point_at_their_line_and_show_in_the_editor() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select id\nfrom plans\nwhere id = 1\nlimt 5");
    run(&mut app);
    wait_for(&mut app, "(line 4, column 1)");
    app.get_by_label("Show in editor").click();
    app.run_ok();
    assert!(app.get_by_label("SQL editor").is_focused());
}

#[test]
fn writes_report_rows_affected_and_prod_asks_first() {
    let (_fx, db, mut app) = sample_workspace(Environment::Prod);
    query(&mut app, "update plans set seats = 7");
    run(&mut app);
    assert!(app.query_by_label("Run this on “sample”?").is_some());
    assert_eq!(query_text(&db, "SELECT CAST(seats AS TEXT) FROM plans WHERE id = 1").as_deref(), Some("3"));
    app.get_by_label("Run").click();
    wait_for(&mut app, "3 rows affected");
    assert_eq!(query_text(&db, "SELECT CAST(seats AS TEXT) FROM plans WHERE id = 1").as_deref(), Some("7"));
}

#[test]
fn autocomplete_fetches_columns_for_an_alias() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select p. from plans p");
    // Put the cursor after "p." and ask for suggestions.
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::ArrowUp);
    for _ in 0.."select p.".len() {
        app.key_press(Key::ArrowRight);
    }
    app.run_ok();
    app.key_press_modifiers(Modifiers::CTRL, Key::Space);
    wait_until(&mut app, "the plans columns", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "monthly_price").is_some()
    });
}

/// A SQLite file whose orders point at customers, and whose order lines
/// point at orders.
fn shop_with_keys() -> (Fixture, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("keys.sqlite3");
    std::fs::File::create(&db).unwrap();
    sqlite_run(
        &db,
        "CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT);
         CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), total NUMERIC);
         CREATE TABLE order_lines (order_id INTEGER REFERENCES orders(id), sku TEXT);",
    );
    let mut app = workspace_tagged(&db, Theme::Light, Environment::Local);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "orders").is_some()
    });
    (fx, app)
}

fn wait_to_offer(app: &mut WorkspaceApp, what: &str) {
    wait_until(app, what, |a| a.query_by_role_and_label(Role::ListBoxOption, what).is_some());
}

/// After JOIN, the tables the file's foreign keys link with, either way, with
/// their ON clauses, read from the tables' structure as the query names them.
#[test]
fn autocomplete_joins_by_the_file_s_foreign_keys() {
    let (_fx, mut app) = shop_with_keys();
    query(&mut app, "select * from orders o join ");
    app.key_press_modifiers(Modifiers::CTRL, Key::Space);
    // The table its key points at, and the table whose key points at it.
    wait_to_offer(&mut app, "customers c ON c.id = o.customer_id");
    wait_to_offer(&mut app, "order_lines ol ON ol.order_id = o.id");
    app.key_press(Key::Enter);
    app.run_ok();
    let text = app.state().workspace.as_ref().unwrap().editor_text().unwrap_or_default().to_owned();
    assert_eq!(text, "select * from orders o join customers c ON c.id = o.customer_id");
}

/// A WITH's columns and INSERT's column list, on a real file's tables.
#[test]
fn autocomplete_knows_with_and_insert_on_a_file() {
    let (_fx, mut app) = shop_with_keys();
    // `query` closes the list after typing: Ctrl+Space opens it again.
    query(
        &mut app,
        "with big as (select id, total from orders where total > 100) select * from big b where b.",
    );
    app.key_press_modifiers(Modifiers::CTRL, Key::Space);
    wait_to_offer(&mut app, "total");
    app.key_press(Key::Escape);
    app.run_ok();
    query(&mut app, "insert into orders (id, ");
    app.key_press_modifiers(Modifiers::CTRL, Key::Space);
    wait_to_offer(&mut app, "customer_id");
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "id").is_none(), "listed already");
}

#[test]
fn command_w_closes_the_query_tab_not_the_window() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select 1");
    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().query_tabs(), 0);
    assert!(app.state().actions.is_empty());
}

fn run_all(app: &mut WorkspaceApp) {
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Enter);
    app.run_ok();
}

/// A thousand-odd rows from nothing: a WITH ... SELECT, which a LIMIT can follow.
const NUMBERS: &str =
    "with recursive n(i) as (select 1 union all select i + 1 from n where i < 5000) select i from n";

#[test]
fn run_all_gives_each_statement_a_tab_and_lists_them_in_messages() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(
        &mut app,
        "select name from plans order by id;\nupdate plans set seats = seats;\nselect count(*) from plans;",
    );
    run_all(&mut app);
    wait_for(&mut app, "3 statements · 2 results");
    for tab in ["Line 1", "Line 2", "Line 3", "Messages"] {
        assert!(app.query_by_role_and_label(Role::Tab, tab).is_some(), "{tab}");
    }
    // The first statement's rows are in front.
    assert!(app.query_by_role_and_label(Role::Grid, "Query results").is_some());
    app.get_by_role_and_label(Role::Tab, "Line 2").click();
    app.run_ok();
    // The panel says what it did; so does the status bar, naming the line.
    assert!(app.query_by_label_contains("Query 1 · line 2 · 3 rows affected").is_some());
    app.get_by_role_and_label(Role::Tab, "Messages").click();
    app.run_ok();
    assert!(app.query_by_label("line 3").is_some());
}

#[test]
fn run_all_stops_at_the_first_error_and_brings_it_forward() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select 1;\nselec 2;\nselect 3;");
    run_all(&mut app);
    wait_for(&mut app, "1 of 3 ran · stopped at line 2");
    assert!(app.query_by_label_contains("(line 2, column 1)").is_some(), "the error is in front");
    assert!(app.query_by_role_and_label(Role::Tab, "Line 3").is_none(), "the rest didn't run");
    app.get_by_role_and_label(Role::Tab, "Messages").click();
    app.run_ok();
    assert!(app.query_by_label("not run").is_some());
}

/// A tooltip gives what it's on and its shortcut on one row, and anything more below.
#[test]
fn a_tooltip_has_its_shortcut_on_its_first_row() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    let rows = |app: &WorkspaceApp| -> Vec<String> { painted(app).into_iter().map(|(t, ..)| t).collect() };

    app.get_by_label("New query").hover();
    app.run_ok();
    assert!(rows(&app).iter().any(|t| t == "New queryCtrl+T"), "{:?}", rows(&app));
    assert!(rows(&app).iter().any(|t| t == "A query tab on this connection"), "{:?}", rows(&app));

    app.get_by_label("New window").hover();
    app.run_ok();
    assert!(rows(&app).iter().any(|t| t == "New windowCtrl+Shift+N"), "{:?}", rows(&app));
}

/// + Insert keeps its shortcut in its tooltip, not on the button.
#[test]
fn the_row_button_has_its_shortcut_only_in_its_tooltip() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    double_click(&mut app, Role::ListBoxOption, "plans");
    wait_until(&mut app, "its rows", |a| a.state().stats().cache.rows > 0);
    let key = |app: &WorkspaceApp| painted(app).iter().any(|(t, ..)| t.contains("Ctrl+I"));
    assert!(!key(&app), "not on the button");
    app.get_by_label("Insert").hover();
    app.run_ok();
    let rows: Vec<String> = painted(&app).into_iter().map(|(t, ..)| t).collect();
    let first = rows.iter().position(|t| t == "A new rowCtrl+I").expect("the first row");
    assert_eq!(rows[first + 1], "At the top until it's committed");
}

/// Where the splitter above a query tab's results is: 7 points above the Run
/// button, at the top of the panel.
fn results_edge(app: &WorkspaceApp) -> f32 {
    app.get_by_role_and_label(Role::Button, "Run current").rect().top() - 7.0
}

/// Drags that splitter by `dy`, above Run current: the AI panel, open from
/// the start, covers the right of the tab.
fn drag_results_edge(app: &mut WorkspaceApp, dy: f32) {
    let x = app.get_by_role_and_label(Role::Button, "Run current").rect().center().x;
    let from = egui::pos2(x, results_edge(app));
    let to = from + egui::vec2(0.0, dy);
    let button = egui::PointerButton::Primary;
    app.event(Event::PointerMoved(from));
    app.run_ok();
    app.event(Event::PointerButton { pos: from, button, pressed: true, modifiers: Modifiers::NONE });
    app.step();
    app.event(Event::PointerMoved(to));
    app.step();
    app.event(Event::PointerButton { pos: to, button, pressed: false, modifiers: Modifiers::NONE });
    app.step();
    app.event(Event::PointerGone);
    app.run_ok();
}

/// What the text holding `start` is cut off at.
fn clip_of_text(app: &WorkspaceApp, start: &str) -> egui::Rect {
    fn holds(shape: &egui::Shape, start: &str) -> bool {
        match shape {
            egui::Shape::Text(text) => text.galley.job.text.starts_with(start),
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| holds(s, start)),
            _ => false,
        }
    }
    app.output().shapes.iter().find(|c| holds(&c.shape, start)).unwrap().clip_rect
}

#[test]
fn the_editor_stops_at_the_splitter_however_far_it_is_dragged() {
    for height in [600.0, 1000.0, 1400.0] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 10);
        let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1200.0, height));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        query(&mut app, "select 1;\n\nselect 2;\n\nselect 3;");
        drag_results_edge(&mut app, -2_000.0);

        let edge = results_edge(&app);
        let clip = clip_of_text(&app, "select 1;");
        assert!(
            clip.bottom() <= edge + 1.0,
            "{height}: drawn to {}, the splitter's at {edge}",
            clip.bottom()
        );
        // At every window size it goes as far, and leaves two lines to type in.
        assert!((42.0..=50.0).contains(&clip.height()), "{height}: {} of editor", clip.height());

        // And back down, from the splitter, with the editor full up to it.
        drag_results_edge(&mut app, 2_000.0);
        assert!(results_edge(&app) > edge + 200.0, "{height}: dragged back, to {}", results_edge(&app));
    }
}

#[test]
fn messages_tell_apart_statements_that_start_alike() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select name,\n       seats\nfrom plans;\n\nselect name,\n\tmonthly_price\nfrom plans;");
    run_all(&mut app);
    wait_for(&mut app, "2 statements · 2 results");
    app.get_by_role_and_label(Role::Tab, "Messages").click();
    app.run_ok();
    assert!(app.query_by_label_contains("select name, seats from plans").is_some());
    assert!(app.query_by_label_contains("select name, monthly_price from plans").is_some());
}

#[test]
fn a_query_without_a_limit_gets_the_row_limit_and_one_with_its_own_keeps_it() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, NUMBERS);
    run(&mut app);
    wait_for(&mut app, "1,000 rows · ");
    assert!(app.query_all_by_label_contains("LIMIT 1,000 added").next().is_some());

    // Its own LIMIT: run as written.
    query(&mut app, &format!("{NUMBERS} limit 7"));
    run(&mut app);
    wait_for(&mut app, "7 rows · ");
    assert!(app.query_by_label_contains("added").is_none());
}

#[test]
fn the_row_limit_applies_and_becomes_the_default_for_new_tabs() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, NUMBERS);
    app.get_by_label("Row limit").click();
    app.run_ok();
    app.get_by_label("No limit").click();
    app.run_ok();
    run(&mut app);
    wait_for(&mut app, "5,000 rows · ");
    assert_eq!(ottosql::settings::running(&app.ctx).row_limit, ottosql::settings::RowLimit(None));
    assert!(app.state().actions.contains(&Action::SaveSettings), "{:?}", app.state().actions);
}

#[test]
fn a_selection_runs_instead_of_the_current_statement() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select 1;\nselect 2;");
    assert!(app.query_by_label("Run current").is_some());
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.run_ok();
    app.get_by_label("Run selection").click();
    app.run_ok();
    wait_for(&mut app, "2 statements · 2 results");
}

#[test]
fn prod_asks_once_for_a_script_and_dont_ask_again_sticks() {
    let (_fx, db, mut app) = sample_workspace(Environment::Prod);
    query(&mut app, "update plans set seats = 7;\nselect 1;\nupdate plans set seats = 8;");
    run_all(&mut app);
    assert!(app.query_by_label("Run 3 statements on “sample”?").is_some());
    assert!(app.query_by_label_contains("2 of them change data or schema").is_some());
    app.get_by_label("Don't ask again on Staging or Prod connections").click();
    app.run_ok();
    app.get_by_label("Run").click();
    wait_for(&mut app, "3 statements · 1 result");
    assert_eq!(query_text(&db, "SELECT CAST(seats AS TEXT) FROM plans WHERE id = 1").as_deref(), Some("8"));
    assert!(!ottosql::settings::running(&app.ctx).confirm_writes);
    assert!(app.state().actions.contains(&Action::SaveSettings));

    // From now on, writes run without asking.
    query(&mut app, "update plans set seats = 9");
    run(&mut app);
    wait_for(&mut app, "3 rows affected");
    assert!(app.query_by_label_contains("Run this on").is_none());
}

/// A query tab with results, and one mid-autocomplete.
#[test]
fn render_query_tab() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 2_000);
        let mut app = workspace_on(&db, theme);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        let name = if theme == Theme::Light { "light" } else { "dark" };
        query(
            &mut app,
            "-- revenue by plan\nselect plan, count(*) as customers, round(sum(mrr), 2) as mrr\nfrom customers\nwhere signed_up >= '2020-01-01'\ngroup by plan\norder by mrr desc;",
        );
        run(&mut app);
        wait_for(&mut app, "3 rows · ");
        app.render().unwrap().save(out.join(format!("query-{name}.png"))).unwrap();

        query(&mut app, "select * from customers c where c.");
        app.key_press_modifiers(Modifiers::CTRL, Key::Space);
        wait_until(&mut app, "the customers columns", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "email").is_some()
        });
        app.render().unwrap().save(out.join(format!("query-complete-{name}.png"))).unwrap();
        app.key_press(Key::Escape);

        // A script: a tab per statement, Messages, and a failure part-way.
        query(
            &mut app,
            "-- monthly check-in\nselect id, name, seats, monthly_price\nfrom plans\norder by id;\n\nupdate customers\nset plan = 'growth'\nwhere plan = 'starter' and mrr > 300;\n\nselect plan, count(*) as customers\nfrom customers\ngrup by plan;\n\nselect 1;",
        );
        run_all(&mut app);
        wait_for(&mut app, "2 of 4 ran");
        app.render().unwrap().save(out.join(format!("query-failed-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Tab, "Messages").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("query-messages-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Tab, "Line 6").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("query-done-{name}.png"))).unwrap();
    }
}

/// Counts for longer than any test would wait.
const ENDLESS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 100000000000) SELECT count(*) FROM c";

fn wait_for_stop_button(app: &mut WorkspaceApp) {
    wait_until(app, "the Stop button", |a| a.query_by_role_and_label(Role::Button, "Stop").is_some());
}

#[test]
fn stop_ends_a_run_and_the_query_connection_keeps_its_state() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "create temp table kept (x);");
    run(&mut app);
    wait_for(&mut app, "Done ·");

    query(&mut app, ENDLESS);
    run(&mut app);
    wait_for_stop_button(&mut app);
    app.get_by_role_and_label(Role::Button, "Stop").click();
    wait_for(&mut app, "Stopped at line 1");
    assert!(app.query_by_role_and_label(Role::Button, "Stop").is_none());
    assert!(app.query_by_label_contains("The database stopped it before it finished.").is_some());

    // On the same connection: the temporary table lives only there.
    query(&mut app, "select count(*) from kept;");
    run(&mut app);
    wait_for(&mut app, "1 row ·");
}

#[test]
fn command_period_stops_a_run_and_the_statements_after_it() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, &format!("select 1;\n{ENDLESS};\nselect 2;"));
    app.get_by_label("Run all").click();
    wait_for_stop_button(&mut app);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Period);
    wait_for(&mut app, "1 of 3 ran · stopped at line 2");
    assert!(app.query_by_label("Run current").is_some());
}

#[test]
fn a_finished_run_offers_no_stop_and_the_key_does_nothing() {
    let (_fx, _db, mut app) = sample_workspace(Environment::Local);
    query(&mut app, "select 1;");
    run(&mut app);
    wait_for(&mut app, "1 row ·");
    assert!(app.query_by_role_and_label(Role::Button, "Stop").is_none());
    app.key_press_modifiers(Modifiers::COMMAND, Key::Period);
    app.run_ok();
    assert!(app.query_by_label_contains("Stopped").is_none());
}

#[test]
fn render_stopping_a_run() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 20);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1100.0, 560.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        query(&mut app, ENDLESS);
        run(&mut app);
        wait_for_stop_button(&mut app);
        let name = if theme == Theme::Light { "light" } else { "dark" };
        app.render().unwrap().save(out.join(format!("stop-running-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Stop").click();
        wait_for(&mut app, "Stopped at line 1");
        app.render().unwrap().save(out.join(format!("stop-stopped-{name}.png"))).unwrap();
    }
}
