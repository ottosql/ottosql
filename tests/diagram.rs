//! Diagram, a table tab's third view beside Data and Structure (WS-16,
//! design/diagram-screen.html): a table in the middle, what points at it on
//! the left and what it points at on the right, over a small SQLite school.

mod common;

use common::*;
use egui::accesskit::Toggled;
use egui::{Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::model::Environment;
use ottosql::workspace::DiagramShown;

/// Keys both ways between teachers and groups, a key on itself, and a view.
const SCHOOL: &str = "
CREATE TABLE subjects (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
    parent_id INTEGER REFERENCES subjects(id), created_at TEXT);
CREATE TABLE teachers (id INTEGER PRIMARY KEY, first_name TEXT, last_name TEXT, email TEXT,
    home_group_id INTEGER REFERENCES groups(id), hired_on DATE);
CREATE TABLE groups (id INTEGER PRIMARY KEY, name TEXT, year INTEGER,
    teacher_id INTEGER REFERENCES teachers(id), room TEXT);
CREATE TABLE lessons (id INTEGER PRIMARY KEY, name TEXT NOT NULL, description TEXT,
    subject_id INTEGER REFERENCES subjects(id), group_id INTEGER REFERENCES groups(id),
    teacher_id INTEGER REFERENCES teachers(id), starts_at TEXT);
CREATE TABLE attendance (id INTEGER PRIMARY KEY, lesson_id INTEGER REFERENCES lessons(id),
    present BOOLEAN, noted_at TEXT);
CREATE TABLE homework (id INTEGER PRIMARY KEY, lesson_id INTEGER REFERENCES lessons(id),
    title TEXT, due_on DATE);
CREATE VIEW upcoming AS SELECT * FROM lessons;
INSERT INTO subjects (name) VALUES ('Maths');
INSERT INTO lessons (name, subject_id) VALUES ('Fractions', 1);
";

fn school(theme: Theme, scale: f32) -> (Fixture, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("school.sqlite3");
    sql_on_file(&db, SCHOOL);
    let mut app = workspace_sized(&db, theme, Environment::Local, scale, egui::vec2(1280.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "lessons").is_some()
    });
    (fx, app)
}

fn shown(app: &WorkspaceApp) -> Option<DiagramShown> {
    app.state().workspace.as_ref().unwrap().diagram_shown()
}

fn wait_for_middle(app: &mut WorkspaceApp, table: &str) {
    wait_until(app, &format!("{table} in the middle"), |a| shown(a).is_some_and(|s| s.middle == table));
}

fn wait_for_grid(app: &mut WorkspaceApp, table: &str) {
    wait_until(app, &format!("{table}'s rows"), |a| a.query_by_role_and_label(Role::Grid, table).is_some());
}

fn names(side: &[(String, Vec<String>)]) -> Vec<&str> {
    side.iter().map(|(name, _)| name.as_str()).collect()
}

fn rows<'a>(side: &'a [(String, Vec<String>)], table: &str) -> Vec<&'a str> {
    let (_, rows) = side.iter().find(|(name, _)| name == table).unwrap();
    rows.iter().map(String::as_str).collect()
}

fn tabs(app: &WorkspaceApp) -> Vec<String> {
    app.state().workspace.as_ref().unwrap().tab_titles().into_iter().map(str::to_owned).collect()
}

fn enabled(app: &WorkspaceApp, label: &str) -> bool {
    !app.get_by_role_and_label(Role::Button, label).accesskit_node().is_disabled()
}

/// The strip's switch: which views there are, the one on marked with a star.
fn switch(app: &WorkspaceApp) -> Vec<String> {
    ["Data", "Structure", "Diagram"]
        .into_iter()
        .filter_map(|label| {
            let on = app.query_by_role_and_label(Role::RadioButton, label)?.accesskit_node().toggled();
            Some(if on == Some(Toggled::True) { format!("{label}*") } else { label.to_owned() })
        })
        .collect()
}

/// The table the list has picked.
fn picked_in_list(app: &WorkspaceApp) -> Vec<String> {
    app.query_all_by_role(Role::ListBoxOption)
        .filter(|row| row.accesskit_node().toggled() == Some(Toggled::True))
        .filter_map(|row| row.accesskit_node().label())
        .collect()
}

