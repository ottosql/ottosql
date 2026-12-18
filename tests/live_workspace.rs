//! The workspace against a live server, driven headlessly. Skipped unless
//! `OTTOSQL_TEST_WRITE=1` and `OTTOSQL_TEST_PG_WRITE` names a test server, as
//! `user:password@host:port/database`, never one with real data on it: each
//! test makes and drops a table of its own (named `ottosql_…`).

mod common;

use common::*;
use egui::{Event, Key, Modifiers, Role, Theme, accesskit::Toggled};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::model::Driver;

/// The test server's connection and password, when writing to it is allowed.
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

/// Runs `sql` on the server `OTTOSQL_TEST_PG_WRITE` names, to set up or clear up.
fn run_sql(sql: &str) {
    use sqlx::Connection as _;
    let spec = std::env::var("OTTOSQL_TEST_PG_WRITE").unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut conn = sqlx::PgConnection::connect(&format!("postgres://{spec}")).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    });
}

/// What the grid drew in one column, top to bottom, by the column's place (0 is the row's number).
fn column_drawn(app: &WorkspaceApp, table: &str, at: usize) -> Vec<String> {
    let grid = app.get_by_role_and_label(Role::Grid, table).rect();
    let top = grid.top() + 30.0;
    let mut cells: Vec<_> = painted(app)
        .into_iter()
        .filter(|(text, _, r)| {
            !text.is_empty()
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
    rows.into_iter().filter_map(|(_, mut row)| (at < row.len()).then(|| row.swap_remove(at))).collect()
}

fn settle(app: &mut WorkspaceApp) {
    wait_until(app, "the rows", |a| {
        let s = a.state().stats();
        !s.waiting && s.cache.rows > 0 && s.cache.loading == 0
    });
    app.run_ok();
}

fn click_header(app: &mut WorkspaceApp, column: &str) {
    app.get_by_role_and_label(Role::ColumnHeader, column).click();
    app.step();
    app.step();
    settle(app);
}

/// A numeric key reads in number order, not as the text it's fetched as, on the
/// first page and the next; a sort uses the column's own type, and a column
/// called `left` isn't taken for the `left()` that cuts the values; NULLs go
/// where PostgreSQL puts them; and a column that can't be ordered leaves the
/// rows as they were, saying why.
#[test]
fn postgres_sorts_by_each_column_s_own_type() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_sorting;
         CREATE TABLE ottosql_sorting (
             id integer PRIMARY KEY,
             score numeric,
             \"left\" integer,
             payload json
         );
         INSERT INTO ottosql_sorting
             SELECT n, CASE WHEN n % 50 = 0 THEN NULL ELSE 1000 - n END, n % 7, '{}'
             FROM generate_series(1, 250) AS n;",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "ottosql_sorting").is_some()
    });
    double_click(&mut app, Role::ListBoxOption, "ottosql_sorting");
    wait_until(&mut app, "the first page", |a| {
        a.query_by_role_and_label(Role::Grid, "ottosql_sorting").is_some()
    });
    settle(&mut app);
    let ids = |app: &WorkspaceApp| column_drawn(app, "ottosql_sorting", 1);
    let numbers = |values: Vec<String>| values.iter().map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>();

    // In number order: 1, 2, 3, never 1, 10, 100.
    let first = numbers(ids(&app));
    assert_eq!(first[..4], [1.0, 2.0, 3.0, 4.0], "{first:?}");

    // Ascending by a number, NULLs last; descending, NULLs first.
    click_header(&mut app, "score");
    let up = column_drawn(&app, "ottosql_sorting", 2);
    assert_eq!(up[0], "751");
    assert!(numbers(up).is_sorted());
    click_header(&mut app, "score");
    assert_eq!(column_drawn(&app, "ottosql_sorting", 2)[0], "NULL");

    // The column whose name a selected expression also has.
    click_header(&mut app, "left");
    let lefts = numbers(column_drawn(&app, "ottosql_sorting", 3));
    assert!(lefts.is_sorted(), "{lefts:?}");
    let ids_within = numbers(ids(&app));
    assert!(ids_within.is_sorted(), "the key breaks ties, as a number: {ids_within:?}");

    // PostgreSQL has no order for json: the rows stay, and it says why.
    click_header(&mut app, "payload");
    assert!(painted(&app).iter().any(|(t, ..)| t.contains("could not identify an ordering operator")));
    assert_eq!(
        app.get_by_role_and_label(Role::ColumnHeader, "left").accesskit_node().sort_direction(),
        Some(egui::accesskit::SortDirection::Ascending)
    );
    assert_eq!(
        app.get_by_role_and_label(Role::ColumnHeader, "payload").accesskit_node().sort_direction(),
        None
    );
    assert!(numbers(column_drawn(&app, "ottosql_sorting", 3)).is_sorted());

    // Off: back to the key's order.
    click_header(&mut app, "left");
    click_header(&mut app, "left");
    assert_eq!(column_drawn(&app, "ottosql_sorting", 1)[0], "1");
    drop(app);
    run_sql("DROP TABLE ottosql_sorting;");
}

/// Whether the last frame painted `text` as one piece: a header's is its
/// column's name and type together, "created_attimestamptz".
fn drew(app: &WorkspaceApp, text: &str) -> bool {
    painted(app).iter().any(|(t, ..)| t == text)
}

/// PostgreSQL's long type names are shown by the short ones it also takes, in
/// the table's headers, in query results and in the structure view; the DDL
/// keeps them as PostgreSQL writes them, and typing either name back into a
/// type is no change.
#[test]
fn postgres_types_show_their_short_names() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_types;
         CREATE TABLE ottosql_types (
             id integer PRIMARY KEY,
             created_at timestamp with time zone NOT NULL DEFAULT now(),
             seen timestamp(3) without time zone,
             opens time with time zone,
             name character varying(40),
             code character(2),
             tags character varying(20)[]
         );
         INSERT INTO ottosql_types VALUES (1, now(), now(), '09:00+01', 'Ada', 'GB', '{a,b}');",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1600.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "ottosql_types").is_some()
    });

    // The table's headers.
    double_click(&mut app, Role::ListBoxOption, "ottosql_types");
    wait_until(&mut app, "the first page", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, "ottosql_types").is_some()
            && s.cache.rows > 0
            && s.cache.loading == 0
    });
    for header in [
        "idint4",
        "created_attimestamptz",
        "seentimestamp(3)",
        "openstimetz",
        "namevarchar(40)",
        "codechar(2)",
        "tagsvarchar(20)[]",
    ] {
        assert!(drew(&app, header), "{header}");
    }

    // The structure view's types; the DDL as PostgreSQL writes it.
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    wait_until(&mut app, "the DDL", |a| a.query_by_role_and_label(Role::Code, "DDL").is_some());
    for t in ["timestamptz", "timestamp(3)", "timetz", "varchar(40)", "char(2)", "varchar(20)[]"] {
        assert!(drew(&app, t), "{t}");
    }
    let ddl = app.get_by_role_and_label(Role::Code, "DDL").accesskit_node().value().unwrap_or_default();
    assert!(ddl.contains("created_at timestamp with time zone"), "{ddl}");
    // An index's method is a word, in the table's font as its name is.
    let look = ottosql::fonts::look(&app.ctx);
    let btree = painted(&app).into_iter().find(|(t, ..)| t == "btree").expect("the key's method");
    assert_eq!(btree.1.font_id, look.cell);

    // Its type opened and put back, by either name, stages nothing.
    let staged = |app: &WorkspaceApp| app.state().workspace.as_ref().unwrap().staged_edits();
    for typed in ["timestamptz", "timestamp with time zone"] {
        app.get_by_role_and_label(Role::Row, "created_at").focus();
        app.run_ok();
        app.key_press(Key::Enter);
        app.key_press(Key::Tab);
        app.run_ok();
        let editor = app.get_by_label("Type of created_at");
        assert_eq!(editor.accesskit_node().value().as_deref(), Some("timestamptz"));
        app.key_press_modifiers(Modifiers::COMMAND, Key::A);
        app.event(Event::Text(typed.into()));
        app.key_press(Key::Enter);
        app.run_ok();
        assert_eq!(staged(&app), 0, "{typed}");
    }

    // Query results: the driver's names, as the table's.
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    for ch in "select * from ottosql_types".chars() {
        app.event(Event::Text(ch.to_string()));
        app.run_ok();
    }
    app.key_press(Key::Escape);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    wait_for(&mut app, "1 row · ");
    for header in
        ["idint4", "created_attimestamptz", "openstimetz", "namevarchar", "codechar", "tagsvarchar[]"]
    {
        assert!(drew(&app, header), "{header}");
    }

    run_sql("DROP TABLE ottosql_types;");
}

/// On PostgreSQL a column's comment is typed in its own cell, Tab after
/// Tab along the row from the name, and committed; the list has no note about
/// moving columns, which PostgreSQL can't.
#[test]
fn postgres_comments_are_typed_in_their_own_column() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_comments;
         CREATE TABLE ottosql_comments (id integer PRIMARY KEY, note text);
         COMMENT ON COLUMN ottosql_comments.note IS 'for staff';",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1600.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "ottosql_comments").is_some()
    });
    double_click(&mut app, Role::ListBoxOption, "ottosql_comments");
    app.run_ok();
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    // Changes wait for the table's rows to be counted, which can come after the DDL.
    wait_until(&mut app, "the DDL, and changes allowed", |a| {
        a.query_by_role_and_label(Role::Code, "DDL").is_some()
            && a.query_by_role_and_label(Role::Button, "Add a column").is_some()
    });
    assert!(drew(&app, "for staff"));
    assert!(app.query_by_label_contains("keeps columns in the order").is_none());

    app.get_by_role_and_label(Role::Row, "note").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    for _ in 0..3 {
        app.key_press(Key::Tab);
        app.run_ok();
    }
    let editor = app.get_by_label("Comment of note");
    assert_eq!(editor.accesskit_node().value().as_deref(), Some("for staff"));
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("for staff only".into()));
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().staged_edits(), 1);
    assert!(drew(&app, "for staff only"));
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Committed");

    let spec = std::env::var("OTTOSQL_TEST_PG_WRITE").unwrap();
    let comment: Option<String> =
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            use sqlx::Connection as _;
            let mut conn = sqlx::PgConnection::connect(&format!("postgres://{spec}")).await.unwrap();
            let sql = "SELECT col_description('ottosql_comments'::regclass, 2)";
            let found = sqlx::query_scalar(sql).fetch_one(&mut conn).await.unwrap();
            conn.close().await.unwrap();
            found
        });
    assert_eq!(comment.as_deref(), Some("for staff only"));
    run_sql("DROP TABLE ottosql_comments;");
}

/// The first column of the first row `sql` returns, as text, from the server
/// `OTTOSQL_TEST_PG_WRITE` names.
fn query_text(sql: &str) -> String {
    use sqlx::Connection as _;
    let spec = std::env::var("OTTOSQL_TEST_PG_WRITE").unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut conn = sqlx::PgConnection::connect(&format!("postgres://{spec}")).await.unwrap();
        let found: String =
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned())).fetch_one(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        found
    })
}

