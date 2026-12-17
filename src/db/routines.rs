//! Functions, procedures and sequences (WS-1, proposal 24, decided 2026-11-04):
//! listed under the tables and views, and each read for a tab of its own.
//! PostgreSQL's come from pg_proc and pg_sequences, MySQL's and MariaDB's from
//! information_schema and SHOW CREATE, MariaDB's sequences from themselves;
//! SQLite has none. Functions that belong
//! to an extension are left out, and so are sequences a column owns, which
//! show as that column's default in its table's Structure.
//!
//! Everything here only reads. Changing a routine happens in a SQL tab, from
//! the SQL [`Routine::open_sql`] writes; [`Routine::call`] writes a call to it.

use std::ops::Range;

use sqlx::mysql::{MySqlPool, MySqlRow};
use sqlx::postgres::PgPool;
use sqlx::{AssertSqlSafe, Row as _};

use super::browse::{Dialect, TableRef};
use super::{Failure, Flavor, Session};

/// What an object in the list is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Function,
    Procedure,
    Sequence,
}

impl Kind {
    pub fn noun(self) -> &'static str {
        match self {
            Kind::Function => "function",
            Kind::Procedure => "procedure",
            Kind::Sequence => "sequence",
        }
    }
}

/// A function, procedure or sequence in the list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Object {
    pub kind: Kind,
    /// The schema (PostgreSQL) or database (MySQL, MariaDB).
    pub schema: String,
    pub name: String,
    /// "price_with_tax", or "billing.price_with_tax" outside the default schema.
    pub label: String,
    /// "(bigint)": its argument types, where the name is used more than once.
    pub overload: Option<String>,
    /// PostgreSQL's oid, which its reads go by.
    pub oid: Option<i64>,
}

impl Object {
    /// A PostgreSQL one by its oid, labelled as the list labels it.
    pub fn postgres(kind: Kind, schema: String, name: String, oid: i64) -> Object {
        Object {
            kind,
            label: if schema == "public" { name.clone() } else { format!("{schema}.{name}") },
            overload: None,
            schema,
            name,
            oid: Some(oid),
        }
    }

    /// What its tab is called: the label, and its argument types where they tell it apart.
    pub fn title(&self) -> String {
        format!("{}{}", self.label, self.overload.as_deref().unwrap_or_default())
    }

    /// Its name as SQL: with its schema where the list shows one.
    fn sql_name(&self, d: Dialect) -> String {
        if self.label == self.name {
            d.identifier(&self.name)
        } else {
            format!("{}.{}", d.identifier(&self.schema), d.identifier(&self.name))
        }
    }
}

/// An argument, as its tab lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Argument {
    /// Empty where it has none (PostgreSQL allows that).
    pub name: String,
    pub type_name: String,
    /// IN, OUT, INOUT or VARIADIC.
    pub mode: &'static str,
    /// The default, as SQL.
    pub default: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Returns {
    /// A procedure.
    Nothing,
    /// "numeric", "SETOF orders", "trigger".
    Type(String),
    /// RETURNS TABLE: each column's name and type.
    Table(Vec<(String, String)>),
}

/// A trigger that runs a function, on its table.
#[derive(Clone, Debug, PartialEq)]
pub struct Trigger {
    pub name: String,
    pub table: TableRef,
    /// The table as the list names it.
    pub label: String,
}

/// A call written for a SQL tab, and the value in it to select, to type over.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub sql: String,
    pub first: Option<Range<usize>>,
}

/// A function or procedure, read for its tab.
#[derive(Clone, Debug, PartialEq)]
pub struct Routine {
    /// "sql", "plpgsql"; MySQL's are all SQL, so it says nothing.
    pub language: Option<String>,
    /// immutable, stable or volatile (PostgreSQL's functions).
    pub volatility: Option<String>,
    pub args: Vec<Argument>,
    pub returns: Returns,
    /// The rest, in order: language, volatility, security, comment…
    pub facts: Vec<(&'static str, String)>,
    /// A trigger's function: the triggers that run it.
    pub used_by: Vec<Trigger>,
    /// `None` where the database won't show it to this account.
    pub definition: Option<String>,
    /// Where the definition comes from: "from pg_get_functiondef".
    pub source: &'static str,
    /// What Edit (a sequence's Open in SQL tab) puts in a new SQL tab.
    pub open_sql: Option<String>,
    /// What Call writes; `None` for a trigger's function, which can't be called.
    pub call: Option<Call>,
}

/// A column whose default takes a sequence's values.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnUse {
    /// "invoices.number"
    pub label: String,
    pub table: TableRef,
    /// "nextval('invoice_number_seq'::regclass)"
    pub default: String,
}

