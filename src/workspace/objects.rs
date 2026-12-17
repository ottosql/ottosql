//! Functions, procedures and sequences (WS-1, proposal 24, decided
//! 2026-11-04): their rows in the tables list, and a read-only tab each, laid
//! out as Structure is. A routine's arguments, what it returns and the rest on
//! the left; a sequence's values; and the definition on the right, in the DDL
//! panel's place and look. Changing one, or calling it, happens in a SQL tab.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Color32, CursorIcon, FontId, Frame, Galley, Layout, Margin, Panel, Rect, RichText, ScrollArea,
    Sense, Stroke, TextFormat, Ui, WidgetInfo, pos2, vec2,
};

use super::structure::{caps, heading};
use super::{Loadable, Msg, Tab, TabId, Workspace, empty, query_mut};
use crate::db::Failure;
use crate::db::browse::{Dialect, TableRef};
use crate::db::routines::{self, Call, Kind, Object, Returns, Routine, Sequence};
use crate::editor;
use crate::fonts;
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, Icon, Kind as ButtonKind};

/// The definition panel at its narrowest: its title's start, and the two icons.
const NARROWEST: f32 = 14.0 + 32.0 + 6.0 + 32.0 + 10.0;
/// How much of the tab the definition panel takes when the tab opens.
const DEFINITION_SHARE: f32 = 0.6;
/// Room either side of a list's text.
const PAD: f32 = 10.0;

/// What a function, procedure or sequence was read as.
pub(super) enum Detail {
    Routine(Routine),
    Sequence(Sequence),
}

/// A function's, procedure's or sequence's tab.
pub(super) struct ObjectTab {
    pub generation: u64,
    pub object: Object,
    /// "price_with_tax", "mrr_of(bigint)"
    pub title: String,
    pub detail: Loadable<Detail>,
    ddl_hidden: bool,
    /// The sections folded, by title.
    folded: HashSet<&'static str>,
    /// The definition, coloured and laid out, until it, the font or the theme changes.
    laid_out: Option<(String, FontId, bool, Arc<Galley>)>,
}

impl ObjectTab {
    /// Puts the definition away, or brings it back.
    pub fn flip_ddl(&mut self) {
        self.ddl_hidden = !self.ddl_hidden;
    }

    pub fn ddl_shown(&self) -> bool {
        !self.ddl_hidden
    }

    /// "Definition", or a sequence's "DDL".
    pub fn ddl_name(&self) -> &'static str {
        if self.object.kind == Kind::Sequence { "DDL" } else { "Definition" }
    }

    /// The status bar's line: "price_with_tax · function · 2 arguments".
    pub fn summary(&self) -> String {
        let kind = self.object.kind.noun();
        match &self.detail {
            Loadable::Ready(Detail::Routine(r)) => {
                let args = match r.args.len() {
                    0 => "no arguments".to_owned(),
                    1 => "1 argument".to_owned(),
                    n => format!("{n} arguments"),
                };
                format!("{} · {kind} · {args}", self.title)
            }
            _ => format!("{} · {kind}", self.title),
        }
    }
}

/// What a menu item on an object in the list asks for, once it's been read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Then {
    /// Open in SQL tab.
    Sql,
    /// Call in SQL tab.
    Call,
}

/// What the tab asks of the workspace.
enum Ask {
    Sql(String),
    Call(Call),
    Copied(usize),
    Table(TableRef),
}

fn object_mut(tabs: &mut [Tab], generation: u64) -> Option<&mut ObjectTab> {
    tabs.iter_mut().find_map(|tab| match tab {
        Tab::Object(o) if o.generation == generation => Some(o),
        _ => None,
    })
}

/// Reads an object for its tab, or for a menu item.
async fn read(session: &crate::db::Session, object: &Object) -> Result<Detail, Failure> {
    match object.kind {
        Kind::Sequence => routines::sequence(session, object).await.map(Detail::Sequence),
        _ => routines::routine(session, object).await.map(Detail::Routine),
    }
}

