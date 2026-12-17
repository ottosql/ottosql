//! The WHERE and ORDER BY a person can read and edit on a table tab (WS-4):
//! checking that what's typed is one clause, and reading it back.
//!
//! The text goes to the server as written, and the server's the judge of what
//! it means. All that's checked here is what would change the shape of the
//! query around it: a second statement, or a comment hiding the LIMIT.

use crate::editor::sql::{self, Dialect};

/// What a table tab's rows are narrowed to and put in order by, as SQL.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowsView {
    pub filter: String,
    pub order: String,
}

impl RowsView {
    /// Nothing written by anyone: the rows are read by SQL built here alone.
    pub fn is_plain(&self) -> bool {
        self.filter.is_empty() && self.order.is_empty()
    }
}

/// Why this text can't go in a clause, when it can't.
pub fn problem(text: &str) -> Option<&'static str> {
    let mut depth = 0i32;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' | '`' => {
                if !chars.any(|d| d == c) {
                    return Some(match c {
                        '\'' => "A quoted value isn't closed.",
                        _ => "A quoted name isn't closed.",
                    });
                }
            }
            ';' => return Some("This holds one condition or sort, so it can't contain \";\"."),
            '-' if chars.peek() == Some(&'-') => return Some("This can't contain a comment."),
            '#' => return Some("This can't contain a comment."),
            '/' if chars.peek() == Some(&'*') => return Some("This can't contain a comment."),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Some("There's a \")\" without a \"(\".");
                }
            }
            _ => {}
        }
    }
    (depth > 0).then_some("There's a \"(\" without a \")\".")
}

/// A piece of a clause.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Token {
    Word(String),
    /// A name in quotes.
    Name(String),
    Number(String),
    Text(String),
    Symbol(&'static str),
}

/// Splits a simple clause into its pieces; `None` for anything else, such as
/// brackets or arithmetic.
pub(crate) fn tokens(text: &str, d: Dialect) -> Option<Vec<Token>> {
    const SYMBOLS: [&str; 8] = ["<>", "!=", ">=", "<=", "=", ">", "<", ","];
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some(c) = rest.chars().next() {
        if c == '\'' {
            let (value, after) = quoted_text(rest, d)?;
            out.push(Token::Text(value));
            rest = after;
        } else if c == '"' || c == '`' {
            let after = &rest[1..];
            let end = after.find(c)?;
            out.push(Token::Name(after[..end].to_owned()));
            rest = &after[end + 1..];
        } else if c.is_ascii_digit() || (c == '-' && rest[1..].starts_with(|n: char| n.is_ascii_digit())) {
            let len =
                rest[1..].find(|n: char| !n.is_ascii_digit() && n != '.').map_or(rest.len(), |at| at + 1);
            out.push(Token::Number(rest[..len].to_owned()));
            rest = &rest[len..];
        } else if c.is_alphabetic() || c == '_' {
            let len =
                rest.find(|n: char| !(n.is_alphanumeric() || n == '_' || n == '$')).unwrap_or(rest.len());
            out.push(Token::Word(rest[..len].to_owned()));
            rest = &rest[len..];
        } else {
            let symbol = SYMBOLS.iter().find(|s| rest.starts_with(**s))?;
            out.push(Token::Symbol(symbol));
            rest = &rest[symbol.len()..];
        }
        rest = rest.trim_start();
    }
    Some(out)
}

/// The value of the quoted text `rest` starts with, and what's after it.
pub(crate) fn quoted_text(rest: &str, d: Dialect) -> Option<(String, &str)> {
    let quote = rest.chars().next()?;
    let mut value = String::new();
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && d.backslash_escapes() {
            value.push(chars.next()?.1);
        } else if c == quote {
            if chars.peek().is_some_and(|(_, next)| *next == quote) {
                chars.next();
                value.push(quote);
            } else {
                return Some((value, &rest[at + 1..]));
            }
        } else {
            value.push(c);
        }
    }
    None
}

/// Each term of an ORDER BY: its column and whether it's descending, or `None`
/// where it's something else, such as an expression.
pub fn order_terms(order: &str, d: Dialect) -> Vec<Option<(String, bool)>> {
    split_at_commas(order).iter().map(|term| order_term(term, d)).collect()
}

