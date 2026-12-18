//! A query tab: the SQL editor; under it a run strip (Run current, or Run
//! selection while text is selected; Run all; the row limit; the AI button);
//! then the last run's results: a tab per statement, and Messages listing
//! them all (proposal 05, design/query-run-screen.html). The AI panel opens
//! beside the editor, or the whole tab: Settings → AI's Full | Editor Height
//! (proposal 07, design/ai-chat-screen.html).
//!
//! A run is one or more statements, run in order on the window's query
//! connection, stopping at the first that fails. The row limit is added to
//! the SQL itself: a SELECT without a LIMIT of its own gets one; one with its
//! own runs as written. Anything else that returns rows keeps the first rows
//! up to the limit, and counts the rest.

use std::ops::Range;
use std::time::{Duration, Instant};

use egui::{
    Align, Color32, ComboBox, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers, Panel, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};

use super::ai_panel::{self, AiPane, Event};
use super::{DIM_AFTER, STOP};
use crate::ai::chat::{Attached, Done, Message, UserMessage};
use crate::ai::prompt;
use crate::db::browse::{Row, is_numeric, is_temporal};
use crate::db::held::Lost;
use crate::db::query::{Outcome, QueryError};
use crate::db::stop::Stop;
use crate::editor::sql::{self, Dialect, Limited};
use crate::editor::{RUN, RUN_ALL, Run, SchemaIndex, SqlEditor, Target};
use crate::grid::{self, ColumnSpec, GridSource, GridState, RowState, thousands};
use crate::settings::{self, RowLimit};
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, Icon, Kind};

/// Opens and closes the AI panel: ⌘L, Ctrl+L elsewhere.
pub const AI_PANEL: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::L);

/// A statement, ready to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    /// The SQL to send: the statement, with a LIMIT added if one was.
    pub sql: String,
    /// The statement as written, which an export runs again for all its rows.
    pub statement: String,
    /// Where the statement starts in the editor's text, for error positions.
    pub start: usize,
    /// Where it ends, so Fix with AI can replace it.
    pub end: usize,
    pub line: usize,
    /// Rows to keep, when no LIMIT could be added; `None` keeps them all.
    pub keep: Option<usize>,
    /// The LIMIT added to the SQL, if one was.
    pub limit_added: Option<usize>,
    /// Whether it changes data or schema.
    pub writes: bool,
}

pub struct QueryTab {
    /// Its number in this window: "Query 1".
    pub id: u64,
    /// Its state between frames is kept under this, unique across every window
    /// (two windows' Query 1s shared one editor's cursor until 2026-12-10).
    key: u64,
    pub title: String,
    pub editor: SqlEditor,
    dialect: Dialect,
    /// The server's name, for the AI.
    server: &'static str,
    limit: RowLimit,
    run: Option<Execution>,
    /// What can stop the run, while there is one.
    pub stop: Option<Stop>,
    /// Stop was asked for and the server hasn't answered yet.
    pub stopping: bool,
    /// Stop was clicked, for the workspace to act on.
    stop_clicked: bool,
    runs: u64,
    /// The statements in the editor, counted when its text last changed:
    /// (a hash of the text, the count).
    counted: Option<(u64, usize)>,
    /// Said in the run strip when a run had nothing to run.
    nothing: bool,
    pub ai: AiPane,
}

struct Execution {
    id: u64,
    steps: Vec<Step>,
    shown: Shown,
    started: Instant,
    /// Kept in history once it finished (QRY-15).
    kept: bool,
}

struct Step {
    plan: Planned,
    state: State,
    columns: Vec<ColumnSpec>,
    grid: GridState,
    fix: Fix,
}

/// How far Fix with AI has gone for a failed statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fix {
    None,
    /// Asked, as this message of the AI thread.
    Asked {
        message: usize,
    },
    /// The AI's fix replaced the statement in the editor.
    Put,
}

enum State {
    Waiting,
    Running(Instant),
    Done(Outcome),
    Failed(QueryError),
    /// Not run: an earlier statement failed.
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Step(usize),
    Messages,
}

/// What the tab asks of the workspace this frame.
#[derive(Default)]
pub struct TabRequest {
    /// Statements to run, in order.
    pub run: Option<Vec<Planned>>,
    /// Tables the query names whose columns autocomplete doesn't know yet.
    pub wants_columns: Vec<String>,
    /// The row limit was changed: new tabs start with it from now on.
    pub limit: Option<RowLimit>,
    /// A question for the AI.
    pub ask: Option<AiAsk>,
    /// Open Settings at its AI section.
    pub open_settings: bool,
    /// Stop the run.
    pub stop: bool,
    /// A message for the status bar.
    pub notice: Option<String>,
    /// Export… was clicked over the results.
    pub export: bool,
}

/// A question the tab's AI thread asks, for the workspace to send.
pub struct AiAsk {
    /// The question's place in the thread.
    pub message: usize,
    pub words: String,
    pub attached: Option<Attached>,
}

impl QueryTab {
    pub fn new(id: u64, dialect: Dialect, server: &'static str, limit: RowLimit) -> Self {
        let key = super::next_tab_key();
        Self {
            id,
            key,
            title: format!("Query {id}"),
            editor: SqlEditor::new(egui::Id::unique(("query-editor", key)), "", dialect),
            dialect,
            server,
            limit,
            run: None,
            runs: 0,
            counted: None,
            nothing: false,
            stop: None,
            stopping: false,
            stop_clicked: false,
            // Open from the start: the AI is to hand in every query tab
            // (asked for 2026-12-13). ⌘L and Ask AI still put it away.
            ai: AiPane { open: true, ..AiPane::default() },
        }
    }

    /// How many rows its runs bring back.
    pub fn limit(&self) -> RowLimit {
        self.limit
    }

