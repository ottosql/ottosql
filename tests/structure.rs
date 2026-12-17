//! The structure view of a table tab (WS-9, proposal 03), over a SQLite shop
//! with keys both ways, checks, indexes, a trigger, comments and a view.

mod common;

use common::*;
use egui::{Key, Modifiers, OutputCommand, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::model::Environment;

fn shop(theme: Theme) -> (Fixture, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    let mut app = workspace_sized(&db, theme, Environment::Local, 1.0, egui::vec2(1280.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    (fx, app)
}

/// Opens a table and switches its tab to Structure.
fn structure_of(app: &mut WorkspaceApp, table: &str) {
    double_click(app, Role::ListBoxOption, table);
    app.run_ok();
    if app.query_by_role_and_label(Role::Code, "DDL").is_none() {
        app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    }
    wait_for_ddl(app);
}

fn wait_for_ddl(app: &mut WorkspaceApp) {
    wait_until(app, "the DDL", |a| {
        a.query_by_role_and_label(Role::Code, "DDL").is_some()
            || a.query_by_role_and_label(Role::Code, "Definition").is_some()
    });
}

fn ddl(app: &WorkspaceApp) -> String {
    app.get_by_role_and_label(Role::Code, "DDL").accesskit_node().value().unwrap_or_default()
}

fn expanded(app: &WorkspaceApp, heading: &str) -> Option<bool> {
    app.get_by_role_and_label(Role::Button, heading).accesskit_node().data().is_expanded()
}

fn lit(app: &WorkspaceApp) -> Vec<usize> {
    app.state().workspace.as_ref().unwrap().structure_lit()
}

/// Drags the DDL panel's left edge sideways by `dx`.
fn drag_ddl_edge(app: &mut WorkspaceApp, dx: f32) {
    // The panel's edge is 14 points left of its title.
    let title = app.get_by_role_and_label(Role::Label, "DDL").rect();
    drag_sideways(app, egui::pos2(title.left() - 14.0, title.bottom() + 100.0), dx);
}

/// The DDL panel's left edge, where its code starts: this outlasts the title.
fn ddl_edge(app: &WorkspaceApp) -> f32 {
    app.get_by_role_and_label(Role::Code, "DDL").rect().left()
}

#[test]
fn a_table_tab_switches_between_its_rows_and_its_structure() {
    let (_fx, mut app) = shop(Theme::Light);
    double_click(&mut app, Role::ListBoxOption, "customers");
    wait_until(&mut app, "the grid", |a| a.query_by_role_and_label(Role::Grid, "customers").is_some());
    assert!(app.query_by_label_contains("table · 2 rows").is_some());

    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::D);
    wait_for_ddl(&mut app);
    assert!(ddl(&app).starts_with("CREATE TABLE customers (\n    id INTEGER PRIMARY KEY,"), "{}", ddl(&app));
    assert!(app.query_by_role_and_label(Role::Grid, "customers").is_none());
    for heading in ["Columns", "Indexes", "Foreign keys", "Checks", "Triggers"] {
        assert_eq!(expanded(&app, heading), Some(true), "{heading}");
    }
    // An empty section is just its heading, with nothing to fold.
    assert!(app.query_by_role_and_label(Role::Button, "Referenced by").is_none());
    assert!(app.query_by_role_and_label(Role::Label, "Referenced by").is_some());
    assert!(
        app.query_by_label_contains("9 columns · 3 indexes · 1 foreign key · 1 check · 1 trigger").is_some()
    );
    // SQLite's own notes: the rowid key, and whether keys are checked here.
    assert!(app.query_by_label("id is the table's rowid, so it needs no index of its own.").is_some());
    assert!(app.query_by_label_contains("as it is on this connection").is_some());

    app.get_by_role_and_label(Role::RadioButton, "Data").click();
    wait_until(&mut app, "the grid", |a| a.query_by_role_and_label(Role::Grid, "customers").is_some());
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::D);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Code, "DDL").is_some(), "read once, shown again at once");
}

