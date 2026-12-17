//! Reading a CSV or TSV file to import (proposal 22, WS-13), and what can be
//! told about its values before anything is written: whether each fits a
//! column's type, and what type a new table's column should have. It knows
//! nothing of databases beyond type names.
//!
//! Files are UTF-8. Excel writes plain CSV as Windows-1252, so a file that
//! isn't UTF-8 can be read that way when asked; UTF-16 can't be read at all.

use crate::db::browse::{self, Dialect};
use crate::db::can::Can;
use crate::db::dialect::Holds;
use crate::export::Separator;

/// How the file's bytes are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoding {
    Utf8,
    Windows1252,
}

/// What reads as NULL in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NullIs {
    /// A field with nothing in it; `""` is empty text, as export writes it.
    Empty,
    /// The word NULL, unquoted.
    Word,
    /// `\N`, as PostgreSQL's COPY and MySQL's dumps write it.
    BackslashN,
    /// Nothing: an empty field is empty text.
    Nothing,
}

impl NullIs {
    pub const ALL: [NullIs; 4] = [NullIs::Empty, NullIs::Word, NullIs::BackslashN, NullIs::Nothing];

    pub fn name(self) -> &'static str {
        match self {
            NullIs::Empty => "An empty field",
            NullIs::Word => "The word NULL",
            NullIs::BackslashN => "\\N",
            NullIs::Nothing => "Nothing",
        }
    }

    fn is_null(self, field: &str, quoted: bool) -> bool {
        !quoted
            && match self {
                NullIs::Empty => field.is_empty(),
                NullIs::Word => field == "NULL",
                NullIs::BackslashN => field == "\\N",
                NullIs::Nothing => false,
            }
    }
}

/// Whether the bytes start as UTF-16 does, which can't be read here.
pub fn is_utf16(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF])
}

pub fn is_utf8(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok()
}

/// The file as text, without a byte-order mark.
pub fn decode(bytes: &[u8], encoding: Encoding) -> String {
    match encoding {
        Encoding::Utf8 => {
            let text = String::from_utf8_lossy(bytes);
            text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned()
        }
        Encoding::Windows1252 => bytes.iter().map(|b| windows_1252(*b)).collect(),
    }
}

/// A Windows-1252 byte as a character: Latin-1, but for 0x80–0x9F.
fn windows_1252(b: u8) -> char {
    const HIGH: [u16; 32] = [
        0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
        0x0152, 0x008D, 0x017D, 0x008F, 0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
        0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
    ];
    match b {
        0x80..=0x9F => char::from_u32(u32::from(HIGH[usize::from(b - 0x80)])).unwrap_or('\u{fffd}'),
        _ => char::from(b),
    }
}

/// The separator the first lines use most steadily: the one every line has
/// the same number of, most of. Tabs win a tie, then commas.
pub fn sniff(text: &str) -> Separator {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).take(10).collect();
    let mut best = (Separator::Comma, 0usize);
    for separator in [Separator::Tab, Separator::Comma, Separator::Semicolon] {
        let c = separator_char(separator);
        let counts: Vec<usize> = lines.iter().map(|l| outside_quotes(l, c)).collect();
        let Some(&first) = counts.first() else { continue };
        let steady = counts.iter().all(|n| *n == first);
        let score = if steady { first } else { counts.iter().copied().min().unwrap_or(0) };
        if score > best.1 {
            best = (separator, score);
        }
    }
    best.0
}

fn separator_char(s: Separator) -> char {
    match s {
        Separator::Comma => ',',
        Separator::Tab => '\t',
        Separator::Semicolon => ';',
    }
}

/// How many times `c` comes outside double quotes in a line.
fn outside_quotes(line: &str, c: char) -> usize {
    let mut quoted = false;
    line.chars()
        .filter(|ch| {
            if *ch == '"' {
                quoted = !quoted;
            }
            !quoted && *ch == c
        })
        .count()
}