    pub fn is_running(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| r.steps.iter().any(|s| matches!(s.state, State::Waiting | State::Running(_))))
    }

    /// Starts a run of these statements; returns its id, which the
    /// workspace's messages about it carry.
    pub fn started(&mut self, plan: Vec<Planned>) -> u64 {
        self.runs += 1;
        let steps = plan
            .into_iter()
            .map(|plan| Step {
                plan,
                state: State::Waiting,
                columns: Vec::new(),
                grid: GridState::default(),
                fix: Fix::None,
            })
            .collect();
        self.run = Some(Execution {
            id: self.runs,
            steps,
            shown: Shown::Step(0),
            started: Instant::now(),
            kept: false,
        });
        self.stopping = false;
        self.runs
    }

    pub fn step_started(&mut self, run: u64, index: usize) {
        if let Some(step) = self.step(run, index) {
            step.state = State::Running(Instant::now());
        }
    }

    /// A statement finished. A failure skips the rest and brings its tab forward.
    pub fn step_done(&mut self, run: u64, index: usize, result: Result<Outcome, QueryError>) {
        let dialect = self.dialect;
        let Some(step) = self.step(run, index) else { return };
        step.grid = GridState::default();
        step.state = match result {
            Ok(outcome) => {
                step.columns = column_specs(&outcome, dialect);
                State::Done(outcome)
            }
            Err(error) => State::Failed(error),
        };
        let failed = matches!(step.state, State::Failed(_));
        let Some(run) = &mut self.run else { return };
        if failed {
            for step in &mut run.steps[index + 1..] {
                step.state = State::Skipped;
            }
            run.shown = Shown::Step(index);
        }
    }

    /// The run just finished, once, for history (QRY-15): its SQL as
    /// written, a script's statements together, what it gave, and how long.
    /// The last run, once, when every statement in it is done: its SQL, what
    /// it gave, how long it took, and whether any of it changes data or schema.
    pub fn finished_run(&mut self) -> Option<(String, crate::history::Outcome, u64, bool)> {
        use crate::history::Outcome as Gave;
        let run = self.run.as_mut()?;
        let busy = run.steps.iter().any(|s| matches!(s.state, State::Waiting | State::Running(_)));
        if run.kept || busy || run.steps.is_empty() {
            return None;
        }
        run.kept = true;
        let sql = match run.steps.as_slice() {
            [one] => one.plan.statement.trim().to_owned(),
            steps => steps
                .iter()
                .map(|s| format!("{};", s.plan.statement.trim().trim_end_matches(';').trim_end()))
                .collect::<Vec<_>>()
                .join("\n\n"),
        };
        let failed = run.steps.iter().find_map(|s| match &s.state {
            State::Failed(error) => Some(error),
            _ => None,
        });
        let outcome = match (failed, run.steps.as_slice()) {
            (Some(error), _) if error.is_stopped() => Gave::Stopped,
            (Some(error), _) => Gave::Failed(error.failure.message.clone()),
            (None, [one]) => match &one.state {
                State::Done(o) if !o.columns.is_empty() => Gave::Rows(o.total),
                State::Done(o) if o.affected > 0 => Gave::Changed(o.affected),
                _ => Gave::Done,
            },
            (None, steps) => Gave::Ran(steps.len() as u64),
        };
        let ms = u64::try_from(run.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let writes = run.steps.iter().any(|s| s.plan.writes);
        Some((sql, outcome, ms, writes))
    }

    fn step(&mut self, run: u64, index: usize) -> Option<&mut Step> {
        self.run.as_mut().filter(|r| r.id == run)?.steps.get_mut(index)
    }

    /// A one-line account of the last run, for the status bar.
    /// The result tab in front, after a run of several statements: its line
    /// and what it did. Otherwise, or with Messages in front, the run's totals.
    pub fn summary(&self) -> String {
        if let Some(run) = &self.run
            && run.steps.len() > 1
            && let Shown::Step(index) = run.shown
            && let Some(step) = run.steps.get(index)
        {
            let what = match &step.state {
                State::Done(outcome) => describe(outcome, step.plan.limit_added),
                State::Failed(error) if error.is_stopped() => "stopped".to_owned(),
                State::Failed(error) if error.lost.is_some() => "not run: the connection dropped".to_owned(),
                State::Failed(error) => format!("failed: {}", error.failure.message),
                State::Running(started) => format!("running {:.1} s", started.elapsed().as_secs_f32()),
                State::Waiting | State::Skipped => "not run".to_owned(),
            };
            return format!("{} · line {} · {what}", self.title, step.plan.line);
        }
        match self.run_status() {
            Some((status, _)) => format!("{} · {status}", self.title),
            None => format!("{} · not run yet", self.title),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, p: &Palette, schema: &SchemaIndex) -> TabRequest {
        let mut request = TabRequest::default();
        let mut asked = None;
        let ai = settings::ai(ui.ctx());
        // Fix with AI shows only when the AI can be asked here.
        let ai_ready = ai_panel::blocker(ui.ctx()).is_none();
        let mut fix = None;
        // Full height: the panel first, so it takes the tab's whole height;
        // otherwise after the results, so it only runs beside the editor.
        let mut events = Vec::new();
        if self.ai.open && ai.full_height {
            events = self.ai_side(ui, p);
        }
        let mut toggle = false;
        // The splitter goes as high as leaves about two lines of the editor to type in.
        let highest = (ui.available_height() - 55.0).max(130.0);
        Panel::bottom(("query-results", self.key))
            .resizable(true)
            .default_size(300.0)
            .size_range(130.0..=highest)
            .frame(Frame::new().fill(p.surface))
            .show(ui, |ui| {
                // Fill the panel: a resizable panel takes its content's height
                // and keeps it, so a one-line hint would shrink it for good.
                ui.set_min_height(ui.available_height());
                ui.spacing_mut().item_spacing.y = 0.0;
                let (run, limit, ai_button) = self.run_strip(ui, p);
                asked = run;
                request.limit = limit;
                toggle = ai_button;
                fix = self.results(ui, p, ai_ready, &mut request);
            });
        if self.ai.open && !ai.full_height {
            events = self.ai_side(ui, p);
        }
        if toggle {
            self.toggle_ai();
        }
        // It stops short of the splitter above the results, so that a press there moves it.
        let mut room = ui.available_rect_before_wrap();
        room.max.y = (room.max.y - ui.style().interaction.resize_grab_radius_side).max(room.min.y);
        let room = egui::UiBuilder::new().max_rect(room);
        let output = ui.scope_builder(room, |ui| self.editor.show(ui, p, schema)).inner;
        self.track_selection(ui.ctx());
        self.handle(events, ui.ctx(), &mut request);
        if let Some(index) = fix {
            self.fix(index, &mut request);
        }
        request.wants_columns = output.wants_columns;
        request.stop = std::mem::take(&mut self.stop_clicked);
        let asked = asked.or(output.run.map(|run| (run, self.editor.target(ui.ctx()))));
        if let Some((run, target)) = asked
            && !self.is_running()
        {
            request.run = self.plan(run, target);
            self.nothing = request.run.is_none();
        }
        request
    }

    pub fn ai_open(&self) -> bool {
        self.ai.open
    }

    /// What Run Current goes by when text is selected.
    pub fn run_name(&self, ctx: &egui::Context) -> Option<&'static str> {
        matches!(self.editor.target(ctx), Target::Selection(_)).then_some("Run Selection")
    }

    pub fn editor_focused(&self, ctx: &egui::Context) -> bool {
        self.editor.has_focus(ctx)
    }

    /// The grid of the statement whose results are showing.
    pub fn shown_grid(&self) -> Option<&GridState> {
        let run = self.run.as_ref()?;
        let Shown::Step(index) = run.shown else { return None };
        run.steps.get(index).filter(|step| !step.columns.is_empty()).map(|step| &step.grid)
    }

    /// The results showing, for export: the statement as it ran, and what it returned.
    pub fn shown_result(&self) -> Option<(&Planned, &Outcome)> {
        let run = self.run.as_ref()?;
        let Shown::Step(index) = run.shown else { return None };
        let step = run.steps.get(index)?;
        match &step.state {
            State::Done(outcome) if !step.columns.is_empty() => Some((&step.plan, outcome)),
            _ => None,
        }
    }

    pub fn shown_grid_mut(&mut self) -> Option<&mut GridState> {
        let run = self.run.as_mut()?;
        let Shown::Step(index) = run.shown else { return None };
        run.steps.get_mut(index).filter(|step| !step.columns.is_empty()).map(|step| &mut step.grid)
    }

    pub fn toggle_ai(&mut self) {
        self.ai.open = !self.ai.open;
        self.ai.focus = self.ai.open;
    }

    /// The AI panel, on the right. It gives way in a narrow window, so the
    /// editor keeps room for the run strip's top line ([`editor_room`]), down
    /// to [`AI_PANEL_SMALLEST`]; the width dragged to comes back once there's
    /// room again (2026-12-12).
    fn ai_side(&mut self, ui: &mut Ui, p: &Palette) -> Vec<Event> {
        let (id, dialect, server) = (self.key, self.dialect, self.server);
        let salt = ("ai-panel", id);
        let most = (ui.available_width() - editor_room(ui)).clamp(AI_PANEL_SMALLEST, AI_PANEL_MOST);
        let least = AI_PANEL_LEAST.min(most);
        let shown = self.ai.width.unwrap_or(AI_PANEL_USUAL).clamp(least, most);
        // egui keeps the width it last showed, a narrow window's included: the
        // width to show goes in its place, as the panel works it out (its id
        // from this Ui's and the salt).
        let panel_id = ui.scope_id().with_salt(egui::IdSalt::new(salt));
        if let Some(mut state) = egui::PanelState::load(ui.ctx(), panel_id)
            && (state.outer_rect.width() - shown).abs() > 0.5
        {
            state.outer_rect.min.x = state.outer_rect.max.x - shown;
            ui.ctx().data_mut(|d| d.insert_persisted(panel_id, state));
        }
        let panel = Panel::right(salt)
            .resizable(true)
            .default_size(shown)
            .size_range(least..=most)
            .frame(Frame::new().fill(p.panel))
            .show(ui, |ui| self.ai.show(ui, p, id, dialect, server));
        // Any other width is one dragged to.
        let width = panel.response.rect.width();
        if (width - shown).abs() > 0.5 {
            self.ai.width = Some(width);
        }
        panel.inner
    }

    /// What the next question goes with: the editor's selection while it
    /// has focus, kept once the focus moves to the panel (egui drops an
    /// unfocused selection, so the editor paints it faintly instead).
    fn track_selection(&mut self, ctx: &egui::Context) {
        if self.editor.has_focus(ctx) {
            self.ai.attached = match self.editor.target(ctx) {
                Target::Selection(range) => Attached::new(&self.editor.text, range),
                Target::Statement(_) => None,
            };
        } else if self
            .ai
            .attached
            .as_ref()
            .is_some_and(|a| self.editor.text.get(a.range.clone()) != Some(a.text.as_str()))
        {
            self.ai.attached = None;
        }
        let kept = self.ai.attached.as_ref().filter(|_| self.ai.open).map(|a| a.range.clone());
        self.editor.keep_selection(kept);
    }

    fn handle(&mut self, events: Vec<Event>, ctx: &egui::Context, request: &mut TabRequest) {
        for event in events {
            match event {
                Event::Send { shown, words } => {
                    let attached = self.ai.attached.clone();
                    request.ask = self.ask(shown, words, attached).or(request.ask.take());
                }
                Event::Retry(question) => {
                    let Some(Message::User(user)) = self.ai.thread.messages.get(question) else { continue };
                    let (shown, words, attached) =
                        (user.shown.clone(), user.words.clone(), user.attached.clone());
                    // The failed question and its error go, when they're the last thing said.
                    if question + 2 == self.ai.thread.messages.len() {
                        self.ai.thread.messages.truncate(question);
                    }
                    request.ask = self.ask(shown, words, attached);
                }
                Event::Stop => {
                    if let Some(task) = self.ai.task.take() {
                        task.abort();
                    }
                    self.ai.thread.stop();
                }
                Event::NewChat => {
                    self.ai.thread.clear();
                    self.ai.schema = None;
                }
                Event::Close => self.ai.open = false,
                Event::OpenSettings => request.open_settings = true,
                Event::Replace { message, card } => self.replace(ctx, message, card),
                Event::Insert { message, card } => self.insert(ctx, message, card),
                Event::Copy { message, card } => {
                    if let Some(card) = self.ai.thread.card_mut(message, card) {
                        ctx.copy_text(card.sql.clone());
                        request.notice = Some("Copied the SQL".into());
                    }
                }
                Event::DropAttachment => self.ai.attached = None,
            }
        }
    }

    /// Adds a question to the thread, for the workspace to send.
    fn ask(&mut self, shown: String, words: String, attached: Option<Attached>) -> Option<AiAsk> {
        let thread = &mut self.ai.thread;
        if thread.busy.is_some() {
            return None;
        }
        let message = thread.messages.len();
        let sent = prompt::question(&words, attached.as_ref(), None);
        thread.messages.push(Message::User(UserMessage {
            shown,
            words: words.clone(),
            sent,
            attached: attached.clone(),
            failed: false,
        }));
        thread.busy = Some((Instant::now(), "Thinking…"));
        Some(AiAsk { message, words, attached })
    }

    /// Fix with AI on a failed statement (AI-1): asks the AI panel for a
    /// corrected statement, sending the statement and the database's error.
    /// Asked once per failure; after that it just shows the panel.
    fn fix(&mut self, index: usize, request: &mut TabRequest) {
        self.ai.open = true;
        let Some(step) = self.run.as_ref().and_then(|run| run.steps.get(index)) else { return };
        let State::Failed(error) = &step.state else { return };
        if step.fix != Fix::None {
            return;
        }
        let text = &self.editor.text;
        let Some(attached) = Attached::failed_statement(text, step.plan.start..step.plan.end) else { return };
        let place = error.position.map_or_else(String::new, |offset| {
            let (line, column) = sql::line_col(text, step.plan.start + offset);
            format!(" (line {line}, column {column})")
        });
        let words = prompt::fix(self.server, &error.failure.message, &place, error.failure.hint.as_deref());
        let shown = format!("Fix line {}: {}", step.plan.line, error.failure.message);
        let Some(ask) = self.ask(shown, words, Some(attached)) else { return };
        if let Some(step) = self.run.as_mut().and_then(|run| run.steps.get_mut(index)) {
            step.fix = Fix::Asked { message: ask.message };
        }
        request.ask = Some(ask);
    }

    /// A card's SQL in place of the SQL its question was about.
    fn replace(&mut self, ctx: &egui::Context, message: usize, card: usize) {
        let Some(Message::Ai(reply)) = self.ai.thread.messages.get(message) else { return };
        let (Some(about), Some(sql)) = (reply.about.clone(), reply.cards().nth(card).map(|c| c.sql.clone()))
        else {
            return;
        };
        let text = &self.editor.text;
        // Where it was, or, if the text around it changed, the one place it is now.
        let range = if text.get(about.range.clone()) == Some(about.text.as_str()) {
            Some(about.range.clone())
        } else {
            let found: Vec<usize> = text.match_indices(about.text.as_str()).map(|(i, _)| i).collect();
            (found.len() == 1).then(|| found[0]..found[0] + about.text.len())
        };
        let Some(range) = range else {
            self.ai.thread.messages.push(Message::Note {
                text: "The selected SQL has changed since, so it wasn't replaced. Insert or copy it instead."
                    .into(),
                ok: false,
                tip: None,
            });
            return;
        };
        // The selection's own trailing space and newlines stay; and a `;` the
        // editor already has after it (a statement's range stops short of
        // it) isn't doubled.
        let trail = &about.text[about.text.trim_end().len()..];
        let mut sql = sql.trim_end();
        if self.editor.text.get(range.end..).is_some_and(|rest| rest.starts_with(';')) {
            sql = sql.strip_suffix(';').unwrap_or(sql).trim_end();
        }
        let with = format!("{sql}{trail}");
        self.editor.replace(ctx, range, &with);
        self.ai.attached = None;
        if let Some(card) = self.ai.thread.card_mut(message, card) {
            card.done = Some(Done::Replaced);
        }
        // An answer to Fix with AI: the failed tab says the fix is in.
        let question = self.ai.thread.messages[..message].iter().rposition(|m| matches!(m, Message::User(_)));
        if let (Some(question), Some(run)) = (question, &mut self.run) {
            for step in &mut run.steps {
                if step.fix == (Fix::Asked { message: question }) {
                    step.fix = Fix::Put;
                }
            }
        }
    }

    /// A card's SQL into the editor: below the SQL its question was about,
    /// or at the cursor.
    fn insert(&mut self, ctx: &egui::Context, message: usize, card: usize) {
        let Some(Message::Ai(reply)) = self.ai.thread.messages.get(message) else { return };
        let Some(sql) = reply.cards().nth(card).map(|c| c.sql.clone()) else { return };
        let text = &self.editor.text;
        let at = match &reply.about {
            Some(a) if text.get(a.range.clone()) == Some(a.text.as_str()) => a.range.end,
            _ => self.editor.cursor(ctx),
        };
        let (at, with) = insertion(text, at, &sql);
        self.editor.replace(ctx, at..at, &with);
        if let Some(card) = self.ai.thread.card_mut(message, card) {
            card.done = Some(Done::Inserted);
        }
    }

    /// The statements a run covers, ready to send. `target` is what Run
    /// current aims at, taken when it was asked for: a click on a button
    /// moves focus, and the editor's selection goes with it.
    fn plan(&self, run: Run, target: Target) -> Option<Vec<Planned>> {
        let text = &self.editor.text;
        let ranges: Vec<Range<usize>> = match run {
            Run::All => sql::statements(text, self.dialect),
            Run::Current => {
                let (Target::Selection(within) | Target::Statement(within)) = target;
                sql::statements(&text[within.clone()], self.dialect)
                    .into_iter()
                    .map(|r| r.start + within.start..r.end + within.start)
                    .collect()
            }
        };
        let plan: Vec<Planned> = ranges.into_iter().map(|range| self.planned(range)).collect();
        (!plan.is_empty()).then_some(plan)
    }

    fn planned(&self, range: Range<usize>) -> Planned {
        let text = &self.editor.text;
        let statement = &text[range.clone()];
        let (sql, keep, limit_added) = match self.limit.0 {
            None => (statement.to_owned(), None, None),
            Some(n) => match sql::limit(statement, n, self.dialect) {
                Limited::Added(limited) => (limited, None, Some(n)),
                Limited::Own => (statement.to_owned(), None, None),
                Limited::No => (statement.to_owned(), Some(n), None),
            },
        };
        Planned {
            sql,
            statement: statement.to_owned(),
            start: range.start,
            end: range.end,
            line: sql::line_col(text, range.start).0,
            keep,
            limit_added,
            writes: sql::is_write(statement, self.dialect),
        }
    }

    /// Run current (or Run selection), Run all and the row limit on the left;
    /// the run's progress or totals, then the AI button, on the right. What
    /// fits is worked out first ([`Fit`]), so nothing runs under the AI button.
    /// Returns the run asked for, a new row limit, and whether the AI button
    /// was clicked.
    fn run_strip(&mut self, ui: &mut Ui, p: &Palette) -> (Option<(Run, Target)>, Option<RowLimit>, bool) {
        let mut asked = None;
        let mut limit = None;
        let mut ai_clicked = false;
        Frame::new().fill(p.panel).inner_margin(Margin::symmetric(12, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.x = 8.0;
            let ctx = ui.ctx().clone();
            let target = self.editor.target(&ctx);
            let selection = matches!(target, Target::Selection(_));
            let label = if selection { "Run selection" } else { "Run current" };
            let key = |shortcut| widgets::shortcut_label(&ctx, shortcut);
            let keys = Keys { run: key(&RUN), all: key(&RUN_ALL), stop: key(&STOP), ai: key(&AI_PANEL) };
            // Only once a run is slow, so a quick one doesn't flash it.
            let slow = self.run.as_ref().is_some_and(|run| run.started.elapsed() >= DIM_AFTER);
            let stop = self.is_running() && slow;
            let status = self.status_text();
            // Off the Mac the run keys are words ("Ctrl+Shift+Enter"), too long to
            // read inside a button: there they're in the tooltips and the hint
            // under the strip only (asked for 2026-12-12). Ask AI keeps its key.
            let run_keys = ctx.os().is_mac();
            let fit = Fit::for_width(ui, label, &keys, run_keys, stop, &status.0, ui.available_width());
            let mut ai = |ui: &mut Ui, this: &mut Self| {
                let shown = match fit {
                    Fit::All | Fit::NoRunKeys => AiShown::Keyed(&keys.ai),
                    Fit::NoAiKey | Fit::NoLimitWord => AiShown::Plain,
                    Fit::AiSpark | Fit::TwoLines => AiShown::Spark,
                };
                let more = Some("Ask about your SQL, or have it written");
                let button = ai_button(ui, p, this.ai.open, shown)
                    .on_hover_ui(widgets::key_tip(p, "AI panel", &keys.ai, more));
                ai_clicked = button.clicked();
            };
            if fit == Fit::TwoLines {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ai(ui, self);
                        ui.add_space(4.0);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            asked = self.run_buttons(ui, p, label, &keys, false, &target);
                        });
                    });
                });
                ui.add_space(6.0);
                // Stop on this line: the top one has room for the run buttons only.
                ui.horizontal(|ui| {
                    limit = self.limit_box(ui, p, true);
                    if stop {
                        self.stop_button(ui, p, &keys);
                    }
                    status_line(ui, p, &status);
                });
                return;
            }
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // The AI button first, so it keeps its place at the right end.
                    ai(ui, self);
                    ui.add_space(4.0);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        asked = self.run_buttons(ui, p, label, &keys, run_keys && fit == Fit::All, &target);
                        ui.add_space(6.0);
                        limit = self.limit_box(ui, p, fit <= Fit::NoAiKey);
                        if stop {
                            self.stop_button(ui, p, &keys);
                        }
                        status_line(ui, p, &status);
                    });
                });
            });
        });
        let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(1.0, p.border));
        (asked, limit, ai_clicked)
    }

    /// Run current (or Run selection) and Run all, with their keys when there's
    /// room; their tooltips say them when not.
    fn run_buttons(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        label: &str,
        keys: &Keys,
        with_keys: bool,
        target: &Target,
    ) -> Option<(Run, Target)> {
        let idle = !self.is_running();
        let mut asked = None;
        for (run, text, key, kind) in
            [(Run::Current, label, &keys.run, Kind::Primary), (Run::All, "Run all", &keys.all, Kind::Outline)]
        {
            let shown = with_keys.then_some(key.as_str());
            let button = widgets::button_with_key(ui, p, kind, text, shown, idle);
            let button =
                if with_keys { button } else { button.on_hover_ui(widgets::key_tip(p, text, key, None)) };
            if button.clicked() {
                asked = Some((run, target.clone()));
            }
        }
        asked
    }

    /// The row limit's dropdown, after the word Limit when there's room for it.
    fn limit_box(&mut self, ui: &mut Ui, p: &Palette, word: bool) -> Option<RowLimit> {
        if word {
            ui.label(RichText::new("Limit").font(sans(12.0)).color(p.muted));
        }
        let chosen = ComboBox::from_id_salt(("row-limit", self.key))
            .icon(widgets::dropdown_chevron(p.muted))
            .selected_text(RichText::new(limit_label(self.limit)).font(sans(12.5)))
            .width(LIMIT_WIDTH)
            // Tall enough for every choice: no scrolling to reach "No limit".
            .height(320.0)
            .show_ui(ui, |ui| {
                let mut picked = None;
                for choice in RowLimit::CHOICES {
                    let text = RichText::new(limit_label(choice)).font(sans(12.5));
                    if ui.selectable_label(self.limit == choice, text).clicked() {
                        picked = Some(choice);
                    }
                }
                picked
            });
        ui.ctx().accesskit_node_builder(chosen.response.id, |node| node.set_label("Row limit"));
        chosen
            .response
            .on_hover_text("Rows shown at most. Queries without a LIMIT get this one added; queries with their own run as written.");
        let choice = chosen.inner.flatten().filter(|c| *c != self.limit)?;
        self.limit = choice;
        Some(choice)
    }

    /// Stop, once a run is slow. No key on it, however roomy: "Ctrl+Period"
    /// would crowd what's beside it.
    fn stop_button(&mut self, ui: &mut Ui, p: &Palette, keys: &Keys) {
        let stop = widgets::button(ui, p, Kind::Outline, "Stop", !self.stopping)
            .on_hover_ui(widgets::key_tip(p, "Stop this run", &keys.stop, None));
        self.stop_clicked = stop.clicked();
    }

    /// The run's progress or totals, or how many statements there are; and
    /// whether a run is going.
    fn status_text(&mut self) -> (String, bool) {
        match self.run_status() {
            Some(status) => status,
            None if self.nothing => ("Nothing to run there".to_owned(), false),
            None => (plural(self.statement_count(), "statement"), false),
        }
    }

    /// How many statements the editor holds, counted again only when its text changes.
    fn statement_count(&mut self) -> usize {
        let hash = egui::util::hash(&self.editor.text);
        match self.counted {
            Some((h, n)) if h == hash => n,
            _ => {
                let n = sql::statements(&self.editor.text, self.dialect).len();
                self.counted = Some((hash, n));
                n
            }
        }
    }

    /// The run's progress or totals, and whether it's still going.
    fn run_status(&self) -> Option<(String, bool)> {
        let run = self.run.as_ref()?;
        let total = run.steps.len();
        if let Some((index, started)) = run.steps.iter().enumerate().find_map(|(i, s)| match s.state {
            State::Running(started) => Some((i, started)),
            _ => None,
        }) {
            let secs = started.elapsed().as_secs_f32();
            let text = if self.stopping {
                format!("Stopping… {secs:.1} s")
            } else if total > 1 {
                format!("Running statement {} of {total}… {secs:.1} s", index + 1)
            } else {
                format!("Running… {secs:.1} s")
            };
            return Some((text, true));
        }
        if self.is_running() {
            return Some(("Starting…".to_owned(), true));
        }
        if let Some(failed) = run.steps.iter().find(|s| matches!(s.state, State::Failed(_))) {
            let ran = run.steps.iter().filter(|s| matches!(s.state, State::Done(_))).count();
            let stopped = matches!(&failed.state, State::Failed(error) if error.is_stopped());
            let lost = matches!(&failed.state, State::Failed(error) if error.lost.is_some());
            let text = if lost {
                format!("Not run at line {}", failed.plan.line)
            } else if total > 1 {
                format!("{ran} of {total} ran · stopped at line {}", failed.plan.line)
            } else if stopped {
                format!("Stopped at line {}", failed.plan.line)
            } else {
                format!("Failed at line {}", failed.plan.line)
            };
            return Some((text, false));
        }
        let results = run.steps.iter().filter(|s| !s.columns.is_empty()).count();
        let elapsed: Duration = run
            .steps
            .iter()
            .filter_map(|s| if let State::Done(o) = &s.state { Some(o.elapsed) } else { None })
            .sum();
        let text = if total == 1 {
            match &run.steps[0].state {
                State::Done(outcome) => describe(outcome, run.steps[0].plan.limit_added),
                _ => String::new(),
            }
        } else {
            format!("{} · {} · {}", plural(total, "statement"), plural(results, "result"), millis(elapsed))
        };
        Some((text, false))
    }

    /// The last run's results. `ai_ready` offers Fix with AI on a failed
    /// statement; returns the statement it was asked for, by its index.
    fn results(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        ai_ready: bool,
        request: &mut TabRequest,
    ) -> Option<usize> {
        let busy = self.ai.thread.busy.is_some();
        let mut fix = None;
        let Some(run) = &mut self.run else {
            Frame::new().inner_margin(Margin::symmetric(14, 14)).show(ui, |ui| {
                let keys = format!(
                    "{} runs the statement under the cursor, or the selection. {} runs them all.",
                    widgets::shortcut_label(ui.ctx(), &RUN),
                    widgets::shortcut_label(ui.ctx(), &RUN_ALL)
                );
                ui.label(RichText::new(keys).font(sans(12.0)).color(p.muted));
            });
            return None;
        };
        let exportable = match run.shown {
            Shown::Step(index) => run
                .steps
                .get(index)
                .is_some_and(|step| matches!(step.state, State::Done(_)) && !step.columns.is_empty()),
            Shown::Messages => false,
        };
        // The statements' tabs, and Export… at the end.
        Frame::new().inner_margin(Margin { left: 10, right: 10, top: 6, bottom: 0 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                // As tall as the button, whether or not it's there.
                ui.set_min_height(32.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if exportable && widgets::button(ui, p, Kind::Ghost, "Export…", true).clicked() {
                        request.export = true;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Max), |ui| result_tabs(ui, p, run));
                });
            });
        });
        let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(1.0, p.border));

        let mut show_at = None;
        match run.shown {
            Shown::Messages => fix = messages(ui, p, &run.steps, ai_ready && !busy),
            Shown::Step(index) => {
                let step = run.steps.get_mut(index)?;
                match &step.state {
                    State::Waiting | State::Skipped => {}
                    State::Running(started) => {
                        let text = format!("Running… {:.1} s", started.elapsed().as_secs_f32());
                        pad(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                                ui.label(RichText::new(text).font(sans(12.0)).color(p.muted));
                            });
                        });
                    }
                    // Rows, time and the LIMIT added are in the status bar.
                    State::Done(outcome) if !step.columns.is_empty() => {
                        let mut source = Results { rows: &outcome.rows };
                        let output =
                            grid::show(ui, p, "Query results", &step.columns, &mut step.grid, &mut source);
                        if let Some(copy) = output.copy_as {
                            let columns = super::export::query_columns(outcome, self.dialect);
                            let into = super::export::from_table(&step.plan.statement, self.dialect);
                            request.notice =
                                Some(super::export::copy_as(ui.ctx(), &copy, &columns, self.dialect, &into));
                        } else if output.message.is_some() {
                            request.notice = output.message;
                        }
                    }
                    State::Done(outcome) => {
                        pad(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (icon, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                Icon::Check.paint(ui.painter(), icon.center(), p.ok);
                                let text = describe(outcome, None);
                                ui.label(RichText::new(text).font(sans(13.0)).color(p.fg));
                            });
                        });
                    }
                    State::Failed(error) => {
                        let at = error.position.map(|offset| step.plan.start + offset);
                        pad(ui, |ui| {
                            let place = at.map(|at| {
                                let (line, column) = sql::line_col(&self.editor.text, at);
                                format!(" (line {line}, column {column})")
                            });
                            let title = format!("{}{}", error.failure.message, place.unwrap_or_default());
                            // Settings lost are amber: nothing's undone, but what follows may
                            // run differently; a lost transaction is red, as a failure is.
                            let colors = if error.is_stopped() {
                                (p.muted, p.hov)
                            } else if error.lost == Some(Lost::Settings) {
                                (p.accent, p.accent_tint)
                            } else {
                                (p.err, p.err_tint)
                            };
                            widgets::banner(ui, colors, &title, error.failure.hint.as_deref());
                            let offer = ai_ready && error.fixable;
                            if at.is_some() || offer || step.fix == Fix::Put {
                                ui.add_space(6.0);
                                // Sized to the buttons, so they sit right under the error.
                                ui.horizontal(|ui| {
                                    if at.is_some()
                                        && widgets::button(ui, p, Kind::Outline, "Show in editor", true)
                                            .clicked()
                                    {
                                        show_at = at;
                                    }
                                    // The AI's fix is in, or a button to ask for it or to see it.
                                    let button = match step.fix {
                                        Fix::Put => {
                                            let run = widgets::shortcut_label(ui.ctx(), &RUN);
                                            ui.label(RichText::new("✓").font(semibold(12.5)).color(p.ok));
                                            let note =
                                                format!("The AI's fix is in the editor. {run} runs it.");
                                            ui.label(RichText::new(note).font(sans(12.5)).color(p.muted));
                                            None
                                        }
                                        // Brings the panel back if it was closed.
                                        Fix::Asked { .. } if offer => {
                                            Some(("Fix is in the AI panel", false, true))
                                        }
                                        Fix::None if offer => Some(("Fix with AI", true, !busy)),
                                        _ => None,
                                    };
                                    if let Some((label, primary, enabled)) = button
                                        && fix_button(ui, p, label, primary, enabled).clicked()
                                    {
                                        fix = Some(index);
                                    }
                                });
                            }
                        });
                    }
                }
            }
        }
        if let Some(at) = show_at {
            self.editor.place_cursor(at);
        }
        fix
    }
}

