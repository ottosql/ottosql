//! A data grid that only does work for what's on screen: rows and columns
//! outside the viewport cost nothing, so 500k rows scroll like 50.
//!
//! The grid knows nothing about databases. It asks a [`GridSource`] for rows
//! and staged values by index, hands edits back to it, and keeps column
//! widths and the selection in [`GridState`]. What it can't do itself (add,
//! duplicate and delete rows, set NULL, undo, open a long value) it asks for
//! as a [`Command`]. Cell fonts and row height come from Settings, through
//! [`fonts::look`].

use std::ops::Range;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Color32, CursorIcon, Event, EventFilter, FontId, Frame, Key, KeyboardShortcut, Margin, Modifiers, Pos2,
    Rect, Sense, Stroke, TextEdit, TextFormat, Ui, WidgetInfo, pos2, vec2,
};

use crate::fonts;
use crate::theme::{Palette, mono, sans};
use crate::widgets;

/// Keys for what the grid asks of its owner (proposal 11). All the app's
/// shortcuts are to be reviewed together some day.
pub const ADD_ROW: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::I);
pub const DUPLICATE_ROW: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::D);
pub const DELETE_ROWS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Backspace);
pub const SET_NULL: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::Backspace);
pub const OPEN_EDITOR: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::Enter);
pub const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
pub const REDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);
/// Selects the whole page.
pub const SELECT_ALL: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::A);
/// Copy arrives as an event of its own; this is for the menu's hint.
pub const COPY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::C);

pub const HEADER_HEIGHT: f32 = 30.0;
const PAD: f32 = 10.0;
/// The cell editor's outline.
const EDITOR_STROKE: f32 = 1.5;
const MIN_WIDTH: f32 = 48.0;
const MAX_FIT_WIDTH: f32 = 320.0;
/// Rows a copy will put on the clipboard at most.
const COPY_LIMIT: u64 = 50_000;
/// The width kept clear for a header's sort arrow.
const ARROW_ROOM: f32 = 14.0;

pub struct ColumnSpec {
    pub name: String,
    pub type_name: String,
    /// Drawn to the right, in the number font.
    pub numeric: bool,
    /// Dates and times: in the number font too, but from the left, as text.
    pub temporal: bool,
}

impl ColumnSpec {
    /// Whether its values are drawn in the number font, so their digits line up.
    fn digits(&self) -> bool {
        self.numeric || self.temporal
    }
}

pub enum RowState<'a> {
    Ready(&'a [Option<Box<str>>]),
    Loading,
    Failed(&'a str),
    /// Past the end of the data, e.g. rows deleted since the table was counted.
    Missing,
}

/// What a row is, for how it's marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowMark {
    Saved,
    /// Added, not yet committed.
    New,
    /// Staged for deletion.
    Deleted,
}

/// Why a new row's cell shows no value yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placeholder {
    /// The database fills it: the next key, or a generated value.
    Auto,
    /// The column's default fills it.
    Default,
    /// It must be filled before Commit.
    Required,
}

/// What the grid asks of its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Undo,
    Redo,
    AddRow,
    Duplicate(u64),
    Delete(Range<u64>),
    SetNull(Range<u64>, Range<usize>),
    /// Sets the text cells among these to an empty string.
    SetEmpty(Range<u64>, Range<usize>),
    /// The larger editor, for a long value or any cell.
    OpenEditor(Cell),
    /// Takes back the cell's edit, or the row's addition or deletion.
    Revert(Cell),
    /// Adds this condition to the table's filter, and runs it.
    Filter(String),
}

pub trait GridSource {
    fn row_count(&self) -> u64;
    /// Called once per frame with the rows on screen, before any [`row`](Self::row).
    fn visible(&mut self, rows: Range<u64>);
    fn row(&self, index: u64) -> RowState<'_>;
    /// The value staged for a cell, if any; `Some(None)` is a staged NULL.
    fn staged(&self, row: u64, col: usize) -> Option<Option<&str>>;
    /// Why a cell can't be edited, when it can't.
    fn edit_blocker(&self, row: u64, col: usize) -> Option<String>;
    /// Stages a typed value; the source unstages the cell if it's the original.
    fn stage(&mut self, row: u64, col: usize, value: Option<String>);
    /// Whether the row is saved, new or deleted.
    fn mark(&self, _row: u64) -> RowMark {
        RowMark::Saved
    }
    /// Why a new row's cell has no value yet, if it hasn't.
    fn placeholder(&self, _row: u64, _col: usize) -> Option<Placeholder> {
        None
    }
    /// The number in the gutter; new rows have none.
    fn number(&self, row: u64) -> Option<u64> {
        Some(row + 1)
    }
    /// Whether the value was cut for display, and opens whole in the larger editor.
    fn is_cut(&self, _row: u64, _col: usize) -> bool {
        false
    }
    /// Why the cell can't be NULL, when it can't.
    fn null_blocker(&self, _row: u64, _col: usize) -> Option<String> {
        Some("This column can't be set to NULL here.".into())
    }
    /// Why the cell can't be an empty string, when it can't.
    fn empty_blocker(&self, _row: u64, _col: usize) -> Option<String> {
        Some("This column can't be set to empty here.".into())
    }
    /// The highest number the gutter could show, to fit it to.
    fn highest_number(&self) -> u64 {
        self.row_count()
    }
    /// Whether clicking a column's header asks to sort by it.
    fn sortable(&self) -> bool {
        false
    }
    /// Whether the rows are sorted by this column: whether it's descending,
    /// and its place in the sort when there are several.
    fn sort_mark(&self, _col: usize) -> Option<(bool, Option<usize>)> {
        None
    }
    /// The conditions a cell's value offers in the right-click menu.
    fn value_filters(&self, _row: u64, _col: usize) -> Vec<String> {
        Vec::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub row: u64,
    pub col: usize,
}

#[derive(Default)]
pub struct GridState {
    pub widths: Vec<f32>,
    anchor: Option<Cell>,
    cursor: Option<Cell>,
    editing: Option<Editing>,
    /// A cell to open the editor on, next frame.
    pending_edit: Option<Cell>,
    /// Take the keyboard focus, next frame.
    want_focus: bool,
    /// Scroll back to the first row, next frame.
    to_top: bool,
    reveal_cursor: bool,
    fitted: bool,
    /// The cell fonts the widths were fitted to, and whether headers show
    /// types; a change fits them again.
    fitted_to: Option<(FontId, FontId, bool)>,
}

struct Editing {
    cell: Cell,
    text: String,
    /// What it opened with: leaving it as it was changes nothing, which keeps a NULL a NULL.
    initial: String,
    focused: bool,
    /// The editor's NULL button was pressed.
    null_pressed: bool,
}

impl GridState {
    pub fn cursor(&self) -> Option<Cell> {
        self.cursor
    }