impl Workspace {
    /// Reads the connection's functions, procedures and sequences for the list.
    pub(super) fn load_objects(&self, ctx: &egui::Context) {
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let _ = tx.send(Msg::Objects(routines::list(&session).await));
            ctx.request_repaint_of(viewport);
        });
    }

    /// Brings the object's tab forward, opening one if it has none.
    pub(super) fn open_object(&mut self, object: Object, ctx: &egui::Context) {
        let id = self.object_tab(object, ctx);
        self.activate(id);
    }

    /// The object's tab, opened if it has none.
    pub(super) fn object_tab(&mut self, object: Object, ctx: &egui::Context) -> TabId {
        let open = self.tabs.iter().find_map(|tab| match tab {
            Tab::Object(o) if o.object == object => Some(o.generation),
            _ => None,
        });
        if let Some(generation) = open {
            return TabId::Object(generation);
        }
        let generation = super::next_tab_key();
        self.read_object(generation, &object, ctx);
        self.tabs.push(Tab::Object(ObjectTab {
            generation,
            title: format!("{}{}", object.name, object.overload.as_deref().unwrap_or_default()),
            object,
            detail: Loadable::Loading,
            ddl_hidden: false,
            folded: HashSet::new(),
            laid_out: None,
        }));
        TabId::Object(generation)
    }

    /// Opens the function a trigger runs, from Structure: as the list has it, so it's the
    /// same tab; one from an extension isn't listed, and opens all the same.
    pub(super) fn open_trigger_function(&mut self, function: Object, ctx: &egui::Context) {
        let listed = match &self.objects {
            Loadable::Ready(objects) => objects.iter().find(|o| o.oid == function.oid).cloned(),
            _ => None,
        };
        self.open_object(listed.unwrap_or(function), ctx);
    }

    fn read_object(&self, generation: u64, object: &Object, ctx: &egui::Context) {
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        let object = object.clone();
        self.runtime.spawn(async move {
            let result = read(&session, &object).await;
            let _ = tx.send(Msg::ObjectRead { generation, result });
            ctx.request_repaint_of(viewport);
        });
    }

    /// Reads an object's tab again, for Refresh.
    pub(super) fn refresh_object(&mut self, generation: u64, ctx: &egui::Context) {
        let Some(tab) = object_mut(&mut self.tabs, generation) else { return };
        let object = tab.object.clone();
        tab.detail = Loadable::Loading;
        tab.laid_out = None;
        self.read_object(generation, &object, ctx);
        self.notify(format!("Refreshed {}", object.title()));
    }

    pub(super) fn object_read(&mut self, generation: u64, result: Result<Detail, Failure>) {
        if let Some(tab) = object_mut(&mut self.tabs, generation) {
            tab.detail = match result {
                Ok(detail) => Loadable::Ready(detail),
                Err(f) => Loadable::Failed(f),
            };
            tab.laid_out = None;
        }
    }

    /// Open in SQL tab or Call in SQL tab, from the list: the object is read first.
    pub(super) fn object_menu(&mut self, object: Object, then: Then, ctx: &egui::Context) {
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let result = read(&session, &object).await;
            let _ = tx.send(Msg::ObjectFor { object, then, result });
            ctx.request_repaint_of(viewport);
        });
    }

    pub(super) fn object_for(
        &mut self,
        object: Object,
        then: Then,
        result: Result<Detail, Failure>,
        ctx: &egui::Context,
    ) {
        let detail = match result {
            Ok(detail) => detail,
            Err(f) => {
                self.notify(format!("Couldn't read {}: {}", object.title(), f.message));
                return;
            }
        };
        match (then, detail) {
            (Then::Sql, Detail::Sequence(s)) => self.open_sql_tab(s.ddl, None, ctx),
            (Then::Sql, Detail::Routine(r)) => match r.open_sql {
                Some(sql) => self.open_sql_tab(sql, None, ctx),
                None => self.notify(format!("This account can't see the definition of {}", object.title())),
            },
            (Then::Call, Detail::Routine(r)) => match r.call {
                Some(call) => self.open_sql_tab(call.sql, call.first, ctx),
                None => self.notify(NOT_CALLED),
            },
            (Then::Call, Detail::Sequence(_)) => {}
        }
    }

    /// A new SQL tab with `sql` in it, not run, `select` (bytes) selected to type over.
    pub(super) fn open_sql_tab(&mut self, sql: String, select: Option<Range<usize>>, ctx: &egui::Context) {
        self.new_query(ctx);
        if let Some(query) = query_mut(&mut self.tabs, self.queries_opened) {
            query.editor.text = sql;
            match select {
                Some(range) => query.editor.select(range),
                None => query.editor.place_cursor(0),
            }
        }
    }

    /// A function's, procedure's or sequence's tab.
    pub(super) fn object_view(&mut self, generation: u64, ui: &mut Ui, p: &Palette) {
        let dialect = self.session.dialect();
        let Some(tab) = object_mut(&mut self.tabs, generation) else {
            self.active = None;
            return;
        };
        let mut asks = Vec::new();
        Panel::top(("object-strip", generation))
            .resizable(false)
            .frame(Frame::new().fill(p.surface).inner_margin(Margin::symmetric(12, 7)))
            .show(ui, |ui| strip(ui, p, tab, &mut asks));
        match &tab.detail {
            Loadable::Loading => empty(ui, p, &format!("Reading {}…", tab.title)),
            Loadable::Failed(f) => {
                Frame::new().inner_margin(Margin::same(20)).show(ui, |ui| {
                    widgets::banner(ui, (p.err, p.err_tint), &f.message, f.hint.as_deref());
                });
            }
            Loadable::Ready(_) => {
                // Its edge only sizes it, as the DDL panel's does: what egui would do to `shown` is dropped.
                let width = ui.available_width();
                let mut shown = !tab.ddl_hidden;
                Panel::right(("object-ddl", generation))
                    .resizable(true)
                    // The definition is what's read here: 60% of the tab at first,
                    // the details 40% (asked for 2026-12-14; 45%, as a table's DDL
                    // panel, before).
                    .default_size((width * DEFINITION_SHARE).max(300.0))
                    .size_range(NARROWEST..=(width - 300.0).max(260.0))
                    .drag_to_open(false)
                    .frame(Frame::new().fill(p.panel))
                    .show_collapsible(ui, &mut shown, |ui| {
                        definition(ui, p, tab, dialect, generation, &mut asks)
                    });
                ScrollArea::both().id_salt(("object-lists", generation)).auto_shrink([false; 2]).show(
                    ui,
                    |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        Frame::new().inner_margin(Margin { left: 6, right: 10, top: 4, bottom: 18 }).show(
                            ui,
                            |ui| {
                                lists(ui, p, tab, &mut asks);
                            },
                        );
                    },
                );
            }
        }
        for ask in asks {
            match ask {
                Ask::Sql(sql) => self.open_sql_tab(sql, None, ui.ctx()),
                Ask::Call(call) => self.open_sql_tab(call.sql, call.first, ui.ctx()),
                Ask::Copied(lines) => {
                    let what =
                        if self.active_object_kind() == Some(Kind::Sequence) { "DDL" } else { "definition" };
                    self.notify(format!("Copied the {what} · {}", super::plural(lines, "line")))
                }
                Ask::Table(table) => self.open_structure_of(&table, ui.ctx()),
            }
        }
    }

    fn active_object_kind(&self) -> Option<Kind> {
        let Some(TabId::Object(generation)) = self.active else { return None };
        self.tabs.iter().find_map(|tab| match tab {
            Tab::Object(o) if o.generation == generation => Some(o.object.kind),
            _ => None,
        })
    }
}

