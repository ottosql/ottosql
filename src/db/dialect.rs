//! How each database writes SQL, in one place: names; values and parameters;
//! a value read as text; paging, a read-only transaction and EXPLAIN; the types
//! and index methods it offers; and how its SQL is read (comments, strings,
//! quoted names). What OttoSQL writes is built from these, so a new database
//! fills them in once.
//!
//! Whole statements that one feature writes (an ALTER plan, an upsert, the
//! table dialog's TRUNCATE) stay with that feature, built from these. So do
//! the checks of what a database can or can't do.

use super::browse::{Column, TableRef};
use crate::editor::sql::is_keyword;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Mysql,
    Sqlite,
}

/// What a new table's column holds, for the type it's given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    /// Text of any length, or nothing yet.
    Text,
    /// Text of up to 255 characters.
    ShortText,
    Integer,
    BigInteger,
    /// Numbers with `scale` digits after the point and `precision` in all.
    Decimal {
        precision: usize,
        scale: usize,
    },
    Boolean,
    Date,
    Timestamp,
    /// A timestamp with its offset from UTC.
    ZonedTimestamp,
    Json,
    Uuid,
}

impl Dialect {
    // ---- Names ----

    /// A name quoted, its own quote marks doubled.
    pub fn quote(self, name: &str) -> String {
        match self {
            Dialect::Mysql => format!("`{}`", name.replace('`', "``")),
            Dialect::Postgres | Dialect::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    /// A table's name, with its schema where the database has them.
    pub fn qualified(self, table: &TableRef) -> String {
        self.in_schema(table.schema.as_deref(), &table.name)
    }

    /// `name` in `schema`, quoted; SQLite has no schemas to name.
    pub fn in_schema(self, schema: Option<&str>, name: &str) -> String {
        match schema {
            Some(schema) if self != Dialect::Sqlite => format!("{}.{}", self.quote(schema), self.quote(name)),
            _ => self.quote(name),
        }
    }

    /// A name bare where it can be: a plain word that isn't a keyword, in
    /// lower case where the database folds bare names. Quoted otherwise.
    pub fn identifier(self, name: &str) -> String {
        let plain = name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            && !is_keyword(name)
            && (!self.folds_bare_names() || !name.chars().any(char::is_uppercase));
        if plain { name.to_owned() } else { self.quote(name) }
    }

    /// Whether bare names are folded to lower case, so a name with capitals
    /// has to be quoted (PostgreSQL).
    pub fn folds_bare_names(self) -> bool {
        self == Dialect::Postgres
    }

    // ---- Values ----

    /// Text as a quoted literal: its quotes doubled, and on MySQL, which
    /// reads a backslash as an escape, its backslashes too.
    pub fn text_literal(self, text: &str) -> String {
        let quoted = text.replace('\'', "''");
        if self.backslash_escapes() {
            format!("'{}'", quoted.replace('\\', "\\\\"))
        } else {
            format!("'{quoted}'")
        }
    }

    /// Bytes, given as hex digits, as a literal the database reads as bytes;
    /// `None` where it has none, so they go in as text (PostgreSQL's `\x…`).
    pub fn bytes_literal(self, hex: &str) -> Option<String> {
        match self {
            Dialect::Postgres => None,
            Dialect::Mysql => Some(format!("0x{hex}")),
            Dialect::Sqlite => Some(format!("X'{hex}'")),
        }
    }

    /// The `n`th bound parameter, counted from 1. PostgreSQL's take a cast
    /// to the column's type, as text is bound; the others read `?` in order.
    pub fn parameter(self, n: usize, cast: Option<&str>) -> String {
        match (self, cast) {
            (Dialect::Postgres, Some(type_name)) => format!("CAST(${n} AS {type_name})"),
            (Dialect::Postgres, None) => format!("${n}"),
            (Dialect::Mysql | Dialect::Sqlite, _) => "?".to_owned(),
        }
    }

    // ---- Values read as text ----

    /// An expression's value as text.
    pub fn as_text(self, expr: &str) -> String {
        match self {
            Dialect::Postgres => format!("{expr}::text"),
            Dialect::Mysql => format!("CAST({expr} AS CHAR CHARACTER SET utf8mb4)"),
            Dialect::Sqlite => format!("CAST({expr} AS TEXT)"),
        }
    }

    /// The first `n` characters of text.
    pub fn text_prefix(self, text: &str, n: usize) -> String {
        match self {
            Dialect::Postgres => format!("left({text}, {n})"),
            Dialect::Mysql => format!("LEFT({text}, {n})"),
            Dialect::Sqlite => format!("substr({text}, 1, {n})"),
        }
    }

    /// Text's length in characters, as a 64-bit integer.
    pub fn text_length(self, text: &str) -> String {
        match self {
            // char_length is an int4.
            Dialect::Postgres => format!("char_length({text})::int8"),
            Dialect::Mysql => format!("CHAR_LENGTH({text})"),
            Dialect::Sqlite => format!("length({text})"),
        }
    }

    /// A column's value whole as text; binary as `0x` and hex, and MariaDB's
    /// vectors by VEC_ToText, the only way they read as text.
    pub fn column_text(self, c: &Column) -> String {
        let q = self.quote(&c.name);
        match self {
            Dialect::Mysql if c.binary => format!("CONCAT('0x', HEX({q}))"),
            Dialect::Mysql if c.vector => format!("VEC_ToText({q})"),
            Dialect::Sqlite => {
                format!("CASE typeof({q}) WHEN 'blob' THEN '0x' || hex({q}) ELSE {} END", self.as_text(&q))
            }
            Dialect::Postgres | Dialect::Mysql => self.as_text(&q),
        }
    }

    /// A column's value as text cut to `n` characters; on SQLite a blob as its size.
    pub fn column_preview(self, c: &Column, n: usize) -> String {
        let q = self.quote(&c.name);
        match self {
            Dialect::Mysql if c.binary => format!("CONCAT('0x', LEFT(HEX({q}), {n}))"),
            Dialect::Mysql if c.vector => self.text_prefix(&format!("VEC_ToText({q})"), n),
            Dialect::Sqlite => format!(
                "CASE typeof({q}) WHEN 'blob' THEN '(blob, ' || length({q}) || ' bytes)' ELSE {} END",
                self.text_prefix(&self.as_text(&q), n)
            ),
            Dialect::Postgres | Dialect::Mysql => self.text_prefix(&self.as_text(&q), n),
        }
    }

    // ---- Parts of statements ----

    /// Rows from `offset` on, with no limit: MySQL and SQLite take an OFFSET
    /// only after a LIMIT.
    pub fn offset_without_limit(self, offset: u64) -> String {
        match self {
            Dialect::Postgres => format!("OFFSET {offset}"),
            Dialect::Mysql => format!("LIMIT 18446744073709551615 OFFSET {offset}"),
            Dialect::Sqlite => format!("LIMIT -1 OFFSET {offset}"),
        }
    }

    /// How a transaction that can only read starts. A function in a filter
    /// can switch off the connection's read-only default for what's next,
    /// but not this.
    pub fn begin_read_only(self) -> &'static str {
        match self {
            Dialect::Postgres => "BEGIN READ ONLY",
            Dialect::Mysql => "START TRANSACTION READ ONLY",
            // Opened read-only, which can't be switched off.
            Dialect::Sqlite => "BEGIN",
        }
    }

    /// EXPLAIN for one statement. PostgreSQL's parenthesised options can't
    /// be followed by ANALYZE, so the statement can't turn it into a real run.
    pub fn explain(self, statement: &str) -> String {
        match self {
            Dialect::Postgres => format!("EXPLAIN (FORMAT TEXT) {statement}"),
            Dialect::Mysql => format!("EXPLAIN {statement}"),
            Dialect::Sqlite => format!("EXPLAIN QUERY PLAN {statement}"),
        }
    }

    /// LIKE that ignores case: MySQL's and SQLite's LIKE does already.
    pub fn like_any_case(self) -> &'static str {
        if self == Dialect::Postgres { "ILIKE" } else { "LIKE" }
    }