/// A sequence, read for its tab.
#[derive(Clone, Debug, PartialEq)]
pub struct Sequence {
    pub type_name: String,
    /// The value it gives next, where this account may see it.
    pub next: Option<i64>,
    pub facts: Vec<(&'static str, String)>,
    pub used_by: Vec<ColumnUse>,
    pub ddl: String,
    /// Where the DDL comes from: "as pg_dump writes it".
    pub source: &'static str,
}

/// The connection's functions, procedures and sequences, in the list's order.
pub async fn list(session: &Session) -> Result<Vec<Object>, Failure> {
    match session {
        Session::Postgres(pool) => postgres_list(pool).await,
        Session::Mysql(pool, flavor) => mysql_list(pool, *flavor).await,
        Session::Sqlite(_) => Ok(Vec::new()),
    }
}

/// A function or procedure, read whole for its tab.
pub async fn routine(session: &Session, object: &Object) -> Result<Routine, Failure> {
    match session {
        Session::Postgres(pool) => postgres_routine(pool, object).await,
        Session::Mysql(pool, _) => mysql_routine(pool, object).await,
        Session::Sqlite(_) => Err(Failure::plain("SQLite has no functions or procedures")),
    }
}

/// A sequence, read for its tab (PostgreSQL's and MariaDB's).
pub async fn sequence(session: &Session, object: &Object) -> Result<Sequence, Failure> {
    match session {
        Session::Postgres(pool) => postgres_sequence(pool, object).await,
        Session::Mysql(pool, Flavor::Mariadb) => mariadb_sequence(pool, object).await,
        _ => Err(Failure::plain("Only PostgreSQL and MariaDB have sequences")),
    }
}

/// What a tab says when what it shows was dropped since the list was read.
fn gone(object: &Object) -> Failure {
    Failure::new(format!("{} isn't there any more", object.title()), "Refresh (⌘R) reads the list again.")
}

// ---- PostgreSQL ----------------------------------------------------------------

/// Functions and procedures, then standalone sequences, outside the system's
/// schemas; an extension's own, and sequences a column owns, left out.
const PG_LIST: &str = "\
    SELECT * FROM ( \
        SELECT n.nspname::text, p.proname::text, p.prokind::text, oidvectortypes(p.proargtypes)::text, \
               p.oid::bigint \
        FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
        WHERE p.prokind IN ('f', 'p') \
          AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
          AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%' \
          AND NOT EXISTS (SELECT 1 FROM pg_depend d \
                          WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e') \
        UNION ALL \
        SELECT n.nspname::text, c.relname::text, 'S'::text, ''::text, c.oid::bigint \
        FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
        WHERE c.relkind = 'S' \
          AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
          AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%' \
          AND NOT EXISTS (SELECT 1 FROM pg_depend d \
                          WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid \
                            AND d.deptype IN ('a', 'i', 'e')) \
    ) o (schema, name, kind, args, oid) \
    ORDER BY schema <> 'public', schema, name, args";

async fn postgres_list(pool: &PgPool) -> Result<Vec<Object>, Failure> {
    let rows: Vec<(String, String, String, String, i64)> =
        sqlx::query_as(PG_LIST).fetch_all(pool).await.map_err(failed)?;
    let mut list: Vec<Object> = rows
        .into_iter()
        .map(|(schema, name, kind, args, oid)| {
            let kind = match kind.as_str() {
                "p" => Kind::Procedure,
                "S" => Kind::Sequence,
                _ => Kind::Function,
            };
            Object { overload: Some(format!("({args})")), ..Object::postgres(kind, schema, name, oid) }
        })
        .collect();
    // Argument types only where they tell routines of one name apart.
    let named = |o: &Object| (o.schema.clone(), o.name.clone(), o.kind == Kind::Sequence);
    let counts = list.iter().fold(std::collections::HashMap::new(), |mut m, o| {
        *m.entry(named(o)).or_insert(0) += 1;
        m
    });
    for o in &mut list {
        if o.kind == Kind::Sequence || counts[&named(o)] < 2 {
            o.overload = None;
        }
    }
    Ok(list)
}

const PG_ROUTINE: &str = "\
    SELECT p.prokind::text, l.lanname::text, p.provolatile::text, p.proparallel::text, p.prosecdef, \
           pg_get_function_result(p.oid), obj_description(p.oid, 'pg_proc'), pg_get_functiondef(p.oid), \
           p.proretset \
    FROM pg_proc p JOIN pg_language l ON l.oid = p.prolang \
    WHERE p.oid::bigint = $1";

/// Each argument in order, with its mode and default. A RETURNS TABLE's
/// columns are among them, as mode t.
const PG_ARGUMENTS: &str = "\
    SELECT a.n::int4, COALESCE(p.proargnames[a.n], '')::text, format_type(a.t, NULL)::text, \
           COALESCE(p.proargmodes[a.n]::text, 'i'), pg_get_function_arg_default(p.oid, a.n::int4) \
    FROM pg_proc p, unnest(COALESCE(p.proallargtypes, p.proargtypes::oid[])) WITH ORDINALITY AS a (t, n) \
    WHERE p.oid::bigint = $1 ORDER BY a.n";

const PG_TRIGGERS: &str = "\
    SELECT t.tgname::text, n.nspname::text, c.relname::text, c.relkind::text \
    FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE t.tgfoid::bigint = $1 AND NOT t.tgisinternal ORDER BY n.nspname, c.relname, t.tgname";

