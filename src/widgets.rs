//! Small painted widgets that egui doesn't ship in the shape the design needs.

use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Frame, Galley, Id, Margin, Pos2, Rect, Response, RichText,
    Role, Sense, Stroke, StrokeKind, TextEdit, TextFormat, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use crate::model::{Driver, Environment};
use crate::theme::{Palette, mono, sans, semibold};

/// Lays out one line of text, cut with an ellipsis at `max_width`.
pub fn one_line(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// Mono, uppercase, letter-spaced label that heads a group: SERVER, FILE.
/// How far below the top of a line of text in `font` its baseline sits, to
/// line up text of two sizes as type does: on the baseline.
pub fn baseline(ui: &Ui, font: FontId) -> f32 {
    let galley = ui.painter().layout_no_wrap("x".to_owned(), font, Color32::PLACEHOLDER);
    galley.rows.first().and_then(|r| r.row.glyphs.first().map(|g| r.pos.y + g.pos.y)).unwrap_or(0.0)
}

pub fn caps(ui: &mut Ui, p: &Palette, text: &str) -> Response {
    let job = LayoutJob::single_section(
        text.to_uppercase(),
        TextFormat { font_id: mono(10.0), color: p.faint, extra_letter_spacing: 0.9, ..Default::default() },
    );
    ui.label(job)
}

/// The same label in the interface's sans face, for the Connections window.
pub fn caps_sans(ui: &mut Ui, p: &Palette, text: &str) -> Response {
    let job = LayoutJob::single_section(
        text.to_uppercase(),
        TextFormat {
            font_id: semibold(10.0),
            color: p.faint,
            extra_letter_spacing: 0.7,
            ..Default::default()
        },
    );
    ui.label(job)
}

pub fn field_label(ui: &mut Ui, p: &Palette, text: &str) -> Response {
    ui.label(RichText::new(text).font(sans(11.5)).color(p.muted))
}

pub fn note(ui: &mut Ui, p: &Palette, text: &str) -> Response {
    ui.label(RichText::new(text).font(mono(10.5)).color(p.faint))
}

/// A note under a field, in the interface's sans face.
pub fn note_sans(ui: &mut Ui, p: &Palette, text: &str) -> Response {
    ui.label(RichText::new(text).font(sans(11.5)).color(p.faint))
}

pub struct InputOpts<'a> {
    pub hint: &'a str,
    pub mono: bool,
    pub password: bool,
    pub invalid: bool,
    pub labelled_by: Option<Id>,
    pub id: Option<Id>,
    /// The text's size, to match what's around it; otherwise 12.5 mono, 13 sans.
    pub size: Option<f32>,
    /// A × at the right end while there's text, as in the Where bar, named
    /// this: it empties the field and leaves it focused, and the field's
    /// response says it changed.
    pub clear: Option<&'a str>,
}

impl Default for InputOpts<'_> {
    fn default() -> Self {
        Self {
            hint: "",
            mono: true,
            password: false,
            invalid: false,
            labelled_by: None,
            id: None,
            size: None,
            clear: None,
        }
    }
}

/// A bordered single-line input filling the available width.
/// A small × or + with no frame of its own.
pub fn small_mark(ui: &mut Ui, p: &Palette, mark: &str, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, label));
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 5, p.hov);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let color = if hovered { p.fg } else { p.muted };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, mark, sans(14.0), color);
    response.on_hover_text(label)
}

pub fn input(ui: &mut Ui, p: &Palette, text: &mut String, opts: InputOpts<'_>) -> Response {
    ui.scope(|ui| {
        if opts.invalid {
            let err = Stroke::new(1.0, p.err);
            let w = &mut ui.visuals_mut().widgets;
            w.inactive.bg_stroke = err;
            w.hovered.bg_stroke = err;
        }
        let font = if opts.mono { mono(opts.size.unwrap_or(12.5)) } else { sans(opts.size.unwrap_or(13.0)) };
        // Room at the right end for the ×, kept whether it shows or not.
        let right = if opts.clear.is_some() { 10 + CLEAR_ROOM } else { 10 };
        let mut edit = TextEdit::singleline(text)
            .font(font)
            .margin(Margin { left: 10, right, top: 7, bottom: 7 })
            .desired_width(f32::INFINITY)
            .password(opts.password)
            .hint_text(RichText::new(opts.hint).color(p.faint));
        if let Some(id) = opts.id {
            edit = edit.id(id);
        }
        let mut response = ui.add(edit);
        if let Some(label) = opts.clear
            && !text.is_empty()
        {
            let rect = response.rect;
            let mark = Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(20.0, 20.0));
            if ui.put(mark, |ui: &mut Ui| small_mark(ui, p, "×", label)).clicked() {
                text.clear();
                response.request_focus();
                response.mark_changed();
            }
        }
        match opts.labelled_by {
            Some(label) => response.labelled_by(label),
            None => response,
        }
    })
    .inner
}

/// What [`input`] keeps clear at its right end for its ×: the mark and a
/// little either side.
const CLEAR_ROOM: i8 = 18;

/// The system's name for its file browser, as its own apps put it.
pub fn show_in_folder() -> &'static str {
    if cfg!(target_os = "macos") {
        "Show in Finder"
    } else if cfg!(target_os = "windows") {
        "Show in Explorer"
    } else {
        "Show in Folder"
    }
}

/// Shows a file in the system's file browser, selected where it can be.
pub fn reveal(path: &std::path::Path) {
    let mut command = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg("-R").arg(path);
        c
    } else if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("explorer");
        c.arg(format!("/select,{}", path.display()));
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path.parent().unwrap_or(path));
        c
    };
    let _ = command.spawn();
}

/// Words that do something, underlined, as "undo" is: "Add a condition".
pub fn link(ui: &mut Ui, p: &Palette, text: &str) -> bool {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), sans(12.0), Color32::PLACEHOLDER);
    let (rect, response) = ui.allocate_exact_size(galley.size() + vec2(4.0, 6.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, text));
    let color = if response.hovered() || response.has_focus() { p.fg } else { p.muted };
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let at = pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0);
    let underline = at.y + galley.size().y;
    ui.painter().galley(at, galley, color);
    ui.painter().hline(rect.left() + 2.0..=rect.right() - 2.0, underline, Stroke::new(1.0, color));
    response.clicked()
}

/// A segmented track's edge to its segments, and the room between them.
const SEGMENT_INSET: f32 = 3.0;
const SEGMENT_GAP: f32 = 2.0;
/// The room a segment leaves around its label.
const SEGMENT_PAD: egui::Vec2 = vec2(12.0, 5.0);

/// A row of mutually exclusive options in a sunken track.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let options: Vec<(T, Option<Icon>, &str)> = options.iter().map(|(v, label)| (*v, None, *label)).collect();
    segmented_icons_some(ui, p, value, &options, &|_| true, None)
}

/// How wide `segmented` is with these options, to see whether it fits.
pub fn segmented_width<T>(ui: &Ui, options: &[(T, &str)]) -> f32 {
    let segments: f32 = options
        .iter()
        .map(|(_, label)| {
            let galley = ui.painter().layout_no_wrap((*label).to_owned(), sans(12.5), Color32::PLACEHOLDER);
            galley.size().x + SEGMENT_PAD.x * 2.0
        })
        .sum();
    segments + SEGMENT_GAP * (options.len().saturating_sub(1)) as f32 + SEGMENT_INSET * 2.0
}

/// The same, with an icon before each label where one is given, the picked
/// one's in `tint`: a table tab's Data | Structure | Diagram, in its kind's
/// colour from the tables list, a table's blue or a view's green (2026-12-12).
pub fn segmented_icons<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    value: &mut T,
    options: &[(T, Option<Icon>, &str)],
    tint: Color32,
) -> bool {
    segmented_icons_some(ui, p, value, options, &|_| true, Some(tint))
}