/// On PostgreSQL an index with a condition shows it with its columns, opens
/// in its builder with the condition there, and a new method rebuilds it,
/// condition and all.
#[test]
fn postgres_index_keeps_its_condition_through_a_new_method() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_live_idx;
         CREATE TABLE ottosql_live_idx (id integer PRIMARY KEY, code text NOT NULL, deleted_at timestamp);
         CREATE INDEX ottosql_live_idx_code ON ottosql_live_idx (code) WHERE deleted_at IS NULL;
         INSERT INTO ottosql_live_idx VALUES (1, 'a', NULL), (2, 'b', now());",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1600.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "ottosql_live_idx").is_some()
    });
    double_click(&mut app, Role::ListBoxOption, "ottosql_live_idx");
    app.run_ok();
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    // Changes wait for the table's rows to be counted, which can come after the DDL.
    wait_until(&mut app, "the DDL, and changes allowed", |a| {
        a.query_by_role_and_label(Role::Code, "DDL").is_some()
            && a.query_by_role_and_label(Role::Button, "Add a column").is_some()
    });
    assert!(drew(&app, "WHERE deleted_at IS NULL"));

    app.get_by_role_and_label(Role::Row, "ottosql_live_idx_code").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    assert_eq!(app.get_by_label("Condition").accesskit_node().value().as_deref(), Some("deleted_at IS NULL"));
    app.get_by_role_and_label(Role::ComboBox, "Method").click();
    app.run_ok();
    app.get_by_label("hash").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Stage change").click();
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().staged_edits(), 1);
    wait_until(&mut app, "the rows' check", |a| {
        painted(a).iter().any(|(t, ..)| t.starts_with("✓ covers 1 of 2 rows"))
    });
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(&mut app, "Committed");
    let def = query_text("SELECT indexdef FROM pg_indexes WHERE indexname = 'ottosql_live_idx_code'");
    assert_eq!(
        def,
        "CREATE INDEX ottosql_live_idx_code ON public.ottosql_live_idx USING hash (code) WHERE (deleted_at IS NULL)"
    );
    run_sql("DROP TABLE ottosql_live_idx;");
}

/// A PostgreSQL table's headers and structure, at 2x.
#[test]
fn render_postgres_types() {
    let Some(out) = render_dir() else { return };
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_render_types;
         CREATE TABLE ottosql_render_types (
             id integer PRIMARY KEY,
             created_at timestamp with time zone NOT NULL DEFAULT now(),
             opens time with time zone,
             name character varying(40),
             code character(2),
             score double precision
         );
         INSERT INTO ottosql_render_types VALUES (1, '2026-10-29 09:14:03+00', '09:00+01', 'Ada', 'GB', 4.5),
             (2, '2026-10-29 11:02:47+00', '17:30+00', 'Grace', 'US', 3.25);
         CREATE INDEX ottosql_render_types_name_idx ON ottosql_render_types (name) WHERE score > 0;",
    );
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let mut app =
            workspace_with(config.clone(), Some(password.clone()), theme, 2.0, egui::vec2(1100.0, 560.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "ottosql_render_types").is_some()
        });
        double_click(&mut app, Role::ListBoxOption, "ottosql_render_types");
        wait_until(&mut app, "the first page", |a| {
            let s = a.state().stats();
            a.query_by_role_and_label(Role::Grid, "ottosql_render_types").is_some() && s.cache.loading == 0
        });
        app.render().unwrap().save(out.join(format!("pg-types-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::RadioButton, "Structure").click();
        wait_until(&mut app, "the DDL", |a| a.query_by_role_and_label(Role::Code, "DDL").is_some());
        app.render().unwrap().save(out.join(format!("pg-types-structure-{name}.png"))).unwrap();
        // An index in its builder: its method, and its condition, open.
        app.get_by_role_and_label(Role::Row, "ottosql_render_types_name_idx").focus();
        app.run_ok();
        app.key_press(Key::Enter);
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Stage change").scroll_to_me();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("pg-index-builder-{name}.png"))).unwrap();
    }
    run_sql("DROP TABLE ottosql_render_types;");
}

/// PostgreSQL keeps an estimate of a table's rows once it's analysed, the one
/// kind of table that could show it, and the list leaves it out.
#[test]
fn the_tables_list_leaves_out_the_server_s_estimates() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP MATERIALIZED VIEW IF EXISTS ottosql_list_summary;
         DROP TABLE IF EXISTS ottosql_list_counts;
         CREATE TABLE ottosql_list_counts (id integer PRIMARY KEY);
         INSERT INTO ottosql_list_counts SELECT generate_series(1, 1234);
         CREATE MATERIALIZED VIEW ottosql_list_summary AS SELECT id FROM ottosql_list_counts;
         ANALYZE ottosql_list_counts;
         ANALYZE ottosql_list_summary;",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "ottosql_list_summary").is_some()
    });
    let on_row = |a: &WorkspaceApp, name: &str| {
        let row = a.get_by_role_and_label(Role::ListBoxOption, name).rect();
        let mut drawn: Vec<_> = painted(a).into_iter().filter(|(_, _, r)| row.contains(r.center())).collect();
        drawn.sort_by(|a, b| a.2.left().total_cmp(&b.2.left()));
        (row, drawn)
    };
    let (_, table) = on_row(&app, "ottosql_list_counts");
    assert_eq!(table.iter().map(|(t, ..)| t.as_str()).collect::<Vec<_>>(), ["ottosql_list_counts"]);

    // With nothing after it, a materialized view's note takes the row's end.
    let (row, view) = on_row(&app, "ottosql_list_summary");
    assert_eq!(
        view.iter().map(|(t, ..)| t.as_str()).collect::<Vec<_>>(),
        ["ottosql_list_summary", "materialized"]
    );
    let note = view[1].2;
    assert!((row.right() - 12.0 - note.right()).abs() < 1.0, "{note:?} in {row:?}");

    run_sql("DROP MATERIALIZED VIEW ottosql_list_summary; DROP TABLE ottosql_list_counts;");
}

#[test]
fn render_the_tables_list_without_estimates() {
    let Some(out) = render_dir() else { return };
    let Some((config, password)) = writable_postgres() else { return };
    const LONG: &str = "ottosql_render_a_table_with_a_name_long_enough_for_the_list_to_cut";
    run_sql(&format!(
        "DROP MATERIALIZED VIEW IF EXISTS ottosql_render_summary;
         DROP TABLE IF EXISTS ottosql_render_counts;
         DROP TABLE IF EXISTS \"{LONG}\";
         CREATE TABLE ottosql_render_counts (id integer PRIMARY KEY);
         CREATE TABLE \"{LONG}\" (id integer PRIMARY KEY);
         INSERT INTO ottosql_render_counts SELECT generate_series(1, 1234);
         CREATE MATERIALIZED VIEW ottosql_render_summary AS SELECT id FROM ottosql_render_counts;
         ANALYZE ottosql_render_counts;
         ANALYZE ottosql_render_summary;"
    ));
    for theme in [Theme::Light, Theme::Dark] {
        let mut app =
            workspace_with(config.clone(), Some(password.clone()), theme, 2.0, egui::vec2(1000.0, 620.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "ottosql_render_summary").is_some()
        });
        let name = if theme == Theme::Light { "light" } else { "dark" };
        app.render().unwrap().save(out.join(format!("tables-list-{name}.png"))).unwrap();
    }
    run_sql(&format!(
        "DROP MATERIALIZED VIEW ottosql_render_summary;
         DROP TABLE ottosql_render_counts;
         DROP TABLE \"{LONG}\";"
    ));
}

/// Holds a table locked, so a query on it waits until something ends it.
struct PgLock {
    runtime: tokio::runtime::Runtime,
    connection: sqlx::PgConnection,
}

impl PgLock {
    fn new(table: &str) -> Self {
        use sqlx::Connection as _;
        let spec = std::env::var("OTTOSQL_TEST_PG_WRITE").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut connection =
            runtime.block_on(sqlx::PgConnection::connect(&format!("postgres://{spec}"))).unwrap();
        let sql = format!("BEGIN; LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE;");
        runtime.block_on(sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&mut connection)).unwrap();
        Self { runtime, connection }
    }

    /// How many queries are waiting for the table, which is all they can do
    /// while it's locked. pg_stat_activity can't say: a query waiting here is
    /// still being parsed, and shows as idle with the text of the one before.
    fn waiting(&mut self, table: &str) -> i64 {
        let sql =
            format!("SELECT count(*) FROM pg_locks WHERE NOT granted AND relation = '{table}'::regclass");
        self.runtime
            .block_on(sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_one(&mut self.connection))
            .unwrap()
    }

    fn release(mut self) {
        self.runtime.block_on(sqlx::raw_sql("ROLLBACK").execute(&mut self.connection)).unwrap();
    }
}

/// A sort replaced by a newer one, one stopped, and one whose tab closed: the
/// server stops running each, rather than the app just ignoring its answer.
#[test]
fn postgres_a_query_nobody_waits_for_ends_on_the_server() {
    let Some((config, password)) = writable_postgres() else { return };
    const TABLE: &str = "ottosql_nobody_waits";
    run_sql(&format!(
        "DROP TABLE IF EXISTS {TABLE};
         CREATE TABLE {TABLE} (id integer PRIMARY KEY, name text);
         INSERT INTO {TABLE} SELECT n, 'name ' || n FROM generate_series(1, 20) AS n;"
    ));
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, TABLE).is_some()
    });
    double_click(&mut app, Role::ListBoxOption, TABLE);
    wait_until(&mut app, "the grid", |a| a.query_by_role_and_label(Role::Grid, TABLE).is_some());
    settle(&mut app);

    let mut lock = PgLock::new(TABLE);
    let until = |app: &mut WorkspaceApp, lock: &mut PgLock, want: i64, what: &str| {
        for _ in 0..300 {
            app.step();
            if lock.waiting(TABLE) == want {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{what}: {} waiting, not {want}", lock.waiting(TABLE));
    };
    let sort = |app: &mut WorkspaceApp, column: &str| {
        app.get_by_role_and_label(Role::ColumnHeader, column).click();
        app.step();
    };

    sort(&mut app, "id");
    until(&mut app, &mut lock, 1, "the first sort");

    // A newer sort takes its place: one running, not two.
    sort(&mut app, "name");
    wait_until(&mut app, "the Stop button", |a| a.query_by_role_and_label(Role::Button, "Stop").is_some());
    until(&mut app, &mut lock, 1, "a newer sort");

    // Stop ends it.
    app.get_by_role_and_label(Role::Button, "Stop").click();
    until(&mut app, &mut lock, 0, "Stop");

    // So does closing the tab.
    sort(&mut app, "name");
    until(&mut app, &mut lock, 1, "a third sort");
    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    until(&mut app, &mut lock, 0, "closing the tab");

    lock.release();
    run_sql(&format!("DROP TABLE {TABLE};"));
}

/// A filter whose count takes too long: the rows show at once, the count's given
/// up on with its rows' count so far, and the server stops running it.
#[test]
fn postgres_a_slow_count_is_given_up_and_stopped() {
    let Some((config, password)) = writable_postgres() else { return };
    const TABLE: &str = "ottosql_slow_count";
    run_sql(&format!(
        "DROP TABLE IF EXISTS {TABLE};
         CREATE TABLE {TABLE} (id integer PRIMARY KEY);
         INSERT INTO {TABLE} SELECT generate_series(1, 2000);
         CREATE OR REPLACE FUNCTION ottosql_slow_row() RETURNS boolean LANGUAGE plpgsql AS
         $$ BEGIN PERFORM pg_sleep(0.01); RETURN true; END $$;"
    ));
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, TABLE).is_some()
    });
    double_click(&mut app, Role::ListBoxOption, TABLE);
    wait_until(&mut app, "the grid", |a| a.query_by_role_and_label(Role::Grid, TABLE).is_some());
    settle(&mut app);
    // 100 rows a page takes a second; counting all 2,000 takes twenty.
    app.get_by_label("Rows per page").click();
    app.run_ok();
    app.query_all_by_label("100 rows").last().unwrap().click();
    app.run_ok();
    settle(&mut app);

    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    app.get_by_role_and_label(Role::TextInput, "WHERE").focus();
    app.run_ok();
    // A function of its own: the bar refuses pg_sleep by name (AI-11).
    app.event(Event::Text("ottosql_slow_row()".into()));
    app.run_ok();
    app.key_press(Key::Enter);
    let drew = |a: &WorkspaceApp, text: &str| painted(a).iter().any(|(t, ..)| t.contains(text));
    wait_until(&mut app, "the rows, ahead of the count", |a| {
        !a.state().stats().waiting && a.state().stats().cache.rows > 0
    });
    // Past the end of the page, and still not known.
    wait_until(&mut app, "the count so far", |a| {
        painted(a).iter().any(|(t, ..)| t.contains("+ of 2,000 rows match"))
    });
    assert!(
        drew(&app, "101+ of 2,000 rows match"),
        "{:?}",
        painted(&app).iter().map(|(t, ..)| t.clone()).filter(|t| t.contains("match")).collect::<Vec<_>>()
    );

    // Three seconds in it's stopped, not left to run its twenty.
    let started = std::time::Instant::now();
    loop {
        let running: i64 = pg_scalar(&format!(
            "SELECT count(*) FROM pg_stat_activity
             WHERE state = 'active' AND pid <> pg_backend_pid() AND wait_event IS DISTINCT FROM 'ClientRead'
             AND query LIKE '%count(*) FROM%{TABLE}%'"
        ));
        if running == 0 && started.elapsed() > std::time::Duration::from_secs(1) {
            break;
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "the count is still running");
        app.step();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    run_sql(&format!("DROP TABLE {TABLE}; DROP FUNCTION ottosql_slow_row;"));
}

