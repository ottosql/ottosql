//! Query history (QRY-15, design/query-history, decided 2026-12-12): what ran
//! kept as it runs, as Settings → History says, and the History tab that
//! shows it. Over the SQLite sample; each test's history is its own, in memory.

mod common;

use std::sync::Arc;

use common::*;
use egui::accesskit::Toggled;
use egui::{Event, Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::db::browse::Dialect;
use ottosql::history::{History, NewRun, Outcome, Source};
use ottosql::menu::Command;
use ottosql::model::Environment;
use ottosql::settings::{self, HistorySettings, Keep};

fn sample(environment: Environment) -> (Fixture, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, 100);
    let mut app = workspace_tagged(&db, Theme::Light, environment);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    (fx, app)
}

/// A new query tab with `sql` typed in, run.
fn run(app: &mut WorkspaceApp, sql: &str, done: &str) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    app.event(Event::Text(sql.into()));
    app.run_ok();
    app.key_press(Key::Escape);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    wait_for(app, done);
}

fn press(app: &mut WorkspaceApp, modifiers: Modifiers, key: Key) {
    app.key_press_modifiers(modifiers, key);
    app.run_ok();
}

fn open_history(app: &mut WorkspaceApp) {
    let key = ottosql::workspace::HISTORY;
    press(app, key.modifiers, key.logical_key);
}

/// The History tab's lines, as screen readers hear them: "14:32:07 Query 1 select …".
fn lines(app: &WorkspaceApp) -> Vec<String> {
    app.query_all_by_role(Role::ListBoxOption)
        .filter_map(|n| n.accesskit_node().label())
        .filter(|l| l.as_bytes().get(2) == Some(&b':') && l.as_bytes().get(5) == Some(&b':'))
        .collect()
}

fn wait_lines(app: &mut WorkspaceApp, n: usize) {
    wait_until(app, &format!("{n} lines of history"), |a| lines(a).len() == n);
}

/// The picked run's SQL, as the panel shows it.
fn sql_shown(app: &WorkspaceApp) -> String {
    app.get_by_role_and_label(Role::Code, "SQL").accesskit_node().value().unwrap_or_default()
}

fn editor_text(app: &WorkspaceApp) -> String {
    app.get_by_label("SQL editor").accesskit_node().value().unwrap_or_default()
}

fn search(app: &mut WorkspaceApp, text: &str) {
    app.get_by_label("Search history").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.key_press(Key::Backspace);
    if !text.is_empty() {
        app.event(Event::Text(text.into()));
    }
    app.run_ok();
}

#[test]
fn what_query_tabs_run_is_kept_newest_first_and_found_by_search() {
    let (_fx, mut app) = sample(Environment::Local);
    run(&mut app, "select name from plans order by id", "3 rows · ");
    run(&mut app, "select nope from plans", "no such column");
    open_history(&mut app);
    assert!(app.query_by_role_and_label(Role::Tab, "History").is_some());
    wait_lines(&mut app, 2);
    let shown = lines(&app);
    assert!(shown[0].ends_with("Query 2 select nope from plans, failed"), "newest first: {shown:?}");
    assert!(shown[1].ends_with("Query 1 select name from plans order by id, 3 rows"), "{shown:?}");
    // The newest is picked, its SQL on the right, what went wrong under it.
    assert_eq!(sql_shown(&app), "select nope from plans");
    assert!(app.query_by_label_contains("no such column: nope").is_some());

    search(&mut app, "order by");
    wait_lines(&mut app, 1);
    assert!(app.query_by_label("1 of 2").is_some(), "the strip says how many");
    search(&mut app, "");
    wait_lines(&mut app, 2);
    app.get_by_role_and_label(Role::RadioButton, "Failed").click();
    app.run_ok();
    wait_lines(&mut app, 1);
    assert!(lines(&app)[0].contains("nope"));
}