/// The same, with only the options `enabled` says answering; the rest are
/// dimmed. The picked one's icon in `tint`, or its label's colour.
pub fn segmented_icons_some<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    value: &mut T,
    options: &[(T, Option<Icon>, &str)],
    enabled: &dyn Fn(T) -> bool,
    tint: Option<Color32>,
) -> bool {
    /// An icon's size, and the room between it and its label.
    const ICON: f32 = 14.0;
    const ICON_GAP: f32 = 6.0;
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, _, label)| {
            ui.painter().layout_no_wrap((*label).to_owned(), sans(12.5), Color32::PLACEHOLDER)
        })
        .collect();
    let height = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max) + SEGMENT_PAD.y * 2.0;
    let icon_room = |icon: &Option<Icon>| if icon.is_some() { ICON + ICON_GAP } else { 0.0 };
    let widths: Vec<f32> = galleys
        .iter()
        .zip(options)
        .map(|(g, (_, icon, _))| g.size().x + icon_room(icon) + SEGMENT_PAD.x * 2.0)
        .collect();
    let total = vec2(
        widths.iter().sum::<f32>()
            + SEGMENT_GAP * (options.len().saturating_sub(1)) as f32
            + SEGMENT_INSET * 2.0,
        height + SEGMENT_INSET * 2.0,
    );
    let (track, _) = ui.allocate_exact_size(total, Sense::hover());
    ui.painter().rect(track, 8, p.panel, Stroke::new(1.0, p.border), StrokeKind::Inside);

    let mut changed = false;
    let mut x = track.left() + SEGMENT_INSET;
    for (i, ((option, icon, label), galley)) in options.iter().zip(galleys).enumerate() {
        let rect = Rect::from_min_size(pos2(x, track.top() + SEGMENT_INSET), vec2(widths[i], height));
        x += widths[i] + SEGMENT_GAP;
        let live = enabled(*option);
        let sense = if live { Sense::click() } else { Sense::hover() };
        let response = ui.interact(rect, ui.scope_id().with(("segment", i)), sense);
        let selected = *value == *option;
        response.widget_info(|| WidgetInfo::selected(Role::RadioButton, live, selected, *label));
        if response.clicked() && !selected {
            *value = *option;
            changed = true;
        }
        let painter = ui.painter();
        if selected {
            painter.rect_filled(rect.translate(vec2(0.0, 1.0)), 6, p.shadow);
            painter.rect_filled(rect, 6, p.surface);
        }
        let color = if !live {
            p.faint.gamma_multiply(0.7)
        } else if selected || response.hovered() {
            p.fg
        } else {
            p.muted
        };
        let room = icon_room(icon);
        let text_at = rect.center() - galley.size() / 2.0 + vec2(room / 2.0, 0.0);
        if let Some(icon) = icon {
            let color = match tint {
                Some(tint) if selected && live => tint,
                _ => color,
            };
            icon.paint_sized(painter, pos2(text_at.x - ICON_GAP - ICON / 2.0, rect.center().y), color, ICON);
        }
        painter.galley(text_at, galley, color);
        focus_ring(ui, &response, rect, 6);
    }
    changed
}

/// A pill toggle used for environment tags.
pub fn chip(ui: &mut Ui, p: &Palette, label: &str, selected: bool, colors: (Color32, Color32)) -> Response {
    let galley = chip_text(ui, label);
    let size = galley.size() + vec2(18.0, 7.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, label));
    let (fill, text) = if selected {
        (colors.1, colors.0)
    } else if response.hovered() {
        (p.hov, p.fg)
    } else {
        (p.hov, p.muted)
    };
    let radius = CornerRadius::same((size.y / 2.0) as u8);
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text);
    focus_ring(ui, &response, rect, radius);
    response
}

/// A chip's words: small capitals, a little spaced.
fn chip_text(ui: &Ui, label: &str) -> std::sync::Arc<egui::Galley> {
    let format = TextFormat {
        font_id: semibold(10.0),
        extra_letter_spacing: 0.5,
        color: Color32::PLACEHOLDER,
        ..Default::default()
    };
    ui.painter().layout_job(LayoutJob::single_section(label.to_uppercase(), format))
}

/// A dialog's title, with the connection's tag after it where the dialog
/// changes something there: STAGING or PROD, as the toolbar shows it
/// (2026-12-11: "This is a Prod connection" was said in words).
pub fn dialog_title(ui: &mut Ui, p: &Palette, title: &str, environment: Option<Environment>) {
    ui.scope(|ui| {
        // A line as tall as the title, not a button's 30 points.
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(egui::RichText::new(title).font(semibold(15.0)).color(p.fg));
            if let Some(env) = environment {
                tag(ui, env.label(), p.env(env));
            }
        });
    });
}

/// A chip that only says something, as the toolbar's STAGING does: in a
/// dialog, the connection's environment (2026-12-11; spelt out before,
/// "This is a Staging connection.").
pub fn tag(ui: &mut Ui, label: &str, (fg, bg): (Color32, Color32)) -> Response {
    let galley = chip_text(ui, label);
    let size = galley.size() + vec2(18.0, 7.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, label));
    ui.painter().rect_filled(rect, CornerRadius::same((size.y / 2.0) as u8), bg);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ghost,
    Outline,
    Primary,
    Danger,
}

/// A dialog's buttons, from the right, in a row as tall as they are. A
/// right-to-left layout given the rest of the dialog would fill its height,
/// and a dialog keeps the size it last had, so after showing more it would
/// stay that tall, mostly empty.
pub fn button_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = vec2(ui.available_width(), 32.0);
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), add).inner
}

pub fn button(ui: &mut Ui, p: &Palette, kind: Kind, label: &str, enabled: bool) -> Response {
    button_with_key(ui, p, kind, label, None, enabled)
}

/// A button that also shows the key that triggers it, e.g. "Connect ↩".
/// The key is drawn but not announced; the accessible name is just `label`.
pub fn button_with_key(
    ui: &mut Ui,
    p: &Palette,
    kind: Kind,
    label: &str,
    key: Option<&str>,
    enabled: bool,
) -> Response {
    let font = match kind {
        Kind::Primary | Kind::Danger => semibold(12.5),
        Kind::Ghost | Kind::Outline => sans(12.5),
    };
    let text = match key {
        Some(key) => format!("{label}  {key}"),
        None => label.to_owned(),
    };
    let galley = ui.painter().layout_no_wrap(text, font, Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + 28.0, 32.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let hovered = enabled && response.hovered();
    let (fill, stroke, text) = match kind {
        Kind::Ghost => (
            if hovered { p.hov } else { Color32::TRANSPARENT },
            Stroke::NONE,
            if hovered { p.fg } else { p.muted },
        ),
        Kind::Outline => (if hovered { p.hov } else { p.surface }, Stroke::new(1.0, p.border_strong), p.fg),
        Kind::Primary => (if hovered { lighten(p.accent) } else { p.accent }, Stroke::NONE, p.accent_ink),
        Kind::Danger => (if hovered { lighten(p.err) } else { p.err }, Stroke::NONE, p.surface),
    };
    let alpha = if enabled { 1.0 } else { 0.5 };
    ui.painter().rect(rect, 8, fill.gamma_multiply(alpha), stroke, StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text.gamma_multiply(alpha));
    focus_ring(ui, &response, rect, 8);
    response
}

/// The + beside a heading, for one more of what it heads: quieter than a button.
pub fn plus_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(22.0, 20.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 5, p.hov);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let color = if hovered { p.fg } else { p.muted };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "+", mono(14.0), color);
    response.on_hover_text(label)
}

/// A line in a menu, with its key shown, not part of its name. Returns whether it was chosen.
pub fn menu_item(ui: &mut Ui, label: &str, keys: String, enabled: bool) -> bool {
    let button = if keys.is_empty() {
        egui::Button::new(label)
    } else {
        egui::Button::new(label).shortcut_text(keys.clone())
    };
    let response = ui.add_enabled(enabled, button);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if !keys.is_empty() {
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_keyboard_shortcut(keys));
    }
    response.clicked()
}

