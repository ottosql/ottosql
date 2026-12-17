//! The row panel (WS-1, proposal 23, decided 2026-11-04): beside a table
//! tab's grid, the row with the grid's cursor, one column under another, each
//! value whole and wrapped. A value is edited in place and staged as a grid
//! edit is, and right-clicking it gives the grid cell's menu. Open or closed
//! belongs to each tab; Side by side, or Stacked from the gear, goes for every
//! table.

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, CursorIcon, Event, FontId, Frame, Galley, Id, Key, KeyboardShortcut, Label, Layout, Margin,
    Modifiers, Popup, Rect, RectAlign, RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit,
    TextFormat, Ui, WidgetInfo, pos2, vec2,
};
use std::sync::Arc;

// The grid's source is built by a macro that names `editing`, `Loadable`, `Source` and `clause`.
use super::editing::{self, EDITOR_LIMIT, grid_source};
use super::filters::{self, FilterColumn};
use super::{Loadable, Msg, Source, TabId, TableView, Workspace, structure, table_mut};
use crate::db::browse::{self, TableRef};
use crate::db::clause;
use crate::db::structure::{IndexKind, Structure};
use crate::fonts;
use crate::grid::{self, Cell, ColumnSpec, Command, GridSource, GridState, Placeholder, RowMark, RowState};
use crate::settings;
use crate::theme::{Palette, mono, sans};
use crate::widgets::{self, Icon, InputOpts};

/// The panel at its narrowest, in points: names and short values still fit.
const NARROWEST: f32 = 240.0;

/// The room round a value inside its box: as the editor's, so the text
/// doesn't move when it opens. On the right, room for the Copy icon, or the
/// NULL button while the value is typed in.
const MARGIN: Margin = Margin { left: 8, right: 44, top: 5, bottom: 5 };
/// The editor's outline, kept round the text when it's closed too.
const EDGE: f32 = 1.5;
/// A value's name column's share of the panel, side by side.
const NAMES: f32 = 0.36;

/// One tab's row panel.
#[derive(Default)]
pub(super) struct RowPanel {
    /// Open beside the tab's grid.
    pub shown: bool,
    /// What "Filter columns" holds.
    filter: String,
    editing: Option<FieldEdit>,
    /// The grid's cursor as last seen: when it moves, its column's value
    /// comes into view here.
    seen: Option<Cell>,
}

/// A value being typed in.
struct FieldEdit {
    cell: Cell,
    text: String,
    /// What it opened with: leaving it as it was changes nothing, which keeps a NULL a NULL.
    initial: String,
    focused: bool,
    /// The NULL button was pressed.
    null_pressed: bool,
}

impl RowPanel {
    pub fn new(shown: bool) -> Self {
        Self { shown, ..Self::default() }
    }

    /// Whether a value is being typed in, which keeps ⌘S and the like for later.
    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }
}

/// What the panel asks of the workspace.
pub(super) enum Ask {
    /// One of the grid's own commands, on the panel's row.
    Grid(Command),
    /// Copies a value whole, reading a cut one first.
    Copy(Cell),
    /// Opens the table a foreign key points at, filtered to the row it points at.
    Follow(Follow),
    /// Something to say in the status bar.
    Say(String),
    /// Names beside values, or over them, from the gear.
    SideBySide(bool),
}

/// Where a foreign key leads, as a filter on its table.
pub(super) struct Follow {
    pub target: TableRef,
    /// `"code" = 'scale'`, one condition per column of the key.
    pub filter: String,
    /// The key's first column there, for the cursor.
    pub column: String,
}

/// A foreign key a column is part of, as the panel links it.
struct KeyLink {
    /// "→ plans.code"
    text: String,
    target: TableRef,
    /// The key's columns here, by position, each with the one it matches there.
    pairs: Vec<(usize, String)>,
}

/// What Structure marks on a column: its keys.
#[derive(Default)]
struct Marks {
    primary: bool,
    unique: bool,
    links: Vec<KeyLink>,
}

fn marks(s: Option<&Structure>, columns: &[ColumnSpec]) -> Vec<Marks> {
    let Some(s) = s else { return columns.iter().map(|_| Marks::default()).collect() };
    let at = |name: &str| columns.iter().position(|c| c.name == name);
    columns
        .iter()
        .map(|c| {
            let n = &c.name;
            let primary = s.columns.iter().any(|d| &d.name == n && d.primary_key);
            let unique = s
                .indexes
                .iter()
                .any(|x| x.kind == IndexKind::UniqueKey && x.covers.len() == 1 && &x.covers[0] == n);
            let links = s
                .foreign_keys
                .iter()
                .filter(|k| k.columns.contains(n))
                .filter_map(|k| {
                    let to = k.columns.iter().position(|x| x == n).and_then(|i| k.target_columns.get(i))?;
                    let pairs: Option<Vec<(usize, String)>> = k
                        .columns
                        .iter()
                        .zip(&k.target_columns)
                        .map(|(c, t)| Some((at(c)?, t.clone())))
                        .collect();
                    Some(KeyLink {
                        text: format!("→ {}.{to}", k.target_label),
                        target: k.target.clone(),
                        pairs: pairs?,
                    })
                })
                .collect();
            Marks { primary, unique, links }
        })
        .collect()
}