/// A tab for each statement of the run that has started, then Messages.
fn result_tabs(ui: &mut Ui, p: &Palette, run: &mut Execution) {
    ScrollArea::horizontal().id_salt("result-tabs").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (index, step) in run.steps.iter().enumerate() {
                let mark = match &step.state {
                    State::Waiting | State::Skipped => continue,
                    State::Running(_) => Mark::Busy,
                    // Stopping was asked for: nothing's wrong.
                    State::Failed(error) if error.is_stopped() => Mark::None,
                    State::Failed(_) => Mark::Failed,
                    State::Done(_) => Mark::None,
                };
                let count = (!step.columns.is_empty())
                    .then(|| match &step.state {
                        State::Done(outcome) => {
                            Some(format!("rows: {}", thousands(outcome.rows.len() as u64)))
                        }
                        _ => None,
                    })
                    .flatten();
                let label = format!("Line {}", step.plan.line);
                let selected = run.shown == Shown::Step(index);
                if result_tab(ui, p, &label, count.as_deref(), mark, selected).clicked() {
                    run.shown = Shown::Step(index);
                }
            }
            let failed = run.steps.iter().any(|s| matches!(&s.state, State::Failed(e) if !e.is_stopped()));
            let mark = if failed { Mark::Failed } else { Mark::None };
            if result_tab(ui, p, "Messages", None, mark, run.shown == Shown::Messages).clicked() {
                run.shown = Shown::Messages;
            }
        });
    });
}

