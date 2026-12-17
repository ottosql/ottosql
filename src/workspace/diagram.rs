//! Diagram, a table tab's third view beside Data and Structure (WS-16,
//! design/diagram-screen.html, decided 2026-11-07, moved into the tab
//! 2026-11-11): a table in the middle, the tables whose foreign keys point at
//! it on the left, the tables its own keys point at on the right, each with its
//! columns and their types, and a line from each key's column to the column it
//! points at.
//!
//! Clicking a table puts it in the middle, in the same tab, fading in. ‹ and ›
//! (⌘[ and ⌘]) go back and forward, a table coming back as it was left:
//! opened, closed and scrolled; Home goes back to the tab's own table. The
//! picture scrolls as one; Reset scrolls the middle table back to the middle.
//! The middle table shows every column and the others their key
//! and the columns that link; + and − on a table show or hide the rest, and
//! beside a side's heading do it for every table on that side, the table
//! clicked staying where it is on screen. A table linked both ways is on both
//! sides; one that points at itself gets a loop. Pointing at a column, a line
//! or a table lights its links and both ends.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Color32, CornerRadius, FontId, Frame, Galley, Id, Panel, Pos2, Rect, ScrollArea, Sense, Shape, Stroke,
    StrokeKind, TextFormat, Ui, WidgetInfo, pos2, vec2,
};

use super::structure::selected;
use super::{Loadable, Msg, TabId, TableView, Workspace, empty, plural, table_mut};
use crate::db::Failure;
use crate::db::browse::{TableInfo, TableRef};
use crate::db::diagram::{Card, Neighbourhood};
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, Icon};

/// A table's width either side, and in the middle.
const SIDE_W: f32 = 236.0;
const MIDDLE_W: f32 = 268.0;
/// From the tab's edges to the tables either side.
const EDGE: f32 = 26.0;
/// The least room between columns, for the lines.
const MIN_GAP: f32 = 64.0;
/// A table's name, its rows, and the room above the first and below the last.
const HEAD: f32 = 32.0;
const ROW: f32 = 24.0;
const PAD: f32 = 3.0;
/// Between tables in a column, and above and below the tallest column.
const GAP: f32 = 14.0;
const MARGIN: f32 = 16.0;
/// The headings and buttons above the picture.
const LABELS: f32 = 40.0;
/// A new table in the middle fading in, and Reset scrolling back.
const FADE: Duration = Duration::from_millis(160);
const GLIDE: Duration = Duration::from_millis(220);
/// How long a table can take to read before the tab says it's reading.
const SAY_READING: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Side {
    Left,
    Middle,
    Right,
}

/// A step of a diagram's history: the table in the middle, the tables opened
/// or closed against how they start, and where the picture was scrolled.
struct Step {
    info: TableInfo,
    flipped: HashSet<(Side, TableRef)>,
    scroll: Option<f32>,
}

/// What the diagram asks of the workspace.
pub(super) enum Ask {
    /// Put this table, as a card names it, in the middle.
    Go(TableRef, String),
    Data(TableRef),
    Structure(TableRef),
    Copied(String),
}

/// What's on show, for tests: the middle table's columns, and each side's
/// tables with their columns, as drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiagramShown {
    pub middle: String,
    pub middle_rows: Vec<String>,
    pub left: Vec<(String, Vec<String>)>,
    pub right: Vec<(String, Vec<String>)>,
}

/// A table tab's diagram. Its first step is always the tab's own table.
pub(super) struct DiagramView {
    /// The tab's.
    generation: u64,
    steps: Vec<Step>,
    at: usize,
    /// Each table read so far, with the tables around it.
    read: HashMap<TableRef, Loadable<Arc<Neighbourhood>>>,
    /// When the table in the middle was asked for.
    asked: Option<Instant>,
    /// The middle changed and hasn't been drawn since: it's scrolled into place and faded in when it is.
    fresh: bool,
    /// When the fade began, on egui's clock.
    fade_from: Option<f64>,
    /// The scroll as last drawn, and with the middle table in the middle.
    offset: f32,
    centred: f32,
    /// Reset's glide back to the middle: from where, since when on egui's clock.
    glide: Option<(f32, f64)>,
    /// A table to keep where it is on screen, at this height in the view.
    anchor: Option<((Side, TableRef), f32)>,
    /// The middle table's top in the view, last drawn.
    middle_top: f32,
}

impl DiagramView {
    pub fn new(generation: u64, info: TableInfo) -> Self {
        Self {
            generation,
            steps: vec![Step { info, flipped: HashSet::new(), scroll: None }],
            at: 0,
            read: HashMap::new(),
            asked: None,
            fresh: true,
            fade_from: None,
            offset: 0.0,
            centred: 0.0,
            glide: None,
            anchor: None,
            middle_top: 0.0,
        }
    }

    fn step(&self) -> &Step {
        &self.steps[self.at]
    }

    /// The table in the middle.
    pub fn middle(&self) -> &TableInfo {
        &self.step().info
    }

    /// Whether the tab's own table is in the middle.
    pub fn at_home(&self) -> bool {
        self.middle().table == self.steps[0].info.table
    }

    /// Home: the tab's own table back in the middle, as going back to the
    /// first step does, so › goes forward again.
    pub fn home(&mut self) {
        if !self.at_home() {
            self.go_by(-(self.at as isize));
        }
    }

    pub fn can_go(&self, by: isize) -> bool {
        self.at.checked_add_signed(by).is_some_and(|at| at < self.steps.len())
    }

    /// Puts a table in the middle, a step after this one; any steps forward are dropped.
    pub fn go(&mut self, info: TableInfo) {
        if info.table == self.middle().table {
            return;
        }
        self.steps.truncate(self.at + 1);
        self.steps.push(Step { info, flipped: HashSet::new(), scroll: None });
        self.at += 1;
        self.moved();
    }

