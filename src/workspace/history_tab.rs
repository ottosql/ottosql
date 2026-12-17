//! Query history in a window (QRY-15, design/query-history, decided
//! 2026-12-12): what's kept as it runs (query tabs' runs, each Commit whole,
//! each Import as one line, as Settings → History says for the connection's
//! environment), and the History tab that shows it.

use crate::history::{NewRun, Outcome, Source};
use crate::settings::{self, Keep};

use super::changes::Staged;
use super::{SchemaPlan, Workspace, plural};
use crate::db::browse::TableRef;

impl Workspace {
    /// What a commit runs, as Preview SQL lists it: the edits (with their
    /// values, or how many there are when Settings → History keeps no
    /// values), the structure changes, then renames, truncates and deletes.
    pub(super) fn commit_text(
        &self,
        schema: &[(TableRef, SchemaPlan)],
        actions: &[Staged],
        ctx: &egui::Context,
    ) -> String {
        let dialect = self.session.dialect();
        let values = settings::history(ctx).values;
        let mut lines = Vec::new();
        for table in self.changes.statements(dialect) {
            if values {
                for statement in &table.statements {
                    lines.push(format!("{};", statement.preview.trim().trim_end_matches(';')));
                }
            } else {
                lines.push(format!("-- {} in {}", plural(table.statements.len(), "change"), table.label));
            }
        }
        for (_, plan) in schema {
            lines.extend(plan.steps.iter().map(|step| step.preview.clone()));
        }
        for staged in actions {
            lines
                .extend(staged.action.statements(dialect, &staged.table).iter().map(|sql| format!("{sql};")));
        }
        lines.join("\n")
    }

    /// Keeps a run in history, if Settings → History keeps that kind of run
    /// for this connection's environment. `changes`: it changes data or
    /// schema, or set out to; Changes only keeps those, whether a query tab
    /// ran them or Commit or Import (2026-12-12: query tabs' were left out).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn remember(
        &self,
        source: Source,
        tab: String,
        sql: String,
        outcome: Outcome,
        ms: u64,
        about: String,
        changes: bool,
        ctx: &egui::Context,
    ) {
        let wanted = match settings::history(ctx).keep(self.environment) {
            Keep::Everything => true,
            Keep::ChangesOnly => changes,
            Keep::Nothing => false,
        };
        if !wanted {
            return;
        }
        let run = NewRun {
            connection: self.connection,
            source,
            tab,
            database: self.database.clone(),
            schema: self.picked_schema.clone(),
            sql,
            outcome,
            ms,
            about,
        };
        let (history, dialect) = (crate::history::get(ctx), self.session.dialect());
        let (ctx, viewport) = (ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            if let Err(why) = history.record(run, dialect).await {
                eprintln!("OttoSQL: {why}");
            }
            // An open History tab reads it again.
            ctx.request_repaint_of(viewport);
        });
    }
}

// ---------- The History tab ----------

/// Runs read at a time; more as the list is scrolled to its end.
const PAGE: i64 = 400;
/// A line of the list, and a day's heading.
const ROW: f32 = 34.0;
const DAY: f32 = 34.0;
/// The SQL panel at its narrowest.
const NARROWEST: f32 = 14.0 + 32.0 * 3.0 + 6.0 * 2.0 + 10.0;

/// How far back the list goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Within {
    #[default]
    Any,
    Today,
    Week,
    Month,
}

impl Within {
    const ALL: [Within; 4] = [Within::Any, Within::Today, Within::Week, Within::Month];

    fn label(self) -> &'static str {
        match self {
            Within::Any => "Any time",
            Within::Today => "Today",
            Within::Week => "7 days",
            Within::Month => "30 days",
        }
    }

    fn days(self) -> Option<u32> {
        match self {
            Within::Any => None,
            Within::Today => Some(0),
            Within::Week => Some(6),
            Within::Month => Some(29),
        }
    }
}

/// A window's History tab (one a window).
pub(super) struct HistoryTab {
    pub generation: u64,
    pub search: String,
    pub focus_search: bool,
    pub source: Option<Source>,
    pub failed: bool,
    pub within: Within,
    pub all_databases: bool,
    /// The runs read, newest first, for `shown`'s filter and version.
    pub runs: Vec<crate::history::Run>,
    /// How many the filter picks, and how many the connection has.
    pub counts: (i64, i64),
    pub shown: Option<(crate::history::Filter, u64)>,
    /// A read under way: its filter, the version, and where it starts.
    pub asked: Option<(crate::history::Filter, u64, usize)>,
    /// Every run the filter picks is read.
    pub all_read: bool,
    pub failure: Option<String>,
    /// The runs picked, by id, in the list's order.
    pub picked: Vec<i64>,
    anchor: Option<i64>,
    /// Bring the pick into view once it's in the list.
    reveal: bool,
    /// Show in Context's run: kept picked while the whole list is read as
    /// far as it, then brought into view.
    context: Option<i64>,
    pub panel_hidden: bool,
    laid_out: Option<(String, egui::FontId, bool, std::sync::Arc<egui::Galley>)>,
    /// The search has the cursor: ↑ ↓, Enter and ⌥Enter still act on the list.
    in_search: bool,
}