const NOT_CALLED: &str = "A trigger's function runs from its triggers; it can't be called";

/// What it is, and at the right end Edit and Call (a function's or procedure's,
/// each writing in a new SQL tab) and the definition's button.
fn strip(ui: &mut Ui, p: &Palette, tab: &mut ObjectTab, asks: &mut Vec<Ask>) {
    let facts = facts(tab);
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.label(RichText::new(facts).font(sans(12.0)).color(p.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let shown = tab.ddl_shown();
            let what = if tab.object.kind == Kind::Sequence { "DDL" } else { "definition" };
            let label = format!("{} {what}", if shown { "Hide" } else { "Show" });
            let key = widgets::shortcut_label(ui.ctx(), &super::DDL_PANEL);
            if widgets::panel_button(ui, p, shown, &label)
                .on_hover_ui(widgets::key_tip(p, &label, &key, None))
                .clicked()
            {
                tab.flip_ddl();
            }
            if tab.object.kind != Kind::Sequence {
                let (call, edit) = match &tab.detail {
                    Loadable::Ready(Detail::Routine(r)) => (Some(r.call.clone()), Some(r.open_sql.clone())),
                    _ => (None, None),
                };
                let enabled = call.as_ref().is_some_and(Option::is_some);
                let button = widgets::button(ui, p, ButtonKind::Outline, "Call", enabled);
                let button = if call.as_ref().is_some_and(Option::is_none) {
                    button.on_disabled_hover_text(NOT_CALLED)
                } else {
                    button.on_hover_text("Writes a call to it in a new SQL tab, not run")
                };
                if button.clicked()
                    && let Some(Some(call)) = call
                {
                    asks.push(Ask::Call(call));
                }
                // Beside Call, which it was apart from, as Open in SQL tab in the
                // definition's header, until 2026-12-11.
                let enabled = edit.as_ref().is_some_and(Option::is_some);
                let button = widgets::button(ui, p, ButtonKind::Outline, "Edit", enabled);
                let button = if edit.as_ref().is_some_and(Option::is_none) {
                    button.on_disabled_hover_text("This account may not see its definition")
                } else {
                    button.on_hover_text("Writes its definition in a new SQL tab, to change and run")
                };
                if button.clicked()
                    && let Some(Some(sql)) = edit
                {
                    asks.push(Ask::Sql(sql));
                }
            }
        });
    });
}