#[test]
fn a_run_opens_in_a_new_tab_or_goes_in_at_the_cursor_and_can_be_deleted() {
    let (_fx, mut app) = sample(Environment::Local);
    run(&mut app, "select count(*) from plans", "1 row · ");
    open_history(&mut app);
    wait_lines(&mut app, 1);
    // Enter opens it in a new query tab; nothing runs.
    app.get_by_role_and_label(Role::Tab, "History").click();
    app.run_ok();
    press(&mut app, Modifiers::NONE, Key::Enter);
    assert!(app.query_by_role_and_label(Role::Tab, "Query 2").is_some());
    assert_eq!(editor_text(&app), "select count(*) from plans");
    assert!(app.query_by_label_contains("1 row · ").is_none(), "not run");

    // ⌥Enter puts it in the query tab last in front, at its cursor.
    open_history(&mut app);
    app.run_ok();
    press(&mut app, Modifiers::ALT, Key::Enter);
    assert!(app.query_by_role_and_label(Role::Tab, "Query 2").is_some());
    let text = editor_text(&app);
    assert_eq!(text.matches("select count(*) from plans").count(), 2, "{text}");

    // Delete takes it out of history (with the cursor in the search, it's
    // the search's: the line's clicked first).
    open_history(&mut app);
    app.run_ok();
    let line = lines(&app)[0].clone();
    app.get_by_role_and_label(Role::ListBoxOption, &line).click();
    app.run_ok();
    press(&mut app, Modifiers::NONE, Key::Backspace);
    wait_until(&mut app, "no history", |a| {
        a.query_by_label_contains("Nothing has run on this connection").is_some()
    });
}

