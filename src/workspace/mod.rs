//! The workspace a data window shows: the connection's tables on the left,
//! and tabs on the right. A table tab shows a table's rows in the data grid;
//! a query tab holds a SQL editor. A status bar shows how the tab in front is
//! doing (rows cached, fetch times, frame time).
//!
//! Double-clicking a table (or Enter on it) opens it in a tab of its own, or
//! brings its tab forward when it's already open; a single click only selects
//! it. Each table tab keeps its own scroll position, column widths and
//! selection, and its own sort and page: clicking a header sorts by it, and
//! the pager in the status bar moves through the table a page at a time.
//!
//! Edits made in the grid are staged in one [`ChangeSet`] for the whole
//! window, across tables, until they're committed in one transaction or
//! discarded; closing a table's tab keeps them.
//!
//! All of a window's queries run on one dedicated connection, so
//! transactions and settings carry from one run to the next.
//!
//! A query tab's AI panel asks its questions through the workspace, which
//! runs EXPLAIN and the impact counts (read-only, see [`check`]), reads the
//! schema the AI is told, and sends the conversation to the provider.

mod ai_panel;
mod changes;
mod diagram;
mod editing;
mod export;
mod filters;
mod history_tab;
mod import;
mod menu_items;
mod new_table;
mod objects;
mod pages;
mod query;
mod row_panel;
mod structure;
mod table_menu;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use egui::text::LayoutJob;
use egui::{
    Align, Align2, Area, CentralPanel, Color32, ComboBox, Frame, Id, Key, KeyboardShortcut, Layout, Margin,
    Modal, Modifiers, Order, Panel, Popup, PopupCloseBehavior, RichText, ScrollArea, Sense, Spinner,
    TextEdit, TextFormat, Ui, ViewportId, WidgetInfo, pos2, vec2,
};
use tokio::runtime::Handle;
use uuid::Uuid;

pub use changes::{CellEdit, ChangeSet, NewCell};
use changes::{Change, RowKey};
pub use diagram::DiagramShown;
use editing::{ColumnMeta, History, PointingMap, Sheet, grid_source};
pub use pages::{CacheStats, MAX_PAGES, PAGE_ROWS};

use crate::ai::chat::{self, AiMessage, Effect, Impact, Message};
use crate::ai::provider::{Provider, Reply, Turn};
use crate::ai::{self, prompt};
use crate::db::alter::{self, Finding, Level, Plan as SchemaPlan, Probe};
use crate::db::browse::{self, Column, Dialect, Row, Shape, TableInfo, TableRef};
use crate::db::can::Can;
use crate::db::check::{self, Plan};
use crate::db::clause::{self, RowsView};
use crate::db::query::{Console, Outcome, QueryError};
use crate::db::stop::Stop;
use crate::db::structure::Structure;
use crate::db::tables::TableAction;
use crate::db::values::{self, ValueWarning};
use crate::db::{Failure, ReadOnly, Session, write};
use crate::editor::{Link, SchemaIndex};
use crate::grid::{self, Cell, ColumnSpec, GridSource, GridState, Placeholder, RowMark, RowState, thousands};
use crate::last_session::{self, SavedTab};
use crate::model::{ConnectionConfig, Driver, Environment};
use crate::settings::{self, RowLimit};
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, Icon, InputOpts, Kind};
use filters::{BarAction, BarError, FilterBar, FilterColumn, Written};
use pages::{PageCache, Showing};
pub use query::AI_PANEL;
use query::{AiAsk, Planned, QueryTab, limit_label};
use table_menu::{Pick, Rows, TableDialog};

/// The most of the schema the AI is told, in characters (about 15,000
/// tokens); past it, tables are only named.
const SCHEMA_BUDGET: usize = 60_000;
/// The most a filter's question is told of where its table's keys point.
const REFERENCES_BUDGET: usize = 20_000;

/// How long new rows can take before the old ones dim: any sooner, and a quick
/// answer would only make the grid blink.
const DIM_AFTER: Duration = Duration::from_millis(150);
/// Whether the status bar says how long the last frame took to build. It's for
/// chasing a slowdown, not for everyday use, so it's off in every build.
const SHOW_FRAME_TIME: bool = false;

pub const NEW_CONNECTION: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
pub const SHOW_LIBRARY: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::K);
pub const NEW_WINDOW: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::N);
/// The table's next and previous pages.
pub const NEXT_PAGE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::CloseBracket);
pub const PREVIOUS_PAGE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::OpenBracket);
/// Opens and closes a table tab's Filters panel.
pub const FILTERS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
/// Stops what the tab in front is waiting for.
pub const STOP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Period);
/// Closes the tab in front, and the window once no tab is open.
pub const CLOSE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::W);
/// Full screen on Windows and Linux; macOS has its own, in its View menu.
pub const FULL_SCREEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F11);
/// Closes the window, with all its tabs.
pub const CLOSE_WINDOW: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::W);
/// Reads the table in front and the tables list again.
pub const REFRESH: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::R);
/// The next and previous tabs: the keys Chrome uses on each system, as Ctrl+Alt+arrows
/// can belong to the desktop on Windows and Linux.
pub const NEXT_TAB: KeyboardShortcut = if cfg!(target_os = "macos") {
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::ALT), Key::ArrowRight)
} else {
    KeyboardShortcut::new(Modifiers::COMMAND, Key::PageDown)
};
pub const PREVIOUS_TAB: KeyboardShortcut = if cfg!(target_os = "macos") {
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::ALT), Key::ArrowLeft)
} else {
    KeyboardShortcut::new(Modifiers::COMMAND, Key::PageUp)
};
/// The tab at each place, from the first.
pub const GO_TO_TAB: [KeyboardShortcut; 9] = [
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num1),
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num2),
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num3),
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num4),
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num5),
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num6),
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num7),
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num8),
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Num9),
];
pub const COMMIT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
pub const PREVIEW_SQL: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::P);
pub const DISCARD: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Backspace);
pub const NEW_QUERY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::T);
/// The History tab (QRY-15): ⌘Y on macOS, as Safari's History; Ctrl+H
/// elsewhere, as browsers' History there, since Ctrl+Y is often Redo.
pub const HISTORY: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND, if cfg!(target_os = "macos") { Key::Y } else { Key::H });
pub const SETTINGS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma);
/// Goes round a table tab's views: its rows, its structure and its diagram,
/// or a view's rows and structure (D for DDL).
pub const STRUCTURE: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::D);
/// Puts the structure view's DDL panel away and brings it back, as ⌥⌘B does
/// VS Code's right-hand panel.
pub const DDL_PANEL: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::ALT), Key::B);
/// Exports the tab in front, or the table picked in the list (proposal 22).
pub const EXPORT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::E);
/// Imports a file into the table in front or picked, or a new one (WS-13).
pub const IMPORT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::I);

/// What the workspace asks of the window around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Bring the Connections window forward.
    ShowLibrary,
    /// The same, with a new connection's form.
    NewConnection,
    /// Open another window on this connection, with its own session.
    NewWindow,
    /// Bring forward a window on this connection's database of that name,
    /// opening one if need be; this window stays on its own.
    OpenDatabase(String),
    /// Bring the Settings window forward, opening it if need be.
    Settings,
    /// The same, at its AI section.
    AiSettings,
    /// Save how SQL runs (`settings::running`): the row limit for new query
    /// tabs, or whether to ask before writes on Staging and Prod.
    SaveSettings,
    Close,
}

enum Loadable<T> {
    Loading,
    Ready(T),
    Failed(Failure),
}

enum Msg {
    Tables(Result<Vec<TableInfo>, Failure>),
    /// The server's databases, for the toolbar's list.
    Databases(Result<Vec<String>, Failure>),
    /// The functions, procedures and sequences for the list (WS-1).
    Objects(Result<Vec<crate::db::routines::Object>, Failure>),
    /// A function, procedure or sequence, read for its tab.
    ObjectRead {
        generation: u64,
        result: Result<objects::Detail, Failure>,
    },
    /// One read for a menu item on it in the list.
    ObjectFor {
        object: crate::db::routines::Object,
        then: objects::Then,
        result: Result<objects::Detail, Failure>,
    },
    /// A table and the tables around it, read for a table tab's diagram.
    Diagram {
        generation: u64,
        table: TableRef,
        result: Result<crate::db::diagram::Neighbourhood, Failure>,
    },
    /// The server couldn't be told to stop. `tab` is the query tab, if it was one.
    StopFailed {
        tab: Option<u64>,
        failure: Failure,
    },
    Shape {
        generation: u64,
        result: Result<Shape, Failure>,
    },
    /// What the AI wrote for rows described in the Filters panel.
    FilterWritten {
        generation: u64,
        ask: u64,
        result: Result<Written, String>,
        warning: Option<ValueWarning>,
    },
    /// How many rows a filter leaves; `None` when counting took too long.
    FilterCounted {
        generation: u64,
        filter: String,
        result: Result<Option<u64>, Failure>,
    },
    Recounted {
        generation: u64,
        /// What was counted: empty for the whole table.
        filter: String,
        result: Result<Option<u64>, Failure>,
    },
    Page {
        generation: u64,
        /// Which of the tab's fetches this answers.
        fetch: u64,
        page: u64,
        elapsed: Duration,
        result: Result<Vec<Row>, Failure>,
    },
    Committed {
        result: Result<(), write::CommitFailure>,
        cells: usize,
        tables: usize,
        elapsed: Duration,
        /// Each table's schema plan, to tell what landed when MySQL stops part-way.
        schema: Vec<(TableRef, SchemaPlan)>,
        /// The tables renamed, emptied or deleted, after the schema plans.
        actions: Vec<changes::Staged>,
    },
    /// A table's rows, counted read-only for the table menu's dialog (SQLite).
    Counted {
        table: TableRef,
        result: Result<u64, Failure>,
    },
    /// A staged schema change's rows, checked read-only.
    Probed {
        table: TableRef,
        probe: Probe,
        finding: Finding,
    },
    /// A query tab's run started one of its statements.
    StepStarted {
        tab: u64,
        run: u64,
        index: usize,
    },
    StepDone {
        tab: u64,
        run: u64,
        index: usize,
        result: Result<Outcome, QueryError>,
    },
    /// Runs read for a History tab (QRY-15).
    HistoryRead {
        generation: u64,
        filter: crate::history::Filter,
        version: u64,
        offset: usize,
        result: Result<(Vec<crate::history::Run>, (i64, i64)), String>,
    },
    Columns {
        label: String,
        result: Result<Vec<Column>, Failure>,
    },
    /// A table's foreign keys, both ways, for autocomplete's joins.
    Links {
        table: TableRef,
        structure: Box<Structure>,
    },
    Structure {
        generation: u64,
        result: Result<Structure, Failure>,
    },
    /// Another table's structure: a new foreign key is to point at it.
    Other {
        table: TableRef,
        result: Result<Structure, Failure>,
    },
    /// Rows pointing at a row staged for deletion, counted read-only.
    Pointing {
        table: TableRef,
        key: RowKey,
        index: usize,
        result: Result<u64, Failure>,
    },
    /// A long value, read whole for the larger editor.
    FullValue {
        generation: u64,
        key: RowKey,
        col: usize,
        result: Result<(u64, Option<String>), Failure>,
    },
    /// A long value, read whole to copy from the row panel.
    Copied {
        result: Result<(u64, Option<String>), Failure>,
    },
    /// EXPLAIN ran (or couldn't) for a question in a query tab's AI thread.
    AiExplained {
        tab: u64,
        /// The request it's from; others' are dropped, as after Stop.
        task: tokio::task::Id,
        result: Result<Plan, Failure>,
    },
    /// The AI answered a question (or the request failed).
    AiReplied {
        tab: u64,
        task: tokio::task::Id,
        message: usize,
        /// The question as sent, with its SQL and plan.
        sent: String,
        /// The schema read for the thread, when this question read it.
        schema: Option<ai_panel::SavedSchema>,
        model: String,
        provider: Provider,
        result: Result<Reply, String>,
    },
    /// The rows a card's change would touch, counted read-only.
    AiCounted {
        tab: u64,
        generation: u64,
        message: usize,
        card: usize,
        result: Result<u64, Failure>,
    },
    /// The columns of a table the export dialog was opened on, which isn't open.
    ExportShape {
        table: TableRef,
        result: Result<Shape, Failure>,
    },
    /// The first rows the export dialog previews.
    ExportPreview {
        ask: u64,
        result: Result<Vec<Vec<Option<String>>>, Failure>,
    },
    /// An export has written this many rows.
    ExportProgress {
        job: u64,
        rows: u64,
    },
    /// An export is done: the rows written, and the text, for the clipboard.
    Exported {
        job: u64,
        result: Result<(u64, Option<String>), Failure>,
    },
    /// The file to import, read.
    ImportRead {
        ask: u64,
        result: Result<Arc<import::FileRead>, String>,
    },
    /// Its rows, as the file step says to read them.
    ImportParsed {
        ask: u64,
        result: Result<Arc<import::Parsed>, String>,
    },
    /// Every row, checked against where it goes.
    ImportChecked {
        ask: u64,
        result: Result<Arc<import::Checked>, String>,
    },
    /// An import has written this many rows.
    ImportProgress {
        rows: u64,
    },
    Imported {
        result: Result<u64, crate::db::import::Refused>,
    },
    /// Whether a new connection got through, tried once one failed (CONN-15).
    Reached(bool),
}

/// How long something in front waits on the server before it's asked whether
/// the server's there at all (CONN-15).
const ASK_AFTER_WAITING: Duration = Duration::from_secs(1);

/// Why Commit waits while the server's out of reach.
const LOST_COMMIT: &str = "The connection's lost: Commit waits until it's back";

/// Whether the window's server can be reached (CONN-15; design/reconnect.html, C).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reach {
    Fine,
    /// Something failed as a lost connection does: a new connection is being
    /// tried before anything's said, as one usually gets through.
    Asking,
    /// It can't be reached: the toolbar says so, and tries again at `next`;
    /// `tries` have failed since it was first found out.
    Lost {
        tries: usize,
        next: Instant,
        asking: bool,
    },
}

/// How long it waits before trying again, by tries so far: 1, 2, 5 and 10 s,
/// then every 30.
fn retry_after(tries: usize) -> Duration {
    const WAITS: [u64; 4] = [1, 2, 5, 10];
    Duration::from_secs(WAITS.get(tries).copied().unwrap_or(30))
}

/// Where a new connection's answer leaves it: back, or lost and waiting
/// longer each time. An answer that comes once it's back already changes nothing.
fn after_answer(reach: Reach, got_through: bool, now: Instant) -> Reach {
    match (reach, got_through) {
        (Reach::Fine, _) | (_, true) => Reach::Fine,
        (Reach::Asking, false) => Reach::Lost { tries: 0, next: now + retry_after(0), asking: false },
        (Reach::Lost { tries, .. }, false) => {
            Reach::Lost { tries: tries + 1, next: now + retry_after(tries + 1), asking: false }
        }
    }
}

impl Msg {
    /// Whether it carries a failure of the connection itself.
    fn broken(&self) -> bool {
        fn of<T>(result: &Result<T, Failure>) -> bool {
            matches!(result, Err(f) if f.broken)
        }
        match self {
            Msg::Tables(result) => of(result),
            Msg::Databases(result) => of(result),
            Msg::Objects(result) => of(result),
            Msg::ObjectRead { result, .. } | Msg::ObjectFor { result, .. } => of(result),
            Msg::Diagram { result, .. } => of(result),
            Msg::StopFailed { failure, .. } => failure.broken,
            Msg::Shape { result, .. } | Msg::ExportShape { result, .. } => of(result),
            Msg::FilterCounted { result, .. } | Msg::Recounted { result, .. } => of(result),
            Msg::Page { result, .. } => of(result),
            Msg::Committed { result, .. } => matches!(result, Err(f) if f.failure.broken),
            Msg::Counted { result, .. } | Msg::Pointing { result, .. } | Msg::AiCounted { result, .. } => {
                of(result)
            }
            Msg::StepDone { result, .. } => matches!(result, Err(e) if e.failure.broken),
            Msg::Columns { result, .. } => of(result),
            Msg::Structure { result, .. } | Msg::Other { result, .. } => of(result),
            Msg::FullValue { result, .. } | Msg::Copied { result } | Msg::Exported { result, .. } => {
                of(result)
            }
            Msg::AiExplained { result, .. } => of(result),
            Msg::ExportPreview { result, .. } => of(result),
            _ => false,
        }
    }

    /// Whether it carries an answer from the server, so it can be reached.
    fn answered(&self) -> bool {
        match self {
            Msg::Tables(result) => result.is_ok(),
            Msg::Page { result, .. } => result.is_ok(),
            Msg::Shape { result, .. } => result.is_ok(),
            Msg::Structure { result, .. } => result.is_ok(),
            Msg::StepDone { result, .. } => result.is_ok(),
            Msg::Committed { result, .. } => result.is_ok(),
            _ => false,
        }
    }
}

/// A tab in the main area: a table's rows, or a query. A window holds a
/// handful, so the variants' sizes don't matter.
#[allow(clippy::large_enum_variant)]
enum Tab {
    Table(OpenTable),
    Query(QueryTab),
    /// A function, procedure or sequence (WS-1).
    Object(objects::ObjectTab),
    /// A table that doesn't exist yet (2026-12-12).
    NewTable(new_table::NewTableTab),
    /// What ran on this connection (QRY-15): one a window.
    History(history_tab::HistoryTab),
}

/// Which tab: table tabs are numbered by their opening, query tabs on their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabId {
    Table(u64),
    Query(u64),
    /// Numbered with the table tabs.
    Object(u64),
    /// Numbered with the table tabs.
    NewTable(u64),
    /// Numbered with the table tabs.
    History(u64),
}

impl Tab {
    fn id(&self) -> TabId {
        match self {
            Tab::Table(open) => TabId::Table(open.generation),
            Tab::Query(query) => TabId::Query(query.id),
            Tab::Object(o) => TabId::Object(o.generation),
            Tab::NewTable(new) => TabId::NewTable(new.generation),
            Tab::History(h) => TabId::History(h.generation),
        }
    }

    /// What the tab says: a table's or function's name alone, without its
    /// schema (asked for 2026-11-13).
    fn title(&self) -> &str {
        match self {
            Tab::Table(open) => &open.info.table.name,
            Tab::Query(query) => &query.title,
            Tab::Object(o) => &o.title,
            Tab::NewTable(new) if new.title.is_empty() => "New table",
            Tab::NewTable(new) => &new.title,
            Tab::History(_) => "History",
        }
    }
}

fn table_mut(tabs: &mut [Tab], generation: u64) -> Option<&mut OpenTable> {
    tabs.iter_mut().find_map(|tab| match tab {
        Tab::Table(open) if open.generation == generation => Some(open),
        _ => None,
    })
}

fn query_mut(tabs: &mut [Tab], id: u64) -> Option<&mut QueryTab> {
    tabs.iter_mut().find_map(|tab| match tab {
        Tab::Query(query) if query.id == id => Some(query),
        _ => None,
    })
}

/// A question the workspace is waiting on an answer to.
#[derive(Clone, PartialEq, Eq)]
enum Confirm {
    /// Committing on a Staging or Prod connection.
    Commit,
    Discard,
    /// Running statements of which some write, on a Staging or Prod connection.
    RunWrite {
        tab: u64,
        plan: Vec<Planned>,
    },
    /// Closing a new table's tab, with work in it: the draft goes with it.
    DropNewTable(u64),
}

/// What a table tab shows: its rows, its structure (WS-9), or its diagram
/// (WS-16), which a view hasn't.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableView {
    Data,
    Structure,
    Diagram,
}

struct OpenTable {
    info: TableInfo,
    /// Distinguishes this opening from others, so answers reach the right
    /// tab and those for a closed one are dropped.
    generation: u64,
    view: TableView,
    /// Read the first time the structure is shown.
    structure: Option<Loadable<Arc<Structure>>>,
    structure_view: structure::StructureView,
    /// Read the first time it's shown, and then the table put in its middle.
    diagram: diagram::DiagramView,
    shape: Loadable<Shape>,
    columns: Vec<ColumnSpec>,
    /// The sort and page on screen, whose rows are in `cache`.
    showing: Showing,
    cache: PageCache,
    /// Which of the tab's fetches `cache` is filled by; others' answers are dropped.
    fetch: u64,
    /// The fetches so far, to number the next.
    fetches: u64,
    /// Another sort or page asked for, whose rows are on their way.
    awaited: Option<Awaited>,
    /// What the pager's page box holds while it's being typed in.
    page_box: String,
    /// The SQL bar and the Filters panel.
    bar: FilterBar,
    /// The whole table's rows and whether that's exact, while a filter's on:
    /// the shape's are then those the filter leaves.
    whole: Option<(u64, bool)>,
    /// The count of a filter's rows, under way. It can outlast the rows' fetch.
    counting: Option<StopOnDrop>,
    /// A count that came before the rows it's for.
    early_count: Option<(String, u64)>,
    grid: GridState,
    /// The row with the grid's cursor, beside the grid (WS-1).
    row_panel: row_panel::RowPanel,
    /// A foreign key followed here from another tab's row panel: its filter,
    /// and the column for the cursor, run once the columns are known.
    follow: Option<(String, String)>,
    /// The cell to put the cursor on once the followed row is here.
    pick: Option<Cell>,
    opened: Instant,
    stats: GridStats,
    /// Reopened at launch behind the tab in front: it reads nothing until
    /// it's first shown (WIN-8).
    asleep: bool,
    /// The filter and sort it ran when the app last quit, run once its columns
    /// are known, as ↩ in the bar runs them, and so checked as they are (AI-11).
    reapply: Option<RowsView>,
}

impl OpenTable {
    /// Whether something is being typed in: a cell, a value in the row panel,
    /// or (with `builders`) one of Structure's builders.
    fn typing(&self, builders: bool) -> bool {
        let structure =
            if builders { self.structure_view.is_editing() } else { self.structure_view.editing_cell() };
        self.grid.is_editing() || self.row_panel.is_editing() || structure
    }

    /// The table on show: the tab's own, or the one in the middle of its diagram.
    fn shown_table(&self) -> &TableRef {
        match self.view {
            TableView::Diagram => &self.diagram.middle().table,
            TableView::Data | TableView::Structure => &self.info.table,
        }
    }
}

/// Rows asked for and not here yet. What's on screen stays until they come, so
/// a click never blanks the grid; if they fail, it's still there.
struct Awaited {
    /// A refresh: the selection and scroll stay when the rows come.
    keep_place: bool,
    showing: Showing,
    cache: PageCache,
    fetch: u64,
    since: Instant,
    stop: StopOnDrop,
}

/// Stops a fetch once nobody's waiting for it, however that comes about: a
/// newer sort, the tab closing. Otherwise it would run on, holding a connection.
struct StopOnDrop {
    stop: Option<Stop>,
    runtime: Handle,
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            self.runtime.spawn(async move {
                let _ = stop.ask().await;
            });
        }
    }
}

impl OpenTable {
    /// The sort and page last asked for, whether or not they've arrived.
    fn asked(&self) -> &Showing {
        self.awaited.as_ref().map_or(&self.showing, |awaited| &awaited.showing)
    }

    /// For when the table's rows have changed: fetched again as they're shown.
    fn forget_rows(&mut self) {
        self.fetches += 1;
        self.fetch = self.fetches;
        self.cache = PageCache::for_limit(self.showing.limit);
        self.awaited = None;
    }

    /// Puts rows that have arrived on screen.
    fn receive(&mut self, awaited: Awaited) {
        let mut cache = awaited.cache;
        let keep_place = awaited.keep_place;
        let same_rows =
            awaited.showing.view == self.showing.view && awaited.showing.limit == self.showing.limit;
        self.filter_totals(&awaited.showing.view.filter);
        let old = std::mem::take(&mut self.cache);
        // Refreshed: the other pages are out of date too, and nothing should move.
        if same_rows && !keep_place {
            cache.absorb(old);
        }
        self.cache = cache;
        self.fetch = awaited.fetch;
        self.showing = awaited.showing;
        if !keep_place {
            self.grid.back_to_top();
        }
    }

    /// The rows to count by, as the filter goes from what's on screen to `next`.
    fn filter_totals(&mut self, next: &str) {
        let Loadable::Ready(shape) = &mut self.shape else { return };
        if next == self.showing.view.filter {
            return;
        }
        if self.showing.view.filter.is_empty() {
            self.whole = Some((shape.rows, shape.rows_exact));
        }
        if next.is_empty() {
            if let Some((rows, exact)) = self.whole.take() {
                shape.rows = rows;
                shape.rows_exact = exact;
            }
        } else {
            // Not known yet: what's fetched says what it can, and the count says the rest.
            shape.rows = 0;
            shape.rows_exact = false;
        }
    }

    /// A filter's rows have been counted.
    fn counted(&mut self, rows: u64) {
        let Loadable::Ready(shape) = &mut self.shape else { return };
        shape.rows = rows;
        shape.rows_exact = true;
        let last = self.showing.pages(rows) - 1;
        if self.showing.page > last {
            self.showing.page = last;
            self.grid.back_to_top();
        }
    }

    /// A table's columns for the Filters panel.
    fn filter_columns(&self, can: Can) -> Vec<FilterColumn> {
        let Loadable::Ready(shape) = &self.shape else { return Vec::new() };
        let meta = match &self.structure {
            Some(Loadable::Ready(s)) => editing::column_meta(shape, s, can),
            _ => Vec::new(),
        };
        shape
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| FilterColumn::new(c, meta.get(i).map(|m| m.nullable)))
            .collect()
    }

    /// A count that took too long is only the server's estimate, which can be
    /// well out; what a fetch brings back corrects it.
    fn correct_estimate(&mut self, page: u64, rows: u64) {
        let page_rows = self.cache.page_rows();
        let Loadable::Ready(shape) = &mut self.shape else { return };
        if !shape.rows_exact {
            shape.rows = self.showing.corrected_total(shape.rows, page, rows, page_rows);
            self.showing.page = self.showing.page.min(self.showing.pages(shape.rows) - 1);
        }
    }
}

/// A page of a table to fetch, and where the answer goes.
struct PageFetch {
    session: Session,
    reader: ReadOnly,
    tx: Sender<Msg>,
    ctx: egui::Context,
    viewport: ViewportId,
    table: TableRef,
    shape: Shape,
    view: RowsView,
    generation: u64,
    fetch: u64,
    /// For a fetch someone's waiting on. Scrolling's are over too soon to stop.
    stop: Option<Stop>,
}

impl PageFetch {
    fn start(self, runtime: &Handle, page: u64, rows: u64) {
        runtime.spawn(async move {
            let started = Instant::now();
            let stop = self.stop.as_ref();
            let (table, shape, offset) = (&self.table, &self.shape, page * rows);
            let result = if self.view.is_plain() {
                browse::page(&self.session, table, shape, offset, rows, stop).await
            } else {
                browse::filtered_page(&self.reader, table, shape, &self.view, offset, rows, stop).await
            };
            let (generation, fetch, elapsed) = (self.generation, self.fetch, started.elapsed());
            let _ = self.tx.send(Msg::Page { generation, fetch, page, elapsed, result });
            self.ctx.request_repaint_of(self.viewport);
        });
    }
}