fn click(app: &mut WorkspaceApp, role: Role, label: &str) {
    app.get_by_role_and_label(role, label).click();
    app.run_ok();
}

/// A table's menu in the list, its Open submenu shown.
fn open_submenu(app: &mut WorkspaceApp, table: &str) {
    app.get_by_role_and_label(Role::ListBoxOption, table).click_secondary();
    app.run_ok();
    click(app, Role::Button, "Open");
}

/// Data, Structure or Diagram from a table's Open submenu in the list.
fn open_from_list(app: &mut WorkspaceApp, table: &str, view: &str) {
    open_submenu(app, table);
    click(app, Role::Button, view);
}

/// Diagram from a table's menu in the list.
fn show_from_list(app: &mut WorkspaceApp, table: &str) {
    open_from_list(app, table, "Diagram");
    wait_for_middle(app, table);
}

/// ⇧⌘D, round Data, Structure and Diagram.
fn next_view(app: &mut WorkspaceApp) {
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::D);
    app.run_ok();
}

#[test]
fn show_diagram_puts_a_table_between_what_points_at_it_and_what_it_points_at() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    show_from_list(&mut app, "lessons");
    let s = shown(&app).unwrap();
    assert_eq!(names(&s.left), ["attendance", "homework"]);
    // In the order of the middle table's columns: subject_id, group_id, teacher_id.
    assert_eq!(names(&s.right), ["subjects", "groups", "teachers"]);
    assert_eq!(
        s.middle_rows,
        ["id", "name", "description", "subject_id", "group_id", "teacher_id", "starts_at"]
    );
    // The others show their key and the columns that link, each side its own.
    assert_eq!(rows(&s.left, "homework"), ["id", "lesson_id"]);
    assert_eq!(rows(&s.right, "groups"), ["id"]);
    // The table's own tab, on its third view.
    assert_eq!(tabs(&app), ["lessons"]);
    assert_eq!(switch(&app), ["Data", "Structure", "Diagram*"]);
    wait_for(&mut app, "lessons · 7 columns · referenced by 2 tables · references 3 tables");
}

#[test]
fn a_table_on_both_sides_and_one_pointing_at_itself() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    show_from_list(&mut app, "teachers");
    let s = shown(&app).unwrap();
    assert_eq!(names(&s.left), ["groups", "lessons"]);
    assert_eq!(names(&s.right), ["groups"]);
    // On the left groups shows its key pointing here; on the right, the column pointed at.
    assert_eq!(rows(&s.left, "groups"), ["id", "teacher_id"]);
    assert_eq!(rows(&s.right, "groups"), ["id"]);
    assert_eq!(app.query_all_by_role_and_label(Role::Button, "groups").count(), 2);

    show_from_list(&mut app, "subjects");
    let s = shown(&app).unwrap();
    assert_eq!((names(&s.left), names(&s.right)), (vec!["lessons"], vec![]));
    wait_for(&mut app, "references only itself");
}

#[test]
fn a_view_has_no_diagram() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    // Opened while a table's tab is on Diagram, a view shows its rows.
    show_from_list(&mut app, "lessons");
    double_click(&mut app, Role::ListBoxOption, "upcoming");
    wait_for_grid(&mut app, "upcoming");
    assert_eq!(switch(&app), ["Data*", "Structure"]);
    next_view(&mut app);
    assert_eq!(switch(&app), ["Data", "Structure*"]);
    next_view(&mut app);
    assert_eq!(switch(&app), ["Data*", "Structure"]);

    // Its menu offers Data and Structure.
    open_submenu(&mut app, "upcoming");
    assert!(app.query_by_role_and_label(Role::Button, "Export…").is_some());
    assert!(app.query_by_role_and_label(Role::Button, "Structure").is_some());
    assert!(app.query_by_role_and_label(Role::Button, "Diagram").is_none());
}