/// The file's records, each a list of fields (RFC 4180: fields in double
/// quotes may hold the separator, line breaks and doubled quotes), after
/// skipping `skip` lines at the top. `None` is a field that reads as NULL.
pub fn records(text: &str, separator: Separator, null: NullIs, skip: usize) -> Vec<Vec<Option<String>>> {
    let c = separator_char(separator);
    let mut rest = text;
    for _ in 0..skip {
        match rest.find('\n') {
            Some(at) => rest = &rest[at + 1..],
            None => rest = "",
        }
    }
    let mut out = Vec::new();
    let mut record: Vec<Option<String>> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut in_quotes = false;
    let mut chars = rest.chars().peekable();
    let finish = |field: &mut String, quoted: &mut bool, record: &mut Vec<Option<String>>| {
        let value = std::mem::take(field);
        record.push(if null.is_null(&value, *quoted) { None } else { Some(value) });
        *quoted = false;
    };
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() && !quoted => {
                in_quotes = true;
                quoted = true;
            }
            _ if ch == c => finish(&mut field, &mut quoted, &mut record),
            '\r' | '\n' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                finish(&mut field, &mut quoted, &mut record);
                // A blank line is no record.
                if !(record.len() == 1 && record[0].as_deref().is_none_or(str::is_empty)) {
                    out.push(std::mem::take(&mut record));
                }
                record.clear();
            }
            _ => field.push(ch),
        }
    }
    if !field.is_empty() || quoted || !record.is_empty() {
        finish(&mut field, &mut quoted, &mut record);
        out.push(record);
    }
    out
}

/// Whether a first record looks like the columns' names: every field filled,
/// none of them a number, none twice.
pub fn looks_like_names(first: &[Option<String>]) -> bool {
    let names: Vec<&str> = first.iter().filter_map(|v| v.as_deref()).map(str::trim).collect();
    names.len() == first.len()
        && names.iter().all(|n| !n.is_empty() && n.parse::<f64>().is_err())
        && names.iter().enumerate().all(|(i, n)| !names[..i].iter().any(|m| m.eq_ignore_ascii_case(n)))
}

/// Whether a file's column goes by a table's column's name: the same but for
/// case, spaces and dashes.
pub fn same_name(file: &str, column: &str) -> bool {
    let plain = |s: &str| s.trim().to_lowercase().replace([' ', '-'], "_");
    plain(file) == plain(column)
}

/// What a column takes, as far as its values can be checked here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    Integer,
    Decimal,
    Bool,
    Date,
    Time,
    Timestamp,
    Json,
    Uuid,
    /// Text, up to so many characters.
    Text(Option<usize>),
    /// One of these words (MySQL's ENUM).
    OneOf(Vec<String>),
    /// Anything: the database decides.
    Other,
}

/// What a column's type takes, from its name as the database gives it.
/// Where types aren't enforced (SQLite), text of any length, whatever its
/// type says.
pub fn class(can: Can, type_name: &str) -> Class {
    match class_of(type_name) {
        Class::Text(Some(_)) if !can.typed_columns => Class::Text(None),
        class => class,
    }
}

fn class_of(type_name: &str) -> Class {
    let t = type_name.trim().to_ascii_lowercase();
    if t.ends_with("[]") || t.contains("range") {
        return Class::Other;
    }
    let after = |prefix: &str| t.strip_prefix(prefix).filter(|r| r.is_empty() || r.starts_with(['(', ' ']));
    let length = |rest: &str| rest.trim().strip_prefix('(')?.split(')').next()?.trim().parse::<usize>().ok();
    if let Some(list) = after("enum") {
        let inner = list.trim().trim_start_matches('(').trim_end_matches(')');
        return Class::OneOf(
            inner.split(',').map(|w| w.trim().trim_matches('\'').replace("''", "'")).collect(),
        );
    }
    const INTEGERS: [&str; 15] = [
        "int",
        "integer",
        "int2",
        "int4",
        "int8",
        "smallint",
        "bigint",
        "tinyint",
        "mediumint",
        "serial",
        "bigserial",
        "smallserial",
        "serial4",
        "serial8",
        "serial2",
    ];
    if INTEGERS.iter().any(|p| after(p).is_some()) {
        return Class::Integer;
    }
    if browse::is_numeric(&t) {
        return Class::Decimal;
    }
    if t == "bool" || t == "boolean" {
        return Class::Bool;
    }
    if t == "json" || t == "jsonb" {
        return Class::Json;
    }
    if t == "uuid" {
        return Class::Uuid;
    }
    if after("date").is_some() {
        return Class::Date;
    }
    if after("datetime").is_some() || after("timestamp").is_some() || t == "timestamptz" {
        return Class::Timestamp;
    }
    if after("time").is_some() || t == "timetz" {
        return Class::Time;
    }
    for prefix in ["character varying", "varchar", "nvarchar", "character", "char", "nchar"] {
        if let Some(rest) = after(prefix) {
            return Class::Text(length(rest));
        }
    }
    if browse::is_textual(&t) { Class::Text(None) } else { Class::Other }
}

