//! Filters on a table tab (WS-4, proposal 18, design/filters-screen.html): the
//! SQL bar, and the panel whose rows write what's in it. The bar is the truth:
//! rows read it back when they can, and say so when they can't.

use egui::{
    Align, Align2, Area, Color32, ComboBox, CursorIcon, Frame, Id, Key, Layout, Margin, Order, Pos2,
    Response, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, vec2,
};

use crate::db::browse::{self, Column};
use crate::db::clause::{self, RowsView, Token};
use crate::db::values::ValueWarning;
use crate::editor::sql::Dialect;
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, Icon, Kind};

/// What a condition can do with a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
    Contains,
    StartsWith,
    EndsWith,
    Between,
    IsNull,
    IsNotNull,
}

impl Op {
    pub fn label(self) -> &'static str {
        match self {
            Op::Equal => "=",
            Op::NotEqual => "≠",
            Op::Greater => ">",
            Op::GreaterOrEqual => "≥",
            Op::Less => "<",
            Op::LessOrEqual => "≤",
            Op::Contains => "contains",
            Op::StartsWith => "starts with",
            Op::EndsWith => "ends with",
            Op::Between => "between",
            Op::IsNull => "is NULL",
            Op::IsNotNull => "is not NULL",
        }
    }

    /// How many values it takes.
    pub fn values(self) -> usize {
        match self {
            Op::IsNull | Op::IsNotNull => 0,
            Op::Between => 2,
            _ => 1,
        }
    }

    fn symbol(self) -> Option<&'static str> {
        match self {
            Op::Equal => Some("="),
            Op::NotEqual => Some("<>"),
            Op::Greater => Some(">"),
            Op::GreaterOrEqual => Some(">="),
            Op::Less => Some("<"),
            Op::LessOrEqual => Some("<="),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColumnKind {
    Text,
    Number,
    Date,
    Boolean,
    Other,
}

/// What the panel knows about a column.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterColumn {
    pub name: String,
    kind: ColumnKind,
    /// Whether "is NULL" is worth offering. Until the table's structure has
    /// been read it might be, so it's offered.
    nullable: bool,
}

impl FilterColumn {
    pub fn new(column: &Column, nullable: Option<bool>) -> Self {
        let type_name = column.type_name.to_ascii_lowercase();
        let kind = if column.numeric {
            ColumnKind::Number
        } else if type_name.contains("bool") {
            ColumnKind::Boolean
        } else if type_name.contains("date") || type_name.contains("time") {
            ColumnKind::Date
        } else if browse::is_textual(&column.type_name) {
            ColumnKind::Text
        } else {
            ColumnKind::Other
        };
        Self { name: column.name.clone(), kind, nullable: nullable.unwrap_or(true) }
    }

    pub fn ops(&self) -> Vec<Op> {
        let mut ops = match self.kind {
            ColumnKind::Text => vec![Op::Equal, Op::NotEqual, Op::Contains, Op::StartsWith, Op::EndsWith],
            ColumnKind::Number | ColumnKind::Date => vec![
                Op::Equal,
                Op::NotEqual,
                Op::Greater,
                Op::GreaterOrEqual,
                Op::Less,
                Op::LessOrEqual,
                Op::Between,
            ],
            ColumnKind::Boolean | ColumnKind::Other => vec![Op::Equal, Op::NotEqual],
        };
        if self.nullable {
            ops.extend([Op::IsNull, Op::IsNotNull]);
        }
        ops
    }

    pub fn placeholder(&self) -> &'static str {
        match self.kind {
            ColumnKind::Number => "0",
            ColumnKind::Date => "2026-01-31",
            ColumnKind::Boolean => "true",
            ColumnKind::Text | ColumnKind::Other => "value",
        }
    }

    /// A value as this column's SQL: bare where it's a number or a boolean there.
    fn literal(&self, d: Dialect, value: &str) -> String {
        let bare = match self.kind {
            ColumnKind::Number => value.parse::<f64>().is_ok(),
            ColumnKind::Boolean => value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false"),
            _ => false,
        };
        if bare { value.to_owned() } else { d.text_literal(value) }
    }
}

/// One row of the panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub column: String,
    pub op: Op,
    pub value: String,
    pub second: String,
}

impl Condition {
    pub fn blank(columns: &[FilterColumn]) -> Self {
        let column = columns.first().map_or_else(String::new, |c| c.name.clone());
        Self { column, op: Op::Equal, value: String::new(), second: String::new() }
    }

    /// Its SQL, once it has what it needs.
    pub fn sql(&self, d: Dialect, columns: &[FilterColumn]) -> Option<String> {
        let column = columns.iter().find(|c| c.name == self.column)?;
        let name = clause::name(d, &column.name);
        let value = self.value.trim();
        if self.op.values() > 0 && value.is_empty() {
            return None;
        }
        let like = d.like_any_case();
        let pattern = |text: String| format!("{name} {like} {}", d.text_literal(&text));
        Some(match self.op {
            Op::IsNull => format!("{name} IS NULL"),
            Op::IsNotNull => format!("{name} IS NOT NULL"),
            Op::Contains => pattern(format!("%{value}%")),
            Op::StartsWith => pattern(format!("{value}%")),
            Op::EndsWith => pattern(format!("%{value}")),
            Op::Between => {
                let second = self.second.trim();
                if second.is_empty() {
                    return None;
                }
                format!("{name} BETWEEN {} AND {}", column.literal(d, value), column.literal(d, second))
            }
            op => format!("{name} {} {}", op.symbol()?, column.literal(d, value)),
        })
    }
}

/// The rows' SQL together, leaving out those not finished.
pub fn rows_sql(rows: &[Condition], any: bool, d: Dialect, columns: &[FilterColumn]) -> String {
    let joiner = if any { " OR " } else { " AND " };
    rows.iter().filter_map(|row| row.sql(d, columns)).collect::<Vec<_>>().join(joiner)
}