impl HistoryTab {
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            search: String::new(),
            focus_search: true,
            source: None,
            failed: false,
            within: Within::Any,
            all_databases: false,
            runs: Vec::new(),
            counts: (0, 0),
            shown: None,
            asked: None,
            all_read: false,
            failure: None,
            picked: Vec::new(),
            anchor: None,
            reveal: false,
            context: None,
            panel_hidden: false,
            laid_out: None,
            in_search: false,
        }
    }

    fn picked_runs(&self) -> Vec<&crate::history::Run> {
        self.runs.iter().filter(|r| self.picked.contains(&r.id)).collect()
    }

    /// A search or filter leaves runs out: the strip says how many are
    /// shown, and Show in Context has something to clear.
    fn narrowed(&self) -> bool {
        !self.search.trim().is_empty() || self.source.is_some() || self.failed || self.within != Within::Any
    }

    fn first_picked(&self) -> Option<&crate::history::Run> {
        self.picked.first().and_then(|id| self.runs.iter().find(|r| r.id == *id))
    }
}

/// What the History tab asks of the window.
enum Ask {
    Open(Vec<i64>),
    Insert(i64),
    Copy(Vec<i64>),
    Delete(Vec<i64>),
    ShowInContext,
    ReadMore,
}

/// Several runs' SQL as one script, oldest first, each ending in ;.
fn joined(runs: &[&crate::history::Run]) -> String {
    let mut runs: Vec<&&crate::history::Run> = runs.iter().collect();
    runs.sort_by_key(|r| (r.at, r.id));
    match runs.as_slice() {
        [one] => one.sql.clone(),
        runs => runs
            .iter()
            .map(|r| {
                let sql = r.sql.trim().trim_end_matches(';').trim_end();
                format!("{sql};")
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// "TODAY", "YESTERDAY", "10 DEC", "10 DEC 2025".
fn day_heading(run: &crate::history::Run, this_year: &str) -> String {
    match run.days_ago {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => {
            let (year, rest) = run.day.split_at(4.min(run.day.len()));
            let parts: Vec<&str> = rest.trim_start_matches('-').split('-').collect();
            let month = parts.first().and_then(|m| m.parse::<usize>().ok()).unwrap_or(1).clamp(1, 12);
            let day = parts.get(1).and_then(|d| d.parse::<u32>().ok()).unwrap_or(1);
            let mut text = format!("{day} {}", MONTHS[month - 1]);
            if year != this_year {
                text.push_str(&format!(" {year}"));
            }
            text
        }
    }
}

/// "Sat 12 Dec 2026, 14:32:07".
fn full_time(run: &crate::history::Run) -> String {
    let parts: Vec<&str> = run.day.split('-').collect();
    let month = parts.get(1).and_then(|m| m.parse::<usize>().ok()).unwrap_or(1).clamp(1, 12);
    let day = parts.get(2).and_then(|d| d.parse::<u32>().ok()).unwrap_or(1);
    format!(
        "{} {day} {} {}, {}",
        WEEKDAYS[usize::from(run.weekday.min(6))],
        MONTHS[month - 1],
        parts.first().copied().unwrap_or(""),
        run.clock
    )
}

/// "today at 14:32", "yesterday at 9:15", "on 10 Dec at 18:20".
fn when(run: &crate::history::Run) -> String {
    let clock = run.clock.get(..5).unwrap_or(&run.clock);
    match run.days_ago {
        0 => format!("today at {clock}"),
        1 => format!("yesterday at {clock}"),
        _ => format!("on {} at {clock}", day_heading(run, "")),
    }
}

/// Where a run came from, as its badge says it.
fn source_label(run: &crate::history::Run) -> String {
    match run.source {
        Source::Query if run.tab.is_empty() => "Query".to_owned(),
        Source::Query => run.tab.clone(),
        Source::Commit => "Commit".to_owned(),
        Source::Import => "Import".to_owned(),
    }
}

/// Marks each place `needle` is in `job`'s text with `background`, splitting
/// its sections where need be.
fn mark(job: &mut egui::text::LayoutJob, needle: &str, background: egui::Color32) {
    let needle = needle.trim();
    if needle.is_empty() {
        return;
    }
    let lower = job.text.to_lowercase();
    // Lowercasing can change byte lengths; marks only where it didn't.
    if lower.len() != job.text.len() {
        return;
    }
    let needle = needle.to_lowercase();
    let mut ranges = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find(&needle) {
        ranges.push(from + at..from + at + needle.len());
        from += at + needle.len().max(1);
    }
    if ranges.is_empty() {
        return;
    }
    use egui::text::ByteIndex;
    let mut sections = Vec::new();
    for section in std::mem::take(&mut job.sections) {
        let (start, end) = (section.byte_range.start.0, section.byte_range.end.0);
        let mut cuts = vec![start, end];
        for r in &ranges {
            for edge in [r.start, r.end] {
                if edge > start && edge < end {
                    cuts.push(edge);
                }
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let mut piece = section.clone();
            piece.byte_range = ByteIndex(pair[0])..ByteIndex(pair[1]);
            if pair[0] != start {
                piece.leading_space = 0.0;
            }
            if ranges.iter().any(|r| r.start <= pair[0] && pair[1] <= r.end) {
                piece.format.background = background;
            }
            sections.push(piece);
        }
    }
    job.sections = sections;
}

/// A run's SQL on one line: its whitespace closed up, and, when a search
/// matches past the `fits` characters shown, from a little before the match.
fn one_line(sql: &str, search: &str, fits: usize) -> String {
    let flat = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let needle = search.trim().to_lowercase();
    if needle.is_empty() || flat.len() != flat.to_lowercase().len() {
        return flat;
    }
    match flat.to_lowercase().find(&needle) {
        Some(at) if at + needle.len() + 1 > fits => {
            let mut start = at.saturating_sub((fits / 4).clamp(4, 24));
            while !flat.is_char_boundary(start) {
                start -= 1;
            }
            format!("… {}", &flat[start..])
        }
        _ => flat,
    }
}

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, ComboBox, FontId, Frame, Key, Layout, Margin, Modifiers, Panel, Rect, RichText, ScrollArea, Sense,
    Stroke, Ui, WidgetInfo, pos2, vec2,
};

use super::structure::{caps, selected};
use super::{Msg, Tab, TabId, empty};
use crate::db::browse::Dialect;
use crate::editor;
use crate::fonts;
use crate::history::{Filter, Run};
use crate::theme::{Palette, mono, sans};
use crate::widgets::{self, Icon};

fn history_mut(tabs: &mut [Tab], generation: u64) -> Option<&mut HistoryTab> {
    tabs.iter_mut().find_map(|tab| match tab {
        Tab::History(h) if h.generation == generation => Some(h),
        _ => None,
    })
}

impl Workspace {
    /// Brings the window's History tab forward, opening it if it isn't, with
    /// the cursor in its search.
    pub(super) fn open_history(&mut self) {
        let open = self.tabs.iter_mut().find_map(|tab| match tab {
            Tab::History(h) => Some(h),
            _ => None,
        });
        let generation = match open {
            Some(h) => {
                h.focus_search = true;
                h.generation
            }
            None => {
                let generation = super::next_tab_key();
                self.tabs.push(Tab::History(HistoryTab::new(generation)));
                generation
            }
        };
        self.activate(TabId::History(generation));
    }

    /// The runs a History tab's choices pick.
    fn history_filter(&self, tab: &HistoryTab) -> Filter {
        Filter {
            connection: self.connection,
            database: (!tab.all_databases).then(|| self.database.clone()),
            text: tab.search.trim().to_owned(),
            source: tab.source,
            failed: tab.failed,
            within_days: tab.within.days(),
        }
    }

    /// Reads a History tab's runs from `offset`, when they aren't already
    /// read or being read for its filter and history as it is.
    fn read_history(&mut self, generation: u64, offset: usize, ctx: &egui::Context) {
        let Some(tab) = self.tabs.iter().find_map(|t| match t {
            Tab::History(h) if h.generation == generation => Some(h),
            _ => None,
        }) else {
            return;
        };
        let filter = self.history_filter(tab);
        let history = crate::history::get(ctx);
        let version = history.version();
        if tab.asked.as_ref() == Some(&(filter.clone(), version, offset)) {
            return;
        }
        if offset == 0 && tab.shown.as_ref() == Some(&(filter.clone(), version)) {
            return;
        }
        if let Some(tab) = history_mut(&mut self.tabs, generation) {
            tab.asked = Some((filter.clone(), version, offset));
        }
        let (tx, ctx, viewport) = (self.tx.clone(), ctx.clone(), self.viewport);
        self.runtime.spawn(async move {
            let runs = history.runs(&filter, offset as i64, PAGE).await;
            let result = match runs {
                Ok(runs) => history.count(&filter).await.map(|counts| (runs, counts)),
                Err(why) => Err(why),
            };
            let _ = tx.send(Msg::HistoryRead { generation, filter, version, offset, result });
            ctx.request_repaint_of(viewport);
        });
    }

    /// Runs read for a History tab, if it still wants them.
    pub(super) fn history_read(
        &mut self,
        generation: u64,
        filter: Filter,
        version: u64,
        offset: usize,
        result: Result<(Vec<Run>, (i64, i64)), String>,
    ) {
        let Some(tab) = history_mut(&mut self.tabs, generation) else { return };
        if tab.asked.as_ref() != Some(&(filter.clone(), version, offset)) {
            return;
        }
        tab.asked = None;
        match result {
            Ok((runs, counts)) => {
                tab.all_read = (runs.len() as i64) < PAGE;
                if offset == 0 {
                    tab.runs = runs;
                } else {
                    tab.runs.extend(runs);
                }
                tab.counts = counts;
                tab.failure = None;
                tab.shown = Some((filter, version));
                // A pick that's gone from the list goes from the pick, unless
                // it's Show in Context's, being read as far as.
                let ids: Vec<i64> = tab.runs.iter().map(|r| r.id).collect();
                if tab.context.is_none() {
                    tab.picked.retain(|id| ids.contains(id));
                }
                if tab.picked.is_empty()
                    && let Some(first) = tab.runs.first()
                {
                    tab.picked = vec![first.id];
                }
            }
            Err(why) => tab.failure = Some(why),
        }
    }

    /// Show in Context, once the whole list is read: its run picked and in
    /// view, the list read on page by page until it's there.
    fn find_context(&mut self, generation: u64, ctx: &egui::Context) {
        let Some(tab) = self.tabs.iter().find_map(|t| match t {
            Tab::History(h) if h.generation == generation && h.context.is_some() && h.asked.is_none() => {
                Some(h)
            }
            _ => None,
        }) else {
            return;
        };
        let current = self.history_filter(tab);
        if tab.shown.as_ref().map(|(filter, _)| filter) != Some(&current) {
            return;
        }
        let found = tab.runs.iter().any(|r| Some(r.id) == tab.context);
        let (more, read) = (!tab.all_read, tab.runs.len());
        if !found && more {
            self.read_history(generation, read, ctx);
            return;
        }
        let Some(tab) = history_mut(&mut self.tabs, generation) else { return };
        let id = tab.context.take();
        if found && let Some(id) = id {
            tab.picked = vec![id];
            tab.anchor = Some(id);
            tab.reveal = true;
        } else if let Some(first) = tab.runs.first() {
            tab.picked = vec![first.id];
        }
    }

    /// The History tab: its strip, the picked run's SQL on the right, and the runs.
    pub(super) fn history_view(&mut self, generation: u64, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        self.read_history(generation, 0, &ctx);
        self.find_context(generation, &ctx);
        let dialect = self.session.dialect();
        let database = self.database.clone();
        let into = self.last_query_title();
        let Some(tab) = history_mut(&mut self.tabs, generation) else {
            self.active = None;
            return;
        };
        let mut asks = Vec::new();
        Panel::top(("history-strip", generation))
            .resizable(false)
            .frame(Frame::new().fill(p.surface).inner_margin(Margin::symmetric(12, 7)))
            .show(ui, |ui| strip(ui, p, tab, database.as_deref()));
        let width = ui.available_width();
        let mut shown = !tab.panel_hidden;
        Panel::right(("history-sql", generation))
            .resizable(true)
            .default_size((width * 0.4).max(320.0))
            .size_range(NARROWEST..=(width - 300.0).max(260.0))
            .drag_to_open(false)
            .frame(Frame::new().fill(p.panel))
            .show_collapsible(ui, &mut shown, |ui| {
                sql_panel(ui, p, tab, dialect, into.as_deref(), &mut asks)
            });
        if let Some(why) = &tab.failure {
            Frame::new().inner_margin(Margin::same(20)).show(ui, |ui| {
                widgets::banner(ui, (p.err, p.err_tint), why, None);
            });
        } else if tab.shown.is_none() {
            empty(ui, p, "Reading the history…");
        } else if tab.runs.is_empty() {
            let text = if tab.counts.1 == 0 {
                "Nothing has run on this connection yet. What runs in query tabs, and what Commit and Import run, shows here."
            } else {
                "No runs match."
            };
            empty(ui, p, text);
        } else {
            list(ui, p, tab, dialect, into.as_deref(), &mut asks);
        }
        self.history_asks(generation, asks, &ctx);
    }

    /// The query tab last in front, where Insert puts a run: its number and title.
    fn last_query_title(&self) -> Option<String> {
        let id = self.last_query?;
        self.tabs.iter().find_map(|t| match t {
            Tab::Query(q) if q.id == id => Some(q.title.clone()),
            _ => None,
        })
    }

    fn history_asks(&mut self, generation: u64, asks: Vec<Ask>, ctx: &egui::Context) {
        for ask in asks {
            let Some(tab) = history_mut(&mut self.tabs, generation) else { return };
            match ask {
                Ask::Open(ids) => {
                    let runs: Vec<&Run> = tab.runs.iter().filter(|r| ids.contains(&r.id)).collect();
                    if runs.is_empty() {
                        continue;
                    }
                    let sql = joined(&runs);
                    self.open_sql_tab(sql, None, ctx);
                }
                Ask::Insert(id) => {
                    let Some(run) = tab.runs.iter().find(|r| r.id == id) else { continue };
                    let sql = run.sql.clone();
                    let target = self
                        .last_query
                        .filter(|id| self.tabs.iter().any(|t| matches!(t, Tab::Query(q) if q.id == *id)));
                    match target.and_then(|id| super::query_mut(&mut self.tabs, id).map(|q| (id, q))) {
                        Some((id, query)) => {
                            // At the cursor, on a line of its own.
                            let at = query.editor.cursor(ctx).min(query.editor.text.len());
                            let before = &query.editor.text[..at];
                            let lead = if before.is_empty() || before.ends_with('\n') { "" } else { "\n" };
                            query.editor.replace(ctx, at..at, &format!("{lead}{sql}"));
                            self.activate(TabId::Query(id));
                        }
                        None => self.open_sql_tab(sql, None, ctx),
                    }
                }
                Ask::Copy(ids) => {
                    let runs: Vec<&Run> = tab.runs.iter().filter(|r| ids.contains(&r.id)).collect();
                    let sql = joined(&runs);
                    let lines = sql.lines().count();
                    ctx.copy_text(sql);
                    self.notify(format!("Copied · {}", plural(lines, "line")));
                }
                Ask::Delete(ids) => {
                    tab.picked.retain(|id| !ids.contains(id));
                    let history = crate::history::get(ctx);
                    let (ctx, viewport) = (ctx.clone(), self.viewport);
                    let count = ids.len();
                    self.runtime.spawn(async move {
                        if let Err(why) = history.delete(&ids).await {
                            eprintln!("OttoSQL: {why}");
                        }
                        ctx.request_repaint_of(viewport);
                    });
                    self.notify(format!("Deleted {} from history", plural(count, "run")));
                }
                Ask::ShowInContext => {
                    tab.search.clear();
                    tab.source = None;
                    tab.failed = false;
                    tab.within = Within::Any;
                    tab.context = tab.picked.first().copied();
                }
                Ask::ReadMore => {
                    let offset = tab.runs.len();
                    self.read_history(generation, offset, ctx);
                }
            }
        }
    }
}

/// The search, where runs came from, failed or not, when, which database;
/// at the right end, the SQL panel's button.
fn strip(ui: &mut Ui, p: &Palette, tab: &mut HistoryTab, database: Option<&str>) {
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.allocate_ui(vec2(220.0, 32.0), |ui| {
            let id = ui.make_persistent_id("history-search");
            let opts = widgets::InputOpts {
                hint: "Search what ran",
                mono: false,
                id: Some(id),
                ..Default::default()
            };
            let search = widgets::input(ui, p, &mut tab.search, opts);
            ui.ctx().accesskit_node_builder(search.id, |node| node.set_label("Search history"));
            if std::mem::take(&mut tab.focus_search) {
                search.request_focus();
            }
            tab.in_search = search.has_focus();
            // Esc clears what's typed first.
            if search.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) && !tab.search.is_empty() {
                tab.search.clear();
            }
        });
        let sources = [
            (None, "All"),
            (Some(Source::Query), "Queries"),
            (Some(Source::Commit), "Commits"),
            (Some(Source::Import), "Imports"),
        ];
        widgets::segmented(ui, p, &mut tab.source, &sources);
        if widgets::chip(ui, p, "Failed", tab.failed, (p.err, p.err_tint)).clicked() {
            tab.failed = !tab.failed;
        }
        // As the query tab's Limit is: the chevron, and as wide as its widest
        // choice, so picking one doesn't move what's after it.
        let wide = |ui: &Ui, choices: &[&str]| {
            let widest = choices
                .iter()
                .map(|c| ui.painter().layout_no_wrap((*c).to_owned(), sans(12.5), p.fg).size().x)
                .fold(0.0, f32::max);
            (widest + 44.0).max(100.0)
        };
        let labels: Vec<&str> = Within::ALL.iter().map(|w| w.label()).collect();
        let within = ComboBox::from_id_salt(("history-within", tab.generation))
            .icon(widgets::dropdown_chevron(p.muted))
            .selected_text(RichText::new(tab.within.label()).font(sans(12.5)))
            .width(wide(ui, &labels))
            .show_ui(ui, |ui| {
                for within in Within::ALL {
                    ui.selectable_value(
                        &mut tab.within,
                        within,
                        RichText::new(within.label()).font(sans(12.5)),
                    );
                }
            });
        ui.ctx().accesskit_node_builder(within.response.id, |node| node.set_label("When"));
        // SQLite's file is its one database: nothing to pick.
        if let Some(database) = database {
            const ALL: &str = "All databases";
            let shown = if tab.all_databases { ALL } else { database };
            let which = ComboBox::from_id_salt(("history-database", tab.generation))
                .icon(widgets::dropdown_chevron(p.muted))
                .selected_text(RichText::new(shown).font(sans(12.5)))
                .width(wide(ui, &[database, ALL]))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut tab.all_databases,
                        false,
                        RichText::new(database).font(sans(12.5)),
                    );
                    ui.selectable_value(&mut tab.all_databases, true, RichText::new(ALL).font(sans(12.5)));
                });
            ui.ctx().accesskit_node_builder(which.response.id, |node| node.set_label("Database"));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let shown = !tab.panel_hidden;
            let label = if shown { "Hide SQL" } else { "Show SQL" };
            let key = widgets::shortcut_label(ui.ctx(), &super::DDL_PANEL);
            if widgets::panel_button(ui, p, shown, label)
                .on_hover_ui(widgets::key_tip(p, label, &key, None))
                .clicked()
            {
                tab.panel_hidden = !tab.panel_hidden;
            }
            let (picked, all) = tab.counts;
            if tab.narrowed() && tab.shown.is_some() && ui.available_width() > 80.0 {
                let text = format!(
                    "{} of {}",
                    crate::grid::thousands(picked as u64),
                    crate::grid::thousands(all as u64)
                );
                ui.label(RichText::new(text).font(sans(12.0)).color(p.muted));
            }
        });
    });
}

