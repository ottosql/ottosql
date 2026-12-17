//! Changes staged in a data window, across any number of tables, until
//! they're committed or discarded: cells edited, rows added, rows deleted,
//! changes to a table's structure (WS-9), and renaming, emptying or
//! deleting a whole table (WS-11). Saved rows are found by their
//! primary key, not their position, so staged changes survive scrolling,
//! reloads and switching between tables. A change set is cheap to clone,
//! which is how undo keeps the ones before.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::db::alter::{self, Alter, Plan, Probe, Trouble};
use crate::db::browse::{Column, Dialect, KeyColumn, Shape, TableInfo, TableRef};
use crate::db::can::Can;
use crate::db::structure::Structure;
use crate::db::tables::TableAction;
use crate::db::write::{self, Assignment, KeyValue, Statement};

/// A row's exact key values, as [`Shape::row_key`] reads them.
pub type RowKey = Vec<Option<String>>;

/// A staged cell: what it was when loaded, and what it will become.
#[derive(Clone, Debug, PartialEq)]
pub struct CellEdit {
    pub original: Option<String>,
    pub value: Option<String>,
}

/// A new row's cell: left for the database to fill (its default, or the next
/// key), or given a value, which may be NULL.
#[derive(Clone, Debug, PartialEq)]
pub enum NewCell {
    Unset,
    Set(Option<String>),
}

/// A row added in the grid, not yet in the database.
#[derive(Clone, Debug, PartialEq)]
pub struct NewRow {
    pub id: u64,
    pub cells: Vec<NewCell>,
    /// Columns Commit needs a value in: not nullable, and nothing fills them.
    pub required: Vec<bool>,
}

impl NewRow {
    /// The required columns still left unset, by index.
    pub fn unfilled(&self) -> impl Iterator<Item = usize> + '_ {
        self.cells
            .iter()
            .zip(&self.required)
            .enumerate()
            .filter(|(_, (cell, required))| **required && **cell == NewCell::Unset)
            .map(|(i, _)| i)
    }
}

/// Which staged change a statement makes, so the preview can drop just it.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Added(u64),
    Edited(RowKey),
    Deleted(RowKey),
}

#[derive(Clone, PartialEq)]
struct TableChanges {
    table: TableRef,
    label: String,
    key: Vec<KeyColumn>,
    columns: Vec<Column>,
    rows: BTreeMap<RowKey, BTreeMap<usize, CellEdit>>,
    /// Newest first, as the grid shows them.
    added: Vec<NewRow>,
    /// Each with its values as loaded, to count what points at it.
    deleted: BTreeMap<RowKey, Vec<Option<String>>>,
    /// Changes to the table's structure.
    alter: Alter,
    /// The structure they were made against, kept with them so the table's
    /// tab can close without losing what they need.
    structure: Option<Arc<Structure>>,
    /// Whether the table has rows, which a new NOT NULL column must fill.
    has_rows: bool,
    /// Renamed, emptied or deleted, after its other changes; numbered in the
    /// order staged, which is the order Commit runs them in.
    action: Option<(u64, TableAction)>,
}