/// What the status bar and tests read about a table tab's grid.
#[derive(Clone, Debug, Default)]
pub struct GridStats {
    pub rows: u64,
    pub visible: Range<u64>,
    pub cache: CacheStats,
    /// The table's rows on the page shown.
    pub window: Range<u64>,
    /// Which page is shown, from 0, and of how many.
    pub page: u64,
    pub pages: u64,
    /// Whether another sort or page has been asked for and hasn't come yet.
    pub waiting: bool,
    pub first_page: Option<Duration>,
    pub last_page: Option<Duration>,
}

/// A number for a tab's state between frames (its panels' sizes, its scroll, its
/// editor's cursor), unique across every window. Numbered window by window, two
/// windows' first tabs shared all that, and a redraw of one undid a selection
/// made in the other (until 2026-12-10).
pub(crate) fn next_tab_key() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub struct Workspace {
    pub connection: Uuid,
    /// The window this workspace lives in; background work repaints just it.
    viewport: ViewportId,
    name: String,
    driver: Driver,
    environment: Environment,
    /// The database this window is on, after the connection's name in the
    /// toolbar; None for SQLite, whose file is its database.
    database: Option<String>,
    /// The server's databases, read each time the toolbar's list opens.
    databases: Loadable<Vec<String>>,
    /// What's typed in that list's search box.
    database_search: String,
    /// The list's search box takes the keys once it's there.
    focus_database_search: bool,
    /// The list arrived: the menu measures itself again for its names.
    resize_databases: bool,
    /// The schema the tables list shows and a query looks in first, on
    /// PostgreSQL with more than one (WS-18); None otherwise.
    picked_schema: Option<String>,
    /// The one a window starts on: public, or else the first by name.
    home_schema: Option<String>,
    /// One to start on instead, from the window this one was opened from.
    wanted_schema: Option<String>,
    /// What's typed in the schema list's search box.
    schema_search: String,
    focus_schema_search: bool,
    session: Session,
    /// All the Filters panel runs goes through this (AI-11).
    reader: ReadOnly,
    runtime: Handle,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    tables: Loadable<Vec<TableInfo>>,
    /// Functions, procedures and sequences, listed after the tables and views (WS-1).
    objects: Loadable<Vec<crate::db::routines::Object>>,
    filter: String,
    /// The table picked in the list on the left.
    selected: Option<TableRef>,
    /// The function, procedure or sequence picked there instead.
    picked: Option<crate::db::routines::Object>,
    /// Open tabs, in the order they were opened.
    tabs: Vec<Tab>,
    /// Tabs to reopen once the tables and objects lists are here, and which
    /// goes in front (WIN-8).
    reopening: Option<(Vec<SavedTab>, Option<usize>)>,
    /// The tab in front, if any is open.
    active: Option<TabId>,
    /// Scroll the tab in front into view in the tab bar, once.
    reveal_tab: bool,
    message: Option<(String, Instant)>,
    /// How long the last frame's workspace UI took to build.
    frame_time: Option<Duration>,
    changes: ChangeSet,
    show_sql: bool,
    committing: bool,
    /// What the commit under way ran, as Preview SQL listed it, for history (QRY-15).
    commit_kept: Option<String>,
    /// What the import under way runs, and the line about it, for history.
    import_kept: Option<(String, String)>,
    /// The query tab last in front: where History's Insert puts a run.
    last_query: Option<u64>,
    /// Why the last commit failed; cleared by the next commit or discard.
    commit_error: Option<Failure>,
    confirm: Option<Confirm>,
    queries_opened: u64,
    /// Table and column names for autocomplete.
    schema: SchemaIndex,
    /// Tables whose columns have been asked for, so each is fetched once.
    columns_asked: HashSet<String>,
    /// The connection this window's queries run on, taken on the first run.
    console: Arc<tokio::sync::Mutex<Option<Console>>>,
    /// Whether the server can be reached (CONN-15).
    reach: Reach,
    /// Since when the tab in front has waited on the server, and whether it's
    /// been asked if the server's there.
    waited: Option<(Instant, bool)>,
    /// Stop was clicked in a waiting note, drawn while the tab is borrowed.
    stop_clicked: bool,
    /// Likewise, Clear the filter in the no-rows note.
    clear_filter_clicked: bool,
    /// The "Don't ask again" box in the write confirmation.
    dont_ask: bool,
    /// How SQL runs changed here; ask the window to save it.
    save_settings: bool,
    /// The AI panel asked for Settings → AI.
    open_ai_settings: bool,
    /// Headings in the tables list that are folded.
    folded: HashSet<Group>,
    /// Staged changes before each change, for undo and redo.
    history: History,
    /// Rows pointing at rows staged for deletion, by table and key.
    pointing: PointingMap,
    /// The larger editor, when it's open.
    sheet: Option<Sheet>,
    /// What the read-only checks of staged schema changes found; `None` while
    /// one runs.
    probes: HashMap<(TableRef, Probe), Option<Finding>>,
    /// Other tables' structures, read for a new foreign key to point at;
    /// `None` while one is read.
    others: HashMap<TableRef, Option<Arc<Structure>>>,
    /// The rename, truncate or delete dialog, while one is open (WS-11).
    table_dialog: Option<TableDialog>,
    /// Rows counted for that dialog, by table.
    counts: HashMap<TableRef, Rows>,
    /// The export dialog, while it's open (proposal 22).
    export: Option<export::ExportDialog>,
    /// The format and its choices the last export used.
    export_options: crate::export::Options,
    /// Previews the export dialog has asked for, to number the next.
    export_asks: u64,
    /// Where the next Save… goes without asking: for tests.
    export_to: Option<std::path::PathBuf>,
    /// The folder the last export went to, where the next starts.
    export_dir: Option<std::path::PathBuf>,
    /// Exports under way.
    jobs: Vec<export::Job>,
    jobs_started: u64,
    /// The last file exported, for the status bar.
    exported: Option<export::Done>,
    /// The import dialog, while it's open (WS-13).
    import: Option<import::ImportDialog>,
    /// What the import dialog has asked for, to number the next.
    import_asks: u64,
    /// The file the next import reads without asking: for tests.
    import_from: Option<std::path::PathBuf>,
    /// Whether the row panel was last left open, which a new table tab follows.
    row_panel_open: bool,
}

/// A heading in the tables list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Group {
    Tables,
    Views,
    Functions,
    Procedures,
    Sequences,
}