impl Workspace {
    /// The row panel beside a table tab's grid, while the tab shows its rows:
    /// laid out before the SQL bar, so the bar stays over the grid alone. It
    /// slides away when put away, as the DDL panel does.
    pub(super) fn row_panel(&mut self, generation: u64, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let side_by_side = settings::row_side_by_side(&ctx);
        let width = ui.available_width();
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        let table = open.info.table.clone();
        // A value being typed in may be staged this frame: keep what was before, for undo.
        let before = open.row_panel.is_editing().then(|| self.changes.clone());
        let structure = match &open.structure {
            Some(Loadable::Ready(s)) => Some(Arc::clone(s)),
            _ => None,
        };
        // Its edge only sizes it, as the DDL panel's does; what egui would do to `shown` is dropped.
        let mut shown = open.row_panel.shown;
        let mut source = grid_source!(self, open, shape, &ctx);
        let asks = egui::Panel::right(("row-panel", generation))
            .resizable(true)
            .default_size(340.0)
            .size_range(NARROWEST..=(width - 300.0).max(NARROWEST))
            .drag_to_open(false)
            .frame(Frame::new().fill(p.panel))
            .show_collapsible(ui, &mut shown, |ui| {
                show(
                    ui,
                    p,
                    &mut open.row_panel,
                    &open.columns,
                    structure.as_deref(),
                    &mut open.grid,
                    &mut source,
                    side_by_side,
                    generation,
                )
            })
            .map(|r| r.inner)
            .unwrap_or_default();
        drop(source);
        if let Some(before) = before {
            self.history.record(before, &self.changes, &table);
        }
        for ask in asks {
            match ask {
                Ask::Grid(command) => self.grid_command(generation, command, &ctx),
                Ask::Copy(cell) => self.copy_value(generation, cell, &ctx),
                Ask::Follow(follow) => self.follow_key(follow, &ctx),
                Ask::Say(message) => self.notify(message),
                Ask::SideBySide(side_by_side) => {
                    settings::set_row_side_by_side(&ctx, side_by_side);
                    self.save_settings = true;
                }
            }
        }
    }

    /// Puts the panel away or brings it back, on its tab alone: what's being
    /// typed in is staged first, as clicking away would. A new tab starts the
    /// way this one was left.
    pub(super) fn toggle_row_panel(&mut self, generation: u64, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        if open.row_panel.is_editing()
            && let Loadable::Ready(shape) = &open.shape
        {
            let before = self.changes.clone();
            let table = open.info.table.clone();
            let mut source = grid_source!(self, open, shape, ctx);
            finish(&mut open.row_panel, &mut source, true);
            drop(source);
            self.history.record(before, &self.changes, &table);
        }
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        open.row_panel.shown = !open.row_panel.shown;
        self.row_panel_open = open.row_panel.shown;
    }

