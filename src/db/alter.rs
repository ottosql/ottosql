//! Changes to a table's structure (WS-9 step 2), staged in the structure view
//! as cell edits are in the grid: columns added, renamed, given a new type,
//! made NULL or NOT NULL, given a default or dropped; indexes added or
//! dropped; triggers dropped. Nothing here touches the database: it turns the
//! staged changes into the statements each database needs, says which ones
//! can't run as they are, and shows the DDL as it will read after Commit.
//!
//! PostgreSQL changes everything in place, dropping and recreating the views
//! and UPDATE OF triggers that stop a column's type changing. MySQL's MODIFY
//! restates the whole column, so its definition is edited from SHOW CREATE
//! TABLE's line and keeps everything else on it. SQLite can't change a
//! column's type, NULL or default in place, nor drop a column with a key,
//! index or check on it: there the table is rebuilt from its CREATE TABLE as
//! written, edited, so its comments stay.

use std::collections::{BTreeMap, BTreeSet};

use super::browse::{Dialect, TableRef};
use super::can::Can;
use super::structure::{Check, ColumnDef, ForeignKey, Index, IndexKind, Item, Structure};
use crate::editor::sql::{self, Kind, Token};

/// A column as a change names it: one the table has, by its name before any
/// rename, or one being added.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ColumnRef {
    Existing(String),
    Added(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewColumn {
    pub id: u64,
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
    /// As SQL.
    pub default: Option<String>,
    /// PostgreSQL and MySQL.
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewIndex {
    pub id: u64,
    /// Empty: named after the table and its columns.
    pub name: String,
    pub columns: Vec<ColumnRef>,
    /// Columns sorted backwards (DESC).
    pub descending: BTreeSet<ColumnRef>,
    pub unique: bool,
    /// "gin", "HASH": how it's built, where not the database's usual (btree).
    pub method: Option<String>,
    /// The rows it covers, when not all (PostgreSQL and SQLite), naming
    /// columns as they'll be named after the changes.
    pub condition: Option<String>,
    /// The index it takes the place of, by name: a change to one, staged as
    /// that one dropped and this one built.
    pub replaces: Option<String>,
    /// A unique key (a UNIQUE constraint), not an index: changed through its
    /// table (PostgreSQL's ALTER TABLE … DROP CONSTRAINT, ADD CONSTRAINT), and
    /// with no method, condition or descending column (2026-12-11).
    pub key: bool,
    /// Other tables' foreign keys pointing at the key it replaces, dropped
    /// first in the same commit: nothing unique is left for them to point at.
    pub drops_first: Vec<ForeignRef>,
}

/// Another table's foreign key, dropped along with the key it points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignRef {
    pub table: TableRef,
    pub name: String,
    /// Its table as the tables list names it.
    pub label: String,
}

/// A foreign key being added.
#[derive(Clone, Debug, PartialEq)]
pub struct NewKey {
    pub id: u64,
    /// Empty: named after the table and its columns.
    pub name: String,
    pub columns: Vec<ColumnRef>,
    pub target: TableRef,
    /// The target as the tables list names it.
    pub target_label: String,
    pub target_columns: Vec<String>,
    /// The target columns' types, to check against the columns' own.
    pub target_types: Vec<String>,
    pub on_update: String,
    pub on_delete: String,
    /// The key it takes the place of, by [`key_id`]: a change to one.
    pub replaces: Option<String>,
}

/// A check being added.
#[derive(Clone, Debug, PartialEq)]
pub struct NewCheck {
    pub id: u64,
    /// Empty: named after the table and the first column it names.
    pub name: String,
    /// As SQL, naming columns as they'll be named after the changes.
    pub expression: String,
    /// The check it takes the place of, by [`check_id`]: a change to one.
    pub replaces: Option<String>,
}

/// A table being made (2026-12-12, design/new-table): its columns, indexes,
/// keys and checks are the [`Alter`]'s `added`, `new_indexes`, `new_keys` and
/// `new_checks`, on a structure with nothing in it; this is the rest of what
/// its CREATE TABLE needs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewTable {
    /// Empty until it's typed: Commit waits for it.
    pub name: String,
    /// The primary key's columns, in order.
    pub primary: Vec<u64>,
    /// The column the database numbers by itself (the `id` it starts with), while it
    /// can: see [`Alter::numbered`].
    pub numbered: Option<u64>,
}

/// What happens to a row pointing at one that's updated or deleted.
pub const RULES: [&str; 5] = ["NO ACTION", "RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"];

/// One staged change, to take back on its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Change {
    Added(u64),
    Renamed(String),
    Retyped(String),
    Nullable(String),
    Default(String),
    Comment(String),
    Moved(ColumnRef),
    Dropped(String),
    NewIndex(u64),
    DroppedIndex(String),
    DroppedTrigger(String),
    NewKey(u64),
    DroppedKey(String),
    NewCheck(u64),
    DroppedCheck(String),
}

/// The schema changes staged on one table. Existing columns are named as the
/// table has them now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Alter {
    pub added: Vec<NewColumn>,
    pub renamed: BTreeMap<String, String>,
    pub retyped: BTreeMap<String, String>,
    pub nullable: BTreeMap<String, bool>,
    /// `None`: drop the default.
    pub defaults: BTreeMap<String, Option<String>>,
    /// `None`: remove the comment (PostgreSQL and MySQL).
    pub comments: BTreeMap<String, Option<String>>,
    /// Every column in its new order, once one has moved (MySQL and SQLite).
    pub order: Vec<ColumnRef>,
    /// The columns moved.
    pub moved: BTreeSet<ColumnRef>,
    pub dropped: BTreeSet<String>,
    pub new_indexes: Vec<NewIndex>,
    pub dropped_indexes: BTreeSet<String>,
    /// Other tables' foreign keys dropped before a unique key that's dropped,
    /// by the key's name.
    pub drops_first: BTreeMap<String, Vec<ForeignRef>>,
    pub dropped_triggers: BTreeSet<String>,
    pub new_keys: Vec<NewKey>,
    /// Foreign keys dropped, by [`key_id`].
    pub dropped_keys: BTreeSet<String>,
    pub new_checks: Vec<NewCheck>,
    /// Checks dropped, by [`check_id`].
    pub dropped_checks: BTreeSet<String>,
    /// A table that doesn't exist yet: Commit creates it.
    pub create: Option<NewTable>,
    next_id: u64,
}

/// A foreign key's handle: its name, or (SQLite's unnamed ones) its columns and target.
pub fn key_id(k: &ForeignKey) -> String {
    k.name.clone().unwrap_or_else(|| format!("({}) → {}", k.columns.join(", "), k.target_label))
}

/// A check's handle: its name, or (SQLite's unnamed ones) its expression.
pub fn check_id(c: &Check) -> String {
    c.name.clone().unwrap_or_else(|| c.expression.clone())
}

impl Alter {
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// A new table counts once, however much is in it.
    pub fn count(&self) -> usize {
        if self.create.is_some() {
            return 1;
        }
        self.added.len()
            + self.renamed.len()
            + self.retyped.len()
            + self.nullable.len()
            + self.defaults.len()
            + self.comments.len()
            + self.moved.len()
            + self.dropped.len()
            + self.new_indexes.len()
            + self.dropped_indexes.len()
            + self.dropped_triggers.len()
            + self.new_keys.len()
            + self.dropped_keys.len()
            + self.new_checks.len()
            + self.dropped_checks.len()
            - self.changes_in_place()
    }

    /// Indexes, keys and checks changed: each is a drop and an add, counted once.
    pub fn changes_in_place(&self) -> usize {
        self.new_indexes.iter().filter(|i| i.replaces.is_some()).count()
            + self.new_keys.iter().filter(|k| k.replaces.is_some()).count()
            + self.new_checks.iter().filter(|c| c.replaces.is_some()).count()
    }

    /// Other tables changed with this one: their keys pointing at a unique key
    /// here that goes, or changes, are dropped first.
    pub fn other_tables(&self) -> impl Iterator<Item = &TableRef> {
        self.drops_first
            .iter()
            .filter(|(name, _)| self.dropped_indexes.contains(*name))
            .flat_map(|(_, refs)| refs)
            .chain(self.new_indexes.iter().flat_map(|i| &i.drops_first))
            .map(|r| &r.table)
    }

    /// An id for a new column, index, key or check.
    pub fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// A new table's column the database numbers by itself, while it can: an
    /// integer column, PostgreSQL's identity; MySQL's AUTO_INCREMENT, which has to
    /// lead the primary key; SQLite's rowid, which is the one INTEGER PRIMARY KEY.
    pub fn numbered(&self, d: Dialect) -> Option<u64> {
        let new = self.create.as_ref()?;
        let id = new.numbered?;
        let c = self.added.iter().find(|c| c.id == id)?;
        let fits = match d {
            Dialect::Postgres => kind_of(&c.type_name) == TypeKind::Int,
            Dialect::Mysql => kind_of(&c.type_name) == TypeKind::Int && new.primary.first() == Some(&id),
            Dialect::Sqlite => c.type_name.trim().eq_ignore_ascii_case("integer") && new.primary == [id],
        };
        fits.then_some(id)
    }

    /// Whether a new table's column is in its primary key.
    pub fn in_primary(&self, id: u64) -> bool {
        self.create.as_ref().is_some_and(|t| t.primary.contains(&id))
    }

    /// Takes back one change. A column added and then taken back takes its
    /// place in new indexes and keys with it; a moved one goes back where it was.
    pub fn take_back(&mut self, change: &Change, s: &Structure) {
        match change {
            Change::Added(id) => {
                let gone = ColumnRef::Added(*id);
                self.added.retain(|c| c.id != *id);
                if let Some(new) = &mut self.create {
                    new.primary.retain(|c| c != id);
                    if new.numbered == Some(*id) {
                        new.numbered = None;
                    }
                }
                for index in &mut self.new_indexes {
                    index.columns.retain(|c| *c != gone);
                }
                self.new_indexes.retain(|i| !i.columns.is_empty());
                self.new_keys.retain(|k| !k.columns.contains(&gone));
                self.order.retain(|c| *c != gone);
                self.moved.remove(&gone);
                self.settle_order(s);
            }
            Change::Renamed(c) => {
                self.renamed.remove(c);
            }
            Change::Retyped(c) => {
                self.retyped.remove(c);
            }
            Change::Nullable(c) => {
                self.nullable.remove(c);
            }
            Change::Default(c) => {
                self.defaults.remove(c);
            }
            Change::Comment(c) => {
                self.comments.remove(c);
            }
            Change::Moved(c) => self.put_back(c, s),
            Change::Dropped(c) => {
                self.dropped.remove(c);
            }
            Change::NewIndex(id) => {
                if let Some(old) =
                    self.new_indexes.iter().find(|i| i.id == *id).and_then(|i| i.replaces.clone())
                {
                    self.dropped_indexes.remove(&old);
                }
                self.new_indexes.retain(|i| i.id != *id);
            }
            Change::DroppedIndex(name) => {
                self.dropped_indexes.remove(name);
                self.drops_first.remove(name);
                self.new_indexes.retain(|i| i.replaces.as_ref() != Some(name));
            }
            Change::DroppedTrigger(name) => {
                self.dropped_triggers.remove(name);
            }
            Change::NewKey(id) => {
                if let Some(old) = self.new_keys.iter().find(|k| k.id == *id).and_then(|k| k.replaces.clone())
                {
                    self.dropped_keys.remove(&old);
                }
                self.new_keys.retain(|k| k.id != *id);
            }
            Change::DroppedKey(key) => {
                self.dropped_keys.remove(key);
                self.new_keys.retain(|k| k.replaces.as_ref() != Some(key));
            }
            Change::NewCheck(id) => {
                if let Some(old) =
                    self.new_checks.iter().find(|c| c.id == *id).and_then(|c| c.replaces.clone())
                {
                    self.dropped_checks.remove(&old);
                }
                self.new_checks.retain(|c| c.id != *id);
            }
            Change::DroppedCheck(key) => {
                self.dropped_checks.remove(key);
                self.new_checks.retain(|c| c.replaces.as_ref() != Some(key));
            }
        }
    }

    /// A column's name once the changes are made.
    pub fn name_of(&self, column: &ColumnRef) -> String {
        match column {
            ColumnRef::Existing(name) => self.renamed.get(name).unwrap_or(name).clone(),
            ColumnRef::Added(id) => {
                self.added.iter().find(|c| c.id == *id).map_or_else(String::new, |c| c.name.clone())
            }
        }
    }

    /// Every column, existing and new, in the order they'll have.
    pub fn columns_in_order(&self, s: &Structure) -> Vec<ColumnRef> {
        let natural = natural_order(self, s);
        if self.order.is_empty() {
            return natural;
        }
        let mut order: Vec<ColumnRef> = self.order.iter().filter(|c| natural.contains(c)).cloned().collect();
        order.extend(natural.into_iter().filter(|c| !self.order.contains(c)));
        order
    }

    /// Moves a column to `to` in the order (MySQL and SQLite).
    pub fn move_column(&mut self, s: &Structure, column: &ColumnRef, to: usize) {
        let mut order = self.columns_in_order(s);
        let Some(from) = order.iter().position(|c| c == column) else { return };
        let column = order.remove(from);
        order.insert(to.min(order.len()), column.clone());
        self.order = order;
        self.moved.insert(column);
        self.settle_order(s);
    }

    /// Puts a moved column back after the one it followed.
    fn put_back(&mut self, column: &ColumnRef, s: &Structure) {
        let natural = natural_order(self, s);
        let mut order = self.columns_in_order(s);
        order.retain(|c| c != column);
        let before =
            natural.iter().position(|c| c == column).and_then(|i| i.checked_sub(1)).map(|i| &natural[i]);
        let at = before.and_then(|b| order.iter().position(|c| c == b)).map_or(0, |i| i + 1);
        order.insert(at, column.clone());
        self.order = order;
        self.moved.remove(column);
        self.settle_order(s);
    }

    /// An order that's back to how it was is no order at all.
    fn settle_order(&mut self, s: &Structure) {
        if self.order.is_empty() {
            return;
        }
        if self.columns_in_order(s) == natural_order(self, s) || self.moved.is_empty() {
            self.order.clear();
            self.moved.clear();
        }
    }

    /// Names taken on the table once the changes are made, but for `except`'s own.
    fn names_in_use(&self, s: &Structure, except: u64) -> Vec<String> {
        let mut names: Vec<String> = s
            .indexes
            .iter()
            .filter(|i| !self.dropped_indexes.contains(&i.name))
            .map(|i| i.name.clone())
            .collect();
        names.extend(
            s.foreign_keys
                .iter()
                .filter(|k| !self.dropped_keys.contains(&key_id(k)))
                .filter_map(|k| k.name.clone()),
        );
        names.extend(
            s.checks
                .iter()
                .filter(|c| !self.dropped_checks.contains(&check_id(c)))
                .filter_map(|c| c.name.clone()),
        );
        names.extend(
            self.new_indexes.iter().filter(|i| i.id != except && !i.name.is_empty()).map(|i| i.name.clone()),
        );
        names.extend(
            self.new_keys.iter().filter(|k| k.id != except && !k.name.is_empty()).map(|k| k.name.clone()),
        );
        names.extend(
            self.new_checks.iter().filter(|c| c.id != except && !c.name.is_empty()).map(|c| c.name.clone()),
        );
        names
    }

    /// The first of base, base1, base2… not taken, as PostgreSQL names things;
    /// cut to the 63 bytes PostgreSQL keeps (MySQL keeps 64).
    fn unused(&self, base: String, s: &Structure, except: u64) -> String {
        let used = self.names_in_use(s, except);
        let base: String = base.chars().take(60).collect();
        (0..)
            .map(|n| if n == 0 { base.clone() } else { format!("{base}{n}") })
            .find(|name| !used.iter().any(|u| u.eq_ignore_ascii_case(name)))
            .unwrap()
    }

    /// A new index's name: the one typed, or the table's and its columns'.
    pub fn index_name(&self, index: &NewIndex, table: &str, s: &Structure) -> String {
        if !index.name.is_empty() {
            return index.name.clone();
        }
        let columns: Vec<String> = index.columns.iter().map(|c| self.name_of(c)).collect();
        let kind = if index.unique { "key" } else { "idx" };
        self.unused(format!("{table}_{}_{kind}", columns.join("_")), s, index.id)
    }

    /// A new foreign key's name: the one typed, or the table's and its columns'.
    pub fn key_name(&self, key: &NewKey, table: &str, s: &Structure) -> String {
        if !key.name.is_empty() {
            return key.name.clone();
        }
        let columns: Vec<String> = key.columns.iter().map(|c| self.name_of(c)).collect();
        self.unused(format!("{table}_{}_fkey", columns.join("_")), s, key.id)
    }

    /// A new check's name: the one typed, or the table's and the first column it names.
    pub fn check_name(&self, check: &NewCheck, table: &str, s: &Structure) -> String {
        if !check.name.is_empty() {
            return check.name.clone();
        }
        let names: Vec<String> = self.columns_in_order(s).iter().map(|c| self.name_of(c)).collect();
        let first = sql::tokens(&check.expression, Dialect::Postgres)
            .iter()
            .map(|t| unquote(&check.expression[t.range.clone()]))
            .find(|w| names.iter().any(|n| n.eq_ignore_ascii_case(w)));
        self.unused(format!("{table}_{}_check", first.as_deref().unwrap_or("new")), s, check.id)
    }

    /// Renames of columns that stay.
    fn live_renames(&self) -> BTreeMap<String, String> {
        self.renamed
            .iter()
            .filter(|(c, _)| !self.dropped.contains(*c))
            .map(|(a, b)| (a.clone(), b.clone()))
            .collect()
    }
}

/// The columns as the table has them, then the new ones as added.
fn natural_order(a: &Alter, s: &Structure) -> Vec<ColumnRef> {
    s.columns
        .iter()
        .map(|c| ColumnRef::Existing(c.name.clone()))
        .chain(a.added.iter().map(|c| ColumnRef::Added(c.id)))
        .collect()
}

// ---------- Types ----------

/// What a type holds, roughly: enough to know when a change needs a cast,
/// and what to check the rows for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeKind {
    /// With its length limit, if any: varchar(20).
    Text(Option<u32>),
    Int,
    Number,
    Time,
    Json,
    Bool,
    Other,
}

pub fn kind_of(type_name: &str) -> TypeKind {
    let t = type_name.trim().to_ascii_lowercase();
    let base = t.split(['(', ' ', '[']).next().unwrap_or("");
    let length = || {
        let inner = t.split_once('(')?.1.split_once(')')?.0;
        inner.trim().parse::<u32>().ok()
    };
    match base {
        "varchar" | "char" | "character" | "nvarchar" | "nchar" | "bpchar" => {
            if t.starts_with("character varying") || base != "character" || t.contains('(') {
                TypeKind::Text(length())
            } else {
                TypeKind::Text(Some(1))
            }
        }
        "text" | "mediumtext" | "longtext" | "tinytext" | "clob" | "citext" | "string" | "name" => {
            TypeKind::Text(None)
        }
        "smallint" | "integer" | "int" | "bigint" | "tinyint" | "mediumint" | "int2" | "int4" | "int8"
        | "serial" | "bigserial" | "smallserial" => {
            if t.starts_with("tinyint(1)") {
                TypeKind::Bool
            } else {
                TypeKind::Int
            }
        }
        "numeric" | "decimal" | "real" | "double" | "float" | "float4" | "float8" | "money" => {
            TypeKind::Number
        }
        "date" | "datetime" | "timestamp" | "time" | "timestamptz" | "timetz" | "interval" | "year" => {
            TypeKind::Time
        }
        "json" | "jsonb" => TypeKind::Json,
        "boolean" | "bool" => TypeKind::Bool,
        _ => TypeKind::Other,
    }
}

/// Whether PostgreSQL needs `USING col::type` to change `from` to `to`: when
/// what they hold differs, except into text (every type casts to text by
/// itself, and an explicit cast to varchar(n) would cut values short).
fn needs_using(from: &str, to: &str) -> bool {
    let (a, b) = (kind_of(from), kind_of(to));
    let same = |x: TypeKind, y: TypeKind| {
        matches!((x, y), (TypeKind::Text(_), TypeKind::Text(_)))
            || matches!((x, y), (TypeKind::Int | TypeKind::Number, TypeKind::Int | TypeKind::Number))
            || x == y
    };
    !matches!(b, TypeKind::Text(_)) && !same(a, b)
}

// ---------- Editing SQL text ----------

/// What changes about one column definition; each `None` leaves that part be.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColumnEdit<'a> {
    pub name: Option<&'a str>,
    pub type_name: Option<&'a str>,
    pub nullable: Option<bool>,
    pub default: Option<Option<&'a str>>,
    /// MySQL's `COMMENT '…'` on the column.
    pub comment: Option<Option<&'a str>>,
}

/// Words that end a column's type and start what follows it. MySQL's COLLATE
/// and CHARACTER SET belong to the type; elsewhere COLLATE follows it.
fn ends_type(word: &str, d: Dialect) -> bool {
    const WORDS: [&str; 20] = [
        "CONSTRAINT",
        "PRIMARY",
        "NOT",
        "NULL",
        "UNIQUE",
        "CHECK",
        "DEFAULT",
        "REFERENCES",
        "GENERATED",
        "AS",
        "AUTO_INCREMENT",
        "AUTOINCREMENT",
        "COMMENT",
        "ON",
        "INVISIBLE",
        "VISIBLE",
        "STORAGE",
        "COLUMN_FORMAT",
        "SRID",
        "KEY",
    ];
    let upper = word.to_ascii_uppercase();
    let collate_ends_it = match d {
        Dialect::Mysql => false,
        Dialect::Postgres | Dialect::Sqlite => true,
    };
    WORDS.contains(&upper.as_str()) || (upper == "COLLATE" && collate_ends_it)
}

/// Words that end a default's expression.
fn ends_default(word: &str) -> bool {
    const WORDS: [&str; 14] = [
        "CONSTRAINT",
        "PRIMARY",
        "NOT",
        "NULL",
        "UNIQUE",
        "CHECK",
        "REFERENCES",
        "GENERATED",
        "COLLATE",
        "COMMENT",
        "AUTO_INCREMENT",
        "ON",
        "INVISIBLE",
        "VISIBLE",
    ];
    WORDS.contains(&word.to_ascii_uppercase().as_str())
}

fn significant(t: &Token) -> bool {
    !matches!(t.kind, Kind::Space | Kind::Comment)
}

fn is_word(t: &Token) -> bool {
    matches!(t.kind, Kind::Word | Kind::Keyword)
}

/// A name written as the original was: quoted if it was, or if it must be.
fn written_like(original: &str, name: &str, d: Dialect) -> String {
    let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !sql::is_keyword(name);
    let folds = d.folds_bare_names() && name.chars().any(|c| c.is_ascii_uppercase());
    let quoted = matches!(original.as_bytes().first(), Some(b'"' | b'`' | b'['));
    if quoted || !plain || folds { d.quote(name) } else { name.to_owned() }
}

/// A name without its quotes.
pub(crate) fn unquote(name: &str) -> String {
    let inner = match name.as_bytes().first() {
        Some(b'"' | b'`') if name.len() >= 2 => &name[1..name.len() - 1],
        Some(b'[') => name.trim_start_matches('[').trim_end_matches(']'),
        _ => return name.to_owned(),
    };
    inner.replace("\"\"", "\"").replace("``", "`")
}