/// "function · sql · returns numeric · immutable", "sequence · bigint · next 1,042".
fn facts(tab: &ObjectTab) -> String {
    let kind = tab.object.kind.noun();
    match &tab.detail {
        Loadable::Ready(Detail::Routine(r)) => {
            let returns = match &r.returns {
                Returns::Nothing => None,
                Returns::Type(t) => Some(format!("returns {t}")),
                Returns::Table(_) => Some("returns a table".to_owned()),
            };
            [Some(kind.to_owned()), r.language.clone(), returns, r.volatility.clone()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        }
        Loadable::Ready(Detail::Sequence(s)) => {
            let next = s.next.map(|n| format!("next {}", crate::grid::thousands(n.max(0) as u64)));
            [Some(kind.to_owned()), Some(s.type_name.clone()), next]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        }
        _ => kind.to_owned(),
    }
}

/// The definition, as the DDL panel shows a table's: its title and where it
/// comes from, Copy (and a sequence's Open in SQL tab; a function's or
/// procedure's is Edit, in the strip), and the SQL with line numbers.
fn definition(
    ui: &mut Ui,
    p: &Palette,
    tab: &mut ObjectTab,
    dialect: Dialect,
    salt: u64,
    asks: &mut Vec<Ask>,
) {
    let (text, source, open) = match &tab.detail {
        Loadable::Ready(Detail::Routine(r)) => (r.definition.clone(), r.source, r.open_sql.clone()),
        Loadable::Ready(Detail::Sequence(s)) => (Some(s.ddl.clone()), s.source, Some(s.ddl.clone())),
        _ => return,
    };
    let label = tab.ddl_name();
    // As tall as the strip above it, as a table's DDL header is: 7-point margins
    // round the 32-point buttons (8 until 2026-12-11, 53 points and a line).
    // Drawn as the DDL panel's header is (structure.rs, `ddl_pane`): change both
    // together, as their tests check (the_ddl_header_is_as_tall_as_the_strip,
    // the_definition_header_is_as_tall_as_the_strip).
    Frame::new().inner_margin(Margin { left: 14, right: 10, top: 7, bottom: 7 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let can = text.is_some();
                if tab.object.kind == Kind::Sequence
                    && ui
                        .add_enabled_ui(can, |ui| widgets::icon_button(ui, p, Icon::Open, "Open in SQL tab"))
                        .inner
                        .on_hover_text("Open in a new SQL tab")
                        .clicked()
                    && let Some(open) = &open
                {
                    asks.push(Ask::Sql(open.clone()));
                }
                if ui
                    .add_enabled_ui(can, |ui| widgets::icon_button(ui, p, Icon::Copy, "Copy"))
                    .inner
                    .on_hover_text("Copy")
                    .clicked()
                    && let Some(text) = &text
                {
                    ui.ctx().copy_text(text.clone());
                    asks.push(Ask::Copied(text.lines().count()));
                }
                if ui.available_width() - 8.0 < 16.0 {
                    return;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let room = ui.available_width() - 8.0;
                    let title = caps(ui, label, p.faint, room);
                    let (rect, response) = ui.allocate_exact_size(title.size(), Sense::hover());
                    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, label));
                    ui.painter().galley(rect.min, title, p.faint);
                    let room = ui.available_width() - 16.0;
                    if room >= 16.0 {
                        ui.add_space(8.0);
                        // As big as what the strip says of it, "function · sql · …".
                        let shown = widgets::one_line(ui, source, sans(12.0), p.muted, room);
                        let (rect, response) = ui.allocate_exact_size(shown.size(), Sense::hover());
                        response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, source));
                        ui.painter().galley(rect.min, shown, p.muted);
                    }
                });
            });
        });
    });
    // The line right under the header, as the strip's is under it, and the
    // definition right under the line.
    ui.add_space(1.0 - ui.spacing().item_spacing.y);
    let line = ui.max_rect();
    ui.painter().hline(line.x_range(), ui.cursor().top() - 0.5, Stroke::new(1.0, p.border));
    let Some(text) = text else {
        Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
            ui.label(
                RichText::new("This account may not see its definition.").font(sans(12.5)).color(p.muted),
            );
        });
        return;
    };
    let look = fonts::look(ui.ctx());
    let dark = ui.visuals().dark_mode;
    let galley = match &tab.laid_out {
        Some((laid, font, was_dark, galley))
            if *laid == text && *font == look.editor && *was_dark == dark =>
        {
            galley.clone()
        }
        _ => {
            let galley = ui.painter().layout_job(editor::highlight(&text, p, dialect, &look.editor));
            tab.laid_out = Some((text.clone(), look.editor.clone(), dark, galley.clone()));
            galley
        }
    };
    ScrollArea::both().id_salt(("object-ddl-scroll", salt)).auto_shrink([false; 2]).show(ui, |ui| {
        let digits = text.lines().count().max(1).to_string();
        let gutter = ui.painter().layout_no_wrap(digits, look.gutter.clone(), p.faint).size().x + 26.0;
        let size = vec2((gutter + galley.size().x + 24.0).max(ui.available_width()), galley.size().y + 22.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        // Code, not a label: egui gives a label's name as its value, which is the SQL here.
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Code, true, label));
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_value(text.clone()));
        let origin = pos2(rect.left() + gutter, rect.top() + 10.0);
        let painter = ui.painter().clone();
        for (i, row) in galley.rows.iter().enumerate() {
            let r = row.rect().translate(origin.to_vec2());
            let number = painter.layout_no_wrap((i + 1).to_string(), look.gutter.clone(), p.faint);
            let at = pos2(origin.x - 14.0 - number.size().x, r.center().y - number.size().y / 2.0);
            painter.galley(at, number, p.faint);
        }
        painter.galley(origin, galley, p.fg);
    });
}

