//! The SQL editor: egui's text editing with SQL colouring, line numbers,
//! autocomplete from the live schema, ⌘↩ to run the statement under the
//! cursor (or the selection) and ⇧⌘↩ to run them all. A faint bar beside
//! the line numbers marks the statement ⌘↩ would run. Undo and redo are
//! egui's own: ⌘Z, ⇧⌘Z.
//!
//! Lines don't wrap, as in code editors; the editor scrolls both ways. The
//! font and size come from Settings, through [`fonts::look`].

pub mod complete;
pub mod sql;

use std::ops::Range;
use std::sync::Arc;

use egui::text::{ByteIndex, CCursor, CCursorRange, LayoutJob, TextWrapping};
use egui::{
    Align2, Area, Color32, Event, EventFilter, FontId, Frame, Galley, Id, Key, KeyboardShortcut, Margin,
    Modifiers, Order, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, TextFormat, Ui, WidgetInfo,
    pos2, vec2,
};

use crate::fonts;
use crate::theme::{Palette, mono, sans};
use crate::widgets::shortcut_label;
use complete::Offer;
pub use complete::{Link, SchemaIndex, Suggestion, SuggestionKind};
use sql::{Dialect, Kind};

pub const RUN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);
pub const RUN_ALL: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Enter);
/// Ctrl+Space on every platform, as in most editors.
pub const COMPLETE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::CTRL, Key::Space);

const VISIBLE_ITEMS: usize = 8;
/// Fixed, so the list stays under the caret: a wider one is pushed left to fit.
const OFFER_WIDTH: f32 = 320.0;
/// The widest it grows to fit what it shows.
const OFFER_WIDTH_MOST: f32 = 640.0;

pub struct SqlEditor {
    pub text: String,
    id: Id,
    /// Whose SQL this is; strings, comments and quoting differ between databases.
    dialect: Dialect,
    /// The coloured, laid-out text, reused until the text, theme or font changes.
    laid_out: Option<LaidOut>,
    offer: Option<OpenOffer>,
    /// Typing or Ctrl+Space found nothing to offer while the statement's
    /// columns were still being fetched: the schema's version then, and
    /// whether it was Ctrl+Space. The offer is looked for again when they
    /// come (found 2026-11-14: `o.` typed early showed nothing, ever).
    waiting: Option<(u64, bool)>,
    /// Where to put the cursor on the next frame, as a char index.
    move_cursor: Option<usize>,
    /// What to select on the next frame, as char indexes.
    select: Option<(usize, usize)>,
    /// A selection to keep showing, faintly, while the editor isn't focused
    /// (egui drops an unfocused selection): what the AI panel has attached.
    kept: Option<Range<usize>>,
    /// Take focus on the next frame, the cursor where it is: a query tab
    /// come to the front, ready to type in.
    focus: bool,
    /// Ask for focus once more next frame: a click that moved the cursor here
    /// (e.g. "Show in editor") also focuses the button it clicked.
    refocus: bool,
    /// The script's statements, found again when the text changes.
    outline: Option<sql::Outline>,
    /// The lines of the statement under the cursor, for the bar beside the
    /// line numbers; worked out again when the cursor or the text changes.
    marker: Option<Marker>,
}

struct Marker {
    cursor: usize,
    lines: Option<(usize, usize)>,
}

/// Which run a shortcut asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    /// ⌘↩: the selection, or the statement under the cursor.
    Current,
    /// ⇧⌘↩: every statement.
    All,
}

/// What Run current would run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The selected text, as a byte range.
    Selection(Range<usize>),
    /// The statement under the cursor, as `sql::statement_at` finds it.
    Statement(Range<usize>),
}

struct LaidOut {
    text: String,
    dark: bool,
    font: FontId,
    galley: Arc<Galley>,
}

struct OpenOffer {
    offer: Offer,
    selected: usize,
    /// Asked for with Ctrl+Space: it stays open, before anything's typed, as
    /// long as the cursor stays in its word (until 2026-12-12 it closed on the
    /// next frame unless something was typed).
    forced: bool,
}

#[derive(Default)]
pub struct EditorOutput {
    /// A run asked for with ⌘↩ or ⇧⌘↩.
    pub run: Option<Run>,
    /// Tables the query names whose columns autocomplete doesn't know yet.
    pub wants_columns: Vec<String>,
}