    /// Back (−1) or forward (1) a step. True if there was one to go to.
    pub fn go_by(&mut self, by: isize) -> bool {
        if !self.can_go(by) {
            return false;
        }
        self.at = self.at.saturating_add_signed(by);
        self.moved();
        true
    }

    fn moved(&mut self) {
        self.fresh = true;
        self.glide = None;
        self.anchor = None;
    }

    /// The table in the middle, when it still has to be read; it's marked as being read.
    pub fn wants(&mut self) -> Option<TableInfo> {
        let info = self.middle().clone();
        if self.read.contains_key(&info.table) {
            return None;
        }
        self.read.insert(info.table.clone(), Loadable::Loading);
        self.asked = Some(Instant::now());
        Some(info)
    }

    pub fn loaded(&mut self, table: TableRef, result: Result<Neighbourhood, Failure>) {
        let value = match result {
            Ok(n) => Loadable::Ready(Arc::new(n)),
            Err(f) => Loadable::Failed(f),
        };
        self.read.insert(table, value);
    }

    /// Forgets what's been read, so it's read again, scrolled where it is.
    /// One never shown is left to be read, and placed, when it is.
    pub fn refresh(&mut self) {
        if self.read.is_empty() {
            return;
        }
        self.read.clear();
        let offset = self.offset;
        self.steps[self.at].scroll = Some(offset);
        self.fresh = true;
    }

    fn shown_now(&self) -> Option<Arc<Neighbourhood>> {
        match self.read.get(&self.middle().table) {
            Some(Loadable::Ready(n)) => Some(n.clone()),
            _ => None,
        }
    }

    /// The status bar's line: "lessons · 9 columns · referenced by 4 tables · references 4 tables".
    pub fn summary(&self) -> String {
        let label = self.middle().label.clone();
        let Some(n) = self.shown_now() else { return label };
        let a = arrange(&n, self.step());
        let tables = |k: usize| if k == 0 { "no tables".to_owned() } else { plural(k, "table") };
        let to_itself = n.links.iter().any(|l| l.from == 0 && l.to == 0);
        let references = match (a.right.len(), to_itself) {
            (0, true) => "only itself".to_owned(),
            (r, true) => format!("{} and itself", tables(r)),
            (r, false) => tables(r),
        };
        format!(
            "{label} · {} · referenced by {} · references {references}",
            plural(n.cards[0].columns.len(), "column"),
            tables(a.left.len())
        )
    }

    /// What's drawn, for tests.
    pub fn shown(&self) -> Option<DiagramShown> {
        let n = self.shown_now()?;
        let a = arrange(&n, self.step());
        let rows = |placed: &Placed| -> Vec<String> {
            placed.rows.iter().map(|&i| n.cards[placed.card].columns[i].name.clone()).collect()
        };
        let side = |list: &[Placed]| list.iter().map(|t| (n.cards[t.card].label.clone(), rows(t))).collect();
        Some(DiagramShown {
            middle: n.cards[0].label.clone(),
            middle_rows: rows(&a.middle),
            left: side(&a.left),
            right: side(&a.right),
        })
    }

    pub fn ui(&mut self, ui: &mut Ui, p: &Palette) -> Vec<Ask> {
        let mut asks = Vec::new();
        let shown = self.shown_now();
        let arranged = shown.as_ref().map(|n| arrange(n, self.step()));
        let width = ui.available_width();
        let cols = columns(width);
        Panel::top(("diagram-labels", self.generation))
            .exact_size(LABELS)
            .resizable(false)
            .frame(Frame::new().fill(p.surface))
            .show(ui, |ui| self.labels(ui, p, &cols, arranged.as_ref()));
        ui.painter().rect_filled(ui.available_rect_before_wrap(), 0, p.panel);
        match (&shown, &arranged, self.read.get(&self.middle().table)) {
            (Some(n), Some(a), _) => self.stage(ui, p, n, a, &cols, &mut asks),
            (_, _, Some(Loadable::Failed(f))) => {
                let f = f.clone();
                Frame::new().inner_margin(egui::Margin::same(20)).show(ui, |ui| {
                    widgets::banner(ui, (p.err, p.err_tint), &f.message, f.hint.as_deref());
                });
            }
            _ => {
                let waited = self.asked.map_or(Duration::ZERO, |at| at.elapsed());
                if waited >= SAY_READING {
                    empty(ui, p, &format!("Reading {}…", self.middle().label));
                } else {
                    ui.ctx().request_repaint_after(SAY_READING - waited);
                }
            }
        }
        asks
    }

