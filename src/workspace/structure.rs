//! A table tab's structure view (WS-9, proposal 03): the table's columns,
//! indexes, foreign keys, the keys pointing at it, its checks and triggers,
//! each in a section whose heading folds it, beside its DDL. Pointing at a row
//! lights the DDL lines that define it, and pointing at a line lights the rows
//! it defines; when a row's section is folded, its heading lights instead.
//!
//! Every section starts open, and folding belongs to the tab alone. The sections
//! can be tabs instead of a list, one on show at a time, which goes for every
//! table; a table tab keeps the section it was on.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use egui::emath::GuiRounding;
use egui::text::{CCursor, CCursorRange, LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, CursorIcon, FontId, Frame, Galley, Id, Key, Layout, Margin, Modifiers, Panel,
    Rect, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, TextFormat, Ui, WidgetInfo, pos2, vec2,
};

use crate::db::alter::{self, Alter, ColumnRef, Finding, Level, Mark, Probe};
use crate::db::browse::{Dialect, TableInfo, TableRef};
use crate::db::can::Can;
use crate::db::structure::{Index, IndexKind, Item, Reference, Structure};
use crate::editor;
use crate::fonts;
use crate::model::Environment;
use crate::settings;
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, Icon, Kind};

/// Space either side of a cell's text.
const PAD: f32 = 8.0;
/// The editor's least width, so a short name has room to grow.
const EDITOR_WIDTH: f32 = 170.0;
/// The drop (×) or keep (↺) button at a row's end.
const ACTION_WIDTH: f32 = 28.0;
/// The lists' margin at either side; the scroll bar floats in the right one.
/// The right was 10 until 2026-12-10, 4 more than the left.
const EDGE: i8 = 6;
/// The DDL panel at its narrowest: its header's margins, its two icons and the room between them.
const DDL_NARROWEST: f32 = 14.0 + 32.0 + 6.0 + 32.0 + 10.0;
/// How much of the tab the DDL panel takes when it opens.
const DDL_SHARE: f32 = 0.4;
/// The space above a section's heading, but the first.
const SECTION_GAP: f32 = 15.0;
/// Where a heading's name and a note under a list start, in line with the
/// list's # column. Notes started at 38 until 2026-12-11, in line with nothing.
const INSET: i8 = 10;
/// A section's tab: its height, and the room either side of its text.
const TAB_HEIGHT: f32 = 30.0;
const TAB_PAD: f32 = 9.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Section {
    #[default]
    Columns,
    Indexes,
    ForeignKeys,
    Checks,
    Triggers,
    /// Last: what other tables do, not what this one is.
    ReferencedBy,
}

impl Section {
    const ALL: [Section; 6] = [
        Section::Columns,
        Section::Indexes,
        Section::ForeignKeys,
        Section::Checks,
        Section::Triggers,
        Section::ReferencedBy,
    ];

    fn title(self) -> &'static str {
        match self {
            Section::Columns => "Columns",
            Section::Indexes => "Indexes",
            Section::ForeignKeys => "Foreign keys",
            Section::ReferencedBy => "Referenced by",
            Section::Checks => "Checks",
            Section::Triggers => "Triggers",
        }
    }

    fn of(item: Item) -> Section {
        match item {
            Item::Column(_) => Section::Columns,
            Item::Index(_) => Section::Indexes,
            Item::ForeignKey(_) => Section::ForeignKeys,
            Item::Check(_) => Section::Checks,
            Item::Trigger(_) => Section::Triggers,
        }
    }

    /// What the + beside it says, in a section it can add to.
    fn add_name(self) -> Option<&'static str> {
        match self {
            Section::Columns => Some("Add a column"),
            Section::Indexes => Some("Add an index"),
            Section::ForeignKeys => Some("Add a foreign key"),
            Section::Checks => Some("Add a check"),
            Section::Triggers | Section::ReferencedBy => None,
        }
    }

    /// What its tab shows when it has no rows.
    fn none_here(self, is_view: bool) -> String {
        match self {
            Section::ReferencedBy => "No other table points at this one.".to_owned(),
            _ => {
                let what = self.title().to_lowercase();
                format!("No {what} on this {}.", if is_view { "view" } else { "table" })
            }
        }
    }

    /// Rows in the section, with the ones being added.
    fn count(self, s: &Structure, a: &Alter) -> usize {
        match self {
            Section::Columns => s.columns.len() + a.added.len(),
            // A change shows as the row it changes.
            Section::Indexes => {
                s.indexes.len() + a.new_indexes.iter().filter(|i| i.replaces.is_none()).count()
            }
            Section::ForeignKeys => {
                s.foreign_keys.len() + a.new_keys.iter().filter(|k| k.replaces.is_none()).count()
            }
            Section::ReferencedBy => s.referenced_by.len(),
            Section::Checks => s.checks.len() + a.new_checks.iter().filter(|c| c.replaces.is_none()).count(),
            Section::Triggers => s.triggers.len(),
        }
    }

    /// Rows in the section with something staged.
    fn staged(self, s: &Structure, a: &Alter) -> usize {
        match self {
            Section::Columns => {
                let changed = s.columns.iter().filter(|c| {
                    let n = &c.name;
                    a.renamed.contains_key(n)
                        || a.retyped.contains_key(n)
                        || a.nullable.contains_key(n)
                        || a.defaults.contains_key(n)
                        || a.comments.contains_key(n)
                        || a.moved.contains(&ColumnRef::Existing(n.clone()))
                        || a.dropped.contains(n)
                });
                changed.count() + a.added.len()
            }
            // A change is a drop and an add: one row.
            Section::Indexes => {
                a.new_indexes.len() + a.dropped_indexes.len()
                    - a.new_indexes.iter().filter(|i| i.replaces.is_some()).count()
            }
            Section::ForeignKeys => {
                a.new_keys.len() + a.dropped_keys.len()
                    - a.new_keys.iter().filter(|k| k.replaces.is_some()).count()
            }
            Section::Checks => {
                a.new_checks.len() + a.dropped_checks.len()
                    - a.new_checks.iter().filter(|c| c.replaces.is_some()).count()
            }
            Section::Triggers => a.dropped_triggers.len(),
            _ => 0,
        }
    }
}

/// How a tab looks at its table's structure.
#[derive(Default)]
pub struct StructureView {
    /// Sections folded in this tab; every one starts open.
    folded: HashSet<Section>,
    /// The section on show when they're tabs.
    tab: Section,
    /// The tab to go to once the cell being typed in has finished.
    next_tab: Option<Section>,
    /// What the Table menu asked to add, for the next frame.
    adding: Option<Section>,
    /// The one section drawn on the last frame, when they're tabs.
    only: Option<Section>,
    /// What the pointer lit on the last frame.
    lit: Vec<Item>,
    /// The DDL laid out, until its text, font or the theme changes.
    laid_out: Option<(String, FontId, bool, Arc<Galley>)>,
    /// A row was clicked: bring its first DDL line into view.
    reveal: Option<Item>,
    /// A cell being edited in place.
    editing: Option<Editing>,
    /// An index being put together.
    draft: Option<Draft>,
    /// The DDL as it will read after Commit, rather than as it is.
    after: bool,
    /// Open the newest column's name for typing, once it's there.
    name_new: bool,
    /// Where the type editor's suggestions were drawn last frame.
    suggestions: Vec<(Rect, String)>,
    /// The suggestion ↑ and ↓ have moved to.
    suggestion: Option<usize>,
    /// A foreign key being put together.
    key_draft: Option<KeyDraft>,
    /// A check being written.
    check_draft: Option<CheckDraft>,
    /// A column being dragged to a new place.
    drag: Option<ColumnRef>,
    /// An index, key or check double-clicked (or Enter on it): it opens in its builder.
    opening: Option<Item>,
    /// × on a unique key another table's key needs: it asks first, under its row.
    asking: Option<Item>,
    /// The DDL panel is put away, in this tab; it comes back at the width it had.
    ddl_hidden: bool,
    /// A new table's name as typed in its box, once the box is shown.
    naming: Option<String>,
    /// The name box takes the focus on its next frame.
    focus_name: bool,
}

/// What can be typed in a column's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Name,
    Type,
    Default,
    /// Under the name (PostgreSQL and MySQL).
    Comment,
}

struct Editing {
    column: ColumnRef,
    field: Field,
    text: String,
    /// Focus is asked for on the first frame only.
    focused: bool,
}

struct Draft {
    name: String,
    /// A row per column, in the index's order; `None` is one not picked yet.
    columns: Vec<Option<ColumnRef>>,
    /// Columns sorted backwards.
    descending: BTreeSet<ColumnRef>,
    unique: bool,
    /// As the database names it; empty for its usual one (btree).
    method: String,
    /// The rows it covers (PostgreSQL and SQLite), once "Add a condition" shows it.
    condition: String,
    show_condition: bool,
    /// "Add a condition" was clicked: the field takes the focus.
    focus_condition: bool,
    /// The index being changed, by name; `None` for a new one.
    replaces: Option<String>,
    /// A unique key: only a name and columns, changed through its table
    /// (design/unique-key-builder.html, 2026-12-11).
    key: bool,
    /// Only asking whether to drop it: × on a unique key another table's key needs.
    dropping: bool,
    /// Other tables' keys pointing at it, ticked to be dropped first.
    also: Vec<alter::ForeignRef>,
    /// Its height last frame: it's scrolled into view whenever that changes.
    height: f32,
}

/// A foreign key being put together: its columns in order, the table they
/// point at, which of its key columns each one matches, and the rules.
impl Draft {
    /// The index it makes, with no id yet.
    fn index(&self) -> alter::NewIndex {
        alter::NewIndex {
            id: 0,
            name: self.name.trim().to_owned(),
            columns: self.columns.iter().flatten().cloned().collect(),
            descending: self.descending.clone(),
            unique: self.unique,
            method: Some(self.method.trim().to_owned()).filter(|m| !m.is_empty()),
            condition: Some(self.condition.trim().to_owned())
                .filter(|c| self.show_condition && !c.is_empty()),
            replaces: self.replaces.clone(),
            key: self.key,
            drops_first: Vec::new(),
        }
    }

    /// The builder on an index as it is, or as the change staged to it has it.
    fn of(index: &Index, staged: Option<&alter::NewIndex>) -> Option<Self> {
        let (name, columns, descending, unique, method, condition) = match staged {
            Some(n) => (
                n.name.clone(),
                n.columns.iter().cloned().map(Some).collect(),
                n.descending.clone(),
                n.unique,
                n.method.clone(),
                n.condition.clone(),
            ),
            None => {
                let plain = index.plain_columns()?;
                let named = |c: &String| ColumnRef::Existing(c.clone());
                (
                    index.name.clone(),
                    plain.iter().map(|(c, _)| Some(named(c))).collect(),
                    plain.iter().filter(|(_, desc)| *desc).map(|(c, _)| named(c)).collect(),
                    index.unique,
                    index.method.clone(),
                    index.condition.clone(),
                )
            }
        };
        Some(Draft {
            name,
            columns,
            descending,
            unique,
            method: method.unwrap_or_default(),
            show_condition: condition.is_some(),
            condition: condition.unwrap_or_default(),
            focus_condition: false,
            replaces: Some(index.name.clone()),
            key: index.kind == IndexKind::UniqueKey,
            dropping: false,
            also: staged.map(|n| n.drops_first.clone()).unwrap_or_default(),
            height: 0.0,
        })
    }
}

struct KeyDraft {
    name: String,
    /// A pair per column, in the key's order; `None` is one not picked yet.
    columns: Vec<Option<ColumnRef>>,
    target: Option<TableInfo>,
    /// The target column each column matches, by position.
    targets: Vec<String>,
    on_update: String,
    on_delete: String,
    /// The key being changed, by [`alter::key_id`]; `None` for a new one.
    replaces: Option<String>,
    height: f32,
}

struct CheckDraft {
    name: String,
    expression: String,
    /// Where the cursor or selection last was in the expression, in characters:
    /// the box loses it while a column is picked to go there.
    cursor: Option<(usize, usize)>,
    /// The check being changed, by [`alter::check_id`]; `None` for a new one.
    replaces: Option<String>,
    height: f32,
}

impl StructureView {
    /// The DDL lines lit, 1-based.
    pub fn lit_lines(&self, s: &Structure) -> Vec<usize> {
        s.lines.iter().enumerate().filter(|(_, items)| self.lights(items)).map(|(i, _)| i + 1).collect()
    }

    fn lights(&self, items: &[Item]) -> bool {
        items.iter().any(|i| self.lit.contains(i))
    }

    /// Whether a cell is being typed in, which keeps ⌘Z and the like for the editor.
    pub fn is_editing(&self) -> bool {
        // A builder left open on another tab isn't being typed in.
        let on_show = |section| self.only.is_none_or(|only| only == section);
        self.editing.is_some()
            || (self.draft.is_some() && on_show(Section::Indexes))
            || (self.key_draft.is_some() && on_show(Section::ForeignKeys))
            || (self.check_draft.is_some() && on_show(Section::Checks))
    }

    /// Whether a cell is open for typing; a builder doesn't count.
    pub fn editing_cell(&self) -> bool {
        self.editing.is_some()
    }

    /// Starts adding to a section, as its + does.
    pub fn add(&mut self, section: Section) {
        self.adding = Some(section);
    }

    /// Whether the DDL panel shows beside the lists.
    pub fn ddl_shown(&self) -> bool {
        !self.ddl_hidden
    }

    /// Puts the DDL panel away, or brings it back.
    pub fn flip_ddl(&mut self) {
        self.ddl_hidden = !self.ddl_hidden;
    }

    /// A new table's name box takes the focus.
    pub fn focus_name(&mut self) {
        self.focus_name = true;
    }
}

/// What the view asks of the workspace.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Open a table on its structure: a key's target, or a table whose key points here.
    Open(TableRef),
    /// Open SQL in a new query tab, not run: the DDL.
    Sql(String),
    /// Open the function a trigger runs, in its own tab.
    Function(crate::db::routines::Object),
    /// The DDL was copied; this many lines.
    Copied(usize),
    /// Stage (or take back) a schema change.
    Edit(Edit),
    /// Read a table's structure: a new key is to point at it.
    Need(TableRef),
}

/// A schema change asked for in the lists. Existing columns go by their name
/// before any rename; the workspace unstages a change that puts a column back
/// as it was.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Rename(String, String),
    Retype(String, String),
    Nullable(String, bool),
    Default(String, Option<String>),
    Comment(String, Option<String>),
    /// Moves a column to a place in the order (MySQL and SQLite).
    Move(ColumnRef, usize),
    /// Drops a column, or keeps one staged to be dropped.
    Drop(String),
    AddColumn,
    SetNew(u64, NewField),
    /// An index, or a change to one (its `replaces`); the workspace gives it its id.
    AddIndex(alter::NewIndex),
    /// A foreign key; the workspace gives it its id.
    AddKey(alter::NewKey),
    /// Drops a foreign key, or keeps one staged to be dropped: by [`alter::key_id`].
    DropKey(String),
    /// A check, or a change to one; the workspace gives it its id.
    AddCheck(alter::NewCheck),
    /// Drops a check, or keeps one: by [`alter::check_id`].
    DropCheck(String),
    /// Drops an index, or keeps one staged to be dropped; with a unique key,
    /// other tables' keys pointing at it, dropped first.
    DropIndex(String, Vec<alter::ForeignRef>),
    /// Drops a trigger, or keeps one staged to be dropped.
    DropTrigger(String),
    TakeBack(alter::Change),
    /// A new table's name, as it's typed.
    NameTable(String),
    /// Puts a new table's column in its primary key, or takes it out.
    Primary(u64),
}

/// A part of a column being added.
#[derive(Clone, Debug, PartialEq)]
pub enum NewField {
    Name(String),
    Type(String),
    Default(Option<String>),
    Nullable(bool),
    Comment(Option<String>),
}

/// What's staged on the table, and what the checks on its rows found.
pub struct Staging<'a> {
    pub table: &'a TableRef,
    pub alter: Option<&'a Alter>,
    pub findings: &'a HashMap<Probe, Finding>,
    /// A table (not a view) whose rows are loaded, with no commit running.
    pub editable: bool,
    /// The connection's tables, for a new key to point at.
    pub tables: &'a [TableInfo],
    /// Their structures, as far as they've been read.
    pub others: &'a HashMap<TableRef, Option<Arc<Structure>>>,
    /// What the database can do: what's offered follows it.
    pub can: Can,
    /// A new table's name is another table's.
    pub name_taken: bool,
}

/// "9 columns · 4 indexes · 1 foreign key · 1 check · 2 triggers"
pub fn summary(s: &Structure) -> String {
    let n = |count: usize, one: &str, many: &str| format!("{count} {}", if count == 1 { one } else { many });
    let mut parts = vec![n(s.columns.len(), "column", "columns")];
    if s.is_view {
        parts.push("view".into());
    } else {
        parts.push(n(s.indexes.len(), "index", "indexes"));
        parts.push(n(s.foreign_keys.len(), "foreign key", "foreign keys"));
        parts.push(n(s.checks.len(), "check", "checks"));
    }
    parts.push(n(s.triggers.len(), "trigger", "triggers"));
    parts.join(" · ")
}

/// Draws the view into `ui`, a table tab's area under the switch.
pub fn show(
    ui: &mut Ui,
    p: &Palette,
    view: &mut StructureView,
    s: &Structure,
    dialect: Dialect,
    salt: u64,
    staging: &Staging<'_>,
) -> Vec<Event> {
    let mut events = Vec::new();
    let mut hover: Option<Vec<Item>> = None;
    let width = ui.available_width();
    let empty = Alter::default();
    let a = staging.alter.unwrap_or(&empty);
    if a.is_empty() {
        view.after = false;
    }
    // The button in the strip above puts it away and brings it back. Its edge only sizes it,
    // stopping at its narrowest: egui would close it there, or on a double-click, so what it does
    // to `shown` is dropped; and the edge egui leaves to drag it out would sit under the lists'
    // scroll bar.
    let mut shown = !view.ddl_hidden;
    Panel::right(("structure-ddl", salt))
        .resizable(true)
        // 40% of the tab when it opens, the lists 60% (asked for 2026-12-14; 45% before).
        .default_size((width * DDL_SHARE).max(300.0))
        .size_range(DDL_NARROWEST..=(width - 300.0).max(260.0))
        .drag_to_open(false)
        .frame(Frame::new().fill(p.panel))
        .show_collapsible(ui, &mut shown, |ui| {
            ddl_pane(ui, p, view, s, a, staging.table, dialect, salt, &mut hover, &mut events)
        });
    if let Some(new) = &a.create {
        name_row(ui, p, view, new, staging, &mut events);
    }
    let tabs = settings::structure_tabs(ui.ctx());
    if let Some(section) = view.adding.take() {
        start_adding(view, section, &mut events);
        if tabs {
            view.tab = section;
        }
    }
    let mut next_tab = None;
    if tabs {
        let gap = ui.spacing().item_spacing.y;
        next_tab = section_tabs(ui, p, view, s, a, staging.editable && !s.is_view, &mut events);
        ui.add_space(-gap);
    }
    view.only = tabs.then_some(view.tab);
    // Each tab keeps its own place in the list.
    let scroll = ScrollArea::both().auto_shrink([false; 2]);
    let scroll = if tabs {
        scroll.id_salt(("structure-lists", salt, view.tab))
    } else {
        scroll.id_salt(("structure-lists", salt))
    };
    scroll.show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let top = if tabs { 0 } else { 4 };
        Frame::new().inner_margin(Margin { left: EDGE, right: EDGE, top, bottom: 18 }).show(ui, |ui| {
            lists(ui, p, view, s, a, staging, dialect, salt, &mut hover, &mut events);
        });
    });
    // The cell being typed in finished on this frame, as its box lost focus.
    if let Some(tab) = view.next_tab.take() {
        view.tab = tab;
        ui.ctx().request_repaint();
    }
    if next_tab.is_some() {
        view.next_tab = next_tab;
        ui.ctx().request_repaint();
    }
    let lit = hover.unwrap_or_default();
    if lit != view.lit {
        view.lit = lit;
        ui.ctx().request_repaint();
    }
    events
}