impl SqlEditor {
    pub fn new(id: Id, text: impl Into<String>, dialect: Dialect) -> Self {
        Self {
            text: text.into(),
            id,
            dialect,
            laid_out: None,
            offer: None,
            waiting: None,
            move_cursor: None,
            select: None,
            kept: None,
            focus: false,
            refocus: false,
            outline: None,
            marker: None,
        }
    }

    /// What Run current would run now: the selection if there is one, else
    /// the statement under the cursor (the last one before the editor has
    /// had the cursor).
    pub fn target(&self, ctx: &egui::Context) -> Target {
        let range = TextEdit::load_state(ctx, self.id).and_then(|s| s.cursor.char_range());
        match range {
            Some(r) if r.primary != r.secondary => {
                let (a, b) = (r.primary.index.0, r.secondary.index.0);
                Target::Selection(char_to_byte(&self.text, a.min(b))..char_to_byte(&self.text, a.max(b)))
            }
            _ => {
                let cursor = range.map_or(self.text.len(), |r| char_to_byte(&self.text, r.primary.index.0));
                Target::Statement(sql::statement_at(&self.text, cursor, self.dialect))
            }
        }
    }

    pub fn id(&self) -> Id {
        self.id
    }

    pub fn has_focus(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(self.id))
    }

    /// The cursor, as a byte offset; the end of the text before the editor
    /// has had one.
    pub fn cursor(&self, ctx: &egui::Context) -> usize {
        TextEdit::load_state(ctx, self.id)
            .and_then(|s| s.cursor.char_range())
            .map_or(self.text.len(), |r| char_to_byte(&self.text, r.primary.index.0))
    }

    /// Shows `range` (bytes) as selected while the editor isn't focused.
    pub fn keep_selection(&mut self, range: Option<Range<usize>>) {
        self.kept = range;
    }

    /// Replaces `range` (bytes) with `with` as one step ⌘Z undoes, then
    /// selects what went in and focuses the editor.
    pub fn replace(&mut self, ctx: &egui::Context, range: Range<usize>, with: &str) {
        let range = range.start.min(self.text.len())..range.end.min(self.text.len());
        let start = self.text[..range.start].chars().count();
        let end = start + self.text[range.clone()].chars().count();
        // egui saves undo points only once the text has sat still for a
        // second, so save the text as it was now.
        let mut state = TextEdit::load_state(ctx, self.id).unwrap_or_default();
        let mut undoer = state.undoer();
        undoer.add_undo(&(CCursorRange::two(CCursor::new(start), CCursor::new(end)), self.text.clone()));
        state.set_undoer(undoer);
        TextEdit::store_state(ctx, self.id, state);
        self.text.replace_range(range, with);
        self.select = Some((start, start + with.chars().count()));
        self.offer = None;
        self.outline = None;
        self.marker = None;
        self.kept = None;
    }

    /// Selects `range` (bytes) on the next frame and focuses the editor: a
    /// value to type over in SQL written for you.
    pub fn select(&mut self, range: Range<usize>) {
        let start = self.text[..range.start.min(self.text.len())].chars().count();
        let end = self.text[..range.end.min(self.text.len())].chars().count();
        self.select = Some((start, end));
    }

    /// Focuses the editor on its next frame, leaving the cursor where it is.
    pub fn focus(&mut self) {
        self.focus = true;
    }

    /// Puts the cursor at a byte offset, e.g. where the database reported an error.
    pub fn place_cursor(&mut self, byte: usize) {
        let byte = byte.min(self.text.len());
        self.move_cursor = Some(self.text[..byte].chars().count());
    }

    pub fn is_offering(&self) -> bool {
        self.offer.is_some()
    }

    pub fn show(&mut self, ui: &mut Ui, p: &Palette, schema: &SchemaIndex) -> EditorOutput {
        let mut output = EditorOutput::default();
        let id = self.id;
        let focused = ui.memory(|m| m.has_focus(id));

        // Keys for the popup and for running, taken before the text box sees them.
        let open = self.offer.is_some() && focused;
        let (run, up, down, accept, dismiss, forced) = ui.input_mut(|i| {
            // ⇧⌘↩ first: ⌘↩ would match it too, shift being optional.
            let run = if i.consume_shortcut(&RUN_ALL) {
                Some(Run::All)
            } else if i.consume_shortcut(&RUN) {
                Some(Run::Current)
            } else {
                None
            };
            (
                run,
                open && i.consume_key(Modifiers::NONE, Key::ArrowUp),
                open && i.consume_key(Modifiers::NONE, Key::ArrowDown),
                open && (i.consume_key(Modifiers::NONE, Key::Enter)
                    || i.consume_key(Modifiers::NONE, Key::Tab)),
                open && i.consume_key(Modifiers::NONE, Key::Escape),
                focused && i.consume_shortcut(&COMPLETE),
            )
        });
        if let Some(open) = &mut self.offer {
            let n = open.offer.items.len();
            if up {
                open.selected = (open.selected + n - 1) % n;
            }
            if down {
                open.selected = (open.selected + 1) % n;
            }
        }
        if dismiss {
            self.offer = None;
        }
        if accept {
            self.accept();
        }
        let place = match (self.move_cursor.take(), self.select.take()) {
            (Some(at), _) => Some(CCursorRange::one(CCursor::new(at))),
            (None, Some((a, b))) => Some(CCursorRange::two(CCursor::new(a), CCursor::new(b))),
            (None, None) => None,
        };
        if let Some(range) = place {
            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(range));
            TextEdit::store_state(ui.ctx(), id, state);
        }
        if std::mem::take(&mut self.focus) | place.is_some() {
            ui.memory_mut(|m| m.request_focus(id));
            self.refocus = true;
        } else if std::mem::take(&mut self.refocus) {
            ui.memory_mut(|m| m.request_focus(id));
        }

        let look = fonts::look(ui.ctx());
        let font = &look.editor;
        let dark = ui.visuals().dark_mode;
        let dialect = self.dialect;
        let galley = lay_out(&mut self.laid_out, ui, &self.text, p, dialect, dark, font);
        // With no text the one row is flat: the font's own height then, so the
        // 1 lines up with the hint and the gutter is a line tall (2026-11-14).
        let row_height = galley
            .rows
            .first()
            .map(|r| r.height())
            .filter(|h| *h > 0.5)
            .unwrap_or_else(|| ui.fonts_mut(|f| f.row_height(font)));
        let lines = self.text.matches('\n').count() + 1;
        let digit = look.gutter.size * 0.62;
        let gutter = (lines.to_string().len() as f32 * digit + 22.0).max(36.0);

        let hint = format!(
            "-- Write SQL here; {} runs the statement under the cursor",
            shortcut_label(ui.ctx(), &RUN)
        );
        let mut text_output = None;
        // The gutter runs the editor's height, however short the text; in
        // something that grows to fit, as tall as the text.
        let visible = Some(ui.available_height()).filter(|h| h.is_finite()).unwrap_or(0.0);
        let Self { text, laid_out, outline, marker, kept, .. } = self;
        // No minimum size: egui's would draw the editor over whatever is beside it.
        let scroll = ScrollArea::both().min_scrolled_width(0.0).min_scrolled_height(0.0);
        scroll.id_salt(id.with("scroll")).auto_shrink([false; 2]).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let height = (lines as f32 * row_height + 16.0).max(visible);
                let (gutter_rect, _) = ui.allocate_exact_size(vec2(gutter, height), Sense::hover());
                let width = (galley.size().x + 40.0).max(ui.available_width());
                let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, _: f32| {
                    lay_out(laid_out, ui, buffer.as_str(), p, dialect, dark, font)
                };
                let edit = TextEdit::multiline(text)
                    .id(id)
                    .font(font.clone())
                    .code_editor()
                    // Keep focus on Tab, arrows and Escape: Escape only closes the offer.
                    .event_filter(EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    })
                    // With a frame of its own, egui takes the margin from the frame.
                    .frame(Frame::new().inner_margin(Margin::symmetric(8, 8)))
                    .desired_width(width)
                    .desired_rows(1)
                    .hint_text(RichText::new(hint).font(font.clone()).color(p.faint))
                    .layouter(&mut layouter)
                    .show(ui);
                // The statement under the cursor, unless text is selected.
                let lines = match edit.state.cursor.char_range() {
                    Some(r) if r.primary == r.secondary => {
                        let cursor = char_to_byte(text, r.primary.index.0);
                        if edit.response.changed() {
                            *outline = None;
                        }
                        if outline.is_none() || marker.as_ref().is_none_or(|m| m.cursor != cursor) {
                            let outline = outline.get_or_insert_with(|| sql::Outline::new(text, dialect));
                            *marker = Some(Marker { cursor, lines: statement_lines(text, outline, cursor) });
                        }
                        marker.as_ref().and_then(|m| m.lines)
                    }
                    _ => None,
                };
                paint_line_numbers(ui, p, &look.gutter, gutter_rect, row_height, &edit, focused, lines);
                if let Some(kept) = kept.as_ref().filter(|_| !focused) {
                    paint_kept(ui, &edit, text, kept.clone());
                }
                text_output = Some(edit);
            });
        });
        let Some(edit) = text_output else { return output };
        ui.ctx().accesskit_node_builder(edit.response.id, |node| node.set_label("SQL editor"));

        let cursor_char = edit.cursor_range.map(|r| r.primary.index.0);
        let cursor_byte = cursor_char.map(|c| char_to_byte(&self.text, c));

        if run.is_some() {
            output.run = run;
            self.offer = None;
        }

        // What to offer: refreshed as the text changes, closed when the cursor
        // leaves the word, and looked for again when columns it waited on come.
        let typed = ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Text(_) | Event::Paste(_))));
        let arrived = self.waiting.is_some_and(|(seen, _)| seen != schema.version());
        if let Some(cursor) = cursor_byte.filter(|_| edit.response.has_focus()) {
            if edit.response.changed() || forced || self.offer.is_some() || arrived {
                let kept = self.offer.as_ref().is_some_and(|o| o.forced);
                let ask = forced || kept || (arrived && self.waiting.is_some_and(|(_, forced)| forced));
                let (offer, wants) = complete::suggest(&self.text, cursor, schema, ask, self.dialect);
                let waits = !wants.is_empty();
                output.wants_columns = wants;
                let still_open = self.offer.is_some();
                // Typed, asked for, or columns came: a fresh look. Otherwise an
                // open offer only follows the cursor within its word.
                let looked = typed || forced || arrived;
                // Open, and the cursor moved out of its word with nothing typed: closed.
                let same_word = |offer: &Offer| {
                    self.offer.as_ref().is_some_and(|o| o.offer.replace.start == offer.replace.start)
                };
                self.offer = match offer {
                    Some(offer) if looked || (still_open && same_word(&offer)) => {
                        // One moved to with the arrows stays the choice; untouched,
                        // the top one is, so keys or columns that come later and go
                        // on top are chosen (Enter took the plain table until 2026-12-14).
                        let selected = self
                            .offer
                            .as_ref()
                            .filter(|o| o.selected > 0)
                            .and_then(|o| o.offer.items.get(o.selected))
                            .and_then(|s| offer.items.iter().position(|i| i == s))
                            .unwrap_or(0);
                        Some(OpenOffer { offer, selected, forced: forced || kept })
                    }
                    _ => None,
                };
                self.waiting = (self.offer.is_none() && waits && looked).then_some((schema.version(), ask));
            }
        } else {
            self.offer = None;
            self.waiting = None;
        }

        if let (Some(open), Some(range)) = (&self.offer, edit.cursor_range) {
            let caret = edit.galley.pos_from_cursor(range.primary).translate(edit.galley_pos.to_vec2());
            if let Some(index) = show_offer(ui, p, id, caret.left_bottom(), open, &look.editor) {
                if let Some(open) = &mut self.offer {
                    open.selected = index;
                }
                self.accept();
            }
        }
        output
    }

    /// Replaces the word being typed with the chosen suggestion.
    fn accept(&mut self) {
        let Some(open) = self.offer.take() else { return };
        let Some(choice) = open.offer.items.get(open.selected) else { return };
        let range = open.offer.replace.clone();
        self.text.replace_range(range.clone(), &choice.text);
        self.outline = None;
        self.marker = None;
        // After it, or where it says: inside a function's brackets.
        let at = range.start + choice.caret.unwrap_or(choice.text.len());
        self.move_cursor = Some(self.text[..at].chars().count());
    }
}