impl TableChanges {
    fn new(table: TableRef, label: String) -> Self {
        TableChanges {
            table,
            label,
            key: Vec::new(),
            columns: Vec::new(),
            rows: BTreeMap::new(),
            added: Vec::new(),
            deleted: BTreeMap::new(),
            alter: Alter::default(),
            structure: None,
            has_rows: true,
            action: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.rows.is_empty()
            && self.added.is_empty()
            && self.deleted.is_empty()
            && self.alter.is_empty()
            && self.action.is_none()
    }

    fn count(&self) -> usize {
        self.rows.values().map(BTreeMap::len).sum::<usize>()
            + self.added.len()
            + self.deleted.len()
            + self.alter.count()
            + usize::from(self.action.is_some())
    }

    fn clear_edits(&mut self) {
        self.rows.clear();
        self.added.clear();
        self.deleted.clear();
    }

    /// The table its changes make: a new one under the name it's been given.
    fn made(&self) -> TableRef {
        match &self.alter.create {
            Some(new) => TableRef { name: new.name.clone(), ..self.table.clone() },
            None => self.table.clone(),
        }
    }

    /// As the preview names it.
    fn label(&self) -> String {
        match &self.alter.create {
            Some(new) if new.name.is_empty() => "new table".to_owned(),
            Some(new) => new.name.clone(),
            None => self.label.clone(),
        }
    }
}

/// A table renamed, emptied or deleted, as Commit will run it.
#[derive(Clone, Debug)]
pub struct Staged {
    pub table: TableRef,
    pub label: String,
    pub action: TableAction,
}

/// One table's schema changes, as Commit will make them.
pub struct TableSchema {
    pub table: TableRef,
    pub label: String,
    /// Or why they can't be made.
    pub plan: Result<Plan, String>,
    pub troubles: Vec<Trouble>,
    pub probes: Vec<(Probe, alter::Change)>,
    /// Each change in words, for under SQLite's rebuild, which makes them all at once.
    pub described: Vec<(String, alter::Change)>,
}

/// The statements a commit will run for one table, for the preview: new rows
/// first, then edited ones, then deleted ones.
pub struct TableStatements {
    pub label: String,
    pub table: TableRef,
    pub statements: Vec<Statement>,
    /// What each statement does, in the same order.
    pub changes: Vec<Change>,
}

#[derive(Clone, Default, PartialEq)]
pub struct ChangeSet {
    /// In the order tables were first changed.
    tables: Vec<TableChanges>,
    next_id: u64,
}

impl ChangeSet {
    fn table_mut(&mut self, info: &TableInfo, shape: &Shape) -> &mut TableChanges {
        let t = self.entry(info);
        // A table first changed in its structure has no columns noted yet.
        if t.columns.is_empty() {
            t.key = shape.key.clone();
            t.columns = shape.columns.clone();
        }
        t
    }

    fn entry(&mut self, info: &TableInfo) -> &mut TableChanges {
        let index = match self.tables.iter().position(|t| t.table == info.table) {
            Some(index) => index,
            None => {
                self.tables.push(TableChanges::new(info.table.clone(), info.label.clone()));
                self.tables.len() - 1
            }
        };
        &mut self.tables[index]
    }

    /// The schema changes staged on a table.
    pub fn alter(&self, table: &TableRef) -> Option<&Alter> {
        self.table(table).map(|t| &t.alter).filter(|a| !a.is_empty())
    }

    /// Changes a table's staged schema changes, made against `structure`.
    pub fn edit_alter(
        &mut self,
        info: &TableInfo,
        structure: &Arc<Structure>,
        has_rows: bool,
        edit: impl FnOnce(&mut Alter),
    ) {
        let t = self.entry(info);
        if t.structure.is_none() || t.alter.is_empty() {
            t.structure = Some(structure.clone());
        }
        t.has_rows = has_rows;
        edit(&mut t.alter);
        self.tidy();
    }

    /// Each table's schema changes, planned for `dialect`, with what they run into.
    pub fn schema(&self, dialect: Dialect, can: Can) -> Vec<TableSchema> {
        self.tables
            .iter()
            .filter(|t| !t.alter.is_empty())
            .filter_map(|t| {
                let s = t.structure.as_deref()?;
                Some(TableSchema {
                    table: t.table.clone(),
                    label: t.label(),
                    plan: alter::plan(&t.alter, dialect, &t.made(), s),
                    troubles: alter::troubles(&t.alter, dialect, can, s, t.has_rows),
                    probes: alter::probes(&t.alter, dialect, can, s),
                    described: alter::described(&t.alter, s, &t.table.name),
                })
            })
            .collect()
    }

    /// The probes each table's schema changes need, without planning them.
    pub fn probes(&self, dialect: Dialect, can: Can) -> Vec<(TableRef, String, Probe)> {
        self.tables
            .iter()
            .flat_map(|t| {
                let probes = match t.structure.as_deref() {
                    Some(s) => alter::probes(&t.alter, dialect, can, s),
                    None => Vec::new(),
                };
                probes.into_iter().map(|(p, _)| (t.table.clone(), t.label.clone(), p))
            })
            .collect()
    }