/// Why a value doesn't fit a column.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Misfit {
    NotNumber,
    NotWhole,
    NotBool,
    NotDate,
    NotTime,
    NotTimestamp,
    NotJson,
    NotUuid,
    TooLong(usize),
    NotListed,
}

impl Misfit {
    /// What the rows are, after "3 rows ".
    pub fn phrase(&self, rows: usize) -> String {
        let (are, is) = if rows == 1 { ("isn't", "is") } else { ("aren't", "are") };
        match self {
            Misfit::NotNumber => format!("{are} numbers"),
            Misfit::NotWhole => format!("{are} whole numbers"),
            Misfit::NotBool => format!("{are} true or false"),
            Misfit::NotDate => format!("{are} dates as YYYY-MM-DD"),
            Misfit::NotTime => format!("{are} times as HH:MM:SS"),
            Misfit::NotTimestamp => format!("{are} dates and times as YYYY-MM-DD HH:MM:SS"),
            Misfit::NotJson => format!("{are} JSON"),
            Misfit::NotUuid => format!("{are} UUIDs"),
            Misfit::TooLong(n) => format!("{is} longer than {n} characters"),
            Misfit::NotListed => format!("{are} among its values"),
        }
    }
}

/// Why `value` won't go into a column of this class, if it won't.
pub fn misfit(class: &Class, value: &str) -> Option<Misfit> {
    let v = value.trim();
    let fits = match class {
        Class::Integer => whole(v),
        Class::Decimal => number(v),
        Class::Bool => boolean(v).is_some(),
        Class::Date => date(v),
        Class::Time => time(v),
        Class::Timestamp => timestamp(v),
        Class::Json => serde_json::from_str::<serde::de::IgnoredAny>(value).is_ok(),
        Class::Uuid => uuid(v),
        Class::Text(Some(n)) => value.chars().count() <= *n,
        Class::OneOf(words) => words.iter().any(|w| w.eq_ignore_ascii_case(v)),
        Class::Text(None) | Class::Other => true,
    };
    if fits {
        return None;
    }
    Some(match class {
        Class::Integer if number(v) => Misfit::NotWhole,
        Class::Integer | Class::Decimal => Misfit::NotNumber,
        Class::Bool => Misfit::NotBool,
        Class::Date => Misfit::NotDate,
        Class::Time => Misfit::NotTime,
        Class::Timestamp => Misfit::NotTimestamp,
        Class::Json => Misfit::NotJson,
        Class::Uuid => Misfit::NotUuid,
        Class::Text(n) => Misfit::TooLong(n.unwrap_or(0)),
        Class::OneOf(_) | Class::Other => Misfit::NotListed,
    })
}

