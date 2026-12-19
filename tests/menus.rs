//! The menus (proposal 19): what's lit for what's in front, what the items do,
//! and the keys and actions that came with them. macOS's own menu bar can't run
//! under the test harness, so the tests choose items the way the app does when
//! macOS reports a click or a key.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use common::*;
use egui::accesskit::Toggled;
use egui::os::OperatingSystem;
use egui::{
    Event, Key, KeyboardShortcut, Modifiers, OutputCommand, Role, Theme, ViewportCommand, ViewportId,
};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::menu::{self, Command, Entry, MenuState};
use ottosql::model::Environment;
use ottosql::workspace::Action;

fn shop() -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1280.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    (fx, db, app)
}

fn open(app: &mut WorkspaceApp, table: &str) {
    double_click(app, Role::ListBoxOption, table);
    wait_until(app, "the grid", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, table).is_some() && s.cache.rows > 0 && s.cache.loading == 0
    });
    // The structure is read alongside; adding rows needs it.
    for _ in 0..20 {
        app.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn state(app: &WorkspaceApp) -> MenuState {
    app.state().workspace.as_ref().unwrap().menu_state(&app.ctx)
}

/// What the window does with an item the app passes on.
fn choose(app: &mut WorkspaceApp, command: Command) {
    let ctx = app.ctx.clone();
    app.state_mut().workspace.as_mut().unwrap().menu_command(command, &ctx);
    if command.presses_key() {
        app.event(menu::key_press(command.shortcut().unwrap()));
    }
    app.run_ok();
}

fn press(app: &mut WorkspaceApp, key: KeyboardShortcut) {
    app.key_press_modifiers(key.modifiers, key.logical_key);
    app.run_ok();
}

fn staged(app: &WorkspaceApp) -> usize {
    app.state().workspace.as_ref().unwrap().staged_edits()
}

/// The label of the tab in front.
fn tab_in_front(app: &WorkspaceApp) -> String {
    app.query_all_by_role(Role::Tab)
        .find(|t| t.accesskit_node().toggled() == Some(Toggled::True))
        .and_then(|t| t.accesskit_node().label())
        .expect("a tab in front")
}

fn commands_in(entries: &[Entry], into: &mut Vec<Command>) {
    for entry in entries {
        match entry {
            Entry::Item(c, _) | Entry::Check(c, _) => into.push(*c),
            Entry::Sub(_, inner) => commands_in(inner, into),
            Entry::Separator | Entry::Native(_) => {}
        }
    }
}

fn all_commands(mac: bool) -> Vec<Command> {
    let mut all = Vec::new();
    for list in menu::menus(mac) {
        commands_in(&list.entries, &mut all);
    }
    all
}

#[test]
fn the_menus_come_in_the_order_decided() {
    let titles = |mac| menu::menus(mac).iter().map(|m| m.title).collect::<Vec<_>>();
    let mac = ["OttoSQL", "File", "Edit", "View", "Table", "Query", "Connection", "Window", "Help"];
    assert_eq!(titles(true), mac);
    assert_eq!(titles(false), &mac[1..]);
}

/// Help → Third-Party Notices, where the copy came with the page (a release
/// package's): under macOS's Search box, and before About on Windows and Linux,
/// which keeps it last. Built from source, Help is as it was (2026-12-19).
#[test]
fn help_offers_the_third_party_notices_where_there_is_a_page() {
    let names = |menus: Vec<menu::Menu>| {
        let help = menus.into_iter().find(|m| m.title == "Help").expect("a Help menu");
        help.entries
            .iter()
            .map(|e| match e {
                Entry::Item(_, name) => name.to_string(),
                Entry::Separator => "—".to_owned(),
                other => format!("{other:?}"),
            })
            .collect::<Vec<_>>()
    };
    let help = |mac, notices| names(menu::menus_with(mac, notices));
    assert_eq!(help(true, true), ["Third-Party Notices"]);
    assert_eq!(help(false, true), ["Third-Party Notices", "—", "About OttoSQL"]);
    assert!(help(true, false).is_empty(), "the Search box macOS adds is all");
    assert_eq!(help(false, false), ["About OttoSQL"]);
    // These tests' program has no page beside it, so it gets the second kind.
    assert_eq!(names(menu::menus(false)), ["About OttoSQL"]);
    assert!(
        MenuState::everywhere(&egui::Context::default()).is_lit(Command::Notices),
        "lit wherever About is"
    );
}

#[test]
fn each_item_is_in_the_menus_once_and_only_two_keys_are_shared() {
    let all = all_commands(true);
    let unique: BTreeSet<_> = all.iter().collect();
    assert_eq!(unique.len(), all.len(), "an item listed twice");

    let mut by_key: BTreeMap<String, Vec<Command>> = BTreeMap::new();
    for command in all {
        if let Some(key) = command.shortcut() {
            by_key.entry(format!("{:?}{:?}", key.modifiers, key.logical_key)).or_default().push(command);
        }
    }
    let mut shared: Vec<_> = by_key.into_values().filter(|commands| commands.len() > 1).collect();
    shared.sort();
    assert_eq!(shared, [vec![Command::Commit, Command::Save], vec![Command::Find, Command::Filters]]);
}

/// A key belongs to one item at a time: macOS gives it to the first it finds, lit or not.
fn assert_one_lit_item_per_key(state: &MenuState) {
    let mut seen = BTreeMap::new();
    for command in state.lit() {
        if let Some(key) = command.shortcut() {
            let name = format!("{:?}{:?}", key.modifiers, key.logical_key);
            assert!(seen.insert(name, command).is_none(), "{command:?} shares a key with a lit item");
        }
    }
}

#[test]
fn what_lights_follows_what_is_in_front() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    // Nothing open: the window's own items only.
    let s = state(&app);
    assert!(s.is_lit(NewQuery) && s.is_lit(CloseWindow) && !s.is_lit(Filters) && !s.is_lit(Run));
    assert!(!s.is_lit(CloseTab), "grey, so ⌘W reaches the window and closes it");

    open(&mut app, "customers");
    let data = state(&app);
    assert!(data.is_lit(Filters) && data.is_lit(AddRow) && data.is_lit(Flip) && data.is_lit(Refresh));
    assert!(!data.is_lit(AddColumn) && !data.is_lit(Run) && !data.is_lit(Find));
    // The panel on the right is the row panel in Data (WS-1).
    assert!(data.is_lit(DdlPanel));
    assert_eq!(data.name_of(DdlPanel), Some("Show Row Panel"));
    assert_eq!(data.name_of(Flip), None, "called Show Structure");
    assert_one_lit_item_per_key(&data);

    press(&mut app, ottosql::workspace::STRUCTURE);
    let structure = state(&app);
    assert!(structure.is_lit(DdlPanel) && structure.is_lit(AddColumn) && structure.is_lit(SectionsTabs));
    assert!(!structure.is_lit(AddRow) && !structure.is_lit(Filters) && !structure.is_lit(NextPage));
    assert_eq!(structure.name_of(Flip), Some("Show Diagram"), "where ⇧⌘D goes next");
    assert_one_lit_item_per_key(&structure);

    press(&mut app, ottosql::workspace::NEW_QUERY);
    let query = state(&app);
    assert!(query.is_lit(Run) && query.is_lit(RunAll) && !query.is_lit(AddRow) && !query.is_lit(Flip));
    assert!(query.is_lit(NextTab), "two tabs open");
    assert!(query.is_lit(Tab(2)) && !query.is_lit(Tab(3)));
    assert_one_lit_item_per_key(&query);
}

