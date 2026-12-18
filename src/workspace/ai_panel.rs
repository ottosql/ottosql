//! The AI panel of a query tab (REQUIREMENTS.md AI-8, design/ai-chat-screen.html):
//! a conversation beside the editor. Select SQL and ask about it (Optimize,
//! Explain, Find problems, or anything); with nothing selected, describe a
//! query and the AI writes it. What it writes comes back as cards to put in
//! the editor; nothing runs by itself.

use std::sync::Arc;
use std::time::Duration;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, CentralPanel, Color32, FontId, Frame, Key, Layout, Margin, Modifiers, Panel, RichText, ScrollArea,
    Sense, Stroke, TextEdit, TextFormat, Ui, vec2,
};

use super::query::AI_PANEL;
use crate::ai::chat::{self, Attached, Card, Diff, Done, Effect, Impact, Message, Part, Thread};
use crate::ai::{self, Provider, prompt};
use crate::editor::{self, sql::Dialect};
use crate::settings;
use crate::theme::{Palette, mono, sans, semibold};
use crate::widgets::{self, Icon, Kind};

/// A query tab's AI panel: open or not, its thread, and what's being typed.
#[derive(Default)]
pub struct AiPane {
    pub open: bool,
    pub thread: Thread,
    pub draft: String,
    /// What the next question goes with: the editor's selection, kept after
    /// the editor loses focus to the message box.
    pub attached: Option<Attached>,
    /// Put the cursor in the message box on the next frame.
    pub focus: bool,
    /// The schema this thread's questions went with, read when it began and
    /// again whenever it has changed since.
    pub schema: Option<SavedSchema>,
    /// The request answering the question waited on: Stop cancels it, and
    /// an answer from any other is dropped.
    pub task: Option<tokio::task::AbortHandle>,
    /// The width last dragged to; `None` for the usual. A narrow window shows
    /// less, and this comes back once there's room (QRY-14).
    pub width: Option<f32>,
}

/// The schema as a chat's last question was given it, and the mark it was
/// read at (`check::schema_mark`): while the mark holds, the schema is sent
/// again as it is rather than read again.
#[derive(Clone)]
pub struct SavedSchema {
    pub text: Arc<str>,
    pub mark: Option<String>,
}

/// What a click in the panel asks for.
pub enum Event {
    Send {
        shown: String,
        words: String,
    },
    Retry(usize),
    /// Stop waiting: the question is left unanswered.
    Stop,
    NewChat,
    /// The × at the top right: as the AI button or ⌘L.
    Close,
    OpenSettings,
    Replace {
        message: usize,
        card: usize,
    },
    Insert {
        message: usize,
        card: usize,
    },
    Copy {
        message: usize,
        card: usize,
    },
    DropAttachment,
}

/// Why the panel can't ask anything now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Each names what's missing, so "No" is part of every name, not a prefix to drop.
#[allow(clippy::enum_variant_names)]
pub enum Blocker {
    /// No key saved for any provider yet: the panel asks for one from any.
    NoKeys,
    NoKey(Provider),
    NoModel(Provider),
    /// Custom, with no address yet.
    NoEndpoint,
    /// A custom endpoint, with no model picked or typed.
    NoEndpointModel,
}

impl Blocker {
    /// What to set up in Settings, and what for: "to use the panel".
    pub fn says(self, what_for: &str) -> String {
        match self {
            Blocker::NoKeys => format!("Add an API key from any provider in Settings → AI {what_for}."),
            Blocker::NoKey(provider) => {
                format!("Add your {} API key in Settings → AI {what_for}.", provider.name())
            }
            Blocker::NoModel(provider) => {
                format!("Check your {} key in Settings → AI, then pick a model.", provider.name())
            }
            Blocker::NoEndpoint => format!("Add your endpoint's address in Settings → AI {what_for}."),
            Blocker::NoEndpointModel => "Check your endpoint in Settings → AI, then pick a model.".to_owned(),
        }
    }
}

