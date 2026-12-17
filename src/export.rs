//! Rows as text to save or copy (proposal 22, design/import-export-screen.html):
//! CSV as spreadsheets read it, JSON, SQL INSERTs and Markdown. It knows nothing
//! of where the rows come from: they arrive one at a time, so a table of any size
//! is written as it's read.
//!
//! NULL is kept apart from empty text in every format: CSV writes empty text as
//! `""` when NULL is written as nothing.

use std::io::{self, Write};

use crate::db::browse::{self, Dialect};

/// INSERTs hold up to this many rows each.
pub const ROWS_PER_INSERT: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
    Sql,
    Markdown,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Csv, Format::Json, Format::Sql, Format::Markdown];

    pub fn name(self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Json => "JSON",
            Format::Sql => "SQL",
            Format::Markdown => "Markdown",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Json => "json",
            Format::Sql => "sql",
            Format::Markdown => "md",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Separator {
    Comma,
    Tab,
    Semicolon,
}

impl Separator {
    pub const ALL: [Separator; 3] = [Separator::Comma, Separator::Tab, Separator::Semicolon];

    pub fn name(self) -> &'static str {
        match self {
            Separator::Comma => "Comma",
            Separator::Tab => "Tab",
            Separator::Semicolon => "Semicolon",
        }
    }

    fn char(self) -> char {
        match self {
            Separator::Comma => ',',
            Separator::Tab => '\t',
            Separator::Semicolon => ';',
        }
    }
}

/// How CSV writes NULL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NullAs {
    Nothing,
    Null,
    /// `\N`, as PostgreSQL's COPY and MySQL's LOAD DATA read it.
    BackslashN,
}

impl NullAs {
    pub const ALL: [NullAs; 3] = [NullAs::Nothing, NullAs::Null, NullAs::BackslashN];

    pub fn name(self) -> &'static str {
        match self {
            NullAs::Nothing => "Nothing",
            NullAs::Null => "NULL",
            NullAs::BackslashN => "\\N",
        }
    }

    fn text(self) -> &'static str {
        match self {
            NullAs::Nothing => "",
            NullAs::Null => "NULL",
            NullAs::BackslashN => "\\N",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonShape {
    /// One array of objects.
    Array,
    /// One object per line (JSON Lines).
    Lines,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub format: Format,
    pub separator: Separator,
    pub null_as: NullAs,
    /// CSV: a first row of the columns' names.
    pub header: bool,
    /// CSV: a byte-order mark and CRLF line ends, which Excel needs to read UTF-8.
    pub excel: bool,
    pub json: JsonShape,
    /// SQL: the table the INSERTs name, as it's to be written in them.
    pub into: String,
    /// SQL: what goes before the INSERTs, such as the table's CREATE TABLE.
    pub create: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            format: Format::Csv,
            separator: Separator::Comma,
            null_as: NullAs::Nothing,
            header: true,
            excel: false,
            json: JsonShape::Array,
            into: String::new(),
            create: None,
        }
    }
}

/// What a column holds, for how its values are written: unquoted in JSON and
/// SQL when they're numbers, booleans or JSON, and binary as SQL can read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Number,
    Bool,
    Json,
    /// Read as hex: `0x…` (MySQL, SQLite) or `\x…` (PostgreSQL).
    Binary,
}