    /// A new table's first column, numbered by the database as rows go in.
    pub fn identity_column(self, name: &str) -> String {
        let q = self.quote(name);
        match self {
            Dialect::Postgres => format!("{q} bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY"),
            Dialect::Mysql => format!("{q} BIGINT AUTO_INCREMENT PRIMARY KEY"),
            Dialect::Sqlite => format!("{q} INTEGER PRIMARY KEY"),
        }
    }

    // ---- Types and index methods ----

    /// A type as headers and lists show it. PostgreSQL's long standard names
    /// take its own short ones, as its driver and `pg_type` name them
    /// (`timestamptz(3)`, `varchar(255)`, `int4`, `float8`), which say what's
    /// stored; MySQL's are short already, and SQLite's are shown as declared.
    pub fn type_label(self, type_name: &str) -> String {
        if self != Dialect::Postgres {
            return type_name.to_owned();
        }
        let base = type_name.trim_end_matches("[]");
        let arrays = &type_name[base.len()..];
        // `name(n)…` with nothing or a length after `name`, as `(n)…`.
        let after =
            |name: &str| base.strip_prefix(name).filter(|rest| rest.is_empty() || rest.starts_with('('));
        let short = match base {
            "smallint" => "int2".to_owned(),
            "integer" => "int4".to_owned(),
            "bigint" => "int8".to_owned(),
            "real" => "float4".to_owned(),
            "double precision" => "float8".to_owned(),
            "boolean" => "bool".to_owned(),
            "bpchar" => "char".to_owned(),
            _ => {
                if let Some(zoned) = base.strip_suffix(" with time zone") {
                    let (name, precision) = zoned.split_at(zoned.find('(').unwrap_or(zoned.len()));
                    format!("{name}tz{precision}")
                } else if let Some(plain) = base.strip_suffix(" without time zone") {
                    plain.to_owned()
                } else if let Some(length) = after("character varying") {
                    format!("varchar{length}")
                } else if let Some(length) = after("bit varying") {
                    format!("varbit{length}")
                } else if let Some(length) = after("character") {
                    format!("char{length}")
                } else {
                    base.to_owned()
                }
            }
        };
        short + arrays
    }

