//! Export (proposal 22, design/import-export-screen.html): one dialog for a
//! table, the rows its filter leaves, the selected rows, or a query's results,
//! as CSV, JSON, SQL or Markdown. Save… writes a file in the background, a row
//! at a time, under a temporary name until it's whole; Copy puts up to 50,000
//! rows on the clipboard. Rows are read on the window's [`ReadOnly`], and filter
//! and sort text is checked as the Filters panel's is (AI-11). Copy as, in the
//! grid's menu, writes the selection as the grid shows it.
//!
//! [`ReadOnly`]: crate::db::ReadOnly

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{ComboBox, Frame, Id, Key, Margin, Modal, RichText, ScrollArea, Ui, vec2};

use super::{Loadable, Msg, Tab, TabId, TableView, Workspace, plural};
use crate::db::browse::{self, Dialect, Row, Shape, TableInfo};
use crate::db::clause::RowsView;
use crate::db::export::{self as reading, Rows as Read};
use crate::db::query::Outcome;
use crate::db::stop::Stop;
use crate::db::{Failure, ReadOnly, check};
use crate::editor::sql::{self, Kind as Token};
use crate::export::{Column, Format, JsonShape, Kind, NullAs, Options, Separator, Writer, to_text};
use crate::grid::{CopyAs, thousands};
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, InputOpts, Kind as Button};

/// What Copy puts on the clipboard at most, as the grid's Copy does.
const COPY_LIMIT: u64 = 50_000;
/// Rows the preview shows.
const PREVIEW_ROWS: u64 = 5;
/// The preview's height: the five rows in any format, and a scroll past a
/// CREATE TABLE. It and the options under the formats stay the same height
/// whichever is picked, so the dialog stays put.
const PREVIEW_HEIGHT: f32 = 112.0;
const OPTIONS_HEIGHT: f32 = 70.0;
/// How much of a value the preview shows, in characters.
const PREVIEW_CHARS: usize = 60;
/// How long "Exported … · Show in Finder" stays in the status bar.
const DONE_FOR: Duration = Duration::from_secs(8);
/// How often a running export says how far it's got, in rows.
const PROGRESS_EVERY: u64 = 1_000;

/// What File → Export… and the menus export.
#[derive(Clone, Debug)]
pub(super) enum Target {
    Table(TableInfo),
    /// A query tab's results showing.
    Query(u64),
}

/// Which rows the dialog offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    /// The whole table, in the order shown.
    All,
    /// Those the filter leaves, in the order shown.
    Filtered,
    Selected,
    /// A query's rows as they were fetched.
    Fetched,
    /// A query's, run again: all of them, whole.
    Rerun,
}

enum Source {
    Table(TableSource),
    Query(QuerySource),
}

struct TableSource {
    info: TableInfo,
    /// `None` while it's read, for a table that isn't open.
    shape: Option<Result<Shape, String>>,
    /// The filter and sort its tab shows.
    view: RowsView,
    /// The whole table's rows, and whether that's exact.
    whole: Option<(u64, bool)>,
    /// The rows the filter leaves, once counted.
    filtered: Option<u64>,
    /// The selected rows the table holds, by place in `view`: from, how many.
    /// `None` with a tab and nothing selected; there's no option without a tab.
    selected: Option<Option<(u64, u64)>>,
    /// Its CREATE TABLE, once its structure has been read.
    ddl: Option<String>,
}

impl TableSource {
    /// All the rows, in the order the tab shows them.
    fn all_view(&self) -> RowsView {
        RowsView { filter: String::new(), order: self.view.order.clone() }
    }
}

struct QuerySource {
    tab: u64,
    columns: Vec<Column>,
    fetched: u64,
    /// The row limit kept rows back.
    more: bool,
    /// Values cut at 1,000 characters, as the grid keeps them.
    cut: usize,
    statement: String,
    /// Why it can't be run again, when it can't.
    rerun: Result<(), String>,
    /// The first rows, for the preview.
    first: Vec<Vec<Option<String>>>,
}

pub(super) struct ExportDialog {
    source: Source,
    which: Which,
    options: Options,
    /// SQL: start with the table's CREATE TABLE.
    create: bool,
    /// The preview's rows, read for `previewed`; `None` while they're read.
    preview: Option<Result<Vec<Vec<Option<String>>>, String>>,
    previewed: Option<Which>,
    /// The preview read wanted; others' answers are dropped.
    ask: u64,
}

/// An export under way.
pub(super) struct Job {
    id: u64,
    /// The file it's writing; `None` for the clipboard.
    to: Option<PathBuf>,
    format: Format,
    rows: u64,
    total: Option<u64>,
    started: Instant,
    pub(super) stop: Stop,
    stopping: bool,
}

/// A file written, for the status bar to say so.
pub(super) struct Done {
    path: PathBuf,
    text: String,
    at: Instant,
}

/// The rows a job writes.
enum JobRows {
    Read(Read),
    /// A query's rows as fetched, already here.
    Fetched(Vec<Row>),
}