/// View → the ⇧⌘D item goes round a table's Data, Structure and Diagram,
/// named for where it goes next; a view has no Diagram (WS-16).
#[test]
fn the_flip_item_goes_round_data_structure_and_diagram() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    assert_eq!(state(&app).name_of(Flip), None, "called Show Structure");
    choose(&mut app, Flip);
    assert_eq!(state(&app).name_of(Flip), Some("Show Diagram"));

    choose(&mut app, Flip);
    wait_until(&mut app, "the diagram", |a| a.state().workspace.as_ref().unwrap().diagram_shown().is_some());
    assert_eq!(tab_in_front(&app), "customers");
    let diagram = state(&app);
    assert_eq!(diagram.name_of(Flip), Some("Show Data"));
    // ⌘[ and ⌘] go back and forward here: the page items are grey, leaving the keys be.
    assert!(diagram.is_lit(Flip) && !diagram.is_lit(NextPage) && !diagram.is_lit(PreviousPage));
    assert!(!diagram.is_lit(DdlPanel) && !diagram.is_lit(AddRow) && !diagram.is_lit(Filters));
    assert_one_lit_item_per_key(&diagram);
    choose(&mut app, Flip);
    assert_eq!(state(&app).name_of(Flip), None);

    // A view goes between Data and Structure.
    double_click(&mut app, Role::ListBoxOption, "scale_customers");
    wait_until(&mut app, "the view's rows", |a| {
        a.query_by_role_and_label(Role::Grid, "scale_customers").is_some()
    });
    choose(&mut app, Flip);
    assert_eq!(state(&app).name_of(Flip), Some("Show Data"));
}