/// One number from the server `OTTOSQL_TEST_PG_WRITE` names.
fn pg_scalar(sql: &str) -> i64 {
    use sqlx::Connection as _;
    let spec = std::env::var("OTTOSQL_TEST_PG_WRITE").unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut conn = sqlx::PgConnection::connect(&format!("postgres://{spec}")).await.unwrap();
        let n = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned())).fetch_one(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        n
    })
}

/// Opens a table on its structure, with changes allowed.
fn open_structure(app: &mut WorkspaceApp, table: &str) {
    wait_until(app, "the tables list", |a| a.query_by_role_and_label(Role::ListBoxOption, table).is_some());
    double_click(app, Role::ListBoxOption, table);
    app.run_ok();
    app.get_by_role_and_label(Role::RadioButton, "Structure").click();
    wait_until(app, "the DDL, and changes allowed", |a| {
        a.query_by_role_and_label(Role::Code, "DDL").is_some()
            && a.query_by_role_and_label(Role::Button, "Add a column").is_some()
    });
}

/// Picks an option in the open drop-down list.
fn choose(app: &mut WorkspaceApp, option: &str) {
    // A long list scrolls: this one may be out of sight, as it would be for anyone.
    for click in [false, true] {
        let node = app
            .query_all_by_label(option)
            .find(|n| n.accesskit_node().role() == Role::Button)
            .unwrap_or_else(|| panic!("no option {option}"));
        if click {
            node.click();
        } else {
            node.scroll_to_me();
        }
        app.run_ok();
    }
}

fn choose_in(app: &mut WorkspaceApp, dropdown: &str, option: &str) {
    app.get_by_role_and_label(Role::ComboBox, dropdown).click();
    app.run_ok();
    choose(app, option);
}

fn add_key(app: &mut WorkspaceApp) {
    app.get_by_role_and_label(Role::Button, "Add a foreign key").click();
    app.run_ok();
}

/// Picks the table a key points at, and waits for its columns to be read.
fn point_at(app: &mut WorkspaceApp, table: &str) {
    choose_in(app, "Table it points at", table);
    wait_until(app, "the table's columns", |a| !painted(a).iter().any(|(t, ..)| t == "reading…"));
    app.run_ok();
}

fn button_enabled(app: &WorkspaceApp, label: &str) -> bool {
    !app.get_by_role_and_label(Role::Button, label).accesskit_node().is_disabled()
}

/// Stages what the key editor holds and commits it, ready for the next.
fn commit_key(app: &mut WorkspaceApp, button: &str) {
    stage(app, button);
    commit(app);
}

/// Clicks a builder's button that stages what it holds, once it can.
fn stage(app: &mut WorkspaceApp, button: &str) {
    wait_until(app, "the change to be ready", |a| button_enabled(a, button));
    app.get_by_role_and_label(Role::Button, button).click();
    app.run_ok();
}

/// Commits what's staged, once the rows are checked, ready for the next.
fn commit(app: &mut WorkspaceApp) {
    wait_until(app, "the rows' checks", |a| a.query_by_label_contains("checking the rows").is_none());
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(app, "Committed");
    wait_until(app, "changes allowed again", |a| {
        a.query_by_role_and_label(Role::Button, "Add a column").is_some()
    });
}

fn staged(app: &WorkspaceApp) -> usize {
    app.state().workspace.as_ref().unwrap().staged_edits()
}

/// A foreign key's whole life on PostgreSQL through its editor: changed under
/// its own row, renamed, added with what picking the table fills in, across
/// schemas and over two columns; types compared as PostgreSQL would; and rows
/// that break a new key found before it's committed. What's committed is read
/// back from the server.
#[test]
fn postgres_foreign_keys_through_their_editor() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_fk_link, ottosql_fk_pair, ottosql_fk_topic, ottosql_fk_course, ottosql_fk_none CASCADE;
         DROP SCHEMA IF EXISTS ottosql_fk_other CASCADE;
         CREATE TABLE ottosql_fk_course (id bigint PRIMARY KEY, slug text UNIQUE);
         CREATE TABLE ottosql_fk_topic (id integer PRIMARY KEY, code varchar(20) UNIQUE);
         CREATE TABLE ottosql_fk_pair (course_id bigint, topic_id integer, PRIMARY KEY (course_id, topic_id));
         CREATE TABLE ottosql_fk_none (note text);
         CREATE SCHEMA ottosql_fk_other;
         CREATE TABLE ottosql_fk_other.ottosql_fk_far (id uuid PRIMARY KEY);
         CREATE TABLE ottosql_fk_link (
             id bigserial PRIMARY KEY,
             ottosql_fk_course_id bigint,
             ottosql_fk_far_id uuid,
             course_id bigint,
             topic_id integer,
             small_topic smallint,
             note text,
             CONSTRAINT ottosql_fk_link_topic_fkey FOREIGN KEY (topic_id) REFERENCES ottosql_fk_topic (id) ON DELETE CASCADE
         );
         INSERT INTO ottosql_fk_course VALUES (1, 'one');
         INSERT INTO ottosql_fk_link (ottosql_fk_course_id, course_id) VALUES (1, 1);",
    );
    let def = |name: &str| {
        query_text(&format!(
            "SELECT pg_get_constraintdef(oid) FROM pg_constraint
             WHERE conname = '{name}' AND conrelid = 'ottosql_fk_link'::regclass"
        ))
    };
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    open_structure(&mut app, "ottosql_fk_link");

    // Changing the key that's there: under its row, filled in, renamed, a new rule.
    app.get_by_role_and_label(Role::Row, "ottosql_fk_link_topic_fkey").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    let (row, name) = (
        app.get_by_role_and_label(Role::Row, "ottosql_fk_link_topic_fkey").rect(),
        app.get_by_label("Key name").rect(),
    );
    assert!(row.bottom() <= name.top(), "{row:?} {name:?}");
    assert_eq!(
        app.get_by_label("Key name").accesskit_node().value().as_deref(),
        Some("ottosql_fk_link_topic_fkey")
    );
    assert!(drew(&app, "Deleting an ottosql_fk_topic row also deletes the rows here that point at it."));
    // The server's own names for its types, shortened as the grid's headers are.
    wait_until(&mut app, "the target's type", |a| {
        painted(a).iter().filter(|(t, ..)| t == "int4").count() >= 1
    });
    choose_in(&mut app, "On delete", "SET NULL");
    assert!(drew(&app, "Deleting an ottosql_fk_topic row sets topic_id to NULL here."));
    app.get_by_label("Key name").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text("ottosql_fk_link_topic_renamed".to_owned()));
    app.run_ok();
    commit_key(&mut app, "Stage change");
    assert_eq!(
        def("ottosql_fk_link_topic_renamed"),
        "FOREIGN KEY (topic_id) REFERENCES ottosql_fk_topic(id) ON DELETE SET NULL"
    );

    // Adding: picking the table finds the column named after it, and its key.
    add_key(&mut app);
    assert!(!button_enabled(&app, "Add key"));
    point_at(&mut app, "ottosql_fk_course");
    assert!(button_enabled(&app, "Add key"));
    assert!(app.query_by_label("What ottosql_fk_course_id points at").is_some());
    choose_in(&mut app, "On delete", "CASCADE");
    assert!(drew(&app, "Deleting an ottosql_fk_course row also deletes the rows here that point at it."));
    commit_key(&mut app, "Add key");
    assert_eq!(
        def("ottosql_fk_link_ottosql_fk_course_id_fkey"),
        "FOREIGN KEY (ottosql_fk_course_id) REFERENCES ottosql_fk_course(id) ON DELETE CASCADE"
    );

    // In another schema: named with it, and still matched by the table's own name.
    add_key(&mut app);
    point_at(&mut app, "ottosql_fk_other.ottosql_fk_far");
    assert!(app.query_by_label("What ottosql_fk_far_id points at").is_some());
    assert!(drew(
        &app,
        "An ottosql_fk_other.ottosql_fk_far row can't be deleted while rows here point at it."
    ));
    commit_key(&mut app, "Add key");
    assert_eq!(
        def("ottosql_fk_link_ottosql_fk_far_id_fkey"),
        "FOREIGN KEY (ottosql_fk_far_id) REFERENCES ottosql_fk_other.ottosql_fk_far(id)"
    );

    // Over two columns, in the order picked. The row inserted above has no pair,
    // but its topic is NULL, so nothing breaks the key.
    add_key(&mut app);
    point_at(&mut app, "ottosql_fk_pair");
    choose_in(&mut app, "Column 1", "course_id");
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    assert!(!button_enabled(&app, "Add key"));
    choose_in(&mut app, "Column 2", "topic_id");
    commit_key(&mut app, "Add key");
    assert_eq!(
        def("ottosql_fk_link_course_id_topic_id_fkey"),
        "FOREIGN KEY (course_id, topic_id) REFERENCES ottosql_fk_pair(course_id, topic_id)"
    );

    // Text can't point at a number, and says so.
    add_key(&mut app);
    point_at(&mut app, "ottosql_fk_topic");
    choose_in(&mut app, "Column 1", "note");
    wait_until(&mut app, "the types compared", |a| {
        painted(a).iter().any(|(t, ..)| t.contains("a foreign key's columns need matching types"))
    });
    assert!(!button_enabled(&app, "Add key"));
    // A smaller whole number can.
    choose_in(&mut app, "Column 1", "small_topic");
    assert!(!painted(&app).iter().any(|(t, ..)| t.contains("need matching types")));
    assert!(button_enabled(&app, "Add key"));
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();

    // A table with nothing to point at.
    add_key(&mut app);
    point_at(&mut app, "ottosql_fk_none");
    assert!(drew(&app, "ottosql_fk_none has no primary key or unique columns to point at."));
    assert!(!button_enabled(&app, "Add key"));
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();

    // Rows that would break it are found before the commit, and it's put right by undoing it.
    run_sql("INSERT INTO ottosql_fk_link (course_id) VALUES (999);");
    add_key(&mut app);
    point_at(&mut app, "ottosql_fk_course");
    choose_in(&mut app, "Column 1", "course_id");
    wait_until(&mut app, "the key to be ready", |a| button_enabled(a, "Add key"));
    app.get_by_role_and_label(Role::Button, "Add key").click();
    app.run_ok();
    wait_until(&mut app, "the rows' check", |a| a.query_by_label_contains("checking the rows").is_none());
    let undo = app.get_by_role_and_label(Role::Button, "Undo key ottosql_fk_link_course_id_fkey");
    assert_eq!(undo.accesskit_node().description().as_deref(), Some("✕ 1 points at nothing"));
    undo.click();
    app.run_ok();
    assert_eq!(app.state().workspace.as_ref().unwrap().staged_edits(), 0);

    run_sql(
        "DROP TABLE ottosql_fk_link, ottosql_fk_pair, ottosql_fk_topic, ottosql_fk_course, ottosql_fk_none;
         DROP SCHEMA ottosql_fk_other CASCADE;",
    );
}