impl Workspace {
    /// What File → Export… exports: the tab in front, or the table picked in the list.
    pub(super) fn export_target(&self) -> Option<Target> {
        match self.active {
            Some(TabId::Table(_)) => self.active_table().map(|open| Target::Table(open.info.clone())),
            Some(TabId::Query(id)) => {
                self.active_query().and_then(|q| q.shown_result()).map(|_| Target::Query(id))
            }
            // A function or sequence has no rows to export, nor a new table yet.
            Some(TabId::Object(_) | TabId::NewTable(_) | TabId::History(_)) => None,
            None => {
                let Loadable::Ready(list) = &self.tables else { return None };
                let selected = self.selected.as_ref()?;
                list.iter().find(|t| &t.table == selected).cloned().map(Target::Table)
            }
        }
    }

    /// Opens the dialog: for a table, with the filter, sort and selection of its
    /// tab if it has one.
    pub(super) fn open_export(&mut self, target: Target, ctx: &egui::Context) {
        let d = self.session.dialect();
        let source = match target {
            Target::Table(info) => {
                let open = self.tabs.iter().find_map(|tab| match tab {
                    Tab::Table(open) if open.info.table == info.table => Some(open),
                    _ => None,
                });
                let mut source = TableSource {
                    whole: info.estimated_rows.map(|n| (n, false)),
                    info: info.clone(),
                    shape: None,
                    view: RowsView::default(),
                    filtered: None,
                    selected: None,
                    ddl: None,
                };
                match open {
                    Some(open) if let Loadable::Ready(shape) = &open.shape => {
                        let filtered = !open.showing.view.filter.is_empty();
                        source.view = open.showing.view.clone();
                        source.whole =
                            if filtered { open.whole } else { Some((shape.rows, shape.rows_exact)) };
                        source.filtered = (filtered && shape.rows_exact).then_some(shape.rows);
                        source.shape = Some(Ok(shape.clone()));
                        if let Some(Loadable::Ready(s)) = &open.structure {
                            source.ddl = Some(s.ddl.clone());
                        }
                        let new_rows = self.changes.added(&info.table).len() as u64;
                        let window = open.showing.window(shape.rows);
                        let rows = open.grid.selected_rows().filter(|_| open.view == TableView::Data);
                        source.selected = Some(rows.and_then(|rows| {
                            let start = rows.start.max(new_rows);
                            (start < rows.end).then(|| (window.start + start - new_rows, rows.end - start))
                        }));
                    }
                    _ => self.read_export_shape(&info, ctx),
                }
                Source::Table(source)
            }
            Target::Query(tab) => {
                let Some(query) = self.tabs.iter().find_map(|t| match t {
                    Tab::Query(q) if q.id == tab => Some(q),
                    _ => None,
                }) else {
                    return;
                };
                let Some((plan, outcome)) = query.shown_result() else { return };
                let fetched = outcome.rows.len() as u64;
                Source::Query(QuerySource {
                    tab,
                    columns: query_columns(outcome, d),
                    fetched,
                    more: outcome.total > fetched
                        || plan.limit_added.is_some_and(|n| outcome.total >= n as u64),
                    cut: outcome.rows.iter().flatten().flatten().filter(|v| browse::is_cut(v)).count(),
                    statement: plan.statement.clone(),
                    rerun: check::rerunnable(&plan.statement, d).map(|_| ()).map_err(|f| f.message),
                    first: outcome
                        .rows
                        .iter()
                        .take(PREVIEW_ROWS as usize)
                        .map(|r| r.iter().map(|v| v.as_deref().map(str::to_owned)).collect())
                        .collect(),
                })
            }
        };
        let (which, into) = match &source {
            Source::Table(t) if !t.view.filter.is_empty() => (Which::Filtered, table_into(d, &t.info)),
            Source::Table(t) => (Which::All, table_into(d, &t.info)),
            Source::Query(q) => (Which::Fetched, from_table(&q.statement, d)),
        };
        let options = Options { into, ..self.export_options.clone() };
        self.export = Some(ExportDialog {
            source,
            which,
            options,
            create: false,
            preview: None,
            previewed: None,
            ask: 0,
        });
    }

    fn read_export_shape(&self, info: &TableInfo, ctx: &egui::Context) {
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        let (table, estimate) = (info.table.clone(), info.estimated_rows);
        self.runtime.spawn(async move {
            let result = browse::shape(&session, &table, estimate).await;
            let _ = tx.send(Msg::ExportShape { table, result });
            ctx.request_repaint_of(viewport);
        });
    }

    pub(super) fn export_shape_read(&mut self, table: &browse::TableRef, result: Result<Shape, Failure>) {
        let Some(ExportDialog { source: Source::Table(source), .. }) = &mut self.export else { return };
        if &source.info.table != table || source.shape.is_some() {
            return;
        }
        if let Ok(shape) = &result {
            source.whole = Some((shape.rows, shape.rows_exact));
        }
        source.shape = Some(result.map_err(|f| f.message));
    }

    pub(super) fn export_preview_read(
        &mut self,
        ask: u64,
        result: Result<Vec<Vec<Option<String>>>, Failure>,
    ) {
        if let Some(dialog) = &mut self.export
            && dialog.ask == ask
        {
            dialog.preview = Some(result.map_err(|f| f.message));
        }
    }

