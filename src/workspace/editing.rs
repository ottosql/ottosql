//! Editing in the grid beyond a cell's value (CHG-9, proposal 11): adding,
//! duplicating and deleting rows, setting NULL, undo and redo across the
//! window's tables, the larger editor for long values, and counting the rows
//! that point at a row about to be deleted, so the preview can say what the
//! database will do with them.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use egui::{
    Align, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modal, Modifiers, RichText, ScrollArea, TextEdit,
};

use super::changes::{Change, ChangeSet, NewCell, RowKey};
use super::structure::{Edit, NewField};
use super::{Loadable, Msg, Source, TabId, Workspace, table_mut};
use crate::db::alter::{self, Alter, ColumnRef, NewCheck, NewColumn, NewIndex, NewKey};
use crate::db::browse::{self, Shape, TableInfo, TableRef};
use crate::db::can::Can;
use crate::db::check;
use crate::db::clause;
use crate::db::structure::{Reference, Structure};
use crate::grid::{Cell, Command, GridSource, RowMark, RowState};
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, Kind};

/// The most of a value the larger editor reads, in characters; a longer one
/// opens read-only.
pub(super) const EDITOR_LIMIT: usize = 1_000_000;
/// Undo steps kept.
const HISTORY: usize = 500;
const STAGE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);

/// What adding rows and setting NULL need to know of a column.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ColumnMeta {
    pub nullable: bool,
    /// The database fills it: an identity, auto-increment or SQLite rowid key.
    pub auto: bool,
    /// Computed from other columns, never written.
    pub generated: bool,
    pub default: bool,
    /// A unique key on its own, which a copy of a row mustn't copy.
    pub unique: bool,
}

impl ColumnMeta {
    /// Commit needs a value in it.
    pub fn required(&self) -> bool {
        !self.nullable && !self.default && !self.auto && !self.generated
    }
}

/// The facts for each of the shape's columns, from the table's structure.
pub(super) fn column_meta(shape: &Shape, s: &Structure, can: Can) -> Vec<ColumnMeta> {
    let keys = s.columns.iter().filter(|d| d.primary_key).count();
    shape
        .columns
        .iter()
        .map(|c| {
            let Some(def) = s.columns.iter().find(|d| d.name == c.name) else {
                return ColumnMeta { nullable: true, ..Default::default() };
            };
            let alone = |covers: &[String]| covers.len() == 1 && covers[0] == c.name;
            // A lone INTEGER PRIMARY KEY, where that's the rowid, the database fills itself.
            let rowid = can.rowid_keys
                && def.primary_key
                && keys == 1
                && def.type_name.eq_ignore_ascii_case("INTEGER");
            ColumnMeta {
                nullable: def.nullable,
                auto: matches!(def.automatic, Some("identity" | "auto increment")) || rowid,
                generated: def.automatic == Some("generated"),
                default: def.default.is_some(),
                unique: (def.primary_key && keys == 1)
                    || s.indexes.iter().any(|i| i.unique && alone(&i.covers)),
            }
        })
        .collect()
}

/// Staged changes as they were before each change, for undo, and before each
/// undo, for redo. Each step remembers the table it was in.
#[derive(Default)]
pub(super) struct History {
    pub(super) back: Vec<(ChangeSet, TableRef)>,
    pub(super) forward: Vec<(ChangeSet, TableRef)>,
    /// The new table whose name was the last thing typed: the rest of it
    /// joins that change.
    pub(super) naming: Option<TableRef>,
}

impl History {
    /// Remembers `before`, when what happened since changed anything.
    pub fn record(&mut self, before: ChangeSet, now: &ChangeSet, table: &TableRef) {
        self.naming = None;
        if before != *now {
            self.back.push((before, table.clone()));
            if self.back.len() > HISTORY {
                self.back.remove(0);
            }
            self.forward.clear();
        }
    }

    pub fn clear(&mut self) {
        self.back.clear();
        self.forward.clear();
        self.naming = None;
    }
}

/// Rows elsewhere pointing at a row staged for deletion, counted read-only.
pub(super) struct Pointing {
    pub reference: Reference,
    /// None while counting.
    pub count: Option<Result<u64, String>>,
}

/// What the preview says about the rows pointing at a deleted row, if
/// anything, and whether it's a warning.
pub(super) fn pointing_note(p: &Pointing) -> Option<(String, bool)> {
    let r = &p.reference;
    let key = format!("{}.{}", r.label, r.columns.join(", "));
    match &p.count {
        None => Some((format!("Counting the rows in {} that point at this row…", r.label), false)),
        Some(Err(e)) => {
            Some((format!("Couldn't count the rows in {} that point at this row: {e}", r.label), true))
        }
        Some(Ok(0)) => None,
        Some(Ok(n)) => {
            let rows = if *n == 1 {
                format!("1 row in {} points", r.label)
            } else {
                format!("{n} rows in {} point", r.label)
            };
            let what = match r.on_delete.as_str() {
                "CASCADE" => "so the database will delete them too".to_owned(),
                "SET NULL" => format!("so the database will set their {} to NULL", r.columns.join(", ")),
                "SET DEFAULT" => {
                    format!("so the database will set their {} to its default", r.columns.join(", "))
                }
                _ => "so the database will refuse this delete".to_owned(),
            };
            Some((
                format!(
                    "{rows} at this row ({key}, ON DELETE {}), {what}. Counted first, read-only.",
                    r.on_delete
                ),
                true,
            ))
        }
    }
}