pub fn blocker(ctx: &egui::Context) -> Option<Blocker> {
    let settings = settings::ai(ctx);
    let service = ai::service(ctx);
    let through = settings.endpoint().is_some();
    if settings.provider == Provider::Custom && !through {
        Some(Blocker::NoEndpoint)
    } else if !service.has_key(&settings) {
        // Named only once there are keys, one of them another provider's.
        Some(if service.keys.count() == 0 { Blocker::NoKeys } else { Blocker::NoKey(settings.provider) })
    } else if settings.model().is_none() {
        Some(if through { Blocker::NoEndpointModel } else { Blocker::NoModel(settings.provider) })
    } else {
        None
    }
}

/// The name shown for the model in use: "Claude Opus 5.5", or its id.
pub fn model_name(ctx: &egui::Context) -> String {
    let settings = settings::ai(ctx);
    let id = settings.model().unwrap_or_default();
    ai::provider::known(settings.provider).into_iter().find(|m| m.id == id).map_or(id, |m| m.name)
}

impl AiPane {
    /// Draws the panel into `ui`, a side panel's inside. `salt` keeps one
    /// tab's panel apart from another's.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        salt: u64,
        dialect: Dialect,
        server: &str,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        let blocked = blocker(ui.ctx());
        let model = model_name(ui.ctx());
        Panel::top(("ai-head", salt))
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(12, 8)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // The buttons first, from the right, so the title and model get
                    // what's left and a long model name ends in "…" before them.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let key = widgets::shortcut_label(ui.ctx(), &AI_PANEL);
                        if close_button(ui, p)
                            .on_hover_ui(widgets::key_tip(p, "Close the AI panel", &key, None))
                            .clicked()
                        {
                            events.push(Event::Close);
                        }
                        let busy = self.thread.busy.is_some();
                        if !self.thread.messages.is_empty()
                            && widgets::button(ui, p, Kind::Outline, "New chat", !busy).clicked()
                        {
                            events.push(Event::NewChat);
                        }
                        // The spark, then the model in one plain style; "AI" until
                        // there's a model (design/ai-panel-head.html, C, 2026-12-13).
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let (icon, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                            Icon::Spark.paint(ui.painter(), icon.center(), p.accent);
                            let name = if blocked.is_none() { model.as_str() } else { "AI" };
                            ui.add(
                                egui::Label::new(RichText::new(name).font(sans(12.5)).color(p.fg)).truncate(),
                            );
                        });
                    });
                });
            });
        Panel::bottom(("ai-composer", salt))
            .frame(Frame::new().fill(p.panel).inner_margin(Margin {
                left: 12,
                right: 12,
                top: 8,
                bottom: 10,
            }))
            .show(ui, |ui| match blocked {
                Some(blocker) => self.blocked(ui, p, blocker, &mut events),
                None => self.composer(ui, p, salt, &mut events),
            });
        CentralPanel::no_frame().frame(Frame::new().fill(p.panel)).show(ui, |ui| {
            if self.thread.messages.is_empty() && self.thread.busy.is_none() {
                empty(ui, p, server);
                return;
            }
            ScrollArea::vertical()
                .id_salt(("ai-thread", salt))
                .stick_to_bottom(true)
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    Frame::new().inner_margin(Margin::same(12)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 10.0;
                        self.thread_ui(ui, p, dialect, &mut events);
                    });
                });
        });
        events
    }

    fn thread_ui(&mut self, ui: &mut Ui, p: &Palette, dialect: Dialect, events: &mut Vec<Event>) {
        let busy = self.thread.busy.is_some();
        for (index, message) in self.thread.messages.iter().enumerate() {
            match message {
                Message::User(user) => {
                    ui.with_layout(Layout::top_down(Align::Max), |ui| {
                        let width = ui.available_width() * 0.88;
                        Frame::new()
                            .fill(p.accent_tint)
                            .corner_radius(egui::CornerRadius { nw: 12, ne: 12, sw: 12, se: 4 })
                            .inner_margin(Margin::symmetric(11, 8))
                            .show(ui, |ui| {
                                ui.set_max_width(width);
                                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                    ui.label(RichText::new(&user.shown).font(sans(13.0)).color(p.fg));
                                    if let Some(a) = &user.attached {
                                        let text = format!("{} attached", a.label());
                                        ui.label(RichText::new(text).font(mono(11.0)).color(p.muted));
                                    }
                                });
                            });
                    });
                }
                Message::Ai(reply) => {
                    text_row(ui, |ui| {
                        let (icon, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                        Icon::Spark.paint(ui.painter(), icon.center(), p.faint);
                        ui.label(RichText::new(&reply.model).font(sans(11.0)).color(p.faint));
                    });
                    let mut card_index = 0;
                    for part in &reply.parts {
                        match part {
                            Part::Prose(text) => prose(ui, p, text),
                            Part::Code(code) => {
                                code_block(ui, p, |ui| {
                                    ui.label(RichText::new(code).font(mono(12.0)).color(p.fg));
                                });
                            }
                            Part::Sql(card) => {
                                let replaces = card.replaces(reply.about.as_ref(), dialect);
                                let about = reply.about.as_ref();
                                if let Some(act) = card_ui(ui, p, dialect, card, replaces, about) {
                                    let (message, card) = (index, card_index);
                                    events.push(match act {
                                        Act::Replace => Event::Replace { message, card },
                                        Act::Insert => Event::Insert { message, card },
                                        Act::Copy => Event::Copy { message, card },
                                    });
                                }
                                card_index += 1;
                            }
                        }
                    }
                    if reply.cut {
                        note(ui, p, false, "The answer stopped at its length limit; ask for the rest.", None);
                    }
                }
                Message::Note { text, ok, tip } => note(ui, p, *ok, text, *tip),
                Message::Failed { error, question } => {
                    // Stopped is the user's own doing, not an error.
                    let color = if error == chat::STOPPED { p.muted } else { p.err };
                    ui.label(RichText::new(error).font(sans(12.5)).color(color));
                    if !busy && widgets::button(ui, p, Kind::Outline, "Try again", true).clicked() {
                        events.push(Event::Retry(*question));
                    }
                }
            }
        }
        if let Some((since, doing)) = self.thread.busy {
            // As tall as the AI's name, which takes its place.
            text_row(ui, |ui| {
                ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                let seconds = since.elapsed().as_secs();
                let text = if seconds >= 2 { format!("{doing} {seconds} s") } else { doing.to_owned() };
                ui.label(RichText::new(text).font(sans(12.5)).color(p.muted));
            });
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
    }

    fn composer(&mut self, ui: &mut Ui, p: &Palette, salt: u64, events: &mut Vec<Event>) {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let busy = self.thread.busy.is_some();
        // Above the message box: what it goes with and the quick actions, or a
        // hint. One height either way, so selecting SQL moves neither the box
        // nor the thread above it. What's sent is said in Settings → AI; the ⓘ
        // that said it here went (2026-12-13).
        ui.horizontal_top(|ui| {
            let width = ui.available_width();
            // As tall as the hint, which wraps, or one line of chips where the
            // hint is shorter: the same with SQL selected or not, so selecting
            // it moves neither the box nor the thread above it.
            let hint = ui.painter().layout(HINT.to_owned(), sans(11.5), p.faint, width);
            let height = hint.size().y.max(CHIP_HEIGHT);
            let (row, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
            // What's shown sits at the row's foot, by the box.
            match &self.attached {
                Some(a) => {
                    let line = egui::Rect::from_min_size(
                        egui::pos2(row.left(), row.bottom() - CHIP_HEIGHT),
                        vec2(width, CHIP_HEIGHT),
                    );
                    chips(&mut ui.new_child(egui::UiBuilder::new().max_rect(line)), p, a, busy, salt, events);
                }
                None => {
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, HINT));
                    ui.painter().galley(egui::pos2(row.left(), row.bottom() - hint.size().y), hint, p.faint);
                }
            }
        });
        let id = egui::Id::unique(("ai-message", salt));
        // Enter sends; Shift+Enter starts a new line.
        let focused = ui.memory(|m| m.has_focus(id));
        let enter = focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let (mut send, mut stop) = (false, false);
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin { left: 10, right: 6, top: 6, bottom: 6 })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let send_width = 76.0;
                    // No placeholder: the box speaks for itself (decided 2026-10-25).
                    let edit = TextEdit::multiline(&mut self.draft)
                        .id(id)
                        .font(sans(13.0))
                        .frame(Frame::NONE)
                        .desired_rows(2)
                        .desired_width(ui.available_width() - send_width);
                    let response = ui.add(edit);
                    ui.ctx().accesskit_node_builder(response.id, |node| node.set_label("Message the AI"));
                    let key = widgets::enter_key(ui.ctx());
                    let ready = !busy && !self.draft.trim().is_empty();
                    // While it waits, Send's place is Stop's.
                    ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
                        if busy {
                            stop = widgets::button(ui, p, Kind::Outline, "Stop", true).clicked();
                        } else {
                            send = widgets::button_with_key(ui, p, Kind::Primary, "Send", Some(key), ready)
                                .clicked();
                        }
                    });
                });
            });
        if std::mem::take(&mut self.focus) {
            ui.memory_mut(|m| m.request_focus(id));
        }
        if stop {
            events.push(Event::Stop);
        }
        if (send || enter) && !busy && !self.draft.trim().is_empty() {
            let words = std::mem::take(&mut self.draft).trim().to_owned();
            events.push(Event::Send { shown: words.clone(), words });
        }
    }

    fn blocked(&self, ui: &mut Ui, p: &Palette, blocker: Blocker, events: &mut Vec<Event>) {
        let text = blocker.says("to use the panel");
        ui.label(RichText::new(text).font(sans(12.5)).color(p.fg));
        ui.add_space(4.0);
        if widgets::button(ui, p, Kind::Outline, "Open Settings → AI", true).clicked() {
            events.push(Event::OpenSettings);
        }
    }
}