#[test]
fn commit_lights_only_with_something_staged() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    let s = state(&app);
    assert!(!s.is_lit(Commit) && !s.is_lit(Preview) && !s.is_lit(Discard) && !s.is_lit(Undo));

    choose(&mut app, AddRow);
    assert_eq!(staged(&app), 1, "the item added the row");
    // Its first cell opens for typing; Commit waits for that to finish.
    assert!(!state(&app).is_lit(Commit));
    app.key_press(Key::Escape);
    app.run_ok();
    let s = state(&app);
    assert!(s.is_lit(Commit) && s.is_lit(Preview) && s.is_lit(Discard) && s.is_lit(Undo) && !s.is_lit(Redo));

    choose(&mut app, Undo);
    assert_eq!(staged(&app), 0, "the item undid it");
    let s = state(&app);
    assert!(!s.is_lit(Commit) && s.is_lit(Redo));
}

#[test]
fn what_acts_on_rows_goes_grey_while_a_box_is_typed_in() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    app.get_by_role_and_label(Role::Grid, "plans").focus();
    app.run_ok();
    press(&mut app, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowDown));
    let s = state(&app);
    assert!(s.is_lit(DeleteRows) && s.is_lit(SetNull), "lit on the grid");
    assert!(!s.is_lit(Cut) && !s.is_lit(Paste), "the grid doesn't cut or paste");

    type_into(&mut app, "Filter tables and views", "pl");
    app.run_ok();
    let s = state(&app);
    assert!(!s.is_lit(DeleteRows) && !s.is_lit(SetNull) && !s.is_lit(AddRow), "their keys belong to the box");
    assert!(s.is_lit(Cut) && s.is_lit(Copy) && s.is_lit(Paste) && s.is_lit(SelectAll) && s.is_lit(Undo));
}

#[test]
fn a_dialog_greys_what_acts_on_the_window() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    choose(&mut app, TruncateTable);
    let s = state(&app);
    assert!(!s.is_lit(NewQuery) && !s.is_lit(Filters) && !s.is_lit(CloseTab));
    assert!(s.is_lit(Settings) && s.is_lit(Connections), "the app's own windows stay");
}

#[test]
fn an_item_works_without_the_grid_having_the_focus() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    app.get_by_role_and_label(Role::ListBoxOption, "plans").focus();
    app.run_ok();
    press(&mut app, grid_key(Key::I));
    assert_eq!(staged(&app), 0, "the key alone needs the grid's focus");
    choose(&mut app, Command::AddRow);
    assert_eq!(staged(&app), 1);
}

fn grid_key(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND, key)
}

#[test]
fn refresh_reads_what_changed_elsewhere_and_keeps_what_is_on_screen() {
    let (_fx, db, mut app) = shop();
    open(&mut app, "plans");
    assert!(state(&app).is_lit(Command::Refresh));
    app.get_by_role_and_label(Role::Grid, "plans").focus();
    app.run_ok();
    press(&mut app, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowDown));
    let rows = app.state().stats().cache.rows;

    sqlite_run(&db, "INSERT INTO plans (name, monthly_price, seats) VALUES ('atlas', 7, 1)");
    sqlite_run(&db, "CREATE TABLE made_elsewhere (id INTEGER PRIMARY KEY)");
    press(&mut app, ottosql::workspace::REFRESH);
    // The rows stay up until the new ones come; "Opening plans…" would be the jump.
    assert!(app.query_by_label_contains("Opening plans").is_none());
    assert!(app.query_by_role_and_label(Role::Grid, "plans").is_some());

    wait_until(&mut app, "the row added elsewhere", |a| a.state().stats().cache.rows == rows + 1);
    wait_until(&mut app, "the table made elsewhere", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "made_elsewhere").is_some()
    });
    assert!(state(&app).is_lit(Command::Refresh));
    assert!(
        app.state().workspace.as_ref().unwrap().menu_state(&app.ctx).is_lit(Command::DeleteRows),
        "the cursor is still there"
    );
}

#[test]
fn refresh_keeps_a_filter_and_staged_edits() {
    let (_fx, db, mut app) = shop();
    open(&mut app, "plans");
    choose(&mut app, Command::AddRow);
    assert_eq!(staged(&app), 1);
    sqlite_run(&db, "INSERT INTO plans (name, monthly_price, seats) VALUES ('atlas', 7, 1)");
    press(&mut app, ottosql::workspace::REFRESH);
    wait_until(&mut app, "the page", |a| a.state().stats().cache.loading == 0);
    assert_eq!(staged(&app), 1);
}