/// Which row the larger editor is on: a saved one by its key, or a new one.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum SheetRow {
    Saved(RowKey),
    New(u64),
}

/// The larger editor, for a long value or any cell.
pub(super) struct Sheet {
    pub generation: u64,
    pub row: SheetRow,
    pub col: usize,
    pub column: String,
    pub type_name: String,
    /// "customers, id 3"
    pub place: String,
    pub text: String,
    /// What it opened with: staging it unchanged changes nothing.
    pub initial: String,
    /// The value as loaded, whole: editing back to it unstages the cell.
    pub original: Option<String>,
    pub length: Option<u64>,
    pub loading: bool,
    pub read_only: Option<String>,
    pub nullable: bool,
    pub wrap: bool,
    pub error: Option<String>,
    focused: bool,
}

/// What the larger editor was asked to do.
enum SheetAction {
    Stage(Option<String>),
    Cancel,
}

/// A table tab's grid source, over the workspace's fields and the tab's. A
/// macro, so the borrows of each field stay apart: `$open` comes from the
/// workspace's tabs while `$ws.changes` is borrowed too.
macro_rules! grid_source {
    ($ws:expr, $open:expr, $shape:expr, $ctx:expr) => {{
        let meta = match &$open.structure {
            Some(Loadable::Ready(s)) => editing::column_meta($shape, s, $ws.session.can()),
            _ => Vec::new(),
        };
        let dialect = $ws.session.dialect();
        let asked_order = clause::order_terms(&$open.asked().view.order, dialect);
        Source {
            new_values: editing::new_values(&$ws.changes, &$open.info.table),
            meta,
            cache: &mut $open.cache,
            changes: &mut $ws.changes,
            total: $shape.rows,
            window: $open.showing.window($shape.rows),
            view: $open.showing.view.clone(),
            asked_order,
            dialect,
            fetch: $open.fetch,
            waiting: $open.awaited.is_some(),
            shape: $shape,
            info: &$open.info,
            session: &$ws.session,
            reader: &$ws.reader,
            runtime: &$ws.runtime,
            tx: &$ws.tx,
            ctx: $ctx,
            viewport: $ws.viewport,
            generation: $open.generation,
            committing: $ws.committing,
        }
    }};
}
pub(super) use grid_source;