#[allow(clippy::too_many_arguments)]
fn lists(
    ui: &mut Ui,
    p: &Palette,
    view: &mut StructureView,
    s: &Structure,
    a: &Alter,
    staging: &Staging<'_>,
    dialect: Dialect,
    salt: u64,
    hover: &mut Option<Vec<Item>>,
    events: &mut Vec<Event>,
) {
    let is_view = s.is_view;
    let editable = staging.editable && !is_view;
    let sections = sections_of(s, a);
    let fonts = Fonts::new(&fonts::look(ui.ctx()));
    let mut toggle = None;
    for (n, &section) in sections.iter().enumerate() {
        if view.only.is_some_and(|only| only != section) {
            continue;
        }
        let count = section.count(s, a);
        let folded = view.only.is_none() && view.folded.contains(&section) && count > 0;
        if view.only.is_none() {
            let lit_here = folded && view.lit.iter().any(|i| Section::of(*i) == section);
            let add = section.add_name().filter(|_| editable);
            let staged = if folded { section.staged(s, a) } else { 0 };
            let (response, added) =
                heading(ui, p, section.title(), count == 0, folded, lit_here, n == 0, add, staged);
            if response.clicked() {
                toggle = Some((section, ui.input(|i| i.modifiers.alt)));
            }
            if added {
                start_adding(view, section, events);
            }
        }
        let drafting = match section {
            Section::Indexes => view.draft.is_some(),
            Section::ForeignKeys => view.key_draft.is_some(),
            Section::Checks => view.check_draft.is_some(),
            _ => false,
        };
        if (folded || count == 0) && !drafting {
            if view.only.is_some() {
                note(ui, p, 12, &section.none_here(is_view));
            }
            continue;
        }
        let id = ui.scope_id().with(("structure-table", salt, n));
        let rows = rows(p, &fonts, s, a, staging, dialect, section, editable);
        if section == Section::Columns && std::mem::take(&mut view.name_new) {
            // The column just added: its name is typed first. It has none yet,
            // unlike one added before it, or a new table's id.
            if let Some(new) = a.added.last().filter(|c| c.name.is_empty()) {
                view.editing = Some(Editing {
                    column: ColumnRef::Added(new.id),
                    field: Field::Name,
                    text: new.name.clone(),
                    focused: false,
                });
            } else {
                view.name_new = true;
            }
        }
        let mut clicked = None;
        let mut builder = |ui: &mut Ui, view: &mut StructureView, events: &mut Vec<Event>| match section {
            Section::Indexes => draft_ui(ui, p, &fonts, view, s, a, staging, dialect, events),
            Section::ForeignKeys => key_draft_ui(ui, p, &fonts, view, s, a, staging, dialect, events),
            _ => check_draft_ui(ui, p, &fonts, view, s, a, staging, dialect, events),
        };
        // Changing one opens it under its own row; adding one, at the end of the list.
        let row = if drafting { row_being_changed(view, s, section, &rows) } else { None };
        if count > 0 {
            let beneath = row.map(|row| Beneath { row, draw: &mut builder });
            table(
                ui,
                p,
                &fonts,
                id,
                headers(section, dialect),
                &rows,
                view,
                dialect,
                hover,
                &mut clicked,
                events,
                beneath,
            );
        }
        if let Some(item) = view.opening.take() {
            open_builder(view, item, s, a, staging);
            ui.ctx().request_repaint();
        }
        if let Some(Item::Index(i)) = view.asking.take()
            && let Some(draft) = s.indexes.get(i).and_then(|x| Draft::of(x, None))
        {
            view.folded.remove(&Section::Indexes);
            view.draft = Some(Draft { dropping: true, ..draft });
            ui.ctx().request_repaint();
        }
        if drafting && row.is_none() {
            builder(ui, view, events);
        }
        if clicked.is_some() {
            view.reveal = clicked;
            ui.ctx().request_repaint();
        }
        if let Some(text) = footnote(s, a, section, staging.can, editable) {
            ui.add_space(4.0);
            note(ui, p, 0, text.as_str());
        }
    }
    if is_view && view.only.is_none() {
        heading(ui, p, "Indexes and keys", true, false, false, false, None, 0);
        note(ui, p, 0, "Views have no indexes or keys of their own.");
    }
    // ⌥-click folds or opens every section at once, as disclosure triangles do in Finder.
    if let Some((section, all)) = toggle {
        let fold = !view.folded.contains(&section);
        let targets: Vec<Section> = if all { sections.to_vec() } else { vec![section] };
        for t in targets {
            if fold {
                view.folded.insert(t);
            } else {
                view.folded.remove(&t);
            }
        }
    }
}

/// A quiet line under a section's rows, or in place of them, a caption
/// starting where the heading and the # column do.
fn note(ui: &mut Ui, p: &Palette, top: i8, text: &str) {
    Frame::new().inner_margin(Margin { left: INSET, right: 8, top, bottom: 2 }).show(ui, |ui| {
        ui.set_max_width(520.0);
        ui.add(egui::Label::new(egui::RichText::new(text).font(sans(11.5)).color(p.faint)).wrap());
    });
}

fn sections_of(s: &Structure, a: &Alter) -> &'static [Section] {
    if s.is_view {
        &[Section::Columns, Section::Triggers]
    } else if a.create.is_some() {
        // Nothing can have triggers on it, or point at it, before it exists.
        &[Section::Columns, Section::Indexes, Section::ForeignKeys, Section::Checks]
    } else {
        &Section::ALL
    }
}

/// A new table's name, above its lists, staged as it's typed; where it goes after it.
fn name_row(
    ui: &mut Ui,
    p: &Palette,
    view: &mut StructureView,
    new: &alter::NewTable,
    staging: &Staging<'_>,
    events: &mut Vec<Event>,
) {
    let id = ui.make_persistent_id("new-table-name");
    // What's staged comes back to the box while it isn't being typed in: undo.
    let typing = ui.memory(|m| m.has_focus(id));
    let text = view.naming.get_or_insert_with(|| new.name.clone());
    if !typing && text.trim() != new.name {
        *text = new.name.clone();
    }
    Frame::new().inner_margin(Margin { left: EDGE + INSET, right: 12, top: 10, bottom: 4 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let label = ui.label(egui::RichText::new("Name").font(sans(12.0)).color(p.muted));
            let width = (ui.available_width() - 90.0).clamp(120.0, 360.0);
            ui.add_enabled_ui(staging.editable, |ui| {
                ui.allocate_ui(vec2(width, 32.0), |ui| {
                    let opts = widgets::InputOpts {
                        hint: "table name",
                        invalid: staging.name_taken,
                        labelled_by: Some(label.id),
                        id: Some(id),
                        ..Default::default()
                    };
                    let response = widgets::input(ui, p, text, opts);
                    if std::mem::take(&mut view.focus_name) {
                        response.request_focus();
                    }
                    if response.changed() {
                        events.push(Event::Edit(Edit::NameTable(text.trim().to_owned())));
                    }
                });
            });
            if let Some(schema) = &staging.table.schema {
                ui.label(egui::RichText::new(format!("in {schema}")).font(sans(12.0)).color(p.faint));
            }
        });
    });
}

/// What + does in a section: a column goes straight in, and the rest open their builder.
fn start_adding(view: &mut StructureView, section: Section, events: &mut Vec<Event>) {
    view.folded.remove(&section);
    match section {
        Section::Columns => {
            events.push(Event::Edit(Edit::AddColumn));
            view.name_new = true;
        }
        // + starts afresh, even over a change being made.
        Section::Indexes => {
            if view.draft.as_ref().is_none_or(|d| d.replaces.is_some()) {
                view.draft = Some(Draft {
                    name: String::new(),
                    columns: vec![None],
                    descending: BTreeSet::new(),
                    unique: false,
                    method: String::new(),
                    condition: String::new(),
                    show_condition: false,
                    focus_condition: false,
                    replaces: None,
                    key: false,
                    dropping: false,
                    also: Vec::new(),
                    height: 0.0,
                });
            }
        }
        Section::ForeignKeys => {
            if view.key_draft.as_ref().is_none_or(|d| d.replaces.is_some()) {
                view.key_draft = Some(KeyDraft {
                    name: String::new(),
                    columns: vec![None],
                    target: None,
                    targets: vec![String::new()],
                    on_update: alter::RULES[0].to_owned(),
                    on_delete: alter::RULES[0].to_owned(),
                    replaces: None,
                    height: 0.0,
                });
            }
        }
        _ => {
            if view.check_draft.as_ref().is_none_or(|d| d.replaces.is_some()) {
                view.check_draft = Some(CheckDraft {
                    name: String::new(),
                    expression: String::new(),
                    cursor: None,
                    replaces: None,
                    height: 0.0,
                });
            }
        }
    }
}

/// The sections as tabs, above the one on show. Each says how many rows it has, since
/// the others can't be seen, and a dot marks one with changes staged, so none go
/// unseen. + sits at the right end, so moving between tabs moves nothing, and tabs that
/// don't fit go on to another row. Returns the tab to go to once the cell being typed in
/// has finished, if there is one: it has to stay on show until it has.
fn section_tabs(
    ui: &mut Ui,
    p: &Palette,
    view: &mut StructureView,
    s: &Structure,
    a: &Alter,
    editable: bool,
    events: &mut Vec<Event>,
) -> Option<Section> {
    const TOP: f32 = 5.0;
    const LEFT: f32 = 6.0;
    const RIGHT: f32 = 8.0;
    const PLUS: f32 = 22.0;
    /// The room between a tab's name and its count.
    const COUNT_GAP: f32 = 5.0;

    let width = ui.available_width();
    let end = width - RIGHT - if editable { PLUS + 4.0 } else { 0.0 };
    let (mut x, mut row) = (LEFT, 0.0);
    let laid: Vec<_> = sections_of(s, a)
        .iter()
        .map(|&section| {
            let name =
                ui.painter().layout_no_wrap(section.title().to_owned(), sans(12.5), Color32::PLACEHOLDER);
            let count = section.count(s, a);
            let digits = (count > 0)
                .then(|| ui.painter().layout_no_wrap(count.to_string(), sans(11.5), Color32::PLACEHOLDER));
            let wide =
                TAB_PAD * 2.0 + name.size().x + digits.as_ref().map_or(0.0, |d| COUNT_GAP + d.size().x);
            if x > LEFT && x + wide > end {
                x = LEFT;
                row += 1.0;
            }
            let place = (x, row);
            x += wide;
            (section, name, count, digits, place, wide)
        })
        .collect();
    let (strip, _) = ui.allocate_exact_size(vec2(width, TOP + (row + 1.0) * TAB_HEIGHT), Sense::hover());
    ui.painter().hline(strip.x_range(), strip.bottom() - 0.5, Stroke::new(1.0, p.border_strong));

    let rect_of = |&(x, row): &(f32, f32), wide: f32| {
        Rect::from_min_size(strip.min + vec2(x, TOP + row * TAB_HEIGHT), vec2(wide, TAB_HEIGHT))
    };
    let responses: Vec<_> = laid
        .iter()
        .map(|(section, _, _, _, place, wide)| {
            ui.interact(rect_of(place, *wide), ui.scope_id().with(("section-tab", *section)), Sense::click())
        })
        .collect();
    let mut waiting = None;
    if let Some((section, ..)) = laid.iter().zip(&responses).find(|(_, r)| r.clicked()).map(|(l, _)| l) {
        if view.editing.is_some() {
            // It finishes as its box loses focus, on the next frame.
            ui.memory_mut(|m| m.stop_text_input());
            waiting = Some(*section);
        } else {
            view.tab = *section;
        }
    }
    let on = waiting.or(view.next_tab).unwrap_or(view.tab);

    for ((section, name, count, digits, place, wide), response) in laid.into_iter().zip(responses) {
        let rect = rect_of(&place, wide);
        let current = section == on;
        let staged = section.staged(s, a);
        let lit = !current && view.lit.iter().any(|i| Section::of(*i) == section);
        let response = if staged > 0 { response.on_hover_text(format!("{staged} staged")) } else { response };
        response.widget_info(|| WidgetInfo::selected(egui::Role::Tab, true, current, section.title()));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            let says = if staged > 0 { format!("{count}, {staged} staged") } else { count.to_string() };
            node.set_description(says);
        });
        let hovered = response.hovered();
        let round = egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 };
        if lit {
            ui.painter().rect_filled(rect, round, selected(p));
        } else if hovered {
            ui.painter().rect_filled(rect, round, p.hov);
        }
        let color = if current || hovered {
            p.fg
        } else if count == 0 {
            p.faint.gamma_multiply(0.8)
        } else {
            p.muted
        };
        let name_size = name.size();
        let at = pos2(rect.left() + TAB_PAD, rect.center().y - name_size.y / 2.0);
        ui.painter().galley(at, name, color);
        if let Some(digits) = digits {
            let at = pos2(at.x + name_size.x + COUNT_GAP, rect.center().y - digits.size().y / 2.0);
            ui.painter().galley(at, digits, p.faint);
        }
        if staged > 0 {
            // In the tab's padding, so that it moves nothing.
            ui.painter().circle_filled(pos2(rect.right() - 4.5, rect.top() + 10.5), 2.5, p.accent);
        }
        if current {
            ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(2.0, p.accent));
        }
        if response.has_focus() {
            ui.painter().rect_stroke(rect.shrink(1.0), 5, Stroke::new(1.5, p.accent), StrokeKind::Inside);
        }
    }

    if editable && let Some(name) = on.add_name() {
        let area = Rect::from_min_size(
            pos2(strip.right() - RIGHT - PLUS, strip.top() + TOP + (TAB_HEIGHT - PLUS) / 2.0),
            vec2(PLUS, PLUS),
        );
        if plus_at(ui, p, area, ui.scope_id().with(("section-add", on)), name) {
            start_adding(view, on, events);
        }
    }
    waiting
}

/// The bare + for one more of what's beside it. Returns whether it was clicked.
fn plus_at(ui: &mut Ui, p: &Palette, area: Rect, id: Id, name: &str) -> bool {
    let button = ui.interact(area, id, Sense::click());
    button.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, name));
    if button.hovered() {
        ui.painter().rect_filled(area, 6, p.hov);
    }
    let color = if button.hovered() { p.fg } else { p.muted };
    let plus = ui.painter().layout_no_wrap("+".to_owned(), mono(14.0), color);
    ui.painter().galley(area.center() - plus.size() / 2.0, plus, color);
    button.on_hover_text(name).clicked()
}

/// A section's heading: its name and a chevron, and + just after them
/// where the table can change ("Add a column", "Add an index"… on hover). An
/// empty section has nothing to fold, so it's just its name, dimmed. A folded
/// one with changes staged in it says how many, so none go unseen. Returns the
/// heading, and whether + was clicked.
#[allow(clippy::too_many_arguments)]
pub(super) fn heading(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    empty: bool,
    folded: bool,
    lit: bool,
    first: bool,
    add: Option<&str>,
    staged: usize,
) -> (egui::Response, bool) {
    ui.add_space(if first { 4.0 } else { SECTION_GAP });
    let foldable = !empty;
    let sense = if foldable { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), sense);
    if foldable {
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, title));
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(!folded));
    } else {
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, title));
    }
    let hovered = foldable && response.hovered();
    let galley = caps(ui, title, if hovered { p.fg } else { p.faint }, f32::INFINITY);
    // The name, in line with the list's # column, then its chevron (tried 2026-11-13;
    // the chevron came first before). An empty section's + follows the name.
    let text_at = pos2(rect.left() + f32::from(INSET), rect.center().y - galley.size().y / 2.0);
    let c = pos2(text_at.x + galley.size().x + 10.0, rect.center().y);
    let end = if foldable { c.x + 10.0 } else { text_at.x + galley.size().x + 8.0 };
    let back = Rect::from_min_max(rect.min, pos2(end, rect.bottom()));
    if lit {
        ui.painter().rect_filled(back, 6, selected(p));
    } else if hovered {
        ui.painter().rect_filled(back, 6, p.hov);
    }
    let color = if hovered { p.fg } else { p.faint };
    if foldable {
        let points = if folded {
            vec![c + vec2(-1.5, -3.5), c + vec2(2.5, 0.0), c + vec2(-1.5, 3.5)]
        } else {
            vec![c + vec2(-3.5, -1.5), c + vec2(0.0, 2.5), c + vec2(3.5, -1.5)]
        };
        ui.painter().add(egui::Shape::line(points, Stroke::new(1.3, color)));
    }
    let text_color = if foldable { color } else { p.faint.gamma_multiply(0.8) };
    // What follows the name starts just past where folding's hover ends.
    let mut next = back.right() + 4.0;
    ui.painter().galley(text_at, galley, text_color);
    if response.has_focus() {
        ui.painter().rect_stroke(back.shrink(1.0), 5, Stroke::new(1.5, p.accent), StrokeKind::Inside);
    }
    let mut added = false;
    if let Some(name) = add {
        let area = Rect::from_min_size(pos2(next, rect.center().y - 11.0), vec2(22.0, 22.0));
        next = area.right() + 6.0;
        added = plus_at(ui, p, area, response.id.with("add"), name);
    }
    if staged > 0 {
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(format!("{staged} staged")));
        let chip = ui.painter().layout_no_wrap(format!("{staged} staged"), sans(11.0), p.accent);
        let area = Rect::from_min_size(
            pos2(next, rect.center().y - chip.size().y / 2.0 - 2.0),
            chip.size() + vec2(14.0, 4.0),
        );
        ui.painter().rect_filled(area, 9, p.accent_tint);
        ui.painter().galley(area.min + vec2(7.0, 2.0), chip, p.accent);
    }
    (response, added)
}

/// Upper-case mono, a little spaced: the look of the list's headings.
/// A heading in spaced capitals, cut with an ellipsis at `width`.
pub(super) fn caps(ui: &Ui, text: &str, color: Color32, width: f32) -> Arc<Galley> {
    let format = TextFormat { font_id: mono(11.0), color, extra_letter_spacing: 0.9, ..Default::default() };
    let mut job = LayoutJob::single_section(text.to_uppercase(), format);
    job.wrap =
        TextWrapping { max_width: width, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.painter().layout_job(job)
}

pub(super) fn selected(p: &Palette) -> Color32 {
    // The grid's selection, so lit rows read the same way.
    p.drv_pg.gamma_multiply(0.14)
}

fn headers(section: Section, dialect: Dialect) -> &'static [&'static str] {
    match section {
        // With only the one method, there's nothing to tell apart.
        Section::Indexes if dialect.index_methods().is_empty() => &["#", "Columns", "Kind", "Name"],
        Section::Columns => &["#", "Name", "Type", "Null", "Default", "Key", "Comment"],
        Section::Indexes => &["#", "Columns", "Kind", "Method", "Name"],
        Section::ForeignKeys => &["#", "Column → references", "On delete", "On update", "Name"],
        Section::ReferencedBy => &["#", "From", "Constraint"],
        Section::Checks => &["#", "Expression", "Name"],
        Section::Triggers => &["#", "Name", "When", "On", "Does"],
    }
}

/// A note under a section, for what the database does its own way.
fn footnote(s: &Structure, a: &Alter, section: Section, can: Can, editable: bool) -> Option<String> {
    match section {
        // Its PK shows where the pointer is, as NULL's switch does.
        Section::Columns if a.create.is_some() && editable => Some(
            "Click PK on a column to put it in the primary key. Drag a row, or press ⌥↑ ⌥↓ on it, to move it."
                .to_owned(),
        ),
        Section::Columns if can.move_columns && editable => {
            Some("Drag a row, or press ⌥↑ ⌥↓ on it, to move a column.".to_owned())
        }
        Section::Indexes if can.rowid_keys => {
            let keys: Vec<&str> = s.columns.iter().filter(|c| c.primary_key).map(|c| c.name.as_str()).collect();
            let indexed = s.indexes.iter().any(|i| i.kind == IndexKind::PrimaryKey);
            match keys.as_slice() {
                [key] if !indexed => Some(format!("{key} is the table's rowid, so it needs no index of its own.")),
                _ => None,
            }
        }
        Section::ForeignKeys if can.optional_foreign_keys => s.foreign_keys_enforced.map(|on| {
            if on {
                "SQLite checks these only while foreign_keys is on, as it is on this connection; other programs \
                 may not turn it on."
                    .to_owned()
            } else {
                "foreign_keys is off on this connection, so SQLite doesn't check these here.".to_owned()
            }
        }),
        _ => None,
    }
}

/// One cell: what's on its line, and the lines under it.
#[derive(Default)]
struct Cell {
    parts: Vec<Part>,
    under: Vec<Under>,
    /// Double-click (or Enter on the row, for the first) types in it.
    edit: Option<(ColumnRef, Field, String)>,
}

impl Cell {
    /// Staged: tinted, with what it was underneath.
    fn staged(&self) -> bool {
        self.under.iter().any(|u| matches!(u, Under::Was(_)))
    }
}

/// A line under a cell's own.
enum Under {
    Was(Was),
}

/// Under a changed cell: what it was (nothing, for something new), what the
/// rows' check found, and undo.
struct Was {
    text: String,
    check: Option<(Level, String)>,
    /// `None` on a changed row's other cells: their change has its undo once, on the first.
    undo: Option<alter::Change>,
    /// What undo takes back, for screen readers: "the rename of notes".
    what: String,
}

enum Part {
    Text(String, FontId, Color32),
    /// Cut with "…" past this width.
    Clipped(String, FontId, Color32, f32),
    Badge(&'static str, Color32, Color32),
    Link(String, Event),
    /// Yes: nullable, unique. Drawn, since the interface font has no ✓.
    Tick,
    /// NULL allowed or not, as a switch: its state, and the edit a click makes.
    Switch(bool, Edit, String),
    /// A new table's column in its primary key or not: PK, which shows where
    /// the pointer is when it isn't, as NULL's switch does.
    Key(bool, Edit, String),
}

/// A row staged to be added or dropped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowMark {
    Same,
    Added,
    Dropped,
}

struct Row {
    item: Option<Item>,
    /// The name screen readers hear.
    label: String,
    cells: Vec<Cell>,
    mark: RowMark,
    /// × at its end: drops it (or ↺ keeps it, once dropped), or takes back a new one.
    action: Option<(Edit, String)>,
    /// A column's row, which keeps its focus as it moves.
    column: Option<ColumnRef>,
    /// Dragged, or ⌥↑ ⌥↓, to a new place (MySQL and SQLite).
    movable: bool,
    /// Double-click or Enter opens it in its builder: an index, key or check.
    opens: bool,
    /// × asks first, under the row: a unique key another table's key needs.
    asks: bool,
}

impl Row {
    fn new(item: Option<Item>, label: String, cells: Vec<Cell>) -> Self {
        Row {
            item,
            label,
            cells,
            mark: RowMark::Same,
            action: None,
            column: None,
            movable: false,
            opens: false,
            asks: false,
        }
    }
}