#[test]
fn a_commit_is_kept_whole() {
    let (_fx, mut app) = sample(Environment::Local);
    let ctx = app.ctx.clone();
    app.state_mut().workspace.as_mut().unwrap().menu_command(Command::NewTable, &ctx);
    app.run_ok();
    app.event(Event::Text("notes".into()));
    app.run_ok();
    press(&mut app, Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Committed");
    open_history(&mut app);
    wait_lines(&mut app, 1);
    assert!(lines(&app)[0].contains("Commit"), "{:?}", lines(&app));
    assert!(sql_shown(&app).starts_with("CREATE TABLE notes ("), "{}", sql_shown(&app));
    assert!(lines(&app)[0].ends_with(", 1 change"), "{:?}", lines(&app));
    assert!(app.query_by_label_contains("1 change, in ").is_some(), "what it gave, in the facts");
    app.get_by_role_and_label(Role::RadioButton, "Queries").click();
    app.run_ok();
    wait_until(&mut app, "no queries", |a| a.query_by_label("No runs match.").is_some());
}

/// Settings → History: Nothing keeps nothing; Changes only keeps Commits, not
/// queries that only read.
#[test]
fn what_s_kept_follows_the_connection_s_environment() {
    let (_fx, mut app) = sample(Environment::Staging);
    let nothing = HistorySettings { staging: Keep::Nothing, ..HistorySettings::default() };
    settings::set_history(&app.ctx, nothing);
    run(&mut app, "select 1", "1 row · ");
    open_history(&mut app);
    wait_until(&mut app, "nothing kept", |a| a.query_by_label_contains("Nothing has run").is_some());

    let changes = HistorySettings { staging: Keep::ChangesOnly, ..HistorySettings::default() };
    settings::set_history(&app.ctx, changes);
    run(&mut app, "select 2", "1 row · ");
    let ctx = app.ctx.clone();
    app.state_mut().workspace.as_mut().unwrap().menu_command(Command::NewTable, &ctx);
    app.run_ok();
    app.event(Event::Text("notes".into()));
    app.run_ok();
    press(&mut app, Modifiers::COMMAND, Key::S);
    // Staging asks first.
    wait_until(&mut app, "the question", |a| {
        a.query_all_by_role_and_label(Role::Button, "Commit").count() > 1
    });
    app.get_all_by_label("Commit").last().unwrap().click();
    wait_for(&mut app, "Committed");
    open_history(&mut app);
    wait_lines(&mut app, 1);
    assert!(lines(&app)[0].contains("Commit"));
}

/// Changes only keeps what changes data or schema, from a query tab too, a
/// failed one as well; what only reads is left out (2026-12-12).
#[test]
fn changes_only_keeps_a_query_tab_s_writes_not_its_reads() {
    let (_fx, mut app) = sample(Environment::Local);
    let changes = HistorySettings { local: Keep::ChangesOnly, ..HistorySettings::default() };
    settings::set_history(&app.ctx, changes);
    run(&mut app, "select name from plans", "3 rows · ");
    run(&mut app, "update plans set seats = seats", "3 rows affected");
    run(&mut app, "delete from nowhere", "no such table");
    open_history(&mut app);
    wait_lines(&mut app, 2);
    let shown = lines(&app);
    assert!(shown[0].ends_with("Query 3 delete from nowhere, failed"), "{shown:?}");
    assert!(shown[1].ends_with("Query 2 update plans set seats = seats, 3 changed"), "{shown:?}");
}

/// Everything is kept by default, but on Prod only what changed: the queries
/// run there to look around carry its data (2026-12-12).
#[test]
fn prod_keeps_only_changes_by_default() {
    let kept = HistorySettings::default();
    assert_eq!(
        [kept.local, kept.dev, kept.staging, kept.prod],
        [Keep::Everything, Keep::Everything, Keep::Everything, Keep::ChangesOnly]
    );
}

#[test]
fn passwords_in_what_ran_are_kept_hidden() {
    let (_fx, mut app) = sample(Environment::Local);
    run(&mut app, "select 'host=db password=hunter2' as conn", "1 row · ");
    open_history(&mut app);
    wait_lines(&mut app, 1);
    assert_eq!(sql_shown(&app), "select 'host=db password=XXXXXXXX' as conn");
}

/// One History tab a window: the toolbar's clock, the menu and the key all bring it forward.
#[test]
fn history_opens_from_the_toolbar_the_menu_and_its_key() {
    let (_fx, mut app) = sample(Environment::Local);
    let lit = app.state().workspace.as_ref().unwrap().menu_state(&app.ctx).is_lit(Command::History);
    assert!(lit);
    // In the toolbar after SQL, before New window (2026-12-12).
    let x = |label: &str| app.get_by_role_and_label(Role::Button, label).rect().center().x;
    assert!(x("New query") < x("History") && x("History") < x("New window"));
    app.get_by_role_and_label(Role::Button, "History").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Tab, "History").is_some());
    let search = app.get_by_label("Search history").accesskit_node();
    assert!(search.is_focused(), "the cursor in its search");
    press(&mut app, Modifiers::COMMAND, Key::T);
    open_history(&mut app);
    assert_eq!(app.query_all_by_role_and_label(Role::Tab, "History").count(), 1, "one a window");
    let (kept, _) = app.state().workspace.as_ref().unwrap().tabs_to_keep();
    assert!(kept.contains(&ottosql::last_session::SavedTab::History), "reopened at launch: {kept:?}");
}

#[test]
fn render_history() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 100);
        let mut app = workspace_scaled(&db, theme, Environment::Local, 2.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        run(
            &mut app,
            "-- revenue by plan\nselect plan, count(*) as customers, round(sum(mrr), 2) as mrr from customers group by plan order by mrr desc",
            "3 rows · ",
        );
        run(&mut app, "update plans set seats = seats", "3 rows affected");
        run(&mut app, "select plan, count(*) from customers grup by plan", "syntax error");
        run(&mut app, "select * from customers where email like '%@example.com'", "rows · ");
        open_history(&mut app);
        wait_lines(&mut app, 4);
        app.render().unwrap().save(out.join(format!("history-{name}.png"))).unwrap();
        search(&mut app, "grup");
        wait_lines(&mut app, 1);
        app.render().unwrap().save(out.join(format!("history-search-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::ComboBox, "When").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("history-when-{name}.png"))).unwrap();
    }
}

/// A runtime for the tests' own reads and writes of history, kept running:
/// a connection the pool lends is handed back by a task on the runtime it was
/// used on, and a runtime that's stopped would keep it.
fn rt() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap()
    })
}