impl Workspace {
    pub fn new(
        config: &ConnectionConfig,
        session: Session,
        runtime: Handle,
        ctx: &egui::Context,
        viewport: ViewportId,
    ) -> Self {
        let (tx, rx) = channel();
        let reader = {
            let _on_the_runtime = runtime.enter();
            session.read_only()
        };
        let ws = Self {
            connection: config.id,
            viewport,
            name: config.name.clone(),
            driver: config.driver,
            environment: config.environment,
            database: config.server_database().map(str::to_owned),
            databases: Loadable::Loading,
            database_search: String::new(),
            focus_database_search: false,
            resize_databases: false,
            picked_schema: None,
            home_schema: None,
            wanted_schema: None,
            schema_search: String::new(),
            focus_schema_search: false,
            session,
            reader,
            runtime,
            tx,
            rx,
            tables: Loadable::Loading,
            objects: Loadable::Loading,
            picked: None,
            filter: String::new(),
            selected: None,
            tabs: Vec::new(),
            active: None,
            reveal_tab: false,
            message: None,
            frame_time: None,
            changes: ChangeSet::default(),
            show_sql: false,
            committing: false,
            commit_kept: None,
            import_kept: None,
            last_query: None,
            commit_error: None,
            confirm: None,
            queries_opened: 0,
            reopening: None,
            schema: SchemaIndex::default(),
            columns_asked: HashSet::new(),
            console: Arc::default(),
            reach: Reach::Fine,
            waited: None,
            stop_clicked: false,
            clear_filter_clicked: false,
            dont_ask: false,
            save_settings: false,
            open_ai_settings: false,
            folded: HashSet::new(),
            history: History::default(),
            pointing: PointingMap::new(),
            sheet: None,
            probes: HashMap::new(),
            others: HashMap::new(),
            table_dialog: None,
            counts: HashMap::new(),
            export: None,
            export_options: crate::export::Options::default(),
            export_asks: 0,
            export_to: None,
            export_dir: None,
            jobs: Vec::new(),
            jobs_started: 0,
            exported: None,
            import: None,
            import_asks: 0,
            import_from: None,
            row_panel_open: false,
        };
        ws.load_tables(ctx);
        ws
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The grid of the table tab in front; empty when a query tab is, or none.
    pub fn stats(&self) -> GridStats {
        self.active_table().map(|open| open.stats.clone()).unwrap_or_default()
    }

    /// Edits staged in this window and not yet committed, across all tables.
    pub fn staged_edits(&self) -> usize {
        self.changes.count()
    }

    /// Staged edits in the table with this label.
    pub fn staged_in(&self, label: &str) -> usize {
        let Loadable::Ready(list) = &self.tables else { return 0 };
        list.iter().find(|t| t.label == label).map_or(0, |t| self.changes.count_in(&t.table))
    }

    /// Query tabs open in this window.
    pub fn query_tabs(&self) -> usize {
        self.tabs.iter().filter(|tab| matches!(tab, Tab::Query(_))).count()
    }

    /// The SQL in the query tab in front, if one is.
    pub fn editor_text(&self) -> Option<&str> {
        let Some(TabId::Query(id)) = self.active else { return None };
        self.tabs.iter().find_map(|tab| match tab {
            Tab::Query(query) if query.id == id => Some(query.editor.text.as_str()),
            _ => None,
        })
    }

    /// Every open tab's title, in tab-bar order.
    pub fn tab_titles(&self) -> Vec<&str> {
        self.tabs.iter().map(Tab::title).collect()
    }

    /// The title of the tab in front.
    /// The grid's cursor in the table tab in front: for tests.
    pub fn grid_cursor(&self) -> Option<Cell> {
        self.active_table().and_then(|open| open.grid.cursor())
    }

    pub fn active_tab(&self) -> Option<&str> {
        let active = self.active?;
        self.tabs.iter().find(|tab| tab.id() == active).map(Tab::title)
    }

    /// Whether the structure view in front is being typed in.
    pub fn structure_editing(&self) -> bool {
        self.active_table().is_some_and(|open| open.structure_view.is_editing())
    }

    /// The DDL lines lit in the structure view in front, 1-based.
    pub fn structure_lit(&self) -> Vec<usize> {
        match self.active_table().map(|open| (&open.structure, &open.structure_view)) {
            Some((Some(Loadable::Ready(s)), view)) => view.lit_lines(s),
            _ => Vec::new(),
        }
    }

    fn active_table(&self) -> Option<&OpenTable> {
        let Some(TabId::Table(generation)) = self.active else { return None };
        self.tabs.iter().find_map(|tab| match tab {
            Tab::Table(open) if open.generation == generation => Some(open),
            _ => None,
        })
    }

    /// Shows a message in the status bar for a few seconds.
    pub fn notify(&mut self, message: impl Into<String>) {
        self.message = Some((message.into(), Instant::now()));
    }

    /// The schema this window's list shows, when it shows one at a time.
    pub fn picked_schema(&self) -> Option<&str> {
        self.picked_schema.as_deref()
    }

    /// The tabs to reopen (WIN-8), and which of them is in front: while
    /// those this window reopens wait on the tables list, those.
    pub fn tabs_to_keep(&self) -> (Vec<SavedTab>, Option<usize>) {
        if let Some(reopening) = &self.reopening {
            return reopening.clone();
        }
        let view = |view| match view {
            TableView::Data => last_session::TableView::Data,
            TableView::Structure => last_session::TableView::Structure,
            TableView::Diagram => last_session::TableView::Diagram,
        };
        // A new table isn't kept: it's staged, and what's staged isn't.
        let tabs = self
            .tabs
            .iter()
            .filter(|tab| !matches!(tab, Tab::NewTable(_)))
            .map(|tab| match tab {
                Tab::NewTable(_) => unreachable!("left out above"),
                Tab::History(_) => SavedTab::History,
                Tab::Table(open) => {
                    let rows = open.reapply.as_ref().unwrap_or(&open.asked().view);
                    SavedTab::Table {
                        schema: open.info.table.schema.clone(),
                        name: open.info.table.name.clone(),
                        view: view(open.view),
                        filter: rows.filter.clone(),
                        order: rows.order.clone(),
                    }
                }
                Tab::Query(query) => {
                    SavedTab::Query { number: query.id, sql: query.editor.text.clone(), limit: query.limit() }
                }
                Tab::Object(o) => SavedTab::Object {
                    kind: o.object.kind.noun().to_owned(),
                    schema: o.object.schema.clone(),
                    name: o.object.name.clone(),
                    overload: o.object.overload.clone(),
                },
            })
            .collect();
        // Counted among the tabs kept.
        let active = self.active.and_then(|id| {
            self.tabs.iter().filter(|tab| !matches!(tab, Tab::NewTable(_))).position(|tab| tab.id() == id)
        });
        (tabs, active)
    }

    /// Something that changes when what `tabs_to_keep` gives does, cheaper to
    /// work out each frame: the tabs, their views, the one in front, and the
    /// queries' SQL.
    pub fn tabs_seen(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        self.reopening.is_some().hash(&mut hash);
        self.active.map(|id| format!("{id:?}")).hash(&mut hash);
        for tab in &self.tabs {
            format!("{:?}", tab.id()).hash(&mut hash);
            match tab {
                Tab::Table(open) => {
                    let rows = open.reapply.as_ref().unwrap_or(&open.asked().view);
                    (format!("{:?}", open.view), &rows.filter, &rows.order).hash(&mut hash);
                }
                Tab::Query(query) => (&query.editor.text, query.limit().0).hash(&mut hash),
                Tab::Object(_) | Tab::NewTable(_) => {}
                Tab::History(h) => (&h.search, h.failed).hash(&mut hash),
            }
        }
        hash.finish()
    }

    /// Opens these tabs once the tables and objects lists are here, where
    /// they're found (WIN-8): a table or function since dropped has none.
    pub fn reopen_tabs(&mut self, tabs: Vec<SavedTab>, active: Option<usize>) {
        if !tabs.is_empty() {
            self.reopening = Some((tabs, active));
        }
    }

    /// Table tabs reopened behind another, not read yet.
    pub fn tabs_asleep(&self) -> usize {
        self.tabs.iter().filter(|tab| matches!(tab, Tab::Table(open) if open.asleep)).count()
    }

    /// Opens the tabs waiting to be reopened once the lists they're found in
    /// are here. Only the one in front reads its table; the others do when
    /// first shown. A query tab keeps its number, unless one has it already.
    fn reopen_saved_tabs(&mut self, ctx: &egui::Context) {
        if self.reopening.is_none()
            || matches!(self.tables, Loadable::Loading)
            || matches!(self.objects, Loadable::Loading)
        {
            return;
        }
        let Some((saved, active)) = self.reopening.take() else { return };
        let (mut front, mut last) = (None, None);
        for (index, tab) in saved.into_iter().enumerate() {
            let in_front = active == Some(index);
            let id = match tab {
                SavedTab::Table { schema, name, view, filter, order } => {
                    let Loadable::Ready(list) = &self.tables else { continue };
                    let Some(info) =
                        list.iter().find(|t| t.table.schema == schema && t.table.name == name).cloned()
                    else {
                        continue;
                    };
                    let view = match view {
                        last_session::TableView::Data => TableView::Data,
                        last_session::TableView::Structure => TableView::Structure,
                        last_session::TableView::Diagram => TableView::Diagram,
                    };
                    self.table_tab(info, view, RowsView { filter, order }, !in_front, ctx)
                }
                SavedTab::Query { number, sql, limit } => {
                    let taken = self.tabs.iter().any(|tab| tab.id() == TabId::Query(number));
                    let number = if taken { self.queries_opened + 1 } else { number };
                    self.queries_opened = self.queries_opened.max(number);
                    let mut query =
                        QueryTab::new(number, self.session.dialect(), self.session.server(), limit);
                    query.editor.text = sql;
                    self.tabs.push(Tab::Query(query));
                    TabId::Query(number)
                }
                SavedTab::Object { kind, schema, name, overload } => {
                    let Loadable::Ready(list) = &self.objects else { continue };
                    let found = list.iter().find(|o| {
                        o.kind.noun() == kind
                            && o.schema == schema
                            && o.name == name
                            && o.overload == overload
                    });
                    let Some(object) = found.cloned() else { continue };
                    self.object_tab(object, ctx)
                }
                SavedTab::History => {
                    self.open_history();
                    match self.active {
                        Some(id @ TabId::History(_)) => id,
                        _ => continue,
                    }
                }
            };
            last = Some(id);
            if in_front {
                front = Some(id);
            }
        }
        // Unless another was opened meanwhile.
        if self.active.is_none()
            && let Some(id) = front.or(last)
        {
            self.activate(id);
        }
    }

    /// The schema to reopen on (WIN-8): the one shown, or while the tables
    /// are on their way, the one to start on.
    pub fn schema_to_keep(&self) -> Option<&str> {
        self.picked_schema.as_deref().or(self.wanted_schema.as_deref())
    }

    /// Starts on `schema` once the tables arrive, if the database has it: a
    /// new window takes the one it was opened from.
    pub fn start_on_schema(&mut self, schema: Option<String>) {
        self.wanted_schema = schema;
    }

    /// The schemas with something in them, public first, then by name.
    /// PostgreSQL's only: MySQL's schemas are its databases, and SQLite has none.
    fn schemas(&self) -> Vec<String> {
        match self.driver {
            Driver::Postgres => {}
            Driver::Mysql | Driver::Mariadb | Driver::Sqlite => return Vec::new(),
        }
        let mut names = BTreeSet::new();
        if let Loadable::Ready(list) = &self.tables {
            names.extend(list.iter().filter_map(|t| t.table.schema.clone()));
        }
        if let Loadable::Ready(objects) = &self.objects {
            names.extend(objects.iter().map(|o| o.schema.clone()));
        }
        let mut schemas: Vec<String> = names.into_iter().collect();
        schemas.sort_by_key(|name| name != "public");
        schemas
    }

    /// Keeps the picked schema when the lists arrive or come again: the one
    /// picked if it's still there, else the one asked to start on, else the
    /// home one. One schema, or none, and there's nothing to pick.
    fn settle_schema(&mut self) {
        let schemas = self.schemas();
        if schemas.len() < 2 {
            (self.picked_schema, self.home_schema) = (None, None);
        } else {
            let has = |s: &String| schemas.contains(s);
            let home = schemas[0].clone();
            let kept = self.picked_schema.take().filter(has);
            let wanted = self.wanted_schema.take().filter(has);
            self.picked_schema = Some(kept.or(wanted).unwrap_or_else(|| home.clone()));
            self.home_schema = Some(home);
        }
        self.index_for_queries();
    }

    /// The schema a query looks in first when it isn't the server's own.
    fn query_schema(&self) -> Option<&str> {
        self.picked_schema.as_deref().filter(|s| Some(*s) != self.home_schema.as_deref())
    }

    /// A table's foreign keys, either way, as autocomplete names their tables;
    /// keys to tables it doesn't list (another database's) are left out.
    fn links_of(&self, table: &TableRef, s: &Structure) -> Vec<Link> {
        let named = self.query_labels();
        let label = |t: &TableRef| named.iter().find(|(_, info)| &info.table == t).map(|(l, _)| l.clone());
        let Some(here) = label(table) else { return Vec::new() };
        let out = s.foreign_keys.iter().filter_map(|k| {
            Some(Link {
                from: here.clone(),
                from_columns: k.columns.clone(),
                to: label(&k.target)?,
                to_columns: k.target_columns.clone(),
            })
        });
        let back = s.referenced_by.iter().filter_map(|r| {
            Some(Link {
                from: label(&r.table)?,
                from_columns: r.columns.clone(),
                to: here.clone(),
                to_columns: r.refers_to.clone(),
            })
        });
        out.chain(back).collect()
    }

    /// Each table as a query names it, for autocomplete.
    fn query_labels(&self) -> Vec<(String, &TableInfo)> {
        let Loadable::Ready(list) = &self.tables else { return Vec::new() };
        let picked = self.query_schema();
        let in_picked: HashSet<&str> = list
            .iter()
            .filter(|t| picked.is_some() && t.table.schema.as_deref() == picked)
            .map(|t| t.table.name.as_str())
            .collect();
        list.iter().map(|t| (query_label(t, picked, &in_picked), t)).collect()
    }

    /// Autocomplete's tables, named as queries find them; their columns are
    /// asked for again as queries name them.
    fn index_for_queries(&mut self) {
        let named = self.query_labels();
        // Each table's schema too, for `schema.` (none on SQLite).
        let qualified = named
            .iter()
            .filter_map(|(_, t)| t.table.schema.clone().map(|s| (s, t.table.name.clone())))
            .collect();
        let labels = named.into_iter().map(|(label, _)| label).collect();
        self.schema = SchemaIndex::new(labels).with_schemas(qualified);
        self.columns_asked.clear();
    }

    /// Shows `schema`'s tables, and queries look there first.
    fn pick_schema(&mut self, schema: String) {
        self.picked_schema = Some(schema);
        self.index_for_queries();
    }

    fn load_databases(&mut self, ctx: &egui::Context) {
        self.databases = Loadable::Loading;
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let _ = tx.send(Msg::Databases(browse::databases(&session).await));
            ctx.request_repaint_of(viewport);
        });
    }

    fn load_tables(&self, ctx: &egui::Context) {
        self.load_objects(ctx);
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let _ = tx.send(Msg::Tables(browse::tables(&session).await));
            ctx.request_repaint_of(viewport);
        });
    }

    /// Brings the table's tab forward, opening one if it has none. A new tab
    /// shows the structure or the diagram when the table tab in front does, so
    /// a schema can be walked through; a view, with no diagram, its rows.
    fn open_table(&mut self, info: TableInfo, ctx: &egui::Context) {
        let open = self.tabs.iter().find_map(|tab| match tab {
            Tab::Table(open) if open.info.table == info.table => Some(open.generation),
            _ => None,
        });
        if let Some(generation) = open {
            self.activate(TabId::Table(generation));
            return;
        }
        let view = self.active_table().map_or(TableView::Data, |open| open.view);
        let id = self.table_tab(info, view, RowsView::default(), false, ctx);
        self.activate(id);
    }

    /// A tab for the table on `view`, a view's on its rows rather than a
    /// diagram, to run `rows` once its columns are known. `asleep`, it reads
    /// nothing until it's first shown.
    fn table_tab(
        &mut self,
        info: TableInfo,
        view: TableView,
        rows: RowsView,
        asleep: bool,
        ctx: &egui::Context,
    ) -> TabId {
        let generation = next_tab_key();
        if !asleep {
            self.load_shape(generation, &info, ctx);
        }
        let view = match view {
            TableView::Diagram if info.table.is_view => TableView::Data,
            view => view,
        };
        let limit = settings::running(ctx).page_size;
        self.tabs.push(Tab::Table(OpenTable {
            diagram: diagram::DiagramView::new(generation, info.clone()),
            info,
            generation,
            view,
            structure: None,
            structure_view: structure::StructureView::default(),
            shape: Loadable::Loading,
            columns: Vec::new(),
            showing: Showing::start(limit),
            cache: PageCache::for_limit(limit),
            fetch: 0,
            fetches: 0,
            awaited: None,
            bar: FilterBar::default(),
            whole: None,
            counting: None,
            early_count: None,
            page_box: String::new(),
            grid: GridState::default(),
            row_panel: row_panel::RowPanel::new(self.row_panel_open),
            follow: None,
            pick: None,
            opened: Instant::now(),
            stats: GridStats::default(),
            asleep,
            reapply: (!rows.is_plain()).then_some(rows),
        }));
        if !asleep {
            self.load_structure(generation, ctx);
        }
        TabId::Table(generation)
    }

    fn load_shape(&self, generation: u64, info: &TableInfo, ctx: &egui::Context) {
        let (session, tx, repaint, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        let (table, estimate) = (info.table.clone(), info.estimated_rows);
        self.runtime.spawn(async move {
            let result = browse::shape(&session, &table, estimate).await;
            let _ = tx.send(Msg::Shape { generation, result });
            repaint.request_repaint_of(viewport);
        });
    }

    /// What Refresh does: reads the tables list and the table in front again, for
    /// what changed elsewhere. What's on screen stays until the new comes, and the
    /// selection and scroll stay too, so nothing jumps.
    fn refresh(&mut self, ctx: &egui::Context) {
        self.load_tables(ctx);
        if let Some(TabId::Object(generation)) = self.active {
            self.refresh_object(generation, ctx);
            return;
        }
        let Some(TabId::Table(generation)) = self.active else { return };
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        // Read again when it's next drawn, which in Diagram is now.
        open.diagram.refresh();
        let info = open.info.clone();
        let has_structure = open.structure.is_some();
        let wanted = open.asked().clone();
        self.load_shape(generation, &info, ctx);
        if has_structure {
            self.read_structure(generation, info.table.clone(), ctx);
        }
        self.fetch_rows(generation, wanted, ctx);
        if let Some(awaited) = table_mut(&mut self.tabs, generation).and_then(|open| open.awaited.as_mut()) {
            awaited.keep_place = true;
        }
        self.recount_open_tables(ctx);
        self.columns_asked.clear();
        self.notify(format!("Refreshed {}", info.label));
    }

    /// The next or previous tab, going round at the ends as a browser's do.
    fn step_tab(&mut self, by: isize) {
        let n = self.tabs.len() as isize;
        let Some(at) = self.tabs.iter().position(|tab| Some(tab.id()) == self.active) else { return };
        if n > 1 {
            let id = self.tabs[(at as isize + by).rem_euclid(n) as usize].id();
            self.activate(id);
        }
    }

    /// Reads a table afresh after its structure changed: its columns, rows
    /// and structure, in every tab showing it.
    fn reload_table(&mut self, table: &TableRef, ctx: &egui::Context) {
        let open: Vec<(u64, TableInfo)> = self
            .tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::Table(open) if &open.info.table == table => Some((open.generation, open.info.clone())),
                _ => None,
            })
            .collect();
        for (generation, info) in open {
            if let Some(open) = table_mut(&mut self.tabs, generation) {
                open.shape = Loadable::Loading;
                open.columns.clear();
                open.forget_rows();
                open.grid = GridState::default();
                open.structure = None;
                open.diagram.refresh();
            }
            self.load_shape(generation, &info, ctx);
            self.load_structure(generation, ctx);
        }
        // Autocomplete asks for the table's columns again.
        self.columns_asked.clear();
    }

    /// Reads a table tab's structure, once: the structure view shows it, and
    /// editing needs its columns' facts and the keys pointing at the table.
    fn load_structure(&mut self, generation: u64, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        if open.structure.is_some() {
            return;
        }
        open.structure = Some(Loadable::Loading);
        let table = open.info.table.clone();
        self.read_structure(generation, table, ctx);
    }

    fn read_structure(&self, generation: u64, table: TableRef, ctx: &egui::Context) {
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let result = crate::db::structure::structure(&session, &table).await;
            let _ = tx.send(Msg::Structure { generation, result });
            ctx.request_repaint_of(viewport);
        });
    }

    /// Counts the open tables' rows again, after a commit added or deleted some:
    /// every table, as a delete can cascade to others.
    fn recount_open_tables(&self, ctx: &egui::Context) {
        for tab in &self.tabs {
            // One not read yet is counted when it's first shown.
            let Tab::Table(open) = tab else { continue };
            if open.asleep {
                continue;
            }
            let (session, reader, tx, ctx, viewport) =
                (self.session.clone(), self.reader.clone(), self.tx.clone(), ctx.clone(), self.viewport);
            let (generation, table) = (open.generation, open.info.table.clone());
            // A filter's rows, and with one on, the whole table's too.
            let filter = open.showing.view.filter.clone();
            self.runtime.spawn(async move {
                if !filter.is_empty() {
                    let result = browse::recount_filtered(&reader, &table, &filter).await;
                    let _ = tx.send(Msg::Recounted { generation, filter, result });
                }
                let result = browse::recount(&session, &table).await;
                let _ = tx.send(Msg::Recounted { generation, filter: String::new(), result });
                ctx.request_repaint_of(viewport);
            });
        }
    }

    /// Reads a table's structure for a new foreign key to point at, once.
    fn load_other(&mut self, table: &TableRef, ctx: &egui::Context) {
        if self.others.contains_key(table) {
            return;
        }
        self.others.insert(table.clone(), None);
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        let table = table.clone();
        self.runtime.spawn(async move {
            let result = crate::db::structure::structure(&session, &table).await;
            let _ = tx.send(Msg::Other { table, result });
            ctx.request_repaint_of(viewport);
        });
    }

    /// A table in the list, as a foreign key names it.
    fn table_info(&self, target: &TableRef) -> Option<TableInfo> {
        let Loadable::Ready(list) = &self.tables else { return None };
        list.iter()
            .find(|t| match &target.schema {
                Some(schema) => t.table.schema.as_ref() == Some(schema) && t.table.name == target.name,
                None => t.table.name.eq_ignore_ascii_case(&target.name),
            })
            .cloned()
    }

    /// Opens a table on its structure: a foreign key's target, or a table
    /// whose key points at this one.
    fn open_structure_of(&mut self, target: &TableRef, ctx: &egui::Context) {
        let Some(info) = self.table_info(target) else {
            self.notify(format!("{} isn't in this connection's list of tables", target.name));
            return;
        };
        self.open_on(info, TableView::Structure, ctx);
    }

    /// Brings a table's tab forward, or opens one, on Data, Structure or
    /// Diagram; Diagram with the table back in the middle. A view has no diagram.
    fn open_on(&mut self, info: TableInfo, view: TableView, ctx: &egui::Context) {
        if view == TableView::Diagram && info.table.is_view {
            return;
        }
        self.open_table(info, ctx);
        let Some(TabId::Table(generation)) = self.active else { return };
        if let Some(open) = table_mut(&mut self.tabs, generation) {
            open.view = view;
            if view == TableView::Diagram {
                open.diagram.home();
            }
        }
        self.load_structure(generation, ctx);
        self.view_changed(generation);
    }

    fn structure_events(&mut self, generation: u64, events: Vec<structure::Event>, ctx: &egui::Context) {
        for event in events {
            match event {
                structure::Event::Edit(edit) => self.stage_schema(generation, edit),
                structure::Event::Open(target) => self.open_structure_of(&target, ctx),
                structure::Event::Sql(sql) => {
                    self.new_query(ctx);
                    if let Some(query) = query_mut(&mut self.tabs, self.queries_opened) {
                        query.editor.text = sql;
                    }
                }
                structure::Event::Function(function) => self.open_trigger_function(function, ctx),
                structure::Event::Copied(lines) => {
                    self.notify(format!("Copied the DDL · {}", plural(lines, "line")))
                }
                structure::Event::Need(table) => self.load_other(&table, ctx),
            }
        }
    }

    /// Brings a tab to the front; a table's tab also selects it in the list,
    /// or in Diagram the table in its middle, and a query's puts the caret
    /// back in its editor, where it was.
    fn activate(&mut self, id: TabId) {
        if let TabId::Query(id) = id
            && let Some(query) = query_mut(&mut self.tabs, id)
        {
            query.editor.focus();
            self.last_query = Some(id);
        }
        if let TabId::Table(generation) = id
            && let Some(open) = table_mut(&mut self.tabs, generation)
        {
            self.selected = Some(open.shown_table().clone());
            self.picked = None;
        }
        if let TabId::Object(generation) = id
            && let Some(object) = self.tabs.iter().find_map(|tab| match tab {
                Tab::Object(o) if o.generation == generation => Some(o.object.clone()),
                _ => None,
            })
        {
            self.picked = Some(object);
            self.selected = None;
        }
        if let TabId::NewTable(_) | TabId::History(_) = id {
            self.selected = None;
            self.picked = None;
        }
        self.active = Some(id);
        self.reveal_tab = true;
    }

    /// After a table tab in front was put on another view: the list picks
    /// what it shows.
    fn view_changed(&mut self, generation: u64) {
        if self.active != Some(TabId::Table(generation)) {
            return;
        }
        if let Some(open) = table_mut(&mut self.tabs, generation) {
            self.selected = Some(open.shown_table().clone());
            self.picked = None;
        }
    }

    /// Closes a tab as its × or ⌘W asks: a new table's goes with its draft,
    /// which is asked about first when there's work in it.
    fn close_tab_asked(&mut self, id: TabId) {
        match id {
            TabId::NewTable(generation) => self.close_new_table(generation),
            TabId::Table(_) | TabId::Query(_) | TabId::Object(_) | TabId::History(_) => self.close_tab(id),
        }
    }

    /// Closes a tab. When it was in front, the one after it comes forward,
    /// or the one before when it was last.
    fn close_tab(&mut self, id: TabId) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id() == id) else { return };
        self.tabs.remove(index);
        if self.active == Some(id) {
            self.active = None;
            if let Some(next) = self.tabs.get(index).or_else(|| self.tabs.last()).map(Tab::id) {
                self.activate(next);
            }
        }
    }

    fn drain(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            // A failure of the connection itself: can the server still be reached?
            if msg.broken() {
                self.connection_broke(ctx);
            } else if msg.answered() && self.reach != Reach::Fine {
                self.reach = Reach::Fine;
            }
            match msg {
                Msg::Reached(got_through) => {
                    let was_lost = matches!(self.reach, Reach::Lost { .. });
                    self.reach = after_answer(self.reach, got_through, Instant::now());
                    if !was_lost && matches!(self.reach, Reach::Lost { .. }) {
                        self.give_up_waiting();
                    }
                }
                Msg::Databases(result) => {
                    self.databases = match result {
                        Ok(list) => Loadable::Ready(list),
                        Err(f) => Loadable::Failed(f),
                    };
                    self.resize_databases = true;
                }
                Msg::Tables(result) => {
                    self.tables = match result {
                        Ok(list) => Loadable::Ready(list),
                        Err(f) => Loadable::Failed(f),
                    };
                    self.settle_schema();
                }
                Msg::HistoryRead { generation, filter, version, offset, result } => {
                    self.history_read(generation, filter, version, offset, result);
                }
                Msg::StepStarted { tab, run, index } => {
                    if let Some(query) = query_mut(&mut self.tabs, tab) {
                        query.step_started(run, index);
                    }
                }
                Msg::StepDone { tab, run, index, result } => {
                    let mut finished = None;
                    if let Some(query) = query_mut(&mut self.tabs, tab) {
                        query.step_done(run, index, result);
                        finished = query.finished_run().map(|run| (query.title.clone(), run));
                    }
                    // Kept in history once it's done (QRY-15).
                    if let Some((title, (sql, outcome, ms, writes))) = finished {
                        self.remember(
                            crate::history::Source::Query,
                            title,
                            sql,
                            outcome,
                            ms,
                            String::new(),
                            writes,
                            ctx,
                        );
                    }
                }
                Msg::AiExplained { tab, task, result } => {
                    let Some(query) = query_mut(&mut self.tabs, tab) else { continue };
                    if query.ai.task.as_ref().map(|t| t.id()) != Some(task) {
                        continue;
                    }
                    let thread = &mut query.ai.thread;
                    thread.messages.push(match &result {
                        Ok(plan) => Message::Note {
                            text: format!("Ran EXPLAIN · {} ms", plan.elapsed.as_millis()),
                            ok: true,
                            tip: Some(prompt::EXPLAIN_TIP),
                        },
                        Err(f) => {
                            let text = format!("Didn't run EXPLAIN: {}", f.message);
                            Message::Note { text, ok: false, tip: None }
                        }
                    });
                    thread.busy = Some((Instant::now(), "Thinking…"));
                }
                Msg::AiReplied { tab, task, message, sent, schema, model, provider, result } => {
                    let dialect = self.session.dialect();
                    let Some(query) = query_mut(&mut self.tabs, tab) else { continue };
                    if query.ai.task.as_ref().map(|t| t.id()) != Some(task) {
                        continue;
                    }
                    query.ai.task = None;
                    if schema.is_some() {
                        query.ai.schema = schema;
                    }
                    let thread = &mut query.ai.thread;
                    let generation = thread.generation;
                    thread.busy = None;
                    let about = match thread.messages.get_mut(message) {
                        Some(Message::User(user)) => {
                            user.sent = sent;
                            user.failed = result.is_err();
                            user.attached.clone()
                        }
                        _ => None,
                    };
                    match result {
                        Ok(reply) => {
                            let index = thread.messages.len();
                            let mut parts = chat::parse(&reply.text, dialect, about.as_ref());
                            // Count what each change would touch before it's run.
                            let mut counts = Vec::new();
                            let cards = parts.iter_mut().filter_map(|p| match p {
                                chat::Part::Sql(card) => Some(card),
                                _ => None,
                            });
                            for (n, card) in cards.enumerate() {
                                if card.effect == Effect::ChangesData
                                    && let Some(sql) = &card.count_sql
                                {
                                    card.impact = Impact::Counting;
                                    counts.push((n, sql.clone()));
                                }
                            }
                            thread.messages.push(Message::Ai(AiMessage {
                                model,
                                provider,
                                text: reply.text,
                                raw: reply.raw,
                                cut: reply.cut,
                                parts,
                                about,
                            }));
                            for (card, sql) in counts {
                                let (session, tx, viewport) =
                                    (self.session.clone(), self.tx.clone(), self.viewport);
                                let ctx = ctx.clone();
                                self.runtime.spawn(async move {
                                    let result = check::count(&session, &sql).await;
                                    let _ = tx.send(Msg::AiCounted {
                                        tab,
                                        generation,
                                        message: index,
                                        card,
                                        result,
                                    });
                                    ctx.request_repaint_of(viewport);
                                });
                            }
                        }
                        Err(error) => thread.messages.push(Message::Failed { error, question: message }),
                    }
                }
                Msg::AiCounted { tab, generation, message, card, result } => {
                    let Some(query) = query_mut(&mut self.tabs, tab) else { continue };
                    if query.ai.thread.generation != generation {
                        continue;
                    }
                    if let Some(card) = query.ai.thread.card_mut(message, card) {
                        card.impact = match result {
                            Ok(rows) => Impact::Rows(rows),
                            Err(f) => Impact::Failed(f.message),
                        };
                    }
                }
                Msg::Columns { label, result } => {
                    if let Ok(columns) = result {
                        let columns = columns.into_iter().map(|c| (c.name, c.type_name)).collect();
                        self.schema.set_columns(&label, columns);
                    }
                }
                Msg::Links { table, structure } => {
                    let links = self.links_of(&table, &structure);
                    self.schema.add_links(links);
                }
                Msg::Structure { generation, result } => {
                    if let Some(open) = table_mut(&mut self.tabs, generation) {
                        open.structure = Some(match result {
                            Ok(s) => Loadable::Ready(Arc::new(s)),
                            Err(f) => Loadable::Failed(f),
                        });
                    }
                }
                Msg::Other { table, result } => match result {
                    Ok(s) => {
                        self.others.insert(table, Some(Arc::new(s)));
                    }
                    Err(f) => {
                        let why = format!("Couldn't read {}: {}", table.name, f.message);
                        if let Some(dialog) = &mut self.table_dialog {
                            dialog.failed = Some(why.clone());
                        }
                        self.notify(why);
                    }
                },
                Msg::Counted { table, result } => {
                    self.counts.insert(table, result.map_or(Rows::Unknown, Rows::Exactly));
                }
                Msg::Pointing { table, key, index, result } => {
                    if let Some(found) =
                        self.pointing.get_mut(&(table, key)).and_then(|list| list.get_mut(index))
                    {
                        found.count = Some(result.map_err(|f| f.message));
                    }
                }
                Msg::FullValue { generation, key, col, result } => {
                    self.full_value_read(generation, key, col, result)
                }
                Msg::Copied { result } => self.copied(result, ctx),
                Msg::Objects(result) => {
                    self.objects = match result {
                        Ok(list) => Loadable::Ready(list),
                        Err(f) => Loadable::Failed(f),
                    };
                    self.settle_schema();
                }
                Msg::ObjectRead { generation, result } => self.object_read(generation, result),
                Msg::Diagram { generation, table, result } => self.diagram_read(generation, table, result),
                Msg::ObjectFor { object, then, result } => self.object_for(object, then, result, ctx),
                Msg::Shape { generation, result } => {
                    let Some(open) = table_mut(&mut self.tabs, generation) else { continue };
                    open.shape = match result {
                        Ok(shape) => {
                            // A column dropped or renamed since takes its sort with it.
                            let terms = clause::order_terms(&open.showing.view.order, self.session.dialect());
                            let known =
                                |name: &str| shape.columns.iter().any(|c| c.name.eq_ignore_ascii_case(name));
                            if terms.iter().flatten().any(|(name, _)| !known(name)) {
                                open.showing.view.order.clear();
                                open.bar.order.clear();
                            }
                            open.showing.page = open.showing.page.min(open.showing.pages(shape.rows) - 1);
                            // Refreshed, and the columns changed elsewhere: the rows
                            // on screen, and where they're scrolled to, no longer fit.
                            let names = shape.columns.iter().map(|c| c.name.as_str());
                            if !open.columns.is_empty()
                                && !names.eq(open.columns.iter().map(|c| c.name.as_str()))
                            {
                                open.forget_rows();
                                open.grid = GridState::default();
                            }
                            open.columns = shape
                                .columns
                                .iter()
                                .map(|c| ColumnSpec {
                                    name: c.name.clone(),
                                    type_name: self.session.dialect().type_label(&c.type_name),
                                    numeric: c.numeric,
                                    temporal: browse::is_temporal(&c.type_name),
                                })
                                .collect();
                            Loadable::Ready(shape)
                        }
                        Err(f) => Loadable::Failed(f),
                    };
                    // A key followed here from another tab runs now its columns are known.
                    if open.follow.is_some() && matches!(open.shape, Loadable::Ready(_)) {
                        self.apply_follow(generation, ctx);
                    }
                    self.reapply_rows(generation, ctx);
                }
                Msg::FilterWritten { generation, ask, result, warning } => {
                    let d = self.session.dialect();
                    let Some(open) = table_mut(&mut self.tabs, generation) else { continue };
                    // Only the question still being asked: closing the panel takes it back.
                    if open.bar.asking == Some(ask) {
                        let columns = open.filter_columns(self.session.can());
                        open.bar.answered(result, warning, d, &columns);
                    }
                }
                Msg::FilterCounted { generation, filter, result } => {
                    let Some(open) = table_mut(&mut self.tabs, generation) else { continue };
                    // Not counted, or not in time: what's fetched corrects it as it comes.
                    let Ok(Some(rows)) = result else { continue };
                    if open.showing.view.filter == filter {
                        open.counted(rows);
                    } else if open.awaited.as_ref().is_some_and(|a| a.showing.view.filter == filter) {
                        open.early_count = Some((filter, rows));
                    }
                }
                Msg::Recounted { generation, filter, result } => {
                    let Some(open) = table_mut(&mut self.tabs, generation) else { continue };
                    if filter != open.showing.view.filter {
                        // The whole table's, for the "of" beside a filter's count.
                        if filter.is_empty()
                            && let (Some(whole), Ok(rows)) = (&mut open.whole, result)
                        {
                            *whole = rows.map_or((whole.0, false), |rows| (rows, true));
                        }
                        continue;
                    }
                    let Loadable::Ready(shape) = &mut open.shape else { continue };
                    match result {
                        Ok(Some(rows)) => {
                            shape.rows = rows;
                            shape.rows_exact = true;
                        }
                        // The old count, for now: what's fetched next corrects it.
                        Ok(None) => shape.rows_exact = false,
                        // It says nothing new: the rows themselves still show.
                        Err(_) => continue,
                    }
                    // The page you were on may be gone: on to the new last one.
                    let last = open.showing.pages(shape.rows) - 1;
                    if open.showing.page > last {
                        open.showing.page = last;
                        open.grid.back_to_top();
                    }
                }
                Msg::StopFailed { tab, failure } => {
                    if let Some(query) = tab.and_then(|tab| query_mut(&mut self.tabs, tab)) {
                        query.stopping = false;
                    }
                    let hint = failure.hint.unwrap_or_default();
                    self.notify(format!("Couldn't stop it: {} {hint}", failure.message));
                }
                Msg::Page { generation, fetch, page, elapsed, result } => {
                    let Some(open) = table_mut(&mut self.tabs, generation) else { continue };
                    let awaited = open.awaited.as_ref().is_some_and(|awaited| awaited.fetch == fetch);
                    if !awaited && fetch != open.fetch {
                        // From a sort or page since moved on from.
                        continue;
                    }
                    if awaited {
                        let mut arrived = open.awaited.take().unwrap();
                        match result {
                            Ok(rows) => {
                                let count = rows.len() as u64;
                                arrived.cache.fill(page, Ok(rows));
                                open.receive(arrived);
                                open.correct_estimate(page, count);
                                open.stats.last_page = Some(elapsed);
                                if let Some((filter, rows)) = open.early_count.take()
                                    && filter == open.showing.view.filter
                                {
                                    open.counted(rows);
                                }
                            }
                            // What's on screen stays: e.g. PostgreSQL can't order a json column.
                            Err(f) if open.bar.visible(&open.showing.view) => {
                                let in_order = arrived.showing.view.filter == open.showing.view.filter;
                                let broken = f.broken;
                                open.bar.error = Some(BarError { in_order, message: f.message, broken });
                            }
                            // A sort from a header, with no bar to show it in: nothing's left waiting to run.
                            Err(f) => {
                                open.bar.order = open.showing.view.order.clone();
                                self.notify(f.message);
                            }
                        }
                        continue;
                    }
                    if open.stats.first_page.is_none() && result.is_ok() {
                        open.stats.first_page = Some(open.opened.elapsed());
                    }
                    open.stats.last_page = Some(elapsed);
                    if let Ok(rows) = &result {
                        open.correct_estimate(page, rows.len() as u64);
                    }
                    open.cache.fill(page, result.map_err(|f| f.message));
                }
                Msg::Committed { result, cells, tables, elapsed, schema, actions } => {
                    self.committing = false;
                    // Kept in history, as it ran (QRY-15).
                    if let Some(sql) = self.commit_kept.take() {
                        let outcome = match &result {
                            Ok(()) => crate::history::Outcome::Changes(cells as u64),
                            Err(failed) => crate::history::Outcome::Failed(failed.failure.message.clone()),
                        };
                        let about = format!("{} in {}", plural(cells, "change"), plural(tables, "table"));
                        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
                        let commit = crate::history::Source::Commit;
                        self.remember(commit, String::new(), sql, outcome, ms, about, true, ctx);
                    }
                    match result {
                        Ok(()) => {
                            let altered = self.changes.altered_tables();
                            let rows_changed = self.changes.adds_or_deletes();
                            let created = self.changes.new_tables();
                            self.changes.clear();
                            self.history.clear();
                            self.pointing.clear();
                            self.probes.clear();
                            self.others.clear();
                            self.show_sql = false;
                            // Reload the open tables so they show what's now in the database.
                            for tab in &mut self.tabs {
                                if let Tab::Table(open) = tab {
                                    open.forget_rows();
                                }
                            }
                            for table in &altered {
                                self.reload_table(table, ctx);
                            }
                            if rows_changed {
                                self.recount_open_tables(ctx);
                            }
                            self.counts.clear();
                            if !actions.is_empty() {
                                self.after_actions(&actions, ctx);
                            }
                            // A new table's tab becomes the table's, and the list has it.
                            for (key, made) in &created {
                                self.created(key, made, ctx);
                            }
                            if !created.is_empty() && actions.is_empty() {
                                self.load_tables(ctx);
                            }
                            self.notify(format!(
                                "Committed {} in {} · {} ms",
                                plural(cells, "change"),
                                plural(tables, "table"),
                                elapsed.as_millis()
                            ));
                        }
                        Err(failed) => {
                            // MySQL commits schema changes one by one: what landed
                            // before the failure is no longer staged.
                            let partial = failed.edits_landed || failed.schema_landed.iter().any(|n| *n > 0);
                            if partial {
                                if failed.edits_landed {
                                    let rows_changed = self.changes.adds_or_deletes();
                                    self.changes.clear_edits();
                                    for tab in &mut self.tabs {
                                        if let Tab::Table(open) = tab {
                                            open.forget_rows();
                                        }
                                    }
                                    if rows_changed {
                                        self.recount_open_tables(ctx);
                                    }
                                }
                                for ((table, plan), landed) in schema.iter().zip(&failed.schema_landed) {
                                    let mut left = *landed;
                                    for step in &plan.steps {
                                        if left < step.run.len() {
                                            break;
                                        }
                                        left -= step.run.len();
                                        if let Some(change) = &step.change {
                                            self.changes.take_back(table, change);
                                        }
                                    }
                                    if *landed > 0 {
                                        self.reload_table(table, ctx);
                                    }
                                    // A new table is one statement on MySQL: there, or not.
                                    if *landed > 0
                                        && *landed == plan.statements().count()
                                        && let Some((key, made)) = self
                                            .changes
                                            .new_tables()
                                            .into_iter()
                                            .find(|(key, _)| key == table)
                                    {
                                        self.changes.forget(&key);
                                        self.created(&key, &made, ctx);
                                        self.load_tables(ctx);
                                    }
                                }
                                // A rename, truncate or delete that ran in full isn't staged any more.
                                let dialect = self.session.dialect();
                                let mut done = Vec::new();
                                for (staged, landed) in
                                    actions.iter().zip(failed.schema_landed.iter().skip(schema.len()))
                                {
                                    if *landed == staged.action.statements(dialect, &staged.table).len() {
                                        self.changes.take_back_action(&staged.table);
                                        done.push(staged.clone());
                                    }
                                }
                                if !done.is_empty() {
                                    self.after_actions(&done, ctx);
                                }
                                self.history.clear();
                                self.probes.clear();
                            }
                            self.commit_error = Some(failed.failure);
                        }
                    }
                }
                Msg::Probed { table, probe, finding } => {
                    self.probes.insert((table, probe), Some(finding));
                }
                Msg::ExportShape { table, result } => self.export_shape_read(&table, result),
                Msg::ExportPreview { ask, result } => self.export_preview_read(ask, result),
                Msg::ExportProgress { job, rows } => self.export_progressed(job, rows),
                Msg::Exported { job, result } => self.exported(job, result, ctx),
                Msg::ImportRead { ask, result } => self.import_file_read(ask, result),
                Msg::ImportParsed { ask, result } => self.import_parsed(ask, result),
                Msg::ImportChecked { ask, result } => self.import_checked(ask, result),
                Msg::ImportProgress { rows } => self.import_progressed(rows),
                Msg::Imported { result } => self.imported(result, ctx),
            }
        }
        self.reopen_saved_tabs(ctx);
    }

    pub fn ui(&mut self, ui: &mut Ui, p: &Palette) -> Option<Action> {
        let started = Instant::now();
        self.drain(ui.ctx());
        self.keep_trying(ui.ctx());
        self.settle_new_tables();
        self.run_probes(ui.ctx());
        // ⌘Z and ⇧⌘Z in the structure view, unless something's being typed.
        if let Some(open) = self.active_table()
            && open.view == TableView::Structure
            && !open.structure_view.is_editing()
            && !ui.ctx().egui_wants_keyboard_input()
        {
            let generation = open.generation;
            // ⇧⌘Z first: ⌘Z would take it too.
            let redo = ui.input_mut(|i| i.consume_shortcut(&grid::REDO));
            let undo = !redo && ui.input_mut(|i| i.consume_shortcut(&grid::UNDO));
            if redo {
                self.grid_command(generation, grid::Command::Redo, ui.ctx());
            } else if undo {
                self.grid_command(generation, grid::Command::Undo, ui.ctx());
            }
        }
        // And in a new table's, as in any table's structure.
        if matches!(self.active, Some(TabId::NewTable(_)))
            && !self.new_table_typing()
            && !ui.ctx().egui_wants_keyboard_input()
        {
            let redo = ui.input_mut(|i| i.consume_shortcut(&grid::REDO));
            let undo = !redo && ui.input_mut(|i| i.consume_shortcut(&grid::UNDO));
            if redo {
                self.redo();
            } else if undo {
                self.undo();
            }
        }
        let editing = self.active_table().is_some_and(|open| open.typing(true)) || self.new_table_typing();
        let has_tab = self.active.is_some();
        let on_table = matches!(self.active, Some(TabId::Table(_)));
        let flip = !editing && on_table && ui.input_mut(|i| i.consume_shortcut(&STRUCTURE));
        let on_object = matches!(self.active, Some(TabId::Object(_)));
        let in_diagram = self.active_table().is_some_and(|open| open.view == TableView::Diagram);
        let refresh = !editing && (on_table || on_object) && ui.input_mut(|i| i.consume_shortcut(&REFRESH));
        // A cell being typed in is finished first, or what's typed would be lost.
        // A builder stays open on its tab, as it does when a tab is clicked.
        let in_cell = self.active_table().is_some_and(|open| open.typing(false));
        let (step_tab, go_to_tab) = if in_cell {
            (0, None)
        } else {
            ui.input_mut(|i| {
                let step = if i.consume_shortcut(&NEXT_TAB) {
                    1
                } else if i.consume_shortcut(&PREVIOUS_TAB) {
                    -1
                } else {
                    0
                };
                (step, GO_TO_TAB.iter().position(|key| i.consume_shortcut(key)))
            })
        };
        // Typing in the lists isn't disturbed by the panel beside them going.
        // In Data the same key puts the row panel away or brings it back.
        let on_new_table = matches!(self.active, Some(TabId::NewTable(_) | TabId::History(_)));
        let flip_ddl =
            (on_table || on_object || on_new_table) && ui.input_mut(|i| i.consume_shortcut(&DDL_PANEL));
        if std::mem::take(&mut self.stop_clicked)
            || (self.can_stop() && ui.input_mut(|i| i.consume_shortcut(&STOP)))
        {
            self.stop_active(ui.ctx());
        }
        if std::mem::take(&mut self.clear_filter_clicked)
            && let Some(TabId::Table(generation)) = self.active
        {
            self.bar_action(generation, BarAction::ClearFilter, ui.ctx());
        }
        if !editing && on_table && ui.input_mut(|i| i.consume_shortcut(&FILTERS)) {
            self.toggle_filters(ui.ctx());
        }
        let turn_page = if !editing && on_table {
            ui.input_mut(|i| {
                if i.consume_shortcut(&NEXT_PAGE) {
                    1
                } else if i.consume_shortcut(&PREVIOUS_PAGE) {
                    -1
                } else {
                    0
                }
            })
        } else {
            0
        };
        let mut history = false;
        let (mut action, commit, preview, discard, new_query, close_tab) = ui.input_mut(|i| {
            // ⇧⌘W closes the window; ⌘W, which would take it too, the tab in
            // front, and the window once none is left.
            let close_window = i.consume_shortcut(&CLOSE_WINDOW);
            let close_tab = !close_window && has_tab && i.consume_shortcut(&CLOSE);
            let action = if close_window {
                Some(Action::Close)
            } else if i.consume_shortcut(&SHOW_LIBRARY) {
                Some(Action::ShowLibrary)
            } else if i.consume_shortcut(&NEW_WINDOW) {
                Some(Action::NewWindow)
            } else if i.consume_shortcut(&NEW_CONNECTION) {
                Some(Action::NewConnection)
            } else if i.consume_shortcut(&SETTINGS) {
                Some(Action::Settings)
            } else if i.consume_shortcut(&CLOSE) {
                Some(Action::Close)
            } else {
                None
            };
            // An open cell editor gets its keys; finish the edit first.
            let commit = !editing && i.consume_shortcut(&COMMIT);
            let discard = !editing && i.consume_shortcut(&DISCARD);
            let new_query = i.consume_shortcut(&NEW_QUERY);
            history = i.consume_shortcut(&HISTORY);
            (action, commit, i.consume_shortcut(&PREVIEW_SQL), discard, new_query, close_tab)
        });
        let free = self.confirm.is_none()
            && self.table_dialog.is_none()
            && self.sheet.is_none()
            && self.export.is_none()
            && self.import.is_none();
        if ui.input_mut(|i| i.consume_shortcut(&EXPORT))
            && free
            && let Some(target) = self.export_target()
        {
            self.open_export(target, ui.ctx());
        }
        if ui.input_mut(|i| i.consume_shortcut(&IMPORT)) && free {
            let target = self.import_target();
            self.open_import(target, ui.ctx());
        }
        if ui.input_mut(|i| i.consume_shortcut(&AI_PANEL))
            && let Some(TabId::Query(id)) = self.active
            && let Some(query) = query_mut(&mut self.tabs, id)
        {
            query.toggle_ai();
        }
        if new_query {
            self.new_query(ui.ctx());
        }
        if history {
            self.open_history();
        }
        if refresh {
            self.refresh(ui.ctx());
        }
        if step_tab != 0 {
            self.step_tab(step_tab);
        }
        if let Some(id) = go_to_tab.and_then(|index| self.tabs.get(index)).map(Tab::id) {
            self.activate(id);
        }
        if flip && let Some(TabId::Table(generation)) = self.active {
            if let Some(open) = table_mut(&mut self.tabs, generation) {
                open.view = next_view(open.view, open.info.table.is_view);
            }
            self.load_structure(generation, ui.ctx());
            self.view_changed(generation);
        }
        if flip_ddl
            && let Some(TabId::Table(generation)) = self.active
            && let Some(open) = table_mut(&mut self.tabs, generation)
        {
            match open.view {
                TableView::Structure => open.structure_view.flip_ddl(),
                TableView::Data => self.toggle_row_panel(generation, ui.ctx()),
                TableView::Diagram => {}
            }
        }
        if flip_ddl && let Some(new) = self.active_new_table() {
            new.view.flip_ddl();
        }
        if flip_ddl
            && let Some(TabId::History(generation)) = self.active
            && let Some(Tab::History(h)) = self.tabs.iter_mut().find(|t| t.id() == TabId::History(generation))
        {
            h.panel_hidden = !h.panel_hidden;
        }
        // A function's or sequence's tab: its definition, as the DDL panel is.
        if flip_ddl
            && let Some(TabId::Object(generation)) = self.active
            && let Some(Tab::Object(o)) = self.tabs.iter_mut().find(|t| t.id() == TabId::Object(generation))
        {
            o.flip_ddl();
        }
        // In Diagram the page keys go back and forward, as a browser's do.
        if turn_page != 0
            && let Some(TabId::Table(generation)) = self.active
        {
            if in_diagram {
                self.diagram_step(generation, turn_page as isize, ui.ctx());
            } else {
                self.turn_page(generation, turn_page, ui.ctx());
            }
        }
        if close_tab && let Some(id) = self.active {
            self.close_tab_asked(id);
        }
        if commit {
            self.request_commit(ui.ctx());
        }
        if preview && !self.changes.is_empty() {
            self.show_sql = !self.show_sql;
        }
        if discard && !self.changes.is_empty() {
            self.confirm = Some(Confirm::Discard);
        }

        // Amber while the server's out of reach (CONN-15, C).
        let lost = matches!(self.reach, Reach::Lost { .. });
        Panel::top("ws-toolbar")
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(if lost { p.accent_tint } else { p.surface })
                    .inner_margin(Margin::symmetric(14, 9)),
            )
            .show(ui, |ui| {
                if let Some(clicked) = self.toolbar(ui, p) {
                    action = Some(clicked);
                }
            });
        Panel::bottom("ws-status")
            .exact_size(30.0)
            .resizable(false)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(14, 0)))
            .show(ui, |ui| self.status_bar(ui, p));
        if !self.changes.is_empty() || self.committing {
            Panel::bottom("ws-pending")
                .exact_size(46.0)
                .resizable(false)
                .frame(Frame::new().fill(p.accent_tint).inner_margin(Margin::symmetric(14, 0)))
                .show(ui, |ui| self.pending_bar(ui, p));
            if self.show_sql {
                Panel::bottom("ws-sql")
                    .resizable(true)
                    .default_size(170.0)
                    .size_range(80.0..=480.0)
                    .frame(Frame::new().fill(p.surface).inner_margin(Margin::symmetric(14, 10)))
                    .show(ui, |ui| self.sql_preview(ui, p));
            }
        }
        Panel::left("ws-tables")
            .resizable(true)
            .default_size(256.0)
            .size_range(180.0..=420.0)
            .frame(Frame::new().fill(p.panel))
            .show(ui, |ui| self.tables_panel(ui, p));
        CentralPanel::no_frame().frame(Frame::new().fill(p.surface)).show(ui, |ui| self.main(ui, p));
        self.confirm_dialog(ui.ctx(), p);
        self.table_dialog(ui.ctx(), p);
        self.export_dialog(ui.ctx(), p);
        self.import_dialog(ui.ctx(), p);
        self.sheet_ui(ui.ctx(), p);
        // ⌘Z and ⇧⌘Z that nothing else took: after staging from the tables
        // list's menu, say, with no grid in front to take them (WS-11).
        if self.confirm.is_none()
            && self.table_dialog.is_none()
            && self.export.is_none()
            && self.import.is_none()
            && self.sheet.is_none()
            && !ui.ctx().egui_wants_keyboard_input()
        {
            let redo = ui.input_mut(|i| i.consume_shortcut(&grid::REDO));
            let undo = !redo && ui.input_mut(|i| i.consume_shortcut(&grid::UNDO));
            if redo {
                self.redo();
            } else if undo {
                self.undo();
            }
        }
        if action.is_none() && std::mem::take(&mut self.open_ai_settings) {
            action = Some(Action::AiSettings);
        }
        if action.is_none() && std::mem::take(&mut self.save_settings) {
            action = Some(Action::SaveSettings);
        }
        self.frame_time = Some(started.elapsed());
        action
    }

    /// Starts the read-only checks staged schema changes need, once each.
    fn run_probes(&mut self, ctx: &egui::Context) {
        for (table, label, probe) in self.changes.probes(self.session.dialect(), self.session.can()) {
            let key = (table.clone(), probe.clone());
            if self.probes.contains_key(&key) {
                continue;
            }
            self.probes.insert(key, None);
            let (session, tx, ctx, viewport) =
                (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
            self.runtime.spawn(async move {
                let finding = alter::probe(&session, &table, &probe, &label).await;
                let _ = tx.send(Msg::Probed { table, probe, finding });
                ctx.request_repaint_of(viewport);
            });
        }
    }

    /// Whether a staged schema change can't commit as it is, and whether its
    /// rows are still being checked.
    fn schema_state(&self) -> (bool, bool) {
        let (mut blocked, mut checking) = (false, false);
        blocked |= !self.new_table_troubles().is_empty();
        for t in self.changes.schema(self.session.dialect(), self.session.can()) {
            blocked |= t.plan.is_err() || t.troubles.iter().any(|x| x.block);
            for (probe, _) in &t.probes {
                match self.probes.get(&(t.table.clone(), probe.clone())) {
                    Some(Some(found)) => blocked |= found.level == Level::Block,
                    _ => checking = true,
                }
            }
        }
        (blocked, checking)
    }

    /// Commits now, or asks first on a Staging or Prod connection.
    fn request_commit(&mut self, ctx: &egui::Context) {
        if self.changes.is_empty() || self.committing {
            return;
        }
        if matches!(self.reach, Reach::Lost { .. }) {
            self.notify(LOST_COMMIT);
            return;
        }
        if let Some((_, _, names)) = self.changes.unfilled().first() {
            self.notify(format!("A new row needs {} before Commit", names.join(", ")));
            self.show_sql = true;
            return;
        }
        let (blocked, checking) = self.schema_state();
        if checking {
            self.notify("Checking the rows first; Commit in a moment");
            return;
        }
        if blocked {
            self.notify("A schema change can't commit as it is; see Preview SQL");
            self.show_sql = true;
            return;
        }
        if self.environment.is_guarded() {
            self.confirm = Some(Confirm::Commit);
        } else {
            self.commit(ctx);
        }
    }

    fn commit(&mut self, ctx: &egui::Context) {
        let dialect = self.session.dialect();
        let statements: Vec<write::Statement> =
            self.changes.statements(dialect).into_iter().flat_map(|table| table.statements).collect();
        let schema: Vec<(TableRef, SchemaPlan)> = self
            .changes
            .schema(dialect, self.session.can())
            .into_iter()
            .filter_map(|t| t.plan.ok().map(|plan| (t.table, plan)))
            .collect();
        // Renames, truncates and deletes run last, in the order staged (WS-11).
        let actions = self.changes.actions();
        let runs: Vec<write::SchemaRun> = schema
            .iter()
            .map(|(_, plan)| write::SchemaRun {
                statements: plan.statements().cloned().collect(),
                rebuild: plan.rebuild,
            })
            .chain(actions.iter().map(|a| write::SchemaRun {
                statements: a.action.statements(dialect, &a.table),
                rebuild: false,
            }))
            .collect();
        let (cells, tables) = (self.changes.count(), self.changes.tables());
        self.commit_kept = Some(self.commit_text(&schema, &actions, ctx));
        self.committing = true;
        self.commit_error = None;
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let started = Instant::now();
            let result = write::commit(&session, &statements, &runs).await;
            let _ = tx.send(Msg::Committed {
                result,
                cells,
                tables,
                elapsed: started.elapsed(),
                schema,
                actions,
            });
            ctx.request_repaint_of(viewport);
        });
    }

    /// After renames, truncates and deletes have run: a renamed table's tabs
    /// follow it, a deleted one's close, emptied ones are read again, and so
    /// is the tables list.
    fn after_actions(&mut self, actions: &[changes::Staged], ctx: &egui::Context) {
        for staged in actions {
            match &staged.action {
                TableAction::Rename { to } => {
                    let renamed = TableRef { name: to.clone(), ..staged.table.clone() };
                    for tab in &mut self.tabs {
                        if let Tab::Table(open) = tab
                            && open.info.table == staged.table
                        {
                            open.info.label = relabel(&open.info.label, &staged.table.name, to);
                            open.info.table = renamed.clone();
                        }
                    }
                    if self.selected.as_ref() == Some(&staged.table) {
                        self.selected = Some(renamed.clone());
                    }
                    self.reload_table(&renamed, ctx);
                }
                TableAction::Truncate { also, .. } => {
                    for table in std::iter::once(&staged.table).chain(also) {
                        self.reload_table(table, ctx);
                    }
                }
                TableAction::Delete { views, .. } => {
                    let closing: Vec<u64> = self
                        .tabs
                        .iter()
                        .filter_map(|tab| match tab {
                            Tab::Table(open)
                                if open.info.table == staged.table || views.contains(&open.info.table) =>
                            {
                                Some(open.generation)
                            }
                            _ => None,
                        })
                        .collect();
                    for generation in closing {
                        self.close_tab(TabId::Table(generation));
                    }
                    if self.selected.as_ref() == Some(&staged.table) {
                        self.selected = None;
                    }
                }
            }
        }
        self.load_tables(ctx);
    }

    fn discard(&mut self) {
        let cells = self.changes.count();
        // Undo can bring them back.
        let first = self.changes.changed_tables().next().cloned();
        if let Some(table) = first {
            let before = std::mem::take(&mut self.changes);
            self.history.record(before, &ChangeSet::default(), &table);
        }
        self.changes.clear();
        // An editor open on a new row would be left over the row that takes its
        // place, where typing would change that one (2026-11-14).
        for tab in &mut self.tabs {
            if let Tab::Table(open) = tab {
                open.grid.stop_editing();
            }
        }
        self.show_sql = false;
        self.commit_error = None;
        self.notify(format!("Discarded {}", plural(cells, "change")));
    }

    /// Something failed as a lost connection does: a new connection is tried
    /// before anything's said, as one usually gets through (CONN-15).
    fn connection_broke(&mut self, ctx: &egui::Context) {
        if self.reach == Reach::Fine {
            self.reach = Reach::Asking;
            self.try_reaching(ctx);
        }
    }

    /// Found out of reach: what the table tabs wait for is let go, as Stop
    /// would, and the rows on screen stay. The pool would have them wait out
    /// its time limit.
    fn give_up_waiting(&mut self) {
        let mut gave_up = false;
        for tab in &mut self.tabs {
            if let Tab::Table(open) = tab
                && open.awaited.take().is_some()
            {
                // With no bar to see it in, a sort from a header leaves nothing waiting to run.
                if !open.bar.visible(&open.showing.view) {
                    open.bar.order = open.showing.view.order.clone();
                }
                gave_up = true;
            }
        }
        if gave_up {
            self.notify(format!("{}. These are the rows from before.", crate::db::UNREACHED));
        }
    }

    /// Tries a new connection, answering with [`Msg::Reached`].
    fn try_reaching(&mut self, ctx: &egui::Context) {
        if let Reach::Lost { asking, .. } = &mut self.reach {
            *asking = true;
        }
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let got_through = session.reaches().await;
            let _ = tx.send(Msg::Reached(got_through));
            ctx.request_repaint_of(viewport);
        });
    }

    /// Waiting on the server a second (a sort, a page, a run, in the tab in
    /// front): is it there at all? Better asked than its time limit waited out,
    /// as the pool would for a server that refuses. And while it's lost: tries
    /// again when it's time, and counts down to it.
    fn keep_trying(&mut self, ctx: &egui::Context) {
        let waiting = self.can_stop();
        self.waited = match (waiting, self.waited) {
            (true, None) => Some((Instant::now(), false)),
            (true, kept) => kept,
            (false, _) => None,
        };
        if let Some((since, false)) = self.waited
            && since.elapsed() >= ASK_AFTER_WAITING
            && self.reach == Reach::Fine
        {
            self.waited = Some((since, true));
            self.reach = Reach::Asking;
            self.try_reaching(ctx);
        }
        if let Reach::Lost { next, asking, .. } = self.reach {
            if !asking && Instant::now() >= next {
                self.try_reaching(ctx);
            }
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, p: &Palette) -> Option<Action> {
        let mut action = None;
        let hint = |shortcut| widgets::shortcut_label(ui.ctx(), shortcut);
        let (library_hint, window_hint, query_hint, history_hint) =
            (hint(&SHOW_LIBRARY), hint(&NEW_WINDOW), hint(&NEW_QUERY), hint(&HISTORY));
        let mut new_query = false;
        let mut history = false;
        let mut retry = false;
        // Out of reach: the bar says so, and Retry now takes its buttons' place
        // (CONN-15; design/reconnect.html, C, the user's idea).
        let lost = match self.reach {
            Reach::Lost { next, asking, .. } => Some((next, asking)),
            Reach::Fine | Reach::Asking => None,
        };
        ui.horizontal(|ui| {
            let library = widgets::icon_button(ui, p, Icon::Plug, "Connections")
                .on_hover_ui(widgets::key_tip(p, "Connections window", &library_hint, None));
            if library.clicked() {
                action = Some(Action::ShowLibrary);
            }
            ui.add_space(4.0);
            // The database's mark, in its colour, as in the library (proposal 14).
            let (mark, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
            widgets::driver_icon(self.driver).paint(ui.painter(), mark.center(), p.muted);
            ui.label(RichText::new(&self.name).font(semibold(13.5)).color(p.fg));
            // The window's database after a chevron, and the server's others to open a
            // window on; the tag after them (design/database-picker.html, B, 2026-11-13).
            // Greyed while the server's out of reach: picking needs it.
            ui.add_enabled_ui(lost.is_none(), |ui| {
                if let Some(picked) = self.database_menu(ui, p) {
                    action = Some(Action::OpenDatabase(picked));
                }
                // Then its schema, where it has more than one (WS-18).
                if let Some(schema) = self.schema_menu(ui, p) {
                    self.pick_schema(schema);
                }
            });
            widgets::chip(ui, p, self.environment.label(), true, p.env(self.environment));
            if let Some((next, asking)) = lost {
                let wait = next.saturating_duration_since(Instant::now()).as_secs_f32().ceil().max(1.0);
                let said = if asking {
                    "Lost the connection · trying again…".to_owned()
                } else {
                    format!("Lost the connection · trying again in {wait:.0} s")
                };
                // In a narrow window, only what happened: Retry now needs its room.
                let font = sans(12.5);
                let room = ui.available_width() - 120.0;
                let fits =
                    ui.painter().layout_no_wrap(said.clone(), font.clone(), p.accent).size().x + 16.0 <= room;
                ui.add_space(6.0);
                let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.5, p.accent);
                let said = if fits { said } else { "Lost the connection".to_owned() };
                ui.label(RichText::new(said).font(font).color(p.accent));
            }
            // New query as the word SQL (2026-11-14: text only, after Q1 and a drawn SQL),
            // History's clock after it (QRY-15; moved after SQL 2026-12-12), and New
            // window's icon (W2, design/toolbar-add-icons.html); all outlined, each named
            // in its tooltip with its shortcut. Right to left: drawn last to first.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some((_, asking)) = lost {
                    retry = widgets::button(ui, p, Kind::Outline, "Retry now", !asking).clicked();
                    return;
                }
                let more = Some("Another window on this connection");
                let new = widgets::outlined_icon_button(ui, p, Icon::NewWindow, "New window")
                    .on_hover_ui(widgets::key_tip(p, "New window", &window_hint, more));
                if new.clicked() {
                    action = Some(Action::NewWindow);
                }
                // What ran (QRY-15), at the top, where people look for it.
                let more = Some("What ran on this connection");
                history = widgets::outlined_icon_button(ui, p, Icon::Clock, "History")
                    .on_hover_ui(widgets::key_tip(p, "History", &history_hint, more))
                    .clicked();
                let more = Some("A query tab on this connection");
                let tip = widgets::key_tip(p, "New query", &query_hint, more);
                let sql = widgets::word_button(ui, p, "SQL", "New query").on_hover_ui(tip);
                new_query = sql.clicked();
            });
        });
        if new_query {
            self.new_query(ui.ctx());
        }
        if history {
            self.open_history();
        }
        if retry {
            self.try_reaching(ui.ctx());
        }
        action
    }

    /// The window's database as a button whose list has the server's others,
    /// this one ticked. Returns another one picked.
    fn database_menu(&mut self, ui: &mut Ui, p: &Palette) -> Option<String> {
        let current = self.database.clone()?;
        crumb_slash(ui, p);
        let button = database_button(ui, p, &current);
        if button.clicked() && !Popup::is_id_open(ui.ctx(), Popup::default_response_id(&button)) {
            self.database_search.clear();
            self.focus_database_search = true;
            self.load_databases(ui.ctx());
        }
        let mut picked = None;
        let resize = std::mem::take(&mut self.resize_databases);
        let (databases, search, focus) =
            (&self.databases, &mut self.database_search, &mut self.focus_database_search);
        Popup::menu(&button)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .sizing_pass(resize)
            .show(|ui| {
                match databases {
                    Loadable::Loading => menu_note(ui, p, "Reading databases…"),
                    Loadable::Failed(f) => menu_note(ui, p, &f.message),
                    Loadable::Ready(list) => {
                        let pick =
                            PickList { items: list, current: &current, what: "database", search, focus };
                        picked = pick.show(ui, p);
                    }
                }
                widgets::menu_width(ui);
            });
        picked.filter(|d| *d != current)
    }

    /// The schema the list shows, after the database, as a button whose list
    /// has the database's others (WS-18; no counts, 2026-11-13;
    /// design/schemas-in-list.html, B, picked 2026-11-13). Returns another
    /// one picked.
    fn schema_menu(&mut self, ui: &mut Ui, p: &Palette) -> Option<String> {
        let current = self.picked_schema.clone()?;
        crumb_slash(ui, p);
        let button = database_button(ui, p, &current);
        if button.clicked() && !Popup::is_id_open(ui.ctx(), Popup::default_response_id(&button)) {
            self.schema_search.clear();
            self.focus_schema_search = true;
        }
        let items = self.schemas();
        let mut picked = None;
        let (search, focus) = (&mut self.schema_search, &mut self.focus_schema_search);
        Popup::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            picked = PickList { items: &items, current: &current, what: "schema", search, focus }.show(ui, p);
            widgets::menu_width(ui);
        });
        picked.filter(|s| *s != current)
    }

    /// "3 pending changes in 2 tables", and what to do with them.
    fn pending_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let label = |shortcut| widgets::shortcut_label(ui.ctx(), shortcut);
        let (commit_key, preview_key, discard_key) = (label(&COMMIT), label(&PREVIEW_SQL), label(&DISCARD));
        let (blocked, checking) = self.schema_state();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let unfilled = self.changes.unfilled().len();
            let (text, key) =
                if self.committing { ("Committing…", None) } else { ("Commit", Some(commit_key.as_str())) };
            let lost = matches!(self.reach, Reach::Lost { .. });
            let ready = !self.committing && unfilled == 0 && !blocked && !checking && !lost;
            let commit = widgets::button_with_key(ui, p, Kind::Primary, text, key, ready);
            let commit = if lost { commit.on_disabled_hover_text(LOST_COMMIT) } else { commit };
            if commit.clicked() {
                self.request_commit(ui.ctx());
            }
            let sql = if self.show_sql { "Hide SQL" } else { "Preview SQL" };
            let more = Some("The statements Commit will run");
            let preview = widgets::button(ui, p, Kind::Outline, sql, !self.committing)
                .on_hover_ui(widgets::key_tip(p, sql, &preview_key, more));
            if preview.clicked() {
                self.show_sql = !self.show_sql;
            }
            let more = Some("Throw away every staged change");
            let discard = widgets::button(ui, p, Kind::Ghost, "Discard", !self.committing)
                .on_hover_ui(widgets::key_tip(p, "Discard", &discard_key, more));
            if discard.clicked() {
                self.confirm = Some(Confirm::Discard);
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, p.accent);
                // New tables alone are said as such (2026-12-12): "1 new table".
                let new = self.changes.new_tables();
                let summary = if !new.is_empty() && self.changes.count() == new.len() {
                    plural(new.len(), "new table")
                } else {
                    format!(
                        "{} pending in {}",
                        plural(self.changes.count(), "change"),
                        plural(self.changes.tables(), "table")
                    )
                };
                ui.label(RichText::new(summary).font(semibold(12.5)).color(p.fg));
                let unnamed = new.iter().filter(|(_, made)| made.name.is_empty()).count();
                let unfilled = self.changes.unfilled().len();
                if unfilled > 0 {
                    let text = if unfilled == 1 {
                        "· a new row needs filling in".to_owned()
                    } else {
                        format!("· {unfilled} new rows need filling in")
                    };
                    ui.label(RichText::new(text).font(sans(12.0)).color(p.err));
                }
                if checking {
                    ui.label(RichText::new("· checking the rows…").font(sans(12.0)).color(p.muted));
                } else if unnamed > 0 {
                    let text = if new.len() == 1 { "· needs a name" } else { "· a new table needs a name" };
                    ui.label(RichText::new(text).font(sans(12.0)).color(p.err));
                } else if blocked {
                    ui.label(
                        RichText::new("· can't commit yet: see Preview SQL").font(sans(12.0)).color(p.err),
                    );
                }
                if let Some(error) = &self.commit_error {
                    let response = ui.add(
                        egui::Label::new(
                            RichText::new(format!("Commit failed: {}", error.message))
                                .font(sans(12.0))
                                .color(p.err),
                        )
                        .truncate(),
                    );
                    if let Some(hint) = &error.hint {
                        response.on_hover_text(hint);
                    }
                }
            });
        });
    }

    /// The SQL Commit will run, grouped by table, in the editor's font: each
    /// statement marked with what it does, with × to drop it, and notes on
    /// what a new row needs and what a delete will do to the rows pointing at it.
    fn sql_preview(&mut self, ui: &mut Ui, p: &Palette) {
        let font = crate::fonts::look(ui.ctx()).editor.clone();
        let unfilled = self.changes.unfilled();
        let tables = self.changes.statements(self.session.dialect());
        let schema = self.changes.schema(self.session.dialect(), self.session.can());
        let actions = self.changes.actions();
        let mut dropped = None;
        let mut taken_back = None;
        let mut action_taken_back = None;
        ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for (i, table) in tables.iter().enumerate() {
                if i > 0 {
                    ui.add_space(6.0);
                }
                widgets::caps(
                    ui,
                    p,
                    &format!("{} · {}", table.label, plural(table.statements.len(), "statement")),
                );
                for (statement, change) in table.statements.iter().zip(&table.changes) {
                    ui.horizontal_top(|ui| {
                        statement_badge(ui, p, change);
                        let width = (ui.available_width() - 30.0).max(120.0);
                        ui.add(
                            egui::Label::new(wrapped(
                                ui,
                                sql_job(&statement.preview, p, &font, width),
                                width,
                            ))
                            .selectable(true),
                        );
                        if drop_button(ui, p).clicked() {
                            dropped = Some((table.table.clone(), change.clone()));
                        }
                    });
                    for (note, warning) in self.statement_notes(&table.table, change, &unfilled) {
                        let (fg, bg) = if warning { (p.err, p.err_tint) } else { (p.muted, p.panel) };
                        Frame::new()
                            .fill(bg)
                            .corner_radius(6)
                            .inner_margin(Margin::symmetric(10, 5))
                            .outer_margin(Margin { left: 68, right: 0, top: 0, bottom: 2 })
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(note).font(sans(12.0)).color(fg)).wrap(),
                                );
                            });
                    }
                }
            }
            for (i, t) in schema.iter().enumerate() {
                if i > 0 || !tables.is_empty() {
                    ui.add_space(6.0);
                }
                if let Some(change) = self.schema_preview(ui, p, t, &font) {
                    taken_back = Some((t.table.clone(), change));
                }
            }
            // Renames, truncates and deletes, which run last (WS-11).
            for (i, staged) in actions.iter().enumerate() {
                if i > 0 || !tables.is_empty() || !schema.is_empty() {
                    ui.add_space(6.0);
                }
                if self.action_preview(ui, p, staged, &font) {
                    action_taken_back = Some(staged.table.clone());
                }
            }
        });
        if let Some((table, change)) = dropped {
            let before = self.changes.clone();
            self.changes.drop_change(&table, &change);
            self.history.record(before, &self.changes, &table);
        }
        if let Some((table, change)) = taken_back {
            let before = self.changes.clone();
            self.changes.take_back(&table, &change);
            self.history.record(before, &self.changes, &table);
        }
        if let Some(table) = action_taken_back {
            let before = self.changes.clone();
            self.changes.take_back_action(&table);
            self.history.record(before, &self.changes, &table);
        }
    }

    /// A staged rename, truncate or delete in the preview: when it runs, its
    /// statements, and × to take it back. Returns whether × was clicked.
    fn action_preview(
        &self,
        ui: &mut Ui,
        p: &Palette,
        staged: &changes::Staged,
        font: &egui::FontId,
    ) -> bool {
        let dialect = self.session.dialect();
        let statements = staged.action.statements(dialect, &staged.table);
        let verb = staged.action.verb();
        widgets::caps(
            ui,
            p,
            &format!("{} · {verb} · {}", staged.label, plural(statements.len(), "statement")),
        );
        let why = if self.session.can().roll_back_schema_changes {
            "Runs last, in the same transaction as the rest.".to_owned()
        } else {
            format!(
                "{} commits it as it runs, after any cell edits and schema changes.",
                self.session.server()
            )
        };
        ui.add(egui::Label::new(RichText::new(why).font(sans(12.0)).color(p.muted)).wrap());
        let badge = match staged.action {
            TableAction::Rename { .. } => alter::Badge::Rename,
            TableAction::Truncate { .. } => alter::Badge::Truncate,
            TableAction::Delete { .. } => alter::Badge::Drop,
        };
        let mut take_back = false;
        for (i, sql) in statements.iter().enumerate() {
            ui.horizontal_top(|ui| {
                schema_badge(ui, p, badge);
                let width = (ui.available_width() - 30.0).max(120.0);
                let job = crate::editor::highlight(&format!("{sql};"), p, dialect, font);
                ui.add(egui::Label::new(wrapped(ui, job, width)).selectable(true));
                if i == 0 && drop_button(ui, p).on_hover_text(format!("Take back the {verb}")).clicked() {
                    take_back = true;
                }
            });
        }
        take_back
    }

    /// One table's schema changes in the preview: why they run as they do,
    /// what stops them, each statement with × to take it back, and what the
    /// checks on the rows found.
    fn schema_preview(
        &self,
        ui: &mut Ui,
        p: &Palette,
        t: &changes::TableSchema,
        font: &egui::FontId,
    ) -> Option<alter::Change> {
        let dialect = self.session.dialect();
        let mut taken_back = None;
        let count = t.plan.as_ref().map_or(0, |plan| plan.statements().count());
        widgets::caps(ui, p, &format!("{} · schema · {}", t.label, plural(count, "statement")));
        let rebuild = t.plan.as_ref().is_ok_and(|plan| plan.rebuild);
        let why = match dialect {
            browse::Dialect::Postgres => {
                "Runs in one transaction, after any cell edits: all of it, or none.".to_owned()
            }
            browse::Dialect::Mysql => format!(
                "{} commits each schema change as it runs, so OttoSQL runs them in order, after any cell edits, \
                 and stops at the first that fails.",
                self.session.server()
            ),
            browse::Dialect::Sqlite if rebuild => {
                "SQLite can't change a column's type, NULL or default in place, nor drop one with a key, index or \
                 check on it, so OttoSQL rebuilds the table with every change in it, in one transaction, and puts \
                 back its indexes, triggers and views."
                    .to_owned()
            }
            browse::Dialect::Sqlite => "Runs in one transaction, after any cell edits.".to_owned(),
        };
        ui.add(egui::Label::new(RichText::new(why).font(sans(12.0)).color(p.muted)).wrap());
        let note = |ui: &mut Ui, text: &str, (fg, bg): (Color32, Color32), mark: &str| {
            Frame::new()
                .fill(bg)
                .corner_radius(6)
                .inner_margin(Margin::symmetric(10, 5))
                .outer_margin(Margin { left: 0, right: 0, top: 0, bottom: 2 })
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(format!("{mark} {text}")).font(sans(12.0)).color(fg))
                            .wrap(),
                    );
                });
        };
        if let Err(why) = &t.plan {
            note(ui, why, (p.err, p.err_tint), "✕");
        }
        for (_, why) in self.new_table_troubles().iter().filter(|(key, _)| *key == t.table) {
            note(ui, why, (p.err, p.err_tint), "✕");
        }
        for trouble in &t.troubles {
            let colors = if trouble.block { (p.err, p.err_tint) } else { (p.accent, p.accent_tint) };
            note(ui, &trouble.text, colors, if trouble.block { "✕" } else { "!" });
        }
        let mut passed = Vec::new();
        for (probe, _) in &t.probes {
            match self.probes.get(&(t.table.clone(), probe.clone())) {
                Some(Some(found)) => match found.level {
                    Level::Ok => passed.push(found.text.clone()),
                    Level::Warn => note(ui, &found.text, (p.accent, p.accent_tint), "!"),
                    Level::Block => note(ui, &found.text, (p.err, p.err_tint), "✕"),
                },
                _ => passed.push("Checking the rows, read-only…".to_owned()),
            }
        }
        if let Ok(plan) = &t.plan {
            for step in &plan.steps {
                ui.horizontal_top(|ui| {
                    schema_badge(ui, p, step.badge);
                    let width = (ui.available_width() - 30.0).max(120.0);
                    let job = crate::editor::highlight(&step.preview, p, dialect, font);
                    ui.add(egui::Label::new(wrapped(ui, job, width)).selectable(true));
                    if let Some(change) = &step.change
                        && drop_button(ui, p).clicked()
                    {
                        taken_back = Some(change.clone());
                    }
                });
                // The rebuild makes every change at once: each is listed, to take back one by one.
                if step.badge == alter::Badge::Rebuild && !t.described.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        ui.label(RichText::new("It makes:").font(sans(11.5)).color(p.muted));
                        for (text, change) in &t.described {
                            if rebuild_chip(ui, p, text).clicked() {
                                taken_back = Some(change.clone());
                            }
                        }
                    });
                }
            }
        }
        for text in passed {
            let color = if text.starts_with("Checking") { p.muted } else { p.ok };
            let mark = if text.starts_with("Checking") { "" } else { "✓ " };
            ui.label(RichText::new(format!("{mark}{text}")).font(sans(12.0)).color(color));
        }
        taken_back
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(confirm) = self.confirm.clone() else { return };
        let count = plural(self.changes.count(), "change");
        // Commit and Run ask only on Staging and Prod, which the tag after
        // their title says, as the toolbar's does (2026-12-11; "This is a
        // Staging connection." began the text before).
        let tag = Some(self.environment);
        let (title, body, button, kind, tag) = match confirm {
            Confirm::Commit => (
                format!("Commit {count} to “{}”?", self.name),
                {
                    let altered: Vec<String> =
                        self.changes.altered_tables().iter().map(|t| t.name.clone()).collect();
                    let actions: Vec<String> = self
                        .changes
                        .new_tables()
                        .iter()
                        .map(|(_, made)| format!("creating {}", made.name))
                        .chain(self.changes.actions().iter().map(action_phrase))
                        .collect();
                    commit_warning(
                        &count,
                        self.changes.tables(),
                        &altered,
                        &actions,
                        self.session.can(),
                        self.session.server(),
                    )
                },
                "Commit",
                if self.environment == Environment::Prod { Kind::Danger } else { Kind::Primary },
                tag,
            ),
            Confirm::Discard => (
                format!("Discard {count}?"),
                "They haven't been written to the database, and can't be brought back.".to_owned(),
                "Discard",
                Kind::Danger,
                None,
            ),
            Confirm::DropNewTable(generation) => {
                let name = self
                    .tabs
                    .iter()
                    .find(|t| t.id() == TabId::NewTable(generation))
                    .map(Tab::title)
                    .unwrap_or("New table")
                    .to_owned();
                (
                    format!("Throw away {name}?"),
                    "It hasn't been created, and what's in it can't be brought back.".to_owned(),
                    "Throw Away",
                    Kind::Danger,
                    None,
                )
            }
            Confirm::RunWrite { ref plan, .. } => {
                let writes: Vec<&Planned> = plan.iter().filter(|p| p.writes).collect();
                let title = match plan.len() {
                    1 => format!("Run this on “{}”?", self.name),
                    n => format!("Run {n} statements on “{}”?", self.name),
                };
                let what = match (plan.len(), writes.len()) {
                    (1, _) => "The statement changes data or schema".to_owned(),
                    (_, 1) => "1 of them changes data or schema".to_owned(),
                    (_, n) => format!("{n} of them change data or schema"),
                };
                let list: Vec<String> = writes
                    .iter()
                    .take(6)
                    .map(|p| {
                        let one_line = p.sql.split_whitespace().collect::<Vec<_>>().join(" ");
                        let cut: String = one_line.chars().take(70).collect();
                        let more = if cut.len() < one_line.len() { "…" } else { "" };
                        format!("line {}: {cut}{more}", p.line)
                    })
                    .collect();
                let body = format!(
                    "{what}:\n{}{}",
                    list.join("\n"),
                    if writes.len() > 6 { format!("\nand {} more", writes.len() - 6) } else { String::new() }
                );
                (
                    title,
                    body,
                    "Run",
                    if self.environment == Environment::Prod { Kind::Danger } else { Kind::Primary },
                    tag,
                )
            }
        };
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin::same(20));
        let mut answer = None;
        let modal = Modal::new(Id::unique(("ws-confirm", self.viewport))).frame(frame).show(ctx, |ui| {
            ui.set_width(400.0);
            widgets::dialog_title(ui, p, &title, tag);
            ui.add_space(2.0);
            ui.label(RichText::new(body).font(sans(13.0)).color(p.muted));
            if matches!(confirm, Confirm::RunWrite { .. }) {
                ui.add_space(12.0);
                let text = RichText::new("Don't ask again on Staging or Prod connections").font(sans(12.5));
                ui.checkbox(&mut self.dont_ask, text)
                    .on_hover_text("Settings → Query editor turns the question back on.");
            }
            ui.add_space(16.0);
            widgets::button_row(ui, |ui| {
                if widgets::button(ui, p, kind, button, true).clicked() {
                    answer = Some(true);
                }
                if widgets::button(ui, p, Kind::Outline, "Cancel", true).clicked() {
                    answer = Some(false);
                }
            });
        });
        if answer.is_none() && modal.should_close() {
            answer = Some(false);
        }
        let Some(yes) = answer else { return };
        self.confirm = None;
        match (confirm, yes) {
            (Confirm::Commit, true) => self.commit(ctx),
            (Confirm::Discard, true) => self.discard(),
            (Confirm::DropNewTable(generation), true) => self.drop_new_table(generation),
            (Confirm::RunWrite { tab, plan }, true) => {
                if self.dont_ask {
                    let mut running = settings::running(ctx);
                    running.confirm_writes = false;
                    settings::set_running(ctx, running);
                    self.save_settings = true;
                }
                self.run_plan(tab, plan, ctx);
            }
            (_, false) => {}
        }
    }

    fn tables_panel(&mut self, ui: &mut Ui, p: &Palette) {
        Panel::top("ws-tables-search")
            .resizable(false)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(12, 10)))
            .show(ui, |ui| {
                let filter = widgets::input(
                    ui,
                    p,
                    &mut self.filter,
                    // The names' own face and size, below.
                    InputOpts {
                        hint: "Filter",
                        mono: false,
                        size: Some(13.5),
                        clear: Some("Clear the list's filter"),
                        ..Default::default()
                    },
                );
                // "Filter": it finds views as well as tables (2026-10-29). The hint
                // isn't a name; screen readers get one that says what it filters.
                ui.ctx().accesskit_node_builder(filter.id, |node| node.set_label("Filter tables and views"));
            });
        // The table clicked, and whether to open it (a double-click, or Enter).
        let mut chosen = None;
        // A menu item picked on a table: a dialog to open, or `None` to take back what's staged.
        let mut menu: Option<(TableInfo, Option<Pick>)> = None;
        let mut export = None;
        let mut import = None;
        let mut open_on = None;
        let mut fold = None;
        // A function, procedure or sequence clicked, and whether to open it; a menu item on one.
        let mut picked = None;
        let mut object_menu = None;
        let mut copied_name = None;
        // A new table's row clicked: its tab comes forward.
        let mut new_table = None;
        let drafts = self.new_table_rows();
        ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            match &self.tables {
                Loadable::Loading => {
                    Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                            ui.label(RichText::new("Reading tables…").font(sans(12.5)).color(p.muted));
                        });
                    });
                }
                Loadable::Failed(f) => {
                    Frame::new().inner_margin(Margin::same(12)).show(ui, |ui| {
                        widgets::banner(ui, (p.err, p.err_tint), &f.message, f.hint.as_deref());
                    });
                }
                Loadable::Ready(list) => {
                    let query = self.filter.trim().to_lowercase();
                    let selected = self.selected.as_ref();
                    let staged: HashMap<&TableRef, usize> = list
                        .iter()
                        .map(|t| (&t.table, self.changes.count_in(&t.table)))
                        .filter(|(_, n)| *n > 0)
                        .collect();
                    let mut shown = 0;
                    // Tables, then views, each under a heading that folds
                    // (decided 2026-10-26). A filter shows every match, folded
                    // or not; a heading with nothing under it isn't shown.
                    // One schema at a time, where there's more than one (WS-18).
                    let in_schema = self.picked_schema.as_deref();
                    for (group, title) in [(Group::Tables, "Tables"), (Group::Views, "Views")] {
                        let all: Vec<&TableInfo> = list
                            .iter()
                            .filter(|t| t.table.is_view == (group == Group::Views))
                            .filter(|t| in_schema.is_none() || t.table.schema.as_deref() == in_schema)
                            .collect();
                        let matched: Vec<&TableInfo> = all
                            .iter()
                            .copied()
                            .filter(|t| {
                                query.is_empty() || shown_name(t, in_schema).to_lowercase().contains(&query)
                            })
                            .collect();
                        // New tables, after the tables, in the schema shown (2026-12-12).
                        let new_here: Vec<&(u64, TableInfo)> = drafts
                            .iter()
                            .filter(|_| group == Group::Tables)
                            .filter(|(_, info)| {
                                in_schema.is_none() || info.table.schema.as_deref() == in_schema
                            })
                            .collect();
                        if matched.is_empty() && new_here.is_empty() {
                            continue;
                        }
                        let folded = self.folded.contains(&group) && query.is_empty();
                        let count = if query.is_empty() {
                            all.len().to_string()
                        } else {
                            format!("{} of {}", matched.len(), all.len())
                        };
                        if group_heading(ui, p, title, &count, folded, shown == 0).clicked()
                            && query.is_empty()
                        {
                            fold = Some(group);
                        }
                        if folded {
                            shown += matched.len() + new_here.len();
                            continue;
                        }
                        for info in matched {
                            shown += 1;
                            let pending = staged.get(&info.table).copied().unwrap_or(0);
                            let mark = self.list_mark(info, pending);
                            let label = shown_name(info, in_schema);
                            let row = table_row(ui, p, info, label, selected == Some(&info.table), &mark);
                            let enter = row.has_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            if row.double_clicked() || enter {
                                chosen = Some((info.clone(), true));
                            } else if row.clicked() {
                                chosen = Some((info.clone(), false));
                            }
                            // Export it (proposal 22); rename, truncate or delete a table (WS-11).
                            row.context_menu(|ui| {
                                // First, which of its views to open it on (WS-16,
                                // design/table-menu-views.html); a view has no diagram.
                                let views = if info.table.is_view { &TABLE_VIEWS[..2] } else { &TABLE_VIEWS };
                                if let Some(view) = views_submenu(ui, views) {
                                    open_on = Some((info.clone(), view));
                                    ui.close();
                                }
                                ui.separator();
                                if !info.table.is_view && ui.button("Import into…").clicked() {
                                    import = Some(info.clone());
                                }
                                if ui.button("Export…").clicked() {
                                    export = Some(info.clone());
                                }
                                if !info.table.is_view {
                                    ui.separator();
                                    let verb = self.changes.action(&info.table).map(TableAction::verb);
                                    if let Some(verb) = verb {
                                        if ui.button(format!("Take back the {verb}")).clicked() {
                                            menu = Some((info.clone(), None));
                                        }
                                        ui.separator();
                                    }
                                    let free = verb.is_none();
                                    for (pick, text) in
                                        [(Pick::Rename, "Rename…"), (Pick::Truncate, "Truncate…")]
                                    {
                                        if ui.add_enabled(free, egui::Button::new(text)).clicked() {
                                            menu = Some((info.clone(), Some(pick)));
                                        }
                                    }
                                    ui.separator();
                                    let delete =
                                        RichText::new("Delete…").color(if free { p.err } else { p.faint });
                                    if ui.add_enabled(free, egui::Button::new(delete)).clicked() {
                                        menu = Some((info.clone(), Some(Pick::Delete)));
                                    }
                                }
                                widgets::menu_width(ui);
                            });
                        }
                        for (generation, info) in new_here {
                            shown += 1;
                            let on = self.active == Some(TabId::NewTable(*generation));
                            let label = if info.label.is_empty() { "new table" } else { info.label.as_str() };
                            let row = table_row(ui, p, info, label, on, &ListMark::New);
                            let enter = row.has_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            if row.clicked() || enter {
                                new_table = Some(*generation);
                            }
                        }
                    }
                    // Then functions, procedures and sequences (WS-1, proposal 24), as the
                    // tables and views are: a group with nothing in it isn't shown.
                    let objects = match &self.objects {
                        Loadable::Ready(objects) => objects.as_slice(),
                        _ => &[],
                    };
                    use crate::db::routines::Kind as ObjectKind;
                    for (group, kind, title) in [
                        (Group::Functions, ObjectKind::Function, "Functions"),
                        (Group::Procedures, ObjectKind::Procedure, "Procedures"),
                        (Group::Sequences, ObjectKind::Sequence, "Sequences"),
                    ] {
                        let all: Vec<&crate::db::routines::Object> = objects
                            .iter()
                            .filter(|o| o.kind == kind)
                            .filter(|o| in_schema.is_none() || Some(o.schema.as_str()) == in_schema)
                            .collect();
                        let name = |o: &crate::db::routines::Object| {
                            if in_schema.is_some() { o.name.clone() } else { o.label.clone() }
                        };
                        let matched: Vec<&crate::db::routines::Object> = all
                            .iter()
                            .copied()
                            .filter(|o| query.is_empty() || name(o).to_lowercase().contains(&query))
                            .collect();
                        if matched.is_empty() {
                            continue;
                        }
                        let folded = self.folded.contains(&group) && query.is_empty();
                        let count = if query.is_empty() {
                            all.len().to_string()
                        } else {
                            format!("{} of {}", matched.len(), all.len())
                        };
                        if group_heading(ui, p, title, &count, folded, shown == 0).clicked()
                            && query.is_empty()
                        {
                            fold = Some(group);
                        }
                        if folded {
                            shown += matched.len();
                            continue;
                        }
                        for object in matched {
                            shown += 1;
                            let row = objects::object_row(
                                ui,
                                p,
                                object,
                                &name(object),
                                self.picked.as_ref() == Some(object),
                            );
                            let enter = row.has_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            if row.double_clicked() || enter {
                                picked = Some((object.clone(), true));
                            } else if row.clicked() {
                                picked = Some((object.clone(), false));
                            }
                            row.context_menu(|ui| {
                                if ui.button("Open").clicked() {
                                    picked = Some((object.clone(), true));
                                    ui.close();
                                }
                                if ui.button("Open in SQL tab").clicked() {
                                    object_menu = Some((object.clone(), objects::Then::Sql));
                                    ui.close();
                                }
                                if object.kind != ObjectKind::Sequence
                                    && ui.button("Call in SQL tab").clicked()
                                {
                                    object_menu = Some((object.clone(), objects::Then::Call));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Copy Name").clicked() {
                                    ui.ctx().copy_text(object.label.clone());
                                    copied_name = Some(object.label.clone());
                                    ui.close();
                                }
                                widgets::menu_width(ui);
                            });
                        }
                    }
                    if shown == 0 {
                        Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
                            let text = if list.is_empty() { "No tables yet" } else { "Nothing matches" };
                            ui.label(RichText::new(text).font(sans(12.5)).color(p.muted));
                        });
                    }
                }
            }
        });
        if let Some(group) = fold
            && !self.folded.remove(&group)
        {
            self.folded.insert(group);
        }
        match chosen {
            Some((info, true)) => self.open_table(info, ui.ctx()),
            Some((info, false)) => {
                self.selected = Some(info.table);
                self.picked = None;
            }
            None => {}
        }
        match picked {
            Some((object, true)) => self.open_object(object, ui.ctx()),
            Some((object, false)) => {
                self.picked = Some(object);
                self.selected = None;
            }
            None => {}
        }
        if let Some((object, then)) = object_menu {
            self.object_menu(object, then, ui.ctx());
        }
        if let Some(name) = copied_name {
            self.notify(format!("Copied {name}"));
        }
        if let Some(generation) = new_table {
            self.activate(TabId::NewTable(generation));
        }
        if let Some(info) = export {
            self.open_export(export::Target::Table(info), ui.ctx());
        }
        if let Some(info) = import {
            self.open_import(Some(info), ui.ctx());
        }
        if let Some((info, view)) = open_on {
            self.open_on(info, view, ui.ctx());
        }
        match menu {
            Some((info, Some(pick))) => self.open_table_dialog(pick, info),
            Some((info, None)) => {
                let before = self.changes.clone();
                self.changes.take_back_action(&info.table);
                self.history.record(before, &self.changes, &info.table);
            }
            None => {}
        }
    }

    /// What the tables list shows beside a table: what's staged on it.
    fn list_mark(&self, info: &TableInfo, staged: usize) -> ListMark {
        if let Some(action) = self.changes.action(&info.table) {
            return match action {
                TableAction::Rename { to } => ListMark::Rename(to.clone()),
                TableAction::Truncate { .. } => ListMark::Truncate,
                TableAction::Delete { .. } => ListMark::Delete,
            };
        }
        if self.changes.emptied_with(&info.table).is_some() {
            return ListMark::Truncate;
        }
        let view_goes = |a: &changes::Staged| matches!(&a.action, TableAction::Delete { views, .. } if views.contains(&info.table));
        if info.table.is_view && self.changes.actions().iter().any(view_goes) {
            return ListMark::Delete;
        }
        if staged > 0 { ListMark::Staged(staged) } else { ListMark::None }
    }

    fn main(&mut self, ui: &mut Ui, p: &Palette) {
        Panel::top("ws-tabs")
            .exact_size(34.0)
            .resizable(false)
            .frame(Frame::new().fill(p.panel))
            .show(ui, |ui| self.tab_bar(ui, p));
        match self.active {
            Some(TabId::Table(generation)) => self.table_view(generation, ui, p),
            Some(TabId::Query(id)) => self.query_view(id, ui, p),
            Some(TabId::Object(generation)) => self.object_view(generation, ui, p),
            Some(TabId::NewTable(generation)) => self.new_table_view(generation, ui, p),
            Some(TabId::History(generation)) => self.history_view(generation, ui, p),
            None => {
                let keys = widgets::shortcut_label(ui.ctx(), &NEW_QUERY);
                let text =
                    format!("Double-click a table on the left to open it, or press {keys} for a query.");
                empty(ui, p, &text);
            }
        }
    }

    fn tab_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let mut select = None;
        let mut close = None;
        let reveal = std::mem::take(&mut self.reveal_tab);
        // Just the tabs: SQL, which opens a query tab, is in the toolbar.
        // Tabs past the bar's width scroll sideways.
        ScrollArea::horizontal()
            .id_salt("ws-tab-strip")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.horizontal(|ui| {
                    for tab in &self.tabs {
                        let active = self.active == Some(tab.id());
                        let (response, closed) = self::tab(ui, p, tab.title(), active, true);
                        if active && reveal {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            select = Some(tab.id());
                        }
                        if closed {
                            close = Some(tab.id());
                        }
                    }
                });
            });
        if let Some(id) = select {
            self.activate(id);
        }
        if let Some(id) = close {
            self.close_tab_asked(id);
        }
    }

    /// A new query tab, with the row limit last picked.
    fn new_query(&mut self, ctx: &egui::Context) {
        self.queries_opened += 1;
        let limit = settings::running(ctx).row_limit;
        self.tabs.push(Tab::Query(QueryTab::new(
            self.queries_opened,
            self.session.dialect(),
            self.session.server(),
            limit,
        )));
        self.activate(TabId::Query(self.queries_opened));
    }

    fn query_view(&mut self, id: u64, ui: &mut Ui, p: &Palette) {
        let schema = &self.schema;
        let Some(query) = query_mut(&mut self.tabs, id) else {
            self.active = None;
            return;
        };
        let request = query.ui(ui, p, schema);
        self.ask_columns(request.wants_columns, ui.ctx());
        if let Some(ask) = request.ask {
            self.ask_ai(id, ask, ui.ctx());
        }
        self.open_ai_settings |= request.open_settings;
        if let Some(notice) = request.notice {
            self.notify(notice);
        }
        if let Some(limit) = request.limit {
            let mut running = settings::running(ui.ctx());
            running.row_limit = limit;
            settings::set_running(ui.ctx(), running);
            self.save_settings = true;
        }
        if request.stop {
            self.stop_run(id, ui.ctx());
        }
        if request.export {
            self.open_export(export::Target::Query(id), ui.ctx());
        }
        if let Some(plan) = request.run {
            let writes = plan.iter().any(|p| p.writes);
            let ask = settings::running(ui.ctx()).confirm_writes;
            if self.environment.is_guarded() && writes && ask {
                self.dont_ask = false;
                self.confirm = Some(Confirm::RunWrite { tab: id, plan });
            } else {
                self.run_plan(id, plan, ui.ctx());
            }
        }
    }

    /// Runs a query tab's statements in order on the window's query
    /// connection, stopping at the first that fails.
    fn run_plan(&mut self, tab: u64, plan: Vec<Planned>, ctx: &egui::Context) {
        let Some(query) = query_mut(&mut self.tabs, tab) else { return };
        if query.is_running() {
            return;
        }
        let run = query.started(plan.clone());
        let stop = Stop::new(self.session.clone());
        query.stop = Some(stop.clone());
        let (session, console, tx, ctx, viewport) =
            (self.session.clone(), self.console.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        let schema = self.query_schema().map(str::to_owned);
        self.runtime.spawn(async move {
            let send = |msg| {
                let _ = tx.send(msg);
                ctx.request_repaint_of(viewport);
            };
            let mut console = console.lock().await;
            // A connection that's gone is found before anything's sent: let go
            // quietly if it held nothing, the run going on on a new one; if it
            // held a transaction, settings or temporary tables, the run stops
            // and says what went with it (design/reconnect.html).
            if let Some(kept) = console.as_mut()
                && !kept.answers().await
                && let Some(gone) = console.take()
            {
                let not_run = QueryError::not_run(gone.held());
                gone.discard();
                if let Some(error) = not_run {
                    send(Msg::StepDone { tab, run, index: 0, result: Err(error) });
                    return;
                }
            }
            if console.is_none() {
                match session.console().await {
                    Ok(taken) => *console = Some(taken),
                    Err(failure) => {
                        let result = Err(QueryError::plain(failure));
                        send(Msg::StepDone { tab, run, index: 0, result });
                        return;
                    }
                }
            }
            // A name without a schema means the window's picked one first (WS-18).
            if let Some(connection) = console.as_mut()
                && let Err(failure) = connection.follow_schema(schema.as_deref()).await
            {
                let result = Err(QueryError::plain(failure));
                send(Msg::StepDone { tab, run, index: 0, result });
                return;
            }
            for (index, step) in plan.iter().enumerate() {
                send(Msg::StepStarted { tab, run, index });
                let mut result = match console.as_mut() {
                    Some(connection) => {
                        let result =
                            crate::db::query::run_stoppable(connection, &step.sql, step.keep, &stop).await;
                        if result.is_ok() {
                            connection.ran(&step.statement, step.line);
                        }
                        result
                    }
                    None => unreachable!("the console was just set"),
                };
                let failed = result.is_err();
                // A broken connection is let go, so the next run takes a fresh one,
                // and says what went with it. Any other failure keeps it, and a
                // transaction open on it (until 2026-12-18 one without a position
                // or hint gave it back to the pool, where MySQL's next START
                // TRANSACTION committed its writes).
                if let Err(error) = &mut result
                    && error.failure.broken
                    && let Some(broken) = console.take()
                {
                    if let Some(note) = broken.held().lost_note() {
                        error.failure.hint = Some(match error.failure.hint.take() {
                            Some(how) => format!("{how}. {note}"),
                            None => note,
                        });
                    }
                    broken.discard();
                }
                send(Msg::StepDone { tab, run, index, result });
                if failed {
                    break;
                }
            }
        });
    }

    /// Sends a query tab's question to the AI: runs EXPLAIN on its SQL first
    /// when Settings → AI allows, reads the schema when the thread is new,
    /// then sends the whole conversation.
    fn ask_ai(&mut self, tab: u64, ask: AiAsk, ctx: &egui::Context) {
        let settings = settings::ai(ctx);
        let service = ai::service(ctx);
        let model_name = ai_panel::model_name(ctx);
        let Some(query) = query_mut(&mut self.tabs, tab) else { return };
        let thread = &mut query.ai.thread;
        let (Some(key), Some(model)) = (service.key(&settings), settings.model()) else {
            thread.busy = None;
            let error = "Set up the AI in Settings → AI first.".to_owned();
            thread.messages.push(Message::Failed { error, question: ask.message });
            return;
        };
        // Not for a fix: the statement failed, so EXPLAIN would too.
        let explain = settings.explain && ask.attached.as_ref().is_some_and(|a| !a.failed);
        if explain {
            thread.busy = Some((Instant::now(), "Running EXPLAIN…"));
        }
        // The conversation before this question, which goes last once its plan is in.
        let mut turns: Vec<Turn> = thread.turns();
        turns.pop();
        let schema = query.ai.schema.clone();
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        let (provider, server) = (settings.provider, session.server());
        let api = service.api_for(&settings);
        let handle = self.runtime.spawn(async move {
            let task = tokio::task::id();
            let send = |msg| {
                let _ = tx.send(msg);
                ctx.request_repaint_of(viewport);
            };
            let mut plan = None;
            if let Some(attached) = ask.attached.as_ref().filter(|_| explain) {
                let result = check::explain(&session, &attached.text).await;
                plan = Some(result.as_ref().map(|p| p.text.clone()).map_err(|f| f.message.clone()));
                send(Msg::AiExplained { tab, task, result });
            }
            // The schema is read again only when its mark says it has changed
            // since the chat last read it, far quicker to read than the schema.
            let mark = check::schema_mark(&session).await.ok().flatten();
            let (schema, read, changed) = match schema {
                Some(saved) if mark.is_some() && saved.mark == mark => (saved.text, None, false),
                before => match check::schema_text(&session, SCHEMA_BUDGET).await {
                    Ok(text) => {
                        let text: Arc<str> = Arc::from(text);
                        // Not when only the tables' sizes moved.
                        let changed = before
                            .is_some_and(|b| check::schema_shape(&b.text) != check::schema_shape(&text));
                        (text.clone(), Some(ai_panel::SavedSchema { text, mark }), changed)
                    }
                    Err(f) => match before {
                        // The schema read before, rather than none.
                        Some(before) => (before.text, None, false),
                        // Asked anyway; the AI is told why it has no schema, and it's read again next time.
                        None => {
                            let text = format!("(OttoSQL couldn't read the schema: {})\n", f.message);
                            (Arc::from(text), None, false)
                        }
                    },
                },
            };
            let mut sent = prompt::question(&ask.words, ask.attached.as_ref(), plan.as_ref());
            if changed {
                sent.push_str(prompt::SCHEMA_CHANGED);
            }
            turns.push(Turn { from_user: true, text: sent.clone(), raw: None });
            let system = prompt::system(server, &schema, settings.explain);
            let result = api.complete(provider, &key, &model, &system, &turns).await;
            send(Msg::AiReplied {
                tab,
                task,
                message: ask.message,
                sent,
                schema: read,
                model: model_name,
                provider,
                result,
            });
        });
        if let Some(query) = query_mut(&mut self.tabs, tab) {
            query.ai.task = Some(handle.abort_handle());
        }
    }

    /// Fetches the columns of tables a query names, once each, for autocomplete.
    fn ask_columns(&mut self, labels: Vec<String>, ctx: &egui::Context) {
        let named: Vec<(String, TableRef)> =
            self.query_labels().into_iter().map(|(label, t)| (label, t.table.clone())).collect();
        for label in labels {
            if !self.columns_asked.insert(label.to_lowercase()) {
                continue;
            }
            let Some((label, table)) = named.iter().find(|(l, _)| l.eq_ignore_ascii_case(&label)).cloned()
            else {
                continue;
            };
            let (session, tx, ctx, viewport) =
                (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
            self.runtime.spawn(async move {
                let result = browse::columns(&session, &table).await;
                let _ = tx.send(Msg::Columns { label, result });
                ctx.request_repaint_of(viewport);
                // Then its foreign keys, for JOIN's suggestions; a view has none to read.
                if let Ok(structure) = crate::db::structure::structure(&session, &table).await {
                    let _ = tx.send(Msg::Links { table, structure: Box::new(structure) });
                    ctx.request_repaint_of(viewport);
                }
            });
        }
    }

    fn table_view(&mut self, generation: u64, ui: &mut Ui, p: &Palette) {
        // Reopened behind another tab, and shown now: it reads its table.
        if let Some(open) = table_mut(&mut self.tabs, generation)
            && std::mem::take(&mut open.asleep)
        {
            let info = open.info.clone();
            self.load_shape(generation, &info, ui.ctx());
            self.load_structure(generation, ui.ctx());
        }
        let Some(open) = table_mut(&mut self.tabs, generation) else {
            self.active = None;
            return;
        };
        // The Data | Structure | Diagram switch, with what the table is beside it (WS-9).
        let before = open.view;
        let (dialect, can) = (self.session.dialect(), self.session.can());
        let conditions = (!open.showing.view.filter.is_empty())
            .then(|| filters::read_rows(&open.showing.view.filter, dialect, &open.filter_columns(can)))
            .flatten()
            .map(|(rows, _)| rows.len());
        let strip = Panel::top(("table-strip", generation))
            .resizable(false)
            .frame(Frame::new().fill(p.surface).inner_margin(Margin::symmetric(12, 7)))
            .show(ui, |ui| table_strip(ui, p, open, conditions))
            .inner;
        if strip.add_row {
            self.grid_command(generation, grid::Command::AddRow, ui.ctx());
        }
        if strip.flip_filters {
            self.toggle_filters(ui.ctx());
        }
        if strip.flip_rows {
            self.toggle_row_panel(generation, ui.ctx());
        }
        self.save_settings |= strip.sections_flipped;
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let view = open.view;
        let data = view == TableView::Data;
        if view != before {
            self.load_structure(generation, ui.ctx());
            self.view_changed(generation);
        }
        if view == TableView::Diagram {
            self.diagram_view(generation, ui, p);
            return;
        }
        // Beside the grid and its SQL bar, under the strip, as the DDL panel is beside Structure's lists.
        if data {
            self.row_panel(generation, ui, p);
        }
        self.filter_bar(generation, ui, p);
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        if open.view == TableView::Structure {
            let events = match &open.structure {
                Some(Loadable::Ready(s)) => {
                    let table = &open.info.table;
                    let findings: HashMap<Probe, Finding> = self
                        .probes
                        .iter()
                        .filter(|((t, _), found)| t == table && found.is_some())
                        .map(|((_, probe), found)| (probe.clone(), found.clone().unwrap()))
                        .collect();
                    let tables = match &self.tables {
                        Loadable::Ready(list) => list.as_slice(),
                        _ => &[],
                    };
                    let staging = structure::Staging {
                        table,
                        alter: self.changes.alter(table),
                        findings: &findings,
                        tables,
                        others: &self.others,
                        editable: !self.committing
                            && matches!(open.shape, Loadable::Ready(_))
                            && !table.is_view,
                        can: self.session.can(),
                        name_taken: false,
                    };
                    structure::show(ui, p, &mut open.structure_view, s, dialect, generation, &staging)
                }
                Some(Loadable::Failed(f)) => {
                    Frame::new().inner_margin(Margin::same(20)).show(ui, |ui| {
                        widgets::banner(ui, (p.err, p.err_tint), &f.message, f.hint.as_deref());
                    });
                    Vec::new()
                }
                _ => {
                    empty(ui, p, &format!("Reading the structure of {}…", open.info.label));
                    Vec::new()
                }
            };
            self.structure_events(generation, events, ui.ctx());
            return;
        }
        match &open.shape {
            Loadable::Loading => {
                let text = format!("Opening {}…", open.info.label);
                empty(ui, p, &text);
            }
            Loadable::Failed(f) => {
                Frame::new().inner_margin(Margin::same(20)).show(ui, |ui| {
                    widgets::banner(ui, (p.err, p.err_tint), &f.message, f.hint.as_deref());
                });
            }
            Loadable::Ready(shape) => {
                let ctx = ui.ctx().clone();
                let table = open.info.table.clone();
                // An open cell editor may stage its value this frame: keep what was before, for undo.
                let before = open.grid.is_editing().then(|| self.changes.clone());
                let waited = open.awaited.as_ref().map(|awaited| awaited.since.elapsed());
                let slow = waited.is_some_and(|waited| waited >= DIM_AFTER);
                let top = ui.available_rect_before_wrap().center_top();
                let mut source = grid_source!(self, open, shape, &ctx);
                // A followed key's row takes the cursor once it's here, or not at all if it isn't.
                if let Some(cell) = open.pick
                    && open.awaited.is_none()
                {
                    if cell.row >= source.row_count() {
                        open.pick = None;
                    } else if let RowState::Ready(_) = source.row(cell.row) {
                        open.grid.select(cell);
                        open.pick = None;
                    }
                }
                // Each tab's grid keeps its own scroll position.
                let output = ui
                    .push_id(("table-tab", generation), |ui| {
                        if slow {
                            ui.multiply_opacity(0.42);
                        }
                        grid::show(ui, p, &open.info.label, &open.columns, &mut open.grid, &mut source)
                    })
                    .inner;
                let shown = source.row_count();
                drop(source);
                let no_rows = no_rows_note(ui, p, open, top, shown);
                if no_rows == Some(NoRowsAsk::ClearFilter) {
                    self.clear_filter_clicked = true;
                    ctx.request_repaint();
                }
                let info = open.info.clone();
                if let Some(waited) = waited {
                    if slow && waiting_note(ui, p, open, top, waited, dialect) {
                        self.stop_clicked = true;
                        ctx.request_repaint();
                    }
                    // To dim, and to count the seconds.
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                if let Some(before) = before {
                    self.history.record(before, &self.changes, &table);
                }
                if let Some(message) = output.message {
                    self.message = Some((message, Instant::now()));
                }
                open.stats.rows = shape.rows;
                open.stats.visible = output.visible;
                open.stats.cache = open.cache.stats();
                open.stats.window = open.showing.window(shape.rows);
                open.stats.page = open.showing.page;
                open.stats.pages = open.showing.pages(shape.rows);
                open.stats.waiting = open.awaited.is_some();
                let mut sort_by = None;
                if let Some(col) = output.sort {
                    sort_by = open.columns.get(col).map(|c| c.name.clone());
                }
                if let Some(command) = output.command {
                    self.grid_command(generation, command, &ctx);
                }
                match no_rows {
                    Some(NoRowsAsk::InsertRow) => self.grid_command(generation, grid::Command::AddRow, &ctx),
                    Some(NoRowsAsk::Import) => self.open_import(Some(info), &ctx),
                    Some(NoRowsAsk::ClearFilter) | None => {}
                }
                if let Some(copy) = &output.copy_as {
                    self.copy_as_in(generation, copy, &ctx);
                }
                if let Some(column) = sort_by
                    && let Some(open) = table_mut(&mut self.tabs, generation)
                {
                    // Only the sort runs: a half-typed WHERE stays as it is.
                    let asked = open.asked().clone();
                    let order = filters::next_order(&asked.view.order, dialect, &column);
                    open.bar.order = order.clone();
                    if open.bar.error.as_ref().is_some_and(|e| e.in_order) {
                        open.bar.error = None;
                    }
                    let view = RowsView { filter: asked.view.filter, order };
                    let wanted = Showing { view, limit: asked.limit, page: 0 };
                    self.show_rows(generation, wanted, &ctx);
                }
            }
        }
    }

    /// Goes to another sort or page of a table tab. Rows already here show at
    /// once; others show when they come, and the last one asked for wins.
    fn show_rows(&mut self, generation: u64, wanted: Showing, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        if !matches!(open.shape, Loadable::Ready(_)) {
            return;
        }
        // A count for a filter no longer asked for stops too.
        let asked_filter = open.asked().view.filter.clone();
        if wanted.view.filter != asked_filter {
            open.counting = None;
            open.early_count = None;
        }
        if wanted == open.showing {
            open.awaited = None;
            return;
        }
        let same_rows = wanted.view == open.showing.view && wanted.limit == open.showing.limit;
        if same_rows && open.cache.is_ready(wanted.page) {
            open.awaited = None;
            open.showing = wanted;
            open.grid.back_to_top();
            return;
        }
        self.fetch_rows(generation, wanted, ctx);
    }

    /// Fetches the rows asked for; those on screen stay until they come.
    fn fetch_rows(&mut self, generation: u64, wanted: Showing, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        let asked_filter = open.asked().view.filter.clone();
        open.fetches += 1;
        let mut cache = PageCache::for_limit(wanted.limit);
        cache.mark_loading(wanted.page);
        let stop = Stop::new(self.session.clone());
        let fetch = PageFetch {
            session: self.session.clone(),
            reader: self.reader.clone(),
            tx: self.tx.clone(),
            ctx: ctx.clone(),
            viewport: self.viewport,
            table: open.info.table.clone(),
            shape: shape.clone(),
            view: wanted.view.clone(),
            generation,
            fetch: open.fetches,
            stop: Some(stop.clone()),
        };
        if wanted.view.filter != asked_filter && !wanted.view.filter.is_empty() {
            let (reader, tx, ctx, viewport) =
                (self.reader.clone(), self.tx.clone(), ctx.clone(), self.viewport);
            let (table, filter) = (open.info.table.clone(), wanted.view.filter.clone());
            let stop = Stop::new(self.session.clone());
            open.counting = Some(StopOnDrop { stop: Some(stop.clone()), runtime: self.runtime.clone() });
            self.runtime.spawn(async move {
                let result = browse::count_rows(&reader, &table, &filter, &stop).await;
                let _ = tx.send(Msg::FilterCounted { generation, filter, result });
                ctx.request_repaint_of(viewport);
            });
        }
        fetch.start(&self.runtime, wanted.page, cache.page_rows());
        // In place of any before it, whose fetch stops as that one goes.
        open.awaited = Some(Awaited {
            showing: wanted,
            cache,
            fetch: open.fetches,
            since: Instant::now(),
            stop: StopOnDrop { stop: Some(stop), runtime: self.runtime.clone() },
            keep_place: false,
        });
    }

    /// The SQL bar and the Filters panel, for a table tab showing its rows.
    fn filter_bar(&mut self, generation: u64, ui: &mut Ui, p: &Palette) {
        let d = self.session.dialect();
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        if open.view != TableView::Data || !matches!(open.shape, Loadable::Ready(_)) {
            return;
        }
        let applied = open.asked().view.clone();
        if !open.bar.visible(&applied) {
            return;
        }
        let columns = open.filter_columns(self.session.can());
        let tint = structure::selected(p);
        let action = Panel::top(("filter-bar", generation))
            .resizable(false)
            .frame(Frame::new().fill(p.surface).inner_margin(Margin::symmetric(12, 6)))
            .show(ui, |ui| filters::bar(ui, p, tint, &mut open.bar, &applied, d, &columns))
            .inner;
        if let Some(action) = action {
            self.bar_action(generation, action, ui.ctx());
        }
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        if open.bar.open {
            let top_right = ui.available_rect_before_wrap().right_top() + vec2(-12.0, 6.0);
            let blocked = filter_blocker(ui.ctx());
            let action =
                filters::panel(ui, p, &mut open.bar, d, &columns, top_right, generation, blocked.as_deref());
            if let Some(action) = action {
                self.bar_action(generation, action, ui.ctx());
            }
        }
    }

    fn bar_action(&mut self, generation: u64, action: BarAction, ctx: &egui::Context) {
        let d = self.session.dialect();
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let columns = open.filter_columns(self.session.can());
        let asked = open.asked().view.clone();
        match action {
            BarAction::Apply => {
                if self.run_bar(generation, ctx)
                    && let Some(open) = table_mut(&mut self.tabs, generation)
                {
                    open.bar.open = false;
                    open.bar.note = None;
                    open.bar.warning = None;
                }
            }
            BarAction::ClearFilter => {
                open.bar.filter.clear();
                open.bar.describe.clear();
                open.bar.asking = None;
                open.bar.note = None;
                open.bar.warning = None;
                open.bar.order = asked.order;
                open.bar.read_rows(d, &columns);
                self.run_bar(generation, ctx);
            }
            BarAction::Reset | BarAction::Clear => {
                open.bar.filter.clear();
                open.bar.order.clear();
                open.bar.describe.clear();
                open.bar.asking = None;
                open.bar.note = None;
                open.bar.warning = None;
                open.bar.written = None;
                open.bar.any = false;
                open.bar.read_rows(d, &columns);
                open.bar.open = action == BarAction::Reset;
                self.run_bar(generation, ctx);
            }
            BarAction::ClearOrder => {
                open.bar.order.clear();
                self.run_bar(generation, ctx);
            }
            BarAction::Describe => self.describe_rows(generation, ctx),
            BarAction::OpenSettings => self.open_ai_settings = true,
            BarAction::Close => {
                open.bar.open = false;
                open.bar.asking = None;
                open.bar.note = None;
                open.bar.warning = None;
                // With no filter the bar goes, and an ORDER BY typed there and not run goes with it.
                if !open.bar.visible(&asked) || open.bar.error.as_ref().is_some_and(|e| e.in_order) {
                    open.bar.order = asked.order;
                    open.bar.error = None;
                }
            }
            BarAction::RevertFilter => {
                open.bar.filter = asked.filter;
                open.bar.read_rows(d, &columns);
                open.bar.error = None;
            }
            BarAction::RevertOrder => {
                open.bar.order = asked.order;
                open.bar.error = None;
            }
        }
    }

    /// Runs the filter and sort a reopened tab had, once its columns are known,
    /// as ↩ in the bar would (WIN-8): checked as anything there is (AI-11), and
    /// what fails stays in the bar saying why. A sort by a column gone since
    /// goes, as it does on Refresh.
    fn reapply_rows(&mut self, generation: u64, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        let Some(rows) = open.reapply.take() else { return };
        let terms = clause::order_terms(&rows.order, self.session.dialect());
        let known = |name: &str| shape.columns.iter().any(|c| c.name.eq_ignore_ascii_case(name));
        let gone = terms.iter().flatten().any(|(name, _)| !known(name));
        open.bar.filter = rows.filter;
        open.bar.order = if gone { String::new() } else { rows.order };
        self.run_bar(generation, ctx);
    }

    /// Runs what's in the bar. False if it can't go to the server as it is.
    fn run_bar(&mut self, generation: u64, ctx: &egui::Context) -> bool {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return false };
        let view =
            RowsView { filter: open.bar.filter.trim().to_owned(), order: open.bar.order.trim().to_owned() };
        let problem = clause::problem(&view.filter)
            .map(|message| (false, message))
            .or_else(|| clause::problem(&view.order).map(|message| (true, message)));
        if let Some((in_order, message)) = problem {
            open.bar.error = Some(BarError { in_order, message: message.to_owned(), broken: false });
            return false;
        }
        open.bar.error = None;
        open.bar.filter.clone_from(&view.filter);
        open.bar.order.clone_from(&view.order);
        let limit = open.asked().limit;
        self.show_rows(generation, Showing { view, limit, page: 0 }, ctx);
        true
    }

    /// Asks the AI to write what's described in the Filters panel: it goes in
    /// the bar, and waits there to be read and run (AI-3).
    fn describe_rows(&mut self, generation: u64, ctx: &egui::Context) {
        let settings = settings::ai(ctx);
        let service = ai::service(ctx);
        let server = self.session.server();
        if filter_blocker(ctx).is_some() {
            return;
        }
        let (Some(key), Some(model)) = (service.key(&settings), settings.model()) else {
            return;
        };
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        let words = open.bar.describe.trim().to_owned();
        if words.is_empty() || open.bar.asking.is_some() {
            return;
        }
        let columns: Vec<(String, String)> =
            shape.columns.iter().map(|c| (c.name.clone(), c.type_name.clone())).collect();
        let (table, label) = (open.info.table.clone(), open.info.label.clone());
        open.bar.asks += 1;
        let ask = open.bar.asks;
        open.bar.asking = Some(ask);
        open.bar.note = None;
        open.bar.warning = None;
        // All this has to reach the database with, so it has nothing to write with.
        let reader = self.reader.clone();
        let (tx, ctx, viewport) = (self.tx.clone(), ctx.clone(), self.viewport);
        let provider = settings.provider;
        let api = service.api_for(&settings);
        self.runtime.spawn(async move {
            // Asked anyway without them, on the table's own columns. Names and types only.
            let references =
                check::references_text(&reader, &table, REFERENCES_BUDGET).await.unwrap_or_default();
            let system = prompt::filter_system(server, &label, &columns, &references);
            let turns = [Turn { from_user: true, text: words, raw: None }];
            // The API and key end with this block: no row is read until after it,
            // and from there on nothing in here can reach the AI.
            let result = {
                let (api, key, model) = (api, key, model);
                match api.complete(provider, &key, &model, &system, &turns).await {
                    Ok(reply) => filters::read_written(&reply.text),
                    Err(error) => Err(error),
                }
            };
            // Before the answer shows, so the panel changes only once.
            let warning = match &result {
                Ok(written) if !written.filter.is_empty() => {
                    values::check(&reader, &table, &label, &written.filter).await
                }
                _ => None,
            };
            let _ = tx.send(Msg::FilterWritten { generation, ask, result, warning });
            ctx.request_repaint_of(viewport);
        });
    }

    /// Opens or closes the Filters panel of the table tab in front.
    fn toggle_filters(&mut self, ctx: &egui::Context) {
        let d = self.session.dialect();
        let Some(TabId::Table(generation)) = self.active else { return };
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        if open.view != TableView::Data || !matches!(open.shape, Loadable::Ready(_)) {
            return;
        }
        if open.bar.open {
            self.bar_action(generation, BarAction::Close, ctx);
        } else {
            let columns = open.filter_columns(self.session.can());
            let ai = ai_panel::blocker(ctx).is_none();
            open.bar.open_panel(d, &columns, ai);
        }
    }

    /// Adds a condition from the grid's right-click menu, and runs it.
    pub(super) fn add_filter(&mut self, generation: u64, condition: &str, ctx: &egui::Context) {
        let d = self.session.dialect();
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let columns = open.filter_columns(self.session.can());
        open.bar.filter = filters::with_condition(&open.bar.filter, condition);
        open.bar.read_rows(d, &columns);
        self.run_bar(generation, ctx);
    }

    /// Whether the tab in front is waiting for something that can be stopped.
    fn can_stop(&self) -> bool {
        match self.active {
            Some(TabId::Table(_)) => self.active_table().is_some_and(|open| open.awaited.is_some()),
            Some(TabId::Query(_)) => self.active_query().is_some_and(QueryTab::is_running),
            Some(TabId::Object(_) | TabId::NewTable(_) | TabId::History(_)) | None => false,
        }
    }

    fn stop_active(&mut self, ctx: &egui::Context) {
        match self.active {
            Some(TabId::Table(generation)) => self.stop_rows(generation, ctx),
            Some(TabId::Query(id)) => self.stop_run(id, ctx),
            Some(TabId::Object(_) | TabId::NewTable(_) | TabId::History(_)) | None => {}
        }
    }

    /// Gives up on the sort or page a table tab is waiting for: the rows on
    /// screen stay, and so does the sort they're in.
    fn stop_rows(&mut self, generation: u64, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Some(mut awaited) = open.awaited.take() else { return };
        let Some(stop) = awaited.stop.stop.take() else { return };
        // With no bar to see it in, a sort from a header leaves nothing waiting to run.
        if !open.bar.visible(&open.showing.view) {
            open.bar.order = open.showing.view.order.clone();
        }
        self.ask_to_stop(stop, None, ctx);
        self.notify("Stopped. These are the rows from before.");
    }

    /// Stops a query tab's run: the statement running, and those after it.
    fn stop_run(&mut self, tab: u64, ctx: &egui::Context) {
        let Some(query) = query_mut(&mut self.tabs, tab) else { return };
        if !query.is_running() || query.stopping {
            return;
        }
        let Some(stop) = query.stop.clone() else { return };
        query.stopping = true;
        self.ask_to_stop(stop, Some(tab), ctx);
    }

    fn ask_to_stop(&self, stop: Stop, tab: Option<u64>, ctx: &egui::Context) {
        let (tx, ctx, viewport) = (self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            if let Err(failure) = stop.ask().await {
                let _ = tx.send(Msg::StopFailed { tab, failure });
                ctx.request_repaint_of(viewport);
            }
        });
    }

    /// Moves a table tab on or back by a page, if there's one to move to.
    fn turn_page(&mut self, generation: u64, by: i64, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        if open.view != TableView::Data || open.asked().limit.0.is_none() {
            return;
        }
        let asked = open.asked();
        let page = asked.page.saturating_add_signed(by).min(asked.pages(shape.rows) - 1);
        let wanted = Showing { page, ..asked.clone() };
        self.show_rows(generation, wanted, ctx);
    }

    /// The pager: laid out from the right, as the status bar is. It's there
    /// while a table tab shows its rows. With No limit it's only the choice,
    /// as the rows then scroll without pages.
    fn pager(&mut self, ui: &mut Ui, p: &Palette) {
        let Some(TabId::Table(generation)) = self.active else { return };
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        if open.view != TableView::Data {
            return;
        }
        let (total, exact) = (shape.rows, shape.rows_exact);
        let asked = open.asked().clone();
        let text = |s: &str| RichText::new(s).font(sans(11.5)).color(p.muted);
        let mut wanted = None;
        ui.spacing_mut().item_spacing.x = 5.0;
        // As tall as the small buttons beside them.
        ui.spacing_mut().interact_size.y = 22.0;
        ui.spacing_mut().button_padding.y = 1.0;
        if asked.limit.0.is_some() {
            let pages = asked.pages(total);
            // From the right: the total, the arrows around the page's number, its name.
            let of = format!("of {}{}", if exact { "" } else { "≈ " }, thousands(pages));
            ui.label(text(&of));
            let id = Id::unique(("page-box", generation));
            if !ui.memory(|m| m.has_focus(id)) {
                open.page_box = thousands(asked.page + 1);
            }
            let (previous, next, page_box) = ui
                .scope(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let key = widgets::shortcut_label(ui.ctx(), &NEXT_PAGE);
                    let next = widgets::joined_step(
                        ui,
                        p,
                        Icon::Forward,
                        "Next page",
                        asked.page + 1 < pages,
                        false,
                    )
                    .on_hover_ui(widgets::key_tip(p, "Next page", &key, None));
                    let (slot, _) = ui.allocate_exact_size(vec2(46.0, 22.0), Sense::hover());
                    ui.painter().rect_filled(slot, 0, p.surface);
                    let edit = TextEdit::singleline(&mut open.page_box)
                        .id(id)
                        .frame(Frame::NONE)
                        .font(sans(11.5))
                        .align(Align2::CENTER_CENTER)
                        .margin(Margin::symmetric(4, 0));
                    let page_box = ui.add_enabled_ui(pages > 1, |ui| ui.put(slot, edit)).inner;
                    let key = widgets::shortcut_label(ui.ctx(), &PREVIOUS_PAGE);
                    let previous =
                        widgets::joined_step(ui, p, Icon::Back, "Previous page", asked.page > 0, true)
                            .on_hover_ui(widgets::key_tip(p, "Previous page", &key, None));
                    // One outline around the three, and one line between each.
                    let line = egui::Stroke::new(1.0, p.border_strong);
                    let outline = previous.rect.union(next.rect);
                    ui.painter().rect_stroke(outline, 6, line, egui::StrokeKind::Inside);
                    ui.painter().vline(slot.left() + 0.5, slot.y_range(), line);
                    ui.painter().vline(slot.right() - 0.5, slot.y_range(), line);
                    if page_box.has_focus() {
                        let focus = egui::Stroke::new(1.0, p.accent);
                        ui.painter().rect_stroke(slot, 0, focus, egui::StrokeKind::Inside);
                    }
                    (previous, next, page_box)
                })
                .inner;
            if next.clicked() {
                wanted = Some(Showing { page: asked.page + 1, ..asked.clone() });
            }
            ui.ctx().accesskit_node_builder(page_box.id, |node| node.set_label("Page"));
            if page_box.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let digits: String = open.page_box.chars().filter(char::is_ascii_digit).collect();
                let page = digits.parse::<u64>().unwrap_or(1).saturating_sub(1).min(pages - 1);
                wanted = Some(Showing { page, ..asked.clone() });
            }
            if previous.clicked() {
                wanted = Some(Showing { page: asked.page - 1, ..asked.clone() });
            }
            ui.label(text("Page"));
            ui.add_space(8.0);
            ui.label(text("per page"));
        }
        let mut picked = None;
        let chosen = ComboBox::from_id_salt(("page-size", generation))
            .icon(widgets::dropdown_chevron(p.muted))
            .selected_text(RichText::new(limit_label(asked.limit)).font(sans(11.5)))
            .width(92.0)
            // Tall enough for every choice: no scrolling to reach "No limit".
            .height(320.0)
            .show_ui(ui, |ui| {
                for choice in RowLimit::CHOICES {
                    let label = RichText::new(limit_label(choice)).font(sans(12.5));
                    if ui.selectable_label(asked.limit == choice, label).clicked() {
                        picked = Some(choice);
                    }
                }
            });
        ui.ctx().accesskit_node_builder(chosen.response.id, |node| node.set_label("Rows per page"));
        if let Some(limit) = picked.filter(|choice| *choice != asked.limit) {
            // Near the same rows: the page they fall on, when there are pages.
            let first_row = match asked.limit.0 {
                Some(size) => asked.page * size as u64,
                None => open.stats.visible.start,
            };
            let page = limit.0.map_or(0, |size| first_row / size as u64);
            wanted = Some(Showing { limit, page, ..asked.clone() });
            let mut running = settings::running(ui.ctx());
            running.page_size = limit;
            settings::set_running(ui.ctx(), running);
            self.save_settings = true;
        }
        if let Some(wanted) = wanted {
            self.show_rows(generation, wanted, ui.ctx());
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let text = |s: String, color| RichText::new(s).font(sans(11.5)).color(color);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if SHOW_FRAME_TIME && let Some(frame) = self.frame_time {
                let ms = frame.as_secs_f64() * 1000.0;
                // A fixed width: the number changes every frame, and what's beside it stays put.
                let room = ui.painter().layout_no_wrap("frame 888.8 ms".into(), sans(11.5), p.faint).size().x;
                ui.allocate_ui_with_layout(
                    vec2(room, ui.available_height()),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.label(text(format!("frame {ms:.1} ms"), p.faint))
                            .on_hover_text("Time to build this window's UI on the last frame");
                    },
                );
            }
            ui.add_space(12.0);
            self.pager(ui, p);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                // An export first, then the message: the summary after them is cut to fit.
                self.export_status(ui, p);
                if let Some((message, at)) = &self.message {
                    if at.elapsed() < Duration::from_secs(4) {
                        ui.label(text(message.clone(), p.fg));
                        ui.add_space(12.0);
                        ui.ctx().request_repaint_after(Duration::from_millis(250));
                    } else {
                        self.message = None;
                    }
                }
                let summary = match self.active.and_then(|id| self.tabs.iter().find(|t| t.id() == id)) {
                    Some(Tab::Table(open)) if open.view == TableView::Structure => match &open.structure {
                        Some(Loadable::Ready(s)) => {
                            format!("{} · {}", open.info.label, structure::summary(s))
                        }
                        _ => open.info.label.clone(),
                    },
                    Some(Tab::Table(open)) if open.view == TableView::Diagram => open.diagram.summary(),
                    Some(Tab::Table(open)) => table_summary(open),
                    Some(Tab::Query(query)) => query.summary(),
                    Some(Tab::Object(o)) => o.summary(),
                    Some(Tab::History(h)) => {
                        let (picked, all) = h.counts;
                        let narrowed = picked != all;
                        let runs = |n: i64| plural(n.max(0) as usize, "run");
                        if narrowed {
                            format!("History · {} of {}", crate::grid::thousands(picked as u64), runs(all))
                        } else {
                            format!("History · {} · kept on this computer, never sent anywhere", runs(all))
                        }
                    }
                    Some(Tab::NewTable(new)) => {
                        let columns = self.changes.alter(&new.key).map_or(0, |a| a.added.len());
                        let name = if new.title.is_empty() { "New table" } else { new.title.as_str() };
                        format!("{name} · {} · created at Commit", plural(columns, "column"))
                    }
                    None => self.name.clone(),
                };
                ui.add(egui::Label::new(text(summary, p.muted)).truncate());
            });
        });
    }
}