async fn postgres_routine(pool: &PgPool, object: &Object) -> Result<Routine, Failure> {
    let oid = object.oid.ok_or_else(|| Failure::plain("No such function"))?;
    type Facts = (String, String, String, String, bool, Option<String>, Option<String>, String, bool);
    let row: Option<Facts> =
        sqlx::query_as(PG_ROUTINE).bind(oid).fetch_optional(pool).await.map_err(failed)?;
    let Some((kind, language, volatile, parallel, definer, result, comment, definition, set)) = row else {
        return Err(gone(object));
    };
    let raw: Vec<(i32, String, String, String, Option<String>)> =
        sqlx::query_as(PG_ARGUMENTS).bind(oid).fetch_all(pool).await.map_err(failed)?;
    let triggers: Vec<(String, String, String, String)> =
        sqlx::query_as(PG_TRIGGERS).bind(oid).fetch_all(pool).await.map_err(failed)?;

    let procedure = kind == "p";
    let mut args = Vec::new();
    let mut table = Vec::new();
    for (_, name, type_name, mode, default) in raw {
        let mode = match mode.as_str() {
            "o" => "OUT",
            "b" => "INOUT",
            "v" => "VARIADIC",
            "t" => {
                table.push((name, type_name));
                continue;
            }
            _ => "IN",
        };
        args.push(Argument { name, type_name, mode, default });
    }
    let returns = match (procedure, result) {
        (true, _) | (false, None) => Returns::Nothing,
        _ if !table.is_empty() => Returns::Table(table),
        (false, Some(result)) => Returns::Type(result),
    };
    let volatility = (!procedure).then(|| {
        match volatile.as_str() {
            "i" => "immutable",
            "s" => "stable",
            _ => "volatile",
        }
        .to_owned()
    });
    let mut facts = vec![("Language", language.clone())];
    if let Some(v) = &volatility {
        facts.push(("Volatility", v.clone()));
        let parallel = match parallel.as_str() {
            "s" => "safe",
            "r" => "restricted",
            _ => "unsafe",
        };
        facts.push(("Parallel", parallel.to_owned()));
    }
    facts.push(("Security", if definer { "definer" } else { "invoker" }.to_owned()));
    if let Some(comment) = comment.filter(|c| !c.is_empty()) {
        facts.push(("Comment", comment));
    }
    let used_by = triggers
        .into_iter()
        .map(|(name, schema, table, kind)| Trigger {
            name,
            label: if schema == "public" { table.clone() } else { format!("{schema}.{table}") },
            table: TableRef { schema: Some(schema), name: table, is_view: kind == "v" || kind == "m" },
        })
        .collect();
    let callable = !matches!(&returns, Returns::Type(t) if t == "trigger" || t == "event_trigger");
    let kind = if procedure { Kind::Procedure } else { Kind::Function };
    let call =
        callable.then(|| postgres_call(object, kind, &args, set || matches!(returns, Returns::Table(_))));
    let open_sql = format!("{};\n", definition.trim_end());
    Ok(Routine {
        language: Some(language),
        volatility,
        args,
        returns,
        facts,
        used_by,
        // pg_get_functiondef ends with a line break, which would show as an empty line.
        definition: Some(definition.trim_end().to_owned()),
        source: "from pg_get_functiondef",
        open_sql: Some(open_sql),
        call,
    })
}

/// A call with each argument to fill in: by name where every argument has
/// one, a default written in, the rest NULL. A function that returns rows is
/// selected from; a procedure is called, its OUT arguments given as NULL.
fn postgres_call(object: &Object, kind: Kind, args: &[Argument], rows: bool) -> Call {
    let given: Vec<&Argument> = args.iter().filter(|a| kind == Kind::Procedure || a.mode != "OUT").collect();
    let named = given.iter().all(|a| !a.name.is_empty() && a.mode != "VARIADIC");
    let values: Vec<(String, String)> = given
        .iter()
        .map(|a| {
            let value = a.default.clone().unwrap_or_else(|| "NULL".to_owned());
            let before =
                if named { format!("{} => ", Dialect::Postgres.identifier(&a.name)) } else { String::new() };
            (before, value)
        })
        .collect();
    let head = match (kind, rows) {
        (Kind::Procedure, _) => "CALL ",
        (_, true) => "SELECT * FROM ",
        _ => "SELECT ",
    };
    lay_out_call(&format!("{head}{}", object.sql_name(Dialect::Postgres)), &values, ";")
}

/// `name(a, b)`: on one line for up to three arguments, else one to a line.
/// The first value is noted, to select.
fn lay_out_call(start: &str, values: &[(String, String)], end: &str) -> Call {
    let mut sql = format!("{start}(");
    let mut first = None;
    let one_line = values.len() <= 3;
    for (i, (before, value)) in values.iter().enumerate() {
        if one_line {
            if i > 0 {
                sql.push_str(", ");
            }
        } else {
            sql.push_str(if i > 0 { ",\n    " } else { "\n    " });
        }
        sql.push_str(before);
        if i == 0 {
            first = Some(sql.len()..sql.len() + value.len());
        }
        sql.push_str(value);
    }
    if !one_line {
        sql.push('\n');
    }
    sql.push(')');
    sql.push_str(end);
    Call { sql, first }
}

const PG_SEQUENCE: &str = "\
    SELECT data_type::text, start_value, min_value, max_value, increment_by, cycle, cache_size, last_value \
    FROM pg_sequences WHERE schemaname = $1 AND sequencename = $2";

/// Columns whose default takes the sequence's values.
const PG_SEQUENCE_USERS: &str = "\
    SELECT n.nspname::text, c.relname::text, c.relkind::text, a.attname::text, pg_get_expr(ad.adbin, ad.adrelid) \
    FROM pg_depend d JOIN pg_attrdef ad ON ad.oid = d.objid \
      JOIN pg_class c ON c.oid = ad.adrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
      JOIN pg_attribute a ON a.attrelid = ad.adrelid AND a.attnum = ad.adnum \
    WHERE d.classid = 'pg_attrdef'::regclass AND d.refobjid::bigint = $1 AND d.deptype = 'n' \
    ORDER BY 1, 2, 4";