/// The fonts of the lists, as Structure's: the data table's, and SQL in the editor's.
struct Fonts {
    text: FontId,
    sql: FontId,
    number: FontId,
    row: f32,
}

/// A cell of a list.
enum Cell {
    /// The # column.
    Number(usize),
    Text(String),
    /// SQL: a type, a default.
    Sql(String),
    /// IN, OUT…, as a small badge.
    Mode(&'static str),
    Quiet(String),
    /// Text, then a link to a table, then more text: "customers_touch on customers".
    Link(String, String, TableRef, String),
}

/// What the tab lists: a routine's arguments, what it returns and the rest; a sequence's values.
fn lists(ui: &mut Ui, p: &Palette, tab: &mut ObjectTab, asks: &mut Vec<Ask>) {
    let look = fonts::look(ui.ctx());
    let size = look.cell.size;
    let f = Fonts {
        text: look.cell.clone(),
        sql: FontId::new(size - 0.5, look.editor.family.clone()),
        number: FontId::new(size - 2.0, look.number.family.clone()),
        row: look.row_height,
    };
    let mut toggle = None;
    let mut section = |ui: &mut Ui, title: &'static str, first: bool, folded: &HashSet<&'static str>| {
        let folded = folded.contains(title);
        let (response, _) = heading(ui, p, title, false, folded, false, first, None, 0);
        if response.clicked() {
            toggle = Some(title);
        }
        !folded
    };
    match &tab.detail {
        Loadable::Ready(Detail::Routine(r)) => {
            if section(ui, "Arguments", true, &tab.folded) {
                if r.args.is_empty() {
                    table(ui, p, &f, &[], vec![vec![Cell::Quiet("None".into())]], asks);
                } else {
                    let rows = r
                        .args
                        .iter()
                        .enumerate()
                        .map(|(i, a)| {
                            let name = if a.name.is_empty() {
                                Cell::Quiet("unnamed".into())
                            } else {
                                Cell::Text(a.name.clone())
                            };
                            let default = a.default.clone().map_or(Cell::Quiet("—".into()), Cell::Sql);
                            vec![
                                Cell::Number(i + 1),
                                name,
                                Cell::Sql(a.type_name.clone()),
                                Cell::Mode(a.mode),
                                default,
                            ]
                        })
                        .collect();
                    table(ui, p, &f, &["#", "Name", "Type", "Mode", "Default"], rows, asks);
                }
            }
            match &r.returns {
                Returns::Nothing => {}
                Returns::Type(t) => {
                    if section(ui, "Returns", false, &tab.folded) {
                        table(ui, p, &f, &[], vec![vec![Cell::Sql(t.clone())]], asks);
                    }
                }
                Returns::Table(columns) => {
                    if section(ui, "Returns", false, &tab.folded) {
                        let rows = columns
                            .iter()
                            .enumerate()
                            .map(|(i, (n, t))| {
                                vec![Cell::Number(i + 1), Cell::Text(n.clone()), Cell::Sql(t.clone())]
                            })
                            .collect();
                        table(ui, p, &f, &["#", "Name", "Type"], rows, asks);
                    }
                }
            }
            if section(ui, "Details", false, &tab.folded) {
                let mut rows: Vec<Vec<Cell>> = r
                    .facts
                    .iter()
                    .map(|(k, v)| vec![Cell::Quiet((*k).to_owned()), Cell::Text(v.clone())])
                    .collect();
                for (i, t) in r.used_by.iter().enumerate() {
                    let key = if i == 0 { "Used by" } else { "" };
                    rows.push(vec![
                        Cell::Quiet(key.into()),
                        Cell::Link(
                            format!("{} on ", t.name),
                            t.label.clone(),
                            t.table.clone(),
                            String::new(),
                        ),
                    ]);
                }
                table(ui, p, &f, &[], rows, asks);
            }
        }
        Loadable::Ready(Detail::Sequence(s)) if section(ui, "Sequence", true, &tab.folded) => {
            // Numbers in the SQL font, as the grid puts them in its digits.
            let mut rows: Vec<Vec<Cell>> = s
                .facts
                .iter()
                .map(|(k, v)| {
                    let value = if v.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
                        Cell::Sql(v.clone())
                    } else {
                        Cell::Text(v.clone())
                    };
                    vec![Cell::Quiet((*k).to_owned()), value]
                })
                .collect();
            for (i, u) in s.used_by.iter().enumerate() {
                let key = if i == 0 { "Used by" } else { "" };
                rows.push(vec![
                    Cell::Quiet(key.into()),
                    Cell::Link(
                        String::new(),
                        u.label.clone(),
                        u.table.clone(),
                        format!(" · its default, {}", u.default),
                    ),
                ]);
            }
            table(ui, p, &f, &[], rows, asks);
        }
        _ => {}
    }
    if let Some(title) = toggle
        && !tab.folded.remove(title)
    {
        tab.folded.insert(title);
    }
}