impl Workspace {
    /// Does what the grid asked.
    /// Stages (or takes back) a schema change made in a table tab's structure
    /// view. A change that puts a column back as it was unstages instead; a
    /// name another column has already is refused.
    /// Stages a change to the structure in a table's tab, or a new table's.
    pub(super) fn stage_schema(&mut self, generation: u64, edit: Edit) {
        let dialect = self.session.dialect();
        let Some((s, info, has_rows)) = self.schema_target(generation) else { return };
        let naming = matches!(edit, Edit::NameTable(_));
        let column = |name: &str| s.columns.iter().find(|c| c.name == name);
        // Another column (as it will be named) already has this name.
        let taken = |a: &Alter, name: &str, mine: &ColumnRef| {
            let existing = s
                .columns
                .iter()
                .filter(|c| *mine != ColumnRef::Existing(c.name.clone()))
                .map(|c| a.renamed.get(&c.name).unwrap_or(&c.name).clone());
            let added = a.added.iter().filter(|c| *mine != ColumnRef::Added(c.id)).map(|c| c.name.clone());
            existing.chain(added).any(|n| n.eq_ignore_ascii_case(name))
        };
        let before = self.changes.clone();
        let mut refused = None;
        self.changes.edit_alter(&info, &s, has_rows, |a| match edit {
            Edit::Rename(c, to) => {
                if to.is_empty() || to == c {
                    a.renamed.remove(&c);
                } else if taken(a, &to, &ColumnRef::Existing(c.clone())) {
                    refused = Some(format!("{} already has a column named {to}", info.label));
                } else {
                    a.renamed.insert(c, to);
                }
            }
            Edit::Retype(c, to) => {
                // The list shows the short name: typing it back is no change.
                let was = column(&c).map_or("", |x| x.type_name.as_str());
                let same = dialect.type_label(&to).eq_ignore_ascii_case(&dialect.type_label(was));
                if to.is_empty() || same {
                    a.retyped.remove(&c);
                } else {
                    a.retyped.insert(c, to);
                }
            }
            Edit::Nullable(c, allows) => {
                if column(&c).is_some_and(|x| x.nullable == allows) {
                    a.nullable.remove(&c);
                } else {
                    a.nullable.insert(c, allows);
                }
            }
            Edit::Default(c, value) => {
                if column(&c).is_some_and(|x| x.default == value) {
                    a.defaults.remove(&c);
                } else {
                    a.defaults.insert(c, value);
                }
            }
            Edit::Comment(c, value) => {
                let value = value.filter(|v| !v.is_empty());
                if column(&c).is_some_and(|x| x.comment == value) {
                    a.comments.remove(&c);
                } else {
                    a.comments.insert(c, value);
                }
            }
            Edit::Move(c, to) => a.move_column(&s, &c, to),
            Edit::Drop(c) => {
                if !a.dropped.remove(&c) {
                    a.dropped.insert(c);
                }
            }
            Edit::AddColumn => {
                let id = a.next_id();
                let type_name = super::structure::new_column_type(dialect).to_owned();
                a.added.push(NewColumn {
                    id,
                    name: String::new(),
                    type_name,
                    nullable: true,
                    default: None,
                    comment: None,
                });
            }
            Edit::SetNew(id, field) => {
                if let NewField::Name(name) = &field
                    && !name.is_empty()
                    && taken(a, name, &ColumnRef::Added(id))
                {
                    refused = Some(format!("{} already has a column named {name}", info.label));
                    return;
                }
                let Some(c) = a.added.iter_mut().find(|c| c.id == id) else { return };
                match field {
                    NewField::Name(name) => c.name = name,
                    NewField::Type(t) if !t.is_empty() => c.type_name = t,
                    NewField::Type(_) => {}
                    NewField::Default(value) => c.default = value,
                    NewField::Nullable(allows) => c.nullable = allows,
                    NewField::Comment(value) => c.comment = value.filter(|v| !v.is_empty()),
                }
            }
            // A change to an index, key or check: it's dropped and its new
            // self added, as one change. A second change replaces the first;
            // one that leaves it as it was is no change.
            Edit::AddIndex(index) => match index.replaces.clone() {
                Some(old) => {
                    a.new_indexes.retain(|i| i.replaces.as_ref() != Some(&old));
                    let same =
                        s.indexes.iter().find(|x| x.name == old).is_some_and(|x| {
                            index.name == x.name && alter::index_same_but_name(a, &index, x)
                        });
                    // Keys dropped with it go with the change now, if it still needs them gone.
                    a.drops_first.remove(&old);
                    if same {
                        a.dropped_indexes.remove(&old);
                    } else {
                        a.dropped_indexes.insert(old);
                        let id = a.next_id();
                        a.new_indexes.push(NewIndex { id, ..index });
                    }
                }
                None => {
                    let id = a.next_id();
                    a.new_indexes.push(NewIndex { id, ..index });
                }
            },
            Edit::AddKey(key) => match key.replaces.clone() {
                Some(old) => {
                    a.new_keys.retain(|k| k.replaces.as_ref() != Some(&old));
                    let same = s.foreign_keys.iter().find(|k| alter::key_id(k) == old).is_some_and(|k| {
                        k.name.as_deref().unwrap_or_default() == key.name && alter::key_same_but_name(&key, k)
                    });
                    if same {
                        a.dropped_keys.remove(&old);
                    } else {
                        a.dropped_keys.insert(old);
                        let id = a.next_id();
                        a.new_keys.push(NewKey { id, ..key });
                    }
                }
                None => {
                    let id = a.next_id();
                    a.new_keys.push(NewKey { id, ..key });
                }
            },
            Edit::DropKey(key) => {
                // A changed one goes as it was: its change with it.
                if a.new_keys.iter().any(|k| k.replaces.as_ref() == Some(&key)) {
                    a.new_keys.retain(|k| k.replaces.as_ref() != Some(&key));
                    a.dropped_keys.insert(key);
                } else if !a.dropped_keys.remove(&key) {
                    a.dropped_keys.insert(key);
                }
            }
            Edit::AddCheck(check) => match check.replaces.clone() {
                Some(old) => {
                    a.new_checks.retain(|c| c.replaces.as_ref() != Some(&old));
                    let same = s.checks.iter().find(|c| alter::check_id(c) == old).is_some_and(|c| {
                        c.name.as_deref().unwrap_or_default() == check.name
                            && alter::check_same_but_name(&check, c)
                    });
                    if same {
                        a.dropped_checks.remove(&old);
                    } else {
                        a.dropped_checks.insert(old);
                        let id = a.next_id();
                        a.new_checks.push(NewCheck { id, ..check });
                    }
                }
                None => {
                    let id = a.next_id();
                    a.new_checks.push(NewCheck { id, ..check });
                }
            },
            Edit::DropCheck(check) => {
                if a.new_checks.iter().any(|c| c.replaces.as_ref() == Some(&check)) {
                    a.new_checks.retain(|c| c.replaces.as_ref() != Some(&check));
                    a.dropped_checks.insert(check);
                } else if !a.dropped_checks.remove(&check) {
                    a.dropped_checks.insert(check);
                }
            }
            // Other tables' keys pointing at a unique key go first, when ticked.
            Edit::DropIndex(name, also) => {
                let drop = a.new_indexes.iter().any(|i| i.replaces.as_ref() == Some(&name))
                    || !a.dropped_indexes.contains(&name);
                a.new_indexes.retain(|i| i.replaces.as_ref() != Some(&name));
                a.drops_first.remove(&name);
                if drop {
                    if !also.is_empty() {
                        a.drops_first.insert(name.clone(), also);
                    }
                    a.dropped_indexes.insert(name);
                } else {
                    a.dropped_indexes.remove(&name);
                }
            }
            Edit::DropTrigger(name) => {
                if !a.dropped_triggers.remove(&name) {
                    a.dropped_triggers.insert(name);
                }
            }
            Edit::TakeBack(change) => a.take_back(&change, &s),
            Edit::NameTable(name) => {
                if let Some(new) = &mut a.create {
                    new.name = name;
                }
            }
            Edit::Primary(id) => {
                if let Some(new) = &mut a.create {
                    if new.primary.contains(&id) {
                        new.primary.retain(|c| *c != id);
                    } else {
                        new.primary.push(id);
                    }
                }
            }
        });
        if let Some(why) = refused {
            self.notify(why);
        }
        // A name typed is one change to undo, not one a letter.
        if self.changes != before && !(naming && self.history.naming.as_ref() == Some(&info.table)) {
            self.history.record(before, &self.changes, &info.table);
        }
        self.history.naming = naming.then(|| info.table.clone());
    }