/// A selection the editor no longer shows itself, painted over the text
/// in a fainter selection colour.
fn paint_kept(ui: &Ui, edit: &egui::text_edit::TextEditOutput, text: &str, range: Range<usize>) {
    let (Some(a), Some(b)) = (text.get(..range.start), text.get(..range.end)) else { return };
    let galley = &edit.galley;
    let min = galley.layout_from_cursor(CCursor::new(a.chars().count()));
    let max = galley.layout_from_cursor(CCursor::new(b.chars().count()));
    let color = ui.visuals().selection.bg_fill.gamma_multiply(0.45);
    for (index, placed) in galley.rows.iter().enumerate().take(max.row + 1).skip(min.row) {
        let left = if index == min.row { placed.row.x_offset(min.column) } else { 0.0 };
        let right = if index == max.row {
            placed.row.x_offset(max.column)
        } else {
            placed.row.size.x + if placed.ends_with_newline { placed.row.height() * 0.5 } else { 0.0 }
        };
        let rect = Rect::from_min_max(pos2(left, 0.0), pos2(right, placed.row.size.y))
            .translate(placed.pos.to_vec2() + edit.galley_pos.to_vec2());
        ui.painter().rect_filled(rect, 0.0, color);
    }
}

/// The text coloured and laid out, from the cache while the text is unchanged:
/// comparing the text is far cheaper than re-colouring it or letting egui
/// hash the whole layout job every frame.
fn lay_out(
    cache: &mut Option<LaidOut>,
    ui: &Ui,
    text: &str,
    p: &Palette,
    dialect: Dialect,
    dark: bool,
    font: &FontId,
) -> Arc<Galley> {
    if let Some(c) = cache
        && c.dark == dark
        && c.font == *font
        && c.text == text
    {
        return c.galley.clone();
    }
    let galley = ui.painter().layout_job(highlight(text, p, dialect, font));
    *cache = Some(LaidOut { text: text.to_owned(), dark, font: font.clone(), galley: galley.clone() });
    galley
}

