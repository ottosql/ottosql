//! A small SQL lexer. It's not a parser: it splits text into tokens good
//! enough to colour, to find the statement under the cursor, to know what
//! autocomplete should offer, and to tell whether a statement writes.
//!
//! It follows each database's own rules where they differ, since getting a
//! string's end wrong means running the wrong text:
//!
//! |                       | PostgreSQL          | MySQL                   | SQLite              |
//! |-----------------------|---------------------|-------------------------|---------------------|
//! | `"x"`                 | a quoted name       | a string (default mode) | a quoted name       |
//! | backslash in `'...'`  | only in `E'...'`    | escapes the next char   | literal             |
//! | comments              | `--`, nested `/* */`| `-- `, `#`, `/* */`     | `--`, `/* */`       |
//! | other quoting         | `$$...$$` bodies    | `` `x` ``               | `[x]`, `` `x` ``    |

use std::ops::Range;

pub use crate::db::dialect::Dialect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    /// An unquoted name: a table, column, alias or function.
    Word,
    /// A quoted name: "name", `name` or [name].
    Quoted,
    /// A string literal: 'text', or a PostgreSQL $$body$$.
    Str,
    Number,
    Comment,
    Space,
    Punct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    /// Byte range in the text.
    pub range: Range<usize>,
}

const KEYWORDS: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "ANALYZE",
    "AND",
    "AS",
    "ASC",
    "BEGIN",
    "BETWEEN",
    "BY",
    "CASCADE",
    "CASE",
    "CAST",
    "CHECK",
    "COLUMN",
    "COMMIT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "DATABASE",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DESCRIBE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "EXCEPT",
    "EXISTS",
    "EXPLAIN",
    "FALSE",
    "FETCH",
    "FIRST",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GRANT",
    "GROUP",
    "HAVING",
    "IF",
    "ILIKE",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "LATERAL",
    "LEFT",
    "LIKE",
    "LIMIT",
    "MERGE",
    "NATURAL",
    "NEXT",
    "NOT",
    "NULL",
    "NULLS",
    "OFFSET",
    "ON",
    "ONLY",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARTITION",
    "PRIMARY",
    "RECURSIVE",
    "REFERENCES",
    "RENAME",
    "REPLACE",
    "RETURNING",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROWS",
    "SCHEMA",
    "SELECT",
    "SET",
    "SHOW",
    "TABLE",
    "THEN",
    "TO",
    "TRANSACTION",
    "TRUE",
    "TRUNCATE",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USE",
    "USING",
    "VALUES",
    "VIEW",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

/// Statements that change data or schema, by their first keyword.
const WRITES: &[&str] = &[
    "ALTER", "CALL", "CLUSTER", "COMMENT", "COPY", "CREATE", "DELETE", "DO", "DROP", "GRANT", "INSERT",
    "LOCK", "MERGE", "REINDEX", "RENAME", "REPLACE", "REVOKE", "TRUNCATE", "UPDATE", "UPSERT", "VACUUM",
];

pub fn is_keyword(word: &str) -> bool {
    KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word))
}

pub fn keywords() -> &'static [&'static str] {
    KEYWORDS
}