/// How the structure view lays out its sections.
const SECTIONS_AS: [(bool, &str); 2] = [(false, "List"), (true, "Tabs")];

/// A table tab's views, as its switch and its menu in the list show them.
const TABLE_VIEWS: [(TableView, Icon, &str); 3] = [
    (TableView::Data, Icon::Table, "Data"),
    (TableView::Structure, Icon::List, "Structure"),
    (TableView::Diagram, Icon::Diagram, "Diagram"),
];

/// A table's views in its menu in the list, as an Open submenu. The one clicked.
fn views_submenu(ui: &mut Ui, views: &[(TableView, Icon, &str)]) -> Option<TableView> {
    let mut picked = None;
    let button = egui::Button::new("Open").right_text(widgets::submenu_chevron());
    let (response, _) = egui::containers::menu::SubMenuButton::from_button(button).ui(ui, |ui| {
        for &(view, _, label) in views {
            if widgets::menu_item(ui, label, String::new(), true) {
                picked = Some(view);
            }
        }
        widgets::menu_width(ui);
    });
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Open"));
    picked
}

/// What was clicked in a table tab's strip.
#[derive(Default)]
struct StripClicks {
    add_row: bool,
    flip_filters: bool,
    /// The row panel's button.
    flip_rows: bool,
    /// List | Tabs changed.
    sections_flipped: bool,
}