    /// Whether a cell's editor is open.
    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    /// Selects a cell and scrolls it into view.
    pub fn select(&mut self, cell: Cell) {
        self.anchor = Some(cell);
        self.cursor = Some(cell);
        self.reveal_cursor = true;
    }

    /// Moves the cursor to a cell without scrolling to it: a column picked in
    /// the row panel is lit here if it's on screen, and the grid stays put.
    pub fn place(&mut self, cell: Cell) {
        self.anchor = Some(cell);
        self.cursor = Some(cell);
    }

    /// Takes the keyboard focus, next frame: after undo brings a tab forward,
    /// its grid has the keys.
    pub fn focus(&mut self) {
        self.want_focus = true;
    }

    /// Selects a cell and opens its editor, next frame.
    pub fn edit(&mut self, cell: Cell) {
        self.select(cell);
        self.pending_edit = Some(cell);
    }

    /// Closes the cell editor without staging what's in it, the selection kept:
    /// for when the row it's on goes away, as a discarded new row does.
    pub fn stop_editing(&mut self) {
        self.editing = None;
        self.pending_edit = None;
    }

    /// For rows that have replaced the ones shown: back to the first, with
    /// nothing selected. Column widths stay.
    pub fn back_to_top(&mut self) {
        self.anchor = None;
        self.cursor = None;
        self.editing = None;
        self.pending_edit = None;
        self.reveal_cursor = false;
        self.to_top = true;
    }

    /// The selected rows, top to bottom.
    pub fn selected_rows(&self) -> Option<Range<u64>> {
        self.selection().map(|(rows, _)| rows)
    }

    /// The cells selected, or the one under the cursor.
    pub fn selected_cells(&self) -> Option<(Range<u64>, Range<usize>)> {
        let c = self.cursor?;
        self.selection().or(Some((c.row..c.row + 1, c.col..c.col + 1)))
    }

    fn selection(&self) -> Option<(Range<u64>, Range<usize>)> {
        let (a, c) = (self.anchor?, self.cursor?);
        Some((a.row.min(c.row)..a.row.max(c.row) + 1, a.col.min(c.col)..a.col.max(c.col) + 1))
    }
}

#[derive(Default)]
pub struct GridOutput {
    pub visible: Range<u64>,
    /// Something to tell the user, e.g. what a copy did.
    pub message: Option<String>,
    /// Something for the grid's owner to do.
    pub command: Option<Command>,
    /// The column whose header was clicked, when the source is sortable.
    pub sort: Option<usize>,
    /// Copy as was chosen: the owner, which knows the columns' types, writes
    /// the text and puts it on the clipboard.
    pub copy_as: Option<CopyAs>,
}

/// The selection, as Copy would copy it, for Copy as.
#[derive(Clone, Debug, PartialEq)]
pub struct CopyAs {
    pub format: crate::export::Format,
    pub cols: Range<usize>,
    /// Each row's values in `cols`, staged edits included.
    pub rows: Vec<Vec<Option<String>>>,
}

/// Horizontal geometry: the gutter, then each column's left edge.
struct Columns {
    gutter: f32,
    lefts: Vec<f32>,
    total: f32,
}

impl Columns {
    fn new(gutter: f32, widths: &[f32]) -> Self {
        let mut lefts = Vec::with_capacity(widths.len());
        let mut x = gutter;
        for w in widths {
            lefts.push(x);
            x += w;
        }
        Self { gutter, lefts, total: x }
    }

    /// The column under content x, if any.
    fn at(&self, x: f32) -> Option<usize> {
        if x < self.gutter || x >= self.total {
            return None;
        }
        Some(self.lefts.partition_point(|left| *left <= x) - 1)
    }