async fn postgres_sequence(pool: &PgPool, object: &Object) -> Result<Sequence, Failure> {
    type Values = (String, i64, i64, i64, i64, bool, i64, Option<i64>);
    let row: Option<Values> = sqlx::query_as(PG_SEQUENCE)
        .bind(&object.schema)
        .bind(&object.name)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
    let Some((type_name, start, min, max, step, cycles, cache, last)) = row else {
        return Err(gone(object));
    };
    let users: Vec<(String, String, String, String, String)> = match object.oid {
        Some(oid) => sqlx::query_as(PG_SEQUENCE_USERS).bind(oid).fetch_all(pool).await.map_err(failed)?,
        None => Vec::new(),
    };
    // Not yet given any: it starts where it starts.
    let next = Some(last.map_or(start, |last| last.saturating_add(step)));
    let n = grouped;
    let facts = vec![
        ("Type", type_name.clone()),
        ("Next value", next.map_or_else(|| "—".to_owned(), n)),
        ("Starts at", n(start)),
        ("Step", n(step)),
        ("Least", n(min)),
        ("Greatest", n(max)),
        ("Cache", n(cache)),
        ("Cycles", if cycles { "yes" } else { "no" }.to_owned()),
    ];
    let used_by = users
        .into_iter()
        .map(|(schema, table, kind, column, default)| ColumnUse {
            label: if schema == "public" {
                format!("{table}.{column}")
            } else {
                format!("{schema}.{table}.{column}")
            },
            table: TableRef { schema: Some(schema), name: table, is_view: kind == "v" || kind == "m" },
            default,
        })
        .collect();
    let name = format!(
        "{}.{}",
        Dialect::Postgres.identifier(&object.schema),
        Dialect::Postgres.identifier(&object.name)
    );
    let ddl = sequence_ddl(&name, &type_name, start, step, min, max, cache, cycles);
    Ok(Sequence { type_name, next, facts, used_by, ddl, source: "as pg_dump writes it" })
}

/// A sequence's CREATE SEQUENCE as pg_dump writes it: the type where it isn't
/// bigint, and NO MINVALUE and NO MAXVALUE where they're the defaults.
#[allow(clippy::too_many_arguments)]
fn sequence_ddl(
    name: &str,
    type_name: &str,
    start: i64,
    step: i64,
    min: i64,
    max: i64,
    cache: i64,
    cycles: bool,
) -> String {
    let (least, greatest) = match type_name {
        "smallint" => (i64::from(i16::MIN), i64::from(i16::MAX)),
        "integer" => (i64::from(i32::MIN), i64::from(i32::MAX)),
        _ => (i64::MIN, i64::MAX),
    };
    let (default_min, default_max) = if step > 0 { (1, greatest) } else { (least, -1) };
    let mut ddl = format!("CREATE SEQUENCE {name}\n");
    if type_name != "bigint" {
        ddl.push_str(&format!("    AS {type_name}\n"));
    }
    ddl.push_str(&format!("    START WITH {start}\n    INCREMENT BY {step}\n"));
    ddl.push_str(&if min == default_min {
        "    NO MINVALUE\n".to_owned()
    } else {
        format!("    MINVALUE {min}\n")
    });
    ddl.push_str(&if max == default_max {
        "    NO MAXVALUE\n".to_owned()
    } else {
        format!("    MAXVALUE {max}\n")
    });
    ddl.push_str(&format!("    CACHE {cache}"));
    if cycles {
        ddl.push_str("\n    CYCLE");
    }
    ddl.push(';');
    ddl
}

// ---- MySQL ---------------------------------------------------------------------

const MYSQL_LIST: &str = "\
    SELECT CAST(ROUTINE_SCHEMA AS CHAR), CAST(ROUTINE_NAME AS CHAR), CAST(ROUTINE_TYPE AS CHAR), \
           CAST(DATABASE() AS CHAR) \
    FROM information_schema.ROUTINES \
    WHERE ROUTINE_SCHEMA = COALESCE(DATABASE(), ROUTINE_SCHEMA) \
      AND ROUTINE_SCHEMA NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
      AND ROUTINE_TYPE IN ('FUNCTION', 'PROCEDURE') \
    ORDER BY ROUTINE_SCHEMA, ROUTINE_NAME";

/// MariaDB's sequences, which its catalog lists among the tables.
const MARIADB_SEQUENCES: &str = "\
    SELECT CAST(TABLE_SCHEMA AS CHAR), CAST(TABLE_NAME AS CHAR), 'SEQUENCE', CAST(DATABASE() AS CHAR) \
    FROM information_schema.TABLES \
    WHERE TABLE_TYPE = 'SEQUENCE' AND TABLE_SCHEMA = COALESCE(DATABASE(), TABLE_SCHEMA) \
      AND TABLE_SCHEMA NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
    ORDER BY TABLE_SCHEMA, TABLE_NAME";

async fn mysql_list(pool: &MySqlPool, flavor: Flavor) -> Result<Vec<Object>, Failure> {
    let mut rows: Vec<(String, String, String, Option<String>)> =
        sqlx::query_as(MYSQL_LIST).fetch_all(pool).await.map_err(failed)?;
    if flavor == Flavor::Mariadb {
        rows.extend(
            sqlx::query_as::<_, (String, String, String, Option<String>)>(MARIADB_SEQUENCES)
                .fetch_all(pool)
                .await
                .map_err(failed)?,
        );
    }
    Ok(rows
        .into_iter()
        .map(|(schema, name, kind, current)| Object {
            kind: match kind.to_ascii_uppercase().as_str() {
                "PROCEDURE" => Kind::Procedure,
                "SEQUENCE" => Kind::Sequence,
                _ => Kind::Function,
            },
            label: if current.as_deref() == Some(schema.as_str()) {
                name.clone()
            } else {
                format!("{schema}.{name}")
            },
            overload: None,
            schema,
            name,
            oid: None,
        })
        .collect())
}