/// Fix with AI: a spark, then the label. `primary` when it's the next
/// thing to do; outlined once asked.
fn fix_button(ui: &mut Ui, p: &Palette, label: &str, primary: bool, enabled: bool) -> egui::Response {
    let font = if primary { semibold(12.5) } else { sans(12.5) };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let size = vec2(12.0 + 14.0 + 6.0 + galley.size().x + 14.0, 32.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let hovered = enabled && response.hovered();
    let (fill, stroke, text, icon) = if primary {
        (p.accent, Stroke::NONE, p.accent_ink, p.accent_ink)
    } else {
        (if hovered { p.hov } else { p.surface }, Stroke::new(1.0, p.border_strong), p.fg, p.accent)
    };
    let fade = if enabled { 1.0 } else { 0.5 };
    ui.painter().rect(rect, 8, fill.gamma_multiply(fade), stroke, StrokeKind::Inside);
    Icon::Spark.paint(ui.painter(), pos2(rect.left() + 19.0, rect.center().y), icon.gamma_multiply(fade));
    ui.painter().galley(
        pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0),
        galley,
        text.gamma_multiply(fade),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), 8, Stroke::new(1.5, p.accent), StrokeKind::Outside);
    }
    response
}

/// Every statement of the run: what it did, or why it stopped, or that it
/// didn't run. `fix` offers Fix with AI on a failure that hasn't had it;
/// returns the statement it was asked for, by its index.
fn messages(ui: &mut Ui, p: &Palette, steps: &[Step], fix: bool) -> Option<usize> {
    let mut asked = None;
    ScrollArea::vertical().id_salt("messages").auto_shrink([false; 2]).show(ui, |ui| {
        for (index, step) in steps.iter().enumerate() {
            let (icon, outcome, color) = match &step.state {
                State::Done(outcome) => {
                    (Some((Icon::Check, p.ok)), describe(outcome, step.plan.limit_added), p.muted)
                }
                State::Failed(error) if error.is_stopped() => {
                    (Some((Icon::Cross, p.muted)), error.failure.message.clone(), p.muted)
                }
                State::Failed(error) => (Some((Icon::Cross, p.err)), error.failure.message.clone(), p.err),
                State::Running(_) => (None, "running…".to_owned(), p.muted),
                State::Waiting => (None, "waiting".to_owned(), p.faint),
                State::Skipped => (None, "not run".to_owned(), p.faint),
            };
            let failed = matches!(&step.state, State::Failed(error) if !error.is_stopped());
            let fill = if failed { p.err_tint } else { egui::Color32::TRANSPARENT };
            Frame::new().fill(fill).inner_margin(Margin::symmetric(14, 7)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                    match icon {
                        Some((icon, color)) => icon.paint(ui.painter(), rect.center(), color),
                        None => {
                            ui.painter().hline(
                                rect.x_range().shrink(4.0),
                                rect.center().y,
                                Stroke::new(1.5, p.faint),
                            );
                        }
                    }
                    ui.allocate_ui_with_layout(
                        vec2(56.0, 18.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_width(56.0);
                            ui.label(
                                RichText::new(format!("line {}", step.plan.line))
                                    .font(sans(12.0))
                                    .color(p.muted),
                            );
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let offer = fix
                            && step.fix == Fix::None
                            && matches!(&step.state, State::Failed(e) if e.fixable);
                        if offer && widgets::button(ui, p, Kind::Ghost, "Fix with AI", true).clicked() {
                            asked = Some(index);
                        }
                        ui.label(RichText::new(outcome).font(sans(12.0)).color(color));
                        ui.add_space(12.0);
                        // Its words, so that line breaks and indents don't hide the rest.
                        // 500 are wider than any window, however long the statement.
                        let words = step.plan.sql.split_whitespace().take(500);
                        let one_line = words.collect::<Vec<_>>().join(" ");
                        let faint = matches!(step.state, State::Skipped | State::Waiting);
                        let sql_color = if faint { p.faint } else { p.fg };
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(one_line).font(mono(12.0)).color(sql_color))
                                    .truncate(),
                            );
                        });
                    });
                });
            });
            let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(1.0, p.border));
        }
    });
    asked
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    None,
    Busy,
    Failed,
}