fn cell(parts: Vec<Part>) -> Cell {
    Cell { parts, ..Default::default() }
}

/// The lists draw text as the data table does, in its font, size and row
/// height from Settings; SQL in them is in the editor's font, at the table's size.
struct Fonts {
    text: FontId,
    sql: FontId,
    /// A column's comment, under its name.
    note: FontId,
    /// The # column: the table's digits, at the names' size (2 points smaller,
    /// as the grid's row numbers are, until 2026-12-10).
    number: FontId,
    row: f32,
}

impl Fonts {
    fn new(look: &fonts::TextLook) -> Self {
        let size = look.cell.size;
        Self {
            text: look.cell.clone(),
            // A little smaller, as the grid draws its monospaced numbers.
            sql: FontId::new(size - 0.5, look.editor.family.clone()),
            note: FontId::new(size - 1.0, look.cell.family.clone()),
            number: look.number.clone(),
            row: look.row_height,
        }
    }

    /// A name: a column's, an index's, a constraint's.
    fn name(&self, text: impl Into<String>, p: &Palette) -> Part {
        Part::Text(text.into(), self.text.clone(), p.fg)
    }

    /// SQL: a type, a rule, a trigger's timing.
    fn sql(&self, text: impl Into<String>, p: &Palette) -> Part {
        Part::Text(text.into(), self.sql.clone(), p.muted)
    }

    /// A key's rule: the ones that change rows stand out, and the default steps back.
    fn rule(&self, rule: &str, p: &Palette) -> Part {
        let color = match rule.to_ascii_uppercase().as_str() {
            "NO ACTION" => p.faint,
            "RESTRICT" => p.muted,
            _ => p.fg,
        };
        Part::Text(rule.to_owned(), self.sql.clone(), color)
    }

    /// An index's columns, with the rows it covers, when not all, stepping back.
    fn index_columns(&self, columns: String, condition: Option<&str>, p: &Palette) -> Vec<Part> {
        let mut parts = vec![Part::Clipped(columns, self.text.clone(), p.fg, 320.0)];
        parts
            .extend(condition.map(|c| Part::Clipped(format!("WHERE {c}"), self.sql.clone(), p.faint, 320.0)));
        parts
    }

    /// An index's method: the usual one steps back. A word, not SQL: in the table's font.
    fn method(&self, method: Option<&str>, dialect: Dialect, p: &Palette) -> Cell {
        match method {
            Some(m) if m.eq_ignore_ascii_case(dialect.usual_index_method()) => cell(vec![self.soft(m, p)]),
            Some(m) => cell(vec![Part::Text(m.to_owned(), self.text.clone(), p.fg)]),
            None => none(),
        }
    }

    /// A key's or index's name, last in its row and quiet: most are generated.
    fn quiet_name(&self, name: &Option<String>, p: &Palette) -> Part {
        match name {
            Some(name) => Part::Text(name.clone(), self.text.clone(), p.faint),
            None => self.soft("unnamed", p),
        }
    }

    /// Words about the item rather than part of it: "each row", "unnamed".
    fn soft(&self, text: impl Into<String>, p: &Palette) -> Part {
        Part::Text(text.into(), self.text.clone(), p.faint)
    }
}

/// Nothing to show (no default, NOT NULL, no method): blank, not a dash, so only
/// what's there draws the eye (design/structure-type.html, 5, picked 2026-12-10).
fn none() -> Cell {
    cell(Vec::new())
}

/// What a check found, for under a cell.
fn check_of(found: Option<&Finding>) -> Option<(Level, String)> {
    Some(match found {
        Some(f) => (f.level, f.short.clone()),
        None => (Level::Ok, "checking the rows…".to_owned()),
    })
}

/// 1st, 2nd, 3rd, 4th…
fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (1, x) if x != 11 => "st",
        (2, x) if x != 12 => "nd",
        (3, x) if x != 13 => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn number(p: &Palette, f: &Fonts, i: usize) -> Cell {
    cell(vec![Part::Text((i + 1).to_string(), f.number.clone(), p.faint)])
}

fn mark(p: &Palette, f: &Fonts, m: RowMark) -> Cell {
    let (text, color) = if m == RowMark::Added { ("+", p.ok) } else { ("−", p.err) };
    cell(vec![Part::Text(text.into(), f.number.clone(), color)])
}

fn named(p: &Palette, f: &Fonts, name: &Option<String>) -> Cell {
    match name {
        Some(n) => cell(vec![f.name(n.clone(), p)]),
        None => cell(vec![f.soft("unnamed", p)]),
    }
}

/// A column's comment, last in its row: cut short where it's long, and
/// blank where there's none, as most columns have.
fn comment_of(p: &Palette, f: &Fonts, value: Option<&String>) -> Cell {
    match value.filter(|c| !c.is_empty()) {
        Some(c) => cell(vec![Part::Clipped(c.clone(), f.text.clone(), p.muted, 320.0)]),
        None => cell(Vec::new()),
    }
}

/// A column's default: SQL, in the types' grey (it was black, darker than the
/// column's name, until 2026-12-10).
fn default_of(p: &Palette, f: &Fonts, value: Option<&String>) -> Cell {
    match value {
        Some(d) => cell(vec![Part::Clipped(d.clone(), f.sql.clone(), p.muted, 220.0)]),
        None => none(),
    }
}

/// A new key's or check's line: what the rows' checks found, and undo.
fn found_line(
    staging: &Staging<'_>,
    probes: Option<&Vec<Probe>>,
    undo: alter::Change,
    what: String,
) -> Option<Under> {
    let check = checks_of(staging, probes)?;
    Some(Under::Was(Was { text: String::new(), check: Some(check), undo: Some(undo), what }))
}

/// What a change's checks of the rows found, together: an index's repeats
/// and how many rows its condition covers. The worst of them leads.
fn checks_of(staging: &Staging<'_>, probes: Option<&Vec<Probe>>) -> Option<(Level, String)> {
    let found: Vec<(Level, String)> =
        probes?.iter().filter_map(|probe| check_of(staging.findings.get(probe))).collect();
    let rank = |l: &Level| match l {
        Level::Ok => 0,
        Level::Warn => 1,
        Level::Block => 2,
    };
    let level = found.iter().map(|(l, _)| *l).max_by_key(rank)?;
    let shorts: Vec<String> = found.into_iter().map(|(_, s)| s).collect();
    if shorts.iter().any(|s| s.starts_with("checking")) {
        return Some((Level::Ok, "checking the rows…".to_owned()));
    }
    Some((level, shorts.join(" · ")))
}

/// An index's columns as the list shows them, with the rows it covers when not all.
fn index_text(columns: &str, condition: Option<&str>) -> String {
    match condition {
        Some(c) => format!("{columns} WHERE {c}"),
        None => columns.to_owned(),
    }
}

/// A new index's columns, named as they'll be.
fn new_index_columns(a: &Alter, x: &alter::NewIndex) -> String {
    let columns: Vec<String> = x
        .columns
        .iter()
        .map(|c| {
            let name = a.name_of(c);
            if x.descending.contains(c) { format!("{name} DESC") } else { name }
        })
        .collect();
    columns.join(", ")
}

/// Under each cell a change alters, what it was; under the first, the rows'
/// checks and undo, once for the change.
fn mark_changes(
    cells: &mut [Cell],
    was: Vec<(usize, String)>,
    check: Option<(Level, String)>,
    undo: alter::Change,
    what: String,
) {
    let first = was.first().map_or(1, |(c, _)| *c);
    for (c, text) in &was {
        cells[*c].under.push(Under::Was(Was {
            text: text.clone(),
            check: if *c == first { check.clone() } else { None },
            undo: (*c == first).then(|| undo.clone()),
            what: what.clone(),
        }));
    }
    if was.is_empty() {
        cells[first].under.push(Under::Was(Was { text: String::new(), check, undo: Some(undo), what }));
    }
}

#[allow(clippy::too_many_arguments)]
fn rows(
    p: &Palette,
    f: &Fonts,
    s: &Structure,
    a: &Alter,
    staging: &Staging<'_>,
    dialect: Dialect,
    section: Section,
    editable: bool,
) -> Vec<Row> {
    let mut probes: HashMap<alter::Change, Vec<Probe>> = HashMap::new();
    for (probe, change) in alter::probes(a, dialect, staging.can, s) {
        probes.entry(change).or_default().push(probe);
    }
    let keep_or_drop =
        |dropped: bool, name: &str| format!("{} {name}", if dropped { "Keep" } else { "Drop" });
    match section {
        Section::Columns => a
            .columns_in_order(s)
            .iter()
            .enumerate()
            .filter_map(|(k, column)| match column {
                ColumnRef::Existing(n) => {
                    let i = s.columns.iter().position(|c| &c.name == n)?;
                    Some(column_row(p, f, s, a, staging, dialect, editable, k, i))
                }
                ColumnRef::Added(id) => {
                    let c = a.added.iter().find(|c| c.id == *id)?;
                    Some(new_column_row(p, f, a, dialect, staging.can, editable, c))
                }
            })
            .collect(),
        Section::Indexes => {
            let mut out: Vec<Row> = s
                .indexes
                .iter()
                .enumerate()
                .map(|(i, x)| {
                    let changed = a.new_indexes.iter().find(|n| n.replaces.as_ref() == Some(&x.name));
                    let dropped = a.dropped_indexes.contains(&x.name) && changed.is_none();
                    let old_columns = index_text(&x.columns, x.condition.as_deref());
                    let method = |m: Option<&str>| m.map(str::to_owned);
                    let (name, shown, condition, unique, method) = match changed {
                        Some(n) => (
                            a.index_name(n, &staging.table.name, s),
                            new_index_columns(a, n),
                            n.condition.clone(),
                            n.unique,
                            // The usual method unless another was picked.
                            method(n.method.as_deref()).or_else(|| {
                                x.method.as_ref().map(|_| dialect.usual_index_method().to_owned())
                            }),
                        ),
                        None => (
                            x.name.clone(),
                            x.columns.clone(),
                            x.condition.clone(),
                            x.unique,
                            x.method.clone(),
                        ),
                    };
                    let columns = index_text(&shown, condition.as_deref());
                    let kind = match x.kind {
                        IndexKind::PrimaryKey => "primary key",
                        IndexKind::UniqueKey => "unique key",
                        IndexKind::Index if unique => "unique index",
                        IndexKind::Index => "index",
                    };
                    let mut cells = vec![
                        if dropped { mark(p, f, RowMark::Dropped) } else { number(p, f, i) },
                        cell(f.index_columns(shown, condition.as_deref(), p)),
                        cell(vec![f.soft(kind, p)]),
                    ];
                    let has_method = !dialect.index_methods().is_empty();
                    if has_method {
                        cells.push(f.method(method.as_deref(), dialect, p));
                    }
                    cells.push(cell(vec![f.quiet_name(&Some(name.clone()), p)]));
                    if let Some(n) = changed {
                        let mut was = Vec::new();
                        if columns != old_columns {
                            was.push((1, old_columns.clone()));
                        }
                        if unique != x.unique {
                            was.push((2, if x.unique { "unique" } else { "not unique" }.to_owned()));
                        }
                        let usual = |m: &Option<String>| {
                            m.as_deref().is_none_or(|m| m.eq_ignore_ascii_case(dialect.usual_index_method()))
                        };
                        if has_method
                            && !(usual(&method) && usual(&x.method))
                            && method.as_deref().map(str::to_ascii_lowercase)
                                != x.method.as_deref().map(str::to_ascii_lowercase)
                        {
                            was.push((
                                3,
                                x.method.clone().unwrap_or_else(|| dialect.usual_index_method().to_owned()),
                            ));
                        }
                        if name != x.name {
                            was.push((cells.len() - 1, x.name.clone()));
                        }
                        let change = alter::Change::NewIndex(n.id);
                        let check = checks_of(staging, probes.get(&change));
                        mark_changes(&mut cells, was, check, change, format!("the change to {}", x.name));
                    }
                    let mut row = Row::new(Some(Item::Index(i)), name.clone(), cells);
                    if dropped {
                        row.mark = RowMark::Dropped;
                    }
                    if editable && changes_here(x) {
                        let drop = Edit::DropIndex(x.name.clone(), Vec::new());
                        row.action = Some((drop, keep_or_drop(dropped, &name)));
                        row.opens = !dropped && x.plain_columns().is_some();
                        row.asks = !dropped && !needing(s, dialect, x).is_empty();
                    }
                    row
                })
                .collect();
            for x in a.new_indexes.iter().filter(|x| x.replaces.is_none()) {
                let name = a.index_name(x, &staging.table.name, s);
                let change = alter::Change::NewIndex(x.id);
                let mut columns = cell(f.index_columns(new_index_columns(a, x), x.condition.as_deref(), p));
                columns.under.extend(found_line(
                    staging,
                    probes.get(&change),
                    change.clone(),
                    format!("index {name}"),
                ));
                let mut cells = vec![
                    mark(p, f, RowMark::Added),
                    columns,
                    cell(vec![f.soft(if x.unique { "unique index" } else { "index" }, p)]),
                ];
                if !dialect.index_methods().is_empty() {
                    // The usual one, unless another was picked.
                    let method = x.method.as_deref().unwrap_or(dialect.usual_index_method());
                    cells.push(f.method(Some(method), dialect, p));
                }
                cells.push(cell(vec![f.quiet_name(&Some(name.clone()), p)]));
                let mut row = Row::new(None, name.clone(), cells);
                row.mark = RowMark::Added;
                if editable {
                    row.action = Some((Edit::TakeBack(change), format!("Remove {name}")));
                }
                out.push(row);
            }
            out
        }
        Section::ForeignKeys => {
            let mut out: Vec<Row> = s
                .foreign_keys
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    let id = alter::key_id(k);
                    let changed = a.new_keys.iter().find(|n| n.replaces.as_ref() == Some(&id));
                    let dropped = a.dropped_keys.contains(&id) && changed.is_none();
                    let label =
                        k.name.clone().unwrap_or_else(|| format!("the key on {}", k.columns.join(", ")));
                    let points = |columns: &[String], label: &str, to: &[String]| {
                        format!("{} → {label}.{}", columns.join(", "), to.join(", "))
                    };
                    let old_points = points(&k.columns, &k.target_label, &k.target_columns);
                    let (name, columns, target, target_label, to, on_update, on_delete) = match changed {
                        Some(n) => (
                            Some(a.key_name(n, &staging.table.name, s)),
                            n.columns.iter().map(|c| a.name_of(c)).collect::<Vec<_>>(),
                            n.target.clone(),
                            n.target_label.clone(),
                            n.target_columns.clone(),
                            n.on_update.clone(),
                            n.on_delete.clone(),
                        ),
                        None => (
                            k.name.clone(),
                            k.columns.clone(),
                            k.target.clone(),
                            k.target_label.clone(),
                            k.target_columns.clone(),
                            k.on_update.clone(),
                            k.on_delete.clone(),
                        ),
                    };
                    let mut cells = vec![
                        if dropped { mark(p, f, RowMark::Dropped) } else { number(p, f, i) },
                        cell(vec![
                            f.name(columns.join(", "), p),
                            Part::Link(format!("→ {target_label}.{}", to.join(", ")), Event::Open(target)),
                        ]),
                        cell(vec![f.rule(&on_delete, p)]),
                        cell(vec![f.rule(&on_update, p)]),
                        cell(vec![f.quiet_name(&name, p)]),
                    ];
                    if let Some(n) = changed {
                        let mut was = Vec::new();
                        if points(&columns, &target_label, &to) != old_points {
                            was.push((1, old_points.clone()));
                        }
                        if !on_delete.eq_ignore_ascii_case(&k.on_delete) {
                            was.push((2, k.on_delete.clone()));
                        }
                        if !on_update.eq_ignore_ascii_case(&k.on_update) {
                            was.push((3, k.on_update.clone()));
                        }
                        if name != k.name {
                            was.push((4, k.name.clone().unwrap_or_else(|| "unnamed".to_owned())));
                        }
                        let change = alter::Change::NewKey(n.id);
                        let check = checks_of(staging, probes.get(&change));
                        mark_changes(&mut cells, was, check, change, format!("the change to {label}"));
                    }
                    let mut row = Row::new(Some(Item::ForeignKey(i)), label.clone(), cells);
                    if dropped {
                        row.mark = RowMark::Dropped;
                    }
                    if editable {
                        row.action = Some((Edit::DropKey(id), keep_or_drop(dropped, &label)));
                        row.opens = !dropped;
                    }
                    row
                })
                .collect();
            for k in a.new_keys.iter().filter(|k| k.replaces.is_none()) {
                let name = a.key_name(k, &staging.table.name, s);
                let columns: Vec<String> = k.columns.iter().map(|c| a.name_of(c)).collect();
                let change = alter::Change::NewKey(k.id);
                let mut link = cell(vec![
                    f.name(columns.join(", "), p),
                    Part::Link(
                        format!("→ {}.{}", k.target_label, k.target_columns.join(", ")),
                        Event::Open(k.target.clone()),
                    ),
                ]);
                link.under.extend(found_line(
                    staging,
                    probes.get(&change),
                    change.clone(),
                    format!("key {name}"),
                ));
                let mut row = Row::new(
                    None,
                    name.clone(),
                    vec![
                        mark(p, f, RowMark::Added),
                        link,
                        cell(vec![f.rule(&k.on_delete, p)]),
                        cell(vec![f.rule(&k.on_update, p)]),
                        cell(vec![f.quiet_name(&Some(name.clone()), p)]),
                    ],
                );
                row.mark = RowMark::Added;
                if editable {
                    row.action = Some((Edit::TakeBack(change), format!("Remove {name}")));
                }
                out.push(row);
            }
            out
        }
        Section::ReferencedBy => s
            .referenced_by
            .iter()
            .enumerate()
            .map(|(i, r)| {
                Row::new(
                    None,
                    format!("{}.{}", r.label, r.columns.join(", ")),
                    vec![
                        number(p, f, i),
                        cell(vec![Part::Link(
                            format!("{}.{}", r.label, r.columns.join(", ")),
                            Event::Open(r.table.clone()),
                        )]),
                        named(p, f, &r.name),
                    ],
                )
            })
            .collect(),
        Section::Checks => {
            let mut out: Vec<Row> = s
                .checks
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    let id = alter::check_id(k);
                    let changed = a.new_checks.iter().find(|n| n.replaces.as_ref() == Some(&id));
                    let dropped = a.dropped_checks.contains(&id) && changed.is_none();
                    let label = k.name.clone().unwrap_or_else(|| k.expression.clone());
                    let (name, expression) = match changed {
                        Some(n) => {
                            (Some(a.check_name(n, &staging.table.name, s)), n.expression.trim().to_owned())
                        }
                        None => (k.name.clone(), k.expression.clone()),
                    };
                    let mut cells = vec![
                        if dropped { mark(p, f, RowMark::Dropped) } else { number(p, f, i) },
                        cell(vec![Part::Clipped(expression.clone(), f.sql.clone(), p.fg, 420.0)]),
                        cell(vec![f.quiet_name(&name, p)]),
                    ];
                    if let Some(n) = changed {
                        let mut was = Vec::new();
                        if expression != k.expression {
                            was.push((1, k.expression.clone()));
                        }
                        if name != k.name {
                            was.push((2, k.name.clone().unwrap_or_else(|| "unnamed".to_owned())));
                        }
                        let change = alter::Change::NewCheck(n.id);
                        let check = checks_of(staging, probes.get(&change));
                        mark_changes(&mut cells, was, check, change, format!("the change to {label}"));
                    }
                    let mut row = Row::new(Some(Item::Check(i)), label.clone(), cells);
                    if dropped {
                        row.mark = RowMark::Dropped;
                    }
                    if editable && !k.in_column {
                        let what = if k.name.is_some() { label } else { "the check".to_owned() };
                        row.action = Some((Edit::DropCheck(id), keep_or_drop(dropped, &what)));
                        row.opens = !dropped;
                    }
                    row
                })
                .collect();
            for k in a.new_checks.iter().filter(|k| k.replaces.is_none()) {
                let name = a.check_name(k, &staging.table.name, s);
                let change = alter::Change::NewCheck(k.id);
                let mut expression =
                    cell(vec![Part::Clipped(k.expression.trim().to_owned(), f.sql.clone(), p.fg, 420.0)]);
                expression.under.extend(found_line(
                    staging,
                    probes.get(&change),
                    change.clone(),
                    format!("check {name}"),
                ));
                let mut row = Row::new(
                    None,
                    name.clone(),
                    vec![
                        mark(p, f, RowMark::Added),
                        expression,
                        cell(vec![f.quiet_name(&Some(name.clone()), p)]),
                    ],
                );
                row.mark = RowMark::Added;
                if editable {
                    row.action = Some((Edit::TakeBack(change), format!("Remove {name}")));
                }
                out.push(row);
            }
            out
        }
        Section::Triggers => s
            .triggers
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut when = vec![
                    f.sql(t.timing.clone(), p),
                    f.soft(if t.each_row { "each row" } else { "each statement" }, p),
                ];
                if !t.enabled {
                    when.push(Part::Badge("DISABLED", p.err, p.err_tint));
                }
                // A PostgreSQL trigger runs a function, whose code isn't the table's: it opens in
                // a tab of its own (proposal 24).
                let does = match (&t.function, t.action.strip_prefix("runs ")) {
                    (Some(function), Some(name)) => {
                        vec![
                            f.soft("runs", p),
                            Part::Link(name.to_owned(), Event::Function(function.clone())),
                        ]
                    }
                    _ => vec![Part::Clipped(t.action.clone(), f.sql.clone(), p.muted, 380.0)],
                };
                let dropped = a.dropped_triggers.contains(&t.name);
                let mut row = Row::new(
                    Some(Item::Trigger(i)),
                    t.name.clone(),
                    vec![
                        if dropped { mark(p, f, RowMark::Dropped) } else { number(p, f, i) },
                        cell(vec![f.name(t.name.clone(), p)]),
                        cell(when),
                        cell(vec![f.sql(t.events.clone(), p)]),
                        cell(does),
                    ],
                );
                if dropped {
                    row.mark = RowMark::Dropped;
                }
                // Writing or changing a trigger happens in a SQL tab; here it can only go.
                if editable && !s.is_view {
                    row.action = Some((Edit::DropTrigger(t.name.clone()), keep_or_drop(dropped, &t.name)));
                }
                row
            })
            .collect(),
    }
}