    /// "Referenced by" and "References" with their counts and buttons, over
    /// their columns, and ‹ ›, Home and Reset over the middle.
    fn labels(&mut self, ui: &mut Ui, p: &Palette, cols: &[(f32, f32); 3], a: Option<&Arranged>) {
        let rect = ui.max_rect();
        let y = rect.center().y;
        let left = rect.left();
        if let Some(a) = a {
            for (side, list, (x, w), what) in [
                (Side::Left, &a.left, cols[0], "Referenced by"),
                (Side::Right, &a.right, cols[2], "References"),
            ] {
                let heading = heading(ui, p, what, list.len(), w - 60.0);
                ui.painter().galley(pos2(left + x, y - heading.size().y / 2.0), heading, p.faint);
                if list.is_empty() {
                    continue;
                }
                let can_hide: Vec<&Placed> = list.iter().filter(|t| t.hides > 0).collect();
                let can_open = can_hide.iter().any(|t| !t.open);
                let can_close = can_hide.iter().any(|t| t.open);
                let where_ = if side == Side::Left { "left" } else { "right" };
                let minus = Rect::from_min_size(pos2(left + x + w - 5.0 - 22.0, y - 11.0), vec2(22.0, 22.0));
                let plus = minus.translate(vec2(-23.0, 0.0));
                let id = Id::unique(("diagram-all", self.generation, side));
                let open = plus_minus(
                    ui,
                    p,
                    plus,
                    id.with("open"),
                    true,
                    can_open,
                    &format!("Expand all on the {where_}"),
                )
                .on_hover_text("Expand all");
                let close = plus_minus(
                    ui,
                    p,
                    minus,
                    id.with("close"),
                    false,
                    can_close,
                    &format!("Collapse all on the {where_}"),
                )
                .on_hover_text("Collapse all");
                if open.clicked() || close.clicked() {
                    let opening = open.clicked();
                    let flipped = &mut self.steps[self.at].flipped;
                    for t in &can_hide {
                        let key = (side, t.table.clone());
                        if opening {
                            flipped.insert(key);
                        } else {
                            flipped.remove(&key);
                        }
                    }
                    let middle = (Side::Middle, self.middle().table.clone());
                    self.anchor = Some((middle, self.middle_top));
                }
            }
        }
        // ‹ ›, then Home and Reset, centred over the middle table.
        let centre = left + cols[1].0 + cols[1].1 / 2.0;
        let size = vec2(28.0, 28.0);
        let back = Rect::from_center_size(pos2(centre - 50.0, y), size);
        let forward = Rect::from_center_size(pos2(centre - 18.0, y), size);
        let home = Rect::from_center_size(pos2(centre + 18.0, y), size);
        let reset = Rect::from_center_size(pos2(centre + 50.0, y), size);
        let keys = |s: &egui::KeyboardShortcut| widgets::shortcut_label(ui.ctx(), s);
        let (back_key, forward_key) = (keys(&super::PREVIOUS_PAGE), keys(&super::NEXT_PAGE));
        let id = Id::unique(("diagram-nav", self.generation));
        if nav(ui, p, back, id.with("back"), Icon::Back, "Back", self.can_go(-1))
            .on_hover_ui(widgets::key_tip(p, "Back", &back_key, None))
            .clicked()
        {
            self.go_by(-1);
        }
        if nav(ui, p, forward, id.with("forward"), Icon::Forward, "Forward", self.can_go(1))
            .on_hover_ui(widgets::key_tip(p, "Forward", &forward_key, None))
            .clicked()
        {
            self.go_by(1);
        }
        if nav(ui, p, home, id.with("home"), Icon::Home, "Home", !self.at_home())
            .on_hover_text("Home")
            .clicked()
        {
            self.home();
        }
        let off_centre = (self.offset - self.centred).abs() > 4.0 && self.glide.is_none();
        if nav(ui, p, reset, id.with("reset"), Icon::Recentre, "Reset view", a.is_some() && off_centre)
            .on_hover_text("Reset view")
            .clicked()
        {
            self.glide = Some((self.offset, ui.input(|i| i.time)));
        }
    }