    /// Reads the first rows of what's picked, for the preview, when they
    /// haven't been; and the table's structure, for its CREATE TABLE.
    fn export_reads(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.export else { return };
        if let Source::Table(source) = &mut dialog.source
            && dialog.create
            && source.ddl.is_none()
        {
            match self.others.get(&source.info.table) {
                Some(Some(structure)) => source.ddl = Some(structure.ddl.clone()),
                Some(None) => {}
                None => {
                    let table = source.info.table.clone();
                    self.load_other(&table, ctx);
                }
            }
        }
        let Some(dialog) = &mut self.export else { return };
        if dialog.previewed == Some(dialog.which) {
            return;
        }
        let rows = match &dialog.source {
            Source::Query(q) => {
                dialog.previewed = Some(dialog.which);
                dialog.preview = Some(Ok(q.first.clone()));
                return;
            }
            Source::Table(source) => {
                let Some(Ok(shape)) = &source.shape else { return };
                let (view, offset, limit) = match (dialog.which, source.selected) {
                    (Which::Selected, Some(Some((from, n)))) => {
                        (source.view.clone(), from, n.min(PREVIEW_ROWS))
                    }
                    (Which::Filtered, _) => (source.view.clone(), 0, PREVIEW_ROWS),
                    _ => (source.all_view(), 0, PREVIEW_ROWS),
                };
                Read::Table {
                    table: source.info.table.clone(),
                    shape: shape.clone(),
                    view,
                    offset,
                    limit: Some(limit),
                }
            }
        };
        dialog.previewed = Some(dialog.which);
        dialog.preview = None;
        self.export_asks += 1;
        dialog.ask = self.export_asks;
        let (reader, tx, ctx, viewport, ask) =
            (self.reader.clone(), self.tx.clone(), ctx.clone(), self.viewport, dialog.ask);
        self.runtime.spawn(async move {
            let stop = Stop::new(reader.as_session().clone());
            let mut got = Vec::new();
            let result = reading::read(&reader, &rows, &stop, |row| {
                got.push(row);
                Ok(())
            })
            .await;
            let _ = tx.send(Msg::ExportPreview { ask, result: result.map(|_| got) });
            ctx.request_repaint_of(viewport);
        });
    }