/// A column the table has, `k`th in the order it'll have: its staged changes
/// tinted, each with what it was.
#[allow(clippy::too_many_arguments)]
fn column_row(
    p: &Palette,
    f: &Fonts,
    s: &Structure,
    a: &Alter,
    staging: &Staging<'_>,
    dialect: Dialect,
    editable: bool,
    k: usize,
    i: usize,
) -> Row {
    let c = &s.columns[i];
    let n = &c.name;
    let dropped = a.dropped.contains(n);
    let live = editable && !dropped;
    let key = ColumnRef::Existing(n.clone());
    // Every badge in one grey, the primary key's too (it was the accent until
    // 2026-12-10, design/structure-type.html, 3).
    let mut keys = Vec::new();
    let badge = |text| Part::Badge(text, p.muted, p.hov);
    if c.primary_key {
        keys.push(badge("PK"));
    }
    let single = |covers: &[String]| covers.len() == 1 && covers[0] == *n;
    if s.indexes.iter().any(|x| x.kind == IndexKind::UniqueKey && single(&x.covers)) {
        keys.push(badge("UNIQUE"));
    }
    for fk in s.foreign_keys.iter().filter(|k| k.columns.contains(n)) {
        keys.push(badge("FK"));
        let to = fk.columns.iter().position(|x| x == n).and_then(|k| fk.target_columns.get(k));
        let text = format!("→ {}.{}", fk.target_label, to.map_or("?", |t| t.as_str()));
        keys.push(Part::Link(text, Event::Open(fk.target.clone())));
    }
    let plain = s.indexes.iter().any(|x| x.kind == IndexKind::Index && x.covers.first() == Some(n));
    if plain {
        keys.push(badge("INDEX"));
    }
    if s.checks.iter().any(|k| k.column.as_ref() == Some(n)) {
        keys.push(badge("CHECK"));
    }

    let name = a.renamed.get(n).unwrap_or(n);
    let mut name_cell = cell(vec![f.name(name.clone(), p)]);
    if a.renamed.contains_key(n) {
        name_cell.under.push(Under::Was(Was {
            text: n.clone(),
            check: None,
            undo: Some(alter::Change::Renamed(n.clone())),
            what: format!("the rename of {n}"),
        }));
    }
    if a.moved.contains(&key) {
        name_cell.under.push(Under::Was(Was {
            text: ordinal(i + 1),
            check: None,
            undo: Some(alter::Change::Moved(key.clone())),
            what: format!("the move of {name}"),
        }));
    }
    let comment = match a.comments.get(n) {
        Some(staged) => staged.clone(),
        None => c.comment.clone(),
    };
    let mut comment_cell = comment_of(p, f, comment.as_ref());
    if a.comments.contains_key(n) {
        comment_cell.under.push(Under::Was(Was {
            text: c.comment.clone().unwrap_or_else(|| "none".into()),
            check: None,
            undo: Some(alter::Change::Comment(n.clone())),
            what: format!("the comment change of {n}"),
        }));
    }
    let type_name = a.retyped.get(n).cloned().unwrap_or_else(|| dialect.type_label(&c.type_name));
    let mut type_cell = cell(vec![f.sql(type_name.clone(), p)]);
    if let Some(to) = a.retyped.get(n) {
        // Where any value goes in any column, there's nothing to check.
        let check = if staging.can.typed_columns {
            let probe = Probe::Type { column: n.clone(), from: c.type_name.clone(), to: to.clone() };
            check_of(staging.findings.get(&probe))
        } else {
            None
        };
        type_cell.under.push(Under::Was(Was {
            text: dialect.type_label(&c.type_name),
            check,
            undo: Some(alter::Change::Retyped(n.clone())),
            what: format!("the type change of {n}"),
        }));
    }
    let nullable = a.nullable.get(n).copied().unwrap_or(c.nullable);
    let mut null_cell = if live && !c.primary_key {
        cell(vec![Part::Switch(
            nullable,
            Edit::Nullable(n.clone(), !nullable),
            format!("{name} allows NULL"),
        )])
    } else if nullable {
        cell(vec![Part::Tick])
    } else {
        none()
    };
    if a.nullable.contains_key(n) {
        let found = staging.findings.get(&Probe::NotNull { column: n.clone() });
        null_cell.under.push(Under::Was(Was {
            text: if c.nullable { "NULL" } else { "NOT NULL" }.to_owned(),
            check: if nullable { None } else { check_of(found) },
            undo: Some(alter::Change::Nullable(n.clone())),
            what: format!("the NULL change of {n}"),
        }));
    }
    let mut default_cell = match c.automatic {
        Some(how) => cell(vec![f.soft(how, p)]),
        None => default_of(
            p,
            f,
            match a.defaults.get(n) {
                Some(staged) => staged.as_ref(),
                None => c.default.as_ref(),
            },
        ),
    };
    if a.defaults.contains_key(n) {
        default_cell.under.push(Under::Was(Was {
            text: c.default.clone().unwrap_or_else(|| "none".into()),
            check: None,
            undo: Some(alter::Change::Default(n.clone())),
            what: format!("the default change of {n}"),
        }));
    }
    if live {
        name_cell.edit = Some((key.clone(), Field::Name, name.clone()));
        type_cell.edit = Some((key.clone(), Field::Type, type_name.clone()));
        if c.automatic.is_none() {
            let now = a.defaults.get(n).cloned().unwrap_or_else(|| c.default.clone());
            default_cell.edit = Some((key.clone(), Field::Default, now.unwrap_or_default()));
        }
        if staging.can.column_comments {
            comment_cell.edit = Some((key.clone(), Field::Comment, comment.unwrap_or_default()));
        }
    }
    let mut row = Row::new(
        Some(Item::Column(i)),
        name.clone(),
        vec![
            if dropped { mark(p, f, RowMark::Dropped) } else { number(p, f, k) },
            name_cell,
            type_cell,
            null_cell,
            default_cell,
            cell(keys),
            comment_cell,
        ],
    );
    if dropped {
        row.mark = RowMark::Dropped;
    }
    if editable && !c.primary_key {
        row.action =
            Some((Edit::Drop(n.clone()), format!("{} {name}", if dropped { "Keep" } else { "Drop" })));
    }
    row.movable = live && staging.can.move_columns;
    row.column = Some(key);
    row
}

/// A column being added, or one of a new table's.
fn new_column_row(
    p: &Palette,
    f: &Fonts,
    a: &Alter,
    dialect: Dialect,
    can: Can,
    editable: bool,
    c: &alter::NewColumn,
) -> Row {
    let key = ColumnRef::Added(c.id);
    let name = if c.name.is_empty() { f.soft("name", p) } else { f.name(c.name.clone(), p) };
    let mut name_cell = cell(vec![name]);
    let mut comment_cell = comment_of(p, f, c.comment.as_ref());
    let mut type_cell = cell(vec![f.sql(c.type_name.clone(), p)]);
    let label = if c.name.is_empty() { "the new column".to_owned() } else { c.name.clone() };
    // A new table's: in its primary key or not, numbered by the database or not,
    // and the keys it's in, as a table's own columns show theirs.
    let creating = a.create.is_some();
    let in_key = a.in_primary(c.id);
    let numbered = a.numbered(dialect) == Some(c.id);
    let mut keys = Vec::new();
    if creating {
        if editable {
            keys.push(Part::Key(in_key, Edit::Primary(c.id), format!("{label} in the primary key")));
        } else if in_key {
            keys.push(Part::Badge("PK", p.muted, p.hov));
        }
        for k in a.new_keys.iter().filter(|k| k.columns.contains(&key)) {
            keys.push(Part::Badge("FK", p.muted, p.hov));
            let to = k.columns.iter().position(|x| *x == key).and_then(|i| k.target_columns.get(i));
            let text = format!("→ {}.{}", k.target_label, to.map_or("?", |t| t.as_str()));
            keys.push(Part::Link(text, Event::Open(k.target.clone())));
        }
    }
    let null_cell = if in_key || numbered {
        // NOT NULL, as every primary key's column, and every numbered one, is.
        none()
    } else if editable {
        cell(vec![Part::Switch(
            c.nullable,
            Edit::SetNew(c.id, NewField::Nullable(!c.nullable)),
            format!("{} allows NULL", c.name),
        )])
    } else if c.nullable {
        cell(vec![Part::Tick])
    } else {
        none()
    };
    let numbering = match dialect {
        Dialect::Postgres => "identity",
        Dialect::Mysql => "auto increment",
        Dialect::Sqlite => "rowid",
    };
    let mut default_cell =
        if numbered { cell(vec![f.soft(numbering, p)]) } else { default_of(p, f, c.default.as_ref()) };
    if editable {
        name_cell.edit = Some((key.clone(), Field::Name, c.name.clone()));
        type_cell.edit = Some((key.clone(), Field::Type, c.type_name.clone()));
        if !numbered {
            default_cell.edit = Some((key.clone(), Field::Default, c.default.clone().unwrap_or_default()));
        }
        if can.column_comments {
            comment_cell.edit = Some((key.clone(), Field::Comment, c.comment.clone().unwrap_or_default()));
        }
    }
    let mut row = Row::new(
        None,
        label.clone(),
        vec![
            mark(p, f, RowMark::Added),
            name_cell,
            type_cell,
            null_cell,
            default_cell,
            cell(keys),
            comment_cell,
        ],
    );
    row.mark = RowMark::Added;
    if editable {
        row.action = Some((Edit::TakeBack(alter::Change::Added(c.id)), format!("Remove {label}")));
    }
    row.movable = editable && can.move_columns;
    row.column = Some(key);
    row
}

/// A part laid out, ready to paint.
enum Laid {
    Text(Arc<Galley>),
    Badge(Arc<Galley>, Color32),
    Link(Arc<Galley>, Event),
    Tick,
    Switch(bool, Edit, String),
    Key(Arc<Galley>, bool, Edit, String),
}

impl Laid {
    fn width(&self) -> f32 {
        match self {
            Laid::Text(g) | Laid::Link(g, _) => g.size().x,
            Laid::Badge(g, _) | Laid::Key(g, ..) => g.size().x + 10.0,
            Laid::Tick => 14.0,
            Laid::Switch(..) => 24.0,
        }
    }
}

const GAP: f32 = 6.0;

/// A cell laid out: its parts, and the lines under it.
struct LaidCell {
    parts: Vec<Laid>,
    under: Vec<LaidUnder>,
}

enum LaidUnder {
    Was(LaidWas),
}

impl LaidUnder {
    fn height(&self) -> f32 {
        match self {
            LaidUnder::Was(w) => w.text.size().y + 2.0,
        }
    }

    fn width(&self) -> f32 {
        match self {
            LaidUnder::Was(w) => w.width(),
        }
    }
}

struct LaidWas {
    text: Arc<Galley>,
    check: Option<Arc<Galley>>,
    undo: Option<Arc<Galley>>,
    change: Option<alter::Change>,
    what: String,
}

impl LaidWas {
    fn width(&self) -> f32 {
        self.text.size().x
            + self.check.as_ref().map_or(0.0, |g| g.size().x + 8.0)
            + self.undo.as_ref().map_or(0.0, |g| g.size().x + 8.0)
    }
}

/// Whether `view` is typing in this cell's `field`.
fn typing_in(view: &StructureView, cell: &Cell, field: Field) -> bool {
    let column = cell.edit.as_ref().filter(|(_, f, _)| *f == field).map(|(c, _, _)| c);
    let editing = view.editing.as_ref();
    column.is_some_and(|c| editing.is_some_and(|e| &e.column == c && e.field == field))
}