/// The picked run's SQL, whole, with Copy, Insert and Open, and what it gave, where and when.
fn sql_panel(
    ui: &mut Ui,
    p: &Palette,
    tab: &mut HistoryTab,
    dialect: Dialect,
    into: Option<&str>,
    asks: &mut Vec<Ask>,
) {
    let picked = tab.first_picked().cloned();
    let several = tab.picked.len() > 1;
    // As tall as the strip, as the DDL panel's header is.
    Frame::new().inner_margin(Margin { left: 14, right: 10, top: 7, bottom: 7 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let can = picked.is_some();
                let open = if several { "Open together in a new tab" } else { "Open in a new tab" };
                if ui
                    .add_enabled_ui(can, |ui| widgets::icon_button(ui, p, Icon::Open, open))
                    .inner
                    .on_hover_text(open)
                    .clicked()
                {
                    asks.push(Ask::Open(tab.picked.clone()));
                }
                let insert = match into {
                    Some(title) => format!("Insert into {title}"),
                    None => "Insert into a new query tab".to_owned(),
                };
                if ui
                    .add_enabled_ui(can && !several, |ui| widgets::icon_button(ui, p, Icon::Insert, &insert))
                    .inner
                    .on_hover_text(insert.clone())
                    .clicked()
                    && let Some(run) = &picked
                {
                    asks.push(Ask::Insert(run.id));
                }
                if ui
                    .add_enabled_ui(can, |ui| widgets::icon_button(ui, p, Icon::Copy, "Copy"))
                    .inner
                    .on_hover_text("Copy")
                    .clicked()
                {
                    asks.push(Ask::Copy(tab.picked.clone()));
                }
                if ui.available_width() - 8.0 < 16.0 {
                    return;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let room = ui.available_width() - 8.0;
                    let title = caps(ui, "SQL", p.faint, room);
                    let (rect, _) = ui.allocate_exact_size(title.size(), Sense::hover());
                    ui.painter().galley(rect.min, title, p.faint);
                    let room = ui.available_width() - 16.0;
                    let about = match (&picked, several) {
                        (_, true) => format!("{} runs picked", tab.picked.len()),
                        (Some(run), false) => match run.source {
                            Source::Query => format!("ran {}, in {}", when(run), source_label(run)),
                            Source::Commit => format!("Commit, {}, {}", when(run), run.about),
                            Source::Import => format!("Import, {}", when(run)),
                        },
                        (None, false) => String::new(),
                    };
                    if room >= 16.0 && !about.is_empty() {
                        ui.add_space(8.0);
                        let shown = widgets::one_line(ui, &about, sans(12.0), p.muted, room);
                        let (rect, response) = ui.allocate_exact_size(shown.size(), Sense::hover());
                        response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &about));
                        ui.painter().galley(rect.min, shown, p.muted);
                    }
                });
            });
        });
    });
    ui.add_space(1.0 - ui.spacing().item_spacing.y);
    let line = ui.max_rect();
    ui.painter().hline(line.x_range(), ui.cursor().top() - 0.5, Stroke::new(1.0, p.border));
    let Some(run) = picked else {
        Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
            ui.label(RichText::new("Pick a run to see its SQL.").font(sans(12.5)).color(p.muted));
        });
        return;
    };
    let text = if several { joined(&tab.picked_runs()) } else { run.sql.clone() };
    let look = fonts::look(ui.ctx());
    let dark = ui.visuals().dark_mode;
    let search = tab.search.clone();
    let key = format!("{search}\u{0}{text}");
    let galley = match &tab.laid_out {
        Some((laid, font, was_dark, galley)) if *laid == key && *font == look.editor && *was_dark == dark => {
            galley.clone()
        }
        _ => {
            let mut job = editor::highlight(&text, p, dialect, &look.editor);
            mark(&mut job, &search, p.accent_tint);
            let galley = ui.painter().layout_job(job);
            tab.laid_out = Some((key, look.editor.clone(), dark, galley.clone()));
            galley
        }
    };
    ScrollArea::both().id_salt(("history-sql-scroll", tab.generation)).auto_shrink([false; 2]).show(
        ui,
        |ui| {
            let digits = text.lines().count().max(1).to_string();
            let gutter = ui.painter().layout_no_wrap(digits, look.gutter.clone(), p.faint).size().x + 26.0;
            let size =
                vec2((gutter + galley.size().x + 24.0).max(ui.available_width()), galley.size().y + 22.0);
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            response.widget_info(|| WidgetInfo::labeled(egui::Role::Code, true, "SQL"));
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_value(text.clone()));
            let origin = pos2(rect.left() + gutter, rect.top() + 10.0);
            let painter = ui.painter().clone();
            for (i, row) in galley.rows.iter().enumerate() {
                let r = row.rect().translate(origin.to_vec2());
                let number = painter.layout_no_wrap((i + 1).to_string(), look.gutter.clone(), p.faint);
                painter.galley(
                    pos2(origin.x - 14.0 - number.size().x, r.center().y - number.size().y / 2.0),
                    number,
                    p.faint,
                );
            }
            painter.galley(origin, galley, p.fg);
            if several {
                return;
            }
            // What it gave, where, when; a failure's error.
            Frame::new().inner_margin(Margin { left: 14, right: 14, top: 2, bottom: 14 }).show(ui, |ui| {
                let mut facts = vec![
                    ("Gave", format!("{}, in {}", run.outcome.label(), duration(run.ms))),
                    ("On", place(&run)),
                    ("When", full_time(&run)),
                ];
                if run.source == Source::Import && !run.about.is_empty() {
                    facts.insert(1, ("What", run.about.clone()));
                }
                if let crate::history::Outcome::Failed(error) = &run.outcome {
                    facts.push(("Error", error.clone()));
                }
                egui::Grid::new(("history-facts", tab.generation))
                    .num_columns(2)
                    .spacing(vec2(12.0, 4.0))
                    .show(ui, |ui| {
                        for (name, value) in facts {
                            ui.label(RichText::new(name).font(sans(12.0)).color(p.faint));
                            let color = if name == "Error" { p.err } else { p.fg };
                            ui.add(
                                egui::Label::new(RichText::new(value).font(sans(12.0)).color(color)).wrap(),
                            );
                            ui.end_row();
                        }
                    });
            });
        },
    );
}

