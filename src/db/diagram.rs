//! What a Diagram tab draws (WS-16): a table, the tables its foreign keys
//! point at, and the tables whose foreign keys point at it, each with its
//! columns, their types, and which of them are keys. The links come from the
//! table's structure; the other tables' columns are read together, in one go
//! where the server allows it.

use std::collections::HashMap;

use sqlx::AssertSqlSafe;

use super::browse::{Dialect, TableRef};
use super::structure;
use super::{Failure, Session};

/// A table as the diagram draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub table: TableRef,
    /// "orders", or "billing.orders" outside the default schema.
    pub label: String,
    pub columns: Vec<CardColumn>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CardColumn {
    pub name: String,
    /// As headers and lists show it: `int4`, `varchar(40)`.
    pub type_name: String,
    /// Part of the primary key.
    pub key: bool,
    /// Part of a foreign key.
    pub foreign: bool,
}

/// A foreign key: its columns on one card point at columns on another, pair by pair.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// The card the key is on, as an index into [`Neighbourhood::cards`].
    pub from: usize,
    pub columns: Vec<String>,
    /// The card it points at.
    pub to: usize,
    pub to_columns: Vec<String>,
}

/// A table and every table a foreign key links it to, either way.
#[derive(Clone, Debug, PartialEq)]
pub struct Neighbourhood {
    /// The table first, then each table linked to it, once each.
    pub cards: Vec<Card>,
    /// Its own foreign keys, in its order, then those of other tables that point at it.
    pub links: Vec<Link>,
}

/// Reads `table`, which the list calls `label`, and the tables around it.
pub async fn neighbourhood(
    session: &Session,
    table: &TableRef,
    label: &str,
) -> Result<Neighbourhood, Failure> {
    let dialect = session.dialect();
    let s = structure::structure(session, table).await?;
    let mut tables = vec![(table.clone(), label.to_owned())];
    let mut place =
        |t: &TableRef, label: &str| match tables.iter().position(|(seen, _)| same(dialect, seen, t)) {
            Some(i) => i,
            None => {
                tables.push((t.clone(), label.to_owned()));
                tables.len() - 1
            }
        };
    let mut links = Vec::new();
    for fk in &s.foreign_keys {
        let to = place(&fk.target, &fk.target_label);
        links.push(Link { from: 0, columns: fk.columns.clone(), to, to_columns: fk.target_columns.clone() });
    }
    for r in &s.referenced_by {
        // Its keys on itself are among its own, above.
        if same(dialect, &r.table, table) {
            continue;
        }
        let from = place(&r.table, &r.label);
        links.push(Link { from, columns: r.columns.clone(), to: 0, to_columns: r.refers_to.clone() });
    }
    let refs: Vec<TableRef> = tables.iter().map(|(t, _)| t.clone()).collect();
    let mut read = columns(session, &refs).await?;
    let cards = tables
        .into_iter()
        .enumerate()
        .map(|(i, (table, label))| Card { table, label, columns: read.remove(&i).unwrap_or_default() })
        .collect();
    Ok(Neighbourhood { cards, links })
}

/// The same table: SQLite's names are the same whatever their case.
fn same(dialect: Dialect, a: &TableRef, b: &TableRef) -> bool {
    a.schema == b.schema
        && if dialect == Dialect::Sqlite { a.name.eq_ignore_ascii_case(&b.name) } else { a.name == b.name }
}