    /// The tables and the lines between them, scrolling as one.
    fn stage(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        n: &Neighbourhood,
        a: &Arranged,
        cols: &[(f32, f32); 3],
        asks: &mut Vec<Ask>,
    ) {
        let view = ui.available_size();
        let laid = lay_out(a, cols, view.y);
        let middle = laid.middle();
        self.centred = (middle.center().y - view.y / 2.0).clamp(0.0, (laid.height - view.y).max(0.0));

        // Where the picture is to be scrolled to this frame, if it's to be moved.
        let now = ui.input(|i| i.time);
        let since = |at: f64, length: Duration| ((now - at) as f32 / length.as_secs_f32()).clamp(0.0, 1.0);
        let mut place = None;
        if self.fresh {
            self.fresh = false;
            self.fade_from = Some(now);
            place = Some(self.step().scroll.unwrap_or(self.centred));
        }
        if let Some(((side, table), at)) = self.anchor.take()
            && let Some(rect) = laid.find(a, side, &table)
        {
            place = Some(rect.top() - at);
        }
        if let Some((from, at)) = self.glide {
            let t = since(at, GLIDE);
            let eased = 1.0 - (1.0 - t).powi(3);
            place = Some(from + (self.centred - from) * eased);
            if t >= 1.0 {
                self.glide = None;
            } else {
                ui.ctx().request_repaint();
            }
        }
        let mut area = ScrollArea::vertical().id_salt(("diagram", self.generation)).auto_shrink([false; 2]);
        if let Some(y) = place {
            area = area.vertical_scroll_offset(y.max(0.0));
        }
        let fade = self.fade_from.map_or(1.0, |at| since(at, FADE));
        if fade < 1.0 {
            ui.ctx().request_repaint();
        } else {
            self.fade_from = None;
        }
        let mut flip = None;
        let output = area.show(ui, |ui| {
            ui.multiply_opacity(fade);
            let (board, _) = ui.allocate_exact_size(vec2(view.x, laid.height), Sense::hover());
            let view_top = ui.clip_rect().top();
            let at = |r: Rect| r.translate(board.min.to_vec2());
            let cards: Vec<(Side, usize, &Placed, Rect)> = a
                .left
                .iter()
                .enumerate()
                .map(|(i, t)| (Side::Left, i, t, at(laid.left[i])))
                .chain(std::iter::once((Side::Middle, 0, &a.middle, at(middle))))
                .chain(a.right.iter().enumerate().map(|(i, t)| (Side::Right, i, t, at(laid.right[i]))))
                .collect();
            self.middle_top = at(middle).top() - view_top;

            // Each pair of columns a line joins, between the tables as placed.
            let row_y = |side: Side, slot: usize, column: &str| -> Option<(Rect, f32)> {
                let (_, _, placed, rect) = cards.iter().find(|(s, i, _, _)| *s == side && *i == slot)?;
                let row = placed.rows.iter().position(|&c| n.cards[placed.card].columns[c].name == column)?;
                Some((*rect, rect.top() + HEAD + PAD + (row as f32 + 0.5) * ROW))
            };
            let mut lines = Vec::new();
            for (index, link) in n.links.iter().enumerate() {
                let (from, to) = match (link.from, link.to) {
                    (0, 0) => ((Side::Middle, 0), (Side::Middle, 0)),
                    (0, to) => ((Side::Middle, 0), (Side::Right, a.slot(Side::Right, to))),
                    (from, _) => ((Side::Left, a.slot(Side::Left, from)), (Side::Middle, 0)),
                };
                for (c, t) in link.columns.iter().zip(&link.to_columns) {
                    let (Some((fr, fy)), Some((tr, ty))) = (row_y(from.0, from.1, c), row_y(to.0, to.1, t))
                    else {
                        continue;
                    };
                    let looped = link.from == 0 && link.to == 0;
                    let start = pos2(fr.right(), fy);
                    let end = if looped { pos2(tr.right(), ty) } else { pos2(tr.left(), ty) };
                    lines.push(Line {
                        link: index,
                        ends: [(from.0, from.1, c.clone()), (to.0, to.1, t.clone())],
                        geometry: path(start, end, looped),
                    });
                }
            }

            // What the pointer is on: a column with links, a line, or a table at the side.
            let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|at| ui.clip_rect().contains(*at));
            let mut lit: HashSet<usize> = HashSet::new();
            if let Some(pointer) = pointer {
                let on_row = cards.iter().find_map(|(side, slot, placed, rect)| {
                    if !rect.contains(pointer) || pointer.y < rect.top() + HEAD + PAD {
                        return None;
                    }
                    let row = ((pointer.y - rect.top() - HEAD - PAD) / ROW) as usize;
                    let column = placed.rows.get(row)?;
                    Some((*side, *slot, n.cards[placed.card].columns[*column].name.clone()))
                });
                let touches = |line: &Line, end: &(Side, usize, String)| line.ends.iter().any(|e| e == end);
                if let Some(end) = on_row.filter(|end| lines.iter().any(|l| touches(l, end))) {
                    lit.extend(lines.iter().enumerate().filter(|(_, l)| touches(l, &end)).map(|(i, _)| i));
                } else if let Some(near) =
                    lines.iter().position(|l| distance(&l.geometry.points, pointer) < 6.0)
                {
                    let link = lines[near].link;
                    lit.extend(lines.iter().enumerate().filter(|(_, l)| l.link == link).map(|(i, _)| i));
                } else if let Some((side, slot, _, _)) =
                    cards.iter().find(|(side, _, _, rect)| *side != Side::Middle && rect.contains(pointer))
                {
                    let mine = |l: &Line| l.ends.iter().any(|(s, i, _)| s == side && i == slot);
                    lit.extend(lines.iter().enumerate().filter(|(_, l)| mine(l)).map(|(i, _)| i));
                }
            }
            let lit_rows: HashSet<(Side, usize, String)> =
                lit.iter().flat_map(|&i| lines[i].ends.iter().cloned()).collect();

            for (side, slot, placed, rect) in &cards {
                let card = &n.cards[placed.card];
                let id = Id::unique(("diagram-card", self.generation, *side, *slot));
                let response = ui.interact(*rect, id, Sense::click());
                let role = if *side == Side::Middle { egui::Role::Label } else { egui::Role::Button };
                response.widget_info(|| WidgetInfo::labeled(role, true, &card.label));
                let hovered = response.hovered() && *side != Side::Middle;
                paint_card(ui, p, card, placed, *rect, *side, hovered, |column| {
                    lit_rows.contains(&(*side, *slot, column.to_owned()))
                });
                if placed.hides > 0 {
                    let button = Rect::from_min_size(
                        pos2(rect.right() - 5.0 - 22.0, rect.top() + 5.0),
                        vec2(22.0, 22.0),
                    );
                    let noun = if placed.hides == 1 { "column" } else { "columns" };
                    let tip = if placed.open {
                        format!("Hide {} {noun}", placed.hides)
                    } else {
                        format!("Show {} more {noun}", placed.hides)
                    };
                    let label = format!("{tip} of {}", card.label);
                    if plus_minus(ui, p, button, id.with("more"), !placed.open, true, &label)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        flip = Some(((*side, card.table.clone()), rect.top() - view_top));
                    }
                }
                if *side != Side::Middle && response.clicked() {
                    asks.push(Ask::Go(card.table.clone(), card.label.clone()));
                }
                response.context_menu(|ui| {
                    if ui.button("Open data").clicked() {
                        asks.push(Ask::Data(card.table.clone()));
                        ui.close();
                    }
                    if ui.button("Open structure").clicked() {
                        asks.push(Ask::Structure(card.table.clone()));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Copy name").clicked() {
                        asks.push(Ask::Copied(card.label.clone()));
                        ui.close();
                    }
                    widgets::menu_width(ui);
                });
            }

            // The lines over the tables' edges, those lit last so they're on top.
            let rest = p.border_strong.lerp_to_gamma(p.faint, 0.5);
            let order = (0..lines.len()).filter(|i| !lit.contains(i)).chain(lit.iter().copied());
            for i in order.collect::<Vec<_>>() {
                let (color, width) = if lit.contains(&i) { (p.drv_pg, 2.0) } else { (rest, 1.3) };
                let g = &lines[i].geometry;
                let painter = ui.painter();
                painter.add(Shape::line(g.points.clone(), Stroke::new(width, color)));
                painter.add(Shape::convex_polygon(g.arrow.to_vec(), color, Stroke::NONE));
                painter.circle_filled(g.points[0], 2.3, color);
            }
        });
        self.offset = output.state.clamped_offset().y;
        self.steps[self.at].scroll = Some(self.offset);
        if let Some((key, top)) = flip {
            let flipped = &mut self.steps[self.at].flipped;
            if !flipped.remove(&key) {
                flipped.insert(key.clone());
            }
            self.anchor = Some((key, top));
        }
    }
}