#[test]
fn refresh_after_a_column_changed_elsewhere_shows_the_new_one() {
    let (_fx, db, mut app) = shop();
    open(&mut app, "plans");
    sqlite_run(&db, "ALTER TABLE plans ADD COLUMN made_elsewhere TEXT");
    press(&mut app, ottosql::workspace::REFRESH);
    wait_until(&mut app, "the new column", |a| {
        a.query_all_by_label_contains("made_elsewhere").next().is_some()
    });
    wait_until(&mut app, "its rows", |a| {
        let s = a.state().stats();
        s.cache.rows > 0 && s.cache.loading == 0
    });
}

#[test]
fn refresh_in_the_structure_view_shows_what_changed_without_a_loading_screen() {
    let (_fx, db, mut app) = shop();
    open(&mut app, "plans");
    press(&mut app, ottosql::workspace::STRUCTURE);
    wait_until(&mut app, "the columns", |a| a.query_by_role_and_label(Role::Row, "seats").is_some());
    sqlite_run(&db, "ALTER TABLE plans ADD COLUMN made_elsewhere TEXT");
    press(&mut app, ottosql::workspace::REFRESH);
    // The old columns stay until the new ones come.
    assert!(app.query_by_role_and_label(Role::Row, "seats").is_some());
    wait_until(&mut app, "the new column", |a| {
        a.query_by_role_and_label(Role::Row, "made_elsewhere").is_some()
    });
}

#[test]
fn the_tab_keys_go_round_and_jump() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    open(&mut app, "customers");
    press(&mut app, ottosql::workspace::NEW_QUERY);
    assert_eq!(tab_in_front(&app), "Query 1");

    press(&mut app, ottosql::workspace::NEXT_TAB);
    assert_eq!(tab_in_front(&app), "plans", "round from the last to the first");
    press(&mut app, ottosql::workspace::NEXT_TAB);
    assert_eq!(tab_in_front(&app), "customers");
    press(&mut app, ottosql::workspace::PREVIOUS_TAB);
    press(&mut app, ottosql::workspace::PREVIOUS_TAB);
    assert_eq!(tab_in_front(&app), "Query 1", "round from the first to the last");

    press(&mut app, ottosql::workspace::GO_TO_TAB[1]);
    assert_eq!(tab_in_front(&app), "customers");
    press(&mut app, ottosql::workspace::GO_TO_TAB[8]);
    assert_eq!(tab_in_front(&app), "customers", "no ninth tab: nothing moves");
}

/// Window → Go to Tab names each place's tab as the tab says; a place with no
/// tab stays "Tab 3", grey ("Tab 1", "Tab 2" for all until 2026-12-18).
#[test]
fn go_to_tab_names_each_tab_as_the_tab_does() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    press(&mut app, ottosql::workspace::NEW_QUERY);
    let s = state(&app);
    assert_eq!(s.name_of(Tab(1)), Some("customers"));
    assert_eq!(s.name_of(Tab(2)), Some("Query 1"));
    assert_eq!(s.name_of(Tab(3)), None, "called Tab 3");
    assert!(!s.is_lit(Tab(3)));
}

#[test]
fn the_tab_keys_wait_for_a_cell_being_edited() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    open(&mut app, "customers");
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    press(&mut app, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowDown));
    press(&mut app, KeyboardShortcut::new(Modifiers::NONE, Key::Enter));
    assert!(!state(&app).is_lit(Command::NextTab));
    press(&mut app, ottosql::workspace::NEXT_TAB);
    assert_eq!(tab_in_front(&app), "customers");
}

#[test]
fn the_tab_keys_leave_a_builder_open_on_its_tab() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    open(&mut app, "customers");
    press(&mut app, ottosql::workspace::STRUCTURE);
    wait_until(&mut app, "the columns", |a| a.query_by_role_and_label(Role::Row, "email").is_some());
    choose(&mut app, Command::AddIndex);
    assert!(app.state().workspace.as_ref().unwrap().structure_editing(), "the index builder");
    assert!(state(&app).is_lit(Command::NextTab), "as clicking a tab does");
    press(&mut app, ottosql::workspace::GO_TO_TAB[0]);
    assert_eq!(tab_in_front(&app), "plans");
    press(&mut app, ottosql::workspace::GO_TO_TAB[1]);
    assert_eq!(tab_in_front(&app), "customers");
    assert!(app.state().workspace.as_ref().unwrap().structure_editing(), "still open");
}