const MYSQL_ROUTINE: &str = "\
    SELECT CAST(DTD_IDENTIFIER AS CHAR), CAST(IS_DETERMINISTIC AS CHAR), CAST(SQL_DATA_ACCESS AS CHAR), \
           CAST(SECURITY_TYPE AS CHAR), CAST(DEFINER AS CHAR), CAST(ROUTINE_COMMENT AS CHAR), \
           CAST(CURRENT_USER() AS CHAR) \
    FROM information_schema.ROUTINES \
    WHERE ROUTINE_SCHEMA = ? AND ROUTINE_NAME = ? AND ROUTINE_TYPE = ?";

const MYSQL_PARAMETERS: &str = "\
    SELECT CAST(ORDINAL_POSITION AS SIGNED), CAST(PARAMETER_MODE AS CHAR), CAST(PARAMETER_NAME AS CHAR), \
           CAST(DTD_IDENTIFIER AS CHAR) \
    FROM information_schema.PARAMETERS \
    WHERE SPECIFIC_SCHEMA = ? AND SPECIFIC_NAME = ? AND ROUTINE_TYPE = ? AND ORDINAL_POSITION > 0 \
    ORDER BY ORDINAL_POSITION";

async fn mysql_routine(pool: &MySqlPool, object: &Object) -> Result<Routine, Failure> {
    let kind = if object.kind == Kind::Procedure { "PROCEDURE" } else { "FUNCTION" };
    type Facts = (Option<String>, String, String, String, String, String, String);
    let row: Option<Facts> = sqlx::query_as(MYSQL_ROUTINE)
        .bind(&object.schema)
        .bind(&object.name)
        .bind(kind)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
    let Some((result, deterministic, data, security, definer, comment, current)) = row else {
        return Err(Failure::new(
            format!("{} isn't there any more", object.title()),
            "Refresh (⌘R) reads the list again.",
        ));
    };
    let raw: Vec<(i64, Option<String>, Option<String>, String)> = sqlx::query_as(MYSQL_PARAMETERS)
        .bind(&object.schema)
        .bind(&object.name)
        .bind(kind)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
    let args: Vec<Argument> = raw
        .into_iter()
        .map(|(_, mode, name, type_name)| Argument {
            name: name.unwrap_or_default(),
            type_name,
            mode: match mode.as_deref() {
                Some("OUT") => "OUT",
                Some("INOUT") => "INOUT",
                _ => "IN",
            },
            default: None,
        })
        .collect();
    let target = TableRef { schema: Some(object.schema.clone()), name: object.name.clone(), is_view: false };
    let show = format!("SHOW CREATE {kind} {}", Dialect::Mysql.qualified(&target));
    let row = sqlx::query(AssertSqlSafe(show)).fetch_one(pool).await.map_err(failed)?;
    // NULL where this account may not see the body.
    let definition = optional_text(&row, 2);
    let mut facts = vec![
        ("Deterministic", if deterministic.eq_ignore_ascii_case("YES") { "yes" } else { "no" }.to_owned()),
        ("SQL data", data.to_lowercase()),
        ("Security", security.to_lowercase()),
        ("Definer", definer.clone()),
    ];
    if !comment.is_empty() {
        facts.push(("Comment", comment));
    }
    let open_sql = definition.as_deref().map(|d| {
        let note = (security.eq_ignore_ascii_case("DEFINER") && !same_account(&definer, &current))
            .then_some((definer.as_str(), current.as_str()));
        mysql_open_sql(object, d, note)
    });
    let returns = match (object.kind, result) {
        (Kind::Function, Some(result)) => Returns::Type(result),
        _ => Returns::Nothing,
    };
    let call = Some(mysql_call(object, &args));
    Ok(Routine {
        language: None,
        volatility: None,
        args,
        returns,
        facts,
        used_by: Vec::new(),
        definition,
        source: if object.kind == Kind::Procedure {
            "from SHOW CREATE PROCEDURE"
        } else {
            "from SHOW CREATE FUNCTION"
        },
        open_sql,
        call,
    })
}

/// What a MariaDB sequence holds: one row, read from the sequence itself.
const MARIADB_SEQUENCE_VALUES: &str = "\
    SELECT CAST(next_not_cached_value AS CHAR), CAST(minimum_value AS CHAR), CAST(maximum_value AS CHAR), \
           CAST(start_value AS CHAR), CAST(increment AS CHAR), CAST(cache_size AS CHAR), \
           CAST(cycle_option AS CHAR) \
    FROM ";