    fn right(&self, col: usize) -> f32 {
        self.lefts.get(col + 1).copied().unwrap_or(self.total)
    }
}

/// Shows the grid. `label` names it for screen readers, e.g. the table name.
pub fn show(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    columns: &[ColumnSpec],
    state: &mut GridState,
    source: &mut dyn GridSource,
) -> GridOutput {
    let look = fonts::look(ui.ctx());
    let row_h = look.row_height;
    let sortable = source.sortable();
    let cell_fonts = CellFonts::new(&look);
    // Column names in the table's font, a touch smaller.
    let header_font = FontId::new(look.cell.size - 0.5, look.cell.family.clone());
    let fitted_to = Some((look.cell.clone(), look.number.clone(), look.column_types));
    if state.widths.len() != columns.len() || state.fitted_to != fitted_to {
        state.widths =
            columns.iter().map(|c| header_width(ui, c, &header_font, look.column_types, sortable)).collect();
        state.fitted = false;
        state.fitted_to = fitted_to;
    }
    let count = source.row_count();
    // Row numbers in the table's number font, a little smaller.
    let row_number = FontId::new(look.cell.size - 2.0, look.number.family.clone());
    let gutter = gutter_width(ui, source.highest_number(), &row_number);
    let id = ui.scope_id().with("data-grid");
    let mut output = GridOutput::default();

    let mut scroll = egui::ScrollArea::both().id_salt("grid-scroll").auto_shrink([false; 2]);
    if std::mem::take(&mut state.to_top) {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.show_viewport(ui, |ui, viewport| {
        let geo = Columns::new(gutter, &state.widths);
        let content_h = HEADER_HEIGHT as f64 + count as f64 * row_h as f64;
        ui.set_min_size(vec2(geo.total, content_h as f32));

        let clip = ui.clip_rect();
        // Content → screen. Rows are placed relative to the scroll offset in
        // f64, so they stay pixel-aligned even half a million rows down.
        let sx = |x: f32| clip.left() + (x - viewport.min.x);
        let sy = |y: f64| clip.top() + (y - viewport.min.y as f64) as f32;
        let row_top = |row: u64| sy(HEADER_HEIGHT as f64 + row as f64 * row_h as f64);

        let first = ((viewport.min.y as f64 / row_h as f64).floor() as u64).min(count);
        let last = ((((viewport.max.y - HEADER_HEIGHT) as f64) / row_h as f64).ceil().max(0.0) as u64 + 1)
            .min(count);
        let rows = first..last.max(first);
        let first_col = geo.at(viewport.min.x + gutter).unwrap_or(0);
        let last_col = geo.at(viewport.max.x).map_or(columns.len(), |c| c + 1);
        let cols = first_col.min(columns.len())..last_col;
        source.visible(rows.clone());
        output.visible = rows.clone();
        if let Some(cell) = state.pending_edit.take() {
            open_cell(state, source, cell, &mut output);
        }

        if !state.fitted && fit_widths(ui, columns, state, source, rows.clone(), &look) {
            state.fitted = true;
        }

        // ---- input ---------------------------------------------------------
        let data_area = Rect::from_min_max(pos2(clip.left() + gutter, clip.top() + HEADER_HEIGHT), clip.max);
        let response = ui.interact(clip, id, Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Grid, true, label));
        if std::mem::take(&mut state.want_focus) {
            response.request_focus();
        }
        let cell_at = |pos: Pos2| -> Option<Cell> {
            if !data_area.contains(pos) {
                return None;
            }
            let col = geo.at(pos.x - clip.left() + viewport.min.x)?;
            let y = (pos.y - clip.top()) as f64 + viewport.min.y as f64 - HEADER_HEIGHT as f64;
            let row = (y / row_h as f64).floor() as u64;
            (row < count).then_some(Cell { row, col })
        };
        let pointer = response.interact_pointer_pos().or(response.hover_pos());
        let shift = ui.input(|i| i.modifiers.shift);
        // A real click: Enter on the focused grid counts as a click too, and
        // mustn't move the cursor to wherever the pointer happens to be.
        if response.clicked_by(egui::PointerButton::Primary) || response.drag_started() {
            response.request_focus();
            if let Some(pos) = pointer {
                let in_gutter = pos.x < clip.left() + gutter && pos.y > clip.top() + HEADER_HEIGHT;
                if let Some(cell) = cell_at(pos) {
                    if !shift {
                        state.anchor = Some(cell);
                    }
                    state.cursor = Some(cell);
                } else if in_gutter && !columns.is_empty() {
                    let y = (pos.y - clip.top()) as f64 + viewport.min.y as f64 - HEADER_HEIGHT as f64;
                    let row = ((y / row_h as f64).floor() as u64).min(count.saturating_sub(1));
                    state.anchor = Some(Cell { row, col: 0 });
                    state.cursor = Some(Cell { row, col: columns.len() - 1 });
                }
            }
        } else if response.dragged()
            && let Some(cell) = pointer.and_then(cell_at)
        {
            state.cursor = Some(cell);
        }
        if response.double_clicked()
            && let Some(cell) = pointer.and_then(cell_at)
        {
            open_cell(state, source, cell, &mut output);
        }
        // A right-click moves the cursor there, unless it's in the selection.
        if response.secondary_clicked()
            && let Some(cell) = pointer.and_then(cell_at)
            && !state.selection().is_some_and(|(r, c)| r.contains(&cell.row) && c.contains(&cell.col))
        {
            state.anchor = Some(cell);
            state.cursor = Some(cell);
        }
        response.context_menu(|ui| context_menu(ui, state, source, &mut output));

        let focused = response.has_focus() && state.editing.is_none();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
                )
            });
            let page = (clip.height() / row_h).floor().max(1.0) as u64 - 1;
            handle_keys(ui, state, source, columns.len(), count, page.max(1), &mut output);
        }

        // ---- cells ---------------------------------------------------------
        let painter = ui.painter_at(clip);
        let hovered_row =
            if response.hovered() { response.hover_pos().and_then(cell_at).map(|c| c.row) } else { None };
        let selection = state.selection();
        let select_fill = p.drv_pg.gamma_multiply(0.14);

        for row in rows.clone() {
            let top = row_top(row);
            let row_rect = Rect::from_min_max(pos2(clip.left(), top), pos2(clip.right(), top + row_h));
            let mark = source.mark(row);
            let fill = match mark {
                RowMark::New => Some(p.ok_tint),
                RowMark::Deleted => Some(p.err_tint),
                RowMark::Saved if hovered_row == Some(row) => Some(p.hov),
                // The second row, the fourth…
                RowMark::Saved if look.row_stripes && row % 2 == 1 => Some(p.stripe),
                RowMark::Saved => None,
            };
            if let Some(fill) = fill {
                painter.rect_filled(row_rect, 0, fill);
            }
            let values = source.row(row);
            for col in cols.clone() {
                let rect =
                    Rect::from_min_max(pos2(sx(geo.lefts[col]), top), pos2(sx(geo.right(col)), top + row_h));
                let selected = selection.as_ref().is_some_and(|(r, c)| r.contains(&row) && c.contains(&col));
                let staged = source.staged(row, col);
                if staged.is_some() {
                    painter.rect_filled(rect, 0, p.accent_tint);
                    painter.rect_filled(Rect::from_min_size(rect.min, vec2(2.0, row_h)), 0, p.accent);
                } else if selected {
                    painter.rect_filled(rect, 0, select_fill);
                }
                match &values {
                    RowState::Ready(_) if let Some(placeholder) = source.placeholder(row, col) => {
                        paint_placeholder(ui, &painter, p, rect, placeholder, &cell_fonts);
                    }
                    RowState::Ready(values) => {
                        let value = match staged {
                            Some(v) => v,
                            None => values.get(col).and_then(|v| v.as_deref()),
                        };
                        let look = Look {
                            numeric: columns[col].numeric,
                            digits: columns[col].digits(),
                            struck: mark == RowMark::Deleted,
                            cut: source.is_cut(row, col),
                        };
                        paint_value(ui, &painter, p, rect, value, &cell_fonts, look);
                    }
                    RowState::Loading => {
                        let bar = Rect::from_min_size(
                            pos2(rect.left() + PAD, rect.center().y - 4.0),
                            vec2(((rect.width() - 2.0 * PAD) * 0.6).max(0.0), 8.0),
                        );
                        painter.rect_filled(bar, 4, p.hov);
                    }
                    RowState::Failed(message) if col == cols.start => {
                        let galley = elided(ui, message, sans(12.0), p.err, clip.right() - rect.left() - PAD);
                        painter.galley(
                            pos2(rect.left() + PAD, rect.center().y - galley.size().y / 2.0),
                            galley,
                            p.err,
                        );
                    }
                    RowState::Failed(_) | RowState::Missing => {}
                }
            }
            painter.hline(clip.x_range(), top + row_h - 0.5, Stroke::new(1.0, p.border));
        }

        if let Some(cursor) = state.cursor
            && rows.contains(&cursor.row)
            && cursor.col < columns.len()
        {
            let top = row_top(cursor.row);
            let rect = Rect::from_min_max(
                pos2(sx(geo.lefts[cursor.col]), top),
                pos2(sx(geo.right(cursor.col)), top + row_h),
            );
            let color = if response.has_focus() { p.accent } else { p.border_strong };
            painter.rect_stroke(rect.shrink(0.5), 0, Stroke::new(1.5, color), egui::StrokeKind::Inside);
        }

        // ---- header and gutter, pinned over the cells ------------------------
        let header = Rect::from_min_size(clip.min, vec2(clip.width(), HEADER_HEIGHT));
        painter.rect_filled(header, 0, p.surface);
        for col in cols.clone() {
            let rect = Rect::from_min_max(
                pos2(sx(geo.lefts[col]), clip.top()),
                pos2(sx(geo.right(col)), clip.top() + HEADER_HEIGHT),
            );
            // Short of the resize handles at its edges, and of the gutter.
            let names = Rect::from_min_max(pos2(clip.left() + gutter, clip.top()), header.right_bottom());
            let area = rect.shrink2(vec2(4.0, 0.0)).intersect(names);
            let mark = source.sort_mark(col);
            let descending = mark.map(|(descending, _)| descending);
            let mut hovered = false;
            // With types off, a column's type shows on resting over its name.
            let type_name = &columns[col].type_name;
            let type_hint = !look.column_types && !type_name.is_empty();
            if area.is_positive() && (sortable || type_hint) {
                // No focus: a stop for Tab here would take it away from the grid's own moves.
                let sense = if sortable { Sense::CLICK } else { Sense::hover() };
                let r = ui.interact(area, id.with(("header", col)), sense);
                if sortable {
                    hovered = r.hovered();
                    if hovered {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if r.clicked() {
                        output.sort = Some(col);
                    }
                    r.widget_info(|| WidgetInfo::labeled(egui::Role::ColumnHeader, true, &columns[col].name));
                    if let Some(descending) = descending {
                        ui.ctx().accesskit_node_builder(r.id, |node| {
                            node.set_sort_direction(if descending {
                                egui::accesskit::SortDirection::Descending
                            } else {
                                egui::accesskit::SortDirection::Ascending
                            });
                        });
                    }
                }
                if type_hint {
                    r.on_hover_text(egui::RichText::new(type_name).font(mono(11.0)));
                }
            }
            if hovered {
                painter.rect_filled(rect, 0, p.hov);
            }
            paint_header(ui, &painter, p, rect, &columns[col], &header_font, look.column_types, sortable);
            if let Some((descending, place)) = mark {
                paint_sort_arrow(&painter, rect, descending, p.accent);
                if let Some(place) = place {
                    let at = pos2(rect.right() - 16.0, rect.center().y);
                    painter.text(at, egui::Align2::RIGHT_CENTER, place.to_string(), mono(9.5), p.accent);
                }
            } else if hovered {
                paint_sort_arrow(&painter, rect, false, p.faint);
            }
            painter.vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, p.border));
        }
        painter.hline(header.x_range(), header.bottom() - 0.5, Stroke::new(1.0, p.border_strong));

        let gutter_rect = Rect::from_min_max(clip.min, pos2(clip.left() + gutter, clip.bottom()));
        painter.rect_filled(gutter_rect, 0, p.panel);
        let selected_rows = selection.as_ref().map(|(r, _)| r.clone());
        for row in rows.clone() {
            let top = row_top(row);
            let selected = selected_rows.as_ref().is_some_and(|r| r.contains(&row));
            let (text, color) = match (source.mark(row), source.number(row)) {
                (RowMark::New, _) => ("+".to_owned(), p.ok),
                (RowMark::Deleted, _) => ("−".to_owned(), p.err),
                (RowMark::Saved, n) => {
                    (n.map(thousands).unwrap_or_default(), if selected { p.fg } else { p.faint })
                }
            };
            let galley = ui.painter().layout_no_wrap(text, row_number.clone(), color);
            let pos =
                pos2(gutter_rect.right() - 8.0 - galley.size().x, top + (row_h - galley.size().y) / 2.0);
            painter.galley(pos, galley, color);
        }
        painter.rect_filled(Rect::from_min_size(clip.min, vec2(gutter, HEADER_HEIGHT)), 0, p.panel);
        painter.vline(gutter_rect.right() - 0.5, clip.y_range(), Stroke::new(1.0, p.border));
        painter.hline(gutter_rect.x_range(), header.bottom() - 0.5, Stroke::new(1.0, p.border_strong));

        // Column resizing: a handle on each visible column's right edge.
        for col in cols.clone() {
            let edge = sx(geo.right(col));
            let handle = Rect::from_center_size(
                pos2(edge, clip.top() + HEADER_HEIGHT / 2.0),
                vec2(8.0, HEADER_HEIGHT),
            );
            let r = ui.interact(handle, id.with(("resize", col)), Sense::drag());
            r.widget_info(|| {
                WidgetInfo::labeled(egui::Role::Splitter, true, format!("Resize {}", columns[col].name))
            });
            if r.hovered() || r.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeColumn);
                painter.vline(edge - 0.5, clip.y_range(), Stroke::new(1.0, p.accent));
            }
            if r.dragged() {
                state.widths[col] = (state.widths[col] + r.drag_delta().x).max(MIN_WIDTH);
            }
        }

        // ---- editing ---------------------------------------------------------
        if let Some(editing) = &mut state.editing {
            let cell = editing.cell;
            if rows.contains(&cell.row) && cols.contains(&cell.col) {
                let top = row_top(cell.row);
                // The cell's own width, no wider, as much of it as shows (asked for
                // 2026-11-14: a narrow column's editor reaching over the next, at
                // least 180 points, looked out of place).
                let left = sx(geo.lefts[cell.col]).max(clip.left());
                let right = sx(geo.right(cell.col)).min(clip.right());
                let rect = Rect::from_min_max(pos2(left, top), pos2(right, top + row_h));
                let font = cell_fonts.value(columns[cell.col].digits()).clone();
                // A NULL button at the editor's end, when the column may be NULL and the
                // editor has room for it beside the text; ⌥⌫ sets NULL either way.
                let nullable = source.null_blocker(cell.row, cell.col).is_none();
                let room = if nullable && rect.width() > 110.0 { 46 } else { 8 };
                // The text where the cell had it, so it doesn't jump as editing starts
                // (2026-11-14): centred in the row, as `paint_cell` puts it, inside the
                // editor's 1.5-point outline.
                let text_h = ui.painter().layout_no_wrap("Ag".into(), font.clone(), p.fg).size().y;
                let top = ((row_h - text_h) / 2.0 - EDITOR_STROKE).round().clamp(0.0, 20.0) as i8;
                let edit = ui.put(
                    rect,
                    TextEdit::singleline(&mut editing.text)
                        .font(font)
                        // With a frame of its own, egui takes the margin from the frame.
                        .frame(
                            Frame::new()
                                .fill(p.surface)
                                .stroke(Stroke::new(EDITOR_STROKE, p.accent))
                                .inner_margin(Margin { left: 8, right: room, top, bottom: 0 }),
                        ),
                );
                let name = format!("{}, row {}", columns[cell.col].name, thousands(cell.row + 1));
                ui.ctx().accesskit_node_builder(edit.id, |node| node.set_label(name));
                let null = (room > 8).then(|| {
                    let area =
                        Rect::from_center_size(pos2(rect.right() - 23.0, rect.center().y), vec2(34.0, 18.0));
                    let key = widgets::shortcut_label(ui.ctx(), &SET_NULL);
                    null_button(ui, p, area, id.with("null")).on_hover_ui(widgets::key_tip(
                        p,
                        "Set to NULL",
                        &key,
                        None,
                    ))
                });
                if let Some(null) = &null {
                    null.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Set to NULL"));
                    if null.is_pointer_button_down_on() {
                        editing.null_pressed = true;
                    }
                }
                if null.as_ref().is_some_and(egui::Response::clicked)
                    || (editing.null_pressed && edit.lost_focus())
                {
                    state.editing = None;
                    source.stage(cell.row, cell.col, None);
                    response.request_focus();
                } else if !editing.focused {
                    edit.request_focus();
                    editing.focused = true;
                } else if edit.lost_focus() && !editing.null_pressed {
                    let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
                    finish_editing(state, source, !cancelled);
                    response.request_focus();
                }
            } else {
                // Scrolled away from the cell: keep what was typed.
                finish_editing(state, source, true);
            }
        }

        if std::mem::take(&mut state.reveal_cursor)
            && let Some(cursor) = state.cursor
            && cursor.col < columns.len()
        {
            // Pad by the pinned header and gutter so the cell isn't hidden under them.
            let top = row_top(cursor.row);
            let target = Rect::from_min_max(
                pos2(sx(geo.lefts[cursor.col]) - gutter, top - HEADER_HEIGHT),
                pos2(sx(geo.right(cursor.col)), top + row_h),
            );
            ui.scroll_to_rect(target, None);
        }
    });
    output
}