#[test]
fn command_w_closes_the_tab_and_shift_command_w_the_window() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    press(&mut app, ottosql::workspace::NEW_QUERY);
    press(&mut app, ottosql::workspace::CLOSE_WINDOW);
    assert_eq!(app.state().actions, [Action::Close], "the window, with its tabs");
    assert_eq!(tab_in_front(&app), "Query 1", "no tab closed");
    app.state_mut().actions.clear();

    press(&mut app, ottosql::workspace::CLOSE);
    assert!(app.state().actions.is_empty(), "the tab, not the window");
    assert_eq!(tab_in_front(&app), "plans");
}

#[test]
fn new_connection_works_from_a_data_window() {
    let (_fx, _db, mut app) = shop();
    press(&mut app, ottosql::workspace::NEW_CONNECTION);
    assert_eq!(app.state().actions, [Action::NewConnection]);
    app.state_mut().actions.clear();
    // ⇧⌘N stays the new window, though ⌘N would match it too.
    press(&mut app, ottosql::workspace::NEW_WINDOW);
    assert_eq!(app.state().actions, [Action::NewWindow]);
}

#[test]
fn select_all_takes_the_page_and_copy_takes_that() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    choose(&mut app, Command::SelectAll);
    choose(&mut app, Command::Copy);
    app.event(Event::Copy);
    app.step();
    let copied = app.output().platform_output.commands.iter().find_map(|c| match c {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    let copied = copied.expect("something copied");
    assert_eq!(copied.lines().count(), 3, "every plan: {copied:?}");
    assert!(copied.contains("starter") && copied.contains("scale"), "{copied:?}");
}

#[test]
fn select_all_in_a_box_stays_with_the_box() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    type_into(&mut app, "Filter tables and views", "pl");
    app.run_ok();
    assert!(app.ctx.text_edit_focused());
    choose(&mut app, Command::SelectAll);
    assert!(app.ctx.text_edit_focused(), "the grid didn't take the focus");
}

#[test]
fn the_items_without_a_key_do_what_the_right_click_menu_does() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "customers");
    app.get_by_role_and_label(Role::Grid, "customers").focus();
    app.run_ok();
    // country, on the first row: a text column that may be empty.
    press(&mut app, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowDown));
    for _ in 0..4 {
        press(&mut app, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowRight));
    }
    choose(&mut app, SetEmpty);
    assert_eq!(staged(&app), 1, "set to empty");
    assert!(state(&app).is_lit(Revert));
    choose(&mut app, Revert);
    assert_eq!(staged(&app), 0, "reverted");
}

#[test]
fn the_table_items_open_the_dialogs_the_tables_list_does() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    for (command, button) in [
        (Command::RenameTable, "Stage rename"),
        (Command::TruncateTable, "Stage truncate"),
        (Command::DeleteTable, "Stage delete"),
    ] {
        choose(&mut app, command);
        wait_until(&mut app, "the dialog's facts", |a| a.query_by_label("WILL RUN").is_some());
        assert!(app.query_by_label_contains(button).is_some(), "{button}");
        app.key_press(Key::Escape);
        app.run_ok();
        assert!(app.query_by_label_contains(button).is_none(), "{button} closed");
    }
}

#[test]
fn a_view_offers_no_table_changes() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "scale_customers");
    let s = state(&app);
    assert!(!s.is_lit(RenameTable) && !s.is_lit(AddRow) && !s.is_lit(DeleteTable));
    assert!(s.is_lit(Refresh) && s.is_lit(Flip));
}

#[test]
fn add_to_structure_starts_what_each_plus_starts() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    press(&mut app, ottosql::workspace::STRUCTURE);
    wait_until(&mut app, "the columns", |a| a.query_by_role_and_label(Role::Row, "seats").is_some());
    choose(&mut app, AddColumn);
    assert_eq!(staged(&app), 1, "a new column, staged");
    choose(&mut app, Undo);
    assert_eq!(staged(&app), 0);
    choose(&mut app, AddIndex);
    assert!(app.state().workspace.as_ref().unwrap().structure_editing(), "the index builder");
}

#[test]
fn add_to_structure_goes_to_the_section_in_tabs_mode() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    press(&mut app, ottosql::workspace::STRUCTURE);
    wait_until(&mut app, "the columns", |a| a.query_by_role_and_label(Role::Row, "seats").is_some());
    choose(&mut app, Command::SectionsTabs);
    choose(&mut app, Command::AddForeignKey);
    app.run_ok();
    let front = app.query_all_by_role(Role::Tab).find(|t| {
        t.accesskit_node().toggled() == Some(Toggled::True)
            && t.accesskit_node().label().is_some_and(|l| l.contains("Foreign"))
    });
    assert!(front.is_some(), "the Foreign keys tab came forward");
    assert!(app.state().workspace.as_ref().unwrap().structure_editing(), "the key builder");
}