/// The room in a menu after its widest item's text (or keys, or ›), to the menu's edge,
/// in sizes of the menu's font: 37.5 points at 12.5.
const MENU_ROOM: f32 = 3.0;

/// The room never takes a menu past this width, and one this wide already gets none.
const MENU_ROOM_UP_TO: f32 = 150.0;

/// Gives a menu or submenu [`MENU_ROOM`] after its widest item's text, up to
/// [`MENU_ROOM_UP_TO`]. Call it last in the menu: a menu measures itself in a hidden first
/// frame, each item taking only the room it needs, and keeps that width while it's open.
pub fn menu_width(ui: &mut Ui) {
    if !ui.is_sizing_pass() {
        return;
    }
    let spacing = ui.spacing();
    let border = ui.visuals().window_stroke.width;
    // Around the items: the menu's margin and its border; after the text already, an
    // item's padding as well.
    let around = spacing.menu_margin.sum().x + 2.0 * border;
    let after = spacing.button_padding.x + spacing.menu_margin.rightf() + border;
    let measured = ui.min_rect().width() + around;
    let room = MENU_ROOM * egui::TextStyle::Button.resolve(ui.style()).size;
    let width = (measured - after + room).min(MENU_ROOM_UP_TO).max(measured);
    ui.set_min_width(width - around);
}

/// A tooltip for something with a shortcut: what it is and its key on the first
/// row, and anything more to say below.
pub fn key_tip<'a>(
    p: &'a Palette,
    title: &'a str,
    key: &'a str,
    more: Option<&'a str>,
) -> impl FnOnce(&mut Ui) + 'a {
    move |ui| {
        let format = |font_id, color| TextFormat { font_id, color, ..Default::default() };
        let mut first = LayoutJob::default();
        first.append(title, 0.0, format(semibold(12.5), p.fg));
        first.append(key, 8.0, format(sans(12.5), p.muted));
        ui.label(first);
        if let Some(more) = more {
            ui.label(more);
        }
    }
}

/// An outlined button that adds something: a drawn plus, then the label,
/// as + Insert on a table tab's strip.
pub fn add_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    outlined_word(ui, p, Some(Icon::Plus), label, label)
}

/// An outlined button with a drawn icon and a word, as + Insert is.
pub fn icon_word_button(ui: &mut Ui, p: &Palette, icon: Icon, word: &str) -> Response {
    outlined_word(ui, p, Some(icon), word, word)
}

/// How wide `add_button` or `icon_word_button` is with `word` on it, to centre a row of them.
pub fn icon_word_width(ui: &Ui, word: &str) -> f32 {
    let galley = ui.painter().layout_no_wrap(word.to_owned(), sans(12.5), Color32::PLACEHOLDER);
    14.0 + 14.0 + 6.0 + galley.size().x + 14.0
}

/// An outlined button with only a word on it: the toolbar's SQL, for New query
/// (2026-11-14: text only, no plus; drawn icons before). `label` names it for
/// screen readers.
pub fn word_button(ui: &mut Ui, p: &Palette, word: &str, label: &str) -> Response {
    outlined_word(ui, p, None, word, label)
}