/// The rows a filter reads as, and whether they're joined by OR; `None` when
/// it has more than rows can show.
pub fn read_rows(filter: &str, d: Dialect, columns: &[FilterColumn]) -> Option<(Vec<Condition>, bool)> {
    let tokens = clause::tokens(filter, d)?;
    let mut rest = tokens.as_slice();
    let mut rows = Vec::new();
    let mut joiner: Option<bool> = None;
    loop {
        rows.push(read_condition(&mut rest, columns)?);
        let Some((Token::Word(word), after)) = rest.split_first() else {
            return rest.is_empty().then_some((rows, joiner.unwrap_or(false)));
        };
        let any = if word.eq_ignore_ascii_case("OR") {
            true
        } else if word.eq_ignore_ascii_case("AND") {
            false
        } else {
            return None;
        };
        if joiner.is_some_and(|j| j != any) {
            return None;
        }
        joiner = Some(any);
        rest = after;
    }
}

fn read_condition(rest: &mut &[Token], columns: &[FilterColumn]) -> Option<Condition> {
    let (first, after) = rest.split_first()?;
    let name = match first {
        Token::Word(word) => word,
        Token::Name(name) => name,
        _ => return None,
    };
    let column = columns.iter().find(|c| c.name == *name || c.name.eq_ignore_ascii_case(name))?;
    let build =
        |op, value: String, second: String| Condition { column: column.name.clone(), op, value, second };
    let is_word =
        |token: &Token, wanted: &str| matches!(token, Token::Word(w) if w.eq_ignore_ascii_case(wanted));
    let (next, after) = after.split_first()?;
    match next {
        Token::Symbol(symbol) => {
            let op = match *symbol {
                "=" => Op::Equal,
                "<>" | "!=" => Op::NotEqual,
                ">" => Op::Greater,
                ">=" => Op::GreaterOrEqual,
                "<" => Op::Less,
                "<=" => Op::LessOrEqual,
                _ => return None,
            };
            let (value, after) = after.split_first()?;
            *rest = after;
            Some(build(op, literal_value(value)?, String::new()))
        }
        word if is_word(word, "IS") => {
            let (op, after) = match after {
                [not, null, after @ ..] if is_word(not, "NOT") && is_word(null, "NULL") => {
                    (Op::IsNotNull, after)
                }
                [null, after @ ..] if is_word(null, "NULL") => (Op::IsNull, after),
                _ => return None,
            };
            *rest = after;
            Some(build(op, String::new(), String::new()))
        }
        word if is_word(word, "LIKE") || is_word(word, "ILIKE") => {
            let (Token::Text(pattern), after) = after.split_first()? else { return None };
            let (op, value) = match (pattern.strip_prefix('%'), pattern.strip_suffix('%')) {
                (Some(_), Some(_)) if pattern.len() > 1 => (Op::Contains, &pattern[1..pattern.len() - 1]),
                (Some(value), None) => (Op::EndsWith, value),
                (None, Some(value)) => (Op::StartsWith, value),
                _ => return None,
            };
            *rest = after;
            Some(build(op, value.to_owned(), String::new()))
        }
        word if is_word(word, "BETWEEN") => {
            let [low, and, high, after @ ..] = after else { return None };
            if !is_word(and, "AND") {
                return None;
            }
            *rest = after;
            Some(build(Op::Between, literal_value(low)?, literal_value(high)?))
        }
        _ => None,
    }
}

fn literal_value(token: &Token) -> Option<String> {
    match token {
        Token::Number(value) | Token::Text(value) => Some(value.clone()),
        Token::Word(word) if word.eq_ignore_ascii_case("true") || word.eq_ignore_ascii_case("false") => {
            Some(word.clone())
        }
        _ => None,
    }
}

/// A filter with one more condition. AND binds tighter than OR, so a filter
/// holding an OR goes in brackets first.
pub fn with_condition(filter: &str, condition: &str) -> String {
    let filter = filter.trim();
    if filter.is_empty() {
        return condition.to_owned();
    }
    let has_or = clause::tokens(filter, Dialect::Postgres).is_none_or(|tokens| {
        tokens.iter().any(|t| matches!(t, Token::Word(w) if w.eq_ignore_ascii_case("OR")))
    });
    if has_or { format!("({filter}) AND {condition}") } else { format!("{filter} AND {condition}") }
}

/// What the header's click makes of the ORDER BY: this column ascending, then
/// descending, then none.
pub fn next_order(order: &str, d: Dialect, column: &str) -> String {
    let terms = clause::order_terms(order, d);
    let name = clause::name(d, column);
    match terms.as_slice() {
        [Some((sorted, false))] if sorted.eq_ignore_ascii_case(column) => format!("{name} DESC"),
        [Some((sorted, true))] if sorted.eq_ignore_ascii_case(column) => String::new(),
        _ => format!("{name} ASC"),
    }
}

/// The conditions a value offers in the grid's right-click menu.
pub fn value_conditions(d: Dialect, column: &FilterColumn, value: Option<&str>) -> Vec<String> {
    let name = clause::name(d, &column.name);
    let Some(value) = value else {
        return vec![format!("{name} IS NULL"), format!("{name} IS NOT NULL")];
    };
    let literal = column.literal(d, value);
    let mut conditions = vec![format!("{name} = {literal}"), format!("{name} <> {literal}")];
    if matches!(column.kind, ColumnKind::Number | ColumnKind::Date) {
        conditions.extend([format!("{name} > {literal}"), format!("{name} < {literal}")]);
    }
    conditions
}