#[test]
fn structure_sections_switches_list_and_tabs_and_saves_it() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    press(&mut app, ottosql::workspace::STRUCTURE);
    wait_until(&mut app, "the columns", |a| a.query_by_role_and_label(Role::Row, "seats").is_some());
    let s = state(&app);
    assert!(s.is_ticked(SectionsList) && !s.is_ticked(SectionsTabs));

    choose(&mut app, SectionsTabs);
    let s = state(&app);
    assert!(!s.is_ticked(SectionsList) && s.is_ticked(SectionsTabs));
    assert!(ottosql::settings::structure_tabs(&app.ctx));
    assert!(app.state().actions.contains(&Action::SaveSettings));

    choose(&mut app, SectionsList);
    assert!(!ottosql::settings::structure_tabs(&app.ctx));
}

#[test]
fn panel_items_say_which_way_they_will_go() {
    use Command::*;
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    press(&mut app, ottosql::workspace::STRUCTURE);
    wait_until(&mut app, "the columns", |a| a.query_by_role_and_label(Role::Row, "seats").is_some());
    assert_eq!(state(&app).name_of(DdlPanel), None, "called Hide DDL Panel");
    choose(&mut app, DdlPanel);
    assert_eq!(state(&app).name_of(DdlPanel), Some("Show DDL Panel"));
    assert_one_lit_item_per_key(&state(&app));
}

#[test]
fn delete_says_how_many_rows() {
    let (_fx, _db, mut app) = shop();
    open(&mut app, "plans");
    assert_eq!(state(&app).name_of(Command::DeleteRows), None);
    choose(&mut app, Command::SelectAll);
    assert_eq!(state(&app).name_of(Command::DeleteRows), Some("Delete 3 Rows"));
}

#[test]
fn the_page_items_light_for_the_pages_there_are() {
    use Command::*;
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, 2500);
    let mut app = workspace_on(&db, Theme::Light);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
    open(&mut app, "customers");
    let s = state(&app);
    assert!(s.is_lit(NextPage) && !s.is_lit(PreviousPage), "on the first of several");
    choose(&mut app, NextPage);
    wait_until(&mut app, "the page", |a| a.state().stats().cache.loading == 0);
    let s = state(&app);
    assert!(s.is_lit(PreviousPage), "past the first");
}

// The app around the windows.

fn viewport_commands(app: &App) -> Vec<ViewportCommand> {
    app.output().viewport_output.get(&ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default()
}

fn command(app: &mut App, command: Command, target: ViewportId) {
    let ctx = app.ctx.clone();
    app.state_mut().menu_command(command, target, &ctx);
    app.run_ok();
}

#[test]
fn command_w_closes_the_connections_window_too() {
    let (_fx, mut app) = app_with_sample();
    app.event(menu::key_press(ottosql::workspace::CLOSE));
    app.step();
    assert!(viewport_commands(&app).contains(&ViewportCommand::Close));
}

#[test]
fn the_connections_items_act_on_the_one_selected() {
    let (_fx, mut app) = app_with_sample();
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "sample").is_some());
    command(&mut app, Command::Duplicate, ViewportId::ROOT);
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "sample copy").is_some());

    command(&mut app, Command::Connect, ViewportId::ROOT);
    wait_until(&mut app, "a window", |a| a.state().window_count() == 1);
}

#[test]
fn the_menu_opens_connections_from_a_workspace() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    assert_eq!(app.state().connections_windows(), 0);
    let window = app.state().workspace_viewports()[0];
    command(&mut app, Command::Connections, window);
    assert_eq!(app.state().connections_windows(), 1);
}

#[test]
fn edit_connection_selects_this_window_s_connection() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    let window = app.state().workspace_viewports()[0];
    command(&mut app, Command::EditConnection, window);
    wait_until(&mut app, "Connections", |a| a.state().connections_windows() == 1);
    assert!(app.query_all_by_label_contains("sample").next().is_some());
}

#[test]
fn disconnect_from_a_workspace_turns_it_back_to_connections() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    let window = app.state().workspace_viewports()[0];
    command(&mut app, Command::Disconnect, window);
    wait_until(&mut app, "Connections", |a| a.state().window_count() == 0);
    assert_eq!(app.state().connections_windows(), 1);
}

