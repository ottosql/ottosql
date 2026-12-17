//! Functions, procedures and sequences in the tables list, and their tabs
//! (WS-1, proposal 24), against a live PostgreSQL server, driven headlessly.
//! Skipped unless `OTTOSQL_TEST_WRITE=1` and `OTTOSQL_TEST_PG_WRITE` names a test
//! server, never one with real data on it: each test makes and drops its own
//! (named `ottosql_ui…`).
//!
//! Set `OTTOSQL_RENDER_DIR=/some/dir` as well to write PNGs of the tabs.

mod common;

use common::*;
use egui::{Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::model::Driver;

fn writable_postgres() -> Option<(ottosql::model::ConnectionConfig, String)> {
    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        eprintln!("OTTOSQL_TEST_WRITE not set; skipping");
        return None;
    }
    let found = config_from_env("OTTOSQL_TEST_PG_WRITE", Driver::Postgres);
    if found.is_none() {
        eprintln!("OTTOSQL_TEST_PG_WRITE not set; skipping");
    }
    found
}

fn run_sql(sql: &str) {
    use sqlx::Connection as _;
    let spec = std::env::var("OTTOSQL_TEST_PG_WRITE").unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut conn = sqlx::PgConnection::connect(&format!("postgres://{spec}")).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    });
}

/// A table, a function of each kind, a procedure and a sequence, named with `p`.
fn make(p: &str) {
    drop_all(p);
    run_sql(&format!(
        "CREATE TABLE {p}orders (id serial PRIMARY KEY, number bigint, total numeric, updated_at timestamptz);
         CREATE SEQUENCE {p}invoice_seq START 1000 MINVALUE 1000;
         ALTER TABLE {p}orders ALTER number SET DEFAULT nextval('{p}invoice_seq');
         CREATE FUNCTION {p}tax(amount numeric, country text DEFAULT 'DE') RETURNS numeric
             LANGUAGE sql IMMUTABLE AS $$ SELECT round(amount * (1 + CASE country WHEN 'DE' THEN 0.19 ELSE 0 END), 2) $$;
         COMMENT ON FUNCTION {p}tax(numeric, text) IS 'The gross price for a net amount';
         CREATE FUNCTION {p}mrr(bigint) RETURNS numeric LANGUAGE sql STABLE AS $$ SELECT 1::numeric $$;
         CREATE FUNCTION {p}mrr(text) RETURNS numeric LANGUAGE sql STABLE AS $$ SELECT 2::numeric $$;
         CREATE FUNCTION {p}touch() RETURNS trigger LANGUAGE plpgsql
             AS $$ BEGIN NEW.updated_at := now(); RETURN NEW; END $$;
         CREATE TRIGGER {p}touch BEFORE UPDATE ON {p}orders FOR EACH ROW EXECUTE FUNCTION {p}touch();
         CREATE TRIGGER {p}same BEFORE UPDATE ON {p}orders FOR EACH ROW
             EXECUTE FUNCTION suppress_redundant_updates_trigger();
         CREATE PROCEDURE {p}archive(IN cutoff date) LANGUAGE plpgsql AS $$ BEGIN NULL; END $$;"
    ));
}

fn drop_all(p: &str) {
    run_sql(&format!(
        "DROP TABLE IF EXISTS {p}orders CASCADE;
         DROP FUNCTION IF EXISTS {p}tax(numeric, text), {p}mrr(bigint), {p}mrr(text), {p}touch() CASCADE;
         DROP PROCEDURE IF EXISTS {p}archive(date);
         DROP SEQUENCE IF EXISTS {p}invoice_seq;"
    ));
}

fn workspace(theme: Theme, scale: f32) -> Option<WorkspaceApp> {
    let (config, password) = writable_postgres()?;
    let mut app = workspace_with(config, Some(password), theme, scale, egui::vec2(1280.0, 800.0));
    wait_until(&mut app, "the list's functions", |a| a.query_by_label_contains("Functions ·").is_some());
    Some(app)
}

fn active(app: &WorkspaceApp) -> Option<String> {
    app.state().workspace.as_ref().unwrap().active_tab().map(str::to_owned)
}

/// The SQL in the query tab in front.
fn editor_text(app: &WorkspaceApp) -> String {
    app.state().workspace.as_ref().unwrap().editor_text().unwrap_or_default().to_owned()
}

/// Opens an object in the list, as a double-click does, and waits for it to be read.
fn open(app: &mut WorkspaceApp, label: &str, ready: &str) {
    double_click(app, Role::ListBoxOption, label);
    wait_until(app, ready, |a| a.query_by_label_contains(ready).is_some());
}