/// A table tab's SQL bar and panel: what's typed, whether or not it has run yet.
#[derive(Default)]
pub struct FilterBar {
    pub filter: String,
    pub order: String,
    /// The panel is open.
    pub open: bool,
    pub rows: Vec<Condition>,
    /// The rows are joined by OR.
    pub any: bool,
    /// The filter holds more than rows can show.
    pub too_much: bool,
    pub error: Option<BarError>,
    /// The row whose value takes the keyboard next.
    focus_row: Option<usize>,
    /// The words for the AI.
    pub describe: String,
    /// The question the AI is answering, whose answer goes in the bar.
    pub asking: Option<u64>,
    /// The questions so far, to number the next.
    pub asks: u64,
    /// What came of the last question.
    pub note: Option<AiNote>,
    /// The filter the AI last wrote: it can't see the rows, so its values may be wrong.
    pub written: Option<String>,
    /// A value in what it wrote that no row holds.
    pub warning: Option<ValueWarning>,
    focus_describe: bool,
    focus_where: bool,
}

/// What came of asking the AI.
#[derive(Clone, Debug, PartialEq)]
pub struct AiNote {
    pub bad: bool,
    pub text: String,
}

/// A filter and sort the AI wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub filter: String,
    pub order: String,
}

/// What the AI answered, once it's known to be something that can go in the bar.
pub fn read_written(reply: &str) -> Result<Written, String> {
    let unreadable = "The AI's answer couldn't be read. Try again, or pick conditions below.".to_owned();
    let (Some(start), Some(end)) = (reply.find('{'), reply.rfind('}')) else { return Err(unreadable) };
    if end < start {
        return Err(unreadable);
    }
    let Ok(answer) = serde_json::from_str::<serde_json::Value>(&reply[start..=end]) else {
        return Err(unreadable);
    };
    if let Some(reason) = answer["error"].as_str().filter(|reason| !reason.trim().is_empty()) {
        return Err(reason.trim().to_owned());
    }
    let clause_of = |key: &str, word: &str| {
        let text = answer[key].as_str().unwrap_or_default().trim().trim_end_matches(';').trim();
        let bare = text
            .get(..word.len())
            .filter(|start| start.eq_ignore_ascii_case(word))
            .map(|_| text[word.len()..].trim());
        bare.unwrap_or(text).to_owned()
    };
    let written = Written { filter: clause_of("where", "WHERE "), order: clause_of("order_by", "ORDER BY ") };
    if written.filter.is_empty() && written.order.is_empty() {
        return Err("The AI didn't write a filter for that. Try saying it another way.".to_owned());
    }
    if let Some(problem) = clause::problem(&written.filter).or_else(|| clause::problem(&written.order)) {
        return Err(format!("What the AI wrote can't go in the bar. {problem}"));
    }
    Ok(written)
}

/// Why what's in the bar didn't run. What's on screen stays.
pub struct BarError {
    /// It's the ORDER BY's, not the WHERE's.
    pub in_order: bool,
    pub message: String,
    /// The connection's, not the bar's: neither field is marked (CONN-15).
    pub broken: bool,
}

/// What the bar or the panel asks of the table tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarAction {
    /// Run it, and close the panel if it can run.
    Apply,
    /// No filter, at once. A sort stays, with its own ×.
    ClearFilter,
    /// No filter, no sort and nothing in the panel, at once. The panel stays open.
    Reset,
    /// Reset, and close the panel.
    Clear,
    ClearOrder,
    Close,
    /// Back to what's running.
    RevertFilter,
    RevertOrder,
    /// Ask the AI to write what's described.
    Describe,
    OpenSettings,
}

impl FilterBar {
    /// With a filter, or while the panel is open. A sort from a header doesn't
    /// bring it up: the arrow says so, and the rows don't jump down.
    pub fn visible(&self, applied: &RowsView) -> bool {
        self.open || !applied.filter.is_empty() || !self.filter.trim().is_empty() || self.error.is_some()
    }

    /// The rows from what's in the WHERE.
    pub fn read_rows(&mut self, d: Dialect, columns: &[FilterColumn]) {
        if self.filter.trim().is_empty() {
            self.rows = vec![Condition::blank(columns)];
            self.too_much = false;
            return;
        }
        match read_rows(&self.filter, d, columns) {
            Some((rows, any)) => {
                self.rows = rows;
                self.any = any;
                self.too_much = false;
            }
            None => self.too_much = true,
        }
    }

    /// Opens the panel, ready to describe the rows, or if the AI's not there, to type a value.
    pub fn open_panel(&mut self, d: Dialect, columns: &[FilterColumn], ai: bool) {
        self.open = true;
        self.read_rows(d, columns);
        if ai {
            self.focus_describe = true;
        } else {
            self.focus_row = Some(0);
        }
    }

    /// The AI's answer has come, with what looking up its values found.
    pub fn answered(
        &mut self,
        result: Result<Written, String>,
        warning: Option<ValueWarning>,
        d: Dialect,
        columns: &[FilterColumn],
    ) {
        self.asking = None;
        self.warning = warning;
        match result {
            Ok(written) => {
                if !written.filter.is_empty() {
                    self.filter.clone_from(&written.filter);
                    self.written = Some(written.filter);
                    self.read_rows(d, columns);
                }
                if !written.order.is_empty() {
                    self.order = written.order;
                }
                self.error = None;
                self.focus_where = true;
                let text = "Written in the bar above. Check it, then press ↩.".to_owned();
                self.note = Some(AiNote { bad: false, text });
            }
            Err(text) => self.note = Some(AiNote { bad: true, text }),
        }
    }

    /// Puts a value the column holds in place of the one it doesn't. The AI isn't asked again.
    fn swap_value(&mut self, value: &str, d: Dialect, columns: &[FilterColumn]) {
        let Some(warning) = self.warning.take() else { return };
        self.filter = warning.swapped(d, value);
        self.written = Some(self.filter.clone());
        self.read_rows(d, columns);
        self.error = None;
        self.focus_where = true;
        let text = format!("Changed to '{value}'. Check it, then press ↩.");
        self.note = Some(AiNote { bad: false, text });
    }