/// A list drawn as Structure's are: a header over rows the data table's
/// height, each column as wide as its widest, the last taking the rest.
fn table(ui: &mut Ui, p: &Palette, f: &Fonts, headers: &[&str], rows: Vec<Vec<Cell>>, asks: &mut Vec<Ask>) {
    let width = ui.available_width();
    let columns = rows.iter().map(Vec::len).chain([headers.len()]).max().unwrap_or(0);
    let painter = ui.painter().clone();
    let laid = |cell: &Cell| -> Option<Arc<Galley>> {
        match cell {
            Cell::Number(n) => Some(painter.layout_no_wrap(n.to_string(), f.number.clone(), p.faint)),
            Cell::Text(t) => Some(painter.layout_no_wrap(t.clone(), f.text.clone(), p.fg)),
            Cell::Sql(t) => Some(painter.layout_no_wrap(t.clone(), f.sql.clone(), p.muted)),
            Cell::Quiet(t) => Some(painter.layout_no_wrap(t.clone(), f.text.clone(), p.muted)),
            Cell::Mode(m) => Some(painter.layout_no_wrap((*m).to_owned(), mono(9.5), p.muted)),
            Cell::Link(..) => None,
        }
    };
    // Each column as wide as its widest, but the last, which takes the rest and wraps.
    let mut widths = vec![0.0_f32; columns];
    for (i, h) in headers.iter().enumerate() {
        widths[i] = ui.painter().layout_no_wrap((*h).to_owned(), sans(12.0), p.muted).size().x;
    }
    for row in &rows {
        for (i, cell) in row.iter().enumerate().take(columns.saturating_sub(1)) {
            let w = match cell {
                Cell::Mode(_) => laid(cell).map_or(0.0, |g| g.size().x + 10.0),
                _ => laid(cell).map_or(0.0, |g| g.size().x),
            };
            widths[i] = widths[i].max(w);
        }
    }
    // A key's column is at least so wide, so values line up from list to list.
    if headers.is_empty() && columns == 2 {
        widths[0] = widths[0].max(130.0);
    }
    let mut lefts = Vec::with_capacity(columns);
    let mut x = 0.0;
    for w in &widths {
        lefts.push(x);
        x += w + 2.0 * PAD;
    }
    let left = ui.cursor().left();
    if !headers.is_empty() {
        let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
        for (i, h) in headers.iter().enumerate() {
            let g = ui.painter().layout_no_wrap((*h).to_owned(), sans(12.0), p.muted);
            ui.painter().galley(pos2(left + lefts[i] + PAD, rect.center().y - g.size().y / 2.0), g, p.muted);
        }
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border_strong));
    }
    for row in rows {
        // The last cell wraps in what's left; its rows decide the row's height.
        let last_left = lefts.get(row.len().saturating_sub(1)).copied().unwrap_or(0.0);
        let room = (width - last_left - 2.0 * PAD).max(40.0);
        let last = match row.last() {
            Some(Cell::Text(t)) => Some(wrapped(ui, t, f.text.clone(), p.fg, room)),
            Some(Cell::Sql(t)) => Some(wrapped(ui, t, f.sql.clone(), p.muted, room)),
            _ => None,
        };
        let height = last.as_ref().map_or(f.row, |g| (g.size().y + 12.0).max(f.row));
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        if response.hovered() {
            ui.painter().rect_filled(rect, 0, p.hov);
        }
        let n = row.len();
        for (i, cell) in row.into_iter().enumerate() {
            let x = left + lefts[i] + PAD;
            let top = rect.top();
            let center = |g: &Galley| pos2(x, top + (f.row - g.size().y) / 2.0);
            if i == n - 1
                && let Some(g) = &last
            {
                let y = if g.rows.len() > 1 { top + 6.0 } else { top + (f.row - g.size().y) / 2.0 };
                ui.painter().galley(pos2(x, y), g.clone(), p.fg);
                continue;
            }
            match &cell {
                Cell::Mode(_) => {
                    let g = laid(&cell).unwrap();
                    let badge =
                        Rect::from_min_size(pos2(x, top + f.row / 2.0 - 8.0), vec2(g.size().x + 10.0, 16.0));
                    ui.painter().rect_filled(badge, 4, p.hov);
                    ui.painter().galley(badge.center() - g.size() / 2.0, g, p.muted);
                }
                Cell::Link(before, label, table, after) => {
                    let mut at = x;
                    let y = top + f.row / 2.0;
                    if !before.is_empty() {
                        let g = ui.painter().layout_no_wrap(before.clone(), f.text.clone(), p.fg);
                        let w = g.size().x;
                        ui.painter().galley(pos2(at, y - g.size().y / 2.0), g, p.fg);
                        at += w;
                    }
                    let g = ui.painter().layout_no_wrap(label.clone(), f.text.clone(), p.drv_my);
                    let area = Rect::from_min_size(pos2(at, y - g.size().y / 2.0), g.size());
                    let link =
                        ui.interact(area.expand(2.0), response.id.with(("link", label)), Sense::click());
                    link.widget_info(|| WidgetInfo::labeled(egui::Role::Link, true, label));
                    if link.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        ui.painter().hline(area.x_range(), area.bottom(), Stroke::new(1.0, p.drv_my));
                    }
                    if link.clicked() {
                        asks.push(Ask::Table(table.clone()));
                    }
                    ui.painter().galley(area.min, g, p.drv_my);
                    if !after.is_empty() {
                        let room = rect.right() - area.right() - PAD;
                        let g = widgets::one_line(ui, after, f.text.clone(), p.muted, room);
                        ui.painter().galley(pos2(area.right(), y - g.size().y / 2.0), g, p.muted);
                    }
                }
                _ => {
                    if let Some(g) = laid(&cell) {
                        let color = match cell {
                            Cell::Text(_) => p.fg,
                            Cell::Number(_) => p.faint,
                            _ => p.muted,
                        };
                        let pos = center(&g);
                        ui.painter().galley(pos, g, color);
                    }
                }
            }
        }
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
    }
}