#[allow(clippy::too_many_arguments)]
fn table(
    ui: &mut Ui,
    p: &Palette,
    f: &Fonts,
    id: Id,
    headers: &[&str],
    rows: &[Row],
    view: &mut StructureView,
    dialect: Dialect,
    hover: &mut Option<Vec<Item>>,
    clicked: &mut Option<Item>,
    events: &mut Vec<Event>,
    mut beneath: Option<Beneath<'_>>,
) {
    let was_font = FontId::new(f.note.size, f.text.family.clone());
    // Lay everything out first, to size the columns to their widest cell.
    let laid: Vec<Vec<LaidCell>> = rows
        .iter()
        .map(|row| {
            let struck = row.mark == RowMark::Dropped;
            row.cells
                .iter()
                .map(|cell| {
                    let parts = cell
                        .parts
                        .iter()
                        .map(|part| match part {
                            Part::Text(text, font, color) => {
                                let color = if struck { p.faint } else { *color };
                                Laid::Text(ui.painter().layout_no_wrap(text.clone(), font.clone(), color))
                            }
                            Part::Clipped(text, font, color, max) => {
                                let color = if struck { p.faint } else { *color };
                                Laid::Text(widgets::one_line(ui, text, font.clone(), color, *max))
                            }
                            // In the types' font, a size down: one monospaced face to a row.
                            Part::Badge(text, fg, bg) => Laid::Badge(
                                ui.painter().layout_no_wrap(
                                    (*text).to_owned(),
                                    FontId::new(f.sql.size - 2.0, f.sql.family.clone()),
                                    *fg,
                                ),
                                *bg,
                            ),
                            Part::Link(text, event) => Laid::Link(
                                ui.painter().layout_no_wrap(text.clone(), f.text.clone(), p.drv_my),
                                event.clone(),
                            ),
                            Part::Tick => Laid::Tick,
                            Part::Switch(on, edit, label) => Laid::Switch(*on, edit.clone(), label.clone()),
                            Part::Key(on, edit, label) => Laid::Key(
                                ui.painter().layout_no_wrap(
                                    "PK".to_owned(),
                                    FontId::new(f.sql.size - 2.0, f.sql.family.clone()),
                                    Color32::PLACEHOLDER,
                                ),
                                *on,
                                edit.clone(),
                                label.clone(),
                            ),
                        })
                        .collect();
                    let color = |level: Level| match level {
                        Level::Ok => p.ok,
                        Level::Warn => p.accent,
                        Level::Block => p.err,
                    };
                    let under: Vec<LaidUnder> = cell
                        .under
                        .iter()
                        .map(|u| match u {
                            Under::Was(was) => {
                                let text = if was.text.is_empty() {
                                    String::new()
                                } else if was.undo.is_some() || was.check.is_some() {
                                    format!("was {} ·", was.text)
                                } else {
                                    format!("was {}", was.text)
                                };
                                LaidUnder::Was(LaidWas {
                                    text: ui.painter().layout_no_wrap(text, was_font.clone(), p.accent),
                                    check: was.check.as_ref().map(|(level, short)| {
                                        let color = if short.starts_with("checking") {
                                            p.muted
                                        } else {
                                            color(*level)
                                        };
                                        ui.painter().layout_no_wrap(
                                            format!("{short} ·"),
                                            was_font.clone(),
                                            color,
                                        )
                                    }),
                                    undo: was.undo.as_ref().map(|_| {
                                        ui.painter().layout_no_wrap("undo".into(), was_font.clone(), p.accent)
                                    }),
                                    change: was.undo.clone(),
                                    what: was.what.clone(),
                                })
                            }
                        })
                        .collect();
                    LaidCell { parts, under }
                })
                .collect()
        })
        .collect();
    let header_galleys: Vec<Arc<Galley>> =
        headers.iter().map(|h| ui.painter().layout_no_wrap((*h).to_owned(), sans(11.5), p.muted)).collect();
    let mut widths: Vec<f32> = header_galleys.iter().map(|g| g.size().x).collect();
    for cells in &laid {
        for (c, laid) in cells.iter().enumerate() {
            let line: f32 = laid.parts.iter().map(Laid::width).sum::<f32>()
                + GAP * laid.parts.len().saturating_sub(1) as f32;
            let under = laid.under.iter().map(LaidUnder::width).fold(0.0, f32::max);
            // The cell being typed in keeps its width: its box runs over the cells after
            // it instead (2026-12-10: the column widened, moving every one after it).
            widths[c] = widths[c].max(line).max(under);
        }
    }
    let actions = rows.iter().any(|r| r.action.is_some());
    let total: f32 =
        widths.iter().map(|w| w + PAD * 2.0).sum::<f32>() + if actions { ACTION_WIDTH } else { 0.0 };
    let width = total.max(ui.available_width());

    // The header.
    let (rect, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    let mut x = rect.left();
    for (c, galley) in header_galleys.into_iter().enumerate() {
        let left = if c == 0 { x + PAD + widths[0] - galley.size().x } else { x + PAD };
        ui.painter().galley(pos2(left, rect.center().y - galley.size().y / 2.0), galley, p.muted);
        x += widths[c] + PAD * 2.0;
    }
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border_strong));

    // Each row's place, for where a dragged one lands.
    let mut places: Vec<Rect> = Vec::with_capacity(rows.len());
    let mut dropped_drag = false;
    for (r, (row, cells)) in rows.iter().zip(laid).enumerate() {
        let extra =
            cells.iter().map(|c| c.under.iter().map(LaidUnder::height).sum::<f32>()).fold(0.0, f32::max);
        let editable = row.cells.iter().any(|c| c.edit.is_some());
        let sense = match (row.movable, row.item.is_some() || editable) {
            (true, _) => Sense::click_and_drag(),
            (false, true) => Sense::click(),
            (false, false) => Sense::hover(),
        };
        let (_, rect) = ui.allocate_space(vec2(width, f.row + extra));
        // A column's row keeps its id as it moves, and with it the focus.
        let row_id = match &row.column {
            Some(column) => id.with(("row", column)),
            None => id.with(("row", r)),
        };
        let response = ui.interact(rect, row_id, sense);
        places.push(rect);
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Row, true, &row.label));
        // Clicked, or Enter on it: its DDL line comes into view (and Enter opens a column's name).
        if response.clicked() {
            *clicked = row.item;
        }
        if row.movable {
            if response.drag_started() {
                view.drag = row.column.clone();
            }
            if response.drag_stopped() {
                dropped_drag = true;
            }
            if response.has_focus() {
                let (up, down) = ui.input_mut(|i| {
                    (
                        i.consume_key(Modifiers::ALT, Key::ArrowUp),
                        i.consume_key(Modifiers::ALT, Key::ArrowDown),
                    )
                });
                let to = if up {
                    r.checked_sub(1)
                } else if down {
                    Some(r + 1).filter(|n| *n < rows.len())
                } else {
                    None
                };
                if let (Some(to), Some(column)) = (to, &row.column) {
                    events.push(Event::Edit(Edit::Move(column.clone(), to)));
                }
            }
        }
        let pointed = ui.rect_contains_pointer(rect);
        if pointed && let Some(item) = row.item {
            *hover = Some(vec![item]);
        }
        match row.mark {
            RowMark::Added => {
                ui.painter().rect_filled(rect, 0, p.ok_tint);
            }
            RowMark::Dropped => {
                ui.painter().rect_filled(rect, 0, p.err_tint);
            }
            RowMark::Same => {}
        }
        let joined = beneath.as_ref().is_some_and(|b| b.row == r);
        if joined {
            // Red, as the band is, when it only asks about a drop.
            let dropping = view.draft.as_ref().is_some_and(|d| d.dropping);
            let (stripe, tint) = if dropping { (p.err, p.err_tint) } else { (p.ok, p.ok_tint) };
            ui.painter().rect_filled(rect, 0, tint);
            ui.painter().vline(rect.left() + 1.0, rect.y_range(), Stroke::new(2.0, stripe));
        } else if row.item.is_some_and(|item| view.lit.contains(&item))
            || (pointed && row.item.is_none() && row.mark == RowMark::Same)
        {
            ui.painter().rect_filled(rect, 0, if row.item.is_some() { selected(p) } else { p.hov });
        }
        // Where each cell starts, to find the one double-clicked.
        let mut lefts = Vec::with_capacity(cells.len());
        let mut x = rect.left();
        for w in &widths {
            lefts.push(x);
            x += w + PAD * 2.0;
        }
        // Types in a cell.
        let start_editing = |view: &mut StructureView, c: usize| {
            if let Some((column, field, text)) = row.cells[c].edit.clone() {
                view.editing = Some(Editing { column, field, text, focused: false });
                view.suggestion = None;
            }
        };
        if response.double_clicked()
            && let Some(at) = ui.input(|i| i.pointer.interact_pos())
            && let Some(c) = lefts.iter().rposition(|l| *l <= at.x)
        {
            start_editing(view, c);
        }
        if response.has_focus()
            && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::F2))
            && let Some(c) = row.cells.iter().position(|c| c.edit.is_some())
        {
            start_editing(view, c);
        }
        // An index, key or check isn't typed in where it's listed: it opens in its builder.
        let opened = response.double_clicked()
            || (response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::F2)));
        if row.opens && opened && row.cells.iter().all(|c| c.edit.is_none()) {
            view.opening = row.item;
        }
        let mid = rect.top() + f.row / 2.0;
        // The cell being typed in: its box goes on after the row's other cells.
        let mut typed = None;
        for (c, laid) in cells.into_iter().enumerate() {
            let x = lefts[c];
            let cell_rect =
                Rect::from_min_max(pos2(x, rect.top()), pos2(x + widths[c] + PAD * 2.0, rect.bottom()));
            if row.cells[c].staged() {
                // A staged change: tinted, marked at its left.
                ui.painter().rect_filled(cell_rect, 0, p.accent_tint);
                ui.painter().vline(cell_rect.left() + 1.0, cell_rect.y_range(), Stroke::new(2.0, p.accent));
            }
            let typing = row.cells[c]
                .edit
                .as_ref()
                .is_some_and(|(_, field, _)| typing_in(view, &row.cells[c], *field));
            if typing {
                typed = Some((c, x));
                continue;
            }
            let mut at = x + PAD;
            if c == 0 {
                // Numbers line up on the right, like the grid's row numbers.
                let w: f32 = laid.parts.iter().map(Laid::width).sum();
                at = x + PAD + widths[0] - w;
            }
            for (k, part) in laid.parts.into_iter().enumerate() {
                let w = part.width();
                match part {
                    Laid::Text(g) => {
                        let pos = pos2(at, mid - g.size().y / 2.0);
                        if row.mark == RowMark::Dropped && c > 0 {
                            ui.painter().hline(at..=at + g.size().x, mid, Stroke::new(1.0, p.faint));
                        }
                        ui.painter().galley(pos, g, p.fg);
                    }
                    Laid::Tick => widgets::Icon::Check.paint(ui.painter(), pos2(at + 6.0, mid), p.muted),
                    Laid::Badge(g, bg) => {
                        // As tall as its text needs, which grows with the table's size.
                        let h = (g.size().y + 3.0).max(16.0);
                        let badge = Rect::from_min_size(pos2(at, mid - h / 2.0), vec2(w, h));
                        ui.painter().rect_filled(badge, 4, bg);
                        ui.painter().galley(badge.center() - g.size() / 2.0, g, p.fg);
                    }
                    Laid::Link(g, event) => {
                        let area = Rect::from_min_size(pos2(at, mid - g.size().y / 2.0), g.size());
                        let link = ui.interact(area.expand(2.0), id.with((r, c, k)), Sense::click());
                        let label = g.text().to_owned();
                        link.widget_info(|| WidgetInfo::labeled(egui::Role::Link, true, &label));
                        if link.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            ui.painter().hline(area.x_range(), area.bottom(), Stroke::new(1.0, p.drv_my));
                        }
                        if link.clicked() {
                            events.push(event);
                        }
                        ui.painter().galley(area.min, g, p.drv_my);
                    }
                    Laid::Switch(on, edit, label) => {
                        let area = Rect::from_center_size(pos2(at + 10.0, mid), vec2(24.0, 20.0));
                        let switch = ui.interact(area, id.with((r, c, "null")), Sense::click());
                        switch.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, true, on, &label));
                        if switch.hovered() {
                            ui.painter().rect(
                                area,
                                5,
                                p.hov,
                                Stroke::new(1.0, p.border_strong),
                                StrokeKind::Inside,
                            );
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if on {
                            widgets::Icon::Check.paint(
                                ui.painter(),
                                area.center() + vec2(-4.0, 0.0),
                                p.muted,
                            );
                        } else if pointed || switch.has_focus() {
                            // NOT NULL is blank, as nothing is; a line on the row
                            // pointed at shows there's a switch to click.
                            ui.painter().hline(
                                area.center().x - 4.0..=area.center().x + 4.0,
                                mid,
                                Stroke::new(1.2, p.faint),
                            );
                        }
                        if switch.clicked() {
                            events.push(Event::Edit(edit));
                        }
                    }
                    Laid::Key(g, on, edit, label) => {
                        // A badge's size, as the PK of a table that exists.
                        let h = (g.size().y + 3.0).max(16.0);
                        let badge = Rect::from_min_size(pos2(at, mid - h / 2.0), vec2(w, h));
                        let toggle = ui.interact(badge.expand(2.0), id.with((r, c, "key")), Sense::click());
                        toggle.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, true, on, &label));
                        let hovered = toggle.hovered();
                        if hovered {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if on {
                            ui.painter().rect_filled(badge, 4, if hovered { p.border_strong } else { p.hov });
                            ui.painter().galley(badge.center() - g.size() / 2.0, g, p.muted);
                        } else if hovered || pointed || toggle.has_focus() {
                            let line = if hovered { p.muted } else { p.border_strong };
                            ui.painter().rect_stroke(badge, 4, Stroke::new(1.0, line), StrokeKind::Inside);
                            ui.painter().galley(badge.center() - g.size() / 2.0, g, p.faint);
                        }
                        if toggle.clicked() {
                            events.push(Event::Edit(edit));
                        }
                    }
                }
                at += w + GAP;
            }
            let mut below = rect.top() + f.row - 4.0;
            for (u, line) in laid.under.into_iter().enumerate() {
                let height = line.height();
                match line {
                    LaidUnder::Was(was) => {
                        let mut at = x + PAD;
                        let words: Vec<&str> = [Some(was.text.text()), was.check.as_ref().map(|g| g.text())]
                            .into_iter()
                            .flatten()
                            .filter(|w| !w.is_empty())
                            .collect();
                        let words = words.join(" ");
                        ui.painter().galley(pos2(at, below), was.text.clone(), p.accent);
                        at += was.text.size().x + if was.text.size().x > 0.0 { 4.0 } else { 0.0 };
                        if let Some(check) = was.check {
                            ui.painter().galley(pos2(at, below), check.clone(), p.accent);
                            at += check.size().x + 4.0;
                        }
                        let (Some(galley), Some(change)) = (was.undo, was.change) else {
                            below += height;
                            continue;
                        };
                        let area = Rect::from_min_size(pos2(at, below), galley.size());
                        let undo = ui.interact(area.expand(1.0), id.with((r, c, "undo", u)), Sense::click());
                        let what = format!("Undo {}", was.what);
                        undo.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &what));
                        ui.ctx().accesskit_node_builder(undo.id, |node| {
                            node.set_description(words.trim_end_matches(" ·").to_owned())
                        });
                        if undo.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        ui.painter().galley(area.min, galley, p.accent);
                        ui.painter().hline(area.x_range(), area.bottom(), Stroke::new(1.0, p.accent));
                        if undo.clicked() {
                            events.push(Event::Edit(Edit::TakeBack(change)));
                        }
                    }
                }
                below += height;
            }
        }
        if let Some((c, x)) = typed {
            // The cell's width at least, 2 points inside the row's lines; over the cells
            // after it as it needs, up to the row's button.
            let area = Rect::from_min_size(
                pos2(x + 2.0, mid - f.row / 2.0 + 2.0),
                vec2(widths[c] + PAD * 2.0 - 4.0, f.row - 4.0),
            );
            let end = rect.right().min(ui.clip_rect().right() - f32::from(EDGE))
                - if row.action.is_some() { ACTION_WIDTH } else { 0.0 };
            editor(ui, p, f, view, area, end, id.with(("edit", r, c)), &row.label, rows, dialect, events);
        }
        if let Some((edit, label)) = &row.action {
            // At the visible edge of a wide table, so it's always in reach, and short
            // of the scroll bar there as the rows are.
            let right = rect.right().min(ui.clip_rect().right() - f32::from(EDGE));
            // On whole pixels, box and mark alike, so the mark sits in the box's middle.
            let center = pos2(right - ACTION_WIDTH / 2.0, mid).round_to_pixels(ui.pixels_per_point());
            let area = Rect::from_center_size(center, vec2(22.0, 22.0));
            let button = ui.interact(area, id.with((r, "action")), Sense::click());
            button.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, label));
            let shown = pointed || row.mark != RowMark::Same || response.has_focus() || button.has_focus();
            if shown {
                // A pale box, solid when pointed at: red drops or takes back, green keeps
                // (design/row-end-buttons.html, B and B, picked 2026-12-10).
                let keep = row.mark == RowMark::Dropped;
                let (color, tint) = if keep { (p.ok, p.ok_tint) } else { (p.err, p.err_tint) };
                let boxed = area.expand(2.0);
                let color = if button.hovered() {
                    ui.painter().rect_filled(boxed, 5, color);
                    p.surface
                } else {
                    ui.painter().rect_filled(boxed, 5, p.surface);
                    ui.painter().rect_filled(boxed, 5, tint);
                    color
                };
                if keep {
                    paint_keep(ui, area.center(), color);
                } else {
                    let (c, d) = (area.center(), 4.0);
                    ui.painter().line_segment([c + vec2(-d, -d), c + vec2(d, d)], Stroke::new(1.4, color));
                    ui.painter().line_segment([c + vec2(-d, d), c + vec2(d, -d)], Stroke::new(1.4, color));
                }
            }
            if button.clicked() {
                if row.asks {
                    view.asking = row.item;
                } else {
                    events.push(Event::Edit(edit.clone()));
                }
            }
        }
        if !joined {
            ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
        }
        if let Some(beneath) = beneath.as_mut().filter(|b| b.row == r) {
            (beneath.draw)(ui, view, events);
        }
    }
    drag_rows(ui, p, view, rows, &places, dropped_drag, events);
}

/// A builder drawn under the row it's changing.
struct Beneath<'a> {
    /// It takes the builder's green and stripe, so the two read as one.
    row: usize,
    draw: &'a mut dyn FnMut(&mut Ui, &mut StructureView, &mut Vec<Event>),
}

/// The row of what this section's builder is changing, if it's changing one.
fn row_being_changed(view: &StructureView, s: &Structure, section: Section, rows: &[Row]) -> Option<usize> {
    let item = match section {
        Section::ForeignKeys => {
            let id = view.key_draft.as_ref()?.replaces.as_ref()?;
            Item::ForeignKey(s.foreign_keys.iter().position(|k| &alter::key_id(k) == id)?)
        }
        Section::Indexes => {
            let name = view.draft.as_ref()?.replaces.as_ref()?;
            Item::Index(s.indexes.iter().position(|x| &x.name == name)?)
        }
        Section::Checks => {
            let id = view.check_draft.as_ref()?.replaces.as_ref()?;
            Item::Check(s.checks.iter().position(|c| &alter::check_id(c) == id)?)
        }
        _ => return None,
    };
    rows.iter().position(|r| r.item == Some(item))
}

/// A column's row being dragged: dimmed where it was, a line where it'll go,
/// and moved there when it's let go.
fn drag_rows(
    ui: &Ui,
    p: &Palette,
    view: &mut StructureView,
    rows: &[Row],
    places: &[Rect],
    dropped: bool,
    events: &mut Vec<Event>,
) {
    let Some(dragged) = view.drag.clone() else { return };
    let Some(from) = rows.iter().position(|r| r.column.as_ref() == Some(&dragged)) else { return };
    let Some(at) = ui.ctx().pointer_latest_pos() else { return };
    // The gap it'd go in: past every row whose middle is above the pointer.
    let gap = places.iter().filter(|r| r.center().y < at.y).count();
    ui.painter().rect_filled(places[from], 0, p.surface.gamma_multiply(0.55));
    if gap != from && gap != from + 1 {
        let y = if gap == 0 { places[0].top() + 1.0 } else { places[gap - 1].bottom() - 1.0 };
        ui.painter().hline(places[0].x_range(), y, Stroke::new(2.0, p.accent));
    }
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    if dropped || !ui.input(|i| i.pointer.primary_down()) {
        view.drag = None;
        let to = if gap > from { gap - 1 } else { gap };
        if to != from {
            events.push(Event::Edit(Edit::Move(dragged, to)));
        }
    }
}

/// ↺, drawn: the interface font has no such arrow. Anticlockwise, its head at the
/// top left, as undo's is (it was ↻, redo's, until 2026-12-10).
fn paint_keep(ui: &Ui, c: egui::Pos2, color: Color32) {
    let points: Vec<egui::Pos2> = (0..=10)
        .map(|i| {
            let a = std::f32::consts::PI * (0.15 + 1.55 * i as f32 / 10.0);
            c + vec2(-a.cos(), -a.sin()) * 4.5
        })
        .collect();
    let end = points[0];
    ui.painter().add(egui::Shape::line(points, Stroke::new(1.4, color)));
    ui.painter().line_segment([end, end + vec2(3.0, -1.0)], Stroke::new(1.4, color));
    ui.painter().line_segment([end, end + vec2(-0.5, -3.2)], Stroke::new(1.4, color));
}

/// The type a new column starts with.
pub fn new_column_type(dialect: Dialect) -> &'static str {
    dialect.column_types()[0]
}

/// Typing in a cell: Enter stages, Esc puts it back, Tab stages and moves along
/// the row. The type offers the database's common types as it's typed, picked
/// with a click, or ↑ ↓ and Enter.
#[allow(clippy::too_many_arguments)]
fn editor(
    ui: &mut Ui,
    p: &Palette,
    f: &Fonts,
    view: &mut StructureView,
    area: Rect,
    end: f32,
    id: Id,
    row_label: &str,
    rows: &[Row],
    dialect: Dialect,
    events: &mut Vec<Event>,
) {
    let Some(editing) = view.editing.as_mut() else { return };
    let font = match editing.field {
        Field::Name | Field::Comment => f.text.clone(),
        Field::Type | Field::Default => f.sql.clone(),
    };
    // Room to type: what's typed and a little more, at least the editor's least
    // width, and no further than `end`.
    let typed = ui.painter().layout_no_wrap(editing.text.clone(), font.clone(), p.fg).size().x;
    let width = area.width().max(EDITOR_WIDTH).max(typed + 24.0).min(end - area.left()).max(area.width());
    let area = Rect::from_min_size(area.min, vec2(width, area.height()));
    let (hint, what) = match editing.field {
        Field::Name => ("column name", "Name"),
        Field::Type => ("type", "Type"),
        Field::Default => ("no default", "Default"),
        Field::Comment => ("no comment", "Comment"),
    };
    // The types offered for what's typed so far.
    let offered: Vec<&str> = if editing.field == Field::Type {
        let typed = editing.text.trim().to_ascii_lowercase();
        dialect
            .column_types()
            .iter()
            .copied()
            .filter(|t| t.to_ascii_lowercase().contains(&typed) && !t.eq_ignore_ascii_case(&typed))
            .take(8)
            .collect()
    } else {
        Vec::new()
    };
    // ↑ and ↓ move through them, before the text field would move its cursor.
    if !offered.is_empty() && ui.memory(|m| m.has_focus(id)) {
        let (up, down) = ui.input_mut(|i| {
            (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown))
        });
        let last = offered.len() - 1;
        if down {
            view.suggestion = Some(view.suggestion.map_or(0, |n| (n + 1).min(last)));
        } else if up {
            view.suggestion = view.suggestion.and_then(|n| n.checked_sub(1));
        }
    }
    // A child of its own over the row, which moves nothing after it: placed as a
    // scope, it took the rows' cursor to its bottom, and the next row came up 2
    // points under it (until 2026-12-10).
    let mut over = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
    );
    // As tall as the row leaves it, not the 30 points every text box gets at least,
    // which ran it over the row's lines (until 2026-12-10).
    over.spacing_mut().interact_size.y = area.height();
    let response = over.add(
        TextEdit::singleline(&mut editing.text)
            .id(id)
            .font(font)
            .hint_text(hint)
            .align(Align2::LEFT_CENTER)
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.5, p.accent))
                    .corner_radius(5)
                    .inner_margin(Margin::symmetric(6, 2)),
            ),
    );
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(format!("{what} of {row_label}")));
    if response.changed() {
        view.suggestion = None;
    }
    let highlighted = view.suggestion.filter(|n| *n < offered.len());
    // The type's suggestions, under it.
    let mut picked = None;
    view.suggestions.clear();
    if !offered.is_empty() {
        let shown = egui::Area::new(id.with("types"))
            .order(egui::Order::Foreground)
            .fixed_pos(area.left_bottom() + vec2(0.0, 2.0))
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border_strong))
                    .corner_radius(6)
                    .inner_margin(Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_min_width(area.width());
                        ui.spacing_mut().item_spacing.y = 0.0;
                        offered
                            .iter()
                            .enumerate()
                            .map(|(n, t)| {
                                let r = ui.add(
                                    egui::Button::selectable(
                                        highlighted == Some(n),
                                        egui::RichText::new(*t).font(f.sql.clone()),
                                    )
                                    .min_size(vec2(area.width() - 8.0, 0.0)),
                                );
                                if r.clicked() {
                                    picked = Some((*t).to_owned());
                                }
                                (r.rect, (*t).to_owned())
                            })
                            .collect::<Vec<_>>()
                    })
                    .inner
            });
        view.suggestions = shown.inner;
    }
    let Some(editing) = view.editing.as_mut() else { return };
    if !editing.focused {
        response.request_focus();
        editing.focused = true;
        ui.scroll_to_rect(area, None);
        return;
    }
    let (enter, escape, tab, back) = ui.input(|i| {
        (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape), i.key_pressed(Key::Tab), i.modifiers.shift)
    });
    // Focus goes when a suggestion is pressed: that's a pick, not a finish.
    let pressed_on = ui
        .input(|i| i.pointer.interact_pos())
        .and_then(|at| view.suggestions.iter().find(|(r, _)| r.contains(at)).map(|(_, t)| t.clone()));
    let chosen = highlighted.filter(|_| enter).map(|n| offered[n].to_owned());
    if let Some(t) = picked.or(if response.lost_focus() { pressed_on.or(chosen) } else { None }) {
        let done = view.editing.take().unwrap();
        events.push(Event::Edit(edit_for(done.column, done.field, t)));
        view.suggestions.clear();
        view.suggestion = None;
        return;
    }
    if !response.lost_focus() {
        return;
    }
    let done = view.editing.take().unwrap();
    view.suggestions.clear();
    view.suggestion = None;
    let new_and_unnamed = matches!(done.column, ColumnRef::Added(_))
        && done.field == Field::Name
        && done.text.trim().is_empty();
    if escape || new_and_unnamed {
        // A new column left without a name goes again.
        if let ColumnRef::Added(id) = done.column
            && done.field == Field::Name
            && rows.iter().any(|r| r.cells.iter().any(|c| matches!(&c.edit, Some((ColumnRef::Added(i), Field::Name, name)) if *i == id && name.is_empty())))
        {
            events.push(Event::Edit(Edit::TakeBack(alter::Change::Added(id))));
        }
        return;
    }
    let column = done.column.clone();
    let field = done.field;
    events.push(Event::Edit(edit_for(done.column, done.field, done.text)));
    if tab {
        // Along the row, past what can't be typed in (an automatic default, say).
        let order = [Field::Name, Field::Type, Field::Default, Field::Comment];
        let at = order.iter().position(|x| *x == field).unwrap_or(0);
        let next: Vec<Field> =
            if back { order[..at].iter().rev().copied().collect() } else { order[at + 1..].to_vec() };
        let cells: Vec<&Cell> = rows.iter().flat_map(|r| &r.cells).collect();
        let text_of = |field: Field| {
            cells.iter().find_map(|c| {
                c.edit.as_ref().filter(|(col, f, _)| *col == column && *f == field).map(|(_, _, t)| t.clone())
            })
        };
        if let Some((field, text)) = next.into_iter().find_map(|f| text_of(f).map(|t| (f, t))) {
            view.editing = Some(Editing { column, field, text, focused: false });
        }
    }
}

/// The edit typing `text` in a cell makes.
fn edit_for(column: ColumnRef, field: Field, text: String) -> Edit {
    let text = text.trim().to_owned();
    let value = (!text.is_empty()).then(|| text.clone());
    match column {
        ColumnRef::Existing(name) => match field {
            Field::Name => Edit::Rename(name, text),
            Field::Type => Edit::Retype(name, text),
            Field::Default => Edit::Default(name, value),
            Field::Comment => Edit::Comment(name, value),
        },
        ColumnRef::Added(id) => Edit::SetNew(
            id,
            match field {
                Field::Name => NewField::Name(text),
                Field::Type => NewField::Type(text),
                Field::Default => NewField::Default(value),
                Field::Comment => NewField::Comment(value),
            },
        ),
    }
}

/// The columns a new index, key or check can name: every one not being
/// dropped, as it'll be named, in the order it'll have.
fn live_columns(s: &Structure, a: &Alter) -> Vec<(ColumnRef, String)> {
    a.columns_in_order(s)
        .into_iter()
        .filter(|c| !matches!(c, ColumnRef::Existing(n) if a.dropped.contains(n)))
        .map(|c| {
            let name = a.name_of(&c);
            (c, name)
        })
        .filter(|(_, name)| !name.is_empty())
        .collect()
}

/// Whether an index is changed and dropped here: a plain one, or a unique key
/// (SQLite's by rebuilding its table, since 2026-12-11). A primary key is
/// changed in a SQL tab: changing one rewrites a MySQL table, and the rows
/// are edited by it.
fn changes_here(x: &Index) -> bool {
    x.kind != IndexKind::PrimaryKey
}

