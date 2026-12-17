//! Import (proposal 22, design/import-export-screen.html, WS-13): a CSV or TSV
//! file into a table, or into a new one, in three steps. The file: how it's
//! read, with a preview. The columns: where each of the file's goes, and every
//! row checked against them before anything is written (types, empty values,
//! the values a foreign key points at, keys already there), on the read-only
//! connections. The review: what runs, in one transaction, asked as Commit
//! asks on Staging and Prod. Then it writes, with Stop; a row refused, or
//! Stop, keeps nothing.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{ComboBox, Frame, Grid, Id, Margin, Modal, RichText, ScrollArea, Ui, vec2};

use super::{Loadable, Msg, Tab, TabId, Workspace, plural};
use crate::db::ReadOnly;
use crate::db::browse::{Dialect, TableInfo, TableRef};
use crate::db::can::Can;
use crate::db::import::{self as writing, BATCH, Conflict, Load, Refused};
use crate::db::structure::{ColumnDef, Structure};
use crate::export::Separator;
use crate::grid::thousands;
use crate::import::{self, Class, Encoding, Misfit, NullIs};
use crate::model::Environment;
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, InputOpts, Kind};

/// Rows the file step previews.
const PREVIEW_ROWS: usize = 5;
/// Rows named as examples of a problem.
const EXAMPLES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    File,
    Columns,
    Review,
    Writing,
    Refused,
}

/// The file, as read.
pub(super) struct FileRead {
    bytes: Vec<u8>,
    utf8: bool,
    utf16: bool,
    /// What its first lines suggest.
    separator: Separator,
    header: bool,
}

/// How the file is read, which a change to reads it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Reading {
    encoding: Encoding,
    separator: Separator,
    null: NullIs,
    skip: usize,
    header: bool,
}

/// The file's columns and rows, as read.
pub(super) struct Parsed {
    names: Vec<String>,
    rows: Vec<Vec<Option<String>>>,
    /// The file's row number of the first row of data, counting from 1.
    first: u64,
}

impl Parsed {
    fn row_number(&self, index: usize) -> u64 {
        self.first + index as u64
    }
}

/// A column of a new table.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct NewColumn {
    name: String,
    type_name: String,
    nullable: bool,
}

/// Where one of the file's columns goes, as the checks need to know it.
#[derive(Clone, Debug)]
struct Dest {
    name: String,
    class: Class,
    nullable: bool,
    /// The table and column a foreign key on it points at.
    points_at: Option<(TableRef, String)>,
}

/// What the checks found.
pub(super) struct Checked {
    /// For each of the file's columns.
    verdicts: Vec<Verdict>,
    /// About whole rows.
    general: Vec<String>,
    /// The rows with problems, by index.
    problems: BTreeSet<usize>,
    /// Rows whose key the table holds already.
    there: usize,
}

#[derive(Clone, Debug)]
enum Verdict {
    Fine(String),
    Problem(String),
    Out,
}

pub(super) struct ImportDialog {
    /// The table it was opened on, if any; a view can't take rows.
    target: Option<TableInfo>,
    step: Step,
    path: PathBuf,
    file: Option<Result<Arc<FileRead>, String>>,
    file_ask: u64,
    latin: bool,
    separator: Separator,
    null: NullIs,
    skip: String,
    header: bool,
    parsed: Option<Result<Arc<Parsed>, String>>,
    parsed_for: Option<Reading>,
    parse_ask: u64,
    /// The columns step was set up for this reading.
    laid_out_for: Option<Reading>,
    into_new: bool,
    /// For each of the file's columns, the table's column it goes into.
    mapping: Vec<Option<String>>,
    new_name: String,
    new_id: bool,
    new_columns: Vec<NewColumn>,
    conflict: Conflict,
    leave_out: bool,
    checked: Option<Result<Arc<Checked>, String>>,
    checked_for: Option<u64>,
    check_ask: u64,
    stop: Arc<AtomicBool>,
    written: u64,
    to_write: u64,
    started: Instant,
    refused: Option<String>,
    /// The connection's, whose tag follows each step's title on Staging and Prod.
    environment: Environment,
}

impl Workspace {
    /// What File → Import… imports into: the table in front, or the one picked.
    pub(super) fn import_target(&self) -> Option<TableInfo> {
        let info = match self.active {
            Some(TabId::Table(_)) => self.active_table().map(|open| open.info.clone()),
            Some(TabId::Query(_) | TabId::Object(_) | TabId::NewTable(_) | TabId::History(_)) => None,
            None => {
                let Loadable::Ready(list) = &self.tables else { return None };
                let selected = self.selected.as_ref()?;
                list.iter().find(|t| &t.table == selected).cloned()
            }
        };
        info.filter(|i| !i.table.is_view)
    }

    /// Asks for a file, then opens the dialog on it.
    pub(super) fn open_import(&mut self, target: Option<TableInfo>, ctx: &egui::Context) {
        let Some(path) = self.pick_import_file() else { return };
        let into_new = target.is_none();
        self.import = Some(ImportDialog {
            target,
            step: Step::File,
            path: path.clone(),
            file: None,
            file_ask: 0,
            latin: false,
            separator: Separator::Comma,
            null: NullIs::Empty,
            skip: "0".into(),
            header: true,
            parsed: None,
            parsed_for: None,
            parse_ask: 0,
            laid_out_for: None,
            into_new,
            mapping: Vec::new(),
            new_name: String::new(),
            new_id: true,
            new_columns: Vec::new(),
            conflict: Conflict::Stop,
            leave_out: false,
            checked: None,
            checked_for: None,
            check_ask: 0,
            stop: Arc::default(),
            written: 0,
            to_write: 0,
            started: Instant::now(),
            refused: None,
            environment: self.environment,
        });
        self.read_import_file(path, ctx);
    }

    /// A file from the system's dialog, or the one a test chose.
    fn pick_import_file(&mut self) -> Option<PathBuf> {
        if let Some(path) = self.import_from.take() {
            return Some(path);
        }
        let mut ask = rfd::FileDialog::new()
            .set_title("Import")
            .add_filter("CSV or TSV", &["csv", "tsv", "txt"])
            .add_filter("All files", &["*"]);
        if let Some(dir) = self.export_dir.as_ref().filter(|dir| dir.is_dir()) {
            ask = ask.set_directory(dir);
        }
        ask.pick_file()
    }

    /// The file the next import reads, instead of asking: for tests, which
    /// can't answer the system's dialog.
    pub fn import_next_from(&mut self, path: PathBuf) {
        self.import_from = Some(path);
    }