    /// Tables with schema changes staged.
    /// Whether any table has rows staged to be added or deleted.
    pub fn adds_or_deletes(&self) -> bool {
        self.tables.iter().any(|t| !t.added.is_empty() || !t.deleted.is_empty())
    }

    /// With the tables whose keys go with a unique key here (2026-12-11); not
    /// the new ones, which aren't there to change.
    pub fn altered_tables(&self) -> Vec<TableRef> {
        let mut out: Vec<TableRef> = Vec::new();
        for t in self.tables.iter().filter(|t| !t.alter.is_empty() && t.alter.create.is_none()) {
            for table in std::iter::once(&t.table).chain(t.alter.other_tables()) {
                if !out.contains(table) {
                    out.push(table.clone());
                }
            }
        }
        out
    }

    fn table(&self, table: &TableRef) -> Option<&TableChanges> {
        self.tables.iter().find(|t| &t.table == table)
    }

    /// Stages a new table (2026-12-12) under `key`, which stays its key while its
    /// name is typed; `start` puts in what it starts with.
    pub fn start_table(&mut self, key: &TableRef, structure: Arc<Structure>, start: impl FnOnce(&mut Alter)) {
        let info = TableInfo {
            table: key.clone(),
            label: String::new(),
            estimated_rows: Some(0),
            materialized: false,
        };
        let t = self.entry(&info);
        t.structure = Some(structure);
        t.has_rows = false;
        t.alter.create = Some(alter::NewTable::default());
        start(&mut t.alter);
    }

    /// The new tables staged: each one's key, and the table Commit makes.
    pub fn new_tables(&self) -> Vec<(TableRef, TableRef)> {
        self.tables.iter().filter(|t| t.alter.create.is_some()).map(|t| (t.table.clone(), t.made())).collect()
    }

    /// Whether `table` is a new table's key.
    pub fn is_new(&self, table: &TableRef) -> bool {
        self.table(table).is_some_and(|t| t.alter.create.is_some())
    }

    /// Throws away everything staged on a table: a new one, given up.
    pub fn forget(&mut self, table: &TableRef) {
        self.tables.retain(|t| &t.table != table);
    }

    /// Drops tables left with nothing staged.
    fn tidy(&mut self) {
        self.tables.retain(|t| !t.is_empty());
    }

    /// Stages a table's rename, truncate or delete (WS-11). Truncate throws
    /// away the staged edits of the tables it empties, and Delete the table's
    /// edits and schema changes; Rename keeps them, to run first.
    pub fn stage_action(&mut self, info: &TableInfo, action: TableAction) {
        self.next_id += 1;
        let order = self.next_id;
        let emptied: Vec<TableRef> = match &action {
            TableAction::Truncate { also, .. } => also.clone(),
            _ => Vec::new(),
        };
        let t = self.entry(info);
        match &action {
            TableAction::Rename { .. } => {}
            TableAction::Truncate { .. } => t.clear_edits(),
            TableAction::Delete { .. } => {
                t.clear_edits();
                t.alter = Alter::default();
            }
        }
        t.action = Some((order, action));
        for t in self.tables.iter_mut().filter(|t| emptied.contains(&t.table)) {
            t.clear_edits();
        }
        self.tidy();
    }

    /// The rename, truncate or delete staged on a table.
    pub fn action(&self, table: &TableRef) -> Option<&TableAction> {
        self.table(table)?.action.as_ref().map(|(_, a)| a)
    }

    /// The table a staged truncate empties `table` along with.
    pub fn emptied_with(&self, table: &TableRef) -> Option<&TableRef> {
        self.tables.iter().find_map(|t| match &t.action {
            Some((_, TableAction::Truncate { also, .. })) if also.contains(table) => Some(&t.table),
            _ => None,
        })
    }