    /// Common types, offered while a column's type is typed in Structure, the
    /// first for a new column; any other the database knows can be typed in full.
    pub fn column_types(self) -> &'static [&'static str] {
        match self {
            Dialect::Postgres => &[
                "text",
                "varchar(255)",
                "char(2)",
                "int4",
                "int8",
                "int2",
                "numeric(12,2)",
                "float4",
                "float8",
                "bool",
                "date",
                "timestamptz",
                "timestamp",
                "time",
                "interval",
                "uuid",
                "jsonb",
                "json",
                "bytea",
                "text[]",
            ],
            Dialect::Mysql => &[
                "varchar(255)",
                "char(2)",
                "text",
                "mediumtext",
                "int",
                "bigint",
                "smallint",
                "tinyint(1)",
                "decimal(12,2)",
                "double",
                "float",
                "date",
                "datetime",
                "timestamp",
                "time",
                "json",
                "blob",
            ],
            Dialect::Sqlite => {
                &["TEXT", "INTEGER", "REAL", "NUMERIC", "BLOB", "DATE", "DATETIME", "BOOLEAN", "JSON"]
            }
        }
    }

    /// The types an imported table's column can be given.
    pub fn import_types(self) -> &'static [&'static str] {
        match self {
            Dialect::Postgres => &[
                "text",
                "integer",
                "bigint",
                "numeric",
                "boolean",
                "date",
                "timestamp",
                "timestamptz",
                "jsonb",
                "uuid",
            ],
            Dialect::Mysql => &[
                "VARCHAR(255)",
                "TEXT",
                "INT",
                "BIGINT",
                "DECIMAL(12,2)",
                "BOOLEAN",
                "DATE",
                "DATETIME",
                "JSON",
            ],
            Dialect::Sqlite => &["TEXT", "INTEGER", "REAL", "NUMERIC", "BOOLEAN", "DATE", "DATETIME", "JSON"],
        }
    }

    /// The type a new table's column is given for what it holds.
    pub fn type_for(self, holds: Holds) -> String {
        let pick = |pg: &str, my: &str, lite: &str| {
            match self {
                Dialect::Postgres => pg,
                Dialect::Mysql => my,
                Dialect::Sqlite => lite,
            }
            .to_owned()
        };
        match holds {
            Holds::Text => pick("text", "TEXT", "TEXT"),
            Holds::ShortText => pick("text", "VARCHAR(255)", "TEXT"),
            Holds::Integer => pick("integer", "INT", "INTEGER"),
            Holds::BigInteger => pick("bigint", "BIGINT", "INTEGER"),
            Holds::Decimal { precision, scale } => {
                pick("numeric", &format!("DECIMAL({precision},{scale})"), "NUMERIC")
            }
            Holds::Boolean => pick("boolean", "BOOLEAN", "BOOLEAN"),
            Holds::Date => pick("date", "DATE", "DATE"),
            Holds::Timestamp => pick("timestamp", "DATETIME", "DATETIME"),
            Holds::ZonedTimestamp => pick("timestamptz", "DATETIME", "DATETIME"),
            Holds::Json => pick("jsonb", "JSON", "JSON"),
            Holds::Uuid => pick("uuid", "CHAR(36)", "TEXT"),
        }
    }

    /// The methods an index can be built with: the usual one first; none to
    /// pick on SQLite, which has only that.
    pub fn index_methods(self) -> &'static [&'static str] {
        match self {
            Dialect::Postgres => &["btree", "hash", "gin", "gist", "brin"],
            Dialect::Mysql => &["BTREE", "HASH"],
            Dialect::Sqlite => &[],
        }
    }

    /// The method an index is built with unless another is picked.
    pub fn usual_index_method(self) -> &'static str {
        match self {
            Dialect::Mysql => "BTREE",
            Dialect::Postgres | Dialect::Sqlite => "btree",
        }
    }

    // ---- How its SQL is read ----

    /// `#` starts a comment to the end of the line (MySQL).
    pub fn hash_comments(self) -> bool {
        self == Dialect::Mysql
    }

    /// `--` starts a comment only before a space or the end (MySQL).
    pub fn dash_comment_needs_space(self) -> bool {
        self == Dialect::Mysql
    }

    /// `/* */` comments nest (PostgreSQL).
    pub fn nested_comments(self) -> bool {
        self == Dialect::Postgres
    }

    /// A backslash in a string escapes the next character (MySQL).
    pub fn backslash_escapes(self) -> bool {
        self == Dialect::Mysql
    }

    /// `"…"` is a string, not a quoted name (MySQL).
    pub fn double_quoted_strings(self) -> bool {
        self == Dialect::Mysql
    }

    /// `[…]` quotes a name (SQLite).
    pub fn bracketed_names(self) -> bool {
        self == Dialect::Sqlite
    }

    /// `E'…'` is a string that takes backslash escapes (PostgreSQL).
    pub fn escape_strings(self) -> bool {
        self == Dialect::Postgres
    }

    /// `$$…$$` and `$tag$…$tag$` quote a body (PostgreSQL).
    pub fn dollar_quotes(self) -> bool {
        self == Dialect::Postgres
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Dialect; 3] = [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite];

    #[test]
    fn names_are_quoted_and_qualified_as_each_database_has_them() {
        assert_eq!(ALL.map(|d| d.quote("or\"de`rs")), ["\"or\"\"de`rs\"", "`or\"de``rs`", "\"or\"\"de`rs\""]);
        assert_eq!(
            ALL.map(|d| d.in_schema(Some("app"), "orders")),
            ["\"app\".\"orders\"", "`app`.`orders`", "\"orders\""]
        );
        assert_eq!(ALL.map(|d| d.in_schema(None, "orders")), ["\"orders\"", "`orders`", "\"orders\""]);
        // Bare where it can be; PostgreSQL would fold the capitals.
        assert_eq!(ALL.map(|d| d.identifier("Orders")), ["\"Orders\"", "Orders", "Orders"]);
        assert_eq!(ALL.map(|d| d.identifier("order")), ["\"order\"", "`order`", "\"order\""]);
        assert_eq!(ALL.map(|d| d.identifier("line_items")), ["line_items"; 3]);
    }

    #[test]
    fn values_and_parameters_are_written_as_each_database_reads_them() {
        assert_eq!(
            ALL.map(|d| d.text_literal("it's a \\ path")),
            ["'it''s a \\ path'", "'it''s a \\\\ path'", "'it''s a \\ path'"]
        );
        assert_eq!(
            ALL.map(|d| d.bytes_literal("00FF")),
            [None, Some("0x00FF".into()), Some("X'00FF'".into())]
        );
        assert_eq!(ALL.map(|d| d.parameter(2, Some("int8"))), ["CAST($2 AS int8)", "?", "?"]);
        assert_eq!(ALL.map(|d| d.parameter(2, None)), ["$2", "?", "?"]);
    }

    #[test]
    fn values_are_read_as_text() {
        assert_eq!(
            ALL.map(|d| d.as_text("x")),
            ["x::text", "CAST(x AS CHAR CHARACTER SET utf8mb4)", "CAST(x AS TEXT)"]
        );
        assert_eq!(ALL.map(|d| d.text_prefix("t", 9)), ["left(t, 9)", "LEFT(t, 9)", "substr(t, 1, 9)"]);
        assert_eq!(ALL.map(|d| d.text_length("t")), ["char_length(t)::int8", "CHAR_LENGTH(t)", "length(t)"]);
    }

    #[test]
    fn statements_start_as_each_database_has_them() {
        assert_eq!(
            ALL.map(|d| d.offset_without_limit(40)),
            ["OFFSET 40", "LIMIT 18446744073709551615 OFFSET 40", "LIMIT -1 OFFSET 40"]
        );
        assert_eq!(
            ALL.map(Dialect::begin_read_only),
            ["BEGIN READ ONLY", "START TRANSACTION READ ONLY", "BEGIN"]
        );
        assert_eq!(
            ALL.map(|d| d.explain("SELECT 1")),
            ["EXPLAIN (FORMAT TEXT) SELECT 1", "EXPLAIN SELECT 1", "EXPLAIN QUERY PLAN SELECT 1"]
        );
        assert_eq!(ALL.map(Dialect::like_any_case), ["ILIKE", "LIKE", "LIKE"]);
        assert_eq!(
            ALL.map(|d| d.identity_column("id")),
            [
                "\"id\" bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY",
                "`id` BIGINT AUTO_INCREMENT PRIMARY KEY",
                "\"id\" INTEGER PRIMARY KEY"
            ]
        );
    }

    #[test]
    fn a_new_table_s_types_and_index_methods_are_each_database_s_own() {
        let decimal = Holds::Decimal { precision: 4, scale: 2 };
        assert_eq!(ALL.map(|d| d.type_for(decimal)), ["numeric", "DECIMAL(4,2)", "NUMERIC"]);
        assert_eq!(ALL.map(|d| d.type_for(Holds::Uuid)), ["uuid", "CHAR(36)", "TEXT"]);
        assert_eq!(ALL.map(|d| d.type_for(Holds::ZonedTimestamp)), ["timestamptz", "DATETIME", "DATETIME"]);
        assert_eq!(ALL.map(|d| d.column_types()[0]), ["text", "varchar(255)", "TEXT"]);
        assert_eq!(ALL.map(|d| d.index_methods().len()), [5, 2, 0]);
        assert_eq!(ALL.map(Dialect::usual_index_method), ["btree", "BTREE", "btree"]);
        assert_eq!(Dialect::Postgres.type_label("timestamp(3) with time zone[]"), "timestamptz(3)[]");
        assert_eq!(Dialect::Mysql.type_label("varchar(255)"), "varchar(255)");
    }

    #[test]
    fn each_database_s_sql_is_read_by_its_own_rules() {
        let rules = |d: Dialect| {
            [
                d.hash_comments(),
                d.dash_comment_needs_space(),
                d.nested_comments(),
                d.backslash_escapes(),
                d.double_quoted_strings(),
                d.bracketed_names(),
                d.escape_strings(),
                d.dollar_quotes(),
                d.folds_bare_names(),
            ]
        };
        assert_eq!(rules(Dialect::Postgres), [false, false, true, false, false, false, true, true, true]);
        assert_eq!(rules(Dialect::Mysql), [true, true, false, true, true, false, false, false, false]);
        assert_eq!(rules(Dialect::Sqlite), [false, false, false, false, false, true, false, false, false]);
    }
}