/// Where the bracket at token `open` closes, as a token index.
fn matching(sql: &str, tokens: &[Token], open: usize) -> usize {
    let mut depth = 0;
    for (i, t) in tokens.iter().enumerate().skip(open) {
        match &sql[t.range.clone()] {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    tokens.len() - 1
}

/// Edits one column definition (`name type constraints…`, no trailing comma),
/// keeping everything it doesn't change as written.
pub fn edit_column_def(def: &str, d: Dialect, edit: &ColumnEdit<'_>) -> String {
    let tokens = sql::tokens(def, d);
    let sig: Vec<usize> = (0..tokens.len()).filter(|&i| significant(&tokens[i])).collect();
    let Some(&name_at) = sig.first() else { return def.to_owned() };
    let word = |i: usize| &def[tokens[i].range.clone()];
    // The type: from after the name to the last token before a constraint word.
    let mut type_end = tokens[name_at].range.end;
    let mut k = 1;
    while k < sig.len() {
        let i = sig[k];
        if is_word(&tokens[i]) && ends_type(word(i), d) {
            break;
        }
        if word(i) == "(" {
            let close = matching(def, &tokens, i);
            type_end = tokens[close].range.end;
            k = sig.iter().position(|&j| j > close).unwrap_or(sig.len());
            continue;
        }
        type_end = tokens[i].range.end;
        k += 1;
    }
    let type_start = sig.get(1).map(|&i| tokens[i].range.start).filter(|&s| s < type_end);

    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    if let Some(name) = edit.name {
        edits.push((tokens[name_at].range.clone(), written_like(word(name_at), name, d)));
    }
    if let Some(type_name) = edit.type_name {
        match type_start {
            Some(start) => edits.push((start..type_end, type_name.to_owned())),
            None => edits.push((type_end..type_end, format!(" {type_name}"))),
        }
    }
    // Constraints after the type, at the top level.
    let rest: Vec<usize> = sig.iter().copied().filter(|&i| tokens[i].range.start >= type_end).collect();
    let upper = |i: usize| word(i).to_ascii_uppercase();
    let not_null = rest.windows(2).find(|w| upper(w[0]) == "NOT" && upper(w[1]) == "NULL");
    let default_at = rest.iter().position(|&i| upper(i) == "DEFAULT");
    // The default's value: one term, then on until a word that ends it.
    let default_span = default_at.and_then(|at| {
        let first = *rest.get(at + 1)?;
        let mut end = first;
        let mut j = at + 1;
        while j < rest.len() {
            let i = rest[j];
            if j > at + 1 && is_word(&tokens[i]) && ends_default(word(i)) {
                break;
            }
            if word(i) == "(" {
                let close = matching(def, &tokens, i);
                end = close;
                j = rest.iter().position(|&x| x > close).unwrap_or(rest.len());
                continue;
            }
            end = i;
            j += 1;
        }
        Some((rest[at], first, end))
    });
    // Before a token: the spaces between it and what precedes it, too.
    let with_space = |i: usize| {
        let start = tokens[i].range.start;
        let before = def[..start].trim_end_matches([' ', '\t']).len();
        before..start
    };
    let mut insert_after_type = String::new();
    match edit.default {
        Some(Some(value)) => match default_span {
            Some((_, first, last)) => {
                edits.push((tokens[first].range.start..tokens[last].range.end, value.to_owned()))
            }
            None => insert_after_type.push_str(&format!(" DEFAULT {value}")),
        },
        Some(None) => {
            if let Some((at, _, last)) = default_span {
                let start = with_space(at).start;
                edits.push((start..tokens[last].range.end, String::new()));
            }
        }
        None => {}
    }
    match edit.nullable {
        Some(true) => {
            if let Some(w) = not_null {
                edits.push((with_space(w[0]).start..tokens[w[1]].range.end, String::new()));
            }
        }
        Some(false) if not_null.is_none() => {
            // A bare NULL says the same as nothing; it becomes NOT NULL.
            let bare = rest.iter().enumerate().find(|(n, i)| {
                upper(**i) == "NULL" && (*n == 0 || !matches!(upper(rest[n - 1]).as_str(), "NOT" | "DEFAULT"))
            });
            match bare {
                Some((_, &i)) => edits.push((tokens[i].range.clone(), "NOT NULL".into())),
                None => insert_after_type.push_str(" NOT NULL"),
            }
        }
        _ => {}
    }
    if !insert_after_type.is_empty() {
        edits.push((type_end..type_end, insert_after_type));
    }
    // MySQL's COMMENT and its string: replaced, removed, or added at the end.
    if let Some(comment) = edit.comment {
        let at = rest.windows(2).find(|w| upper(w[0]) == "COMMENT" && tokens[w[1]].kind == Kind::Str);
        let literal = comment.map(|text| format!("'{}'", text.replace('\'', "''")));
        match (at, literal) {
            (Some(w), Some(text)) => edits.push((tokens[w[1]].range.clone(), text)),
            (Some(w), None) => edits.push((with_space(w[0]).start..tokens[w[1]].range.end, String::new())),
            (None, Some(text)) => edits.push((def.len()..def.len(), format!(" COMMENT {text}"))),
            (None, None) => {}
        }
    }
    apply_edits(def, edits)
}

fn apply_edits(text: &str, mut edits: Vec<(std::ops::Range<usize>, String)>) -> String {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(text.len() + 32);
    let mut at = 0;
    for (range, with) in edits {
        if range.start < at {
            continue;
        }
        out.push_str(&text[at..range.start]);
        out.push_str(&with);
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

/// Renames columns wherever `sql` names them: bare, quoted, or qualified by
/// NEW, OLD or the table itself. A REFERENCES clause names another table's
/// columns, so it's left alone.
pub fn rename_identifiers(sql: &str, d: Dialect, table: &str, renames: &BTreeMap<String, String>) -> String {
    if renames.is_empty() {
        return sql.to_owned();
    }
    let tokens = sql::tokens(sql, d);
    let sig: Vec<usize> = (0..tokens.len()).filter(|&i| significant(&tokens[i])).collect();
    let text = |i: usize| &sql[tokens[i].range.clone()];
    let mut edits = Vec::new();
    let mut k = 0;
    while k < sig.len() {
        let i = sig[k];
        if text(i).eq_ignore_ascii_case("REFERENCES") {
            // Its table, and the bracketed columns after it.
            let mut j = k + 1;
            while j < sig.len()
                && (text(sig[j]) == "."
                    || matches!(tokens[sig[j]].kind, Kind::Quoted | Kind::Word | Kind::Keyword))
            {
                j += 1;
            }
            if j < sig.len() && text(sig[j]) == "(" {
                let close = matching(sql, &tokens, sig[j]);
                j = sig.iter().position(|&x| x > close).unwrap_or(sig.len());
            }
            k = j;
            continue;
        }
        if matches!(tokens[i].kind, Kind::Word | Kind::Keyword | Kind::Quoted) {
            let name = unquote(text(i));
            let qualified_by = (k >= 2 && text(sig[k - 1]) == ".").then(|| unquote(text(sig[k - 2])));
            let ours = qualified_by.as_deref().is_none_or(|q| {
                q.eq_ignore_ascii_case("NEW")
                    || q.eq_ignore_ascii_case("OLD")
                    || q.eq_ignore_ascii_case(table)
            });
            // Not a function's name, nor the qualifier itself.
            let next = sig.get(k + 1).map(|&n| text(n));
            if ours
                && next != Some(".")
                && next != Some("(")
                && let Some((_, to)) = renames.iter().find(|(from, _)| from.eq_ignore_ascii_case(&name))
            {
                edits.push((tokens[i].range.clone(), written_like(text(i), to, d)));
            }
        }
        k += 1;
    }
    apply_edits(sql, edits)
}

// ---------- Plans ----------

/// What a statement does, for its badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    Add,
    Rename,
    Type,
    Null,
    Default,
    Drop,
    Create,
    Rebuild,
    Comment,
    Move,
    /// A table emptied (WS-11).
    Truncate,
    /// An index, key or check changed in one statement.
    Change,
}

impl Badge {
    pub fn label(self) -> &'static str {
        match self {
            Badge::Add => "ADD",
            Badge::Rename => "RENAME",
            Badge::Type => "TYPE",
            Badge::Null => "NULL",
            Badge::Default => "DEFAULT",
            Badge::Drop => "DROP",
            Badge::Create => "CREATE",
            Badge::Rebuild => "REBUILD",
            Badge::Comment => "COMMENT",
            Badge::Move => "MOVE",
            Badge::Truncate => "TRUNCATE",
            Badge::Change => "CHANGE",
        }
    }
}

/// One step of a plan: how it reads, what runs, and the change it makes.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub badge: Badge,
    pub preview: String,
    pub run: Vec<String>,
    /// None for a SQLite rebuild, which makes them all.
    pub change: Option<Change>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub steps: Vec<Step>,
    /// SQLite rebuilds the table: foreign keys go off around it and are
    /// checked before COMMIT.
    pub rebuild: bool,
}

impl Plan {
    pub fn statements(&self) -> impl Iterator<Item = &String> {
        self.steps.iter().flat_map(|s| &s.run)
    }
}

fn step(badge: Badge, sql: String, change: Change) -> Step {
    Step { badge, preview: format!("{sql};"), run: vec![sql], change: Some(change) }
}

/// The statements that make the staged changes, in an order that works:
/// triggers and indexes dropped first, columns added, renamed and changed,
/// new indexes built, and dropped columns last.
pub fn plan(a: &Alter, d: Dialect, table: &TableRef, s: &Structure) -> Result<Plan, String> {
    if let Some(new) = &a.create {
        return Ok(create_plan(a, new, d, table, s));
    }
    match d {
        Dialect::Sqlite if sqlite_rebuilds(a, s) => {
            return sqlite_rebuild(a, table, s);
        }
        Dialect::Postgres | Dialect::Mysql | Dialect::Sqlite => {}
    }
    let t = d.qualified(table);
    let q = |n: &str| d.quote(n);
    let mut steps = Vec::new();
    for name in &a.dropped_triggers {
        let sql = match d {
            Dialect::Postgres => format!("DROP TRIGGER {} ON {t}", q(name)),
            Dialect::Mysql => format!("DROP TRIGGER {}", d.in_schema(table.schema.as_deref(), name)),
            Dialect::Sqlite => format!("DROP TRIGGER {}", q(name)),
        };
        steps.push(step(Badge::Drop, sql, Change::DroppedTrigger(name.clone())));
    }
    // A changed index is renamed in place where only its name changes, and on
    // MySQL dropped and built in one statement: those drop nothing here.
    let old_index = |n: &NewIndex| n.replaces.as_ref().and_then(|r| s.indexes.iter().find(|x| &x.name == r));
    // So is PostgreSQL's unique key, through its table: DROP CONSTRAINT, ADD CONSTRAINT.
    let index_in_place = |n: &NewIndex| {
        old_index(n).is_some_and(|old| match d {
            Dialect::Mysql => true,
            Dialect::Postgres => n.key || index_same_but_name(a, n, old),
            Dialect::Sqlite => false,
        })
    };
    // PostgreSQL renames a key or check in place; the others drop and add it.
    let renames_constraints = match d {
        Dialect::Postgres => true,
        Dialect::Mysql | Dialect::Sqlite => false,
    };
    let renamed_key = |k: &NewKey| {
        renames_constraints
            && k.replaces.as_ref().is_some_and(|r| {
                s.foreign_keys
                    .iter()
                    .any(|old| &key_id(old) == r && old.name.is_some() && key_same_but_name(k, old))
            })
    };
    let renamed_check = |c: &NewCheck| {
        renames_constraints
            && c.replaces.as_ref().is_some_and(|r| {
                s.checks
                    .iter()
                    .any(|old| &check_id(old) == r && old.name.is_some() && check_same_but_name(c, old))
            })
    };
    // Other tables' keys pointing at a unique key that goes or changes go first:
    // nothing would be left for them to point at.
    let dependents = a
        .dropped_indexes
        .iter()
        .filter_map(|name| a.drops_first.get(name).map(|refs| (refs, Change::DroppedIndex(name.clone()))))
        .chain(a.new_indexes.iter().map(|n| (&n.drops_first, Change::NewIndex(n.id))));
    for (refs, change) in dependents {
        for r in refs {
            let sql = match d {
                Dialect::Mysql => {
                    format!("ALTER TABLE {} DROP FOREIGN KEY {}", d.qualified(&r.table), q(&r.name))
                }
                Dialect::Postgres | Dialect::Sqlite => {
                    format!("ALTER TABLE {} DROP CONSTRAINT {}", d.qualified(&r.table), q(&r.name))
                }
            };
            steps.push(step(Badge::Drop, sql, change.clone()));
        }
    }
    let is_key = |name: &str| s.indexes.iter().any(|x| x.name == name && x.kind == IndexKind::UniqueKey);
    for name in &a.dropped_indexes {
        if a.new_indexes.iter().any(|n| n.replaces.as_ref() == Some(name) && index_in_place(n)) {
            continue;
        }
        let sql = match d {
            Dialect::Mysql => format!("DROP INDEX {} ON {t}", q(name)),
            Dialect::Postgres if is_key(name) => format!("ALTER TABLE {t} DROP CONSTRAINT {}", q(name)),
            Dialect::Postgres | Dialect::Sqlite => {
                format!("DROP INDEX {}", d.in_schema(table.schema.as_deref(), name))
            }
        };
        steps.push(step(Badge::Drop, sql, Change::DroppedIndex(name.clone())));
    }
    // Keys and checks go before the columns they're on change. (SQLite's
    // rebuild makes these; here they're named, as the other two require.)
    for k in s.foreign_keys.iter().filter(|k| a.dropped_keys.contains(&key_id(k))) {
        if a.new_keys.iter().any(|n| n.replaces.as_ref() == Some(&key_id(k)) && renamed_key(n)) {
            continue;
        }
        let name = k.name.as_deref().unwrap_or_default();
        let sql = match d {
            Dialect::Mysql => format!("ALTER TABLE {t} DROP FOREIGN KEY {}", q(name)),
            Dialect::Postgres | Dialect::Sqlite => format!("ALTER TABLE {t} DROP CONSTRAINT {}", q(name)),
        };
        steps.push(step(Badge::Drop, sql, Change::DroppedKey(key_id(k))));
    }
    for c in s.checks.iter().filter(|c| a.dropped_checks.contains(&check_id(c))) {
        if a.new_checks.iter().any(|n| n.replaces.as_ref() == Some(&check_id(c)) && renamed_check(n)) {
            continue;
        }
        let name = c.name.as_deref().unwrap_or_default();
        // Not MySQL's DROP CHECK, which MariaDB lacks; MySQL takes this since 8.0.19.
        let sql = format!("ALTER TABLE {t} DROP CONSTRAINT {}", q(name));
        steps.push(step(Badge::Drop, sql, Change::DroppedCheck(check_id(c))));
    }
    for c in &a.added {
        steps.push(step(
            Badge::Add,
            format!("ALTER TABLE {t} ADD COLUMN {}", new_column_def(c, d)),
            Change::Added(c.id),
        ));
    }
    // PostgreSQL won't change the type of a column a view uses, or that a
    // trigger fires on (UPDATE OF): they go first, and come back after.
    let retyped: Vec<&String> = a.retyped.keys().filter(|c| !a.dropped.contains(*c)).collect();
    let (mut views, mut triggers) = (Vec::new(), Vec::new());
    match d {
        Dialect::Postgres => {
            for view in &s.views {
                if !view.materialized && retyped.iter().any(|c| view.uses.contains(c)) {
                    views.push(view);
                }
            }
            for trigger in &s.triggers {
                if !a.dropped_triggers.contains(&trigger.name)
                    && retyped.iter().any(|c| fires_on(&trigger.events, c))
                {
                    triggers.push(trigger);
                }
            }
        }
        Dialect::Mysql | Dialect::Sqlite => {}
    }
    let first = retyped.first().map(|c| Change::Retyped((*c).clone()));
    for view in &views {
        steps.push(step(Badge::Drop, format!("DROP VIEW {}", view.name), first.clone().unwrap()));
    }
    for trigger in &triggers {
        steps.push(step(
            Badge::Drop,
            format!("DROP TRIGGER {} ON {t}", q(&trigger.name)),
            first.clone().unwrap(),
        ));
    }
    for (from, to) in a.live_renames() {
        steps.push(step(
            Badge::Rename,
            format!("ALTER TABLE {t} RENAME COLUMN {} TO {}", q(&from), q(&to)),
            Change::Renamed(from),
        ));
    }
    // Where each column follows, for a move: the one before it in the new order.
    let order: Vec<ColumnRef> = a
        .columns_in_order(s)
        .into_iter()
        .filter(|c| !matches!(c, ColumnRef::Existing(n) if a.dropped.contains(n)))
        .collect();
    let place = |c: &ColumnRef| -> String {
        match order.iter().position(|x| x == c).and_then(|i| i.checked_sub(1)) {
            Some(i) => format!(" AFTER {}", q(&a.name_of(&order[i]))),
            None => " FIRST".to_owned(),
        }
    };
    // MySQL moves columns in order, each after one already where it belongs.
    let moves_by_alter = match d {
        Dialect::Mysql => true,
        Dialect::Postgres | Dialect::Sqlite => false,
    };
    for c in order.iter().filter(|c| moves_by_alter && a.moved.contains(c)) {
        let ColumnRef::Added(id) = c else { continue };
        let Some(new) = a.added.iter().find(|n| n.id == *id) else { continue };
        steps.push(step(
            Badge::Move,
            format!("ALTER TABLE {t} MODIFY COLUMN {}{}", new_column_def(new, d), place(c)),
            Change::Moved(c.clone()),
        ));
    }
    let columns: Vec<&ColumnDef> = match d {
        // In their new order, so each move lands after one already placed.
        Dialect::Mysql => order
            .iter()
            .filter_map(|c| match c {
                ColumnRef::Existing(n) => s.columns.iter().find(|x| &x.name == n),
                ColumnRef::Added(_) => None,
            })
            .collect(),
        Dialect::Postgres | Dialect::Sqlite => s.columns.iter().collect(),
    };
    for column in columns {
        let c = &column.name;
        if a.dropped.contains(c) {
            continue;
        }
        let name = a.renamed.get(c).unwrap_or(c);
        let (retype, nullable, default) = (a.retyped.get(c), a.nullable.get(c), a.defaults.get(c));
        let comment = a.comments.get(c);
        let key = ColumnRef::Existing(c.clone());
        match d {
            Dialect::Postgres => {
                if let Some(to) = retype {
                    let using = if needs_using(&column.type_name, to) {
                        format!(" USING {}::{to}", q(name))
                    } else {
                        String::new()
                    };
                    steps.push(step(
                        Badge::Type,
                        format!("ALTER TABLE {t} ALTER COLUMN {} TYPE {to}{using}", q(name)),
                        Change::Retyped(c.clone()),
                    ));
                }
                if let Some(value) = default {
                    let sql = match value {
                        Some(v) => format!("ALTER TABLE {t} ALTER COLUMN {} SET DEFAULT {v}", q(name)),
                        None => format!("ALTER TABLE {t} ALTER COLUMN {} DROP DEFAULT", q(name)),
                    };
                    steps.push(step(Badge::Default, sql, Change::Default(c.clone())));
                }
                if let Some(&allows) = nullable {
                    let what = if allows { "DROP" } else { "SET" };
                    steps.push(step(
                        Badge::Null,
                        format!("ALTER TABLE {t} ALTER COLUMN {} {what} NOT NULL", q(name)),
                        Change::Nullable(c.clone()),
                    ));
                }
                if let Some(text) = comment {
                    steps.push(step(
                        Badge::Comment,
                        comment_on(&t, &q(name), text.as_deref()),
                        Change::Comment(c.clone()),
                    ));
                }
            }
            Dialect::Mysql => {
                let moved = a.moved.contains(&key);
                if retype.is_some() || nullable.is_some() || comment.is_some() || moved {
                    // MODIFY restates the whole column, or it loses its
                    // default, comment and the rest: edit SHOW CREATE's line.
                    let original = column_line(s, column).unwrap_or_else(|| fallback_def(column, d));
                    let def = edit_column_def(
                        &original,
                        d,
                        &ColumnEdit {
                            name: Some(name),
                            type_name: retype.map(String::as_str),
                            nullable: nullable.copied(),
                            default: default.map(|v| v.as_deref()),
                            comment: comment.map(|v| v.as_deref()),
                        },
                    );
                    let (badge, change) = if retype.is_some() {
                        (Badge::Type, Change::Retyped(c.clone()))
                    } else if nullable.is_some() {
                        (Badge::Null, Change::Nullable(c.clone()))
                    } else if moved {
                        (Badge::Move, Change::Moved(key.clone()))
                    } else {
                        (Badge::Comment, Change::Comment(c.clone()))
                    };
                    let at = if moved { place(&key) } else { String::new() };
                    steps.push(step(badge, format!("ALTER TABLE {t} MODIFY COLUMN {def}{at}"), change));
                } else if let Some(value) = default {
                    let sql = match value {
                        Some(v) => format!(
                            "ALTER TABLE {t} ALTER COLUMN {} SET DEFAULT {}",
                            q(name),
                            mysql_default(v)
                        ),
                        None => format!("ALTER TABLE {t} ALTER COLUMN {} DROP DEFAULT", q(name)),
                    };
                    steps.push(step(Badge::Default, sql, Change::Default(c.clone())));
                }
            }
            // Anything here rebuilds the table, which came first.
            Dialect::Sqlite => {}
        }
    }
    // A new column's comment: MySQL wrote it with the column.
    match d {
        Dialect::Postgres => {
            for c in a.added.iter().filter(|c| c.comment.is_some()) {
                steps.push(step(
                    Badge::Comment,
                    comment_on(&t, &q(&c.name), c.comment.as_deref()),
                    Change::Added(c.id),
                ));
            }
        }
        Dialect::Mysql | Dialect::Sqlite => {}
    }
    let renames = a.live_renames();
    for view in &views {
        steps.push(step(
            Badge::Create,
            rename_identifiers(&view.definition, d, &table.name, &renames),
            first.clone().unwrap(),
        ));
    }
    for trigger in &triggers {
        steps.push(step(
            Badge::Create,
            rename_identifiers(&trigger.definition, d, &table.name, &renames),
            first.clone().unwrap(),
        ));
    }
    for index in &a.new_indexes {
        let change = Change::NewIndex(index.id);
        let name = q(&a.index_name(index, &table.name, s));
        let alter_index_renames = match d {
            Dialect::Postgres => true,
            Dialect::Mysql | Dialect::Sqlite => false,
        };
        let old = old_index(index).filter(|_| index_in_place(index));
        match old {
            // PostgreSQL's unique key: renamed, or dropped and added in one statement.
            Some(old) if index.key && alter_index_renames && index_same_but_name(a, index, old) => steps
                .push(step(
                    Badge::Rename,
                    format!("ALTER TABLE {t} RENAME CONSTRAINT {} TO {name}", q(&old.name)),
                    change,
                )),
            Some(old) if index.key && alter_index_renames => steps.push(step(
                Badge::Change,
                format!(
                    "ALTER TABLE {t} DROP CONSTRAINT {}, ADD CONSTRAINT {name} UNIQUE ({})",
                    q(&old.name),
                    index_parts(a, index, d)
                ),
                change,
            )),
            Some(old) if alter_index_renames => steps.push(step(
                Badge::Rename,
                format!("ALTER INDEX {} RENAME TO {name}", d.in_schema(table.schema.as_deref(), &old.name)),
                change,
            )),
            Some(old) if index_same_but_name(a, index, old) => steps.push(step(
                Badge::Rename,
                format!("ALTER TABLE {t} RENAME INDEX {} TO {name}", q(&old.name)),
                change,
            )),
            // MySQL commits each statement: one keeps the table from being without it.
            Some(old) => {
                let using = index_method(index, d).map(|m| format!(" USING {m}")).unwrap_or_default();
                let added = match (index.key, index.unique) {
                    (true, _) => "UNIQUE KEY",
                    (false, true) => "UNIQUE INDEX",
                    (false, false) => "INDEX",
                };
                steps.push(step(
                    Badge::Change,
                    format!(
                        "ALTER TABLE {t} DROP INDEX {}, ADD {added} {name} ({}){using}",
                        q(&old.name),
                        index_parts(a, index, d)
                    ),
                    change,
                ));
            }
            None if index.key => steps.push(step(
                Badge::Add,
                format!("ALTER TABLE {t} ADD {}", key_line(a, index, d, table, s)),
                change,
            )),
            None => steps.push(step(Badge::Create, create_index(a, index, d, table, s), change)),
        }
    }
    for key in &a.new_keys {
        let name = q(&a.key_name(key, &table.name, s));
        let old = key.replaces.as_ref().and_then(|r| s.foreign_keys.iter().find(|k| &key_id(k) == r));
        let sql = match old.and_then(|o| o.name.as_deref()) {
            Some(old) if renamed_key(key) => {
                format!("ALTER TABLE {t} RENAME CONSTRAINT {} TO {name}", q(old))
            }
            _ => format!("ALTER TABLE {t} ADD CONSTRAINT {name} {}", key_clause(a, key, d)),
        };
        let badge = if renamed_key(key) { Badge::Rename } else { Badge::Add };
        steps.push(step(badge, sql, Change::NewKey(key.id)));
    }
    for check in &a.new_checks {
        let name = q(&a.check_name(check, &table.name, s));
        let old = check.replaces.as_ref().and_then(|r| s.checks.iter().find(|c| &check_id(c) == r));
        let sql = match old.and_then(|o| o.name.as_deref()) {
            Some(old) if renamed_check(check) => {
                format!("ALTER TABLE {t} RENAME CONSTRAINT {} TO {name}", q(old))
            }
            _ => format!("ALTER TABLE {t} ADD CONSTRAINT {name} CHECK ({})", check.expression.trim()),
        };
        let badge = if renamed_check(check) { Badge::Rename } else { Badge::Add };
        steps.push(step(badge, sql, Change::NewCheck(check.id)));
    }
    for c in &a.dropped {
        steps.push(step(
            Badge::Drop,
            format!("ALTER TABLE {t} DROP COLUMN {}", q(c)),
            Change::Dropped(c.clone()),
        ));
    }
    Ok(Plan { steps, rebuild: false })
}

/// `COMMENT ON COLUMN t.c IS '…'`, or `IS NULL` to remove it (PostgreSQL).
fn comment_on(table: &str, column: &str, text: Option<&str>) -> String {
    let value = text.map_or_else(|| "NULL".to_owned(), |v| format!("'{}'", v.replace('\'', "''")));
    format!("COMMENT ON COLUMN {table}.{column} IS {value}")
}

/// `FOREIGN KEY (…) REFERENCES t (…) ON UPDATE … ON DELETE …`
fn key_clause(a: &Alter, key: &NewKey, d: Dialect) -> String {
    key_clause_written(a, key, &|n| d.quote(n), &d.qualified(&key.target))
}

/// The same, its names written by `write`: as SQLite's CREATE TABLE writes its own.
fn key_clause_written(a: &Alter, key: &NewKey, write: &dyn Fn(&str) -> String, target: &str) -> String {
    let columns: Vec<String> = key.columns.iter().map(|c| write(&a.name_of(c))).collect();
    let targets: Vec<String> = key.target_columns.iter().map(|c| write(c)).collect();
    format!(
        "FOREIGN KEY ({}) REFERENCES {target} ({}) ON UPDATE {} ON DELETE {}",
        columns.join(", "),
        targets.join(", "),
        key.on_update,
        key.on_delete
    )
}

/// MySQL wants an expression default in brackets: `DEFAULT (now())`.
fn mysql_default(value: &str) -> String {
    let literal =
        value.starts_with('\'') || value.parse::<f64>().is_ok() || value.eq_ignore_ascii_case("NULL");
    let bare = ["CURRENT_TIMESTAMP", "CURRENT_DATE", "CURRENT_TIME", "TRUE", "FALSE"];
    if literal || bare.iter().any(|b| value.eq_ignore_ascii_case(b)) || value.starts_with('(') {
        value.to_owned()
    } else {
        format!("({value})")
    }
}

fn new_column_def(c: &NewColumn, d: Dialect) -> String {
    column_def_named(&d.quote(&c.name), c, d)
}

/// A new column's definition, its name written as given.
fn column_def_named(name: &str, c: &NewColumn, d: Dialect) -> String {
    let mut def = format!("{name} {}", c.type_name);
    if let Some(value) = &c.default {
        let value = match d {
            Dialect::Mysql => mysql_default(value),
            Dialect::Postgres | Dialect::Sqlite => value.clone(),
        };
        def.push_str(&format!(" DEFAULT {value}"));
    }
    if !c.nullable {
        def.push_str(" NOT NULL");
    }
    match (d, &c.comment) {
        (Dialect::Mysql, Some(text)) => def.push_str(&format!(" COMMENT '{}'", text.replace('\'', "''"))),
        (Dialect::Mysql | Dialect::Postgres | Dialect::Sqlite, _) => {}
    }
    def
}

fn fallback_def(column: &ColumnDef, d: Dialect) -> String {
    let mut def = format!("{} {}", d.quote(&column.name), column.type_name);
    if !column.nullable {
        def.push_str(" NOT NULL");
    }
    if let Some(v) = &column.default {
        def.push_str(&format!(" DEFAULT {v}"));
    }
    def
}

fn create_index(a: &Alter, index: &NewIndex, d: Dialect, table: &TableRef, s: &Structure) -> String {
    create_index_written(a, index, d, table, s, &|n| d.quote(n))
}

/// The same, its names written by `write`.
fn create_index_written(
    a: &Alter,
    index: &NewIndex,
    d: Dialect,
    table: &TableRef,
    s: &Structure,
    write: &dyn Fn(&str) -> String,
) -> String {
    let (method, condition) = (index_method(index, d), index.condition.as_deref().map(str::trim));
    // PostgreSQL names the method before the columns, MySQL after them.
    let using = match (d, method) {
        (Dialect::Postgres, Some(m)) => format!(" USING {m}"),
        (Dialect::Postgres, None) | (Dialect::Mysql | Dialect::Sqlite, _) => String::new(),
    };
    let tail = match (d, method, condition) {
        (Dialect::Mysql, Some(m), _) => format!(" USING {m}"),
        (Dialect::Postgres, _, Some(c)) if !c.is_empty() => format!(" WHERE ({c})"),
        (Dialect::Sqlite, _, Some(c)) if !c.is_empty() => format!(" WHERE {c}"),
        (Dialect::Mysql, None, _) | (Dialect::Postgres | Dialect::Sqlite, _, _) => String::new(),
    };
    format!(
        "CREATE {}INDEX {} ON {}{using} ({}){tail}",
        if index.unique { "UNIQUE " } else { "" },
        write(&a.index_name(index, &table.name, s)),
        table_written(d, table, write),
        index_parts_written(a, index, write)
    )
}

/// A table's name, with its schema where the database has them, written by `write`.
fn table_written(d: Dialect, table: &TableRef, write: &dyn Fn(&str) -> String) -> String {
    match (d, &table.schema) {
        (Dialect::Postgres | Dialect::Mysql, Some(schema)) => {
            format!("{}.{}", write(schema), write(&table.name))
        }
        (Dialect::Postgres | Dialect::Mysql, None) | (Dialect::Sqlite, _) => write(&table.name),
    }
}

/// A unique key as its table's definition writes it: `CONSTRAINT k UNIQUE (…)`,
/// MySQL's `UNIQUE KEY k (…)`.
fn key_line(a: &Alter, index: &NewIndex, d: Dialect, table: &TableRef, s: &Structure) -> String {
    let name = d.quote(&a.index_name(index, &table.name, s));
    match d {
        Dialect::Mysql => format!("UNIQUE KEY {name} ({})", index_parts(a, index, d)),
        Dialect::Postgres => format!("CONSTRAINT {name} UNIQUE ({})", index_parts(a, index, d)),
        // SQLite names its index itself: sqlite_autoindex_….
        Dialect::Sqlite => format!("UNIQUE ({})", index_parts(a, index, d)),
    }
}

/// An index's columns as CREATE INDEX lists them.
fn index_parts(a: &Alter, index: &NewIndex, d: Dialect) -> String {
    index_parts_written(a, index, &|n| d.quote(n))
}

fn index_parts_written(a: &Alter, index: &NewIndex, write: &dyn Fn(&str) -> String) -> String {
    let columns: Vec<String> = index
        .columns
        .iter()
        .map(|c| {
            let desc = if index.descending.contains(c) { " DESC" } else { "" };
            format!("{}{desc}", write(&a.name_of(c)))
        })
        .collect();
    columns.join(", ")
}

/// A new table's CREATE TABLE (2026-12-12): a line for each column, then its
/// primary key where it has more than one column, its unique keys, foreign
/// keys and checks; then what that can't hold: PostgreSQL's and SQLite's
/// indexes, and PostgreSQL's comments. MySQL holds it all, in one statement,
/// so nothing of it lands without the rest. Names are bare where they can be,
/// as the DDL panel shows a table's.
fn create_plan(a: &Alter, new: &NewTable, d: Dialect, table: &TableRef, s: &Structure) -> Plan {
    let write = |n: &str| written_like("", n, d);
    // Before it has a name, the DDL panel shows where it goes.
    let t = if new.name.is_empty() {
        match (d, &table.schema) {
            (Dialect::Postgres | Dialect::Mysql, Some(schema)) => format!("{}.…", write(schema)),
            (Dialect::Postgres | Dialect::Mysql, None) | (Dialect::Sqlite, _) => "…".to_owned(),
        }
    } else {
        table_written(d, table, &write)
    };
    let numbered = a.numbered(d);
    let sole_key = match new.primary.as_slice() {
        [one] => Some(*one),
        _ => None,
    };
    let mut lines: Vec<String> = a
        .columns_in_order(s)
        .iter()
        .filter_map(|c| match c {
            ColumnRef::Added(id) => a.added.iter().find(|x| x.id == *id),
            ColumnRef::Existing(_) => None,
        })
        .map(|c| {
            created_column(c, d, &write, numbered == Some(c.id), sole_key == Some(c.id), a.in_primary(c.id))
        })
        .collect();
    if new.primary.len() > 1 {
        let columns: Vec<String> =
            new.primary.iter().map(|id| write(&a.name_of(&ColumnRef::Added(*id)))).collect();
        lines.push(format!("PRIMARY KEY ({})", columns.join(", ")));
    }
    let inline = |i: &NewIndex| match d {
        Dialect::Mysql => true,
        Dialect::Postgres | Dialect::Sqlite => i.key,
    };
    for index in a.new_indexes.iter().filter(|i| inline(i)) {
        let name = write(&a.index_name(index, &table.name, s));
        let parts = index_parts_written(a, index, &write);
        lines.push(match d {
            Dialect::Mysql => {
                let kind = match (index.key, index.unique) {
                    (true, _) => "UNIQUE KEY",
                    (false, true) => "UNIQUE INDEX",
                    (false, false) => "INDEX",
                };
                let using = index_method(index, d).map(|m| format!(" USING {m}")).unwrap_or_default();
                format!("{kind} {name} ({parts}){using}")
            }
            Dialect::Postgres => format!("CONSTRAINT {name} UNIQUE ({parts})"),
            // SQLite names its index itself: sqlite_autoindex_….
            Dialect::Sqlite => format!("UNIQUE ({parts})"),
        });
    }
    for key in &a.new_keys {
        let name = write(&a.key_name(key, &table.name, s));
        let target = table_written(d, &key.target, &write);
        lines.push(format!("CONSTRAINT {name} {}", key_clause_written(a, key, &write, &target)));
    }
    for check in &a.new_checks {
        let name = write(&a.check_name(check, &table.name, s));
        lines.push(format!("CONSTRAINT {name} CHECK ({})", check.expression.trim()));
    }
    let sql = format!("CREATE TABLE {t} (\n    {}\n)", lines.join(",\n    "));
    let mut steps =
        vec![Step { badge: Badge::Create, preview: format!("{sql};"), run: vec![sql], change: None }];
    for index in a.new_indexes.iter().filter(|i| !inline(i)) {
        let sql = create_index_written(a, index, d, table, s, &write);
        steps.push(step(Badge::Create, sql, Change::NewIndex(index.id)));
    }
    // MySQL writes a column's comment in its line; SQLite keeps none.
    let comments_after = match d {
        Dialect::Postgres => true,
        Dialect::Mysql | Dialect::Sqlite => false,
    };
    if comments_after {
        for c in a.added.iter().filter(|c| c.comment.is_some()) {
            steps.push(step(
                Badge::Comment,
                comment_on(&t, &write(&c.name), c.comment.as_deref()),
                Change::Added(c.id),
            ));
        }
    }
    Plan { steps, rebuild: false }
}

/// A new table's column as its CREATE TABLE writes it. The one the database
/// numbers needs no default, and says NOT NULL only where MySQL writes it so;
/// any other column in the primary key is NOT NULL, as SQLite doesn't make it.
fn created_column(
    c: &NewColumn,
    d: Dialect,
    write: &dyn Fn(&str) -> String,
    numbered: bool,
    sole_key: bool,
    in_key: bool,
) -> String {
    let mut def = format!("{} {}", write(&c.name), c.type_name);
    if numbered {
        match d {
            Dialect::Postgres => def.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
            Dialect::Mysql => def.push_str(" NOT NULL AUTO_INCREMENT"),
            Dialect::Sqlite => {}
        }
    } else {
        if let Some(value) = &c.default {
            let value = match d {
                Dialect::Mysql => mysql_default(value),
                Dialect::Postgres | Dialect::Sqlite => value.clone(),
            };
            def.push_str(&format!(" DEFAULT {value}"));
        }
        if !c.nullable || in_key {
            def.push_str(" NOT NULL");
        }
    }
    if sole_key {
        def.push_str(" PRIMARY KEY");
    }
    match (d, &c.comment) {
        (Dialect::Mysql, Some(text)) => def.push_str(&format!(" COMMENT '{}'", text.replace('\'', "''"))),
        (Dialect::Mysql | Dialect::Postgres | Dialect::Sqlite, _) => {}
    }
    def
}

/// The method to write, when it isn't the database's usual one (SQLite has only that).
fn index_method(index: &NewIndex, d: Dialect) -> Option<&str> {
    let m = index.method.as_deref().map(str::trim).filter(|m| !m.is_empty())?;
    (!d.index_methods().is_empty() && !m.eq_ignore_ascii_case(d.usual_index_method())).then_some(m)
}

/// Whether a change to an index leaves all but its name as it was: then it's
/// renamed, not built again. `old` is the index as the table has it.
pub fn index_same_but_name(a: &Alter, new: &NewIndex, old: &Index) -> bool {
    let Some(columns) = old.plain_columns() else { return false };
    let unchanged = |c: &ColumnRef, (name, desc): &(String, bool)| {
        matches!(c, ColumnRef::Existing(n) if n == name) && new.descending.contains(c) == *desc
    };
    let method = |m: Option<&str>| {
        m.map(str::trim)
            .filter(|m| !m.eq_ignore_ascii_case("btree") && !m.is_empty())
            .map(str::to_ascii_lowercase)
    };
    let condition = |c: Option<&str>| c.map(normal_sql).filter(|c| !c.is_empty());
    new.columns.len() == columns.len()
        && new.columns.iter().zip(&columns).all(|(c, old)| unchanged(c, old))
        && new.unique == old.unique
        && method(new.method.as_deref()) == method(old.method.as_deref())
        && condition(new.condition.as_deref()) == condition(old.condition.as_deref())
        && a.renamed.keys().all(|c| !old.covers.contains(c))
}

/// Whether a change to a key leaves all but its name as it was.
pub fn key_same_but_name(new: &NewKey, old: &ForeignKey) -> bool {
    new.columns.len() == old.columns.len()
        && new.columns.iter().zip(&old.columns).all(|(c, o)| matches!(c, ColumnRef::Existing(n) if n == o))
        && new.target == old.target
        && new.target_columns == old.target_columns
        && new.on_update.eq_ignore_ascii_case(&old.on_update)
        && new.on_delete.eq_ignore_ascii_case(&old.on_delete)
}

/// Whether a change to a check leaves all but its name as it was.
pub fn check_same_but_name(new: &NewCheck, old: &Check) -> bool {
    normal_sql(&new.expression) == normal_sql(&old.expression)
}

/// SQL compared as written, but for spacing and case.
fn normal_sql(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

/// Whether a trigger's events include UPDATE OF this column.
fn fires_on(events: &str, column: &str) -> bool {
    events.split_once("UPDATE OF ").is_some_and(|(_, of)| of.split(", ").any(|c| c == column))
}

/// The line of the DDL that defines a column, without its comma or comment.
pub fn column_line(s: &Structure, column: &ColumnDef) -> Option<String> {
    let at = s.columns.iter().position(|c| c.name == column.name)?;
    s.ddl.split('\n').zip(&s.lines).find_map(|(line, items)| {
        (items.contains(&Item::Column(at)) && starts_with_name(line, &column.name))
            .then(|| split_tail(line).0.trim().to_owned())
    })
}

fn starts_with_name(line: &str, name: &str) -> bool {
    let tokens = sql::tokens(line, Dialect::Postgres);
    tokens
        .iter()
        .find(|t| significant(t))
        .is_some_and(|t| unquote(&line[t.range.clone()]).eq_ignore_ascii_case(name))
}

/// A line's definition, and what follows it: its comma and any comment.
fn split_tail(line: &str) -> (&str, &str) {
    let tokens = sql::tokens(line, Dialect::Sqlite);
    let Some(last) = tokens.iter().rposition(|t| significant(t) && &line[t.range.clone()] != ",") else {
        return (line, "");
    };
    let end = tokens[last].range.end;
    (&line[..end], &line[end..])
}

// ---------- SQLite's rebuild ----------

/// SQLite changes a column's type, NULL and default only by rebuilding the
/// table, and drops a column in place only when nothing keys on it.
fn sqlite_rebuilds(a: &Alter, s: &Structure) -> bool {
    !a.retyped.is_empty()
        || !a.nullable.is_empty()
        || !a.defaults.is_empty()
        || !a.moved.is_empty()
        || !a.new_keys.is_empty()
        || !a.dropped_keys.is_empty()
        || !a.new_checks.is_empty()
        || !a.dropped_checks.is_empty()
        || a.dropped.iter().any(|c| sqlite_keyed(s, c))
        // A unique key is written in the CREATE TABLE.
        || a.new_indexes.iter().any(|i| i.key)
        || s.indexes.iter().any(|x| x.kind == IndexKind::UniqueKey && a.dropped_indexes.contains(&x.name))
}

/// A column SQLite's DROP COLUMN refuses: in a key, an index or a check.
fn sqlite_keyed(s: &Structure, column: &str) -> bool {
    let same = |n: &String| n.eq_ignore_ascii_case(column);
    s.columns.iter().any(|c| same(&c.name) && c.primary_key)
        || s.indexes.iter().any(|i| i.covers.iter().any(same))
        || s.foreign_keys.iter().any(|k| k.columns.iter().any(same))
        || s.checks.iter().any(|k| k.column.as_ref().is_some_and(same) || mentions(&k.expression, column))
}

fn mentions(sql: &str, column: &str) -> bool {
    sql::tokens(sql, Dialect::Sqlite).iter().any(|t| {
        matches!(t.kind, Kind::Word | Kind::Keyword | Kind::Quoted)
            && unquote(&sql[t.range.clone()]).eq_ignore_ascii_case(column)
    })
}

/// The table, rebuilt: a new one made from the CREATE TABLE as written with
/// the changes in it, the rows copied across, the old one dropped and the new
/// one renamed, then its indexes, triggers and the views on it put back.
fn sqlite_rebuild(a: &Alter, table: &TableRef, s: &Structure) -> Result<Plan, String> {
    let d = Dialect::Sqlite;
    let create = s.create_sql.as_deref().ok_or("The table's CREATE TABLE couldn't be read.")?;
    let temp = format!("{}_ottosql_new", table.name);
    let renames = a.live_renames();
    let rebuilt = sqlite_create(create, a, s, &table.name, &temp)?;
    let kept: Vec<&ColumnDef> = s
        .columns
        .iter()
        .filter(|c| !a.dropped.contains(&c.name) && c.automatic != Some("generated"))
        .collect();
    let into: Vec<String> = kept.iter().map(|c| d.quote(a.renamed.get(&c.name).unwrap_or(&c.name))).collect();
    let from: Vec<String> = kept.iter().map(|c| d.quote(&c.name)).collect();
    let (old, new) = (d.quote(&table.name), d.quote(&temp));
    let mut run = vec![
        rebuilt,
        format!("INSERT INTO {new} ({}) SELECT {} FROM {old}", into.join(", "), from.join(", ")),
    ];
    // Views on the table would stop the rename from checking out; they go
    // with the old table and come back after.
    let views: Vec<_> = s.views.iter().collect();
    for view in &views {
        run.push(format!("DROP VIEW {}", view.name));
    }
    run.push(format!("DROP TABLE {old}"));
    run.push(format!("ALTER TABLE {new} RENAME TO {old}"));
    for index in &s.indexes {
        let Some(definition) = &index.definition else { continue };
        let gone =
            a.dropped_indexes.contains(&index.name) || index.covers.iter().any(|c| a.dropped.contains(c));
        if !gone && index.kind == IndexKind::Index {
            run.push(rename_identifiers(definition, d, &table.name, &renames));
        }
    }
    for index in a.new_indexes.iter().filter(|i| !i.key) {
        run.push(create_index(a, index, d, table, s));
    }
    for trigger in &s.triggers {
        if !a.dropped_triggers.contains(&trigger.name) {
            run.push(rename_identifiers(&trigger.definition, d, &table.name, &renames));
        }
    }
    for view in &views {
        run.push(rename_identifiers(&view.definition, d, &table.name, &renames));
    }
    let mut preview = vec!["PRAGMA foreign_keys = OFF;".to_owned()];
    preview.extend(run.iter().map(|s| format!("{s};")));
    preview.extend(["PRAGMA foreign_key_check;".to_owned(), "PRAGMA foreign_keys = ON;".to_owned()]);
    Ok(Plan {
        steps: vec![Step { badge: Badge::Rebuild, preview: preview.join("\n"), run, change: None }],
        rebuild: true,
    })
}

/// One definition inside CREATE TABLE's brackets, as written.
struct Part {
    /// Spaces and comments before it.
    lead: String,
    text: String,
    /// A comment on its line after it, before or after its comma.
    note: String,
    /// Anything else after it: the line break before the closing bracket.
    rest: String,
}

/// The CREATE TABLE, named `temp`, with the changes made in it.
fn sqlite_create(create: &str, a: &Alter, s: &Structure, table: &str, temp: &str) -> Result<String, String> {
    let d = Dialect::Sqlite;
    let cant = || "The table's CREATE TABLE couldn't be read, so it can't be rebuilt.".to_owned();
    let tokens = sql::tokens(create, d);
    let text = |i: usize| &create[tokens[i].range.clone()];
    let open = (0..tokens.len()).find(|&i| text(i) == "(").ok_or_else(cant)?;
    let close = matching(create, &tokens, open);
    // The table's name, maybe qualified (main.customers): from after TABLE
    // and any IF NOT EXISTS, up to the bracket.
    let sig: Vec<usize> = (0..open).filter(|&i| significant(&tokens[i])).collect();
    let after_table = sig.iter().position(|&i| text(i).eq_ignore_ascii_case("TABLE")).ok_or_else(cant)? + 1;
    let skip = if sig.get(after_table).is_some_and(|&i| text(i).eq_ignore_ascii_case("IF")) { 3 } else { 0 };
    let (&first_name, &name_at) = sig.get(after_table + skip).zip(sig.last()).ok_or_else(cant)?;
    let head = format!("{}{}", &create[..tokens[first_name].range.start], d.quote(temp));
    let between = &create[tokens[name_at].range.end..tokens[open].range.end];
    let tail = &create[tokens[close].range.start..];

    // Split at the top-level commas.
    let mut segments: Vec<std::ops::Range<usize>> = Vec::new();
    let (mut depth, mut start) = (0, open + 1);
    for i in open..=close {
        match text(i) {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    segments.push(start..i);
                }
            }
            "," if depth == 1 => {
                segments.push(start..i);
                start = i + 1;
            }
            _ => {}
        }
    }
    let span = |r: &std::ops::Range<usize>| -> (usize, usize) {
        if r.is_empty() {
            let at = tokens.get(r.start).map_or(create.len(), |t| t.range.start);
            return (at, at);
        }
        (tokens[r.start].range.start, tokens[r.end - 1].range.end)
    };
    let mut parts: Vec<Part> = Vec::new();
    for (n, r) in segments.iter().enumerate() {
        let sig: Vec<usize> = r.clone().filter(|&i| significant(&tokens[i])).collect();
        let (from, to) = span(r);
        let Some((&first, &last)) = sig.first().zip(sig.last()) else { continue };
        let (body_start, body_end) = (tokens[first].range.start, tokens[last].range.end);
        let mut lead = create[from..body_start].to_owned();
        let mut after = create[body_end..to].to_owned();
        // A comment on the line just after the comma belongs to this part.
        if n > 0
            && let Some(prev) = parts.last_mut()
            && prev.note.is_empty()
        {
            let line_end = lead.find('\n').unwrap_or(lead.len());
            if lead[..line_end].trim_start().starts_with("--")
                || lead[..line_end].trim_start().starts_with("/*")
            {
                prev.note = lead[..line_end].to_owned();
                lead = lead[line_end..].to_owned();
            }
        }
        let line_end = after.find('\n').unwrap_or(after.len());
        let note =
            if after[..line_end].trim().is_empty() { String::new() } else { after[..line_end].to_owned() };
        if !note.is_empty() {
            after = after[line_end..].to_owned();
        }
        parts.push(Part { lead, text: create[body_start..body_end].to_owned(), note, rest: after });
    }
    let closing = parts.last_mut().map(|p| std::mem::take(&mut p.rest)).unwrap_or_default();

    let renames = a.live_renames();
    let column_of = |part: &Part| {
        let tokens = sql::tokens(&part.text, d);
        let first = tokens.iter().find(|t| significant(t))?;
        let word = &part.text[first.range.clone()];
        let constraint = ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"]
            .contains(&word.to_ascii_uppercase().as_str());
        (!constraint)
            .then(|| {
                s.columns.iter().find(|c| c.name.eq_ignore_ascii_case(&unquote(word))).map(|c| c.name.clone())
            })
            .flatten()
    };
    // Keys and checks dropped, found by what SQLite reports of them.
    let dropped_keys: Vec<&ForeignKey> =
        s.foreign_keys.iter().filter(|k| a.dropped_keys.contains(&key_id(k))).collect();
    let dropped_checks: Vec<&Check> =
        s.checks.iter().filter(|c| a.dropped_checks.contains(&check_id(c))).collect();
    // Unique keys dropped or changed, each found once where it's written: on
    // its column, or as a constraint of its own. One on its own line changes
    // there; one on a column comes off it, its change written after the others.
    let mut uniques: Vec<(&Index, Option<&NewIndex>)> = s
        .indexes
        .iter()
        .filter(|x| x.kind == IndexKind::UniqueKey && a.dropped_indexes.contains(&x.name))
        .map(|x| (x, a.new_indexes.iter().find(|n| n.key && n.replaces.as_ref() == Some(&x.name))))
        .collect();
    let mut moved: Vec<(&NewIndex, Option<String>)> = Vec::new();
    let mut columns: Vec<(String, Part)> = Vec::new();
    let mut constraints: Vec<Part> = Vec::new();
    for mut part in parts {
        let Some(c) = column_of(&part) else {
            if let Some((_, names)) = unique_list(&part.text)
                && let Some(at) = uniques.iter().position(|(x, _)| same_columns(&x.covers, &names))
            {
                match uniques.remove(at).1 {
                    None => continue,
                    // As the table has them: the renames come after, as for the rest.
                    Some(n) => part.text = with_unique_columns(&part.text, &existing_names(a, n)),
                }
            }
            if constraint_dropped(&part.text, &dropped_keys, &dropped_checks) {
                continue;
            }
            if a.dropped.iter().any(|c| mentions(&part.text, c)) {
                return Err(format!(
                    "{} is part of a table constraint; change it in a SQL tab.",
                    part.text.trim()
                ));
            }
            part.text = rename_identifiers(&part.text, d, table, &renames);
            constraints.push(part);
            continue;
        };
        if a.dropped.contains(&c) {
            continue;
        }
        // A key or check written on the column goes when it's dropped.
        let same = |n: &str| n.eq_ignore_ascii_case(&c);
        if dropped_keys.iter().any(|k| k.columns.len() == 1 && same(&k.columns[0])) {
            part.text = remove_references(&part.text);
        }
        if let Some(at) = uniques.iter().position(|(x, _)| x.covers.len() == 1 && same(&x.covers[0]))
            && let Some((def, conflict)) = take_unique(&part.text)
        {
            part.text = def;
            if let Some(n) = uniques.remove(at).1 {
                moved.push((n, conflict));
            }
        }
        for check in dropped_checks.iter().filter(|k| k.column.as_deref().is_some_and(same)) {
            part.text = remove_check(&part.text, &check.expression);
        }
        part.text = rename_identifiers(&part.text, d, table, &renames);
        part.text = edit_column_def(
            &part.text,
            d,
            &ColumnEdit {
                name: None,
                type_name: a.retyped.get(&c).map(String::as_str),
                nullable: a.nullable.get(&c).copied(),
                default: a.defaults.get(&c).map(|v| v.as_deref()),
                comment: None,
            },
        );
        columns.push((c, part));
    }
    let indent = columns
        .iter()
        .map(|(_, p)| p)
        .chain(&constraints)
        .find_map(|p| p.lead.rfind('\n').map(|i| p.lead[i..].to_owned()))
        .unwrap_or_else(|| " ".to_owned());
    // Written as the other names are: quoted or not.
    let like = columns
        .last()
        .map_or(String::new(), |(_, p)| p.text.split_whitespace().next().unwrap_or("").to_owned());
    let new_part =
        |text: String| Part { lead: indent.clone(), text, note: String::new(), rest: String::new() };
    // The columns in their new order, new ones among them; then the table's
    // constraints, and the new keys and checks after those.
    let mut kept: Vec<Part> = Vec::new();
    for column in a.columns_in_order(s) {
        match column {
            ColumnRef::Existing(name) => {
                if let Some(at) = columns.iter().position(|(c, _)| *c == name) {
                    kept.push(columns.remove(at).1);
                }
            }
            ColumnRef::Added(id) => {
                if let Some(c) = a.added.iter().find(|c| c.id == id) {
                    kept.push(new_part(column_def_named(&written_like(&like, &c.name, d), c, d)));
                }
            }
        }
    }
    // Each one looked for has to be found, or the rebuilt table would keep it.
    if let Some((x, _)) = uniques.iter().find(|(x, _)| !x.covers.iter().any(|c| a.dropped.contains(c))) {
        return Err(format!(
            "The unique key on {} couldn't be found in the table's CREATE TABLE; change it in a SQL tab.",
            x.covers.join(", ")
        ));
    }
    kept.extend(constraints);
    for (n, conflict) in &moved {
        let names: Vec<String> = n.columns.iter().map(|c| written_like(&like, &a.name_of(c), d)).collect();
        let tail = conflict.as_ref().map(|c| format!(" {c}")).unwrap_or_default();
        kept.push(new_part(format!("UNIQUE ({}){tail}", names.join(", "))));
    }
    for key in &a.new_keys {
        let write = |n: &str| written_like(&like, n, d);
        let clause = key_clause_written(a, key, &write, &write(&key.target.name));
        kept.push(new_part(format!("CONSTRAINT {} {clause}", write(&a.key_name(key, table, s)))));
    }
    for check in &a.new_checks {
        let name = written_like(&like, &a.check_name(check, table, s), d);
        kept.push(new_part(format!("CONSTRAINT {name} CHECK ({})", check.expression.trim())));
    }
    let mut out = format!("{head}{between}");
    let count = kept.len();
    for (n, part) in kept.into_iter().enumerate() {
        out.push_str(&part.lead);
        out.push_str(&part.text);
        if n + 1 < count {
            out.push(',');
        }
        out.push_str(&part.note);
        out.push_str(&part.rest);
    }
    out.push_str(&closing);
    out.push_str(tail);
    Ok(out)
}