    /// Copies a value whole: staged, as shown, or read by its row's key when cut.
    /// NULL copies as nothing, as the grid's ⌘C does.
    fn copy_value(&mut self, generation: u64, cell: Cell, ctx: &egui::Context) {
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        let (table, whole) = (open.info.table.clone(), shape.clone());
        let source = grid_source!(self, open, shape, ctx);
        let cut = source.is_cut(cell.row, cell.col).then(|| source.saved_key(cell.row)).flatten();
        let value = match source.staged(cell.row, cell.col) {
            Some(staged) => staged.map(str::to_owned),
            None => match source.row(cell.row) {
                RowState::Ready(values) => values.get(cell.col).and_then(|v| v.as_deref()).map(str::to_owned),
                _ => None,
            },
        };
        drop(source);
        if let Some(key) = cut {
            let (session, tx, ctx, viewport) =
                (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
            let col = cell.col;
            self.runtime.spawn(async move {
                let result = browse::full_value(&session, &table, &whole, &key, col, EDITOR_LIMIT).await;
                let _ = tx.send(Msg::Copied { result });
                ctx.request_repaint_of(viewport);
            });
            return;
        }
        ctx.copy_text(value.unwrap_or_default());
        self.notify("Copied 1 value");
    }

    /// A cut value, read whole to copy.
    pub(super) fn copied(
        &mut self,
        result: Result<(u64, Option<String>), crate::db::Failure>,
        ctx: &egui::Context,
    ) {
        match result {
            Ok((length, value)) => {
                ctx.copy_text(value.unwrap_or_default());
                if length > EDITOR_LIMIT as u64 {
                    self.notify(format!(
                        "Copied the first {} of its {} characters",
                        grid::thousands(EDITOR_LIMIT as u64),
                        grid::thousands(length)
                    ));
                } else {
                    self.notify("Copied 1 value");
                }
            }
            Err(f) => self.notify(format!("Couldn't read the value to copy it: {}", f.message)),
        }
    }

    /// Opens the table a foreign key points at, in Data, with the row it
    /// points at: its key's value in the SQL bar, the row in its panel.
    fn follow_key(&mut self, follow: Follow, ctx: &egui::Context) {
        let Some(info) = self.table_info(&follow.target) else {
            self.notify(format!("{} isn't in this connection's list of tables", follow.target.name));
            return;
        };
        self.open_table(info, ctx);
        let Some(TabId::Table(generation)) = self.active else { return };
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        open.view = TableView::Data;
        open.row_panel.shown = true;
        self.row_panel_open = true;
        open.follow = Some((follow.filter, follow.column));
        let ready = matches!(open.shape, Loadable::Ready(_));
        self.view_changed(generation);
        if ready {
            self.apply_follow(generation, ctx);
        }
    }

    /// Runs a followed key's filter, once the table's columns are known. It
    /// goes through the SQL bar, checked and run as the Filters panel's are
    /// (AI-11), and its first row takes the cursor once it's here.
    pub(super) fn apply_follow(&mut self, generation: u64, ctx: &egui::Context) {
        let d = self.session.dialect();
        let Some(open) = table_mut(&mut self.tabs, generation) else { return };
        let Some((filter, column)) = open.follow.take() else { return };
        if clause::problem(&filter).is_some() {
            return;
        }
        let columns = open.filter_columns(self.session.can());
        open.bar.filter = filter;
        open.bar.read_rows(d, &columns);
        let col = open.columns.iter().position(|c| c.name == column).unwrap_or(0);
        let row = self.changes.added(&open.info.table).len() as u64;
        if self.run_bar(generation, ctx)
            && let Some(open) = table_mut(&mut self.tabs, generation)
        {
            open.pick = Some(Cell { row, col });
        }
    }
}

/// A value as the panel shows it.
#[derive(Clone, PartialEq)]
enum Shown {
    Text(String),
    Null,
    /// A new row's cell the database or a default fills, or that's still needed.
    Unset(Placeholder),
}

/// What the panel knows of one column of the row, read before anything's staged.
struct Field {
    col: usize,
    shown: Shown,
    /// Cut short for display: the rest is read when it's opened or copied.
    cut: bool,
    edited: bool,
    /// Why it can't be typed in, when it can't.
    blocker: Option<String>,
    /// Never editable here: a view, a deleted row, a computed column. Drawn without a box.
    plain: bool,
}

/// The panel's fonts, from the data table's (Settings → Data table).
struct Fonts {
    text: FontId,
    number: FontId,
    /// NULL and a new row's placeholders, in italics, a point smaller.
    quiet: FontId,
}

/// Draws the panel into `ui`, a right panel beside the grid. The grid's
/// cursor says which row; clicking a column moves the cursor to it there.
#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    panel: &mut RowPanel,
    columns: &[ColumnSpec],
    structure: Option<&Structure>,
    grid: &mut GridState,
    source: &mut Source<'_>,
    side_by_side: bool,
    salt: u64,
) -> Vec<Ask> {
    let mut asks = Vec::new();
    let count = source.row_count();
    let cursor = grid.cursor().filter(|c| c.row < count && c.col < columns.len());
    let edit_id = |col: usize| Id::unique(("row-panel-edit", salt, col));
    // A value typed in stays typed in: the row changing, or the editor going
    // unseen (another tab, the panel put away), stages it as it stands.
    let stale = panel.editing.as_ref().is_some_and(|e| {
        cursor.is_none_or(|c| c.row != e.cell.row)
            || (e.focused && !e.null_pressed && !ui.memory(|m| m.has_focus(edit_id(e.cell.col))))
    });
    if stale {
        finish(panel, source, true);
    }
    // The cursor moved here or in the grid: its column comes into view below.
    let reveal = cursor != panel.seen;
    panel.seen = cursor;

    let mark = cursor.map(|c| source.mark(c.row));
    let read_only = source.shape.read_only.clone();
    head(ui, p, panel, source, cursor, mark, read_only.as_deref(), side_by_side, &mut asks);

    let look = fonts::look(ui.ctx());
    let fonts = Fonts {
        text: look.cell.clone(),
        number: look.number.clone(),
        quiet: FontId::new(look.cell.size - 1.0, look.cell.family.clone()),
    };
    let marks = marks(structure, columns);
    ScrollArea::vertical().id_salt(("row-panel", salt)).auto_shrink([false; 2]).show(ui, |ui| {
        Frame::new().inner_margin(Margin { left: 6, right: 8, top: 6, bottom: 14 }).show(ui, |ui| {
            // The gaps are the fields' own, and a line as tall as a key's badge, so the badges and the type line up.
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.spacing_mut().interact_size.y = 16.0;
            let Some(cursor) = cursor else {
                quiet_note(ui, p, "No row selected");
                return;
            };
            let row = cursor.row;
            let fields = match fields(source, columns, row, &panel.filter, mark) {
                Ok(fields) => fields,
                Err(why) => {
                    quiet_note(ui, p, &why);
                    return;
                }
            };
            if fields.is_empty() {
                quiet_note(ui, p, "No column matches");
                return;
            }
            let order: Vec<usize> = fields.iter().map(|f| f.col).collect();
            for field in fields {
                let spec = &columns[field.col];
                let cell = Cell { row, col: field.col };
                let lit = cursor.col == field.col;
                let bg = ui.painter().add(Shape::Noop);
                let top = ui.cursor().min.y;
                let look = FieldLook { spec, marks: &marks[field.col], field: &field, fonts: &fonts, salt };
                if side_by_side {
                    ui.horizontal_top(|ui| {
                        let names = (ui.available_width() * NAMES).floor();
                        ui.allocate_ui_with_layout(vec2(names, 0.0), Layout::top_down(Align::Min), |ui| {
                            ui.set_width(names);
                            ui.add_space(9.0);
                            name_and_marks(ui, p, &look, cell, true, grid, panel, source, &mut asks);
                        });
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.add_space(4.0);
                            value(ui, p, &look, cell, &order, grid, panel, source, &mut asks);
                            ui.add_space(4.0);
                        });
                    });
                } else {
                    ui.vertical(|ui| {
                        ui.add_space(6.0);
                        name_and_marks(ui, p, &look, cell, false, grid, panel, source, &mut asks);
                        ui.add_space(3.0);
                        value(ui, p, &look, cell, &order, grid, panel, source, &mut asks);
                        ui.add_space(8.0);
                    });
                }
                let area = Rect::from_x_y_ranges(ui.min_rect().x_range(), top..=ui.cursor().min.y);
                let area = area.expand2(vec2(6.0, 0.0)).intersect(ui.clip_rect().expand2(vec2(6.0, 0.0)));
                if lit {
                    ui.painter().set(bg, Shape::rect_filled(area, 8, structure::selected(p)));
                    if reveal {
                        ui.scroll_to_rect(area, None);
                    }
                }
            }
        });
    });
    asks
}