pub fn tokens(sql: &str, dialect: Dialect) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let at = |i: usize| bytes.get(i).copied();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let c = bytes[i];
        let kind = match c {
            b' ' | b'\t' | b'\n' | b'\r' => {
                while matches!(at(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                    i += 1;
                }
                Kind::Space
            }
            b'-' if at(i + 1) == Some(b'-')
                && (!dialect.dash_comment_needs_space()
                    || at(i + 2).is_none_or(|c| c.is_ascii_whitespace())) =>
            {
                i = line_end(bytes, i);
                Kind::Comment
            }
            b'#' if dialect.hash_comments() => {
                i = line_end(bytes, i);
                Kind::Comment
            }
            b'/' if at(i + 1) == Some(b'*') => {
                i = block_comment_end(bytes, i, dialect.nested_comments());
                Kind::Comment
            }
            b'\'' => {
                i = string_end(bytes, i, b'\'', dialect.backslash_escapes());
                Kind::Str
            }
            b'"' if dialect.double_quoted_strings() => {
                i = string_end(bytes, i, b'"', true);
                Kind::Str
            }
            b'"' | b'`' => {
                i = string_end(bytes, i, c, false);
                Kind::Quoted
            }
            b'[' if dialect.bracketed_names() => {
                i += 1;
                while at(i).is_some_and(|c| c != b']') {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
                Kind::Quoted
            }
            b'E' | b'e' if dialect.escape_strings() && at(i + 1) == Some(b'\'') => {
                i = string_end(bytes, i + 1, b'\'', true);
                Kind::Str
            }
            b'$' if dialect.dollar_quotes()
                && let Some(tag) = dollar_tag(&sql[i..]) =>
            {
                // A dollar-quoted body: $$...$$ or $tag$...$tag$.
                i += tag.len();
                i = sql[i..].find(tag).map_or(bytes.len(), |end| i + end + tag.len());
                Kind::Str
            }
            b'$' | b'?' | b':' if at(i + 1).is_some_and(|c| c.is_ascii_digit()) => {
                // A placeholder: $1, ?1, :1.
                i += 1;
                while at(i).is_some_and(|c| c.is_ascii_digit()) {
                    i += 1;
                }
                Kind::Word
            }
            b'0'..=b'9' => {
                while at(i).is_some_and(|c| c.is_ascii_digit() || c == b'.') {
                    i += 1;
                }
                if matches!(at(i), Some(b'e' | b'E')) {
                    i += 1;
                    if matches!(at(i), Some(b'+' | b'-')) {
                        i += 1;
                    }
                    while at(i).is_some_and(|c| c.is_ascii_digit()) {
                        i += 1;
                    }
                }
                Kind::Number
            }
            _ if is_word_start(sql, i) => {
                i = word_end(sql, i);
                if is_keyword(&sql[start..i]) { Kind::Keyword } else { Kind::Word }
            }
            _ => {
                i += sql[i..].chars().next().map_or(1, char::len_utf8);
                Kind::Punct
            }
        };
        out.push(Token { kind, range: start..i });
    }
    out
}

fn line_end(bytes: &[u8], from: usize) -> usize {
    bytes[from..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |n| from + n)
}

