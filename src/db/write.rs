//! Writing staged changes back: an INSERT per new row, an UPDATE per edited
//! row, a DELETE per deleted one, all run in one transaction, so a commit
//! lands completely or not at all. Schema changes (WS-9) run after them: in
//! the same transaction on PostgreSQL and SQLite, while MySQL commits each one
//! as it runs, so there the edits commit first and a failure says how far it got.
//!
//! Values travel as text, like everything the grid reads. PostgreSQL gets an
//! explicit cast to each column's type (`CAST($1 AS jsonb)`); MySQL and SQLite
//! convert text to the column's type themselves.

use sqlx::{AssertSqlSafe, Connection as _};

use super::browse::{Dialect, TableRef};
use super::{Failure, Session};

/// One statement to run, and how it reads in the preview.
#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    pub sql: String,
    pub params: Vec<String>,
    /// The same statement with literal values, for people to read.
    pub preview: String,
}

/// A column to set. `value: None` sets it to NULL.
pub struct Assignment<'a> {
    pub column: &'a str,
    pub type_name: &'a str,
    pub numeric: bool,
    pub value: Option<&'a str>,
}

/// One part of the key that finds the row.
pub struct KeyValue<'a> {
    pub column: &'a str,
    pub type_name: &'a str,
    pub numeric: bool,
    pub value: &'a str,
}

/// `UPDATE <table> SET ... WHERE <key> = ...` for one row.
pub fn update(d: Dialect, table: &TableRef, set: &[Assignment<'_>], key: &[KeyValue<'_>]) -> Statement {
    let mut params = Vec::new();
    let mut bind = |value: &str, type_name: &str| -> String {
        params.push(value.to_owned());
        d.parameter(params.len(), Some(&pg_cast(type_name)))
    };
    let sets: Vec<String> = set
        .iter()
        .map(|a| {
            let value = match a.value {
                Some(v) => bind(v, a.type_name),
                None => "NULL".into(),
            };
            format!("{} = {value}", d.quote(a.column))
        })
        .collect();
    let wheres: Vec<String> =
        key.iter().map(|k| format!("{} = {}", d.quote(k.column), bind(k.value, k.type_name))).collect();
    let target = d.qualified(table);
    let sql = format!("UPDATE {target} SET {} WHERE {}", sets.join(", "), wheres.join(" AND "));

    let preview_sets: Vec<String> =
        set.iter().map(|a| format!("{} = {}", d.quote(a.column), literal(d, a.value, a.numeric))).collect();
    let preview_wheres: Vec<String> = key
        .iter()
        .map(|k| format!("{} = {}", d.quote(k.column), literal(d, Some(k.value), k.numeric)))
        .collect();
    let preview =
        format!("UPDATE {target} SET {} WHERE {};", preview_sets.join(", "), preview_wheres.join(" AND "));
    Statement { sql, params, preview }
}