    /// Takes back a table's rename, truncate or delete, and with a delete the
    /// keys dropped on other tables to let it go.
    pub fn take_back_action(&mut self, table: &TableRef) {
        let Some(t) = self.tables.iter_mut().find(|t| &t.table == table) else { return };
        if let Some((_, TableAction::Delete { keys, .. })) = t.action.take() {
            for (other, key) in keys {
                self.take_back(&other, &alter::Change::DroppedKey(key));
            }
        }
        self.tidy();
    }

    /// The renames, truncates and deletes, in the order they were staged.
    pub fn actions(&self) -> Vec<Staged> {
        let mut staged: Vec<(u64, Staged)> = self
            .tables
            .iter()
            .filter_map(|t| {
                let (order, action) = t.action.as_ref()?;
                Some((
                    *order,
                    Staged { table: t.table.clone(), label: t.label.clone(), action: action.clone() },
                ))
            })
            .collect();
        staged.sort_by_key(|(order, _)| *order);
        staged.into_iter().map(|(_, s)| s).collect()
    }

    /// Stages `value` for a saved row's cell, or unstages the cell when
    /// `value` is what it was when loaded.
    pub fn stage(
        &mut self,
        info: &TableInfo,
        shape: &Shape,
        key: RowKey,
        col: usize,
        original: Option<String>,
        value: Option<String>,
    ) {
        let t = self.table_mut(info, shape);
        if value == original {
            if let Some(row) = t.rows.get_mut(&key) {
                row.remove(&col);
                if row.is_empty() {
                    t.rows.remove(&key);
                }
            }
        } else {
            t.rows.entry(key).or_default().insert(col, CellEdit { original, value });
        }
        self.tidy();
    }

    pub fn get(&self, table: &TableRef, key: &[Option<String>], col: usize) -> Option<&CellEdit> {
        self.table(table)?.rows.get(key)?.get(&col)
    }

    /// Adds a row at the top of the table's new ones; returns its id.
    pub fn add_row(
        &mut self,
        info: &TableInfo,
        shape: &Shape,
        cells: Vec<NewCell>,
        required: Vec<bool>,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.table_mut(info, shape).added.insert(0, NewRow { id, cells, required });
        id
    }

    /// New rows still missing a value Commit needs: their table, id and the
    /// columns' names.
    pub fn unfilled(&self) -> Vec<(TableRef, u64, Vec<String>)> {
        self.tables
            .iter()
            .flat_map(|t| {
                t.added.iter().filter_map(|row| {
                    let names: Vec<String> = row.unfilled().map(|i| t.columns[i].name.clone()).collect();
                    (!names.is_empty()).then(|| (t.table.clone(), row.id, names))
                })
            })
            .collect()
    }

    /// The table's new rows, newest first.
    pub fn added(&self, table: &TableRef) -> &[NewRow] {
        self.table(table).map_or(&[], |t| t.added.as_slice())
    }

    /// Sets a new row's cell.
    pub fn set_new(&mut self, table: &TableRef, id: u64, col: usize, cell: NewCell) {
        if let Some(t) = self.tables.iter_mut().find(|t| &t.table == table)
            && let Some(row) = t.added.iter_mut().find(|r| r.id == id)
            && let Some(slot) = row.cells.get_mut(col)
        {
            *slot = cell;
        }
    }

    /// Stages a saved row's deletion, dropping its edits; `values` are as loaded.
    pub fn delete_row(&mut self, info: &TableInfo, shape: &Shape, key: RowKey, values: Vec<Option<String>>) {
        let t = self.table_mut(info, shape);
        t.rows.remove(&key);
        t.deleted.insert(key, values);
    }

    pub fn is_deleted(&self, table: &TableRef, key: &[Option<String>]) -> bool {
        self.table(table).is_some_and(|t| t.deleted.contains_key(key))
    }

    /// The table's deleted rows, with their values as loaded.
    pub fn deleted(&self, table: &TableRef) -> impl Iterator<Item = (&RowKey, &Vec<Option<String>>)> {
        self.table(table).into_iter().flat_map(|t| t.deleted.iter())
    }

