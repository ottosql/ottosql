//! A table's structure, for the structure view (WS-9): its columns, indexes,
//! foreign keys, checks and triggers, the keys elsewhere that point at it, and
//! its DDL. Each line of the DDL knows which of those it defines, so pointing
//! at one lights up the other.
//!
//! PostgreSQL has no SHOW CREATE TABLE, so its DDL is rebuilt from the catalog
//! as pg_dump writes it, with the keys inside CREATE TABLE and without what
//! pg_dump adds to restore a whole database: SET lines, the owner and grants.
//! MySQL's is SHOW CREATE TABLE's, with the triggers after it. SQLite's is the
//! text as it was written, with its indexes and triggers.
//!
//! Everything here only reads.

use sqlx::mysql::{MySqlDatabaseError, MySqlPool, MySqlRow};
use sqlx::postgres::PgPool;
use sqlx::sqlite::SqlitePool;
use sqlx::{AssertSqlSafe, Row as _};

use super::browse::{Dialect, TableRef, is_numeric};
use super::routines::{self, Object};
use super::{Failure, Flavor, Session};
use crate::editor::sql::{self, Kind, Token};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Structure {
    pub columns: Vec<ColumnDef>,
    pub indexes: Vec<Index>,
    pub foreign_keys: Vec<ForeignKey>,
    /// Foreign keys on other tables (or this one) that point at this table.
    pub referenced_by: Vec<Reference>,
    pub checks: Vec<Check>,
    pub triggers: Vec<Trigger>,
    /// The DDL, ready to copy or run.
    pub ddl: String,
    /// What each line of the DDL defines, line by line.
    pub lines: Vec<Vec<Item>>,
    /// Where the DDL comes from: "rebuilt from pg_catalog".
    pub source: &'static str,
    /// The database, as what's said about it names it: "MariaDB".
    pub server: &'static str,
    /// Facts for beside the switch: "312 kB on disk", "InnoDB".
    pub details: Vec<String>,
    /// SQLite: whether this connection enforces foreign keys.
    pub foreign_keys_enforced: Option<bool>,
    /// A view, which has a definition and no keys of its own.
    pub is_view: bool,
    /// Views that read this table, and the columns they use: a schema change
    /// may have to drop and recreate them, or be refused because of them.
    pub views: Vec<Dependent>,
    /// SQLite: the CREATE TABLE as written, which a rebuild edits.
    pub create_sql: Option<String>,
}

/// A view that reads a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Dependent {
    /// As SQL, quoted and qualified where need be.
    pub name: String,
    pub label: String,
    /// The table's columns it names.
    pub uses: Vec<String>,
    /// Its CREATE VIEW, to put it back (PostgreSQL and SQLite).
    pub definition: String,
    pub materialized: bool,
}