impl Kind {
    /// From the column's type as the database names it; `binary` when it's
    /// known to be read as hex.
    pub fn of(type_name: &str, binary: bool) -> Kind {
        let t = type_name.trim().to_ascii_lowercase();
        if binary || t.contains("blob") || t.contains("binary") || t == "bytea" {
            Kind::Binary
        } else if t == "bool" || t == "boolean" {
            Kind::Bool
        } else if t == "json" || t == "jsonb" {
            Kind::Json
        } else if browse::is_numeric(&t) {
            Kind::Number
        } else {
            Kind::Text
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub kind: Kind,
}

/// Writes rows in a format as they come. [`finish`](Self::finish) writes the end.
pub struct Writer<W: Write> {
    out: W,
    options: Options,
    dialect: Dialect,
    columns: Vec<Column>,
    rows: u64,
    /// SQL: the rows in the INSERT being written.
    in_insert: usize,
}

impl<W: Write> Writer<W> {
    /// Starts the text: the header row, the array's bracket, the CREATE TABLE.
    pub fn new(mut out: W, options: Options, dialect: Dialect, columns: Vec<Column>) -> io::Result<Self> {
        match options.format {
            Format::Csv => {
                if options.excel {
                    out.write_all("\u{feff}".as_bytes())?;
                }
                if options.header {
                    let names: Vec<String> = columns.iter().map(|c| csv_field(&c.name, &options)).collect();
                    out.write_all(names.join(&options.separator.char().to_string()).as_bytes())?;
                    out.write_all(line_end(&options).as_bytes())?;
                }
            }
            Format::Json => {}
            Format::Sql => {
                if let Some(create) = &options.create {
                    out.write_all(create.trim_end().as_bytes())?;
                    out.write_all(b"\n\n")?;
                }
            }
            Format::Markdown => {
                let names: Vec<String> = columns.iter().map(|c| markdown_cell(&c.name)).collect();
                writeln!(out, "| {} |", names.join(" | "))?;
                let rules: Vec<&str> =
                    columns.iter().map(|c| if c.kind == Kind::Number { "---:" } else { "---" }).collect();
                writeln!(out, "|{}|", rules.join("|"))?;
            }
        }
        Ok(Self { out, options, dialect, columns, rows: 0, in_insert: 0 })
    }

    pub fn row<S: AsRef<str>>(&mut self, values: &[Option<S>]) -> io::Result<()> {
        let value = |i: usize| values.get(i).and_then(|v| v.as_ref()).map(AsRef::as_ref);
        let o = &self.options;
        match o.format {
            Format::Csv => {
                let fields: Vec<String> = (0..self.columns.len())
                    .map(|i| match value(i) {
                        None => o.null_as.text().to_owned(),
                        Some(v) => csv_field(v, o),
                    })
                    .collect();
                self.out.write_all(fields.join(&o.separator.char().to_string()).as_bytes())?;
                self.out.write_all(line_end(o).as_bytes())?;
            }
            Format::Json => {
                let fields: Vec<String> = self
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(i, c)| format!("{}: {}", json_string(&c.name), json_value(value(i), c.kind)))
                    .collect();
                let object = format!("{{{}}}", fields.join(", "));
                match o.json {
                    JsonShape::Array => {
                        let before = if self.rows == 0 { "[\n  " } else { ",\n  " };
                        write!(self.out, "{before}{object}")?;
                    }
                    JsonShape::Lines => writeln!(self.out, "{object}")?,
                }
            }
            Format::Sql => {
                if self.in_insert == ROWS_PER_INSERT {
                    self.out.write_all(b";\n")?;
                    self.in_insert = 0;
                }
                if self.in_insert == 0 {
                    let names: Vec<String> =
                        self.columns.iter().map(|c| self.dialect.quote(&c.name)).collect();
                    writeln!(self.out, "INSERT INTO {} ({}) VALUES", o.into, names.join(", "))?;
                } else {
                    self.out.write_all(b",\n")?;
                }
                let literals: Vec<String> = self
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(i, c)| sql_literal(self.dialect, value(i), c.kind))
                    .collect();
                write!(self.out, "  ({})", literals.join(", "))?;
                self.in_insert += 1;
            }
            Format::Markdown => {
                let cells: Vec<String> = (0..self.columns.len())
                    .map(|i| value(i).map(markdown_cell).unwrap_or_default())
                    .collect();
                writeln!(self.out, "| {} |", cells.join(" | "))?;
            }
        }
        self.rows += 1;
        Ok(())
    }

    /// Ends the text, and hands back what it was written to.
    pub fn finish(mut self) -> io::Result<W> {
        match self.options.format {
            Format::Json if self.options.json == JsonShape::Array => {
                self.out.write_all(if self.rows == 0 { b"[]\n" } else { b"\n]\n" })?;
            }
            Format::Sql if self.in_insert > 0 => self.out.write_all(b";\n")?,
            _ => {}
        }
        self.out.flush()?;
        Ok(self.out)
    }
}