/// "4 ms", "2.4 s", "1 min 3 s".
fn duration(ms: u64) -> String {
    match ms {
        0..1_000 => format!("{ms} ms"),
        1_000..60_000 => format!("{:.1} s", ms as f64 / 1000.0),
        _ => format!("{} min {} s", ms / 60_000, (ms % 60_000) / 1000),
    }
}

/// "main · public", or "the file" for SQLite.
fn place(run: &Run) -> String {
    let mut parts = Vec::new();
    if let Some(database) = &run.database {
        parts.push(database.clone());
    }
    if let Some(schema) = &run.schema {
        parts.push(schema.clone());
    }
    if parts.is_empty() { "this file".to_owned() } else { parts.join(" · ") }
}

/// A line of the list: a day's heading, or a run.
enum Line {
    Day(String, usize),
    Run(usize),
}

/// The runs by day, newest first: a line each, drawn only where it's seen,
/// the heading of the day at the top staying there. Click picks; ⌘-click
/// and ⇧-click pick more; double-click or Enter opens; ⌥Enter inserts.
fn list(
    ui: &mut Ui,
    p: &Palette,
    tab: &mut HistoryTab,
    dialect: Dialect,
    into: Option<&str>,
    asks: &mut Vec<Ask>,
) {
    let this_year = tab.runs.first().map(|r| r.day.get(..4).unwrap_or("").to_owned()).unwrap_or_default();
    let mut lines = Vec::new();
    let mut last_day: Option<&str> = None;
    for (i, run) in tab.runs.iter().enumerate() {
        if last_day != Some(run.day.as_str()) {
            let count = tab.runs.iter().filter(|r| r.day == run.day).count();
            lines.push(Line::Day(day_heading(run, &this_year), count));
            last_day = Some(run.day.as_str());
        }
        lines.push(Line::Run(i));
    }
    let tops: Vec<f32> = lines
        .iter()
        .scan(0.0, |y, line| {
            let top = *y;
            *y += match line {
                Line::Day(..) => DAY,
                Line::Run(_) => ROW,
            };
            Some(top)
        })
        .collect();
    let total = tops.last().copied().unwrap_or(0.0) + ROW + 12.0;
    // The keys, while nothing else is being typed in: from the search, ↑ ↓,
    // Enter and ⌥Enter still act on the list (Delete and ⌘C stay its own).
    let elsewhere = ui.ctx().text_edit_focused() && !tab.in_search;
    let (list_keys, all_keys) = (!elsewhere, !ui.ctx().text_edit_focused());
    let (up, down, enter, insert, delete, copy) = ui.input_mut(|i| {
        // ⌥Enter first: a bare Enter's check lets ⌥ through.
        let insert = list_keys && i.consume_key(Modifiers::ALT, Key::Enter);
        (
            list_keys && i.consume_key(Modifiers::NONE, Key::ArrowUp),
            list_keys && i.consume_key(Modifiers::NONE, Key::ArrowDown),
            list_keys && i.consume_key(Modifiers::NONE, Key::Enter),
            insert,
            all_keys
                && (i.consume_key(Modifiers::NONE, Key::Delete)
                    || i.consume_key(Modifiers::NONE, Key::Backspace)),
            all_keys && i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
        )
    });
    let at = tab.picked.first().and_then(|id| tab.runs.iter().position(|r| r.id == *id));
    if (up || down) && !tab.runs.is_empty() {
        let next = match (at, up) {
            (Some(i), true) => i.saturating_sub(1),
            (Some(i), false) => (i + 1).min(tab.runs.len() - 1),
            (None, _) => 0,
        };
        tab.picked = vec![tab.runs[next].id];
        tab.anchor = Some(tab.runs[next].id);
        tab.reveal = true;
    }
    if enter && !tab.picked.is_empty() {
        asks.push(Ask::Open(tab.picked.clone()));
    }
    if insert && let Some(id) = tab.picked.first() {
        asks.push(Ask::Insert(*id));
    }
    if delete && !tab.picked.is_empty() {
        asks.push(Ask::Delete(tab.picked.clone()));
    }
    if copy && !tab.picked.is_empty() {
        asks.push(Ask::Copy(tab.picked.clone()));
    }
    let reveal = std::mem::take(&mut tab.reveal);
    let narrowed = tab.narrowed();
    let look = fonts::look(ui.ctx());
    let sql_font = FontId::new(look.editor.size.min(13.0), look.editor.family.clone());
    let search = tab.search.trim().to_owned();
    let output = ScrollArea::vertical()
        .id_salt(("history-list", tab.generation))
        .auto_shrink([false; 2])
        .show_viewport(ui, |ui, viewport| {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), total), Sense::hover());
            let painter = ui.painter().clone();
            let left = rect.left() + 6.0;
            let right = rect.right() - 6.0;
            for (line, top) in lines.iter().zip(&tops) {
                let y = rect.top() + top;
                let height = match line {
                    Line::Day(..) => DAY,
                    Line::Run(_) => ROW,
                };
                let row = Rect::from_min_max(pos2(left, y), pos2(right, y + height));
                if let Line::Run(i) = line
                    && reveal
                    && tab.picked.first() == Some(&tab.runs[*i].id)
                {
                    ui.scroll_to_rect(row, None);
                }
                if y + height < rect.top() + viewport.min.y || y > rect.top() + viewport.max.y {
                    continue;
                }
                match line {
                    Line::Day(label, count) => day_line(ui, p, row, label, *count),
                    Line::Run(i) => {
                        let run = &tab.runs[*i];
                        let picked = tab.picked.contains(&run.id);
                        let id = ui.make_persistent_id(("history-run", run.id));
                        let response = ui.interact(row, id, Sense::click());
                        let what = match run.source {
                            Source::Import if !run.about.is_empty() => run.about.clone(),
                            _ => one_line(&run.sql, "", usize::MAX),
                        };
                        let label =
                            format!("{} {} {what}, {}", run.clock, source_label(run), run.outcome.label());
                        response.widget_info(|| {
                            WidgetInfo::selected(egui::Role::ListBoxOption, true, picked, &label)
                        });
                        if response.clicked() {
                            let modifiers = ui.input(|i| i.modifiers);
                            pick(tab, run.id, modifiers);
                        }
                        if response.double_clicked() {
                            asks.push(Ask::Open(tab.picked.clone()));
                        }
                        let run = &tab.runs[*i];
                        let hovered = response.hovered();
                        if picked {
                            painter.rect_filled(row, 0, selected(p));
                            painter.rect_filled(
                                Rect::from_min_size(row.min, vec2(2.0, row.height())),
                                0,
                                p.accent,
                            );
                        } else if hovered {
                            painter.rect_filled(row, 0, p.hov);
                        }
                        run_line(ui, p, row, run, dialect, &sql_font, &search);
                        let ids = if picked { tab.picked.clone() } else { vec![run.id] };
                        let run_id = run.id;
                        response.context_menu(|ui| {
                            if ui
                                .button(if ids.len() > 1 {
                                    "Open Together in a New Tab"
                                } else {
                                    "Open in New Tab"
                                })
                                .clicked()
                            {
                                asks.push(Ask::Open(ids.clone()));
                            }
                            let insert = match into {
                                Some(title) => format!("Insert into {title}"),
                                None => "Insert into a New Tab".to_owned(),
                            };
                            if ids.len() == 1 && ui.button(insert).clicked() {
                                asks.push(Ask::Insert(run_id));
                            }
                            if ui.button("Copy").clicked() {
                                asks.push(Ask::Copy(ids.clone()));
                            }
                            // Only while something narrows the list: else it's in context already.
                            if narrowed && ui.button("Show in Context").clicked() {
                                tab.picked = vec![run_id];
                                asks.push(Ask::ShowInContext);
                            }
                            ui.separator();
                            if ui.button(RichText::new("Delete").color(p.err)).clicked() {
                                asks.push(Ask::Delete(ids.clone()));
                            }
                            widgets::menu_width(ui);
                        });
                    }
                }
            }
            // The day at the top keeps its heading there.
            let top = rect.top() + viewport.min.y;
            if viewport.min.y > 0.0
                && let Some((Line::Day(label, count), _)) = lines
                    .iter()
                    .zip(&tops)
                    .rfind(|(line, t)| matches!(line, Line::Day(..)) && rect.top() + **t <= top)
            {
                let pinned = Rect::from_min_size(pos2(left, top), vec2(right - left, DAY));
                painter.rect_filled(pinned.expand2(vec2(6.0, 0.0)), 0, p.surface);
                day_line(ui, p, pinned, label, *count);
            }
            viewport.max.y > total - 400.0
        });
    if output.inner && !tab.all_read && tab.asked.is_none() {
        asks.push(Ask::ReadMore);
    }
}