/// Columns whose default takes the sequence's values: MariaDB writes such a
/// default `nextval(`db`.`seq`)`.
const MARIADB_SEQUENCE_USERS: &str = "\
    SELECT CAST(c.TABLE_SCHEMA AS CHAR), CAST(c.TABLE_NAME AS CHAR), CAST(c.COLUMN_NAME AS CHAR), \
           CAST(c.COLUMN_DEFAULT AS CHAR), CAST(t.TABLE_TYPE AS CHAR), CAST(DATABASE() AS CHAR) \
    FROM information_schema.COLUMNS c JOIN information_schema.TABLES t \
      ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
    WHERE INSTR(c.COLUMN_DEFAULT, ?) > 0 \
    ORDER BY c.TABLE_SCHEMA, c.TABLE_NAME, c.ORDINAL_POSITION";

async fn mariadb_sequence(pool: &MySqlPool, object: &Object) -> Result<Sequence, Failure> {
    let target = TableRef { schema: Some(object.schema.clone()), name: object.name.clone(), is_view: false };
    let name = Dialect::Mysql.qualified(&target);
    let no_such_table = |err: sqlx::Error| match &err {
        sqlx::Error::Database(db) if db.code().as_deref() == Some("42S02") => gone(object),
        _ => failed(err),
    };
    let row = sqlx::query(AssertSqlSafe(format!("SHOW CREATE SEQUENCE {name}")))
        .fetch_one(pool)
        .await
        .map_err(no_such_table)?;
    let create = optional_text(&row, 1).unwrap_or_default();
    type Values = (String, String, String, String, String, String, String);
    let (next, min, max, start, step, cache, cycles): Values =
        sqlx::query_as(AssertSqlSafe(format!("{MARIADB_SEQUENCE_VALUES}{name}")))
            .fetch_one(pool)
            .await
            .map_err(no_such_table)?;
    let users: Vec<(String, String, String, String, String, Option<String>)> =
        sqlx::query_as(MARIADB_SEQUENCE_USERS)
            .bind(format!("nextval({name})"))
            .fetch_all(pool)
            .await
            .map_err(failed)?;

    let type_name = mariadb_sequence_type(&create);
    let n = |v: &str| v.parse().map_or_else(|_| v.to_owned(), grouped);
    // The server hands out a cache's worth at a time and notes where the next
    // lot starts, so the next value is known only where nothing is cached.
    let cached = cache.parse::<i64>().map_or(true, |c| c > 1);
    let (next, next_fact) = if cached {
        (None, ("Next not cached", n(&next)))
    } else {
        (next.parse().ok(), ("Next value", n(&next)))
    };
    let facts = vec![
        ("Type", type_name.clone()),
        next_fact,
        ("Starts at", n(&start)),
        ("Step", n(&step)),
        ("Least", n(&min)),
        ("Greatest", n(&max)),
        ("Cache", n(&cache)),
        ("Cycles", if cycles == "1" { "yes" } else { "no" }.to_owned()),
    ];
    let used_by = users
        .into_iter()
        .map(|(schema, table, column, default, kind, current)| ColumnUse {
            label: if current.as_deref() == Some(schema.as_str()) {
                format!("{table}.{column}")
            } else {
                format!("{schema}.{table}.{column}")
            },
            table: TableRef { schema: Some(schema), name: table, is_view: kind == "VIEW" },
            default,
        })
        .collect();
    Ok(Sequence {
        type_name,
        next,
        facts,
        used_by,
        ddl: mariadb_sequence_ddl(&create),
        source: "from SHOW CREATE SEQUENCE",
    })
}

/// SHOW CREATE SEQUENCE's one line, a clause to a line as pg_dump lays a
/// sequence out; the table options, from ENGINE= on, kept as they are.
fn mariadb_sequence_ddl(create: &str) -> String {
    let create = create.trim_end();
    // The name is in backticks, a backtick in it doubled.
    let Some(rest) = create.strip_prefix("CREATE SEQUENCE `") else { return format!("{create};") };
    let mut end = None;
    let mut chars = rest.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '`' {
            if chars.peek().is_some_and(|&(_, next)| next == '`') {
                chars.next();
            } else {
                end = Some(i + 1);
                break;
            }
        }
    }
    let Some(end) = end else { return format!("{create};") };
    let (name, after) = rest.split_at(end);
    let (clauses, options) = match after.find(" ENGINE=") {
        Some(at) => (&after[..at], Some(after[at..].trim_start())),
        None => (after, None),
    };
    // The words a clause starts with.
    const STARTS: &str =
        "as start minvalue maxvalue nominvalue nomaxvalue increment cache nocache cycle nocycle";
    let mut ddl = format!("CREATE SEQUENCE `{name}");
    for word in clauses.split_whitespace() {
        let starts = STARTS.split(' ').any(|s| s == word);
        ddl.push_str(if starts { "\n    " } else { " " });
        ddl.push_str(word);
    }
    if let Some(options) = options {
        ddl.push_str("\n    ");
        ddl.push_str(options);
    }
    ddl.push(';');
    ddl
}

/// "CREATE SEQUENCE `s` as smallint unsigned start with 1 …": the type MariaDB
/// writes where it isn't bigint.
fn mariadb_sequence_type(create: &str) -> String {
    let head = create.split(" start with ").next().unwrap_or_default();
    match head.rsplit_once("` as ") {
        Some((_, type_name)) => type_name.trim().to_owned(),
        None => "bigint".to_owned(),
    }
}

/// `root@%` and `root@%`, or `'root'@'%'`: the same account however it's written.
fn same_account(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.replace(['\'', '`'], "");
    plain(a) == plain(b)
}