    /// Takes back one change: a new row, a row's edits, or a deletion.
    pub fn drop_change(&mut self, table: &TableRef, change: &Change) {
        if let Some(t) = self.tables.iter_mut().find(|t| &t.table == table) {
            match change {
                Change::Added(id) => t.added.retain(|r| r.id != *id),
                Change::Edited(key) => {
                    t.rows.remove(key);
                }
                Change::Deleted(key) => {
                    t.deleted.remove(key);
                }
            }
        }
        self.tidy();
    }

    /// Takes back one saved row's edit to one cell.
    pub fn revert_cell(&mut self, table: &TableRef, key: &[Option<String>], col: usize) {
        if let Some(t) = self.tables.iter_mut().find(|t| &t.table == table)
            && let Some(row) = t.rows.get_mut(key)
        {
            row.remove(&col);
            if row.is_empty() {
                t.rows.remove(key);
            }
        }
        self.tidy();
    }

    /// Takes back the data edits, keeping schema changes: they landed (MySQL
    /// commits its schema changes on their own, after the edits).
    pub fn clear_edits(&mut self) {
        for t in &mut self.tables {
            t.clear_edits();
        }
        self.tidy();
    }

    /// Takes back one schema change.
    pub fn take_back(&mut self, table: &TableRef, change: &alter::Change) {
        if let Some(t) = self.tables.iter_mut().find(|t| &t.table == table)
            && let Some(s) = t.structure.clone()
        {
            t.alter.take_back(change, &s);
        }
        self.tidy();
    }

    /// Staged changes in one table: cells edited, rows added, rows deleted.
    pub fn count_in(&self, table: &TableRef) -> usize {
        self.table(table).map_or(0, TableChanges::count)
    }

    /// Staged cell edits, new rows and deleted rows in one table.
    pub fn edits_in(&self, table: &TableRef) -> usize {
        self.table(table).map_or(0, |t| {
            t.rows.values().map(BTreeMap::len).sum::<usize>() + t.added.len() + t.deleted.len()
        })
    }

    /// Staged changes in all tables.
    pub fn count(&self) -> usize {
        self.tables.iter().map(TableChanges::count).sum()
    }