/// Something the lists show and DDL lines define.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Column(usize),
    Index(usize),
    ForeignKey(usize),
    Check(usize),
    Trigger(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnDef {
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
    /// Part of the primary key, which in SQLite may be the rowid and have no index.
    pub primary_key: bool,
    /// The default, as SQL.
    pub default: Option<String>,
    /// How the database fills it by itself, when it does.
    pub automatic: Option<&'static str>,
    pub comment: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexKind {
    PrimaryKey,
    /// Backs a UNIQUE constraint.
    UniqueKey,
    Index,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Index {
    pub name: String,
    /// As the index has them: "signed_up DESC", "lower(email)".
    pub columns: String,
    /// The plain columns it covers, in order.
    pub covers: Vec<String>,
    pub unique: bool,
    pub kind: IndexKind,
    /// "btree", "BTREE"; SQLite has only the one kind.
    pub method: Option<String>,
    /// Its CREATE INDEX, where the database keeps one (PostgreSQL, SQLite).
    pub definition: Option<String>,
    /// The rows it covers, when not all: "deleted_at IS NULL" (PostgreSQL and
    /// SQLite; MySQL has no such indexes).
    pub condition: Option<String>,
}

impl Index {
    /// Its columns as plain names, each with whether it's descending, when
    /// that's all it is: no expressions, prefixes or operator classes. Only an
    /// index like that is changed in the builder.
    pub fn plain_columns(&self) -> Option<Vec<(String, bool)>> {
        let parts: Vec<&str> = self.columns.split(", ").collect();
        if self.covers.is_empty() || parts.len() != self.covers.len() {
            return None;
        }
        parts
            .iter()
            .zip(&self.covers)
            .map(|(part, name)| {
                let (base, desc) = match part.strip_suffix(" DESC") {
                    Some(base) => (base, true),
                    None => (*part, false),
                };
                let base = base.trim();
                let unquoted = base.trim_matches(|c| c == '"' || c == '`');
                (unquoted == name).then(|| (name.clone(), desc))
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ForeignKey {
    /// SQLite's are unnamed unless written with CONSTRAINT.
    pub name: Option<String>,
    pub columns: Vec<String>,
    pub target: TableRef,
    /// The target as the tables list names it.
    pub target_label: String,
    pub target_columns: Vec<String>,
    pub on_update: String,
    pub on_delete: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reference {
    pub name: Option<String>,
    pub table: TableRef,
    pub label: String,
    /// Its columns that point here.
    pub columns: Vec<String>,
    /// This table's columns they point at, in the same order.
    pub refers_to: Vec<String>,
    /// What deleting a row here does to the rows pointing at it: "NO ACTION",
    /// "RESTRICT", "CASCADE", "SET NULL" or "SET DEFAULT".
    pub on_delete: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub name: Option<String>,
    pub expression: String,
    /// The column it's on, when it's about just one.
    pub column: Option<String>,
    /// MariaDB: written in its column's definition, named after it, so it
    /// can't be dropped or changed on its own (a JSON column's is one).
    pub in_column: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trigger {
    pub name: String,
    /// "BEFORE", "AFTER" or "INSTEAD OF".
    pub timing: String,
    /// "INSERT, UPDATE OF name"
    pub events: String,
    /// Fires for each row, not once per statement.
    pub each_row: bool,
    /// What it does: the function it runs (PostgreSQL), or its body, on one line.
    pub action: String,
    /// PostgreSQL: the function it runs, whose code isn't the table's.
    pub function: Option<Object>,
    pub enabled: bool,
    /// Its CREATE TRIGGER, to put it back after the table changes under it.
    pub definition: String,
    /// The table's columns it fires on or names in its code.
    pub uses: Vec<String>,
}

impl Structure {
    /// The DDL lines that define `item`, 0-based.
    pub fn lines_of(&self, item: Item) -> impl Iterator<Item = usize> + '_ {
        self.lines.iter().enumerate().filter(move |(_, items)| items.contains(&item)).map(|(i, _)| i)
    }
}

pub async fn structure(session: &Session, table: &TableRef) -> Result<Structure, Failure> {
    match session {
        Session::Postgres(pool) => postgres(pool, table).await,
        Session::Mysql(pool, flavor) => mysql(pool, *flavor, table).await,
        Session::Sqlite(pool) => sqlite(pool, table).await,
    }
}

/// DDL being written, line by line, each with what it defines.
#[derive(Default)]
struct Ddl(Vec<(String, Vec<Item>)>);

impl Ddl {
    fn add(&mut self, text: &str, items: &[Item]) {
        for line in text.split('\n') {
            self.0.push((line.trim_end_matches('\r').to_owned(), items.to_vec()));
        }
    }

    /// An empty line between statements, unless there's one already.
    fn gap(&mut self) {
        if self.0.last().is_some_and(|(text, _)| !text.is_empty()) {
            self.0.push((String::new(), Vec::new()));
        }
    }

    fn finish(mut self) -> (String, Vec<Vec<Item>>) {
        while self.0.last().is_some_and(|(text, _)| text.is_empty()) {
            self.0.pop();
        }
        let text = self.0.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join("\n");
        (text, self.0.into_iter().map(|(_, items)| items).collect())
    }
}

// ---------- PostgreSQL ----------

const PG_RELATION: &str = "\
    SELECT format('%I.%I', n.nspname, c.relname), c.relkind::text, c.relpersistence::text, \
           obj_description(c.oid, 'pg_class'), pg_size_pretty(pg_total_relation_size(c.oid)) \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.oid = $1::regclass";

const PG_COLUMNS: &str = "\
    SELECT a.attname::text, quote_ident(a.attname), format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, \
           pg_get_expr(d.adbin, d.adrelid), a.attidentity::text, a.attgenerated::text, \
           col_description(a.attrelid, a.attnum) \
    FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
    WHERE a.attrelid = $1::regclass AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum";

/// Keys, unique and exclusion constraints, checks and foreign keys, in the order
/// CREATE TABLE lists them. NOT NULL constraints (PostgreSQL 18) stay on their columns.
const PG_CONSTRAINTS: &str = "\
    SELECT c.conname::text, quote_ident(c.conname), c.contype::text, pg_get_constraintdef(c.oid), \
           ARRAY(SELECT a.attname::text FROM unnest(c.conkey) WITH ORDINALITY k(num, ord) \
                 JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.num ORDER BY k.ord), \
           ic.relname::text, fn.nspname::text, fc.relname::text, \
           ARRAY(SELECT a.attname::text FROM unnest(c.confkey) WITH ORDINALITY k(num, ord) \
                 JOIN pg_attribute a ON a.attrelid = c.confrelid AND a.attnum = k.num ORDER BY k.ord), \
           c.confupdtype::text, c.confdeltype::text \
    FROM pg_constraint c \
    LEFT JOIN pg_class ic ON ic.oid = c.conindid \
    LEFT JOIN pg_class fc ON fc.oid = c.confrelid \
    LEFT JOIN pg_namespace fn ON fn.oid = fc.relnamespace \
    WHERE c.conrelid = $1::regclass AND c.contype IN ('p', 'u', 'x', 'c', 'f') \
    ORDER BY position(c.contype::text IN 'puxcf'), c.conname";

const PG_INDEXES: &str = "\
    SELECT ic.relname::text, i.indisprimary, i.indisunique, am.amname::text, pg_get_indexdef(i.indexrelid), \
           ARRAY(SELECT a.attname::text FROM unnest(i.indkey::int2[]) WITH ORDINALITY k(num, ord) \
                 JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.num ORDER BY k.ord) \
    FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid JOIN pg_am am ON am.oid = ic.relam \
    WHERE i.indrelid = $1::regclass ORDER BY i.indisprimary DESC, ic.relname";

const PG_REFERENCED_BY: &str = "\
    SELECT c.conname::text, rn.nspname::text, r.relname::text, \
           ARRAY(SELECT a.attname::text FROM unnest(c.conkey) WITH ORDINALITY k(num, ord) \
                 JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.num ORDER BY k.ord), \
           ARRAY(SELECT a.attname::text FROM unnest(c.confkey) WITH ORDINALITY k(num, ord) \
                 JOIN pg_attribute a ON a.attrelid = c.confrelid AND a.attnum = k.num ORDER BY k.ord), \
           c.confdeltype::text \
    FROM pg_constraint c JOIN pg_class r ON r.oid = c.conrelid JOIN pg_namespace rn ON rn.oid = r.relnamespace \
    WHERE c.confrelid = $1::regclass AND c.contype = 'f' ORDER BY rn.nspname, r.relname, c.conname";

const PG_TRIGGERS: &str = "\
    SELECT t.tgname::text, pg_get_triggerdef(t.oid), t.tgenabled::text, t.tgtype::int4, \
           ARRAY(SELECT a.attname::text FROM unnest(t.tgattr::int2[]) WITH ORDINALITY k(num, ord) \
                 JOIN pg_attribute a ON a.attrelid = t.tgrelid AND a.attnum = k.num ORDER BY k.ord), \
           format('%I.%I()', pn.nspname, p.proname), pg_get_functiondef(p.oid), \
           pn.nspname::text, p.proname::text, p.oid::bigint \
    FROM pg_trigger t JOIN pg_proc p ON p.oid = t.tgfoid JOIN pg_namespace pn ON pn.oid = p.pronamespace \
    WHERE t.tgrelid = $1::regclass AND NOT t.tgisinternal ORDER BY t.tgname";

/// Views (and materialized views) whose rules read the table, with the columns they use.
const PG_VIEWS: &str = "\
    SELECT format('%I.%I', vn.nspname, v.relname), vn.nspname::text, v.relname::text, v.relkind::text, \
           pg_get_viewdef(v.oid, true), \
           ARRAY(SELECT DISTINCT a.attname::text FROM pg_depend d JOIN pg_attribute a \
                   ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid \
                 WHERE d.classid = 'pg_rewrite'::regclass AND d.objid = r.oid \
                   AND d.refobjid = $1::regclass AND d.refobjsubid > 0 ORDER BY 1) \
    FROM pg_rewrite r JOIN pg_class v ON v.oid = r.ev_class JOIN pg_namespace vn ON vn.oid = v.relnamespace \
    WHERE v.oid <> $1::regclass AND v.relkind IN ('v', 'm') AND r.oid IN \
          (SELECT objid FROM pg_depend WHERE classid = 'pg_rewrite'::regclass AND refobjid = $1::regclass) \
    ORDER BY 1";

type PgColumn = (String, String, String, bool, Option<String>, String, String, Option<String>);
type PgTrigger = (String, String, String, i32, Vec<String>, String, String, String, String, i64);
type PgReference = (String, String, String, Vec<String>, Vec<String>, String);
type MysqlIndex = (String, i64, Option<String>, Option<String>, String, Option<i64>, Option<String>);
type PgConstraint = (
    String,
    String,
    String,
    String,
    Vec<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Vec<String>,
    String,
    String,
);

async fn postgres(pool: &PgPool, table: &TableRef) -> Result<Structure, Failure> {
    let name = Dialect::Postgres.qualified(table);
    let (relation, kind, persistence, comment, size): (String, String, String, Option<String>, String) =
        sqlx::query_as(PG_RELATION).bind(&name).fetch_one(pool).await.map_err(failed)?;
    let raw_columns: Vec<PgColumn> =
        sqlx::query_as(PG_COLUMNS).bind(&name).fetch_all(pool).await.map_err(failed)?;
    let raw_triggers: Vec<PgTrigger> =
        sqlx::query_as(PG_TRIGGERS).bind(&name).fetch_all(pool).await.map_err(failed)?;
    // A view has none of these.
    let raw_constraints: Vec<PgConstraint> =
        sqlx::query_as(PG_CONSTRAINTS).bind(&name).fetch_all(pool).await.map_err(failed)?;
    let label = |nsp: &str, rel: &str| if nsp == "public" { rel.to_owned() } else { format!("{nsp}.{rel}") };
    let primary: Vec<&String> = raw_constraints.iter().filter(|c| c.2 == "p").flat_map(|c| &c.4).collect();

    let columns: Vec<ColumnDef> = raw_columns
        .iter()
        .map(|(name, _, type_name, nullable, default, identity, generated, comment)| ColumnDef {
            name: name.clone(),
            type_name: type_name.clone(),
            nullable: *nullable,
            primary_key: primary.contains(&name),
            default: if identity.is_empty() && generated.is_empty() { default.clone() } else { None },
            automatic: if !identity.is_empty() {
                Some("identity")
            } else if !generated.is_empty() {
                Some("generated")
            } else {
                None
            },
            comment: comment.clone(),
        })
        .collect();
    let column_at = |name: &str| columns.iter().position(|c| c.name == name);

    let mut triggers = Vec::new();
    let mut trigger_sql = Vec::new();
    for (name, def, enabled, kind, of, function, function_sql, schema, proname, oid) in raw_triggers {
        let (timing, events) = pg_trigger_kind(kind, &of);
        let mut uses = of.clone();
        for name in names_used(&function_sql, Dialect::Postgres, &columns) {
            if !uses.contains(&name) {
                uses.push(name);
            }
        }
        triggers.push(Trigger {
            name,
            timing,
            events,
            each_row: kind & 1 != 0,
            action: format!("runs {function}"),
            function: Some(Object::postgres(routines::Kind::Function, schema, proname, oid)),
            enabled: enabled != "D",
            definition: def.clone(),
            uses,
        });
        trigger_sql.push(def);
    }

    let mut ddl = Ddl::default();
    if kind == "v" || kind == "m" {
        let def: String = sqlx::query_scalar("SELECT pg_get_viewdef($1::regclass, true)")
            .bind(&name)
            .fetch_one(pool)
            .await
            .map_err(failed)?;
        let what = if kind == "m" { "MATERIALIZED VIEW" } else { "VIEW" };
        ddl.add(&format!("CREATE {what} {relation} AS"), &[]);
        ddl.add(def.trim_end(), &[]);
        let structure = Structure {
            columns,
            triggers,
            source: "from pg_get_viewdef",
            server: "PostgreSQL",
            is_view: true,
            ..Default::default()
        };
        return Ok(finish_pg(structure, ddl, &relation, comment, &trigger_sql, size));
    }

    let raw_indexes: Vec<(String, bool, bool, String, String, Vec<String>)> =
        sqlx::query_as(PG_INDEXES).bind(&name).fetch_all(pool).await.map_err(failed)?;
    let raw_refs: Vec<PgReference> =
        sqlx::query_as(PG_REFERENCED_BY).bind(&name).fetch_all(pool).await.map_err(failed)?;

    let backing: Vec<(&str, &str)> = raw_constraints
        .iter()
        .filter_map(|c| {
            c.5.as_deref().filter(|_| matches!(c.2.as_str(), "p" | "u" | "x")).map(|i| (i, c.2.as_str()))
        })
        .collect();
    let indexes: Vec<Index> = raw_indexes
        .iter()
        .map(|(name, primary, unique, method, def, covers)| Index {
            name: name.clone(),
            columns: index_columns(def).unwrap_or_else(|| covers.join(", ")),
            covers: covers.clone(),
            unique: *unique,
            kind: if *primary {
                IndexKind::PrimaryKey
            } else if backing.iter().any(|(i, kind)| i == name && *kind == "u") {
                IndexKind::UniqueKey
            } else {
                IndexKind::Index
            },
            method: Some(method.clone()),
            definition: Some(def.clone()),
            condition: index_condition(def),
        })
        .collect();

    let mut checks = Vec::new();
    let mut foreign_keys = Vec::new();
    // Each item inside CREATE TABLE, as its lines and what they define.
    let mut items: Vec<(String, Vec<Item>)> = raw_columns
        .iter()
        .enumerate()
        .map(|(i, (_, quoted, type_name, nullable, default, identity, generated, _))| {
            let mut line = format!("    {quoted} {type_name}");
            match (identity.as_str(), generated.as_str(), default) {
                ("a", _, _) => line.push_str(" GENERATED ALWAYS AS IDENTITY"),
                ("d", _, _) => line.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
                (_, "s", Some(expr)) => line.push_str(&format!(" GENERATED ALWAYS AS ({expr}) STORED")),
                (_, "v", Some(expr)) => line.push_str(&format!(" GENERATED ALWAYS AS ({expr}) VIRTUAL")),
                (_, _, Some(expr)) => line.push_str(&format!(" DEFAULT {expr}")),
                _ => {}
            }
            if !nullable && identity.is_empty() {
                line.push_str(" NOT NULL");
            }
            (line, vec![Item::Column(i)])
        })
        .collect();
    for (name, quoted, kind, def, keys, index, fk_schema, fk_table, fk_keys, on_update, on_delete) in
        &raw_constraints
    {
        let mut defines = Vec::new();
        match kind.as_str() {
            "p" | "u" | "x" => {
                if let Some(i) = index.as_ref().and_then(|ix| indexes.iter().position(|x| &x.name == ix)) {
                    defines.push(Item::Index(i));
                }
                if let [only] = keys.as_slice() {
                    defines.extend(column_at(only).map(Item::Column));
                }
            }
            "c" => {
                defines.push(Item::Check(checks.len()));
                checks.push(Check {
                    name: Some(name.clone()),
                    expression: def.strip_prefix("CHECK ").unwrap_or(def).to_owned(),
                    column: if let [only] = keys.as_slice() { Some(only.clone()) } else { None },
                    in_column: false,
                });
            }
            _ => {
                defines.push(Item::ForeignKey(foreign_keys.len()));
                let (nsp, rel) =
                    (fk_schema.clone().unwrap_or_default(), fk_table.clone().unwrap_or_default());
                foreign_keys.push(ForeignKey {
                    name: Some(name.clone()),
                    columns: keys.clone(),
                    target_label: label(&nsp, &rel),
                    target: TableRef { schema: Some(nsp), name: rel, is_view: false },
                    target_columns: fk_keys.clone(),
                    on_update: pg_action(on_update),
                    on_delete: pg_action(on_delete),
                });
            }
        }
        items.push((format!("    CONSTRAINT {quoted} {def}"), defines));
    }
    let unlogged = if persistence == "u" { "UNLOGGED " } else { "" };
    ddl.add(&format!("CREATE {unlogged}TABLE {relation} ("), &[]);
    let last = items.len().saturating_sub(1);
    for (i, (line, defines)) in items.iter().enumerate() {
        ddl.add(&format!("{line}{}", if i < last { "," } else { "" }), defines);
    }
    ddl.add(");", &[]);
    // Indexes behind a constraint come with it; the others are their own statement.
    let own: Vec<(usize, &String)> = raw_indexes
        .iter()
        .enumerate()
        .filter(|(_, ix)| !backing.iter().any(|(name, _)| ix.0 == *name))
        .map(|(i, ix)| (i, &ix.4))
        .collect();
    if !own.is_empty() {
        ddl.gap();
    }
    for (i, def) in own {
        ddl.add(&format!("{def};"), &[Item::Index(i)]);
    }
    let commented: Vec<(usize, &String, &String)> = raw_columns
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.7.as_ref().map(|comment| (i, &c.1, comment)))
        .collect();
    if !commented.is_empty() {
        ddl.gap();
    }
    for (i, quoted, comment) in commented {
        ddl.add(
            &format!("COMMENT ON COLUMN {relation}.{quoted} IS {};", literal(comment)),
            &[Item::Column(i)],
        );
    }

    let referenced_by =
        group_references(raw_refs.into_iter().map(|(name, nsp, rel, cols, to, rule)| Reference {
            name: Some(name),
            label: label(&nsp, &rel),
            table: TableRef { schema: Some(nsp), name: rel, is_view: false },
            columns: cols,
            refers_to: to,
            on_delete: pg_action(&rule),
        }));
    let raw_views: Vec<(String, String, String, String, String, Vec<String>)> =
        sqlx::query_as(PG_VIEWS).bind(&name).fetch_all(pool).await.map_err(failed)?;
    let views = raw_views
        .into_iter()
        .map(|(quoted, nsp, rel, kind, def, uses)| {
            let what = if kind == "m" { "MATERIALIZED VIEW" } else { "VIEW" };
            Dependent {
                definition: format!("CREATE {what} {quoted} AS\n{}", def.trim_end().trim_end_matches(';')),
                name: quoted,
                label: label(&nsp, &rel),
                uses,
                materialized: kind == "m",
            }
        })
        .collect();
    let structure = Structure {
        columns,
        indexes,
        foreign_keys,
        referenced_by,
        checks,
        triggers,
        views,
        source: "rebuilt from pg_catalog",
        server: "PostgreSQL",
        ..Default::default()
    };
    Ok(finish_pg(structure, ddl, &relation, comment, &trigger_sql, size))
}

/// Adds the table's comment and triggers, and finishes.
fn finish_pg(
    mut s: Structure,
    mut ddl: Ddl,
    relation: &str,
    comment: Option<String>,
    triggers: &[String],
    size: String,
) -> Structure {
    if let Some(comment) = comment {
        ddl.gap();
        let what = if s.is_view { "VIEW" } else { "TABLE" };
        ddl.add(&format!("COMMENT ON {what} {relation} IS {};", literal(&comment)), &[]);
    }
    if !triggers.is_empty() {
        ddl.gap();
    }
    for (i, def) in triggers.iter().enumerate() {
        ddl.add(&format!("{def};"), &[Item::Trigger(i)]);
    }
    (s.ddl, s.lines) = ddl.finish();
    // A view keeps no rows of its own; a materialized view does, but it's listed as a view.
    if !s.is_view {
        s.details = vec![format!("{size} on disk")];
    }
    s
}

/// When a trigger fires, and on what, from its `tgtype` bits and UPDATE OF columns.
fn pg_trigger_kind(kind: i32, of: &[String]) -> (String, String) {
    let timing = if kind & 64 != 0 {
        "INSTEAD OF"
    } else if kind & 2 != 0 {
        "BEFORE"
    } else {
        "AFTER"
    };
    let mut events = Vec::new();
    if kind & 4 != 0 {
        events.push("INSERT".to_owned());
    }
    if kind & 16 != 0 {
        events.push(if of.is_empty() { "UPDATE".to_owned() } else { format!("UPDATE OF {}", of.join(", ")) });
    }
    if kind & 8 != 0 {
        events.push("DELETE".to_owned());
    }
    if kind & 32 != 0 {
        events.push("TRUNCATE".to_owned());
    }
    (timing.to_owned(), events.join(", "))
}

fn pg_action(code: &str) -> String {
    match code {
        "r" => "RESTRICT",
        "c" => "CASCADE",
        "n" => "SET NULL",
        "d" => "SET DEFAULT",
        _ => "NO ACTION",
    }
    .to_owned()
}

/// The columns part of a CREATE INDEX: what's in the brackets after USING.
fn index_columns(def: &str) -> Option<String> {
    let after = &def[def.find(" USING ")?..];
    let open = after.find('(')?;
    let mut depth = 0;
    for (i, c) in after[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(after[open + 1..open + i].to_owned());
                }
            }
            _ => {}
        }
    }
    None
}

/// A partial index's condition, from its CREATE INDEX as PostgreSQL or SQLite
/// keeps it: what follows WHERE after the columns' brackets, without the one
/// pair of brackets PostgreSQL puts round it.
pub fn index_condition(def: &str) -> Option<String> {
    let on = def.to_ascii_uppercase().find(" ON ")?;
    let open = on + def[on..].find('(')?;
    let mut depth = 0;
    let mut close = None;
    for (i, c) in def[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let rest = def[close? + 1..].trim();
    let word = rest.get(..6).filter(|w| w.eq_ignore_ascii_case("WHERE "))?;
    let condition = rest[word.len()..].trim().trim_end_matches(';').trim();
    Some(unwrapped(condition).to_owned()).filter(|c| !c.is_empty())
}

/// `(x > 0)` as `x > 0`, when the brackets hold all of it.
fn unwrapped(text: &str) -> &str {
    let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) else { return text };
    let mut depth = 0;
    for c in inner.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return text,
            ')' => depth -= 1,
            _ => {}
        }
    }
    if depth == 0 { inner } else { text }
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

// ---------- MySQL ----------

const MYSQL_COLUMNS: &str = "\
    SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR), CAST(is_nullable AS CHAR), \
           CAST(column_default AS CHAR), CAST(extra AS CHAR), CAST(column_comment AS CHAR) \
    FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position";

const MYSQL_INDEXES: &str = "\
    SELECT CAST(index_name AS CHAR), CAST(non_unique AS SIGNED), CAST(column_name AS CHAR), \
           CAST(collation AS CHAR), CAST(index_type AS CHAR), CAST(sub_part AS SIGNED), CAST(expression AS CHAR) \
    FROM information_schema.statistics WHERE table_schema = ? AND table_name = ? \
    ORDER BY index_name <> 'PRIMARY', index_name, seq_in_index";

/// MariaDB indexes no expressions, so it has no column for one.
fn mysql_indexes(flavor: Flavor) -> String {
    match flavor {
        Flavor::Mysql => MYSQL_INDEXES.to_owned(),
        Flavor::Mariadb => MYSQL_INDEXES.replace("CAST(expression AS CHAR)", "CAST(NULL AS CHAR)"),
    }
}

const MYSQL_FOREIGN_KEYS: &str = "\
    SELECT CAST(k.constraint_name AS CHAR), CAST(k.column_name AS CHAR), \
           CAST(k.referenced_table_schema AS CHAR), CAST(k.referenced_table_name AS CHAR), \
           CAST(k.referenced_column_name AS CHAR), CAST(r.update_rule AS CHAR), CAST(r.delete_rule AS CHAR) \
    FROM information_schema.key_column_usage k JOIN information_schema.referential_constraints r \
      ON r.constraint_schema = k.constraint_schema AND r.constraint_name = k.constraint_name \
     AND r.table_name = k.table_name \
    WHERE k.table_schema = ? AND k.table_name = ? AND k.referenced_table_name IS NOT NULL \
    ORDER BY k.constraint_name, k.ordinal_position";

const MYSQL_REFERENCED_BY: &str = "\
    SELECT CAST(k.constraint_name AS CHAR), CAST(k.table_schema AS CHAR), CAST(k.table_name AS CHAR), \
           CAST(k.column_name AS CHAR), CAST(k.referenced_column_name AS CHAR), CAST(r.delete_rule AS CHAR) \
    FROM information_schema.key_column_usage k JOIN information_schema.referential_constraints r \
      ON r.constraint_schema = k.constraint_schema AND r.constraint_name = k.constraint_name \
     AND r.table_name = k.table_name \
    WHERE k.referenced_table_schema = ? AND k.referenced_table_name = ? \
    ORDER BY k.table_schema, k.table_name, k.constraint_name, k.ordinal_position";

const MYSQL_CHECKS: &str = "\
    SELECT CAST(c.constraint_name AS CHAR), CAST(c.check_clause AS CHAR), 'Table' \
    FROM information_schema.table_constraints t JOIN information_schema.check_constraints c \
      ON c.constraint_schema = t.constraint_schema AND c.constraint_name = t.constraint_name \
    WHERE t.table_schema = ? AND t.table_name = ? AND t.constraint_type = 'CHECK' ORDER BY c.constraint_name";

/// MariaDB's names are only the table's own (a column's check is named after
/// it), and its catalog says which table each is on, and whether a column's.
const MARIADB_CHECKS: &str = "\
    SELECT CAST(constraint_name AS CHAR), CAST(check_clause AS CHAR), CAST(level AS CHAR) \
    FROM information_schema.check_constraints WHERE constraint_schema = ? AND table_name = ? \
    ORDER BY constraint_name";

const MYSQL_TRIGGERS: &str = "\
    SELECT CAST(trigger_name AS CHAR), CAST(action_timing AS CHAR), CAST(event_manipulation AS CHAR), \
           CAST(action_statement AS CHAR), CAST(definer AS CHAR), CAST(action_orientation AS CHAR) \
    FROM information_schema.triggers WHERE event_object_schema = ? AND event_object_table = ? \
    ORDER BY action_timing, event_manipulation, action_order";

/// Views that read the table (MySQL 8.0.13 and later), with their SQL.
const MYSQL_VIEWS: &str = "\
    SELECT CAST(u.view_schema AS CHAR), CAST(u.view_name AS CHAR), CAST(v.view_definition AS CHAR) \
    FROM information_schema.view_table_usage u JOIN information_schema.views v \
      ON v.table_schema = u.view_schema AND v.table_name = u.view_name \
    WHERE u.table_schema = ? AND u.table_name = ? ORDER BY 1, 2";

/// MariaDB has no VIEW_TABLE_USAGE, but keeps each view's SQL with every
/// table named in full: `shop`.`customers`. The name is passed so.
const MARIADB_VIEWS: &str = "\
    SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(view_definition AS CHAR) \
    FROM information_schema.views WHERE INSTR(view_definition, ?) > 0 ORDER BY 1, 2";

const MYSQL_TABLE: &str = "\
    SELECT CAST(engine AS CHAR), CAST(table_collation AS CHAR), CAST(data_length + index_length AS UNSIGNED) \
    FROM information_schema.tables WHERE table_schema = ? AND table_name = ?";

async fn mysql(pool: &MySqlPool, flavor: Flavor, table: &TableRef) -> Result<Structure, Failure> {
    let schema = table.schema.clone().unwrap_or_default();
    let name = table.name.clone();
    let show = if table.is_view { "SHOW CREATE VIEW" } else { "SHOW CREATE TABLE" };
    let row = sqlx::query(AssertSqlSafe(format!("{show} {}", Dialect::Mysql.qualified(table))))
        .fetch_one(pool)
        .await
        .map_err(failed)?;
    let create = text_at(&row, 1)?;
    let raw_columns: Vec<(String, String, String, Option<String>, String, String)> =
        sqlx::query_as(MYSQL_COLUMNS).bind(&schema).bind(&name).fetch_all(pool).await.map_err(failed)?;
    let raw_triggers: Vec<(String, String, String, String, String, String)> =
        sqlx::query_as(MYSQL_TRIGGERS).bind(&schema).bind(&name).fetch_all(pool).await.map_err(failed)?;
    let label = |nsp: &str, rel: &str| if nsp == schema { rel.to_owned() } else { format!("{nsp}.{rel}") };

    let columns: Vec<ColumnDef> = raw_columns
        .into_iter()
        .map(|(name, type_name, nullable, default, extra, comment)| {
            let expression = extra.contains("DEFAULT_GENERATED");
            ColumnDef {
                primary_key: false,
                default: match flavor {
                    // A literal default is listed bare; quote it unless it's a number.
                    Flavor::Mysql => default.map(|d| {
                        if expression || is_numeric(&type_name) || d == "NULL" { d } else { literal(&d) }
                    }),
                    // MariaDB lists it as SQL already, and no default as NULL, as MySQL's NULL is.
                    Flavor::Mariadb => default.filter(|d| d != "NULL"),
                },
                automatic: if extra.contains("auto_increment") {
                    Some("auto increment")
                } else if extra.contains("GENERATED") && !expression {
                    Some("generated")
                } else {
                    None
                },
                nullable: nullable == "YES",
                comment: Some(comment).filter(|c| !c.is_empty()),
                name,
                type_name,
            }
        })
        .collect();
    let q = |s: &str| Dialect::Mysql.quote(s);
    let triggers: Vec<Trigger> = raw_triggers
        .iter()
        .map(|(trigger, timing, event, body, definer, orientation)| {
            let definer = match definer.rsplit_once('@') {
                Some((user, host)) => format!("{}@{}", q(user), q(host)),
                None => q(definer),
            };
            Trigger {
                name: trigger.clone(),
                timing: timing.clone(),
                events: event.clone(),
                each_row: orientation == "ROW",
                action: one_line(body),
                function: None,
                enabled: true,
                definition: format!(
                    "CREATE DEFINER={definer} TRIGGER {} {timing} {event} ON {} FOR EACH ROW {body}",
                    q(trigger),
                    q(&name)
                ),
                uses: names_used(body, Dialect::Mysql, &columns),
            }
        })
        .collect();
    let mut structure = Structure {
        columns,
        triggers,
        source: "from SHOW CREATE TABLE",
        server: flavor.name(),
        is_view: table.is_view,
        ..Default::default()
    };

    if !table.is_view {
        let raw_indexes: Vec<MysqlIndex> = sqlx::query_as(AssertSqlSafe(mysql_indexes(flavor)))
            .bind(&schema)
            .bind(&name)
            .fetch_all(pool)
            .await
            .map_err(failed)?;
        let raw_fks: Vec<(String, String, String, String, String, String, String)> =
            sqlx::query_as(MYSQL_FOREIGN_KEYS)
                .bind(&schema)
                .bind(&name)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
        let raw_refs: Vec<(String, String, String, String, String, String)> =
            sqlx::query_as(MYSQL_REFERENCED_BY)
                .bind(&schema)
                .bind(&name)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
        let checks = if flavor == Flavor::Mariadb { MARIADB_CHECKS } else { MYSQL_CHECKS };
        let raw_checks: Vec<(String, String, String)> =
            sqlx::query_as(checks).bind(&schema).bind(&name).fetch_all(pool).await.map_err(failed)?;
        let about: Option<(Option<String>, Option<String>, Option<u64>)> = sqlx::query_as(MYSQL_TABLE)
            .bind(&schema)
            .bind(&name)
            .fetch_optional(pool)
            .await
            .map_err(failed)?;

        for (index, non_unique, column, collation, method, prefix, expression) in raw_indexes {
            let part = match (column.clone(), expression) {
                (Some(c), _) => match prefix {
                    Some(n) => format!("{c}({n})"),
                    None => c,
                },
                (None, Some(e)) => format!("({e})"),
                (None, None) => "?".to_owned(),
            };
            let part = if collation.as_deref() == Some("D") { format!("{part} DESC") } else { part };
            match structure.indexes.last_mut() {
                Some(last) if last.name == index => {
                    last.columns = format!("{}, {part}", last.columns);
                    last.covers.extend(column);
                }
                _ => structure.indexes.push(Index {
                    kind: if index == "PRIMARY" {
                        IndexKind::PrimaryKey
                    } else if non_unique == 0 {
                        IndexKind::UniqueKey
                    } else {
                        IndexKind::Index
                    },
                    name: index,
                    columns: part,
                    covers: column.into_iter().collect(),
                    unique: non_unique == 0,
                    method: Some(method),
                    definition: None,
                    condition: None,
                }),
            }
        }
        for (constraint, column, nsp, rel, target_column, on_update, on_delete) in raw_fks {
            match structure.foreign_keys.last_mut() {
                Some(last) if last.name.as_deref() == Some(&constraint) => {
                    last.columns.push(column);
                    last.target_columns.push(target_column);
                }
                _ => structure.foreign_keys.push(ForeignKey {
                    name: Some(constraint),
                    columns: vec![column],
                    target_label: label(&nsp, &rel),
                    target: TableRef { schema: Some(nsp), name: rel, is_view: false },
                    target_columns: vec![target_column],
                    on_update,
                    on_delete,
                }),
            }
        }
        let primary: Vec<String> = structure
            .indexes
            .iter()
            .filter(|i| i.kind == IndexKind::PrimaryKey)
            .flat_map(|i| i.covers.clone())
            .collect();
        for c in structure.columns.iter_mut().filter(|c| primary.contains(&c.name)) {
            c.primary_key = true;
        }
        structure.referenced_by =
            group_references(raw_refs.into_iter().map(|(constraint, nsp, rel, column, to, rule)| {
                Reference {
                    name: Some(constraint),
                    label: label(&nsp, &rel),
                    table: TableRef { schema: Some(nsp), name: rel, is_view: false },
                    columns: vec![column],
                    refers_to: vec![to],
                    on_delete: rule,
                }
            }));
        structure.checks = raw_checks
            .into_iter()
            .map(|(constraint, clause, level)| {
                let named: Vec<&str> = clause.split('`').skip(1).step_by(2).collect();
                let column =
                    named.first().filter(|first| named.iter().all(|n| n == *first)).map(|c| (*c).to_owned());
                Check { name: Some(constraint), expression: clause, column, in_column: level == "Column" }
            })
            .collect();
        if let Some((engine, collation, bytes)) = about {
            structure.details = [engine, collation, bytes.map(size)].into_iter().flatten().collect();
        }
        // VIEW_TABLE_USAGE came with MySQL 8.0.13; before it, views go unseen.
        // Any other failure is reported, so a query gone wrong can't hide them.
        let found = match flavor {
            Flavor::Mysql => sqlx::query_as(MYSQL_VIEWS).bind(&schema).bind(&name).fetch_all(pool).await,
            Flavor::Mariadb => {
                sqlx::query_as(MARIADB_VIEWS)
                    .bind(format!("{}.{}", q(&schema), q(&name)))
                    .fetch_all(pool)
                    .await
            }
        };
        let views: Vec<(String, String, String)> = match found {
            Err(e) if unknown_table(&e) => Vec::new(),
            result => result.map_err(failed)?,
        };
        structure.views = views
            .into_iter()
            .map(|(nsp, view, sql)| Dependent {
                name: format!("{}.{}", q(&nsp), q(&view)),
                label: label(&nsp, &view),
                uses: names_used(&sql, Dialect::Mysql, &structure.columns),
                definition: String::new(),
                materialized: false,
            })
            .collect();
    } else {
        structure.source = "from SHOW CREATE VIEW";
    }

    let mut ddl = Ddl::default();
    let create = create.replace("\r\n", "\n");
    let last = create.lines().count().saturating_sub(1);
    for (i, line) in create.lines().enumerate() {
        let items = mysql_line(line, &structure);
        ddl.add(&format!("{line}{}", if i == last { ";" } else { "" }), &items);
    }
    if !structure.triggers.is_empty() {
        ddl.gap();
    }
    for (i, trigger) in structure.triggers.iter().enumerate() {
        ddl.add(&format!("{};", trigger.definition), &[Item::Trigger(i)]);
    }
    (structure.ddl, structure.lines) = ddl.finish();
    Ok(structure)
}

/// What a line of SHOW CREATE TABLE defines: a column, a key, a foreign key
/// or a check, by the name it starts with.
fn mysql_line(line: &str, s: &Structure) -> Vec<Item> {
    let line = line.trim_start();
    let column = |name: &str| s.columns.iter().position(|c| c.name == name).map(Item::Column);
    let index = |name: &str| s.indexes.iter().position(|i| i.name == name).map(Item::Index);
    if line.starts_with('`') {
        let Some(name) = backticked(line) else { return Vec::new() };
        // MariaDB writes a column's own check in its line.
        let check = s.checks.iter().position(|k| k.in_column && k.name.as_deref() == Some(name.as_str()));
        return column(&name).into_iter().chain(check.map(Item::Check)).collect();
    }
    let found = if line.starts_with("PRIMARY KEY") {
        index("PRIMARY")
    } else if let Some(rest) =
        ["UNIQUE KEY ", "KEY ", "FULLTEXT KEY ", "SPATIAL KEY "].iter().find_map(|k| line.strip_prefix(k))
    {
        backticked(rest).and_then(|name| index(&name))
    } else if let Some(rest) = line.strip_prefix("CONSTRAINT ") {
        let name = backticked(rest);
        let fk = s.foreign_keys.iter().position(|k| k.name == name).map(Item::ForeignKey);
        fk.or_else(|| s.checks.iter().position(|k| k.name == name).map(Item::Check))
    } else {
        None
    };
    found.into_iter().collect()
}

/// The name at the start of `text`, written `like``this`.
fn backticked(text: &str) -> Option<String> {
    let mut chars = text.strip_prefix('`')?.chars().peekable();
    let mut name = String::new();
    while let Some(c) = chars.next() {
        if c == '`' {
            if chars.peek() == Some(&'`') {
                chars.next();
            } else {
                return Some(name);
            }
        }
        name.push(c);
    }
    None
}

/// SHOW CREATE's text, which some servers send as binary.
fn text_at(row: &MySqlRow, i: usize) -> Result<String, Failure> {
    row.try_get::<String, _>(i)
        .or_else(|_| row.try_get::<Vec<u8>, _>(i).map(|b| String::from_utf8_lossy(&b).into_owned()))
        .map_err(failed)
}

/// 48 kB, 1.2 MB, as pg_size_pretty puts it.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
    if bytes < 10 * 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 10.0 * 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{} {}", value.round() as u64, UNITS[unit])
}

// ---------- SQLite ----------

async fn sqlite(pool: &SqlitePool, table: &TableRef) -> Result<Structure, Failure> {
    let name = &table.name;
    let create: String =
        sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE name = ?1 AND type IN ('table', 'view')")
            .bind(name)
            .fetch_one(pool)
            .await
            .map_err(failed)?;
    let raw_columns: Vec<(String, String, i64, Option<String>, i64, i64)> = sqlx::query_as(
        "SELECT name, type, \"notnull\", dflt_value, pk, hidden FROM pragma_table_xinfo(?1) ORDER BY cid",
    )
    .bind(name)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let raw_triggers: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, sql FROM sqlite_schema WHERE type = 'trigger' AND tbl_name = ?1 ORDER BY name",
    )
    .bind(name)
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    let mut s = Structure {
        columns: raw_columns
            .into_iter()
            .filter(|c| c.5 != 1)
            .map(|(name, type_name, not_null, default, pk, hidden)| ColumnDef {
                name,
                type_name,
                nullable: not_null == 0 && pk == 0,
                primary_key: pk > 0,
                default,
                automatic: (hidden >= 2).then_some("generated"),
                comment: None,
            })
            .collect(),
        source: "as written, from sqlite_schema",
        server: "SQLite",
        is_view: table.is_view,
        ..Default::default()
    };
    s.triggers = raw_triggers.iter().map(|(name, sql)| sqlite_trigger(name, sql, &s.columns)).collect();

    let mut index_sql = Vec::new();
    if !table.is_view {
        let enforced: i64 = sqlx::query_scalar("SELECT foreign_keys FROM pragma_foreign_keys")
            .fetch_one(pool)
            .await
            .map_err(failed)?;
        s.foreign_keys_enforced = Some(enforced == 1);
        let listed: Vec<(String, i64, String)> =
            sqlx::query_as("SELECT name, \"unique\", origin FROM pragma_index_list(?1)")
                .bind(name)
                .fetch_all(pool)
                .await
                .map_err(failed)?;
        for (index, unique, origin) in listed {
            let parts: Vec<(Option<String>, i64)> = sqlx::query_as(
                "SELECT name, \"desc\" FROM pragma_index_xinfo(?1) WHERE key = 1 ORDER BY seqno",
            )
            .bind(&index)
            .fetch_all(pool)
            .await
            .map_err(failed)?;
            let columns = parts
                .iter()
                .map(|(c, desc)| {
                    let c = c.clone().unwrap_or_else(|| "(expression)".into());
                    if *desc == 1 { format!("{c} DESC") } else { c }
                })
                .collect::<Vec<_>>()
                .join(", ");
            s.indexes.push(Index {
                name: index,
                columns,
                covers: parts.into_iter().filter_map(|(c, _)| c).collect(),
                unique: unique == 1,
                kind: match origin.as_str() {
                    "pk" => IndexKind::PrimaryKey,
                    "u" => IndexKind::UniqueKey,
                    _ => IndexKind::Index,
                },
                method: None,
                definition: None,
                condition: None,
            });
        }
        s.indexes.sort_by(|a, b| {
            (a.kind != IndexKind::PrimaryKey, &a.name).cmp(&(b.kind != IndexKind::PrimaryKey, &b.name))
        });
        index_sql = sqlx::query_as::<_, (String, String)>(
            "SELECT name, sql FROM sqlite_schema WHERE type = 'index' AND tbl_name = ?1 AND sql IS NOT NULL ORDER BY name",
        )
        .bind(name)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        for (index, sql) in &index_sql {
            if let Some(found) = s.indexes.iter_mut().find(|i| &i.name == index) {
                found.definition = Some(sql.clone());
                found.condition = index_condition(sql);
            }
        }
        // Views name their tables only in their SQL.
        let all_views: Vec<(String, String)> =
            sqlx::query_as("SELECT name, sql FROM sqlite_schema WHERE type = 'view' ORDER BY name")
                .fetch_all(pool)
                .await
                .map_err(failed)?;
        for (view, sql) in all_views {
            if view.eq_ignore_ascii_case(name) || !names_table(&sql, name) {
                continue;
            }
            s.views.push(Dependent {
                name: Dialect::Sqlite.quote(&view),
                label: view,
                uses: names_used(&sql, Dialect::Sqlite, &s.columns),
                definition: sql,
                materialized: false,
            });
        }

        let raw_fks: Vec<(i64, String, String, Option<String>, String, String)> = sqlx::query_as(
            "SELECT id, \"table\", \"from\", \"to\", on_update, on_delete FROM pragma_foreign_key_list(?1) ORDER BY id, seq",
        )
        .bind(name)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let mut ids = Vec::new();
        for (id, target, from, to, on_update, on_delete) in raw_fks {
            match ids.iter().position(|i| *i == id) {
                Some(k) => {
                    let fk: &mut ForeignKey = &mut s.foreign_keys[k];
                    fk.columns.push(from);
                    fk.target_columns.extend(to);
                }
                None => {
                    ids.push(id);
                    s.foreign_keys.push(ForeignKey {
                        name: None,
                        columns: vec![from],
                        target_label: target.clone(),
                        target: TableRef { schema: None, name: target, is_view: false },
                        target_columns: to.into_iter().collect(),
                        on_update,
                        on_delete,
                    });
                }
            }
        }
        // SQLite numbers keys from the last one written; list them as written.
        s.foreign_keys.reverse();
        // A key written without its target's columns points at that table's primary key.
        for fk in &mut s.foreign_keys {
            if fk.target_columns.is_empty() {
                fk.target_columns =
                    sqlx::query_scalar("SELECT name FROM pragma_table_info(?1) WHERE pk > 0 ORDER BY pk")
                        .bind(&fk.target.name)
                        .fetch_all(pool)
                        .await
                        .map_err(failed)?;
            }
        }
        let raw_refs: Vec<(String, i64, String, Option<String>, String)> = sqlx::query_as(
            "SELECT m.name, f.id, f.\"from\", f.\"to\", f.on_delete FROM sqlite_schema m \
             JOIN pragma_foreign_key_list(m.name) f \
             WHERE m.type = 'table' AND f.\"table\" = ?1 COLLATE NOCASE ORDER BY m.name, f.id, f.seq",
        )
        .bind(name)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        // A key written without the columns it points at points at the primary key.
        let primary: Vec<String> =
            s.columns.iter().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
        let mut refs: Vec<(String, i64, Reference)> = Vec::new();
        for (table, id, column, to, rule) in raw_refs {
            match refs.last_mut() {
                Some(last) if last.0 == table && last.1 == id => {
                    last.2.columns.push(column);
                    last.2.refers_to.extend(to);
                }
                _ => refs.push((
                    table.clone(),
                    id,
                    Reference {
                        name: None,
                        label: table.clone(),
                        table: TableRef { schema: None, name: table, is_view: false },
                        columns: vec![column],
                        refers_to: to.into_iter().collect(),
                        on_delete: rule,
                    },
                )),
            }
        }
        s.referenced_by = refs
            .into_iter()
            .map(|(_, _, mut r)| {
                if r.refers_to.is_empty() {
                    r.refers_to = primary.clone();
                }
                r
            })
            .collect();
    }

    let create = create.replace("\r\n", "\n");
    if !table.is_view {
        s.create_sql = Some(create.clone());
    }
    let mut ddl = Ddl::default();
    if table.is_view {
        ddl.add(&format!("{};", create.trim_end()), &[]);
    } else {
        let parsed = sqlite_table(&create, &mut s);
        let lines: Vec<&str> = create.trim_end().split('\n').collect();
        let last = lines.len() - 1;
        for (i, line) in lines.iter().enumerate() {
            let items = parsed.get(i).cloned().unwrap_or_default();
            ddl.add(&format!("{line}{}", if i == last { ";" } else { "" }), &items);
        }
        for (index, sql) in &index_sql {
            let items: Vec<Item> =
                s.indexes.iter().position(|i| &i.name == index).map(Item::Index).into_iter().collect();
            ddl.add(&format!("{};", sql.trim_end()), &items);
        }
    }
    for (i, (_, sql)) in raw_triggers.iter().enumerate() {
        ddl.gap();
        ddl.add(
            &format!("{};", sql.replace("\r\n", "\n").trim_end().trim_end_matches(';')),
            &[Item::Trigger(i)],
        );
    }
    (s.ddl, s.lines) = ddl.finish();
    Ok(s)
}

/// Reads what SQLite's catalog doesn't keep from the CREATE TABLE as written:
/// its checks, the names given with CONSTRAINT, and comments after columns.
/// Returns what each line of `sql` defines.
fn sqlite_table(sql: &str, s: &mut Structure) -> Vec<Vec<Item>> {
    let tokens = sql::tokens(sql, Dialect::Sqlite);
    let line_of = |at: usize| sql[..at].matches('\n').count();
    let mut lines = vec![Vec::new(); sql.matches('\n').count() + 1];
    let Some(open) = tokens.iter().position(|t| text(sql, t) == "(") else { return lines };

    // The definitions between the brackets, split at top-level commas.
    let mut segments: Vec<std::ops::Range<usize>> = Vec::new();
    let (mut depth, mut start) = (0, open + 1);
    for (i, t) in tokens.iter().enumerate().skip(open) {
        match text(sql, t) {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    segments.push(start..i);
                    break;
                }
            }
            "," if depth == 1 => {
                segments.push(start..i);
                start = i + 1;
            }
            _ => {}
        }
    }

    for (n, range) in segments.iter().enumerate() {
        let all = &tokens[range.clone()];
        let words: Vec<&Token> =
            all.iter().filter(|t| !matches!(t.kind, Kind::Space | Kind::Comment)).collect();
        let Some(first) = words.first() else { continue };
        let upper = |t: &Token| text(sql, t).to_ascii_uppercase();
        let constraint =
            ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"].contains(&upper(first).as_str());
        let mut defines = Vec::new();
        let column = if constraint {
            None
        } else {
            s.columns.iter().position(|c| c.name.eq_ignore_ascii_case(&unquote(text(sql, first))))
        };
        if let Some(c) = column {
            defines.push(Item::Column(c));
            // A comment after the definition, on its line: inside this segment
            // when it's the last, or just after the comma that ends it.
            let end = words.last().unwrap().range.end;
            let after_last = all.iter().filter(move |t| t.range.start >= end);
            let next = segments.get(n + 1).map(|r| &tokens[r.clone()]).unwrap_or(&[]);
            let leading = next.iter().take_while(|t| matches!(t.kind, Kind::Space | Kind::Comment));
            let line = line_of(words.last().unwrap().range.end);
            if let Some(comment) =
                after_last.chain(leading).find(|t| t.kind == Kind::Comment && line_of(t.range.start) == line)
            {
                s.columns[c].comment = Some(comment_text(text(sql, comment)));
            }
        }
        let name_of = |i: usize| words.get(i).map(|t| unquote(text(sql, t)));
        let mut constraint_name = None;
        let mut i = 0;
        while i < words.len() {
            match upper(words[i]).as_str() {
                "CONSTRAINT" => constraint_name = name_of(i + 1),
                "PRIMARY" => {
                    defines.extend(
                        s.indexes.iter().position(|x| x.kind == IndexKind::PrimaryKey).map(Item::Index),
                    );
                }
                "UNIQUE" => {
                    let cols = match column {
                        Some(c) => vec![s.columns[c].name.clone()],
                        None => bracketed(sql, &words[i + 1..]),
                    };
                    let found = s
                        .indexes
                        .iter()
                        .position(|x| x.kind == IndexKind::UniqueKey && same_names(&x.covers, &cols));
                    defines.extend(found.map(Item::Index));
                }
                "REFERENCES" | "FOREIGN" => {
                    let cols = match column {
                        Some(c) => vec![s.columns[c].name.clone()],
                        None => bracketed(sql, &words[i + 1..]),
                    };
                    if let Some(k) = s.foreign_keys.iter().position(|fk| same_names(&fk.columns, &cols)) {
                        if constraint_name.is_some() && s.foreign_keys[k].name.is_none() {
                            s.foreign_keys[k].name = constraint_name.clone();
                        }
                        if !defines.contains(&Item::ForeignKey(k)) {
                            defines.push(Item::ForeignKey(k));
                        }
                    }
                }
                "CHECK" if words.get(i + 1).is_some_and(|t| text(sql, t) == "(") => {
                    let open = words[i + 1].range.start;
                    let close = closing(sql, &tokens, open);
                    defines.push(Item::Check(s.checks.len()));
                    s.checks.push(Check {
                        name: constraint_name.take(),
                        expression: sql[open + 1..close].trim().to_owned(),
                        column: column.map(|c| s.columns[c].name.clone()),
                        in_column: false,
                    });
                }
                _ => {}
            }
            i += 1;
        }
        let (from, to) = (line_of(first.range.start), line_of(words.last().unwrap().range.end));
        for line in &mut lines[from..=to] {
            for item in &defines {
                if !line.contains(item) {
                    line.push(*item);
                }
            }
        }
    }
    lines
}