fn diagram_mut(tabs: &mut [super::Tab], generation: u64) -> Option<&mut DiagramView> {
    table_mut(tabs, generation).map(|open| &mut open.diagram)
}

impl Workspace {
    /// Reads the table in a diagram's middle and those around it, unless it has been.
    fn read_diagram(&mut self, generation: u64, ctx: &egui::Context) {
        let Some(info) = diagram_mut(&mut self.tabs, generation).and_then(DiagramView::wants) else { return };
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let result = crate::db::diagram::neighbourhood(&session, &info.table, &info.label).await;
            let _ = tx.send(Msg::Diagram { generation, table: info.table, result });
            ctx.request_repaint_of(viewport);
        });
    }

    pub(super) fn diagram_read(
        &mut self,
        generation: u64,
        table: TableRef,
        result: Result<Neighbourhood, Failure>,
    ) {
        if let Some(diagram) = diagram_mut(&mut self.tabs, generation) {
            diagram.loaded(table, result);
        }
    }

    pub(super) fn diagram_view(&mut self, generation: u64, ui: &mut Ui, p: &Palette) {
        let Some(diagram) = diagram_mut(&mut self.tabs, generation) else { return };
        let before = diagram.middle().table.clone();
        for ask in diagram.ui(ui, p) {
            match ask {
                Ask::Go(table, label) => {
                    let info = self.table_info(&table).unwrap_or(TableInfo {
                        table,
                        label,
                        estimated_rows: None,
                        materialized: false,
                    });
                    if let Some(diagram) = diagram_mut(&mut self.tabs, generation) {
                        diagram.go(info);
                    }
                }
                Ask::Data(table) => self.open_data_of(&table, ui.ctx()),
                Ask::Structure(table) => self.open_structure_of(&table, ui.ctx()),
                Ask::Copied(label) => {
                    ui.ctx().copy_text(label.clone());
                    self.notify(format!("Copied {label}"));
                }
            }
        }
        self.diagram_moved(generation, &before, ui.ctx());
    }

    /// ⌘[ and ⌘] in a diagram: back and forward.
    pub(super) fn diagram_step(&mut self, generation: u64, by: isize, ctx: &egui::Context) {
        let Some(diagram) = diagram_mut(&mut self.tabs, generation) else { return };
        let before = diagram.middle().table.clone();
        diagram.go_by(by);
        self.diagram_moved(generation, &before, ctx);
    }

    /// After the middle may have changed: the list picks the new one, and it's read if need be.
    fn diagram_moved(&mut self, generation: u64, before: &TableRef, ctx: &egui::Context) {
        let Some(diagram) = diagram_mut(&mut self.tabs, generation) else { return };
        let now = diagram.middle().table.clone();
        if &now != before && self.active == Some(TabId::Table(generation)) {
            self.selected = Some(now);
            self.picked = None;
        }
        self.read_diagram(generation, ctx);
    }

    /// Opens a table's tab on its rows, from a diagram.
    fn open_data_of(&mut self, target: &TableRef, ctx: &egui::Context) {
        let Some(info) = self.table_info(target) else {
            self.notify(format!("{} isn't in this connection's list of tables", target.name));
            return;
        };
        self.open_on(info, TableView::Data, ctx);
    }

    /// What the diagram in front shows, for tests.
    pub fn diagram_shown(&self) -> Option<DiagramShown> {
        self.active_table()
            .filter(|open| open.view == TableView::Diagram)
            .and_then(|open| open.diagram.shown())
    }
}

/// A table as placed in a column.
struct Placed {
    table: TableRef,
    /// Its place in the neighbourhood's cards.
    card: usize,
    open: bool,
    /// The columns it can hide: those besides its key and the ones that link.
    hides: usize,
    /// The columns drawn, by their place in the card's.
    rows: Vec<usize>,
}

/// The tables in their columns: what points at the middle one on the left,
/// by name; what it points at on the right, in the order of its columns.
struct Arranged {
    left: Vec<Placed>,
    middle: Placed,
    right: Vec<Placed>,
}

impl Arranged {
    /// Where a card is in its column.
    fn slot(&self, side: Side, card: usize) -> usize {
        let list = if side == Side::Left { &self.left } else { &self.right };
        list.iter().position(|t| t.card == card).unwrap_or_default()
    }
}

fn arrange(n: &Neighbourhood, step: &Step) -> Arranged {
    let place = |card: usize, side: Side, linking: HashSet<&str>| {
        let c: &Card = &n.cards[card];
        let open = (side == Side::Middle) != step.flipped.contains(&(side, c.table.clone()));
        let always = |i: &usize| c.columns[*i].key || linking.contains(c.columns[*i].name.as_str());
        let all: Vec<usize> = (0..c.columns.len()).collect();
        let hides = all.iter().filter(|i| !always(i)).count();
        let rows = if open { all } else { all.into_iter().filter(|i| always(i)).collect() };
        Placed { table: c.table.clone(), card, open, hides, rows }
    };
    let mut middle_links = HashSet::new();
    for l in &n.links {
        if l.to == 0 {
            middle_links.extend(l.to_columns.iter().map(String::as_str));
        }
        if l.from == 0 {
            middle_links.extend(l.columns.iter().map(String::as_str));
        }
    }
    let mut lefts: Vec<usize> = Vec::new();
    for l in n.links.iter().filter(|l| l.to == 0 && l.from != 0) {
        if !lefts.contains(&l.from) {
            lefts.push(l.from);
        }
    }
    lefts.sort_by_key(|&c| n.cards[c].label.to_lowercase());
    let at = |column: &str| n.cards[0].columns.iter().position(|c| c.name == column).unwrap_or(usize::MAX);
    let mut outs: Vec<_> = n.links.iter().filter(|l| l.from == 0 && l.to != 0).collect();
    outs.sort_by_key(|l| l.columns.first().map_or(usize::MAX, |c| at(c)));
    let mut rights: Vec<usize> = Vec::new();
    for l in outs {
        if !rights.contains(&l.to) {
            rights.push(l.to);
        }
    }
    let linking = |card: usize, left: bool| -> HashSet<&str> {
        n.links
            .iter()
            .filter(|l| if left { l.from == card && l.to == 0 } else { l.from == 0 && l.to == card })
            .flat_map(|l| if left { l.columns.iter() } else { l.to_columns.iter() })
            .map(String::as_str)
            .collect()
    };
    Arranged {
        left: lefts.into_iter().map(|c| place(c, Side::Left, linking(c, true))).collect(),
        middle: place(0, Side::Middle, middle_links),
        right: rights.into_iter().map(|c| place(c, Side::Right, linking(c, false))).collect(),
    }
}

