//! Checking the values in a filter the AI wrote (AI-3, proposal 21,
//! design/filter-value-check-screen.html). It can't see the rows, so it may name
//! a thing as no row does, and `id NOT IN (… 'mathematics')` then quietly returns
//! everything. So each quoted value is looked up in the table and column it's
//! compared with, compared the way the filter compares it.
//!
//! Only comparisons read with certainty are looked up: anything else is left
//! alone and shows no warning. The lookups are built here from the names and
//! values read out of the filter, not from its text. They take a [`ReadOnly`],
//! so the database itself refuses any change, each must pass as only a SELECT,
//! and they run under a short limit (see [`super::check`]). Nothing they find
//! goes to the AI: its one request is over before they start.

use std::ops::Range;

use super::ReadOnly;
use super::alter::thousands;
use super::browse::TableRef;
use super::check;
use super::clause;
use crate::editor::sql::{self, Dialect, Kind, Token};

/// Values looked up in one filter; any past these go unchecked.
const MOST_LOOKUPS: usize = 12;
/// A column with more values than this has none offered.
const MOST_STORED: usize = 8;
/// A column with a value longer than this, in characters, has none offered.
const LONGEST_STORED: usize = 30;
/// How much of a value the warning shows, in characters.
const LONGEST_SHOWN: usize = 40;

/// A value in a filter that no row holds, and what to say and offer about it.
#[derive(Clone, Debug, PartialEq)]
pub struct ValueWarning {
    /// The filter it's about: once the bar says something else, it no longer applies.
    pub filter: String,
    pub text: String,
    /// What the column holds, to swap in, when that's a few short values.
    pub stored: Vec<String>,
    /// Where the value is in the filter, and what a stored one has to be wrapped in there.
    places: Vec<(Range<usize>, Option<String>)>,
}

impl ValueWarning {
    /// The filter with a stored value in place of the missing one.
    pub fn swapped(&self, d: Dialect, value: &str) -> String {
        let mut filter = self.filter.clone();
        // From the end, so the places before each stay where they were.
        for (place, wrap) in self.places.iter().rev() {
            filter.replace_range(place.clone(), &wrapped(wrap.as_deref(), &d.text_literal(value)));
        }
        filter
    }
}

/// Looks up the quoted values in a filter on `table`, shown as `label`. `None`
/// when they're all there, when there are none, or when the lookup failed or
/// ran out of time, as a warning that isn't sure helps nobody.
pub async fn check(reader: &ReadOnly, table: &TableRef, label: &str, filter: &str) -> Option<ValueWarning> {
    let d = reader.as_session().dialect();
    let lookups = lookups(filter, d, &table.name);
    if lookups.is_empty() {
        return None;
    }
    let own = d.qualified(table);
    let each: Vec<String> = lookups.iter().map(|l| format!("({})", l.query(&own))).collect();
    let found = check::lookup(reader, &format!("SELECT {}", each.join(", ")), 1).await.ok()?;
    let found = found.rows.into_iter().next()?;
    if found.len() != lookups.len() {
        return None;
    }
    let missing: Vec<&Lookup> =
        lookups.iter().zip(&found).filter(|(_, value)| value.is_none()).map(|(l, _)| l).collect();
    let first = *missing.first()?;
    // Which one to swap is only plain with one value missing.
    let alone = missing.iter().all(|m| m.same_place_and_value(first) && m.takes_stored);
    let (counted, stored) = tokio::join!(counted(reader, &own, filter), async {
        if alone { stored(reader, first, &own).await } else { Vec::new() }
    });
    // Searching several columns for a pattern, it's usual for one to have nothing.
    // It only matters when that's left the filter matching everything or nothing.
    let telling = counted.is_some_and(|(all, left)| left == 0 || left == all);
    let missing: Vec<&Lookup> = missing.into_iter().filter(|m| m.op == "=" || telling).collect();
    if missing.is_empty() {
        return None;
    }
    Some(ValueWarning {
        filter: filter.to_owned(),
        text: warning_text(label, &missing, counted),
        stored,
        places: missing.iter().map(|m| (m.place.clone(), m.stored_wrap.clone())).collect(),
    })
}

/// How many rows the table has and how many the filter leaves.
async fn counted(reader: &ReadOnly, own: &str, filter: &str) -> Option<(u64, u64)> {
    let sql = format!("SELECT (SELECT count(*) FROM {own}), (SELECT count(*) FROM {own} WHERE ({filter}))");
    let outcome = check::lookup(reader, &sql, 1).await.ok()?;
    let number = |at: usize| outcome.rows.first()?.get(at)?.as_deref()?.trim().parse::<u64>().ok();
    Some((number(0)?, number(1)?))
}

