//! What autocomplete offers at the cursor, read from the statement around it:
//! tables after FROM / JOIN / UPDATE / INTO, and after JOIN the tables a
//! foreign key links with first, each also with its ON clause written out; a
//! table's columns after `alias.`, and a schema's tables after `schema.`; a
//! table's columns inside INSERT's column list; and otherwise the columns of
//! the tables the statement names (WITH's and subqueries' included), then
//! functions, tables and keywords.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use super::sql::{self, Dialect, Kind, Token};

/// The names autocomplete knows: every table, the columns and foreign keys
/// of the ones fetched so far, and which schema each table is in.
#[derive(Default)]
pub struct SchemaIndex {
    tables: Vec<String>,
    /// Every table by its schema and name, for `schema.`; empty where there's
    /// only the one schema (SQLite).
    qualified: Vec<(String, String)>,
    /// By lowercase table name: (column, type).
    columns: HashMap<String, Vec<(String, String)>>,
    links: Vec<Link>,
    /// Bumped as columns or links arrive, so an offer waiting on them looks again.
    version: u64,
}

/// A foreign key, between two tables named as [`SchemaIndex`] names them:
/// `from`'s columns point at `to`'s, pair by pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub from: String,
    pub from_columns: Vec<String>,
    pub to: String,
    pub to_columns: Vec<String>,
}

impl SchemaIndex {
    pub fn new(tables: Vec<String>) -> Self {
        Self { tables, ..Default::default() }
    }

    /// With each table's schema and name, so `schema.` offers its tables.
    pub fn with_schemas(mut self, qualified: Vec<(String, String)>) -> Self {
        self.qualified = qualified;
        self
    }

    pub fn set_columns(&mut self, table: &str, columns: Vec<(String, String)>) {
        self.columns.insert(table.to_lowercase(), columns);
        self.version += 1;
    }

    /// Foreign keys a fetched table has, either way; ones already known are kept once.
    pub fn add_links(&mut self, links: Vec<Link>) {
        for link in links {
            if !self.links.contains(&link) {
                self.links.push(link);
            }
        }
        self.version += 1;
    }

    pub fn has_columns(&self, table: &str) -> bool {
        self.columns.contains_key(&table.to_lowercase())
    }

    /// Changes whenever columns or links arrive.
    pub fn version(&self) -> u64 {
        self.version
    }

    fn columns_of(&self, table: &str) -> Option<&[(String, String)]> {
        self.columns.get(&table.to_lowercase()).map(Vec::as_slice)
    }

    fn knows_table(&self, name: &str) -> bool {
        self.tables.iter().any(|t| t.eq_ignore_ascii_case(name))
    }