fn handle_keys(
    ui: &Ui,
    state: &mut GridState,
    source: &mut dyn GridSource,
    ncols: usize,
    count: u64,
    page: u64,
    output: &mut GridOutput,
) {
    let events = ui.input(|i| i.events.clone());
    for event in &events {
        // What needs no rows: adding one, undo and redo.
        if let Event::Key { key, pressed: true, modifiers, .. } = event {
            let is = |s: &KeyboardShortcut| modifiers.matches_exact(s.modifiers) && *key == s.logical_key;
            if is(&ADD_ROW) {
                output.command = Some(Command::AddRow);
            } else if is(&UNDO) {
                output.command = Some(Command::Undo);
            } else if is(&REDO) {
                output.command = Some(Command::Redo);
            }
        }
    }
    if ncols == 0 || count == 0 {
        return;
    }
    let message = &mut output.message;
    for event in events {
        match event {
            Event::Copy => *message = copy_selection(ui, state, source),
            Event::Key { key, pressed: true, modifiers, .. } => {
                let cursor = state.cursor.unwrap_or(Cell { row: 0, col: 0 });
                let is = |s: &KeyboardShortcut| {
                    modifiers.matches_exact(s.modifiers)
                        && (key == s.logical_key || (s.logical_key == Key::Backspace && key == Key::Delete))
                };
                let (rows, cols) =
                    state.selection().unwrap_or((cursor.row..cursor.row + 1, cursor.col..cursor.col + 1));
                if is(&DUPLICATE_ROW) {
                    output.command = Some(Command::Duplicate(cursor.row));
                    continue;
                } else if is(&DELETE_ROWS) {
                    output.command = Some(Command::Delete(rows));
                    continue;
                } else if is(&SET_NULL) {
                    output.command = Some(Command::SetNull(rows, cols));
                    continue;
                } else if is(&OPEN_EDITOR) {
                    output.command = Some(Command::OpenEditor(cursor));
                    continue;
                } else if is(&SELECT_ALL) {
                    state.anchor = Some(Cell { row: 0, col: 0 });
                    state.cursor = Some(Cell { row: count - 1, col: ncols - 1 });
                    continue;
                }
                let (last_row, last_col) = (count - 1, ncols - 1);
                let jump = modifiers.command;
                let target = match key {
                    Key::ArrowUp if jump => Cell { row: 0, ..cursor },
                    Key::ArrowDown if jump => Cell { row: last_row, ..cursor },
                    Key::ArrowLeft if jump => Cell { col: 0, ..cursor },
                    Key::ArrowRight if jump => Cell { col: last_col, ..cursor },
                    Key::ArrowUp => Cell { row: cursor.row.saturating_sub(1), ..cursor },
                    Key::ArrowDown => Cell { row: (cursor.row + 1).min(last_row), ..cursor },
                    Key::ArrowLeft => Cell { col: cursor.col.saturating_sub(1), ..cursor },
                    Key::ArrowRight => Cell { col: (cursor.col + 1).min(last_col), ..cursor },
                    Key::PageUp => Cell { row: cursor.row.saturating_sub(page), ..cursor },
                    Key::PageDown => Cell { row: (cursor.row + page).min(last_row), ..cursor },
                    Key::Home => Cell { row: if jump { 0 } else { cursor.row }, col: 0 },
                    Key::End => Cell { row: if jump { last_row } else { cursor.row }, col: last_col },
                    Key::Tab if modifiers.shift => Cell { col: cursor.col.saturating_sub(1), ..cursor },
                    Key::Tab => Cell { col: (cursor.col + 1).min(last_col), ..cursor },
                    Key::Enter | Key::F2 if !modifiers.any() => {
                        let mut opened = GridOutput::default();
                        open_cell(state, source, cursor, &mut opened);
                        output.command = opened.command.or(output.command.take());
                        if opened.message.is_some() {
                            *message = opened.message;
                        }
                        continue;
                    }
                    Key::Escape => {
                        state.anchor = state.cursor;
                        continue;
                    }
                    _ => continue,
                };
                let extend = modifiers.shift && key != Key::Tab;
                if !extend {
                    state.anchor = Some(target);
                }
                state.cursor = Some(target);
                state.reveal_cursor = true;
            }
            _ => {}
        }
    }
}