    /// The dialog, while it's open. Save… asks where, then writes in the
    /// background; Copy puts the rows on the clipboard; Esc or Cancel closes it.
    pub(super) fn export_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.export.is_none() {
            return;
        }
        self.export_reads(ctx);
        let d = self.session.dialect();
        let Some(dialog) = self.export.as_mut() else { return };
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin::same(20));
        let mut answer = None;
        let modal = Modal::new(Id::unique(("ws-export", self.viewport))).frame(frame).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            let title = match &dialog.source {
                Source::Table(t) => format!("Export {}", t.info.label),
                Source::Query(_) => "Export the result".to_owned(),
            };
            ui.label(RichText::new(title).font(semibold(15.0)).color(p.fg));
            widgets::caps(ui, p, "Rows");
            rows_options(ui, p, dialog);
            widgets::caps(ui, p, "As");
            let formats: Vec<(Format, &str)> = Format::ALL.iter().map(|f| (*f, f.name())).collect();
            // Each switch with an id of its own: their segments would share one.
            ui.push_id("export-format", |ui| widgets::segmented(ui, p, &mut dialog.options.format, &formats));
            // As tall for every format, so the dialog doesn't move as they're picked.
            let size = vec2(ui.available_width(), OPTIONS_HEIGHT);
            ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_height(OPTIONS_HEIGHT);
                format_options(ui, p, dialog);
            });
            widgets::caps(ui, p, "Preview");
            preview_box(ui, p, dialog, d);
            ui.add_space(4.0);
            let ready = dialog.ready();
            let count = dialog.count();
            let can_copy = ready && count.is_none_or(|n| n <= COPY_LIMIT);
            widgets::button_row(ui, |ui| {
                if widgets::button(ui, p, Button::Primary, "Save…", ready).clicked() {
                    answer = Some(Answer::Save);
                }
                let copy = widgets::button(ui, p, Button::Outline, "Copy", can_copy);
                let copy = if ready && !can_copy {
                    copy.on_disabled_hover_text(format!(
                        "Copy takes up to {} rows; Save… takes any number",
                        thousands(COPY_LIMIT)
                    ))
                } else {
                    copy
                };
                if copy.clicked() {
                    answer = Some(Answer::Copy);
                }
                if widgets::button(ui, p, Button::Outline, "Cancel", true).clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
            if ready && !ui.ctx().text_edit_focused() && ui.input(|i| i.key_pressed(Key::Enter)) {
                answer = Some(Answer::Save);
            }
        });
        if answer.is_none() && modal.should_close() {
            answer = Some(Answer::Cancel);
        }
        if let Some(dialog) = &self.export {
            // Options carry over to the next export, but not which table's rows or name.
            self.export_options = Options { into: String::new(), create: None, ..dialog.options.clone() };
        }
        match answer {
            Some(Answer::Save) => self.save_export(ctx),
            Some(Answer::Copy) => self.start_export(None, ctx),
            Some(Answer::Cancel) => self.export = None,
            None => {}
        }
    }

    /// Asks where to save, then starts writing there. Cancelling the system's
    /// dialog leaves this one open.
    fn save_export(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &self.export else { return };
        let format = dialog.options.format;
        let name = format!("{}.{}", dialog.file_stem(self.session.dialect()), format.extension());
        let path = match self.export_to.take() {
            Some(path) => Some(path),
            None => {
                let mut ask = rfd::FileDialog::new()
                    .set_title("Export")
                    .set_file_name(&name)
                    .add_filter(format.name(), &[format.extension()]);
                if let Some(dir) = self.export_dir.as_ref().filter(|dir| dir.is_dir()) {
                    ask = ask.set_directory(dir);
                }
                ask.save_file()
            }
        };
        let Some(path) = path else { return };
        self.export_dir = path.parent().map(Path::to_path_buf);
        self.start_export(Some(path), ctx);
    }

    /// Closes the dialog and writes what it picked, to `to` or the clipboard.
    fn start_export(&mut self, to: Option<PathBuf>, ctx: &egui::Context) {
        let Some(dialog) = self.export.take() else { return };
        let d = self.session.dialect();
        let total = dialog.count();
        let mut options = dialog.options.clone();
        let (columns, rows) = match dialog.source {
            Source::Table(source) => {
                let Some(Ok(shape)) = source.shape.clone() else { return };
                if dialog.create {
                    options.create = source.ddl.clone();
                }
                let (view, offset, limit) = match (dialog.which, source.selected) {
                    (Which::Selected, Some(Some((from, n)))) => (source.view.clone(), from, Some(n)),
                    (Which::Filtered, _) => (source.view.clone(), 0, None),
                    _ => (source.all_view(), 0, None),
                };
                let columns = table_columns(&shape);
                (columns, JobRows::Read(Read::Table { table: source.info.table, shape, view, offset, limit }))
            }
            Source::Query(source) => {
                let rows = match dialog.which {
                    Which::Rerun => JobRows::Read(Read::Query { sql: source.statement }),
                    _ => {
                        let fetched = self.tabs.iter().find_map(|t| match t {
                            Tab::Query(q) if q.id == source.tab => {
                                q.shown_result().map(|(_, o)| o.rows.clone())
                            }
                            _ => None,
                        });
                        let Some(fetched) = fetched else {
                            self.notify("The result is gone; run the query again.");
                            return;
                        };
                        JobRows::Fetched(fetched)
                    }
                };
                (source.columns, rows)
            }
        };
        self.jobs_started += 1;
        let id = self.jobs_started;
        let stop = Stop::new(self.reader.as_session().clone());
        let format = options.format;
        self.jobs.push(Job {
            id,
            to: to.clone(),
            format,
            rows: 0,
            total,
            started: Instant::now(),
            stop: stop.clone(),
            stopping: false,
        });
        let (reader, tx, ctx, viewport) = (self.reader.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let progress = {
                let (tx, ctx) = (tx.clone(), ctx.clone());
                move |rows| {
                    let _ = tx.send(Msg::ExportProgress { job: id, rows });
                    ctx.request_repaint_of(viewport);
                }
            };
            let result = run_job(&reader, rows, columns, options, d, to.as_deref(), &stop, progress).await;
            let _ = tx.send(Msg::Exported { job: id, result });
            ctx.request_repaint_of(viewport);
        });
    }

    pub(super) fn export_progressed(&mut self, job: u64, rows: u64) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == job) {
            job.rows = rows;
        }
    }

    pub(super) fn exported(
        &mut self,
        job: u64,
        result: Result<(u64, Option<String>), Failure>,
        ctx: &egui::Context,
    ) {
        let Some(at) = self.jobs.iter().position(|j| j.id == job) else { return };
        let job = self.jobs.remove(at);
        let rows = |n: u64| if n == 1 { "1 row".to_owned() } else { format!("{} rows", thousands(n)) };
        match (result, job.to) {
            (Ok((n, Some(text))), None) => {
                ctx.copy_text(text);
                self.notify(format!("Copied {} as {}", rows(n), job.format.name()));
            }
            (Ok((n, _)), Some(path)) => {
                let name = file_name(&path);
                let took = match job.started.elapsed() {
                    t if t < Duration::from_secs(1) => format!("{} ms", t.as_millis().max(1)),
                    t => format!("{:.1} s", t.as_secs_f32()),
                };
                self.exported = Some(Done {
                    text: format!("Exported {} to {name} · {took}", rows(n)),
                    path,
                    at: Instant::now(),
                });
            }
            (Ok(_), None) => {}
            (Err(_), to) if job.stopping => {
                self.notify(if to.is_some() {
                    "Export stopped; no file was written"
                } else {
                    "Copy stopped"
                });
            }
            (Err(f), Some(_)) => self.notify(format!("Export failed: {}", f.message)),
            (Err(f), None) => self.notify(format!("Couldn't copy: {}", f.message)),
        }
    }

    /// The status bar's account of an export running, with Stop, or of one
    /// done, with a way to find its file.
    pub(super) fn export_status(&mut self, ui: &mut Ui, p: &Palette) {
        let text = |s: String, color| RichText::new(s).font(sans(11.5)).color(color);
        if let Some(job) = self.jobs.first_mut() {
            let what = match &job.to {
                Some(path) => format!("Exporting to {}", file_name(path)),
                None => "Copying".to_owned(),
            };
            let count = match job.total {
                Some(total) => format!("{what} · {} of {}", thousands(job.rows), thousands(total)),
                None => format!("{what} · {} rows", thousands(job.rows)),
            };
            ui.label(text(count, p.fg));
            if let Some(total) = job.total.filter(|t| *t > 0) {
                let (bar, _) = ui.allocate_exact_size(vec2(64.0, 4.0), egui::Sense::hover());
                ui.painter().rect_filled(bar, 2, p.border);
                let done = (job.rows as f32 / total as f32).clamp(0.0, 1.0);
                let filled = egui::Rect::from_min_size(bar.min, vec2(bar.width() * done, bar.height()));
                ui.painter().rect_filled(filled, 2, p.accent);
            }
            if !job.stopping && widgets::link(ui, p, "Stop") {
                job.stopping = true;
                let stop = job.stop.clone();
                self.runtime.spawn(async move {
                    let _ = stop.ask().await;
                });
            }
            ui.add_space(12.0);
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        } else if let Some(done) = &self.exported {
            if done.at.elapsed() < DONE_FOR {
                ui.label(text(done.text.clone(), p.fg));
                if widgets::link(ui, p, widgets::show_in_folder()) {
                    widgets::reveal(&done.path);
                }
                ui.add_space(12.0);
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            } else {
                self.exported = None;
            }
        }
    }

    /// Copy as, in a table tab's grid.
    pub(super) fn copy_as_in(&mut self, generation: u64, copy: &CopyAs, ctx: &egui::Context) {
        let d = self.session.dialect();
        let Some(open) = super::table_mut(&mut self.tabs, generation) else { return };
        let Loadable::Ready(shape) = &open.shape else { return };
        let message = copy_as(ctx, copy, &table_columns(shape), d, &table_into(d, &open.info));
        self.notify(message);
    }

    /// Where the next Save… goes, instead of asking: for tests, which can't
    /// answer the system's dialog.
    pub fn save_next_export_to(&mut self, path: PathBuf) {
        self.export_to = Some(path);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Save,
    Copy,
    Cancel,
}