/// A tab in the results' tab row: its label, a row count, and a red dot
/// (failed) or a spinner (running).
fn result_tab(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    count: Option<&str>,
    mark: Mark,
    selected: bool,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), sans(12.5), egui::Color32::PLACEHOLDER);
    let count_galley = count.map(|c| ui.painter().layout_no_wrap(c.to_owned(), sans(11.5), p.faint));
    let mark_room = if mark == Mark::None { 0.0 } else { 14.0 };
    let count_room = count_galley.as_ref().map_or(0.0, |g| g.size().x + 7.0);
    let size = vec2(galley.size().x + 24.0 + mark_room + count_room, 30.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    let painter = ui.painter();
    if selected {
        painter.rect_filled(
            egui::Rect::from_min_size(rect.left_bottom() - vec2(0.0, 2.0), vec2(rect.width(), 2.0)),
            0,
            p.accent,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, egui::CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 }, p.hov);
    }
    let mut x = rect.left() + 12.0;
    match mark {
        Mark::Failed => {
            painter.circle_filled(pos2(x + 3.5, rect.center().y), 3.5, p.err);
            x += mark_room;
        }
        Mark::Busy => {
            let spinner = egui::Rect::from_center_size(pos2(x + 4.0, rect.center().y), vec2(10.0, 10.0));
            egui::Spinner::new().size(10.0).color(p.accent).paint_at(ui, spinner);
            x += mark_room;
        }
        Mark::None => {}
    }
    let color = if selected || response.hovered() { p.fg } else { p.muted };
    let y = rect.center().y - galley.size().y / 2.0;
    let width = galley.size().x;
    ui.painter().galley(pos2(x, y), galley, color);
    if let Some(count) = count_galley {
        let cy = rect.center().y - count.size().y / 2.0;
        ui.painter().galley(pos2(x + width + 7.0, cy), count, p.faint);
    }
    response
}