/// The filter, the row's number, and the gear.
#[allow(clippy::too_many_arguments)]
fn head(
    ui: &mut Ui,
    p: &Palette,
    panel: &mut RowPanel,
    source: &Source<'_>,
    cursor: Option<Cell>,
    mark: Option<RowMark>,
    read_only: Option<&str>,
    side_by_side: bool,
    asks: &mut Vec<Ask>,
) {
    let response = Frame::new()
        .inner_margin(Margin { left: 10, right: 6, top: 6, bottom: 6 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if let Some(side_by_side) = gear(ui, p, side_by_side) {
                        asks.push(Ask::SideBySide(side_by_side));
                    }
                    ui.add_space(2.0);
                    let number = cursor.and_then(|c| source.number(c.row)).map(grid::thousands);
                    // In normal weight, as everything in the panel is; New and Deleted by colour alone.
                    let (text, color) = match (mark, number) {
                        (None, _) => (String::new(), p.faint),
                        (Some(RowMark::New), _) => ("New row".to_owned(), p.ok),
                        (Some(RowMark::Deleted), n) => {
                            (format!("Deleted · row {}", n.unwrap_or_default()), p.err)
                        }
                        (Some(RowMark::Saved), n) if read_only.is_some() => {
                            (format!("Row {} · read only", n.unwrap_or_default()), p.faint)
                        }
                        (Some(RowMark::Saved), n) => (format!("Row {}", n.unwrap_or_default()), p.faint),
                    };
                    if !text.is_empty() {
                        let label = ui.label(RichText::new(text).font(mono(11.5)).color(color));
                        if let (Some(reason), Some(RowMark::Saved)) = (read_only, mark) {
                            label.on_hover_text(reason);
                        }
                    }
                    ui.add_space(4.0);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let opts = InputOpts { hint: "Filter columns", mono: false, ..InputOpts::default() };
                        let input = widgets::input(ui, p, &mut panel.filter, opts);
                        ui.ctx().accesskit_node_builder(input.id, |node| node.set_label("Filter columns"));
                        if input.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                            panel.filter.clear();
                        }
                    });
                });
            });
        })
        .response;
    ui.painter().hline(response.rect.x_range(), response.rect.bottom() - 0.5, Stroke::new(1.0, p.border));
}

/// The gear, and the menu it opens: Stacked or Side by side. Returns what was picked.
fn gear(ui: &mut Ui, p: &Palette, side_by_side: bool) -> Option<bool> {
    let response = widgets::icon_button(ui, p, Icon::Gear, "Row panel layout").on_hover_text("Layout");
    let mut picked = None;
    Popup::menu(&response).align(RectAlign::BOTTOM_END).show(|ui| {
        for (choice, label) in [(false, "Stacked"), (true, "Side by side")] {
            if widgets::check_item(ui, p, label, sans(13.0), choice == side_by_side).clicked() {
                picked = Some(choice);
                ui.close();
            }
        }
        widgets::menu_width(ui);
    });
    picked.filter(|&choice| choice != side_by_side)
}

/// A note where the fields would be: no row, or none that match.
fn quiet_note(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add_space(34.0);
    ui.vertical_centered(|ui| ui.label(RichText::new(text).font(sans(12.5)).color(p.faint)));
}

/// The row's columns that match the filter, read before any of them is staged.
fn fields(
    source: &Source<'_>,
    columns: &[ColumnSpec],
    row: u64,
    filter: &str,
    mark: Option<RowMark>,
) -> Result<Vec<Field>, String> {
    let values = match source.row(row) {
        RowState::Ready(values) => values,
        RowState::Loading => return Err("This row hasn't loaded yet".into()),
        RowState::Failed(message) => return Err(message.to_owned()),
        RowState::Missing => return Err("No row selected".into()),
    };
    let filter = filter.trim().to_lowercase();
    let deleted = mark == Some(RowMark::Deleted);
    let read_only = source.shape.read_only.is_some();
    Ok(columns
        .iter()
        .enumerate()
        .filter(|(_, c)| filter.is_empty() || c.name.to_lowercase().contains(&filter))
        .map(|(col, _)| {
            let staged = source.staged(row, col);
            let shown = match (source.placeholder(row, col), staged) {
                (Some(placeholder), _) => Shown::Unset(placeholder),
                (None, Some(v)) => v.map_or(Shown::Null, |v| Shown::Text(v.to_owned())),
                (None, None) => match values.get(col).and_then(|v| v.as_deref()) {
                    Some(v) => Shown::Text(v.to_owned()),
                    None => Shown::Null,
                },
            };
            let generated = source.meta.get(col).is_some_and(|m| m.generated);
            Field {
                col,
                shown,
                cut: source.is_cut(row, col),
                edited: staged.is_some(),
                blocker: source.edit_blocker(row, col),
                plain: read_only || deleted || generated,
            }
        })
        .collect())
}