/// Some rows, whole, as text: what Copy as puts on the clipboard.
pub fn to_text<S: AsRef<str>>(
    options: &Options,
    dialect: Dialect,
    columns: &[Column],
    rows: &[Vec<Option<S>>],
) -> String {
    let written = Writer::new(Vec::new(), options.clone(), dialect, columns.to_vec()).and_then(|mut w| {
        for row in rows {
            w.row(row)?;
        }
        w.finish()
    });
    // Writing to memory can't fail.
    String::from_utf8(written.unwrap_or_default()).unwrap_or_default()
}

fn line_end(o: &Options) -> &'static str {
    if o.excel { "\r\n" } else { "\n" }
}

/// A value as a CSV field (RFC 4180): quoted when it holds the separator, a
/// quote or a line break, or would read as NULL.
fn csv_field(value: &str, o: &Options) -> String {
    let needs =
        value.contains(o.separator.char()) || value.contains(['"', '\n', '\r']) || value == o.null_as.text();
    if needs { format!("\"{}\"", value.replace('"', "\"\"")) } else { value.to_owned() }
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

fn json_value(value: Option<&str>, kind: Kind) -> String {
    let Some(v) = value else { return "null".to_owned() };
    match kind {
        Kind::Number if json_number(v) => v.to_owned(),
        Kind::Bool => match v {
            "true" | "t" | "1" => "true".to_owned(),
            "false" | "f" | "0" => "false".to_owned(),
            _ => json_string(v),
        },
        // JSON text, kept as it is but on one line. A line break in JSON can only
        // be space between its parts: in a string it would have to be escaped.
        Kind::Json if serde_json::from_str::<serde::de::IgnoredAny>(v).is_ok() => {
            v.replace(['\n', '\r'], " ")
        }
        _ => json_string(v),
    }
}

/// Whether text is a number as JSON writes one: no `+`, no leading zeros, no NaN.
fn json_number(text: &str) -> bool {
    let rest = text.strip_prefix('-').unwrap_or(text);
    let (int, rest) = rest.split_at(rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len()));
    if int.is_empty() || (int.len() > 1 && int.starts_with('0')) {
        return false;
    }
    let rest = match rest.strip_prefix('.') {
        Some(fraction) => {
            let digits = fraction.find(|c: char| !c.is_ascii_digit()).unwrap_or(fraction.len());
            if digits == 0 {
                return false;
            }
            &fraction[digits..]
        }
        None => rest,
    };
    match rest.strip_prefix(['e', 'E']) {
        Some(exponent) => {
            let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
        }
        None => rest.is_empty(),
    }
}

/// Whether text can go into SQL unquoted as a number: digits, a point, an exponent.
fn sql_number(text: &str) -> bool {
    let rest = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mantissa, exponent) = match rest.find(['e', 'E']) {
        Some(at) => (&rest[..at], Some(&rest[at + 1..])),
        None => (rest, None),
    };
    let mut parts = mantissa.splitn(2, '.');
    let whole = parts.next().unwrap_or_default();
    let fraction = parts.next().unwrap_or_default();
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    let exponent_ok = exponent.is_none_or(|e| {
        let e = e.strip_prefix(['-', '+']).unwrap_or(e);
        !e.is_empty() && digits(e)
    });
    !(whole.is_empty() && fraction.is_empty()) && digits(whole) && digits(fraction) && exponent_ok
}

fn sql_literal(d: Dialect, value: Option<&str>, kind: Kind) -> String {
    let Some(v) = value else { return "NULL".to_owned() };
    let hex =
        |h: &str| !h.is_empty() && h.len().is_multiple_of(2) && h.chars().all(|c| c.is_ascii_hexdigit());
    match kind {
        Kind::Number if sql_number(v) => v.to_owned(),
        Kind::Bool => match v {
            "true" | "t" => "TRUE".to_owned(),
            "false" | "f" => "FALSE".to_owned(),
            _ if sql_number(v) => v.to_owned(),
            _ => crate::db::write::literal(d, Some(v), false),
        },
        // As bytes where the database has a literal for them; PostgreSQL's \x… goes in as text.
        Kind::Binary => match v.strip_prefix("0x").filter(|h| hex(h)).and_then(|h| d.bytes_literal(h)) {
            Some(bytes) => bytes,
            None => crate::db::write::literal(d, Some(v), false),
        },
        _ => crate::db::write::literal(d, Some(v), false),
    }
}