#[test]
fn pointing_at_a_row_lights_its_ddl_and_a_line_lights_its_rows() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Row, "email").hover();
    app.run_ok();
    assert_eq!(lit(&app), [3]);
    // The check is on mrr's line; the trigger takes four. Folding the sections
    // above brings their rows into view.
    for heading in ["Columns", "Indexes", "Foreign keys"] {
        app.get_by_role_and_label(Role::Button, heading).click();
        app.run_ok();
    }
    app.get_by_role_and_label(Role::Row, "mrr >= 0").hover();
    app.run_ok();
    assert_eq!(lit(&app), [8]);
    app.get_by_role_and_label(Role::Row, "customers_name_trim").hover();
    app.run_ok();
    assert_eq!(lit(&app), [15, 16, 17, 18]);

    // The pointer on line 5 of the DDL, plan's, which defines its foreign key too.
    let code = app.get_by_role_and_label(Role::Code, "DDL").rect();
    let lines = ddl(&app).lines().count() as f32;
    let line = (code.height() - 22.0) / lines;
    app.event(egui::Event::PointerMoved(egui::pos2(code.center().x, code.top() + 10.0 + line * 4.5)));
    app.run_ok();
    assert_eq!(lit(&app), [5]);
}

#[test]
fn clicking_a_row_brings_its_ddl_line_into_view() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    // Short enough that the trigger's lines start out of view.
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1100.0, 480.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    structure_of(&mut app, "customers");
    for heading in ["Columns", "Indexes", "Foreign keys"] {
        app.get_by_role_and_label(Role::Button, heading).click();
        app.run_ok();
    }
    let code = app.get_by_role_and_label(Role::Code, "DDL").rect();
    // From the keyboard, which also reaches a row scrolled out of the lists' view.
    app.get_by_role_and_label(Role::Row, "customers_name_trim").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    let moved = app.get_by_role_and_label(Role::Code, "DDL").rect();
    assert!(moved.top() < code.top(), "scrolled up to the trigger: {code:?} → {moved:?}");
}

#[test]
fn sections_fold_in_their_own_tab_and_alt_click_folds_them_all() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Button, "Indexes").click();
    app.run_ok();
    assert_eq!(expanded(&app, "Indexes"), Some(false));
    assert!(app.query_by_role_and_label(Role::Row, "customers_plan_idx").is_none());

    // A table opened while Structure shows opens on Structure, with every section open.
    double_click(&mut app, Role::ListBoxOption, "plans");
    wait_for_ddl(&mut app);
    assert!(ddl(&app).starts_with("CREATE TABLE plans"));
    assert_eq!(expanded(&app, "Indexes"), Some(true));

    app.get_by_role_and_label(Role::Tab, "customers").click();
    app.run_ok();
    assert_eq!(expanded(&app, "Indexes"), Some(false), "the fold stays in its tab");
    app.get_by_role_and_label(Role::Button, "Columns").click_modifiers(Modifiers::ALT);
    app.run_ok();
    for heading in ["Columns", "Indexes", "Foreign keys", "Checks", "Triggers"] {
        assert_eq!(expanded(&app, heading), Some(false), "{heading}");
    }
    // A folded section's heading lights when its line is pointed at.
    let code = app.get_by_role_and_label(Role::Code, "DDL").rect();
    app.event(egui::Event::PointerMoved(egui::pos2(code.center().x, code.top() + 30.0)));
    app.run_ok();
    assert!(!lit(&app).is_empty());
}

#[test]
fn keys_lead_to_their_tables_on_structure() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    // In the column's keys, and in the foreign keys' list.
    assert_eq!(app.query_all_by_role_and_label(Role::Link, "→ plans.name").count(), 2);
    // The Key column runs past the list's right edge; it scrolls to it.
    app.query_all_by_role_and_label(Role::Link, "→ plans.name").next().unwrap().scroll_to_me();
    app.run_ok();
    app.query_all_by_role_and_label(Role::Link, "→ plans.name").next().unwrap().click();
    app.run_ok();
    wait_for_ddl(&mut app);
    assert_eq!(app.state().workspace.as_ref().unwrap().active_tab(), Some("plans"));
    assert!(ddl(&app).starts_with("CREATE TABLE plans"));
    // And back, from the key that points at plans.
    assert!(app.query_by_label("Referenced by").is_some());
    app.get_by_role_and_label(Role::Link, "customers.plan").click();
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().active_tab(), Some("customers"));
}

#[test]
fn the_ddl_copies_and_opens_in_a_sql_tab_unrun() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let text = ddl(&app);
    app.get_by_role_and_label(Role::Button, "Copy").click();
    app.step();
    let copied = app.output().platform_output.commands.iter().find_map(|c| match c {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(copied.as_deref(), Some(text.as_str()));
    app.run_ok();
    assert!(app.query_by_label_contains("Copied the DDL · 18 lines").is_some());

    app.get_by_role_and_label(Role::Button, "Open in SQL tab").click();
    app.run_ok();
    let workspace = app.state().workspace.as_ref().unwrap();
    assert_eq!(workspace.active_tab(), Some("Query 1"));
    assert_eq!(workspace.editor_text(), Some(text.as_str()));
}

/// The DDL panel starts at 40% of the tab, the lists at 60% (asked for
/// 2026-12-14; 45% before).
#[test]
fn the_ddl_panel_starts_at_forty_percent_of_the_tab() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let share = definition_share(&app, "DDL");
    assert!((share - 0.4).abs() < 0.01, "{share} of the tab");
}