/// What one field is drawn from.
struct FieldLook<'a> {
    spec: &'a ColumnSpec,
    marks: &'a Marks,
    field: &'a Field,
    fonts: &'a Fonts,
    salt: u64,
}

/// A column's name, its type, and its keys, as Structure marks them. Side by
/// side, the name has a line to itself and the rest go under it.
#[allow(clippy::too_many_arguments)]
fn name_and_marks(
    ui: &mut Ui,
    p: &Palette,
    look: &FieldLook<'_>,
    cell: Cell,
    side_by_side: bool,
    grid: &mut GridState,
    panel: &mut RowPanel,
    source: &Source<'_>,
    asks: &mut Vec<Ask>,
) {
    let name = RichText::new(&look.spec.name).font(sans(12.5)).color(p.fg);
    let mut rest = |ui: &mut Ui| {
        ui.label(RichText::new(&look.spec.type_name).font(mono(10.5)).color(p.faint));
        if look.marks.primary {
            badge(ui, "PK", p.accent, p.accent_tint);
        }
        if look.marks.unique {
            badge(ui, "UNIQUE", p.muted, p.hov);
        }
        for (k, link) in look.marks.links.iter().enumerate() {
            badge(ui, "FK", p.muted, p.hov);
            let follow = follow(source, cell.row, link);
            let id = Id::unique(("row-panel-key", look.salt, cell.col, k));
            let response = key_link(ui, p, &link.text, follow.is_ok(), id);
            let response = match &follow {
                Ok(f) => response.on_hover_text(format!("{} where {}", target_label(&link.text), f.filter)),
                Err(why) => response.on_hover_text(why.as_str()),
            };
            if response.clicked()
                && let Ok(follow) = follow
            {
                asks.push(Ask::Follow(follow));
            }
        }
    };
    let clicked = if side_by_side {
        let clicked = ui.add(Label::new(name).sense(Sense::click()).selectable(false).wrap()).clicked();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(5.0, 3.0);
            rest(ui);
        });
        clicked
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 3.0);
            let clicked = ui.add(Label::new(name).sense(Sense::click()).selectable(false)).clicked();
            rest(ui);
            clicked
        })
        .inner
    };
    if clicked {
        point_at(grid, panel, cell);
    }
}

/// "plans" out of "→ plans.code".
fn target_label(text: &str) -> &str {
    let text = text.trim_start_matches("→ ");
    text.rsplit_once('.').map_or(text, |(table, _)| table)
}

/// A key's small badge, as Structure draws it.
fn badge(ui: &mut Ui, text: &str, fg: egui::Color32, bg: egui::Color32) {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), mono(9.5), fg);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 10.0, 16.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, text));
    ui.painter().rect_filled(rect, 4, bg);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
}

/// "→ plans.code": where a foreign key leads, in the colour Structure's links have.
fn key_link(ui: &mut Ui, p: &Palette, text: &str, enabled: bool, id: Id) -> egui::Response {
    let color = if enabled { p.drv_my } else { p.faint };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), sans(12.0), color);
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect.expand(2.0), id, sense);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Link, enabled, text));
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, color));
    }
    ui.painter().galley(rect.min, galley, color);
    response
}

/// The filter that finds the row a key points at: a condition per column of
/// the key, on the values shown, staged or not. A NULL points at nothing.
fn follow(source: &Source<'_>, row: u64, link: &KeyLink) -> Result<Follow, String> {
    let d = source.dialect;
    let mut conditions = Vec::new();
    for (col, target_column) in &link.pairs {
        let name = source.column(*col).to_owned();
        let value = match source.staged(row, *col) {
            Some(staged) => staged.map(str::to_owned),
            None => match source.row(row) {
                RowState::Ready(values) => values.get(*col).and_then(|v| v.as_deref()).map(str::to_owned),
                _ => return Err("This row hasn't loaded yet".into()),
            },
        };
        let Some(value) = value else { return Err(format!("{name} is NULL, so it points at nothing")) };
        if browse::is_cut(&value) {
            return Err(format!("{name} is too long to look up"));
        }
        // The value as this column's SQL, under the name the column has there.
        let Some(column) = source.shape.columns.get(*col) else { return Err("No such column".into()) };
        let mut there = column.clone();
        there.name.clone_from(target_column);
        let condition = filters::value_conditions(d, &FilterColumn::new(&there, Some(false)), Some(&value));
        conditions.extend(condition.into_iter().next());
    }
    let column = link.pairs.first().map(|(_, c)| c.clone()).unwrap_or_default();
    Ok(Follow { target: link.target.clone(), filter: conditions.join(" AND "), column })
}