/// The MySQL (or MariaDB) test server `var` names, when writing to it is allowed.
fn writable_mysql(var: &str) -> Option<(ottosql::model::ConnectionConfig, String)> {
    if std::env::var("OTTOSQL_TEST_WRITE").as_deref() != Ok("1") {
        return None;
    }
    config_from_env(var, if var == "OTTOSQL_TEST_MARIADB" { Driver::Mariadb } else { Driver::Mysql })
}

fn mysql_run(var: &str, sql: &str) {
    use sqlx::Connection as _;
    let spec = std::env::var(var).unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut conn = sqlx::MySqlConnection::connect(&format!("mysql://{spec}")).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    });
}

fn mysql_text(var: &str, sql: &str) -> String {
    use sqlx::Connection as _;
    let spec = std::env::var(var).unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut conn = sqlx::MySqlConnection::connect(&format!("mysql://{spec}")).await.unwrap();
        let found: String =
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned())).fetch_one(&mut conn).await.unwrap();
        conn.close().await.unwrap();
        found
    })
}

/// The same on MySQL, which wants the very same type on both sides.
#[test]
fn mysql_foreign_keys_through_their_editor() {
    foreign_keys_through_their_editor_on("OTTOSQL_TEST_MYSQL");
}

#[test]
fn mariadb_foreign_keys_through_their_editor() {
    foreign_keys_through_their_editor_on("OTTOSQL_TEST_MARIADB");
}

fn foreign_keys_through_their_editor_on(var: &str) {
    let Some((config, password)) = writable_mysql(var) else { return };
    mysql_run(
        var,
        "DROP TABLE IF EXISTS ottosql_fkm_link, ottosql_fkm_course;
         CREATE TABLE ottosql_fkm_course (id bigint PRIMARY KEY, slug varchar(50) UNIQUE);
         CREATE TABLE ottosql_fkm_link (
             id bigint PRIMARY KEY AUTO_INCREMENT,
             ottosql_fkm_course_id bigint,
             small_course int,
             note text
         );",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    open_structure(&mut app, "ottosql_fkm_link");

    add_key(&mut app);
    point_at(&mut app, "ottosql_fkm_course");
    assert!(app.query_by_label("What ottosql_fkm_course_id points at").is_some());
    // A smaller whole number will do on PostgreSQL, not here.
    choose_in(&mut app, "Column 1", "small_course");
    // Named as itself on MariaDB.
    let db = if var == "OTTOSQL_TEST_MARIADB" { "MariaDB" } else { "MySQL" };
    let wants = format!("{db} wants a foreign key's columns to have the same type");
    wait_until(&mut app, "the types compared", |a| painted(a).iter().any(|(t, ..)| t.contains(&wants)));
    assert!(!button_enabled(&app, "Add key"));
    choose_in(&mut app, "Column 1", "ottosql_fkm_course_id");
    choose_in(&mut app, "On delete", "CASCADE");
    commit_key(&mut app, "Add key");
    let name = "ottosql_fkm_link_ottosql_fkm_course_id_fkey";
    let rule = |name: &str| {
        mysql_text(
            var,
            &format!(
                "SELECT CONCAT(DELETE_RULE, ' ', UPDATE_RULE) FROM information_schema.REFERENTIAL_CONSTRAINTS
             WHERE CONSTRAINT_SCHEMA = DATABASE() AND CONSTRAINT_NAME = '{name}'"
            ),
        )
    };
    assert_eq!(rule(name), "CASCADE NO ACTION");

    // Changing it, under its row. MySQL made an index by the same name: the key's row comes after.
    let key_row =
        |app: &WorkspaceApp| app.query_all_by_role_and_label(Role::Row, name).last().unwrap().rect();
    assert_eq!(app.query_all_by_role_and_label(Role::Row, name).count(), 2);
    app.query_all_by_role_and_label(Role::Row, name).last().unwrap().focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    let (row, field) = (key_row(&app), app.get_by_label("Key name").rect());
    assert!(row.bottom() <= field.top(), "{row:?} {field:?}");
    choose_in(&mut app, "On delete", "SET NULL");
    assert!(drew(&app, "Deleting an ottosql_fkm_course row sets ottosql_fkm_course_id to NULL here."));
    commit_key(&mut app, "Stage change");
    assert_eq!(rule(name), "SET NULL NO ACTION");

    mysql_run(var, "DROP TABLE ottosql_fkm_link, ottosql_fkm_course;");
}

/// An index on PostgreSQL through its editor: columns in order, one descending,
/// unique; then one changed, with the condition's link beside its method. What's
/// committed is read back from the server.
#[test]
fn postgres_indexes_through_their_editor() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_ix_t;
         CREATE TABLE ottosql_ix_t (id bigserial PRIMARY KEY, a integer, b text, c timestamptz);
         CREATE INDEX ottosql_ix_t_c_idx ON ottosql_ix_t (c);",
    );
    let def = |name: &str| query_text(&format!("SELECT indexdef FROM pg_indexes WHERE indexname = '{name}'"));
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    open_structure(&mut app, "ottosql_ix_t");

    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    assert!(!button_enabled(&app, "Add index"));
    let method = app.get_by_role_and_label(Role::ComboBox, "Method").rect();
    let link = app.get_by_role_and_label(Role::Button, "Add a condition").rect();
    assert!(method.right() <= link.left(), "{method:?} {link:?}");
    assert!((method.center().y - link.center().y).abs() < 2.0, "{method:?} {link:?}");
    choose_in(&mut app, "Column 1", "a");
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    choose_in(&mut app, "Column 2", "b");
    assert!(drew(&app, "int4") && drew(&app, "text"), "each column's type");
    app.get_by_role_and_label(Role::CheckBox, "b sorts descending").click();
    app.run_ok();
    app.get_by_role_and_label(Role::CheckBox, "Unique").click();
    app.run_ok();
    commit_key(&mut app, "Add index");
    assert_eq!(
        def("ottosql_ix_t_a_b_key"),
        "CREATE UNIQUE INDEX ottosql_ix_t_a_b_key ON public.ottosql_ix_t USING btree (a, b DESC)"
    );
    assert!(drew(&app, "unique index"));

    // Changed: under its row, a new method, a condition.
    app.get_by_role_and_label(Role::Row, "ottosql_ix_t_c_idx").focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    let (row, name) = (
        app.get_by_role_and_label(Role::Row, "ottosql_ix_t_c_idx").rect(),
        app.get_by_label("Index name").rect(),
    );
    assert!(row.bottom() <= name.top(), "{row:?} {name:?}");
    choose_in(&mut app, "Method", "brin");
    app.get_by_role_and_label(Role::Button, "Add a condition").click();
    app.run_ok();
    app.event(Event::Text("c IS NOT NULL".to_owned()));
    app.run_ok();
    commit_key(&mut app, "Stage change");
    assert_eq!(
        def("ottosql_ix_t_c_idx"),
        "CREATE INDEX ottosql_ix_t_c_idx ON public.ottosql_ix_t USING brin (c) WHERE (c IS NOT NULL)"
    );
    // The usual method steps back; another stands out.
    let cells = painted(&app);
    let color =
        |text: &str| cells.iter().find(|(t, ..)| t == text).unwrap_or_else(|| panic!("{text}")).1.color;
    assert_ne!(color("btree"), color("brin"));
    assert!(drew(&app, "WHERE c IS NOT NULL"));

    run_sql("DROP TABLE ottosql_ix_t;");
}

/// On MySQL, which has no indexes on some rows: no condition is offered.
#[test]
fn mysql_indexes_through_their_editor() {
    indexes_through_their_editor_on("OTTOSQL_TEST_MYSQL");
}

#[test]
fn mariadb_indexes_through_their_editor() {
    indexes_through_their_editor_on("OTTOSQL_TEST_MARIADB");
}

fn indexes_through_their_editor_on(var: &str) {
    let Some((config, password)) = writable_mysql(var) else { return };
    mysql_run(
        var,
        "DROP TABLE IF EXISTS ottosql_ixm;
         CREATE TABLE ottosql_ixm (id bigint PRIMARY KEY AUTO_INCREMENT, a int, b varchar(50));",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    open_structure(&mut app, "ottosql_ixm");
    app.get_by_role_and_label(Role::Button, "Add an index").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Button, "Add a condition").is_none());
    assert!(app.query_by_role_and_label(Role::ComboBox, "Method").is_some());
    choose_in(&mut app, "Column 1", "a");
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    choose_in(&mut app, "Column 2", "b");
    app.get_by_role_and_label(Role::CheckBox, "b sorts descending").click();
    app.run_ok();
    commit_key(&mut app, "Add index");
    let columns = mysql_text(
        var,
        "SELECT CAST(GROUP_CONCAT(CONCAT(COLUMN_NAME, ' ', COLLATION) ORDER BY SEQ_IN_INDEX) AS CHAR)
         FROM information_schema.STATISTICS
         WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'ottosql_ixm' AND INDEX_NAME = 'ottosql_ixm_a_b_idx'",
    );
    assert_eq!(columns, "a A,b D");
    mysql_run(var, "DROP TABLE ottosql_ixm;");
}

/// Opens an index or key in its builder: Enter on its row.
fn open_row(app: &mut WorkspaceApp, name: &str) {
    app.get_by_role_and_label(Role::Row, name).focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
}

/// Waits for a box to tick to show, or to go.
fn wait_for_box(app: &mut WorkspaceApp, label: &str, shown: bool) {
    wait_until(app, label, |a| a.query_by_role_and_label(Role::CheckBox, label).is_some() == shown);
}

/// Types over what a field holds.
fn type_in(app: &mut WorkspaceApp, field: &str, text: &str) {
    app.get_by_label(field).focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(Event::Text(text.into()));
    app.run_ok();
}