/// History kept in a file beside the library, with `n` runs in it, for an app
/// that has none of its own installed (the tests' fall back to memory).
fn kept_in_file(fx: &Fixture, app: &App, n: usize) -> Arc<History> {
    let history = Arc::new(History::open(&History::beside(&fx.library_path())));
    ottosql::history::install(&app.ctx, history.clone());
    for i in 0..n {
        let run = NewRun {
            connection: uuid::Uuid::new_v4(),
            source: Source::Query,
            tab: "Query 1".into(),
            database: None,
            schema: None,
            sql: format!("select {i}"),
            outcome: Outcome::Rows(1),
            ms: 2,
            about: String::new(),
        };
        rt().block_on(history.record(run, Dialect::Sqlite)).unwrap();
    }
    history
}

fn open_settings_history(app: &mut App) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    wait_until(app, "the settings window", |a| {
        a.state().settings_open() && a.query_by_role_and_label(Role::Tab, "History").is_some()
    });
    app.get_by_role_and_label(Role::Tab, "History").click();
    app.run_ok();
}

/// Settings → History: a change reaches what's kept at once and is saved;
/// Clear All… asks first, then clears every connection's.
#[test]
fn settings_say_what_s_kept_and_clear_it() {
    let fx = Fixture::new();
    let mut app = fx.harness(Theme::Light);
    let history = kept_in_file(&fx, &app, 2);
    open_settings_history(&mut app);
    wait_until(&mut app, "how much is kept", |a| a.query_by_label_contains("2 runs · ").is_some());
    assert!(app.query_by_label(ottosql::widgets::show_in_folder()).is_some());

    // Local, Dev, Staging, Prod: Prod's Nothing.
    app.get_all_by_role_and_label(Role::RadioButton, "Nothing").nth(3).unwrap().click();
    app.run_ok();
    assert_eq!(settings::history(&app.ctx).prod, Keep::Nothing);
    assert_eq!(settings::history(&app.ctx).staging, Keep::Everything);
    wait_until(&mut app, "saved", |_| {
        std::fs::read_to_string(fx.settings_path()).unwrap_or_default().contains("\"prod\": \"nothing\"")
    });

    app.get_by_role_and_label(Role::Button, "Clear All…").click();
    app.run_ok();
    assert!(app.query_by_label("Clear all 2 runs?").is_some());
    assert!(app.query_by_label("From every connection. It can't be undone.").is_some());
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();
    assert!(app.query_by_label_contains("2 runs · ").is_some(), "nothing cleared");
    app.get_by_role_and_label(Role::Button, "Clear All…").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Clear").click();
    wait_until(&mut app, "cleared", |a| a.query_by_label("✓ Cleared 2 runs.").is_some());
    wait_until(&mut app, "none kept", |a| a.query_by_label_contains("0 runs · ").is_some());
    assert_eq!(rt().block_on(history.size()).unwrap().0, 0);
}

#[test]
fn render_settings_history() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let mut app = fx.harness_scaled(theme, 2.0);
        kept_in_file(&fx, &app, 3);
        open_settings_history(&mut app);
        wait_until(&mut app, "how much is kept", |a| a.query_by_label_contains("3 runs · ").is_some());
        app.render().unwrap().save(out.join(format!("settings-history-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Clear Older Than…").click();
        app.run_ok();
        app.get_by_label("3 Months").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-history-ask-{name}.png"))).unwrap();
    }
}

/// The History tab's line whose SQL has `text` in it.
fn line_with(app: &WorkspaceApp, text: &str) -> String {
    lines(app).into_iter().find(|l| l.contains(text)).unwrap_or_else(|| panic!("no line with {text}"))
}

fn picked_lines(app: &WorkspaceApp) -> usize {
    app.query_all_by_role(Role::ListBoxOption)
        .filter(|n| n.accesskit_node().toggled() == Some(Toggled::True))
        .filter(|n| n.accesskit_node().label().is_some_and(|l| l.as_bytes().get(2) == Some(&b':')))
        .count()
}