enum Act {
    Replace,
    Insert,
    Copy,
}

fn card_ui(
    ui: &mut Ui,
    p: &Palette,
    dialect: Dialect,
    card: &Card,
    replaces: bool,
    about: Option<&Attached>,
) -> Option<Act> {
    let mut act = None;
    Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border_strong)).corner_radius(10).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        let rule = |ui: &mut Ui| {
            let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().hline(line.x_range(), line.center().y, Stroke::new(1.0, p.border));
        };
        // Title: what kind of SQL it is.
        let (title, tag, colors) = match card.effect {
            Effect::Reads => (if replaces { "Rewrite" } else { "SQL" }, "reads only", (p.ok, p.ok_tint)),
            Effect::ChangesData => ("Change", "changes data", (p.err, p.err_tint)),
            Effect::ChangesSchema => ("Schema", "changes schema", (p.accent, p.accent_tint)),
        };
        // Rounded at the top like the card, so its corners show.
        let top = egui::CornerRadius { nw: 9, ne: 9, sw: 0, se: 0 };
        Frame::new().fill(p.panel).corner_radius(top).inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).font(sans(11.5)).color(p.muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    effect_tag(ui, tag, colors);
                });
            });
        });
        rule(ui);
        let font = mono(12.0);
        Frame::new().inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
            ScrollArea::horizontal().id_salt(ui.next_auto_id()).show(ui, |ui| {
                match card.diff.as_ref().filter(|_| replaces) {
                    Some(diff) => diff_ui(ui, p, diff, &font),
                    None => {
                        ui.add(egui::Label::new(editor::highlight(&card.sql, p, dialect, &font)).extend());
                    }
                }
            });
        });
        let impact = match (&card.effect, &card.impact) {
            (Effect::ChangesData, Impact::Counting) => {
                Some((None, "Counting the rows it would change…".to_owned()))
            }
            (Effect::ChangesData, Impact::Rows(n)) => Some((
                Some(p.err_tint),
                format!(
                    "Changes {} {}. Counted just now with a read-only query; Staging and Prod still ask \
                         before it runs.",
                    crate::grid::thousands(*n),
                    if *n == 1 { "row" } else { "rows" }
                ),
            )),
            (Effect::ChangesData, Impact::Failed(why)) => {
                Some((Some(p.err_tint), format!("Couldn't count the rows it would change: {why}")))
            }
            (Effect::ChangesData, Impact::NotCounted) => Some((
                Some(p.err_tint),
                "No count came with it: check which rows it touches before you run it.".to_owned(),
            )),
            (Effect::ChangesSchema, _) => {
                Some((None, "Changes the schema. It runs only when you run it.".to_owned()))
            }
            (Effect::Reads, _) => None,
        };
        if let Some((fill, text)) = impact {
            rule(ui);
            Frame::new()
                .fill(fill.unwrap_or(Color32::TRANSPARENT))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if card.impact == Impact::Counting {
                            ui.add(egui::Spinner::new().size(11.0).color(p.accent));
                        }
                        ui.add(egui::Label::new(RichText::new(text).font(sans(12.0)).color(p.fg)).wrap());
                    });
                });
        }
        rule(ui);
        Frame::new().inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
            // Copy, an icon, always at the right; the buttons, or what was
            // done, wrapping in what's left.
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let width = ui.available_width() - 32.0 - 6.0;
                let wrapped = Layout::left_to_right(Align::Center).with_main_wrap(true);
                ui.allocate_ui_with_layout(vec2(width, 0.0), wrapped, |ui| {
                    match card.done {
                        Some(done) => {
                            let what = match (done, about) {
                                (Done::Replaced, Some(a)) => format!("Replaced {}", a.label()),
                                (Done::Replaced, None) => "Replaced the selection".to_owned(),
                                (Done::Inserted, _) => "Put in the editor".to_owned(),
                            };
                            let undo = widgets::shortcut_label(ui.ctx(), &UNDO);
                            // A fixed statement is next to be run.
                            let run = match about {
                                Some(a) if a.failed && done == Done::Replaced => {
                                    format!(" · {} runs it", widgets::shortcut_label(ui.ctx(), &editor::RUN))
                                }
                                _ => String::new(),
                            };
                            let note = RichText::new(format!("✓ {what} · {undo} undoes it{run}"))
                                .font(sans(12.0))
                                .color(p.muted);
                            let width = ui.available_width();
                            let note = egui::WidgetText::from(note).into_galley(
                                ui,
                                Some(egui::TextWrapMode::Wrap),
                                width,
                                egui::TextStyle::Body,
                            );
                            // Level with the icon's middle, on however many lines.
                            let row = vec2(width, note.size().y.max(32.0));
                            ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
                                ui.label(note)
                            });
                        }
                        None => {
                            let replace = if about.is_some_and(|a| a.failed) {
                                "Replace statement"
                            } else {
                                "Replace selection"
                            };
                            if replaces && widgets::button(ui, p, Kind::Primary, replace, true).clicked() {
                                act = Some(Act::Replace);
                            }
                            let (insert, kind) = match (about.is_some(), replaces) {
                                (true, true) => ("Insert below", Kind::Outline),
                                (true, false) => ("Insert below", Kind::Primary),
                                (false, _) => ("Insert at cursor", Kind::Primary),
                            };
                            if widgets::button(ui, p, kind, insert, true).clicked() {
                                act = Some(Act::Insert);
                            }
                        }
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    if widgets::icon_button(ui, p, Icon::Copy, "Copy").on_hover_text("Copy").clicked() {
                        act = Some(Act::Copy);
                    }
                });
            });
        });
    });
    act
}