/// A unique key through the index editor (design/unique-key-builder.html),
/// read back from the server at each commit. `constraint` reads one: its
/// definition, or "" once it's gone.
fn unique_keys_through_the_index_editor(
    app: &mut WorkspaceApp,
    prefix: &str,
    constraint: &dyn Fn(&str) -> String,
    pair_fk: &str,
) {
    let branch = format!("{prefix}_branch");
    let (exam, note) = (format!("{prefix}_exam"), format!("{prefix}_note"));
    let pair_fk_name = format!("{prefix}_result_pair_fk");
    let drop_pair_fk = format!("Drop {prefix}_result's key {pair_fk_name} too");
    let drop_note_fk = format!("Drop {prefix}_result's key {prefix}_result_note_fk too");
    let ticked = |app: &WorkspaceApp, label: &str| {
        app.get_by_role_and_label(Role::CheckBox, label).accesskit_node().toggled() == Some(Toggled::True)
    };
    open_structure(app, &branch);
    open_row(app, &format!("{prefix}_pair"));
    assert!(drew(app, "Change unique key"));
    // Only a name and columns: a constraint has no options and no order.
    assert!(app.query_by_role_and_label(Role::CheckBox, "Unique").is_none());
    assert!(app.query_by_role_and_label(Role::ComboBox, "Method").is_none());
    assert!(app.query_by_role_and_label(Role::CheckBox, "branch_id sorts descending").is_none());

    // Renamed: the key pointing at it stays, and nothing asks about it.
    type_in(app, "Key name", &exam);
    assert!(app.query_by_label_contains("key too").is_none());
    commit_key(app, "Stage change");
    assert_eq!(constraint(&exam), "UNIQUE (exam_code, branch_id)");
    assert_eq!(constraint(&pair_fk_name), pair_fk);

    // On branch_id alone its two rows repeat: the check says so, Commit won't
    // go, and nothing on the server changes, the other table's key included.
    open_row(app, &exam);
    app.get_by_role_and_label(Role::Button, "Remove exam_code").click();
    app.run_ok();
    wait_for_box(app, &drop_pair_fk, true);
    assert!(!button_enabled(app, "Stage change"), "not until it's ticked");
    app.get_by_role_and_label(Role::CheckBox, &drop_pair_fk).click();
    app.run_ok();
    stage(app, "Stage change");
    wait_until(app, "the repeats found", |a| {
        painted(a).iter().any(|(t, ..)| t.starts_with("✕ 2 rows repeat"))
    });
    // Preview SQL lists the other table's key going first.
    if app.query_by_label("Hide SQL").is_none() {
        app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
        app.run_ok();
    }
    let dropped_first = app.query_all_by_label_contains(&pair_fk_name).any(|n| {
        let node = n.accesskit_node();
        let text = node.label().or(node.value()).unwrap_or_default();
        text.contains("DROP") && text.contains(&format!("{prefix}_result"))
    });
    assert!(dropped_first, "Preview SQL drops {pair_fk_name}");
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    app.run_ok();
    wait_for(app, "A schema change can't commit as it is");
    assert_eq!(constraint(&exam), "UNIQUE (exam_code, branch_id)");
    assert_eq!(constraint(&pair_fk_name), pair_fk);
    // ⌘Z takes back the change and the other key's drop with it.
    app.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    app.run_ok();
    assert_eq!(staged(app), 0, "⌘Z takes it back");
    if app.query_by_label("Hide SQL").is_some() {
        app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
        app.run_ok();
    }

    // A column taken out and put back: the question goes with it.
    open_row(app, &exam);
    app.get_by_role_and_label(Role::Button, "Remove branch_id").click();
    app.run_ok();
    wait_for_box(app, &drop_pair_fk, true);
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    choose_in(app, "Column 2", "branch_id");
    wait_for_box(app, &drop_pair_fk, false);
    assert!(button_enabled(app, "Stage change"));
    // Out again, ticked and staged: opened again, it's still ticked.
    app.get_by_role_and_label(Role::Button, "Remove branch_id").click();
    app.run_ok();
    wait_for_box(app, &drop_pair_fk, true);
    assert!(!ticked(app, &drop_pair_fk), "not ticked at first");
    app.get_by_role_and_label(Role::CheckBox, &drop_pair_fk).click();
    app.run_ok();
    stage(app, "Stage change");
    open_row(app, &exam);
    assert!(ticked(app, &drop_pair_fk), "still ticked");
    app.get_by_role_and_label(Role::Button, "Cancel").click();
    app.run_ok();
    commit(app);
    assert_eq!(constraint(&exam), "UNIQUE (exam_code)");
    assert_eq!(constraint(&pair_fk_name), "");

    // Nothing points at it now: × drops it at once, and ↺ keeps it.
    app.get_by_role_and_label(Role::Button, &format!("Drop {exam}")).click();
    app.run_ok();
    assert!(!drew(app, &format!("Drop {exam}?")), "it doesn't ask");
    assert_eq!(staged(app), 1);
    app.get_by_role_and_label(Role::Button, &format!("Keep {exam}")).click();
    app.run_ok();
    assert_eq!(staged(app), 0);

    // A key with a change staged, × on it asks, and the drop takes the change's place.
    open_row(app, &note);
    app.get_by_role_and_label(Role::Button, "Another column").click();
    app.run_ok();
    choose_in(app, "Column 2", "exam_code");
    wait_for_box(app, &drop_note_fk, true);
    app.get_by_role_and_label(Role::CheckBox, &drop_note_fk).click();
    app.run_ok();
    stage(app, "Stage change");
    assert_eq!(staged(app), 1);
    app.get_by_role_and_label(Role::Button, &format!("Drop {note}")).click();
    app.run_ok();
    assert!(drew(app, &format!("Drop {note}?")));
    assert!(!ticked(app, &drop_note_fk));
    assert!(!button_enabled(app, "Stage drop"));
    app.get_by_role_and_label(Role::CheckBox, &drop_note_fk).click();
    app.run_ok();
    stage(app, "Stage drop");
    assert_eq!(staged(app), 1, "the drop in the change's place");
    commit(app);
    assert_eq!(constraint(&note), "");
    assert_eq!(constraint(&format!("{prefix}_result_note_fk")), "");
}

#[test]
fn postgres_unique_keys_through_the_index_editor() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_uk_result, ottosql_uk_branch;
         CREATE TABLE ottosql_uk_branch (id bigserial PRIMARY KEY, exam_code text, branch_id text, note text,
             CONSTRAINT ottosql_uk_pair UNIQUE (exam_code, branch_id),
             CONSTRAINT ottosql_uk_note UNIQUE (note));
         INSERT INTO ottosql_uk_branch (exam_code, branch_id, note) VALUES ('MATH-1', 'A', 'x'), ('PHYS-2', 'A', 'y');
         CREATE TABLE ottosql_uk_result (id bigserial PRIMARY KEY, exam_code text, branch_id text, note text,
             CONSTRAINT ottosql_uk_result_pair_fk FOREIGN KEY (exam_code, branch_id)
                 REFERENCES ottosql_uk_branch (exam_code, branch_id),
             CONSTRAINT ottosql_uk_result_note_fk FOREIGN KEY (note) REFERENCES ottosql_uk_branch (note));",
    );
    let constraint = |name: &str| {
        query_text(&format!(
            "SELECT coalesce(string_agg(pg_get_constraintdef(oid), '; '), '') FROM pg_constraint WHERE conname = '{name}'"
        ))
    };
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    unique_keys_through_the_index_editor(
        &mut app,
        "ottosql_uk",
        &constraint,
        "FOREIGN KEY (exam_code, branch_id) REFERENCES ottosql_uk_branch(exam_code, branch_id)",
    );
    run_sql("DROP TABLE ottosql_uk_result, ottosql_uk_branch;");
}

/// The unique key's editor with a key pointing at it, and × asking first.
#[test]
fn render_postgres_unique_key_builder() {
    let Some(out) = render_dir() else { return };
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_render_result, ottosql_render_branch;
         CREATE TABLE ottosql_render_branch (id bigserial PRIMARY KEY, exam_code varchar(32), branch_id varchar(32),
             CONSTRAINT ottosql_render_branch_pair UNIQUE (exam_code, branch_id));
         CREATE TABLE ottosql_render_result (id bigserial PRIMARY KEY, exam_code varchar(32), branch_id varchar(32),
             CONSTRAINT ottosql_render_result_branch_fk FOREIGN KEY (exam_code, branch_id)
                 REFERENCES ottosql_render_branch (exam_code, branch_id));",
    );
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let mut app =
            workspace_with(config.clone(), Some(password.clone()), theme, 2.0, egui::vec2(1100.0, 640.0));
        open_structure(&mut app, "ottosql_render_branch");
        open_row(&mut app, "ottosql_render_branch_pair");
        app.get_by_role_and_label(Role::Button, "Remove branch_id").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Stage change").scroll_to_me();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("pg-unique-key-change-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Cancel").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Drop ottosql_render_branch_pair").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Stage drop").scroll_to_me();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("pg-unique-key-drop-{name}.png"))).unwrap();
    }
    run_sql("DROP TABLE ottosql_render_result, ottosql_render_branch;");
}

#[test]
fn mysql_unique_keys_through_the_index_editor() {
    mysql_unique_keys_on("OTTOSQL_TEST_MYSQL");
}

#[test]
fn mariadb_unique_keys_through_the_index_editor() {
    mysql_unique_keys_on("OTTOSQL_TEST_MARIADB");
}

fn mysql_unique_keys_on(var: &str) {
    let Some((config, password)) = writable_mysql(var) else { return };
    mysql_run(
        var,
        "DROP TABLE IF EXISTS ottosql_ukm_result, ottosql_ukm_branch;
         CREATE TABLE ottosql_ukm_branch (id bigint PRIMARY KEY AUTO_INCREMENT,
             exam_code varchar(20), branch_id varchar(20), note varchar(20),
             UNIQUE KEY ottosql_ukm_pair (exam_code, branch_id), UNIQUE KEY ottosql_ukm_note (note));
         INSERT INTO ottosql_ukm_branch (exam_code, branch_id, note) VALUES ('MATH-1', 'A', 'x'), ('PHYS-2', 'A', 'y');
         CREATE TABLE ottosql_ukm_result (id bigint PRIMARY KEY AUTO_INCREMENT,
             exam_code varchar(20), branch_id varchar(20), note varchar(20),
             CONSTRAINT ottosql_ukm_result_pair_fk FOREIGN KEY (exam_code, branch_id)
                 REFERENCES ottosql_ukm_branch (exam_code, branch_id),
             CONSTRAINT ottosql_ukm_result_note_fk FOREIGN KEY (note) REFERENCES ottosql_ukm_branch (note));",
    );
    // A unique key's columns, or a foreign key's, as "UNIQUE (…)" and "FOREIGN KEY (…)".
    let constraint = |name: &str| {
        mysql_text(
            var,
            &format!(
                "SELECT COALESCE(CAST(CONCAT(
                     IF(MAX(k.REFERENCED_TABLE_NAME) IS NULL, 'UNIQUE', 'FOREIGN KEY'),
                     ' (', GROUP_CONCAT(k.COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR ', '), ')') AS CHAR), '')
                 FROM information_schema.KEY_COLUMN_USAGE k
                 WHERE k.TABLE_SCHEMA = DATABASE() AND k.CONSTRAINT_NAME = '{name}'"
            ),
        )
    };
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    unique_keys_through_the_index_editor(
        &mut app,
        "ottosql_ukm",
        &constraint,
        "FOREIGN KEY (exam_code, branch_id)",
    );
    mysql_run(var, "DROP TABLE ottosql_ukm_result, ottosql_ukm_branch;");
}

/// A check on PostgreSQL through its editor: a name that needs quotes goes in
/// quoted, typos are found before the commit, and what's committed is read back.
/// Sections as tabs on a real server: a section's + from its tab, staged with
/// its dot, committed, and read back.
fn sections_as_tabs(app: &mut WorkspaceApp, table: &str) {
    open_structure(app, table);
    app.get_by_role_and_label(Role::RadioButton, "Tabs").click();
    app.run_ok();
    let says = |app: &WorkspaceApp, tab: &str| {
        app.get_by_role_and_label(Role::Tab, tab)
            .accesskit_node()
            .description()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(says(app, "Columns"), "3");
    assert_eq!(says(app, "Foreign keys"), "0");
    app.get_by_role_and_label(Role::Tab, "Checks").click();
    app.run_ok();
    assert!(app.query_by_label("No checks on this table.").is_some());
    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    choose_in(app, "Insert a column", "total");
    app.event(Event::Text(" >= 0".to_owned()));
    app.run_ok();
    wait_until(app, "the check to be ready", |a| button_enabled(a, "Add check"));
    app.get_by_role_and_label(Role::Button, "Add check").click();
    app.run_ok();
    assert_eq!(says(app, "Checks"), "1, 1 staged");
    app.get_by_role_and_label(Role::Tab, "Columns").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Row, "total").is_some());
    wait_until(app, "the rows' checks", |a| a.query_by_label_contains("checking the rows").is_none());
    app.key_press_modifiers(Modifiers::COMMAND, Key::S);
    wait_for(app, "Committed");
    wait_until(app, "the table read again", |a| {
        a.query_by_role_and_label(Role::Button, "Add a column").is_some() && says(a, "Checks") == "1"
    });
}