/// A value in a Markdown table cell: a pipe escaped, a line break as `<br>`.
fn markdown_cell(value: &str) -> String {
    value.replace('|', "\\|").replace("\r\n", "<br>").replace(['\n', '\r'], "<br>")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<Column> {
        vec![
            Column { name: "id".into(), kind: Kind::Number },
            Column { name: "name".into(), kind: Kind::Text },
            Column { name: "country".into(), kind: Kind::Text },
        ]
    }

    fn rows() -> Vec<Vec<Option<&'static str>>> {
        vec![
            vec![Some("1"), Some("Grace Hopper"), Some("US")],
            vec![Some("3"), Some("Lovelace, Ada"), None],
            vec![Some("4"), Some("Say \"hi\"\nthere"), Some("")],
        ]
    }

    fn text(options: Options) -> String {
        to_text(&options, Dialect::Postgres, &columns(), &rows())
    }

    #[test]
    fn csv_quotes_what_it_must_and_keeps_null_apart_from_empty() {
        assert_eq!(
            text(Options::default()),
            "id,name,country\n1,Grace Hopper,US\n3,\"Lovelace, Ada\",\n4,\"Say \"\"hi\"\"\nthere\",\"\"\n"
        );
        let tabs =
            Options { separator: Separator::Tab, null_as: NullAs::Null, header: false, ..Default::default() };
        assert_eq!(
            text(tabs),
            "1\tGrace Hopper\tUS\n3\tLovelace, Ada\tNULL\n4\t\"Say \"\"hi\"\"\nthere\"\t\n"
        );
        // A value that reads as the NULL marker is quoted, so it doesn't.
        let marked = Options { null_as: NullAs::BackslashN, header: false, ..Default::default() };
        let out = to_text(&marked, Dialect::Postgres, &columns()[..1], &[vec![Some("\\N")], vec![None]]);
        assert_eq!(out, "\"\\N\"\n\\N\n");
    }

    #[test]
    fn csv_for_excel_has_a_byte_order_mark_and_crlf() {
        let out = text(Options { excel: true, ..Default::default() });
        assert!(out.starts_with("\u{feff}id,name,country\r\n1,Grace Hopper,US\r\n"), "{out:?}");
    }

    #[test]
    fn json_writes_numbers_booleans_and_json_as_themselves() {
        let columns = vec![
            Column { name: "id".into(), kind: Kind::Number },
            Column { name: "paid".into(), kind: Kind::Bool },
            Column { name: "tags".into(), kind: Kind::Json },
            Column { name: "price".into(), kind: Kind::Number },
            Column { name: "note".into(), kind: Kind::Text },
        ];
        let rows = vec![
            vec![Some("1"), Some("true"), Some("{\"b\": 1,\n \"a\": [2]}"), Some("499.00"), Some("ok")],
            vec![Some("2"), Some("f"), Some("not json"), Some("NaN"), None],
        ];
        let array = to_text(
            &Options { format: Format::Json, ..Default::default() },
            Dialect::Postgres,
            &columns,
            &rows,
        );
        assert_eq!(
            array,
            "[\n  {\"id\": 1, \"paid\": true, \"tags\": {\"b\": 1,  \"a\": [2]}, \"price\": 499.00, \"note\": \"ok\"},\n  \
             {\"id\": 2, \"paid\": false, \"tags\": \"not json\", \"price\": \"NaN\", \"note\": null}\n]\n"
        );
        let lines = Options { format: Format::Json, json: JsonShape::Lines, ..Default::default() };
        let out = to_text(&lines, Dialect::Postgres, &columns, &rows);
        assert_eq!(out.lines().count(), 2, "{out}");
        for line in out.lines() {
            serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
        let none: Vec<Vec<Option<&str>>> = Vec::new();
        assert_eq!(
            to_text(
                &Options { format: Format::Json, ..Default::default() },
                Dialect::Postgres,
                &columns,
                &none
            ),
            "[]\n"
        );
    }

    #[test]
    fn json_numbers_are_only_what_json_allows() {
        for good in ["0", "-1", "499.00", "1e5", "2.5E-3"] {
            assert!(json_number(good), "{good}");
        }
        for bad in ["", "+1", "007", "1.", ".5", "NaN", "Infinity", "1e", "0x1F", "1,200"] {
            assert!(!json_number(bad), "{bad}");
        }
    }

    #[test]
    fn sql_writes_inserts_of_up_to_500_rows() {
        let options =
            Options { format: Format::Sql, into: "\"public\".\"customers\"".into(), ..Default::default() };
        assert_eq!(
            text(options.clone()),
            "INSERT INTO \"public\".\"customers\" (\"id\", \"name\", \"country\") VALUES\n  \
             (1, 'Grace Hopper', 'US'),\n  (3, 'Lovelace, Ada', NULL),\n  (4, 'Say \"hi\"\nthere', '');\n"
        );
        let many: Vec<Vec<Option<String>>> =
            (0..1001).map(|i| vec![Some(i.to_string()), Some("x".into()), None]).collect();
        let out = to_text(&options, Dialect::Postgres, &columns(), &many);
        assert_eq!(out.matches("INSERT INTO").count(), 3);
        assert_eq!(out.matches(";\n").count(), 3);
        let create = Options { create: Some("CREATE TABLE customers (id int);".into()), ..options };
        assert!(text(create).starts_with("CREATE TABLE customers (id int);\n\nINSERT INTO"));
    }

    #[test]
    fn sql_literals_follow_each_database() {
        assert_eq!(sql_literal(Dialect::Mysql, Some("it's a \\ path"), Kind::Text), "'it''s a \\\\ path'");
        assert_eq!(sql_literal(Dialect::Postgres, Some("it's a \\ path"), Kind::Text), "'it''s a \\ path'");
        assert_eq!(sql_literal(Dialect::Mysql, Some("0x00FF"), Kind::Binary), "0x00FF");
        assert_eq!(sql_literal(Dialect::Sqlite, Some("0x00FF"), Kind::Binary), "X'00FF'");
        assert_eq!(sql_literal(Dialect::Postgres, Some("\\x00ff"), Kind::Binary), "'\\x00ff'");
        assert_eq!(sql_literal(Dialect::Postgres, Some("NaN"), Kind::Number), "'NaN'");
        assert_eq!(sql_literal(Dialect::Postgres, Some("-1.5e3"), Kind::Number), "-1.5e3");
        assert_eq!(sql_literal(Dialect::Postgres, Some("t"), Kind::Bool), "TRUE");
        assert_eq!(sql_literal(Dialect::Sqlite, Some("1"), Kind::Bool), "1");
        assert_eq!(sql_literal(Dialect::Postgres, Some("1"), Kind::Text), "'1'");
    }

    #[test]
    fn markdown_aligns_numbers_and_escapes_pipes_and_breaks() {
        assert_eq!(
            text(Options { format: Format::Markdown, ..Default::default() }),
            "| id | name | country |\n|---:|---|---|\n| 1 | Grace Hopper | US |\n| 3 | Lovelace, Ada |  |\n\
             | 4 | Say \"hi\"<br>there |  |\n"
        );
        assert_eq!(markdown_cell("a|b\r\nc"), "a\\|b<br>c");
    }

    #[test]
    fn kinds_come_from_type_names() {
        for (t, kind) in [
            ("integer", Kind::Number),
            ("INT4", Kind::Number),
            ("numeric(12,2)", Kind::Number),
            ("bool", Kind::Bool),
            ("jsonb", Kind::Json),
            ("JSON", Kind::Json),
            ("bytea", Kind::Binary),
            ("VARBINARY", Kind::Binary),
            ("BLOB", Kind::Binary),
            ("text", Kind::Text),
            ("timestamptz", Kind::Text),
            ("", Kind::Text),
        ] {
            assert_eq!(Kind::of(t, false), kind, "{t}");
        }
        assert_eq!(Kind::of("bit(1)", true), Kind::Binary);
    }
}