/// A table constraint (`FOREIGN KEY …`, `CHECK (…)`) that's among those dropped.
fn constraint_dropped(text: &str, keys: &[&ForeignKey], checks: &[&Check]) -> bool {
    let tokens = sql::tokens(text, Dialect::Sqlite);
    let sig: Vec<&Token> = tokens.iter().filter(|t| significant(t)).collect();
    let word = |t: &Token| text[t.range.clone()].to_ascii_uppercase();
    let named = sig
        .first()
        .is_some_and(|t| word(t) == "CONSTRAINT")
        .then(|| sig.get(1).map(|t| unquote(&text[t.range.clone()])))
        .flatten();
    if let Some(name) = &named
        && (keys.iter().any(|k| k.name.as_ref() == Some(name))
            || checks.iter().any(|c| c.name.as_ref() == Some(name)))
    {
        return true;
    }
    if let Some(at) = sig.iter().position(|t| word(t) == "FOREIGN") {
        let columns: Vec<String> = sig[at..]
            .iter()
            .skip_while(|t| &text[t.range.clone()] != "(")
            .skip(1)
            .take_while(|t| &text[t.range.clone()] != ")")
            .filter(|t| !matches!(t.kind, Kind::Punct))
            .map(|t| unquote(&text[t.range.clone()]))
            .collect();
        return keys.iter().any(|k| {
            k.columns.len() == columns.len()
                && k.columns.iter().zip(&columns).all(|(a, b)| a.eq_ignore_ascii_case(b))
        });
    }
    if let Some(at) = sig.iter().position(|t| word(t) == "CHECK") {
        let squeeze = |e: &str| e.split_whitespace().collect::<String>();
        let open = sig.get(at + 1).map(|t| t.range.start);
        if let Some(open) = open.filter(|o| &text[*o..*o + 1] == "(") {
            let close = text.rfind(')').unwrap_or(text.len());
            let expression = squeeze(&text[open + 1..close]);
            return checks.iter().any(|c| c.column.is_none() && squeeze(&c.expression) == expression);
        }
    }
    false
}

