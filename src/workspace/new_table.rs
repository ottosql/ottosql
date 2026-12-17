//! A new table (2026-12-12, design/new-table, A): Table → New Table… opens a
//! tab on Structure for a table that doesn't exist yet. It starts with an id,
//! numbered as the database numbers one; its name, columns, primary key,
//! indexes, keys and checks are staged as every structure change is, the DDL
//! panel shows the CREATE TABLE they make, and Commit creates it, the tab
//! becoming the table's, on its Data.
//!
//! The draft is staged under a key no table has, which stays put while its
//! name is typed. It lives as long as it's staged: Discard, or undoing back
//! past it, closes its tab, and closing the tab throws it away, asking first
//! once there's more in it than it started with.

use std::sync::Arc;

use egui::{Align, Frame, Layout, Margin, Panel, RichText, Ui};

use super::structure::{self, StructureView};
use super::{Confirm, SECTIONS_AS, Tab, TabId, TableView, Workspace, empty, next_tab_key};
use crate::db::alter::{Alter, NewColumn};
use crate::db::browse::{Dialect, TableInfo, TableRef};
use crate::db::can::Can;
use crate::db::structure::Structure;
use crate::settings;
use crate::theme::{Palette, sans};
use crate::widgets;

/// A new table's tab.
pub(super) struct NewTableTab {
    /// Numbered with the table tabs.
    pub generation: u64,
    /// Its draft's key in the change set.
    pub key: TableRef,
    /// Nothing in it: what the draft is staged against.
    pub structure: Arc<Structure>,
    pub view: StructureView,
    /// Its name as staged, which the tab shows: empty until it's typed.
    pub title: String,
}

/// The column it starts with, as the database makes an id.
fn first_column(d: Dialect, id: u64) -> NewColumn {
    let type_name = match d {
        Dialect::Sqlite => "INTEGER",
        Dialect::Postgres | Dialect::Mysql => "bigint",
    };
    NewColumn {
        id,
        name: "id".to_owned(),
        type_name: type_name.to_owned(),
        nullable: false,
        default: None,
        comment: None,
    }
}

/// Whether a draft has more in it than it started with: Closing its tab asks first then.
pub(super) fn has_work(a: &Alter) -> bool {
    let Some(new) = &a.create else { return false };
    let started = a.added.len() == 1 && a.added[0].name == "id" && new.numbered == Some(a.added[0].id);
    !new.name.is_empty()
        || !started
        || !a.new_indexes.is_empty()
        || !a.new_keys.is_empty()
        || !a.new_checks.is_empty()
        || a.added.iter().any(|c| c.comment.is_some() || c.default.is_some())
}

impl Workspace {
    /// Opens a tab for a new table, its name box ready to type in.
    pub(super) fn new_table(&mut self) {
        let generation = next_tab_key();
        let dialect = self.session.dialect();
        let key = TableRef {
            schema: self.new_table_schema(),
            // No table can have it: an invisible separator starts it.
            name: format!("\u{2063}new table {generation}"),
            is_view: false,
        };
        let structure = Arc::new(Structure {
            source: "as it will be created",
            server: self.session.server(),
            ..Structure::default()
        });
        let before = self.changes.clone();
        self.changes.start_table(&key, structure.clone(), |a| {
            let id = a.next_id();
            a.added.push(first_column(dialect, id));
            if let Some(new) = &mut a.create {
                new.primary = vec![id];
                new.numbered = Some(id);
            }
        });
        self.history.record(before, &self.changes, &key);
        let mut view = StructureView::default();
        view.focus_name();
        self.tabs.push(Tab::NewTable(NewTableTab { generation, key, structure, view, title: String::new() }));
        self.activate(TabId::NewTable(generation));
    }

    /// Where a new table goes: the schema the list shows, PostgreSQL's home one,
    /// or MySQL's database; SQLite has none.
    fn new_table_schema(&self) -> Option<String> {
        match self.session.dialect() {
            Dialect::Postgres => Some(
                self.picked_schema
                    .clone()
                    .or_else(|| self.schemas().into_iter().next())
                    .unwrap_or("public".into()),
            ),
            Dialect::Mysql => self.database.clone(),
            Dialect::Sqlite => None,
        }
    }