    /// What a structure change is made against, in the tab numbered `generation`:
    /// a table's structure, or a new table's empty one; and whether it has rows.
    fn schema_target(&self, generation: u64) -> Option<(Arc<Structure>, TableInfo, bool)> {
        self.tabs.iter().find_map(|tab| match tab {
            super::Tab::Table(open) if open.generation == generation => {
                let Some(Loadable::Ready(s)) = &open.structure else { return None };
                let has_rows = match &open.shape {
                    Loadable::Ready(shape) => shape.rows > 0 || !shape.rows_exact,
                    _ => true,
                };
                Some((s.clone(), open.info.clone(), has_rows))
            }
            super::Tab::NewTable(new) if new.generation == generation => {
                let label = if new.title.is_empty() { "The new table".to_owned() } else { new.title.clone() };
                let info =
                    TableInfo { table: new.key.clone(), label, estimated_rows: Some(0), materialized: false };
                Some((new.structure.clone(), info, false))
            }
            _ => None,
        })
    }

    pub(super) fn grid_command(&mut self, generation: u64, command: Command, ctx: &egui::Context) {
        match command {
            Command::Undo => self.undo(),
            Command::Redo => self.redo(),
            Command::AddRow => self.add_row(generation, None),
            Command::Duplicate(row) => self.add_row(generation, Some(row)),
            Command::Delete(rows) => self.delete_rows(generation, rows, ctx),
            Command::SetNull(rows, cols) => self.set_null(generation, rows, cols, ctx),
            Command::SetEmpty(rows, cols) => self.set_empty(generation, rows, cols, ctx),
            Command::Filter(condition) => self.add_filter(generation, &condition, ctx),
            Command::OpenEditor(cell) => self.open_sheet(generation, cell, ctx),
            Command::Revert(cell) => self.revert(generation, cell, ctx),
        }
    }