    fn read_import_file(&mut self, path: PathBuf, ctx: &egui::Context) {
        let Some(dialog) = &mut self.import else { return };
        self.import_asks += 1;
        dialog.file_ask = self.import_asks;
        dialog.file = None;
        dialog.parsed = None;
        dialog.parsed_for = None;
        dialog.laid_out_for = None;
        let (tx, ctx, viewport, ask) = (self.tx.clone(), ctx.clone(), self.viewport, dialog.file_ask);
        self.runtime.spawn_blocking(move || {
            let result = std::fs::read(&path)
                .map_err(|e| format!("Couldn't read {}: {e}", path.display()))
                .map(|bytes| {
                    let utf8 = import::is_utf8(&bytes);
                    let utf16 = import::is_utf16(&bytes);
                    let start = &bytes[..bytes.len().min(64 * 1024)];
                    let text =
                        import::decode(start, if utf8 { Encoding::Utf8 } else { Encoding::Windows1252 });
                    let separator = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv")) {
                        Separator::Tab
                    } else {
                        import::sniff(&text)
                    };
                    let first = import::records(&text, separator, NullIs::Empty, 0).into_iter().next();
                    let header = first.is_none_or(|first| import::looks_like_names(&first));
                    Arc::new(FileRead { bytes, utf8, utf16, separator, header })
                });
            let _ = tx.send(Msg::ImportRead { ask, result });
            ctx.request_repaint_of(viewport);
        });
    }

    pub(super) fn import_file_read(&mut self, ask: u64, result: Result<Arc<FileRead>, String>) {
        let Some(dialog) = &mut self.import else { return };
        if dialog.file_ask != ask {
            return;
        }
        if let Ok(file) = &result {
            dialog.separator = file.separator;
            dialog.header = file.header;
            dialog.latin = false;
        }
        dialog.file = Some(result);
    }

    pub(super) fn import_parsed(&mut self, ask: u64, result: Result<Arc<Parsed>, String>) {
        if let Some(dialog) = &mut self.import
            && dialog.parse_ask == ask
        {
            dialog.parsed = Some(result);
        }
    }

    pub(super) fn import_checked(&mut self, ask: u64, result: Result<Arc<Checked>, String>) {
        if let Some(dialog) = &mut self.import
            && dialog.check_ask == ask
        {
            dialog.checked = Some(result);
        }
    }

    pub(super) fn import_progressed(&mut self, rows: u64) {
        if let Some(dialog) = &mut self.import {
            dialog.written = rows;
        }
    }

    /// The write is done: the dialog closes and the table is read again, or
    /// it says why nothing went in.
    pub(super) fn imported(&mut self, result: Result<u64, Refused>, ctx: &egui::Context) {
        // Kept in history, as one line (QRY-15).
        if let Some((sql, about)) = self.import_kept.take() {
            let ms = self.import.as_ref().map_or(0, |d| d.started.elapsed().as_millis());
            let outcome = match &result {
                Ok(rows) => crate::history::Outcome::Added(*rows),
                Err(refused) if refused.stopped => crate::history::Outcome::Stopped,
                Err(refused) => crate::history::Outcome::Failed(refused.message.clone()),
            };
            let ms = u64::try_from(ms).unwrap_or(u64::MAX);
            self.remember(crate::history::Source::Import, String::new(), sql, outcome, ms, about, true, ctx);
        }
        let Some(dialog) = &self.import else { return };
        // A new table that stays when the rows don't: its CREATE TABLE committed as it ran.
        let mysql_table = dialog.into_new && !self.session.can().roll_back_schema_changes;
        let refused = match result {
            Ok(rows) => {
                let took = dialog.started.elapsed().as_secs_f32();
                let (table, label, there, conflict) = match (&dialog.target, dialog.into_new) {
                    (Some(info), false) => {
                        (Some(info.table.clone()), info.label.clone(), dialog.there(), dialog.conflict)
                    }
                    _ => (None, dialog.new_name.trim().to_owned(), 0, Conflict::Stop),
                };
                let mut message = format!("Imported {} into {label} · {took:.1} s", rows_phrase(rows));
                match conflict {
                    Conflict::Skip if there > 0 => {
                        message.push_str(&format!(" · {} there already, skipped", thousands(there as u64)))
                    }
                    Conflict::Update if there > 0 => {
                        message.push_str(&format!(" · {} of them updated", thousands(there as u64)))
                    }
                    _ => {}
                }
                self.import = None;
                match table {
                    Some(table) => {
                        for tab in &mut self.tabs {
                            if let Tab::Table(open) = tab
                                && open.info.table == table
                            {
                                open.forget_rows();
                            }
                        }
                        self.recount_open_tables(ctx);
                        self.counts.clear();
                    }
                    None => self.load_tables(ctx),
                }
                self.notify(message);
                return;
            }
            Err(refused) if refused.stopped => {
                self.import = None;
                if mysql_table {
                    self.load_tables(ctx);
                }
                self.notify("Import stopped; nothing was kept");
                return;
            }
            Err(refused) => refused,
        };
        let mut text = match refused.row {
            Some(row) => {
                format!("Row {} was refused, so nothing was imported: {}", thousands(row), refused.message)
            }
            None => format!("Nothing was imported: {}", refused.message),
        };
        if mysql_table {
            text.push_str(&format!(
                " The new table stays: {} can't take back a CREATE TABLE.",
                self.session.server()
            ));
            self.load_tables(ctx);
        }
        if let Some(dialog) = &mut self.import {
            dialog.refused = Some(text);
            dialog.step = Step::Refused;
        }
    }

    /// Reads the file again when how it's read has changed, and checks the
    /// rows again when where they go has.
    fn import_work(&mut self, ctx: &egui::Context) {
        let d = self.session.dialect();
        {
            let Some(dialog) = &mut self.import else { return };
            let Some(Ok(file)) = &dialog.file else { return };
            let file = file.clone();
            let Some(reading) = dialog.reading() else { return };
            if dialog.parsed_for != Some(reading) && !file.utf16 {
                self.import_asks += 1;
                dialog.parse_ask = self.import_asks;
                dialog.parsed_for = Some(reading);
                dialog.parsed = None;
                let (tx, ctx, viewport, ask) =
                    (self.tx.clone(), ctx.clone(), self.viewport, dialog.parse_ask);
                self.runtime.spawn_blocking(move || {
                    let result = Ok(Arc::new(parse(&file, reading)));
                    let _ = tx.send(Msg::ImportParsed { ask, result });
                    ctx.request_repaint_of(viewport);
                });
                return;
            }
            if !matches!(dialog.step, Step::Columns | Step::Review) {
                return;
            }
        }
        let target = self.import.as_ref().and_then(|dialog| dialog.target.as_ref()).map(|t| t.table.clone());
        let structure = match target {
            Some(table) => self.wanted(&table, ctx),
            None => None,
        };
        let Some(dialog) = &mut self.import else { return };
        let Some(Ok(parsed)) = &dialog.parsed else { return };
        let parsed = parsed.clone();
        if dialog.laid_out_for != dialog.parsed_for {
            if dialog.target.is_some() && structure.is_none() {
                return;
            }
            dialog.lay_out(&parsed, structure.as_deref(), d);
        }
        if !dialog.into_new && structure.is_none() {
            return;
        }
        let input = dialog.check_input(structure.as_deref(), self.session.can());
        let key = check_key(&input, dialog.conflict);
        if dialog.checked_for == Some(key) {
            return;
        }
        self.import_asks += 1;
        dialog.check_ask = self.import_asks;
        dialog.checked_for = Some(key);
        dialog.checked = None;
        let (reader, tx, ctx, viewport, ask, conflict) = (
            self.reader.clone(),
            self.tx.clone(),
            ctx.clone(),
            self.viewport,
            dialog.check_ask,
            dialog.conflict,
        );
        self.runtime.spawn(async move {
            let result = check(&reader, &parsed, &input, conflict).await.map(Arc::new);
            let _ = tx.send(Msg::ImportChecked { ask, result });
            ctx.request_repaint_of(viewport);
        });
    }

    /// The dialog, while it's open.
    pub(super) fn import_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.import.is_none() {
            return;
        }
        self.import_work(ctx);
        let (d, can) = (self.session.dialect(), self.session.can());
        let environment = self.environment;
        let taken: HashSet<String> = match &self.tables {
            Loadable::Ready(list) => list.iter().map(|t| t.table.name.to_lowercase()).collect(),
            _ => HashSet::new(),
        };
        let structure = self
            .import
            .as_ref()
            .and_then(|dialog| dialog.target.as_ref())
            .and_then(|info| self.others.get(&info.table).cloned().flatten());
        let Some(dialog) = self.import.as_mut() else { return };
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin::same(20));
        let mut action = None;
        // Held from the top, so what's above a change stays put as checks come and go.
        let id = Id::unique(("ws-import", self.viewport));
        let area = Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, vec2(0.0, 56.0));
        let modal = Modal::new(id).area(area).frame(frame).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            action = match dialog.step {
                Step::File => file_step(ui, p, dialog),
                Step::Columns => columns_step(ui, p, dialog, structure.as_deref(), d, can, &taken),
                Step::Review => review_step(
                    ui,
                    p,
                    dialog,
                    structure.as_deref(),
                    d,
                    can,
                    self.session.server(),
                    environment,
                ),
                Step::Writing => writing_step(ui, p, dialog),
                Step::Refused => refused_step(ui, p, dialog),
            };
        });
        let writing = dialog.step == Step::Writing;
        if action.is_none() && modal.should_close() && !writing {
            action = Some(Action::Cancel);
        }
        match action {
            Some(Action::Cancel) => self.import = None,
            Some(Action::Choose) => {
                if let Some(path) = self.pick_import_file() {
                    if let Some(dialog) = &mut self.import {
                        dialog.path = path.clone();
                    }
                    self.read_import_file(path, ctx);
                }
            }
            Some(Action::Write) => self.start_import(structure.as_deref(), ctx),
            Some(Action::Stop) => {
                if let Some(dialog) = &self.import {
                    dialog.stop.store(true, Ordering::Relaxed);
                }
            }
            None => {}
        }
    }

    fn start_import(&mut self, structure: Option<&Structure>, ctx: &egui::Context) {
        let d = self.session.dialect();
        let Some(dialog) = &mut self.import else { return };
        let Some(load) = dialog.load(structure, d) else { return };
        // For history: the shape of what runs, not its rows.
        let file = dialog.path.file_name().map_or_else(String::new, |f| f.to_string_lossy().into_owned());
        let label = match (&dialog.target, dialog.into_new) {
            (Some(info), false) => info.label.clone(),
            _ => dialog.new_name.trim().to_owned(),
        };
        let rows = rows_phrase(load.rows.len() as u64);
        let mut sql = format!("-- {rows} from {file}, in INSERTs of 500\n");
        if let Some(create) = &load.create {
            sql.push_str(&format!("{};\n", create.trim().trim_end_matches(';')));
        }
        let columns: Vec<String> = load.columns.iter().map(|c| d.quote(c)).collect();
        sql.push_str(&format!(
            "INSERT INTO {} ({}) VALUES (…), (…), …;",
            d.qualified(&load.table),
            columns.join(", ")
        ));
        self.import_kept = Some((sql, format!("{rows} into {label}, from {file}")));
        let Some(dialog) = &mut self.import else { return };
        dialog.step = Step::Writing;
        dialog.written = 0;
        dialog.to_write = load.rows.len() as u64;
        dialog.started = Instant::now();
        dialog.stop = Arc::default();
        let (session, tx, ctx, viewport, stop) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport, dialog.stop.clone());
        self.runtime.spawn(async move {
            let progress = {
                let (tx, ctx) = (tx.clone(), ctx.clone());
                move |rows| {
                    let _ = tx.send(Msg::ImportProgress { rows });
                    ctx.request_repaint_of(viewport);
                }
            };
            let result = writing::write(&session, &load, &stop, progress).await;
            let _ = tx.send(Msg::Imported { result });
            ctx.request_repaint_of(viewport);
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Cancel,
    Choose,
    Write,
    Stop,
}

impl ImportDialog {
    /// Stops a write under way, which then keeps nothing.
    pub(super) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn reading(&self) -> Option<Reading> {
        Some(Reading {
            encoding: if self.latin { Encoding::Windows1252 } else { Encoding::Utf8 },
            separator: self.separator,
            null: self.null,
            skip: self.skip.trim().parse().ok()?,
            header: self.header,
        })
    }

    /// Where the file's columns go, first: into the table's of the same
    /// name, and a new table's types from what's in them.
    fn lay_out(&mut self, parsed: &Parsed, structure: Option<&Structure>, d: Dialect) {
        self.laid_out_for = self.parsed_for;
        self.checked_for = None;
        self.mapping = parsed
            .names
            .iter()
            .map(|name| {
                structure.and_then(|s| {
                    s.columns
                        .iter()
                        .find(|c| c.automatic != Some("generated") && import::same_name(name, &c.name))
                        .map(|c| c.name.clone())
                })
            })
            .collect();
        self.new_columns = parsed
            .names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let inferred =
                    import::infer(d, parsed.rows.iter().map(|r| r.get(i).and_then(|v| v.as_deref())));
                NewColumn { name: name.clone(), type_name: inferred.type_name, nullable: inferred.nullable }
            })
            .collect();
        self.new_id = !parsed.names.iter().any(|n| n.eq_ignore_ascii_case("id"));
        if self.new_name.is_empty() {
            self.new_name = table_name_from(&self.path);
        }
    }

    /// What the checks need, as things stand.
    fn check_input(&self, structure: Option<&Structure>, can: Can) -> CheckInput {
        let width = self.mapping.len();
        if self.into_new {
            let columns = self
                .new_columns
                .iter()
                .map(|c| {
                    Some(Dest {
                        name: c.name.clone(),
                        class: import::class(can, &c.type_name),
                        nullable: c.nullable,
                        points_at: None,
                    })
                })
                .collect();
            return CheckInput { table: None, columns, key: Vec::new(), width };
        }
        let Some(s) = structure else {
            return CheckInput { table: None, columns: vec![None; width], key: Vec::new(), width };
        };
        let columns: Vec<Option<Dest>> = self
            .mapping
            .iter()
            .map(|to| {
                let def = s.columns.iter().find(|c| Some(&c.name) == to.as_ref())?;
                let points_at = s
                    .foreign_keys
                    .iter()
                    .find(|k| k.columns.len() == 1 && k.columns[0] == def.name)
                    .map(|k| (k.target.clone(), k.target_columns[0].clone()));
                Some(Dest {
                    name: def.name.clone(),
                    class: import::class(can, &def.type_name),
                    nullable: def.nullable,
                    points_at,
                })
            })
            .collect();
        let table = self.target.as_ref().map(|t| t.table.clone());
        CheckInput { table, key: conflict_key(s, &self.mapping), columns, width }
    }

    /// Rows whose key is there already, once checked.
    fn there(&self) -> usize {
        match &self.checked {
            Some(Ok(checked)) => checked.there,
            _ => 0,
        }
    }

    /// The rows that go in: all, or all but those with problems.
    fn chosen_rows(&self, parsed: &Parsed, checked: &Checked) -> Vec<usize> {
        (0..parsed.rows.len()).filter(|i| !(self.leave_out && checked.problems.contains(i))).collect()
    }

    /// What to write, once the columns are checked.
    fn load(&self, structure: Option<&Structure>, d: Dialect) -> Option<Load> {
        let Some(Ok(parsed)) = &self.parsed else { return None };
        let Some(Ok(checked)) = &self.checked else { return None };
        let rows = self.chosen_rows(parsed, checked);
        let take = |columns: &[usize]| -> Vec<(u64, Vec<Option<String>>)> {
            rows.iter()
                .map(|&i| {
                    let row = &parsed.rows[i];
                    (parsed.row_number(i), columns.iter().map(|&c| row.get(c).cloned().flatten()).collect())
                })
                .collect()
        };
        if self.into_new {
            let name = self.new_name.trim().to_owned();
            let table = TableRef { schema: None, name, is_view: false };
            let all: Vec<usize> = (0..self.new_columns.len()).collect();
            return Some(Load {
                create: Some(create_table(d, &table, self.new_id, &self.new_columns)),
                table,
                columns: self.new_columns.iter().map(|c| c.name.trim().to_owned()).collect(),
                key: Vec::new(),
                conflict: Conflict::Stop,
                rows: take(&all),
            });
        }
        let info = self.target.as_ref()?;
        let mapped: Vec<usize> = (0..self.mapping.len()).filter(|&i| self.mapping[i].is_some()).collect();
        Some(Load {
            table: info.table.clone(),
            create: None,
            columns: mapped.iter().filter_map(|&i| self.mapping[i].clone()).collect(),
            key: structure.map(|s| conflict_key(s, &self.mapping)).unwrap_or_default(),
            conflict: self.conflict,
            rows: take(&mapped),
        })
    }
}