/// When, on what and what a SQLite trigger does, from its CREATE TRIGGER.
fn sqlite_trigger(name: &str, sql: &str, columns: &[ColumnDef]) -> Trigger {
    let tokens = sql::tokens(sql, Dialect::Sqlite);
    let words: Vec<&Token> =
        tokens.iter().filter(|t| !matches!(t.kind, Kind::Space | Kind::Comment)).collect();
    let upper = |t: &&Token| text(sql, t).to_ascii_uppercase();
    let mut i = words.iter().position(|t| upper(t) == "TRIGGER").map_or(0, |i| i + 1);
    if words.get(i).is_some_and(|t| upper(t) == "IF") {
        i += 3;
    }
    i = (i + 1).min(words.len()); // past the name
    let timing = match words.get(i).map(upper).as_deref() {
        Some("BEFORE") => {
            i += 1;
            "BEFORE"
        }
        Some("AFTER") => {
            i += 1;
            "AFTER"
        }
        Some("INSTEAD") => {
            i = (i + 2).min(words.len());
            "INSTEAD OF"
        }
        _ => "BEFORE",
    };
    let on = words[i..].iter().position(|t| upper(t) == "ON").map_or(words.len(), |n| i + n);
    let events =
        words[i.min(on)..on].iter().map(|t| text(sql, t)).collect::<Vec<_>>().join(" ").replace(" ,", ",");
    let body = words
        .iter()
        .position(|t| upper(t) == "BEGIN")
        .map(|b| {
            let end = words.iter().rposition(|t| upper(t) == "END").unwrap_or(words.len() - 1);
            let (from, to) = (words[b].range.end, words[end].range.start);
            if from < to { &sql[from..to] } else { "" }
        })
        .unwrap_or("");
    Trigger {
        name: name.to_owned(),
        timing: timing.to_owned(),
        events,
        each_row: true,
        action: one_line(body),
        function: None,
        enabled: true,
        definition: sql.trim_end().trim_end_matches(';').to_owned(),
        uses: names_used(sql, Dialect::Sqlite, columns),
    }
}