/// Other tables' foreign keys that need this unique key: PostgreSQL's and
/// SQLite's point at exactly its columns; MySQL's need an index that starts
/// with theirs, and it's the only one. SQLite's have no names; the others'
/// unnamed ones aren't asked about (they can't be dropped by name).
fn needing<'a>(s: &'a Structure, d: Dialect, key: &Index) -> Vec<&'a Reference> {
    if key.kind != IndexKind::UniqueKey {
        return Vec::new();
    }
    let sorted = |c: &[String]| {
        let mut c = c.to_vec();
        c.sort();
        c
    };
    s.referenced_by
        .iter()
        .filter(|r| r.name.is_some() || matches!(d, Dialect::Sqlite))
        .filter(|r| match d {
            Dialect::Postgres | Dialect::Sqlite => sorted(&r.refers_to) == sorted(&key.covers),
            Dialect::Mysql => {
                let leads = |x: &Index| x.covers.starts_with(&r.refers_to);
                leads(key) && !s.indexes.iter().any(|x| x.name != key.name && leads(x))
            }
        })
        .collect()
}

fn foreign_ref(r: &Reference) -> alter::ForeignRef {
    alter::ForeignRef {
        table: r.table.clone(),
        name: r.name.clone().unwrap_or_default(),
        label: r.label.clone(),
    }
}

/// Opens an index, key or check in its builder, filled in as it is (or as the
/// change staged to it has it), to change it. An index on expressions or a
/// primary key isn't changed here.
fn open_builder(view: &mut StructureView, item: Item, s: &Structure, a: &Alter, staging: &Staging<'_>) {
    match item {
        Item::Index(i) => {
            let Some(x) = s.indexes.get(i).filter(|x| changes_here(x)) else { return };
            let staged = a.new_indexes.iter().find(|n| n.replaces.as_ref() == Some(&x.name));
            if let Some(draft) = Draft::of(x, staged) {
                view.folded.remove(&Section::Indexes);
                view.draft = Some(draft);
            }
        }
        Item::ForeignKey(i) => {
            let Some(k) = s.foreign_keys.get(i) else { return };
            let id = alter::key_id(k);
            let staged = a.new_keys.iter().find(|n| n.replaces.as_ref() == Some(&id));
            let existing: Vec<Option<ColumnRef>> =
                k.columns.iter().map(|c| Some(ColumnRef::Existing(c.clone()))).collect();
            let (name, columns, target, targets, on_update, on_delete) = match staged {
                Some(n) => (
                    n.name.clone(),
                    n.columns.iter().cloned().map(Some).collect(),
                    &n.target,
                    n.target_columns.clone(),
                    n.on_update.clone(),
                    n.on_delete.clone(),
                ),
                None => (
                    k.name.clone().unwrap_or_default(),
                    existing,
                    &k.target,
                    k.target_columns.clone(),
                    k.on_update.clone(),
                    k.on_delete.clone(),
                ),
            };
            view.folded.remove(&Section::ForeignKeys);
            view.key_draft = Some(KeyDraft {
                name,
                columns,
                target: staging.tables.iter().find(|t| &t.table == target).cloned(),
                targets,
                on_update,
                on_delete,
                replaces: Some(id),
                height: 0.0,
            });
        }
        Item::Check(i) => {
            let Some(c) = s.checks.get(i) else { return };
            let id = alter::check_id(c);
            let staged = a.new_checks.iter().find(|n| n.replaces.as_ref() == Some(&id));
            view.folded.remove(&Section::Checks);
            view.check_draft = Some(CheckDraft {
                name: staged.map_or_else(|| c.name.clone().unwrap_or_default(), |n| n.name.clone()),
                expression: staged.map_or_else(|| c.expression.clone(), |n| n.expression.clone()),
                cursor: None,
                replaces: Some(id),
                height: 0.0,
            });
        }
        _ => {}
    }
}

/// The builders' look: a green band with a stripe, joined to the row it's
/// changing, as a row being added has.
fn draft_frame(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui)) -> Rect {
    draft_frame_in(ui, (p.ok, p.ok_tint), add)
}

/// The same band in other colours: red, for one asking about a drop.
fn draft_frame_in(ui: &mut Ui, (stripe, tint): (Color32, Color32), add: impl FnOnce(&mut Ui)) -> Rect {
    let rect = Frame::new()
        .fill(tint)
        .inner_margin(Margin { left: 38, right: 10, top: 8, bottom: 10 })
        .show(ui, |ui| {
            // As wide as what's in view, however wide the tables have made the lists.
            let visible = ui.clip_rect().right() - ui.max_rect().left() - 10.0;
            ui.set_width(ui.available_width().min(visible.max(240.0)));
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            add(ui)
        })
        .response
        .rect;
    ui.painter().vline(rect.left() + 1.0, rect.y_range(), Stroke::new(2.0, stripe));
    rect
}

/// Scrolls a builder into view when it shows, and again whenever it grows or
/// shrinks, so its buttons stay in reach.
fn keep_in_view(ui: &Ui, rect: Rect, height: &mut f32) {
    if (rect.height() - *height).abs() > 0.5 {
        *height = rect.height();
        ui.scroll_to_rect(rect, None);
    }
}

fn draft_hint(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(egui::RichText::new(text).font(sans(11.5)).color(p.muted));
}

/// The widest of `words` in `font`.
fn widest<'a>(ui: &Ui, font: &FontId, words: impl Iterator<Item = &'a str>) -> f32 {
    words
        .map(|w| ui.painter().layout_no_wrap(w.to_owned(), font.clone(), Color32::PLACEHOLDER).size().x)
        .fold(0.0, f32::max)
}

/// A dropdown's width beyond its text: its padding and chevron.
fn combo_room(ui: &Ui) -> f32 {
    let spacing = ui.spacing();
    spacing.button_padding.x * 2.0 + spacing.icon_width + spacing.icon_spacing + 1.0
}

/// How wide a dropdown of columns has to be, so it doesn't move as one is picked.
fn column_combo_width(ui: &Ui, live: &[(ColumnRef, String)]) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    widest(ui, &font, live.iter().map(|(_, n)| n.as_str()).chain([NO_COLUMN])) + combo_room(ui)
}

/// A dropdown of the table's columns, leaving out those already `in_use` by the others.
/// `builder` keeps one builder's dropdowns apart from another's open at the same
/// time (until 2026-12-10, an index's and a key's first ones had the same id).
#[allow(clippy::too_many_arguments)]
fn column_combo(
    ui: &mut Ui,
    p: &Palette,
    builder: &str,
    table: &TableRef,
    n: usize,
    width: f32,
    column: &mut Option<ColumnRef>,
    live: &[(ColumnRef, String)],
    in_use: &[Option<ColumnRef>],
) -> egui::Response {
    let shown = column
        .as_ref()
        .and_then(|c| live.iter().find(|(l, _)| l == c))
        .map_or_else(|| NO_COLUMN.to_owned(), |(_, name)| name.clone());
    let combo = egui::ComboBox::from_id_salt(("column-pick", builder, table, n))
        .icon(widgets::dropdown_chevron(p.muted))
        .width(width)
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for (c, label) in live {
                let mine = column.as_ref() == Some(c);
                if mine || !in_use.iter().flatten().any(|used| used == c) {
                    ui.selectable_value(column, Some(c.clone()), label);
                }
            }
        });
    ui.ctx().accesskit_node_builder(combo.response.id, |node| node.set_label(format!("Column {}", n + 1)));
    combo.response
}

/// The sort order of an index's column: the usual is quiet, the other stands out.
fn sort_order(ui: &mut Ui, p: &Palette, name: Option<&str>, down: bool, width: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, DRAFT_CONTROL), Sense::click());
    let label = format!("{} sorts descending", name.unwrap_or("this column"));
    response.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, true, down, &label));
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(rect.shrink2(vec2(0.0, 3.0)), 6, p.hov);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let color = if hovered || down { p.fg } else { p.faint };
    paint_arrow(ui, pos2(rect.left() + SORT_ARROW / 2.0, rect.center().y), down, color);
    let word = if down { "descending" } else { "ascending" };
    let at = pos2(rect.left() + SORT_ARROW, rect.center().y);
    ui.painter().text(at, Align2::LEFT_CENTER, word, sans(12.0), color);
    response.on_hover_text(if down {
        "Descending: click for ascending"
    } else {
        "Ascending: click for descending"
    })
}

/// An arrow, drawn: up for ascending, down for descending.
fn paint_arrow(ui: &Ui, c: egui::Pos2, down: bool, color: Color32) {
    let (tip, tail) = if down { (4.5, -4.5) } else { (-4.5, 4.5) };
    let stroke = Stroke::new(1.4, color);
    ui.painter().line_segment([c + vec2(0.0, tail), c + vec2(0.0, tip)], stroke);
    let wing = if down { -3.0 } else { 3.0 };
    ui.painter().line_segment([c + vec2(0.0, tip), c + vec2(-3.0, tip + wing)], stroke);
    ui.painter().line_segment([c + vec2(0.0, tip), c + vec2(3.0, tip + wing)], stroke);
}

/// An index being put together, or changed: a name (the table's and its
/// columns', until one is typed), its columns in order, each ascending or
/// descending, whether it's unique, how it's built, and the rows it covers
/// when not all.
#[allow(clippy::too_many_arguments)]
fn draft_ui(
    ui: &mut Ui,
    p: &Palette,
    f: &Fonts,
    view: &mut StructureView,
    s: &Structure,
    a: &Alter,
    staging: &Staging<'_>,
    dialect: Dialect,
    events: &mut Vec<Event>,
) {
    let table = staging.table;
    let Some(draft) = view.draft.as_mut() else { return };
    let live = live_columns(s, a);
    let auto = a.index_name(&alter::NewIndex { name: String::new(), ..draft.index() }, &table.name, s);
    let methods = dialect.index_methods();
    // Wide enough for all they could show, a column's type inside, so nothing
    // moves as they're picked.
    let types: Vec<String> = live.iter().filter_map(|(c, _)| type_now(a, s, dialect, c)).collect();
    let type_width = widest(ui, &f.sql, types.iter().map(String::as_str));
    let from_width = column_combo_width(ui, &live) + TYPE_GAP + type_width;
    let sort_width = widest(ui, &sans(12.0), ["ascending", "descending"].into_iter()) + SORT_ARROW + 6.0;
    let combo_font = egui::TextStyle::Body.resolve(ui.style());
    let method_width = widest(ui, &combo_font, methods.iter().copied()) + combo_room(ui);
    let missing = draft.columns.iter().any(Option::is_none);
    let condition = condition_hint(s, dialect, &live);
    // Other tables' keys pointing at a unique key: they go with it, or with a
    // change to its columns, once ticked.
    let original = draft.replaces.as_ref().and_then(|r| s.indexes.iter().find(|x| &x.name == r));
    let picked: Vec<String> = draft
        .columns
        .iter()
        .flatten()
        .map(|c| match c {
            ColumnRef::Existing(n) => n.clone(),
            ColumnRef::Added(_) => a.name_of(c),
        })
        .collect();
    // Any change to its columns: PostgreSQL drops the key they point at, and
    // MySQL 8.4 won't change one a key needs, even keeping its columns first
    // (MariaDB would, then). A rename alone keeps them.
    let gone: Vec<&Reference> = original
        .filter(|x| draft.key && (draft.dropping || picked != x.covers))
        .map(|x| needing(s, dialect, x))
        .unwrap_or_default();
    let also: Vec<alter::ForeignRef> = gone.iter().map(|r| foreign_ref(r)).collect();
    // SQLite drops another table's key only by rebuilding that table too: it's
    // done there first, not ticked here (2026-12-11).
    let sqlite = matches!(dialect, Dialect::Sqlite);
    let ticked = if sqlite { gone.is_empty() } else { also.iter().all(|r| draft.also.contains(r)) };
    let colors = if draft.dropping { (p.err, p.err_tint) } else { (p.ok, p.ok_tint) };
    let (mut add, mut cancel, mut opened) = (false, false, None);
    let rect = draft_frame_in(ui, colors, |ui| {
        let title = match (draft.dropping, draft.key, &draft.replaces) {
            (true, _, Some(name)) => format!("Drop {name}?"),
            (false, true, _) => "Change unique key".to_owned(),
            (_, _, Some(_)) => "Change index".to_owned(),
            (_, _, None) => "Add an index".to_owned(),
        };
        ui.label(egui::RichText::new(title).font(semibold(12.5)).color(p.fg));
        let spacing = ui.spacing().item_spacing.x;
        let room = ui.available_width() - DRAFT_LABEL - spacing;
        // SQLite names a unique key's index itself (sqlite_autoindex_…).
        if !draft.dropping && !(draft.key && sqlite) {
            draft_row(ui, p, "Name", DRAFT_CONTROL, room, |ui| {
                let name = ui.add(
                    TextEdit::singleline(&mut draft.name)
                        .font(f.sql.clone())
                        .hint_text(auto.as_str())
                        .desired_width(room.min(340.0)),
                );
                let label = if draft.key { "Key name" } else { "Index name" };
                ui.ctx().accesskit_node_builder(name.id, |node| node.set_label(label));
            });
        }
        // No table name over them: they're only ever this table's (2026-12-10).
        // A key's columns have no order to sort in: a constraint has none.
        let key = draft.key;
        let sort_width = if key { 0.0 } else { sort_width };
        let columns_row = |ui: &mut Ui, draft: &mut Draft| {
            let more = draft.columns.len() < live.len();
            let in_use = draft.columns.clone();
            let pairs = draft.columns.len();
            let last = pairs.saturating_sub(1);
            let remove = 32.0;
            // A column on one line when there's room for it, or on two.
            let one_line = from_width + sort_width + remove * 2.0 + spacing * 3.0 <= room;
            let mut removed = None;
            let mut another = false;
            for (n, column) in draft.columns.iter_mut().enumerate() {
                let was = column.clone();
                let descending = &mut draft.descending;
                let mut order = |ui: &mut Ui, column: &Option<ColumnRef>| {
                    let name = column.as_ref().map(|c| a.name_of(c));
                    let down = column.as_ref().is_some_and(|c| descending.contains(c));
                    if !key
                        && sort_order(ui, p, name.as_deref(), down, sort_width).clicked()
                        && let Some(c) = column
                        && !descending.remove(c)
                    {
                        descending.insert(c.clone());
                    }
                    if pairs > 1 {
                        let label = format!("Remove {}", name.unwrap_or_else(|| format!("column {}", n + 1)));
                        if widgets::icon_button(ui, p, Icon::Cross, &label).clicked() {
                            removed = Some(n);
                        }
                    }
                    // Another, after the last, where it would go.
                    if n == last && more {
                        another |= widgets::plus_button(ui, p, "Another column").clicked();
                    }
                };
                ui.horizontal(|ui| {
                    let combo = column_combo(ui, p, "index", table, n, from_width, column, &live, &in_use);
                    let type_name = column.as_ref().and_then(|c| type_now(a, s, dialect, c));
                    type_inside(ui, f, combo.rect, type_name, p.faint);
                    if one_line {
                        order(ui, column);
                    }
                });
                if !one_line {
                    ui.horizontal(|ui| order(ui, column));
                }
                // A column picked in place of another keeps its row's order.
                if *column != was
                    && let Some(was) = was
                    && draft.descending.remove(&was)
                    && let Some(now) = column.clone()
                {
                    draft.descending.insert(now);
                }
            }
            if let Some(n) = removed
                && let Some(gone) = draft.columns.remove(n)
            {
                draft.descending.remove(&gone);
            }
            if another {
                draft.columns.push(None);
            }
        };
        if !draft.dropping {
            draft_row(ui, p, "Columns", DRAFT_CONTROL, room, |ui| columns_row(ui, draft));
        }
        // A key has no options: it's always unique, built as the database builds them.
        let options_row = |ui: &mut Ui, draft: &mut Draft| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut draft.unique, "Unique");
                // Each label stays with what it names, the two wrapping onto the
                // next line together where the row runs out: a group the row can
                // only wrap if it knows its size first.
                if let Some(usual) = methods.first() {
                    let label_width = widest(ui, &sans(11.5), ["Method"].into_iter());
                    let size = vec2(label_width + spacing + method_width, DRAFT_CONTROL);
                    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                        draft_hint(ui, p, "Method");
                        let shown =
                            if draft.method.is_empty() { (*usual).to_owned() } else { draft.method.clone() };
                        let combo = egui::ComboBox::from_id_salt(("index-method", table))
                            .icon(widgets::dropdown_chevron(p.muted))
                            .width(method_width)
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                for m in methods {
                                    let on = draft.method.eq_ignore_ascii_case(m)
                                        || (draft.method.is_empty() && m == usual);
                                    if ui.selectable_label(on, *m).clicked() {
                                        draft.method =
                                            if m == usual { String::new() } else { (*m).to_owned() };
                                    }
                                }
                            });
                        ui.ctx().accesskit_node_builder(combo.response.id, |node| node.set_label("Method"));
                    });
                }
                // The rows it covers, when not all: a link beside them until it's
                // wanted, so no room goes on it, where the database has them.
                if staging.can.index_conditions
                    && !draft.show_condition
                    && widgets::link(ui, p, "Add a condition")
                {
                    draft.show_condition = true;
                    draft.focus_condition = true;
                }
            });
            if draft.show_condition {
                ui.horizontal(|ui| {
                    let field = ui.add(
                        TextEdit::singleline(&mut draft.condition)
                            .font(f.sql.clone())
                            .hint_text(condition.as_str())
                            .desired_width((room - 70.0).clamp(120.0, 300.0)),
                    );
                    ui.ctx().accesskit_node_builder(field.id, |node| node.set_label("Condition"));
                    if std::mem::take(&mut draft.focus_condition) {
                        field.request_focus();
                    }
                    if widgets::link(ui, p, "Remove") {
                        draft.condition.clear();
                        draft.show_condition = false;
                    }
                });
            }
        };
        if !key {
            draft_row(ui, p, "Options", DRAFT_CONTROL, room, |ui| options_row(ui, draft));
        }
        if !gone.is_empty() {
            draft_row(ui, p, "", DRAFT_CONTROL, room, |ui| {
                for (r, fk) in gone.iter().zip(&also) {
                    if sqlite {
                        let key = match &r.name {
                            Some(name) => format!("key {name}"),
                            None => format!("key on {}", r.columns.join(", ")),
                        };
                        let why = if draft.dropping {
                            format!("{}'s {key} points at it. Drop that key in {} first.", r.label, r.label)
                        } else {
                            format!(
                                "{}'s {key} points at {}: with this key changed, nothing unique covers them. \
                                 Drop that key in {} first.",
                                r.label,
                                r.refers_to.join(", "),
                                r.label
                            )
                        };
                        ui.scope(|ui| {
                            ui.set_max_width(ui.available_width().min(520.0));
                            widgets::banner(ui, p.env(Environment::Staging), &why, None);
                        });
                        let open = format!("Open {}", r.label);
                        if widgets::button(ui, p, Kind::Outline, &open, true).clicked() {
                            opened = Some(r.table.clone());
                        }
                        continue;
                    }
                    let why = if draft.dropping {
                        format!(
                            "{}'s key {} points at it, and {} won't drop a key another table's key needs.",
                            r.label, fk.name, s.server
                        )
                    } else {
                        format!(
                            "{}'s key {} points at {}: with this key changed, nothing unique covers them, so it can't stay.",
                            r.label,
                            fk.name,
                            r.refers_to.join(", ")
                        )
                    };
                    // As wide as the room, up to a line easily read; never wider.
                    ui.scope(|ui| {
                        ui.set_max_width(ui.available_width().min(520.0));
                        widgets::banner(ui, p.env(Environment::Staging), &why, None);
                    });
                    let mut on = draft.also.contains(fk);
                    let label = format!("Drop {}'s key {} too", r.label, fk.name);
                    let sub = format!(
                        "{} keeps its rows; they just stop being checked against {}.",
                        r.label, table.name
                    );
                    if widgets::option_box(ui, p, &mut on, &label, true, Some(&sub)) {
                        draft.also.retain(|x| x != fk);
                        if on {
                            draft.also.push(fk.clone());
                        }
                    }
                }
            });
        }
        draft_row(ui, p, "", DRAFT_CONTROL, room, |ui| {
            ui.horizontal_wrapped(|ui| {
                let go = match (draft.dropping, &draft.replaces) {
                    (true, _) => "Stage drop",
                    (false, Some(_)) => "Stage change",
                    (false, None) => "Add index",
                };
                let ready = ticked && (draft.dropping || !missing);
                add = widgets::button(ui, p, Kind::Primary, go, ready).clicked();
                cancel = widgets::button(ui, p, Kind::Ghost, "Cancel", true).clicked();
            });
        });
    });
    keep_in_view(ui, rect, &mut draft.height);
    if let Some(table) = opened {
        events.push(Event::Open(table));
    }
    if add {
        let draft = view.draft.take().unwrap();
        let edit = match (draft.dropping, &draft.replaces) {
            (true, Some(name)) => Edit::DropIndex(name.clone(), also),
            _ => Edit::AddIndex(alter::NewIndex { drops_first: also, ..draft.index() }),
        };
        events.push(Event::Edit(edit));
    } else if cancel {
        view.draft = None;
    }
}

/// The columns a key can point at in `t`: its primary key's and its unique ones'.
fn key_targets(t: &Structure) -> Vec<(String, String)> {
    t.columns
        .iter()
        .filter(|c| c.primary_key || t.indexes.iter().any(|x| x.unique && x.covers.contains(&c.name)))
        .map(|c| (c.name.clone(), c.type_name.clone()))
        .collect()
}