impl ExportDialog {
    /// Whether Save… and Copy can go ahead.
    fn ready(&self) -> bool {
        let sql = self.options.format == Format::Sql;
        if sql && self.options.into.trim().is_empty() {
            return false;
        }
        match &self.source {
            Source::Table(t) => {
                let rows_there = match self.which {
                    Which::Selected => matches!(t.selected, Some(Some(_))),
                    _ => true,
                };
                matches!(t.shape, Some(Ok(_))) && rows_there && !(sql && self.create && t.ddl.is_none())
            }
            Source::Query(q) => self.which != Which::Rerun || q.rerun.is_ok(),
        }
    }

    /// How many rows it'll write, when that's known.
    fn count(&self) -> Option<u64> {
        match (&self.source, self.which) {
            (Source::Table(t), Which::All) => t.whole.filter(|(_, exact)| *exact).map(|(n, _)| n),
            (Source::Table(t), Which::Filtered) => t.filtered,
            (Source::Table(t), Which::Selected) => t.selected.flatten().map(|(_, n)| n),
            (Source::Query(q), Which::Rerun) if q.more => None,
            (Source::Query(q), _) => Some(q.fetched),
            _ => None,
        }
    }

    /// The file's name before its extension.
    fn file_stem(&self, d: Dialect) -> String {
        let stem = match &self.source {
            Source::Table(t) => t.info.table.name.clone(),
            Source::Query(q) => {
                let name = from_table(&q.statement, d);
                let last = name.rsplit('.').next().unwrap_or(&name);
                last.trim_matches(['"', '`', '[', ']']).to_owned()
            }
        };
        let safe: String =
            stem.chars().map(|c| if c.is_alphanumeric() || "-_. ".contains(c) { c } else { '_' }).collect();
        if safe.trim().is_empty() { "export".to_owned() } else { safe }
    }
}

/// A choice in the Rows section: a radio button, and a line under it.
fn option(
    ui: &mut Ui,
    p: &Palette,
    selected: bool,
    enabled: bool,
    label: &str,
    sub: Option<RichText>,
) -> bool {
    let mut clicked = false;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        // The button's line no taller than its text, so what's under it sits close.
        ui.spacing_mut().interact_size.y = 18.0;
        let text = RichText::new(label).font(sans(13.0)).color(if enabled { p.fg } else { p.faint });
        clicked = ui.add_enabled(enabled, egui::RadioButton::new(selected, text)).clicked();
        if let Some(sub) = sub {
            ui.horizontal(|ui| {
                ui.add_space(ui.spacing().icon_width + ui.spacing().icon_spacing);
                ui.add(egui::Label::new(sub).wrap());
            });
        }
    });
    clicked
}