    /// The new tables for the tables list: each tab's number, and the table as
    /// the list names it, bare, or empty before it has a name.
    pub(super) fn new_table_rows(&self) -> Vec<(u64, TableInfo)> {
        let named = self.changes.new_tables();
        self.tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::NewTable(new) => {
                    let (_, made) = named.iter().find(|(key, _)| *key == new.key)?;
                    let info = TableInfo {
                        table: new.key.clone(),
                        label: made.name.clone(),
                        estimated_rows: Some(0),
                        materialized: false,
                    };
                    Some((new.generation, info))
                }
                _ => None,
            })
            .collect()
    }

    /// Each frame: a draft no longer staged (discarded, or undone) closes its
    /// tab, one staged again (its throwing away undone) gets one back, and each
    /// tab says the name its draft has.
    pub(super) fn settle_new_tables(&mut self) {
        let gone: Vec<TabId> = self
            .tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::NewTable(new) if !self.changes.is_new(&new.key) => Some(TabId::NewTable(new.generation)),
                _ => None,
            })
            .collect();
        for id in gone {
            self.close_tab(id);
        }
        let named = self.changes.new_tables();
        for (key, _) in &named {
            if !self.tabs.iter().any(|tab| matches!(tab, Tab::NewTable(new) if new.key == *key)) {
                let generation = next_tab_key();
                let structure = Arc::new(Structure {
                    source: "as it will be created",
                    server: self.session.server(),
                    ..Structure::default()
                });
                let view = StructureView::default();
                self.tabs.push(Tab::NewTable(NewTableTab {
                    generation,
                    key: key.clone(),
                    structure,
                    view,
                    title: String::new(),
                }));
                self.activate(TabId::NewTable(generation));
            }
        }
        for tab in &mut self.tabs {
            if let Tab::NewTable(new) = tab
                && let Some((_, made)) = named.iter().find(|(key, _)| *key == new.key)
            {
                new.title.clone_from(&made.name);
            }
        }
    }

    /// Closing a draft's tab: it goes with it, asked about first if there's work in it.
    pub(super) fn close_new_table(&mut self, generation: u64) {
        let Some(key) = self.tabs.iter().find_map(|tab| match tab {
            Tab::NewTable(new) if new.generation == generation => Some(new.key.clone()),
            _ => None,
        }) else {
            return;
        };
        if self.changes.alter(&key).is_some_and(has_work) {
            self.confirm = Some(Confirm::DropNewTable(generation));
        } else {
            self.drop_new_table(generation);
        }
    }

    /// Throws a draft away, and its tab.
    pub(super) fn drop_new_table(&mut self, generation: u64) {
        let Some(key) = self.tabs.iter().find_map(|tab| match tab {
            Tab::NewTable(new) if new.generation == generation => Some(new.key.clone()),
            _ => None,
        }) else {
            return;
        };
        let before = self.changes.clone();
        self.changes.forget(&key);
        self.history.record(before, &self.changes, &key);
        self.close_tab(TabId::NewTable(generation));
    }

    /// After Commit created it: its tab becomes the table's, where it was, on its Data.
    pub(super) fn created(&mut self, key: &TableRef, made: &TableRef, ctx: &egui::Context) {
        let Some(index) =
            self.tabs.iter().position(|tab| matches!(tab, Tab::NewTable(new) if &new.key == key))
        else {
            return;
        };
        let was_active = self.active == Some(self.tabs[index].id());
        self.tabs.remove(index);
        // Named as the list names its tables: bare in the schema shown, or where it's the home one.
        let bare = match self.session.dialect() {
            Dialect::Postgres => made.schema.as_deref() == Some("public") || self.picked_schema.is_some(),
            Dialect::Mysql | Dialect::Sqlite => true,
        };
        let label = match &made.schema {
            Some(schema) if !bare => format!("{schema}.{}", made.name),
            _ => made.name.clone(),
        };
        let info = TableInfo { table: made.clone(), label, estimated_rows: Some(0), materialized: false };
        let id = self.table_tab(info, TableView::Data, Default::default(), false, ctx);
        if let Some(tab) = self.tabs.pop() {
            self.tabs.insert(index.min(self.tabs.len()), tab);
        }
        if was_active {
            self.activate(id);
        }
    }

    /// The tab: its strip, then its name and lists beside the CREATE TABLE.
    pub(super) fn new_table_view(&mut self, generation: u64, ui: &mut Ui, p: &Palette) {
        let dialect = self.session.dialect();
        // Its columns move on every database: it's written in the order they're in.
        let can = Can { move_columns: true, ..self.session.can() };
        let tables = match &self.tables {
            super::Loadable::Ready(list) => list.as_slice(),
            _ => &[],
        };
        let named = self.changes.new_tables();
        let Some(tab) = self.tabs.iter_mut().find_map(|tab| match tab {
            Tab::NewTable(new) if new.generation == generation => Some(new),
            _ => None,
        }) else {
            self.active = None;
            return;
        };
        let made = named.iter().find(|(key, _)| *key == tab.key).map(|(_, made)| made.clone());
        let Some(made) = made else {
            empty(ui, p, "This new table was thrown away.");
            return;
        };
        let name_taken = name_taken(dialect, tables, &named, &tab.key, &made);
        let mut sections_flipped = false;
        Panel::top(("new-table-strip", generation))
            .resizable(false)
            .frame(Frame::new().fill(p.surface).inner_margin(Margin::symmetric(12, 7)))
            .show(ui, |ui| {
                sections_flipped = strip(ui, p, &mut tab.view);
            });
        self.save_settings |= sections_flipped;
        let findings = Default::default();
        let staging = structure::Staging {
            table: &made,
            alter: self.changes.alter(&tab.key),
            findings: &findings,
            tables,
            others: &self.others,
            editable: !self.committing,
            can,
            name_taken,
        };
        let events = structure::show(ui, p, &mut tab.view, &tab.structure, dialect, generation, &staging);
        self.structure_events(generation, events, ui.ctx());
    }

    /// Whether a new table's tab is in front and something in it is being typed in.
    pub(super) fn new_table_typing(&self) -> bool {
        let Some(TabId::NewTable(generation)) = self.active else { return false };
        self.tabs.iter().any(
            |tab| matches!(tab, Tab::NewTable(new) if new.generation == generation && new.view.is_editing()),
        )
    }

    /// Why a new table can't be created as it is, beyond what its draft says:
    /// another table has its name. By the draft's key.
    pub(super) fn new_table_troubles(&self) -> Vec<(TableRef, String)> {
        let tables = match &self.tables {
            super::Loadable::Ready(list) => list.as_slice(),
            _ => &[],
        };
        let named = self.changes.new_tables();
        named
            .iter()
            .filter(|(key, made)| name_taken(self.session.dialect(), tables, &named, key, made))
            .map(|(key, made)| {
                let place = made.schema.as_ref().map(|s| format!(" in {s}")).unwrap_or_default();
                (
                    key.clone(),
                    format!(
                        "There's a table named {}{place} already: give this one another name.",
                        made.name
                    ),
                )
            })
            .collect()
    }

    pub(super) fn active_new_table_ref(&self) -> Option<&NewTableTab> {
        let Some(TabId::NewTable(generation)) = self.active else { return None };
        self.tabs.iter().find_map(|tab| match tab {
            Tab::NewTable(new) if new.generation == generation => Some(new),
            _ => None,
        })
    }

    pub(super) fn active_new_table(&mut self) -> Option<&mut NewTableTab> {
        let Some(TabId::NewTable(generation)) = self.active else { return None };
        self.tabs.iter_mut().find_map(|tab| match tab {
            Tab::NewTable(new) if new.generation == generation => Some(new),
            _ => None,
        })
    }
}