/// What the column holds, when that's a few short values.
async fn stored(reader: &ReadOnly, lookup: &Lookup, own: &str) -> Vec<String> {
    let (column, table) = (&lookup.column.sql, lookup.table.as_ref().map_or(own, |t| &t.sql));
    let sql = format!(
        "SELECT DISTINCT {column} FROM {table} WHERE {column} IS NOT NULL ORDER BY 1 LIMIT {}",
        MOST_STORED + 1
    );
    let Ok(outcome) = check::lookup(reader, &sql, MOST_STORED + 1).await else { return Vec::new() };
    let values: Vec<String> =
        outcome.rows.iter().filter_map(|row| row.first().cloned().flatten()).map(String::from).collect();
    let fits = |value: &String| {
        !value.trim().is_empty()
            && value.chars().count() <= LONGEST_STORED
            && !value.chars().any(char::is_control)
    };
    if values.len() <= MOST_STORED && values.iter().all(fits) { values } else { Vec::new() }
}

/// "No row in subject has name 'mathematics', so this matches all 7 rows."
fn warning_text(label: &str, missing: &[&Lookup], counted: Option<(u64, u64)>) -> String {
    let mut groups: Vec<(&Lookup, Vec<&str>)> = Vec::new();
    for lookup in missing {
        match groups.iter_mut().find(|(first, _)| first.same_place(lookup)) {
            Some((_, values)) if values.contains(&lookup.value.as_str()) => {}
            Some((_, values)) => values.push(&lookup.value),
            None => groups.push((lookup, vec![&lookup.value])),
        }
    }
    let said: Vec<String> = groups
        .iter()
        .enumerate()
        .map(|(at, (first, values))| {
            let no = if at == 0 { "No" } else { "no" };
            let table = first.table.as_ref().map_or(label, |t| &t.shown);
            let like = if first.op == "=" { "" } else { "like " };
            format!("{no} row in {table} has {} {like}{}", first.column.shown, either(values))
        })
        .collect();
    let said = said.join(", and ");
    let end = match counted {
        Some((_, 0)) => ", so this matches no rows.".to_owned(),
        Some((1, 1)) => ", so this matches the only row.".to_owned(),
        Some((all, left)) if all == left => format!(", so this matches all {} rows.", thousands(all)),
        _ => ".".to_owned(),
    };
    format!("{said}{end}")
}

/// `'a'`, `'a' or 'b'`, `'a', 'b' or 'c'`, or `'a', 'b', 'c' or 2 more`.
fn either(values: &[&str]) -> String {
    let quoted: Vec<String> = values
        .iter()
        .map(|value| match value.char_indices().nth(LONGEST_SHOWN) {
            Some((cut, _)) => format!("'{}…'", &value[..cut]),
            None => format!("'{value}'"),
        })
        .collect();
    match quoted.as_slice() {
        [only] => only.clone(),
        [first @ .., last] if quoted.len() <= 3 => format!("{} or {last}", first.join(", ")),
        _ => format!("{} or {} more", quoted[..3].join(", "), quoted.len() - 3),
    }
}

/// One way of writing a name.
#[derive(Clone, Debug, PartialEq)]
struct Name {
    /// As it goes in SQL. Unquoted stays unquoted, as the server folds its case.
    sql: String,
    shown: String,
}

/// A value to look for, and where.
#[derive(Clone, Debug, PartialEq)]
struct Lookup {
    /// `None` for the table being filtered.
    table: Option<Name>,
    column: Name,
    /// The column as the filter compares it, such as `lower(name)`.
    left: String,
    /// `=`, `LIKE` or `ILIKE`: `<>` and NOT ask the same of the rows, the other way round.
    op: &'static str,
    /// The value as the filter compares it, such as `lower('maths')`.
    right: String,
    value: String,
    /// Where the value is in the filter, quotes and all.
    place: Range<usize>,
    /// What a stored value has to be wrapped in to find its row here: `lower(name) = 'x'`
    /// lowers the column but not the value.
    stored_wrap: Option<String>,
    /// Whether a stored value can find its row here: `name = lower('x')` never finds `Maths`.
    takes_stored: bool,
}

impl Lookup {
    fn query(&self, own: &str) -> String {
        let table = self.table.as_ref().map_or(own, |t| &t.sql);
        format!("SELECT 1 FROM {table} WHERE {} {} {} LIMIT 1", self.left, self.op, self.right)
    }

    /// Said in the same breath as `other`.
    fn same_place(&self, other: &Lookup) -> bool {
        self.table == other.table && self.column == other.column && (self.op == "=") == (other.op == "=")
    }

    fn same_place_and_value(&self, other: &Lookup) -> bool {
        self.same_place(other) && self.value == other.value
    }
}

/// A table a comparison could be about.
struct InView {
    name: String,
    alias: Option<String>,
    /// `None` for the table being filtered.
    table: Option<Name>,
}