/// Reads the file as `reading` says.
fn parse(file: &FileRead, reading: Reading) -> Parsed {
    let text = import::decode(&file.bytes, reading.encoding);
    let mut records = import::records(&text, reading.separator, reading.null, reading.skip);
    let width = records.iter().map(Vec::len).max().unwrap_or(0);
    let names = if reading.header && !records.is_empty() {
        let first = records.remove(0);
        (0..first.len().max(width))
            .map(|i| {
                first
                    .get(i)
                    .cloned()
                    .flatten()
                    .map(|n| n.trim().to_owned())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format!("column{}", i + 1))
            })
            .collect()
    } else {
        (1..=width).map(|i| format!("column{i}")).collect()
    };
    let first = reading.skip as u64 + if reading.header { 2 } else { 1 };
    Parsed { names, rows: records, first }
}

/// A table's name from a file's: `october-signups.csv` gives `october_signups`.
fn table_name_from(path: &Path) -> String {
    let stem = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().to_lowercase());
    let name: String = stem.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    let name = name.trim_matches('_').to_owned();
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("imported_{name}")
    } else {
        name
    }
}

/// Whether the database gives a column its value when a row leaves it out:
/// an identity, auto increment or generated column, or an INTEGER PRIMARY
/// KEY where that's the rowid.
fn fills_itself(c: &ColumnDef, can: Can) -> bool {
    matches!(c.automatic, Some("identity" | "auto increment" | "generated"))
        || (can.rowid_keys && c.primary_key && c.type_name.eq_ignore_ascii_case("INTEGER"))
}