/// The strip at the top of a table tab: the Data | Structure | Diagram switch
/// and the key that goes round it, what the table is, and + Insert or how
/// Structure is laid out. Diagram has the switch alone: the table in its
/// middle can be another, which the status bar describes.
fn table_strip(ui: &mut Ui, p: &Palette, open: &mut OpenTable, conditions: Option<usize>) -> StripClicks {
    let mut clicks = StripClicks::default();
    ui.horizontal(|ui| {
        let views = TABLE_VIEWS.map(|(view, icon, label)| (view, Some(icon), label));
        // Nothing can point at a view, so it has no diagram.
        let is_view = open.info.table.is_view;
        let (shown, tint) = if is_view { (&views[..2], p.kind_view) } else { (&views[..], p.kind_table) };
        widgets::segmented_icons(ui, p, &mut open.view, shown, tint);
        ui.add_space(4.0);
        // Plain text, not a key cap: it reads as the switch's shortcut, not a button.
        let keys = widgets::shortcut_label(ui.ctx(), &STRUCTURE);
        let round = if is_view {
            "Switches between Data and Structure"
        } else {
            "Goes round Data, Structure and Diagram"
        };
        if open.view == TableView::Diagram {
            widgets::keys_text(ui, &keys, sans(11.5), p.faint).on_hover_text(round);
            return;
        }
        let laid_out =
            open.view == TableView::Structure && matches!(open.structure, Some(Loadable::Ready(_)));
        // The buttons at the right end first, so the switch's key and what the table
        // is give way to them in a narrow window rather than run under them
        // (2026-11-14): the key goes first, then the facts are cut short, then
        // they're left out; the status bar says them too.
        let rest = ui.available_rect_before_wrap();
        let right = ui.scope_builder(
            egui::UiBuilder::new().max_rect(rest).layout(Layout::right_to_left(Align::Center)),
            |ui| {
                // At the right end, the DDL panel's button and key, for the row panel (WS-1).
                if open.view == TableView::Data {
                    let shown = open.row_panel.shown;
                    let label = if shown { "Hide row panel" } else { "Show row panel" };
                    let key = widgets::shortcut_label(ui.ctx(), &DDL_PANEL);
                    clicks.flip_rows = widgets::panel_button(ui, p, shown, label)
                        .on_hover_ui(widgets::key_tip(p, label, &key, None))
                        .clicked();
                }
                let editable = open.view == TableView::Data && !open.info.table.is_view;
                if editable {
                    let key = widgets::shortcut_label(ui.ctx(), &grid::ADD_ROW);
                    let more = Some("At the top until it's committed");
                    // SQL's word for it (2026-11-13; + Row before).
                    clicks.add_row = widgets::add_button(ui, p, "Insert")
                        .on_hover_ui(widgets::key_tip(p, "A new row", &key, more))
                        .clicked();
                }
                if open.view == TableView::Data {
                    let key = widgets::shortcut_label(ui.ctx(), &FILTERS);
                    let filter = &open.showing.view.filter;
                    let more = (!filter.is_empty()).then(|| format!("WHERE {filter}"));
                    clicks.flip_filters =
                        filters::filters_button(ui, p, !filter.is_empty(), open.bar.open, conditions)
                            .on_hover_ui(widgets::key_tip(p, "Where", &key, more.as_deref()))
                            .clicked();
                }
                if laid_out {
                    let shown = open.structure_view.ddl_shown();
                    let what = if open.info.table.is_view { "definition" } else { "DDL" };
                    let label = format!("{} {what}", if shown { "Hide" } else { "Show" });
                    let key = widgets::shortcut_label(ui.ctx(), &DDL_PANEL);
                    if widgets::panel_button(ui, p, shown, &label)
                        .on_hover_ui(widgets::key_tip(p, &label, &key, None))
                        .clicked()
                    {
                        open.structure_view.flip_ddl();
                    }
                    let mut tabs = settings::structure_tabs(ui.ctx());
                    if widgets::segmented(ui, p, &mut tabs, &SECTIONS_AS) {
                        settings::set_structure_tabs(ui.ctx(), tabs);
                        clicks.sections_flipped = true;
                    }
                }
            },
        );
        let room = (right.response.rect.left() - 12.0 - rest.left()).max(0.0);
        let left = egui::Rect::from_min_size(rest.min, vec2(room, rest.height()));
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(left).layout(Layout::left_to_right(Align::Center)),
            |ui| {
                let facts = table_facts(open);
                let facts_width = ui.painter().layout_no_wrap(facts.clone(), sans(12.0), p.muted).size().x;
                let key_width = widgets::keys_text_width(ui, &keys, sans(11.5));
                if room >= key_width + 14.0 + facts_width {
                    widgets::keys_text(ui, &keys, sans(11.5), p.faint).on_hover_text(round);
                    ui.add_space(14.0);
                }
                // With no room for a word of it, it's left out, not cut to an ellipsis.
                if ui.available_width() >= 40.0 {
                    ui.add(egui::Label::new(RichText::new(facts).font(sans(12.0)).color(p.muted)).truncate());
                }
            },
        );
    });
    clicks
}