/// An outlined button with a word, and an icon before it if it has one.
fn outlined_word(ui: &mut Ui, p: &Palette, icon: Option<Icon>, word: &str, label: &str) -> Response {
    let galley = ui.painter().layout_no_wrap(word.to_owned(), sans(12.5), Color32::PLACEHOLDER);
    // A drawn icon, as Where has its funnel: 14 points, then the word.
    let lead = if icon.is_some() { 14.0 + 6.0 } else { 0.0 };
    let size = vec2(14.0 + lead + galley.size().x + 14.0, 32.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let fill = if response.hovered() { p.hov } else { p.surface };
    // The icon in the toolbar's icon buttons' grey, the word a step darker so it
    // reads as dark as the icons; both darker when hovered, as theirs are (2026-11-14).
    let (icon_color, word_color) = if response.hovered() { (p.fg, p.fg) } else { (p.muted, p.muted_text) };
    ui.painter().rect(rect, 8, fill, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
    let y = rect.center().y;
    if let Some(icon) = icon {
        icon.paint_sized(ui.painter(), pos2(rect.left() + 21.0, y), icon_color, 14.0);
    }
    ui.painter().galley(pos2(rect.left() + 14.0 + lead, y - galley.size().y / 2.0), galley, word_color);
    focus_ring(ui, &response, rect, 8);
    response
}

/// Icons drawn as vector shapes, so they need no font (UI-4) and stay sharp
/// at any scale.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    /// A funnel: Filters.
    Funnel,
    /// A plus: Insert, on a table tab's strip (X1, design/row-panel-button.html, 2026-11-13).
    Plus,
    /// A plug, upright, cord down: the Connections window.
    Plug,
    /// A window with a plus at its corner: New window (W2,
    /// design/toolbar-add-icons.html, 2026-11-13; the plus was inside it before).
    NewWindow,
    /// A circle, half filled: light and dark.
    Appearance,
    /// A small table, a header row over the rest: the data grid.
    Table,
    /// Three bulleted lines: a list, as of a table's columns.
    List,
    /// Angle brackets and a slash: code.
    Code,
    /// A tick: done.
    Check,
    /// A cross: failed.
    Cross,
    /// A four-pointed star: the AI.
    Spark,
    /// An i in a circle: more about something, on hover.
    Info,
    /// An open eye: show what's hidden; a view, in the tables list.
    Eye,
    /// The same eye, struck through: hide it again.
    EyeOff,
    /// Two squares, one over the other: copy.
    Copy,
    /// An arrow out of a box's corner: open somewhere new.
    Open,
    /// A folder with a tab: choose a file.
    Folder,
    /// A chevron pointing left: the page before.
    Back,
    /// A chevron pointing right: the page after.
    Forward,
    /// A window with a panel down its right side, filled in: it's showing (P1,
    /// design/row-panel-button.html, 2026-11-13; a chevron that flipped before).
    PanelShown,
    /// The same window, its panel empty: it's put away.
    PanelHidden,
    /// An elephant's head, ears out and trunk curled: PostgreSQL.
    Elephant,
    /// A dolphin, leaping: MySQL.
    Dolphin,
    /// A sea lion lying down, its head raised: MariaDB.
    SeaLion,
    /// A feather, its vane split once: SQLite.
    Feather,
    /// A cog of eight teeth: how something is laid out.
    Gear,
    /// A table on the left joined to two on the right: a table's diagram.
    Diagram,
    /// A frame's four corners round a small square: back to the middle.
    Recentre,
    /// A house with a door: back to where it started.
    Home,
    /// An italic f and an x: a function.
    Function,
    /// A triangle pointing right, as on a play button: a procedure, which is run.
    Run,
    /// A hash, for a number: a sequence.
    Hash,
    /// A padlock, shut: saved secrets (Settings → Secrets, 2026-12-12).
    Lock,
    /// A clock face: history (QRY-15).
    Clock,
    /// An arrow into a bar: put it in at the cursor.
    Insert,
}

/// Each database's mark, after the animal or object its project uses. Marks
/// are drawn in the muted text colour, all alike: the shape tells them apart
/// (decided 2026-11-05).
pub fn driver_icon(driver: Driver) -> Icon {
    match driver {
        Driver::Postgres => Icon::Elephant,
        Driver::Mysql => Icon::Dolphin,
        Driver::Mariadb => Icon::SeaLion,
        Driver::Sqlite => Icon::Feather,
    }
}

impl Icon {
    /// Paints the icon to fit a 16-point square centred on `center`.
    pub fn paint(self, painter: &egui::Painter, center: Pos2, color: Color32) {
        self.paint_sized(painter, center, color, 16.0);
    }

    /// Paints the icon to fit a square of `size` points centred on `center`.
    /// Shapes are drawn on a 24-unit grid, as icon sets do, or (the smaller
    /// ones) a 16-unit one; strokes keep their width at any size.
    pub fn paint_sized(self, painter: &egui::Painter, center: Pos2, color: Color32, size: f32) {
        let stroke = Stroke::new(1.3, color);
        let k = size / 16.0;
        let at = |x: f32, y: f32| center + vec2(x - 12.0, y - 12.0) * (size / 24.0);
        let at16 = |x: f32, y: f32| center + vec2(x - 8.0, y - 8.0) * k;
        // A quarter circle of radius r around (cx, cy), from one angle to another.
        let arc = |cx: f32, cy: f32, r: f32, from: f32, to: f32| {
            (0..=8).map(move |i| {
                let a = (from + (to - from) * i as f32 / 8.0).to_radians();
                at(cx + r * a.cos(), cy + r * a.sin())
            })
        };
        // A cubic Bézier from one grid point to another by two control points,
        // as the points after the first, so curves chain into one path.
        let curve = |from: (f32, f32), c1: (f32, f32), c2: (f32, f32), to: (f32, f32)| {
            (1..=10).map(move |i| {
                let t = i as f32 / 10.0;
                let u = 1.0 - t;
                let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                at(a * from.0 + b * c1.0 + c * c2.0 + d * to.0, a * from.1 + b * c1.1 + c * c2.1 + d * to.1)
            })
        };
        match self {
            Icon::Diagram => {
                for (x, y) in [(1.5, 5.75), (10.0, 2.0), (10.0, 9.5)] {
                    let table = Rect::from_min_max(at16(x, y), at16(x + 4.5, y + 4.5));
                    painter.rect_stroke(table, k, stroke, StrokeKind::Middle);
                }
                for (a, b) in [((6.0, 8.0), (8.0, 8.0)), ((8.0, 4.25), (8.0, 11.75))] {
                    painter.line_segment([at16(a.0, a.1), at16(b.0, b.1)], stroke);
                }
                for y in [4.25, 11.75] {
                    painter.line_segment([at16(8.0, y), at16(10.0, y)], stroke);
                }
            }
            Icon::Recentre => {
                for (x, y, dx, dy) in [
                    (2.5, 2.5, 1.0, 1.0),
                    (13.5, 2.5, -1.0, 1.0),
                    (2.5, 13.5, 1.0, -1.0),
                    (13.5, 13.5, -1.0, -1.0),
                ] {
                    let corner = vec![at16(x, y + 3.0 * dy), at16(x, y), at16(x + 3.0 * dx, y)];
                    painter.add(egui::Shape::line(corner, stroke));
                }
                let middle = Rect::from_min_max(at16(6.0, 6.0), at16(10.0, 10.0));
                painter.rect_stroke(middle, k, stroke, StrokeKind::Middle);
            }
            Icon::Home => {
                let roof = vec![at16(2.5, 7.25), at16(8.0, 2.75), at16(13.5, 7.25)];
                painter.add(egui::Shape::line(roof, stroke));
                // Up from one side, round the door, and up the other.
                let walls = [
                    (4.0, 6.25),
                    (4.0, 13.0),
                    (6.75, 13.0),
                    (6.75, 9.75),
                    (9.25, 9.75),
                    (9.25, 13.0),
                    (12.0, 13.0),
                    (12.0, 6.25),
                ];
                painter.add(egui::Shape::line(walls.iter().map(|&(x, y)| at16(x, y)).collect(), stroke));
            }
            Icon::Function => {
                // The f's hook, its stem and its tail as one line, then its bar, then the x.
                let f: Vec<Pos2> = [at(13.0, 5.2)]
                    .into_iter()
                    .chain(curve((13.0, 5.2), (11.9, 4.0), (9.6, 4.2), (9.2, 6.4)))
                    .chain([at(7.4, 17.6)])
                    .chain(curve((7.4, 17.6), (7.0, 19.8), (4.8, 20.1), (3.6, 19.0)))
                    .collect();
                painter.add(egui::Shape::line(f, stroke));
                painter.line_segment([at(5.6, 10.5), at(11.6, 10.5)], stroke);
                painter.line_segment([at(14.0, 11.0), at(19.5, 18.5)], stroke);
                painter.line_segment([at(19.5, 11.0), at(14.0, 18.5)], stroke);
            }
            Icon::Run => {
                let triangle = vec![at(7.5, 5.2), at(18.5, 12.0), at(7.5, 18.8)];
                painter.add(egui::Shape::closed_line(triangle, stroke));
            }
            Icon::Hash => {
                for (a, b) in [((10.0, 4.5), (8.0, 19.5)), ((16.5, 4.5), (14.5, 19.5))] {
                    painter.line_segment([at(a.0, a.1), at(b.0, b.1)], stroke);
                }
                for (from, to, y) in [(5.0, 20.0, 9.5), (4.0, 19.0, 14.5)] {
                    painter.line_segment([at(from, y), at(to, y)], stroke);
                }
            }
            Icon::Gear => {
                // Eight flat-topped teeth round a ring, then the hole in the middle.
                let point = |r: f32, degrees: f32| {
                    let a = (degrees - 90.0).to_radians();
                    at(12.0 + r * a.cos(), 12.0 + r * a.sin())
                };
                let outline: Vec<Pos2> = (0..8)
                    .flat_map(|tooth| {
                        let a = tooth as f32 * 45.0;
                        [point(6.6, a - 15.0), point(9.4, a - 9.0), point(9.4, a + 9.0), point(6.6, a + 15.0)]
                    })
                    .collect();
                painter.add(egui::Shape::closed_line(outline, stroke));
                painter.circle_stroke(at(12.0, 12.0), 2.9 * size / 24.0, stroke);
            }
            Icon::Plug => {
                // Prongs, then the body with rounded lower corners, then the cord.
                for x in [9.0, 15.0] {
                    painter.line_segment([at(x, 2.0), at(x, 8.0)], stroke);
                }
                let body: Vec<Pos2> = [at(6.0, 8.0), at(18.0, 8.0)]
                    .into_iter()
                    .chain(arc(14.0, 13.0, 4.0, 0.0, 90.0))
                    .chain(arc(10.0, 13.0, 4.0, 90.0, 180.0))
                    .collect();
                painter.add(egui::Shape::closed_line(body, stroke));
                painter.line_segment([at(12.0, 17.0), at(12.0, 22.0)], stroke);
            }
            Icon::NewWindow => {
                // The frame, open at its bottom right for the plus, and its title bar.
                let frame: Vec<Pos2> = std::iter::once(at(12.0, 18.5))
                    .chain(arc(4.2, 16.8, 1.7, 90.0, 180.0))
                    .chain(arc(4.2, 5.2, 1.7, 180.0, 270.0))
                    .chain(arc(16.8, 5.2, 1.7, 270.0, 360.0))
                    .chain(std::iter::once(at(18.5, 11.0)))
                    .collect();
                painter.add(egui::Shape::line(frame, stroke));
                painter.line_segment([at(2.5, 8.0), at(18.5, 8.0)], stroke);
                painter.line_segment([at(19.0, 14.8), at(19.0, 21.2)], stroke);
                painter.line_segment([at(15.8, 18.0), at(22.2, 18.0)], stroke);
            }
            Icon::Appearance => {
                painter.circle_stroke(center, 5.6 * k, stroke);
                // The right half, filled.
                let half: Vec<Pos2> = (0..=16)
                    .map(|i| {
                        let a = (-90.0 + 180.0 * i as f32 / 16.0f32).to_radians();
                        center + vec2(a.cos(), a.sin()) * 5.6 * k
                    })
                    .collect();
                painter.add(egui::Shape::convex_polygon(half, color, Stroke::NONE));
            }
            Icon::Table => {
                // Three by three, as a spreadsheet: every cell drawn
                // (design/table-icons.html, 1, tried 2026-12-12).
                let frame = Rect::from_min_max(at(3.5, 4.5), at(20.5, 19.5));
                painter.rect_stroke(frame, 1.7 * k, stroke, StrokeKind::Middle);
                for y in [9.5, 14.5] {
                    painter.line_segment([at(3.5, y), at(20.5, y)], stroke);
                }
                for x in [9.2, 14.8] {
                    painter.line_segment([at(x, 4.5), at(x, 19.5)], stroke);
                }
            }
            Icon::List => {
                for y in [6.5, 12.0, 17.5] {
                    painter.circle_filled(at(4.75, y), 1.2 * size / 24.0 + 0.3, color);
                    painter.line_segment([at(9.5, y), at(20.5, y)], stroke);
                }
            }
            Icon::Code => {
                for (a, b, c) in
                    [((5.6, 4.6), (2.4, 8.0), (5.6, 11.4)), ((10.4, 4.6), (13.6, 8.0), (10.4, 11.4))]
                {
                    painter
                        .add(egui::Shape::line(vec![at16(a.0, a.1), at16(b.0, b.1), at16(c.0, c.1)], stroke));
                }
                painter.line_segment([at16(9.0, 3.2), at16(7.0, 12.8)], stroke);
            }
            Icon::Check => {
                let tick = vec![at16(3.5, 8.5), at16(6.5, 11.5), at16(12.5, 4.5)];
                painter.add(egui::Shape::line(tick, Stroke::new(1.6, color)));
            }
            Icon::Funnel => {
                let points =
                    [(2.5, 3.0), (13.5, 3.0), (9.4, 8.3), (9.4, 12.2), (6.6, 13.6), (6.6, 8.3), (2.5, 3.0)];
                let points: Vec<Pos2> = points.iter().map(|(x, y)| at16(*x, *y)).collect();
                painter.add(egui::Shape::line(points, stroke));
            }
            Icon::Cross => {
                let mark = Stroke::new(1.6, color);
                painter.line_segment([at16(4.5, 4.5), at16(11.5, 11.5)], mark);
                painter.line_segment([at16(4.5, 11.5), at16(11.5, 4.5)], mark);
            }
            Icon::Spark => {
                let points = [
                    (8.0, 1.8),
                    (9.4, 6.6),
                    (14.2, 8.0),
                    (9.4, 9.4),
                    (8.0, 14.2),
                    (6.6, 9.4),
                    (1.8, 8.0),
                    (6.6, 6.6),
                ];
                let star = points.iter().map(|&(x, y)| at16(x, y)).collect();
                painter.add(egui::Shape::closed_line(star, stroke));
            }
            Icon::Info => {
                painter.circle_stroke(center, 6.2 * k, stroke);
                painter.circle_filled(at16(8.0, 5.1), 0.95 * k, color);
                painter.line_segment([at16(8.0, 7.2), at16(8.0, 11.2)], Stroke::new(1.4, color));
            }
            Icon::Eye | Icon::EyeOff => {
                let outline: Vec<Pos2> = [at(2.5, 12.0)]
                    .into_iter()
                    .chain(curve((2.5, 12.0), (6.5, 5.5), (17.5, 5.5), (21.5, 12.0)))
                    .chain(curve((21.5, 12.0), (17.5, 18.5), (6.5, 18.5), (2.5, 12.0)))
                    .collect();
                painter.add(egui::Shape::closed_line(outline, stroke));
                painter.circle_stroke(center, 3.0 * size / 24.0, stroke);
                if self == Icon::EyeOff {
                    painter.line_segment([at(4.5, 4.5), at(19.5, 19.5)], stroke);
                }
            }
            Icon::Copy => {
                // The front square whole; of the one behind, the corner that shows.
                let front = Rect::from_min_max(at(8.5, 8.5), at(20.5, 20.5));
                painter.rect_stroke(front, 2.5 * size / 24.0, stroke, StrokeKind::Middle);
                let back: Vec<Pos2> = [at(15.5, 8.5)]
                    .into_iter()
                    .chain(arc(13.0, 6.0, 2.5, 0.0, -90.0))
                    .chain(arc(6.0, 6.0, 2.5, -90.0, -180.0))
                    .chain(arc(6.0, 13.0, 2.5, 180.0, 90.0))
                    .chain([at(8.5, 15.5)])
                    .collect();
                painter.add(egui::Shape::line(back, stroke));
            }
            Icon::Open => {
                // The arrow's head and shaft, then the box, open at the corner it leaves by.
                painter.add(egui::Shape::line(vec![at(13.5, 3.5), at(20.5, 3.5), at(20.5, 10.5)], stroke));
                painter.line_segment([at(20.5, 3.5), at(11.5, 12.5)], stroke);
                let frame: Vec<Pos2> = [at(18.0, 14.0)]
                    .into_iter()
                    .chain(arc(15.0, 17.5, 3.0, 0.0, 90.0))
                    .chain(arc(6.5, 17.5, 3.0, 90.0, 180.0))
                    .chain(arc(6.5, 9.0, 3.0, 180.0, 270.0))
                    .chain([at(10.0, 6.0)])
                    .collect();
                painter.add(egui::Shape::line(frame, stroke));
            }
            Icon::Clock => {
                painter.circle_stroke(center, 7.5 * size / 24.0, stroke);
                painter.add(egui::Shape::line(vec![at(12.0, 7.5), at(12.0, 12.0), at(15.2, 14.0)], stroke));
            }
            Icon::Insert => {
                painter.line_segment([at(4.0, 12.0), at(15.0, 12.0)], stroke);
                painter.add(egui::Shape::line(vec![at(11.0, 8.0), at(15.0, 12.0), at(11.0, 16.0)], stroke));
                painter.line_segment([at(19.0, 6.0), at(19.0, 18.0)], stroke);
            }
            Icon::Lock => {
                // The shackle over the body, and the keyhole.
                let shackle: Vec<Pos2> = std::iter::once(at(8.0, 11.0))
                    .chain(arc(12.0, 8.0, 4.0, 180.0, 360.0))
                    .chain(std::iter::once(at(16.0, 11.0)))
                    .collect();
                painter.add(egui::Shape::line(shackle, stroke));
                let body = Rect::from_min_max(at(5.0, 11.0), at(19.0, 20.5));
                painter.rect_stroke(body, 2.0 * size / 24.0, stroke, StrokeKind::Middle);
                painter.line_segment([at(12.0, 14.5), at(12.0, 17.0)], stroke);
            }
            Icon::Folder => {
                let outline: Vec<Pos2> = arc(5.5, 6.5, 2.0, 180.0, 270.0)
                    .chain([at(9.5, 4.5), at(11.5, 7.5)])
                    .chain(arc(18.5, 9.5, 2.0, -90.0, 0.0))
                    .chain(arc(18.5, 17.5, 2.0, 0.0, 90.0))
                    .chain(arc(5.5, 17.5, 2.0, 90.0, 180.0))
                    .chain([at(3.5, 6.5)])
                    .collect();
                painter.add(egui::Shape::line(outline, stroke));
            }
            Icon::Back | Icon::Forward => {
                let (tail, tip) = if self == Icon::Back { (14.5, 9.5) } else { (9.5, 14.5) };
                painter.add(egui::Shape::line(vec![at(tail, 6.5), at(tip, 12.0), at(tail, 17.5)], stroke));
            }
            Icon::PanelShown | Icon::PanelHidden => {
                // The window and its panel, filled in while it shows.
                let frame = Rect::from_min_max(at(3.5, 4.5), at(20.5, 19.5));
                if self == Icon::PanelShown {
                    let r = (1.7 * k) as u8;
                    let corners = egui::CornerRadius { nw: 0, sw: 0, ne: r, se: r };
                    let panel = Rect::from_min_max(at(15.0, 4.5), at(20.5, 19.5));
                    painter.rect_filled(panel, corners, color.gamma_multiply(0.35));
                }
                painter.rect_stroke(frame, 1.7 * k, stroke, StrokeKind::Middle);
                painter.line_segment([at(15.0, 4.5), at(15.0, 19.5)], stroke);
            }
            Icon::Plus => {
                painter.line_segment([at(12.0, 4.5), at(12.0, 19.5)], stroke);
                painter.line_segment([at(4.5, 12.0), at(19.5, 12.0)], stroke);
            }
            Icon::Elephant => {
                // The ears, one the other's mirror image.
                for flip in [false, true] {
                    let x = |v: f32| if flip { 24.0 - v } else { v };
                    let ear: Vec<Pos2> = [at(x(7.6), 6.2)]
                        .into_iter()
                        .chain(curve((x(7.6), 6.2), (x(4.6), 3.9), (x(1.6), 5.6), (x(1.9), 9.4)))
                        .chain(curve((x(1.9), 9.4), (x(2.2), 12.6), (x(4.6), 14.6), (x(7.4), 14.2)))
                        .collect();
                    painter.add(egui::Shape::line(ear, stroke));
                }
                // The head and trunk as one line: from the curl's tip up the
                // trunk's left side, round the head, and down the trunk's right.
                let head: Vec<Pos2> = [at(15.6, 18.6)]
                    .into_iter()
                    .chain(curve((15.6, 18.6), (16.2, 19.6), (15.4, 21.0), (13.6, 20.8)))
                    .chain(curve((13.6, 20.8), (11.4, 20.6), (10.6, 18.0), (10.4, 15.2)))
                    .chain(curve((10.4, 15.2), (8.2, 14.4), (6.6, 12.4), (6.6, 9.4)))
                    .chain(curve((6.6, 9.4), (6.6, 6.2), (8.4, 3.6), (12.0, 3.6)))
                    .chain(curve((12.0, 3.6), (15.6, 3.6), (17.4, 6.2), (17.4, 9.4)))
                    .chain(curve((17.4, 9.4), (17.4, 12.4), (15.8, 14.4), (13.6, 15.2)))
                    .chain(curve((13.6, 15.2), (13.6, 16.4), (13.9, 17.6), (14.6, 18.4)))
                    .collect();
                painter.add(egui::Shape::line(head, stroke));
                for x in [9.8, 14.2] {
                    painter.circle_filled(at(x, 9.4), 0.85 * size / 24.0, color);
                }
            }
            Icon::Dolphin => {
                // The body, from the beak over the back to the flukes and back
                // along the belly; then the fin, curved back, and the eye.
                let mut body: Vec<Pos2> = [at(3.2, 18.6)]
                    .into_iter()
                    .chain(curve((3.2, 18.6), (3.4, 17.6), (3.8, 16.8), (4.6, 16.2)))
                    .chain(curve((4.6, 16.2), (4.6, 11.0), (8.4, 6.6), (13.6, 6.2)))
                    .chain(curve((13.6, 6.2), (16.6, 6.0), (19.0, 7.2), (20.4, 9.0)))
                    .chain([at(22.0, 8.0), at(21.2, 10.8), at(22.4, 12.8), at(20.0, 12.0)])
                    .chain(curve((20.0, 12.0), (18.4, 10.4), (15.8, 9.8), (13.2, 10.6)))
                    .chain(curve((13.2, 10.6), (10.2, 11.4), (8.2, 14.0), (7.6, 17.0)))
                    .chain(curve((7.6, 17.0), (6.4, 18.2), (4.8, 18.8), (3.2, 18.6)))
                    .collect();
                body.pop(); // back where it started
                painter.add(egui::Shape::closed_line(body, stroke));
                let fin: Vec<Pos2> = [at(12.6, 6.3)]
                    .into_iter()
                    .chain(curve((12.6, 6.3), (13.2, 4.6), (14.6, 3.2), (16.6, 2.8)))
                    .chain(curve((16.6, 2.8), (15.8, 3.8), (15.6, 5.0), (16.0, 6.2)))
                    .collect();
                painter.add(egui::Shape::line(fin, stroke));
                painter.circle_filled(at(6.6, 14.6), 0.6 * size / 24.0, color);
            }
            Icon::SeaLion => {
                // From the snout over the head, down the neck and back to the
                // hind flippers, then along the belly to the front flipper and
                // up the chest; then the eye.
                let mut body: Vec<Pos2> = [at(2.2, 7.4)]
                    .into_iter()
                    .chain(curve((2.2, 7.4), (2.6, 5.0), (4.4, 3.2), (6.8, 3.2)))
                    .chain(curve((6.8, 3.2), (8.8, 3.2), (9.9, 4.8), (10.1, 6.8)))
                    .chain(curve((10.1, 6.8), (10.4, 10.4), (12.0, 12.6), (14.8, 13.2)))
                    .chain(curve((14.8, 13.2), (17.4, 13.8), (19.4, 14.8), (20.6, 16.4)))
                    .chain([at(22.6, 15.2), at(21.8, 18.2), at(22.8, 19.6), at(19.6, 19.2)])
                    .chain(curve((19.6, 19.2), (16.0, 19.6), (12.4, 19.6), (9.2, 19.4)))
                    .chain([at(5.4, 20.2)])
                    .chain(curve((5.4, 20.2), (6.4, 19.4), (7.0, 18.4), (7.2, 17.2)))
                    .chain(curve((7.2, 17.2), (5.8, 15.4), (5.2, 13.0), (5.3, 10.4)))
                    .chain(curve((5.3, 10.4), (4.2, 9.8), (2.8, 9.2), (2.2, 7.4)))
                    .collect();
                body.pop(); // back where it started
                painter.add(egui::Shape::closed_line(body, stroke));
                painter.circle_filled(at(6.4, 5.6), 0.6 * size / 24.0, color);
            }
            Icon::Feather => {
                // The vane, with a split in its lower edge, then the quill through it.
                let mut vane: Vec<Pos2> = [at(6.4, 17.6)]
                    .into_iter()
                    .chain(curve((6.4, 17.6), (5.4, 11.2), (10.4, 5.0), (20.2, 3.8)))
                    .chain(curve((20.2, 3.8), (19.8, 8.6), (17.6, 12.0), (14.2, 14.0)))
                    .chain([at(12.4, 13.2), at(12.8, 15.0)])
                    .chain(curve((12.8, 15.0), (11.0, 16.2), (8.8, 17.2), (6.4, 17.6)))
                    .collect();
                vane.pop(); // back where it started
                painter.add(egui::Shape::closed_line(vane, stroke));
                painter.line_segment([at(3.4, 20.6), at(15.2, 8.8)], stroke);
            }
        }
    }
}

/// A shortcut as faint text, its keys a hair apart (⇧ ⌘ D) so the symbols
/// don't run together; one spelt out with "+" (Ctrl+Shift+D) is drawn as is.
pub fn keys_text(ui: &mut Ui, keys: &str, font: FontId, color: Color32) -> Response {
    let galleys = keys_galleys(ui, keys, font, color);
    let width = keys_width(&galleys);
    let height = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, keys));
    let mut x = rect.left();
    for galley in galleys {
        let w = galley.size().x;
        ui.painter().galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, color);
        x += w + KEYS_GAP;
    }
    response
}