#[test]
fn the_ddl_panel_is_put_away_and_comes_back_as_wide_as_it_was() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let left = |a: &WorkspaceApp| a.get_by_role_and_label(Role::Label, "DDL").rect().left();
    let start = left(&app);
    drag_ddl_edge(&mut app, -120.0);
    let wider = left(&app);
    assert!((start - wider - 120.0).abs() < 2.0, "dragged from {start} to {wider}");

    app.get_by_role_and_label(Role::Button, "Hide DDL").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Code, "DDL").is_none());
    app.get_by_role_and_label(Role::Button, "Show DDL").click();
    app.run_ok();
    assert_eq!(left(&app), wider, "back as wide as it was");

    // ⌥⌘B does the same, and it's this tab's alone.
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT, Key::B);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Code, "DDL").is_none());
    double_click(&mut app, Role::ListBoxOption, "plans");
    wait_for_ddl(&mut app);
    app.get_by_role_and_label(Role::Tab, "customers").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Code, "DDL").is_none(), "still away in its own tab");

    // Its edge only sizes it: dragged past its narrowest, it stops there.
    app.get_by_role_and_label(Role::Button, "Show DDL").click();
    app.run_ok();
    drag_ddl_edge(&mut app, 1000.0);
    assert!(app.query_by_role_and_label(Role::Code, "DDL").is_some());
    // The strip's margin past the button is the tab's edge.
    let tab_edge = app.get_by_role_and_label(Role::Button, "Hide DDL").rect().right() + 12.0;
    let width = tab_edge - ddl_edge(&app);
    assert!((width - 94.0).abs() < 2.0, "stopped at {width}");

    // And a double-click on it does nothing, with the clock held still, as a test's steps are too
    // far apart for a double-click.
    let edge = egui::pos2(ddl_edge(&app), 300.0);
    app.event(egui::Event::PointerMoved(edge));
    app.run_ok();
    for _ in 0..2 {
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            app.event(egui::Event::PointerButton { pos: edge, button, pressed, modifiers: Modifiers::NONE });
        }
    }
    let now = app.ctx.input(|i| i.time);
    app.input_mut().time = Some(now);
    app.step();
    app.input_mut().time = None;
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Code, "DDL").is_some());

    app.get_by_role_and_label(Role::Button, "Hide DDL").click();
    app.run_ok();

    // Data has no such button, and the key leaves the panel as it was.
    app.get_by_role_and_label(Role::RadioButton, "Data").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Button, "Show DDL").is_none());
    assert!(app.query_by_role_and_label(Role::Button, "Hide DDL").is_none());
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT, Key::B);
    app.run_ok();
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Button, "Show DDL").is_some());
}

#[test]
fn at_its_narrowest_the_ddl_panel_keeps_its_two_icons_and_they_work() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let text = ddl(&app);
    drag_ddl_edge(&mut app, 1000.0);

    // All of both, with the header's margins around them, and the title gone.
    let copy = app.get_by_role_and_label(Role::Button, "Copy").rect();
    let open = app.get_by_role_and_label(Role::Button, "Open in SQL tab").rect();
    let tab_edge = app.get_by_role_and_label(Role::Button, "Hide DDL").rect().right() + 12.0;
    assert_eq!((copy.width(), open.width()), (32.0, 32.0));
    assert!((copy.left() - ddl_edge(&app) - 14.0).abs() < 1.0, "{copy:?} from {}", ddl_edge(&app));
    assert!((open.left() - copy.right() - 6.0).abs() < 1.0, "{copy:?} then {open:?}");
    assert!((open.right() + 10.0 - tab_edge).abs() < 1.0, "{open:?} against {tab_edge}");
    assert!(app.query_by_role_and_label(Role::Label, "DDL").is_none());

    app.get_by_role_and_label(Role::Button, "Copy").click();
    app.step();
    let copied = app.output().platform_output.commands.iter().find_map(|c| match c {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(copied.as_deref(), Some(text.as_str()));
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Open in SQL tab").click();
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().editor_text(), Some(text.as_str()));

    // Back on its tab, it's as narrow as it was and its edge still drags it out; the title's back.
    app.get_by_role_and_label(Role::Tab, "customers").click();
    app.run_ok();
    let edge = ddl_edge(&app);
    assert!((tab_edge - edge - 94.0).abs() < 2.0, "{edge} against {tab_edge}");
    drag_sideways(&mut app, egui::pos2(edge, 300.0), -300.0);
    assert!((tab_edge - ddl_edge(&app) - 394.0).abs() < 2.0, "{} against {tab_edge}", ddl_edge(&app));
    assert!(app.query_by_role_and_label(Role::Label, "DDL").is_some());
}