fn wrapped(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job =
        LayoutJob::single_section(text.to_owned(), TextFormat { font_id: font, color, ..Default::default() });
    job.wrap = TextWrapping { max_width: width, ..Default::default() };
    ui.painter().layout_job(job)
}

/// A function, procedure or sequence in the tables list: its name, and its
/// argument types after it, faint, where they tell it apart.
/// A function, procedure or sequence in the list, as `name`: bare while the
/// list shows one schema at a time (WS-18).
pub(super) fn object_row(
    ui: &mut Ui,
    p: &Palette,
    object: &Object,
    name: &str,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let title = format!("{name}{}", object.overload.as_deref().unwrap_or_default());
    response.widget_info(|| WidgetInfo::selected(egui::Role::ListBoxOption, true, selected, &title));
    let painter = ui.painter();
    if selected || response.hovered() {
        painter.rect_filled(rect, 0, p.hov);
    }
    if selected {
        painter.rect_filled(Rect::from_min_size(rect.min, vec2(2.0, rect.height())), 0, p.accent);
    }
    let (icon, color) = match object.kind {
        Kind::Function => (Icon::Function, p.kind_code),
        Kind::Procedure => (Icon::Run, p.kind_code),
        Kind::Sequence => (Icon::Hash, p.kind_sequence),
    };
    let left = super::row_icon(painter, rect, icon, color);
    let room = rect.right() - 12.0 - left;
    let font = if selected { semibold(13.5) } else { sans(13.5) };
    let name = widgets::one_line(ui, name, font, p.fg, room);
    let at = pos2(left, rect.center().y - name.size().y / 2.0);
    let name_width = name.size().x;
    ui.painter().galley(at, name, p.fg);
    if let Some(overload) = &object.overload {
        let room = room - name_width - 4.0;
        if room > 16.0 {
            let sig = widgets::one_line(ui, overload, mono(11.5), p.faint, room);
            let y = rect.center().y - sig.size().y / 2.0 + 0.5;
            ui.painter().galley(pos2(at.x + name_width + 4.0, y), sig, p.faint);
        }
    }
    widgets::focus_ring(ui, &response, rect, 0);
    response
}