    /// Tables with staged changes.
    pub fn tables(&self) -> usize {
        self.tables.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    pub fn clear(&mut self) {
        self.tables.clear();
    }

    /// The tables changed, in the order they were first changed.
    pub fn changed_tables(&self) -> impl Iterator<Item = &TableRef> {
        self.tables.iter().map(|t| &t.table)
    }

    /// An INSERT per new row (oldest first), an UPDATE per edited row and a
    /// DELETE per deleted one, grouped by table in the order they were changed.
    pub fn statements(&self, dialect: Dialect) -> Vec<TableStatements> {
        self.tables
            .iter()
            .map(|t| {
                let mut statements = Vec::new();
                let mut changes = Vec::new();
                for row in t.added.iter().rev() {
                    let values: Vec<Assignment<'_>> = row
                        .cells
                        .iter()
                        .enumerate()
                        .filter_map(|(col, cell)| match cell {
                            NewCell::Unset => None,
                            NewCell::Set(value) => {
                                let column = &t.columns[col];
                                Some(Assignment {
                                    column: &column.name,
                                    type_name: &column.type_name,
                                    numeric: column.numeric,
                                    value: value.as_deref(),
                                })
                            }
                        })
                        .collect();
                    statements.push(write::insert(dialect, &t.table, &values));
                    changes.push(Change::Added(row.id));
                }
                for (key, cells) in &t.rows {
                    let set: Vec<Assignment<'_>> = cells
                        .iter()
                        .map(|(col, edit)| {
                            let column = &t.columns[*col];
                            Assignment {
                                column: &column.name,
                                type_name: &column.type_name,
                                numeric: column.numeric,
                                value: edit.value.as_deref(),
                            }
                        })
                        .collect();
                    statements.push(write::update(dialect, &t.table, &set, &key_values(&t.key, key)));
                    changes.push(Change::Edited(key.clone()));
                }
                for key in t.deleted.keys() {
                    statements.push(write::delete(dialect, &t.table, &key_values(&t.key, key)));
                    changes.push(Change::Deleted(key.clone()));
                }
                TableStatements { label: t.label.clone(), table: t.table.clone(), statements, changes }
            })
            // A table changed only in its structure has no edits to run.
            .filter(|t| !t.statements.is_empty())
            .collect()
    }
}

fn key_values<'a>(columns: &'a [KeyColumn], key: &'a [Option<String>]) -> Vec<KeyValue<'a>> {
    columns
        .iter()
        .zip(key)
        .map(|(k, v)| KeyValue {
            column: &k.name,
            type_name: &k.type_name,
            numeric: k.numeric,
            // A primary key is never NULL.
            value: v.as_deref().unwrap_or_default(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str) -> (TableInfo, Shape) {
        let info = TableInfo {
            table: TableRef { schema: None, name: name.into(), is_view: false },
            label: name.into(),
            estimated_rows: None,
            materialized: false,
        };
        let shape = Shape {
            columns: vec![Column::for_tests("id", "INTEGER", true), Column::for_tests("name", "TEXT", false)],
            key: vec![KeyColumn { name: "id".into(), type_name: "INTEGER".into(), numeric: true }],
            rows: 3,
            rows_exact: true,
            read_only: None,
        };
        (info, shape)
    }

    fn key(id: &str) -> RowKey {
        vec![Some(id.to_owned())]
    }

    #[test]
    fn edits_span_tables_and_are_found_by_key() {
        let (plans, plans_shape) = table("plans");
        let (customers, customers_shape) = table("customers");
        let mut changes = ChangeSet::default();
        changes.stage(&plans, &plans_shape, key("1"), 1, Some("starter".into()), Some("trial".into()));
        changes.stage(&customers, &customers_shape, key("7"), 1, Some("Ada".into()), None);
        changes.stage(
            &customers,
            &customers_shape,
            key("9"),
            1,
            Some("Alan".into()),
            Some("A. Turing".into()),
        );

        assert_eq!((changes.count(), changes.tables()), (3, 2));
        assert_eq!(changes.count_in(&customers.table), 2);
        assert_eq!(changes.get(&plans.table, &key("1"), 1).unwrap().value.as_deref(), Some("trial"));
        assert_eq!(changes.get(&customers.table, &key("7"), 1).unwrap().value, None);

        let previews: Vec<(String, Vec<String>)> = changes
            .statements(Dialect::Sqlite)
            .into_iter()
            .map(|t| (t.label, t.statements.into_iter().map(|s| s.preview).collect()))
            .collect();
        assert_eq!(
            previews,
            [
                (
                    "plans".to_owned(),
                    vec!["UPDATE \"plans\" SET \"name\" = 'trial' WHERE \"id\" = 1;".to_owned()]
                ),
                (
                    "customers".to_owned(),
                    vec![
                        "UPDATE \"customers\" SET \"name\" = NULL WHERE \"id\" = 7;".to_owned(),
                        "UPDATE \"customers\" SET \"name\" = 'A. Turing' WHERE \"id\" = 9;".to_owned(),
                    ]
                ),
            ]
        );
    }

    #[test]
    fn editing_back_to_the_original_unstages() {
        let (plans, shape) = table("plans");
        let mut changes = ChangeSet::default();
        changes.stage(&plans, &shape, key("1"), 1, Some("starter".into()), Some("trial".into()));
        changes.stage(&plans, &shape, key("1"), 1, Some("starter".into()), Some("starter".into()));
        assert!(changes.is_empty());
        assert_eq!(changes.count_in(&plans.table), 0);
    }

    #[test]
    fn new_rows_insert_what_was_given_and_deletes_drop_their_edits() {
        let (plans, mut shape) = table("plans");
        shape.columns.push(Column::for_tests("seats", "INTEGER", true));
        let mut changes = ChangeSet::default();
        let required = vec![false, true, false];
        let first = changes.add_row(&plans, &shape, vec![NewCell::Unset; 3], required.clone());
        assert_eq!(changes.unfilled()[0].2, ["name"]);
        changes.set_new(&plans.table, first, 1, NewCell::Set(Some("team".into())));
        changes.set_new(&plans.table, first, 2, NewCell::Set(None));
        let second = changes.add_row(&plans, &shape, vec![NewCell::Unset; 3], vec![false; 3]);
        assert!(changes.unfilled().is_empty(), "the first row's name is set now");
        assert_eq!(changes.added(&plans.table).iter().map(|r| r.id).collect::<Vec<_>>(), [second, first]);

        changes.stage(&plans, &shape, key("1"), 1, Some("starter".into()), Some("trial".into()));
        changes.delete_row(&plans, &shape, key("1"), vec![Some("1".into()), Some("starter".into()), None]);
        changes.delete_row(&plans, &shape, key("3"), vec![Some("3".into()), Some("scale".into()), None]);
        assert!(changes.get(&plans.table, &key("1"), 1).is_none(), "a deleted row's edits go with it");
        assert_eq!(changes.count_in(&plans.table), 4);

        let t = &changes.statements(Dialect::Sqlite)[0];
        let previews: Vec<&str> = t.statements.iter().map(|s| s.preview.as_str()).collect();
        assert_eq!(
            previews,
            [
                "INSERT INTO \"plans\" (\"name\", \"seats\") VALUES ('team', NULL);",
                "INSERT INTO \"plans\" DEFAULT VALUES;",
                "DELETE FROM \"plans\" WHERE \"id\" = 1;",
                "DELETE FROM \"plans\" WHERE \"id\" = 3;",
            ]
        );
        assert_eq!(t.changes[0], Change::Added(first));

        // Dropping changes one at a time, until nothing is staged.
        changes.drop_change(&plans.table, &Change::Deleted(key("1")));
        changes.drop_change(&plans.table, &Change::Added(second));
        assert_eq!(changes.count(), 2);
        changes.drop_change(&plans.table, &Change::Added(first));
        changes.drop_change(&plans.table, &Change::Deleted(key("3")));
        assert!(changes.is_empty());
    }

    #[test]
    fn a_table_action_throws_away_what_it_would_undo_and_runs_in_the_order_staged() {
        let (plans, plans_shape) = table("plans");
        let (customers, customers_shape) = table("customers");
        let (documents, _) = table("documents");
        let mut changes = ChangeSet::default();
        changes.stage(&plans, &plans_shape, key("1"), 1, Some("starter".into()), Some("trial".into()));
        changes.stage(&customers, &customers_shape, key("7"), 1, Some("Ada".into()), None);

        // A rename keeps the table's edits, to write first under the old name.
        changes.stage_action(&documents, TableAction::Rename { to: "papers".into() });
        // A truncate drops the edits of every table it empties.
        let truncate = TableAction::Truncate { also: vec![customers.table.clone()], restart: false };
        changes.stage_action(&plans, truncate);
        assert_eq!(changes.edits_in(&plans.table), 0);
        assert_eq!(changes.edits_in(&customers.table), 0, "emptied with plans");
        assert_eq!(changes.emptied_with(&customers.table), Some(&plans.table));
        assert_eq!((changes.count(), changes.tables()), (2, 2));

        let order: Vec<&str> = changes.actions().iter().map(|a| a.action.verb()).collect();
        assert_eq!(order, ["rename", "truncate"]);
        changes.take_back_action(&documents.table);
        assert_eq!(changes.actions().len(), 1);
        changes.take_back_action(&plans.table);
        assert!(changes.is_empty());
    }

    #[test]
    fn two_cells_in_one_row_make_one_update() {
        let (plans, mut shape) = table("plans");
        shape.columns.push(Column::for_tests("seats", "INTEGER", true));
        let mut changes = ChangeSet::default();
        changes.stage(&plans, &shape, key("1"), 1, Some("starter".into()), Some("trial".into()));
        changes.stage(&plans, &shape, key("1"), 2, Some("3".into()), Some("5".into()));
        let statements = &changes.statements(Dialect::Sqlite)[0].statements;
        assert_eq!(statements.len(), 1);
        assert_eq!(
            statements[0].preview,
            "UPDATE \"plans\" SET \"name\" = 'trial', \"seats\" = 5 WHERE \"id\" = 1;"
        );
    }
}