#[test]
fn a_tables_menu_in_the_list_opens_it_on_any_of_its_views() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    open_submenu(&mut app, "lessons");
    for view in ["Data", "Structure", "Diagram"] {
        assert!(app.query_by_role_and_label(Role::Button, view).is_some(), "{view}");
    }
    app.key_press(Key::Escape);
    app.run_ok();

    open_from_list(&mut app, "lessons", "Structure");
    wait_until(&mut app, "the DDL", |a| a.query_by_role_and_label(Role::Code, "DDL").is_some());
    open_from_list(&mut app, "lessons", "Data");
    wait_for_grid(&mut app, "lessons");
    show_from_list(&mut app, "lessons");
    assert_eq!(tabs(&app), ["lessons"]);

    // Another table on Data, though the tab in front is on Diagram.
    open_from_list(&mut app, "homework", "Data");
    wait_for_grid(&mut app, "homework");
    assert_eq!(tabs(&app), ["lessons", "homework"]);
}

#[test]
fn the_switch_and_its_key_go_round_data_structure_and_diagram() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    double_click(&mut app, Role::ListBoxOption, "lessons");
    wait_for_grid(&mut app, "lessons");
    assert_eq!(switch(&app), ["Data*", "Structure", "Diagram"]);
    next_view(&mut app);
    wait_until(&mut app, "the DDL", |a| a.query_by_role_and_label(Role::Code, "DDL").is_some());
    next_view(&mut app);
    wait_for_middle(&mut app, "lessons");
    assert_eq!(switch(&app), ["Data", "Structure", "Diagram*"]);
    next_view(&mut app);
    wait_for_grid(&mut app, "lessons");
    click(&mut app, Role::RadioButton, "Diagram");
    wait_for_middle(&mut app, "lessons");
    assert_eq!(tabs(&app), ["lessons"]);

    // A table opened from the list starts on the view of the tab in front.
    double_click(&mut app, Role::ListBoxOption, "homework");
    wait_for_middle(&mut app, "homework");
    assert_eq!(tabs(&app), ["lessons", "homework"]);

    // Open › Diagram brings a table's own tab forward, on Diagram.
    click(&mut app, Role::RadioButton, "Data");
    wait_for_grid(&mut app, "homework");
    click(&mut app, Role::Tab, "lessons");
    show_from_list(&mut app, "homework");
    assert_eq!(tabs(&app), ["lessons", "homework"]);
}

#[test]
fn a_table_clicked_goes_in_the_middle_of_the_same_tab_and_back_brings_the_last_as_it_was() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    show_from_list(&mut app, "lessons");
    click(&mut app, Role::Button, "Show 2 more columns of homework");
    assert_eq!(rows(&shown(&app).unwrap().left, "homework"), ["id", "lesson_id", "title", "due_on"]);
    assert!(!enabled(&app, "Back"));

    click(&mut app, Role::Button, "teachers");
    wait_for_middle(&mut app, "teachers");
    // Still lessons' tab; the list picks the table in the middle.
    assert_eq!(tabs(&app), ["lessons"]);
    assert_eq!(picked_in_list(&app), ["teachers"]);
    assert!(enabled(&app, "Back") && !enabled(&app, "Forward"));
    wait_for(&mut app, "teachers · 6 columns");

    // Data is the tab's own table's, and Diagram is as it was left.
    click(&mut app, Role::RadioButton, "Data");
    wait_for_grid(&mut app, "lessons");
    assert_eq!(picked_in_list(&app), ["lessons"]);
    click(&mut app, Role::RadioButton, "Diagram");
    wait_for_middle(&mut app, "teachers");
    assert_eq!(picked_in_list(&app), ["teachers"]);

    click(&mut app, Role::Button, "Back");
    wait_for_middle(&mut app, "lessons");
    assert_eq!(rows(&shown(&app).unwrap().left, "homework"), ["id", "lesson_id", "title", "due_on"]);

    app.key_press_modifiers(Modifiers::COMMAND, Key::CloseBracket);
    app.run_ok();
    wait_for_middle(&mut app, "teachers");
    app.key_press_modifiers(Modifiers::COMMAND, Key::OpenBracket);
    app.run_ok();
    wait_for_middle(&mut app, "lessons");

    // Clicked in afresh, a table starts as tables do.
    click(&mut app, Role::Button, "attendance");
    wait_for_middle(&mut app, "attendance");
    click(&mut app, Role::Button, "lessons");
    wait_for_middle(&mut app, "lessons");
    assert_eq!(rows(&shown(&app).unwrap().left, "homework"), ["id", "lesson_id"]);
    assert!(!enabled(&app, "Forward"));
}