#[test]
fn a_ddl_panel_put_away_leaves_no_edge_to_drag_out() {
    let (_fx, mut app) = shop(Theme::Light);
    // Lists too short for a scroll bar, which would take the drag if they had one.
    structure_of(&mut app, "plans");
    app.get_by_role_and_label(Role::Button, "Hide DDL").click();
    app.run_ok();
    // The strip's margin past the button is the tab's edge.
    let edge = app.get_by_role_and_label(Role::Button, "Show DDL").rect().right() + 12.0;
    drag_sideways(&mut app, egui::pos2(edge - 1.5, 400.0), -360.0);
    assert!(app.query_by_role_and_label(Role::Code, "DDL").is_none());
}

#[test]
fn a_view_shows_its_columns_and_definition() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "scale_customers");
    let definition = app.get_by_role_and_label(Role::Code, "Definition").accesskit_node().value().unwrap();
    assert!(definition.starts_with("CREATE VIEW scale_customers AS SELECT"), "{definition}");
    assert_eq!(expanded(&app, "Columns"), Some(true));
    assert!(app.query_by_label("Views have no indexes or keys of their own.").is_some());
    assert!(app.query_by_label("Indexes").is_none());
    // Its panel goes by the name it has here.
    assert!(app.query_by_role_and_label(Role::Button, "Hide definition").is_some());
}

/// Heading to heading is 41 points, with the first where it was.
#[test]
fn sections_sit_further_apart() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let strip = app.get_by_role_and_label(Role::RadioButton, "Structure").rect().bottom();
    let first = app.get_by_role_and_label(Role::Button, "Columns").rect().top();
    app.get_by_role_and_label(Role::Button, "Columns").click_modifiers(Modifiers::ALT);
    app.run_ok();
    let top = |app: &WorkspaceApp, heading| app.get_by_role_and_label(Role::Button, heading).rect().top();
    assert_eq!(top(&app, "Columns"), first);
    assert_eq!(top(&app, "Indexes") - top(&app, "Columns"), 41.0);
    assert_eq!(top(&app, "Foreign keys") - top(&app, "Indexes"), 41.0);
    assert!(first - strip < 30.0, "the list starts no lower: {first} under {strip}");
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

fn tab_is_on(app: &WorkspaceApp, name: &str) -> bool {
    let node = app.get_by_role_and_label(Role::Tab, name);
    node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

const SECTIONS: [&str; 6] = ["Columns", "Indexes", "Foreign keys", "Checks", "Triggers", "Referenced by"];

/// List | Tabs goes for every table, is saved, and leaves the list as it was.
#[test]
fn list_or_tabs_goes_for_every_table_and_is_saved() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    app.get_by_role_and_label(Role::Button, "Indexes").click();
    app.run_ok();
    assert!(!ottosql::settings::structure_tabs(&app.ctx));
    assert!(!app.state().actions.contains(&ottosql::workspace::Action::SaveSettings));

    to_tabs(&mut app);
    assert!(ottosql::settings::structure_tabs(&app.ctx));
    assert!(app.state().actions.contains(&ottosql::workspace::Action::SaveSettings));
    for section in SECTIONS {
        assert!(app.query_by_role_and_label(Role::Tab, section).is_some(), "{section}");
        assert!(app.query_by_role_and_label(Role::Button, section).is_none(), "{section}'s heading");
    }
    double_click(&mut app, Role::ListBoxOption, "plans");
    wait_for_ddl(&mut app);
    assert!(app.query_by_role_and_label(Role::Tab, "Indexes").is_some(), "another table has them too");

    // Data has no sections to lay out.
    app.get_by_role_and_label(Role::RadioButton, "Data").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::RadioButton, "Tabs").is_none());
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    wait_for_ddl(&mut app);

    app.get_by_role_and_label(Role::RadioButton, "List").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Tab, "Indexes").is_none());
    open_tab(&mut app, "customers");
    assert_eq!(expanded(&app, "Indexes"), Some(false), "its fold waited");
    assert_eq!(expanded(&app, "Columns"), Some(true));
}