    fn is_schema(&self, name: &str) -> bool {
        self.qualified.iter().any(|(s, _)| s.eq_ignore_ascii_case(name))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestionKind {
    Table,
    Column,
    Keyword,
    Function,
    /// A table after JOIN with its ON clause, from a foreign key.
    Join,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub text: String,
    pub kind: SuggestionKind,
    /// A column's type, which table it's from, or what kind of function.
    pub detail: String,
    /// Where the cursor goes in `text` once it's in, as a byte offset: inside a
    /// function's brackets. `None` is after it.
    pub caret: Option<usize>,
}

impl Suggestion {
    fn new(text: String, kind: SuggestionKind, detail: impl Into<String>) -> Self {
        Self { text, kind, detail: detail.into(), caret: None }
    }
}

/// What to offer, and the text (the word the cursor is in) a choice replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub replace: Range<usize>,
    pub items: Vec<Suggestion>,
}

const MAX_ITEMS: usize = 50;
const TABLE_KEYWORDS: [&str; 6] = ["FROM", "JOIN", "UPDATE", "INTO", "TABLE", "DESCRIBE"];

/// What to suggest at byte offset `cursor`, plus the tables the statement
/// names whose columns aren't known yet (so the caller can fetch them).
/// `forced` is Ctrl+Space: offer even before anything is typed.
pub fn suggest(
    text: &str,
    cursor: usize,
    schema: &SchemaIndex,
    forced: bool,
    dialect: Dialect,
) -> (Option<Offer>, Vec<String>) {
    let cursor = cursor.min(text.len());
    let statement = statement_around(text, cursor, dialect);
    let tokens: Vec<Token> = sql::tokens(&text[statement.clone()], dialect)
        .into_iter()
        .map(|t| Token {
            kind: t.kind,
            range: t.range.start + statement.start..t.range.end + statement.start,
        })
        .collect();
    let words: Vec<&Token> =
        tokens.iter().filter(|t| !matches!(t.kind, Kind::Space | Kind::Comment)).collect();
    let made = made_tables(text, &words, schema);
    let scope = Scope::of(text, &words);
    let wants: Vec<String> = scope
        .tables
        .iter()
        .map(|(table, _)| table)
        .filter(|t| !made.contains_key(&t.to_lowercase()) && schema.knows_table(t) && !schema.has_columns(t))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    // Nothing inside strings, comments or quoted names: one still open at the
    // cursor too (a `--` comment, a string not yet closed).
    let still_open = |t: &Token| {
        let body = &text[t.range.clone()];
        match t.kind {
            Kind::Comment => body.starts_with("--"),
            Kind::Str | Kind::Quoted => body.len() < 2 || !body.ends_with(&body[..1]),
            _ => false,
        }
    };
    if tokens.iter().any(|t| {
        matches!(t.kind, Kind::Str | Kind::Comment | Kind::Quoted)
            && t.range.start < cursor
            && (cursor < t.range.end || (cursor == t.range.end && still_open(t)))
    }) {
        return (None, wants);
    }

    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let start = text[..cursor]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_name(*c))
        .last()
        .map_or(cursor, |(i, _)| i);
    // The rest of the word after the cursor goes too, so a choice made inside
    // a word replaces all of it.
    let end = cursor + text[cursor..].chars().take_while(|c| is_name(*c)).map(char::len_utf8).sum::<usize>();
    let prefix = &text[start..cursor];
    let word = &text[start..end];
    let qualifier = text[..start].strip_suffix('.').map(|before| {
        let name_start = before
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_name(*c))
            .last()
            .map_or(before.len(), |(i, _)| i);
        before[name_start..].to_owned()
    });
    if prefix.is_empty() && qualifier.is_none() && !forced {
        return (None, wants);
    }
    let matches = |name: &str| {
        name.len() >= prefix.len()
            && name.is_char_boundary(prefix.len())
            && name[..prefix.len()].eq_ignore_ascii_case(prefix)
    };
    let columns_of = |table: &str| -> Vec<(String, String)> {
        match made.get(&table.to_lowercase()) {
            Some(made) => made.columns.clone(),
            None => schema.columns_of(table).map(<[_]>::to_vec).unwrap_or_default(),
        }
    };
    let column =
        |name: &str, detail: &str| Suggestion::new(dialect.identifier(name), SuggestionKind::Column, detail);
    let written =
        |table: &str| table.split('.').map(|part| dialect.identifier(part)).collect::<Vec<_>>().join(".");

    let mut items = Vec::new();
    if let Some(qualifier) = qualifier {
        // A table or alias the statement names, as long as it's one: `from
        // billing.in` names no table "billing" yet.
        let named = scope.names.get(&qualifier.to_lowercase()).filter(|t| {
            made.contains_key(&t.to_lowercase()) || schema.knows_table(t) || schema.has_columns(t)
        });
        if let Some(table) = named {
            // alias.column or table.column
            items.extend(columns_of(table).iter().filter(|(n, _)| matches(n)).map(|(n, t)| column(n, t)));
        } else if schema.is_schema(&qualifier) {
            // schema.table
            for (s, name) in &schema.qualified {
                if s.eq_ignore_ascii_case(&qualifier) && matches(name) {
                    items.push(Suggestion::new(dialect.identifier(name), SuggestionKind::Table, s.clone()));
                }
            }
        } else {
            // A table not named yet.
            items
                .extend(columns_of(&qualifier).iter().filter(|(n, _)| matches(n)).map(|(n, t)| column(n, t)));
        }
    } else if let Some((table, listed)) = insert_list(text, &words, start) {
        // INSERT INTO t (… : t's columns, but those already listed.
        for (name, type_name) in columns_of(&table) {
            if matches(&name) && !listed.iter().any(|l| l.eq_ignore_ascii_case(&name)) {
                items.push(column(&name, &type_name));
            }
        }
    } else {
        let previous_keyword = words
            .iter()
            .rfind(|t| t.range.end <= start && t.kind == Kind::Keyword)
            .map(|t| text[t.range.clone()].to_uppercase());
        let wants_table = previous_keyword.as_deref().is_some_and(|k| TABLE_KEYWORDS.contains(&k));
        let after_join = previous_keyword.as_deref() == Some("JOIN");
        if !wants_table {
            let mut seen = BTreeSet::new();
            for (table, _) in &scope.tables {
                for (name, _) in columns_of(table) {
                    if matches(&name) && seen.insert(name.to_lowercase()) {
                        items.push(column(&name, table));
                    }
                }
            }
        }
        // After JOIN: the tables a foreign key links with the ones named, first,
        // each with its ON clause too.
        let mut related = Vec::new();
        if after_join {
            for join in joins(&scope, schema, dialect) {
                if matches(&join.table) {
                    related.push(join.table.to_lowercase());
                    items.push(Suggestion::new(join.text, SuggestionKind::Join, join.detail));
                }
            }
        }
        if !wants_table && !prefix.is_empty() {
            items.extend(functions(prefix, dialect, &text[end..]));
        }
        let mut tables: Vec<Suggestion> = Vec::new();
        for name in made.values().filter(|m| m.with) {
            if matches(&name.name) {
                tables.push(Suggestion::new(dialect.identifier(&name.name), SuggestionKind::Table, "with"));
            }
        }
        for table in &schema.tables {
            if matches(table) {
                tables.push(Suggestion::new(written(table), SuggestionKind::Table, "table"));
            }
        }
        // The related ones first, as they appear among the joins.
        tables.sort_by_key(|t| {
            related.iter().position(|r| written(r) == t.text || *r == t.text).unwrap_or(usize::MAX)
        });
        items.extend(tables);
        if !wants_table && !prefix.is_empty() {
            let functions: BTreeSet<String> = items
                .iter()
                .filter(|i| i.kind == SuggestionKind::Function)
                .map(|i| i.text.to_lowercase())
                .collect();
            for keyword in sql::keywords() {
                if matches(keyword)
                    && !functions.iter().any(|f| f.starts_with(&format!("{}(", keyword.to_lowercase())))
                {
                    items.push(Suggestion::new(
                        in_case_of(prefix, keyword),
                        SuggestionKind::Keyword,
                        "keyword",
                    ));
                }
            }
        }
    }
    items.truncate(MAX_ITEMS);
    // Nothing to add when the only offer is what's already there.
    if items.is_empty() || (items.len() == 1 && items[0].text == word) {
        return (None, wants);
    }
    (Some(Offer { replace: start..end, items }), wants)
}

/// `name` in the case the user is typing in: capitals once they've typed one.
fn in_case_of(prefix: &str, name: &str) -> String {
    if prefix.chars().any(char::is_uppercase) { name.to_uppercase() } else { name.to_lowercase() }
}