/// The end of a /* */ comment; PostgreSQL lets them nest.
fn block_comment_end(bytes: &[u8], from: usize, nests: bool) -> usize {
    let mut depth = 0;
    let mut i = from;
    while i + 1 < bytes.len() {
        if bytes[i] == b'/' && bytes[i + 1] == b'*' && (depth == 0 || nests) {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// The end of a quoted run starting at `from`: a doubled quote stays inside,
/// and so, where `backslash` is set, does any character after a backslash.
fn string_end(bytes: &[u8], from: usize, quote: u8, backslash: bool) -> usize {
    let mut i = from + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if backslash => i += 2,
            b if b == quote && bytes.get(i + 1) == Some(&quote) => i += 2,
            b if b == quote => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn is_word_start(sql: &str, i: usize) -> bool {
    sql[i..].chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
}

fn word_end(sql: &str, from: usize) -> usize {
    sql[from..]
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
        .map_or(sql.len(), |(n, _)| from + n)
}

/// `$$` or `$tag$` at the start of `rest`.
fn dollar_tag(rest: &str) -> Option<&str> {
    let body = &rest[1..];
    let len = body.find('$')?;
    let tag = &body[..len];
    let valid = tag.is_empty()
        || (tag.chars().all(|c| c.is_alphanumeric() || c == '_')
            && !tag.starts_with(|c: char| c.is_ascii_digit()));
    valid.then(|| &rest[..len + 2])
}

/// The statement around a byte offset: the text between the semicolons on
/// either side, trimmed, without its semicolon. In empty space after a
/// statement, that statement is the one.
pub fn statement_at(sql: &str, cursor: usize, dialect: Dialect) -> Range<usize> {
    Outline::new(sql, dialect).statement_at(cursor)
}

/// A script's statements, found once, to look up as the cursor moves.
pub struct Outline {
    /// Each piece between semicolons, trimmed, with its `;`; and its code,
    /// from its first token to its last, without comments around it.
    pieces: Vec<(Range<usize>, Option<Range<usize>>)>,
    /// Whether each piece ends with a `;`.
    ends_with_semicolon: Vec<bool>,
}

/// Which `;` ends a statement. Inside the `BEGIN … END` body of a CREATE (a
/// MySQL routine, a MySQL or SQLite trigger, PostgreSQL's `BEGIN ATOMIC`), a
/// `;` ends one of the body's own statements, not the CREATE, so the body
/// stays whole, as a PostgreSQL `$$` body does. BEGIN and CASE open a block
/// and END closes one; END IF, END LOOP, END REPEAT and END WHILE close blocks
/// that weren't counted, so they leave it as it was.
#[derive(Default)]
struct Ends {
    /// Whether the statement under way is a CREATE; `None` before its first word.
    create: Option<bool>,
    depth: u32,
    /// The last word was an END that closed a block.
    after_end: bool,
}

impl Ends {
    /// Takes in a token of code, and says whether it's a `;` that ends the statement.
    fn ends(&mut self, sql: &str, t: &Token) -> bool {
        let text = &sql[t.range.clone()];
        let after_end = std::mem::take(&mut self.after_end);
        match t.kind {
            Kind::Punct if text == ";" => {
                if self.depth > 0 {
                    return false;
                }
                self.create = None;
                true
            }
            Kind::Keyword | Kind::Word => {
                let create = *self.create.get_or_insert_with(|| text.eq_ignore_ascii_case("CREATE"));
                let is = |w: &str| text.eq_ignore_ascii_case(w);
                // END IF and the like close nothing that was counted: the END is taken back.
                let closes_uncounted = after_end && (is("IF") || is("LOOP") || is("REPEAT") || is("WHILE"));
                let opens = is("BEGIN") || (is("CASE") && !after_end);
                if create && (closes_uncounted || opens) {
                    self.depth += 1;
                } else if create && is("END") && self.depth > 0 {
                    self.depth -= 1;
                    self.after_end = true;
                }
                false
            }
            _ => false,
        }
    }
}

impl Outline {
    pub fn new(sql: &str, dialect: Dialect) -> Self {
        let mut bounds = vec![0];
        let mut codes: Vec<Option<Range<usize>>> = vec![None];
        let mut ends = Ends::default();
        for t in tokens(sql, dialect) {
            match t.kind {
                Kind::Space | Kind::Comment => {}
                _ if ends.ends(sql, &t) => {
                    bounds.push(t.range.end);
                    codes.push(None);
                }
                _ => {
                    let code = codes.last_mut().expect("a piece is open");
                    code.get_or_insert(t.range.clone()).end = t.range.end;
                }
            }
        }
        bounds.push(sql.len());
        let pieces: Vec<(Range<usize>, Option<Range<usize>>)> =
            bounds.windows(2).map(|w| trim(sql, w[0]..w[1])).zip(codes).collect();
        let ends_with_semicolon = pieces.iter().map(|(r, _)| sql[r.clone()].ends_with(';')).collect();
        Self { pieces, ends_with_semicolon }
    }

    /// The index of the piece the cursor is in: the one it's inside or just
    /// after (a cursor right after `;` belongs to that statement), or, on
    /// the empty space after the last statement, the last one before it.
    fn index_at(&self, cursor: usize) -> usize {
        let pieces = &self.pieces;
        let here = pieces.iter().position(|(r, _)| cursor <= r.end.max(r.start)).unwrap_or(pieces.len() - 1);
        let mut index = here;
        while index > 0 && pieces[index].0.is_empty() {
            index -= 1;
        }
        if pieces[index].0.is_empty() { here } else { index }
    }

    /// The statement under the cursor, without its `;`.
    pub fn statement_at(&self, cursor: usize) -> Range<usize> {
        let index = self.index_at(cursor);
        let range = self.pieces[index].0.clone();
        let end = if self.ends_with_semicolon[index] { range.end - 1 } else { range.end };
        range.start..end
    }

    /// The code of the statement under the cursor: what Run current runs.
    pub fn code_at(&self, cursor: usize) -> Option<Range<usize>> {
        self.pieces[self.index_at(cursor)].1.clone()
    }
}

fn trim(sql: &str, range: Range<usize>) -> Range<usize> {
    let text = &sql[range.clone()];
    let start = range.start + (text.len() - text.trim_start().len());
    let end = range.end - (text.len() - text.trim_end().len());
    start..end.max(start)
}

/// Whether running this statement would change data or schema.
pub fn is_write(statement: &str, dialect: Dialect) -> bool {
    let tokens = tokens(statement, dialect);
    let mut words = tokens.iter().filter(|t| matches!(t.kind, Kind::Keyword | Kind::Word));
    let Some(first) = words.next() else { return false };
    let first = &statement[first.range.clone()];
    if WRITES.iter().any(|w| w.eq_ignore_ascii_case(first)) {
        return true;
    }
    // WITH ... DELETE / UPDATE / INSERT
    first.eq_ignore_ascii_case("WITH")
        && words.any(|t| {
            ["DELETE", "UPDATE", "INSERT", "MERGE"]
                .iter()
                .any(|w| w.eq_ignore_ascii_case(&statement[t.range.clone()]))
        })
}

/// 1-based line and column of a byte offset, counting columns in characters.
pub fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, column)
}

/// Every statement in `sql`, in order: each from its first token of code to
/// its last, so comments before it and the `;` after it are left out.
/// Pieces with no code (`;;`, a comment on its own) are skipped.
pub fn statements(sql: &str, dialect: Dialect) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut current: Option<Range<usize>> = None;
    let mut ends = Ends::default();
    for t in tokens(sql, dialect) {
        match t.kind {
            Kind::Space | Kind::Comment => {}
            _ if ends.ends(sql, &t) => found.extend(current.take()),
            _ => current.get_or_insert(t.range.clone()).end = t.range.end,
        }
    }
    found.extend(current);
    found
}

/// What a row limit does to a statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Limited {
    /// A query without a limit of its own: here it is with `LIMIT n` added.
    Added(String),
    /// The query limits itself (LIMIT or FETCH), so it runs as written.
    Own,
    /// Not a query a LIMIT can be added to: a write, SHOW, EXPLAIN, a SELECT
    /// that locks rows or selects INTO something.
    No,
}