/// MySQL has no CREATE OR REPLACE for routines: Edit writes a DROP
/// and the CREATE, without its DEFINER, so the routine is made again by whoever
/// runs it. Where that changes whose rights it runs with, the first line says so.
fn mysql_open_sql(object: &Object, definition: &str, note: Option<(&str, &str)>) -> String {
    let kind = if object.kind == Kind::Procedure { "PROCEDURE" } else { "FUNCTION" };
    let create = without_definer(definition, kind);
    let mut sql = String::new();
    if let Some((definer, current)) = note {
        sql.push_str(&format!(
            "-- Defined by {definer}, so it ran with {definer}'s rights. \
             Made again here, it's defined by you, {current}, and runs with yours.\n"
        ));
    }
    let name = object.sql_name(Dialect::Mysql);
    sql.push_str(&format!("DROP {kind} IF EXISTS {name};\n"));
    // SHOW CREATE names it alone; outside the database in use, it's named with its own.
    let create = if object.label == object.name {
        create
    } else {
        let bare = format!("{kind} {}", Dialect::Mysql.identifier(&object.name));
        let quoted = format!("{kind} {}", Dialect::Mysql.quote(&object.name));
        create.replacen(&quoted, &format!("{kind} {name}"), 1).replacen(&bare, &format!("{kind} {name}"), 1)
    };
    sql.push_str(create.trim_end());
    sql.push_str(";\n");
    sql
}

/// The CREATE without `DEFINER=…` between CREATE and FUNCTION or PROCEDURE.
fn without_definer(definition: &str, kind: &str) -> String {
    let upper = definition.to_ascii_uppercase();
    if !upper.starts_with("CREATE DEFINER=") {
        return definition.to_owned();
    }
    match upper.find(&format!(" {kind} ")) {
        Some(at) => format!("CREATE{}", &definition[at..]),
        None => definition.to_owned(),
    }
}

/// A call with each argument to fill in. MySQL can't name them, so each name
/// goes beside its value as a comment. A procedure's OUT and INOUT arguments
/// are session variables, read after the call.
fn mysql_call(object: &Object, args: &[Argument]) -> Call {
    let name = object.sql_name(Dialect::Mysql);
    if object.kind == Kind::Function {
        let values: Vec<(String, String)> =
            args.iter().map(|a| (format!("/* {} */ ", a.name), "NULL".to_owned())).collect();
        return lay_out_call(&format!("SELECT {name}"), &values, ";");
    }
    let variable = |a: &Argument| format!("@{}", a.name);
    let set: Vec<String> =
        args.iter().filter(|a| a.mode == "INOUT").map(|a| format!("SET {} = NULL;\n", variable(a))).collect();
    let values: Vec<(String, String)> = args
        .iter()
        .map(|a| match a.mode {
            "IN" => (format!("/* {} */ ", a.name), "NULL".to_owned()),
            _ => (String::new(), variable(a)),
        })
        .collect();
    let read: Vec<String> = args.iter().filter(|a| a.mode != "IN").map(variable).collect();
    let end = if read.is_empty() { ";".to_owned() } else { format!(";\nSELECT {};", read.join(", ")) };
    let mut call = lay_out_call(&format!("CALL {name}"), &values, &end);
    let before: String = set.concat();
    if !before.is_empty() {
        call.first = call.first.map(|r| r.start + before.len()..r.end + before.len());
        call.sql = before + &call.sql;
    }
    // The first value to type over is an IN argument's; a variable needs nothing.
    if args.first().is_some_and(|a| a.mode != "IN") {
        call.first = None;
    }
    call
}

/// 1,000 and −1,000: digits in groups of three, as the grid writes counts.
fn grouped(v: i64) -> String {
    let digits = crate::grid::thousands(v.unsigned_abs());
    if v < 0 { format!("-{digits}") } else { digits }
}

fn optional_text(row: &MySqlRow, i: usize) -> Option<String> {
    row.try_get::<Option<String>, _>(i).ok().flatten().or_else(|| {
        row.try_get::<Option<Vec<u8>>, _>(i).ok().flatten().map(|b| String::from_utf8_lossy(&b).into_owned())
    })
}