/// The statement around the cursor, untrimmed, so its tokens line up with
/// the text even while the cursor sits at its very end.
fn statement_around(text: &str, cursor: usize, dialect: Dialect) -> Range<usize> {
    let mut start = 0;
    for t in sql::tokens(text, dialect) {
        if t.kind == Kind::Punct && &text[t.range.clone()] == ";" {
            if t.range.start >= cursor {
                return start..t.range.start;
            }
            start = t.range.end;
        }
    }
    start..text.len()
}

fn is(text: &str, t: Option<&&Token>, word: &str) -> bool {
    t.is_some_and(|t| text[t.range.clone()].eq_ignore_ascii_case(word))
}

fn is_name(t: Option<&&Token>) -> bool {
    t.is_some_and(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
}

/// The `)` that closes the `(` at `open`, by index into `words`.
fn closing(text: &str, words: &[&Token], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, t) in words.iter().enumerate().skip(open) {
        match &text[t.range.clone()] {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The tables a statement names: each with the alias it's given, if any, and
/// every name and alias it goes by. WITH's and subqueries' are among them,
/// by their names.
#[derive(Default)]
struct Scope {
    tables: Vec<(String, Option<String>)>,
    /// By lowercase name or alias: the table.
    names: HashMap<String, String>,
}

impl Scope {
    fn of(text: &str, words: &[&Token]) -> Self {
        let mut scope = Scope::default();
        for i in 0..words.len() {
            let word = &text[words[i].range.clone()];
            let after_comma = word == ","
                && words[..i]
                    .iter()
                    .rev()
                    .find(|t| t.kind == Kind::Keyword)
                    .is_some_and(|k| text[k.range.clone()].eq_ignore_ascii_case("FROM"));
            let introduces = (words[i].kind == Kind::Keyword
                && ["FROM", "JOIN", "UPDATE", "INTO"].iter().any(|k| k.eq_ignore_ascii_case(word)))
                || after_comma;
            if !introduces {
                continue;
            }
            let mut next = i + 1;
            if is(text, words.get(next), "LATERAL") {
                next += 1;
            }
            // A subquery: its alias names it (see `made_tables`).
            let table = if is(text, words.get(next), "(") {
                let Some(close) = closing(text, words, next) else { continue };
                next = close + 1;
                None
            } else if is_name(words.get(next)) {
                let mut table = unquote(&text[words[next].range.clone()]);
                next += 1;
                // schema.table
                if is(text, words.get(next), ".") && is_name(words.get(next + 1)) {
                    table = format!("{table}.{}", unquote(&text[words[next + 1].range.clone()]));
                    next += 2;
                }
                Some(table)
            } else {
                continue;
            };
            if is(text, words.get(next), "AS") {
                next += 1;
            }
            let alias = words
                .get(next)
                .filter(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
                .map(|t| unquote(&text[t.range.clone()]));
            let table = match (table, &alias) {
                (Some(table), _) => table,
                (None, Some(alias)) => alias.clone(),
                (None, None) => continue,
            };
            if let Some(alias) = &alias {
                scope.names.insert(alias.to_lowercase(), table.clone());
            }
            scope.names.insert(table.to_lowercase(), table.clone());
            scope.tables.push((table, alias));
        }
        scope
    }
}

/// A table a statement makes for itself: a WITH's, or a subquery's in FROM
/// or JOIN, and the columns its SELECT gives.
struct Made {
    name: String,
    columns: Vec<(String, String)>,
    /// Named by WITH: offered as a table after FROM and JOIN.
    with: bool,
}

/// The statement's own tables, by lowercase name.
fn made_tables(text: &str, words: &[&Token], schema: &SchemaIndex) -> HashMap<String, Made> {
    let mut made = HashMap::new();
    for i in 0..words.len() {
        // WITH [RECURSIVE] name [(columns)] AS [[NOT] MATERIALIZED] (…), …
        if words[i].kind == Kind::Keyword && is(text, words.get(i), "WITH") {
            let mut j = i + 1;
            if is(text, words.get(j), "RECURSIVE") {
                j += 1;
            }
            while is_name(words.get(j)) {
                let name = unquote(&text[words[j].range.clone()]);
                j += 1;
                let mut listed = Vec::new();
                if is(text, words.get(j), "(") {
                    let Some(close) = closing(text, words, j) else { break };
                    listed = words[j + 1..close]
                        .iter()
                        .filter(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
                        .map(|t| (unquote(&text[t.range.clone()]), String::new()))
                        .collect();
                    j = close + 1;
                }
                if !is(text, words.get(j), "AS") {
                    break;
                }
                j += 1;
                while words.get(j).is_some_and(|t| t.kind == Kind::Word || t.kind == Kind::Keyword)
                    && !is(text, words.get(j), "(")
                {
                    j += 1;
                }
                let Some(close) = is(text, words.get(j), "(").then(|| closing(text, words, j)).flatten()
                else {
                    break;
                };
                let columns = if listed.is_empty() {
                    select_columns(text, &words[j + 1..close], schema)
                } else {
                    listed
                };
                made.insert(name.to_lowercase(), Made { name, columns, with: true });
                j = close + 1;
                if !is(text, words.get(j), ",") {
                    break;
                }
                j += 1;
            }
        }
        // FROM (…) alias, JOIN [LATERAL] (…) alias
        let introduces = words[i].kind == Kind::Keyword
            && (is(text, words.get(i), "FROM") || is(text, words.get(i), "JOIN"))
            || (is(text, words.get(i), ",")
                && words[..i]
                    .iter()
                    .rev()
                    .find(|t| t.kind == Kind::Keyword)
                    .is_some_and(|k| text[k.range.clone()].eq_ignore_ascii_case("FROM")));
        if introduces {
            let mut open = i + 1;
            if is(text, words.get(open), "LATERAL") {
                open += 1;
            }
            if !is(text, words.get(open), "(") {
                continue;
            }
            let Some(close) = closing(text, words, open) else { continue };
            let mut next = close + 1;
            if is(text, words.get(next), "AS") {
                next += 1;
            }
            if let Some(alias) = words.get(next).filter(|t| matches!(t.kind, Kind::Word | Kind::Quoted)) {
                let name = unquote(&text[alias.range.clone()]);
                let columns = select_columns(text, &words[open + 1..close], schema);
                made.insert(name.to_lowercase(), Made { name, columns, with: false });
            }
        }
    }
    made
}

/// The columns a query's SELECT gives, by name: what each item is called (its
/// alias, or the column it is), `*` and `t.*` as the tables they stand for.
/// Items with no name of their own (`count(*)` without an alias) are left out.
fn select_columns(text: &str, words: &[&Token], schema: &SchemaIndex) -> Vec<(String, String)> {
    let at_depth_0 = |from: usize, word: &str| {
        let mut depth = 0;
        for (i, t) in words.iter().enumerate().skip(from) {
            match &text[t.range.clone()] {
                "(" => depth += 1,
                ")" => depth -= 1,
                w if depth == 0 && w.eq_ignore_ascii_case(word) && t.kind == Kind::Keyword => return Some(i),
                _ => {}
            }
        }
        None
    };
    let Some(select) = at_depth_0(0, "SELECT") else { return Vec::new() };
    let end = ["FROM", "UNION", "INTERSECT", "EXCEPT"]
        .iter()
        .filter_map(|w| at_depth_0(select + 1, w))
        .min()
        .unwrap_or(words.len());
    let inner = Scope::of(text, words);
    let type_of = |name: &str| {
        inner
            .tables
            .iter()
            .filter_map(|(t, _)| schema.columns_of(t))
            .flatten()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map_or_else(String::new, |(_, t)| t.clone())
    };
    // The items, split at the commas outside brackets.
    let mut items: Vec<Vec<&Token>> = vec![Vec::new()];
    let mut depth = 0;
    for t in &words[select + 1..end] {
        let w = &text[t.range.clone()];
        match w {
            "(" => depth += 1,
            ")" => depth -= 1,
            "," if depth == 0 => {
                items.push(Vec::new());
                continue;
            }
            _ => {}
        }
        items.last_mut().unwrap().push(t);
    }
    let mut columns = Vec::new();
    for mut item in items {
        while item.first().is_some_and(|t| {
            ["DISTINCT", "ALL"].iter().any(|k| text[t.range.clone()].eq_ignore_ascii_case(k))
        }) {
            item.remove(0);
        }
        let word = |i: usize| &text[item[i].range.clone()];
        let n = item.len();
        if n == 0 {
            continue;
        }
        if word(n - 1) == "*" {
            // * is every table's columns; t.* is t's.
            let tables: Vec<String> = if n >= 3 && word(n - 2) == "." {
                inner.names.get(&unquote(word(n - 3)).to_lowercase()).cloned().into_iter().collect()
            } else {
                inner.tables.iter().map(|(t, _)| t.clone()).collect()
            };
            for table in tables {
                columns.extend(schema.columns_of(&table).unwrap_or_default().iter().cloned());
            }
            continue;
        }
        let last = item[n - 1];
        if !matches!(last.kind, Kind::Word | Kind::Quoted) {
            continue;
        }
        let name = unquote(&text[last.range.clone()]);
        // x AS name, or x name (after a name, a bracket or END); else a column,
        // bare or after its table. `id::text` has no name of its own.
        let before = item.get(n.wrapping_sub(2));
        let aliased = n >= 2
            && (word(n - 2).eq_ignore_ascii_case("AS")
                || word(n - 2) == ")"
                || word(n - 2).eq_ignore_ascii_case("END")
                || before.is_some_and(|t| matches!(t.kind, Kind::Word | Kind::Quoted)));
        let plain = n == 1 || (n == 3 && word(1) == ".");
        if aliased || plain {
            let type_name = if plain { type_of(&name) } else { String::new() };
            columns.push((name, type_name));
        }
    }
    columns
}

/// Inside INSERT INTO t (…: t, and the columns listed before the cursor.
fn insert_list(text: &str, words: &[&Token], start: usize) -> Option<(String, Vec<String>)> {
    let before: Vec<&&Token> = words.iter().filter(|t| t.range.end <= start).collect();
    // The innermost bracket still open at the cursor.
    let mut open = Vec::new();
    for (i, t) in before.iter().enumerate() {
        match &text[t.range.clone()] {
            "(" => open.push(i),
            ")" => {
                open.pop();
            }
            _ => {}
        }
    }
    let k = *open.last()?;
    let name = |t: &&&Token| matches!(t.kind, Kind::Word | Kind::Quoted);
    let (table, into) = match k {
        k if k >= 4
            && name(&before[k - 1])
            && &text[before[k - 2].range.clone()] == "."
            && name(&before[k - 3]) =>
        {
            (
                format!(
                    "{}.{}",
                    unquote(&text[before[k - 3].range.clone()]),
                    unquote(&text[before[k - 1].range.clone()])
                ),
                k - 4,
            )
        }
        k if k >= 2 && name(&before[k - 1]) => (unquote(&text[before[k - 1].range.clone()]), k - 2),
        _ => return None,
    };
    if !text[before[into].range.clone()].eq_ignore_ascii_case("INTO") {
        return None;
    }
    let listed = before[k + 1..]
        .iter()
        .filter(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
        .map(|t| unquote(&text[t.range.clone()]))
        .collect();
    Some((table, listed))
}

/// A table to join, with its ON clause from a foreign key.
struct Join {
    table: String,
    text: String,
    detail: String,
}

/// For each foreign key between a table the statement names and another (or
/// the same) table: that table, an alias not yet used, and the ON clause
/// joining them, as the keys pair their columns.
fn joins(scope: &Scope, schema: &SchemaIndex, dialect: Dialect) -> Vec<Join> {
    // Each is one choice: its alias only has to be free in the statement.
    let taken: BTreeSet<String> = scope.names.keys().cloned().collect();
    let written =
        |table: &str| table.split('.').map(|part| dialect.identifier(part)).collect::<Vec<_>>().join(".");
    let mut out: Vec<Join> = Vec::new();
    for (named, alias) in &scope.tables {
        let here = alias.clone().map_or_else(|| written(named), |a| dialect.identifier(&a));
        // Either way along each key; both, for a table's key to itself.
        let ways = schema.links.iter().flat_map(|link| {
            let out = link.from.eq_ignore_ascii_case(named).then_some((
                link,
                &link.to,
                &link.to_columns,
                &link.from_columns,
            ));
            let back = link.to.eq_ignore_ascii_case(named).then_some((
                link,
                &link.from,
                &link.from_columns,
                &link.to_columns,
            ));
            out.into_iter().chain(back)
        });
        for (link, other, other_columns, named_columns) in ways {
            let other_alias = alias_for(other, &taken);
            let on: Vec<String> = other_columns
                .iter()
                .zip(named_columns)
                .map(|(o, n)| {
                    format!("{other_alias}.{} = {here}.{}", dialect.identifier(o), dialect.identifier(n))
                })
                .collect();
            let text = format!("{} {other_alias} ON {}", written(other), on.join(" AND "));
            if out.iter().any(|j| j.text == text) {
                continue;
            }
            // The key's own columns: on the side it's defined on.
            let key =
                if std::ptr::eq(named_columns, &link.from_columns) { named_columns } else { other_columns };
            out.push(Join { table: other.clone(), text, detail: format!("on {}", key.join(", ")) });
        }
    }
    out
}

/// A short alias for `table`: its words' first letters (`order_items` is
/// `oi`), with a number after it when that's taken or a keyword.
fn alias_for(table: &str, taken: &BTreeSet<String>) -> String {
    let bare = table.rsplit('.').next().unwrap_or(table);
    let mut base: String =
        bare.split('_').filter_map(|w| w.chars().next()).flat_map(char::to_lowercase).collect();
    if base.is_empty() || !base.chars().next().is_some_and(char::is_alphabetic) {
        base = "t".to_owned();
    }
    let free = |a: &str| !taken.contains(a) && !sql::is_keyword(a);
    if free(&base) {
        return base;
    }
    (2..).map(|n| format!("{base}{n}")).find(|a| free(a)).unwrap()
}

/// Functions starting with `prefix`, in its case: `name()` with the cursor
/// inside, or the bare name before a `(` already there, and the few written
/// without brackets (CURRENT_DATE) as they are.
fn functions(prefix: &str, dialect: Dialect, after: &str) -> Vec<Suggestion> {
    let specific: &[&str] = match dialect {
        Dialect::Postgres => POSTGRES_FUNCTIONS,
        Dialect::Mysql => MYSQL_FUNCTIONS,
        Dialect::Sqlite => SQLITE_FUNCTIONS,
    };
    let names: BTreeSet<&str> = COMMON_FUNCTIONS.iter().chain(specific).copied().collect();
    let bracket_follows = after.starts_with('(');
    names
        .into_iter()
        .filter(|n| n.len() >= prefix.len() && n[..prefix.len()].eq_ignore_ascii_case(prefix))
        .map(|name| {
            let named = in_case_of(prefix, name);
            let detail = if AGGREGATES.contains(&name) {
                "aggregate"
            } else if WINDOWS.contains(&name) {
                "window"
            } else {
                "function"
            };
            if BARE.contains(&name) || bracket_follows {
                Suggestion::new(named, SuggestionKind::Function, detail)
            } else {
                let caret = named.len() + 1;
                Suggestion {
                    text: format!("{named}()"),
                    kind: SuggestionKind::Function,
                    detail: detail.into(),
                    caret: Some(caret),
                }
            }
        })
        .collect()
}

/// Functions every database here has.
const COMMON_FUNCTIONS: &[&str] = &[
    "abs",
    "avg",
    "coalesce",
    "count",
    "current_date",
    "current_time",
    "current_timestamp",
    "dense_rank",
    "lag",
    "lead",
    "length",
    "lower",
    "ltrim",
    "max",
    "min",
    "nullif",
    "rank",
    "replace",
    "round",
    "row_number",
    "rtrim",
    "sum",
    "trim",
    "upper",
];
const POSTGRES_FUNCTIONS: &[&str] = &[
    "age",
    "array_agg",
    "array_length",
    "ceil",
    "concat",
    "concat_ws",
    "current_user",
    "date_part",
    "date_trunc",
    "extract",
    "first_value",
    "floor",
    "gen_random_uuid",
    "generate_series",
    "greatest",
    "json_agg",
    "json_build_object",
    "jsonb_agg",
    "jsonb_build_object",
    "last_value",
    "least",
    "left",
    "localtimestamp",
    "now",
    "ntile",
    "position",
    "regexp_replace",
    "right",
    "split_part",
    "string_agg",
    "substring",
    "to_char",
    "to_date",
    "to_timestamp",
    "unnest",
];
const MYSQL_FUNCTIONS: &[&str] = &[
    "ceil",
    "concat",
    "concat_ws",
    "curdate",
    "current_user",
    "curtime",
    "date_add",
    "date_format",
    "date_sub",
    "datediff",
    "first_value",
    "floor",
    "from_unixtime",
    "greatest",
    "group_concat",
    "if",
    "ifnull",
    "json_arrayagg",
    "json_extract",
    "json_object",
    "last_value",
    "least",
    "left",
    "locate",
    "now",
    "ntile",
    "right",
    "str_to_date",
    "substring",
    "substring_index",
    "timestampdiff",
    "unix_timestamp",
    "uuid",
];
const SQLITE_FUNCTIONS: &[&str] = &[
    "date",
    "datetime",
    "group_concat",
    "ifnull",
    "iif",
    "instr",
    "json_extract",
    "json_group_array",
    "json_object",
    "julianday",
    "printf",
    "random",
    "strftime",
    "substr",
    "time",
    "total",
    "typeof",
];
const AGGREGATES: &[&str] = &[
    "array_agg",
    "avg",
    "count",
    "group_concat",
    "json_agg",
    "json_arrayagg",
    "json_group_array",
    "jsonb_agg",
    "max",
    "min",
    "string_agg",
    "sum",
    "total",
];
const WINDOWS: &[&str] =
    &["dense_rank", "first_value", "lag", "last_value", "lead", "ntile", "rank", "row_number"];
/// Written without brackets.
const BARE: &[&str] =
    &["current_date", "current_time", "current_timestamp", "current_user", "localtimestamp"];

fn unquote(name: &str) -> String {
    name.trim_matches(|c| c == '"' || c == '`').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> SchemaIndex {
        let mut s = SchemaIndex::new(vec![
            "customers".into(),
            "orders".into(),
            "order_items".into(),
            "plans".into(),
            "billing.invoices".into(),
        ])
        .with_schemas(vec![
            ("public".into(), "customers".into()),
            ("public".into(), "orders".into()),
            ("public".into(), "order_items".into()),
            ("public".into(), "plans".into()),
            ("billing".into(), "invoices".into()),
            ("billing".into(), "refunds".into()),
        ]);
        s.set_columns(
            "customers",
            vec![
                ("id".into(), "integer".into()),
                ("email".into(), "text".into()),
                ("name".into(), "text".into()),
                ("manager_id".into(), "integer".into()),
            ],
        );
        s.set_columns(
            "orders",
            vec![
                ("id".into(), "integer".into()),
                ("customer_id".into(), "integer".into()),
                ("total".into(), "numeric".into()),
            ],
        );
        s.set_columns(
            "order_items",
            vec![("order_id".into(), "integer".into()), ("sku".into(), "text".into())],
        );
        s.set_columns(
            "billing.invoices",
            vec![("id".into(), "integer".into()), ("amount".into(), "numeric".into())],
        );
        s
    }

    fn linked() -> SchemaIndex {
        let mut s = schema();
        s.add_links(vec![
            Link {
                from: "orders".into(),
                from_columns: vec!["customer_id".into()],
                to: "customers".into(),
                to_columns: vec!["id".into()],
            },
            Link {
                from: "order_items".into(),
                from_columns: vec!["order_id".into()],
                to: "orders".into(),
                to_columns: vec!["id".into()],
            },
            Link {
                from: "customers".into(),
                from_columns: vec!["manager_id".into()],
                to: "customers".into(),
                to_columns: vec!["id".into()],
            },
        ]);
        s
    }

    fn offer_with(text: &str, schema: &SchemaIndex, forced: bool, dialect: Dialect) -> Option<Offer> {
        let cursor = text.find('|').unwrap();
        let text = text.replace('|', "");
        suggest(&text, cursor, schema, forced, dialect).0
    }

    /// Suggestions at the `|` in `text`.
    fn at(text: &str) -> Vec<String> {
        texts(offer_with(text, &schema(), false, Dialect::Postgres))
    }

    fn forced(text: &str) -> Vec<String> {
        texts(offer_with(text, &schema(), true, Dialect::Postgres))
    }

    fn texts(offer: Option<Offer>) -> Vec<String> {
        offer.map(|o| o.items.into_iter().map(|s| s.text).collect()).unwrap_or_default()
    }

    /// The first few suggestions.
    fn first(text: &str, n: usize) -> Vec<String> {
        at(text).into_iter().take(n).collect()
    }

    // ---- What worked before, still working ----

    #[test]
    fn tables_after_from_and_join() {
        assert_eq!(at("select * from c|"), ["customers"]);
        assert_eq!(at("select * from customers c join p|"), ["plans"]);
        assert_eq!(at("SELECT * FROM CU|"), ["customers"], "in any case");
        assert_eq!(at("delete from p|"), ["plans"]);
        assert_eq!(at("update p|"), ["plans"]);
        assert_eq!(at("select * from customers, ord|"), ["orders", "order_items"]);
    }

    #[test]
    fn columns_after_an_alias() {
        assert_eq!(at("select o.| from orders o"), ["id", "customer_id", "total"]);
        assert_eq!(at("select c.e| from customers as c"), ["email"]);
        assert_eq!(at("select customers.| from customers"), ["id", "email", "name", "manager_id"]);
        assert_eq!(
            at("select * from orders o join customers c on o.customer_id = c.|"),
            ["id", "email", "name", "manager_id"]
        );
        assert_eq!(at("select i.| from billing.invoices i"), ["id", "amount"]);
    }

    #[test]
    fn columns_of_named_tables_then_keywords() {
        assert_eq!(at("select em| from customers"), ["email"]);
        assert_eq!(first("select * from orders where cu|", 2), ["customer_id", "current_date"]);
        assert!(at("select * from orders where cu|").contains(&"customers".to_owned()));
        assert_eq!(at("sel|"), ["select"]);
        assert_eq!(at("update customers set em|"), ["email"]);
        assert_eq!(first("select customer_id, count(*) from orders group by cu|", 1), ["customer_id"]);
        assert_eq!(at("select * from orders where total is nu|"), ["nullif()", "null", "nulls"]);
    }

    #[test]
    fn forced_offers_columns_then_tables() {
        let items = forced("select * from orders where |");
        assert_eq!(items[..3], ["id", "customer_id", "total"]);
        assert!(items.contains(&"customers".to_owned()));
        assert!(!items.contains(&"select".to_owned()), "no keywords before anything is typed");
    }

    #[test]
    fn nothing_inside_strings_or_when_already_typed() {
        assert!(at("select 'cust|' from customers").is_empty());
        assert!(at("select * from customers|").is_empty());
        assert!(at("select * -- from cu|").is_empty());
    }

    #[test]
    fn the_statement_the_cursor_is_in() {
        assert_eq!(at("select 1; select * from pl|"), ["plans"]);
        assert_eq!(at("select * from pl|; select * from customers"), ["plans"]);
    }

    #[test]
    fn unknown_columns_are_asked_for() {
        let text = "select * from plans p join customers c on true";
        let (_, wants) = suggest(text, text.len(), &schema(), false, Dialect::Postgres);
        assert_eq!(wants, ["plans"]);
        // Its own tables aren't asked for: they aren't the database's.
        let text = "with recent as (select * from plans) select * from recent";
        let (_, wants) = suggest(text, text.len(), &schema(), false, Dialect::Postgres);
        assert_eq!(wants, ["plans"]);
    }

    // ---- 2: a choice made inside a word replaces all of it ----

    #[test]
    fn a_choice_inside_a_word_replaces_the_whole_word() {
        let offer = offer_with("select * from cus|tomers c", &schema(), false, Dialect::Postgres);
        assert!(offer.is_none(), "the word is already what it would offer");
        let offer = offer_with("select * from or|dersx", &schema(), false, Dialect::Postgres).unwrap();
        assert_eq!(offer.replace, 14..21, "all of \"ordersx\"");
        let offer = offer_with("select em|ail from customers", &schema(), false, Dialect::Postgres);
        assert!(offer.is_none());
    }

    // ---- 3: INSERT's column list ----

    #[test]
    fn insert_s_column_list_offers_the_table_s_columns() {
        assert_eq!(at("insert into customers (em|"), ["email"]);
        assert_eq!(forced("insert into customers (|"), ["id", "email", "name", "manager_id"]);
        // Those listed already aren't offered again.
        assert_eq!(forced("insert into customers (id, email, |"), ["name", "manager_id"]);
        assert_eq!(forced("insert into billing.invoices (|"), ["id", "amount"]);
        assert_eq!(forced("INSERT INTO orders (customer_id, |) VALUES (1, 2)"), ["id", "total"]);
        // In VALUES, the usual: columns of the table, and the rest.
        assert!(forced("insert into orders (id) values (|").contains(&"total".to_owned()));
    }

    // ---- 4: another schema's tables ----

    #[test]
    fn a_schema_s_tables_after_its_name() {
        assert_eq!(at("select * from billing.in|"), ["invoices"]);
        assert_eq!(forced("select * from billing.|"), ["invoices", "refunds"]);
        assert_eq!(at("select * from BILLING.re|"), ["refunds"]);
        // An alias by the same name as a schema is the alias.
        assert_eq!(at("select billing.| from customers billing"), ["id", "email", "name", "manager_id"]);
    }

    // ---- 5: functions ----

    #[test]
    fn functions_with_their_brackets() {
        let offer = offer_with("select cou|", &schema(), false, Dialect::Postgres).unwrap();
        assert_eq!(offer.items[0].text, "count()");
        assert_eq!(offer.items[0].caret, Some(6), "inside the brackets");
        assert_eq!(offer.items[0].kind, SuggestionKind::Function);
        assert_eq!(offer.items[0].detail, "aggregate");
        assert_eq!(first("select coal|", 1), ["coalesce()"]);
        assert_eq!(first("SELECT COU|", 1), ["COUNT()"], "in the case typed");
        assert_eq!(first("select * from orders where id > no|", 1), ["now()"]);
        assert!(at("select row_|").contains(&"row_number()".to_owned()));
    }

    #[test]
    fn functions_written_without_brackets_and_before_one() {
        assert_eq!(first("select current_d|", 1), ["current_date"]);
        assert_eq!(first("select cou|(*) from orders", 1), ["count"], "the bracket's there already");
    }

    #[test]
    fn functions_follow_the_database() {
        let pg = texts(offer_with("select date_|", &schema(), false, Dialect::Postgres));
        assert!(pg.contains(&"date_trunc()".to_owned()) && !pg.contains(&"date_format()".to_owned()));
        let my = texts(offer_with("select date_|", &schema(), false, Dialect::Mysql));
        assert!(my.contains(&"date_format()".to_owned()) && !my.contains(&"date_trunc()".to_owned()));
        let sq = texts(offer_with("select strf|", &schema(), false, Dialect::Sqlite));
        assert_eq!(sq, ["strftime()"]);
        let sq = texts(offer_with("select group_|", &schema(), false, Dialect::Sqlite));
        assert_eq!(sq, ["group_concat()"]);
    }

    #[test]
    fn no_functions_where_a_table_goes() {
        assert_eq!(at("select * from cou|"), Vec::<String>::new());
    }

    #[test]
    fn columns_come_before_functions_and_keywords() {
        let items = at("select c| from customers");
        let column = items.iter().position(|i| i == "customers").unwrap();
        let function = items.iter().position(|i| i == "count()").unwrap();
        let keyword = items.iter().position(|i| i == "case").unwrap();
        assert!(function < column && column < keyword, "{items:?}");
        let items = at("select ma| from customers");
        assert_eq!(items[0], "manager_id", "{items:?}");
    }

    // ---- 6: WITH's and subqueries' tables ----

    #[test]
    fn a_with_s_name_and_columns() {
        assert_eq!(at("with recent as (select * from orders) select * from rec|"), ["recent"]);
        assert_eq!(
            at("with recent as (select id, total from orders) select r.| from recent r"),
            ["id", "total"]
        );
        assert_eq!(
            at("with recent as (select id, total as amount from orders) select am| from recent"),
            ["amount"]
        );
        // Its own column names, when it lists them.
        assert_eq!(at("with t (a, b) as (select id, total from orders) select t.| from t"), ["a", "b"]);
        // * stands for the columns of what it selects from.
        assert_eq!(
            at("with recent as (select * from orders) select r.| from recent r"),
            ["id", "customer_id", "total"]
        );
        // Two of them, and RECURSIVE.
        let two = "with recursive a as (select id from orders), b as (select email from customers) select b.| from a, b";
        assert_eq!(at(two), ["email"]);
    }

    #[test]
    fn a_with_s_types_come_along() {
        let offer = offer_with(
            "with recent as (select id, total from orders) select r.| from recent r",
            &schema(),
            false,
            Dialect::Postgres,
        )
        .unwrap();
        assert_eq!(offer.items[1].detail, "numeric");
    }

    #[test]
    fn a_subquery_s_columns_by_its_alias() {
        assert_eq!(at("select x.| from (select id, total from orders) x"), ["id", "total"]);
        assert_eq!(
            at("select x.| from (select o.id, count(*) as n from orders o group by o.id) as x"),
            ["id", "n"]
        );
        assert_eq!(
            at("select * from customers c join (select customer_id, sum(total) s from orders) t on t.|"),
            ["customer_id", "s"]
        );
        // Implicit aliases, and unnamed expressions left out.
        assert_eq!(at("select x.| from (select o.total t, count(*) from orders o) x"), ["t"]);
        // Its columns are offered bare too.
        assert_eq!(first("select tot| from (select id, total from orders) x", 1), ["total"]);
    }

    // ---- 9: joins from foreign keys ----

    fn joined(text: &str) -> Vec<String> {
        texts(offer_with(text, &linked(), true, Dialect::Postgres))
    }

    #[test]
    fn after_join_the_linked_tables_come_first_with_their_on_clauses() {
        let items = joined("select * from orders o join |");
        assert_eq!(
            items[..2],
            ["customers c ON c.id = o.customer_id", "order_items oi ON oi.order_id = o.id"]
        );
        // Then the tables, the linked ones first.
        assert_eq!(items[2..4], ["customers", "order_items"]);
        assert!(items.contains(&"plans".to_owned()));
        // Typing narrows them as it does tables.
        let typed = texts(offer_with("select * from orders o join cu|", &linked(), false, Dialect::Postgres));
        assert_eq!(typed, ["customers c ON c.id = o.customer_id", "customers"]);
    }

    #[test]
    fn a_join_uses_the_table_s_name_when_it_has_no_alias() {
        assert_eq!(joined("select * from orders join |")[0], "customers c ON c.id = orders.customer_id");
    }

    #[test]
    fn a_join_s_alias_is_one_not_taken() {
        let items = joined("select * from orders c join |");
        assert_eq!(items[0], "customers c2 ON c2.id = c.customer_id");
        // A table's key to itself: another alias for it.
        let items = joined("select * from customers c join |");
        assert!(items.contains(&"customers c2 ON c2.id = c.manager_id".to_owned()), "{items:?}");
        assert!(items.contains(&"customers c2 ON c2.manager_id = c.id".to_owned()), "{items:?}");
    }

    #[test]
    fn a_join_after_two_tables_links_with_either() {
        let items = joined("select * from customers c join orders o on o.customer_id = c.id join |");
        assert!(items.contains(&"order_items oi ON oi.order_id = o.id".to_owned()), "{items:?}");
    }

    #[test]
    fn a_join_s_detail_says_the_key() {
        let offer = offer_with("select * from orders o join |", &linked(), true, Dialect::Postgres).unwrap();
        assert_eq!(offer.items[0].kind, SuggestionKind::Join);
        assert_eq!(offer.items[0].detail, "on customer_id");
    }

    #[test]
    fn no_joins_without_known_keys_or_outside_join() {
        assert_eq!(forced("select * from orders o join |")[0], "customers");
        assert!(!joined("select * from orders o, |").iter().any(|i| i.contains(" ON ")));
    }

    #[test]
    fn a_join_quotes_names_that_need_it() {
        let mut s = SchemaIndex::new(vec!["Order".into(), "line".into()]);
        s.add_links(vec![Link {
            from: "line".into(),
            from_columns: vec!["OrderId".into()],
            to: "Order".into(),
            to_columns: vec!["Id".into()],
        }]);
        let items = texts(offer_with("select * from line l join |", &s, true, Dialect::Postgres));
        assert_eq!(items[0], "\"Order\" o ON o.\"Id\" = l.\"OrderId\"");
    }

    #[test]
    fn aliases_are_the_words_first_letters() {
        let none = BTreeSet::new();
        assert_eq!(alias_for("order_items", &none), "oi");
        assert_eq!(alias_for("billing.invoice_lines", &none), "il");
        assert_eq!(alias_for("customers", &BTreeSet::from(["c".to_owned()])), "c2");
        // Not a keyword: "on", "as", "or" and the like.
        assert_eq!(alias_for("order_numbers", &none), "on2");
    }

    #[test]
    fn the_index_s_version_moves_as_columns_and_keys_arrive() {
        let mut s = SchemaIndex::new(vec!["a".into()]);
        let before = s.version();
        s.set_columns("a", vec![("x".into(), "int".into())]);
        assert!(s.version() > before);
        let after = s.version();
        s.add_links(Vec::new());
        assert!(s.version() > after);
    }
}