/// The cell editor's NULL button: a small chip at its end. The row panel's
/// editor has the same.
pub fn null_button(ui: &mut Ui, p: &Palette, area: Rect, id: egui::Id) -> egui::Response {
    let response = ui.interact(area, id, Sense::click());
    let hovered = response.hovered();
    let fill = if hovered { p.hov } else { p.panel };
    ui.painter().rect(area, 4, fill, Stroke::new(1.0, p.border_strong), egui::StrokeKind::Inside);
    let color = if hovered { p.fg } else { p.muted };
    let galley = ui.painter().layout_no_wrap("NULL".into(), mono(9.5), color);
    ui.painter().galley(area.center() - galley.size() / 2.0, galley, color);
    response
}

/// Edits a cell in place, or asks for the larger editor when its value was cut.
fn open_cell(state: &mut GridState, source: &dyn GridSource, cell: Cell, output: &mut GridOutput) {
    if source.is_cut(cell.row, cell.col) {
        state.anchor = Some(cell);
        state.cursor = Some(cell);
        output.command = Some(Command::OpenEditor(cell));
    } else {
        output.message = start_editing(state, source, cell).or(output.message.take());
    }
}

/// The right-click menu: what the keys do, for the cell or rows under it.
fn context_menu(ui: &mut Ui, state: &mut GridState, source: &mut dyn GridSource, output: &mut GridOutput) {
    let ctx = ui.ctx().clone();
    let key = |s: &KeyboardShortcut| widgets::shortcut_label(&ctx, s);
    let enter = widgets::enter_key(&ctx);
    let cursor = state.cursor;
    let (rows, cols) = match (state.selection(), cursor) {
        (Some(selection), _) => selection,
        (None, Some(c)) => (c.row..c.row + 1, c.col..c.col + 1),
        (None, None) => (0..0, 0..0),
    };
    // The key is shown, not part of the name, as on the app's other buttons.
    let item = widgets::menu_item;
    let mut command = None;
    if let Some(c) = cursor {
        let editable = source.edit_blocker(c.row, c.col).is_none();
        if item(ui, "Edit", enter.to_owned(), editable) {
            command = source.is_cut(c.row, c.col).then_some(Command::OpenEditor(c));
            if command.is_none() {
                state.edit(c);
            }
        }
        if item(ui, "Open in editor", key(&OPEN_EDITOR), editable) {
            command = Some(Command::OpenEditor(c));
        }
        let nullable = rows.clone().any(|r| cols.clone().any(|col| source.null_blocker(r, col).is_none()));
        if item(ui, "Set to NULL", key(&SET_NULL), nullable) {
            command = Some(Command::SetNull(rows.clone(), cols.clone()));
        }
        let emptiable = rows.clone().any(|r| cols.clone().any(|col| source.empty_blocker(r, col).is_none()));
        if item(ui, "Set to empty", String::new(), emptiable) {
            command = Some(Command::SetEmpty(rows.clone(), cols.clone()));
        }
        let changed = source.staged(c.row, c.col).is_some() || source.mark(c.row) != RowMark::Saved;
        if item(ui, "Revert", String::new(), changed) {
            command = Some(Command::Revert(c));
        }
        ui.separator();
        let conditions = source.value_filters(c.row, c.col);
        if !conditions.is_empty() {
            let button = egui::Button::new("Filter").right_text(widgets::submenu_chevron());
            let (response, _) = egui::containers::menu::SubMenuButton::from_button(button).ui(ui, |ui| {
                for condition in conditions {
                    if item(ui, &condition, String::new(), true) {
                        command = Some(Command::Filter(condition));
                    }
                }
                widgets::menu_width(ui);
            });
            response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Filter"));
            ui.separator();
        }
    }
    // SQL's word, as the strip's + Insert (2026-11-14; Add a row before).
    if item(ui, "Insert row", key(&ADD_ROW), true) {
        command = Some(Command::AddRow);
    }
    let saved = cursor.is_some_and(|c| source.mark(c.row) == RowMark::Saved);
    if item(ui, "Duplicate row", key(&DUPLICATE_ROW), saved) {
        command = cursor.map(|c| Command::Duplicate(c.row));
    }
    let n = rows.end - rows.start;
    let label = if n > 1 { format!("Delete {} rows", thousands(n)) } else { "Delete row".to_owned() };
    let deletable = rows.clone().any(|r| source.mark(r) != RowMark::Deleted);
    if item(ui, &label, key(&DELETE_ROWS), deletable) {
        command = Some(Command::Delete(rows.clone()));
    }
    ui.separator();
    if item(ui, "Copy", key(&COPY), cursor.is_some()) {
        output.message = copy_selection(ui, state, source);
        ui.close();
    }
    let mut copy_as = None;
    ui.add_enabled_ui(cursor.is_some(), |ui| {
        let button = egui::Button::new("Copy as").right_text(widgets::submenu_chevron());
        let (response, _) = egui::containers::menu::SubMenuButton::from_button(button).ui(ui, |ui| {
            use crate::export::Format;
            for (format, label) in [
                (Format::Csv, "CSV"),
                (Format::Json, "JSON"),
                (Format::Sql, "SQL INSERT"),
                (Format::Markdown, "Markdown"),
            ] {
                if item(ui, label, String::new(), true) {
                    copy_as = Some(format);
                }
            }
            widgets::menu_width(ui);
        });
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Copy as"));
    });
    widgets::menu_width(ui);
    if let Some(format) = copy_as {
        match selected_values(state, source) {
            Ok((cols, rows)) => output.copy_as = Some(CopyAs { format, cols, rows }),
            Err(why) => output.message = Some(why),
        }
        ui.close();
    }
    if command.is_some() || state.pending_edit.is_some() {
        output.command = command.or(output.command.take());
        ui.close();
    }
}