/// Each table's columns in order, with which are keys, by its place in `tables`.
async fn columns(session: &Session, tables: &[TableRef]) -> Result<HashMap<usize, Vec<CardColumn>>, Failure> {
    let dialect = session.dialect();
    let mut out: HashMap<usize, Vec<CardColumn>> = HashMap::new();
    match session {
        Session::Postgres(pool) => {
            let names: Vec<String> = tables.iter().map(|t| dialect.qualified(t)).collect();
            let rows: Vec<(i64, String, String, bool, bool)> =
                sqlx::query_as(PG_COLUMNS).bind(names).fetch_all(pool).await.map_err(failed)?;
            for (ord, name, type_name, key, foreign) in rows {
                let type_name = dialect.type_label(&type_name);
                let at = usize::try_from(ord - 1).unwrap_or_default();
                out.entry(at).or_default().push(CardColumn { name, type_name, key, foreign });
            }
        }
        Session::Mysql(pool, _) => {
            let pairs = vec!["(?, ?)"; tables.len()].join(", ");
            let place = |schema: &str, name: &str| {
                tables.iter().position(|t| t.schema.as_deref() == Some(schema) && t.name == name)
            };
            let mut keys: HashMap<(usize, String), (bool, bool)> = HashMap::new();
            let sql = format!("{MYSQL_KEYS} WHERE (table_schema, table_name) IN ({pairs}) {MYSQL_KEYS_END}");
            let mut query =
                sqlx::query_as::<_, (String, String, String, String, Option<String>)>(AssertSqlSafe(sql));
            for t in tables {
                query = query.bind(t.schema.clone().unwrap_or_default()).bind(t.name.clone());
            }
            for (schema, table, column, constraint, points_at) in
                query.fetch_all(pool).await.map_err(failed)?
            {
                if let Some(at) = place(&schema, &table) {
                    let flags = keys.entry((at, column)).or_default();
                    flags.0 |= constraint == "PRIMARY";
                    flags.1 |= points_at.is_some();
                }
            }
            let sql =
                format!("{MYSQL_COLUMNS} WHERE (table_schema, table_name) IN ({pairs}) {MYSQL_COLUMNS_END}");
            let mut query = sqlx::query_as::<_, (String, String, String, String)>(AssertSqlSafe(sql));
            for t in tables {
                query = query.bind(t.schema.clone().unwrap_or_default()).bind(t.name.clone());
            }
            for (schema, table, name, type_name) in query.fetch_all(pool).await.map_err(failed)? {
                if let Some(at) = place(&schema, &table) {
                    let (key, foreign) = keys.get(&(at, name.clone())).copied().unwrap_or_default();
                    out.entry(at).or_default().push(CardColumn { name, type_name, key, foreign });
                }
            }
        }
        Session::Sqlite(pool) => {
            for (at, t) in tables.iter().enumerate() {
                let foreign: Vec<String> =
                    sqlx::query_scalar("SELECT DISTINCT \"from\" FROM pragma_foreign_key_list(?1)")
                        .bind(&t.name)
                        .fetch_all(pool)
                        .await
                        .map_err(failed)?;
                let info: Vec<(String, String, i64)> =
                    sqlx::query_as("SELECT name, type, pk FROM pragma_table_info(?1) ORDER BY cid")
                        .bind(&t.name)
                        .fetch_all(pool)
                        .await
                        .map_err(failed)?;
                let columns = info
                    .into_iter()
                    .map(|(name, type_name, pk)| CardColumn {
                        foreign: foreign.contains(&name),
                        name,
                        type_name,
                        key: pk > 0,
                    })
                    .collect();
                out.insert(at, columns);
            }
        }
    }
    Ok(out)
}

/// Every column of the tables named, each with its table's place among them (from 1),
/// whether it's in the primary key and whether it's in a foreign key.
const PG_COLUMNS: &str = "\
    SELECT t.ord, a.attname::text, format_type(a.atttypid, a.atttypmod), \
           COALESCE(a.attnum = ANY(i.indkey), false), \
           EXISTS (SELECT 1 FROM pg_constraint f \
                   WHERE f.conrelid = a.attrelid AND f.contype = 'f' AND a.attnum = ANY(f.conkey)) \
    FROM unnest($1::text[]) WITH ORDINALITY t(name, ord) \
    JOIN pg_attribute a ON a.attrelid = t.name::regclass AND a.attnum > 0 AND NOT a.attisdropped \
    LEFT JOIN pg_index i ON i.indrelid = a.attrelid AND i.indisprimary \
    ORDER BY t.ord, a.attnum";

const MYSQL_COLUMNS: &str = "\
    SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(column_name AS CHAR), \
           CAST(column_type AS CHAR) \
    FROM information_schema.columns";
const MYSQL_COLUMNS_END: &str = "ORDER BY table_schema, table_name, ordinal_position";

/// The columns in a primary or foreign key, which says which by what it points at.
const MYSQL_KEYS: &str = "\
    SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(column_name AS CHAR), \
           CAST(constraint_name AS CHAR), CAST(referenced_table_name AS CHAR) \
    FROM information_schema.key_column_usage";
const MYSQL_KEYS_END: &str = "AND (constraint_name = 'PRIMARY' OR referenced_table_name IS NOT NULL)";