impl InView {
    fn answers_to(&self, word: &str) -> bool {
        self.alias.as_deref().unwrap_or(&self.name).eq_ignore_ascii_case(word)
    }
}

/// What a SELECT reads from.
struct Level {
    tables: Vec<InView>,
    /// Those are all it reads from, so a bare column must be in one of them.
    whole: bool,
}

/// The lookups a filter on the table `own` calls for.
fn lookups(filter: &str, d: Dialect, own: &str) -> Vec<Lookup> {
    let tokens = sql::tokens(filter, d).into_iter().filter(|t| t.kind != Kind::Space).collect();
    let reader = Reader { filter, tokens, d };
    let own = InView { name: own.to_owned(), alias: None, table: None };
    // One for each open bracket: `None` when it's only a bracket, not a SELECT.
    let mut levels = vec![Some(Level { tables: vec![own], whole: true })];
    let mut found = Vec::new();
    for at in 0..reader.tokens.len() {
        match reader.text(at) {
            "(" => levels.push(reader.level_in_bracket(at)),
            ")" => {
                levels.pop();
            }
            _ => found.extend(reader.comparison(at, &levels).unwrap_or_default()),
        }
    }
    found.truncate(MOST_LOOKUPS);
    found
}

/// Whichever table a column belongs to, as far as can be told for certain.
fn in_view<'a>(levels: &'a [Option<Level>], qualifier: Option<&Name>) -> Option<&'a InView> {
    let mut selects = levels.iter().rev().flatten();
    match qualifier {
        Some(q) => selects.flat_map(|l| &l.tables).find(|t| t.answers_to(&q.shown)),
        None => match selects.next()? {
            Level { tables, whole: true } if tables.len() == 1 => tables.first(),
            _ => None,
        },
    }
}

struct Reader<'a> {
    filter: &'a str,
    /// Without the spaces.
    tokens: Vec<Token>,
    d: Dialect,
}