#[test]
fn a_tab_shows_its_section_with_how_many_rows_each_has() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    to_tabs(&mut app);
    assert!(tab_is_on(&app, "Columns"), "the first to start with");
    assert_eq!(tab_says(&app, "Columns"), "9");
    assert_eq!(tab_says(&app, "Indexes"), "3");
    assert_eq!(tab_says(&app, "Foreign keys"), "1");
    assert_eq!(tab_says(&app, "Referenced by"), "0");
    assert!(app.query_by_role_and_label(Role::Row, "email").is_some());
    assert!(app.query_by_role_and_label(Role::Row, "customers_plan_idx").is_none());
    assert!(app.query_by_role_and_label(Role::Button, "Add a column").is_some());

    open_tab(&mut app, "Indexes");
    assert!(tab_is_on(&app, "Indexes") && !tab_is_on(&app, "Columns"));
    assert!(app.query_by_role_and_label(Role::Row, "customers_plan_idx").is_some());
    assert!(app.query_by_role_and_label(Role::Row, "email").is_none());
    assert!(app.query_by_role_and_label(Role::Button, "Add an index").is_some());
    assert!(app.query_by_role_and_label(Role::Button, "Add a column").is_none());

    // Nothing to add from here, and an empty one still opens to say so.
    open_tab(&mut app, "Triggers");
    assert!(app.query_by_role_and_label(Role::Row, "customers_name_trim").is_some());
    assert!(
        app.query_all_by_role(Role::Button).all(|b| !b
            .accesskit_node()
            .label()
            .unwrap_or_default()
            .starts_with("Add a"))
    );
    open_tab(&mut app, "Referenced by");
    assert!(app.query_by_label("No other table points at this one.").is_some());
}

/// Moving between tabs moves none of them, whether or not + is there.
#[test]
fn the_tabs_stay_put() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    to_tabs(&mut app);
    let rects = |app: &WorkspaceApp| SECTIONS.map(|s| app.get_by_role_and_label(Role::Tab, s).rect());
    let start = rects(&app);
    let row = start[0].top();
    assert!(start.iter().all(|r| r.top() == row), "one row at this width: {start:?}");
    let plus = app.get_by_role_and_label(Role::Button, "Add a column").rect();
    assert!(plus.left() >= start[5].right(), "+ clears the last tab: {plus:?}, {:?}", start[5]);
    for section in SECTIONS {
        open_tab(&mut app, section);
        assert_eq!(rects(&app), start, "on {section}");
    }
    open_tab(&mut app, "Indexes");
    let same = app.get_by_role_and_label(Role::Button, "Add an index").rect();
    assert_eq!(same, plus, "+ doesn't move");
}

/// Every open table keeps the section it was on.
#[test]
fn a_table_tab_keeps_its_section() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    to_tabs(&mut app);
    open_tab(&mut app, "Indexes");
    double_click(&mut app, Role::ListBoxOption, "plans");
    wait_for_ddl(&mut app);
    assert!(tab_is_on(&app, "Columns"), "a new one starts on its first");
    open_tab(&mut app, "customers");
    assert!(tab_is_on(&app, "Indexes"));
}

/// Pointing at a row lights its DDL as in the list. Pointing at a line of
/// another tab lights that tab, which is painted filled, as a folded heading is.
#[test]
fn a_ddl_line_lights_the_tab_its_rows_are_on() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    to_tabs(&mut app);
    app.get_by_role_and_label(Role::Row, "email").hover();
    app.run_ok();
    assert_eq!(lit(&app), [3]);

    fn fills(shape: &egui::Shape, rect: egui::Rect) -> bool {
        match shape {
            egui::Shape::Rect(r) => r.rect == rect && r.fill != egui::Color32::TRANSPARENT,
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| fills(s, rect)),
            _ => false,
        }
    }
    let filled = |app: &WorkspaceApp, tab: &str| {
        let rect = app.get_by_role_and_label(Role::Tab, tab).rect();
        app.output().shapes.iter().any(|clipped| fills(&clipped.shape, rect))
    };
    // The trigger's lines: the last of the DDL's.
    let code = app.get_by_role_and_label(Role::Code, "DDL").rect();
    let lines = ddl(&app).lines().count() as f32;
    let line = (code.height() - 22.0) / lines;
    app.event(egui::Event::PointerMoved(egui::pos2(code.center().x, code.top() + 10.0 + line * 15.5)));
    app.run_ok();
    assert_eq!(lit(&app), [15, 16, 17, 18]);
    assert!(filled(&app, "Triggers"), "its tab lights");
    assert!(!filled(&app, "Indexes"));

    // The tab it's on has its row to light instead.
    open_tab(&mut app, "Triggers");
    app.event(egui::Event::PointerMoved(egui::pos2(code.center().x, code.top() + 10.0 + line * 15.5)));
    app.run_ok();
    assert_eq!(lit(&app), [15, 16, 17, 18]);
    assert!(!filled(&app, "Triggers"));
}