/// How wide [`keys_text`] draws `keys`.
pub fn keys_text_width(ui: &Ui, keys: &str, font: FontId) -> f32 {
    keys_width(&keys_galleys(ui, keys, font, Color32::PLACEHOLDER))
}

/// The room between a shortcut's symbols.
const KEYS_GAP: f32 = 1.5;

fn keys_galleys(ui: &Ui, keys: &str, font: FontId, color: Color32) -> Vec<Arc<egui::Galley>> {
    let parts: Vec<String> =
        if keys.contains('+') { vec![keys.to_owned()] } else { keys.chars().map(String::from).collect() };
    parts.into_iter().map(|t| ui.painter().layout_no_wrap(t, font.clone(), color)).collect()
}

fn keys_width(galleys: &[Arc<egui::Galley>]) -> f32 {
    galleys.iter().map(|g| g.size().x).sum::<f32>() + KEYS_GAP * galleys.len().saturating_sub(1) as f32
}

/// The chevron at the end of a menu row that opens a submenu, in place of
/// egui's filled triangle: the pager's, in the row's own color.
pub fn submenu_chevron() -> egui::Atom<'static> {
    egui::AtomKind::closure(|ui, _| {
        let size = Vec2::splat(ui.spacing().icon_width);
        let paint = |ui: &Ui, args: egui::AtomPaintArgs| {
            Icon::Forward.paint_sized(ui.painter(), args.rect.center(), args.fallback_text_color, 16.0);
        };
        egui::IntoSizedResult {
            intrinsic_size: size,
            sized: egui::SizedAtomKind::Paint { paint: Arc::new(paint), size },
        }
    })
    .into()
}