fn rows_options(ui: &mut Ui, p: &Palette, dialog: &mut ExportDialog) {
    let note = |text: String| RichText::new(text).font(sans(12.0)).color(p.muted);
    let code = |text: String| RichText::new(text).font(mono(11.5)).color(p.muted);
    let rows = |n: u64| if n == 1 { "1 row".to_owned() } else { format!("{} rows", thousands(n)) };
    let mut picked = None;
    match &dialog.source {
        Source::Table(t) => {
            let all = match t.whole {
                Some((1, true)) => "The 1 row".to_owned(),
                Some((n, true)) => format!("All {}", rows(n)),
                Some((n, false)) => format!("All rows, about {}", thousands(n)),
                None => "All rows".to_owned(),
            };
            let order = (!t.view.order.is_empty()).then(|| format!("ORDER BY {}", t.view.order));
            if option(ui, p, dialog.which == Which::All, true, &all, order.clone().map(code)) {
                picked = Some(Which::All);
            }
            if !t.view.filter.is_empty() {
                let label = match t.filtered {
                    Some(1) => "The 1 row the filter leaves".to_owned(),
                    Some(n) => format!("The {} the filter leaves", rows(n)),
                    None => "The rows the filter leaves".to_owned(),
                };
                let mut shown = format!("WHERE {}", t.view.filter);
                if let Some(order) = &order {
                    shown = format!("{shown} {order}");
                }
                if option(ui, p, dialog.which == Which::Filtered, true, &label, Some(code(shown))) {
                    picked = Some(Which::Filtered);
                }
            }
            if let Some(selected) = t.selected {
                let (label, sub) = match selected {
                    Some((_, 1)) => ("The selected row".to_owned(), None),
                    Some((_, n)) => (format!("The {} selected rows", thousands(n)), None),
                    None => {
                        ("The selected rows".to_owned(), Some(note("Select some in the grid first.".into())))
                    }
                };
                if option(ui, p, dialog.which == Which::Selected, selected.is_some(), &label, sub) {
                    picked = Some(Which::Selected);
                }
            }
        }
        Source::Query(q) if !q.more && q.cut == 0 => {
            ui.label(RichText::new(format!("All {}", rows(q.fetched))).font(sans(13.0)).color(p.fg));
        }
        Source::Query(q) => {
            let cut = (q.cut > 0).then(|| {
                note(format!(
                    "{} cut at 1,000 characters, as the grid keeps them.",
                    if q.cut == 1 {
                        "1 value is".to_owned()
                    } else {
                        format!("{} values are", thousands(q.cut as u64))
                    }
                ))
            });
            let label = format!("The {} fetched", rows(q.fetched));
            if option(ui, p, dialog.which == Which::Fetched, true, &label, cut) {
                picked = Some(Which::Fetched);
            }
            let (label, sub) = if q.more {
                ("All of them".to_owned(), "It runs the query again with no row limit, read-only.")
            } else {
                (format!("The {}, read whole", rows(q.fetched)), "It runs the query again, read-only.")
            };
            let sub = match &q.rerun {
                Ok(()) => note(sub.to_owned()),
                Err(why) => note(why.clone()),
            };
            if option(ui, p, dialog.which == Which::Rerun, q.rerun.is_ok(), &label, Some(sub)) {
                picked = Some(Which::Rerun);
            }
        }
    }
    if let Some(which) = picked {
        dialog.which = which;
    }
}

fn format_options(ui: &mut Ui, p: &Palette, dialog: &mut ExportDialog) {
    let o = &mut dialog.options;
    match o.format {
        Format::Csv => {
            ui.horizontal(|ui| {
                widgets::field_label(ui, p, "Separator");
                dropdown(
                    ui,
                    p,
                    "export-separator",
                    "Separator",
                    &mut o.separator,
                    &Separator::ALL,
                    Separator::name,
                );
                ui.add_space(12.0);
                widgets::field_label(ui, p, "NULL as");
                dropdown(ui, p, "export-null", "NULL as", &mut o.null_as, &NullAs::ALL, NullAs::name);
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut o.header, RichText::new("First row names the columns").font(sans(13.0)));
                ui.add_space(12.0);
                ui.checkbox(&mut o.excel, RichText::new("For Excel").font(sans(13.0))).on_hover_text(
                    "Marks the file as UTF-8 and ends lines as Windows does, so Excel reads it right",
                );
            });
        }
        Format::Json => {
            let shapes = [(JsonShape::Array, "One array"), (JsonShape::Lines, "One object per line")];
            ui.push_id("export-json", |ui| widgets::segmented(ui, p, &mut o.json, &shapes));
        }
        Format::Sql => {
            ui.horizontal(|ui| {
                let label = widgets::field_label(ui, p, "Into table");
                ui.allocate_ui(vec2(240.0, 32.0), |ui| {
                    widgets::input(
                        ui,
                        p,
                        &mut o.into,
                        InputOpts { labelled_by: Some(label.id), ..Default::default() },
                    );
                });
            });
            if let Source::Table(t) = &dialog.source
                && !t.info.table.is_view
            {
                ui.checkbox(&mut dialog.create, RichText::new("Start with CREATE TABLE").font(sans(13.0)));
            }
        }
        Format::Markdown => {}
    }
}