impl Reader<'_> {
    fn text(&self, at: usize) -> &str {
        self.tokens.get(at).map_or("", |t| &self.filter[t.range.clone()])
    }

    fn is(&self, at: usize, words: &[&str]) -> bool {
        let text = self.text(at);
        words.iter().any(|w| w.eq_ignore_ascii_case(text))
    }

    fn name(&self, at: usize) -> Option<Name> {
        let token = self.tokens.get(at)?;
        let text = self.text(at);
        match token.kind {
            Kind::Word | Kind::Keyword if text.starts_with(|c: char| c.is_alphabetic() || c == '_') => {
                Some(Name { sql: text.to_owned(), shown: text.to_owned() })
            }
            Kind::Quoted => {
                let close = text.chars().last()?;
                let inner = text.get(1..text.len().checked_sub(close.len_utf8())?)?;
                let shown = inner.replace(&format!("{close}{close}"), &close.to_string());
                (!shown.is_empty()).then(|| Name { sql: self.d.quote(&shown), shown })
            }
            _ => None,
        }
    }

    /// `a`, `a.b` or `a.b.c`, and what's after it.
    fn dotted(&self, at: usize) -> Option<(Vec<Name>, usize)> {
        let mut names = vec![self.name(at)?];
        let mut next = at + 1;
        while self.text(next) == "." {
            names.push(self.name(next + 1)?);
            next += 2;
        }
        Some((names, next))
    }

    fn level_in_bracket(&self, open: usize) -> Option<Level> {
        if self.is(open + 1, &["SELECT"]) {
            Some(self.select_level(open + 1))
        } else if self.is(open + 1, &["WITH", "VALUES", "TABLE"]) {
            Some(Level { tables: Vec::new(), whole: false })
        } else {
            None
        }
    }

    /// The tables of the SELECT at `select`.
    fn select_level(&self, select: usize) -> Level {
        let mut level = Level { tables: Vec::new(), whole: true };
        let (mut depth, mut at, mut in_from) = (0, select, false);
        while at < self.tokens.len() {
            let inside = depth > 0;
            match self.text(at) {
                "(" => depth += 1,
                ")" if !inside => break,
                ")" => depth -= 1,
                _ if inside => {}
                "," if in_from => {
                    at = self.read_table(at + 1, &mut level);
                    continue;
                }
                _ if self.is(at, &["FROM", "JOIN"]) => {
                    in_from = true;
                    at = self.read_table(at + 1, &mut level);
                    continue;
                }
                _ if self.is(at, &["WHERE", "GROUP", "HAVING", "ORDER", "LIMIT"]) => in_from = false,
                _ if self.is(at, &["UNION", "INTERSECT", "EXCEPT"]) => level.whole = false,
                _ => {}
            }
            at += 1;
        }
        level
    }

    /// A table and its alias at `at`, and what's after them. Anything else in
    /// that place, such as a subquery, means the level isn't known whole.
    fn read_table(&self, at: usize, level: &mut Level) -> usize {
        let Some((names, next)) = self.dotted(at).filter(|(_, next)| self.text(*next) != "(") else {
            level.whole = false;
            return at;
        };
        let mut after = next;
        if self.is(after, &["AS"]) {
            after += 1;
        }
        let alias = self
            .tokens
            .get(after)
            .filter(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
            .and_then(|_| self.name(after));
        if alias.is_some() {
            after += 1;
        }
        let name = names.last().map_or_else(String::new, |n| n.shown.clone());
        let join = |of: fn(&Name) -> &str| names.iter().map(of).collect::<Vec<_>>().join(".");
        let table = Name { sql: join(|n| &n.sql), shown: join(|n| &n.shown) };
        level.tables.push(InView { name, alias: alias.map(|a| a.shown), table: Some(table) });
        after
    }

    /// The lookups for a comparison starting at `at`, if one does.
    fn comparison(&self, at: usize, levels: &[Option<Level>]) -> Option<Vec<Lookup>> {
        // Only where a condition can start, so `a + b = 'x'` isn't read as `b = 'x'`.
        if at > 0 && !self.is(at - 1, &["(", "AND", "OR", "NOT", "WHERE", "ON"]) {
            return None;
        }
        let (wrap, names, next) = self.column_side(at)?;
        let (column, qualifiers) = names.split_last()?;
        let table = in_view(levels, qualifiers.last())?.table.clone();
        let left = wrapped(wrap, &column.sql);
        let (op, list, next) = self.operator(next)?;
        let lookup = |(right_wrap, value, place, _): (Option<&str>, String, Range<usize>, usize)| {
            let right = wrapped(right_wrap, &self.d.text_literal(&value));
            let (table, column, left) = (table.clone(), column.clone(), left.clone());
            let (stored_wrap, takes_stored) = match (wrap, right_wrap) {
                (Some(wrap), None) => (Some(wrap.to_owned()), true),
                (Some(a), Some(b)) => (None, a.eq_ignore_ascii_case(b)),
                (None, Some(_)) => (None, false),
                (None, None) => (None, true),
            };
            Lookup { table, column, left, op, right, value, place, stored_wrap, takes_stored }
        };
        if !list {
            let side = self.value_side(next)?;
            let after = side.3;
            return self.ends(after).then(|| vec![lookup(side)]);
        }
        // The values of IN (…). A subquery there is a level of its own.
        if self.text(next) != "(" || self.is(next + 1, &["SELECT", "WITH", "VALUES", "TABLE"]) {
            return None;
        }
        let (mut found, mut at) = (Vec::new(), next + 1);
        loop {
            if self.tokens.get(at)?.kind == Kind::Number {
                at += 1;
            } else {
                let side = self.value_side(at)?;
                at = side.3;
                found.push(lookup(side));
            }
            match self.text(at) {
                "," => at += 1,
                ")" => break,
                _ => return None,
            }
        }
        self.ends(at + 1).then_some(found)
    }

    /// `name`, or `lower(name)`: what wraps it, the name, and what's after them.
    fn column_side(&self, at: usize) -> Option<(Option<&str>, Vec<Name>, usize)> {
        if self.is(at, &["lower", "upper"]) && self.text(at + 1) == "(" {
            let (names, next) = self.dotted(at + 2)?;
            return (self.text(next) == ")").then(|| (Some(self.text(at)), names, next + 1));
        }
        let (names, next) = self.dotted(at)?;
        Some((None, names, next))
    }

    /// What's being asked, whether a list follows, and what's after it. Those
    /// that compare by order, such as `>`, have no value to find.
    fn operator(&self, at: usize) -> Option<(&'static str, bool, usize)> {
        match (self.text(at), self.text(at + 1)) {
            ("=", "=") => return None,
            ("=", _) => return Some(("=", false, at + 1)),
            ("<", ">") | ("!", "=") => return Some(("=", false, at + 2)),
            _ => {}
        }
        let at = if self.is(at, &["NOT"]) { at + 1 } else { at };
        if self.is(at, &["IN"]) {
            Some(("=", true, at + 1))
        } else if self.is(at, &["LIKE"]) {
            Some(("LIKE", false, at + 1))
        } else if self.is(at, &["ILIKE"]) {
            Some(("ILIKE", false, at + 1))
        } else {
            None
        }
    }

    /// `'text'`, or `lower('text')`: what wraps it, its value, where the quoted
    /// text is, and what's after them.
    fn value_side(&self, at: usize) -> Option<(Option<&str>, String, Range<usize>, usize)> {
        if self.is(at, &["lower", "upper"]) && self.text(at + 1) == "(" {
            let (value, place) = self.literal(at + 2)?;
            return (self.text(at + 3) == ")").then(|| (Some(self.text(at)), value, place, at + 4));
        }
        let (value, place) = self.literal(at)?;
        Some((None, value, place, at + 1))
    }

    fn literal(&self, at: usize) -> Option<(String, Range<usize>)> {
        let token = self.tokens.get(at)?;
        let text = self.text(at);
        // Not E'…' or $$…$$, whose text is written some other way.
        if token.kind != Kind::Str || !text.starts_with(['\'', '"']) {
            return None;
        }
        let (value, rest) = clause::quoted_text(text, self.d)?;
        rest.is_empty().then(|| (value, token.range.clone()))
    }

    /// Whether the condition stops at `at`, so what was read is the whole of it,
    /// not the start of `'a' || 'b'` or `'2026-01-01'::date`.
    fn ends(&self, at: usize) -> bool {
        const ENDS: [&str; 16] = [
            ")",
            "AND",
            "OR",
            "WHERE",
            "GROUP",
            "HAVING",
            "ORDER",
            "LIMIT",
            "UNION",
            "INTERSECT",
            "EXCEPT",
            "JOIN",
            "INNER",
            "LEFT",
            "RIGHT",
            "CROSS",
        ];
        at >= self.tokens.len() || self.is(at, &ENDS)
    }
}