/// The × that closes the panel, small enough for the header row.
fn close_button(ui: &mut Ui, p: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close the AI panel"));
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 6, p.hov);
    }
    Icon::Cross.paint(ui.painter(), rect.center(), if hovered { p.fg } else { p.muted });
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), 6, Stroke::new(1.5, p.accent), egui::StrokeKind::Outside);
    }
    response
}

/// "READS ONLY", in the card's title row.
fn effect_tag(ui: &mut Ui, text: &str, (fg, bg): (Color32, Color32)) {
    let format =
        TextFormat { font_id: semibold(9.5), extra_letter_spacing: 0.5, color: fg, ..Default::default() };
    let galley = ui.painter().layout_job(LayoutJob::single_section(text.to_uppercase(), format));
    let size = galley.size() + vec2(14.0, 4.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    ui.painter().rect_filled(rect, size.y / 2.0, bg);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
}

const UNDO: egui::KeyboardShortcut = egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);

fn diff_ui(ui: &mut Ui, p: &Palette, diff: &[Diff], font: &FontId) {
    let (added, removed) = (p.ok_tint, p.err_tint);
    for line in diff {
        let (mark, text, fill, mark_color) = match line {
            Diff::Same(t) => ("  ", t, Color32::TRANSPARENT, p.faint),
            Diff::Removed(t) => ("− ", t, removed, p.err),
            Diff::Added(t) => ("+ ", t, added, p.ok),
        };
        Frame::new().fill(fill).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let mut job = LayoutJob::default();
            job.append(mark, 0.0, TextFormat::simple(font.clone(), mark_color));
            job.append(text, 0.0, TextFormat::simple(font.clone(), p.fg));
            job.wrap = TextWrapping::no_max_width();
            ui.add(egui::Label::new(job).extend());
        });
    }
}