/// The chevron at the end of a dropdown, pointing down.
pub fn paint_chevron(painter: &egui::Painter, center: Pos2, color: Color32) {
    let points = vec![center + vec2(-4.0, -2.0), center + vec2(0.0, 2.0), center + vec2(4.0, -2.0)];
    painter.add(egui::Shape::line(points, Stroke::new(1.5, color)));
}

/// The same chevron on an egui ComboBox, in place of its filled triangle.
pub fn dropdown_chevron(
    color: Color32,
) -> impl FnOnce(&Ui, Rect, &egui::style::WidgetVisuals, bool) + 'static {
    move |ui, rect, _, _| paint_chevron(ui.painter(), rect.center(), color)
}

/// An arrow at one end of a joined control, whose outline the caller draws
/// around the whole: rounded on its outer side when it lights up.
pub fn joined_step(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    enabled: bool,
    at_left: bool,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(22.0, 22.0), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let fill = if enabled && response.hovered() { p.hov } else { p.surface };
    let corners = if at_left {
        egui::CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }
    } else {
        egui::CornerRadius { nw: 0, sw: 0, ne: 6, se: 6 }
    };
    ui.painter().rect_filled(rect, corners, fill);
    icon.paint_sized(ui.painter(), rect.center(), if enabled { p.fg } else { p.faint }, 12.0);
    focus_ring(ui, &response, rect, 6);
    response
}