/// Why the Filters panel can't describe rows here, in its words; `None` when it can.
fn filter_blocker(ctx: &egui::Context) -> Option<String> {
    ai_panel::blocker(ctx).map(|blocker| blocker.says("to describe the rows"))
}

/// What the note over an empty grid was asked to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NoRowsAsk {
    ClearFilter,
    InsertRow,
    Import,
}

/// Says why the grid is empty, so it doesn't pass for a blank: a filter left
/// no rows (and if the AI wrote it, where to look), or the table has none,
/// with the two ways to fill it, or a view returns none (design/empty-table.html,
/// B, 2026-12-13). `shown`: rows in the grid, a staged new one among them.
fn no_rows_note(ui: &Ui, p: &Palette, open: &OpenTable, top: egui::Pos2, shown: u64) -> Option<NoRowsAsk> {
    let Loadable::Ready(shape) = &open.shape else { return None };
    if shape.rows != 0 || !shape.rows_exact || open.awaited.is_some() || shown > 0 {
        return None;
    }
    let filter = &open.showing.view.filter;
    let (text, filtered) = if !filter.is_empty() {
        let text = if open.bar.written.as_ref() == Some(filter) {
            "No rows match this filter. The AI can't see your rows, so check its values in the bar."
        } else {
            "No rows match this filter."
        };
        (text, true)
    } else if open.info.table.is_view {
        ("This view returns no rows.", false)
    } else {
        ("This table is empty.", false)
    };
    let mut asked = None;
    Area::new(Id::unique(("no-rows-note", open.generation)))
        .order(Order::Middle)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(top + vec2(0.0, 72.0))
        .show(ui.ctx(), |ui| {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(text).font(sans(13.0)).color(p.muted));
                if filtered {
                    ui.add_space(8.0);
                    if widgets::button(ui, p, Kind::Outline, "Clear the filter", true).clicked() {
                        asked = Some(NoRowsAsk::ClearFilter);
                    }
                } else if !open.info.table.is_view {
                    // Insert Row is the strip's + Insert; Import… the list's Import into….
                    ui.add_space(8.0);
                    let (insert, import) = ("Insert Row", "Import…");
                    let width =
                        widgets::icon_word_width(ui, insert) + 8.0 + widgets::icon_word_width(ui, import);
                    ui.allocate_ui_with_layout(
                        vec2(width, 32.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if widgets::add_button(ui, p, insert).clicked() {
                                asked = Some(NoRowsAsk::InsertRow);
                            }
                            if widgets::icon_word_button(ui, p, Icon::Folder, import).clicked() {
                                asked = Some(NoRowsAsk::Import);
                            }
                        },
                    );
                }
            });
        });
    asked
}