    fn rows_changed(&mut self, d: Dialect, columns: &[FilterColumn]) {
        self.filter = rows_sql(&self.rows, self.any, d, columns);
        if self.error.as_ref().is_some_and(|e| !e.in_order) {
            self.error = None;
        }
    }
}

/// The button in the strip: amber with a count while a filter runs, so a
/// filtered table never passes for the whole table.
pub fn filters_button(ui: &mut Ui, p: &Palette, running: bool, open: bool, count: Option<usize>) -> Response {
    let font = if running { semibold(12.5) } else { sans(12.5) };
    // SQL's word for it (2026-11-14; Filters before).
    let galley = ui.painter().layout_no_wrap("Where".to_owned(), font, Color32::PLACEHOLDER);
    let badge =
        count.map(|n| ui.painter().layout_no_wrap(n.to_string(), semibold(10.5), Color32::PLACEHOLDER));
    let badge_room = badge.as_ref().map_or(0.0, |b| 6.0 + (b.size().x + 8.0).max(16.0));
    let size = vec2(14.0 + 14.0 + 6.0 + galley.size().x + badge_room + 14.0, 32.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Where"));
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let lit = response.hovered() || open;
    // At rest the funnel in the toolbar's icon buttons' grey and the word a step
    // darker, so it reads as dark as the icons; darker when hovered or open
    // (2026-11-14); the accent while a condition applies.
    let (fill, stroke, color, word) = if running {
        (p.accent_tint, p.accent, p.accent, p.accent)
    } else if lit {
        (p.hov, p.border_strong, p.fg, p.fg)
    } else {
        (p.surface, p.border_strong, p.muted, p.muted_text)
    };
    let painter = ui.painter();
    painter.rect(rect, 8, fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
    let mut x = rect.left() + 14.0;
    Icon::Funnel.paint_sized(painter, egui::pos2(x + 7.0, rect.center().y), color, 14.0);
    x += 20.0;
    let size = galley.size();
    painter.galley(egui::pos2(x, rect.center().y - size.y / 2.0), galley, word);
    x += size.x + 6.0;
    if let Some(badge) = badge {
        let width = (badge.size().x + 8.0).max(16.0);
        let pill = egui::Rect::from_min_size(egui::pos2(x, rect.center().y - 8.0), vec2(width, 16.0));
        painter.rect_filled(pill, 8, p.accent);
        painter.galley(pill.center() - badge.size() / 2.0, badge, p.accent_ink);
    }
    response
}

/// Says what's in a field hasn't run yet.
const RUN_HINT: &str = "↩ to run";

struct Field<'a> {
    label: &'static str,
    placeholder: &'static str,
    clear: &'static str,
    text: &'a mut String,
    applied: &'a str,
    bad: bool,
    width: f32,
    take_focus: bool,
}

#[derive(Default)]
struct FieldEvents {
    run: bool,
    escape: bool,
    clear: bool,
    changed: bool,
}

fn field(ui: &mut Ui, p: &Palette, tint: Color32, field: Field<'_>) -> FieldEvents {
    let mut events = FieldEvents::default();
    let Field { label, placeholder, clear, text, applied, bad, width, take_focus } = field;
    let running = text.trim() == applied;
    let size = vec2(width, 28.0);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let name = ui.label(RichText::new(label).font(mono(10.5)).color(p.muted));
        let on = !bad && running && !applied.is_empty();
        let (fill, stroke) = if bad {
            (p.err_tint, p.err)
        } else if on {
            (tint, Color32::TRANSPARENT)
        } else {
            (p.surface, p.border_strong)
        };
        Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(7)
            .inner_margin(Margin { left: 8, right: 3, top: 0, bottom: 0 })
            .show(ui, |ui| {
                // Its own height, not the taller one text boxes have elsewhere.
                ui.spacing_mut().interact_size.y = 18.0;
                ui.set_height(26.0);
                ui.spacing_mut().item_spacing.x = 4.0;
                let hint = !running && !bad;
                // Exactly what's beside the text, so the field keeps its width whatever shows.
                let mut room = ui.available_width();
                if !text.is_empty() {
                    room -= 24.0;
                }
                if hint {
                    let font = semibold(11.0);
                    room -=
                        ui.painter().layout_no_wrap(RUN_HINT.to_owned(), font, Color32::PLACEHOLDER).size().x
                            + 4.0;
                }
                let edit = TextEdit::singleline(text)
                    .id_salt(label)
                    .frame(egui::Frame::NONE)
                    .margin(Margin::ZERO)
                    .align(Align2::LEFT_CENTER)
                    .font(mono(12.5))
                    .desired_width(room.max(40.0))
                    .hint_text(RichText::new(placeholder).font(sans(12.0)).color(p.faint));
                let response = ui.add(edit).labelled_by(name.id);
                if take_focus {
                    response.request_focus();
                }
                events.changed = response.changed();
                let pressed = |key| ui.input(|i| i.key_pressed(key));
                if response.lost_focus() {
                    events.run = pressed(Key::Enter);
                    events.escape = pressed(Key::Escape);
                }
                if hint {
                    ui.label(RichText::new(RUN_HINT).font(semibold(11.0)).color(p.accent));
                }
                if !text.is_empty() {
                    events.clear = widgets::small_mark(ui, p, "×", clear).clicked();
                }
            });
    });
    events
}