#[test]
fn postgres_sections_as_tabs() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_tabs_t;
         CREATE TABLE ottosql_tabs_t (id bigserial PRIMARY KEY, total numeric, note text);",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    sections_as_tabs(&mut app, "ottosql_tabs_t");
    let found = pg_scalar(
        "SELECT count(*) FROM pg_constraint WHERE conrelid = 'ottosql_tabs_t'::regclass AND contype = 'c'",
    );
    assert_eq!(found, 1);
    run_sql("DROP TABLE ottosql_tabs_t;");
}

#[test]
fn mysql_sections_as_tabs() {
    sections_as_tabs_on("OTTOSQL_TEST_MYSQL");
}

#[test]
fn mariadb_sections_as_tabs() {
    sections_as_tabs_on("OTTOSQL_TEST_MARIADB");
}

fn sections_as_tabs_on(var: &str) {
    let Some((config, password)) = writable_mysql(var) else { return };
    mysql_run(
        var,
        "DROP TABLE IF EXISTS ottosql_tabs_m;
         CREATE TABLE ottosql_tabs_m (id bigint AUTO_INCREMENT PRIMARY KEY, total decimal(10,2), note text);",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    sections_as_tabs(&mut app, "ottosql_tabs_m");
    let found = mysql_text(
        var,
        "SELECT CAST(COUNT(*) AS CHAR) FROM information_schema.CHECK_CONSTRAINTS
         WHERE CONSTRAINT_SCHEMA = DATABASE() AND CONSTRAINT_NAME LIKE 'ottosql_tabs_m%'",
    );
    assert_eq!(found, "1");
    mysql_run(var, "DROP TABLE ottosql_tabs_m;");
}

#[test]
fn postgres_checks_through_their_editor() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP TABLE IF EXISTS ottosql_ck_t;
         CREATE TABLE ottosql_ck_t (id bigserial PRIMARY KEY, \"Total\" numeric, note text);
         INSERT INTO ottosql_ck_t (\"Total\") VALUES (1);",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    open_structure(&mut app, "ottosql_ck_t");
    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    choose_in(&mut app, "Insert a column", "Total");
    app.event(Event::Text(" >= 0 AND ".to_owned()));
    app.run_ok();
    choose_in(&mut app, "Insert a column", "note");
    app.event(Event::Text(" IS NULL".to_owned()));
    app.run_ok();
    assert_eq!(
        app.get_by_label("Expression").accesskit_node().value().as_deref(),
        Some("\"Total\" >= 0 AND note IS NULL")
    );
    commit_key(&mut app, "Add check");
    let def = query_text(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint
         WHERE conrelid = 'ottosql_ck_t'::regclass AND contype = 'c'",
    );
    assert_eq!(def, "CHECK (((\"Total\" >= (0)::numeric) AND (note IS NULL)))");
    // Changed, under its row.
    let name = "ottosql_ck_t_Total_check";
    app.get_by_role_and_label(Role::Row, name).focus();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    let (row, field) =
        (app.get_by_role_and_label(Role::Row, name).rect(), app.get_by_label("Expression").rect());
    assert!(row.bottom() <= field.top(), "{row:?} {field:?}");
    run_sql("DROP TABLE ottosql_ck_t;");
}

/// The same on MySQL, which quotes with backticks.
#[test]
fn mysql_checks_through_their_editor() {
    checks_through_their_editor_on("OTTOSQL_TEST_MYSQL");
}

#[test]
fn mariadb_checks_through_their_editor() {
    checks_through_their_editor_on("OTTOSQL_TEST_MARIADB");
}

fn checks_through_their_editor_on(var: &str) {
    let Some((config, password)) = writable_mysql(var) else { return };
    mysql_run(
        var,
        "DROP TABLE IF EXISTS ottosql_ckm;
         CREATE TABLE ottosql_ckm (id bigint PRIMARY KEY AUTO_INCREMENT, `per cent` int);",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1800.0, 1000.0));
    open_structure(&mut app, "ottosql_ckm");
    app.get_by_role_and_label(Role::Button, "Add a check").click();
    app.run_ok();
    choose_in(&mut app, "Insert a column", "per cent");
    app.event(Event::Text(" >= 0".to_owned()));
    app.run_ok();
    commit_key(&mut app, "Add check");
    let clause = mysql_text(
        var,
        "SELECT CAST(CHECK_CLAUSE AS CHAR) FROM information_schema.CHECK_CONSTRAINTS
         WHERE CONSTRAINT_SCHEMA = DATABASE() AND CONSTRAINT_NAME LIKE 'ottosql_ckm%'",
    );
    assert!(clause.contains("per cent") && clause.contains(">= 0"), "{clause}");
    mysql_run(var, "DROP TABLE ottosql_ckm;");
}

/// Databases made for a test, dropped when it ends, passed or not.
struct Databases(Vec<String>);

impl Drop for Databases {
    fn drop(&mut self) {
        for name in &self.0 {
            run_sql(&format!("DROP DATABASE IF EXISTS {name}"));
        }
    }
}

/// With more than ten databases on the server, the toolbar's list has a
/// search box, which has the keys as the list opens: typing narrows the list,
/// and ↩ opens the first match (WS-17).
#[test]
fn a_long_database_list_has_a_search_box() {
    let Some((config, password)) = writable_postgres() else { return };
    let made = Databases((0..10).map(|i| format!("ottosql_pick_{i:02}")).collect());
    for name in &made.0 {
        run_sql(&format!("DROP DATABASE IF EXISTS {name}"));
        run_sql(&format!("CREATE DATABASE {name}"));
    }
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1100.0, 700.0));
    app.get_by_role_and_label(Role::ComboBox, "dbsql_test").click();
    wait_until(&mut app, "the list", |a| {
        a.query_by_role_and_label(Role::MenuItemRadio, "ottosql_pick_09").is_some()
    });
    app.event(Event::Text("pick_07".into()));
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::MenuItemRadio, "ottosql_pick_07").is_some());
    assert!(app.query_by_role_and_label(Role::MenuItemRadio, "dbsql_test").is_none());
    app.key_press(Key::Enter);
    app.run_ok();
    let picked = ottosql::workspace::Action::OpenDatabase("ottosql_pick_07".into());
    assert!(app.state().actions.contains(&picked), "{:?}", app.state().actions);
    assert!(app.query_by_role_and_label(Role::MenuItemRadio, "ottosql_pick_07").is_none(), "the list closed");
}

/// A schema of the test's own, with a table named as one in public, each
/// with a column only it has; dropped when the test ends, passed or not.
struct Twins(&'static str);

impl Twins {
    fn make(schema: &'static str) -> Self {
        let made = Twins(schema);
        run_sql(&format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE; DROP TABLE IF EXISTS {schema}_twin;
             CREATE SCHEMA {schema};
             CREATE TABLE {schema}.{schema}_twin (id integer PRIMARY KEY, theirs_only text);
             CREATE TABLE {schema}.{schema}_alone (id integer PRIMARY KEY);
             CREATE TABLE {schema}_twin (id integer PRIMARY KEY, public_only text);
             INSERT INTO {schema}.{schema}_twin VALUES (1, 'row-in-ottosql-sch');
             INSERT INTO {schema}_twin VALUES (1, 'row-in-public');"
        ));
        made
    }
}

impl Drop for Twins {
    fn drop(&mut self) {
        let schema = self.0;
        run_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE; DROP TABLE IF EXISTS {schema}_twin;"));
    }
}

/// Opens a query tab, types `sql` and runs it.
fn run_query(app: &mut WorkspaceApp, sql: &str) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    app.event(Event::Text(sql.into()));
    app.key_press(Key::Escape);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
}

/// With more than one schema, the list shows one at a time, picked after the
/// database in the toolbar, and a name without a schema in a query means the
/// picked one first (WS-18, design/schemas-in-list.html, B).
#[test]
fn the_list_and_queries_follow_the_picked_schema() {
    let Some((config, password)) = writable_postgres() else { return };
    let _made = Twins::make("ottosql_sch");
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1100.0, 700.0));
    wait_until(&mut app, "public's twin", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "ottosql_sch_twin").is_some()
            && a.query_by_role_and_label(Role::ComboBox, "public").is_some()
    });
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "ottosql_sch.ottosql_sch_alone").is_none());
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "ottosql_sch_alone").is_none());

    app.get_by_role_and_label(Role::ComboBox, "public").click();
    app.run_ok();
    app.get_by_role_and_label(Role::MenuItemRadio, "ottosql_sch").click();
    app.run_ok();
    // Its tables, named without their schema.
    assert!(app.query_by_role_and_label(Role::ComboBox, "ottosql_sch").is_some());
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "ottosql_sch_alone").is_some());
    // Opened, its tab is named without its schema too.
    double_click(&mut app, Role::ListBoxOption, "ottosql_sch_alone");
    wait_until(&mut app, "its tab", |a| a.query_by_role_and_label(Role::Tab, "ottosql_sch_alone").is_some());
    assert!(app.query_by_role_and_label(Role::Tab, "ottosql_sch.ottosql_sch_alone").is_none());
    run_query(&mut app, "select * from ottosql_sch_twin");
    wait_until(&mut app, "its twin's row", |a| drew(a, "row-in-ottosql-sch"));

    // And back: public's again.
    app.get_by_role_and_label(Role::ComboBox, "ottosql_sch").click();
    app.run_ok();
    app.get_by_role_and_label(Role::MenuItemRadio, "public").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "ottosql_sch_alone").is_none());
    run_query(&mut app, "select * from ottosql_sch_twin");
    wait_until(&mut app, "public's twin's row", |a| drew(a, "row-in-public"));
}

/// Types `sql` into a new query tab, then asks for suggestions where it ends.
fn type_and_ask(app: &mut WorkspaceApp, sql: &str) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    app.event(Event::Text(sql.into()));
    app.run_ok();
    app.key_press_modifiers(Modifiers::CTRL, Key::Space);
    app.run_ok();
}

fn wait_to_offer(app: &mut WorkspaceApp, what: &str) {
    wait_until(app, what, |a| a.query_by_role_and_label(Role::ListBoxOption, what).is_some());
}

/// Autocomplete on a server: after JOIN, the tables its foreign keys link
/// with, either way, read from the tables' structure; and another schema's
/// tables after its name.
#[test]
fn postgres_autocomplete_joins_and_other_schemas() {
    let Some((config, password)) = writable_postgres() else { return };
    run_sql(
        "DROP SCHEMA IF EXISTS ottosql_ac CASCADE;
         DROP TABLE IF EXISTS ottosql_ac_child, ottosql_ac_parent;
         CREATE TABLE ottosql_ac_parent (id bigint PRIMARY KEY, name text);
         CREATE TABLE ottosql_ac_child (id bigint PRIMARY KEY, parent_id bigint REFERENCES ottosql_ac_parent (id));
         CREATE SCHEMA ottosql_ac;
         CREATE TABLE ottosql_ac.ledger (id bigint PRIMARY KEY);",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 900.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "ottosql_ac_child").is_some()
    });
    type_and_ask(&mut app, "select * from ottosql_ac_child c join ");
    wait_to_offer(&mut app, "ottosql_ac_parent oap ON oap.id = c.parent_id");
    type_and_ask(&mut app, "select * from ottosql_ac_parent p join ");
    wait_to_offer(&mut app, "ottosql_ac_child oac ON oac.parent_id = p.id");
    type_and_ask(&mut app, "select * from ottosql_ac.");
    wait_to_offer(&mut app, "ledger");
    run_sql("DROP SCHEMA ottosql_ac CASCADE; DROP TABLE ottosql_ac_child, ottosql_ac_parent;");
}