#[test]
fn new_connection_from_a_workspace_brings_the_form_up() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    let window = app.state().workspace_viewports()[0];
    command(&mut app, Command::NewConnection, window);
    assert_eq!(app.state().connections_windows(), 1);
}

#[test]
fn a_key_item_reaches_the_window_it_was_meant_for() {
    let (_fx, mut app) = app_with_sample();
    connect(&mut app);
    let window = app.state().workspace_viewports()[0];
    command(&mut app, Command::NewQuery, window);
    wait_until(&mut app, "a query tab", |a| a.query_by_role_and_label(Role::Tab, "Query 1").is_some());
}

// The strip, on Windows and Linux.

fn app_on(os: OperatingSystem) -> (Fixture, App) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, 100);
    fx.seed(&[sqlite_connection("sample", &db)]);
    let app = fx.harness_on(Theme::Light, os);
    (fx, app)
}

fn open_menu(app: &mut App, title: &str) {
    app.get_by_role_and_label(Role::Button, title).click();
    app.run_ok();
}

#[test]
fn the_strip_shows_on_data_windows_on_windows_and_linux_only() {
    for os in [OperatingSystem::Windows, OperatingSystem::Nix] {
        let (_fx, mut app) = app_on(os);
        assert!(app.query_by_role_and_label(Role::Button, "File").is_none(), "not on the Connections window");
        connect(&mut app);
        for title in ["File", "Edit", "View", "Table", "Query", "Connection", "Window", "Help"] {
            assert!(app.query_by_role_and_label(Role::Button, title).is_some(), "{title} on {os:?}");
        }
    }
    let (_fx, mut app) = app_on(OperatingSystem::Mac);
    connect(&mut app);
    assert!(app.query_by_role_and_label(Role::Button, "File").is_none(), "macOS has its menu bar");
}

#[test]
fn a_strip_item_does_what_its_menu_bar_item_does() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    open_menu(&mut app, "File");
    let new_query = app.get_by_role_and_label(Role::Button, "New Query Tab");
    assert_eq!(new_query.accesskit_node().data().keyboard_shortcut(), Some("Ctrl+T"));
    new_query.click();
    wait_until(&mut app, "a query tab", |a| a.query_by_role_and_label(Role::Tab, "Query 1").is_some());
}

#[test]
fn the_strip_shows_grey_items_with_their_keys() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    open_menu(&mut app, "Edit");
    let commit = app.get_by_role_and_label(Role::Button, "Commit");
    assert!(commit.accesskit_node().is_disabled(), "nothing staged");
    assert_eq!(commit.accesskit_node().data().keyboard_shortcut(), Some("Ctrl+S"));
}

#[test]
fn the_strip_says_the_tab_keys_for_this_system() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    open_menu(&mut app, "Window");
    let next = app.get_by_role_and_label(Role::Button, "Next Tab");
    assert_eq!(
        next.accesskit_node().data().keyboard_shortcut().map(str::to_owned),
        Some(expected_next_tab())
    );
}

/// The strip's Go to Tab shows the tabs' names, each with its key.
#[test]
fn the_strip_s_go_to_tab_shows_the_tabs_names() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    double_click(&mut app, Role::ListBoxOption, "plans");
    wait_until(&mut app, "its tab", |a| a.query_by_role_and_label(Role::Tab, "plans").is_some());
    open_menu(&mut app, "Window");
    app.get_by_role_and_label(Role::Button, "Go to Tab").click();
    app.run_ok();
    let plans = app.get_by_role_and_label(Role::Button, "plans");
    assert_eq!(plans.accesskit_node().data().keyboard_shortcut(), Some("Ctrl+1"));
    let second = app.get_by_role_and_label(Role::Button, "Tab 2");
    assert!(second.accesskit_node().is_disabled(), "no second tab");
}

/// What the key reads as here: tests run on macOS as often as not, and the key follows the build.
fn expected_next_tab() -> String {
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Windows);
    ottosql::widgets::shortcut_label(&ctx, &ottosql::workspace::NEXT_TAB)
}

#[test]
fn keys_read_as_a_person_would_say_them_on_windows_and_linux() {
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Windows);
    let label = |command: Command| ottosql::widgets::shortcut_label(&ctx, &command.shortcut().unwrap());
    assert_eq!(label(Command::NextPage), "Ctrl+]");
    assert_eq!(label(Command::PreviousPage), "Ctrl+[");
    assert_eq!(label(Command::Settings), "Ctrl+,");
    assert_eq!(label(Command::Stop), "Ctrl+.");
    assert_eq!(label(Command::DeleteRows), "Ctrl+Backspace");
    assert_eq!(label(Command::SetNull), "Alt+Backspace");
    assert_eq!(label(Command::OpenEditor), "Alt+Enter");
    assert_eq!(label(Command::Preview), "Ctrl+Shift+P");
    assert_eq!(label(Command::DdlPanel), "Ctrl+Alt+B");
    assert_eq!(label(Command::Tab(1)), "Ctrl+1");
    assert_eq!(label(Command::FullScreen), "F11");
}