#[test]
fn home_brings_the_tabs_own_table_back_as_it_was_left() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    show_from_list(&mut app, "lessons");
    click(&mut app, Role::Button, "Show 2 more columns of homework");
    assert!(!enabled(&app, "Home"));

    click(&mut app, Role::Button, "teachers");
    wait_for_middle(&mut app, "teachers");
    // groups is on both sides of teachers.
    app.query_all_by_role_and_label(Role::Button, "groups").next().unwrap().click();
    app.run_ok();
    wait_for_middle(&mut app, "groups");
    assert!(enabled(&app, "Home"));

    click(&mut app, Role::Button, "Home");
    wait_for_middle(&mut app, "lessons");
    assert_eq!(rows(&shown(&app).unwrap().left, "homework"), ["id", "lesson_id", "title", "due_on"]);
    assert!(!enabled(&app, "Home") && !enabled(&app, "Back") && enabled(&app, "Forward"));
    assert_eq!(picked_in_list(&app), ["lessons"]);
    click(&mut app, Role::Button, "Forward");
    wait_for_middle(&mut app, "teachers");

    // Open › Diagram on the tab's own table goes home too.
    show_from_list(&mut app, "lessons");
    assert!(!enabled(&app, "Back"));
    assert_eq!(tabs(&app), ["lessons"]);
}

#[test]
fn a_whole_side_opens_and_closes_from_beside_its_heading() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    show_from_list(&mut app, "lessons");
    assert!(enabled(&app, "Expand all on the left") && !enabled(&app, "Collapse all on the left"));
    click(&mut app, Role::Button, "Expand all on the left");
    let s = shown(&app).unwrap();
    assert_eq!(rows(&s.left, "attendance"), ["id", "lesson_id", "present", "noted_at"]);
    assert_eq!(rows(&s.left, "homework"), ["id", "lesson_id", "title", "due_on"]);
    // The other side is left as it was.
    assert_eq!(rows(&s.right, "subjects"), ["id"]);
    assert!(!enabled(&app, "Expand all on the left") && enabled(&app, "Collapse all on the left"));

    click(&mut app, Role::Button, "Collapse all on the left");
    assert_eq!(rows(&shown(&app).unwrap().left, "homework"), ["id", "lesson_id"]);

    // The middle table closes to its keys and the columns that link.
    click(&mut app, Role::Button, "Hide 3 columns of lessons");
    assert_eq!(shown(&app).unwrap().middle_rows, ["id", "subject_id", "group_id", "teacher_id"]);
}

#[test]
fn a_table_opens_from_its_card() {
    let (_fx, mut app) = school(Theme::Light, 1.0);
    show_from_list(&mut app, "lessons");
    app.get_by_role_and_label(Role::Button, "subjects").click_secondary();
    app.run_ok();
    click(&mut app, Role::Button, "Open structure");
    wait_until(&mut app, "the DDL", |a| a.query_by_role_and_label(Role::Code, "DDL").is_some());
    assert_eq!(tabs(&app), ["lessons", "subjects"]);

    click(&mut app, Role::Tab, "lessons");
    assert!(shown(&app).is_some(), "lessons' tab is still on Diagram");
    app.get_by_role_and_label(Role::Button, "homework").click_secondary();
    app.run_ok();
    click(&mut app, Role::Button, "Open data");
    wait_for_grid(&mut app, "homework");
    assert_eq!(tabs(&app), ["lessons", "subjects", "homework"]);
}

#[test]
fn refresh_reads_the_diagram_again() {
    let (fx, mut app) = school(Theme::Light, 1.0);
    show_from_list(&mut app, "lessons");
    sql_on_file(
        &fx.dir.path().join("school.sqlite3"),
        "CREATE TABLE notes (id INTEGER PRIMARY KEY, lesson_id INTEGER REFERENCES lessons(id));",
    );
    app.key_press_modifiers(Modifiers::COMMAND, Key::R);
    app.run_ok();
    wait_until(&mut app, "notes on the left", |a| {
        shown(a).is_some_and(|s| names(&s.left) == ["attendance", "homework", "notes"])
    });
}

/// A table a dozen others point at: more than the view holds.
const HUB: &str = "
CREATE TABLE hub (id INTEGER PRIMARY KEY, name TEXT);
CREATE TABLE t01 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t02 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t03 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t04 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t05 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t06 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t07 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t08 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t09 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t10 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t11 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
CREATE TABLE t12 (id INTEGER PRIMARY KEY, hub_id INTEGER REFERENCES hub(id));
";