/// The text as a layout job, coloured by token, never wrapped.
pub fn highlight(text: &str, p: &Palette, dialect: Dialect, font: &FontId) -> LayoutJob {
    let mut job =
        LayoutJob { text: text.to_owned(), wrap: TextWrapping::no_max_width(), ..Default::default() };
    let format = |color: Color32, italics: bool| TextFormat {
        font_id: font.clone(),
        color,
        italics,
        ..Default::default()
    };
    for token in sql::tokens(text, dialect) {
        let fmt = match token.kind {
            Kind::Keyword => format(p.drv_pg, false),
            Kind::Str => format(p.ok, false),
            Kind::Number => format(p.drv_my, false),
            Kind::Comment => format(p.faint, true),
            Kind::Punct => format(p.muted, false),
            Kind::Word | Kind::Quoted | Kind::Space => format(p.fg, false),
        };
        let byte_range = ByteIndex(token.range.start)..ByteIndex(token.range.end);
        job.sections.push(egui::text::LayoutSection {
            leading_space: 0.0,
            wrap_indent: 0.0,
            byte_range,
            format: fmt,
        });
    }
    job
}

/// Line numbers for the text box's lines, the cursor's in full colour, and a
/// bar beside the lines of `statement` (first and last line). A flat row, as
/// empty text has, is taken as `row_height` tall.
#[allow(clippy::too_many_arguments)]
fn paint_line_numbers(
    ui: &Ui,
    p: &Palette,
    font: &FontId,
    rect: Rect,
    row_height: f32,
    edit: &egui::text_edit::TextEditOutput,
    focused: bool,
    statement: Option<(usize, usize)>,
) {
    let painter = ui.painter();
    painter.rect_filled(rect, 0, p.panel);
    painter.vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, p.border));
    let clip = ui.clip_rect();
    let (galley, galley_pos) = (&edit.galley, edit.galley_pos);
    let current_row = edit.cursor_range.filter(|_| focused).map(|r| galley.layout_from_cursor(r.primary).row);
    let mut line = 1;
    for (i, row) in galley.rows.iter().enumerate() {
        let y = galley_pos.y + row.min_y();
        let height = if row.height() > 0.5 { row.height() } else { row_height };
        if y + height >= clip.top() && y <= clip.bottom() {
            let color = if current_row == Some(i) { p.fg } else { p.faint };
            if statement.is_some_and(|(first, last)| (first..=last).contains(&line)) {
                let bar = Rect::from_min_size(pos2(rect.left() + 5.0, y), vec2(2.0, height));
                painter.rect_filled(bar, 0, p.accent.gamma_multiply(0.55));
            }
            painter.text(
                pos2(rect.right() - 8.0, y + height / 2.0),
                Align2::RIGHT_CENTER,
                line,
                font.clone(),
                color,
            );
        }
        if row.ends_with_newline {
            line += 1;
        }
        if y > clip.bottom() {
            break;
        }
    }
}