#[test]
fn functions_procedures_and_sequences_open_in_tabs_of_their_own() {
    let p = "ottosql_uia_";
    let Some(_) = writable_postgres() else { return };
    make(p);
    let Some(mut app) = workspace(Theme::Light, 1.0) else { return };
    // Under the tables and views; the two of one name tell themselves apart.
    for heading in ["Functions ·", "Procedures ·", "Sequences ·"] {
        assert!(app.query_by_label_contains(heading).is_some(), "{heading}");
    }
    for row in [
        format!("{p}mrr(bigint)"),
        format!("{p}mrr(text)"),
        format!("{p}tax"),
        format!("{p}archive"),
        format!("{p}invoice_seq"),
    ] {
        assert!(app.query_by_role_and_label(Role::ListBoxOption, &row).is_some(), "{row}");
    }
    // The serial column's own sequence isn't listed.
    assert!(app.query_by_role_and_label(Role::ListBoxOption, &format!("{p}orders_id_seq")).is_none());

    open(&mut app, &format!("{p}tax"), "function · sql · returns numeric · immutable");
    assert_eq!(active(&app).as_deref(), Some(format!("{p}tax").as_str()));
    assert!(painted(&app).iter().any(|(text, _, _)| text == "The gross price for a net amount"));
    let definition = app
        .get_by_role_and_label(Role::Code, "Definition")
        .accesskit_node()
        .value()
        .unwrap_or_default()
        .to_owned();
    assert!(definition.starts_with(&format!("CREATE OR REPLACE FUNCTION public.{p}tax(")), "{definition}");

    // ⌥⌘B puts the definition away and brings it back, as the DDL panel's key does.
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT, Key::B);
    for _ in 0..30 {
        app.step();
    }
    assert!(app.query_by_role_and_label(Role::Code, "Definition").is_none());
    assert!(app.query_by_label("Show definition").is_some());
    app.get_by_label("Show definition").click();
    app.run_ok();
    for _ in 0..30 {
        app.step();
    }
    assert!(app.query_by_role_and_label(Role::Code, "Definition").is_some());

    // Call: a new SQL tab, the call written, not run.
    app.get_by_role_and_label(Role::Button, "Call").click();
    app.run_ok();
    assert_eq!(active(&app).as_deref(), Some("Query 1"));
    assert_eq!(editor_text(&app), format!("SELECT {p}tax(amount => NULL, country => 'DE'::text);"));

    // Edit, just before Call in the strip (2026-12-11: Open in SQL tab, in the
    // definition's header, before): its definition in a new SQL tab, not run.
    app.get_by_role_and_label(Role::Tab, &format!("{p}tax")).click();
    app.run_ok();
    let edit = app.get_by_role_and_label(Role::Button, "Edit").rect();
    let call = app.get_by_role_and_label(Role::Button, "Call").rect();
    assert!(edit.right() < call.left() && call.left() - edit.right() < 10.0, "{edit:?} {call:?}");
    assert_eq!(edit.center().y, call.center().y);
    assert!(app.query_by_role_and_label(Role::Button, "Open in SQL tab").is_none());
    app.get_by_role_and_label(Role::Button, "Edit").click();
    app.run_ok();
    assert_eq!(active(&app).as_deref(), Some("Query 2"));
    assert!(editor_text(&app).starts_with(&format!("CREATE OR REPLACE FUNCTION public.{p}tax(")));

    // A trigger's function can't be called; its triggers link to their table.
    open(&mut app, &format!("{p}touch"), "returns trigger");
    assert!(app.get_by_role_and_label(Role::Button, "Call").accesskit_node().is_disabled());
    assert!(!app.get_by_role_and_label(Role::Button, "Edit").accesskit_node().is_disabled());
    assert!(app.query_by_role_and_label(Role::Link, &format!("{p}orders")).is_some());

    // There, in Structure, the trigger's function links back: to this tab, not another.
    app.get_by_role_and_label(Role::Link, &format!("{p}orders")).click();
    let runs = format!("public.{p}touch()");
    wait_until(&mut app, "the table's triggers", |a| a.query_by_role_and_label(Role::Link, &runs).is_some());
    assert_eq!(active(&app).as_deref(), Some(format!("{p}orders").as_str()));
    app.get_by_role_and_label(Role::Link, &runs).click();
    app.run_ok();
    assert_eq!(active(&app).as_deref(), Some(format!("{p}touch").as_str()));
    assert_eq!(app.query_all_by_role_and_label(Role::Tab, &format!("{p}touch")).count(), 1);
    // A built-in one isn't in the list, and opens all the same.
    app.get_by_role_and_label(Role::Tab, &format!("{p}orders")).click();
    app.run_ok();
    app.get_by_role_and_label(Role::Link, "pg_catalog.suppress_redundant_updates_trigger()").click();
    wait_until(&mut app, "the built-in function", |a| a.query_by_label_contains("returns trigger").is_some());
    // Its tab is named without its schema, as a table's is (WS-18).
    assert_eq!(active(&app).as_deref(), Some("suppress_redundant_updates_trigger"));

    // A sequence: what it gives next, and the column whose default takes it.
    open(&mut app, &format!("{p}invoice_seq"), "sequence · bigint · next 1,000");
    assert!(app.query_by_role_and_label(Role::Link, &format!("{p}orders.number")).is_some());
    let ddl =
        app.get_by_role_and_label(Role::Code, "DDL").accesskit_node().value().unwrap_or_default().to_owned();
    assert!(ddl.starts_with(&format!("CREATE SEQUENCE public.{p}invoice_seq\n    START WITH 1000")), "{ddl}");
    // Its DDL is no edit to run again: it keeps Open in SQL tab, and has no Call.
    assert!(app.query_by_role_and_label(Role::Button, "Open in SQL tab").is_some());
    assert!(app.query_by_role_and_label(Role::Button, "Edit").is_none());
    assert!(app.query_by_role_and_label(Role::Button, "Call").is_none());

    // Right-click in the list: Call in SQL tab, read first, for a procedure.
    app.get_by_role_and_label(Role::ListBoxOption, &format!("{p}archive")).click_secondary();
    app.run_ok();
    app.get_by_label("Call in SQL tab").click();
    wait_until(&mut app, "the call", |a| {
        a.state().workspace.as_ref().unwrap().editor_text().is_some_and(|t| t.starts_with("CALL"))
    });
    assert_eq!(editor_text(&app), format!("CALL {p}archive(cutoff => NULL);"));

    drop(app);
    drop_all(p);
}