/// The CREATE TABLE for a new table: an id column first, when asked for.
fn create_table(d: Dialect, table: &TableRef, id: bool, columns: &[NewColumn]) -> String {
    let mut lines = Vec::new();
    if id {
        lines.push(d.identity_column("id"));
    }
    for c in columns {
        let not_null = if c.nullable { "" } else { " NOT NULL" };
        lines.push(format!("{} {}{not_null}", d.quote(c.name.trim()), c.type_name));
    }
    format!("CREATE TABLE {} (\n  {}\n)", d.qualified(table), lines.join(",\n  "))
}

/// The table's key a row already there is found by: its primary key, or a
/// unique one, whose columns all come from the file.
fn conflict_key(s: &Structure, mapping: &[Option<String>]) -> Vec<String> {
    use crate::db::structure::IndexKind;
    let mapped = |c: &String| mapping.iter().flatten().any(|m| m == c);
    let primary: Vec<String> = s.columns.iter().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
    if !primary.is_empty() && primary.iter().all(mapped) {
        return primary;
    }
    s.indexes
        .iter()
        .filter(|i| {
            i.unique && i.kind != IndexKind::PrimaryKey && i.condition.is_none() && !i.covers.is_empty()
        })
        .find(|i| i.covers.iter().all(mapped) && i.plain_columns().is_some())
        .map(|i| i.covers.clone())
        .unwrap_or_default()
}

/// What the checks are run on.
#[derive(Clone)]
struct CheckInput {
    /// The table the rows go into; `None` for a new one.
    table: Option<TableRef>,
    /// For each of the file's columns, where it goes, if anywhere.
    columns: Vec<Option<Dest>>,
    /// The table's columns a row already there is found by.
    key: Vec<String>,
    width: usize,
}

/// What changing makes the checks run again.
fn check_key(input: &CheckInput, conflict: Conflict) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    input.table.hash(&mut h);
    input.key.hash(&mut h);
    conflict.hash(&mut h);
    for c in &input.columns {
        match c {
            Some(c) => (&c.name, format!("{:?}", c.class), c.nullable, &c.points_at).hash(&mut h),
            None => 0.hash(&mut h),
        }
    }
    h.finish()
}

/// Every row against every column, before anything is written: values that
/// can't be the column's type, empty values it can't take, values its foreign
/// key points at that aren't there, and keys there already or twice.
async fn check(
    reader: &ReadOnly,
    parsed: &Parsed,
    input: &CheckInput,
    conflict: Conflict,
) -> Result<Checked, String> {
    let n = |i: usize| parsed.row_number(i);
    let mut problems = BTreeSet::new();
    let mut general = Vec::new();
    let ragged: Vec<usize> =
        (0..parsed.rows.len()).filter(|&i| parsed.rows[i].len() != input.width).collect();
    if !ragged.is_empty() {
        let rows: Vec<String> =
            ragged.iter().take(EXAMPLES).map(|&i| format!("row {}", thousands(n(i)))).collect();
        general.push(format!(
            "{} {} as many fields as the first: {}",
            rows_phrase(ragged.len() as u64),
            if ragged.len() == 1 { "hasn't" } else { "haven't" },
            examples(&rows, ragged.len())
        ));
        problems.extend(&ragged);
    }
    let mut verdicts = Vec::new();
    for (col, into) in input.columns.iter().enumerate() {
        let Some(into) = into else {
            verdicts.push(Verdict::Out);
            continue;
        };
        let value = |i: usize| parsed.rows[i].get(col).and_then(|v| v.as_deref());
        let mut said = Vec::new();
        let mut bad_rows: BTreeSet<usize> = BTreeSet::new();
        // Values that can't be its type, by why.
        let mut misfits: Vec<(Misfit, Vec<usize>)> = Vec::new();
        for i in 0..parsed.rows.len() {
            if let Some(why) = value(i).and_then(|v| import::misfit(&into.class, v)) {
                match misfits.iter_mut().find(|(w, _)| *w == why) {
                    Some((_, rows)) => rows.push(i),
                    None => misfits.push((why, vec![i])),
                }
            }
        }
        for (why, rows) in &misfits {
            let shown: Vec<String> = rows
                .iter()
                .take(EXAMPLES)
                .map(|&i| format!("row {} {}", thousands(n(i)), short(value(i).unwrap_or_default())))
                .collect();
            said.push(format!(
                "{} {}: {}",
                rows_phrase(rows.len() as u64),
                why.phrase(rows.len()),
                examples(&shown, rows.len())
            ));
            bad_rows.extend(rows);
        }
        let empty: Vec<usize> = (0..parsed.rows.len()).filter(|&i| value(i).is_none()).collect();
        if !into.nullable && !empty.is_empty() {
            let shown: Vec<String> =
                empty.iter().take(EXAMPLES).map(|&i| format!("row {}", thousands(n(i)))).collect();
            said.push(format!(
                "{} {} empty, which {} can't be: {}",
                rows_phrase(empty.len() as u64),
                if empty.len() == 1 { "is" } else { "are" },
                into.name,
                examples(&shown, empty.len())
            ));
            bad_rows.extend(&empty);
        }
        // The values its foreign key points at, looked up.
        if let Some((target, target_column)) = &into.points_at {
            let mut asked: HashMap<String, Vec<usize>> = HashMap::new();
            for i in (0..parsed.rows.len()).filter(|i| !bad_rows.contains(i)) {
                if let Some(v) = value(i) {
                    asked.entry(import::canonical(&into.class, v)).or_default().push(i);
                }
            }
            let tuples: Vec<Vec<String>> = asked.keys().map(|v| vec![v.clone()]).collect();
            let found = writing::present(reader, target, std::slice::from_ref(target_column), &tuples)
                .await
                .map_err(|f| format!("Couldn't look in {}: {}", target.name, f.message))?;
            let mut missing: Vec<(&String, &Vec<usize>)> =
                asked.iter().filter(|(v, _)| !found.contains(&vec![(*v).clone()])).collect();
            missing.sort_by_key(|(_, rows)| std::cmp::Reverse(rows.len()));
            if !missing.is_empty() {
                let count: usize = missing.iter().map(|(_, rows)| rows.len()).sum();
                let values: Vec<String> =
                    missing.iter().take(EXAMPLES).map(|(v, _)| format!("'{}'", short(v))).collect();
                said.push(if missing.len() == 1 {
                    format!(
                        "{} {} {}, which {} doesn't",
                        rows_phrase(count as u64),
                        if count == 1 { "has" } else { "have" },
                        values[0],
                        target.name
                    )
                } else {
                    format!(
                        "{} {} values {} doesn't: {}",
                        rows_phrase(count as u64),
                        if count == 1 { "has" } else { "have" },
                        target.name,
                        examples(&values, missing.len())
                    )
                });
                for (_, rows) in missing {
                    bad_rows.extend(rows);
                }
            }
        }
        problems.extend(&bad_rows);
        verdicts.push(if said.is_empty() {
            if into.nullable && !empty.is_empty() {
                Verdict::Fine(format!("✓ {} empty, so NULL", thousands(empty.len() as u64)))
            } else {
                Verdict::Fine("✓".into())
            }
        } else {
            Verdict::Problem(said.join("; "))
        });
    }
    // The key: twice in the file, or there already.
    let mut there = 0;
    let key_columns: Vec<usize> = input
        .key
        .iter()
        .filter_map(|k| input.columns.iter().position(|c| c.as_ref().is_some_and(|c| &c.name == k)))
        .collect();
    if let Some(table) = &input.table
        && !input.key.is_empty()
        && key_columns.len() == input.key.len()
    {
        let classes: Vec<&Class> =
            key_columns.iter().filter_map(|&c| input.columns[c].as_ref().map(|i| &i.class)).collect();
        let tuple = |i: usize| -> Option<Vec<String>> {
            key_columns
                .iter()
                .zip(&classes)
                .map(|(&c, class)| {
                    parsed.rows[i].get(c).cloned().flatten().map(|v| import::canonical(class, &v))
                })
                .collect()
        };
        let mut seen: HashMap<Vec<String>, usize> = HashMap::new();
        let mut twice = Vec::new();
        let mut rows_of: HashMap<Vec<String>, usize> = HashMap::new();
        for i in (0..parsed.rows.len()).filter(|i| !problems.contains(i)) {
            let Some(t) = tuple(i) else { continue };
            if seen.contains_key(&t) {
                twice.push(i);
            } else {
                seen.insert(t.clone(), i);
                rows_of.insert(t, i);
            }
        }
        let tuples: Vec<Vec<String>> = seen.keys().cloned().collect();
        let found = writing::present(reader, table, &input.key, &tuples)
            .await
            .map_err(|f| format!("Couldn't look in {}: {}", table.name, f.message))?;
        let mut already: Vec<usize> = found.iter().filter_map(|t| rows_of.get(t).copied()).collect();
        already.sort_unstable();
        there = already.len();
        let names = input.key.join(", ");
        let mut said = Vec::new();
        let mut fine = true;
        if !twice.is_empty() {
            let shown: Vec<String> =
                twice.iter().take(EXAMPLES).map(|&i| format!("row {}", thousands(n(i)))).collect();
            said.push(format!(
                "{} {} a {names} an earlier row has: {}",
                rows_phrase(twice.len() as u64),
                if twice.len() == 1 { "repeats" } else { "repeat" },
                examples(&shown, twice.len())
            ));
            problems.extend(&twice);
            fine = false;
        }
        if there > 0 {
            let what = format!(
                "{} {} there already",
                thousands(there as u64),
                if there == 1 { "is" } else { "are" }
            );
            match conflict {
                Conflict::Stop => {
                    let shown: Vec<String> =
                        already.iter().take(EXAMPLES).map(|&i| format!("row {}", thousands(n(i)))).collect();
                    said.push(format!("{what}: {}", examples(&shown, there)));
                    problems.extend(&already);
                    fine = false;
                }
                Conflict::Skip => {
                    said.push(format!("{what}, and {} skipped", if there == 1 { "is" } else { "are" }))
                }
                Conflict::Update => {
                    said.push(format!("{what}, and {} updated", if there == 1 { "is" } else { "are" }))
                }
            }
        }
        let first = key_columns[0];
        let verdict = &mut verdicts[first];
        let text = if said.is_empty() { "unique, none there yet".to_owned() } else { said.join("; ") };
        *verdict = match std::mem::replace(verdict, Verdict::Out) {
            Verdict::Problem(before) => Verdict::Problem(format!("{before}; {text}")),
            _ if !fine => Verdict::Problem(text),
            Verdict::Fine(before) => Verdict::Fine(format!("{before} {text}")),
            Verdict::Out => Verdict::Out,
        };
    }
    Ok(Checked { verdicts, general, problems, there })
}