fn wrapped(wrap: Option<&str>, inner: &str) -> String {
    wrap.map_or_else(|| inner.to_owned(), |wrap| format!("{wrap}({inner})"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Session;
    use crate::model::{Draft, Driver};

    /// `table | left op right | value` for each lookup.
    fn read_as(filter: &str, d: Dialect) -> Vec<String> {
        lookups(filter, d, "branch")
            .iter()
            .map(|l| {
                let table = l.table.as_ref().map_or("", |t| &t.sql);
                format!("{table} | {} {} {} | {}", l.left, l.op, l.right, l.value)
            })
            .collect()
    }

    fn read(filter: &str) -> Vec<String> {
        read_as(filter, Dialect::Postgres)
    }

    /// What six real models wrote when asked in the comparison of 2026-11-02.
    #[test]
    fn what_models_really_write_is_read() {
        let subject = ["subject | lower(name) = lower('maths') | maths"];
        for filter in [
            "subject_id NOT IN (SELECT id FROM subject WHERE lower(name) = lower('maths'))",
            "subject_id IN (SELECT id FROM subject WHERE lower(name) = lower('maths'))",
            "subject_id = (SELECT id FROM subject WHERE lower(name) = lower('maths'))",
            "subject_id IS NULL OR subject_id NOT IN (SELECT id FROM subject WHERE lower(name) = lower('maths'))",
        ] {
            assert_eq!(read(filter), subject, "{filter}");
        }
        assert_eq!(read("subject_id <> 'maths'"), [" | subject_id = 'maths' | maths"]);
        assert_eq!(
            read(
                "NOT EXISTS (SELECT 1 FROM branch WHERE branch.id = unit.branch_id AND lower(branch.name) = lower('trigonometry'))"
            ),
            ["branch | lower(name) = lower('trigonometry') | trigonometry"]
        );
        assert_eq!(
            read(
                "branch_id IN (SELECT id FROM branch WHERE lower(name) IN (lower('number theory'), lower('combinatorics')))"
            ),
            [
                "branch | lower(name) = lower('number theory') | number theory",
                "branch | lower(name) = lower('combinatorics') | combinatorics",
            ]
        );
        assert_eq!(
            read(
                "branch_id IN (SELECT id FROM branch WHERE lower(name) IN ('number theory', 'combinatorics'))"
            ),
            [
                "branch | lower(name) = 'number theory' | number theory",
                "branch | lower(name) = 'combinatorics' | combinatorics",
            ]
        );
        // With no quoted value there's nothing to look up.
        assert_eq!(read("name LIKE 'C%'"), [" | name LIKE 'C%' | C%"]);
        assert!(read("sequence > 4").is_empty());
    }

    #[test]
    fn a_comparison_keeps_its_own_way_of_comparing() {
        assert_eq!(read("name != 'a'"), [" | name = 'a' | a"]);
        assert_eq!(read("NOT name = 'a'"), [" | name = 'a' | a"]);
        assert_eq!(read("name ILIKE '%a%'"), [" | name ILIKE '%a%' | %a%"]);
        assert_eq!(read("name NOT LIKE 'a%'"), [" | name LIKE 'a%' | a%"]);
        assert_eq!(read("upper(name) = 'A'"), [" | upper(name) = 'A' | A"]);
        assert_eq!(read("name NOT IN ('a', 'b')"), [" | name = 'a' | a", " | name = 'b' | b"]);
        assert_eq!(read("name IN ('a', 2)"), [" | name = 'a' | a"]);
        assert_eq!(read("name = 'it''s'"), [" | name = 'it''s' | it's"]);
        assert_eq!(read("a = 'x' AND (b = 'y' OR c = 'z')").len(), 3);
    }

    #[test]
    fn a_column_is_looked_up_where_it_belongs() {
        assert_eq!(read("branch.name = 'a'"), [" | name = 'a' | a"]);
        assert_eq!(read("public.branch.name = 'a'"), [" | name = 'a' | a"]);
        assert_eq!(
            read("EXISTS (SELECT 1 FROM subject s WHERE s.id = branch.subject_id AND s.name = 'a')"),
            ["subject | name = 'a' | a"]
        );
        assert_eq!(
            read("id IN (SELECT id FROM billing.plans AS p WHERE p.name = 'a')"),
            ["billing.plans | name = 'a' | a"]
        );
        // In a subquery, its alias is the only name its table goes by, and the outer table's still there.
        assert_eq!(read("EXISTS (SELECT 1 FROM unit u WHERE branch.kind = 'a')"), [" | kind = 'a' | a"]);
        assert_eq!(
            read(
                "id IN (SELECT b.id FROM branch b JOIN subject AS s ON b.subject_id = s.id WHERE s.name = 'a' LIMIT 3)"
            ),
            ["subject | name = 'a' | a"]
        );
        assert_eq!(read("id IN (SELECT a.id FROM a, b WHERE b.kind = 'x')"), ["b | kind = 'x' | x"]);
    }

    #[test]
    fn names_stay_as_they_were_written() {
        assert_eq!(read("\"Odd Name\" = 'a'"), [" | \"Odd Name\" = 'a' | a"]);
        assert_eq!(read("id IN (SELECT id FROM Subject WHERE Name = 'a')"), ["Subject | Name = 'a' | a"]);
        let mysql = Dialect::Mysql;
        assert_eq!(read_as("`odd name` = 'a'", mysql), [" | `odd name` = 'a' | a"]);
        assert_eq!(read_as("name = \"a\"", mysql), [" | name = 'a' | a"]);
        assert_eq!(read_as("name = 'a\\'b'", mysql), [" | name = 'a''b' | a'b"]);
        assert_eq!(read_as("[odd name] = 'a'", Dialect::Sqlite), [" | \"odd name\" = 'a' | a"]);
    }

    /// Anything not read for certain shows no warning.
    #[test]
    fn what_isn_t_certain_is_left_alone() {
        for filter in [
            // Compared by order: the value needn't be there.
            "name > 'a'",
            "name >= 'a'",
            "name <= 'a'",
            "signed_up BETWEEN '2026-01-01' AND '2026-12-31'",
            // More than the value.
            "name = 'a' || 'b'",
            "signed_up = '2026-01-01'::date",
            "name LIKE 'a!%' ESCAPE '!'",
            "name = E'a'",
            "name = $$a$$",
            // More than the column.
            "trim(name) = 'a'",
            "a + b = 'x'",
            "a || b = 'x'",
            "CASE WHEN name = 'a' THEN 1 ELSE 0 END = 1",
            "coalesce(name, 'b') = 'a'",
            // The value first.
            "'a' = name",
            // Which table it's in isn't known.
            "id IN (SELECT a.id FROM a JOIN b ON a.x = b.y WHERE kind = 'z')",
            "id IN (SELECT id FROM (SELECT id FROM t) d WHERE kind = 'z')",
            "id IN (SELECT id FROM t WHERE x = 1 UNION SELECT id FROM u WHERE kind = 'z')",
            "id IN (WITH c AS (SELECT 1) SELECT id FROM c WHERE kind = 'z')",
            "id IN (SELECT id FROM t WHERE nobody.kind = 'z')",
            "nobody.kind = 'z'",
        ] {
            assert!(read(filter).is_empty(), "{filter}: {:?}", read(filter));
        }
    }

    #[test]
    fn a_stored_value_goes_where_the_missing_one_was() {
        let filter = "a IN (SELECT id FROM t WHERE lower(n) = lower('it''s')) AND b = 'it''s'".to_owned();
        let found = lookups(&filter, Dialect::Postgres, "own");
        let warning = ValueWarning {
            filter,
            text: String::new(),
            stored: Vec::new(),
            places: found.iter().map(|l| (l.place.clone(), l.stored_wrap.clone())).collect(),
        };
        assert_eq!(
            warning.swapped(Dialect::Postgres, "O'Neil"),
            "a IN (SELECT id FROM t WHERE lower(n) = lower('O''Neil')) AND b = 'O''Neil'"
        );
    }

    #[test]
    fn the_warning_says_what_s_missing_and_what_it_means() {
        let filter = "a IN (SELECT id FROM subject WHERE name = 'x') AND c IN ('y', 'z') AND d LIKE 'w'";
        let found = lookups(filter, Dialect::Postgres, "branch");
        let text = |at: &[usize], counted| {
            let missing: Vec<&Lookup> = at.iter().map(|i| &found[*i]).collect();
            warning_text("branch", &missing, counted)
        };
        assert_eq!(text(&[0], Some((7, 7))), "No row in subject has name 'x', so this matches all 7 rows.");
        assert_eq!(text(&[0], Some((7, 0))), "No row in subject has name 'x', so this matches no rows.");
        assert_eq!(text(&[0], Some((1, 1))), "No row in subject has name 'x', so this matches the only row.");
        assert_eq!(
            text(&[0], Some((12_000, 12_000))).split(", so ").nth(1).unwrap(),
            "this matches all 12,000 rows."
        );
        // Somewhere in between, or not counted in time.
        assert_eq!(text(&[0], Some((7, 3))), "No row in subject has name 'x'.");
        assert_eq!(text(&[0], None), "No row in subject has name 'x'.");
        assert_eq!(
            text(&[1, 2], Some((7, 0))),
            "No row in branch has c 'y' or 'z', so this matches no rows."
        );
        assert_eq!(
            text(&[0, 1, 3], None),
            "No row in subject has name 'x', and no row in branch has c 'y', and no row in branch has d like 'w'."
        );
    }

    #[test]
    fn long_lists_and_values_are_cut() {
        assert_eq!(either(&["a", "b", "c"]), "'a', 'b' or 'c'");
        assert_eq!(either(&["a", "b", "c", "d", "e"]), "'a', 'b', 'c' or 2 more");
        let long = "é".repeat(50);
        assert_eq!(either(&[&long]), format!("'{}…'", "é".repeat(40)));
        // No more of them than this is ever sent.
        let many = (0..30).map(|i| format!("'v{i}'")).collect::<Vec<_>>().join(", ");
        assert_eq!(lookups(&format!("a IN ({many})"), Dialect::Postgres, "t").len(), MOST_LOOKUPS);
    }

    async fn sample() -> (tempfile::TempDir, ReadOnly) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("values.sqlite3");
        crate::sample::create_sqlite(&path, 25).await.unwrap();
        let mut d = Draft::new();
        d.set_driver(Driver::Sqlite);
        d.path = path.display().to_string();
        let (session, _) = crate::db::open(&d.to_config(false).unwrap(), None).await.unwrap();
        (dir, session.read_only())
    }

    fn customers() -> TableRef {
        TableRef { schema: None, name: "customers".into(), is_view: false }
    }

    #[tokio::test]
    async fn only_a_value_no_row_holds_is_warned_of() {
        let (_dir, session) = sample().await;
        let check = |filter: &'static str| {
            let session = session.clone();
            async move { check(&session, &customers(), "customers", filter).await }
        };
        assert_eq!(check("plan = 'scale'").await, None);
        assert_eq!(check("lower(plan) = lower('SCALE')").await, None);
        assert_eq!(check("mrr > 1").await, None);
        // The filter's own to fail on Apply, with the server's words.
        assert_eq!(check("no_such_column = 'a'").await, None);

        let warning = check("plan = 'SCALE'").await.unwrap();
        assert_eq!(warning.text, "No row in customers has plan 'SCALE', so this matches no rows.");
        assert_eq!(warning.swapped(Dialect::Sqlite, "scale"), "plan = 'scale'");
        assert!(warning.stored.contains(&"scale".to_owned()), "{:?}", warning.stored);
        assert!(warning.stored.is_sorted(), "{:?}", warning.stored);

        let warning = check("plan <> 'SCALE'").await.unwrap();
        assert_eq!(warning.text, "No row in customers has plan 'SCALE', so this matches all 25 rows.");

        // More than a column's worth of values to offer.
        let warning = check("email = 'nobody'").await.unwrap();
        assert!(warning.text.starts_with("No row in customers has email 'nobody'"), "{}", warning.text);
        assert_eq!(warning.stored, Vec::<String>::new());

        // Two missing: nothing to swap, as which is which isn't plain.
        let warning = check("plan IN ('a', 'b')").await.unwrap();
        assert_eq!(warning.text, "No row in customers has plan 'a' or 'b', so this matches no rows.");
        assert_eq!(warning.stored, Vec::<String>::new());

        // One of two missing is still that one.
        let warning = check("plan IN ('scale', 'b')").await.unwrap();
        assert_eq!(warning.text, "No row in customers has plan 'b'.");
        assert_eq!(warning.swapped(Dialect::Sqlite, "growth"), "plan IN ('scale', 'growth')");
        assert!(!warning.stored.is_empty());
    }

    /// However the filter compares it, a stored value swapped in finds its row.
    #[tokio::test]
    async fn a_stored_value_finds_its_row_however_it_s_compared() {
        let (_dir, session) = sample().await;
        for (filter, swapped) in [
            ("plan = 'nope'", "plan = 'scale'"),
            ("lower(plan) = lower('nope')", "lower(plan) = lower('scale')"),
            // As GLM-5.3 wrote it: the column's lowered and the value isn't.
            ("lower(plan) = 'nope'", "lower(plan) = lower('scale')"),
            ("lower(plan) IN ('growth', 'nope')", "lower(plan) IN ('growth', lower('scale'))"),
            ("upper(plan) = 'NOPE'", "upper(plan) = upper('scale')"),
            ("lower(plan) LIKE '%nope%'", "lower(plan) LIKE lower('scale')"),
        ] {
            let warning = check(&session, &customers(), "customers", filter).await.unwrap();
            assert!(warning.stored.contains(&"scale".to_owned()), "{filter}: {:?}", warning.stored);
            let fixed = warning.swapped(Dialect::Sqlite, "scale");
            assert_eq!(fixed, swapped);
            let rows =
                check::count(session.as_session(), &format!("SELECT count(*) FROM customers WHERE {fixed}"))
                    .await;
            assert!(rows.unwrap() > 0, "{fixed} finds nothing");
        }
        // Nothing swapped in could find its row here, so nothing's offered.
        for filter in ["plan = lower('NOPE')", "lower(plan) = upper('nope')"] {
            let warning = check(&session, &customers(), "customers", filter).await.unwrap();
            assert_eq!(warning.stored, Vec::<String>::new(), "{filter}");
        }
    }

    /// As real models search for words: finding them in one column of two is the point.
    #[tokio::test]
    async fn a_pattern_only_warns_when_it_leaves_all_rows_or_none() {
        let (_dir, session) = sample().await;
        let check = |filter: &'static str| {
            let session = session.clone();
            async move { check(&session, &customers(), "customers", filter).await }
        };
        assert_eq!(check("plan LIKE '%scale%' OR country LIKE '%nowhere%'").await, None);
        assert_eq!(check("plan NOT LIKE '%scale%' AND country NOT LIKE '%nowhere%'").await, None);
        let warning = check("plan LIKE '%nowhere%'").await.unwrap();
        assert_eq!(warning.text, "No row in customers has plan like '%nowhere%', so this matches no rows.");
        let warning = check("plan NOT LIKE '%nowhere%'").await.unwrap();
        assert_eq!(
            warning.text,
            "No row in customers has plan like '%nowhere%', so this matches all 25 rows."
        );
        // A value named outright still does, whatever the patterns beside it left.
        let warning = check("plan = 'scale' OR plan = 'gold' OR country LIKE '%nowhere%'").await.unwrap();
        assert_eq!(warning.text, "No row in customers has plan 'gold'.");
        assert_eq!(
            warning.swapped(Dialect::Sqlite, "growth"),
            "plan = 'scale' OR plan = 'growth' OR country LIKE '%nowhere%'"
        );
    }

    #[tokio::test]
    async fn the_lookups_write_nothing_and_refuse_what_acts() {
        let (_dir, session) = sample().await;
        for filter in ["plan = 'a;b'", "update = 'a'"] {
            assert_eq!(check(&session, &customers(), "customers", filter).await, None, "{filter}");
        }
        // A lookup holds only the name and the value. The count holds the filter, so it's refused.
        let error = check::lookup(&session, "SELECT 1 WHERE pg_sleep(30) = 'x'", 1).await.unwrap_err();
        assert!(error.message.contains("pg_sleep"), "{error:?}");
        let warning = check(&session, &customers(), "customers", "plan = 'a' AND pg_sleep(30) = 'x'").await;
        assert_eq!(warning.unwrap().text, "No row in customers has plan 'a'.");
        let Session::Sqlite(pool) = session.as_session() else { unreachable!() };
        let left: i64 = sqlx::query_scalar("select count(*) from customers").fetch_one(pool).await.unwrap();
        assert_eq!(left, 25);
    }

    /// What the AI wrote is counted only if it's known to do nothing but read.
    #[tokio::test]
    async fn a_filter_calling_something_unknown_isn_t_counted() {
        let (_dir, session) = sample().await;
        let warning =
            check(&session, &customers(), "customers", "plan = 'a' OR my_own_function(id) = 1").await;
        assert_eq!(warning.unwrap().text, "No row in customers has plan 'a'.");
        let warning =
            check(&session, &customers(), "customers", "plan = 'a' AND mrr > coalesce(id, 0)").await;
        assert_eq!(warning.unwrap().text, "No row in customers has plan 'a', so this matches no rows.");
    }
}