/// What's left of the run strip's line: the status, cut short when tight.
fn status_line(ui: &mut Ui, p: &Palette, (text, busy): &(String, bool)) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add(egui::Label::new(RichText::new(text).font(sans(12.0)).color(p.muted)).truncate());
        if *busy {
            // The text may have taken all there is.
            if ui.available_width() >= 12.0 {
                ui.add(egui::Spinner::new().size(12.0).color(p.accent));
            }
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    });
}

/// Room kept for the status, so it isn't cut to "…" while something else
/// could give way; a longer one (a run's progress) may still be cut short.
const STATUS_ROOM: f32 = 110.0;

/// The AI panel's usual width, and the least and most it can be dragged to.
const AI_PANEL_USUAL: f32 = 360.0;
const AI_PANEL_LEAST: f32 = 280.0;
const AI_PANEL_MOST: f32 = 640.0;
/// The least it gives way to, in a narrow window, for the editor's room.
const AI_PANEL_SMALLEST: f32 = 200.0;

/// The least the editor's column keeps beside the AI panel: the run strip's
/// top line on two lines (Run selection, Run all, Ask AI's spark), with its
/// margins ([`Fit::TwoLines`]).
fn editor_room(ui: &Ui) -> f32 {
    let gap = 8.0;
    let text = |t: &str, font: egui::FontId| {
        ui.painter().layout_no_wrap(t.to_owned(), font, Color32::PLACEHOLDER).size().x
    };
    let runs = text("Run selection", semibold(12.5)) + 28.0 + gap + text("Run all", sans(12.5)) + 28.0;
    runs + gap + 4.0 + gap + ai_width(ui, AiShown::Spark) + 24.0
}