/// Picks a run: alone, or with ⌘ one more, or with ⇧ those between.
fn pick(tab: &mut HistoryTab, id: i64, modifiers: Modifiers) {
    if modifiers.command {
        if let Some(at) = tab.picked.iter().position(|p| *p == id) {
            tab.picked.remove(at);
        } else {
            tab.picked.push(id);
        }
        tab.anchor = Some(id);
    } else if modifiers.shift
        && let Some(anchor) = tab.anchor
        && let (Some(a), Some(b)) =
            (tab.runs.iter().position(|r| r.id == anchor), tab.runs.iter().position(|r| r.id == id))
    {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        tab.picked = tab.runs[from..=to].iter().map(|r| r.id).collect();
    } else {
        tab.picked = vec![id];
        tab.anchor = Some(id);
    }
}

/// "TODAY · 7", in the list's heading look.
fn day_line(ui: &Ui, p: &Palette, row: Rect, label: &str, count: usize) {
    let text = format!("{label} · {count}");
    let galley = caps(ui, &text, p.faint, row.width());
    ui.painter().galley(pos2(row.left() + 10.0, row.bottom() - galley.size().y - 8.0), galley, p.faint);
}

/// A run's line: its time, where it came from, its SQL on one line (an
/// Import's line about it), what it gave and how long.
fn run_line(ui: &Ui, p: &Palette, row: Rect, run: &Run, dialect: Dialect, sql_font: &FontId, search: &str) {
    let painter = ui.painter();
    let mid = row.center().y;
    let clock =
        painter.layout_no_wrap(run.clock.get(..5).unwrap_or(&run.clock).to_owned(), mono(12.0), p.faint);
    painter.galley(pos2(row.left() + 10.0, mid - clock.size().y / 2.0), clock, p.faint);
    // Where it came from, as a quiet badge, a long tab name cut short.
    const BADGE: f32 = 66.0;
    let mut source =
        LayoutJob::simple_singleline(source_label(run), FontId::new(10.5, mono(10.5).family), p.muted);
    source.wrap = TextWrapping {
        max_width: BADGE - 12.0,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let source = painter.layout_job(source);
    let badge = Rect::from_min_size(pos2(row.left() + 56.0, mid - 9.0), vec2(source.size().x + 12.0, 18.0));
    painter.rect_filled(badge, 4, p.hov);
    painter.galley(badge.center() - source.size() / 2.0, source, p.muted);
    // What it gave and how long, at the right end.
    let took = painter.layout_no_wrap(duration(run.ms), sans(12.0), p.faint);
    let took_at = row.right() - 10.0 - took.size().x.max(48.0);
    painter.galley(pos2(row.right() - 10.0 - took.size().x, mid - took.size().y / 2.0), took, p.faint);
    let color = if run.outcome.failed() { p.err } else { p.muted };
    let gave = painter.layout_no_wrap(run.outcome.label(), sans(12.0), color);
    let gave_at = took_at - 12.0 - gave.size().x;
    painter.galley(pos2(gave_at, mid - gave.size().y / 2.0), gave, color);
    // The SQL, in what's left.
    let sql_left = row.left() + 56.0 + BADGE + 10.0;
    let room = (gave_at - 12.0 - sql_left).max(40.0);
    let mut job = match run.source {
        Source::Import if !run.about.is_empty() => {
            LayoutJob::simple_singleline(run.about.clone(), sans(12.5), p.fg)
        }
        _ => {
            let width = painter.layout_no_wrap("0".to_owned(), sql_font.clone(), p.fg).size().x.max(1.0);
            let fits = (room / width) as usize;
            editor::highlight(&one_line(&run.sql, search, fits), p, dialect, sql_font)
        }
    };
    mark(&mut job, search, p.accent_tint);
    job.wrap =
        TextWrapping { max_width: room, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let galley = painter.layout_job(job);
    painter.galley(pos2(sql_left, mid - galley.size().y / 2.0), galley, p.fg);
}