/// ↑ ↓ move the pick, and the SQL on the right with it: from the search,
/// where the cursor is as the tab opens, as from the list.
#[test]
fn up_and_down_move_the_pick_from_the_search_and_the_list() {
    let (_fx, mut app) = sample(Environment::Local);
    for sql in ["select 1", "select 2", "select 3"] {
        run(&mut app, sql, "1 row · ");
    }
    open_history(&mut app);
    wait_lines(&mut app, 3);
    assert_eq!(sql_shown(&app), "select 3", "the newest");
    press(&mut app, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(sql_shown(&app), "select 2");
    press(&mut app, Modifiers::NONE, Key::ArrowDown);
    press(&mut app, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(sql_shown(&app), "select 1", "stays on the last");
    press(&mut app, Modifiers::NONE, Key::ArrowUp);
    assert_eq!(sql_shown(&app), "select 2");
    // Typing still goes in the search.
    app.event(Event::Text("select 3".into()));
    app.run_ok();
    wait_lines(&mut app, 1);

    search(&mut app, "");
    wait_lines(&mut app, 3);
    let line = line_with(&app, "select 3");
    app.get_by_role_and_label(Role::ListBoxOption, &line).click();
    app.run_ok();
    press(&mut app, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(sql_shown(&app), "select 2");
    assert_eq!(picked_lines(&app), 1);
}

/// ⌘-click picks one more, ⇧-click those between; Enter opens them in one
/// tab, in the order they ran, each ending in ;.
#[test]
fn several_picked_with_command_or_shift_open_together() {
    let (_fx, mut app) = sample(Environment::Local);
    for sql in ["select 1", "select 2", "select 3"] {
        run(&mut app, sql, "1 row · ");
    }
    open_history(&mut app);
    wait_lines(&mut app, 3);
    let (one, two, three) =
        (line_with(&app, "select 1"), line_with(&app, "select 2"), line_with(&app, "select 3"));
    app.get_by_role_and_label(Role::ListBoxOption, &three).click();
    app.run_ok();
    app.get_by_role_and_label(Role::ListBoxOption, &one).click_modifiers(Modifiers::COMMAND);
    app.run_ok();
    assert_eq!(picked_lines(&app), 2);
    assert_ne!(
        app.get_by_role_and_label(Role::ListBoxOption, &two).accesskit_node().toggled(),
        Some(Toggled::True)
    );
    // ⌘-click again takes it out.
    app.get_by_role_and_label(Role::ListBoxOption, &one).click_modifiers(Modifiers::COMMAND);
    app.run_ok();
    assert_eq!(picked_lines(&app), 1);
    // ⇧-click: from the line last clicked.
    app.get_by_role_and_label(Role::ListBoxOption, &three).click();
    app.run_ok();
    app.get_by_role_and_label(Role::ListBoxOption, &one).click_modifiers(Modifiers::SHIFT);
    app.run_ok();
    assert_eq!(picked_lines(&app), 3, "those between too");

    press(&mut app, Modifiers::NONE, Key::Enter);
    assert!(app.query_by_role_and_label(Role::Tab, "Query 4").is_some());
    assert_eq!(editor_text(&app), "select 1;\n\nselect 2;\n\nselect 3;");
}

/// Show in Context, from a search: the search and filters cleared, the run
/// still picked and in view, however far back it is.
#[test]
fn show_in_context_keeps_the_run_picked_and_in_view() {
    let (_fx, mut app) = sample(Environment::Local);
    let connection = app.state().workspace.as_ref().unwrap().connection;
    let history = ottosql::history::get(&app.ctx);
    // The oldest of 451: past the first page of 400.
    for i in 0..451 {
        let sql = if i == 0 { "select 'needle'".to_owned() } else { format!("select {i}") };
        let run = NewRun {
            connection,
            source: Source::Query,
            tab: "Query 1".into(),
            database: None,
            schema: None,
            sql,
            outcome: Outcome::Rows(1),
            ms: 1,
            about: String::new(),
        };
        rt().block_on(history.record(run, Dialect::Sqlite)).unwrap();
    }
    open_history(&mut app);
    wait_until(&mut app, "the newest", |a| {
        lines(a).first().is_some_and(|l| l.ends_with("select 450, 1 row"))
    });
    // Nothing narrows the list yet: every run is in its context already.
    let newest = lines(&app)[0].clone();
    app.get_by_role_and_label(Role::ListBoxOption, &newest).click_secondary();
    app.run_ok();
    assert!(app.query_by_label("Open in New Tab").is_some(), "the menu");
    assert!(app.query_by_label("Show in Context").is_none());
    app.key_press(Key::Escape);
    app.run_ok();
    search(&mut app, "needle");
    wait_lines(&mut app, 1);
    let line = line_with(&app, "needle");
    app.get_by_role_and_label(Role::ListBoxOption, &line).click_secondary();
    app.run_ok();
    app.get_by_label("Show in Context").click();
    app.run_ok();
    wait_until(&mut app, "the run in its context", |a| {
        lines(a).len() > 1 && lines(a).iter().any(|l| l.contains("needle"))
    });
    assert_eq!(sql_shown(&app), "select 'needle'", "still picked");
    assert_eq!(picked_lines(&app), 1);
    assert!(lines(&app).iter().any(|l| l.contains("select 1, ")), "with what ran after it");
    assert!(app.query_by_label("1 of 451").is_none(), "nothing narrows the list");
}

/// What the file says, written for a test that needs an Import to work.
fn shop_for_import() -> (Fixture, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    let mut app = workspace_sized(&db, Theme::Light, Environment::Local, 1.0, egui::vec2(1200.0, 860.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
    (fx, app)
}

/// Imports `csv` as `name` into customers, as far as the database's answer.
fn import(fx: &Fixture, app: &mut WorkspaceApp, name: &str, csv: &str, done: &str) {
    let path = fx.dir.path().join(name);
    std::fs::write(&path, csv).unwrap();
    app.state_mut().workspace.as_mut().unwrap().import_next_from(path);
    app.get_by_role_and_label(Role::ListBoxOption, "customers").click_secondary();
    app.run_ok();
    app.get_by_label("Import into…").click();
    app.run_ok();
    wait_for(app, "2 rows · 4 columns");
    app.get_by_role_and_label(Role::Button, "Next").click();
    app.run_ok();
    let checking = |a: &WorkspaceApp| {
        a.query_all_by_label_contains("Checking").next().is_some()
            || a.query_all_by_label_contains("Reading").next().is_some()
    };
    wait_until(app, "the checks", |a| !checking(a));
    app.get_by_role_and_label(Role::Button, "Next").click();
    app.run_ok();
    wait_for(app, "Import 2 rows into customers?");
    app.get_by_role_and_label(Role::Button, "Import 2 rows").click();
    wait_for(app, done);
}

/// An Import is one line: what went where, and its SQL's shape, not its rows.
#[test]
fn an_import_is_kept_as_one_line() {
    let (fx, mut app) = shop_for_import();
    let csv = "email,name,plan,mrr\nkai@sea.io,Kai,starter,49\nlee@sky.io,Lee,scale,499\n";
    import(&fx, &mut app, "signups.csv", csv, "Imported 2 rows into customers");
    open_history(&mut app);
    wait_lines(&mut app, 1);
    assert!(
        lines(&app)[0].ends_with("Import 2 rows into customers, from signups.csv, 2 added"),
        "{:?}",
        lines(&app)
    );
    assert_eq!(
        sql_shown(&app),
        "-- 2 rows from signups.csv, in INSERTs of 500\nINSERT INTO \"customers\" (\"email\", \"name\", \"plan\", \"mrr\") VALUES (…), (…), …;"
    );
    assert!(!sql_shown(&app).contains("kai@sea.io"), "not its rows");
    app.get_by_role_and_label(Role::RadioButton, "Queries").click();
    app.run_ok();
    wait_until(&mut app, "no queries", |a| a.query_by_label("No runs match.").is_some());
    app.get_by_role_and_label(Role::RadioButton, "Imports").click();
    app.run_ok();
    wait_lines(&mut app, 1);
}

/// One the database refuses is kept too, failed, with its words.
#[test]
fn a_refused_import_is_kept_as_failed() {
    let (fx, mut app) = shop_for_import();
    let csv = "email,name,plan,mrr\na@x.io,A,starter,1\nb@x.io,B,starter,-5\n";
    import(&fx, &mut app, "refused.csv", csv, "Row 3 was refused, so nothing was imported");
    // Said in the dialog, and again under the SQL.
    let said = |a: &WorkspaceApp| a.query_all_by_label_contains("CHECK constraint failed").count();
    let before = said(&app);
    open_history(&mut app);
    wait_lines(&mut app, 1);
    assert!(
        lines(&app)[0].ends_with("Import 2 rows into customers, from refused.csv, failed"),
        "{:?}",
        lines(&app)
    );
    assert_eq!(said(&app), before + 1, "the error, under the SQL");
}

/// Makes a kept run `days` older, as if it ran then.
fn aged(history: &History, sql: &str, days: i64) {
    let path = history.path().unwrap().to_owned();
    rt().block_on(async {
        let pool = sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(path))
            .await
            .unwrap();
        sqlx::query("UPDATE runs SET at = at - ? WHERE sql = ?")
            .bind(days * 86_400_000)
            .bind(sql)
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    });
}

fn kept_now(history: &History) -> i64 {
    rt().block_on(history.size()).unwrap().0
}

/// Clear Older Than… asks, then clears only what ran before then.
#[test]
fn clear_older_than_clears_only_what_s_older() {
    let fx = Fixture::new();
    let mut app = fx.harness(Theme::Light);
    let history = kept_in_file(&fx, &app, 3);
    aged(&history, "select 1", 60);
    aged(&history, "select 2", 400);
    open_settings_history(&mut app);
    wait_until(&mut app, "how much is kept", |a| a.query_by_label_contains("3 runs · ").is_some());
    app.get_by_role_and_label(Role::Button, "Clear Older Than…").click();
    app.run_ok();
    app.get_by_label("1 Year").click();
    app.run_ok();
    assert!(app.query_by_label("Clear what ran over a year ago?").is_some());
    assert_eq!(kept_now(&history), 3, "nothing yet");
    app.get_by_role_and_label(Role::Button, "Clear").click();
    wait_until(&mut app, "cleared", |a| a.query_by_label("✓ Cleared 1 run.").is_some());
    wait_until(&mut app, "two kept", |a| a.query_by_label_contains("2 runs · ").is_some());
    assert_eq!(kept_now(&history), 2);
}

/// Keep for, made shorter, clears what's older at once, not at the next launch.
#[test]
fn keep_for_clears_what_s_older_at_once() {
    let fx = Fixture::new();
    let mut app = fx.harness(Theme::Light);
    let history = kept_in_file(&fx, &app, 3);
    aged(&history, "select 1", 60);
    aged(&history, "select 2", 400);
    open_settings_history(&mut app);
    wait_until(&mut app, "how much is kept", |a| a.query_by_label_contains("3 runs · ").is_some());
    app.get_by_role_and_label(Role::RadioButton, "1 year").click();
    app.run_ok();
    wait_until(&mut app, "a year's", |a| a.query_by_label_contains("2 runs · ").is_some());
    app.get_by_role_and_label(Role::RadioButton, "1 month").click();
    app.run_ok();
    wait_until(&mut app, "a month's", |a| a.query_by_label_contains("1 run · ").is_some());
    assert_eq!(kept_now(&history), 1);
    assert_eq!(settings::history(&app.ctx).keep_for, ottosql::settings::KeepFor::Month);
    wait_until(&mut app, "saved", |_| {
        std::fs::read_to_string(fx.settings_path()).unwrap_or_default().contains("\"keep_for\": \"1-month\"")
    });
}