fn rows_phrase(n: u64) -> String {
    if n == 1 { "1 row".to_owned() } else { format!("{} rows", thousands(n)) }
}

/// The first few, and how many more.
fn examples(shown: &[String], all: usize) -> String {
    let mut text = shown.join(", ");
    if all > shown.len() {
        text.push_str(&format!(" and {} more", thousands((all - shown.len()) as u64)));
    }
    text
}

fn short(value: &str) -> String {
    match value.char_indices().nth(24) {
        Some((at, _)) => format!("{}…", &value[..at]),
        None => value.to_owned(),
    }
}

/// "1 · The file › 2 · Columns › 3 · Review", the step it's on in bold.
fn steps(ui: &mut Ui, p: &Palette, on: usize) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, name) in ["1 · The file", "2 · Columns", "3 · Review"].iter().enumerate() {
            if i > 0 {
                ui.label(RichText::new("›").font(sans(12.5)).color(p.faint));
            }
            let text = RichText::new(*name).font(if i + 1 == on { semibold(12.5) } else { sans(12.5) });
            ui.label(text.color(if i + 1 == on { p.fg } else { p.muted }));
        }
    });
}

/// A step's title, the connection's tag after it on Staging and Prod (a
/// banner on the review said "This is a Prod connection" until 2026-12-11).
fn title(ui: &mut Ui, p: &Palette, text: &str, environment: Environment) {
    widgets::dialog_title(ui, p, text, Some(environment).filter(|e| e.is_guarded()));
}

fn into_label(dialog: &ImportDialog) -> String {
    match (&dialog.target, dialog.into_new) {
        (Some(info), false) => info.label.clone(),
        _ => match dialog.new_name.trim() {
            "" => "a new table".to_owned(),
            name => name.to_owned(),
        },
    }
}

fn file_step(ui: &mut Ui, p: &Palette, dialog: &mut ImportDialog) -> Option<Action> {
    let mut action = None;
    title(
        ui,
        p,
        &format!("Import into {}", dialog.target.as_ref().map_or("a new table", |t| t.label.as_str())),
        dialog.environment,
    );
    steps(ui, p, 1);
    ui.horizontal(|ui| {
        let path = crate::model::abbreviate_home(&dialog.path.to_string_lossy());
        let choose = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let clicked = widgets::button(ui, p, Kind::Outline, "Choose…", true).clicked();
            Frame::new()
                .fill(p.panel)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(7)
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(path).font(mono(12.0)).color(p.fg)).truncate());
                    });
                });
            clicked
        });
        if choose.inner {
            action = Some(Action::Choose);
        }
    });
    let file = match &dialog.file {
        None => {
            reading_note(ui, p, "Reading the file…");
            None
        }
        Some(Err(why)) => {
            widgets::banner(ui, (p.err, p.err_tint), why, None);
            None
        }
        Some(Ok(file)) => Some(file.clone()),
    };
    let mut ready = false;
    if let Some(file) = &file {
        if file.utf16 {
            widgets::banner(
                ui,
                (p.err, p.err_tint),
                "This file is UTF-16, which can't be read here.",
                Some("Save it as CSV UTF-8 and choose it again."),
            );
        } else {
            let parsed = dialog.parsed.as_ref().and_then(|p| p.as_ref().ok()).cloned();
            let encoding = if file.utf8 {
                "UTF-8"
            } else if dialog.latin {
                "Windows-1252, as asked"
            } else {
                "not UTF-8"
            };
            let separated = match dialog.separator {
                Separator::Comma => "separated by commas",
                Separator::Tab => "separated by tabs",
                Separator::Semicolon => "separated by semicolons",
            };
            let found = match &parsed {
                Some(parsed) => format!(
                    "{} · {} · {encoding} · {separated}",
                    rows_phrase(parsed.rows.len() as u64),
                    plural(parsed.names.len(), "column")
                ),
                None => format!("{encoding} · {separated}"),
            };
            ui.label(RichText::new(found).font(sans(12.5)).color(p.muted));
            let garbled = !file.utf8 && !dialog.latin;
            if garbled {
                let (fg, bg) = p.env(Environment::Staging);
                Frame::new().fill(bg).corner_radius(7).inner_margin(Margin { left: 11, right: 6, top: 6, bottom: 6 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let read = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let read = widgets::button(ui, p, Kind::Outline, "Read as Windows-1252", true).clicked();
                            let text = "This file isn't UTF-8, so some letters can't be read. Excel saves CSV this way \
                                        unless it's asked for CSV UTF-8.";
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.add(egui::Label::new(RichText::new(text).font(sans(12.5)).color(fg)).wrap());
                            });
                            read
                        });
                        if read.inner {
                            dialog.latin = true;
                        }
                    });
                });
            }
            reading_fields(ui, p, dialog);
            widgets::caps(ui, p, "The first rows, as read");
            match &parsed {
                Some(parsed) => preview(ui, p, parsed),
                None => reading_note(ui, p, "Reading…"),
            }
            ready = !garbled && parsed.as_ref().is_some_and(|p| !p.rows.is_empty() && !p.names.is_empty());
        }
    }
    ui.add_space(4.0);
    widgets::button_row(ui, |ui| {
        if widgets::button(ui, p, Kind::Primary, "Next", ready).clicked() {
            dialog.step = Step::Columns;
        }
        if widgets::button(ui, p, Kind::Ghost, "Cancel", true).clicked() {
            action = Some(Action::Cancel);
        }
    });
    action
}