/// A square ghost button showing just an icon. `label` is its accessible
/// name; give it a tooltip too, since sighted users see only the icon.
pub fn icon_button(ui: &mut Ui, p: &Palette, icon: Icon, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 8, p.hov);
    }
    icon.paint(ui.painter(), rect.center(), if hovered { p.fg } else { p.muted });
    focus_ring(ui, &response, rect, 8);
    response
}

/// The button that shows and hides a panel beside a tab: the row panel, the
/// DDL, a function's definition. Lit while the panel shows, as Filters is
/// while its bar is open (P1, design/row-panel-button.html, 2026-11-13).
pub fn panel_button(ui: &mut Ui, p: &Palette, shown: bool, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, shown, label));
    let lit = shown || response.hovered();
    if lit {
        ui.painter().rect_filled(rect, 8, p.hov);
    }
    let icon = if shown { Icon::PanelShown } else { Icon::PanelHidden };
    icon.paint(ui.painter(), rect.center(), if lit { p.fg } else { p.muted });
    focus_ring(ui, &response, rect, 8);
    response
}

/// The same, with an outline and a fill, as a text button has: the toolbar's
/// New query and New window (design/toolbar-add-icons.html, 2026-11-13).
pub fn outlined_icon_button(ui: &mut Ui, p: &Palette, icon: Icon, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let hovered = response.hovered();
    let fill = if hovered { p.hov } else { p.surface };
    ui.painter().rect(rect, 8, fill, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
    icon.paint(ui.painter(), rect.center(), if hovered { p.fg } else { p.muted });
    focus_ring(ui, &response, rect, 8);
    response
}

/// A sidebar entry with an icon, as in the Settings window's section list.
pub fn side_item(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, label));
    let hovered = response.hovered();
    if selected {
        ui.painter().rect(rect, 7, p.surface, Stroke::new(1.0, p.border), StrokeKind::Inside);
    } else if hovered {
        ui.painter().rect_filled(rect, 7, p.hov);
    }
    let color = if selected || hovered { p.fg } else { p.muted };
    icon.paint(ui.painter(), pos2(rect.left() + 18.0, rect.center().y), color);
    let font = if selected { semibold(13.0) } else { sans(13.0) };
    ui.painter().text(
        pos2(rect.left() + 36.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        color,
    );
    focus_ring(ui, &response, rect, 7);
    response
}

/// A value with − and + either side, e.g. a font size: steps of `step`,
/// kept within `range`. `salt` tells steppers on one screen apart.
pub fn stepper(
    ui: &mut Ui,
    p: &Palette,
    salt: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
) -> bool {
    const BUTTON: f32 = 30.0;
    const READOUT: f32 = 66.0;
    let (rect, _) = ui.allocate_exact_size(vec2(BUTTON * 2.0 + READOUT, 30.0), Sense::hover());
    ui.painter().rect(rect, 8, p.surface, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
    let minus = Rect::from_min_size(rect.min, vec2(BUTTON, rect.height()));
    let plus = Rect::from_min_size(pos2(rect.right() - BUTTON, rect.top()), vec2(BUTTON, rect.height()));
    for x in [minus.right(), plus.left()] {
        ui.painter().vline(x, rect.y_range().shrink(1.0), Stroke::new(1.0, p.border));
    }
    let mut changed = false;
    for (button, label, symbol, delta) in [(minus, "Smaller", "−", -step), (plus, "Larger", "+", step)] {
        let next = *value + delta;
        let enabled = range.contains(&next);
        let sense = if enabled { Sense::click() } else { Sense::hover() };
        let response = ui.interact(button, ui.scope_id().with((salt, label)), sense);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
        if enabled && response.hovered() {
            ui.painter().rect_filled(button.shrink(1.0), 7, p.hov);
        }
        let color = match (enabled, response.hovered()) {
            (false, _) => p.faint.gamma_multiply(0.6),
            (true, true) => p.fg,
            (true, false) => p.muted,
        };
        ui.painter().text(button.center(), egui::Align2::CENTER_CENTER, symbol, sans(15.0), color);
        focus_ring(ui, &response, button, 8);
        if enabled && response.clicked() {
            *value = next;
            changed = true;
        }
    }
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, format!("{value:.1} pt"), mono(12.5), p.fg);
    changed
}

/// A line in a menu, ticked or not, as one of a choice, its label drawn in
/// `font`.
pub fn check_item(ui: &mut Ui, p: &Palette, label: &str, font: FontId, ticked: bool) -> Response {
    // As wide as the menu, or, while it measures itself, its text as a button's (menu_width).
    let width = if ui.is_sizing_pass() {
        let text = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), p.fg).size().x;
        28.0 + text + ui.spacing().button_padding.x
    } else {
        ui.available_width()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::MenuItemRadio, true, ticked, label));
    if response.hovered() {
        ui.painter().rect_filled(rect, 5, p.hov);
    }
    if ticked {
        Icon::Check.paint_sized(ui.painter(), pos2(rect.left() + 14.0, rect.center().y), p.accent, 14.0);
    }
    ui.painter().text(
        pos2(rect.left() + 28.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        p.fg,
    );
    response
}