/// Opens the editor on a cell, or says why it can't be edited.
fn start_editing(state: &mut GridState, source: &dyn GridSource, cell: Cell) -> Option<String> {
    if let Some(reason) = source.edit_blocker(cell.row, cell.col) {
        return Some(reason);
    }
    let current = match source.staged(cell.row, cell.col) {
        Some(staged) => staged.map(str::to_owned),
        None => match source.row(cell.row) {
            RowState::Ready(values) => values.get(cell.col).and_then(|v| v.as_deref().map(str::to_owned)),
            _ => return None,
        },
    };
    state.anchor = Some(cell);
    state.cursor = Some(cell);
    let text = current.unwrap_or_default();
    state.editing = Some(Editing { cell, initial: text.clone(), text, focused: false, null_pressed: false });
    None
}

/// Hands the typed value to the source to stage.
fn finish_editing(state: &mut GridState, source: &mut dyn GridSource, keep: bool) {
    let Some(editing) = state.editing.take() else { return };
    if keep && editing.text != editing.initial {
        source.stage(editing.cell.row, editing.cell.col, Some(editing.text));
    }
}

/// Copies the selection as tab-separated text, as spreadsheets paste it.
fn copy_selection(ui: &Ui, state: &GridState, source: &dyn GridSource) -> Option<String> {
    state.selection()?;
    let (cols, values) = match selected_values(state, source) {
        Ok(selected) => selected,
        Err(why) => return Some(why),
    };
    let mut text = String::new();
    for row in &values {
        let line: Vec<&str> = row.iter().map(|v| v.as_deref().unwrap_or("")).collect();
        text.push_str(&line.join("\t"));
        text.push('\n');
    }
    let n = values.len() as u64;
    ui.ctx().copy_text(text);
    let cells = n * (cols.end - cols.start) as u64;
    Some(if cells == 1 { "Copied 1 value".into() } else { format!("Copied {} rows", thousands(n)) })
}