/// What stops a change staged as it is, or makes it worth a second look:
/// the troubles the plan would find with just this one added.
fn draft_troubles(
    a: &Alter,
    dialect: Dialect,
    can: Can,
    s: &Structure,
    change: &alter::Change,
) -> Vec<alter::Trouble> {
    alter::troubles(a, dialect, can, s, true)
        .into_iter()
        .filter(|t| t.change.as_ref() == Some(change))
        .collect()
}

fn trouble_lines(ui: &mut Ui, p: &Palette, troubles: &[alter::Trouble]) {
    for t in troubles {
        let color = if t.block { p.err } else { p.accent };
        ui.add(egui::Label::new(egui::RichText::new(&t.text).font(sans(11.5)).color(color)).wrap());
    }
}

/// A draft's id while it's put together, not yet any staged change's.
const DRAFT: u64 = u64::MAX;

/// A foreign key being put together: its columns in order, the table it
/// points at and which of that table's keys each column matches, and what
/// happens on update and delete. Only a table's primary key and unique
/// columns are offered, since a key has to point at one.
#[allow(clippy::too_many_arguments)]
fn key_draft_ui(
    ui: &mut Ui,
    p: &Palette,
    f: &Fonts,
    view: &mut StructureView,
    s: &Structure,
    a: &Alter,
    staging: &Staging<'_>,
    dialect: Dialect,
    events: &mut Vec<Event>,
) {
    let Some(draft) = view.key_draft.as_mut() else { return };
    let live = live_columns(s, a);
    // The table it points at, as far as it's been read: this one's is to hand.
    let target: Option<&Structure> = draft.target.as_ref().and_then(|t| {
        if &t.table == staging.table {
            Some(s)
        } else {
            staging.others.get(&t.table).and_then(|t| t.as_deref())
        }
    });
    if let Some(t) = &draft.target
        && target.is_none()
    {
        events.push(Event::Need(t.table.clone()));
    }
    let offered = target.map(key_targets).unwrap_or_default();
    // Each column matches the key column at its place, until another is picked.
    let primary: Vec<&String> =
        target.map_or(Vec::new(), |t| t.columns.iter().filter(|c| c.primary_key).map(|c| &c.name).collect());
    // (Once the table's columns are known: it may be picked before they're read.)
    draft.targets.resize(draft.columns.len(), String::new());
    for (n, to) in draft.targets.iter_mut().enumerate().filter(|(_, to)| to.is_empty()) {
        let default =
            primary.get(n).map(|c| (*c).clone()).or_else(|| offered.first().map(|(c, _)| c.clone()));
        *to = default.unwrap_or_default();
    }
    // The pairs with both sides so far: the rest aren't part of the key yet.
    let (columns, to): (Vec<ColumnRef>, Vec<String>) = draft
        .columns
        .iter()
        .zip(&draft.targets)
        .filter_map(|(column, to)| column.clone().map(|column| (column, to.clone())))
        .unzip();
    let key = draft.target.as_ref().map(|t| alter::NewKey {
        id: DRAFT,
        name: draft.name.trim().to_owned(),
        columns: columns.clone(),
        target: t.table.clone(),
        target_label: t.label.clone(),
        target_columns: to.clone(),
        target_types: to
            .iter()
            .map(|c| offered.iter().find(|(n, _)| n == c).map_or_else(String::new, |(_, t)| t.clone()))
            .collect(),
        on_update: draft.on_update.clone(),
        on_delete: draft.on_delete.clone(),
        replaces: draft.replaces.clone(),
    });
    let auto = match &key {
        Some(key) => a.key_name(key, &staging.table.name, s),
        None => format!("{}_…_fkey", staging.table.name),
    };
    let matched = draft.targets.iter().all(|t| !t.is_empty());
    let troubles = match &key {
        Some(key) if !key.columns.is_empty() && target.is_some() && matched => {
            let mut with = a.clone();
            with.new_keys.retain(|k| k.replaces.is_none() || k.replaces != key.replaces);
            with.dropped_keys.extend(key.replaces.clone());
            with.new_keys.push(key.clone());
            draft_troubles(&with, dialect, staging.can, s, &alter::Change::NewKey(DRAFT))
        }
        _ => Vec::new(),
    };
    let missing: Vec<&str> = [
        draft.target.is_none().then_some("a table"),
        draft.columns.iter().any(Option::is_none).then_some("a column"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let ready = key.is_some()
        && target.is_some()
        && missing.is_empty()
        && matched
        && !troubles.iter().any(|t| t.block);

    // As wide as the widest they could show, so nothing moves as they're picked.
    let combo_font = egui::TextStyle::Body.resolve(ui.style());
    let types_here: Vec<String> = live.iter().filter_map(|(c, _)| type_now(a, s, dialect, c)).collect();
    let types_there: Vec<String> = offered.iter().map(|(_, t)| dialect.type_label(t)).collect();
    let rule_width = widest(ui, &combo_font, alter::RULES.iter().copied()) + combo_room(ui);
    let type_here_width = widest(ui, &f.sql, types_here.iter().map(String::as_str));
    let type_there_width = widest(ui, &f.sql, types_there.iter().map(String::as_str));
    // Each with its column's type inside, as the index's are. The other table may
    // not be read yet: its types are taken to be no narrower than this one's, or
    // its dropdown would widen once they're read.
    let from_width = column_combo_width(ui, &live) + TYPE_GAP + type_here_width;
    let to_width =
        widest(ui, &combo_font, offered.iter().map(|(n, _)| n.as_str()).chain([NO_TABLE, READING]))
            + combo_room(ui)
            + TYPE_GAP
            + type_there_width.max(type_here_width);

    let (mut add, mut cancel) = (false, false);
    let rect = draft_frame(ui, p, |ui| {
        let title = if draft.replaces.is_some() { "Change foreign key" } else { "Add a foreign key" };
        ui.label(egui::RichText::new(title).font(semibold(12.5)).color(p.fg));
        // What's left beside the labels: narrow, with the DDL panel open in a small window.
        let room = ui.available_width() - DRAFT_LABEL - ui.spacing().item_spacing.x;
        draft_row(ui, p, "Name", DRAFT_CONTROL, room, |ui| {
            let name = ui.add(
                TextEdit::singleline(&mut draft.name)
                    .font(f.sql.clone())
                    .hint_text(auto.as_str())
                    .desired_width(room.min(340.0)),
            );
            ui.ctx().accesskit_node_builder(name.id, |node| node.set_label("Key name"));
        });
        draft_row(ui, p, "Points at", DRAFT_CONTROL, room, |ui| {
            let shown = draft.target.as_ref().map_or(NO_TABLE, |t| t.label.as_str()).to_owned();
            let mut picked = None;
            let combo = egui::ComboBox::from_id_salt(("key-target", staging.table))
                .icon(widgets::dropdown_chevron(p.muted))
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for t in staging.tables.iter().filter(|t| !t.table.is_view) {
                        let on = draft.target.as_ref().is_some_and(|d| d.table == t.table);
                        if ui.selectable_label(on, &t.label).clicked() && !on {
                            picked = Some(t.clone());
                        }
                    }
                });
            ui.ctx().accesskit_node_builder(combo.response.id, |node| node.set_label("Table it points at"));
            if let Some(t) = picked {
                draft.targets.iter_mut().for_each(String::clear);
                // Adding: a column named after the table is very likely the one.
                // Unless a key already links the two: a second adds nothing.
                if draft.replaces.is_none()
                    && let [slot @ None] = draft.columns.as_mut_slice()
                {
                    let named = format!("{}_id", t.table.name);
                    let linked = s.foreign_keys.iter().any(|k| {
                        k.target == t.table
                            && matches!(k.columns.as_slice(), [c] if c.eq_ignore_ascii_case(&named))
                    });
                    if !linked {
                        *slot =
                            live.iter().find(|(_, n)| n.eq_ignore_ascii_case(&named)).map(|(c, _)| c.clone());
                    }
                }
                draft.target = Some(t);
            }
        });
        // No table names over them: "Points at" names the other table, and the
        // arrow says which side is which (2026-12-10).
        draft_row(ui, p, "Columns", DRAFT_CONTROL, room, |ui| {
            let arrow = 16.0;
            let spacing = ui.spacing().item_spacing.x;
            let here = from_width + spacing + arrow;
            let remove = 32.0;
            // A pair on one line when there's room for it, or on two. The other table
            // may not be read yet, so it's taken to be no narrower than this one,
            // or the line would break when it's read.
            let there = to_width.max(from_width) + (spacing + remove) * 2.0;
            let one_line = here + spacing + there <= room;
            let more = draft.columns.len() < live.len();
            let in_use = draft.columns.clone();
            let pairs = draft.columns.len();
            let last = pairs.saturating_sub(1);
            let mut removed = None;
            let mut another = false;
            for (n, (column, to)) in draft.columns.iter_mut().zip(draft.targets.iter_mut()).enumerate() {
                let name = column.as_ref().map(|c| a.name_of(c));
                let bad = name.as_ref().is_some_and(|name| {
                    let said = format!("{name} is ");
                    troubles.iter().any(|t| t.block && t.text.contains(&said))
                });
                let type_color = if bad { p.err } else { p.faint };
                let about = name.clone().unwrap_or_else(|| format!("column {}", n + 1));
                let from = |ui: &mut Ui, column: &mut Option<ColumnRef>| {
                    let combo =
                        column_combo(ui, p, "key", staging.table, n, from_width, column, &live, &in_use);
                    let type_here = column.as_ref().and_then(|c| type_now(a, s, dialect, c));
                    type_inside(ui, f, combo.rect, type_here, type_color);
                };
                let mut points = |ui: &mut Ui, to: &mut String| {
                    let (rect, _) = ui.allocate_exact_size(vec2(arrow, 18.0), Sense::hover());
                    ui.painter().text(rect.center(), Align2::CENTER_CENTER, "→", sans(12.5), p.muted);
                    let label = format!("What {about} points at");
                    let waiting = match (&draft.target, target) {
                        (None, _) => Some(NO_TABLE),
                        (Some(_), None) => Some(READING),
                        (Some(_), Some(_)) if offered.is_empty() => Some("none"),
                        _ => None,
                    };
                    let type_there =
                        offered.iter().find(|(c, _)| c == to).map(|(_, t)| dialect.type_label(t));
                    ui.add_enabled_ui(waiting.is_none(), |ui| {
                        let shown = match waiting {
                            Some(words) => words.to_owned(),
                            None if to.is_empty() => "…".to_owned(),
                            None => to.clone(),
                        };
                        let combo = egui::ComboBox::from_id_salt(("key-column", staging.table, n))
                            .icon(widgets::dropdown_chevron(p.muted))
                            .width(to_width)
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                for (c, _) in &offered {
                                    ui.selectable_value(to, c.clone(), c);
                                }
                            });
                        ui.ctx().accesskit_node_builder(combo.response.id, |node| node.set_label(&label));
                        type_inside(ui, f, combo.response.rect, type_there, type_color);
                    });
                    if pairs > 1 {
                        let label = format!("Remove {about}");
                        if widgets::icon_button(ui, p, widgets::Icon::Cross, &label).clicked() {
                            removed = Some(n);
                        }
                    }
                    // Another pair, after the last, where it would go.
                    if n == last && more {
                        another |= widgets::plus_button(ui, p, "Another column").clicked();
                    }
                };
                ui.horizontal(|ui| {
                    from(ui, column);
                    if one_line {
                        points(ui, to);
                    }
                });
                if !one_line {
                    ui.horizontal(|ui| points(ui, to));
                }
            }
            if let Some(n) = removed {
                draft.columns.remove(n);
                draft.targets.remove(n);
            }
            if another {
                draft.columns.push(None);
                draft.targets.push(String::new());
            }
            if let (Some(t), Some(_), true) = (&draft.target, target, offered.is_empty()) {
                let text = format!("{} has no primary key or unique columns to point at.", t.label);
                ui.label(egui::RichText::new(text).font(sans(11.5)).color(p.err));
            }
            trouble_lines(ui, p, &troubles);
        });
        draft_row(ui, p, "Rules", DRAFT_CONTROL, room, |ui| {
            let spacing = ui.spacing().item_spacing.x;
            let label_width = widest(ui, &sans(11.5), ["On delete", "On update"].into_iter());
            // Side by side when there's room, or one under the other.
            let together = (label_width + spacing + rule_width) * 2.0 + spacing <= room;
            let pick_rule = |ui: &mut Ui, label: &str, rule: &mut String| {
                draft_hint(ui, p, label);
                let combo = egui::ComboBox::from_id_salt(("key-rule", label, staging.table))
                    .icon(widgets::dropdown_chevron(p.muted))
                    .width(rule_width)
                    .selected_text(rule.as_str())
                    .show_ui(ui, |ui| {
                        for r in alter::RULES {
                            ui.selectable_value(rule, r.to_owned(), r);
                        }
                    });
                ui.ctx().accesskit_node_builder(combo.response.id, |node| node.set_label(label));
            };
            if together {
                ui.horizontal(|ui| {
                    pick_rule(ui, "On delete", &mut draft.on_delete);
                    pick_rule(ui, "On update", &mut draft.on_update);
                });
            } else {
                ui.horizontal(|ui| pick_rule(ui, "On delete", &mut draft.on_delete));
                ui.horizontal(|ui| pick_rule(ui, "On update", &mut draft.on_update));
            }
            let names: Vec<String> = columns.iter().map(|c| a.name_of(c)).collect();
            let target_label = draft.target.as_ref().map(|t| t.label.as_str());
            let mut said = LayoutJob::default();
            let format = |font_id, color| TextFormat { font_id, color, ..Default::default() };
            for (words, table) in rules_say(target_label, &names, &draft.on_delete, &draft.on_update) {
                let (font, color) = if table { (semibold(11.5), p.fg) } else { (sans(11.5), p.muted) };
                said.append(&words, 0.0, format(font, color));
            }
            ui.label(said);
        });
        draft_row(ui, p, "", DRAFT_CONTROL, room, |ui| {
            ui.horizontal_wrapped(|ui| {
                let go = if draft.replaces.is_some() { "Stage change" } else { "Add key" };
                add = widgets::button(ui, p, Kind::Primary, go, ready).clicked();
                cancel = widgets::button(ui, p, Kind::Ghost, "Cancel", true).clicked();
            });
        });
    });
    keep_in_view(ui, rect, &mut draft.height);
    if add && let Some(key) = key {
        view.key_draft = None;
        events.push(Event::Edit(Edit::AddKey(key)));
    } else if cancel {
        view.key_draft = None;
    }
}

const INSERT_COLUMN: &str = "Insert column";
const NO_TABLE: &str = "pick a table";
const NO_COLUMN: &str = "pick a column";
const READING: &str = "reading…";
/// The room an index column's arrow takes, before its word.
const SORT_ARROW: f32 = 20.0;
/// The room in a column's dropdown between its name and its type.
const TYPE_GAP: f32 = 16.0;
/// The column of labels in the editors.
const DRAFT_LABEL: f32 = 66.0;
/// The height of a dropdown, which a row's label lines up with.
const DRAFT_CONTROL: f32 = 30.0;

/// One row of an editor: its label in a column, lined up with the first
/// `height` of what the row is for, which is kept to `room`.
fn draft_row(ui: &mut Ui, p: &Palette, label: &str, height: f32, room: f32, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(DRAFT_LABEL, height), Sense::hover());
        let at = pos2(rect.left(), rect.center().y);
        ui.painter().text(at, Align2::LEFT_CENTER, label, sans(11.5), p.muted);
        ui.vertical(|ui| {
            ui.set_max_width(room);
            add(ui);
        });
    });
}

/// A column's type inside its dropdown, faint, at its right end before the
/// chevron, so what follows sits right after the dropdown (it had a slot of its
/// own after it, as wide as the longest type, until 2026-12-10).
fn type_inside(ui: &Ui, f: &Fonts, combo: Rect, type_name: Option<String>, color: Color32) {
    let Some(type_name) = type_name else { return };
    let spacing = ui.spacing();
    let right = combo.right() - spacing.button_padding.x - spacing.icon_width - spacing.icon_spacing;
    ui.painter().text(pos2(right, combo.center().y), Align2::RIGHT_CENTER, type_name, f.sql.clone(), color);
}

/// A column's type as it stands, with what's staged, as the database calls it.
fn raw_type(a: &Alter, s: &Structure, column: &ColumnRef) -> Option<String> {
    match column {
        ColumnRef::Existing(n) => a
            .retyped
            .get(n)
            .cloned()
            .or_else(|| s.columns.iter().find(|c| &c.name == n).map(|c| c.type_name.clone())),
        ColumnRef::Added(id) => a.added.iter().find(|c| c.id == *id).map(|c| c.type_name.clone()),
    }
}

/// A column's type as it stands, by the short name the headers use.
fn type_now(a: &Alter, s: &Structure, dialect: Dialect, column: &ColumnRef) -> Option<String> {
    Some(dialect.type_label(&raw_type(a, s, column)?))
}

/// The table's columns for a hint to use: those that aren't part of a key, whose
/// values are the table's own, or all of them if that leaves none.
fn hint_columns<'a>(s: &Structure, live: &'a [(ColumnRef, String)]) -> Vec<&'a (ColumnRef, String)> {
    let keyed = |name: &str| {
        s.columns.iter().any(|c| c.primary_key && c.name == name)
            || s.foreign_keys.iter().any(|k| k.columns.iter().any(|c| c == name))
    };
    let plain: Vec<_> = live.iter().filter(|(_, name)| !keyed(name)).collect();
    if plain.is_empty() { live.iter().collect() } else { plain }
}

/// What to show in an empty check: something this table could really have.
fn check_hint(a: &Alter, s: &Structure, dialect: Dialect, live: &[(ColumnRef, String)]) -> String {
    let columns = hint_columns(s, live);
    let kind = |c: &ColumnRef| raw_type(a, s, c).map(|t| alter::kind_of(&t));
    let name = |c: &str| dialect.identifier(c);
    let of = |wanted: fn(&alter::TypeKind) -> bool| {
        columns.iter().find(|(c, _)| kind(c).as_ref().is_some_and(wanted))
    };
    if let Some((_, c)) = of(|k| matches!(k, alter::TypeKind::Int | alter::TypeKind::Number)) {
        format!("{} >= 0", name(c))
    } else if let Some((_, c)) = of(|k| matches!(k, alter::TypeKind::Text(_))) {
        format!("{} <> ''", name(c))
    } else {
        columns.first().map_or_else(String::new, |(_, c)| format!("{} IS NOT NULL", name(c)))
    }
}

/// What to show in an index's empty condition: the rows not soft-deleted, where
/// the table has such a column, or else those with a value in one that can be empty.
fn condition_hint(s: &Structure, dialect: Dialect, live: &[(ColumnRef, String)]) -> String {
    let columns = hint_columns(s, live);
    let name = |c: &str| dialect.identifier(c);
    if let Some((_, c)) = columns.iter().find(|(_, c)| c.to_ascii_lowercase().contains("deleted")) {
        return format!("{} IS NULL", name(c));
    }
    let nullable = |c: &String| s.columns.iter().find(|x| &x.name == c).is_none_or(|x| x.nullable);
    columns
        .iter()
        .find(|(_, c)| nullable(c))
        .or(columns.first())
        .map_or_else(String::new, |(_, c)| format!("{} IS NOT NULL", name(c)))
}

/// `text` with `name` in place of the characters from `start` to `end`, set
/// apart from what's beside it, and where the cursor goes after it.
fn with_name_at(text: &str, start: usize, end: usize, name: &str) -> (String, usize) {
    let byte = |at: usize| text.char_indices().nth(at).map_or(text.len(), |(i, _)| i);
    let (before, after) = (&text[..byte(start)], &text[byte(end)..]);
    let gap = if before.is_empty() || before.ends_with([' ', '\n', '(']) { "" } else { " " };
    let tail = if after.is_empty() || after.starts_with([' ', '\n', ')', ',']) { "" } else { " " };
    let cursor = before.chars().count() + gap.len() + name.chars().count();
    (format!("{before}{gap}{name}{tail}{after}"), cursor)
}

/// What a key's rules do, in words: each piece, and whether it's the table's name.
fn rules_say(
    table: Option<&str>,
    columns: &[String],
    on_delete: &str,
    on_update: &str,
) -> Vec<(String, bool)> {
    let Some(table) = table else {
        return vec![("Pick a table to see what these rules do.".to_owned(), false)];
    };
    let them = if columns.is_empty() { "its column".to_owned() } else { columns.join(" and ") };
    let default = if columns.len() > 1 { "their defaults" } else { "its default" };
    let starts_soft = table.chars().next().is_some_and(|c| "aeiouAEIOU".contains(c));
    let (a, big_a) = if starts_soft { ("an", "An") } else { ("a", "A") };
    let piece = |words: String| (words, false);
    let name = || (table.to_owned(), true);
    let rule = |rule: &str| rule.to_ascii_uppercase();
    let mut said = match rule(on_delete).as_str() {
        "CASCADE" => vec![
            piece(format!("Deleting {a} ")),
            name(),
            piece(" row also deletes the rows here that point at it.".to_owned()),
        ],
        "SET NULL" => {
            vec![piece(format!("Deleting {a} ")), name(), piece(format!(" row sets {them} to NULL here."))]
        }
        "SET DEFAULT" => {
            vec![
                piece(format!("Deleting {a} ")),
                name(),
                piece(format!(" row sets {them} to {default} here.")),
            ]
        }
        _ => vec![
            piece(format!("{big_a} ")),
            name(),
            piece(" row can't be deleted while rows here point at it.".to_owned()),
        ],
    };
    let update = match rule(on_update).as_str() {
        "CASCADE" => Some("changes it here too.".to_owned()),
        "SET NULL" => Some(format!("sets {them} to NULL here.")),
        "SET DEFAULT" => Some(format!("sets {them} to {default} here.")),
        _ => None,
    };
    if let Some(update) = update {
        said.extend([piece(" Changing the key in ".to_owned()), name(), piece(format!(" {update}"))]);
    }
    said
}