/// The table's columns that `sql` names, in the table's order. A rough reading,
/// by name alone, for warnings: PostgreSQL's dollar-quoted bodies are read too.
pub(crate) fn names_used(sql: &str, d: Dialect, columns: &[ColumnDef]) -> Vec<String> {
    let mut found = Vec::new();
    collect_names(sql, d, &mut found);
    columns
        .iter()
        .filter(|c| found.iter().any(|n| n.eq_ignore_ascii_case(&c.name)))
        .map(|c| c.name.clone())
        .collect()
}

fn collect_names(sql: &str, d: Dialect, found: &mut Vec<String>) {
    for t in sql::tokens(sql, d) {
        let word = text(sql, &t);
        match t.kind {
            Kind::Word | Kind::Keyword | Kind::Quoted => found.push(unquote(word)),
            Kind::Str if word.starts_with('$') => {
                let tag_end = word[1..].find('$').map_or(1, |i| i + 2);
                let inner = &word[tag_end..word.len().saturating_sub(tag_end).max(tag_end)];
                collect_names(inner, d, found);
            }
            _ => {}
        }
    }
}

/// Whether `sql` names the table `name` (SQLite, where views keep only their text).
fn names_table(sql: &str, name: &str) -> bool {
    sql::tokens(sql, Dialect::Sqlite).iter().any(|t| {
        matches!(t.kind, Kind::Word | Kind::Quoted | Kind::Keyword)
            && unquote(text(sql, t)).eq_ignore_ascii_case(name)
    })
}