/// Moves the grid's cursor to a column without scrolling the grid, and keeps
/// the panel where it is.
fn point_at(grid: &mut GridState, panel: &mut RowPanel, cell: Cell) {
    grid.place(cell);
    panel.seen = Some(cell);
}

/// A column's value: in a box to click and type in, or plain where it can't be edited.
#[allow(clippy::too_many_arguments)]
fn value(
    ui: &mut Ui,
    p: &Palette,
    look: &FieldLook<'_>,
    cell: Cell,
    order: &[usize],
    grid: &mut GridState,
    panel: &mut RowPanel,
    source: &mut Source<'_>,
    asks: &mut Vec<Ask>,
) {
    let field = look.field;
    let spec = look.spec;
    let digits = spec.numeric || spec.temporal;
    let font = if digits { look.fonts.number.clone() } else { look.fonts.text.clone() };
    let width = ui.available_width();
    let wrap = width - f32::from(MARGIN.left) - f32::from(MARGIN.right) - 2.0 * EDGE;
    let line = ui.painter().layout_no_wrap("Ag".into(), font.clone(), p.fg).size().y;
    let id = Id::unique(("row-panel-edit", look.salt, cell.col));

    if panel.editing.as_ref().is_some_and(|e| e.cell == cell) {
        typing(ui, p, panel, source, cell, order, font, line, id, asks);
        return;
    }

    let galley = value_galley(ui, p, &field.shown, field.cut, &font, look.fonts, wrap);
    let height = galley.size().y.max(line) + f32::from(MARGIN.top + MARGIN.bottom) + 2.0 * EDGE;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let editable = !field.plain && field.blocker.is_none();
    let text = match &field.shown {
        Shown::Text(t) => t.clone(),
        Shown::Null => "NULL".into(),
        Shown::Unset(Placeholder::Auto) => "auto".into(),
        Shown::Unset(Placeholder::Default) => "default".into(),
        Shown::Unset(Placeholder::Required) => "required".into(),
    };
    // Apart from the name over it, a Label: a value to click is a Button, one to read a Paragraph.
    let role = if field.plain { egui::Role::Paragraph } else { egui::Role::Button };
    response.widget_info(|| WidgetInfo::labeled(role, true, &spec.name));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_value(text.clone()));

    // The box, and its tint once a value is staged, as a grid cell's.
    let hovered = ui.rect_contains_pointer(rect);
    if !field.plain {
        let fill = if field.edited { p.accent_tint } else { p.surface };
        let stroke = match &field.shown {
            Shown::Unset(Placeholder::Required) => Stroke::new(1.0, p.err),
            _ if field.edited => Stroke::NONE,
            _ if hovered || response.has_focus() => Stroke::new(1.0, p.border_strong),
            _ => Stroke::new(1.0, p.border),
        };
        ui.painter().rect(rect, 6, fill, stroke, StrokeKind::Inside);
        if field.edited {
            let bar = Rect::from_min_size(rect.min, vec2(2.0, rect.height()));
            ui.painter().rect_filled(
                bar,
                egui::CornerRadius { nw: 6, sw: 6, ..Default::default() },
                p.accent,
            );
        }
        if editable && hovered {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
    }
    let at = rect.min + vec2(f32::from(MARGIN.left) + EDGE, f32::from(MARGIN.top) + EDGE);
    let struck = field.plain && matches!(source.mark(cell.row), RowMark::Deleted);
    let rows: Vec<(f32, f32, f32)> = galley
        .rows
        .iter()
        .map(|r| (at.x + r.rect().left(), at.x + r.rect().right(), at.y + r.rect().center().y))
        .collect();
    let color = if struck { p.muted } else { p.fg };
    ui.painter().galley(at, galley, color);
    if struck {
        for (left, right, y) in rows {
            ui.painter().hline(left..=right, y, Stroke::new(1.0, p.err));
        }
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(1.0), 7, Stroke::new(1.5, p.accent), StrokeKind::Outside);
    }

    // Copy, on resting over the value.
    let copyable = !matches!(field.shown, Shown::Unset(_));
    if copyable && (hovered || response.has_focus()) {
        let area = Rect::from_center_size(
            pos2(rect.right() - EDGE - 15.0, rect.top() + EDGE + f32::from(MARGIN.top) + line / 2.0),
            vec2(22.0, 22.0),
        );
        let copy = ui.interact(area, id.with("copy"), Sense::click());
        copy.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, format!("Copy {}", spec.name)));
        let lit = copy.hovered();
        if lit {
            ui.painter().rect_filled(area, 5, p.hov);
        }
        Icon::Copy.paint_sized(ui.painter(), area.center(), if lit { p.fg } else { p.muted }, 14.0);
        let key = widgets::shortcut_label(ui.ctx(), &grid::COPY);
        if copy.on_hover_ui(widgets::key_tip(p, "Copy", &key, None)).clicked() {
            asks.push(Ask::Copy(cell));
        }
    }

    if field.cut {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(2.0);
            ui.label(RichText::new("1k+").font(mono(10.5)).color(p.faint));
            let key = widgets::shortcut_label(ui.ctx(), &grid::OPEN_EDITOR);
            if widgets::link(ui, p, &format!("Open whole {key}")) {
                point_at(grid, panel, cell);
                asks.push(Ask::Grid(Command::OpenEditor(cell)));
            }
        });
    }

    // Clicking opens it for typing; where it can't be, it says why.
    if response.clicked() || response.secondary_clicked() {
        point_at(grid, panel, cell);
    }
    if response.clicked() {
        if editable {
            start(panel, source, cell, asks);
        } else if let (false, Some(reason)) = (field.plain, &field.blocker) {
            asks.push(Ask::Say(reason.clone()));
        }
    }
    if response.has_focus() {
        keys(ui, &response, field, cell, editable, grid, panel, source, asks);
    }
    response.context_menu(|ui| menu(ui, field, cell, editable, panel, source, asks));
}