/// A dropdown of `choices`, named for screen readers.
fn dropdown<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    salt: &str,
    label: &str,
    value: &mut T,
    choices: &[T],
    name: fn(T) -> &'static str,
) {
    let chosen = ComboBox::from_id_salt(salt)
        .icon(widgets::dropdown_chevron(p.muted))
        .selected_text(RichText::new(name(*value)).font(sans(12.5)))
        .width(110.0)
        .show_ui(ui, |ui| {
            for choice in choices {
                ui.selectable_value(value, *choice, RichText::new(name(*choice)).font(sans(12.5)));
            }
        });
    let label = label.to_owned();
    ui.ctx().accesskit_node_builder(chosen.response.id, |node| node.set_label(label));
}

/// The first rows as they'll be written, long values cut short.
fn preview_box(ui: &mut Ui, p: &Palette, dialog: &ExportDialog, d: Dialect) {
    let columns = match &dialog.source {
        Source::Table(t) => match &t.shape {
            Some(Ok(shape)) => Some(table_columns(shape)),
            Some(Err(why)) => {
                widgets::banner(ui, (p.err, p.err_tint), why, None);
                return;
            }
            None => None,
        },
        Source::Query(q) => Some(q.columns.clone()),
    };
    let text = match (columns, &dialog.preview) {
        (Some(columns), Some(Ok(rows))) => {
            let short: Vec<Vec<Option<String>>> =
                rows.iter().map(|row| row.iter().map(|v| v.as_deref().map(shortened)).collect()).collect();
            let mut options = dialog.options.clone();
            if let Source::Table(t) = &dialog.source
                && dialog.create
            {
                options.create =
                    Some(t.ddl.clone().unwrap_or_else(|| "-- Reading the table's structure…".into()));
            }
            to_text(&options, d, &columns, &short)
        }
        (_, Some(Err(why))) => {
            widgets::banner(ui, (p.err, p.err_tint), why, None);
            return;
        }
        _ => "Reading…".to_owned(),
    };
    Frame::new()
        .fill(p.panel)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(7)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::both()
                .id_salt("export-preview")
                .min_scrolled_height(PREVIEW_HEIGHT)
                .max_height(PREVIEW_HEIGHT)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let text = RichText::new(text.trim_end_matches('\n')).font(mono(11.5)).color(p.fg);
                    ui.add(egui::Label::new(text).wrap_mode(egui::TextWrapMode::Extend));
                });
        });
}

fn shortened(value: &str) -> String {
    match value.char_indices().nth(PREVIEW_CHARS) {
        Some((at, _)) => format!("{}…", &value[..at]),
        None => value.to_owned(),
    }
}