/// A column's `REFERENCES t(c) ON … ` clause taken out, with any CONSTRAINT name before it.
fn remove_references(def: &str) -> String {
    let tokens = sql::tokens(def, Dialect::Sqlite);
    let sig: Vec<usize> = (0..tokens.len()).filter(|&i| significant(&tokens[i])).collect();
    let word = |i: usize| def[tokens[i].range.clone()].to_ascii_uppercase();
    let Some(k) = sig.iter().position(|&i| word(i) == "REFERENCES") else { return def.to_owned() };
    let mut start = k;
    if k >= 2 && word(sig[k - 2]) == "CONSTRAINT" {
        start = k - 2;
    }
    // The table, its columns, then ON …, MATCH …, DEFERRABLE … for as long as they go.
    let mut j = k + 2;
    if sig.get(j).is_some_and(|&i| &def[tokens[i].range.clone()] == "(") {
        let close = matching(def, &tokens, sig[j]);
        j = sig.iter().position(|&x| x > close).unwrap_or(sig.len());
    }
    const GOES_ON: [&str; 16] = [
        "ON",
        "DELETE",
        "UPDATE",
        "CASCADE",
        "RESTRICT",
        "NO",
        "ACTION",
        "MATCH",
        "SIMPLE",
        "FULL",
        "PARTIAL",
        "DEFERRABLE",
        "INITIALLY",
        "DEFERRED",
        "IMMEDIATE",
        "SET",
    ];
    while j < sig.len() {
        let w = word(sig[j]);
        let prev = word(sig[j - 1]);
        let part_of = GOES_ON.contains(&w.as_str())
            || ((w == "NULL" || w == "DEFAULT") && prev == "SET")
            || (w == "NOT" && sig.get(j + 1).is_some_and(|&n| word(n) == "DEFERRABLE"));
        if !part_of {
            break;
        }
        j += 1;
    }
    let from = def[..tokens[sig[start]].range.start].trim_end_matches([' ', '\t']).len();
    let to = tokens[sig[j - 1]].range.end;
    apply_edits(def, vec![(from..to, String::new())])
}

/// A column's `CHECK (…)` taken out, with any CONSTRAINT name before it.
fn remove_check(def: &str, expression: &str) -> String {
    let tokens = sql::tokens(def, Dialect::Sqlite);
    let sig: Vec<usize> = (0..tokens.len()).filter(|&i| significant(&tokens[i])).collect();
    let word = |i: usize| def[tokens[i].range.clone()].to_ascii_uppercase();
    let squeeze = |e: &str| e.split_whitespace().collect::<String>();
    for (k, &i) in sig.iter().enumerate() {
        if word(i) != "CHECK" || !sig.get(k + 1).is_some_and(|&n| &def[tokens[n].range.clone()] == "(") {
            continue;
        }
        let open = sig[k + 1];
        let close = matching(def, &tokens, open);
        if squeeze(&def[tokens[open].range.end..tokens[close].range.start]) != squeeze(expression) {
            continue;
        }
        let start = if k >= 2 && word(sig[k - 2]) == "CONSTRAINT" { sig[k - 2] } else { i };
        let from = def[..tokens[start].range.start].trim_end_matches([' ', '\t']).len();
        return apply_edits(def, vec![(from..tokens[close].range.end, String::new())]);
    }
    def.to_owned()
}

/// Where a `UNIQUE (…)` lists its columns: the brackets' byte range, and the
/// columns' names, without quotes or what follows each (COLLATE, ASC, DESC).
/// `None` for a definition with no such list: a column's own UNIQUE has none.
fn unique_list(text: &str) -> Option<(std::ops::Range<usize>, Vec<String>)> {
    let tokens = sql::tokens(text, Dialect::Sqlite);
    let sig: Vec<usize> = (0..tokens.len()).filter(|&i| significant(&tokens[i])).collect();
    let word = |i: usize| &text[tokens[i].range.clone()];
    let k = sig.iter().position(|&i| word(i).eq_ignore_ascii_case("UNIQUE"))?;
    let open = *sig.get(k + 1).filter(|&&i| word(i) == "(")?;
    let close = matching(text, &tokens, open);
    let (mut names, mut first, mut depth) = (Vec::new(), true, 0);
    for &i in sig.iter().filter(|&&i| i > open && i < close) {
        match word(i) {
            "(" => depth += 1,
            ")" => depth -= 1,
            "," if depth == 0 => first = true,
            w if first && depth == 0 => {
                names.push(unquote(w));
                first = false;
            }
            _ => {}
        }
    }
    Some((tokens[open].range.start..tokens[close].range.end, names))
}

/// A definition's `UNIQUE (…)` listing `names` instead, written as its first
/// column was: quoted or not. Anything after a column (COLLATE …) goes with it.
fn with_unique_columns(text: &str, names: &[String]) -> String {
    let Some((range, _)) = unique_list(text) else { return text.to_owned() };
    let like = text[range.start + 1..range.end - 1].trim_start().to_owned();
    let written: Vec<String> = names.iter().map(|n| written_like(&like, n, Dialect::Sqlite)).collect();
    apply_edits(text, vec![(range, format!("({})", written.join(", ")))])
}

/// A column's own `UNIQUE` taken out, with any CONSTRAINT name before it and
/// ON CONFLICT after it: what's left, and that ON CONFLICT, which a table's
/// `UNIQUE (…)` takes too. `None` when the column has none.
fn take_unique(def: &str) -> Option<(String, Option<String>)> {
    let tokens = sql::tokens(def, Dialect::Sqlite);
    let sig: Vec<usize> = (0..tokens.len()).filter(|&i| significant(&tokens[i])).collect();
    let word = |i: usize| def[tokens[i].range.clone()].to_ascii_uppercase();
    let k = sig.iter().position(|&i| word(i) == "UNIQUE")?;
    let start = if k >= 2 && word(sig[k - 2]) == "CONSTRAINT" { k - 2 } else { k };
    let (mut end, mut conflict) = (k, None);
    if sig.get(k + 1).is_some_and(|&i| word(i) == "ON")
        && sig.get(k + 2).is_some_and(|&i| word(i) == "CONFLICT")
        && let Some(&how) = sig.get(k + 3)
    {
        conflict = Some(format!("ON CONFLICT {}", &def[tokens[how].range.clone()]));
        end = k + 3;
    }
    let from = def[..tokens[sig[start]].range.start].trim_end_matches([' ', '\t']).len();
    let to = tokens[sig[end]].range.end;
    Some((apply_edits(def, vec![(from..to, String::new())]), conflict))
}

fn same_columns(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// A new index's columns as the table has them now, before any rename.
fn existing_names(a: &Alter, index: &NewIndex) -> Vec<String> {
    index
        .columns
        .iter()
        .map(|c| match c {
            ColumnRef::Existing(n) => n.clone(),
            ColumnRef::Added(_) => a.name_of(c),
        })
        .collect()
}

/// Every staged change in a few words, for the list under a SQLite rebuild,
/// which makes them all in one statement.
pub fn described(a: &Alter, s: &Structure, table: &str) -> Vec<(String, Change)> {
    let mut out = Vec::new();
    let name = |c: &str| a.renamed.get(c).cloned().unwrap_or_else(|| c.to_owned());
    for c in &a.added {
        out.push((format!("add {}", c.name), Change::Added(c.id)));
    }
    for (from, to) in &a.renamed {
        out.push((format!("rename {from} → {to}"), Change::Renamed(from.clone())));
    }
    for (c, to) in &a.retyped {
        out.push((format!("{} → {to}", name(c)), Change::Retyped(c.clone())));
    }
    for (c, allows) in &a.nullable {
        out.push((
            format!("{} {}", name(c), if *allows { "NULL" } else { "NOT NULL" }),
            Change::Nullable(c.clone()),
        ));
    }
    for (c, value) in &a.defaults {
        out.push((
            format!("{} default {}", name(c), value.as_deref().unwrap_or("none")),
            Change::Default(c.clone()),
        ));
    }
    for c in a.comments.keys() {
        out.push((format!("{}'s comment", name(c)), Change::Comment(c.clone())));
    }
    for c in &a.moved {
        out.push((format!("move {}", a.name_of(c)), Change::Moved(c.clone())));
    }
    for c in &a.dropped {
        out.push((format!("drop {c}"), Change::Dropped(c.clone())));
    }
    let replaced = |name: &String| {
        a.new_indexes.iter().any(|i| i.replaces.as_ref() == Some(name))
            || a.new_keys.iter().any(|k| k.replaces.as_ref() == Some(name))
            || a.new_checks.iter().any(|c| c.replaces.as_ref() == Some(name))
    };
    let made = |replaces: &Option<String>, what: &str, name: String| match replaces {
        Some(old) => format!("change {old}"),
        None => format!("{what} {name}"),
    };
    for i in &a.new_indexes {
        // SQLite names a unique key's index itself: it's named by its columns.
        let said = match &i.replaces {
            Some(_) if i.key => {
                let columns: Vec<String> = i.columns.iter().map(|c| a.name_of(c)).collect();
                format!("unique key on {}", columns.join(", "))
            }
            _ => made(&i.replaces, "index", a.index_name(i, table, s)),
        };
        out.push((said, Change::NewIndex(i.id)));
    }
    for i in a.dropped_indexes.iter().filter(|i| !replaced(i)) {
        let said = match s.indexes.iter().find(|x| &x.name == i && x.kind == IndexKind::UniqueKey) {
            Some(x) => format!("drop the unique key on {}", x.covers.join(", ")),
            None => format!("drop {i}"),
        };
        out.push((said, Change::DroppedIndex(i.clone())));
    }
    for t in &a.dropped_triggers {
        out.push((format!("drop {t}"), Change::DroppedTrigger(t.clone())));
    }
    for k in &a.new_keys {
        out.push((made(&k.replaces, "key", a.key_name(k, table, s)), Change::NewKey(k.id)));
    }
    for k in a.dropped_keys.iter().filter(|k| !replaced(k)) {
        out.push((format!("drop key {k}"), Change::DroppedKey(k.clone())));
    }
    for c in &a.new_checks {
        out.push((made(&c.replaces, "check", a.check_name(c, table, s)), Change::NewCheck(c.id)));
    }
    for c in a.dropped_checks.iter().filter(|c| !replaced(c)) {
        out.push((format!("drop check {c}"), Change::DroppedCheck(c.clone())));
    }
    out
}

// ---------- What can't run ----------

/// A staged change that can't commit as it is (`block`), or that will, with
/// a cost worth knowing.
#[derive(Clone, Debug, PartialEq)]
pub struct Trouble {
    pub block: bool,
    pub text: String,
    pub change: Option<Change>,
}

/// What the staged changes run into, read from the structure alone. The rows
/// are checked separately ([`Probe`]).
pub fn troubles(a: &Alter, d: Dialect, can: Can, s: &Structure, has_rows: bool) -> Vec<Trouble> {
    let mut out = Vec::new();
    let mut add =
        |block: bool, text: String, change: Change| out.push(Trouble { block, text, change: Some(change) });
    let db = s.server;
    // MySQL wants a key's numeric columns to have the very same type on both sides.
    let exact_key_types = match d {
        Dialect::Mysql => true,
        Dialect::Postgres | Dialect::Sqlite => false,
    };
    let and = |names: Vec<String>| names.join(" and ");
    for c in &a.dropped {
        let change = Change::Dropped(c.clone());
        if s.columns.iter().any(|x| &x.name == c && x.primary_key) {
            add(
                true,
                format!("{c} is part of the primary key, which can't be dropped here."),
                change.clone(),
            );
        }
        let pointing: Vec<String> = s
            .referenced_by
            .iter()
            .filter(|r| r.refers_to.contains(c))
            .map(|r| format!("{}.{}", r.label, r.columns.join(", ")))
            .collect();
        if !pointing.is_empty() {
            add(
                true,
                format!("{} points at {c}: drop that foreign key first, in a SQL tab.", and(pointing)),
                change.clone(),
            );
        }
        match d {
            Dialect::Mysql if s.foreign_keys.iter().any(|k| k.columns.contains(c)) => {
                add(
                    true,
                    format!(
                        "{c} is in a foreign key, which {db} won't drop with it: drop the key first, in a SQL tab."
                    ),
                    change.clone(),
                );
            }
            Dialect::Postgres | Dialect::Mysql | Dialect::Sqlite => {}
        }
        let views: Vec<String> =
            s.views.iter().filter(|v| v.uses.contains(c)).map(|v| format!("view {}", v.label)).collect();
        let triggers: Vec<String> = s
            .triggers
            .iter()
            .filter(|t| t.uses.contains(c) && !a.dropped_triggers.contains(&t.name))
            .map(|t| format!("trigger {}", t.name))
            .collect();
        let users = [views.clone(), triggers.clone()].concat();
        if !users.is_empty() {
            let many = users.len() > 1;
            let fix = if triggers.is_empty() {
                format!("Change {} in a SQL tab first.", if many { "them" } else { "it" })
            } else {
                format!(
                    "Drop the trigger too (×), or change {} in a SQL tab first.",
                    if many { "them" } else { "it" }
                )
            };
            // MySQL and MariaDB drop the column anyway; the others refuse.
            match d {
                Dialect::Mysql => {
                    add(
                        false,
                        format!(
                            "{} use{} {c}. {db} drops it anyway, and {} will fail the next time {} used. {fix}",
                            and(users),
                            if many { "" } else { "s" },
                            if many { "they" } else { "it" },
                            if many { "they're" } else { "it's" }
                        ),
                        change.clone(),
                    );
                }
                Dialect::Postgres | Dialect::Sqlite => {
                    add(
                        true,
                        format!(
                            "Can't drop {c} yet: {} use{} it, and {db} won't drop a column that {} uses. {fix}",
                            and(users),
                            if many { "" } else { "s" },
                            match (views.is_empty(), triggers.is_empty()) {
                                (false, false) => "a view or trigger",
                                (false, true) => "a view",
                                _ => "a trigger",
                            }
                        ),
                        change.clone(),
                    );
                }
            }
        }
        match d {
            Dialect::Sqlite => {
                let shared = s
                    .indexes
                    .iter()
                    .any(|i| i.kind != IndexKind::Index && i.covers.len() > 1 && i.covers.contains(c))
                    || s.foreign_keys.iter().any(|k| k.columns.len() > 1 && k.columns.contains(c));
                if shared {
                    add(
                        true,
                        format!("{c} is in a key with other columns; change that key in a SQL tab first."),
                        change.clone(),
                    );
                }
            }
            Dialect::Postgres | Dialect::Mysql => {}
        }
    }
    for (c, to) in a.live_renames() {
        let change = Change::Renamed(c.clone());
        match d {
            Dialect::Postgres => {
                for t in
                    s.triggers.iter().filter(|t| t.uses.contains(&c) && !a.dropped_triggers.contains(&t.name))
                {
                    if let Some(function) = t.action.strip_prefix("runs ") {
                        add(
                            false,
                            format!(
                                "{} follows the rename, but its function {function} may name {c} in its code: check it in a SQL tab.",
                                t.name
                            ),
                            change.clone(),
                        );
                    }
                }
            }
            Dialect::Mysql => {
                let users: Vec<String> = s
                    .triggers
                    .iter()
                    .filter(|t| t.uses.contains(&c) && !a.dropped_triggers.contains(&t.name))
                    .map(|t| format!("trigger {}", t.name))
                    .chain(
                        s.views.iter().filter(|v| v.uses.contains(&c)).map(|v| format!("view {}", v.label)),
                    )
                    .collect();
                if !users.is_empty() {
                    let many = users.len() > 1;
                    add(
                        false,
                        format!(
                            "{} use{} {c} by name, and {db} doesn't change {}: {} will fail until changed to use {to}.",
                            and(users),
                            if many { "" } else { "s" },
                            if many { "them" } else { "it" },
                            if many { "they" } else { "it" }
                        ),
                        change.clone(),
                    );
                }
            }
            Dialect::Sqlite => {}
        }
    }
    for c in a.retyped.keys().filter(|c| !a.dropped.contains(*c)) {
        let change = Change::Retyped(c.clone());
        let keyed = s.foreign_keys.iter().any(|k| k.columns.contains(c))
            || s.referenced_by.iter().any(|r| r.refers_to.contains(c));
        if keyed {
            add(
                true,
                format!(
                    "{c} is part of a foreign key: change its type in a SQL tab, with the key's other side."
                ),
                change.clone(),
            );
        }
        match d {
            Dialect::Postgres => {
                for v in s.views.iter().filter(|v| v.uses.contains(c)) {
                    if v.materialized {
                        add(
                            true,
                            format!(
                                "Materialized view {} uses {c}, and PostgreSQL won't change its type: change the view in a SQL tab first.",
                                v.label
                            ),
                            change.clone(),
                        );
                    } else {
                        add(
                            false,
                            format!(
                                "{} uses {c}, so OttoSQL drops the view and puts it back around the change; its grants and comment don't come back.",
                                v.label
                            ),
                            change.clone(),
                        );
                    }
                }
            }
            Dialect::Mysql | Dialect::Sqlite => {}
        }
    }
    // A new table's columns are made with it, not added to rows.
    let creating = a.create.is_some();
    for c in a.added.iter().filter(|_| !creating) {
        // SQLite adds a NOT NULL column only with a default, rows or not.
        let needs_default = match d {
            Dialect::Sqlite => true,
            Dialect::Postgres | Dialect::Mysql => has_rows,
        };
        if !c.nullable && c.default.is_none() && needs_default {
            let why = if has_rows {
                "the table has rows"
            } else {
                "SQLite adds columns only with a default for the rows"
            };
            add(
                true,
                format!(
                    "{} is NOT NULL with no default, but {why}: give it a default, or allow NULL.",
                    c.name
                ),
                Change::Added(c.id),
            );
        }
    }
    let taken = |name: &str, id: u64| a.names_in_use(s, id).iter().any(|n| n.eq_ignore_ascii_case(name));
    let gone = |c: &ColumnRef| matches!(c, ColumnRef::Existing(n) if a.dropped.contains(n));
    for index in &a.new_indexes {
        let change = Change::NewIndex(index.id);
        if !index.name.is_empty() && taken(&index.name, index.id) {
            add(
                true,
                format!("The table has something named {} already: give the index another name.", index.name),
                change.clone(),
            );
        }
        if index.columns.iter().any(gone) {
            add(true, "A new index is on a column being dropped.".to_owned(), change.clone());
        }
        let condition = index.condition.as_deref().map(str::trim).unwrap_or_default();
        if !condition.is_empty() {
            if !can.index_conditions {
                add(true, format!("{db} has no indexes with a condition: take it out."), change.clone());
            }
            if sql::tokens(condition, d).iter().any(|t| &condition[t.range.clone()] == ";") {
                add(true, "A condition is one expression, without ;.".to_owned(), change.clone());
            }
            if let Some(c) = a.dropped.iter().find(|c| mentions(condition, c)) {
                add(true, format!("The condition names {c}, which is being dropped."), change);
            }
        }
    }
    // A key or check changed but keeping its name has it already: on MySQL a
    // key's index is named as the key is, and stays when it's dropped.
    let kept = |name: &str, replaces: &Option<String>| replaces.as_deref() == Some(name);
    for key in &a.new_keys {
        let change = Change::NewKey(key.id);
        let name = a.key_name(key, "", s);
        if !key.name.is_empty() && taken(&key.name, key.id) && !kept(&key.name, &key.replaces) {
            add(
                true,
                format!("The table has something named {name} already: give the key another name."),
                change.clone(),
            );
        }
        if key.columns.iter().any(gone) {
            add(true, format!("{name} is on a column being dropped."), change.clone());
        }
        // The two sides' types: text against text, numbers against numbers,
        // and MySQL wants the very same type.
        for ((c, target), target_type) in key.columns.iter().zip(&key.target_columns).zip(&key.target_types) {
            let from = match c {
                ColumnRef::Existing(n) => a
                    .retyped
                    .get(n)
                    .cloned()
                    .or_else(|| s.columns.iter().find(|x| &x.name == n).map(|x| x.type_name.clone())),
                ColumnRef::Added(id) => a.added.iter().find(|x| x.id == *id).map(|x| x.type_name.clone()),
            };
            let Some(from) = from else { continue };
            let (x, y) = (kind_of(&from), kind_of(target_type));
            let numbers = |k: TypeKind| matches!(k, TypeKind::Int | TypeKind::Number);
            let alike = matches!((x, y), (TypeKind::Text(_), TypeKind::Text(_)))
                || x == y
                || (numbers(x) && numbers(y));
            let column = a.name_of(c);
            if !alike {
                add(
                    true,
                    format!(
                        "{column} is {} and {}.{target} is {}: a foreign key's columns need matching types.",
                        d.type_label(&from),
                        key.target_label,
                        d.type_label(target_type)
                    ),
                    change.clone(),
                );
            } else if exact_key_types && numbers(x) && !from.eq_ignore_ascii_case(target_type) {
                add(
                    true,
                    format!(
                        "{db} wants a foreign key's columns to have the same type on both sides: {column} is {from}, {}.{target} is {target_type}.",
                        key.target_label
                    ),
                    change.clone(),
                );
            }
        }
        let names: Vec<String> = key.columns.iter().map(|c| a.name_of(c)).collect();
        let same = s.foreign_keys.iter().find(|k| {
            !a.dropped_keys.contains(&key_id(k))
                && k.target == key.target
                && k.columns.iter().map(|c| a.renamed.get(c).unwrap_or(c)).eq(names.iter())
                && k.target_columns == key.target_columns
        });
        if let Some(k) = same {
            add(
                false,
                format!(
                    "{} already points {} at {}.{}: a second key adds nothing but its own checks.",
                    k.name.as_deref().unwrap_or("A key"),
                    names.join(", "),
                    key.target_label,
                    key.target_columns.join(", ")
                ),
                change,
            );
        }
    }
    for check in &a.new_checks {
        let change = Change::NewCheck(check.id);
        if !check.name.is_empty() && taken(&check.name, check.id) && !kept(&check.name, &check.replaces) {
            add(
                true,
                format!("The table has something named {} already: give the check another name.", check.name),
                change.clone(),
            );
        }
        // One expression, never a second statement.
        if sql::tokens(&check.expression, d).iter().any(|t| &check.expression[t.range.clone()] == ";") {
            add(true, "A check is one expression, without ;.".to_owned(), change.clone());
        }
        if let Some(c) = a.dropped.iter().find(|c| mentions(&check.expression, c)) {
            add(true, format!("A new check names {c}, which is being dropped."), change);
        }
    }
    if !can.move_columns
        && !creating
        && let Some(c) = a.moved.first()
    {
        add(
            true,
            format!("{db} can't change the order of columns: that takes a new table, in a SQL tab."),
            Change::Moved(c.clone()),
        );
    }
    if !can.column_comments
        && let Some(c) = a.comments.keys().next()
    {
        add(true, format!("{db} keeps no comments on columns of its own."), Change::Comment(c.clone()));
    }
    if let Some(new) = &a.create {
        if new.name.trim().is_empty() {
            out.push(Trouble { block: true, text: "The new table needs a name.".to_owned(), change: None });
        }
        if a.added.is_empty() {
            out.push(Trouble { block: true, text: "The new table needs a column.".to_owned(), change: None });
        }
        for c in a.added.iter().filter(|c| c.name.trim().is_empty()) {
            out.push(Trouble {
                block: true,
                text: "A column needs a name.".to_owned(),
                change: Some(Change::Added(c.id)),
            });
        }
        // The id it started with, no longer numbered: say why.
        if let Some(id) = new.numbered
            && a.numbered(d).is_none()
            && let Some(c) = a.added.iter().find(|c| c.id == id)
        {
            let why = match d {
                Dialect::Postgres => format!("{db} numbers only an integer column"),
                Dialect::Mysql => format!("{db} numbers only an integer column first in the primary key"),
                Dialect::Sqlite => {
                    "SQLite numbers only an INTEGER column that's the whole primary key".to_owned()
                }
            };
            out.push(Trouble {
                block: false,
                text: format!("{why}, so {} won't be numbered: each row needs it given.", c.name),
                change: Some(Change::Added(id)),
            });
        }
    }
    out
}

// ---------- Checking the rows ----------

/// A read-only look at the rows, for a change that depends on them. Columns
/// are named as they are now, before any rename.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Probe {
    /// Do the values convert to the new type? `from` is the type the column has now: when it and
    /// `to` are both numbers, values are compared as numbers, so 100.00 → 100 isn't a change.
    Type { column: String, from: String, to: String },
    /// Are there NULLs?
    NotNull { column: String },
    /// Do rows repeat? Among those an index's condition covers, if it has one.
    Unique { columns: Vec<String>, condition: Option<String> },
    /// How many rows does an index's condition cover? (And does it run?)
    Covers { condition: String },
    /// Do rows point at nothing in the target?
    Key { columns: Vec<String>, target: TableRef, target_columns: Vec<String> },
    /// Do rows fail it? Its columns named as they are now.
    Check { expression: String },
}