/// A value laid out to wrap, or NULL or a new row's placeholder in italics.
fn value_galley(
    ui: &Ui,
    p: &Palette,
    shown: &Shown,
    cut: bool,
    font: &FontId,
    fonts: &Fonts,
    wrap: f32,
) -> Arc<Galley> {
    let quiet = |text: &str, color| {
        let format = TextFormat { font_id: fonts.quiet.clone(), color, italics: true, ..Default::default() };
        ui.painter().layout_job(LayoutJob::single_section(text.to_owned(), format))
    };
    match shown {
        Shown::Null => quiet("NULL", p.faint),
        Shown::Unset(Placeholder::Auto) => quiet("auto", p.faint),
        Shown::Unset(Placeholder::Default) => quiet("default", p.faint),
        Shown::Unset(Placeholder::Required) => quiet("required", p.err),
        Shown::Text(text) => {
            let text = if cut {
                let mut kept: String = text.chars().take(browse::CELL_CHARS).collect();
                kept.push('…');
                kept
            } else {
                text.clone()
            };
            let mut job = LayoutJob::single_section(
                text,
                TextFormat { font_id: font.clone(), color: p.fg, ..Default::default() },
            );
            job.wrap =
                TextWrapping { max_width: wrap.max(10.0), break_anywhere: false, ..Default::default() };
            ui.painter().layout_job(job)
        }
    }
}

/// The value in front being typed in: ↩ stages it, ⇥ goes on to the next,
/// ⇧↩ breaks the line, Esc puts it back.
#[allow(clippy::too_many_arguments)]
fn typing(
    ui: &mut Ui,
    p: &Palette,
    panel: &mut RowPanel,
    source: &mut Source<'_>,
    cell: Cell,
    order: &[usize],
    font: FontId,
    line: f32,
    id: Id,
    asks: &mut Vec<Ask>,
) {
    let has_focus = ui.memory(|m| m.has_focus(id));
    // Seen, not taken: the editor has the frame's typing first, so keys that
    // come in the same frame as ↩ aren't lost. It leaves a plain ↩ and ⇥ alone.
    let pressed = |key: Key, modifiers: Modifiers| {
        has_focus
            && ui.input(|i| {
                i.events.iter().any(|e| {
                    matches!(e, Event::Key { key: k, pressed: true, modifiers: m, .. } if *k == key && *m == modifiers)
                })
            })
    };
    let (enter, tab, back) = (
        pressed(Key::Enter, Modifiers::NONE),
        pressed(Key::Tab, Modifiers::NONE),
        pressed(Key::Tab, Modifiers::SHIFT),
    );
    let nullable = source.null_blocker(cell.row, cell.col).is_none();
    let name = source.column(cell.col).to_owned();
    let Some(editing) = panel.editing.as_mut() else { return };
    let output = TextEdit::multiline(&mut editing.text)
        .id(id)
        .font(font)
        .desired_width(f32::INFINITY)
        .desired_rows(1)
        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
        .frame(
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(EDGE, p.accent))
                .corner_radius(6)
                .inner_margin(MARGIN),
        )
        .show(ui);
    let edit = output.response;
    ui.ctx().accesskit_node_builder(edit.id, |node| node.set_label(name.clone()));
    let rect = edit.rect;
    let null = nullable.then(|| {
        let area = Rect::from_center_size(
            pos2(rect.right() - EDGE - 23.0, rect.top() + EDGE + f32::from(MARGIN.top) + line / 2.0),
            vec2(34.0, 18.0),
        );
        let key = widgets::shortcut_label(ui.ctx(), &grid::SET_NULL);
        let null = grid::null_button(ui, p, area, id.with("null")).on_hover_ui(widgets::key_tip(
            p,
            "Set to NULL",
            &key,
            None,
        ));
        null.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Set to NULL"));
        null
    });
    if let Some(null) = &null
        && null.is_pointer_button_down_on()
    {
        editing.null_pressed = true;
    }
    if null.as_ref().is_some_and(egui::Response::clicked) || (editing.null_pressed && edit.lost_focus()) {
        panel.editing = None;
        source.stage(cell.row, cell.col, None);
        return;
    }
    if !editing.focused {
        edit.request_focus();
        editing.focused = true;
        // At the end, as the grid's editor opens.
        if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
            let end = egui::text::CCursor::new(editing.text.chars().count());
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), id);
        }
        return;
    }
    if enter {
        finish(panel, source, true);
        ui.memory_mut(|m| m.surrender_focus(id));
    } else if tab || back {
        finish(panel, source, true);
        let at = order.iter().position(|c| *c == cell.col).unwrap_or(0);
        let next = if back { at.checked_sub(1) } else { Some(at + 1) };
        if let Some(&col) = next.and_then(|i| order.get(i)) {
            start(panel, source, Cell { row: cell.row, col }, asks);
        }
    } else if edit.lost_focus() && !editing.null_pressed {
        let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
        finish(panel, source, !cancelled);
    }
}