fn text<'a>(sql: &'a str, t: &Token) -> &'a str {
    &sql[t.range.clone()]
}

/// A name without the quotes it was written in.
fn unquote(name: &str) -> String {
    let inner = match name.as_bytes().first() {
        Some(b'"' | b'`') => &name[1..name.len().saturating_sub(1).max(1)],
        Some(b'[') => name.trim_start_matches('[').trim_end_matches(']'),
        _ => return name.to_owned(),
    };
    inner.replace("\"\"", "\"").replace("``", "`")
}

/// The names in the brackets at the start of `words`: `(a, b)`.
fn bracketed(sql: &str, words: &[&Token]) -> Vec<String> {
    let Some(open) = words.iter().position(|t| text(sql, t) == "(") else { return Vec::new() };
    words[open + 1..]
        .iter()
        .take_while(|t| text(sql, t) != ")")
        .filter(|t| matches!(t.kind, Kind::Word | Kind::Quoted | Kind::Keyword))
        .map(|t| unquote(text(sql, t)))
        .collect()
}

/// Where the bracket opened at byte `open` closes.
fn closing(sql: &str, tokens: &[Token], open: usize) -> usize {
    let mut depth = 0;
    for t in tokens.iter().filter(|t| t.range.start >= open) {
        match text(sql, t) {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return t.range.start;
                }
            }
            _ => {}
        }
    }
    sql.len()
}