/// Whether another table, or another new one, has a new table's name already.
fn name_taken(
    d: Dialect,
    tables: &[TableInfo],
    named: &[(TableRef, TableRef)],
    key: &TableRef,
    made: &TableRef,
) -> bool {
    // PostgreSQL tells a quoted Name from name; the others don't, or can't be relied on not to.
    let same = |name: &str| match d {
        Dialect::Postgres => name == made.name,
        Dialect::Mysql | Dialect::Sqlite => name.eq_ignore_ascii_case(&made.name),
    };
    !made.name.is_empty()
        && (tables.iter().any(|t| t.table.schema == made.schema && same(&t.table.name))
            || named.iter().any(|(other_key, other)| {
                other_key != key && other.schema == made.schema && same(&other.name)
            }))
}

/// The table's strip as it is before the table exists: Structure, with Data and
/// Diagram to come; what it is; and at the right end, the DDL panel's button
/// and the sections as a list or tabs. Returns whether that switch was flipped.
fn strip(ui: &mut Ui, p: &Palette, view: &mut StructureView) -> bool {
    let mut flipped = false;
    ui.horizontal(|ui| {
        let mut on = TableView::Structure;
        let views = super::TABLE_VIEWS.map(|(view, icon, label)| (view, Some(icon), label));
        // Only Structure answers: the rest wait for it to exist.
        widgets::segmented_icons_some(
            ui,
            p,
            &mut on,
            &views,
            &|v| v == TableView::Structure,
            Some(p.kind_table),
        );
        ui.add_space(14.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let shown = view.ddl_shown();
            let label = format!("{} DDL", if shown { "Hide" } else { "Show" });
            let key = widgets::shortcut_label(ui.ctx(), &super::DDL_PANEL);
            if widgets::panel_button(ui, p, shown, &label)
                .on_hover_ui(widgets::key_tip(p, &label, &key, None))
                .clicked()
            {
                view.flip_ddl();
            }
            let mut tabs = settings::structure_tabs(ui.ctx());
            if widgets::segmented(ui, p, &mut tabs, &SECTIONS_AS) {
                settings::set_structure_tabs(ui.ctx(), tabs);
                flipped = true;
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if ui.available_width() >= 40.0 {
                    let text = RichText::new("new table · created at Commit").font(sans(12.0)).color(p.muted);
                    ui.add(egui::Label::new(text).truncate());
                }
            });
        });
    });
    flipped
}