/// A function's definition header is as tall as the strip above it, 46 points
/// and a line, with the definition right under the line, and where it comes
/// from as big as what the strip says, as a table's DDL header is (2026-12-11:
/// it was 53 points, and its words 11.5).
#[test]
fn the_definition_header_is_as_tall_as_the_strip() {
    let p = "ottosql_uic_";
    let Some(_) = writable_postgres() else { return };
    make(p);
    let Some(mut app) = workspace(Theme::Light, 1.0) else { return };
    open(&mut app, &format!("{p}tax"), "function · sql · returns numeric · immutable");
    let call = app.get_by_role_and_label(Role::Button, "Call").rect();
    let copy = app.get_by_role_and_label(Role::Button, "Copy").rect();
    let definition = app.get_by_role_and_label(Role::Code, "Definition").rect();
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
    let (tabs, strip, header) = (above(call.top()), above(copy.top()), above(definition.top() + 1.0));
    drop_all(p);
    assert_eq!(
        header - strip,
        strip - tabs,
        "lines under the tabs at {tabs}, the strip at {strip}, the header at {header}"
    );
    assert_eq!(definition.top(), header + 0.5, "the definition right under the header's line");
    let texts = painted(&app);
    let source = texts.iter().find(|(t, ..)| t == "from pg_get_functiondef").expect("the source");
    let facts = texts.iter().find(|(t, ..)| t.starts_with("function · ")).expect("the strip's facts");
    assert_eq!(source.1.font_id, facts.1.font_id);
}

/// A function's, a procedure's and a sequence's definition starts at 60% of
/// the tab, the details at 40% (asked for 2026-12-14; 45%, as a table's DDL
/// panel, before).
#[test]
fn the_definition_starts_at_sixty_percent_of_the_tab() {
    let p = "ottosql_uiw_";
    let Some(_) = writable_postgres() else { return };
    make(p);
    let Some(mut app) = workspace(Theme::Light, 1.0) else { return };
    // Only this test's: the other tests' objects, made at the same time, would
    // push the sequence out of view.
    type_into(&mut app, "Filter tables and views", p);
    let mut shares = Vec::new();
    for (name, ready, code) in [
        (format!("{p}tax"), "function · sql · returns numeric · immutable", "Definition"),
        (format!("{p}archive"), "procedure · plpgsql", "Definition"),
        (format!("{p}invoice_seq"), "sequence · bigint · next 1,000", "DDL"),
    ] {
        open(&mut app, &name, ready);
        shares.push((name, definition_share(&app, code)));
    }
    drop_all(p);
    for (name, share) in &shares {
        assert!((share - 0.6).abs() < 0.01, "{name}: {share} of the tab; {shares:?}");
    }
}

#[test]
fn render_functions_and_sequences() {
    let Some(out) = render_dir() else { return };
    let p = "ottosql_uib_";
    let Some(_) = writable_postgres() else { return };
    make(p);
    for theme in [Theme::Light, Theme::Dark] {
        let name = if theme == Theme::Light { "light" } else { "dark" };
        let Some(mut app) = workspace(theme, 2.0) else { return };
        open(&mut app, &format!("{p}tax"), "function · sql · returns numeric · immutable");
        app.render().unwrap().save(out.join(format!("routine-function-{name}.png"))).unwrap();
        open(&mut app, &format!("{p}touch"), "returns trigger");
        app.render().unwrap().save(out.join(format!("routine-trigger-{name}.png"))).unwrap();
        open(&mut app, &format!("{p}invoice_seq"), "next 1,000");
        app.render().unwrap().save(out.join(format!("routine-sequence-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::ListBoxOption, &format!("{p}archive")).click_secondary();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("routine-menu-{name}.png"))).unwrap();
        app.key_press(Key::Escape);
        app.run_ok();
        app.get_by_role_and_label(Role::Tab, &format!("{p}tax")).click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Call").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("routine-call-{name}.png"))).unwrap();
    }
    drop_all(p);
}