/// Too narrow for one row, they go on to another, and all stay in the pane.
#[test]
fn tabs_wrap_when_the_pane_is_narrow() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    to_tabs(&mut app);
    let row = app.get_by_role_and_label(Role::Tab, "Columns").rect().top();
    drag_ddl_edge(&mut app, -600.0);
    let edge = ddl_edge(&app);
    let rects = SECTIONS.map(|s| app.get_by_role_and_label(Role::Tab, s).rect());
    assert_eq!(rects[0].top(), row);
    assert!(rects.iter().any(|r| r.top() > row), "some went on to another row: {rects:?}");
    assert!(rects.iter().all(|r| r.right() < edge), "all in the pane: {rects:?}, edge {edge}");
    let plus = app.get_by_role_and_label(Role::Button, "Add a column").rect();
    assert!(plus.right() < edge && rects.iter().all(|r| !r.intersects(plus)), "{plus:?} and {rects:?}");
    // The list starts below the last of them.
    let header = app.get_by_role_and_label(Role::Row, "id").rect();
    assert!(rects.iter().all(|r| r.bottom() <= header.top()), "{rects:?} over {header:?}");
}

#[test]
fn a_view_has_the_tabs_it_has_sections_for() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "scale_customers");
    to_tabs(&mut app);
    assert!(app.query_by_role_and_label(Role::Tab, "Columns").is_some());
    assert!(app.query_by_role_and_label(Role::Tab, "Triggers").is_some());
    assert!(app.query_by_role_and_label(Role::Tab, "Indexes").is_none());
    assert!(app.query_by_label("Views have no indexes or keys of their own.").is_none());
    open_tab(&mut app, "Triggers");
    assert!(app.query_by_label("No triggers on this view.").is_some());
}

/// What the table is stays put going from Data to Structure.
#[test]
fn the_facts_stay_where_they_are_on_both_views() {
    let (_fx, mut app) = shop(Theme::Light);
    double_click(&mut app, Role::ListBoxOption, "customers");
    wait_until(&mut app, "the grid", |a| a.query_by_role_and_label(Role::Grid, "customers").is_some());
    let on_data = app.get_by_label_contains("table · 2 rows").rect();
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    wait_for_ddl(&mut app);
    assert_eq!(app.get_by_label_contains("table · 2 rows").rect(), on_data);
}

/// At the smallest window, List | Tabs and what the table is don't run
/// together: with too little room, what the table is gives way.
#[test]
fn the_switch_fits_beside_the_facts_at_the_smallest_window() {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    for width in [760.0, 880.0] {
        let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(width, 480.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        structure_of(&mut app, "customers");
        let list = app.get_by_role_and_label(Role::RadioButton, "List").rect();
        let facts = app.query_by_label_contains("table · 2 rows").map(|f| f.rect());
        if let Some(facts) = facts {
            assert!(facts.right() <= list.left(), "{facts:?} runs into {list:?}");
        }
        // A little wider, there's room for it again.
        assert_eq!(facts.is_some(), width > 760.0, "at {width}");
    }
}

/// The structure view at 2x, light and dark, with a row pointed at.
/// The table's own sections come first, and Referenced by, what other
/// tables do, last.
#[test]
fn referenced_by_is_the_last_section() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "plans");
    let texts = painted(&app);
    let top =
        |t: &str| texts.iter().find(|(x, ..)| x == t).unwrap_or_else(|| panic!("{t} isn't drawn")).2.top();
    let order = ["COLUMNS", "INDEXES", "FOREIGN KEYS", "CHECKS", "TRIGGERS", "REFERENCED BY"];
    let tops: Vec<f32> = order.iter().map(|t| top(t)).collect();
    assert!(tops.windows(2).all(|w| w[0] < w[1]), "{order:?} at {tops:?}");
}