#[test]
fn the_longest_menu_fits_the_smallest_window() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    open_menu(&mut app, "Table");
    let first = app.get_by_role_and_label(Role::Button, "Where").rect();
    let last = app.get_by_role_and_label(Role::Button, "Delete Table…").rect();
    assert!(last.bottom() - first.top() < 460.0, "{first:?} to {last:?}: the window can be 480 tall");
}

#[test]
fn alt_and_a_letter_opens_that_menu() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    assert!(app.query_by_role_and_label(Role::Button, "Search Connections").is_none());
    app.key_press_modifiers(Modifiers::ALT, Key::E);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Button, "Search Connections").is_some(), "Edit is open");
}

#[test]
fn file_holds_settings_and_help_holds_about_on_the_strip() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    open_menu(&mut app, "Help");
    app.get_by_role_and_label(Role::Button, "About OttoSQL").click();
    app.run_ok();
    assert!(app.query_by_label_contains(concat!("Version ", env!("CARGO_PKG_VERSION"))).is_some());
    app.get_by_role_and_label(Role::Button, "OK").click();
    app.run_ok();
    assert!(app.query_by_label_contains("Version").is_none());

    open_menu(&mut app, "File");
    app.get_by_role_and_label(Role::Button, "Settings…").click();
    wait_until(&mut app, "the Settings window", |a| {
        a.query_all_by_label_contains("Appearance").next().is_some()
    });
}

/// macOS's Quit is the app's own item, so it asks about staged edits as
/// Exit does: the system's quit at once (found 2026-11-14).
#[test]
fn quit_on_macos_is_the_app_s_own_item() {
    let app_menu = &menu::menus(true)[0];
    assert!(matches!(app_menu.entries.last(), Some(Entry::Item(Command::Exit, "Quit OttoSQL"))));
    assert!(Command::Exit.keeps_key_when_grey(), "⌘Q stays on it");
}

#[test]
fn exit_closes_the_windows_then_the_app() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    open_menu(&mut app, "File");
    app.get_by_role_and_label(Role::Button, "Exit").click();
    wait_until(&mut app, "the window to close", |a| a.state().window_count() == 0);
}

#[test]
fn the_window_menu_lists_the_open_windows() {
    let (_fx, mut app) = app_on(OperatingSystem::Windows);
    connect(&mut app);
    app.get_by_label("New window").click();
    wait_until(&mut app, "a second window", |a| a.state().window_count() == 2);
    // The second window's strip: it's drawn over the first here.
    let menus: Vec<_> = app.query_all_by_role_and_label(Role::Button, "Window").collect();
    menus.last().unwrap().click();
    app.run_ok();
    assert!(app.query_all_by_role_and_label(Role::Button, "sample").next().is_some());
}

/// The strip with a menu open, at 2x, for looking at.
#[test]
fn render_the_strip() {
    let Some(dir) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        shop_file(&db);
        fx.seed(&[sqlite_connection("shop", &db)]);
        let mut app = fx.harness_with(theme, OperatingSystem::Windows, 2.0);
        app.get_by_label("Connect").click();
        wait_until(&mut app, "a data window", |a| {
            a.state().window_count() == 1
                && a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        double_click(&mut app, Role::ListBoxOption, "customers");
        wait_until(&mut app, "the grid", |a| a.query_by_role_and_label(Role::Grid, "customers").is_some());
        for _ in 0..30 {
            app.step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for title in ["File", "Edit", "Table", "Window"] {
            app.get_by_role_and_label(Role::Button, title).click();
            app.run_ok();
            app.render().unwrap().save(dir.join(format!("strip-{title}-{name}.png"))).unwrap();
            app.key_press(Key::Escape);
            app.run_ok();
        }
        // Go to Tab, named after the tabs.
        app.get_by_role_and_label(Role::Button, "File").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "New Query Tab").click();
        wait_until(&mut app, "a query tab", |a| a.query_by_role_and_label(Role::Tab, "Query 1").is_some());
        app.get_by_role_and_label(Role::Button, "Window").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Go to Tab").click();
        app.run_ok();
        app.render().unwrap().save(dir.join(format!("strip-go-to-tab-{name}.png"))).unwrap();
    }
}