/// The SQL bar: WHERE beside ORDER BY, and under them why they didn't run.
pub fn bar(
    ui: &mut Ui,
    p: &Palette,
    tint: Color32,
    state: &mut FilterBar,
    applied: &RowsView,
    d: Dialect,
    columns: &[FilterColumn],
) -> Option<BarAction> {
    let mut action = None;
    let full = ui.available_width();
    let (where_bad, order_bad) = match &state.error {
        // A server out of reach is no fault of what's written (found 2026-12-18).
        Some(error) if error.broken => (false, false),
        Some(error) => (!error.in_order, error.in_order),
        None => (false, false),
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let where_width = ((full - 14.0) * 0.6).floor();
        let filter = field(
            ui,
            p,
            tint,
            Field {
                label: "WHERE",
                placeholder: "Type a condition, or use the panel",
                clear: "Clear the filter",
                text: &mut state.filter,
                applied: &applied.filter,
                bad: where_bad,
                width: where_width,
                take_focus: std::mem::take(&mut state.focus_where),
            },
        );
        let order = field(
            ui,
            p,
            tint,
            Field {
                label: "ORDER BY",
                placeholder: "Click a column header, or type",
                clear: "Clear the sort",
                text: &mut state.order,
                applied: &applied.order,
                bad: order_bad,
                width: full - 14.0 - where_width,
                take_focus: false,
            },
        );
        if filter.changed {
            if where_bad {
                state.error = None;
            }
            state.read_rows(d, columns);
        }
        if order.changed && order_bad {
            state.error = None;
        }
        action = if filter.run || order.run {
            Some(BarAction::Apply)
        } else if filter.clear {
            Some(BarAction::ClearFilter)
        } else if order.clear {
            Some(BarAction::ClearOrder)
        } else if (filter.escape || order.escape) && state.open {
            Some(BarAction::Close)
        } else if filter.escape {
            Some(BarAction::RevertFilter)
        } else if order.escape {
            Some(BarAction::RevertOrder)
        } else {
            None
        };
    });
    if let Some(error) = &state.error {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            // The server's words are code's; a connection's are said plainly.
            let font = if error.broken { sans(12.0) } else { mono(12.0) };
            ui.label(RichText::new(&error.message).font(font).color(p.err));
            ui.label(RichText::new("Still showing the last results.").font(sans(12.0)).color(p.muted));
        });
    }
    action
}

/// The panel, over the rows just under the bar, so the bar stays in view.
#[allow(clippy::too_many_arguments)]
pub fn panel(
    ui: &Ui,
    p: &Palette,
    state: &mut FilterBar,
    d: Dialect,
    columns: &[FilterColumn],
    top_right: Pos2,
    salt: u64,
    blocked: Option<&str>,
) -> Option<BarAction> {
    let mut action = None;
    let mut changed = false;
    let mut swap = None;
    // Over the rows but under its own dropdowns, whatever order clicks raise things in.
    Area::new(Id::unique(("filter-panel", salt)))
        .order(Order::Middle)
        .pivot(Align2::RIGHT_TOP)
        .fixed_pos(top_right)
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border_strong))
                .corner_radius(10)
                .shadow(ui.visuals().popup_shadow)
                .show(ui, |ui| {
                    ui.set_width(470.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    Frame::new().inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
                        describe_section(ui, p, state, blocked, &mut action, &mut swap);
                    });
                    rule(ui, p);
                    Frame::new().inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.horizontal(|ui| {
                            widgets::caps(ui, p, "Pick conditions");
                            if !state.too_much && widgets::plus_button(ui, p, "Add a condition").clicked() {
                                state.rows.push(Condition::blank(columns));
                                state.focus_row = Some(state.rows.len() - 1);
                            }
                            if !state.too_much && state.rows.len() > 1 {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let options = [(false, "Match all"), (true, "Match any")];
                                    changed |= widgets::segmented(ui, p, &mut state.any, &options);
                                });
                            }
                        });
                        if state.too_much {
                            ui.label(
                                RichText::new(
                                    "This filter has more than rows can show, such as brackets, a function, or \
                                     AND and OR together. Edit it in the bar above.",
                                )
                                .font(sans(12.5))
                                .color(p.muted),
                            );
                            if widgets::button(ui, p, Kind::Outline, "Start over with rows", true).clicked() {
                                state.too_much = false;
                                state.rows = vec![Condition::blank(columns)];
                                changed = true;
                            }
                        } else {
                            changed |= condition_rows(ui, p, state, columns, &mut action);
                        }
                    });
                    rule(ui, p);
                    Frame::new().fill(p.panel).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if widgets::button(ui, p, Kind::Ghost, "Clear", true).clicked() {
                                action = Some(BarAction::Clear);
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if widgets::button_with_key(ui, p, Kind::Primary, "Apply", Some("↩"), true).clicked() {
                                    action = Some(BarAction::Apply);
                                }
                                if widgets::button(ui, p, Kind::Ghost, "Reset", true).clicked() {
                                    action = Some(BarAction::Reset);
                                }
                            });
                        });
                    });
                });
        });
    if changed {
        state.rows_changed(d, columns);
    }
    if let Some(value) = swap {
        state.swap_value(&value, d, columns);
    }
    if action.is_none() && !ui.ctx().any_popup_open() && ui.input(|i| i.key_pressed(Key::Escape)) {
        action = Some(BarAction::Close);
    }
    action
}

fn rule(ui: &mut Ui, p: &Palette) {
    let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(1.0, p.border));
}

/// The room between the edge of the Ask button and what's in it, and the spark's size.
const ASK_PAD: f32 = 14.0;
const ASK_SPARK: f32 = 13.0;

fn ask_size(ui: &Ui) -> egui::Vec2 {
    let word = ui.painter().layout_no_wrap("Ask".to_owned(), sans(12.5), Color32::PLACEHOLDER).size().x;
    vec2(ASK_PAD + word + 6.0 + ASK_SPARK + ASK_PAD, 32.0)
}

/// Ask, with the spark that marks the AI elsewhere after it.
fn ask_button(ui: &mut Ui, p: &Palette, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(ask_size(ui), sense);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, "Ask"));
    let hovered = enabled && response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let alpha = if enabled { 1.0 } else { 0.5 };
    let fill = if hovered { p.hov } else { p.surface };
    let stroke = Stroke::new(1.0, p.border_strong.gamma_multiply(alpha));
    ui.painter().rect(rect, 8, fill.gamma_multiply(alpha), stroke, StrokeKind::Inside);
    let galley = ui.painter().layout_no_wrap("Ask".to_owned(), sans(12.5), Color32::PLACEHOLDER);
    let y = rect.center().y;
    let word_width = galley.size().x;
    let at = egui::pos2(rect.left() + ASK_PAD, y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, p.fg.gamma_multiply(alpha));
    let spark = egui::pos2(rect.left() + ASK_PAD + word_width + 6.0 + ASK_SPARK / 2.0, y);
    Icon::Spark.paint_sized(ui.painter(), spark, p.accent.gamma_multiply(alpha), ASK_SPARK);
    response.on_hover_text("Ask the AI to write this")
}