/// The selection's columns, and its rows' values in them.
type Selected = (Range<usize>, Vec<Vec<Option<String>>>);

/// The selection's columns, and its rows' values in them as the grid shows
/// them; or why they can't be copied.
fn selected_values(state: &GridState, source: &dyn GridSource) -> Result<Selected, String> {
    let Some((rows, cols)) = state.selection() else { return Err("Nothing is selected".into()) };
    if rows.end - rows.start > COPY_LIMIT {
        return Err(format!("Copy is limited to {} rows for now", thousands(COPY_LIMIT)));
    }
    let mut values = Vec::new();
    for row in rows {
        let RowState::Ready(shown) = source.row(row) else {
            return Err("Some selected rows haven't loaded yet; scroll through them, then copy".into());
        };
        values.push(
            cols.clone()
                .map(|col| match source.staged(row, col) {
                    Some(staged) => staged.map(str::to_owned),
                    None => shown.get(col).and_then(|v| v.as_deref()).map(str::to_owned),
                })
                .collect(),
        );
    }
    Ok((cols, values))
}

/// The fonts cells are drawn in, from Settings.
struct CellFonts {
    text: FontId,
    number: FontId,
    null: FontId,
}

impl CellFonts {
    fn new(look: &fonts::TextLook) -> Self {
        // NULL in the table's font, in italics, as small as a new row's placeholders.
        let null = FontId::new(look.cell.size - 1.0, look.cell.family.clone());
        Self { text: look.cell.clone(), number: look.number.clone(), null }
    }

    fn value(&self, digits: bool) -> &FontId {
        if digits { &self.number } else { &self.text }
    }
}

/// How a value is drawn: numbers to the right, numbers and dates in the
/// number font, deleted rows struck through, and a cut value with a tag
/// saying there's more.
struct Look {
    numeric: bool,
    digits: bool,
    struck: bool,
    cut: bool,
}