/// Each column's left edge and width, from the tab's left edge. In a narrow
/// tab the tables narrow, keeping room for the lines between them.
fn columns(width: f32) -> [(f32, f32); 3] {
    let room = width - 2.0 * EDGE;
    let need = 2.0 * SIDE_W + MIDDLE_W + 2.0 * MIN_GAP;
    let k = if room < need { ((room - 2.0 * MIN_GAP) / (2.0 * SIDE_W + MIDDLE_W)).max(0.6) } else { 1.0 };
    let (side, middle) = (SIDE_W * k, MIDDLE_W * k);
    [(EDGE, side), ((width - middle) / 2.0, middle), (width - EDGE - side, side)]
}

/// The tables' places, from the picture's top left; the picture's height.
struct Laid {
    left: Vec<Rect>,
    middle: Vec<Rect>,
    right: Vec<Rect>,
    height: f32,
}

impl Laid {
    fn middle(&self) -> Rect {
        self.middle[0]
    }

    fn find(&self, a: &Arranged, side: Side, table: &TableRef) -> Option<Rect> {
        match side {
            Side::Left => a.left.iter().position(|t| &t.table == table).map(|i| self.left[i]),
            Side::Middle => Some(self.middle()),
            Side::Right => a.right.iter().position(|t| &t.table == table).map(|i| self.right[i]),
        }
    }
}

fn card_height(placed: &Placed) -> f32 {
    HEAD + 2.0 * PAD + placed.rows.len() as f32 * ROW
}

/// Stacks each column's tables, each column centred on the tallest; the
/// picture is at least as tall as the view.
fn lay_out(a: &Arranged, cols: &[(f32, f32); 3], view: f32) -> Laid {
    let stack = |list: &[&Placed]| -> f32 {
        list.iter().map(|t| card_height(t)).sum::<f32>() + GAP * list.len().saturating_sub(1) as f32
    };
    let lists: [Vec<&Placed>; 3] = [a.left.iter().collect(), vec![&a.middle], a.right.iter().collect()];
    let tallest = lists.iter().map(|l| stack(l)).fold(0.0, f32::max);
    let height = (tallest + 2.0 * MARGIN).max(view);
    let place = |list: &[&Placed], (x, w): (f32, f32)| -> Vec<Rect> {
        let mut y = (height - stack(list)) / 2.0;
        list.iter()
            .map(|t| {
                let rect = Rect::from_min_size(pos2(x, y), vec2(w, card_height(t)));
                y += rect.height() + GAP;
                rect
            })
            .collect()
    };
    Laid {
        left: place(&lists[0], cols[0]),
        middle: place(&lists[1], cols[1]),
        right: place(&lists[2], cols[2]),
        height,
    }
}

/// A line's points, and its arrowhead.
struct Geometry {
    points: Vec<Pos2>,
    arrow: [Pos2; 3],
}

struct Line {
    /// Which of the neighbourhood's links it's a pair of.
    link: usize,
    /// The column it starts at and the one it points at.
    ends: [(Side, usize, String); 2],
    geometry: Geometry,
}

/// A curve from one table's edge to another's, ending in an arrowhead; or,
/// from a table back to itself, a loop out to its right.
fn path(from: Pos2, to: Pos2, looped: bool) -> Geometry {
    let (end, c1, c2, dir) = if looped {
        let bend = 46.0;
        (pos2(to.x + 7.0, to.y), pos2(from.x + bend, from.y), pos2(to.x + bend, to.y), -1.0)
    } else {
        let dx = ((to.x - from.x) / 2.0).max(30.0);
        (pos2(to.x - 7.0, to.y), pos2(from.x + dx, from.y), pos2(to.x - dx, to.y), 1.0)
    };
    // As many straight pieces as the curve needs to stay within a tenth of a point
    // of it, more for a long one. It was 24 whatever the length, and a tall line,
    // from the bottom of a long column, showed corners near its ends (until
    // 2026-12-10).
    let curve = egui::epaint::CubicBezierShape::from_points_stroke(
        [from, c1, c2, end],
        false,
        Color32::TRANSPARENT,
        Stroke::NONE,
    );
    let points = curve.flatten(Some(0.1));
    let tip = pos2(to.x - dir * 0.5, to.y);
    let base = tip.x - dir * 7.0;
    Geometry { points, arrow: [tip, pos2(base, to.y - 3.8), pos2(base, to.y + 3.8)] }
}

/// How far a point is from a line through `points`.
fn distance(points: &[Pos2], at: Pos2) -> f32 {
    points
        .windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let ab = b - a;
            let t = ((at - a).dot(ab) / ab.length_sq().max(f32::EPSILON)).clamp(0.0, 1.0);
            (a + ab * t).distance(at)
        })
        .fold(f32::INFINITY, f32::min)
}