    /// Runs `f` on the tab's grid source, and remembers the staged changes
    /// before it for undo.
    fn changing<R>(
        &mut self,
        generation: u64,
        ctx: &egui::Context,
        f: impl FnOnce(&mut Source<'_>) -> R,
    ) -> Option<R> {
        use super::editing;
        let before = self.changes.clone();
        let open = table_mut(&mut self.tabs, generation)?;
        let Loadable::Ready(shape) = &open.shape else { return None };
        let table = open.info.table.clone();
        let mut source = grid_source!(self, open, shape, ctx);
        let result = f(&mut source);
        let now = self.changes.clone();
        self.history.record(before, &now, &table);
        Some(result)
    }

    pub(super) fn undo(&mut self) {
        let Some((before, table)) = self.history.back.pop() else {
            self.notify("Nothing to undo");
            return;
        };
        let now = std::mem::replace(&mut self.changes, before);
        self.history.naming = None;
        self.history.forward.push((now, table.clone()));
        self.bring_forward(&table);
        self.notify(format!("Undone, in {}", self.label_of(&table)));
    }

    pub(super) fn redo(&mut self) {
        let Some((after, table)) = self.history.forward.pop() else {
            self.notify("Nothing to redo");
            return;
        };
        let now = std::mem::replace(&mut self.changes, after);
        self.history.naming = None;
        self.history.back.push((now, table.clone()));
        self.bring_forward(&table);
        self.notify(format!("Redone, in {}", self.label_of(&table)));
    }

    fn label_of(&self, table: &TableRef) -> String {
        if let Some(new) = self.tabs.iter().find_map(|t| match t {
            super::Tab::NewTable(new) if &new.key == table => Some(new),
            _ => None,
        }) {
            return if new.title.is_empty() { "the new table".to_owned() } else { new.title.clone() };
        }
        match &self.tables {
            Loadable::Ready(list) => {
                list.iter().find(|t| &t.table == table).map_or(table.name.clone(), |t| t.label.clone())
            }
            _ => table.name.clone(),
        }
    }

    /// Brings forward the tab where an undone change was, when it's open,
    /// with its grid taking the keys, so ⌘Z can go on.
    fn bring_forward(&mut self, table: &TableRef) {
        let tab = self.tabs.iter().find_map(|t| match t {
            super::Tab::Table(open) if &open.info.table == table => Some(open.generation),
            _ => None,
        });
        if let Some(generation) = tab {
            self.activate(TabId::Table(generation));
            if let Some(open) = table_mut(&mut self.tabs, generation) {
                open.grid.focus();
            }
        }
        let new = self.tabs.iter().find_map(|t| match t {
            super::Tab::NewTable(new) if &new.key == table => Some(new.generation),
            _ => None,
        });
        if let Some(generation) = new {
            self.activate(TabId::NewTable(generation));
        }
    }

    /// Adds a row at the top of the grid, empty or copied from `from`, and
    /// opens the editor on the first column that needs a value.
    fn add_row(&mut self, generation: u64, from: Option<u64>) {
        let can = self.session.can();
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        if open.info.table.is_view {
            self.notify("Views can't be edited here yet.");
            return;
        }
        let Some(Loadable::Ready(structure)) = &open.structure else {
            self.notify("Reading the table's structure; try again in a moment.");
            return;
        };
        let meta = column_meta(shape, structure, can);
        let new_rows = self.changes.added(&open.info.table).len() as u64;
        // A copy takes a saved row's values, but for its key, unique columns,
        // what the database fills, and values too long to have been read whole.
        let mut skipped_long = false;
        let copied: Option<Vec<Option<String>>> = from.and_then(|row| {
            let index = row.checked_sub(new_rows)?;
            match open.cache.row(open.showing.window(shape.rows).start + index) {
                RowState::Ready(values) => Some(
                    values[..shape.columns.len()].iter().map(|v| v.as_deref().map(str::to_owned)).collect(),
                ),
                _ => None,
            }
        });
        if from.is_some() && copied.is_none() {
            self.notify("Pick a saved row to duplicate.");
            return;
        }
        let cells: Vec<NewCell> = meta
            .iter()
            .enumerate()
            .map(|(i, m)| match &copied {
                _ if m.auto || m.generated => NewCell::Unset,
                Some(values) if !m.unique => match &values[i] {
                    Some(v) if browse::is_cut(v) => {
                        skipped_long = true;
                        NewCell::Unset
                    }
                    v => NewCell::Set(v.clone()),
                },
                _ => NewCell::Unset,
            })
            .collect();
        let required: Vec<bool> = meta.iter().map(ColumnMeta::required).collect();
        let first = required
            .iter()
            .zip(&cells)
            .position(|(r, c)| *r && *c == NewCell::Unset)
            .or_else(|| meta.iter().position(|m| !m.auto && !m.generated))
            .unwrap_or(0);
        let before = self.changes.clone();
        self.changes.add_row(&open.info, shape, cells, required);
        let table = open.info.table.clone();
        open.grid.edit(Cell { row: 0, col: first });
        let now = self.changes.clone();
        self.history.record(before, &now, &table);
        if from.is_some() {
            self.notify(if skipped_long {
                "Duplicated, but for the key, the unique columns and values too long to copy"
            } else {
                "Duplicated, but for the key and the unique columns"
            });
        }
    }

    /// Stages the deletion of the rows in `rows`: new ones just go; saved ones
    /// are struck through, and the rows pointing at them are counted.
    fn delete_rows(&mut self, generation: u64, rows: Range<u64>, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        if let Some(reason) = &shape.read_only {
            let reason = reason.clone();
            self.notify(reason);
            return;
        }
        let table = open.info.table.clone();
        let added: Vec<u64> = self.changes.added(&table).iter().map(|r| r.id).collect();
        let new_rows = added.len() as u64;
        let references: Vec<Reference> = match &open.structure {
            Some(Loadable::Ready(s)) => s.referenced_by.clone(),
            _ => Vec::new(),
        };
        let mut saved = Vec::new();
        let mut unloaded = false;
        for row in rows.clone() {
            if row < new_rows {
                continue;
            }
            match open.cache.row(open.showing.window(shape.rows).start + row - new_rows) {
                RowState::Ready(values) => {
                    let Some(key) = shape.row_key(values) else { continue };
                    let values: Vec<Option<String>> = values[..shape.columns.len()]
                        .iter()
                        .map(|v| v.as_deref().map(str::to_owned))
                        .collect();
                    saved.push((key, values));
                }
                _ => unloaded = true,
            }
        }
        let before = self.changes.clone();
        for row in rows.clone().filter(|r| *r < new_rows) {
            self.changes.drop_change(&table, &Change::Added(added[row as usize]));
        }
        let mut counts = Vec::new();
        for (key, values) in saved {
            if self.changes.is_deleted(&table, &key) {
                continue;
            }
            self.changes.delete_row(&open.info, shape, key.clone(), values.clone());
            // Count, read-only, the rows each foreign key here would leave pointing at nothing.
            let mut pointing = Vec::new();
            for reference in &references {
                let at: Option<Vec<String>> = reference
                    .refers_to
                    .iter()
                    .map(|name| {
                        shape.columns.iter().position(|c| &c.name == name).and_then(|i| values[i].clone())
                    })
                    .collect();
                // A NULL, or a value too long to match on, can't be pointed at here.
                let Some(at) = at.filter(|v| !v.iter().any(|x| browse::is_cut(x))) else { continue };
                counts.push((key.clone(), pointing.len(), reference.clone(), at));
                pointing.push(Pointing { reference: reference.clone(), count: None });
            }
            self.pointing.insert((table.clone(), key), pointing);
        }
        open.grid.select(Cell { row: rows.start, col: open.grid.cursor().map_or(0, |c| c.col) });
        let now = self.changes.clone();
        self.history.record(before, &now, &table);
        for (key, index, reference, values) in counts {
            let (session, tx, ctx, viewport, table) =
                (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport, table.clone());
            self.runtime.spawn(async move {
                let result =
                    check::referencing(&session, &reference.table, &reference.columns, &values).await;
                let _ = tx.send(Msg::Pointing { table, key, index, result });
                ctx.request_repaint_of(viewport);
            });
        }
        if unloaded {
            self.notify("Some of those rows hadn't loaded, so they weren't deleted.");
        }
    }

    fn set_null(&mut self, generation: u64, rows: Range<u64>, cols: Range<usize>, ctx: &egui::Context) {
        let refused = self.changing(generation, ctx, |source| {
            let mut refused = None;
            for row in rows.clone() {
                for col in cols.clone() {
                    match source.null_blocker(row, col) {
                        None => source.stage(row, col, None),
                        Some(reason) => refused = refused.or(Some(reason)),
                    }
                }
            }
            refused
        });
        if let Some(Some(reason)) = refused {
            self.notify(reason);
        }
    }

    fn set_empty(&mut self, generation: u64, rows: Range<u64>, cols: Range<usize>, ctx: &egui::Context) {
        let refused = self.changing(generation, ctx, |source| {
            let mut refused = None;
            for row in rows.clone() {
                for col in cols.clone() {
                    match source.empty_blocker(row, col) {
                        None => source.stage(row, col, Some(String::new())),
                        Some(reason) => refused = refused.or(Some(reason)),
                    }
                }
            }
            refused
        });
        if let Some(Some(reason)) = refused {
            self.notify(reason);
        }
    }

    fn revert(&mut self, generation: u64, cell: Cell, ctx: &egui::Context) {
        self.changing(generation, ctx, |source| source.revert(cell));
    }

    /// Opens the larger editor on a cell, reading a long value whole first.
    fn open_sheet(&mut self, generation: u64, cell: Cell, ctx: &egui::Context) {
        use super::editing;
        let opened = (|| {
            let open = table_mut(&mut self.tabs, generation)?;
            let label = open.info.label.clone();
            let Loadable::Ready(shape) = &open.shape else { return None };
            let column = shape.columns.get(cell.col)?.clone();
            let source = grid_source!(self, open, shape, ctx);
            if let Some(reason) = source.edit_blocker(cell.row, cell.col) {
                return Some(Err(reason));
            }
            let nullable = source.null_blocker(cell.row, cell.col).is_none();
            let cut = source.is_cut(cell.row, cell.col);
            let (row, place, original, text) = match source.mark(cell.row) {
                RowMark::New => {
                    let id = source.new_row(cell.row)?;
                    let value = match source.row(cell.row) {
                        RowState::Ready(values) => values.get(cell.col).cloned().flatten().map(String::from),
                        _ => None,
                    };
                    (SheetRow::New(id), format!("{label}, a new row"), None, value.unwrap_or_default())
                }
                _ => {
                    let key = source.saved_key(cell.row)?;
                    let place = format!("{label}, {}", key_text(shape, &key));
                    let loaded = match source.row(cell.row) {
                        RowState::Ready(values) => values.get(cell.col).cloned().flatten().map(String::from),
                        _ => None,
                    };
                    let current = match source.staged(cell.row, cell.col) {
                        Some(staged) => staged.map(str::to_owned),
                        None => loaded.clone(),
                    };
                    (SheetRow::Saved(key), place, loaded, current.unwrap_or_default())
                }
            };
            let table = source.info.table.clone();
            Some(Ok((row, place, original, text, nullable, cut, column, shape.clone(), table)))
        })();
        let (row, place, original, text, nullable, cut, column, shape, table) = match opened {
            Some(Ok(found)) => found,
            Some(Err(reason)) => {
                self.notify(reason);
                return;
            }
            None => return,
        };
        let loading = cut && matches!(row, SheetRow::Saved(_));
        if let (true, SheetRow::Saved(key)) = (loading, &row) {
            let (session, tx, ctx, viewport, key) =
                (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport, key.clone());
            let col = cell.col;
            self.runtime.spawn(async move {
                let result = browse::full_value(&session, &table, &shape, &key, col, EDITOR_LIMIT).await;
                let _ = tx.send(Msg::FullValue { generation, key, col, result });
                ctx.request_repaint_of(viewport);
            });
        }
        self.sheet = Some(Sheet {
            generation,
            row,
            col: cell.col,
            column: column.name.clone(),
            type_name: self.session.dialect().type_label(&column.type_name),
            place,
            length: (!loading).then(|| text.chars().count() as u64),
            initial: if loading { String::new() } else { text.clone() },
            text: if loading { String::new() } else { text },
            original: if loading { None } else { original },
            loading,
            read_only: None,
            nullable,
            wrap: true,
            error: None,
            focused: false,
        });
    }

    /// The whole of a long value, read for the larger editor.
    pub(super) fn full_value_read(
        &mut self,
        generation: u64,
        key: RowKey,
        col: usize,
        result: Result<(u64, Option<String>), crate::db::Failure>,
    ) {
        let Some(sheet) = &mut self.sheet else { return };
        if sheet.generation != generation || sheet.col != col || sheet.row != SheetRow::Saved(key) {
            return;
        }
        sheet.loading = false;
        match result {
            Ok((length, value)) => {
                sheet.length = Some(length);
                sheet.text = value.clone().unwrap_or_default();
                sheet.initial = sheet.text.clone();
                sheet.original = value;
                if length > EDITOR_LIMIT as u64 {
                    sheet.read_only = Some(format!(
                        "It's {} characters; values over {} open read-only, showing the first {}.",
                        crate::grid::thousands(length),
                        crate::grid::thousands(EDITOR_LIMIT as u64),
                        crate::grid::thousands(EDITOR_LIMIT as u64)
                    ));
                }
            }
            Err(f) => sheet.error = Some(f.message),
        }
    }

    /// The larger editor, when it's open.
    pub(super) fn sheet_ui(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(sheet) = &mut self.sheet else { return };
        let mut action = None;
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(12)
            .inner_margin(Margin::same(16));
        let font = crate::fonts::look(ctx).editor.clone();
        Modal::new(Id::unique(("ws-sheet", self.viewport))).frame(frame).show(ctx, |ui| {
            ui.set_width(640.0_f32.min(ctx.content_rect().width() - 80.0));
            let editable = !sheet.loading && sheet.read_only.is_none() && sheet.error.is_none();
            if editable && ui.input_mut(|i| i.consume_shortcut(&STAGE)) {
                action = Some(SheetAction::Stage(Some(sheet.text.clone())));
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                action = Some(SheetAction::Cancel);
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new(&sheet.column).font(mono(13.5)).strong().color(p.fg));
                ui.label(RichText::new(format!("· {}", sheet.place)).font(semibold(13.0)).color(p.fg));
            });
            let about = match (sheet.loading, sheet.length) {
                (true, _) => "Reading the whole value, by the row's key…".to_owned(),
                (false, Some(n)) => format!("{} characters · {}", crate::grid::thousands(n), sheet.type_name),
                (false, None) => sheet.type_name.clone(),
            };
            ui.label(RichText::new(about).font(sans(12.0)).color(p.muted));
            for note in [&sheet.read_only, &sheet.error].into_iter().flatten() {
                ui.label(RichText::new(note).font(sans(12.0)).color(p.err));
            }
            ui.add_space(8.0);
            Frame::new()
                .fill(p.panel)
                .stroke(egui::Stroke::new(1.0, p.border_strong))
                .corner_radius(8)
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    let scroll = if sheet.wrap { ScrollArea::vertical() } else { ScrollArea::both() };
                    scroll.max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                        let width = if sheet.wrap { ui.available_width() } else { f32::INFINITY };
                        let edit = ui.add(
                            TextEdit::multiline(&mut sheet.text)
                                .font(font.clone())
                                .frame(Frame::NONE)
                                .desired_width(width)
                                .desired_rows(14)
                                .interactive(editable)
                                .lock_focus(true),
                        );
                        ui.ctx().accesskit_node_builder(edit.id, |node| node.set_label(sheet.column.clone()));
                        if editable && !sheet.focused {
                            edit.request_focus();
                            sheet.focused = true;
                        }
                    });
                });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.checkbox(&mut sheet.wrap, "Wrap");
                let json = sheet.type_name.to_ascii_lowercase().starts_with("json");
                if json && widgets::button(ui, p, Kind::Ghost, "Format", editable).clicked() {
                    match format_json(&sheet.text) {
                        Some(pretty) => sheet.text = pretty,
                        None => sheet.error = Some("That isn't valid JSON.".into()),
                    }
                }
                if sheet.nullable && widgets::button(ui, p, Kind::Ghost, "Set to NULL", editable).clicked() {
                    action = Some(SheetAction::Stage(None));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let key = widgets::shortcut_label(ui.ctx(), &STAGE);
                    if widgets::button_with_key(ui, p, Kind::Primary, "Stage", Some(&key), editable).clicked()
                    {
                        action = Some(SheetAction::Stage(Some(sheet.text.clone())));
                    }
                    let close = if editable { "Cancel" } else { "Close" };
                    if widgets::button(ui, p, Kind::Ghost, close, true).clicked() {
                        action = Some(SheetAction::Cancel);
                    }
                });
            });
        });
        match action {
            Some(SheetAction::Cancel) => self.sheet = None,
            Some(SheetAction::Stage(value)) => {
                let sheet = self.sheet.take().expect("open");
                // Left as it opened, nothing has changed: a NULL stays a NULL.
                if value.as_deref() == Some(sheet.initial.as_str()) {
                    return;
                }
                let length = value.as_ref().map(|v| v.chars().count());
                self.changing(sheet.generation, ctx, |source| source.stage_sheet(&sheet, value));
                self.notify(match length {
                    Some(n) => {
                        format!("Staged {}: {} characters", sheet.column, crate::grid::thousands(n as u64))
                    }
                    None => format!("Staged {}: NULL", sheet.column),
                });
            }
            None => {}
        }
    }

    /// The preview's notes for one statement: what a new row still needs, or
    /// what the database will do with the rows pointing at a deleted one.
    pub(super) fn statement_notes(
        &self,
        table: &TableRef,
        change: &Change,
        unfilled: &[(TableRef, u64, Vec<String>)],
    ) -> Vec<(String, bool)> {
        match change {
            Change::Added(id) => unfilled
                .iter()
                .filter(|(t, row, _)| t == table && row == id)
                .map(|(_, _, names)| {
                    (format!("This new row needs {} before Commit.", names.join(", ")), true)
                })
                .collect(),
            Change::Deleted(key) => self
                .pointing
                .get(&(table.clone(), key.clone()))
                .into_iter()
                .flatten()
                .filter_map(pointing_note)
                .collect(),
            Change::Edited(_) => Vec::new(),
        }
    }
}