fn same_names(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

fn comment_text(comment: &str) -> String {
    let inner = comment.strip_prefix("--").unwrap_or(comment);
    let inner = inner.strip_prefix("/*").and_then(|c| c.strip_suffix("*/")).unwrap_or(inner);
    inner.trim().to_owned()
}

/// A body on one line, spaces squeezed.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One reference per key: a key over several columns comes a row per column.
fn group_references(rows: impl Iterator<Item = Reference>) -> Vec<Reference> {
    let mut out: Vec<Reference> = Vec::new();
    for r in rows {
        match out.last_mut() {
            Some(last) if last.name == r.name && last.table == r.table => {
                last.columns.extend(r.columns);
                last.refers_to.extend(r.refers_to);
            }
            _ => out.push(r),
        }
    }
    out
}

fn failed(err: sqlx::Error) -> Failure {
    match err {
        sqlx::Error::Database(db) => Failure::plain(db.message()),
        other => Failure::plain(other.to_string()),
    }
}

/// MySQL's "Unknown table ... in information_schema" (1109): a catalog table
/// the server is too old to have.
fn unknown_table(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db| db.try_downcast_ref::<MySqlDatabaseError>())
        .is_some_and(|my| my.number() == 1109)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    const SCHEMA: &str = "
        CREATE TABLE plans (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE,
            monthly_price NUMERIC NOT NULL CHECK (monthly_price > 0));
        CREATE TABLE customers (
            id INTEGER PRIMARY KEY,
            email TEXT NOT NULL UNIQUE,
            name TEXT NOT NULL,
            plan TEXT NOT NULL REFERENCES plans(name) ON UPDATE CASCADE,
            signed_up DATE NOT NULL DEFAULT (date('now')),
            mrr NUMERIC NOT NULL DEFAULT 0 CHECK (mrr >= 0),
            notes TEXT, -- internal; never shown to the customer
            CONSTRAINT one_plan_each UNIQUE (email, plan)
        );
        CREATE INDEX customers_signed_up_idx ON customers (signed_up DESC);
        CREATE TRIGGER customers_name_trim AFTER INSERT ON customers
        BEGIN
            UPDATE customers SET name = trim(NEW.name) WHERE id = NEW.id;
        END;
        CREATE VIEW scale_customers AS SELECT id, email, mrr FROM customers WHERE plan = 'scale';";

    async fn sample() -> Session {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(AssertSqlSafe(SCHEMA)).execute(&pool).await.unwrap();
        Session::Sqlite(pool)
    }

    fn table(name: &str, is_view: bool) -> TableRef {
        TableRef { schema: None, name: name.into(), is_view }
    }

    #[tokio::test]
    async fn sqlite_lists_what_its_catalog_keeps_and_reads_the_rest_from_the_sql() {
        let session = sample().await;
        let s = structure(&session, &table("customers", false)).await.unwrap();
        let names: Vec<&str> = s.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["id", "email", "name", "plan", "signed_up", "mrr", "notes"]);
        assert_eq!(s.columns[4].default.as_deref(), Some("date('now')"));
        assert!(!s.columns[1].nullable && s.columns[6].nullable);
        assert!(s.columns[0].primary_key && !s.columns[1].primary_key);
        // sqlx asks for foreign keys unless told not to.
        assert_eq!(s.foreign_keys_enforced, Some(true));
        assert_eq!(s.columns[6].comment.as_deref(), Some("internal; never shown to the customer"));

        // The rowid key has no index; the UNIQUEs have SQLite's own.
        let kinds: Vec<(&str, &str, IndexKind)> =
            s.indexes.iter().map(|i| (i.name.as_str(), i.columns.as_str(), i.kind)).collect();
        assert_eq!(
            kinds,
            [
                ("customers_signed_up_idx", "signed_up DESC", IndexKind::Index),
                ("sqlite_autoindex_customers_1", "email", IndexKind::UniqueKey),
                ("sqlite_autoindex_customers_2", "email, plan", IndexKind::UniqueKey),
            ]
        );
        let fk = &s.foreign_keys[0];
        assert_eq!((fk.columns.clone(), fk.target_label.as_str()), (vec!["plan".to_owned()], "plans"));
        assert_eq!((fk.target_columns.clone(), fk.on_update.as_str()), (vec!["name".to_owned()], "CASCADE"));
        assert_eq!(s.checks.len(), 1);
        assert_eq!(
            (s.checks[0].expression.as_str(), s.checks[0].column.as_deref()),
            ("mrr >= 0", Some("mrr"))
        );

        let t = &s.triggers[0];
        assert_eq!(
            (t.name.as_str(), t.timing.as_str(), t.events.as_str()),
            ("customers_name_trim", "AFTER", "INSERT")
        );
        assert_eq!(t.action, "UPDATE customers SET name = trim(NEW.name) WHERE id = NEW.id;");
        assert_eq!(s.source, "as written, from sqlite_schema");
    }

    #[tokio::test]
    async fn sqlite_ddl_lines_know_what_they_define() {
        let session = sample().await;
        let s = structure(&session, &table("customers", false)).await.unwrap();
        let lines: Vec<&str> = s.ddl.lines().collect();
        assert_eq!(lines.len(), s.lines.len());
        let line = |item| s.lines_of(item).map(|i| lines[i].trim()).collect::<Vec<_>>();
        assert_eq!(line(Item::Column(1)), ["email TEXT NOT NULL UNIQUE,"]);
        assert_eq!(line(Item::Index(1)), ["email TEXT NOT NULL UNIQUE,"]);
        assert_eq!(line(Item::Index(2)), ["CONSTRAINT one_plan_each UNIQUE (email, plan)"]);
        assert_eq!(
            line(Item::Index(0)),
            ["CREATE INDEX customers_signed_up_idx ON customers (signed_up DESC);"]
        );
        assert_eq!(
            line(Item::ForeignKey(0)),
            ["plan TEXT NOT NULL REFERENCES plans(name) ON UPDATE CASCADE,"]
        );
        assert_eq!(line(Item::Check(0)), ["mrr NUMERIC NOT NULL DEFAULT 0 CHECK (mrr >= 0),"]);
        assert_eq!(
            line(Item::Trigger(0)).first(),
            Some(&"CREATE TRIGGER customers_name_trim AFTER INSERT ON customers")
        );
        assert_eq!(line(Item::Trigger(0)).last(), Some(&"END;"));
        assert!(lines[0].starts_with("CREATE TABLE customers ("));
        assert!(s.ddl.contains(");\nCREATE INDEX"), "{}", s.ddl);
    }

    #[tokio::test]
    async fn sqlite_keys_point_both_ways_and_views_show_their_definition() {
        let session = sample().await;
        let plans = structure(&session, &table("plans", false)).await.unwrap();
        let r = &plans.referenced_by[0];
        assert_eq!((r.label.as_str(), r.columns.clone()), ("customers", vec!["plan".to_owned()]));
        assert_eq!((r.refers_to.clone(), r.on_delete.as_str()), (vec!["name".to_owned()], "NO ACTION"));
        assert_eq!(plans.checks[0].expression, "monthly_price > 0");
        // Two definitions on one line: that line defines both.
        assert!(plans.lines[0].contains(&Item::Column(0)) && plans.lines[0].contains(&Item::Column(1)));
        assert_eq!(plans.lines[1], [Item::Column(2), Item::Check(0)]);

        let view = structure(&session, &table("scale_customers", true)).await.unwrap();
        assert_eq!(view.columns.len(), 3);
        assert!(view.indexes.is_empty() && view.foreign_keys.is_empty());
        assert!(view.ddl.starts_with("CREATE VIEW scale_customers AS SELECT"), "{}", view.ddl);
    }

    #[test]
    fn mysql_lines_are_matched_by_the_names_they_start_with() {
        let columns = ["id", "e`mail"]
            .iter()
            .map(|n| ColumnDef {
                name: (*n).into(),
                type_name: "int".into(),
                nullable: false,
                primary_key: false,
                default: None,
                automatic: None,
                comment: None,
            })
            .collect();
        let mut s = Structure { columns, ..Default::default() };
        for name in ["PRIMARY", "customers_email_key"] {
            s.indexes.push(Index {
                name: name.into(),
                columns: String::new(),
                covers: Vec::new(),
                unique: true,
                kind: IndexKind::Index,
                method: None,
                definition: None,
                condition: None,
            });
        }
        s.checks.push(Check {
            name: Some("mrr_check".into()),
            expression: String::new(),
            column: None,
            in_column: false,
        });
        assert_eq!(mysql_line("  `e``mail` varchar(255) NOT NULL,", &s), [Item::Column(1)]);
        assert_eq!(mysql_line("  PRIMARY KEY (`id`),", &s), [Item::Index(0)]);
        assert_eq!(mysql_line("  UNIQUE KEY `customers_email_key` (`email`),", &s), [Item::Index(1)]);
        assert_eq!(mysql_line("  CONSTRAINT `mrr_check` CHECK ((`mrr` >= 0))", &s), [Item::Check(0)]);
        assert!(mysql_line(") ENGINE=InnoDB DEFAULT CHARSET=utf8mb4", &s).is_empty());
    }

    #[test]
    fn mysql_views_name_the_columns_they_use_in_the_sql_mysql_keeps() {
        let columns: Vec<ColumnDef> = ["id", "email", "mrr", "country"]
            .iter()
            .map(|n| ColumnDef {
                name: (*n).into(),
                type_name: "int".into(),
                nullable: false,
                primary_key: false,
                default: None,
                automatic: None,
                comment: None,
            })
            .collect();
        // How MySQL 8.4 keeps `SELECT id, mrr * 12 AS yearly FROM customers WHERE country = 'US'`.
        let sql = "select `shop`.`customers`.`id` AS `id`,(`shop`.`customers`.`mrr` * 12) AS `yearly` \
                   from `shop`.`customers` where (`shop`.`customers`.`country` = 'US')";
        assert_eq!(names_used(sql, Dialect::Mysql, &columns), ["id", "mrr", "country"]);
    }

    #[test]
    fn postgres_index_columns_and_trigger_kinds_are_read() {
        let def =
            "CREATE UNIQUE INDEX i ON public.t USING btree (lower(email), signed_up DESC) WHERE (x > 0)";
        assert_eq!(index_columns(def).as_deref(), Some("lower(email), signed_up DESC"));
        assert_eq!(index_condition(def).as_deref(), Some("x > 0"));
        // SQLite keeps it as written; brackets that don't hold all of it stay.
        let def = "CREATE INDEX live ON customers (country) WHERE country IS NOT NULL";
        assert_eq!(index_condition(def).as_deref(), Some("country IS NOT NULL"));
        let def = "CREATE INDEX i ON t (a) WHERE (a > 0) AND (b < 1)";
        assert_eq!(index_condition(def).as_deref(), Some("(a > 0) AND (b < 1)"));
        assert_eq!(index_condition("CREATE INDEX i ON public.t USING btree (a)"), None);
        // BEFORE, row, INSERT and UPDATE OF name.
        let (timing, events) = pg_trigger_kind(1 | 2 | 4 | 16, &["name".into()]);
        assert_eq!((timing.as_str(), events.as_str()), ("BEFORE", "INSERT, UPDATE OF name"));
        assert_eq!(pg_trigger_kind(64 | 8, &[]).0, "INSTEAD OF");
        assert_eq!([size(2048), size(320 * 1024), size(48 * 1024 * 1024)], ["2048 bytes", "320 kB", "48 MB"]);
    }
}