/// "table · ≈ 1,204 rows · 312 kB on disk"
/// Where ⇧⌘D goes from a view: Data, Structure, Diagram and round again; a
/// database view has no Diagram.
fn next_view(view: TableView, is_view: bool) -> TableView {
    match view {
        TableView::Data => TableView::Structure,
        TableView::Structure if !is_view => TableView::Diagram,
        TableView::Structure | TableView::Diagram => TableView::Data,
    }
}

fn table_facts(open: &OpenTable) -> String {
    let kind = if open.info.materialized {
        "materialized view"
    } else if open.info.table.is_view {
        "view"
    } else {
        "table"
    };
    let mut parts = vec![kind.to_owned()];
    match &open.shape {
        Loadable::Ready(shape) if !open.showing.view.filter.is_empty() => {
            let found = thousands(shape.rows);
            let plus = if shape.rows_exact { "" } else { "+" };
            parts.push(match open.whole {
                Some((whole, _)) => format!("{found}{plus} of {} rows match", thousands(whole)),
                None => format!("{found}{plus} rows match"),
            });
        }
        Loadable::Ready(shape) => {
            parts.push(format!("{}{} rows", if shape.rows_exact { "" } else { "≈ " }, thousands(shape.rows)));
        }
        _ => parts.extend(open.info.estimated_rows.map(|n| format!("≈ {} rows", thousands(n)))),
    }
    if let Some(Loadable::Ready(s)) = &open.structure {
        parts.extend(s.details.iter().cloned());
    }
    parts.join(" · ")
}

/// With pages, "customers · rows 1,001–2,000 of 500,000 · fetched in 12 ms". With
/// No limit, "customers · 500,000 rows · rows 1–40 · 400 cached in 2 pages ·
/// first page 12 ms".
fn table_summary(open: &OpenTable) -> String {
    let s = &open.stats;
    let exact = matches!(&open.shape, Loadable::Ready(shape) if shape.rows_exact);
    if open.showing.limit.0.is_some() {
        if s.rows == 0 {
            return format!("{} · 0 rows", open.info.label);
        }
        let mut parts = vec![format!(
            "{} · rows {}–{} of {}{}",
            open.info.label,
            thousands(s.window.start + 1),
            thousands(s.window.end),
            if exact { "" } else { "≈ " },
            thousands(s.rows)
        )];
        if let Some(last) = s.last_page {
            parts.push(format!("fetched in {} ms", last.as_millis()));
        }
        return parts.join("  ·  ");
    }
    let mut parts =
        vec![format!("{} · {}{} rows", open.info.label, if exact { "" } else { "≈ " }, thousands(s.rows))];
    if s.rows > 0 {
        parts.push(format!(
            "rows {}–{}",
            thousands(s.visible.start + 1),
            thousands(s.visible.end.max(s.visible.start + 1))
        ));
        parts.push(format!(
            "{} cached in {} pages{}",
            thousands(s.cache.rows as u64),
            s.cache.pages,
            if s.cache.loading > 0 { format!(" · loading {}", s.cache.loading) } else { String::new() }
        ));
    }
    if let Some(first) = s.first_page {
        parts.push(format!("first page {} ms", first.as_millis()));
    }
    if let Some(last) = s.last_page {
        parts.push(format!("last page {} ms", last.as_millis()));
    }
    parts.join("  ·  ")
}

/// Says what the dimmed rows are waiting for.
fn waiting_note(
    ui: &Ui,
    p: &Palette,
    open: &OpenTable,
    top: egui::Pos2,
    waited: Duration,
    d: Dialect,
) -> bool {
    let Some(awaited) = &open.awaited else { return false };
    let what = if awaited.showing.view.filter != open.showing.view.filter {
        "Filtering".to_owned()
    } else if awaited.showing.view.order != open.showing.view.order {
        match clause::order_terms(&awaited.showing.view.order, d).as_slice() {
            [] => "Going back to the table's order".to_owned(),
            [Some((column, _))] => format!("Sorting by {column}"),
            _ => "Sorting".to_owned(),
        }
    } else if awaited.showing.limit != open.showing.limit {
        "Fetching rows".to_owned()
    } else {
        format!("Fetching page {}", thousands(awaited.showing.page + 1))
    };
    let mut stop = false;
    Area::new(Id::unique(("waiting-note", open.generation)))
        .order(Order::Foreground)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(top + vec2(0.0, 40.0))
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0, p.border_strong))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(Spinner::new().size(12.0).color(p.accent));
                        let text = format!("{what}… {:.1} s", waited.as_secs_f32());
                        ui.label(RichText::new(text).font(sans(12.5)).color(p.fg));
                        ui.add_space(4.0);
                        let key = widgets::shortcut_label(ui.ctx(), &STOP);
                        stop = widgets::button(ui, p, Kind::Outline, "Stop", true)
                            .on_hover_ui(widgets::key_tip(p, "Stop this query", &key, None))
                            .clicked();
                    });
                });
        });
    stop
}

impl Drop for Workspace {
    /// The query connection is closed, not given back to its pool, where a
    /// transaction left open on it would be the next user's; closing it is a
    /// background task, so it's let go inside the runtime, not on the UI thread.
    fn drop(&mut self) {
        let _inside = self.runtime.enter();
        if let Ok(mut console) = self.console.try_lock()
            && let Some(console) = console.take()
        {
            console.discard();
        }
        // A query still running holds the lock; its task lets go of the
        // connection when it finishes, inside the runtime.
        // An import stops with the window, and keeps nothing.
        if let Some(import) = &self.import {
            import.stop();
        }
        // Exports stop with the window: a half-written file is taken away.
        for job in &self.jobs {
            let stop = job.stop.clone();
            self.runtime.spawn(async move {
                let _ = stop.ask().await;
            });
        }
        let reader = self.reader.clone();
        self.runtime.spawn(async move { reader.close().await });
    }
}

/// Feeds the grid from the page cache, starting fetches for pages it lacks,
/// and keeps the grid's edits in the window's change set.
struct Source<'a> {
    cache: &'a mut PageCache,
    changes: &'a mut ChangeSet,
    /// Rows in the table, not counting new ones.
    total: u64,
    /// The table's rows on the page shown.
    window: Range<u64>,
    /// How the rows on screen are filtered and sorted, to fetch more of them.
    view: RowsView,
    /// How they've been asked to be sorted, which the header shows.
    asked_order: Vec<Option<(String, bool)>>,
    dialect: Dialect,
    fetch: u64,
    /// Other rows are on their way to replace these.
    waiting: bool,
    shape: &'a Shape,
    info: &'a TableInfo,
    session: &'a Session,
    reader: &'a ReadOnly,
    runtime: &'a Handle,
    tx: &'a Sender<Msg>,
    ctx: &'a egui::Context,
    viewport: ViewportId,
    generation: u64,
    committing: bool,
    /// Each column's facts, once the table's structure has been read.
    meta: Vec<ColumnMeta>,
    /// The new rows' values, as the grid shows them, above the table's own.
    new_values: Vec<Vec<Option<Box<str>>>>,
}

impl Source<'_> {
    fn new_rows(&self) -> u64 {
        self.new_values.len() as u64
    }

    /// The table's own row behind a grid row, unless it's a new one.
    fn saved(&self, row: u64) -> Option<u64> {
        row.checked_sub(self.new_rows()).map(|row| self.window.start + row)
    }

    fn key_of(&self, row: u64) -> Option<RowKey> {
        match self.cache.row(self.saved(row)?) {
            RowState::Ready(values) => self.shape.row_key(values),
            _ => None,
        }
    }

    fn saved_key(&self, row: u64) -> Option<RowKey> {
        self.key_of(row)
    }

    /// The id of the new row at a grid row, when it's one.
    fn new_row(&self, row: u64) -> Option<u64> {
        self.changes.added(&self.info.table).get(usize::try_from(row).ok()?).map(|r| r.id)
    }

    fn new_cell(&self, row: u64, col: usize) -> Option<&NewCell> {
        self.changes.added(&self.info.table).get(usize::try_from(row).ok()?)?.cells.get(col)
    }

    fn column(&self, col: usize) -> &str {
        self.shape.columns.get(col).map_or("", |c| c.name.as_str())
    }

    /// Takes back a cell's edit, or its row's addition or deletion.
    fn revert(&mut self, cell: Cell) {
        let table = self.info.table.clone();
        match self.mark(cell.row) {
            RowMark::New => {
                if let Some(id) = self.new_row(cell.row) {
                    self.changes.drop_change(&table, &Change::Added(id));
                }
            }
            RowMark::Deleted => {
                if let Some(key) = self.key_of(cell.row) {
                    self.changes.drop_change(&table, &Change::Deleted(key));
                }
            }
            RowMark::Saved => {
                if let Some(key) = self.key_of(cell.row) {
                    self.changes.revert_cell(&table, &key, cell.col);
                }
            }
        }
    }

    /// Stages what the larger editor was given.
    fn stage_sheet(&mut self, sheet: &Sheet, value: Option<String>) {
        match &sheet.row {
            editing::SheetRow::New(id) => {
                self.changes.set_new(&self.info.table, *id, sheet.col, NewCell::Set(value));
            }
            editing::SheetRow::Saved(key) => {
                self.changes.stage(
                    self.info,
                    self.shape,
                    key.clone(),
                    sheet.col,
                    sheet.original.clone(),
                    value,
                );
            }
        }
    }
}