/// The run strip's shortcuts, as this OS writes them.
struct Keys {
    run: String,
    all: String,
    stop: String,
    ai: String,
}

/// The row limit dropdown's width.
const LIMIT_WIDTH: f32 = 112.0;

/// How much of the run strip shows, from all of it down, as room runs out
/// (decided 2026-12-12, after Limit ran under Ask AI in windows up to 1100
/// points with the AI panel at full height, and wider off the Mac, whose
/// keys are words): the run buttons' keys go first (on the Mac; elsewhere
/// they're never shown in the buttons), then Ask AI's, then the word Limit,
/// then Ask AI's words, its spark staying; last, Limit and the status go to
/// a second line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    All,
    NoRunKeys,
    NoAiKey,
    NoLimitWord,
    AiSpark,
    TwoLines,
}

impl Fit {
    /// The most that fits in `width`, laid out as `run_strip` lays it out:
    /// each button its text and padding, 8 points apart.
    fn for_width(
        ui: &Ui,
        label: &str,
        keys: &Keys,
        run_keys: bool,
        stop: bool,
        status: &str,
        width: f32,
    ) -> Fit {
        let text = |t: &str, font: egui::FontId| {
            ui.painter().layout_no_wrap(t.to_owned(), font, Color32::PLACEHOLDER).size().x
        };
        let gap = ui.spacing().item_spacing.x;
        let button = |t: &str, font: egui::FontId| text(t, font) + 28.0;
        let runs = |keyed: bool| {
            let keyed = keyed && run_keys;
            let with = |l: &str, k: &str| if keyed { format!("{l}  {k}") } else { l.to_owned() };
            button(&with(label, &keys.run), semibold(12.5))
                + gap
                + button(&with("Run all", &keys.all), sans(12.5))
        };
        let limit =
            |word: bool| 6.0 + gap + if word { text("Limit", sans(12.0)) + gap } else { 0.0 } + LIMIT_WIDTH;
        let stop = if stop { gap + button("Stop", sans(12.5)) } else { 0.0 };
        let status = gap + text(status, sans(12.0)).min(STATUS_ROOM);
        // Between the left group and the AI button: a gap, 4 points, a gap.
        let ai = |shown: AiShown| gap + 4.0 + gap + ai_width(ui, shown);
        let needs = |fit: Fit| match fit {
            Fit::All => runs(true) + limit(true) + ai(AiShown::Keyed(&keys.ai)),
            Fit::NoRunKeys => runs(false) + limit(true) + ai(AiShown::Keyed(&keys.ai)),
            Fit::NoAiKey => runs(false) + limit(true) + ai(AiShown::Plain),
            Fit::NoLimitWord => runs(false) + limit(false) + ai(AiShown::Plain),
            Fit::AiSpark | Fit::TwoLines => runs(false) + limit(false) + ai(AiShown::Spark),
        } + stop
            + status;
        [Fit::All, Fit::NoRunKeys, Fit::NoAiKey, Fit::NoLimitWord, Fit::AiSpark]
            .into_iter()
            .find(|&fit| needs(fit) <= width)
            .unwrap_or(Fit::TwoLines)
    }
}