/// Adds `LIMIT n` to a SELECT (or WITH ... SELECT) that has no LIMIT or
/// FETCH of its own at the top level. The LIMIT goes on a line of its own,
/// so a trailing `--` comment can't swallow it.
pub fn limit(statement: &str, n: usize, dialect: Dialect) -> Limited {
    if is_write(statement, dialect) {
        return Limited::No;
    }
    let mut depth = 0;
    let mut first = None;
    for t in tokens(statement, dialect) {
        let text = &statement[t.range.clone()];
        match t.kind {
            Kind::Punct if text == "(" => depth += 1,
            Kind::Punct if text == ")" => depth -= 1,
            Kind::Keyword | Kind::Word => {
                let word = text.to_ascii_uppercase();
                let top = depth == 0;
                if first.is_none() {
                    first = Some(word.clone());
                }
                if top && (word == "LIMIT" || word == "FETCH") {
                    return Limited::Own;
                }
                // A LIMIT can't simply follow these (MySQL wants it before them).
                if top && ["FOR", "INTO", "LOCK"].contains(&word.as_str()) {
                    return Limited::No;
                }
            }
            _ => {}
        }
    }
    match first.as_deref() {
        Some("SELECT" | "WITH") => Limited::Added(format!("{statement}\nLIMIT {n}")),
        _ => Limited::No,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(sql: &str, dialect: Dialect) -> Vec<(Kind, &str)> {
        tokens(sql, dialect)
            .into_iter()
            .filter(|t| t.kind != Kind::Space)
            .map(|t| (t.kind, &sql[t.range]))
            .collect()
    }

    #[test]
    fn tokens_cover_strings_comments_and_quotes() {
        assert_eq!(
            kinds("select 'it''s' as \"Name\", 3.5e2 -- trailing\nfrom t /* block */;", Dialect::Postgres),
            [
                (Kind::Keyword, "select"),
                (Kind::Str, "'it''s'"),
                (Kind::Keyword, "as"),
                (Kind::Quoted, "\"Name\""),
                (Kind::Punct, ","),
                (Kind::Number, "3.5e2"),
                (Kind::Comment, "-- trailing"),
                (Kind::Keyword, "from"),
                (Kind::Word, "t"),
                (Kind::Comment, "/* block */"),
                (Kind::Punct, ";"),
            ]
        );
    }

    fn texts(sql: &str, dialect: Dialect) -> Vec<&str> {
        statements(sql, dialect).into_iter().map(|r| &sql[r]).collect()
    }

    #[test]
    fn a_begin_end_body_stays_one_statement() {
        // A MySQL function, with a CASE expression ending in a bare END inside it.
        let mysql = "DROP FUNCTION IF EXISTS f;\nCREATE FUNCTION f(a INT) RETURNS INT\nBEGIN\n  \
                     DECLARE b INT;\n  SET b = CASE a WHEN 1 THEN 10 ELSE 0 END;\n  RETURN b;\nEND;\nSELECT f(1);";
        let found = texts(mysql, Dialect::Mysql);
        assert_eq!(found.len(), 3, "{found:#?}");
        assert!(found[1].starts_with("CREATE FUNCTION") && found[1].ends_with("END"), "{}", found[1]);
        // END IF, END LOOP and labels close nothing that was counted.
        let procedure = "CREATE PROCEDURE p()\nBEGIN\n  IF 1 THEN SELECT 1; END IF;\n  l: LOOP LEAVE l; END LOOP l;\n  \
                         CASE WHEN 1 THEN SELECT 2; END CASE;\nEND;\nSELECT 3";
        assert_eq!(texts(procedure, Dialect::Mysql).len(), 2);
        // SQLite's triggers and PostgreSQL's BEGIN ATOMIC bodies too.
        let trigger =
            "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE a SET n = 1; DELETE FROM b; END; SELECT 1";
        assert_eq!(
            texts(trigger, Dialect::Sqlite),
            ["CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE a SET n = 1; DELETE FROM b; END", "SELECT 1"]
        );
        let atomic =
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; SELECT 2; END; SELECT f()";
        assert_eq!(texts(atomic, Dialect::Postgres).len(), 2);
        // A transaction's BEGIN isn't a body: its statements stay apart.
        assert_eq!(texts("BEGIN; UPDATE t SET a = 1; COMMIT;", Dialect::Mysql).len(), 3);
        // The statement under the cursor is the whole CREATE, from inside its body.
        let inside = mysql.find("RETURN b").unwrap();
        let at = statement_at(mysql, inside, Dialect::Mysql);
        assert!(mysql[at].starts_with("CREATE FUNCTION"));
    }

    #[test]
    fn postgres_escape_strings_dollar_bodies_and_nested_comments() {
        assert_eq!(
            kinds("select E'a\\'b', $1, $fn$ body; 'x' $fn$ /* a /* b */ c */", Dialect::Postgres),
            [
                (Kind::Keyword, "select"),
                (Kind::Str, "E'a\\'b'"),
                (Kind::Punct, ","),
                (Kind::Word, "$1"),
                (Kind::Punct, ","),
                (Kind::Str, "$fn$ body; 'x' $fn$"),
                (Kind::Comment, "/* a /* b */ c */"),
            ]
        );
        // Outside E'...', a backslash is just a character.
        assert_eq!(
            kinds(r"select 'C:\'", Dialect::Postgres),
            [(Kind::Keyword, "select"), (Kind::Str, r"'C:\'")]
        );
    }

    #[test]
    fn mysql_backslashes_double_quoted_strings_and_hash_comments() {
        assert_eq!(
            kinds("select 'it\\'s', \"text\", `col` # note\n--not a comment", Dialect::Mysql),
            [
                (Kind::Keyword, "select"),
                (Kind::Str, "'it\\'s'"),
                (Kind::Punct, ","),
                (Kind::Str, "\"text\""),
                (Kind::Punct, ","),
                (Kind::Quoted, "`col`"),
                (Kind::Comment, "# note"),
                (Kind::Punct, "-"),
                (Kind::Punct, "-"),
                (Kind::Keyword, "not"),
                (Kind::Word, "a"),
                (Kind::Word, "comment"),
            ]
        );
    }

    #[test]
    fn sqlite_brackets_quote_names() {
        assert_eq!(
            kinds("select [my col] from t", Dialect::Sqlite),
            [
                (Kind::Keyword, "select"),
                (Kind::Quoted, "[my col]"),
                (Kind::Keyword, "from"),
                (Kind::Word, "t")
            ]
        );
    }

    #[test]
    fn unterminated_input_runs_to_the_end_without_panicking() {
        for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            assert_eq!(kinds("select 'oops", dialect).last(), Some(&(Kind::Str, "'oops")));
            assert_eq!(kinds("x /* open", dialect).last(), Some(&(Kind::Comment, "/* open")));
            assert_eq!(
                kinds("ß é ünïcode", dialect),
                [(Kind::Word, "ß"), (Kind::Word, "é"), (Kind::Word, "ünïcode")]
            );
        }
    }

    #[test]
    fn the_statement_under_the_cursor_ignores_semicolons_in_strings() {
        let sql = "select 1;\n\nselect ';' as semi;\nselect 3";
        let at = |cursor| &sql[statement_at(sql, cursor, Dialect::Postgres)];
        assert_eq!(at(3), "select 1");
        assert_eq!(at(9), "select 1"); // just after the first semicolon
        assert_eq!(at(14), "select ';' as semi");
        assert_eq!(at(sql.len()), "select 3");
    }

    #[test]
    fn a_mysql_escaped_quote_doesnt_split_the_statement() {
        let sql = "select 'it\\';s'; select 2";
        assert_eq!(&sql[statement_at(sql, 3, Dialect::Mysql)], "select 'it\\';s'");
        // Read as PostgreSQL, the same text splits differently.
        assert_eq!(&sql[statement_at(sql, 3, Dialect::Postgres)], "select 'it\\'");
    }

    #[test]
    fn writes_are_recognised() {
        let d = Dialect::Postgres;
        assert!(is_write("UPDATE t SET a = 1", d));
        assert!(is_write("  -- note\n delete from t", d));
        assert!(is_write("with gone as (delete from t returning *) select * from gone", d));
        assert!(!is_write("select * from t", d));
        assert!(!is_write("with x as (select 1) select * from x", d));
        assert!(!is_write("-- update nothing\nselect 1", d));
        assert!(!is_write("# update nothing\nselect 1", Dialect::Mysql));
    }

    #[test]
    fn names_are_quoted_only_when_needed() {
        assert_eq!(Dialect::Postgres.identifier("orders"), "orders");
        assert_eq!(Dialect::Postgres.identifier("Orders"), "\"Orders\"");
        assert_eq!(Dialect::Mysql.identifier("Orders"), "Orders");
        assert_eq!(Dialect::Mysql.identifier("order"), "`order`");
        assert_eq!(Dialect::Sqlite.identifier("my col"), "\"my col\"");
    }

    #[test]
    fn line_and_column_count_characters() {
        assert_eq!(line_col("select\n  ünï x", 12), (2, 5));
    }

    #[test]
    fn a_script_splits_into_statements_without_comments_or_empties() {
        let sql = "-- check\nselect 1;\n\n;; -- nothing\nupdate t set a = ';' -- why\n;\nselect 2";
        let found: Vec<&str> = statements(sql, Dialect::Postgres).into_iter().map(|r| &sql[r]).collect();
        assert_eq!(found, ["select 1", "update t set a = ';'", "select 2"]);
    }

    #[test]
    fn a_limit_is_added_to_queries_without_one() {
        let pg = Dialect::Postgres;
        assert_eq!(limit("select * from t", 100, pg), Limited::Added("select * from t\nLIMIT 100".into()));
        // On its own line, past a trailing comment.
        assert_eq!(limit("select 1 -- one", 5, pg), Limited::Added("select 1 -- one\nLIMIT 5".into()));
        // A limit inside a subquery or CTE doesn't limit the outer query.
        assert!(matches!(limit("select * from (select 1 limit 1) x", 5, pg), Limited::Added(_)));
        assert!(matches!(limit("with a as (select 1 limit 1) select * from a", 5, pg), Limited::Added(_)));
        assert!(matches!(limit("select 1 union select 2", 5, pg), Limited::Added(_)));
    }

    #[test]
    fn queries_with_their_own_limit_run_as_written() {
        assert_eq!(limit("select * from t limit 10", 100, Dialect::Postgres), Limited::Own);
        assert_eq!(limit("select * from t LIMIT 5, 10", 100, Dialect::Mysql), Limited::Own);
        assert_eq!(limit("select * from t fetch first 3 rows only", 100, Dialect::Postgres), Limited::Own);
    }

    #[test]
    fn other_statements_get_no_limit() {
        let pg = Dialect::Postgres;
        for sql in [
            "update t set a = 1",
            "delete from t",
            "with gone as (delete from t returning *) select * from gone",
            "select * from t for update",
            "select * into copy from t",
            "select * from t lock in share mode",
            "show tables",
            "explain select 1",
            "values (1), (2)",
        ] {
            assert_eq!(limit(sql, 100, pg), Limited::No, "{sql}");
        }
    }
}