/// The first and last line of the code of the statement around `cursor`.
fn statement_lines(text: &str, outline: &sql::Outline, cursor: usize) -> Option<(usize, usize)> {
    let code = outline.code_at(cursor)?;
    let line = |offset: usize| text.as_bytes()[..offset].iter().filter(|&&b| b == b'\n').count() + 1;
    Some((line(code.start), line(code.end)))
}

/// Draws the suggestion list under the caret; returns a clicked item's index.
/// `font` is the editor's: suggestions are names to type, drawn as they'll read.
fn show_offer(ui: &Ui, p: &Palette, id: Id, at: Pos2, open: &OpenOffer, font: &FontId) -> Option<usize> {
    let items = &open.offer.items;
    let first =
        open.selected.saturating_sub(VISIBLE_ITEMS - 1).min(items.len().saturating_sub(VISIBLE_ITEMS));
    // Wide enough for the longest shown (a JOIN's ON clause), to a point.
    let name_font = FontId::new(12.0, font.family.clone());
    let measure = |text: &str, font: FontId| {
        ui.painter().layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER).size().x
    };
    let width = items
        .iter()
        .skip(first)
        .take(VISIBLE_ITEMS)
        .map(|item| {
            26.0 + measure(&item.text, name_font.clone()) + 16.0 + measure(&item.detail, sans(11.0)) + 8.0
        })
        .fold(OFFER_WIDTH, f32::max)
        .min(OFFER_WIDTH_MOST);
    let mut clicked = None;
    Area::new(id.with("offer")).order(Order::Foreground).fixed_pos(at + vec2(0.0, 4.0)).show(
        ui.ctx(),
        |ui| {
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border_strong))
                .corner_radius(7)
                .inner_margin(Margin::same(4))
                .shadow(egui::epaint::Shadow { offset: [0, 4], blur: 12, spread: 0, color: p.shadow })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (index, item) in items.iter().enumerate().skip(first).take(VISIBLE_ITEMS) {
                        let selected = index == open.selected;
                        let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
                        response.widget_info(|| {
                            WidgetInfo::selected(egui::Role::ListBoxOption, true, selected, &item.text)
                        });
                        if selected || response.hovered() {
                            ui.painter().rect_filled(rect, 5, if selected { p.accent_tint } else { p.hov });
                        }
                        let tag = match item.kind {
                            SuggestionKind::Table => "T",
                            SuggestionKind::Column => "C",
                            SuggestionKind::Keyword => "K",
                            SuggestionKind::Function => "F",
                            SuggestionKind::Join => "J",
                        };
                        ui.painter().text(
                            rect.left_center() + vec2(8.0, 0.0),
                            Align2::LEFT_CENTER,
                            tag,
                            mono(10.0),
                            p.faint,
                        );
                        ui.painter().text(
                            rect.left_center() + vec2(26.0, 0.0),
                            Align2::LEFT_CENTER,
                            &item.text,
                            FontId::new(12.0, font.family.clone()),
                            p.fg,
                        );
                        ui.painter().text(
                            rect.right_center() - vec2(8.0, 0.0),
                            Align2::RIGHT_CENTER,
                            &item.detail,
                            sans(11.0),
                            p.faint,
                        );
                        if response.clicked() {
                            clicked = Some(index);
                        }
                    }
                    if items.len() > VISIBLE_ITEMS {
                        ui.label(
                            RichText::new(format!("{} more…", items.len() - VISIBLE_ITEMS))
                                .font(sans(11.0))
                                .color(p.faint),
                        );
                    }
                });
        },
    );
    clicked
}

fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices().nth(char_index).map_or(text.len(), |(b, _)| b)
}