/// A value a column holds, to swap in for one it doesn't: smaller than a button,
/// as there may be several.
fn stored_value(ui: &mut Ui, p: &Palette, value: &str) -> Response {
    let galley = ui.painter().layout_no_wrap(value.to_owned(), sans(12.0), Color32::PLACEHOLDER);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 16.0, 24.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, value));
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let fill = if hovered { p.hov } else { p.surface };
    ui.painter().rect(rect, 6, fill, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, p.fg);
    response
}

/// A box to describe the rows in, and what the AI sees or what came of asking it.
fn describe_section(
    ui: &mut Ui,
    p: &Palette,
    state: &mut FilterBar,
    blocked: Option<&str>,
    action: &mut Option<BarAction>,
    swap: &mut Option<String>,
) {
    ui.spacing_mut().item_spacing.y = 6.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (mark, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
        Icon::Spark.paint_sized(ui.painter(), mark.center(), p.accent, 14.0);
        widgets::caps(ui, p, "Describe the rows you want");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::small_mark(ui, p, "×", "Close").clicked() {
                *action = Some(BarAction::Close);
            }
        });
    });
    if let Some(reason) = blocked {
        ui.label(RichText::new(reason).font(sans(12.0)).color(p.muted));
        if widgets::button(ui, p, Kind::Outline, "Open Settings → AI", true).clicked() {
            *action = Some(BarAction::OpenSettings);
        }
        return;
    }
    let asking = state.asking.is_some();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let ask = ask_size(ui).x;
        let edit = TextEdit::singleline(&mut state.describe)
            .id_salt("filter-describe")
            .font(sans(12.5))
            .interactive(!asking)
            .desired_width(ui.available_width() - ask - 6.0)
            .hint_text(RichText::new("In your own words").font(sans(12.5)).color(p.faint));
        let response = ui.add(edit);
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_label("Describe the rows you want"));
        if std::mem::take(&mut state.focus_describe) {
            response.request_focus();
        }
        if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            *action = Some(BarAction::Describe);
        }
        if ask_button(ui, p, !asking).clicked() {
            *action = Some(BarAction::Describe);
        }
    });
    // One height whatever it says, so what's below stays put as it goes from one to the next. Only
    // a complaint long enough to wrap takes more, as it has to be read.
    let height = ui.painter().layout_no_wrap("Ag".to_owned(), sans(12.0), Color32::PLACEHOLDER).size().y;
    let width = ui.available_width();
    if asking {
        // A row here would be a control's height, however little is in it.
        ui.allocate_ui_with_layout(vec2(width, height), Layout::left_to_right(Align::Center), |ui| {
            ui.set_height(height);
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add(egui::Spinner::new().size(height.min(12.0)).color(p.accent));
            ui.label(RichText::new("Writing it…").font(sans(12.0)).color(p.muted));
        });
    } else if let Some(warning) = state.warning.as_ref().filter(|w| w.filter == state.filter) {
        ui.label(RichText::new(&warning.text).font(sans(12.0)).color(p.accent));
        if !warning.stored.is_empty() {
            // Its rows as tall as what's in them, not the taller one controls have elsewhere.
            ui.spacing_mut().interact_size.y = 24.0;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                ui.label(RichText::new("Stored values:").font(sans(12.0)).color(p.muted));
                for value in &warning.stored {
                    if stored_value(ui, p, value).clicked() {
                        *swap = Some(value.clone());
                    }
                }
            });
        }
    } else if let Some(note) = &state.note {
        let color = if note.bad { p.err } else { p.ok };
        ui.label(RichText::new(&note.text).font(sans(12.0)).color(color));
    } else {
        let text = "The AI sees your words and the columns, never the rows.";
        ui.label(RichText::new(text).font(sans(12.0)).color(p.faint));
    }
}