/// Above the message box with nothing selected. Writing a query from words
/// is what the empty panel says in its middle ([`empty`]).
const HINT: &str = "Select SQL in the editor to explain, optimize or change it.";

/// The panel before anything's asked: what it's for, in its middle, as an
/// empty table says it's empty (design/ai-panel-head.html, C, picked
/// 2026-12-13). The words go once something's asked.
fn empty(ui: &mut Ui, p: &Palette, server: &str) {
    const SPARK: f32 = 28.0;
    let first = "Describe a query, and the AI writes it.";
    let rect = ui.max_rect().shrink2(vec2(28.0, 12.0));
    // Too long for a line, it breaks after the comma, not before a last word.
    let mut second = format!("It sees your database's schema ({server}), never its rows.");
    if ui.painter().layout_no_wrap(second.clone(), sans(12.0), p.fg).size().x > rect.width() {
        second = second.replacen(", never", ",\nnever", 1);
    }
    let tall =
        |text: &str, size: f32| ui.painter().layout(text.to_owned(), sans(size), p.fg, rect.width()).size().y;
    let height = SPARK + 10.0 + tall(first, 13.0) + 6.0 + tall(&second, 12.0);
    let top = ((rect.height() - height) / 2.0).max(0.0);
    let layout = Layout::top_down(Align::Center);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(top);
        let (spark, _) = ui.allocate_exact_size(vec2(SPARK, SPARK), Sense::hover());
        Icon::Spark.paint_sized(ui.painter(), spark.center(), p.faint, SPARK);
        ui.add_space(10.0);
        ui.add(egui::Label::new(RichText::new(first).font(sans(13.0)).color(p.fg)).wrap());
        ui.add_space(6.0);
        ui.add(egui::Label::new(RichText::new(second).font(sans(12.0)).color(p.muted)).wrap());
    });
}