fn failed(err: sqlx::Error) -> Failure {
    match err {
        sqlx::Error::Database(db) => Failure::plain(db.message()),
        other => Failure::plain(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    /// A school, with a key on two columns, two keys to one table, and one to itself.
    const SCHOOL: &str = "
        CREATE TABLE subjects (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
            parent_id INTEGER REFERENCES subjects(id));
        CREATE TABLE teachers (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
        CREATE TABLE lessons (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
            subject_id INTEGER NOT NULL REFERENCES subjects(id),
            teacher_id INTEGER REFERENCES teachers);
        CREATE TABLE cover (id INTEGER PRIMARY KEY, teacher_id INTEGER REFERENCES teachers(id),
            cover_id INTEGER REFERENCES Teachers(id), note TEXT);
        CREATE TABLE homework (lesson_id INTEGER REFERENCES lessons(id), number INTEGER,
            title TEXT, PRIMARY KEY (lesson_id, number));
        CREATE TABLE marks (id INTEGER PRIMARY KEY, lesson_id INTEGER, number INTEGER, score NUMERIC,
            FOREIGN KEY (lesson_id, number) REFERENCES homework (lesson_id, number));";

    async fn school() -> Session {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(AssertSqlSafe(SCHOOL)).execute(&pool).await.unwrap();
        Session::Sqlite(pool)
    }

    fn table(name: &str) -> TableRef {
        TableRef { schema: None, name: name.into(), is_view: false }
    }

    /// The table's own label, then the others' in order: SQLite numbers a
    /// table's keys backwards from how they're written, so their order isn't kept.
    fn labels(n: &Neighbourhood) -> (&str, Vec<&str>) {
        let mut others: Vec<&str> = n.cards[1..].iter().map(|c| c.label.as_str()).collect();
        others.sort();
        (n.cards[0].label.as_str(), others)
    }

    /// Each link as (from, its first column, to, the column it points at), by labels, sorted.
    fn pairs(n: &Neighbourhood) -> Vec<(&str, &str, &str, &str)> {
        let label = |i: usize| n.cards[i].label.as_str();
        let mut pairs: Vec<_> = n
            .links
            .iter()
            .map(|l| (label(l.from), l.columns[0].as_str(), label(l.to), l.to_columns[0].as_str()))
            .collect();
        pairs.sort();
        pairs
    }

    #[tokio::test]
    async fn a_table_comes_with_what_it_points_at_and_what_points_at_it() {
        let session = school().await;
        let n = neighbourhood(&session, &table("lessons"), "lessons").await.unwrap();
        assert_eq!(labels(&n), ("lessons", vec!["homework", "subjects", "teachers"]));
        // A key that names no column points at the primary key.
        assert_eq!(
            pairs(&n),
            [
                ("homework", "lesson_id", "lessons", "id"),
                ("lessons", "subject_id", "subjects", "id"),
                ("lessons", "teacher_id", "teachers", "id"),
            ]
        );
        // Its own keys come first.
        assert_eq!(n.links[2].from, n.cards.iter().position(|c| c.label == "homework").unwrap());

        let lessons = &n.cards[0].columns;
        let flags: Vec<(&str, &str, bool, bool)> =
            lessons.iter().map(|c| (c.name.as_str(), c.type_name.as_str(), c.key, c.foreign)).collect();
        assert_eq!(
            flags,
            [
                ("id", "INTEGER", true, false),
                ("name", "TEXT", false, false),
                ("subject_id", "INTEGER", false, true),
                ("teacher_id", "INTEGER", false, true),
            ]
        );
        // The other tables have all their columns too, keys marked.
        let homework = &n.cards.iter().find(|c| c.label == "homework").unwrap().columns;
        assert_eq!(homework.iter().filter(|c| c.key).count(), 2);
        assert!(homework[0].foreign && !homework[1].foreign);
    }

    #[tokio::test]
    async fn two_keys_to_one_table_share_its_card_and_a_key_on_itself_points_home() {
        let session = school().await;
        let teachers = neighbourhood(&session, &table("teachers"), "teachers").await.unwrap();
        // cover's two keys, one naming Teachers in another case, are one card.
        assert_eq!(labels(&teachers), ("teachers", vec!["cover", "lessons"]));
        let cover = teachers.cards.iter().position(|c| c.label == "cover").unwrap();
        let mut from_cover: Vec<&str> =
            teachers.links.iter().filter(|l| l.from == cover).map(|l| l.columns[0].as_str()).collect();
        from_cover.sort();
        assert_eq!(from_cover, ["cover_id", "teacher_id"]);

        let subjects = neighbourhood(&session, &table("subjects"), "subjects").await.unwrap();
        assert_eq!(labels(&subjects), ("subjects", vec!["lessons"]));
        assert_eq!((subjects.links[0].from, subjects.links[0].to), (0, 0));
        // Its key on itself counts once, among its own.
        assert_eq!(subjects.links.len(), 2);
    }

    #[tokio::test]
    async fn a_key_on_two_columns_is_one_link_of_two_pairs() {
        let session = school().await;
        let marks = neighbourhood(&session, &table("marks"), "marks").await.unwrap();
        assert_eq!(labels(&marks), ("marks", vec!["homework"]));
        assert_eq!(marks.links.len(), 1);
        assert_eq!(marks.links[0].columns, ["lesson_id", "number"]);
        assert_eq!(marks.links[0].to_columns, ["lesson_id", "number"]);
    }
}