fn middle_top(app: &WorkspaceApp) -> f32 {
    app.get_by_role_and_label(Role::Label, "hub").rect().top()
}

#[test]
fn the_picture_scrolls_as_one_and_reset_brings_the_middle_back() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("hub.sqlite3");
    sql_on_file(&db, HUB);
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1280.0, 560.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "hub").is_some()
    });
    show_from_list(&mut app, "hub");
    assert_eq!(shown(&app).unwrap().left.len(), 12);
    // Opened with the middle table in the middle, where Reset has nothing to do.
    assert!(!enabled(&app, "Reset view"));
    let centred = middle_top(&app);

    let wheel = |app: &mut WorkspaceApp, dy: f32| {
        app.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        app.run_ok();
    };
    app.event(egui::Event::PointerMoved(egui::pos2(900.0, 300.0)));
    wheel(&mut app, -250.0);
    assert!(middle_top(&app) < centred - 100.0, "{} {centred}", middle_top(&app));
    assert!(enabled(&app, "Reset view"));

    app.get_by_role_and_label(Role::Button, "Reset view").click();
    for _ in 0..4 {
        app.step();
    }
    app.run_ok();
    assert!((middle_top(&app) - centred).abs() < 1.0, "{} {centred}", middle_top(&app));
    assert!(!enabled(&app, "Reset view"));

    // A table closed stays where it is on screen, though its column, shorter
    // than the tallest, is centred again.
    click(&mut app, Role::Button, "Hide 1 column of hub");
    assert_eq!(shown(&app).unwrap().middle_rows, ["id"]);
    assert!((middle_top(&app) - centred).abs() < 1.0, "{} {centred}", middle_top(&app));
    assert!(app.query_by_role_and_label(Role::Button, "Show 1 more column of hub").is_some());
}

#[test]
fn render_the_diagram() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let name = if theme == Theme::Light { "light" } else { "dark" };
        let (_fx, mut app) = school(theme, 2.0);
        show_from_list(&mut app, "lessons");
        click(&mut app, Role::Button, "Show 2 more columns of homework");
        app.render().unwrap().save(out.join(format!("diagram-{name}.png"))).unwrap();
        // Pointing at the middle table's key lights what points at it.
        let id = app.get_by_role_and_label(Role::Label, "lessons").rect();
        app.event(egui::Event::PointerMoved(egui::pos2(id.left() + 40.0, id.top() + 32.0 + 3.0 + 12.0)));
        app.run_ok();
        app.render().unwrap().save(out.join(format!("diagram-lit-{name}.png"))).unwrap();
        // Walked to teachers in lessons' tab, with Back and Home lit.
        click(&mut app, Role::Button, "teachers");
        wait_for_middle(&mut app, "teachers");
        app.event(egui::Event::PointerMoved(egui::pos2(0.0, 0.0)));
        app.run_ok();
        app.render().unwrap().save(out.join(format!("diagram-teachers-{name}.png"))).unwrap();
        show_from_list(&mut app, "subjects");
        app.render().unwrap().save(out.join(format!("diagram-itself-{name}.png"))).unwrap();
    }
}

/// The README's third screenshot: lessons between the tables that point at it and those it
/// points at; light and dark.
#[test]
fn render_readme_diagram() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("school.sqlite3");
        sql_on_file(&db, SCHOOL);
        let mut app = readme_workspace(&db, "school", theme, 800.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "lessons").is_some()
        });
        show_from_list(&mut app, "lessons");
        click(&mut app, Role::Button, "Show 2 more columns of homework");
        for_the_readme(&mut app);
        app.render().unwrap().save(out.join(readme_png("diagram", theme))).unwrap();
    }
}

#[test]
fn render_the_list_menu() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let name = if theme == Theme::Light { "light" } else { "dark" };
        let (_fx, mut app) = school(theme, 2.0);
        double_click(&mut app, Role::ListBoxOption, "lessons");
        wait_for_grid(&mut app, "lessons");
        app.get_by_role_and_label(Role::ListBoxOption, "homework").click_secondary();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Open").hover();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("list-menu-{name}.png"))).unwrap();
    }
}