fn reading_note(ui: &mut Ui, p: &Palette, text: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(12.0).color(p.accent));
        ui.label(RichText::new(text).font(sans(12.5)).color(p.muted));
    });
}

/// How the file is read: its separator, what's NULL, lines to skip, the header.
fn reading_fields(ui: &mut Ui, p: &Palette, dialog: &mut ImportDialog) {
    ui.horizontal(|ui| {
        widgets::field_label(ui, p, "Separator");
        dropdown(
            ui,
            p,
            "import-separator",
            "Separator",
            &mut dialog.separator,
            &Separator::ALL,
            Separator::name,
            110.0,
        );
        ui.add_space(10.0);
        widgets::field_label(ui, p, "NULL is");
        dropdown(ui, p, "import-null", "NULL is", &mut dialog.null, &NullIs::ALL, NullIs::name, 130.0);
        ui.add_space(10.0);
        let label = widgets::field_label(ui, p, "Lines to skip");
        ui.allocate_ui(vec2(48.0, 30.0), |ui| {
            let invalid = dialog.skip.trim().parse::<usize>().is_err();
            widgets::input(
                ui,
                p,
                &mut dialog.skip,
                InputOpts { invalid, labelled_by: Some(label.id), ..Default::default() },
            );
        });
    });
    ui.checkbox(&mut dialog.header, RichText::new("First row names the columns").font(sans(13.0)));
}

#[allow(clippy::too_many_arguments)]
fn dropdown<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    salt: &str,
    label: &str,
    value: &mut T,
    choices: &[T],
    name: fn(T) -> &'static str,
    width: f32,
) {
    let chosen = ComboBox::from_id_salt(salt)
        .icon(widgets::dropdown_chevron(p.muted))
        .selected_text(RichText::new(name(*value)).font(sans(12.5)))
        .width(width)
        .show_ui(ui, |ui| {
            for choice in choices {
                ui.selectable_value(value, *choice, RichText::new(name(*choice)).font(sans(12.5)));
            }
        });
    let label = label.to_owned();
    ui.ctx().accesskit_node_builder(chosen.response.id, |node| node.set_label(label));
}

/// The first rows as read, in a small table; NULL as the grid shows it.
fn preview(ui: &mut Ui, p: &Palette, parsed: &Parsed) {
    Frame::new()
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(7)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::horizontal().id_salt("import-preview").show(ui, |ui| {
                Grid::new("import-preview-grid").spacing(vec2(18.0, 6.0)).show(ui, |ui| {
                    for name in &parsed.names {
                        ui.label(RichText::new(short(name)).font(semibold(12.0)).color(p.muted));
                    }
                    ui.end_row();
                    for row in parsed.rows.iter().take(PREVIEW_ROWS) {
                        for i in 0..parsed.names.len() {
                            match row.get(i).cloned().flatten() {
                                Some(v) => ui.label(RichText::new(short(&v)).font(sans(12.5)).color(p.fg)),
                                None => {
                                    ui.label(RichText::new("NULL").font(mono(11.0)).italics().color(p.faint))
                                }
                            };
                        }
                        ui.end_row();
                    }
                });
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn columns_step(
    ui: &mut Ui,
    p: &Palette,
    dialog: &mut ImportDialog,
    structure: Option<&Structure>,
    d: Dialect,
    can: Can,
    taken: &HashSet<String>,
) -> Option<Action> {
    let action = None;
    let label = into_label(dialog);
    title(
        ui,
        p,
        &if dialog.into_new { "Import into a new table".to_owned() } else { format!("Import into {label}") },
        dialog.environment,
    );
    steps(ui, p, 2);
    if let Some(info) = dialog.target.clone() {
        ui.horizontal(|ui| {
            if ui.radio(!dialog.into_new, RichText::new(&info.label).font(sans(13.0))).clicked() {
                dialog.into_new = false;
            }
            ui.add_space(12.0);
            if ui.radio(dialog.into_new, RichText::new("A new table").font(sans(13.0))).clicked() {
                dialog.into_new = true;
            }
        });
    }
    let Some(Ok(parsed)) = dialog.parsed.clone() else { return Some(Action::Cancel) };
    let mut blockers: Vec<String> = Vec::new();
    if dialog.into_new {
        new_table_fields(ui, p, dialog, d, taken, &mut blockers);
    } else {
        let Some(s) = structure else {
            reading_note(ui, p, &format!("Reading {label}…"));
            return cancel_only(ui, p);
        };
        mapping_table(ui, p, dialog, &parsed, s);
        // What the file leaves out.
        let mapped: HashSet<&String> = dialog.mapping.iter().flatten().collect();
        let mut filled = Vec::new();
        for c in s.columns.iter().filter(|c| !mapped.contains(&c.name)) {
            if fills_itself(c, can) {
                filled.push(format!("{}, which the database fills in", c.name));
            } else if c.default.is_some() {
                filled.push(format!("{}, which gets its default", c.name));
            } else if c.nullable {
                filled.push(format!("{}, left NULL", c.name));
            } else {
                blockers.push(format!("{} isn't in the file, and can't be NULL.", c.name));
            }
        }
        if !filled.is_empty() {
            let text = format!("Not in the file: {}.", super::table_menu::list(&filled));
            ui.add(egui::Label::new(RichText::new(text).font(sans(12.5)).color(p.muted)).wrap());
        }
        let key = conflict_key(s, &dialog.mapping);
        if !key.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("A row whose {} is already there", key.join(", ")))
                        .font(sans(13.0))
                        .color(p.fg),
                );
                ui.push_id("import-conflict", |ui| {
                    widgets::segmented(
                        ui,
                        p,
                        &mut dialog.conflict,
                        &[
                            (Conflict::Stop, "Stops it"),
                            (Conflict::Skip, "Is skipped"),
                            (Conflict::Update, "Updates it"),
                        ],
                    );
                });
            });
        }
    }
    for blocker in &blockers {
        ui.label(RichText::new(blocker).font(sans(12.5)).color(p.err));
    }
    let checked = match &dialog.checked {
        Some(Ok(checked)) => Some(checked.clone()),
        Some(Err(why)) => {
            widgets::banner(ui, (p.err, p.err_tint), why, None);
            None
        }
        None => None,
    };
    if let Some(checked) = &checked {
        for line in &checked.general {
            ui.add(egui::Label::new(RichText::new(line).font(sans(12.5)).color(p.err)).wrap());
        }
        if !checked.problems.is_empty() {
            let n = checked.problems.len() as u64;
            let text = format!("Leave out the {} with problems", rows_phrase(n));
            ui.checkbox(&mut dialog.leave_out, RichText::new(text).font(sans(13.0)));
        }
    }
    ui.add_space(4.0);
    let ready = blockers.is_empty()
        && checked.as_ref().is_some_and(|c| {
            (c.problems.is_empty() || dialog.leave_out) && !dialog.chosen_rows(&parsed, c).is_empty()
        })
        && (dialog.into_new || dialog.mapping.iter().any(Option::is_some));
    let note = match &checked {
        None if blockers.is_empty() => "Checking every row…".to_owned(),
        None => String::new(),
        Some(c) if !c.problems.is_empty() && !dialog.leave_out => {
            "Every row can go in, or the ones with problems left out".to_owned()
        }
        Some(c) => format!("{} to import", rows_phrase(dialog.chosen_rows(&parsed, c).len() as u64)),
    };
    widgets::button_row(ui, |ui| {
        if widgets::button(ui, p, Kind::Primary, "Next", ready).clicked() {
            dialog.step = Step::Review;
        }
        if widgets::button(ui, p, Kind::Ghost, "Back", true).clicked() {
            dialog.step = Step::File;
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.label(RichText::new(note).font(sans(12.0)).color(p.muted));
        });
    });
    action
}