impl GridSource for Source<'_> {
    fn row_count(&self) -> u64 {
        self.new_rows() + self.window.end - self.window.start
    }

    fn highest_number(&self) -> u64 {
        self.new_rows() + self.total
    }

    fn sortable(&self) -> bool {
        true
    }

    fn sort_mark(&self, col: usize) -> Option<(bool, Option<usize>)> {
        let name = &self.shape.columns.get(col)?.name;
        let terms = &self.asked_order;
        let place =
            terms.iter().position(|term| term.as_ref().is_some_and(|(c, _)| c.eq_ignore_ascii_case(name)))?;
        let (_, descending) = terms[place].as_ref()?;
        Some((*descending, (terms.len() > 1).then_some(place + 1)))
    }

    fn value_filters(&self, row: u64, col: usize) -> Vec<String> {
        let (Some(column), RowState::Ready(values)) = (self.shape.columns.get(col), self.row(row)) else {
            return Vec::new();
        };
        if self.saved(row).is_none() {
            return Vec::new();
        }
        let Some(value) = values.get(col) else { return Vec::new() };
        // Cut short, it isn't the value to compare with.
        if value.as_deref().is_some_and(browse::is_cut) {
            return Vec::new();
        }
        let nullable = self.meta.get(col).map(|m| m.nullable);
        filters::value_conditions(self.dialect, &FilterColumn::new(column, nullable), value.as_deref())
    }

    fn visible(&mut self, rows: Range<u64>) {
        // Rows on their way out need no more fetching.
        if self.waiting {
            return;
        }
        let new_rows = self.new_rows();
        let start = self.window.start;
        let rows = start + rows.start.saturating_sub(new_rows)..start + rows.end.saturating_sub(new_rows);
        let page_rows = self.cache.page_rows();
        for page in self.cache.plan(rows, self.total) {
            let fetch = PageFetch {
                session: self.session.clone(),
                reader: self.reader.clone(),
                tx: self.tx.clone(),
                ctx: self.ctx.clone(),
                viewport: self.viewport,
                table: self.info.table.clone(),
                shape: self.shape.clone(),
                view: self.view.clone(),
                generation: self.generation,
                fetch: self.fetch,
                stop: None,
            };
            fetch.start(self.runtime, page, page_rows);
        }
    }

    fn row(&self, index: u64) -> RowState<'_> {
        match self.saved(index) {
            Some(saved) => self.cache.row(saved),
            None => RowState::Ready(&self.new_values[index as usize]),
        }
    }

    fn staged(&self, row: u64, col: usize) -> Option<Option<&str>> {
        if self.saved(row).is_none() || self.changes.count_in(&self.info.table) == 0 {
            return None;
        }
        let key = self.key_of(row)?;
        self.changes.get(&self.info.table, &key, col).map(|edit| edit.value.as_deref())
    }

    fn edit_blocker(&self, row: u64, col: usize) -> Option<String> {
        if self.committing {
            return Some("Committing; editing resumes when it's done.".into());
        }
        if self.waiting {
            return Some("Other rows are on their way; editing resumes when they're here.".into());
        }
        let meta = self.meta.get(col).copied().unwrap_or_default();
        if meta.generated {
            return Some(format!("{} is computed by the database.", self.column(col)));
        }
        let Some(saved) = self.saved(row) else {
            return meta.auto.then(|| format!("{} is filled in by the database.", self.column(col)));
        };
        if let Some(reason) = &self.shape.read_only {
            return Some(reason.clone());
        }
        let RowState::Ready(_) = self.cache.row(saved) else {
            return Some("This row hasn't loaded yet.".into());
        };
        (self.mark(row) == RowMark::Deleted).then(|| {
            let undo = widgets::shortcut_label(self.ctx, &grid::UNDO);
            format!("This row is deleted; {undo} brings it back.")
        })
    }

    fn stage(&mut self, row: u64, col: usize, value: Option<String>) {
        if self.saved(row).is_none() {
            let Some(id) = self.new_row(row) else { return };
            // Nothing typed into a cell left for the database stays left.
            if value.as_deref() == Some("") && self.new_cell(row, col) == Some(&NewCell::Unset) {
                return;
            }
            self.changes.set_new(&self.info.table, id, col, NewCell::Set(value));
            return;
        }
        let RowState::Ready(values) = self.row(row) else { return };
        let Some(key) = self.shape.row_key(values) else { return };
        let original = values.get(col).and_then(|v| v.as_deref()).map(str::to_owned);
        self.changes.stage(self.info, self.shape, key, col, original, value);
    }

    fn mark(&self, row: u64) -> RowMark {
        if self.saved(row).is_none() {
            return RowMark::New;
        }
        match self.key_of(row) {
            Some(key) if self.changes.is_deleted(&self.info.table, &key) => RowMark::Deleted,
            _ => RowMark::Saved,
        }
    }

    fn placeholder(&self, row: u64, col: usize) -> Option<Placeholder> {
        if self.new_cell(row, col)? != &NewCell::Unset {
            return None;
        }
        let meta = self.meta.get(col).copied().unwrap_or_default();
        if meta.auto || meta.generated {
            Some(Placeholder::Auto)
        } else if meta.default {
            Some(Placeholder::Default)
        } else if meta.required() {
            Some(Placeholder::Required)
        } else {
            // Left out of the INSERT, it'll be NULL, which the grid shows.
            None
        }
    }

    fn number(&self, row: u64) -> Option<u64> {
        self.saved(row).map(|saved| saved + 1)
    }

    fn is_cut(&self, row: u64, col: usize) -> bool {
        let Some(saved) = self.saved(row) else { return false };
        let RowState::Ready(values) = self.cache.row(saved) else { return false };
        values.get(col).and_then(|v| v.as_deref()).is_some_and(browse::is_cut)
            && self.staged(row, col).is_none()
    }

    fn empty_blocker(&self, row: u64, col: usize) -> Option<String> {
        if let Some(reason) = self.edit_blocker(row, col) {
            return Some(reason);
        }
        match self.shape.columns.get(col) {
            Some(column) if browse::is_textual(&column.type_name) => None,
            _ => Some(format!("{} isn't a text column, so it can't be empty.", self.column(col))),
        }
    }

    fn null_blocker(&self, row: u64, col: usize) -> Option<String> {
        if let Some(reason) = self.edit_blocker(row, col) {
            return Some(reason);
        }
        match self.meta.get(col) {
            Some(meta) if !meta.nullable => Some(format!("{} can't be NULL.", self.column(col))),
            _ => None,
        }
    }
}

/// A heading in the tables list: a chevron, then "TABLES · 4". A click folds
/// or unfolds what's under it. `first` sits closer to the filter box.
fn group_heading(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    count: &str,
    folded: bool,
    first: bool,
) -> egui::Response {
    ui.add_space(if first { 6.0 } else { 10.0 });
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
    let label = format!("{title} · {count}");
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &label));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(!folded));
    let color = if response.hovered() { p.fg } else { p.faint };
    // ▸ folded, ▾ open, in the gutter where a row's marks go.
    let c = pos2(rect.left() + 13.0, rect.center().y);
    let points = if folded {
        vec![c + vec2(-1.5, -3.5), c + vec2(2.5, 0.0), c + vec2(-1.5, 3.5)]
    } else {
        vec![c + vec2(-3.5, -1.5), c + vec2(0.0, 2.5), c + vec2(3.5, -1.5)]
    };
    ui.painter().add(egui::Shape::line(points, egui::Stroke::new(1.3, color)));
    // A point above the usual heading, as the names below are.
    let format = TextFormat { font_id: mono(11.0), color, extra_letter_spacing: 0.9, ..Default::default() };
    let galley = ui.painter().layout_job(LayoutJob::single_section(label.to_uppercase(), format));
    ui.painter().galley(pos2(rect.left() + 22.0, rect.center().y - galley.size().y / 2.0), galley, color);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            4,
            egui::Stroke::new(1.5, p.accent),
            egui::StrokeKind::Inside,
        );
    }
    response
}

/// A row's icon in the tables list, under its heading's first letter; where its name
/// starts after it (design/list-icons.html, A, decided 2026-11-13).
fn row_icon(painter: &egui::Painter, rect: egui::Rect, icon: Icon, color: Color32) -> f32 {
    icon.paint_sized(painter, pos2(rect.left() + 29.0, rect.center().y), color, 14.0);
    rect.left() + 43.0
}

/// What the tables list shows beside a table's name.
#[derive(Clone, Debug, PartialEq)]
enum ListMark {
    None,
    /// Edits or schema changes staged in it.
    Staged(usize),
    /// Staged to be renamed to this (WS-11).
    Rename(String),
    /// Staged to be emptied, on its own or with a table it points at.
    Truncate,
    /// Staged to be deleted.
    Delete,
    /// A table that doesn't exist yet (2026-12-12).
    New,
}

/// The name the list gives a table: bare while it shows one schema at a time,
/// else with its schema outside public.
fn shown_name<'a>(info: &'a TableInfo, picked: Option<&str>) -> &'a str {
    if picked.is_some() { &info.table.name } else { &info.label }
}

fn table_row(
    ui: &mut Ui,
    p: &Palette,
    info: &TableInfo,
    label: &str,
    selected: bool,
    mark: &ListMark,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(egui::Role::ListBoxOption, true, selected, label));
    // Screen readers hear what the tint shows.
    let description = match mark {
        ListMark::None => None,
        ListMark::Staged(n) => Some(format!("{} staged", plural(*n, "change"))),
        ListMark::Rename(to) => Some(format!("staged: rename to {to}")),
        ListMark::Truncate => Some("staged: truncate".to_owned()),
        ListMark::Delete => Some("staged: delete".to_owned()),
        ListMark::New => Some("new: created at Commit".to_owned()),
    };
    if let Some(description) = description {
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_description(description));
    }
    let painter = ui.painter();
    let fill = match (mark, selected || response.hovered()) {
        (ListMark::Delete, _) => Some(p.err_tint),
        (ListMark::None | ListMark::New, true) => Some(p.hov),
        (ListMark::None | ListMark::New, false) => None,
        _ => Some(p.accent_tint),
    };
    if let Some(fill) = fill {
        painter.rect_filled(rect, 0, fill);
    }
    if selected {
        painter.rect_filled(egui::Rect::from_min_size(rect.min, vec2(2.0, rect.height())), 0, p.accent);
    }
    let tag = match mark {
        ListMark::None => None,
        ListMark::Staged(n) => Some((format!("{n} staged"), p.accent)),
        ListMark::Rename(_) => Some(("rename".to_owned(), p.accent)),
        ListMark::Truncate => Some(("truncate".to_owned(), p.accent)),
        ListMark::Delete => Some(("delete".to_owned(), p.err)),
        ListMark::New => Some(("NEW".to_owned(), p.ok)),
    };
    let tag = tag.map(|(text, color)| (painter.layout_no_wrap(text, semibold(10.5), color), color));
    let tag_width = tag.as_ref().map_or(0.0, |(t, _)| t.size().x + 8.0);
    // A materialized view says so.
    let note = info.materialized.then(|| painter.layout_no_wrap("materialized".into(), sans(10.5), p.faint));
    let note_width = note.as_ref().map_or(0.0, |n| n.size().x + 8.0);
    let icon = if info.table.is_view { Icon::Eye } else { Icon::Table };
    // A colour for each kind, picked or not; the headings' grey on one to be deleted.
    let icon_color = match mark {
        ListMark::New => p.ok,
        ListMark::Delete => p.faint,
        _ if info.table.is_view => p.kind_view,
        _ => p.kind_table,
    };
    let left = row_icon(painter, rect, icon, icon_color);
    let name_room = rect.right() - 12.0 - tag_width - note_width - left;
    // A point above the interface's 12.5, for an easier read of the list.
    let font = if selected || *mark != ListMark::None { semibold(13.5) } else { sans(13.5) };
    let (shown, color) = match mark {
        ListMark::Rename(to) => (to.as_str(), p.fg),
        ListMark::Delete => (label, p.muted),
        // Not named yet.
        ListMark::New if info.label.is_empty() => (label, p.muted),
        _ => (label, p.fg),
    };
    let name = widgets::one_line(ui, shown, font, color, name_room);
    let name_rect = egui::Rect::from_min_size(pos2(left, rect.center().y - name.size().y / 2.0), name.size());
    painter.galley(name_rect.min, name, color);
    match mark {
        // A table to be deleted is struck through.
        ListMark::Delete => {
            painter.hline(name_rect.x_range(), name_rect.center().y + 0.5, egui::Stroke::new(1.0, p.muted));
        }
        // A renamed one says what it was, where there's room.
        ListMark::Rename(_) => {
            let room = name_room - name_rect.width() - 6.0;
            if room > 24.0 {
                let was = widgets::one_line(ui, &format!("was {label}"), sans(11.0), p.faint, room);
                let y = rect.center().y - was.size().y / 2.0;
                painter.galley(pos2(name_rect.right() + 6.0, y), was, p.faint);
            }
        }
        _ => {}
    }
    let mut right = rect.right() - 12.0;
    if let Some((tag, color)) = tag {
        right -= tag.size().x;
        painter.galley(pos2(right, rect.center().y - tag.size().y / 2.0), tag, color);
        right -= 8.0;
    }
    if let Some(note) = note {
        painter.galley(pos2(right - note.size().x, rect.center().y - note.size().y / 2.0), note, p.faint);
    }
    response
}

/// A tab in the tab bar; returns its response and whether its × was clicked.
fn tab(ui: &mut Ui, p: &Palette, label: &str, active: bool, closable: bool) -> (egui::Response, bool) {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), sans(12.5), Color32::PLACEHOLDER);
    // The × 9 points after the name, 12 before the tab's edge (2026-12-12; 19
    // and 15 before, which left the name looking far from its ×).
    let close_room = if closable { 13.0 } else { 0.0 };
    let size = vec2(galley.size().x + 28.0 + close_room, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(egui::Role::Tab, true, active, label));
    let painter = ui.painter();
    if active {
        painter.rect_filled(rect, 0, p.surface);
        painter.rect_filled(
            egui::Rect::from_min_size(rect.left_bottom() - vec2(0.0, 2.0), vec2(rect.width(), 2.0)),
            0,
            p.accent,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, 0, p.hov);
    }
    let color = if active || response.hovered() { p.fg } else { p.muted };
    painter.galley(pos2(rect.left() + 14.0, rect.center().y - galley.size().y / 2.0), galley, color);
    let mut closed = false;
    if closable {
        let x = egui::Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), vec2(20.0, 20.0));
        let close = ui.interact(x, response.id.with("close"), Sense::click());
        close.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, format!("Close {label}")));
        if close.hovered() {
            ui.painter().circle_filled(x.center(), 9.0, p.hov);
        }
        // Drawn, not a glyph, so its size doesn't hang on the font: about 7 points across.
        let close_color = if close.hovered() { p.err } else { p.faint };
        let (c, r) = (x.center(), 3.0);
        let stroke = egui::Stroke::new(1.2, close_color);
        ui.painter().line_segment([c + vec2(-r, -r), c + vec2(r, r)], stroke);
        ui.painter().line_segment([c + vec2(-r, r), c + vec2(r, -r)], stroke);
        closed = close.clicked();
    }
    painter.vline(rect.right() - 0.5, rect.y_range(), egui::Stroke::new(1.0, p.border));
    (response, closed)
}

/// A statement laid out in `font` with SQL keywords, quoted values and
/// numbers set apart.
/// A statement laid out to `width`, wrapping, and breaking a long word where
/// it must. A label handed the job itself would lay it out again in its
/// row's way, unwrapped (egui's labels set a job's wrapping), so it gets the
/// laid-out text instead.
fn wrapped(ui: &Ui, mut job: LayoutJob, width: f32) -> Arc<egui::Galley> {
    job.wrap.max_width = width;
    ui.painter().layout_job(job)
}

fn sql_job(sql: &str, p: &Palette, font: &egui::FontId, width: f32) -> LayoutJob {
    const KEYWORDS: [&str; 6] = ["UPDATE", "SET", "WHERE", "AND", "NULL", "CAST"];
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    let format = |color: Color32| TextFormat::simple(font.clone(), color);
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        let color = if c == '\'' {
            // A string literal; '' inside is an escaped quote.
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            p.ok
        } else if c == '"' || c == '`' {
            i += 1;
            while i < chars.len() && chars[i] != c {
                i += 1;
            }
            i += 1;
            p.fg
        } else if c.is_ascii_alphabetic() || c == '_' {
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if KEYWORDS.contains(&word.as_str()) { p.drv_pg } else { p.fg }
        } else if c.is_ascii_digit() {
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            p.drv_my
        } else {
            i += 1;
            p.muted
        };
        let piece: String = chars[start..i.min(chars.len())].iter().collect();
        job.append(&piece, 0.0, format(color));
    }
    job
}

/// INSERT, UPDATE or DELETE, in the colour of what it does to the grid.
fn statement_badge(ui: &mut Ui, p: &Palette, change: &Change) {
    let (text, fg, bg) = match change {
        Change::Added(_) => ("INSERT", p.ok, p.ok_tint),
        Change::Edited(_) => ("UPDATE", p.accent, p.accent_tint),
        Change::Deleted(_) => ("DELETE", p.err, p.err_tint),
    };
    let (rect, response) = ui.allocate_exact_size(vec2(58.0, 18.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, text));
    ui.painter().rect_filled(rect, 5, bg);
    let galley = ui.painter().layout_no_wrap(text.into(), semibold(9.5), fg);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
}

/// × beside a statement in the preview, which drops that change.
/// What a schema statement does, in the preview.
fn schema_badge(ui: &mut Ui, p: &Palette, badge: alter::Badge) {
    use alter::Badge;
    let (fg, bg) = match badge {
        Badge::Add | Badge::Create => (p.ok, p.ok_tint),
        Badge::Drop => (p.err, p.err_tint),
        _ => (p.accent, p.accent_tint),
    };
    let text = badge.label();
    let (rect, response) = ui.allocate_exact_size(vec2(58.0, 18.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, text));
    ui.painter().rect_filled(rect, 5, bg);
    let galley = ui.painter().layout_no_wrap(text.into(), semibold(9.5), fg);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
}

/// One of the changes a SQLite rebuild makes, with × to take it back.
fn rebuild_chip(ui: &mut Ui, p: &Palette, text: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), sans(12.0), p.accent);
    let size = vec2(galley.size().x + 9.0 + 22.0, 22.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 11, p.accent_tint);
    ui.painter().galley(pos2(rect.left() + 9.0, rect.center().y - galley.size().y / 2.0), galley, p.accent);
    let cross = egui::Rect::from_center_size(pos2(rect.right() - 12.0, rect.center().y), vec2(18.0, 18.0));
    let response = ui.interact(cross, ui.scope_id().with(("rebuild-chip", text)), Sense::click());
    let label = format!("Take back {text}");
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &label));
    if response.hovered() {
        ui.painter().rect_filled(cross, 9, p.hov);
    }
    let color = if response.hovered() { p.err } else { p.accent };
    Icon::Cross.paint(ui.painter(), cross.center(), color);
    response.on_hover_text("Take back this change")
}

fn drop_button(ui: &mut Ui, p: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Drop this change"));
    let color = if response.hovered() { p.err } else { p.faint };
    if response.hovered() {
        ui.painter().rect_filled(rect, 4, p.hov);
    }
    Icon::Cross.paint(ui.painter(), rect.center(), color);
    response.on_hover_text("Take back this change")
}

/// "1 change", "3 changes"
/// What Commit's question on Staging and Prod says will be written, and
/// whether it can all be rolled back.
fn commit_warning(
    count: &str,
    tables: usize,
    altered: &[String],
    actions: &[String],
    can: Can,
    server: &str,
) -> String {
    let tables = plural(tables, "table");
    let mut what = Vec::new();
    if !altered.is_empty() {
        what.push(format!("changing the structure of {}", altered.join(", ")));
    }
    what.extend(actions.iter().cloned());
    match (what.is_empty(), can.roll_back_schema_changes) {
        (true, _) => {
            format!("{count} in {tables} will be written in one transaction.")
        }
        // Where each schema change is committed as it runs.
        (false, false) => format!(
            "{count} in {tables} will be written, {}. \
             {server} commits each schema change as it runs, so they can't be rolled back.",
            table_menu::list(&what)
        ),
        (false, true) => {
            format!("{count} in {tables} will be written in one transaction, {}.", table_menu::list(&what))
        }
    }
}

/// A staged rename, truncate or delete, as the commit question names it.
fn action_phrase(staged: &changes::Staged) -> String {
    match &staged.action {
        TableAction::Rename { to } => format!("renaming {} to {to}", staged.label),
        TableAction::Truncate { also, .. } => {
            let names: Vec<String> =
                std::iter::once(staged.label.clone()).chain(also.iter().map(|t| t.name.clone())).collect();
            format!("emptying {}", table_menu::list(&names))
        }
        TableAction::Delete { .. } => format!("deleting {}", staged.label),
    }
}

/// A table's label after a rename: "customers" or "sales.customers".
fn relabel(label: &str, old: &str, new: &str) -> String {
    match label.strip_suffix(old) {
        Some(prefix) if prefix.is_empty() || prefix.ends_with('.') => format!("{prefix}{new}"),
        _ => new.to_owned(),
    }
}

/// What a query calls a table when `picked` is first on the search path: its
/// bare name in that schema, and in public where the picked one hasn't a table
/// of that name; else schema.name. With none picked, the name the list gives it.
fn query_label(info: &TableInfo, picked: Option<&str>, in_picked: &HashSet<&str>) -> String {
    let Some(picked) = picked else { return info.label.clone() };
    match info.table.schema.as_deref() {
        Some(schema) if schema == picked => info.table.name.clone(),
        Some("public") if !in_picked.contains(info.table.name.as_str()) => info.table.name.clone(),
        Some(schema) => format!("{schema}.{}", info.table.name),
        None => info.label.clone(),
    }
}

/// Whether a database's name has what's typed in the list's search box.
fn matches(database: &str, search: &str) -> bool {
    database.to_lowercase().contains(&search.trim().to_lowercase())
}

/// The chevron between the toolbar's connection, database and schema.
/// The mark between the toolbar's connection, database and schema: a slash, as
/// a path is written, so its ⌄ only ever means "pick another" (A in
/// design/toolbar-crumbs, picked 2026-12-12; › until then, the same mark as ⌄
/// turned another way).
fn crumb_slash(ui: &mut Ui, p: &Palette) {
    let galley = ui.painter().layout_no_wrap("/".to_owned(), sans(16.0), p.faint);
    let (slot, _) = ui.allocate_exact_size(vec2(galley.size().x + 2.0, 16.0), Sense::hover());
    ui.painter().galley(slot.center() - galley.size() / 2.0, galley, p.faint);
}

/// A line in a menu that isn't a choice: "Reading databases…".
fn menu_note(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(sans(12.5)).color(p.muted));
}

/// The toolbar's lists of databases and schemas: names, the current one
/// ticked, under a search box once there are more than ten (2026-11-13).
struct PickList<'a> {
    items: &'a [String],
    current: &'a str,
    /// "database": the search box's "Search databases".
    what: &'a str,
    search: &'a mut String,
    /// The search box takes the keys as the list opens.
    focus: &'a mut bool,
}

impl PickList<'_> {
    /// Returns the one picked, closing the menu.
    fn show(self, ui: &mut Ui, p: &Palette) -> Option<String> {
        let PickList { items, current, what, search, focus } = self;
        let mut picked = None;
        if items.len() > 10 {
            let hint = format!("Search {what}s");
            if ui.is_sizing_pass() {
                // Only as wide as its hint: an input takes all the room it's given.
                let width = ui.painter().layout_no_wrap(hint.clone(), sans(13.0), p.faint).size().x;
                ui.allocate_space(vec2(width + 24.0, 30.0));
            } else {
                let opts = InputOpts { hint: &hint, mono: false, ..Default::default() };
                let response = widgets::input(ui, p, search, opts);
                if std::mem::take(focus) {
                    response.request_focus();
                }
                // ↩ picks the first match.
                let first = items.iter().find(|name| matches(name, search));
                if response.lost_focus()
                    && ui.input(|i| i.key_pressed(Key::Enter))
                    && let Some(first) = first
                {
                    picked = Some(first.clone());
                    ui.close();
                }
            }
        }
        let font = egui::TextStyle::Button.resolve(ui.style());
        let shown: Vec<&String> = items.iter().filter(|name| matches(name, search)).collect();
        if shown.is_empty() {
            menu_note(ui, p, &format!("No {what} matches"));
        }
        ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for name in shown {
                if widgets::check_item(ui, p, name, font.clone(), name == current).clicked() {
                    picked = Some(name.clone());
                    ui.close();
                }
            }
        });
        picked
    }
}

/// The toolbar's database: its name and a chevron pointing down, lit when
/// hovered or open.
fn database_button(ui: &mut Ui, p: &Palette, name: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(name.to_owned(), sans(13.5), p.fg);
    let size = vec2(galley.size().x + 26.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::ComboBox, true, name));
    let open = Popup::is_id_open(ui.ctx(), Popup::default_response_id(&response));
    if response.hovered() || open {
        ui.painter().rect_filled(rect, 6, p.hov);
    }
    let text = pos2(rect.left() + 7.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(text, galley, p.fg);
    widgets::paint_chevron(ui.painter(), pos2(rect.right() - 10.0, rect.center().y + 0.5), p.muted);
    response
}

fn plural(n: usize, noun: &str) -> String {
    if n == 1 { format!("1 {noun}") } else { format!("{n} {noun}s") }
}

fn empty(ui: &mut Ui, p: &Palette, text: &str) {
    ui.centered_and_justified(|ui| {
        ui.label(RichText::new(text).font(sans(13.0)).color(p.muted));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Out of reach, it tries again after 1, 2, 5 and 10 s, then every 30;
    /// a connection that gets through puts it back, and one that answers once
    /// it's back already changes nothing (CONN-15).
    #[test]
    fn out_of_reach_it_tries_again_ever_less_often() {
        let now = Instant::now();
        let waits: Vec<u64> = (0..7).map(|tries| retry_after(tries).as_secs()).collect();
        assert_eq!(waits, [1, 2, 5, 10, 30, 30, 30]);
        let lost = after_answer(Reach::Asking, false, now);
        assert_eq!(lost, Reach::Lost { tries: 0, next: now + Duration::from_secs(1), asking: false });
        let again = after_answer(Reach::Lost { tries: 0, next: now, asking: true }, false, now);
        assert_eq!(again, Reach::Lost { tries: 1, next: now + Duration::from_secs(2), asking: false });
        assert_eq!(after_answer(again, true, now), Reach::Fine);
        assert_eq!(after_answer(Reach::Asking, true, now), Reach::Fine, "a blip: nothing said");
        assert_eq!(after_answer(Reach::Fine, false, now), Reach::Fine, "late, once it's back");
    }

    /// A query names a table as the search path finds it: the picked schema
    /// first, then public's where the picked one hasn't the name (WS-18).
    #[test]
    fn queries_name_tables_as_the_search_path_finds_them() {
        let info = |schema: &str, name: &str| TableInfo {
            label: if schema == "public" { name.to_owned() } else { format!("{schema}.{name}") },
            table: TableRef { schema: Some(schema.into()), name: name.into(), is_view: false },
            estimated_rows: None,
            materialized: false,
        };
        let (job, public_job, user) = (info("pgboss", "job"), info("public", "job"), info("public", "user"));
        let in_pgboss = HashSet::from(["job"]);
        assert_eq!(query_label(&job, Some("pgboss"), &in_pgboss), "job");
        assert_eq!(query_label(&public_job, Some("pgboss"), &in_pgboss), "public.job");
        assert_eq!(query_label(&user, Some("pgboss"), &in_pgboss), "user");
        assert_eq!(query_label(&info("drizzle", "m"), Some("pgboss"), &in_pgboss), "drizzle.m");
        // On the home schema, as the list has always named them.
        assert_eq!(query_label(&job, None, &HashSet::new()), "pgboss.job");
        assert_eq!(query_label(&public_job, None, &HashSet::new()), "job");
    }

    #[test]
    fn previewed_sql_is_in_the_font_given() {
        let p = Palette::for_theme(egui::Theme::Light);
        let font = egui::FontId::new(14.5, crate::fonts::family("JetBrains Mono", 500));
        let job = sql_job("UPDATE plans SET seats = 9 WHERE id = 'a''b'", &p, &font, 400.0);
        assert!(job.sections.len() > 5);
        assert!(job.sections.iter().all(|s| s.format.font_id == font));
    }

    #[test]
    fn commit_warns_that_mysql_schema_changes_cannot_be_rolled_back() {
        use browse::Dialect::*;
        let altered = ["customers".to_owned()];
        assert_eq!(
            commit_warning("2 changes", 1, &[], &[], Can::of(Mysql), "MySQL"),
            "2 changes in 1 table will be written in one transaction."
        );
        for (d, server) in [(Postgres, "PostgreSQL"), (Sqlite, "SQLite")] {
            assert_eq!(
                commit_warning("3 changes", 2, &altered, &[], Can::of(d), server),
                "3 changes in 2 tables will be written in one transaction, changing the structure of customers."
            );
        }
        let mysql = commit_warning("3 changes", 2, &altered, &[], Can::of(Mysql), "MySQL");
        assert!(!mysql.contains("one transaction"), "{mysql}");
        assert!(mysql.ends_with("so they can't be rolled back."), "{mysql}");
        let mariadb = commit_warning("3 changes", 2, &altered, &[], Can::of(Mysql), "MariaDB");
        assert!(mariadb.contains(" MariaDB commits each schema change"), "{mariadb}");

        // A table renamed, emptied or deleted is named too (WS-11).
        let dropping = ["documents".to_owned()];
        assert_eq!(
            commit_warning(
                "2 changes",
                2,
                &dropping,
                &["deleting customers".to_owned()],
                Can::of(Postgres),
                "PostgreSQL"
            ),
            "2 changes in 2 tables will be written in one transaction, changing the structure of documents and \
             deleting customers."
        );
    }
}