/// `INSERT INTO <table> (...) VALUES (...)` for one new row. Columns left out
/// are the database's to fill: its default, or the next key.
pub fn insert(d: Dialect, table: &TableRef, values: &[Assignment<'_>]) -> Statement {
    let target = d.qualified(table);
    if values.is_empty() {
        let sql = match d {
            Dialect::Mysql => format!("INSERT INTO {target} () VALUES ()"),
            Dialect::Postgres | Dialect::Sqlite => format!("INSERT INTO {target} DEFAULT VALUES"),
        };
        return Statement { preview: format!("{sql};"), sql, params: Vec::new() };
    }
    let mut params = Vec::new();
    let names: Vec<String> = values.iter().map(|a| d.quote(a.column)).collect();
    let binds: Vec<String> = values
        .iter()
        .map(|a| match a.value {
            None => "NULL".into(),
            Some(v) => {
                params.push(v.to_owned());
                d.parameter(params.len(), Some(&pg_cast(a.type_name)))
            }
        })
        .collect();
    let shown: Vec<String> = values.iter().map(|a| literal(d, a.value, a.numeric)).collect();
    let columns = names.join(", ");
    Statement {
        sql: format!("INSERT INTO {target} ({columns}) VALUES ({})", binds.join(", ")),
        params,
        preview: format!("INSERT INTO {target} ({columns}) VALUES ({});", shown.join(", ")),
    }
}

/// `DELETE FROM <table> WHERE <key> = ...` for one row.
pub fn delete(d: Dialect, table: &TableRef, key: &[KeyValue<'_>]) -> Statement {
    let mut params = Vec::new();
    let wheres: Vec<String> = key
        .iter()
        .map(|k| {
            params.push(k.value.to_owned());
            let bind = d.parameter(params.len(), Some(&pg_cast(k.type_name)));
            format!("{} = {bind}", d.quote(k.column))
        })
        .collect();
    let shown: Vec<String> = key
        .iter()
        .map(|k| format!("{} = {}", d.quote(k.column), literal(d, Some(k.value), k.numeric)))
        .collect();
    let target = d.qualified(table);
    Statement {
        sql: format!("DELETE FROM {target} WHERE {}", wheres.join(" AND ")),
        params,
        preview: format!("DELETE FROM {target} WHERE {};", shown.join(" AND ")),
    }
}

/// The type PostgreSQL casts a value to on its way into a column. An explicit
/// cast to varchar(10) or char(2) cuts a longer value short without a word,
/// where storing it in the column refuses it: so text goes in as text of any
/// length, and the column's own length is what checks it.
fn pg_cast(type_name: &str) -> String {
    let (base, array) = match type_name.strip_suffix("[]") {
        Some(base) => (base, "[]"),
        None => (type_name, ""),
    };
    let lower = base.trim().to_ascii_lowercase();
    let sized = |prefix: &str| lower.starts_with(prefix) && lower.ends_with(')');
    let cast = if sized("character varying(") || sized("varchar(") {
        "character varying"
    } else if sized("bit varying(") || sized("varbit(") {
        "bit varying"
    } else if lower == "character"
        || lower == "char"
        || lower == "bpchar"
        || sized("character(")
        || sized("char(")
        || sized("bpchar(")
    {
        "text"
    } else {
        return type_name.to_owned();
    };
    format!("{cast}{array}")
}

/// A value as a SQL literal, for reading: numbers bare, text quoted.
pub(crate) fn literal(d: Dialect, value: Option<&str>, numeric: bool) -> String {
    match value {
        None => "NULL".into(),
        Some(v) if numeric && v.parse::<f64>().is_ok() => v.to_owned(),
        Some(v) => d.text_literal(v),
    }
}

/// Runs the edits' statements in the transaction `$tx`. Each must match
/// exactly one row; returning early drops `$tx`, which rolls everything back.
/// A macro, because the three drivers' transactions share no trait that binds
/// strings generically.
macro_rules! run_edits {
    ($tx:expr, $statements:expr) => {
        for statement in $statements {
            let mut query = sqlx::query(AssertSqlSafe(statement.sql.clone()));
            for param in &statement.params {
                query = query.bind(param.clone());
            }
            let done = query.execute(&mut *$tx).await.map_err(|e| failed(e, Some(statement)))?;
            if done.rows_affected() != 1 {
                return Err(Failure::new(
                    format!("{} matched {} rows, not 1", statement.preview, done.rows_affected()),
                    "Nothing was committed. The row may have been changed or deleted since it was loaded; \
                     reload the table and try again. Your edits are still staged.",
                ));
            }
        }
    };
}

/// Runs schema statements in `$tx`, stopping at the first that fails.
macro_rules! run_schema {
    ($tx:expr, $schema:expr) => {
        for sql in $schema.iter().flat_map(|run: &SchemaRun| &run.statements) {
            sqlx::raw_sql(AssertSqlSafe(sql.clone()))
                .execute(&mut *$tx)
                .await
                .map_err(|e| schema_failed(e, sql))?;
        }
    };
}

/// One table's schema statements, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaRun {
    pub statements: Vec<String>,
    /// A SQLite rebuild: foreign keys off around it, checked before COMMIT.
    pub rebuild: bool,
}

/// Why a commit stopped, and what had landed before it did. Only MySQL lands
/// anything then: it commits each schema change as it runs.
#[derive(Debug)]
pub struct CommitFailure {
    pub failure: Failure,
    pub edits_landed: bool,
    /// Per table, how many of its schema statements ran.
    pub schema_landed: Vec<usize>,
}

impl From<Failure> for CommitFailure {
    fn from(failure: Failure) -> Self {
        CommitFailure { failure, edits_landed: false, schema_landed: Vec::new() }
    }
}

/// Runs the edits in one transaction; each must match exactly one row, and if
/// any fails or doesn't, nothing is written.
///
/// MySQL normally counts rows *changed*, so an UPDATE that sets a value a row
/// already has would read as 0. sqlx connects with the found-rows flag, which
/// makes it count rows matched, so the same check holds there too.
pub async fn apply(session: &Session, statements: &[Statement]) -> Result<(), Failure> {
    commit(session, statements, &[]).await.map_err(|f| f.failure)
}

/// Runs the edits, then the schema changes.
pub async fn commit(
    session: &Session,
    edits: &[Statement],
    schema: &[SchemaRun],
) -> Result<(), CommitFailure> {
    match session {
        Session::Postgres(pool) => {
            let result: Result<(), Failure> = async {
                let mut tx = pool.begin().await.map_err(|e| failed(e, None))?;
                run_edits!(tx, edits);
                run_schema!(tx, schema);
                tx.commit().await.map_err(|e| failed(e, None))
            }
            .await;
            Ok(result?)
        }
        Session::Sqlite(pool) => {
            let mut conn = pool.acquire().await.map_err(|e| failed(e, None))?;
            // Foreign keys can only be switched off outside a transaction.
            let rebuild = schema.iter().any(|run| run.rebuild);
            let enforced: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
                .fetch_one(&mut *conn)
                .await
                .map_err(|e| failed(e, None))?;
            if rebuild && enforced == 1 {
                sqlx::raw_sql("PRAGMA foreign_keys = OFF")
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| failed(e, None))?;
            }
            let result: Result<(), Failure> = async {
                let mut tx = conn.begin().await.map_err(|e| failed(e, None))?;
                run_edits!(tx, edits);
                run_schema!(tx, schema);
                if rebuild && enforced == 1 {
                    let broken: Vec<(String, Option<i64>, String)> =
                        sqlx::query_as("SELECT \"table\", rowid, parent FROM pragma_foreign_key_check")
                            .fetch_all(&mut *tx)
                            .await
                            .map_err(|e| failed(e, None))?;
                    if let Some((table, _, parent)) = broken.first() {
                        return Err(Failure::new(
                            format!("{} rows of {table} would point at nothing in {parent}", broken.len()),
                            "Nothing was committed; your changes are still staged.",
                        ));
                    }
                }
                tx.commit().await.map_err(|e| failed(e, None))
            }
            .await;
            if rebuild && enforced == 1 {
                let _ = sqlx::raw_sql("PRAGMA foreign_keys = ON").execute(&mut *conn).await;
            }
            Ok(result?)
        }
        Session::Mysql(pool, flavor) => {
            if !edits.is_empty() {
                let result: Result<(), Failure> = async {
                    let mut tx = pool.begin().await.map_err(|e| failed(e, None))?;
                    run_edits!(tx, edits);
                    tx.commit().await.map_err(|e| failed(e, None))
                }
                .await;
                result?;
            }
            let mut conn = pool.acquire().await.map_err(|e| failed(e, None))?;
            let mut landed = Vec::new();
            // A truncate turns key checks off around itself (WS-11).
            let mut keys_off = false;
            for run in schema {
                landed.push(0);
                for sql in &run.statements {
                    if let Err(e) = sqlx::raw_sql(AssertSqlSafe(sql.clone())).execute(&mut *conn).await {
                        // Key checks go back on before the connection returns
                        // to the pool, or it's closed rather than reused.
                        if keys_off
                            && sqlx::raw_sql("SET FOREIGN_KEY_CHECKS = 1").execute(&mut *conn).await.is_err()
                        {
                            let _ = conn.close().await;
                        }
                        let mut failure = schema_failed(e, sql);
                        let done: usize = landed.iter().sum();
                        failure.hint = Some(format!(
                            "{} commits each schema change as it runs: {}{} before it landed. \
                             What didn't is still staged.",
                            flavor.name(),
                            if edits.is_empty() { "" } else { "the cell edits and " },
                            match done {
                                0 => "nothing".to_owned(),
                                1 => "1 schema statement".to_owned(),
                                n => format!("{n} schema statements"),
                            }
                        ));
                        return Err(CommitFailure {
                            failure,
                            edits_landed: !edits.is_empty(),
                            schema_landed: landed,
                        });
                    }
                    match sql.as_str() {
                        "SET FOREIGN_KEY_CHECKS = 0" => keys_off = true,
                        "SET FOREIGN_KEY_CHECKS = 1" => keys_off = false,
                        _ => {}
                    }
                    *landed.last_mut().unwrap() += 1;
                }
            }
            Ok(())
        }
    }
}