/// "id 3", or "id 3, part 2" for a key over several columns.
fn key_text(shape: &Shape, key: &[Option<String>]) -> String {
    shape
        .key
        .iter()
        .zip(key)
        .map(|(k, v)| format!("{} {}", k.name, v.as_deref().unwrap_or("NULL")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// JSON laid out two spaces to a level, keys left in their order (which
/// parsing into a map wouldn't do); None when it isn't valid JSON.
pub(super) fn format_json(text: &str) -> Option<String> {
    // Only to check it parses: the layout below keeps the keys' order.
    serde_json::from_str::<serde_json::Value>(text).ok()?;
    let mut out = String::with_capacity(text.len() * 2);
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                // An empty object or list stays on one line.
                let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
                if matches!(next, Some('}' | ']')) {
                    continue;
                }
                depth += 1;
                newline(&mut out, depth);
            }
            '}' | ']' => {
                if !matches!(out.trim_end().chars().last(), Some('{' | '[')) {
                    depth = depth.saturating_sub(1);
                    newline(&mut out, depth);
                }
                out.push(c);
            }
            ',' => {
                out.push(c);
                newline(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    Some(out)
}

/// What [`Workspace::pointing`] keeps: by table and deleted row.
pub(super) type PointingMap = HashMap<(TableRef, RowKey), Vec<Pointing>>;

/// Grid rows past this are the table's own; those above are new.
pub(super) fn new_values(changes: &ChangeSet, table: &TableRef) -> Vec<Vec<Option<Box<str>>>> {
    changes
        .added(table)
        .iter()
        .map(|row| {
            row.cells
                .iter()
                .map(|c| match c {
                    NewCell::Set(v) => v.as_deref().map(Into::into),
                    NewCell::Unset => None,
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::browse::Dialect;

    /// SQLite's lone INTEGER PRIMARY KEY is its rowid, which it fills itself,
    /// so a new row needs no value there; elsewhere it does.
    #[test]
    fn only_sqlite_fills_a_lone_integer_key_itself() {
        use crate::db::browse::{Column, Shape};
        use crate::db::structure::ColumnDef;
        let def = |name: &str, primary_key: bool| ColumnDef {
            name: name.into(),
            type_name: "INTEGER".into(),
            nullable: false,
            primary_key,
            default: None,
            automatic: None,
            comment: None,
        };
        let s = Structure { columns: vec![def("id", true), def("n", false)], ..Default::default() };
        let shape = Shape {
            columns: vec![Column::for_tests("id", "INTEGER", true), Column::for_tests("n", "INTEGER", true)],
            key: Vec::new(),
            rows: 0,
            rows_exact: true,
            read_only: None,
        };
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            let meta = column_meta(&shape, &s, Can::of(d));
            assert_eq!(meta[0].auto, d == Dialect::Sqlite, "{d:?}");
            assert_eq!(meta[0].required(), d != Dialect::Sqlite, "{d:?}");
            assert!(!meta[1].auto && meta[1].required(), "{d:?}");
        }
    }

    #[test]
    fn json_is_laid_out_in_its_own_order() {
        assert_eq!(
            format_json(r#"{"b":1,"a":[1,2],"c":{},"d":"x, \"y\""}"#).as_deref(),
            Some(
                "{\n  \"b\": 1,\n  \"a\": [\n    1,\n    2\n  ],\n  \"c\": {},\n  \"d\": \"x, \\\"y\\\"\"\n}"
            )
        );
        assert_eq!(format_json("not json"), None);
    }
}