/// The selection's chip and the quick actions on one line, never wrapped:
/// what doesn't fit scrolls sideways (design/ai-selection-chip.html, option C,
/// 2026-12-11).
fn chips(ui: &mut Ui, p: &Palette, attached: &Attached, busy: bool, salt: u64, events: &mut Vec<Event>) {
    // No scroll bar, which would lie across the chips: the fades say there's
    // more, and a swipe, the wheel either way or a drag moves it.
    ui.style_mut().always_scroll_the_only_direction = true;
    let scrolled = ScrollArea::horizontal()
        .id_salt(("ai-chips", salt))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            // A line as tall as its chips, not a button's 30 points.
            ui.spacing_mut().interact_size.y = 0.0;
            ui.horizontal(|ui| {
                if attachment_chip(ui, p, attached) {
                    events.push(Event::DropAttachment);
                }
                for &(label, words) in prompt::QUICK.iter() {
                    if quick(ui, p, label, !busy) {
                        events.push(Event::Send { shown: label.to_owned(), words: words.to_owned() });
                    }
                }
            });
        });
    fade_edges(ui, p, &scrolled);
}

/// A fade at each end of the chips' line with more beyond it, into the
/// panel's colour, so a chip cut off at the edge reads as one to scroll to.
fn fade_edges<R>(ui: &Ui, p: &Palette, scrolled: &egui::scroll_area::ScrollAreaOutput<R>) {
    const WIDE: f32 = 28.0;
    let rect = scrolled.inner_rect;
    let (offset, content) = (scrolled.state.clamped_offset().x, scrolled.content_size.x);
    let fade = |from: f32, to: f32| {
        // Clear at `from`, the panel's colour at `to`.
        let (clear, solid) = (Color32::TRANSPARENT, p.panel);
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(egui::pos2(from, rect.top()), clear);
        mesh.colored_vertex(egui::pos2(to, rect.top()), solid);
        mesh.colored_vertex(egui::pos2(to, rect.bottom()), solid);
        mesh.colored_vertex(egui::pos2(from, rect.bottom()), clear);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(mesh);
    };
    if offset > 0.5 {
        fade(rect.left() + WIDE, rect.left());
    }
    if offset + rect.width() < content - 0.5 {
        fade(rect.right() - WIDE, rect.right());
    }
}