fn cancel_only(ui: &mut Ui, p: &Palette) -> Option<Action> {
    let mut action = None;
    widgets::button_row(ui, |ui| {
        if widgets::button(ui, p, Kind::Ghost, "Cancel", true).clicked() {
            action = Some(Action::Cancel);
        }
    });
    action
}

/// Each of the file's columns, where it goes, its type and what every row
/// holds for it.
fn mapping_table(ui: &mut Ui, p: &Palette, dialog: &mut ImportDialog, parsed: &Parsed, s: &Structure) {
    let verdicts: Vec<Verdict> = match &dialog.checked {
        Some(Ok(checked)) => checked.verdicts.clone(),
        _ => Vec::new(),
    };
    let choices: Vec<&str> =
        s.columns.iter().filter(|c| c.automatic != Some("generated")).map(|c| c.name.as_str()).collect();
    ScrollArea::vertical().id_salt("import-mapping").max_height(300.0).show(ui, |ui| {
        Grid::new("import-mapping-grid").spacing(vec2(12.0, 6.0)).min_col_width(0.0).show(ui, |ui| {
            for head in ["IN THE FILE", "", "GOES INTO", "TYPE", "EVERY ROW"] {
                ui.label(RichText::new(head).font(semibold(10.0)).color(p.faint));
            }
            ui.end_row();
            for (i, name) in parsed.names.iter().enumerate() {
                ui.label(RichText::new(short(name)).font(sans(13.0)).color(p.fg));
                ui.label(RichText::new("→").font(sans(12.0)).color(p.faint));
                let current = dialog.mapping[i].clone();
                let shown = current.clone().unwrap_or_else(|| "Leave out".to_owned());
                let picked = ComboBox::from_id_salt(("import-into", i))
                    .icon(widgets::dropdown_chevron(p.muted))
                    .selected_text(RichText::new(short(&shown)).font(sans(12.5)))
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        let mut picked = None;
                        if ui.selectable_label(current.is_none(), "Leave out").clicked() {
                            picked = Some(None);
                        }
                        for c in &choices {
                            if ui.selectable_label(current.as_deref() == Some(c), *c).clicked() {
                                picked = Some(Some((*c).to_owned()));
                            }
                        }
                        picked
                    });
                let label = format!("{name} goes into");
                ui.ctx().accesskit_node_builder(picked.response.id, |node| node.set_label(label));
                if let Some(to) = picked.inner.flatten() {
                    // A column takes one of the file's at most.
                    if let Some(to) = &to {
                        for other in dialog.mapping.iter_mut() {
                            if other.as_ref() == Some(to) {
                                *other = None;
                            }
                        }
                    }
                    dialog.mapping[i] = to;
                }
                let type_name = dialog.mapping[i]
                    .as_ref()
                    .and_then(|to| s.columns.iter().find(|c| &c.name == to))
                    .map_or(String::new(), |c| c.type_name.clone());
                ui.label(RichText::new(short(&type_name)).font(mono(11.5)).color(p.muted));
                verdict(ui, p, verdicts.get(i), dialog.mapping[i].is_none());
                ui.end_row();
            }
        });
    });
}

/// What every row holds for a column: ✓, its problems, or not imported.
fn verdict(ui: &mut Ui, p: &Palette, verdict: Option<&Verdict>, out: bool) {
    let (text, color) = match verdict {
        _ if out => ("not imported".to_owned(), p.muted),
        Some(Verdict::Fine(text)) => (text.clone(), p.ok),
        Some(Verdict::Problem(text)) => (text.clone(), p.err),
        Some(Verdict::Out) => ("not imported".to_owned(), p.muted),
        None => ("Checking…".to_owned(), p.faint),
    };
    ui.allocate_ui(vec2(250.0, 18.0), |ui| {
        ui.set_width(250.0);
        ui.add(egui::Label::new(RichText::new(text).font(sans(12.5)).color(color)).wrap());
    });
}