/// A column's comment is in a Comment column, after Key, on the column's
/// own line, so the names stay narrow.
#[test]
fn comments_sit_in_their_own_column_after_key() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let texts = painted(&app);
    let find = |t: &str| texts.iter().find(|(x, ..)| x == t).unwrap_or_else(|| panic!("“{t}” isn't drawn")).2;
    let (key, header) = (find("Key"), find("Comment"));
    assert!(header.left() > key.left(), "Comment comes after Key");
    let (notes, comment) = (find("notes"), find("internal; never shown to the customer"));
    assert!((comment.center().y - notes.center().y).abs() < 1.0, "on the column's own line");
    assert!(comment.left() >= header.left() - 1.0, "under its heading");
}

/// In the Key column every badge, PK, UNIQUE, FK, INDEX and CHECK, is one grey
/// on one grey, in the types' font a size down (2026-12-10: PK was in the
/// accent, and the badges in the labels' monospace, a third face on the row).
#[test]
fn key_badges_are_one_grey_in_the_types_font() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let p = ottosql::theme::Palette::light();
    let look = ottosql::fonts::look(&app.ctx);
    let font = egui::FontId::new(look.editor.size - 2.5, look.editor.family.clone());
    let texts = painted(&app);
    let badge = |t: &str| texts.iter().find(|(x, ..)| x == t).unwrap_or_else(|| panic!("{t} isn't drawn"));
    // The fill painted under a badge's text.
    let fill_under = |rect: egui::Rect| {
        fn walk(shape: &egui::Shape, at: egui::Pos2, out: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Rect(r) if r.rect.contains(at) && r.rect.height() < 20.0 => out.push(r.fill),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, at, out)),
                _ => {}
            }
        }
        let mut fills = Vec::new();
        for clipped in &app.output().shapes {
            walk(&clipped.shape, rect.center(), &mut fills);
        }
        fills.last().copied()
    };
    for name in ["PK", "UNIQUE", "FK", "INDEX", "CHECK"] {
        let b = badge(name);
        assert_eq!((b.1.color, fill_under(b.2)), (p.muted, Some(p.hov)), "{name}");
        assert_eq!(b.1.font_id, font, "{name}");
    }
}

/// Nothing is blank: no default, NOT NULL and the like draw no dash, and a NOT
/// NULL switch shows its line only on the row pointed at; a default is SQL
/// detail, in the types' grey (2026-12-10: two dashes of two widths, and
/// defaults in black, darker than the columns' names).
#[test]
fn nothing_is_blank_and_a_default_is_in_the_types_grey() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let p = ottosql::theme::Palette::light();
    let look = ottosql::fonts::look(&app.ctx);
    let texts = painted(&app);
    assert!(!texts.iter().any(|(t, ..)| t == "—"), "a dash is drawn");
    let ddl = app.get_by_role_and_label(Role::Code, "DDL").rect();
    let default = texts
        .iter()
        .find(|(t, _, rect)| t.contains("date('now')") && rect.right() < ddl.left())
        .expect("signed_up's default");
    let sql = egui::FontId::new(look.editor.size - 0.5, look.editor.family.clone());
    assert_eq!((default.1.color, &default.1.font_id), (p.muted, &sql));

    // signed_up is NOT NULL: its switch's line shows only while its row is pointed at.
    let switch = app.get_by_role_and_label(Role::CheckBox, "signed_up allows NULL").rect();
    let line_drawn = |app: &WorkspaceApp| {
        fn walk(shape: &egui::Shape, out: &mut Vec<[egui::Pos2; 2]>) {
            match shape {
                egui::Shape::LineSegment { points, .. } => out.push(*points),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut lines = Vec::new();
        app.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut lines));
        lines.iter().any(|[a, b]| a.y == b.y && switch.contains(*a) && switch.contains(*b))
    };
    app.get_by_role_and_label(Role::Row, "plan").hover();
    app.run_ok();
    assert!(!line_drawn(&app), "blank while another row is pointed at");
    app.get_by_role_and_label(Role::Row, "signed_up").hover();
    app.run_ok();
    assert!(line_drawn(&app), "its line, on its own row");
}