fn failed(err: sqlx::Error) -> Failure {
    match err {
        sqlx::Error::Database(db) => Failure::plain(db.message()),
        other => Failure::plain(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(kind: Kind, name: &str) -> Object {
        Object {
            kind,
            schema: "public".into(),
            name: name.into(),
            label: name.into(),
            overload: None,
            oid: None,
        }
    }

    fn arg(name: &str, mode: &'static str, default: Option<&str>) -> Argument {
        Argument { name: name.into(), type_name: "text".into(), mode, default: default.map(Into::into) }
    }

    #[test]
    fn postgres_calls_name_their_arguments_and_write_defaults_in() {
        let f = object(Kind::Function, "price_with_tax");
        let call = postgres_call(
            &f,
            Kind::Function,
            &[arg("amount", "IN", None), arg("country", "IN", Some("'DE'::text"))],
            false,
        );
        assert_eq!(call.sql, "SELECT price_with_tax(amount => NULL, country => 'DE'::text);");
        assert_eq!(&call.sql[call.first.unwrap()], "NULL");

        let t = object(Kind::Function, "top_customers");
        let call = postgres_call(&t, Kind::Function, &[arg("n", "IN", Some("10"))], true);
        assert_eq!(call.sql, "SELECT * FROM top_customers(n => 10);");
        assert_eq!(&call.sql[call.first.unwrap()], "10");

        let p = object(Kind::Procedure, "archive_orders");
        let call = postgres_call(
            &p,
            Kind::Procedure,
            &[arg("before", "IN", None), arg("moved", "INOUT", Some("NULL::integer"))],
            false,
        );
        assert_eq!(call.sql, "CALL archive_orders(before => NULL, moved => NULL::integer);");
    }

    #[test]
    fn postgres_calls_leave_out_a_function_s_out_arguments_and_go_by_place_without_names() {
        let f = object(Kind::Function, "split");
        let call = postgres_call(&f, Kind::Function, &[arg("", "IN", None), arg("part", "OUT", None)], false);
        assert_eq!(call.sql, "SELECT split(NULL);");
        let many = [arg("a", "IN", None), arg("b", "IN", None), arg("c", "IN", None), arg("d", "IN", None)];
        let call = postgres_call(&f, Kind::Function, &many, false);
        assert_eq!(
            call.sql,
            "SELECT split(\n    a => NULL,\n    b => NULL,\n    c => NULL,\n    d => NULL\n);"
        );
        let first = call.first.unwrap();
        assert_eq!(
            (&call.sql[first.clone()], &call.sql[..first.start]),
            ("NULL", "SELECT split(\n    a => ")
        );
    }

    #[test]
    fn mysql_calls_name_arguments_in_comments_and_read_out_ones_back() {
        let f = object(Kind::Function, "price_with_tax");
        let call = mysql_call(&f, &[arg("amount", "IN", None), arg("country", "IN", None)]);
        assert_eq!(call.sql, "SELECT price_with_tax(/* amount */ NULL, /* country */ NULL);");
        assert_eq!(&call.sql[call.first.unwrap()], "NULL");
        let p = object(Kind::Procedure, "archive_orders");
        let call = mysql_call(&p, &[arg("before", "IN", None), arg("moved", "OUT", None)]);
        assert_eq!(call.sql, "CALL archive_orders(/* before */ NULL, @moved);\nSELECT @moved;");
        let call = mysql_call(&p, &[arg("total", "INOUT", None)]);
        assert_eq!(call.sql, "SET @total = NULL;\nCALL archive_orders(@total);\nSELECT @total;");
        assert_eq!(call.first, None);
    }

    #[test]
    fn mysql_open_sql_drops_the_definer_and_says_so_when_it_matters() {
        let f = object(Kind::Function, "price_with_tax");
        let shown = "CREATE DEFINER=`root`@`%` FUNCTION `price_with_tax`(amount DECIMAL(10,2)) RETURNS decimal(10,2)\n    DETERMINISTIC\nBEGIN\n  RETURN amount;\nEND";
        let sql = mysql_open_sql(&f, shown, None);
        assert_eq!(
            sql,
            "DROP FUNCTION IF EXISTS price_with_tax;\nCREATE FUNCTION `price_with_tax`(amount DECIMAL(10,2)) RETURNS decimal(10,2)\n    DETERMINISTIC\nBEGIN\n  RETURN amount;\nEND;\n"
        );
        let sql = mysql_open_sql(&f, shown, Some(("root@%", "app@%")));
        assert!(sql.starts_with("-- Defined by root@%, so it ran with root@%'s rights. Made again here, it's defined by you, app@%, and runs with yours.\nDROP"), "{sql}");
        assert!(same_account("root@%", "`root`@`%`"));
        assert!(!same_account("root@%", "app@%"));
    }

    #[test]
    fn mariadb_sequences_say_their_type_where_it_isn_t_bigint() {
        let small = "CREATE SEQUENCE `s` as smallint unsigned start with 5 minvalue 1 maxvalue 65534 \
                     increment by 1 nocache cycle ENGINE=InnoDB";
        assert_eq!(mariadb_sequence_type(small), "smallint unsigned");
        let plain = "CREATE SEQUENCE `s` start with 1 minvalue 1 maxvalue 9223372036854775806 \
                     increment by 1 cache 1000 nocycle ENGINE=InnoDB";
        assert_eq!(mariadb_sequence_type(plain), "bigint");
    }

    #[test]
    fn mariadb_sequences_are_laid_out_a_clause_to_a_line() {
        let small = "CREATE SEQUENCE `odd``name` as smallint unsigned start with 5 minvalue 1 maxvalue 65534 \
                     increment by 1 nocache cycle ENGINE=InnoDB COMMENT='a cache'";
        assert_eq!(
            mariadb_sequence_ddl(small),
            "CREATE SEQUENCE `odd``name`\n    as smallint unsigned\n    start with 5\n    minvalue 1\n    \
             maxvalue 65534\n    increment by 1\n    nocache\n    cycle\n    ENGINE=InnoDB COMMENT='a cache';"
        );
    }

    #[test]
    fn sequences_are_written_as_pg_dump_writes_them() {
        assert_eq!(
            sequence_ddl("public.invoice_number_seq", "bigint", 1000, 1, 1000, i64::MAX, 1, false),
            "CREATE SEQUENCE public.invoice_number_seq\n    START WITH 1000\n    INCREMENT BY 1\n    MINVALUE 1000\n    NO MAXVALUE\n    CACHE 1;"
        );
        assert_eq!(
            sequence_ddl("public.countdown", "integer", -1, -1, -10, -1, 5, true),
            "CREATE SEQUENCE public.countdown\n    AS integer\n    START WITH -1\n    INCREMENT BY -1\n    MINVALUE -10\n    NO MAXVALUE\n    CACHE 5\n    CYCLE;"
        );
    }
}