fn schema_failed(err: sqlx::Error, sql: &str) -> Failure {
    let one_line: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    with_hint(
        &err,
        format!("While running {one_line}. Nothing was committed; your changes are still staged."),
    )
}

/// The error in its own words (plainly, when the server couldn't be reached,
/// with how), and what it means for the commit after that.
fn with_hint(err: &sqlx::Error, hint: String) -> Failure {
    let failure = Failure::of(err);
    let hint = match &failure.hint {
        Some(how) => format!("{how}. {hint}"),
        None => hint,
    };
    Failure { hint: Some(hint), ..failure }
}

fn failed(err: sqlx::Error, statement: Option<&Statement>) -> Failure {
    let hint = match statement {
        Some(s) => format!("While running {} Nothing was committed; your edits are still staged.", s.preview),
        None => "Nothing was committed; your edits are still staged.".to_owned(),
    };
    with_hint(&err, hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(schema: Option<&str>) -> TableRef {
        TableRef { schema: schema.map(str::to_owned), name: "customers".into(), is_view: false }
    }

    fn set<'a>(column: &'a str, type_name: &'a str, value: Option<&'a str>) -> Assignment<'a> {
        Assignment { column, type_name, numeric: type_name == "integer", value }
    }

    fn id(value: &str) -> KeyValue<'_> {
        KeyValue { column: "id", type_name: "integer", numeric: true, value }
    }

    #[test]
    fn postgres_casts_every_value_to_its_column_type() {
        let s = update(
            Dialect::Postgres,
            &table(Some("public")),
            &[set("plan", "text", Some("growth")), set("tags", "jsonb", None)],
            &[id("7")],
        );
        assert_eq!(
            s.sql,
            "UPDATE \"public\".\"customers\" SET \"plan\" = CAST($1 AS text), \"tags\" = NULL \
             WHERE \"id\" = CAST($2 AS integer)"
        );
        assert_eq!(s.params, ["growth", "7"]);
        assert_eq!(
            s.preview,
            "UPDATE \"public\".\"customers\" SET \"plan\" = 'growth', \"tags\" = NULL WHERE \"id\" = 7;"
        );
    }

    #[test]
    fn postgres_lets_the_column_check_text_length_rather_than_cutting_it() {
        assert_eq!(pg_cast("character varying(10)"), "character varying");
        assert_eq!(pg_cast("character(2)"), "text");
        assert_eq!(pg_cast("character varying(20)[]"), "character varying[]");
        assert_eq!(pg_cast("numeric(10,2)"), "numeric(10,2)");
        assert_eq!(pg_cast("jsonb"), "jsonb");
        let s = update(
            Dialect::Postgres,
            &table(None),
            &[set("code", "character varying(4)", Some("ABCDE"))],
            &[id("7")],
        );
        assert!(
            s.sql.starts_with("UPDATE \"customers\" SET \"code\" = CAST($1 AS character varying) WHERE"),
            "{}",
            s.sql
        );
    }

    #[test]
    fn postgres_new_rows_and_keys_are_not_cut_to_their_column_length_either() {
        let s = insert(
            Dialect::Postgres,
            &table(None),
            &[
                set("code", "character varying(4)", Some("ABCDE")),
                set("country", "character(2)", Some("USA")),
            ],
        );
        assert_eq!(
            s.sql,
            "INSERT INTO \"customers\" (\"code\", \"country\") \
             VALUES (CAST($1 AS character varying), CAST($2 AS text))"
        );
        // A key cut short could find another row.
        let key = KeyValue { column: "country", type_name: "character(2)", numeric: false, value: "USA" };
        assert_eq!(
            delete(Dialect::Postgres, &table(None), &[key]).sql,
            "DELETE FROM \"customers\" WHERE \"country\" = CAST($1 AS text)"
        );
    }

    #[test]
    fn mysql_and_sqlite_bind_text_and_quote_their_own_way() {
        let s = update(
            Dialect::Mysql,
            &table(Some("app")),
            &[set("note", "text", Some("it's a \\ path"))],
            &[id("7")],
        );
        assert_eq!(s.sql, "UPDATE `app`.`customers` SET `note` = ? WHERE `id` = ?");
        assert_eq!(s.preview, "UPDATE `app`.`customers` SET `note` = 'it''s a \\\\ path' WHERE `id` = 7;");

        let s = update(Dialect::Sqlite, &table(None), &[set("note", "TEXT", Some("x"))], &[id("7")]);
        assert_eq!(s.sql, "UPDATE \"customers\" SET \"note\" = ? WHERE \"id\" = ?");
    }

    #[test]
    fn inserts_name_only_what_was_filled_in() {
        let s = insert(
            Dialect::Postgres,
            &table(Some("public")),
            &[set("email", "text", Some("ada@post.org")), set("tags", "jsonb", None)],
        );
        assert_eq!(
            s.sql,
            "INSERT INTO \"public\".\"customers\" (\"email\", \"tags\") VALUES (CAST($1 AS text), NULL)"
        );
        assert_eq!(s.params, ["ada@post.org"]);
        assert_eq!(
            s.preview,
            "INSERT INTO \"public\".\"customers\" (\"email\", \"tags\") VALUES ('ada@post.org', NULL);"
        );
        // Nothing filled in: every column takes its default.
        assert_eq!(
            insert(Dialect::Sqlite, &table(None), &[]).sql,
            "INSERT INTO \"customers\" DEFAULT VALUES"
        );
        assert_eq!(
            insert(Dialect::Mysql, &table(Some("app")), &[]).sql,
            "INSERT INTO `app`.`customers` () VALUES ()"
        );
    }

    #[test]
    fn deletes_find_their_row_by_key() {
        let s = delete(Dialect::Postgres, &table(Some("public")), &[id("7")]);
        assert_eq!(s.sql, "DELETE FROM \"public\".\"customers\" WHERE \"id\" = CAST($1 AS integer)");
        assert_eq!(s.preview, "DELETE FROM \"public\".\"customers\" WHERE \"id\" = 7;");
        assert_eq!(
            delete(Dialect::Mysql, &table(Some("app")), &[id("7")]).sql,
            "DELETE FROM `app`.`customers` WHERE `id` = ?"
        );
    }
}