/// The probes the staged changes need, each with its change. `s` is the table as it is now.
pub fn probes(a: &Alter, d: Dialect, can: Can, s: &Structure) -> Vec<(Probe, Change)> {
    let mut out = Vec::new();
    // A new table has no rows to look at.
    if a.create.is_some() {
        return out;
    }
    for (c, to) in &a.retyped {
        if !a.dropped.contains(c) && can.typed_columns {
            let from = s.columns.iter().find(|col| col.name == *c).map(|col| col.type_name.clone());
            out.push((
                Probe::Type { column: c.clone(), from: from.unwrap_or_default(), to: to.clone() },
                Change::Retyped(c.clone()),
            ));
        }
    }
    for (c, allows) in &a.nullable {
        if !allows && !a.dropped.contains(c) {
            out.push((Probe::NotNull { column: c.clone() }, Change::Nullable(c.clone())));
        }
    }
    // A check or condition names columns as they'll be; the rows have them as they are.
    let back: BTreeMap<String, String> =
        a.renamed.iter().map(|(old, new)| (new.clone(), old.clone())).collect();
    for index in &a.new_indexes {
        // A new column holds only NULLs, which never repeat.
        let existing: Option<Vec<String>> = index
            .columns
            .iter()
            .map(|c| match c {
                ColumnRef::Existing(n) => Some(n.clone()),
                ColumnRef::Added(_) => None,
            })
            .collect();
        let condition = index.condition.as_deref().map(str::trim).filter(|c| !c.is_empty());
        // One naming a new column can't be tried on the rows yet.
        let checkable =
            condition.filter(|c| !c.contains(';') && !a.added.iter().any(|n| mentions(c, &n.name)));
        let condition_now = checkable.map(|c| rename_identifiers(c, d, "", &back));
        if index.unique
            && let Some(columns) = existing
            && condition.is_none() == condition_now.is_none()
        {
            out.push((
                Probe::Unique { columns, condition: condition_now.clone() },
                Change::NewIndex(index.id),
            ));
        }
        if let Some(condition) = condition_now
            && can.index_conditions
        {
            out.push((Probe::Covers { condition }, Change::NewIndex(index.id)));
        }
    }
    // A new column holds only NULLs, which point at nothing and pass any check.
    let existing = |columns: &[ColumnRef]| -> Option<Vec<String>> {
        columns
            .iter()
            .map(|c| match c {
                ColumnRef::Existing(n) if !a.dropped.contains(n) => Some(n.clone()),
                _ => None,
            })
            .collect()
    };
    for key in &a.new_keys {
        if let Some(columns) = existing(&key.columns) {
            let probe = Probe::Key {
                columns,
                target: key.target.clone(),
                target_columns: key.target_columns.clone(),
            };
            out.push((probe, Change::NewKey(key.id)));
        }
    }
    for check in &a.new_checks {
        let expression = check.expression.trim();
        let new = a.added.iter().any(|c| mentions(expression, &c.name));
        if !expression.is_empty() && !new && !expression.contains(';') {
            let expression = rename_identifiers(expression, d, "", &back);
            out.push((Probe::Check { expression }, Change::NewCheck(check.id)));
        }
    }
    out
}

/// What a probe found.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub level: Level,
    /// Under the changed cell: "✓ all 1,204 fit".
    pub short: String,
    /// In the preview.
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Block,
}

impl Finding {
    fn new(level: Level, short: impl Into<String>, text: impl Into<String>) -> Self {
        Finding { level, short: short.into(), text: text.into() }
    }
}

/// The query a probe runs: one row of counts and examples, all as text.
pub fn probe_sql(probe: &Probe, d: Dialect, table: &TableRef) -> Option<String> {
    let t = d.qualified(table);
    let q = |n: &str| d.quote(n);
    Some(match probe {
        Probe::NotNull { column } => format!("SELECT count(*) FROM {t} WHERE {} IS NULL", q(column)),
        Probe::Key { columns, target, target_columns } => {
            let text = |c: &str| match d {
                Dialect::Postgres => format!("child.{}::text", q(c)),
                Dialect::Mysql => format!("CAST(child.{} AS CHAR)", q(c)),
                Dialect::Sqlite => format!("CAST(child.{} AS TEXT)", q(c)),
            };
            let present: Vec<String> =
                columns.iter().map(|c| format!("child.{} IS NOT NULL", q(c))).collect();
            let matched: Vec<String> = columns
                .iter()
                .zip(target_columns)
                .map(|(c, tc)| format!("parent.{} = child.{}", q(tc), q(c)))
                .collect();
            format!(
                "SELECT count(*), min({}) FROM {t} AS child WHERE {} AND NOT EXISTS (SELECT 1 FROM {} AS parent WHERE {})",
                text(&columns[0]),
                present.join(" AND "),
                d.qualified(target),
                matched.join(" AND ")
            )
        }
        Probe::Check { expression } => format!("SELECT count(*) FROM {t} WHERE NOT ({expression})"),
        Probe::Covers { condition } => {
            format!("SELECT count(*), count(CASE WHEN ({condition}) THEN 1 END) FROM {t}")
        }
        Probe::Unique { columns, condition } => {
            let list: Vec<String> = columns.iter().map(|c| q(c)).collect();
            let mut present: Vec<String> = list.iter().map(|c| format!("{c} IS NOT NULL")).collect();
            present.extend(condition.iter().map(|c| format!("({c})")));
            format!(
                "SELECT count(*), coalesce(sum(n), 0) FROM (SELECT count(*) AS n FROM {t} WHERE {} GROUP BY {} HAVING count(*) > 1) AS repeats",
                present.join(" AND "),
                list.join(", ")
            )
        }
        Probe::Type { column, from, to } => {
            let c = q(column);
            let limit = match kind_of(to) {
                TypeKind::Text(Some(n)) => Some(n),
                _ => None,
            };
            // Number to number, a value changes only if the number does: 100.00 as an integer
            // reads "100", which is no change, and 19.99 reads "20", which is. As text, both would.
            let number = |t: &str| matches!(kind_of(t), TypeKind::Int | TypeKind::Number);
            let numbers = number(from) && number(to);
            match d {
                Dialect::Postgres => {
                    let differs = if numbers {
                        format!("({c}::{to})::numeric IS DISTINCT FROM {c}::numeric")
                    } else {
                        format!("({c}::{to})::text IS DISTINCT FROM {c}::text")
                    };
                    let long = limit.map_or("0".to_owned(), |n| {
                        format!("count(*) FILTER (WHERE char_length({c}::text) > {n})")
                    });
                    let long_eg = limit.map_or("NULL".to_owned(), |n| {
                        format!("max({c}::text) FILTER (WHERE char_length({c}::text) > {n})")
                    });
                    // A cast to varchar(n) cuts long values short instead of failing.
                    let (differs, eg) = if limit.is_some() {
                        ("0".to_owned(), "NULL".to_owned())
                    } else {
                        (
                            format!("count(*) FILTER (WHERE {differs})"),
                            format!("min({c}::text || ' → ' || ({c}::{to})::text) FILTER (WHERE {differs})"),
                        )
                    };
                    format!("SELECT count({c}), {differs}, {eg}, {long}, {long_eg} FROM {t}")
                }
                Dialect::Mysql => {
                    let cast = mysql_cast(to)?;
                    // Each number as it reads, so a FLOAT's 0.1 isn't its stored 0.100000001….
                    let differs = if numbers {
                        format!(
                            "NOT (CAST(CAST(CAST({c} AS {cast}) AS CHAR) AS DECIMAL(65,30)) <=> CAST(CAST({c} AS CHAR) AS DECIMAL(65,30)))"
                        )
                    } else {
                        format!("NOT (CAST(CAST({c} AS {cast}) AS CHAR) <=> CAST({c} AS CHAR))")
                    };
                    let long = limit.map_or("0".to_owned(), |n| format!("SUM(CHAR_LENGTH({c}) > {n})"));
                    let long_eg = limit.map_or("NULL".to_owned(), |n| {
                        format!("MAX(CASE WHEN CHAR_LENGTH({c}) > {n} THEN {c} END)")
                    });
                    let (differs, eg) = if limit.is_some() {
                        ("0".to_owned(), "NULL".to_owned())
                    } else {
                        (
                            format!("SUM({c} IS NOT NULL AND {differs})"),
                            format!(
                                "MIN(CASE WHEN {c} IS NOT NULL AND {differs} THEN CONCAT(CAST({c} AS CHAR), ' → ', COALESCE(CAST(CAST({c} AS {cast}) AS CHAR), 'NULL')) END)"
                            ),
                        )
                    };
                    format!("SELECT COUNT({c}), {differs}, {eg}, {long}, {long_eg} FROM {t}")
                }
                Dialect::Sqlite => return None,
            }
        }
    })
}

/// MySQL's CAST takes only some types; the nearest one, if any.
fn mysql_cast(type_name: &str) -> Option<String> {
    let t = type_name.trim().to_ascii_lowercase();
    let base = t.split(['(', ' ']).next().unwrap_or("");
    Some(match base {
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" | "year" => {
            if t.contains("unsigned") { "UNSIGNED".into() } else { "SIGNED".into() }
        }
        "decimal" | "numeric" => match t.split_once('(') {
            Some((_, args)) => format!("DECIMAL({})", args.split_once(')').map_or(args, |(inner, _)| inner)),
            None => "DECIMAL".into(),
        },
        "float" | "double" | "real" => "DOUBLE".into(),
        "char" | "varchar" | "text" | "tinytext" | "mediumtext" | "longtext" | "enum" | "set" => {
            "CHAR".into()
        }
        "date" => "DATE".into(),
        "datetime" | "timestamp" => "DATETIME".into(),
        "time" => "TIME".into(),
        "json" => "JSON".into(),
        _ => return None,
    })
}

/// Reads a probe's row into what it means.
pub fn finding(probe: &Probe, d: Dialect, server: &str, row: &[Option<String>], label: &str) -> Finding {
    let n = |i: usize| {
        row.get(i).cloned().flatten().and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(0.0) as u64
    };
    let s = |i: usize| row.get(i).cloned().flatten();
    match probe {
        Probe::Key { columns, target, target_columns } => {
            let (list, to) = (columns.join(", "), format!("{}.{}", target.name, target_columns.join(", ")));
            match n(0) {
                0 => Finding::new(
                    Level::Ok,
                    "✓ every row has a match",
                    format!("Checked first, read-only: every {list} in {label} is in {to}."),
                ),
                orphans => {
                    let eg = s(1).map(|v| format!(", e.g. {}", cut(&v))).unwrap_or_default();
                    Finding::new(
                        Level::Block,
                        format!(
                            "✕ {} {} at nothing",
                            thousands(orphans),
                            if orphans == 1 { "points" } else { "point" }
                        ),
                        format!(
                            "{} of {label} {} a {list} that isn't in {to}{eg}: fix them first, or the database won't add the key.",
                            plural(orphans, "row", "rows"),
                            if orphans == 1 { "has" } else { "have" }
                        ),
                    )
                }
            }
        }
        Probe::Check { expression } => match n(0) {
            0 => Finding::new(
                Level::Ok,
                "✓ every row passes",
                format!("Checked first, read-only: every row passes {expression}."),
            ),
            fails => Finding::new(
                Level::Block,
                format!("✕ {} {}", plural(fails, "row", "rows"), if fails == 1 { "fails" } else { "fail" }),
                format!(
                    "{} of {label} {} {expression}: fix them first, or the database won't add the check.",
                    plural(fails, "row", "rows"),
                    if fails == 1 { "fails" } else { "fail" }
                ),
            ),
        },
        Probe::NotNull { column } => match n(0) {
            0 => Finding::new(
                Level::Ok,
                "✓ no NULLs",
                format!("Checked first, read-only: no NULLs in {column}."),
            ),
            nulls => Finding::new(
                Level::Block,
                format!("✕ {}", plural(nulls, "NULL", "NULLs")),
                format!(
                    "{} of {label} {} NULL in {column}: fill {} in first, then make it NOT NULL.",
                    plural(nulls, "row", "rows"),
                    if nulls == 1 { "has" } else { "have" },
                    if nulls == 1 { "it" } else { "them" }
                ),
            ),
        },
        Probe::Covers { .. } => {
            let (all, covered) = (n(0), n(1));
            Finding::new(
                Level::Ok,
                format!("✓ covers {} of {}", thousands(covered), plural(all, "row", "rows")),
                format!(
                    "Checked first, read-only: the condition covers {} of the {}.",
                    thousands(covered),
                    plural(all, "row", "rows")
                ),
            )
        }
        Probe::Unique { columns, .. } => match (n(0), n(1)) {
            (0, _) => Finding::new(
                Level::Ok,
                "✓ no repeats",
                format!("Checked first, read-only: no two rows share {}.", columns.join(", ")),
            ),
            (_, rows) => Finding::new(
                Level::Block,
                format!("✕ {} rows repeat", thousands(rows)),
                format!(
                    "{} rows share their {} with another row, so a unique index can't be built.",
                    thousands(rows),
                    columns.join(", ")
                ),
            ),
        },
        Probe::Type { column, to, .. } => {
            let (values, differ, long) = (n(0), n(1), n(3));
            if long > 0 {
                let eg = s(4).map(|v| format!(", e.g. {}", cut(&v))).unwrap_or_default();
                let limit = match kind_of(to) {
                    TypeKind::Text(Some(l)) => l,
                    _ => 0,
                };
                return Finding::new(
                    Level::Block,
                    format!("✕ {} too long", thousands(long)),
                    format!(
                        "{} in {column} {} longer than {limit} characters{eg}.",
                        plural(long, "value", "values"),
                        if long == 1 { "is" } else { "are" }
                    ),
                );
            }
            if differ > 0 {
                let eg = s(2).map(|v| format!(", e.g. {}", cut(&v))).unwrap_or_default();
                let strict = match d {
                    Dialect::Mysql => format!(" {server} in strict mode may refuse the change instead."),
                    Dialect::Postgres | Dialect::Sqlite => String::new(),
                };
                return Finding::new(
                    Level::Warn,
                    format!("! {} change", thousands(differ)),
                    format!(
                        "{} in {column} read{} differently as {to}{eg}.{strict}",
                        plural(differ, "value", "values"),
                        if differ == 1 { "s" } else { "" }
                    ),
                );
            }
            if values == 0 {
                return Finding::new(
                    Level::Ok,
                    "✓ no values yet",
                    format!("{column} holds no values yet, so any type fits."),
                );
            }
            Finding::new(
                Level::Ok,
                format!("✓ all {} fit", thousands(values)),
                format!("Checked first, read-only: all {} values in {column} fit {to}.", thousands(values)),
            )
        }
    }
}

/// A probe that failed to run: a cast that errors is an answer too.
pub fn failed_finding(probe: &Probe, message: &str) -> Finding {
    match probe {
        Probe::Type { column, to, .. } => Finding::new(
            Level::Block,
            "✕ some don't convert",
            format!("Some values in {column} don't convert to {to}: {message}"),
        ),
        Probe::Key { .. } => Finding::new(
            Level::Block,
            "✕ can't be checked",
            format!("The key can't be checked against the rows: {message}"),
        ),
        Probe::Check { .. } => {
            Finding::new(Level::Block, "✕ doesn't run", format!("The check doesn't run: {message}"))
        }
        Probe::Covers { .. } => {
            Finding::new(Level::Block, "✕ doesn't run", format!("The condition doesn't run: {message}"))
        }
        _ => Finding::new(
            Level::Warn,
            "! couldn't check",
            format!("OttoSQL couldn't check the rows ({message}); Commit will say if they don't fit."),
        ),
    }
}

/// Runs a probe, read-only, and says what it found.
pub async fn probe(session: &super::Session, table: &TableRef, probe: &Probe, label: &str) -> Finding {
    let d = session.dialect();
    if let Probe::Type { column, .. } = probe
        && !session.can().typed_columns
    {
        return sqlite_type_finding(column);
    }
    let Some(sql) = probe_sql(probe, d, table) else {
        let to = match probe {
            Probe::Type { to, .. } => to.as_str(),
            _ => "it",
        };
        return Finding::new(
            Level::Warn,
            "! can't check ahead",
            format!("OttoSQL can't check {to} ahead of time; Commit will say if a value doesn't fit."),
        );
    };
    match super::check::first_row(session, &sql).await {
        Ok(row) => finding(probe, d, session.server(), &row, label),
        Err(super::check::Unanswered::TookTooLong(limit)) => {
            unchecked_finding(probe, d, session.server(), limit)
        }
        Err(super::check::Unanswered::Failed(f)) => failed_finding(probe, &f.message),
    }
}

/// A probe that ran past its time limit, as one on a big table does: that isn't a value that
/// doesn't fit, so it doesn't block. It says what the database checks itself when Commit runs it,
/// and, for a new type, what it doesn't.
pub fn unchecked_finding(probe: &Probe, d: Dialect, server: &str, limit: std::time::Duration) -> Finding {
    let mysql = d == Dialect::Mysql;
    let then = match probe {
        Probe::Type { to, .. } => {
            let strict = if mysql {
                format!(" Outside strict mode, {server} changes those too.")
            } else {
                String::new()
            };
            format!(
                "The database refuses a value that doesn't convert to {to}, but may change others without \
                 a word, rounding a number with decimals to fit an integer.{strict} If the table is that \
                 big, the change itself takes longer still, and locks the table while it runs."
            )
        }
        Probe::NotNull { column } => {
            let strict = if mysql {
                format!(" Outside strict mode, {server} fills them in instead.")
            } else {
                String::new()
            };
            format!(
                "The database checks every row itself as it makes {column} NOT NULL, and refuses the change \
                 if one is NULL.{strict}"
            )
        }
        Probe::Unique { columns, .. } => format!(
            "The database checks every row itself as it builds the index, and refuses it if two share {}.",
            columns.join(", ")
        ),
        Probe::Covers { .. } => "The database runs the condition itself as it builds the index, and refuses \
                                 the index if the condition doesn't run."
            .to_owned(),
        Probe::Key { .. } => "The database checks every row itself as it adds the key, and refuses it if \
                              one points at nothing."
            .to_owned(),
        Probe::Check { .. } => {
            "The database checks every row itself as it adds the check, and refuses it if a row fails it."
                .to_owned()
        }
    };
    Finding::new(
        Level::Warn,
        "! not checked",
        format!("Not checked: reading the rows took longer than {} s. {then}", limit.as_secs()),
    )
}

/// SQLite keeps any value in any column; its rebuild copies them as they are.
pub fn sqlite_type_finding(column: &str) -> Finding {
    Finding::new(
        Level::Ok,
        "✓ copied as they are",
        format!("SQLite keeps any value in any column: the rebuild copies {column}'s values as they are."),
    )
}

fn cut(value: &str) -> String {
    let one: String = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 48 { format!("{}…", one.chars().take(47).collect::<String>()) } else { one }
}