/// The DDL panel's header is as tall as the strip above it, 46 points and a line,
/// with the DDL right under the line; where the DDL comes from is as big as what
/// the strip says of the table (2026-12-10: it was 53 points, and its words 11.5).
#[test]
fn the_ddl_header_is_as_tall_as_the_strip() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let structure = app.get_by_role_and_label(Role::RadioButton, "Structure").rect();
    let copy = app.get_by_role_and_label(Role::Button, "Copy").rect();
    let ddl = app.get_by_role_and_label(Role::Code, "DDL").rect();
    fn walk(shape: &egui::Shape, out: &mut Vec<f32>) {
        match shape {
            egui::Shape::LineSegment { points: [a, b], .. } if a.y == b.y && (b.x - a.x).abs() > 200.0 => {
                out.push(a.y)
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut lines = Vec::new();
    app.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut lines));
    // The last line above each: under the tabs, under the strip, under the header.
    let above = |y: f32| lines.iter().copied().filter(|l| *l < y).fold(f32::MIN, f32::max);
    let (tabs, strip, header) = (above(structure.top()), above(copy.top()), above(ddl.top() + 1.0));
    assert_eq!(
        header - strip,
        strip - tabs,
        "lines under the tabs at {tabs}, the strip at {strip}, the header at {header}"
    );
    assert_eq!(ddl.top(), header + 0.5, "the DDL right under the header's line");
    let texts = painted(&app);
    let source = texts.iter().find(|(t, ..)| t == "as written, from sqlite_schema").expect("the source");
    let facts = texts.iter().find(|(t, ..)| t.starts_with("table · ")).expect("the strip's facts");
    assert_eq!(source.1.font_id, facts.1.font_id);
}

/// The lists' numbers under # are in the table's digits, not in the labels'
/// font, at the names' size (2 points smaller until 2026-12-10).
#[test]
fn numbers_under_hash_are_in_the_tables_digits() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let look = ottosql::fonts::look(&app.ctx);
    let texts = painted(&app);
    let hash = texts.iter().find(|(text, ..)| text == "#").expect("the # heading");
    let name = texts.iter().find(|(text, ..)| text == "Name").expect("the Name heading");
    let numbers: Vec<_> = texts
        .iter()
        .filter(|(text, _, rect)| {
            text.parse::<u64>().is_ok() && rect.left() >= hash.2.left() - 1.0 && rect.right() < name.2.left()
        })
        .collect();
    assert!(numbers.len() >= 9, "{} numbers under #", numbers.len());
    for (text, format, _) in numbers {
        assert_eq!(format.font_id, look.number, "{text}");
    }
}

/// The sample's customers, with no indexes, keys, checks or triggers: the
/// sections' + beside their names, and one's tooltip, at 2x.
#[test]
fn render_empty_sections() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 20);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1100.0, 900.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        structure_of(&mut app, "customers");
        app.get_by_role_and_label(Role::Button, "Add an index").scroll_to_me();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("empty-sections-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Add an index").hover();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("empty-sections-hover-{name}.png"))).unwrap();
    }
}

#[test]
fn render_structure() {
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
        app.get_by_role_and_label(Role::Row, "email").hover();
        app.run_ok();
        let name = if theme == Theme::Light { "light" } else { "dark" };
        app.render().unwrap().save(out.join(format!("structure-{name}.png"))).unwrap();
    }
}

/// The README's fourth screenshot: customers' columns, indexes and keys beside its DDL; light
/// and dark.
#[test]
fn render_readme_structure() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        full_shop_file(&db, 2_000);
        let mut app = readme_workspace(&db, "shop", theme, 800.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        structure_of(&mut app, "customers");
        for_the_readme(&mut app);
        app.render().unwrap().save(out.join(readme_png("structure", theme))).unwrap();
    }
}

#[test]
fn render_ddl_put_away() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        shop_file(&db);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1280.0, 800.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        structure_of(&mut app, "customers");
        app.render().unwrap().save(out.join(format!("ddl-shown-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Hide DDL").click();
        app.run_ok();
        app.event(egui::Event::PointerMoved(egui::pos2(600.0, 750.0)));
        app.run_ok();
        app.render().unwrap().save(out.join(format!("ddl-hidden-{name}.png"))).unwrap();
    }
}

/// A note under a list starts where its heading's name does, in line with the
/// # column, as a caption to the list (2026-12-11: 38 points in before, in
/// line with nothing).
#[test]
fn a_list_s_note_starts_where_its_heading_does() {
    let (_fx, mut app) = shop(Theme::Light);
    structure_of(&mut app, "customers");
    let drawn = painted(&app);
    let left = |text: &str| drawn.iter().find(|(t, ..)| t == text).map(|(.., r)| r.left()).expect(text);
    assert_eq!(left("Drag a row, or press ⌥↑ ⌥↓ on it, to move a column."), left("COLUMNS"));
    assert_eq!(left("id is the table's rowid, so it needs no index of its own."), left("INDEXES"));
}