/// A value as a database prints it, for finding it there: whole numbers
/// without signs or leading zeros, UUIDs in lowercase.
pub fn canonical(class: &Class, value: &str) -> String {
    match class {
        Class::Integer => value.trim().parse::<i128>().map_or_else(|_| value.to_owned(), |n| n.to_string()),
        Class::Uuid => value.trim().to_ascii_lowercase(),
        _ => value.to_owned(),
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn whole(v: &str) -> bool {
    digits(v.strip_prefix(['-', '+']).unwrap_or(v))
}

/// Digits with a point and an exponent, as every database reads a number: no
/// thousands commas, currency or words.
fn number(v: &str) -> bool {
    let v = v.strip_prefix(['-', '+']).unwrap_or(v);
    let (mantissa, exponent) = match v.find(['e', 'E']) {
        Some(at) => (&v[..at], Some(&v[at + 1..])),
        None => (v, None),
    };
    let (int, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let ok_part = |s: &str| s.is_empty() || digits(s);
    (!int.is_empty() || !fraction.is_empty())
        && ok_part(int)
        && ok_part(fraction)
        && exponent.is_none_or(whole)
}

/// What a word means as a boolean, as PostgreSQL reads one.
fn boolean(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "t" | "yes" | "y" | "on" | "1" => Some(true),
        "false" | "f" | "no" | "n" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn date(v: &str) -> bool {
    let parts: Vec<&str> = v.split('-').collect();
    let [y, m, d] = parts.as_slice() else { return false };
    let n = |s: &str, len: usize| (s.len() == len && digits(s)).then(|| s.parse::<u32>().ok()).flatten();
    match (n(y, 4), n(m, 2), n(d, 2)) {
        (Some(_), Some(m), Some(d)) => (1..=12).contains(&m) && (1..=31).contains(&d),
        _ => false,
    }
}

fn time(v: &str) -> bool {
    let v = v.split(['+', 'Z']).next().unwrap_or(v);
    let (clock, fraction) = v.split_once('.').unwrap_or((v, "0"));
    let parts: Vec<&str> = clock.split(':').collect();
    let n = |s: &str, max: u32| s.len() == 2 && digits(s) && s.parse::<u32>().is_ok_and(|n| n <= max);
    digits(fraction)
        && match parts.as_slice() {
            [h, m] => n(h, 24) && n(m, 59),
            [h, m, s] => n(h, 24) && n(m, 59) && n(s, 60),
            _ => false,
        }
}

fn timestamp(v: &str) -> bool {
    match v.split_once([' ', 'T']) {
        Some((day, clock)) => {
            // An offset after the time: +02, +02:00, -0530, Z.
            let clock = clock.trim();
            let clock = match clock.rfind(['+', '-']) {
                Some(at) if at > 0 => &clock[..at],
                _ => clock.trim_end_matches('Z'),
            };
            date(day) && time(clock.trim())
        }
        None => date(v),
    }
}

fn uuid(v: &str) -> bool {
    let groups: Vec<&str> = v.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, len)| g.len() == len && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A new table's column, as worked out from what's in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inferred {
    pub type_name: String,
    pub nullable: bool,
}

/// The type every value fits, narrowest first; text when nothing narrower does.
pub fn infer<'a>(d: Dialect, values: impl Iterator<Item = Option<&'a str>>) -> Inferred {
    let mut nullable = false;
    let (mut ints, mut big, mut numbers, mut bools, mut dates, mut stamps, mut zoned, mut json, mut uuids) =
        (true, false, true, true, true, true, false, true, true);
    let (mut scale, mut int_digits, mut longest, mut any) = (0usize, 0usize, 0usize, false);
    for value in values {
        let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) else {
            nullable = true;
            continue;
        };
        any = true;
        longest = longest.max(v.chars().count());
        let int = whole(v);
        ints &= int;
        big |= int && v.parse::<i32>().is_err();
        numbers &= number(v);
        if number(v) && !v.contains(['e', 'E']) {
            let plain = v.trim_start_matches(['-', '+']);
            let (i, f) = plain.split_once('.').unwrap_or((plain, ""));
            int_digits = int_digits.max(i.trim_start_matches('0').len().max(1));
            scale = scale.max(f.len());
        }
        bools &= !int && boolean(v).is_some();
        dates &= date(v);
        stamps &= timestamp(v);
        if timestamp(v) {
            // ASCII, as a timestamp is: after the date, an offset.
            let after = v.get(11..).unwrap_or("");
            zoned |= after.ends_with('Z') || after.contains(['+', '-']);
        }
        json &= (v.starts_with('{') || v.starts_with('['))
            && serde_json::from_str::<serde::de::IgnoredAny>(v).is_ok();
        uuids &= uuid(v);
    }
    let holds = if !any {
        Holds::Text
    } else if ints {
        if big { Holds::BigInteger } else { Holds::Integer }
    } else if numbers {
        Holds::Decimal { precision: (int_digits + scale).clamp(1, 65), scale: scale.min(30) }
    } else if bools {
        Holds::Boolean
    } else if dates {
        Holds::Date
    } else if stamps {
        if zoned { Holds::ZonedTimestamp } else { Holds::Timestamp }
    } else if json {
        Holds::Json
    } else if uuids {
        Holds::Uuid
    } else if longest <= 255 {
        Holds::ShortText
    } else {
        Holds::Text
    };
    Inferred { type_name: d.type_for(holds), nullable }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The type each database is given for each kind of value a column holds.
    #[test]
    fn each_database_names_each_kind_of_column() {
        let long = "x".repeat(300);
        let kinds: [(&[&str], [&str; 3]); 12] = [
            (&[], ["text", "TEXT", "TEXT"]),
            (&["1", "22"], ["integer", "INT", "INTEGER"]),
            (&["3000000000"], ["bigint", "BIGINT", "INTEGER"]),
            (&["1.25", "10.5"], ["numeric", "DECIMAL(4,2)", "NUMERIC"]),
            (&["true", "false"], ["boolean", "BOOLEAN", "BOOLEAN"]),
            (&["2026-11-05"], ["date", "DATE", "DATE"]),
            (&["2026-11-05 10:00:00"], ["timestamp", "DATETIME", "DATETIME"]),
            (&["2026-11-05T10:00:00Z"], ["timestamptz", "DATETIME", "DATETIME"]),
            (&["{\"a\": 1}"], ["jsonb", "JSON", "JSON"]),
            (&["a1b2c3d4-0000-1111-2222-333344445555"], ["uuid", "CHAR(36)", "TEXT"]),
            (&["hello"], ["text", "VARCHAR(255)", "TEXT"]),
            (&[long.as_str()], ["text", "TEXT", "TEXT"]),
        ];
        for (values, names) in kinds {
            for (d, name) in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite].into_iter().zip(names) {
                assert_eq!(infer(d, values.iter().map(|v| Some(*v))).type_name, name, "{values:?} on {d:?}");
            }
        }
        assert_eq!(
            Dialect::Postgres.import_types().join(" "),
            "text integer bigint numeric boolean date timestamp timestamptz jsonb uuid"
        );
        assert_eq!(
            Dialect::Mysql.import_types().join(" "),
            "VARCHAR(255) TEXT INT BIGINT DECIMAL(12,2) BOOLEAN DATE DATETIME JSON"
        );
        assert_eq!(
            Dialect::Sqlite.import_types().join(" "),
            "TEXT INTEGER REAL NUMERIC BOOLEAN DATE DATETIME JSON"
        );
    }

    fn read(text: &str) -> Vec<Vec<Option<String>>> {
        records(text, sniff(text), NullIs::Empty, 0)
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_owned())
    }

    #[test]
    fn csv_is_read_as_rfc_4180_has_it() {
        let text = "id,name,note\r\n1,\"Lovelace, Ada\",\"say \"\"hi\"\"\nthere\"\r\n2,,\"\"\n\n3,x,y";
        assert_eq!(
            read(text),
            [
                vec![s("id"), s("name"), s("note")],
                vec![s("1"), s("Lovelace, Ada"), s("say \"hi\"\nthere")],
                vec![s("2"), None, s("")],
                vec![s("3"), s("x"), s("y")],
            ]
        );
        assert_eq!(records("a\nb\n", Separator::Comma, NullIs::Empty, 1), [vec![s("b")]], "a line skipped");
    }

    #[test]
    fn what_reads_as_null_is_chosen() {
        let line = "NULL,\\N,,\"NULL\"\n";
        let as_read = |null| records(line, Separator::Comma, null, 0).remove(0);
        assert_eq!(as_read(NullIs::Empty), [s("NULL"), s("\\N"), None, s("NULL")]);
        assert_eq!(as_read(NullIs::Word), [None, s("\\N"), s(""), s("NULL")], "quoted, it's the word");
        assert_eq!(as_read(NullIs::BackslashN), [s("NULL"), None, s(""), s("NULL")]);
        assert_eq!(as_read(NullIs::Nothing), [s("NULL"), s("\\N"), s(""), s("NULL")]);
    }

    #[test]
    fn the_separator_is_the_one_every_line_has() {
        assert_eq!(sniff("a,b,c\n1,2,3\n"), Separator::Comma);
        assert_eq!(sniff("a\tb\tc\n1\t2,5\t3\n"), Separator::Tab);
        assert_eq!(sniff("name;price\n\"x, y\";2,50\nz;3,10\n"), Separator::Semicolon);
        assert_eq!(sniff(""), Separator::Comma);
    }

    #[test]
    fn excel_s_plain_csv_reads_as_windows_1252() {
        let bytes = b"In\xeas \x80 \x93quoted\x94";
        assert!(!is_utf8(bytes));
        assert_eq!(decode(bytes, Encoding::Windows1252), "Inês € “quoted”");
        assert_eq!(decode("\u{feff}a,b".as_bytes(), Encoding::Utf8), "a,b", "no byte-order mark");
        assert!(is_utf16(&[0xFF, 0xFE, b'a', 0]));
    }

    #[test]
    fn a_first_row_of_names_is_told_from_data() {
        assert!(looks_like_names(&[s("email"), s("full name"), s("mrr")]));
        assert!(!looks_like_names(&[s("1"), s("grace@mail.dev")]));
        assert!(!looks_like_names(&[s("a"), None]));
        assert!(!looks_like_names(&[s("a"), s("A")]));
        assert!(same_name("Signed Up", "signed_up") && same_name("full-name", "FULL_NAME"));
        assert!(!same_name("signup", "signed_up"));
    }

    #[test]
    fn values_are_checked_against_each_type() {
        type Case<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, Misfit)]);
        let cases: &[Case] = &[
            ("integer", &["1", "-42", "+7", "007"], &[("1.5", Misfit::NotWhole), ("n/a", Misfit::NotNumber)]),
            (
                "numeric(10,2)",
                &["499.00", "-1", ".5", "1e3"],
                &[("1,200", Misfit::NotNumber), ("—", Misfit::NotNumber)],
            ),
            ("boolean", &["true", "f", "Yes", "0"], &[("maybe", Misfit::NotBool)]),
            ("date", &["2026-10-01"], &[("01/10/2026", Misfit::NotDate), ("2026-13-01", Misfit::NotDate)]),
            (
                "timestamp with time zone",
                &["2026-10-01 10:00:00+00", "2026-10-01T10:00:00.123Z", "2026-10-01", "2026-10-01 10:00"],
                &[("yesterday", Misfit::NotTimestamp)],
            ),
            ("datetime(3)", &["2026-11-03 10:00:00.123"], &[]),
            ("time", &["10:00", "23:59:59.5"], &[("25:00", Misfit::NotTime)]),
            ("jsonb", &["{\"a\": 1}", "[1, 2]", "3"], &[("{a: 1}", Misfit::NotJson)]),
            ("uuid", &["7F9C24E8-3B12-4FEF-91E0-3A6C8D2A1B5C"], &[("7f9c24e8", Misfit::NotUuid)]),
            ("character varying(5)", &["abcde", "ééééé"], &[("abcdef", Misfit::TooLong(5))]),
            ("enum('starter','growth')", &["growth", "Starter"], &[("premium", Misfit::NotListed)]),
            ("text", &["anything", ""], &[]),
            ("int4range", &["[1,2)"], &[]),
            ("integer[]", &["{1,2}"], &[]),
        ];
        for (type_name, good, bad) in cases {
            let class = class(Can::of(Dialect::Postgres), type_name);
            for v in *good {
                assert_eq!(misfit(&class, v), None, "{type_name}: {v}");
            }
            for (v, why) in *bad {
                assert_eq!(misfit(&class, v).as_ref(), Some(why), "{type_name}: {v}");
            }
        }
        assert_eq!(Misfit::NotNumber.phrase(3), "aren't numbers");
        assert_eq!(Misfit::TooLong(40).phrase(1), "is longer than 40 characters");
        assert_eq!(canonical(&Class::Integer, "+007"), "7");
        assert_eq!(
            class(Can::of(Dialect::Sqlite), "VARCHAR(5)"),
            Class::Text(None),
            "SQLite keeps any length"
        );
    }

    #[test]
    fn a_new_table_s_types_come_from_what_s_in_it() {
        let infer_pg = |values: &[Option<&str>]| infer(Dialect::Postgres, values.iter().copied());
        let t = |values: &[Option<&str>]| infer_pg(values).type_name;
        assert_eq!(t(&[Some("1"), Some("2")]), "integer");
        assert_eq!(t(&[Some("1"), Some("3000000000")]), "bigint");
        assert_eq!(t(&[Some("149"), Some("49.5")]), "numeric");
        assert_eq!(t(&[Some("true"), Some("f")]), "boolean");
        assert_eq!(t(&[Some("1"), Some("0")]), "integer", "0 and 1 are numbers first");
        assert_eq!(t(&[Some("2026-10-01")]), "date");
        assert_eq!(t(&[Some("2026-10-01 10:00:00")]), "timestamp");
        assert_eq!(t(&[Some("2026-10-01T10:00:00Z")]), "timestamptz");
        assert_eq!(t(&[Some("{\"a\": 1}")]), "jsonb");
        assert_eq!(t(&[Some("149"), Some("n/a")]), "text");
        assert!(infer_pg(&[Some("x"), None]).nullable);
        assert!(!infer_pg(&[Some("x")]).nullable);
        let my = |values: &[Option<&str>]| infer(Dialect::Mysql, values.iter().copied()).type_name;
        assert_eq!(my(&[Some("499.00"), Some("12.5")]), "DECIMAL(5,2)");
        assert_eq!(my(&[Some("x")]), "VARCHAR(255)");
        let long = "x".repeat(300);
        assert_eq!(my(&[Some(long.as_str())]), "TEXT");
    }
}