fn paint_value(
    ui: &Ui,
    painter: &egui::Painter,
    p: &Palette,
    rect: Rect,
    value: Option<&str>,
    fonts: &CellFonts,
    look: Look,
) {
    let numeric = look.numeric;
    let tag = look.cut.then(|| ui.painter().layout_no_wrap("1k+".into(), mono(9.5), p.faint));
    let tag_room = tag.as_ref().map_or(0.0, |t| t.size().x + 6.0);
    let room = rect.width() - 2.0 * PAD - tag_room;
    if room <= 0.0 {
        return;
    }
    let galley = match value {
        None => {
            let mut job = LayoutJob::single_section(
                "NULL".into(),
                TextFormat {
                    font_id: fonts.null.clone(),
                    color: p.faint,
                    italics: true,
                    ..Default::default()
                },
            );
            job.wrap = TextWrapping {
                max_width: room,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            ui.painter().layout_job(job)
        }
        Some(text) => {
            // Only what can fit gets laid out; values can be a thousand characters.
            let budget = (room / 4.0) as usize + 2;
            let shown: String =
                text.chars().take(budget).map(|c| if c.is_control() { ' ' } else { c }).collect();
            elided(ui, &shown, fonts.value(look.digits).clone(), p.fg, room)
        }
    };
    let y = rect.center().y - galley.size().y / 2.0;
    let x = if numeric && value.is_some() { rect.right() - PAD - galley.size().x } else { rect.left() + PAD };
    let width = galley.size().x;
    let color = if look.struck { p.muted } else { p.fg };
    painter.galley(pos2(x, y), galley, color);
    if look.struck {
        painter.hline(x..=x + width, rect.center().y, Stroke::new(1.0, p.err));
    }
    if let Some(tag) = tag {
        let at = pos2(rect.right() - PAD - tag.size().x, rect.center().y - tag.size().y / 2.0);
        painter.galley(at, tag, p.faint);
    }
}

/// A new row's cell with no value yet: auto, default, or required.
fn paint_placeholder(
    ui: &Ui,
    painter: &egui::Painter,
    p: &Palette,
    rect: Rect,
    placeholder: Placeholder,
    fonts: &CellFonts,
) {
    let (text, color) = match placeholder {
        Placeholder::Auto => ("auto", p.faint),
        Placeholder::Default => ("default", p.faint),
        Placeholder::Required => ("required", p.err),
    };
    // Cut to the column with an ellipsis, as a value is, so it doesn't run into
    // the next column (2026-11-14); with no room at all, only the outline shows.
    let room = rect.width() - 2.0 * PAD;
    if room > 0.0 {
        let mut job = LayoutJob::single_section(
            text.into(),
            TextFormat {
                font_id: FontId::new(fonts.text.size - 1.0, fonts.text.family.clone()),
                color,
                italics: true,
                ..Default::default()
            },
        );
        job.wrap = TextWrapping {
            max_width: room,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = ui.painter().layout_job(job);
        painter.galley(pos2(rect.left() + PAD, rect.center().y - galley.size().y / 2.0), galley, color);
    }
    if placeholder == Placeholder::Required {
        painter.rect_stroke(rect.shrink(1.0), 0, Stroke::new(1.0, p.err), egui::StrokeKind::Inside);
    }
}

/// A column's name, its type beside it, from the left; or, with types off,
/// its name alone, centred.
#[allow(clippy::too_many_arguments)]
fn paint_header(
    ui: &Ui,
    painter: &egui::Painter,
    p: &Palette,
    rect: Rect,
    column: &ColumnSpec,
    font: &FontId,
    types: bool,
    sortable: bool,
) {
    let room = rect.width() - 2.0 * PAD - arrow_room(types, sortable);
    if room <= 0.0 {
        return;
    }
    let mut job = LayoutJob::default();
    job.append(&column.name, 0.0, TextFormat::simple(font.clone(), p.fg));
    if types {
        job.append(&column.type_name, 6.0, TextFormat::simple(mono(10.0), p.faint));
    }
    job.wrap =
        TextWrapping { max_width: room, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let galley = ui.painter().layout_job(job);
    let x = if types { rect.left() + PAD } else { rect.center().x - galley.size().x / 2.0 };
    painter.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, p.fg);
}

/// What a header keeps clear for its sort arrow: on the right, and on both
/// sides of a name that's centred, to stay centred.
fn arrow_room(types: bool, sortable: bool) -> f32 {
    match (sortable, types) {
        (false, _) => 0.0,
        (true, true) => ARROW_ROOM,
        (true, false) => 2.0 * ARROW_ROOM,
    }
}

/// An arrow at a header's right end, pointing the way the values run.
fn paint_sort_arrow(painter: &egui::Painter, rect: Rect, descending: bool, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    let center = pos2(rect.right() - 11.0, rect.center().y);
    let reach = if descending { 4.5 } else { -4.5 };
    let tip = center + vec2(0.0, reach);
    painter.line_segment([center - vec2(0.0, reach), tip], stroke);
    let back = -reach * 0.75;
    painter.line_segment([tip + vec2(-3.5, back), tip], stroke);
    painter.line_segment([tip + vec2(3.5, back), tip], stroke);
}

fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

fn header_width(ui: &Ui, column: &ColumnSpec, font: &FontId, types: bool, sortable: bool) -> f32 {
    let name = ui.painter().layout_no_wrap(column.name.clone(), font.clone(), Color32::PLACEHOLDER).size().x;
    let kind = if types {
        6.0 + ui.painter().layout_no_wrap(column.type_name.clone(), mono(10.0), Color32::PLACEHOLDER).size().x
    } else {
        0.0
    };
    (name + kind + 2.0 * PAD + arrow_room(types, sortable)).clamp(MIN_WIDTH, MAX_FIT_WIDTH)
}

/// Widens columns to fit the first screenful of values. Returns false while
/// those rows are still loading.
fn fit_widths(
    ui: &Ui,
    columns: &[ColumnSpec],
    state: &mut GridState,
    source: &dyn GridSource,
    rows: Range<u64>,
    look: &fonts::TextLook,
) -> bool {
    if rows.is_empty() {
        return source.row_count() == 0;
    }
    for row in rows.clone() {
        if !matches!(source.row(row), RowState::Ready(_) | RowState::Missing) {
            return false;
        }
    }
    for (col, spec) in columns.iter().enumerate() {
        let font = if spec.digits() { look.number.clone() } else { look.cell.clone() };
        let mut widest: f32 = 0.0;
        for row in rows.clone() {
            if let RowState::Ready(values) = source.row(row) {
                let text = values.get(col).and_then(|v| v.as_deref()).unwrap_or("NULL");
                let sample: String = text.chars().take(64).collect();
                widest = widest
                    .max(ui.painter().layout_no_wrap(sample, font.clone(), Color32::PLACEHOLDER).size().x);
            }
        }
        state.widths[col] = state.widths[col].max((widest + 2.0 * PAD).clamp(MIN_WIDTH, MAX_FIT_WIDTH));
    }
    true
}

fn gutter_width(ui: &Ui, count: u64, font: &FontId) -> f32 {
    let widest = ui.painter().layout_no_wrap(thousands(count.max(1)), font.clone(), Color32::PLACEHOLDER);
    (widest.size().x + 18.0).max(40.0)
}

/// 500000 -> "500,000"
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_are_grouped() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(500_000), "500,000");
        assert_eq!(thousands(12_345_678), "12,345,678");
    }

    #[test]
    fn columns_are_found_by_x() {
        let geo = Columns::new(40.0, &[100.0, 50.0, 80.0]);
        assert_eq!(geo.at(10.0), None);
        assert_eq!(geo.at(40.0), Some(0));
        assert_eq!(geo.at(139.9), Some(0));
        assert_eq!(geo.at(140.0), Some(1));
        assert_eq!(geo.at(269.0), Some(2));
        assert_eq!(geo.at(270.0), None);
        assert_eq!(geo.right(2), 270.0);
    }
}