/// The chip's and the quick actions' height.
const CHIP_HEIGHT: f32 = 24.0;

fn chip_width(ui: &Ui, label: &str) -> f32 {
    let text = ui.painter().layout_no_wrap(label.to_owned(), mono(11.5), Color32::PLACEHOLDER).size().x;
    // The mark, 12 wide, 7 in; the label 5 after it; the × in a 20-point circle, 3 from the end.
    7.0 + 12.0 + 5.0 + text + 2.0 + 20.0 + 3.0
}

fn quick_width(ui: &Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_owned(), sans(12.0), Color32::PLACEHOLDER).size().x + 20.0
}

/// The SQL that goes with the next message, before the quick actions: drawn
/// as the editor draws a selection, its amber tint and mono, with a mark of
/// lines and a × to drop it, so it isn't taken for one of them (it was a pill
/// like them until 2026-12-11; in the message box for an afternoon, which made
/// the box taller as SQL was selected). True when the × is clicked.
fn attachment_chip(ui: &mut Ui, p: &Palette, attached: &Attached) -> bool {
    let label = attached.label();
    let galley = ui.painter().layout_no_wrap(label.clone(), mono(11.5), p.accent);
    let size = vec2(chip_width(ui, &label), CHIP_HEIGHT);
    let (rect, chip) = ui.allocate_exact_size(size, Sense::hover());
    chip.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("Selection · {label}")));
    let painter = ui.painter();
    painter.rect_filled(rect, 6, p.accent_tint);
    let stroke = Stroke::new(1.4, p.accent);
    let (x, y) = (rect.left() + 9.0, rect.center().y);
    for (dy, length) in [(-3.0, 8.0), (0.0, 8.0), (3.0, 5.0)] {
        painter.line_segment([egui::pos2(x, y + dy), egui::pos2(x + length, y + dy)], stroke);
    }
    let text = egui::pos2(rect.left() + 24.0, y - galley.size().y / 2.0);
    painter.galley(text, galley, p.accent);
    let cross = egui::Rect::from_center_size(egui::pos2(rect.right() - 13.0, y), vec2(20.0, 20.0));
    let response = ui.interact(cross, ui.scope_id().with(("drop-attachment", &label)), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, "Remove the selection from the message")
    });
    let hovered = response.hovered();
    if hovered {
        ui.painter().circle_filled(cross.center(), 10.0, p.accent.gamma_multiply(0.14));
    }
    let color = if hovered { p.accent } else { p.accent.gamma_multiply(0.7) };
    let (c, r) = (cross.center(), 3.2);
    let stroke = Stroke::new(1.4, color);
    ui.painter().line_segment([c + vec2(-r, -r), c + vec2(r, r)], stroke);
    ui.painter().line_segment([c + vec2(-r, r), c + vec2(r, -r)], stroke);
    response.clicked()
}