/// Text on one line, cut with an ellipsis at `width`.
fn text(ui: &Ui, s: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(s.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// "REFERENCED BY  4": spaced capitals, then the count.
fn heading(ui: &Ui, p: &Palette, what: &str, count: usize, width: f32) -> Arc<Galley> {
    let format =
        |color| TextFormat { font_id: mono(11.0), color, extra_letter_spacing: 0.9, ..Default::default() };
    let mut job = LayoutJob::default();
    job.append(&what.to_uppercase(), 0.0, format(p.faint));
    job.append(&count.to_string(), 8.0, format(p.muted));
    job.wrap = TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// A table: its name over its columns, each with its type, and PK or FK
/// beside the type where it's a key. The middle one is edged in the accent.
#[allow(clippy::too_many_arguments)]
fn paint_card(
    ui: &Ui,
    p: &Palette,
    card: &Card,
    placed: &Placed,
    rect: Rect,
    side: Side,
    hovered: bool,
    lit: impl Fn(&str) -> bool,
) {
    let painter = ui.painter();
    let middle = side == Side::Middle;
    if middle {
        painter.rect_stroke(rect.expand(2.5), 10, Stroke::new(3.0, p.accent_tint), StrokeKind::Middle);
    }
    painter.rect_filled(rect, 8, p.surface);
    let head = Rect::from_min_size(rect.min, vec2(rect.width(), HEAD));
    if middle {
        painter.rect_filled(head, CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, p.accent_tint);
    }
    painter.hline(rect.x_range(), head.bottom() - 0.5, Stroke::new(1.0, p.border));
    let room = rect.width() - 20.0 - if placed.hides > 0 { 26.0 } else { 0.0 };
    let name = text(ui, &card.label, semibold(13.0), p.fg, room);
    painter.galley(pos2(rect.left() + 10.0, head.center().y - name.size().y / 2.0), name, p.fg);
    for (i, &column) in placed.rows.iter().enumerate() {
        let c = &card.columns[column];
        let row = Rect::from_min_size(
            pos2(rect.left(), rect.top() + HEAD + PAD + i as f32 * ROW),
            vec2(rect.width(), ROW),
        );
        if lit(&c.name) {
            painter.rect_filled(row.shrink2(vec2(1.0, 0.0)), 0, selected(p));
        }
        let y = row.center().y;
        let type_name = text(ui, &c.type_name, mono(11.5), p.muted, rect.width() * 0.45);
        let mut right = row.right() - 10.0 - type_name.size().x;
        painter.galley(pos2(right, y - type_name.size().y / 2.0), type_name, p.muted);
        let tag = if c.key {
            Some(("PK", p.accent))
        } else if c.foreign {
            Some(("FK", p.faint))
        } else {
            None
        };
        if let Some((tag, color)) = tag {
            let tag = painter.layout_no_wrap(tag.to_owned(), mono(10.0), color);
            right -= 8.0 + tag.size().x;
            painter.galley(pos2(right, y - tag.size().y / 2.0), tag, color);
        }
        let name = text(ui, &c.name, sans(12.5), p.fg, right - 8.0 - (row.left() + 10.0));
        painter.galley(pos2(row.left() + 10.0, y - name.size().y / 2.0), name, p.fg);
    }
    let edge = if middle {
        Stroke::new(1.5, p.accent)
    } else if hovered {
        Stroke::new(1.0, p.faint)
    } else {
        Stroke::new(1.0, p.border_strong)
    };
    painter.rect_stroke(rect, 8, edge, StrokeKind::Inside);
}

/// A small + or − button, greyed when there's nothing for it to do.
fn plus_minus(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    id: Id,
    plus: bool,
    enabled: bool,
    label: &str,
) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let hovered = enabled && response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 6, p.hov);
    }
    let color = if !enabled {
        p.muted.gamma_multiply(0.35)
    } else if hovered {
        p.fg
    } else {
        p.muted
    };
    let (c, r) = (rect.center(), 4.25);
    let stroke = Stroke::new(1.5, color);
    ui.painter().line_segment([c - vec2(r, 0.0), c + vec2(r, 0.0)], stroke);
    if plus {
        ui.painter().line_segment([c - vec2(0.0, r), c + vec2(0.0, r)], stroke);
    }
    widgets::focus_ring(ui, &response, rect, 6);
    response
}