/// What the AI button shows: its words and key, its words, or its spark alone.
#[derive(Clone, Copy)]
enum AiShown<'a> {
    Keyed(&'a str),
    Plain,
    Spark,
}

fn ai_text(shown: AiShown<'_>) -> Option<String> {
    match shown {
        AiShown::Keyed(key) => Some(format!("Ask AI  {key}")),
        AiShown::Plain => Some("Ask AI".to_owned()),
        AiShown::Spark => None,
    }
}

fn ai_width(ui: &Ui, shown: AiShown<'_>) -> f32 {
    let text = ai_text(shown)
        .map_or(0.0, |t| 6.0 + ui.painter().layout_no_wrap(t, sans(12.5), Color32::PLACEHOLDER).size().x);
    12.0 + 14.0 + text + 12.0
}

/// The AI button: a spark, "Ask AI" and its shortcut, or less ([`Fit`]);
/// tinted while the panel is open.
fn ai_button(ui: &mut Ui, p: &Palette, open: bool, shown: AiShown<'_>) -> egui::Response {
    let galley = ai_text(shown).map(|t| ui.painter().layout_no_wrap(t, sans(12.5), Color32::PLACEHOLDER));
    let size = vec2(ai_width(ui, shown), 32.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, open, "Ask AI"));
    let (fill, stroke) = match (open, response.hovered()) {
        (true, _) => (p.accent_tint, Stroke::new(1.0, p.accent)),
        (false, true) => (p.hov, Stroke::new(1.0, p.border_strong)),
        (false, false) => (p.surface, Stroke::new(1.0, p.border_strong)),
    };
    ui.painter().rect(rect, 8, fill, stroke, StrokeKind::Inside);
    Icon::Spark.paint(ui.painter(), pos2(rect.left() + 19.0, rect.center().y), p.accent);
    if let Some(galley) = galley {
        ui.painter().galley(pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0), galley, p.fg);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), 8, Stroke::new(1.5, p.accent), StrokeKind::Outside);
    }
    response
}

/// Where inserted SQL goes, and the text that goes in: on the line `at`
/// is on when that's empty, else after it, a blank line apart.
fn insertion(text: &str, at: usize, sql: &str) -> (usize, String) {
    let sql = sql.trim();
    let at = at.min(text.len());
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    if text[start..end].trim().is_empty() {
        return (start, sql.to_owned());
    }
    (end, format!("\n\n{sql}"))
}

fn pad(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new().inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

fn column_specs(outcome: &Outcome, dialect: Dialect) -> Vec<ColumnSpec> {
    outcome
        .columns
        .iter()
        .zip(&outcome.types)
        .enumerate()
        .map(|(i, (name, type_name))| {
            // SQLite has no type for computed columns (count(*), sums);
            // there, a column of numbers is numeric.
            let known = !type_name.is_empty() && !type_name.eq_ignore_ascii_case("NULL");
            ColumnSpec {
                name: name.clone(),
                type_name: if known { dialect.type_label(&type_name.to_lowercase()) } else { String::new() },
                numeric: if known { is_numeric(type_name) } else { all_numbers(&outcome.rows, i) },
                temporal: known && is_temporal(type_name),
            }
        })
        .collect()
}

/// Whether every value in a column (and at least one) reads as a number.
fn all_numbers(rows: &[Row], col: usize) -> bool {
    let mut values = rows.iter().filter_map(|r| r.get(col).and_then(|v| v.as_deref())).peekable();
    values.peek().is_some() && values.all(|v| v.parse::<f64>().is_ok())
}

pub(super) fn limit_label(limit: RowLimit) -> String {
    match limit.0 {
        Some(n) => format!("{} rows", thousands(n as u64)),
        None => "No limit".to_owned(),
    }
}

fn millis(elapsed: Duration) -> String {
    match elapsed.as_millis() {
        0 => "<1 ms".to_owned(),
        ms => format!("{ms} ms"),
    }
}

/// "1 statement", "3 statements"
fn plural(n: usize, noun: &str) -> String {
    if n == 1 { format!("1 {noun}") } else { format!("{} {noun}s", thousands(n as u64)) }
}

/// "12 rows · 4 ms", "1,000 rows · 6 ms · LIMIT 1,000 added", "first 1,000 of
/// 25,000 rows · 31 ms", "3 rows affected · 2 ms", "Done · 2 ms"
fn describe(outcome: &Outcome, limit_added: Option<usize>) -> String {
    let ms = millis(outcome.elapsed);
    let rows = |n: u64| if n == 1 { "1 row".to_owned() } else { format!("{} rows", thousands(n)) };
    if !outcome.columns.is_empty() {
        let kept = outcome.rows.len() as u64;
        if outcome.total > kept {
            format!("first {} of {} · {ms}", thousands(kept), rows(outcome.total))
        } else if let Some(n) = limit_added.filter(|n| outcome.total >= *n as u64) {
            format!("{} · {ms} · LIMIT {} added", rows(outcome.total), thousands(n as u64))
        } else {
            format!("{} · {ms}", rows(outcome.total))
        }
    } else if outcome.affected > 0 {
        format!("{} affected · {ms}", rows(outcome.affected))
    } else {
        format!("Done · {ms}")
    }
}

/// A query's rows for the grid: all in memory, read-only.
struct Results<'a> {
    rows: &'a [Row],
}

impl GridSource for Results<'_> {
    fn row_count(&self) -> u64 {
        self.rows.len() as u64
    }

    fn visible(&mut self, _: Range<u64>) {}

    fn row(&self, index: u64) -> RowState<'_> {
        self.rows.get(index as usize).map_or(RowState::Missing, |row| RowState::Ready(row))
    }

    fn staged(&self, _: u64, _: usize) -> Option<Option<&str>> {
        None
    }

    fn edit_blocker(&self, _: u64, _: usize) -> Option<String> {
        Some("Query results are read-only for now; open the table to edit its rows.".into())
    }

    fn stage(&mut self, _: u64, _: usize, _: Option<String>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserted_sql_takes_an_empty_line_or_goes_below_a_blank_one() {
        assert_eq!(insertion("", 0, " select 1; "), (0, "select 1;".into()));
        assert_eq!(insertion("-- plans\n", 9, "select 1;"), (9, "select 1;".into()));
        let text = "select 1;\nselect 2;";
        assert_eq!(insertion(text, 3, "select 3;"), (9, "\n\nselect 3;".into()));
        assert_eq!(insertion(text, text.len(), "select 3;"), (text.len(), "\n\nselect 3;".into()));
    }
}