/// A check being written: a name, and an expression with the table's columns
/// a dropdown away. Its rows are checked once it's added.
#[allow(clippy::too_many_arguments)]
fn check_draft_ui(
    ui: &mut Ui,
    p: &Palette,
    f: &Fonts,
    view: &mut StructureView,
    s: &Structure,
    a: &Alter,
    staging: &Staging<'_>,
    dialect: Dialect,
    events: &mut Vec<Event>,
) {
    let table = staging.table;
    let Some(draft) = view.check_draft.as_mut() else { return };
    let live = live_columns(s, a);
    let check = alter::NewCheck {
        id: DRAFT,
        name: draft.name.trim().to_owned(),
        expression: draft.expression.clone(),
        replaces: draft.replaces.clone(),
    };
    let auto = a.check_name(&check, &table.name, s);
    let troubles = if draft.expression.trim().is_empty() {
        Vec::new()
    } else {
        let mut with = a.clone();
        with.new_checks.retain(|c| c.replaces.is_none() || c.replaces != check.replaces);
        with.dropped_checks.extend(check.replaces.clone());
        with.new_checks.push(check);
        draft_troubles(&with, dialect, staging.can, s, &alter::Change::NewCheck(DRAFT))
    };
    let empty = draft.expression.trim().is_empty();
    let ready = !empty && !troubles.iter().any(|t| t.block);
    let hint = check_hint(a, s, dialect, &live);
    let field_id = ui.make_persistent_id(("check-expression", table));
    let combo_font = egui::TextStyle::Body.resolve(ui.style());
    let insert_width = widest(ui, &combo_font, [INSERT_COLUMN].into_iter()) + combo_room(ui);
    let (mut add, mut cancel) = (false, false);
    let rect = draft_frame(ui, p, |ui| {
        let title = if draft.replaces.is_some() { "Change check" } else { "Add a check" };
        ui.label(egui::RichText::new(title).font(semibold(12.5)).color(p.fg));
        let room = ui.available_width() - DRAFT_LABEL - ui.spacing().item_spacing.x;
        draft_row(ui, p, "Name", DRAFT_CONTROL, room, |ui| {
            let name = ui.add(
                TextEdit::singleline(&mut draft.name)
                    .font(f.sql.clone())
                    .hint_text(auto.as_str())
                    .desired_width(room.min(340.0)),
            );
            ui.ctx().accesskit_node_builder(name.id, |node| node.set_label("Check name"));
        });
        draft_row(ui, p, "Expression", DRAFT_CONTROL, room, |ui| {
            let spacing = ui.spacing().item_spacing.x;
            let beside = room >= 240.0 + spacing + insert_width;
            let width = if beside { (room - spacing - insert_width).min(460.0) } else { room };
            let mut body = |ui: &mut Ui| {
                // Long ones wrap, and the box grows to show them. Enter still adds the check.
                let output = TextEdit::multiline(&mut draft.expression)
                    .id(field_id)
                    .font(f.sql.clone())
                    .hint_text(hint.as_str())
                    .desired_rows(1)
                    .desired_width(width)
                    .min_size(vec2(0.0, DRAFT_CONTROL))
                    .align(Align2::LEFT_CENTER)
                    .return_key(egui::KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                    .show(ui);
                let expression = output.response;
                ui.ctx().accesskit_node_builder(expression.id, |node| node.set_label("Expression"));
                if expression.has_focus()
                    && let Some(range) = output.cursor_range
                {
                    let (a, b) = (range.primary.index, range.secondary.index);
                    draft.cursor = Some((a.min(b).into(), a.max(b).into()));
                }
                // (A box of several lines leaves Enter alone, now that it isn't its new line.)
                if expression.has_focus()
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
                    && ready
                {
                    add = true;
                }
                // A column a click away, which goes in where the cursor was.
                let mut picked = None;
                let combo = egui::ComboBox::from_id_salt(("check-insert", table))
                    .icon(widgets::dropdown_chevron(p.muted))
                    .width(insert_width)
                    .selected_text(egui::RichText::new(INSERT_COLUMN).color(p.muted))
                    .show_ui(ui, |ui| {
                        for (_, name) in &live {
                            if ui.selectable_label(false, name).clicked() {
                                picked = Some(dialect.identifier(name));
                            }
                        }
                    });
                ui.ctx().accesskit_node_builder(combo.response.id, |node| node.set_label("Insert a column"));
                if let Some(name) = picked {
                    let chars = draft.expression.chars().count();
                    let (start, end) = draft.cursor.unwrap_or((chars, chars));
                    let (text, cursor) = with_name_at(&draft.expression, start, end, &name);
                    draft.expression = text;
                    draft.cursor = Some((cursor, cursor));
                    let mut state = TextEdit::load_state(ui.ctx(), field_id).unwrap_or_default();
                    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(cursor))));
                    TextEdit::store_state(ui.ctx(), field_id, state);
                    expression.request_focus();
                }
            };
            if beside {
                ui.horizontal_top(|ui| body(ui));
            } else {
                body(ui);
            }
            trouble_lines(ui, p, &troubles);
        });
        draft_row(ui, p, "", DRAFT_CONTROL, room, |ui| {
            ui.horizontal_wrapped(|ui| {
                let go = if draft.replaces.is_some() { "Stage change" } else { "Add check" };
                add |= widgets::button(ui, p, Kind::Primary, go, ready).clicked();
                cancel = widgets::button(ui, p, Kind::Ghost, "Cancel", true).clicked();
            });
        });
    });
    keep_in_view(ui, rect, &mut draft.height);
    if add {
        let draft = view.check_draft.take().unwrap();
        events.push(Event::Edit(Edit::AddCheck(alter::NewCheck {
            id: 0,
            name: draft.name.trim().to_owned(),
            expression: draft.expression.trim().to_owned(),
            replaces: draft.replaces,
        })));
    } else if cancel {
        view.check_draft = None;
    }
}

/// The DDL, as it is or (with changes staged) as it will read after Commit:
/// new lines green, changed ones amber, dropped ones struck through.
#[allow(clippy::too_many_arguments)]
fn ddl_pane(
    ui: &mut Ui,
    p: &Palette,
    view: &mut StructureView,
    s: &Structure,
    a: &Alter,
    table: &TableRef,
    dialect: Dialect,
    salt: u64,
    hover: &mut Option<Vec<Item>>,
    events: &mut Vec<Event>,
) {
    let is_view = s.is_view;
    // A new table has only what it will be.
    let creating = a.create.is_some();
    let after = creating || (view.after && !a.is_empty());
    let lines: Vec<(String, Mark, Vec<Item>)> = if after {
        alter::after_ddl(a, dialect, table, s)
    } else {
        s.ddl.split('\n').zip(&s.lines).map(|(t, items)| (t.to_owned(), Mark::Same, items.clone())).collect()
    };
    let text = lines.iter().map(|(t, _, _)| t.as_str()).collect::<Vec<_>>().join("\n");
    // As tall as the strip above it: its 7-point margins round the same 32-point
    // buttons (it was 8, and 6 more under it, until 2026-12-10).
    // A function's or sequence's definition header (objects.rs, `definition`) is
    // drawn the same way: change both together, as their tests check
    // (the_ddl_header_is_as_tall_as_the_strip, the_definition_header_is_as_tall_as_the_strip).
    Frame::new().inner_margin(Margin { left: 14, right: 10, top: 7, bottom: 7 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::icon_button(ui, p, Icon::Open, "Open in SQL tab")
                    .on_hover_text("Open in a new SQL tab")
                    .clicked()
                {
                    events.push(Event::Sql(text.clone()));
                }
                if widgets::icon_button(ui, p, Icon::Copy, "Copy").on_hover_text("Copy").clicked() {
                    // After Commit, what's dropped isn't there to copy.
                    let kept: Vec<&str> = lines
                        .iter()
                        .filter(|(_, m, _)| *m != Mark::Dropped)
                        .map(|(t, _, _)| t.as_str())
                        .collect();
                    ui.ctx().copy_text(kept.join("\n"));
                    events.push(Event::Copied(kept.len()));
                }
                // Only where it fits: it would run out of the panel on the left.
                let switch = [(false, "Now"), (true, "After commit")];
                let room = ui.available_width() >= widgets::segmented_width(ui, &switch);
                if !a.is_empty() && !creating && room {
                    widgets::segmented(ui, p, &mut view.after, &switch);
                }
                // The title and where the DDL comes from, in what room is left: cut
                // short rather than covered, where it comes from first. Each goes
                // once there's no room for a letter and "…".
                if ui.available_width() - 8.0 < 16.0 {
                    return;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let room = ui.available_width() - 8.0;
                    let label = if is_view { "Definition" } else { "DDL" };
                    let title = caps(ui, label, p.faint, room);
                    let (rect, response) = ui.allocate_exact_size(title.size(), Sense::hover());
                    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, label));
                    ui.painter().galley(rect.min, title, p.faint);
                    let room = ui.available_width() - 16.0;
                    if room >= 16.0 {
                        ui.add_space(8.0);
                        // As big as what the strip says of the table, "table · 8 rows".
                        let source = widgets::one_line(ui, s.source, sans(12.0), p.muted, room);
                        let (rect, response) = ui.allocate_exact_size(source.size(), Sense::hover());
                        response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, s.source));
                        ui.painter().galley(rect.min, source, p.muted);
                    }
                });
            });
        });
    });
    // The line right under the header, as the strip's is under it, and the DDL
    // right under the line.
    ui.add_space(1.0 - ui.spacing().item_spacing.y);
    let line = ui.max_rect();
    ui.painter().hline(line.x_range(), ui.cursor().top() - 0.5, Stroke::new(1.0, p.border));

    let look = fonts::look(ui.ctx());
    let dark = ui.visuals().dark_mode;
    let galley = match &view.laid_out {
        Some((laid, font, was_dark, galley))
            if *laid == text && *font == look.editor && *was_dark == dark =>
        {
            galley.clone()
        }
        _ => {
            let galley = ui.painter().layout_job(editor::highlight(&text, p, dialect, &look.editor));
            view.laid_out = Some((text.clone(), look.editor.clone(), dark, galley.clone()));
            galley
        }
    };
    ScrollArea::both().id_salt(("structure-ddl-scroll", salt)).auto_shrink([false; 2]).show(ui, |ui| {
        let digits = lines.len().max(1).to_string();
        let gutter = ui.painter().layout_no_wrap(digits, look.gutter.clone(), p.faint).size().x + 26.0;
        let size = vec2((gutter + galley.size().x + 24.0).max(ui.available_width()), galley.size().y + 22.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        let label = if is_view { "Definition" } else { "DDL" };
        // Code, not a label: egui gives a label's name as its value, which is the DDL here.
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Code, true, label));
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_value(text.clone()));
        let origin = pos2(rect.left() + gutter, rect.top() + 10.0);
        let pointer = ui.ctx().pointer_hover_pos().filter(|_| response.hovered());
        let reveal = view.reveal.take().and_then(|item| lines.iter().position(|(_, _, l)| l.contains(&item)));
        let painter = ui.painter().clone();
        let mut number = 0;
        for (i, row) in galley.rows.iter().enumerate() {
            let r = row.rect().translate(origin.to_vec2());
            let band = Rect::from_x_y_ranges(rect.x_range(), r.y_range());
            let (mark, items) = lines.get(i).map_or((Mark::Same, &[][..]), |(_, m, l)| (*m, l.as_slice()));
            if reveal == Some(i) {
                // Up or down to the line, without scrolling sideways.
                let left = Rect::from_x_y_ranges(rect.left()..=rect.left() + 1.0, band.y_range());
                ui.scroll_to_rect(left, Some(Align::Center));
            }
            if pointer.is_some_and(|at| band.contains(at)) && !items.is_empty() {
                *hover = Some(items.to_vec());
            }
            match mark {
                Mark::Added => {
                    painter.rect_filled(band, 0, p.ok_tint);
                }
                Mark::Changed => {
                    painter.rect_filled(band, 0, p.accent_tint);
                }
                Mark::Dropped => {
                    painter.rect_filled(band, 0, p.err_tint);
                }
                Mark::Same => {}
            }
            if view.lights(items) {
                painter.rect_filled(band, 0, selected(p));
            }
            let (gutter_text, color) = match mark {
                Mark::Added => ("+".to_owned(), p.ok),
                Mark::Dropped => ("−".to_owned(), p.err),
                _ => {
                    number += 1;
                    (number.to_string(), if mark == Mark::Changed { p.accent } else { p.faint })
                }
            };
            let shown = painter.layout_no_wrap(gutter_text, look.gutter.clone(), color);
            let at = pos2(origin.x - 14.0 - shown.size().x, r.center().y - shown.size().y / 2.0);
            painter.galley(at, shown, color);
            if mark == Mark::Dropped {
                painter.hline(r.x_range(), r.center().y, Stroke::new(1.0, p.err.gamma_multiply(0.7)));
            }
        }
        painter.galley(origin, galley, p.fg);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::structure::ColumnDef;

    /// Which keys pointing here need a unique key: on PostgreSQL those on its
    /// columns in any order; on MySQL those whose columns it starts with, when
    /// no other index does; never an unnamed one, nor for a plain index.
    #[test]
    fn a_unique_key_is_needed_by_the_keys_that_rely_on_it() {
        let index = |name: &str, covers: &[&str], kind: IndexKind| Index {
            name: name.into(),
            columns: covers.join(", "),
            covers: covers.iter().map(|c| (*c).to_owned()).collect(),
            unique: kind != IndexKind::Index,
            kind,
            method: None,
            definition: None,
            condition: None,
        };
        let reference = |name: Option<&str>, refers_to: &[&str]| Reference {
            name: name.map(Into::into),
            table: TableRef { schema: None, name: "result".into(), is_view: false },
            label: "result".into(),
            columns: refers_to.iter().map(|c| (*c).to_owned()).collect(),
            refers_to: refers_to.iter().map(|c| (*c).to_owned()).collect(),
            on_delete: "NO ACTION".into(),
        };
        let s = Structure {
            indexes: vec![
                index("pair", &["exam", "branch"], IndexKind::UniqueKey),
                index("note_key", &["note"], IndexKind::UniqueKey),
                index("note_exam", &["note", "exam"], IndexKind::UniqueKey),
                index("branch_idx", &["branch"], IndexKind::Index),
            ],
            referenced_by: vec![
                reference(Some("pair_fk"), &["exam", "branch"]),
                reference(Some("swapped_fk"), &["branch", "exam"]),
                reference(Some("note_fk"), &["note"]),
                reference(Some("branch_fk"), &["branch"]),
                reference(None, &["exam", "branch"]),
            ],
            ..Default::default()
        };
        let needs = |d: Dialect, i: usize| -> Vec<String> {
            needing(&s, d, &s.indexes[i]).iter().filter_map(|r| r.name.clone()).collect()
        };
        assert_eq!(needs(Dialect::Postgres, 0), ["pair_fk", "swapped_fk"]);
        assert_eq!(needs(Dialect::Mysql, 0), ["pair_fk"]);
        assert_eq!(needs(Dialect::Postgres, 1), ["note_fk"]);
        // note_exam starts with note too: MySQL keeps note_fk on it.
        assert!(needs(Dialect::Mysql, 1).is_empty());
        assert!(needs(Dialect::Postgres, 2).is_empty() && needs(Dialect::Mysql, 2).is_empty());
        assert!(needs(Dialect::Postgres, 3).is_empty() && needs(Dialect::Mysql, 3).is_empty());
        // SQLite's keys have no names: the unnamed one counts there.
        assert_eq!(needing(&s, Dialect::Sqlite, &s.indexes[0]).len(), 3);
    }

    fn fonts() -> Fonts {
        Fonts {
            text: FontId::proportional(13.0),
            sql: FontId::monospace(12.5),
            note: FontId::proportional(12.0),
            number: FontId::monospace(11.0),
            row: 24.0,
        }
    }

    /// A table with a key, a text column, an index and a foreign key, and a
    /// column being added.
    fn table() -> (Structure, Alter) {
        let column = |name: &str, type_name: &str, primary_key: bool| ColumnDef {
            name: name.into(),
            type_name: type_name.into(),
            nullable: !primary_key,
            primary_key,
            default: None,
            automatic: None,
            comment: None,
        };
        let s = Structure {
            columns: vec![column("id", "INTEGER", true), column("note", "text", false)],
            indexes: vec![Index {
                name: "notes_note_idx".into(),
                columns: "note".into(),
                covers: vec!["note".into()],
                unique: false,
                kind: IndexKind::Index,
                method: None,
                definition: None,
                condition: None,
            }],
            foreign_keys_enforced: Some(true),
            ..Default::default()
        };
        let mut a = Alter::default();
        let id = a.next_id();
        a.added.push(alter::NewColumn {
            id,
            name: "tag".into(),
            type_name: "text".into(),
            nullable: true,
            default: None,
            comment: None,
        });
        (s, a)
    }

    /// What Structure offers on each database: which columns move, whose
    /// comments can be typed, whether an index shows a method, and what the
    /// sections say under them.
    #[test]
    fn each_database_is_offered_what_it_can_do_in_structure() {
        let (p, f) = (Palette::light(), fonts());
        let (s, a) = table();
        let t = TableRef { schema: None, name: "notes".into(), is_view: false };
        let (findings, others) = (HashMap::new(), HashMap::new());
        let staging = |d| Staging {
            table: &t,
            alter: Some(&a),
            findings: &findings,
            editable: true,
            tables: &[],
            others: &others,
            can: Can::of(d),
            name_taken: false,
        };
        // Columns as # Name Type Null Default Key Comment: the comment is the seventh.
        let comment = |row: &Row| row.cells[6].edit.is_some();
        for (d, moves, comments, methods) in [
            (Dialect::Postgres, false, true, true),
            (Dialect::Mysql, true, true, true),
            (Dialect::Sqlite, true, false, false),
        ] {
            let staging = staging(d);
            let columns = rows(&p, &f, &s, &a, &staging, d, Section::Columns, true);
            assert_eq!(columns.len(), 3, "{d:?}");
            assert!(columns.iter().all(|r| r.movable == moves), "{d:?} moves");
            assert!(columns.iter().all(|r| comment(r) == comments), "{d:?} comments");
            // Read only, nothing moves.
            let read = rows(&p, &f, &s, &a, &staging, d, Section::Columns, false);
            assert!(read.iter().all(|r| !r.movable && !comment(r)), "{d:?} read only");

            let indexes = rows(&p, &f, &s, &a, &staging, d, Section::Indexes, true);
            let width = if methods { 5 } else { 4 };
            assert_eq!(indexes[0].cells.len(), width, "{d:?} index cells");
            assert_eq!(headers(Section::Indexes, d).len(), width, "{d:?} index headers");
        }

        let note = |d, section, editable| footnote(&s, &Alter::default(), section, Can::of(d), editable);
        assert_eq!(note(Dialect::Postgres, Section::Columns, true), None);
        for d in [Dialect::Mysql, Dialect::Sqlite] {
            assert_eq!(
                note(d, Section::Columns, true).as_deref(),
                Some("Drag a row, or press ⌥↑ ⌥↓ on it, to move a column.")
            );
            assert_eq!(note(d, Section::Columns, false), None);
        }
        assert_eq!(
            note(Dialect::Sqlite, Section::Indexes, true).as_deref(),
            Some("id is the table's rowid, so it needs no index of its own.")
        );
        assert!(
            note(Dialect::Sqlite, Section::ForeignKeys, true).is_some_and(|n| n.starts_with("SQLite checks"))
        );
        for d in [Dialect::Postgres, Dialect::Mysql] {
            assert_eq!(note(d, Section::Indexes, true), None);
            assert_eq!(note(d, Section::ForeignKeys, true), None);
        }
    }

    #[test]
    fn each_database_offers_its_own_types_and_index_methods() {
        assert_eq!(
            Dialect::Postgres.column_types().join(" "),
            "text varchar(255) char(2) int4 int8 int2 numeric(12,2) float4 float8 bool date timestamptz \
             timestamp time interval uuid jsonb json bytea text[]"
        );
        assert_eq!(
            Dialect::Mysql.column_types().join(" "),
            "varchar(255) char(2) text mediumtext int bigint smallint tinyint(1) decimal(12,2) double float \
             date datetime timestamp time json blob"
        );
        assert_eq!(
            Dialect::Sqlite.column_types().join(" "),
            "TEXT INTEGER REAL NUMERIC BLOB DATE DATETIME BOOLEAN JSON"
        );
        assert_eq!(
            [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite].map(new_column_type),
            ["text", "varchar(255)", "TEXT"]
        );
        assert_eq!(Dialect::Postgres.index_methods(), ["btree", "hash", "gin", "gist", "brin"]);
        assert_eq!(Dialect::Mysql.index_methods(), ["BTREE", "HASH"]);
        assert!(Dialect::Sqlite.index_methods().is_empty());
        assert_eq!(
            [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite].map(Dialect::usual_index_method),
            ["btree", "BTREE", "btree"]
        );
    }
}