fn order_term(term: &str, d: Dialect) -> Option<(String, bool)> {
    let tokens = tokens(term, d)?;
    let mut tokens = tokens.iter();
    let name = match tokens.next()? {
        Token::Word(word) if !word.eq_ignore_ascii_case("NULLS") => word.clone(),
        Token::Name(name) => name.clone(),
        _ => return None,
    };
    let words: Vec<String> = tokens
        .map(|t| match t {
            Token::Word(word) => Some(word.to_ascii_uppercase()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (descending, nulls) = match words.as_slice() {
        ["ASC", nulls @ ..] => (false, nulls),
        ["DESC", nulls @ ..] => (true, nulls),
        nulls => (false, nulls),
    };
    matches!(nulls, [] | ["NULLS", "FIRST"] | ["NULLS", "LAST"]).then_some((name, descending))
}

/// The terms between its top-level commas.
fn split_at_commas(text: &str) -> Vec<&str> {
    let (mut depth, mut quote, mut start) = (0, None, 0);
    let mut terms = Vec::new();
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"' | '`') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                terms.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    terms.push(&text[start..]);
    terms.into_iter().map(str::trim).filter(|term| !term.is_empty()).collect()
}

/// A column's name as written in a clause: bare where it can be, to read well.
pub fn name(d: Dialect, column: &str) -> String {
    let mut chars = column.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !sql::is_keyword(column);
    if plain { column.to_owned() } else { d.quote(column) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clause_is_one_clause() {
        for fine in [
            "plan = 'scale' AND mrr > 300",
            "name = 'a;b'",
            "name = 'it''s -- fine'",
            "\"odd;name\" = 1",
            "(plan = 'scale' OR mrr > 1) AND lower(name) LIKE '%x%'",
            "a - b > 1",
            "a / b > 1",
            "",
        ] {
            assert_eq!(problem(fine), None, "{fine}");
        }
        for bad in [
            "1 = 1; DROP TABLE t",
            "1 = 1 -- rest",
            "1 = 1 # rest",
            "1 = 1 /* rest",
            "name = 'open",
            "\"open = 1",
            "(a = 1",
            "a = 1)",
            ") OR (1 = 1",
        ] {
            assert!(problem(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn the_terms_of_an_order_by_are_read_back() {
        let d = Dialect::Postgres;
        let term = |name: &str, descending| Some((name.to_owned(), descending));
        assert_eq!(order_terms("", d), vec![]);
        assert_eq!(order_terms("mrr", d), vec![term("mrr", false)]);
        assert_eq!(order_terms("mrr DESC", d), vec![term("mrr", true)]);
        assert_eq!(order_terms("plan asc, mrr desc", d), vec![term("plan", false), term("mrr", true)]);
        assert_eq!(order_terms("\"Odd, name\" DESC NULLS LAST", d), vec![term("Odd, name", true)]);
        assert_eq!(order_terms("mrr NULLS FIRST", d), vec![term("mrr", false)]);
        // An expression is the server's to read, and has no arrow.
        assert_eq!(order_terms("lower(name, 1) DESC, mrr", d), vec![None, term("mrr", false)]);
        assert_eq!(order_terms("mrr + 1", d), vec![None]);
        assert_eq!(order_terms("1", d), vec![None]);
    }

    #[test]
    fn a_name_goes_bare_where_it_can() {
        let d = Dialect::Postgres;
        assert_eq!(name(d, "mrr"), "mrr");
        assert_eq!(name(d, "signed_up"), "signed_up");
        assert_eq!(name(d, "Name"), "\"Name\"");
        assert_eq!(name(d, "two words"), "\"two words\"");
        assert_eq!(name(d, "select"), "\"select\"");
        assert_eq!(name(Dialect::Mysql, "order"), "`order`");
    }

    #[test]
    fn text_is_quoted_for_its_database() {
        assert_eq!(Dialect::Postgres.text_literal("it's"), "'it''s'");
        assert_eq!(Dialect::Postgres.text_literal("a\\b"), "'a\\b'");
        assert_eq!(Dialect::Mysql.text_literal("a\\b"), "'a\\\\b'");
        let read = |sql: &str, d| tokens(sql, d).unwrap();
        assert_eq!(read("'it''s'", Dialect::Postgres), [Token::Text("it's".into())]);
        assert_eq!(read("'a\\\\b'", Dialect::Mysql), [Token::Text("a\\b".into())]);
        assert_eq!(read("'a\\b'", Dialect::Postgres), [Token::Text("a\\b".into())]);
    }
}