/// Writes the rows to `to`, under a temporary name it's renamed from once
/// it's whole, or to text for the clipboard. Returns how many were written,
/// and the text.
#[allow(clippy::too_many_arguments)]
async fn run_job(
    reader: &ReadOnly,
    rows: JobRows,
    columns: Vec<Column>,
    options: Options,
    d: Dialect,
    to: Option<&Path>,
    stop: &Stop,
    progress: impl Fn(u64),
) -> Result<(u64, Option<String>), Failure> {
    let Some(path) = to else {
        let (n, text) =
            write_rows(Vec::new(), reader, rows, columns, options, d, stop, Some(COPY_LIMIT), progress)
                .await?;
        return Ok((n, Some(String::from_utf8_lossy(&text).into_owned())));
    };
    let name = file_name(path);
    let part = path.with_file_name(format!(".{name}.part"));
    let couldnt = |e: std::io::Error| Failure::plain(format!("Couldn't write {name}: {e}"));
    let file = std::fs::File::create(&part).map_err(couldnt)?;
    let written =
        write_rows(BufWriter::new(file), reader, rows, columns, options, d, stop, None, progress).await;
    let done = written.and_then(|(n, out)| {
        out.into_inner().map_err(|e| couldnt(e.into_error()))?.sync_all().map_err(couldnt)?;
        std::fs::rename(&part, path).map_err(couldnt)?;
        Ok(n)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.map(|n| (n, None))
}

#[allow(clippy::too_many_arguments)]
async fn write_rows<W: Write>(
    out: W,
    reader: &ReadOnly,
    rows: JobRows,
    columns: Vec<Column>,
    options: Options,
    d: Dialect,
    stop: &Stop,
    limit: Option<u64>,
    progress: impl Fn(u64),
) -> Result<(u64, W), Failure> {
    let io = |e: std::io::Error| Failure::plain(format!("Couldn't write it: {e}"));
    let mut writer = Writer::new(out, options, d, columns).map_err(io)?;
    let mut n = 0u64;
    let mut each = |row: &[Option<String>]| -> Result<(), Failure> {
        n += 1;
        if limit.is_some_and(|limit| n > limit) {
            return Err(Failure::plain(format!(
                "Copy takes up to {} rows; Save… takes any number.",
                thousands(COPY_LIMIT)
            )));
        }
        writer.row(row).map_err(io)?;
        if n.is_multiple_of(PROGRESS_EVERY) {
            progress(n);
        }
        Ok(())
    };
    match rows {
        JobRows::Read(read) => {
            reading::read(reader, &read, stop, |row| each(&row)).await?;
        }
        JobRows::Fetched(fetched) => {
            for row in fetched {
                if stop.was_asked() {
                    return Err(Failure::plain("Stopped."));
                }
                let row: Vec<Option<String>> = row.iter().map(|v| v.as_deref().map(str::to_owned)).collect();
                each(&row)?;
            }
        }
    }
    let out = writer.finish().map_err(io)?;
    Ok((n, out))
}

/// A table's columns, for writing its rows.
fn table_columns(shape: &Shape) -> Vec<Column> {
    shape
        .columns
        .iter()
        .map(|c| Column { name: c.name.clone(), kind: Kind::of(&c.type_name, c.is_binary()) })
        .collect()
}

/// A query's columns, for writing its rows.
pub(super) fn query_columns(outcome: &Outcome, d: Dialect) -> Vec<Column> {
    outcome
        .columns
        .iter()
        .zip(&outcome.types)
        .map(|(name, t)| Column {
            name: name.clone(),
            // MySQL's BIT comes as bytes, read as hex.
            kind: Kind::of(
                t,
                match d {
                    Dialect::Mysql => t.eq_ignore_ascii_case("BIT"),
                    Dialect::Postgres | Dialect::Sqlite => false,
                },
            ),
        })
        .collect()
}

/// The table INSERTs name: as the tables list does, qualified only outside
/// the default schema.
fn table_into(d: Dialect, info: &TableInfo) -> String {
    if info.label == info.table.name { d.quote(&info.table.name) } else { d.qualified(&info.table) }
}

/// The table a query reads first, as it's written after FROM; "result" when
/// there's none to name.
pub(super) fn from_table(statement: &str, d: Dialect) -> String {
    let tokens: Vec<sql::Token> =
        sql::tokens(statement, d).into_iter().filter(|t| t.kind != Token::Space).collect();
    let text = |t: &sql::Token| &statement[t.range.clone()];
    let Some(from) =
        tokens.iter().position(|t| t.kind == Token::Keyword && text(t).eq_ignore_ascii_case("FROM"))
    else {
        return "result".to_owned();
    };
    let mut name = String::new();
    for (i, t) in tokens[from + 1..].iter().enumerate() {
        let part = i % 2 == 0;
        match t.kind {
            Token::Word | Token::Quoted | Token::Keyword if part => name.push_str(text(t)),
            Token::Punct if !part && text(t) == "." => name.push('.'),
            _ => break,
        }
    }
    let name = name.trim_end_matches('.');
    if name.is_empty() { "result".to_owned() } else { name.to_owned() }
}

/// Copy as: writes the selection in its format, puts it on the clipboard, and
/// says what it did.
pub(super) fn copy_as(
    ctx: &egui::Context,
    copy: &CopyAs,
    columns: &[Column],
    d: Dialect,
    into: &str,
) -> String {
    let Some(columns) = columns.get(copy.cols.clone()) else {
        return "Couldn't copy those columns".to_owned();
    };
    let options = Options { format: copy.format, into: into.to_owned(), ..Default::default() };
    ctx.copy_text(to_text(&options, d, columns, &copy.rows));
    let n = copy.rows.len() as u64;
    let what = if n == 1 { "1 row".to_owned() } else { format!("{} rows", thousands(n)) };
    let mut message = format!("Copied {what} as {}", copy.format.name());
    let cut = copy.rows.iter().flatten().flatten().filter(|v| browse::is_cut(v)).count();
    if cut > 0 {
        message.push_str(&format!(
            " · {} cut at 1,000 characters, as the grid shows {}",
            plural(cut, "value"),
            if cut == 1 { "it" } else { "them" }
        ));
    }
    message
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MySQL's BIT comes as bytes, and is written as bytes; elsewhere BIT is
    /// whatever its type name says.
    #[test]
    fn only_mysql_s_bit_is_read_as_bytes() {
        let outcome = Outcome {
            columns: vec!["flags".into(), "n".into()],
            types: vec!["BIT".into(), "INT".into()],
            ..Default::default()
        };
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            let kinds: Vec<Kind> = query_columns(&outcome, d).into_iter().map(|c| c.kind).collect();
            let bit = if d == Dialect::Mysql { Kind::Binary } else { Kind::of("BIT", false) };
            assert_eq!(kinds, [bit, Kind::Number], "{d:?}");
        }
    }

    #[test]
    fn a_query_s_table_is_what_follows_from() {
        let d = Dialect::Postgres;
        assert_eq!(from_table("SELECT c.email FROM customers c JOIN plans p ON true", d), "customers");
        assert_eq!(from_table("select * from billing.\"Orders\" where x", d), "billing.\"Orders\"");
        assert_eq!(from_table("SELECT 1", d), "result");
        assert_eq!(from_table("SELECT * FROM (SELECT 1) t", d), "result");
        assert_eq!(from_table("SELECT * FROM `shop`.`plans`", Dialect::Mysql), "`shop`.`plans`");
    }

    #[test]
    fn preview_values_are_cut_short() {
        assert_eq!(shortened("short"), "short");
        let long = "é".repeat(PREVIEW_CHARS + 5);
        assert_eq!(shortened(&long).chars().count(), PREVIEW_CHARS + 1);
        assert!(shortened(&long).ends_with('…'));
    }
}