/// A quick action: Optimize, Explain, Find problems.
fn quick(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), sans(12.0), p.fg);
    let size = vec2(quick_width(ui, label), CHIP_HEIGHT);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let fill = if enabled && response.hovered() { p.hov } else { p.surface };
    ui.painter().rect(rect, 12, fill, Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
    let color = if enabled { p.fg } else { p.faint };
    ui.painter().galley_with_override_text_color(rect.center() - galley.size() / 2.0, galley, color);
    enabled && response.clicked()
}

fn note(ui: &mut Ui, p: &Palette, ok: bool, text: &str, tip: Option<&str>) {
    let row = ui.scope(|ui| {
        // As tall as its text, not a button's 30 points.
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ok {
                ui.label(RichText::new("✓").font(semibold(11.5)).color(p.ok));
            }
            ui.label(RichText::new(text).font(sans(11.5)).color(p.muted));
        })
        .response
    });
    if let Some(tip) = tip {
        row.inner.on_hover_text(tip);
    }
}

/// A row of a line's height: egui makes a horizontal row a button's 30 points
/// tall, which left the AI's name and the notes floating in room of their own,
/// where the thread's messages are 10 apart (until 2026-12-11).
fn text_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal(add).inner
    })
    .inner
}

fn code_block(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ScrollArea::horizontal().id_salt(ui.next_auto_id()).show(ui, add);
        });
}

/// Prose with a little Markdown: paragraphs, `- ` lists, **bold** and
/// `code`. Headings show as bold lines.
fn prose(ui: &mut Ui, p: &Palette, text: &str) {
    let width = ui.available_width();
    for block in text.split("\n\n") {
        let mut job =
            LayoutJob { wrap: TextWrapping { max_width: width, ..Default::default() }, ..Default::default() };
        for (i, line) in block.lines().enumerate() {
            if i > 0 {
                job.append("\n", 0.0, TextFormat::simple(sans(13.0), p.fg));
            }
            let trimmed = line.trim_start();
            if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
                job.append("•  ", 0.0, TextFormat::simple(sans(13.0), p.muted));
                inline(&mut job, p, item, false);
            } else if let Some(heading) = trimmed.strip_prefix('#') {
                inline(&mut job, p, heading.trim_start_matches('#').trim(), true);
            } else {
                inline(&mut job, p, line, false);
            }
        }
        ui.label(job);
    }
}

/// One line of prose: **bold** and `code` set apart.
fn inline(job: &mut LayoutJob, p: &Palette, line: &str, bold: bool) {
    let plain = if bold { semibold(13.0) } else { sans(13.0) };
    let mut rest = line;
    let mut strong = bold;
    while !rest.is_empty() {
        let next_code = rest.find('`');
        let next_bold = rest.find("**");
        match (next_code, next_bold) {
            (Some(c), b) if b.is_none_or(|b| c < b) => {
                let font = if strong { semibold(13.0) } else { plain.clone() };
                job.append(&rest[..c], 0.0, TextFormat::simple(font, p.fg));
                let after = &rest[c + 1..];
                let end = after.find('`').unwrap_or(after.len());
                let format = TextFormat { background: p.hov, ..TextFormat::simple(mono(12.0), p.fg) };
                job.append(&after[..end], 0.0, format);
                rest = after.get(end + 1..).unwrap_or("");
            }
            (_, Some(b)) => {
                let font = if strong { semibold(13.0) } else { plain.clone() };
                job.append(&rest[..b], 0.0, TextFormat::simple(font, p.fg));
                strong = !strong;
                rest = &rest[b + 2..];
            }
            _ => {
                let font = if strong { semibold(13.0) } else { plain.clone() };
                job.append(rest, 0.0, TextFormat::simple(font, p.fg));
                rest = "";
            }
        }
    }
}