/// An on/off switch. `label` is its accessible name. Returns whether it
/// was flipped.
pub fn switch(ui: &mut Ui, p: &Palette, on: &mut bool, label: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Switch, true, *on, label));
    let flipped = response.clicked();
    if flipped {
        *on = !*on;
    }
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let track = if *on { p.accent } else { p.border_strong };
    ui.painter().rect_filled(rect, 10, track);
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
    ui.painter().circle_filled(pos2(x, rect.center().y), 8.0, Color32::WHITE);
    focus_ring(ui, &response, rect, 10);
    flipped
}

fn lighten(c: Color32) -> Color32 {
    let [r, g, b, a] = c.to_array();
    let up = |x: u8| x.saturating_add(((255 - x) as f32 * 0.08) as u8);
    Color32::from_rgba_premultiplied(up(r), up(g), up(b), a)
}

pub fn focus_ring(ui: &Ui, response: &Response, rect: Rect, radius: impl Into<CornerRadius>) {
    if response.has_focus() {
        let accent = ui.visuals().selection.stroke.color;
        ui.painter().rect_stroke(rect.expand(2.0), radius, Stroke::new(1.5, accent), StrokeKind::Outside);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dot {
    Idle,
    Busy,
    Ok,
    Err,
}

/// The status dot in library rows: hollow when idle, filled when it matters.
pub fn status_dot(ui: &Ui, p: &Palette, center: Pos2, dot: Dot) {
    let painter = ui.painter();
    match dot {
        Dot::Idle => {
            painter.circle_stroke(center, 3.0, Stroke::new(1.0, p.faint));
        }
        Dot::Ok => {
            painter.circle_filled(center, 3.5, p.ok);
        }
        Dot::Err => {
            painter.circle_filled(center, 3.5, p.err);
        }
        Dot::Busy => {
            let t = ui.input(|i| i.time) as f32;
            let pulse = 0.45 + 0.55 * (t * 4.0).sin().abs();
            painter.circle_filled(center, 3.5, p.accent.gamma_multiply(pulse));
            ui.ctx().request_repaint();
        }
    }
}

/// A key cap: ⌘N, ↩.
pub fn kbd(ui: &mut Ui, p: &Palette, keys: &str) -> Response {
    let galley = ui.painter().layout_no_wrap(keys.to_owned(), sans(10.5), p.fg);
    let size = galley.size() + vec2(10.0, 4.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect(rect, 4, p.surface, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
    painter.line_segment(
        [pos2(rect.left() + 2.0, rect.bottom() - 0.5), pos2(rect.right() - 2.0, rect.bottom() - 0.5)],
        Stroke::new(1.0, p.border_strong),
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, p.fg);
    response
}

/// A tinted box carrying a result or a warning, optionally with a hint line.
pub fn banner(ui: &mut Ui, colors: (Color32, Color32), title: &str, hint: Option<&str>) {
    Frame::new().fill(colors.1).corner_radius(7).inner_margin(Margin::symmetric(11, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(title).font(sans(12.5)).color(colors.0));
        if let Some(hint) = hint {
            ui.label(RichText::new(hint).font(sans(12.0)).color(colors.0.gamma_multiply(0.85)));
        }
    });
}

/// A box to tick, its name beside it, NEEDED after that when it has to be
/// ticked to go on, and what it does under it, in line with the name: the
/// drop-table dialog's options, and a unique key's "Drop … too". Whether it
/// was clicked.
pub fn option_box(
    ui: &mut Ui,
    p: &Palette,
    on: &mut bool,
    label: &str,
    needed: bool,
    sub: Option<&str>,
) -> bool {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        // The box's line no taller than its text, so what it does sits close under it.
        ui.spacing_mut().interact_size.y = 18.0;
        let clicked = ui
            .horizontal_wrapped(|ui| {
                let clicked = ui.checkbox(on, RichText::new(label).font(sans(13.0)).color(p.fg)).clicked();
                // Apart from the box's name, so it isn't read as part of it.
                if needed {
                    ui.label(
                        RichText::new("NEEDED").font(semibold(9.5)).color(p.env(Environment::Staging).0),
                    );
                }
                clicked
            })
            .inner;
        if let Some(sub) = sub {
            ui.horizontal(|ui| {
                ui.add_space(ui.spacing().icon_width + ui.spacing().icon_spacing);
                ui.add(egui::Label::new(RichText::new(sub).font(sans(12.0)).color(p.muted)).wrap());
            });
        }
        clicked
    })
    .inner
}

/// How the Return/Enter key is labelled on this platform's keyboards.
pub fn enter_key(ctx: &egui::Context) -> &'static str {
    if ctx.os().is_mac() { "↩" } else { "Enter" }
}

/// "⇧⌘K" on macOS, "Ctrl+Shift+K" elsewhere. On a Mac, modifiers come in
/// Apple's order (⌃⌥⇧⌘) and Return and Delete are written as their key caps,
/// ↩ and ⌫, as macOS menus write them; egui spells them "Enter" and
/// "Backspace". The bundled fonts have every one of these symbols.
pub fn shortcut_label(ctx: &egui::Context, shortcut: &egui::KeyboardShortcut) -> String {
    let m = shortcut.modifiers;
    if ctx.os().is_mac() {
        let held = [(m.ctrl, '⌃'), (m.alt, '⌥'), (m.shift, '⇧'), (m.command || m.mac_cmd, '⌘')];
        let mut label: String = held.iter().filter(|(on, _)| *on).map(|&(_, symbol)| symbol).collect();
        let key = match shortcut.logical_key {
            egui::Key::Enter => "↩",
            egui::Key::Backspace => "⌫",
            key => key.symbol_or_name(),
        };
        label.push_str(key);
        label
    } else {
        // egui spells these out, as Ctrl+CloseBracket; the symbol is the key's name here.
        let key = match shortcut.logical_key {
            egui::Key::Comma => ",",
            egui::Key::Period => ".",
            egui::Key::OpenBracket => "[",
            egui::Key::CloseBracket => "]",
            key => key.name(),
        };
        let mods = egui::ModifierNames::NAMES.format(&m, false);
        if mods.is_empty() { key.to_owned() } else { format!("{mods}+{key}") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::os::OperatingSystem;
    use egui::{Key, KeyboardShortcut, Modifiers};

    fn on(os: OperatingSystem) -> egui::Context {
        let ctx = egui::Context::default();
        ctx.set_os(os);
        ctx
    }

    #[test]
    fn shortcuts_are_written_as_each_platform_writes_them() {
        let new = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
        let library = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::K);
        let run = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);
        let open = KeyboardShortcut::new(Modifiers::ALT, Key::Enter);
        let delete = KeyboardShortcut::new(Modifiers::COMMAND, Key::Backspace);
        let discard = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Backspace);
        let panel = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT, Key::B);
        let all = [&new, &library, &run, &open, &delete, &discard, &panel];

        // Symbols on a Mac, in Apple's order, and ↩ and ⌫ rather than Enter
        // and Backspace spelt out.
        let mac = on(OperatingSystem::Mac);
        let labels = all.map(|s| shortcut_label(&mac, s));
        assert_eq!(labels, ["⌘N", "⇧⌘K", "⌘↩", "⌥↩", "⌘⌫", "⇧⌘⌫", "⌥⇧⌘B"]);
        assert_eq!(enter_key(&mac), "↩");

        // Words elsewhere, and no ↩ or ⌫.
        for os in [OperatingSystem::Windows, OperatingSystem::Nix] {
            let ctx = on(os);
            let labels = all.map(|s| shortcut_label(&ctx, s));
            let words = [
                "Ctrl+N",
                "Ctrl+Shift+K",
                "Ctrl+Enter",
                "Alt+Enter",
                "Ctrl+Backspace",
                "Ctrl+Shift+Backspace",
                "Ctrl+Alt+Shift+B",
            ];
            assert_eq!(labels, words, "{os:?}");
            assert_eq!(enter_key(&ctx), "Enter", "{os:?}");
        }
    }
}