#[test]
fn mysql_autocomplete_joins() {
    autocomplete_joins_on("OTTOSQL_TEST_MYSQL");
}

#[test]
fn mariadb_autocomplete_joins() {
    autocomplete_joins_on("OTTOSQL_TEST_MARIADB");
}

fn autocomplete_joins_on(var: &str) {
    let Some((config, password)) = writable_mysql(var) else { return };
    mysql_run(
        var,
        "DROP TABLE IF EXISTS ottosql_acm_child, ottosql_acm_parent;
         CREATE TABLE ottosql_acm_parent (id bigint PRIMARY KEY, name varchar(20));
         CREATE TABLE ottosql_acm_child (id bigint PRIMARY KEY, parent_id bigint,
             CONSTRAINT ottosql_acm_fk FOREIGN KEY (parent_id) REFERENCES ottosql_acm_parent (id));",
    );
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 900.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "ottosql_acm_child").is_some()
    });
    type_and_ask(&mut app, "select * from ottosql_acm_child c join ");
    wait_to_offer(&mut app, "ottosql_acm_parent oap ON oap.id = c.parent_id");
    type_and_ask(&mut app, "select * from ottosql_acm_parent p join ");
    wait_to_offer(&mut app, "ottosql_acm_child oac ON oac.parent_id = p.id");
    mysql_run(var, "DROP TABLE ottosql_acm_child, ottosql_acm_parent;");
}

/// A new table on PostgreSQL from its tab (2026-12-12): its id an identity, a
/// key to another table picked in the builder, a comment; created by Commit,
/// its tab becoming the table's. Rendered at 2x when asked.
#[test]
fn postgres_a_new_table_from_its_tab() {
    let Some((config, password)) = writable_postgres() else { return };
    let out = render_dir();
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        run_sql(
            "DROP TABLE IF EXISTS ottosql_new_attempt;
             DROP TABLE IF EXISTS ottosql_new_exam;
             CREATE TABLE ottosql_new_exam (id bigint PRIMARY KEY, title text);",
        );
        let scale = if out.is_some() { 2.0 } else { 1.0 };
        let mut app =
            workspace_with(config.clone(), Some(password.clone()), theme, scale, egui::vec2(1240.0, 760.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "ottosql_new_exam").is_some()
        });
        let ctx = app.ctx.clone();
        app.state_mut().workspace.as_mut().unwrap().menu_command(ottosql::menu::Command::NewTable, &ctx);
        app.run_ok();
        assert!(app.query_by_label("in public").is_some(), "where it goes");
        app.event(Event::Text("ottosql_new_attempt".into()));
        app.run_ok();
        for (column, type_name) in [("exam_id", "bigint"), ("score", "numeric(5,2)")] {
            app.get_by_role_and_label(Role::Button, "Add a column").click();
            app.run_ok();
            app.key_press_modifiers(Modifiers::COMMAND, Key::A);
            app.event(Event::Text(column.into()));
            app.key_press(Key::Tab);
            app.run_ok();
            app.key_press_modifiers(Modifiers::COMMAND, Key::A);
            app.event(Event::Text(type_name.into()));
            app.key_press(Key::Enter);
            app.run_ok();
        }
        app.get_by_role_and_label(Role::CheckBox, "exam_id allows NULL").click();
        app.run_ok();
        add_key(&mut app);
        choose_in(&mut app, "Column 1", "exam_id");
        point_at(&mut app, "ottosql_new_exam");
        stage(&mut app, "Add key");
        let ddl = app.get_by_role_and_label(Role::Code, "DDL").accesskit_node().value().unwrap_or_default();
        assert!(ddl.starts_with("CREATE TABLE public.ottosql_new_attempt (\n    id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,"), "{ddl}");
        assert!(ddl.contains("    exam_id bigint NOT NULL,\n"), "{ddl}");
        assert!(ddl.contains("FOREIGN KEY (exam_id) REFERENCES public.ottosql_new_exam (id)"), "{ddl}");
        if let Some(out) = &out {
            app.render().unwrap().save(out.join(format!("pg-new-table-{name}.png"))).unwrap();
        }
        app.key_press_modifiers(Modifiers::COMMAND, Key::S);
        wait_for(&mut app, "Committed");
        assert_eq!(
            pg_scalar(
                "SELECT count(*) FROM information_schema.columns WHERE table_name = 'ottosql_new_attempt'"
            ),
            3
        );
        assert_eq!(
            pg_scalar(
                "SELECT count(*) FROM information_schema.columns WHERE table_name = 'ottosql_new_attempt' \
                 AND column_name = 'id' AND is_identity = 'YES'"
            ),
            1
        );
        assert_eq!(
            pg_scalar(
                "SELECT count(*) FROM pg_constraint WHERE conrelid = 'ottosql_new_attempt'::regclass AND contype = 'f'"
            ),
            1
        );
        wait_until(&mut app, "its tab on its Data", |a| {
            a.query_by_role_and_label(Role::Grid, "ottosql_new_attempt").is_some()
        });
        assert!(app.query_by_role_and_label(Role::Tab, "ottosql_new_attempt").is_some());
    }
    run_sql("DROP TABLE ottosql_new_attempt; DROP TABLE ottosql_new_exam;");
}

/// Types `sql` into a new query tab and runs it, waiting for `done` to show.
fn run_in_new_tab(app: &mut WorkspaceApp, sql: &str, done: &str) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    for ch in sql.chars() {
        app.event(Event::Text(ch.to_string()));
        app.run_ok();
    }
    // Close any autocomplete offer, so ⌘↩ isn't taken as a choice.
    app.key_press(Key::Escape);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    app.run_ok();
    wait_for(app, done);
}

/// A statement that fails inside a transaction leaves the transaction as it
/// was, on the query tabs' own connection. Until 2026-12-18 an error the
/// server gave no position for (a duplicate key) handed that connection back
/// to the pool mid-transaction, and on MySQL and MariaDB the next table read's
/// START TRANSACTION READ ONLY committed what the query tab hadn't.
#[test]
fn mysql_a_failed_statement_keeps_its_transaction() {
    a_failed_statement_keeps_its_transaction_on("OTTOSQL_TEST_MYSQL");
}

#[test]
fn mariadb_a_failed_statement_keeps_its_transaction() {
    a_failed_statement_keeps_its_transaction_on("OTTOSQL_TEST_MARIADB");
}

fn a_failed_statement_keeps_its_transaction_on(var: &str) {
    let Some((config, password)) = writable_mysql(var) else { return };
    const TABLE: &str = "ottosql_kept_tx";
    mysql_run(
        var,
        &format!(
            "DROP TABLE IF EXISTS {TABLE};
             CREATE TABLE {TABLE} (id int PRIMARY KEY, v int);
             INSERT INTO {TABLE} VALUES (1, 1), (2, 1), (3, 1);"
        ),
    );
    let value = || mysql_text(var, &format!("SELECT CAST(v AS CHAR) FROM {TABLE} WHERE id = 1"));
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, TABLE).is_some()
    });
    run_in_new_tab(&mut app, "START TRANSACTION", "Done ·");
    run_in_new_tab(&mut app, &format!("UPDATE {TABLE} SET v = 2 WHERE id = 1"), "1 row affected");
    run_in_new_tab(&mut app, &format!("INSERT INTO {TABLE} VALUES (1, 3)"), "Duplicate entry");
    // Still the same connection, inside its transaction: its own UPDATE shows.
    let kept =
        format!("SELECT IF(v = 2, 'in-the-transaction', 'elsewhere') AS kept FROM {TABLE} WHERE id = 1");
    run_in_new_tab(&mut app, &kept, "1 row ·");
    assert!(drew(&app, "in-the-transaction"), "the query tabs' connection was given up");

    // Reading the table takes connections from the same pool, each beginning
    // a read-only transaction; sorting reads it again.
    double_click(&mut app, Role::ListBoxOption, TABLE);
    wait_until(&mut app, "the grid", |a| a.query_by_role_and_label(Role::Grid, TABLE).is_some());
    settle(&mut app);
    for column in ["v", "id", "v", "id"] {
        click_header(&mut app, column);
        settle(&mut app);
    }
    assert_eq!(value(), "1", "the query tab's UPDATE isn't committed behind its back");

    run_in_new_tab(&mut app, "ROLLBACK", "Done ·");
    assert_eq!(value(), "1");
    // Not waiting a year (MySQL's default) on a transaction someone left open.
    mysql_run(var, &format!("SET SESSION lock_wait_timeout = 10; DROP TABLE {TABLE}"));
}

/// The query tabs' connection's id on the server, to end it from outside, as
/// a restart or an administrator would.
fn console_id(app: &mut WorkspaceApp, postgres: bool) -> String {
    let sql = if postgres { "SELECT pg_backend_pid() AS id" } else { "SELECT CONNECTION_ID() AS id" };
    run_in_new_tab(app, sql, "1 row ·");
    column_drawn(app, "Query results", 1).into_iter().next().expect("the connection's id")
}

/// A query tab's connection that drops with a transaction open: the next run
/// doesn't go on as if it hadn't, letting a COMMIT "succeed" with nothing to
/// commit, but stops, says what was rolled back, and the one after goes on,
/// on a new connection (design/reconnect.html).
#[test]
fn postgres_a_lost_transaction_stops_the_next_run() {
    a_lost_transaction_stops_the_next_run_on("OTTOSQL_TEST_PG_WRITE");
}

#[test]
fn mysql_a_lost_transaction_stops_the_next_run() {
    a_lost_transaction_stops_the_next_run_on("OTTOSQL_TEST_MYSQL");
}

#[test]
fn mariadb_a_lost_transaction_stops_the_next_run() {
    a_lost_transaction_stops_the_next_run_on("OTTOSQL_TEST_MARIADB");
}

fn a_lost_transaction_stops_the_next_run_on(var: &str) {
    let postgres = var == "OTTOSQL_TEST_PG_WRITE";
    let found = if postgres { writable_postgres() } else { writable_mysql(var) };
    let Some((config, password)) = found else { return };
    const TABLE: &str = "ottosql_lost_tx";
    let outside = |sql: &str| if postgres { run_sql(sql) } else { mysql_run(var, sql) };
    let read = format!("SELECT CAST(v AS CHAR(10)) FROM {TABLE} WHERE id = 1");
    let value = || if postgres { query_text(&read).trim().to_owned() } else { mysql_text(var, &read) };
    outside(&format!(
        "DROP TABLE IF EXISTS {TABLE}; CREATE TABLE {TABLE} (id int PRIMARY KEY, v int); INSERT INTO {TABLE} VALUES (1, 1);"
    ));
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, TABLE).is_some()
    });
    run_in_new_tab(&mut app, "BEGIN", "Done ·");
    run_in_new_tab(&mut app, &format!("UPDATE {TABLE} SET v = 2 WHERE id = 1"), "1 row affected");
    let id = console_id(&mut app, postgres);
    outside(&if postgres { format!("SELECT pg_terminate_backend({id})") } else { format!("KILL {id}") });

    run_in_new_tab(&mut app, "COMMIT", "Not run: the connection dropped, and its transaction with it");
    assert!(app.query_by_label_contains("so the UPDATE on line 1 wasn't saved").is_some());
    let strip = painted(&app).into_iter().any(|(t, ..)| t.contains("Not run at line 1"));
    assert!(strip, "the run strip says it wasn't run, not that it failed");
    assert_eq!(value(), "1");
    run_in_new_tab(&mut app, "SELECT 'went on' AS said", "1 row ·");
    assert!(drew(&app, "went on"));
    outside(&format!("DROP TABLE {TABLE}"));
}