/// The rows. Returns whether any changed.
fn condition_rows(
    ui: &mut Ui,
    p: &Palette,
    state: &mut FilterBar,
    columns: &[FilterColumn],
    action: &mut Option<BarAction>,
) -> bool {
    let mut changed = false;
    let mut remove = None;
    let focus = state.focus_row.take();
    for (index, row) in state.rows.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let picked = ComboBox::from_id_salt(("filter-column", index))
                .icon(widgets::dropdown_chevron(p.muted))
                .selected_text(RichText::new(&row.column).font(mono(12.0)))
                .width(116.0)
                .show_ui(ui, |ui| {
                    let mut picked = None;
                    for column in columns {
                        let text = RichText::new(&column.name).font(mono(12.0));
                        if ui.selectable_label(column.name == row.column, text).clicked() {
                            picked = Some(column.name.clone());
                        }
                    }
                    picked
                });
            ui.ctx().accesskit_node_builder(picked.response.id, |node| node.set_label("Column"));
            if let Some(name) = picked.inner.flatten()
                && name != row.column
            {
                row.column = name;
                changed = true;
            }
            let column = columns.iter().find(|c| c.name == row.column);
            let ops = column.map_or_else(Vec::new, FilterColumn::ops);
            if !ops.contains(&row.op) {
                row.op = Op::Equal;
                changed = true;
            }
            let picked = ComboBox::from_id_salt(("filter-op", index))
                .icon(widgets::dropdown_chevron(p.muted))
                .selected_text(RichText::new(row.op.label()).font(sans(12.0)))
                .width(96.0)
                .show_ui(ui, |ui| {
                    let mut picked = None;
                    for op in &ops {
                        let text = RichText::new(op.label()).font(sans(12.0));
                        if ui.selectable_label(*op == row.op, text).clicked() {
                            picked = Some(*op);
                        }
                    }
                    picked
                });
            ui.ctx().accesskit_node_builder(picked.response.id, |node| node.set_label("Condition"));
            if let Some(op) = picked.inner.flatten()
                && op != row.op
            {
                row.op = op;
                changed = true;
            }
            let placeholder = column.map_or("value", FilterColumn::placeholder);
            let values = row.op.values();
            let right = 26.0;
            let room = ui.available_width() - right;
            let mut value = |ui: &mut Ui, text: &mut String, width: f32, label: &str, take_focus: bool| {
                let edit = TextEdit::singleline(text)
                    .id_salt((label.to_owned(), index))
                    .font(mono(12.5))
                    .desired_width(width)
                    .hint_text(RichText::new(placeholder).font(mono(12.0)).color(p.faint));
                let response = ui.add(edit);
                ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(label));
                changed |= response.changed();
                if take_focus {
                    response.request_focus();
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    *action = Some(BarAction::Apply);
                }
            };
            match values {
                1 => value(ui, &mut row.value, room, "Value", focus == Some(index)),
                2 => {
                    let each = (room - 34.0) / 2.0;
                    value(ui, &mut row.value, each, "From", focus == Some(index));
                    ui.label(RichText::new("and").font(sans(11.5)).color(p.muted));
                    value(ui, &mut row.second, each, "Up to", false);
                }
                _ => {}
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::small_mark(ui, p, "×", "Remove this condition").clicked() {
                    remove = Some(index);
                }
            });
        });
    }
    if let Some(index) = remove {
        state.rows.remove(index);
        if state.rows.is_empty() {
            state.rows.push(Condition::blank(columns));
        }
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<FilterColumn> {
        let column = |name: &str, kind, nullable| FilterColumn { name: name.into(), kind, nullable };
        vec![
            column("id", ColumnKind::Number, false),
            column("plan", ColumnKind::Text, false),
            column("country", ColumnKind::Text, true),
            column("signed_up", ColumnKind::Date, false),
            column("mrr", ColumnKind::Number, true),
            column("active", ColumnKind::Boolean, false),
            column("Odd Name", ColumnKind::Text, true),
            column("tags", ColumnKind::Other, true),
        ]
    }

    fn row(column: &str, op: Op, value: &str, second: &str) -> Condition {
        Condition { column: column.into(), op, value: value.into(), second: second.into() }
    }

    #[test]
    fn rows_write_sql_for_their_database() {
        let (cols, pg, my) = (columns(), Dialect::Postgres, Dialect::Mysql);
        let sql = |r: Condition, d| r.sql(d, &cols);
        assert_eq!(sql(row("plan", Op::Equal, "scale", ""), pg).unwrap(), "plan = 'scale'");
        assert_eq!(sql(row("mrr", Op::Greater, "300", ""), pg).unwrap(), "mrr > 300");
        assert_eq!(sql(row("mrr", Op::Greater, "lots", ""), pg).unwrap(), "mrr > 'lots'");
        assert_eq!(sql(row("active", Op::Equal, "true", ""), pg).unwrap(), "active = true");
        assert_eq!(sql(row("plan", Op::Contains, "ale", ""), pg).unwrap(), "plan ILIKE '%ale%'");
        assert_eq!(sql(row("plan", Op::Contains, "ale", ""), my).unwrap(), "plan LIKE '%ale%'");
        assert_eq!(sql(row("plan", Op::StartsWith, "s", ""), pg).unwrap(), "plan ILIKE 's%'");
        assert_eq!(sql(row("plan", Op::EndsWith, "e", ""), pg).unwrap(), "plan ILIKE '%e'");
        assert_eq!(sql(row("country", Op::IsNull, "ignored", ""), pg).unwrap(), "country IS NULL");
        assert_eq!(sql(row("Odd Name", Op::NotEqual, "x", ""), my).unwrap(), "`Odd Name` <> 'x'");
        assert_eq!(
            sql(row("signed_up", Op::Between, "2026-01-01", "2026-12-31"), pg).unwrap(),
            "signed_up BETWEEN '2026-01-01' AND '2026-12-31'"
        );
        assert_eq!(sql(row("plan", Op::Equal, "it's", ""), pg).unwrap(), "plan = 'it''s'");
        // Not finished yet.
        assert_eq!(sql(row("plan", Op::Equal, "  ", ""), pg), None);
        assert_eq!(sql(row("mrr", Op::Between, "1", ""), pg), None);
    }

    #[test]
    fn rows_leave_out_those_not_finished() {
        let (cols, d) = (columns(), Dialect::Postgres);
        let rows = [
            row("plan", Op::Equal, "scale", ""),
            row("mrr", Op::Greater, "", ""),
            row("id", Op::Less, "9", ""),
        ];
        assert_eq!(rows_sql(&rows, false, d, &cols), "plan = 'scale' AND id < 9");
        assert_eq!(rows_sql(&rows, true, d, &cols), "plan = 'scale' OR id < 9");
    }

    #[test]
    fn what_rows_write_they_read_back() {
        let cols = columns();
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            for (rows, any) in [
                (vec![row("plan", Op::Equal, "scale", "")], false),
                (vec![row("plan", Op::Equal, "scale", ""), row("mrr", Op::Greater, "300", "")], false),
                (vec![row("plan", Op::NotEqual, "a", ""), row("id", Op::LessOrEqual, "-4.5", "")], true),
                (
                    vec![
                        row("signed_up", Op::Between, "2026-01-01", "2026-12-31"),
                        row("id", Op::Greater, "1", ""),
                    ],
                    false,
                ),
                (vec![row("country", Op::IsNull, "", ""), row("mrr", Op::IsNotNull, "", "")], true),
                (
                    vec![
                        row("plan", Op::Contains, "ale", ""),
                        row("plan", Op::StartsWith, "s", ""),
                        row("plan", Op::EndsWith, "e", ""),
                    ],
                    false,
                ),
                (vec![row("plan", Op::Equal, "A and B or it's", "")], false),
                (vec![row("Odd Name", Op::Equal, "x", ""), row("active", Op::Equal, "false", "")], false),
            ] {
                let sql = rows_sql(&rows, any, d, &cols);
                assert_eq!(read_rows(&sql, d, &cols), Some((rows.clone(), any)), "{sql}");
            }
        }
    }

    #[test]
    fn rows_say_when_a_filter_is_too_much_for_them() {
        let (cols, d) = (columns(), Dialect::Postgres);
        for sql in [
            "(plan = 'scale' OR id = 1) AND mrr > 1",
            "plan = 'a' AND id = 1 OR mrr > 1",
            "lower(plan) = 'a'",
            "mrr + 1 > 2",
            "nope = 1",
            "plan IN ('a', 'b')",
            "plan LIKE 'exact'",
            "plan NOT LIKE '%a%'",
            "plan = other_column",
            "plan = 'a' AND",
            "plan",
        ] {
            assert_eq!(read_rows(sql, d, &cols), None, "{sql}");
        }
        assert_eq!(
            read_rows("PLAN = 'a' and ID != 2", d, &cols).unwrap().0,
            [row("plan", Op::Equal, "a", ""), row("id", Op::NotEqual, "2", "")]
        );
    }

    #[test]
    fn a_column_offers_what_suits_it() {
        let cols = columns();
        let ops = |name: &str| cols.iter().find(|c| c.name == name).unwrap().ops();
        assert!(ops("plan").contains(&Op::Contains));
        assert!(!ops("plan").contains(&Op::Greater));
        assert!(!ops("plan").contains(&Op::IsNull), "it can't be NULL");
        assert!(ops("country").contains(&Op::IsNull));
        assert!(ops("mrr").contains(&Op::Between));
        assert!(!ops("mrr").contains(&Op::Contains));
        assert!(ops("signed_up").contains(&Op::Greater));
        assert_eq!(ops("tags"), [Op::Equal, Op::NotEqual, Op::IsNull, Op::IsNotNull]);
    }

    #[test]
    fn another_condition_keeps_the_filter_s_meaning() {
        assert_eq!(with_condition("", "a = 1"), "a = 1");
        assert_eq!(with_condition("b = 2", "a = 1"), "b = 2 AND a = 1");
        assert_eq!(with_condition("b = 2 OR c = 3", "a = 1"), "(b = 2 OR c = 3) AND a = 1");
        assert_eq!(with_condition("name = 'x or y'", "a = 1"), "name = 'x or y' AND a = 1");
    }

    #[test]
    fn an_answer_is_read_only_if_it_can_go_in_the_bar() {
        let written = |filter: &str, order: &str| Written { filter: filter.into(), order: order.into() };
        assert_eq!(
            read_written(r#"{"where": "plan = 'scale'", "order_by": "mrr DESC"}"#),
            Ok(written("plan = 'scale'", "mrr DESC"))
        );
        // However it's wrapped, and with the words it was told to leave out.
        assert_eq!(
            read_written(
                "Here you go:\n```json\n{\"where\": \"WHERE a = 1;\", \"order_by\": \"order by b\"}\n```"
            ),
            Ok(written("a = 1", "b"))
        );
        assert_eq!(read_written(r#"{"where": "", "order_by": "mrr"}"#), Ok(written("", "mrr")));
        assert_eq!(read_written(r#"{"where": "a = 1"}"#), Ok(written("a = 1", "")));

        assert_eq!(
            read_written(r#"{"error": "There's no country column."}"#).unwrap_err(),
            "There's no country column."
        );
        for bad in
            ["no JSON here", "} backwards {", r#"{"where": "#, r#"{"where": "", "order_by": ""}"#, "{}"]
        {
            assert!(read_written(bad).is_err(), "{bad}");
        }
        for unsafe_clause in [
            r#"{"where": "1 = 1; DROP TABLE t"}"#,
            r#"{"where": "1 = 1 -- rest"}"#,
            r#"{"order_by": "a /* rest"}"#,
            r#"{"where": "a = (1"}"#,
        ] {
            let error = read_written(unsafe_clause).unwrap_err();
            assert!(error.starts_with("What the AI wrote can't go in the bar."), "{error}");
        }
    }

    #[test]
    fn a_header_goes_ascending_descending_then_off() {
        let d = Dialect::Postgres;
        assert_eq!(next_order("", d, "mrr"), "mrr ASC");
        assert_eq!(next_order("mrr ASC", d, "mrr"), "mrr DESC");
        assert_eq!(next_order("mrr", d, "mrr"), "mrr DESC");
        assert_eq!(next_order("mrr DESC", d, "mrr"), "");
        assert_eq!(next_order("plan DESC", d, "mrr"), "mrr ASC");
        // Several terms give way to the one clicked.
        assert_eq!(next_order("mrr DESC, plan", d, "mrr"), "mrr ASC");
        assert_eq!(next_order("lower(name)", d, "mrr"), "mrr ASC");
    }

    #[test]
    fn a_value_offers_conditions_to_suit_it() {
        let (cols, d) = (columns(), Dialect::Postgres);
        let of = |name: &str| cols.iter().find(|c| c.name == name).unwrap();
        assert_eq!(value_conditions(d, of("plan"), Some("scale")), ["plan = 'scale'", "plan <> 'scale'"]);
        assert_eq!(
            value_conditions(d, of("mrr"), Some("9.5")),
            ["mrr = 9.5", "mrr <> 9.5", "mrr > 9.5", "mrr < 9.5"]
        );
        assert_eq!(value_conditions(d, of("country"), None), ["country IS NULL", "country IS NOT NULL"]);
    }
}