/// A new table's name, its id, and each column's name, type and NULL.
fn new_table_fields(
    ui: &mut Ui,
    p: &Palette,
    dialog: &mut ImportDialog,
    d: Dialect,
    taken: &HashSet<String>,
    blockers: &mut Vec<String>,
) {
    ui.horizontal(|ui| {
        let label = widgets::field_label(ui, p, "Name");
        ui.allocate_ui(vec2(220.0, 30.0), |ui| {
            widgets::input(
                ui,
                p,
                &mut dialog.new_name,
                InputOpts { labelled_by: Some(label.id), ..Default::default() },
            );
        });
        ui.add_space(12.0);
        ui.checkbox(
            &mut dialog.new_id,
            RichText::new("Add an id column as its primary key").font(sans(13.0)),
        );
    });
    let name = dialog.new_name.trim().to_lowercase();
    if name.is_empty() {
        blockers.push("The new table needs a name.".into());
    } else if taken.contains(&name) {
        blockers.push(format!("{} is taken.", dialog.new_name.trim()));
    }
    let verdicts: Vec<Verdict> = match &dialog.checked {
        Some(Ok(checked)) => checked.verdicts.clone(),
        _ => Vec::new(),
    };
    let mut seen: HashSet<String> = HashSet::new();
    if dialog.new_id {
        seen.insert("id".into());
    }
    ScrollArea::vertical().id_salt("import-new").max_height(300.0).show(ui, |ui| {
        Grid::new("import-new-grid").spacing(vec2(12.0, 6.0)).show(ui, |ui| {
            for head in ["COLUMN", "TYPE, FROM WHAT'S IN IT", "", "EVERY ROW"] {
                ui.label(RichText::new(head).font(semibold(10.0)).color(p.faint));
            }
            ui.end_row();
            for (i, column) in dialog.new_columns.iter_mut().enumerate() {
                ui.allocate_ui(vec2(150.0, 30.0), |ui| {
                    let id = ui.make_persistent_id(("import-new-name", i));
                    widgets::input(ui, p, &mut column.name, InputOpts { id: Some(id), ..Default::default() });
                    let label = format!("Column {} name", i + 1);
                    ui.ctx().accesskit_node_builder(id, |node| node.set_label(label));
                });
                let mut choices: Vec<String> = d.import_types().iter().map(|t| (*t).to_owned()).collect();
                if !choices.contains(&column.type_name) {
                    choices.insert(0, column.type_name.clone());
                }
                let picked = ComboBox::from_id_salt(("import-type", i))
                    .icon(widgets::dropdown_chevron(p.muted))
                    .selected_text(RichText::new(&column.type_name).font(mono(12.0)))
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for choice in &choices {
                            ui.selectable_value(
                                &mut column.type_name,
                                choice.clone(),
                                RichText::new(choice).font(mono(12.0)),
                            );
                        }
                    });
                let label = format!("{} type", column.name);
                ui.ctx().accesskit_node_builder(picked.response.id, |node| node.set_label(label));
                ui.checkbox(&mut column.nullable, RichText::new("NULL").font(mono(11.0)));
                verdict(ui, p, verdicts.get(i), false);
                ui.end_row();
                let name = column.name.trim().to_lowercase();
                if name.is_empty() {
                    blockers.push(format!("Column {} needs a name.", i + 1));
                } else if !seen.insert(name) {
                    blockers.push(format!("Two columns are named {}.", column.name.trim()));
                }
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn review_step(
    ui: &mut Ui,
    p: &Palette,
    dialog: &mut ImportDialog,
    structure: Option<&Structure>,
    d: Dialect,
    can: Can,
    server: &str,
    environment: Environment,
) -> Option<Action> {
    let mut action = None;
    let Some(load) = dialog.load(structure, d) else {
        dialog.step = Step::Columns;
        return None;
    };
    let rows = load.rows.len() as u64;
    let label = into_label(dialog);
    title(ui, p, &format!("Import {} into {label}?", rows_phrase(rows)), dialog.environment);
    steps(ui, p, 3);
    let left_out = match (&dialog.checked, dialog.leave_out) {
        (Some(Ok(c)), true) if !c.problems.is_empty() => {
            format!(", leaving out {} with problems", thousands(c.problems.len() as u64))
        }
        _ => String::new(),
    };
    let new = if load.create.is_some() { "a new table, " } else { "" };
    let mut text = format!("Adds {} to {new}{label}{left_out}.", rows_phrase(rows));
    if !load.key.is_empty() {
        let key = load.key.join(", ");
        text.push_str(&match load.conflict {
            Conflict::Stop => format!(" A row whose {key} is already there stops it."),
            Conflict::Skip => format!(" A row whose {key} is already there is skipped."),
            Conflict::Update => format!(" A row whose {key} is already there updates it."),
        });
    }
    ui.add(egui::Label::new(RichText::new(text).font(sans(13.0)).color(p.fg)).wrap());
    widgets::caps(ui, p, "What runs, in one transaction");
    let mut sql = String::new();
    if let Some(create) = &load.create {
        sql.push_str(create);
        sql.push_str(";\n");
    }
    let first: Vec<(u64, Vec<Option<String>>)> = load.rows.iter().take(2).cloned().collect();
    sql.push_str(&writing::insert_sql(d, &load, &first));
    sql.push(';');
    if load.rows.len() > first.len() {
        let inserts = load.rows.len().div_ceil(BATCH);
        sql.push_str(&format!(
            "\n-- and {} more, in {} of up to {BATCH} rows",
            rows_phrase((load.rows.len() - first.len()) as u64),
            plural(inserts, "INSERT")
        ));
    }
    Frame::new()
        .fill(p.panel)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(7)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::both().id_salt("import-sql").max_height(180.0).show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(sql).font(mono(11.5)).color(p.fg))
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            });
        });
    let (mark, color, foot) = if !can.roll_back_schema_changes && load.create.is_some() {
        (
            "!",
            p.err,
            format!(
                "If the database refuses a row, or you stop it, no rows are kept; the new table stays, as {server} can't take back a CREATE TABLE."
            ),
        )
    } else {
        ("✓", p.ok, "If the database refuses a row, or you stop it, nothing is kept.".to_owned())
    };
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(mark).font(semibold(12.0)).color(color));
        ui.add(egui::Label::new(RichText::new(foot).font(sans(12.0)).color(p.muted)).wrap());
    });
    ui.add_space(4.0);
    widgets::button_row(ui, |ui| {
        let kind = if environment.is_guarded() { Kind::Danger } else { Kind::Primary };
        if widgets::button(ui, p, kind, &format!("Import {}", rows_phrase(rows)), rows > 0).clicked() {
            action = Some(Action::Write);
        }
        if widgets::button(ui, p, Kind::Ghost, "Back", true).clicked() {
            dialog.step = Step::Columns;
        }
    });
    action
}

fn writing_step(ui: &mut Ui, p: &Palette, dialog: &mut ImportDialog) -> Option<Action> {
    let mut action = None;
    title(ui, p, "Importing…", dialog.environment);
    let label = into_label(dialog);
    ui.label(
        RichText::new(format!("Dest {label}. Nothing is kept until the last row is in."))
            .font(sans(13.0))
            .color(p.muted),
    );
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), egui::Sense::hover());
    ui.painter().rect_filled(bar, 3, p.border);
    let done = if dialog.to_write == 0 {
        0.0
    } else {
        (dialog.written as f32 / dialog.to_write as f32).clamp(0.0, 1.0)
    };
    ui.painter().rect_filled(
        egui::Rect::from_min_size(bar.min, vec2(bar.width() * done, bar.height())),
        3,
        p.accent,
    );
    let secs = dialog.started.elapsed().as_secs_f32();
    ui.label(
        RichText::new(format!(
            "{} of {} · {secs:.1} s",
            thousands(dialog.written),
            rows_phrase(dialog.to_write)
        ))
        .font(sans(12.5))
        .color(p.fg),
    );
    ui.ctx().request_repaint_after(Duration::from_millis(100));
    widgets::button_row(ui, |ui| {
        let stopping = dialog.stop.load(Ordering::Relaxed);
        if widgets::button(ui, p, Kind::Outline, if stopping { "Stopping…" } else { "Stop" }, !stopping)
            .clicked()
        {
            action = Some(Action::Stop);
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.label(RichText::new("Stop takes it all back.").font(sans(12.0)).color(p.muted));
        });
    });
    action
}

fn refused_step(ui: &mut Ui, p: &Palette, dialog: &mut ImportDialog) -> Option<Action> {
    let mut action = None;
    title(ui, p, "Import stopped", dialog.environment);
    if let Some(why) = &dialog.refused {
        widgets::banner(ui, (p.err, p.err_tint), why, None);
    }
    widgets::button_row(ui, |ui| {
        if widgets::button(ui, p, Kind::Outline, "Close", true).clicked() {
            action = Some(Action::Cancel);
        }
        if widgets::button(ui, p, Kind::Ghost, "Back to the columns", true).clicked() {
            dialog.step = Step::Columns;
            dialog.refused = None;
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_table_is_named_after_the_file() {
        assert_eq!(table_name_from(Path::new("/x/October Signups.csv")), "october_signups");
        assert_eq!(table_name_from(Path::new("/x/2026-sales.csv")), "imported_2026_sales");
        assert_eq!(table_name_from(Path::new("/x/---.csv")), "imported_");
    }

    #[test]
    fn only_what_the_database_fills_in_is_left_to_it() {
        let column = |type_name: &str, primary_key: bool, automatic| ColumnDef {
            name: "id".into(),
            type_name: type_name.into(),
            nullable: false,
            primary_key,
            default: None,
            automatic,
            comment: None,
        };
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            let can = Can::of(d);
            assert!(fills_itself(&column("bigint", true, Some("identity")), can));
            assert!(!fills_itself(&column("text", true, None), can));
            // SQLite's INTEGER PRIMARY KEY is its rowid.
            assert_eq!(fills_itself(&column("INTEGER", true, None), can), d == Dialect::Sqlite, "{d:?}");
        }
    }

    #[test]
    fn a_new_table_s_create_table_has_its_id_first() {
        let columns = vec![
            NewColumn { name: "email".into(), type_name: "text".into(), nullable: false },
            NewColumn { name: "mrr".into(), type_name: "numeric".into(), nullable: true },
        ];
        let t = TableRef { schema: None, name: "signups".into(), is_view: false };
        assert_eq!(
            create_table(Dialect::Postgres, &t, true, &columns),
            "CREATE TABLE \"signups\" (\n  \"id\" bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,\n  \"email\" text NOT NULL,\n  \"mrr\" numeric\n)"
        );
        assert!(
            create_table(Dialect::Mysql, &t, false, &columns)
                .starts_with("CREATE TABLE `signups` (\n  `email` text NOT NULL")
        );
        // Each database's own numbering for the id.
        assert!(
            create_table(Dialect::Mysql, &t, true, &columns).starts_with(
                "CREATE TABLE `signups` (\n  `id` BIGINT AUTO_INCREMENT PRIMARY KEY,\n  `email`"
            )
        );
        assert!(
            create_table(Dialect::Sqlite, &t, true, &columns)
                .starts_with("CREATE TABLE \"signups\" (\n  \"id\" INTEGER PRIMARY KEY,\n  \"email\"")
        );
    }
}