/// One that held nothing is replaced without a word: the run just works.
#[test]
fn postgres_a_dropped_connection_that_held_nothing_is_replaced_quietly() {
    let Some((config, password)) = writable_postgres() else { return };
    // Asked before every run, not only after half a minute unused.
    ottosql::db::query::check_idle_after(std::time::Duration::ZERO);
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    let id = console_id(&mut app, true);
    run_sql(&format!("SELECT pg_terminate_backend({id})"));
    run_in_new_tab(&mut app, "SELECT 'went on' AS said", "1 row ·");
    assert!(drew(&app, "went on"));
    assert!(app.query_by_label_contains("Not run").is_none());
}

/// One that held only settings: amber, naming them, and running again goes on.
#[test]
fn postgres_lost_settings_are_named_and_running_again_goes_on() {
    let Some((config, password)) = writable_postgres() else { return };
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    run_in_new_tab(&mut app, "SET search_path TO public", "Done ·");
    let id = console_id(&mut app, true);
    run_sql(&format!("SELECT pg_terminate_backend({id})"));
    run_in_new_tab(&mut app, "SELECT 1", "Not run: the connection dropped, and what you'd set on it");
    let said = "SET search_path went with it. Running again goes on without that.";
    assert!(app.query_by_label(said).is_some());
    run_in_new_tab(&mut app, "SELECT 'went on' AS said", "1 row ·");
    assert!(drew(&app, "went on"));
}

/// Dropped in the middle of a run: the failure says what went with it.
#[test]
fn postgres_a_run_the_connection_drops_during_says_what_went() {
    let Some((config, password)) = writable_postgres() else { return };
    const TABLE: &str = "ottosql_lost_mid_run";
    run_sql(&format!(
        "DROP TABLE IF EXISTS {TABLE}; CREATE TABLE {TABLE} (id int PRIMARY KEY, v int); INSERT INTO {TABLE} VALUES (1, 1);"
    ));
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    let script = format!("BEGIN; UPDATE {TABLE} SET v = 2 WHERE id = 1; SELECT pg_sleep(29.5); COMMIT");
    for ch in script.chars() {
        app.event(Event::Text(ch.to_string()));
        app.run_ok();
    }
    app.key_press(Key::Escape);
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Enter);
    app.run_ok();
    // Ended while it sleeps, from outside; the row limit adds a LIMIT to it.
    let ended = "SELECT CAST(count(pg_terminate_backend(pid)) AS text) FROM pg_stat_activity \
                 WHERE query LIKE '%pg_sleep(29.5)%' AND pid <> pg_backend_pid()";
    wait_until(&mut app, "the sleep to be ended", |_| query_text(ended) == "1");
    wait_for(&mut app, "so the UPDATE on line 1 wasn't saved");
    assert_eq!(query_text(&format!("SELECT CAST(v AS text) FROM {TABLE} WHERE id = 1")), "1");
    run_sql(&format!("DROP TABLE {TABLE}"));
}

/// A network gone quiet, as a laptop asleep or a VPN switched leaves it: the
/// connection doesn't answer, so after a few seconds the run goes on, on a new
/// one, rather than waiting on it for minutes.
#[test]
fn postgres_a_connection_gone_quiet_is_replaced_in_seconds() {
    let Some((mut config, password)) = writable_postgres() else { return };
    ottosql::db::query::check_idle_after(std::time::Duration::ZERO);
    let proxy = Proxy::to(&config.server.host, config.server.port);
    config.server.host = "127.0.0.1".into();
    config.server.port = proxy.port;
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    run_in_new_tab(&mut app, "SELECT 'before' AS said", "1 row ·");
    proxy.freeze();
    let started = std::time::Instant::now();
    run_in_new_tab(&mut app, "SELECT 'after' AS said", "1 row ·");
    assert!(drew(&app, "after"));
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
}

/// The two messages a query tab gives when its connection dropped with
/// something on it, at 2x.
#[test]
fn render_lost_connections() {
    let Some(out) = render_dir() else { return };
    let Some((config, password)) = writable_postgres() else { return };
    const TABLE: &str = "ottosql_lost_render";
    run_sql(&format!(
        "DROP TABLE IF EXISTS {TABLE}; CREATE TABLE {TABLE} (id int PRIMARY KEY, v int); INSERT INTO {TABLE} VALUES (1, 1);"
    ));
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let mut app =
            workspace_with(config.clone(), Some(password.clone()), theme, 2.0, egui::vec2(1200.0, 800.0));
        run_in_new_tab(&mut app, "BEGIN", "Done ·");
        run_in_new_tab(&mut app, &format!("UPDATE {TABLE} SET v = 2 WHERE id = 1"), "1 row affected");
        let id = console_id(&mut app, true);
        run_sql(&format!("SELECT pg_terminate_backend({id})"));
        run_in_new_tab(&mut app, "COMMIT", "Not run: the connection dropped, and its transaction with it");
        app.render().unwrap().save(out.join(format!("reconnect-transaction-{name}.png"))).unwrap();

        run_in_new_tab(&mut app, "SET search_path TO public", "Done ·");
        let id = console_id(&mut app, true);
        run_sql(&format!("SELECT pg_terminate_backend({id})"));
        run_in_new_tab(&mut app, "SELECT 1", "Not run: the connection dropped, and what you'd set on it");
        app.render().unwrap().save(out.join(format!("reconnect-settings-{name}.png"))).unwrap();
    }
    run_sql(&format!("DROP TABLE {TABLE}"));
}

/// A server out of reach: the toolbar turns amber and says so, with Retry now
/// in its buttons' place, and tries again; once it's back, they return and
/// queries run (CONN-15, step 2; design/reconnect.html, C).
#[test]
fn postgres_a_server_out_of_reach_says_so_in_the_toolbar_until_it_s_back() {
    out_of_reach_on("OTTOSQL_TEST_PG_WRITE");
}

#[test]
fn mysql_a_server_out_of_reach_says_so_in_the_toolbar_until_it_s_back() {
    out_of_reach_on("OTTOSQL_TEST_MYSQL");
}

/// A test server's connection, through a proxy in front of it.
fn through_proxy(var: &str) -> Option<(ottosql::model::ConnectionConfig, String, Proxy)> {
    let found = if var == "OTTOSQL_TEST_PG_WRITE" { writable_postgres() } else { writable_mysql(var) };
    let (mut config, password) = found?;
    let proxy = Proxy::to(&config.server.host, config.server.port);
    config.server.host = "127.0.0.1".into();
    config.server.port = proxy.port;
    Some((config, password, proxy))
}

fn out_of_reach_on(var: &str) {
    let Some((config, password, proxy)) = through_proxy(var) else { return };
    ottosql::db::query::check_idle_after(std::time::Duration::ZERO);
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    run_in_new_tab(&mut app, "SELECT 'before' AS said", "1 row ·");
    assert!(app.query_by_label("New query").is_some());

    proxy.cut();
    proxy.refuse(true);
    let started = std::time::Instant::now();
    run_in_new_tab(&mut app, "SELECT 'after' AS said", "Lost the connection");
    // Refused at once: not the pool's time limit waited out (found 2026-12-18).
    assert!(started.elapsed() < std::time::Duration::from_secs(3), "{:?}", started.elapsed());
    assert!(app.query_by_label("Couldn't reach the server").is_some(), "the run says why, plainly");
    assert!(app.query_by_label("Retry now").is_some());
    assert!(app.query_by_label("New query").is_none(), "Retry now in the buttons' place");
    wait_for(&mut app, "trying again in");

    // Back: Retry now gets through, or the next try does.
    proxy.refuse(false);
    if let Some(retry) = app.query_by_label("Retry now") {
        retry.click();
    }
    wait_until(&mut app, "the toolbar's buttons back", |a| a.query_by_label("New query").is_some());
    assert!(app.query_all_by_label_contains("Lost the connection").next().is_none());
    run_in_new_tab(&mut app, "SELECT 'back' AS said", "1 row ·");
    assert!(drew(&app, "back"));
}

/// The toolbar while the server's out of reach, at 2x.
#[test]
fn render_a_server_out_of_reach() {
    let Some(out) = render_dir() else { return };
    let Some((mut config, password)) = writable_postgres() else { return };
    ottosql::db::query::check_idle_after(std::time::Duration::ZERO);
    let proxy = Proxy::to(&config.server.host, config.server.port);
    config.server.host = "127.0.0.1".into();
    config.server.port = proxy.port;
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        proxy.refuse(false);
        let mut app =
            workspace_with(config.clone(), Some(password.clone()), theme, 2.0, egui::vec2(1200.0, 800.0));
        run_in_new_tab(&mut app, "SELECT 'before' AS said", "1 row ·");
        proxy.cut();
        proxy.refuse(true);
        run_in_new_tab(&mut app, "SELECT 'after' AS said", "Lost the connection");
        app.render().unwrap().save(out.join(format!("reconnect-lost-{name}.png"))).unwrap();
    }
}

/// The user's case (2026-12-18): a table open, the server stopped, a column
/// header clicked. The pool would wait out its time limit, as it takes a
/// refused connection for a server starting up; in a second or two the
/// toolbar says the server's out of reach instead, the sort's let go, and the
/// rows stay. Once it's back, so's the toolbar.
#[test]
fn postgres_a_sort_while_the_server_s_down_gives_up_in_seconds() {
    sort_while_down_on("OTTOSQL_TEST_PG_WRITE");
}

#[test]
fn mysql_a_sort_while_the_server_s_down_gives_up_in_seconds() {
    sort_while_down_on("OTTOSQL_TEST_MYSQL");
}

fn sort_while_down_on(var: &str) {
    let Some((config, password, proxy)) = through_proxy(var) else { return };
    const TABLE: &str = "ottosql_sort_down";
    let outside = |sql: &str| if var == "OTTOSQL_TEST_PG_WRITE" { run_sql(sql) } else { mysql_run(var, sql) };
    outside(&format!(
        "DROP TABLE IF EXISTS {TABLE}; CREATE TABLE {TABLE} (id int PRIMARY KEY, v int); INSERT INTO {TABLE} VALUES (1, 3), (2, 1), (3, 2);"
    ));
    let mut app = workspace_with(config, Some(password), Theme::Light, 1.0, egui::vec2(1400.0, 800.0));
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, TABLE).is_some()
    });
    double_click(&mut app, Role::ListBoxOption, TABLE);
    wait_until(&mut app, "the grid", |a| a.query_by_role_and_label(Role::Grid, TABLE).is_some());
    settle(&mut app);

    proxy.cut();
    proxy.refuse(true);
    let started = std::time::Instant::now();
    click_header(&mut app, "v");
    wait_until(&mut app, "the toolbar to say so", |a| {
        a.query_all_by_label_contains("Lost the connection").next().is_some()
    });
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    // Said plainly: the sort failed at once (MySQL), or was let go once the
    // server was found out of reach, "These are the rows from before." (PostgreSQL).
    let said = |a: &WorkspaceApp, text: &str| painted(a).iter().any(|(t, ..)| t.contains(text));
    wait_until(&mut app, "the sort given up", |a| said(a, "Couldn't reach the server"));
    assert!(!said(&app, "Sorting by"), "nothing left waiting");
    assert!(!said(&app, "pool timed out"), "not the database library's words");
    assert!(app.query_by_role_and_label(Role::Grid, TABLE).is_some(), "the rows stay");

    proxy.refuse(false);
    wait_until(&mut app, "the toolbar's buttons back", |a| a.query_by_label("New query").is_some());
    outside(&format!("DROP TABLE {TABLE}"));
}