/// ‹, › or Reset over the middle table, greyed when it can't act.
fn nav(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    id: Id,
    icon: Icon,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let hovered = enabled && response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 7, p.hov);
    }
    let color = if !enabled {
        p.muted.gamma_multiply(0.35)
    } else if hovered {
        p.fg
    } else {
        p.muted
    };
    icon.paint_sized(ui.painter(), rect.center(), color, 15.0);
    widgets::focus_ring(ui, &response, rect, 7);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::diagram::{CardColumn, Link};

    fn card(label: &str, columns: &[(&str, bool, bool)]) -> Card {
        Card {
            table: TableRef { schema: None, name: label.into(), is_view: false },
            label: label.into(),
            columns: columns
                .iter()
                .map(|&(name, key, foreign)| CardColumn {
                    name: name.into(),
                    type_name: "int4".into(),
                    key,
                    foreign,
                })
                .collect(),
        }
    }

    fn link(from: usize, columns: &[&str], to: usize, to_columns: &[&str]) -> Link {
        let own = |c: &[&str]| c.iter().map(|s| s.to_string()).collect();
        Link { from, columns: own(columns), to, to_columns: own(to_columns) }
    }

    /// lessons points at subjects and groups (in its column order), and both
    /// homework and attendance point at it; groups points back.
    fn lessons() -> Neighbourhood {
        Neighbourhood {
            cards: vec![
                card(
                    "lessons",
                    &[
                        ("id", true, false),
                        ("name", false, false),
                        ("group_id", false, true),
                        ("subject_id", false, true),
                    ],
                ),
                card("subjects", &[("id", true, false), ("name", false, false)]),
                card("groups", &[("id", true, false), ("lesson_id", false, true), ("room", false, false)]),
                card("homework", &[("id", true, false), ("lesson_id", false, true), ("title", false, false)]),
                card("attendance", &[("id", true, false), ("lesson_id", false, true)]),
            ],
            links: vec![
                link(0, &["subject_id"], 1, &["id"]),
                link(0, &["group_id"], 2, &["id"]),
                link(3, &["lesson_id"], 0, &["id"]),
                link(2, &["lesson_id"], 0, &["id"]),
                link(4, &["lesson_id"], 0, &["id"]),
            ],
        }
    }

    fn step() -> Step {
        let table = TableRef { schema: None, name: "lessons".into(), is_view: false };
        let info = TableInfo { table, label: "lessons".into(), estimated_rows: None, materialized: false };
        Step { info, flipped: HashSet::new(), scroll: None }
    }

    fn labels<'a>(n: &'a Neighbourhood, list: &[Placed]) -> Vec<&'a str> {
        list.iter().map(|t| n.cards[t.card].label.as_str()).collect()
    }

    #[test]
    fn the_left_is_by_name_and_the_right_in_the_middle_tables_column_order() {
        let n = lessons();
        let a = arrange(&n, &step());
        assert_eq!(labels(&n, &a.left), ["attendance", "groups", "homework"]);
        // group_id comes before subject_id in lessons.
        assert_eq!(labels(&n, &a.right), ["groups", "subjects"]);
    }

    #[test]
    fn the_middle_table_shows_everything_and_the_others_their_keys_until_flipped() {
        let n = lessons();
        let mut s = step();
        let a = arrange(&n, &s);
        assert_eq!(a.middle.rows.len(), 4);
        assert!(a.middle.open);
        assert_eq!(a.middle.hides, 1);
        let homework = &a.left[2];
        assert_eq!((homework.rows.clone(), homework.hides, homework.open), (vec![0, 1], 1, false));
        // groups on the right shows the column pointed at, its key; on the left, the one pointing.
        assert_eq!(a.right[0].rows, [0]);
        assert_eq!(a.left[1].rows, [0, 1]);

        s.flipped.insert((Side::Left, n.cards[3].table.clone()));
        s.flipped.insert((Side::Middle, n.cards[0].table.clone()));
        let a = arrange(&n, &s);
        assert_eq!(a.left[2].rows, [0, 1, 2]);
        assert_eq!(a.middle.rows, [0, 2, 3]);
        // Flipping one side leaves the same table on the other side as it was.
        assert_eq!(a.right[0].rows, [0]);
    }

    #[test]
    fn columns_are_centred_on_the_tallest_and_tables_narrow_in_a_narrow_tab() {
        let n = lessons();
        let a = arrange(&n, &step());
        let laid = lay_out(&a, &columns(1000.0), 300.0);
        // Three on the left: 2, 2 and 2 rows, with two gaps.
        let left = 3.0 * (HEAD + 2.0 * PAD + 2.0 * ROW) + 2.0 * GAP;
        assert_eq!(laid.height, left + 2.0 * MARGIN);
        assert_eq!(laid.middle().center().y, laid.height / 2.0);
        let wide = columns(1000.0);
        assert_eq!((wide[0].1, wide[1].1), (SIDE_W, MIDDLE_W));
        let narrow = columns(700.0);
        assert!(narrow[0].1 < SIDE_W && narrow[0].0 + narrow[0].1 + MIN_GAP <= narrow[1].0 + 0.01);
    }

    /// A tall line, from the bottom of a long column to a table high up, keeps to
    /// its curve: no point of it is more than a quarter of a point from what's
    /// drawn (2026-12-10: 24 pieces whatever its length, and corners showed near
    /// its ends).
    #[test]
    fn a_tall_line_keeps_to_its_curve() {
        let (from, to) = (pos2(260.0, 740.0), pos2(600.0, 10.0));
        let g = path(from, to, false);
        let end = pos2(to.x - 7.0, to.y);
        let dx = (to.x - from.x) / 2.0;
        let (c1, c2) = (pos2(from.x + dx, from.y), pos2(to.x - dx, to.y));
        let off = (0..=2000)
            .map(|i| {
                let t = i as f32 / 2000.0;
                let u = 1.0 - t;
                let at = from.to_vec2() * (u * u * u)
                    + c1.to_vec2() * (3.0 * u * u * t)
                    + c2.to_vec2() * (3.0 * u * t * t)
                    + end.to_vec2() * (t * t * t);
                distance(&g.points, at.to_pos2())
            })
            .fold(0.0, f32::max);
        assert!(off < 0.25, "{off} points off, in {} pieces", g.points.len() - 1);
    }

    #[test]
    fn a_line_ends_in_an_arrow_at_the_table_it_points_at() {
        let g = path(pos2(100.0, 50.0), pos2(300.0, 80.0), false);
        assert_eq!(g.points[0], pos2(100.0, 50.0));
        assert_eq!(*g.points.last().unwrap(), pos2(293.0, 80.0));
        assert_eq!(g.arrow[0], pos2(299.5, 80.0));
        assert!(distance(&g.points, pos2(200.0, 65.0)) < 2.0);
        assert!(distance(&g.points, pos2(200.0, 120.0)) > 30.0);
        // A loop goes out to the right and comes back, pointing left.
        let l = path(pos2(300.0, 50.0), pos2(300.0, 20.0), true);
        assert!(l.points.iter().any(|p| p.x > 330.0));
        assert_eq!(l.arrow[0], pos2(300.5, 20.0));
    }
}