/// Opens a value for typing, or says why it can't be. A cut value opens in
/// the larger editor, which reads it whole.
fn start(panel: &mut RowPanel, source: &Source<'_>, cell: Cell, asks: &mut Vec<Ask>) {
    if let Some(reason) = source.edit_blocker(cell.row, cell.col) {
        asks.push(Ask::Say(reason));
        return;
    }
    if source.is_cut(cell.row, cell.col) {
        asks.push(Ask::Grid(Command::OpenEditor(cell)));
        return;
    }
    let current = match source.staged(cell.row, cell.col) {
        Some(staged) => staged.map(str::to_owned),
        None => match source.row(cell.row) {
            RowState::Ready(values) => values.get(cell.col).and_then(|v| v.as_deref().map(str::to_owned)),
            _ => return,
        },
    };
    let text = current.unwrap_or_default();
    panel.editing =
        Some(FieldEdit { cell, initial: text.clone(), text, focused: false, null_pressed: false });
}

/// Closes the value being typed in, staging what was typed if `keep`.
fn finish(panel: &mut RowPanel, source: &mut Source<'_>, keep: bool) {
    let Some(editing) = panel.editing.take() else { return };
    if keep && editing.text != editing.initial {
        source.stage(editing.cell.row, editing.cell.col, Some(editing.text));
    }
}

/// Keys on a value that has the focus but isn't being typed in: as the grid's.
#[allow(clippy::too_many_arguments)]
fn keys(
    ui: &mut Ui,
    response: &egui::Response,
    field: &Field,
    cell: Cell,
    editable: bool,
    grid: &mut GridState,
    panel: &mut RowPanel,
    source: &Source<'_>,
    asks: &mut Vec<Ask>,
) {
    let (open, null, edit, copy, escape) = ui.input_mut(|i| {
        let open = i.consume_shortcut(&grid::OPEN_EDITOR);
        let null = i.consume_shortcut(&grid::SET_NULL);
        let edit =
            !open && (i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::F2));
        let copy = i.events.iter().any(|e| matches!(e, Event::Copy));
        (open, null, edit, copy, i.consume_key(Modifiers::NONE, Key::Escape))
    });
    if open || null || edit {
        point_at(grid, panel, cell);
    }
    if open {
        asks.push(Ask::Grid(Command::OpenEditor(cell)));
    } else if null {
        asks.push(Ask::Grid(Command::SetNull(cell.row..cell.row + 1, cell.col..cell.col + 1)));
    } else if edit {
        if editable {
            start(panel, source, cell, asks);
        } else if let Some(reason) = &field.blocker {
            asks.push(Ask::Say(reason.clone()));
        }
    }
    if copy && !matches!(field.shown, Shown::Unset(_)) {
        asks.push(Ask::Copy(cell));
    }
    if escape {
        response.surrender_focus();
        grid.focus();
    }
}

/// The right-click menu: the grid cell's, for this value.
#[allow(clippy::too_many_arguments)]
fn menu(
    ui: &mut Ui,
    field: &Field,
    cell: Cell,
    editable: bool,
    panel: &mut RowPanel,
    source: &Source<'_>,
    asks: &mut Vec<Ask>,
) {
    let ctx = ui.ctx().clone();
    let key = |s: &KeyboardShortcut| widgets::shortcut_label(&ctx, s);
    let item = widgets::menu_item;
    let (row, col) = (cell.row, cell.col);
    let mut chosen = None;
    if item(ui, "Edit", widgets::enter_key(&ctx).to_owned(), editable) {
        start(panel, source, cell, asks);
        ui.close();
    }
    if item(ui, "Open in editor", key(&grid::OPEN_EDITOR), source.edit_blocker(row, col).is_none()) {
        chosen = Some(Command::OpenEditor(cell));
    }
    if item(ui, "Set to NULL", key(&grid::SET_NULL), source.null_blocker(row, col).is_none()) {
        chosen = Some(Command::SetNull(row..row + 1, col..col + 1));
    }
    if item(ui, "Set to empty", String::new(), source.empty_blocker(row, col).is_none()) {
        chosen = Some(Command::SetEmpty(row..row + 1, col..col + 1));
    }
    let changed = field.edited || source.mark(row) != RowMark::Saved;
    if item(ui, "Revert", String::new(), changed) {
        chosen = Some(Command::Revert(cell));
    }
    ui.separator();
    let conditions = source.value_filters(row, col);
    if !conditions.is_empty() {
        let button = egui::Button::new("Filter").right_text(widgets::submenu_chevron());
        let (response, _) = egui::containers::menu::SubMenuButton::from_button(button).ui(ui, |ui| {
            for condition in conditions {
                if item(ui, &condition, String::new(), true) {
                    chosen = Some(Command::Filter(condition));
                }
            }
            widgets::menu_width(ui);
        });
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Filter"));
        ui.separator();
    }
    if item(ui, "Copy", key(&grid::COPY), !matches!(field.shown, Shown::Unset(_))) {
        asks.push(Ask::Copy(cell));
        ui.close();
    }
    widgets::menu_width(ui);
    if let Some(command) = chosen {
        asks.push(Ask::Grid(command));
        ui.close();
    }
}