/// "1 row", "1,204 rows".
fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n), if n == 1 { one } else { many })
}

pub(super) fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ---------- The DDL after Commit ----------

/// How a line of the DDL changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Same,
    Added,
    Changed,
    Dropped,
}

/// The DDL as it will read after Commit, line by line: changed lines edited,
/// dropped ones kept (to strike through), new ones added. Lines keep what
/// they define, so pointing still links them.
pub fn after_ddl(a: &Alter, d: Dialect, table: &TableRef, s: &Structure) -> Vec<(String, Mark, Vec<Item>)> {
    // A new table's is all new: what Commit runs.
    if let Some(new) = &a.create {
        let plan = create_plan(a, new, d, table, s);
        return plan
            .steps
            .iter()
            .flat_map(|step| step.preview.lines())
            .map(|line| (line.to_owned(), Mark::Added, Vec::new()))
            .collect();
    }
    let renames = a.live_renames();
    let mut out: Vec<(String, Mark, Vec<Item>)> = Vec::new();
    // Each column's definition line, to move columns and add new ones after them.
    let mut column_lines: Vec<(usize, ColumnRef)> = Vec::new();
    let mut table_end = None;
    // SQLite's unique keys changed where they're written, and the ON CONFLICT
    // of one taken off its column.
    let (mut in_place, mut conflicts): (Vec<u64>, Vec<(u64, String)>) = (Vec::new(), Vec::new());
    let sqlite = match d {
        Dialect::Sqlite => true,
        Dialect::Postgres | Dialect::Mysql => false,
    };
    let unique_change =
        |x: &Index| a.new_indexes.iter().find(|n| n.key && n.replaces.as_ref() == Some(&x.name));
    static NOTHING: Vec<Item> = Vec::new();
    for (line, items) in s.ddl.split('\n').zip(s.lines.iter().chain(std::iter::repeat(&NOTHING))) {
        let column = items.iter().find_map(|item| match item {
            Item::Column(i) => s.columns.get(*i).filter(|c| starts_with_name(line, &c.name)),
            _ => None,
        });
        // SQLite's own line for a unique key, found by its columns: a line
        // isn't always tied to its key (one with COLLATE isn't).
        let unique_here = unique_list(line).filter(|_| sqlite && column.is_none()).and_then(|(_, names)| {
            s.indexes.iter().find(|x| x.kind == IndexKind::UniqueKey && same_columns(&x.covers, &names))
        });
        let changed_unique = unique_here.and_then(unique_change);
        let dropped_index = unique_here.is_some_and(|x| a.dropped_indexes.contains(&x.name))
            || items.iter().any(|item| {
                matches!(item, Item::Index(i) if s.indexes.get(*i).is_some_and(|x| x.kind != IndexKind::PrimaryKey && a.dropped_indexes.contains(&x.name)))
            });
        let dropped_constraint = items.iter().any(|item| match item {
            Item::ForeignKey(i) => {
                s.foreign_keys.get(*i).is_some_and(|k| a.dropped_keys.contains(&key_id(k)))
            }
            Item::Check(i) => s.checks.get(*i).is_some_and(|c| a.dropped_checks.contains(&check_id(c))),
            _ => false,
        });
        let trigger = items.iter().find_map(|item| match item {
            Item::Trigger(i) => s.triggers.get(*i),
            _ => None,
        });
        // PostgreSQL's comments are lines of their own: COMMENT ON COLUMN.
        let comment_of = items.iter().find_map(|item| match item {
            Item::Column(i) if line.starts_with("COMMENT ON COLUMN") => s.columns.get(*i),
            _ => None,
        });
        let (text, mark) = if let Some(c) = column {
            column_lines.push((out.len(), ColumnRef::Existing(c.name.clone())));
            if a.dropped.contains(&c.name) {
                (line.to_owned(), Mark::Dropped)
            } else {
                // MySQL restates a column whole, its comment with it.
                let comment = match d {
                    Dialect::Mysql => a.comments.get(&c.name).map(|v| v.as_deref()),
                    Dialect::Postgres | Dialect::Sqlite => None,
                };
                let edit = ColumnEdit {
                    name: None,
                    type_name: a.retyped.get(&c.name).map(String::as_str),
                    nullable: a.nullable.get(&c.name).copied(),
                    default: a.defaults.get(&c.name).map(|v| v.as_deref()),
                    comment,
                };
                let mut renamed = rename_identifiers(line, d, &table.name, &renames);
                // A key or check written on the column (SQLite) goes with its drop.
                let same = |n: &str| n.eq_ignore_ascii_case(&c.name);
                if s.foreign_keys.iter().any(|k| {
                    a.dropped_keys.contains(&key_id(k)) && k.columns.len() == 1 && same(&k.columns[0])
                }) {
                    renamed = remove_references(&renamed);
                }
                for check in s.checks.iter().filter(|k| {
                    a.dropped_checks.contains(&check_id(k)) && k.column.as_deref().is_some_and(same)
                }) {
                    renamed = remove_check(&renamed, &check.expression);
                }
                if let Some(x) = s.indexes.iter().find(|x| {
                    sqlite
                        && x.kind == IndexKind::UniqueKey
                        && a.dropped_indexes.contains(&x.name)
                        && x.covers.len() == 1
                        && same(&x.covers[0])
                }) && let Some((def, conflict)) = take_unique(&renamed)
                {
                    renamed = def;
                    if let Some((n, conflict)) = unique_change(x).zip(conflict) {
                        conflicts.push((n.id, conflict));
                    }
                }
                let changed = renamed != line
                    || edit.type_name.is_some()
                    || edit.nullable.is_some()
                    || edit.default.is_some()
                    || edit.comment.is_some();
                if changed {
                    let indent = &renamed[..renamed.len() - renamed.trim_start().len()];
                    let (def, tail) = split_tail(renamed.trim_start());
                    let def = edit_column_def(def, d, &edit);
                    (format!("{indent}{def}{tail}"), Mark::Changed)
                } else {
                    (line.to_owned(), Mark::Same)
                }
            }
        } else if let Some(c) =
            comment_of.filter(|c| a.comments.contains_key(&c.name) && !a.dropped.contains(&c.name))
        {
            match a.comments.get(&c.name).cloned().flatten() {
                Some(text) => {
                    let name = d.quote(a.renamed.get(&c.name).unwrap_or(&c.name));
                    (format!("{};", comment_on(&d.qualified(table), &name, Some(&text))), Mark::Changed)
                }
                None => (line.to_owned(), Mark::Dropped),
            }
        } else if let Some(n) = changed_unique {
            in_place.push(n.id);
            let edited = with_unique_columns(line, &existing_names(a, n));
            (rename_identifiers(&edited, d, &table.name, &renames), Mark::Changed)
        } else if dropped_index
            || dropped_constraint
            || trigger.is_some_and(|t| a.dropped_triggers.contains(&t.name))
        {
            (line.to_owned(), Mark::Dropped)
        } else {
            // MySQL's triggers don't follow a rename.
            let triggers_follow = match d {
                Dialect::Mysql => false,
                Dialect::Postgres | Dialect::Sqlite => true,
            };
            let renamed = if trigger.is_some() && !triggers_follow {
                line.to_owned()
            } else {
                rename_identifiers(line, d, &table.name, &renames)
            };
            let mark = if renamed != line { Mark::Changed } else { Mark::Same };
            (renamed, mark)
        };
        if table_end.is_none() && line.trim_start().starts_with(')') {
            table_end = Some(out.len());
        }
        out.push((text, mark, items.clone()));
    }
    // New columns after the last column, with commas where the list needs them.
    if let Some(&(at, _)) = column_lines.last()
        && !a.added.is_empty()
    {
        let indent = {
            let line = &out[at].0;
            line[..line.len() - line.trim_start().len()].to_owned()
        };
        let (def, tail) = split_tail(out[at].0.trim_start());
        // Written as the other names are: quoted or not.
        let like = def.split_whitespace().next().unwrap_or("").to_owned();
        let more = tail.trim_start().starts_with(',');
        if !more {
            out[at].0 = format!("{indent}{def},{tail}");
        }
        for (n, c) in a.added.iter().enumerate() {
            let comma = if more || n + 1 < a.added.len() { "," } else { "" };
            let def = column_def_named(&written_like(&like, &c.name, d), c, d);
            out.insert(at + 1 + n, (format!("{indent}{def}{comma}"), Mark::Added, Vec::new()));
            column_lines.push((at + 1 + n, ColumnRef::Added(c.id)));
        }
        table_end = table_end.map(|e| e + a.added.len());
    }
    // Moved columns: each slot keeps its comma; the definitions, and their
    // comments, change places.
    if !a.moved.is_empty() {
        let pieces: Vec<(ColumnRef, String, String, Mark, Vec<Item>)> = column_lines
            .iter()
            .map(|(i, c)| {
                let (text, mark, items) = &out[*i];
                let (def, tail) = split_tail(text.trim_start());
                let note = tail.trim_start().trim_start_matches(',').to_owned();
                (c.clone(), def.to_owned(), note, *mark, items.clone())
            })
            .collect();
        let order = a.columns_in_order(s);
        let mut sorted: Vec<&(ColumnRef, String, String, Mark, Vec<Item>)> = pieces.iter().collect();
        sorted.sort_by_key(|p| order.iter().position(|c| *c == p.0).unwrap_or(usize::MAX));
        for ((slot, _), piece) in column_lines.iter().zip(sorted) {
            let line = &out[*slot].0;
            let indent = line[..line.len() - line.trim_start().len()].to_owned();
            let comma = if split_tail(line.trim_start()).1.trim_start().starts_with(',') { "," } else { "" };
            let note = if piece.2.is_empty() { String::new() } else { format!(" {}", piece.2.trim_start()) };
            let mark =
                if piece.3 == Mark::Same && a.moved.contains(&piece.0) { Mark::Changed } else { piece.3 };
            out[*slot] = (format!("{indent}{}{comma}{note}", piece.1), mark, piece.4.clone());
        }
    }
    // New keys and checks at the end of the table's definition.
    let unique_keys: Vec<&NewIndex> =
        a.new_indexes.iter().filter(|i| i.key && !in_place.contains(&i.id)).collect();
    if let Some(end) = table_end
        && (!a.new_keys.is_empty() || !a.new_checks.is_empty() || !unique_keys.is_empty())
    {
        let last = (0..end).rev().find(|&i| !out[i].0.trim().is_empty() && out[i].1 != Mark::Dropped);
        let indent = last.map_or("    ".to_owned(), |i| {
            let line = &out[i].0;
            line[..line.len() - line.trim_start().len()].to_owned()
        });
        if let Some(i) = last {
            let (def, tail) = split_tail(out[i].0.trim_start());
            if !tail.trim_start().starts_with(',') {
                out[i].0 = format!("{indent}{def},{tail}");
            }
        }
        let mut lines: Vec<String> = unique_keys
            .iter()
            .map(|i| {
                let conflict = conflicts.iter().find(|(id, _)| *id == i.id).map(|(_, c)| format!(" {c}"));
                format!("{}{}", key_line(a, i, d, table, s), conflict.unwrap_or_default())
            })
            .collect();
        lines.extend(a.new_keys.iter().map(|k| {
            format!("CONSTRAINT {} {}", d.quote(&a.key_name(k, &table.name, s)), key_clause(a, k, d))
        }));
        lines.extend(a.new_checks.iter().map(|c| {
            format!(
                "CONSTRAINT {} CHECK ({})",
                d.quote(&a.check_name(c, &table.name, s)),
                c.expression.trim()
            )
        }));
        let count = lines.len();
        for (n, text) in lines.into_iter().enumerate() {
            let comma = if n + 1 < count { "," } else { "" };
            out.insert(end + n, (format!("{indent}{text}{comma}"), Mark::Added, Vec::new()));
        }
        table_end = Some(end + count);
    }
    if a.new_indexes.iter().any(|i| !i.key) {
        let at = table_end.map_or(out.len(), |e| e + 1);
        for (n, index) in a.new_indexes.iter().filter(|i| !i.key).enumerate() {
            out.insert(
                at + n,
                (format!("{};", create_index(a, index, d, table, s)), Mark::Added, Vec::new()),
            );
        }
    }
    // PostgreSQL's new comments, as lines of their own at the end.
    match d {
        Dialect::Postgres => {
            let had = |c: &str| {
                s.ddl.split('\n').zip(&s.lines).any(|(l, items)| {
                    l.starts_with("COMMENT ON COLUMN")
                    && items.iter().any(
                        |i| matches!(i, Item::Column(k) if s.columns.get(*k).is_some_and(|x| x.name == c)),
                    )
                })
            };
            let mut fresh: Vec<String> = a
                .comments
                .iter()
                .filter(|(c, text)| text.is_some() && !had(c) && !a.dropped.contains(*c))
                .map(|(c, text)| {
                    let name = d.quote(a.renamed.get(c).unwrap_or(c));
                    format!("{};", comment_on(&d.qualified(table), &name, text.as_deref()))
                })
                .collect();
            fresh.extend(a.added.iter().filter(|c| c.comment.is_some()).map(|c| {
                format!("{};", comment_on(&d.qualified(table), &d.quote(&c.name), c.comment.as_deref()))
            }));
            for text in fresh {
                out.push((text, Mark::Added, Vec::new()));
            }
        }
        Dialect::Mysql | Dialect::Sqlite => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn customers() -> TableRef {
        TableRef { schema: Some("public".into()), name: "customers".into(), is_view: false }
    }

    #[test]
    fn a_column_definition_changes_only_where_asked() {
        let pg = Dialect::Postgres;
        let def = "mrr numeric(10,2) DEFAULT 0 NOT NULL";
        let edit = |e: ColumnEdit<'_>| edit_column_def(def, pg, &e);
        assert_eq!(
            edit(ColumnEdit { type_name: Some("numeric(12,2)"), ..Default::default() }),
            "mrr numeric(12,2) DEFAULT 0 NOT NULL"
        );
        assert_eq!(
            edit(ColumnEdit { nullable: Some(true), ..Default::default() }),
            "mrr numeric(10,2) DEFAULT 0"
        );
        assert_eq!(
            edit(ColumnEdit { default: Some(None), ..Default::default() }),
            "mrr numeric(10,2) NOT NULL"
        );
        assert_eq!(
            edit(ColumnEdit { default: Some(Some("5")), ..Default::default() }),
            "mrr numeric(10,2) DEFAULT 5 NOT NULL"
        );
        assert_eq!(
            edit(ColumnEdit { name: Some("Amount"), ..Default::default() }),
            "\"Amount\" numeric(10,2) DEFAULT 0 NOT NULL"
        );

        // PostgreSQL's casts and MySQL's attributes stay with their parts.
        assert_eq!(
            edit_column_def(
                "plan text DEFAULT 'starter'::text NOT NULL",
                pg,
                &ColumnEdit { default: Some(None), ..Default::default() }
            ),
            "plan text NOT NULL"
        );
        let my = "`email` varchar(255) COLLATE utf8mb4_bin NOT NULL DEFAULT '' COMMENT 'login'";
        assert_eq!(
            edit_column_def(
                my,
                Dialect::Mysql,
                &ColumnEdit { type_name: Some("varchar(320)"), nullable: Some(true), ..Default::default() }
            ),
            "`email` varchar(320) DEFAULT '' COMMENT 'login'"
        );
        assert_eq!(
            edit_column_def(
                "`n` int DEFAULT NULL",
                Dialect::Mysql,
                &ColumnEdit { nullable: Some(false), ..Default::default() }
            ),
            "`n` int NOT NULL DEFAULT NULL"
        );
        // SQLite: a column written without a type, and constraints in any order.
        let sq = Dialect::Sqlite;
        assert_eq!(
            edit_column_def("tags", sq, &ColumnEdit { type_name: Some("JSON"), ..Default::default() }),
            "tags JSON"
        );
        assert_eq!(
            edit_column_def(
                "signed_up DATE NOT NULL DEFAULT (date('now'))",
                sq,
                &ColumnEdit { default: Some(Some("CURRENT_DATE")), ..Default::default() }
            ),
            "signed_up DATE NOT NULL DEFAULT CURRENT_DATE"
        );
        assert_eq!(
            edit_column_def(
                "country TEXT",
                sq,
                &ColumnEdit { nullable: Some(false), default: Some(Some("'US'")), ..Default::default() }
            ),
            "country TEXT DEFAULT 'US' NOT NULL"
        );
    }

    #[test]
    fn renames_reach_bare_quoted_and_new_names_but_not_other_tables() {
        let renames = BTreeMap::from([("name".to_owned(), "full_name".to_owned())]);
        let sq = Dialect::Sqlite;
        assert_eq!(
            rename_identifiers(
                "UPDATE customers SET name = trim(NEW.name) WHERE id = NEW.id",
                sq,
                "customers",
                &renames
            ),
            "UPDATE customers SET full_name = trim(NEW.full_name) WHERE id = NEW.id"
        );
        assert_eq!(
            rename_identifiers(
                "plan TEXT NOT NULL REFERENCES plans(name) ON UPDATE CASCADE",
                sq,
                "customers",
                &renames
            ),
            "plan TEXT NOT NULL REFERENCES plans(name) ON UPDATE CASCADE"
        );
        assert_eq!(
            rename_identifiers("SELECT p.name, \"name\" FROM x p", sq, "customers", &renames),
            "SELECT p.name, \"full_name\" FROM x p"
        );
    }

    fn structure() -> Structure {
        let col = |name: &str, type_name: &str, nullable: bool| ColumnDef {
            name: name.into(),
            type_name: type_name.into(),
            nullable,
            primary_key: name == "id",
            default: None,
            automatic: None,
            comment: None,
        };
        let ddl = "CREATE TABLE public.customers (\n    id bigint NOT NULL,\n    mrr numeric(10,2) DEFAULT 0 NOT NULL,\n    notes text,\n    CONSTRAINT customers_pkey PRIMARY KEY (id)\n);\n\nCREATE INDEX customers_mrr_idx ON public.customers USING btree (mrr);";
        Structure {
            columns: vec![
                col("id", "bigint", false),
                col("mrr", "numeric(10,2)", false),
                col("notes", "text", true),
            ],
            indexes: vec![super::super::structure::Index {
                name: "customers_mrr_idx".into(),
                columns: "mrr".into(),
                covers: vec!["mrr".into()],
                unique: false,
                kind: IndexKind::Index,
                method: Some("btree".into()),
                definition: None,
                condition: None,
            }],
            ddl: ddl.into(),
            lines: vec![
                vec![],
                vec![Item::Column(0)],
                vec![Item::Column(1)],
                vec![Item::Column(2)],
                vec![Item::Column(0)],
                vec![],
                vec![],
                vec![Item::Index(0)],
            ],
            views: vec![super::super::structure::Dependent {
                name: "public.scale_customers".into(),
                label: "scale_customers".into(),
                uses: vec!["id".into(), "mrr".into()],
                definition: "CREATE VIEW public.scale_customers AS\n SELECT id, mrr FROM customers".into(),
                materialized: false,
            }],
            server: "PostgreSQL",
            ..Default::default()
        }
    }

    #[test]
    fn postgres_changes_in_place_and_puts_back_a_view_around_a_new_type() {
        let mut a = Alter::default();
        let id = a.next_id();
        a.added.push(NewColumn {
            comment: None,
            id,
            name: "churned_at".into(),
            type_name: "timestamp with time zone".into(),
            nullable: true,
            default: None,
        });
        a.renamed.insert("notes".into(), "internal_notes".into());
        a.retyped.insert("mrr".into(), "numeric(12,2)".into());
        a.nullable.insert("notes".into(), false);
        a.dropped_indexes.insert("customers_mrr_idx".into());
        let index = a.next_id();
        a.new_indexes.push(NewIndex {
            descending: Default::default(),
            id: index,
            name: String::new(),
            columns: vec![ColumnRef::Existing("notes".into())],
            unique: true,
            method: None,
            condition: None,
            replaces: None,
            key: false,
            drops_first: Vec::new(),
        });
        let plan = plan(&a, Dialect::Postgres, &customers(), &structure()).unwrap();
        let sql: Vec<&str> = plan.statements().map(String::as_str).collect();
        assert_eq!(
            sql,
            [
                "DROP INDEX \"public\".\"customers_mrr_idx\"",
                "ALTER TABLE \"public\".\"customers\" ADD COLUMN \"churned_at\" timestamp with time zone",
                "DROP VIEW public.scale_customers",
                "ALTER TABLE \"public\".\"customers\" RENAME COLUMN \"notes\" TO \"internal_notes\"",
                "ALTER TABLE \"public\".\"customers\" ALTER COLUMN \"mrr\" TYPE numeric(12,2)",
                "ALTER TABLE \"public\".\"customers\" ALTER COLUMN \"internal_notes\" SET NOT NULL",
                "CREATE VIEW public.scale_customers AS\n SELECT id, mrr FROM customers",
                "CREATE UNIQUE INDEX \"customers_internal_notes_key\" ON \"public\".\"customers\" (\"internal_notes\")",
            ]
        );
        assert!(!plan.rebuild);
        // Text to a number needs USING; a number to text doesn't.
        assert!(
            needs_using("text", "integer")
                && !needs_using("integer", "text")
                && !needs_using("numeric(10,2)", "integer")
        );
    }

    #[test]
    fn the_ddl_after_commit_edits_its_lines() {
        let mut a = Alter::default();
        a.retyped.insert("mrr".into(), "numeric(12,2)".into());
        a.renamed.insert("notes".into(), "internal_notes".into());
        a.dropped_indexes.insert("customers_mrr_idx".into());
        let id = a.next_id();
        a.added.push(NewColumn {
            comment: None,
            id,
            name: "vip".into(),
            type_name: "boolean".into(),
            nullable: false,
            default: Some("false".into()),
        });
        let lines: Vec<(String, Mark)> = after_ddl(&a, Dialect::Postgres, &customers(), &structure())
            .into_iter()
            .map(|(t, m, _)| (t, m))
            .collect();
        assert_eq!(lines[2], ("    mrr numeric(12,2) DEFAULT 0 NOT NULL,".into(), Mark::Changed));
        assert_eq!(lines[3], ("    internal_notes text,".into(), Mark::Changed));
        assert_eq!(lines[4], ("    vip boolean DEFAULT false NOT NULL,".into(), Mark::Added));
        assert_eq!(lines.last().unwrap().1, Mark::Dropped);
    }

    /// What each database refuses, and what it checks against the rows first,
    /// for one set of changes: a column moved, a comment, a column retyped and
    /// an index given a condition.
    #[test]
    fn each_database_refuses_and_checks_what_it_does() {
        let mut a = changed_index("customers_mrr_idx", false, None, Some("mrr > 0"));
        a.moved.insert(ColumnRef::Existing("notes".into()));
        a.comments.insert("notes".into(), Some("internal".into()));
        a.retyped.insert("mrr".into(), "text".into());
        let found = |d: Dialect, server: &'static str| {
            let s = Structure { server, ..structure() };
            let troubles: Vec<(bool, Option<Change>, String)> = troubles(&a, d, Can::of(d), &s, true)
                .into_iter()
                .map(|t| (t.block, t.change, t.text))
                .collect();
            (troubles, probes(&a, d, Can::of(d), &s))
        };
        let mrr = Change::Retyped("mrr".into());
        let type_probe = (
            Probe::Type { column: "mrr".into(), from: "numeric(10,2)".into(), to: "text".into() },
            mrr.clone(),
        );
        let covers = (Probe::Covers { condition: "mrr > 0".into() }, Change::NewIndex(1));

        let (pg, pg_probes) = found(Dialect::Postgres, "PostgreSQL");
        assert_eq!(
            pg,
            [
                (
                    false,
                    Some(mrr),
                    "scale_customers uses mrr, so OttoSQL drops the view and puts it back around the change; \
                     its grants and comment don't come back."
                        .to_owned()
                ),
                (
                    true,
                    Some(Change::Moved(ColumnRef::Existing("notes".into()))),
                    "PostgreSQL can't change the order of columns: that takes a new table, in a SQL tab.".to_owned()
                ),
            ]
        );
        assert_eq!(pg_probes, [type_probe.clone(), covers.clone()]);

        let (my, my_probes) = found(Dialect::Mysql, "MySQL");
        assert_eq!(
            my,
            [(
                true,
                Some(Change::NewIndex(1)),
                "MySQL has no indexes with a condition: take it out.".to_owned()
            )]
        );
        assert_eq!(my_probes, [type_probe]);

        let (lite, lite_probes) = found(Dialect::Sqlite, "SQLite");
        assert_eq!(
            lite,
            [(
                true,
                Some(Change::Comment("notes".into())),
                "SQLite keeps no comments on columns of its own.".to_owned()
            )]
        );
        assert_eq!(lite_probes, [covers]);
    }

    #[test]
    fn troubles_stop_what_the_database_would_refuse() {
        let s = structure();
        let mut a = Alter::default();
        a.dropped.insert("mrr".into());
        let id = a.next_id();
        a.added.push(NewColumn {
            comment: None,
            id,
            name: "vip".into(),
            type_name: "boolean".into(),
            nullable: false,
            default: None,
        });
        let pg = troubles(&a, Dialect::Postgres, Can::of(Dialect::Postgres), &s, true);
        assert!(pg.iter().all(|t| t.block), "{pg:?}");
        assert!(pg[0].text.starts_with("Can't drop mrr yet: view scale_customers uses it"));
        assert!(pg[1].text.starts_with("vip is NOT NULL with no default"));
        // MySQL drops it anyway, so that one is a warning.
        let my = troubles(&a, Dialect::Mysql, Can::of(Dialect::Mysql), &s, true);
        assert!(!my[0].block);
    }

    const SHOP: &str = "
        CREATE TABLE plans (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
        CREATE TABLE customers (
            id INTEGER PRIMARY KEY,
            email TEXT NOT NULL UNIQUE,
            name TEXT NOT NULL,
            plan TEXT NOT NULL REFERENCES plans(name) ON UPDATE CASCADE,
            mrr NUMERIC NOT NULL DEFAULT 0 CHECK (mrr >= 0),
            notes TEXT -- internal; never shown to the customer
        );
        CREATE INDEX customers_mrr_idx ON customers (mrr DESC);
        CREATE INDEX customers_plan_idx ON customers (plan);
        CREATE TRIGGER customers_name_trim AFTER INSERT ON customers
        BEGIN
            UPDATE customers SET name = trim(NEW.name) WHERE id = NEW.id;
        END;
        CREATE VIEW big_customers AS SELECT id, email, notes FROM customers WHERE mrr > 100;
        INSERT INTO plans (name) VALUES ('starter'), ('scale');
        INSERT INTO customers (email, name, plan, mrr, notes)
            VALUES ('grace@mail.dev', 'Grace', 'scale', 499, 'vip'), ('alan@corp.io', 'Alan', 'starter', 49, NULL);";

    #[tokio::test]
    async fn sqlite_rebuilds_the_table_keeping_rows_comments_triggers_and_views() {
        use sqlx::Row as _;
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(SHOP).execute(&pool).await.unwrap();
        let session = super::super::Session::Sqlite(pool.clone());
        let table = TableRef { schema: None, name: "customers".into(), is_view: false };
        let s = super::super::structure::structure(&session, &table).await.unwrap();
        assert_eq!(s.views.len(), 1);
        assert_eq!(s.triggers[0].uses, ["id", "name"]);

        let mut a = Alter::default();
        a.retyped.insert("mrr".into(), "REAL".into());
        a.renamed.insert("notes".into(), "internal_notes".into());
        a.nullable.insert("notes".into(), false);
        a.defaults.insert("notes".into(), Some("''".into()));
        a.dropped_indexes.insert("customers_mrr_idx".into());
        let id = a.next_id();
        a.added.push(NewColumn {
            comment: None,
            id,
            name: "churned_at".into(),
            type_name: "TEXT".into(),
            nullable: true,
            default: None,
        });
        let index = a.next_id();
        a.new_indexes.push(NewIndex {
            descending: Default::default(),
            id: index,
            name: String::new(),
            columns: vec![ColumnRef::Added(id)],
            unique: false,
            method: None,
            condition: None,
            replaces: None,
            key: false,
            drops_first: Vec::new(),
        });
        // NOT NULL needs the NULL in Alan's notes filled first.
        sqlx::raw_sql("UPDATE customers SET notes = '' WHERE notes IS NULL").execute(&pool).await.unwrap();

        let plan = plan(&a, Dialect::Sqlite, &table, &s).unwrap();
        assert!(plan.rebuild);
        let run =
            crate::db::write::SchemaRun { statements: plan.statements().cloned().collect(), rebuild: true };
        crate::db::write::commit(&session, &[], &[run]).await.map_err(|f| f.failure.message).unwrap();

        let create: String = sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE name = 'customers'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(create.starts_with("CREATE TABLE \"customers\""), "{create}");
        assert!(create.contains("mrr REAL NOT NULL DEFAULT 0 CHECK (mrr >= 0),"), "{create}");
        assert!(
            create.contains("internal_notes TEXT DEFAULT '' NOT NULL, -- internal; never shown"),
            "{create}"
        );
        assert!(create.contains("churned_at TEXT\n"), "{create}");
        let rows: Vec<(String, f64, String)> =
            sqlx::query_as("SELECT name, mrr, internal_notes FROM customers ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(rows, [("Grace".into(), 499.0, "vip".into()), ("Alan".into(), 49.0, String::new())]);
        let others: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema WHERE tbl_name IN ('customers', 'big_customers') AND type <> 'table' ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            others,
            [
                "big_customers",
                "customers_churned_at_idx",
                "customers_name_trim",
                "customers_plan_idx",
                "sqlite_autoindex_customers_1"
            ]
        );
        // The view reads the renamed column; the trigger still fires.
        let big: Vec<String> =
            sqlx::query_scalar("SELECT internal_notes FROM big_customers").fetch_all(&pool).await.unwrap();
        assert_eq!(big, ["vip"]);
        sqlx::raw_sql("INSERT INTO customers (email, name, plan) VALUES ('ada@post.org', '  Ada ', 'scale')")
            .execute(&pool)
            .await
            .unwrap();
        let ada = sqlx::query("SELECT name FROM customers WHERE email = 'ada@post.org'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(ada.get::<String, _>(0), "Ada");
        // Foreign keys are back on.
        let on: i64 = sqlx::query_scalar("PRAGMA foreign_keys").fetch_one(&pool).await.unwrap();
        assert_eq!(on, 1);
        assert!(
            sqlx::raw_sql("INSERT INTO customers (email, name, plan) VALUES ('x@y.z', 'X', 'nope')")
                .execute(&pool)
                .await
                .is_err()
        );
    }

    #[test]
    fn types_know_their_kind() {
        assert_eq!(kind_of("character varying(20)"), TypeKind::Text(Some(20)));
        assert_eq!(kind_of("character(2)"), TypeKind::Text(Some(2)));
        assert_eq!(kind_of("varchar"), TypeKind::Text(None));
        assert_eq!(kind_of("bigint unsigned"), TypeKind::Int);
        assert_eq!(kind_of("tinyint(1)"), TypeKind::Bool);
        assert_eq!(kind_of("timestamp with time zone"), TypeKind::Time);
        assert_eq!(kind_of("jsonb"), TypeKind::Json);
        assert_eq!(mysql_cast("decimal(12,2)").as_deref(), Some("DECIMAL(12,2)"));
    }

    fn key(columns: Vec<ColumnRef>, target: &str, target_columns: &[&str], types: &[&str]) -> NewKey {
        NewKey {
            id: 0,
            name: String::new(),
            columns,
            target: TableRef { schema: Some("public".into()), name: target.into(), is_view: false },
            target_label: target.into(),
            target_columns: target_columns.iter().map(|c| (*c).to_owned()).collect(),
            target_types: types.iter().map(|c| (*c).to_owned()).collect(),
            on_update: "CASCADE".into(),
            replaces: None,
            on_delete: "RESTRICT".into(),
        }
    }

    #[test]
    fn postgres_adds_keys_checks_and_comments_with_names_that_dont_clash() {
        let s = structure();
        let mut a = Alter::default();
        let mut k = key(vec![ColumnRef::Existing("mrr".into())], "prices", &["amount"], &["numeric(10,2)"]);
        k.id = a.next_id();
        a.new_keys.push(k);
        let id = a.next_id();
        a.new_checks.push(NewCheck {
            id,
            name: String::new(),
            expression: "mrr >= 0".into(),
            replaces: None,
        });
        let id = a.next_id();
        a.new_indexes.push(NewIndex {
            id,
            name: String::new(),
            columns: vec![ColumnRef::Existing("mrr".into())],
            descending: [ColumnRef::Existing("mrr".into())].into(),
            unique: false,
            method: None,
            condition: None,
            replaces: None,
            key: false,
            drops_first: Vec::new(),
        });
        a.comments.insert("notes".into(), Some("Staff only".into()));
        a.comments.insert("mrr".into(), None);
        let plan = plan(&a, Dialect::Postgres, &customers(), &s).unwrap();
        let sql: Vec<&str> = plan.statements().map(String::as_str).collect();
        assert_eq!(
            sql,
            [
                "COMMENT ON COLUMN \"public\".\"customers\".\"mrr\" IS NULL",
                "COMMENT ON COLUMN \"public\".\"customers\".\"notes\" IS 'Staff only'",
                "CREATE INDEX \"customers_mrr_idx1\" ON \"public\".\"customers\" (\"mrr\" DESC)",
                "ALTER TABLE \"public\".\"customers\" ADD CONSTRAINT \"customers_mrr_fkey\" FOREIGN KEY (\"mrr\") \
                 REFERENCES \"public\".\"prices\" (\"amount\") ON UPDATE CASCADE ON DELETE RESTRICT",
                "ALTER TABLE \"public\".\"customers\" ADD CONSTRAINT \"customers_mrr_check\" CHECK (mrr >= 0)",
            ]
        );
        // The DDL after Commit: the new key and check end the table, a comma before them.
        let lines: Vec<(String, Mark)> =
            after_ddl(&a, Dialect::Postgres, &customers(), &s).into_iter().map(|(t, m, _)| (t, m)).collect();
        assert_eq!(lines[4], ("    CONSTRAINT customers_pkey PRIMARY KEY (id),".into(), Mark::Same));
        assert_eq!(lines[5].1, Mark::Added);
        assert!(lines[6].0.ends_with("CHECK (mrr >= 0)") && lines[7].0 == ");", "{lines:?}");
        assert_eq!(
            lines.last().unwrap(),
            &(
                "COMMENT ON COLUMN \"public\".\"customers\".\"notes\" IS 'Staff only';".to_owned(),
                Mark::Added
            )
        );
        // Text can't point at numbers.
        let mut a = Alter::default();
        a.new_keys.push(key(vec![ColumnRef::Existing("notes".into())], "plans", &["id"], &["integer"]));
        let t = troubles(&a, Dialect::Postgres, Can::of(Dialect::Postgres), &s, true);
        assert!(t.iter().any(|t| t.block && t.text.contains("need matching types")), "{t:?}");
    }

    fn mysql_structure() -> Structure {
        let col = |name: &str, type_name: &str, nullable: bool| ColumnDef {
            name: name.into(),
            type_name: type_name.into(),
            nullable,
            primary_key: name == "id",
            default: None,
            automatic: None,
            comment: None,
        };
        let ddl = "CREATE TABLE `customers` (\n  `id` int NOT NULL AUTO_INCREMENT,\n  `email` varchar(255) NOT NULL COMMENT 'login',\n  `plan` varchar(32) NOT NULL,\n  `country` char(2) DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  CONSTRAINT `customers_plan_fkey` FOREIGN KEY (`plan`) REFERENCES `plans` (`name`),\n  CONSTRAINT `customers_chk_1` CHECK ((`id` > 0))\n) ENGINE=InnoDB;";
        Structure {
            columns: vec![
                col("id", "int", false),
                col("email", "varchar(255)", false),
                col("plan", "varchar(32)", false),
                col("country", "char(2)", true),
            ],
            foreign_keys: vec![super::super::structure::ForeignKey {
                name: Some("customers_plan_fkey".into()),
                columns: vec!["plan".into()],
                target: TableRef { schema: Some("shop".into()), name: "plans".into(), is_view: false },
                target_label: "plans".into(),
                target_columns: vec!["name".into()],
                on_update: "NO ACTION".into(),
                on_delete: "NO ACTION".into(),
            }],
            checks: vec![Check {
                name: Some("customers_chk_1".into()),
                expression: "(`id` > 0)".into(),
                column: Some("id".into()),
                in_column: false,
            }],
            ddl: ddl.into(),
            lines: vec![
                vec![],
                vec![Item::Column(0)],
                vec![Item::Column(1)],
                vec![Item::Column(2)],
                vec![Item::Column(3)],
                vec![],
                vec![Item::ForeignKey(0)],
                vec![Item::Check(0)],
                vec![],
            ],
            server: "MySQL",
            ..Default::default()
        }
    }

    #[test]
    fn mysql_moves_a_column_restating_it_and_swaps_keys_and_checks() {
        let s = mysql_structure();
        let table = TableRef { schema: Some("shop".into()), name: "customers".into(), is_view: false };
        let mut a = Alter::default();
        a.move_column(&s, &ColumnRef::Existing("country".into()), 1);
        a.comments.insert("email".into(), Some("Where receipts go".into()));
        a.dropped_keys.insert("customers_plan_fkey".into());
        a.dropped_checks.insert("customers_chk_1".into());
        let mut k = key(vec![ColumnRef::Existing("plan".into())], "plans", &["name"], &["varchar(32)"]);
        k.target.schema = Some("shop".into());
        a.new_keys.push(k);
        let plan = plan(&a, Dialect::Mysql, &table, &s).unwrap();
        let sql: Vec<&str> = plan.statements().map(String::as_str).collect();
        assert_eq!(
            sql,
            [
                "ALTER TABLE `shop`.`customers` DROP FOREIGN KEY `customers_plan_fkey`",
                "ALTER TABLE `shop`.`customers` DROP CONSTRAINT `customers_chk_1`",
                "ALTER TABLE `shop`.`customers` MODIFY COLUMN `country` char(2) DEFAULT NULL AFTER `id`",
                "ALTER TABLE `shop`.`customers` MODIFY COLUMN `email` varchar(255) NOT NULL COMMENT 'Where receipts go'",
                "ALTER TABLE `shop`.`customers` ADD CONSTRAINT `customers_plan_fkey` FOREIGN KEY (`plan`) \
                 REFERENCES `shop`.`plans` (`name`) ON UPDATE CASCADE ON DELETE RESTRICT",
            ]
        );
        // After Commit: country second, keeping the comma of the slot it moved to.
        let lines: Vec<(String, Mark)> =
            after_ddl(&a, Dialect::Mysql, &table, &s).into_iter().map(|(t, m, _)| (t, m)).collect();
        assert_eq!(lines[2], ("  `country` char(2) DEFAULT NULL,".into(), Mark::Changed));
        assert_eq!(
            lines[3],
            ("  `email` varchar(255) NOT NULL COMMENT 'Where receipts go',".into(), Mark::Changed)
        );
        assert_eq!(lines[6].1, Mark::Dropped);
        assert_eq!(lines[7].1, Mark::Dropped);
        // Moved back, there's nothing left to move.
        a.take_back(&Change::Moved(ColumnRef::Existing("country".into())), &s);
        assert!(a.order.is_empty() && a.moved.is_empty());
        // MySQL wants the very same type on both sides of a key.
        let mut a = Alter::default();
        a.new_keys.push(key(vec![ColumnRef::Existing("id".into())], "accounts", &["id"], &["bigint"]));
        let t = troubles(&a, Dialect::Mysql, Can::of(Dialect::Mysql), &s, true);
        assert!(t.iter().any(|t| t.block && t.text.starts_with("MySQL wants")), "{t:?}");
    }

    /// SQLite's unique keys change in its CREATE TABLE: one on its own line
    /// where it is, keeping its name, ON CONFLICT and quotes; one on a column
    /// comes off it and is written after the others, its ON CONFLICT with it;
    /// dropped ones go; and a column renamed in the same commit follows.
    #[tokio::test]
    async fn sqlite_rebuilds_its_unique_keys() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE seat (
                id INTEGER PRIMARY KEY,
                code TEXT UNIQUE ON CONFLICT IGNORE,
                course TEXT,
                student TEXT,
                room TEXT UNIQUE,
                CONSTRAINT one_seat UNIQUE (\"course\", student COLLATE NOCASE) ON CONFLICT REPLACE,
                UNIQUE (room, course)
            );
            INSERT INTO seat (code, course, student, room) VALUES ('a', 'math', 'ada', 'r1'), ('b', 'math', 'bo', 'r2');",
        )
        .execute(&pool)
        .await
        .unwrap();
        let session = super::super::Session::Sqlite(pool.clone());
        let table = TableRef { schema: None, name: "seat".into(), is_view: false };
        let s = super::super::structure::structure(&session, &table).await.unwrap();
        let named = |covers: &[&str]| {
            s.indexes
                .iter()
                .find(|x| x.kind == IndexKind::UniqueKey && x.covers == covers)
                .unwrap_or_else(|| panic!("no key on {covers:?}: {:?}", s.indexes))
                .name
                .clone()
        };
        let mut a = Alter::default();
        let change = |a: &mut Alter, old: String, columns: &[&str]| {
            let id = a.next_id();
            a.dropped_indexes.insert(old.clone());
            a.new_indexes.push(NewIndex {
                id,
                name: old.clone(),
                columns: columns.iter().map(|c| ColumnRef::Existing((*c).into())).collect(),
                descending: Default::default(),
                unique: true,
                method: None,
                condition: None,
                replaces: Some(old),
                key: true,
                drops_first: Vec::new(),
            });
        };
        change(&mut a, named(&["code"]), &["code", "course"]);
        change(&mut a, named(&["course", "student"]), &["course", "room"]);
        a.dropped_indexes.insert(named(&["room"]));
        a.dropped_indexes.insert(named(&["room", "course"]));
        a.renamed.insert("course".into(), "class".into());
        let after: Vec<(String, Mark)> =
            after_ddl(&a, Dialect::Sqlite, &table, &s).into_iter().map(|(l, m, _)| (l, m)).collect();
        let plan = plan(&a, Dialect::Sqlite, &table, &s).unwrap();
        assert!(plan.rebuild);
        let run =
            crate::db::write::SchemaRun { statements: plan.statements().cloned().collect(), rebuild: true };
        crate::db::write::commit(&session, &[], &[run]).await.map_err(|f| f.failure.message).unwrap();

        let create: String = sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE name = 'seat'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(create.contains("code TEXT,"), "{create}");
        assert!(create.contains("room TEXT,"), "{create}");
        assert!(
            create.contains("CONSTRAINT one_seat UNIQUE (\"class\", \"room\") ON CONFLICT REPLACE"),
            "{create}"
        );
        assert!(!create.contains("UNIQUE (room, class)"), "{create}");
        assert!(create.contains("UNIQUE (code, class) ON CONFLICT IGNORE"), "{create}");
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT group_concat(i.name, ',') FROM pragma_index_list('seat') l, pragma_index_info(l.name) i
             WHERE l.\"unique\" GROUP BY l.name ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(keys, ["class,room", "code,class"]);
        // The preview said as much, the one on its own line changed where it was.
        assert!(after.contains(&("                code TEXT,".into(), Mark::Changed)), "{after:?}");
        assert!(
            after.contains(&(
                "                CONSTRAINT one_seat UNIQUE (\"class\", \"room\") ON CONFLICT REPLACE,"
                    .into(),
                Mark::Changed
            )),
            "{after:?}"
        );
        assert!(
            after.iter().any(|(l, m)| l.trim() == "UNIQUE (room, course)" && *m == Mark::Dropped),
            "{after:?}"
        );
        assert!(
            after
                .iter()
                .any(|(l, m)| l.trim() == "UNIQUE (\"code\", \"class\") ON CONFLICT IGNORE"
                    && *m == Mark::Added),
            "{after:?}"
        );
        let said: Vec<String> = described(&a, &s, "seat").into_iter().map(|(t, _)| t).collect();
        assert!(said.contains(&"unique key on code, class".to_owned()), "{said:?}");
        assert!(said.contains(&"drop the unique key on room".to_owned()), "{said:?}");
    }

    #[tokio::test]
    async fn sqlite_rebuilds_keys_checks_and_order() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(SHOP).execute(&pool).await.unwrap();
        let session = super::super::Session::Sqlite(pool.clone());
        let table = TableRef { schema: None, name: "customers".into(), is_view: false };
        let s = super::super::structure::structure(&session, &table).await.unwrap();
        let mut a = Alter::default();
        // The key and check written on their columns go; a key and a check come
        // as table constraints; notes moves up, before mrr.
        a.dropped_keys.insert(key_id(&s.foreign_keys[0]));
        a.dropped_checks.insert(check_id(&s.checks[0]));
        let mut k = key(vec![ColumnRef::Existing("plan".into())], "plans", &["name"], &["TEXT"]);
        k.target.schema = None;
        k.id = a.next_id();
        a.new_keys.push(k);
        let id = a.next_id();
        a.new_checks.push(NewCheck {
            id,
            name: String::new(),
            expression: "length(email) > 3".into(),
            replaces: None,
        });
        let at = s.columns.iter().position(|c| c.name == "mrr").unwrap();
        a.move_column(&s, &ColumnRef::Existing("notes".into()), at);
        let plan = plan(&a, Dialect::Sqlite, &table, &s).unwrap();
        assert!(plan.rebuild);
        let run =
            crate::db::write::SchemaRun { statements: plan.statements().cloned().collect(), rebuild: true };
        crate::db::write::commit(&session, &[], &[run]).await.map_err(|f| f.failure.message).unwrap();

        let create: String = sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE name = 'customers'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(create.contains("plan TEXT NOT NULL,"), "{create}");
        assert!(create.contains("mrr NUMERIC NOT NULL DEFAULT 0,\n"), "{create}");
        assert!(
            create.contains("CONSTRAINT customers_plan_fkey FOREIGN KEY (plan) REFERENCES plans (name)"),
            "{create}"
        );
        assert!(create.contains("CONSTRAINT customers_email_check CHECK (length(email) > 3)"), "{create}");
        let order: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('customers') ORDER BY cid")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(order, ["id", "email", "name", "plan", "notes", "mrr"]);
        let rule: String = sqlx::query_scalar("SELECT on_delete FROM pragma_foreign_key_list('customers')")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rule, "RESTRICT");
        // The old check is gone, the new one holds; the comment came along with notes.
        sqlx::raw_sql("UPDATE customers SET mrr = -1 WHERE id = 1").execute(&pool).await.unwrap();
        assert!(
            sqlx::raw_sql("UPDATE customers SET email = 'ab' WHERE id = 1").execute(&pool).await.is_err()
        );
        assert!(create.contains("notes TEXT, -- internal; never shown to the customer"), "{create}");
    }

    /// The table above with a foreign key and a check, named as PostgreSQL names them.
    fn keyed() -> Structure {
        let mut s = structure();
        s.foreign_keys.push(ForeignKey {
            name: Some("customers_notes_fkey".into()),
            columns: vec!["notes".into()],
            target: TableRef { schema: Some("public".into()), name: "notes".into(), is_view: false },
            target_label: "notes".into(),
            target_columns: vec!["body".into()],
            on_update: "NO ACTION".into(),
            on_delete: "SET NULL".into(),
        });
        s.checks.push(Check {
            name: Some("customers_mrr_check".into()),
            expression: "mrr >= 0".into(),
            column: None,
            in_column: false,
        });
        s
    }

    /// customers_mrr_idx changed: renamed, or with a condition, or unique.
    fn changed_index(name: &str, unique: bool, method: Option<&str>, condition: Option<&str>) -> Alter {
        let mut a = Alter::default();
        let id = a.next_id();
        a.dropped_indexes.insert("customers_mrr_idx".into());
        a.new_indexes.push(NewIndex {
            id,
            name: name.into(),
            columns: vec![ColumnRef::Existing("mrr".into())],
            descending: Default::default(),
            unique,
            method: method.map(Into::into),
            condition: condition.map(Into::into),
            replaces: Some("customers_mrr_idx".into()),
            key: false,
            drops_first: Vec::new(),
        });
        a
    }

    fn statements(a: &Alter, d: Dialect, s: &Structure) -> Vec<String> {
        plan(a, d, &customers(), s).unwrap().statements().cloned().collect()
    }

    #[test]
    fn an_index_changed_only_in_name_is_renamed_in_place() {
        let (s, a) = (structure(), changed_index("customers_mrr_key", false, Some("btree"), None));
        assert_eq!(a.count(), 1, "a change is one, though it drops one and adds one");
        assert_eq!(
            statements(&a, Dialect::Postgres, &s),
            ["ALTER INDEX \"public\".\"customers_mrr_idx\" RENAME TO \"customers_mrr_key\""]
        );
        assert_eq!(
            statements(&a, Dialect::Mysql, &s),
            ["ALTER TABLE `public`.`customers` RENAME INDEX `customers_mrr_idx` TO `customers_mrr_key`"]
        );
        // SQLite renames no index: it's dropped and made again.
        assert_eq!(
            statements(&a, Dialect::Sqlite, &s),
            [
                "DROP INDEX \"customers_mrr_idx\"",
                "CREATE INDEX \"customers_mrr_key\" ON \"customers\" (\"mrr\")"
            ]
        );
    }

    #[test]
    fn an_index_given_a_condition_is_built_again_and_mysql_does_it_in_one_statement() {
        let s = structure();
        let a = changed_index("customers_mrr_idx", false, None, Some("mrr > 0"));
        assert_eq!(
            statements(&a, Dialect::Postgres, &s),
            [
                "DROP INDEX \"public\".\"customers_mrr_idx\"",
                "CREATE INDEX \"customers_mrr_idx\" ON \"public\".\"customers\" (\"mrr\") WHERE (mrr > 0)",
            ]
        );
        assert_eq!(
            statements(&a, Dialect::Sqlite, &s),
            [
                "DROP INDEX \"customers_mrr_idx\"",
                "CREATE INDEX \"customers_mrr_idx\" ON \"customers\" (\"mrr\") WHERE mrr > 0"
            ]
        );
        // MySQL has no conditions, and says so; a unique change is one statement there.
        assert!(
            troubles(&a, Dialect::Mysql, Can::of(Dialect::Mysql), &s, true)
                .iter()
                .any(|t| t.block && t.text.contains("no indexes with a condition"))
        );
        let a = changed_index("customers_mrr_idx", true, Some("HASH"), None);
        assert_eq!(
            statements(&a, Dialect::Mysql, &s),
            [
                "ALTER TABLE `public`.`customers` DROP INDEX `customers_mrr_idx`, ADD UNIQUE INDEX `customers_mrr_idx` (`mrr`) USING HASH"
            ]
        );
        let a = changed_index("customers_mrr_idx", false, Some("hash"), None);
        assert_eq!(
            statements(&a, Dialect::Postgres, &s)[1],
            "CREATE INDEX \"customers_mrr_idx\" ON \"public\".\"customers\" USING hash (\"mrr\")"
        );
        assert_eq!(
            described(&a, &s, "customers"),
            [("change customers_mrr_idx".to_owned(), Change::NewIndex(1))]
        );
    }

    #[test]
    fn taking_back_either_half_of_a_change_takes_back_both() {
        let mut a = changed_index("customers_mrr_idx", true, None, None);
        a.take_back(&Change::NewIndex(1), &structure());
        assert!(a.is_empty() && a.dropped_indexes.is_empty(), "{a:?}");
        let mut a = changed_index("customers_mrr_idx", true, None, None);
        a.take_back(&Change::DroppedIndex("customers_mrr_idx".into()), &structure());
        assert!(a.is_empty() && a.new_indexes.is_empty(), "{a:?}");
    }

    /// customers with a unique key on notes, which invoices' key may point at.
    fn unique_keyed() -> Structure {
        let mut s = structure();
        s.indexes.push(super::super::structure::Index {
            name: "customers_notes_key".into(),
            columns: "notes".into(),
            covers: vec!["notes".into()],
            unique: true,
            kind: IndexKind::UniqueKey,
            method: Some("btree".into()),
            definition: None,
            condition: None,
        });
        s.ddl = s.ddl.replace(
            "    CONSTRAINT customers_pkey",
            "    CONSTRAINT customers_notes_key UNIQUE (notes),\n    CONSTRAINT customers_pkey",
        );
        s.lines.insert(4, vec![Item::Index(1)]);
        s
    }

    fn invoices_key() -> ForeignRef {
        ForeignRef {
            table: TableRef { schema: Some("public".into()), name: "invoices".into(), is_view: false },
            name: "invoices_notes_fk".into(),
            label: "invoices".into(),
        }
    }

    fn changed_key(name: &str, columns: &[&str], pointed_at: bool) -> Alter {
        let mut a = Alter::default();
        let id = a.next_id();
        a.dropped_indexes.insert("customers_notes_key".into());
        a.new_indexes.push(NewIndex {
            id,
            name: name.into(),
            columns: columns.iter().map(|c| ColumnRef::Existing((*c).into())).collect(),
            descending: Default::default(),
            unique: true,
            method: None,
            condition: None,
            replaces: Some("customers_notes_key".into()),
            key: true,
            drops_first: if pointed_at { vec![invoices_key()] } else { Vec::new() },
        });
        a
    }

    #[test]
    fn a_unique_key_changes_through_its_table_after_the_keys_pointing_at_it() {
        let s = unique_keyed();
        let a = changed_key("customers_notes_key", &["notes", "mrr"], true);
        assert_eq!(a.count(), 1);
        assert_eq!(
            statements(&a, Dialect::Postgres, &s),
            [
                "ALTER TABLE \"public\".\"invoices\" DROP CONSTRAINT \"invoices_notes_fk\"",
                "ALTER TABLE \"public\".\"customers\" DROP CONSTRAINT \"customers_notes_key\", ADD CONSTRAINT \"customers_notes_key\" UNIQUE (\"notes\", \"mrr\")",
            ]
        );
        assert_eq!(
            statements(&a, Dialect::Mysql, &s),
            [
                "ALTER TABLE `public`.`invoices` DROP FOREIGN KEY `invoices_notes_fk`",
                "ALTER TABLE `public`.`customers` DROP INDEX `customers_notes_key`, ADD UNIQUE KEY `customers_notes_key` (`notes`, `mrr`)",
            ]
        );
        // A rename alone: the key stays, and so does what points at it.
        let a = changed_key("customers_memo_key", &["notes"], false);
        assert_eq!(
            statements(&a, Dialect::Postgres, &s),
            [
                "ALTER TABLE \"public\".\"customers\" RENAME CONSTRAINT \"customers_notes_key\" TO \"customers_memo_key\""
            ]
        );
        assert_eq!(
            statements(&a, Dialect::Mysql, &s),
            ["ALTER TABLE `public`.`customers` RENAME INDEX `customers_notes_key` TO `customers_memo_key`"]
        );
        // After commit: the old line goes, the new one is in the table's body,
        // not a CREATE INDEX after it.
        let a = changed_key("customers_notes_key", &["notes", "mrr"], true);
        let lines: Vec<(String, Mark)> =
            after_ddl(&a, Dialect::Postgres, &customers(), &s).into_iter().map(|(l, m, _)| (l, m)).collect();
        assert!(
            lines.contains(&("    CONSTRAINT customers_notes_key UNIQUE (notes),".into(), Mark::Dropped)),
            "{lines:?}"
        );
        assert!(
            lines.contains(&(
                "    CONSTRAINT \"customers_notes_key\" UNIQUE (\"notes\", \"mrr\")".into(),
                Mark::Added
            )),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|(l, _)| l.contains("INDEX \"customers_notes_key\"")), "{lines:?}");
        // MySQL writes it as SHOW CREATE TABLE does.
        let lines: Vec<(String, Mark)> =
            after_ddl(&a, Dialect::Mysql, &customers(), &s).into_iter().map(|(l, m, _)| (l, m)).collect();
        assert!(
            lines.contains(&("    UNIQUE KEY `customers_notes_key` (`notes`, `mrr`)".into(), Mark::Added)),
            "{lines:?}"
        );
        assert!(
            lines.contains(&("    CONSTRAINT customers_notes_key UNIQUE (notes),".into(), Mark::Dropped)),
            "{lines:?}"
        );
    }

    #[test]
    fn a_dropped_unique_key_goes_after_the_keys_pointing_at_it() {
        let s = unique_keyed();
        let mut a = Alter::default();
        a.dropped_indexes.insert("customers_notes_key".into());
        a.drops_first.insert("customers_notes_key".into(), vec![invoices_key()]);
        assert_eq!(
            statements(&a, Dialect::Postgres, &s),
            [
                "ALTER TABLE \"public\".\"invoices\" DROP CONSTRAINT \"invoices_notes_fk\"",
                "ALTER TABLE \"public\".\"customers\" DROP CONSTRAINT \"customers_notes_key\"",
            ]
        );
        assert_eq!(
            statements(&a, Dialect::Mysql, &s),
            [
                "ALTER TABLE `public`.`invoices` DROP FOREIGN KEY `invoices_notes_fk`",
                "DROP INDEX `customers_notes_key` ON `public`.`customers`",
            ]
        );
        // Commit names invoices with it, and reads it again after.
        assert_eq!(a.other_tables().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["invoices"]);
        a.take_back(&Change::DroppedIndex("customers_notes_key".into()), &s);
        assert!(a.is_empty() && a.drops_first.is_empty(), "{a:?}");
        assert_eq!(a.other_tables().count(), 0);
    }

    /// A check that runs out of time isn't a value that doesn't fit: none blocks, each says what
    /// the database checks itself, and on MySQL what it does outside strict mode.
    #[test]
    fn checks_out_of_time_warn_and_dont_block() {
        let limit = std::time::Duration::from_secs(15);
        let probes = [
            Probe::Type { column: "total".into(), from: "numeric(10,2)".into(), to: "integer".into() },
            Probe::NotNull { column: "note".into() },
            Probe::Unique { columns: vec!["email".into()], condition: None },
            Probe::Covers { condition: "total > 0".into() },
            Probe::Key {
                columns: vec!["customer_id".into()],
                target: customers(),
                target_columns: vec!["id".into()],
            },
            Probe::Check { expression: "total >= 0".into() },
        ];
        for probe in &probes {
            let f = unchecked_finding(probe, Dialect::Postgres, "PostgreSQL", limit);
            assert_eq!((f.level, f.short.as_str()), (Level::Warn, "! not checked"), "{probe:?}");
            assert!(
                f.text.starts_with("Not checked: reading the rows took longer than 15 s. The database "),
                "{}",
                f.text
            );
            assert!(!f.text.contains("strict mode"), "{}", f.text);
        }
        let my = unchecked_finding(&probes[0], Dialect::Mysql, "MySQL", limit);
        assert!(my.text.contains(" Outside strict mode, MySQL changes those too."), "{}", my.text);
        let my = unchecked_finding(&probes[1], Dialect::Mysql, "MariaDB", limit);
        assert!(my.text.contains(" Outside strict mode, MariaDB fills them in instead."), "{}", my.text);
    }

    /// A retyped column's check knows the type it has now: number to number, values compare as
    /// numbers, so 100.00 → 100 is no change; anything else compares as text, so '007' → 7 is one.
    #[test]
    fn numbers_retyped_compare_as_numbers() {
        let mut a = Alter::default();
        a.retyped.insert("mrr".into(), "integer".into());
        let found = probes(&a, Dialect::Postgres, Can::of(Dialect::Postgres), &structure());
        let probe = Probe::Type { column: "mrr".into(), from: "numeric(10,2)".into(), to: "integer".into() };
        assert_eq!(found, [(probe.clone(), Change::Retyped("mrr".into()))]);

        let sql = |from: &str, to: &str, d: Dialect| {
            let p = Probe::Type { column: "mrr".into(), from: from.into(), to: to.into() };
            probe_sql(&p, d, &customers()).unwrap()
        };
        let pg = sql("numeric(10,2)", "integer", Dialect::Postgres);
        assert!(pg.contains(r#"("mrr"::integer)::numeric IS DISTINCT FROM "mrr"::numeric"#), "{pg}");
        let pg = sql("text", "integer", Dialect::Postgres);
        assert!(pg.contains(r#"("mrr"::integer)::text IS DISTINCT FROM "mrr"::text"#), "{pg}");
        let pg = sql("integer", "text", Dialect::Postgres);
        assert!(pg.contains(r#"("mrr"::text)::text IS DISTINCT FROM "mrr"::text"#), "{pg}");
        let my = sql("decimal(10,2)", "int", Dialect::Mysql);
        assert!(
            my.contains(
                "NOT (CAST(CAST(CAST(`mrr` AS SIGNED) AS CHAR) AS DECIMAL(65,30)) <=> CAST(CAST(`mrr` AS CHAR) AS DECIMAL(65,30)))"
            ),
            "{my}"
        );
        let my = sql("varchar(10)", "int", Dialect::Mysql);
        assert!(my.contains("NOT (CAST(CAST(`mrr` AS SIGNED) AS CHAR) <=> CAST(`mrr` AS CHAR))"), "{my}");
    }

    #[test]
    fn a_condition_is_checked_on_the_rows_it_covers() {
        let mut a = changed_index("customers_mrr_idx", true, None, Some("notes IS NULL"));
        a.renamed.insert("notes".into(), "memo".into());
        a.new_indexes[0].condition = Some("memo IS NULL".into());
        let found: Vec<Probe> = probes(&a, Dialect::Postgres, Can::of(Dialect::Postgres), &structure())
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        // Named as the rows have it now, written as it was typed.
        let condition = "notes IS NULL".to_owned();
        assert!(
            found
                .contains(&Probe::Unique { columns: vec!["mrr".into()], condition: Some(condition.clone()) }),
            "{found:?}"
        );
        assert!(found.contains(&Probe::Covers { condition: condition.clone() }), "{found:?}");
        let sql = probe_sql(&Probe::Covers { condition }, Dialect::Postgres, &customers()).unwrap();
        assert_eq!(
            sql,
            "SELECT count(*), count(CASE WHEN (notes IS NULL) THEN 1 END) FROM \"public\".\"customers\""
        );
        let row = [Some("129".to_owned()), Some("41".to_owned())];
        let covers = Probe::Covers { condition: String::new() };
        assert_eq!(
            finding(&covers, Dialect::Postgres, "PostgreSQL", &row, "customers").short,
            "✓ covers 41 of 129 rows"
        );
    }

    #[test]
    fn keys_and_checks_changed_only_in_name_are_renamed_on_postgresql() {
        let s = keyed();
        let mut a = Alter::default();
        let k = &s.foreign_keys[0];
        a.dropped_keys.insert(key_id(k));
        let id = a.next_id();
        a.new_keys.push(NewKey {
            id,
            name: "customers_memo_fkey".into(),
            columns: vec![ColumnRef::Existing("notes".into())],
            target: k.target.clone(),
            target_label: k.target_label.clone(),
            target_columns: k.target_columns.clone(),
            target_types: vec!["text".into()],
            on_update: k.on_update.clone(),
            on_delete: k.on_delete.clone(),
            replaces: Some(key_id(k)),
        });
        a.dropped_checks.insert("customers_mrr_check".into());
        let id = a.next_id();
        a.new_checks.push(NewCheck {
            id,
            name: "customers_mrr_positive".into(),
            expression: "mrr >= 0".into(),
            replaces: Some("customers_mrr_check".into()),
        });
        assert_eq!(a.count(), 2);
        assert_eq!(
            statements(&a, Dialect::Postgres, &s),
            [
                "ALTER TABLE \"public\".\"customers\" RENAME CONSTRAINT \"customers_notes_fkey\" TO \"customers_memo_fkey\"",
                "ALTER TABLE \"public\".\"customers\" RENAME CONSTRAINT \"customers_mrr_check\" TO \"customers_mrr_positive\"",
            ]
        );
        // A rule changed: dropped and added again, in the commit's transaction.
        a.new_keys[0].on_delete = "CASCADE".into();
        a.new_checks[0].expression = "mrr > 0".into();
        let sql = statements(&a, Dialect::Postgres, &s);
        assert_eq!(sql[0], "ALTER TABLE \"public\".\"customers\" DROP CONSTRAINT \"customers_notes_fkey\"");
        assert_eq!(sql[1], "ALTER TABLE \"public\".\"customers\" DROP CONSTRAINT \"customers_mrr_check\"");
        assert!(
            sql[2].contains("FOREIGN KEY (\"notes\") REFERENCES \"public\".\"notes\" (\"body\")"),
            "{sql:?}"
        );
        assert!(sql[2].ends_with("ON DELETE CASCADE"), "{sql:?}");
        assert_eq!(
            sql[3],
            "ALTER TABLE \"public\".\"customers\" ADD CONSTRAINT \"customers_mrr_positive\" CHECK (mrr > 0)"
        );
        // MySQL renames neither: each is dropped and added again.
        let sql = statements(&a, Dialect::Mysql, &s);
        assert!(
            sql[0].contains("DROP FOREIGN KEY `customers_notes_fkey`")
                && sql[1].contains("DROP CONSTRAINT `customers_mrr_check`"),
            "{sql:?}"
        );
    }

    /// A new table as its tab starts one: an id, numbered, the primary key.
    fn new_table(d: Dialect, name: &str) -> Alter {
        let mut a =
            Alter { create: Some(NewTable { name: name.into(), ..NewTable::default() }), ..Alter::default() };
        let type_name = if d == Dialect::Sqlite { "INTEGER" } else { "bigint" };
        let id = column(&mut a, "id", type_name, false, None, None);
        let t = a.create.as_mut().unwrap();
        t.primary = vec![id];
        t.numbered = Some(id);
        a
    }

    fn column(
        a: &mut Alter,
        name: &str,
        type_name: &str,
        nullable: bool,
        default: Option<&str>,
        comment: Option<&str>,
    ) -> u64 {
        let id = a.next_id();
        a.added.push(NewColumn {
            id,
            name: name.into(),
            type_name: type_name.into(),
            nullable,
            default: default.map(str::to_owned),
            comment: comment.map(str::to_owned),
        });
        id
    }

    fn index(a: &mut Alter, columns: &[u64], unique: bool, key: bool) {
        let id = a.next_id();
        a.new_indexes.push(NewIndex {
            id,
            name: String::new(),
            columns: columns.iter().map(|c| ColumnRef::Added(*c)).collect(),
            descending: BTreeSet::new(),
            unique,
            method: None,
            condition: None,
            replaces: None,
            key,
            drops_first: Vec::new(),
        });
    }

    fn exams(schema: Option<&str>) -> TableRef {
        TableRef { schema: schema.map(str::to_owned), name: "exam_attempt".into(), is_view: false }
    }

    /// The table a draft makes, with the rest of what goes with it.
    fn filled(d: Dialect) -> Alter {
        let mut a = new_table(d, "exam_attempt");
        let exam = column(&mut a, "exam_id", "bigint", false, None, None);
        let started = column(&mut a, "started_at", "timestamp", false, Some("CURRENT_TIMESTAMP"), None);
        let score = column(&mut a, "score", "numeric(5,2)", true, None, Some("out of 100"));
        let mut k = key(vec![ColumnRef::Added(exam)], "exam", &["id"], &["bigint"]);
        k.id = a.next_id();
        a.new_keys.push(k);
        let id = a.next_id();
        a.new_checks.push(NewCheck {
            id,
            name: String::new(),
            expression: "score BETWEEN 0 AND 100".into(),
            replaces: None,
        });
        index(&mut a, &[exam, started], true, false);
        index(&mut a, &[score], false, false);
        a
    }

    #[test]
    fn postgres_creates_a_new_table_then_its_indexes_and_comments() {
        let a = filled(Dialect::Postgres);
        let plan = plan(&a, Dialect::Postgres, &exams(Some("public")), &Structure::default()).unwrap();
        let sql: Vec<&String> = plan.statements().collect();
        assert_eq!(
            sql[0],
            "CREATE TABLE public.exam_attempt (\n    \
             id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,\n    \
             exam_id bigint NOT NULL,\n    \
             started_at timestamp DEFAULT CURRENT_TIMESTAMP NOT NULL,\n    \
             score numeric(5,2),\n    \
             CONSTRAINT exam_attempt_exam_id_fkey FOREIGN KEY (exam_id) REFERENCES public.exam (id) \
             ON UPDATE CASCADE ON DELETE RESTRICT,\n    \
             CONSTRAINT exam_attempt_score_check CHECK (score BETWEEN 0 AND 100)\n)"
        );
        assert_eq!(
            sql[1..],
            [
                "CREATE UNIQUE INDEX exam_attempt_exam_id_started_at_key ON public.exam_attempt (exam_id, started_at)",
                "CREATE INDEX exam_attempt_score_idx ON public.exam_attempt (score)",
                "COMMENT ON COLUMN public.exam_attempt.score IS 'out of 100'",
            ]
        );
        assert_eq!(plan.steps[0].change, None, "the table goes as a whole, not a part at a time");
        assert_eq!(a.count(), 1, "one new table, however much is in it");
        assert!(
            probes(&a, Dialect::Postgres, Can::of(Dialect::Postgres), &structure()).is_empty(),
            "no rows to look at"
        );
    }

    #[test]
    fn mysql_writes_a_new_table_whole_in_one_statement() {
        let mut a = filled(Dialect::Mysql);
        let id = a.added[0].id;
        let unique = a.added[1].id;
        index(&mut a, &[unique], true, true);
        let plan = plan(&a, Dialect::Mysql, &exams(Some("shop")), &Structure::default()).unwrap();
        let sql: Vec<&String> = plan.statements().collect();
        assert_eq!(sql.len(), 1, "nothing of it lands without the rest: {sql:?}");
        let create = sql[0];
        assert!(create.starts_with(
            "CREATE TABLE shop.exam_attempt (\n    id bigint NOT NULL AUTO_INCREMENT PRIMARY KEY,"
        ));
        assert!(create.contains("\n    score numeric(5,2) COMMENT 'out of 100',"), "{create}");
        assert!(
            create.contains("\n    UNIQUE INDEX exam_attempt_exam_id_started_at_key (exam_id, started_at),")
        );
        assert!(create.contains("\n    INDEX exam_attempt_score_idx (score),"), "{create}");
        assert!(create.contains("\n    UNIQUE KEY exam_attempt_exam_id_key (exam_id),"), "{create}");
        assert!(create.contains("REFERENCES public.exam (id)"));
        assert_eq!(a.numbered(Dialect::Mysql), Some(id));
    }

    #[test]
    fn sqlite_numbers_only_its_one_integer_primary_key() {
        let mut a = filled(Dialect::Sqlite);
        let id = a.added[0].id;
        let plan = plan(&a, Dialect::Sqlite, &exams(None), &Structure::default()).unwrap();
        let sql: Vec<&String> = plan.statements().collect();
        assert!(
            sql[0].starts_with("CREATE TABLE exam_attempt (\n    id INTEGER PRIMARY KEY,\n"),
            "{}",
            sql[0]
        );
        assert_eq!(
            sql[1],
            "CREATE UNIQUE INDEX exam_attempt_exam_id_started_at_key ON exam_attempt (exam_id, started_at)"
        );
        assert_eq!(sql.len(), 3, "and no comments, which SQLite doesn't keep");

        // With a second column in the key, the id is just a column: given NOT NULL, and said so.
        let exam = a.added[1].id;
        a.create.as_mut().unwrap().primary.push(exam);
        assert_eq!(a.numbered(Dialect::Sqlite), None);
        let create = &plan_of(&a, Dialect::Sqlite)[0];
        assert!(create.contains("\n    id INTEGER NOT NULL,\n"), "{create}");
        assert!(create.contains("\n    PRIMARY KEY (id, exam_id),\n"), "{create}");
        let said = troubles(&a, Dialect::Sqlite, Can::of(Dialect::Sqlite), &Structure::default(), false);
        let numbering =
            said.iter().find(|t| t.change == Some(Change::Added(id))).expect("why id isn't numbered");
        assert!(!numbering.block && numbering.text.contains("won't be numbered"), "{said:?}");
    }

    fn plan_of(a: &Alter, d: Dialect) -> Vec<String> {
        plan(a, d, &exams(None), &Structure::default()).unwrap().statements().cloned().collect()
    }

    #[test]
    fn a_new_table_waits_for_a_name_a_column_and_named_columns() {
        let s = Structure::default();
        let blocks = |a: &Alter| -> Vec<String> {
            troubles(a, Dialect::Postgres, Can::of(Dialect::Postgres), &s, false)
                .into_iter()
                .filter(|t| t.block)
                .map(|t| t.text)
                .collect()
        };
        let mut a = new_table(Dialect::Postgres, "");
        assert_eq!(blocks(&a), ["The new table needs a name."]);
        assert!(plan_of(&a, Dialect::Postgres)[0].starts_with("CREATE TABLE … ("), "where its name will go");
        a.create.as_mut().unwrap().name = "t".into();
        column(&mut a, "", "text", true, None, None);
        assert_eq!(blocks(&a), ["A column needs a name."]);
        // A NOT NULL column without a default is fine: there are no rows to fill.
        a.added[1].name = "label".into();
        a.added[1].nullable = false;
        assert!(blocks(&a).is_empty(), "{:?}", blocks(&a));
        let id = a.added[0].id;
        a.take_back(&Change::Added(id), &s);
        assert_eq!(
            a.create.as_ref().unwrap().primary,
            Vec::<u64>::new(),
            "its place in the key goes with it"
        );
        assert_eq!(a.create.as_ref().unwrap().numbered, None);
        let label = a.added[0].id;
        a.take_back(&Change::Added(label), &s);
        assert_eq!(blocks(&a), ["The new table needs a column."]);
        assert!(!a.is_empty(), "still a new table");
    }

    #[test]
    fn a_new_table_s_ddl_is_what_commit_runs_all_of_it_new() {
        let a = filled(Dialect::Postgres);
        let lines = after_ddl(&a, Dialect::Postgres, &exams(Some("public")), &Structure::default());
        assert_eq!(lines[0].0, "CREATE TABLE public.exam_attempt (");
        assert!(lines.iter().all(|(_, mark, _)| *mark == Mark::Added));
        assert!(lines.iter().any(|(line, _, _)| line == "    exam_id bigint NOT NULL,"));
        assert_eq!(lines.last().unwrap().0, "COMMENT ON COLUMN public.exam_attempt.score IS 'out of 100';");
    }

    #[test]
    fn postgres_numbers_any_integer_column_but_not_text() {
        let mut a = new_table(Dialect::Postgres, "t");
        let id = a.added[0].id;
        a.create.as_mut().unwrap().primary.clear();
        assert_eq!(a.numbered(Dialect::Postgres), Some(id), "an identity needs no key");
        assert!(
            plan_of(&a, Dialect::Postgres)[0].contains("    id bigint GENERATED BY DEFAULT AS IDENTITY\n")
        );
        a.added[0].type_name = "text".into();
        assert_eq!(a.numbered(Dialect::Postgres), None);
        assert!(plan_of(&a, Dialect::Postgres)[0].contains("    id text NOT NULL\n"));
    }
}
