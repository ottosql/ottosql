//! The Settings window: a native window that opens with ⌘, (Ctrl+,
//! elsewhere) from any window, or from OttoSQL → Settings… on macOS. A sidebar
//! picks the section: Appearance (the theme), Data table and Query editor
//! (fonts and sizes, each with a live preview drawn by the real grid and
//! editor), AI (provider, key and model for the AI panel), Startup (what
//! the app opens with), and Secrets (what saved passwords and keys are locked
//! to, 2026-12-12). A change
//! applies to every window at once; the app saves it on its next tick,
//! which the window wakes it for.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use egui::{
    Align, Area, CentralPanel, ComboBox, FontId, Frame, Id, Key, Layout, Margin, Modifiers, Order, Panel,
    Popup, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Theme, Ui, Vec2,
    ViewportClass, ViewportId, WidgetInfo, pos2, vec2,
};
use tokio::runtime::Handle;

use crate::ai::provider::Address;
use crate::ai::{self, Model, Provider, provider};
use crate::db::browse::Row;
use crate::editor::{SchemaIndex, SqlEditor, sql::Dialect};
use crate::fonts::{self, Digits, FontEntry};
use crate::grid::{self, Cell, ColumnSpec, GridSource, GridState, RowState};
use crate::model::{Driver, Environment};
use crate::secrets::SecretStore;
use crate::settings::{
    self, Density, EditorText, HistorySettings, InterfaceSize, InterfaceText, Keep, KeepFor, Settings,
    Startup, TableText, ThemeChoice, clamp_size,
};
use crate::theme::{Palette, mono, sans, semibold};
use crate::vault::{self, KeyPlace};
use crate::widgets::{self, Icon, InputOpts, Kind};
use crate::workspace::CLOSE;

/// The Settings window's first size, and its smallest: it can be made
/// bigger, and keeps the size it's left at.
pub(super) const SIZE: [f32; 2] = [820.0, 600.0];
const LABEL_WIDTH: f32 = 96.0;
/// One line of the font list: a font, or a group's heading.
const LINE: f32 = 28.0;
const LIST_HEIGHT: f32 = 260.0;

const SAMPLE_SQL: &str = "-- revenue by plan, this year
select plan,
       count(*) as customers,
       round(sum(mrr), 2) as mrr
from customers
where signed_up >= '2026-01-01'
group by plan
order by mrr desc;";
/// Characters that are easy to confuse in a poor code font.
const SPECIMEN: &str = "0O 1lI rn m ;: {} [] () => != <= ''";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Appearance,
    Table,
    Editor,
    Ai,
    Startup,
    History,
    Secrets,
}

/// Which setting a font list picks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Which {
    /// The interface's text (proposal 16).
    Interface,
    /// Its labels: headings in capitals, row counts, column types.
    Labels,
    Table,
    Editor,
}

impl Which {
    /// Its list offers monospaced fonts only.
    fn mono_only(self) -> bool {
        matches!(self, Which::Labels | Which::Editor)
    }
}

/// The open font list.
struct FontList {
    which: Which,
    search: String,
    /// The highlighted font, as an index among the fonts shown.
    active: usize,
    focus_search: bool,
    /// Scroll the highlighted font into view, once.
    reveal: bool,
    offset: f32,
}

pub(super) struct SettingsWindow {
    pub viewport: ViewportId,
    pub state: Arc<Mutex<SettingsState>>,
    position: Option<Pos2>,
    size: Vec2,
}

pub(super) struct SettingsState {
    /// Key presses from the menu bar, for the next pass.
    pub(super) keys: Vec<egui::Event>,
    pub theme: ThemeChoice,
    pub interface: InterfaceText,
    pub table: TableText,
    pub editor: EditorText,
    pub font_colors: bool,
    pub startup: Startup,
    pub history: HistorySettings,
    /// A setting changed and hasn't been saved yet.
    pub changed: bool,
    /// The window's size now, once it's on screen as a window of its own.
    pub size: Option<Vec2>,
    pub closed: bool,
    section: Section,
    list: Option<FontList>,
    preview_grid: GridState,
    /// The Appearance preview's grid, scrolled to its start, nothing selected.
    interface_grid: GridState,
    preview_editor: SqlEditor,
    ai: AiPane,
    secrets: SecretsPane,
    kept: KeptPane,
}

/// Where a read of history's size leaves its runs and bytes.
type SizeRead = Arc<Mutex<Option<Result<(i64, i64), String>>>>;
/// Where a clear leaves how many runs it cleared.
type Cleared = Arc<Mutex<Option<Result<u64, String>>>>;

/// Settings → History's Kept row: how much there is, and clearing it.
#[derive(Default)]
struct KeptPane {
    /// Runs and bytes, as last read, and the history's version then.
    size: SizeRead,
    read_at: Option<u64>,
    /// A Clear waiting on its question: what ran over so many days ago, or all.
    asking: Option<Option<u32>>,
    /// The question's just been asked: scroll it into view.
    reveal: bool,
    /// A clear under way, and how many runs it cleared.
    clearing: Option<Cleared>,
    /// What the last clear came to, said under the row until Settings closes.
    said: Option<Result<String, String>>,
}

/// Where a switch of lock leaves what it came to.
type Switched = Arc<Mutex<Option<Result<(), String>>>>;

/// Settings → Secrets (design/secret-storage, decided 2026-12-12): what saved
/// passwords and AI keys are locked to, switched both ways.
struct SecretsPane {
    passwords: Arc<dyn SecretStore>,
    /// A switch under way, to where, and what it came to.
    moving: Option<(KeyPlace, Switched)>,
    /// What the last switch came to, said under the choice until Settings closes.
    said: Option<Result<String, String>>,
    /// Whether the credential store answers (Linux may have none), asked once.
    store: Option<Result<(), String>>,
}

/// Settings → AI: the key and endpoint being typed, and what checking them found.
struct AiPane {
    /// What's typed in the model list's filter.
    model_filter: String,
    /// Put the cursor in the filter as the model list opens.
    focus_filter: bool,
    /// The key field, for the provider it was filled for, and whether that was
    /// its custom endpoint's key.
    key: String,
    key_for: Option<(Provider, bool)>,
    show_key: bool,
    /// What's typed for each provider's endpoint, usable or not. Only what's
    /// usable reaches the settings, and so the settings file.
    endpoint_text: HashMap<Provider, String>,
    /// Providers whose Endpoint row was opened with the link.
    endpoint_open: HashSet<Provider>,
    /// Put the cursor in the Endpoint box as it opens.
    focus_endpoint: bool,
    check: Check,
    /// The models each provider listed once its key checked out.
    listed: HashMap<Provider, Vec<Model>>,
    /// What each custom endpoint listed once checked, which may be nothing.
    listed_at: HashMap<Provider, Vec<Model>>,
    runtime: Handle,
}

/// Where a key check leaves the models it found, or why it failed.
type Found = Arc<Mutex<Option<Result<Vec<Model>, String>>>>;

enum Check {
    Idle,
    /// For the provider, and whether at its custom endpoint.
    Running(Provider, bool, Found),
    /// How many models the key may use, or why it was refused.
    Done(Result<usize, String>),
}

impl SettingsWindow {
    /// The size it opens at: as last left, but never under [`SIZE`].
    pub fn size_for(settings: &Settings) -> Vec2 {
        let smallest = Vec2::from(SIZE);
        settings.settings_window.map_or(smallest, |[w, h]| vec2(w, h).max(smallest))
    }

    pub fn new(
        settings: &Settings,
        position: Option<Pos2>,
        runtime: Handle,
        passwords: Arc<dyn SecretStore>,
    ) -> Self {
        // Read the installed fonts now, so the lists are ready when opened.
        fonts::library().scan();
        let mut preview_grid = GridState::default();
        preview_grid.select(Cell { row: 5, col: 4 });
        let state = SettingsState {
            theme: settings.theme,
            interface: settings.interface.clone(),
            table: settings.table.clone(),
            editor: settings.editor.clone(),
            font_colors: settings.font_colors,
            startup: settings.startup,
            history: settings.history,
            changed: false,
            size: None,
            closed: false,
            keys: Vec::new(),
            section: Section::Appearance,
            list: None,
            preview_grid,
            interface_grid: GridState::default(),
            preview_editor: SqlEditor::new(
                Id::unique("settings-preview-editor"),
                SAMPLE_SQL,
                Dialect::Postgres,
            ),
            ai: AiPane {
                model_filter: String::new(),
                focus_filter: false,
                key: String::new(),
                key_for: None,
                show_key: false,
                endpoint_text: HashMap::new(),
                endpoint_open: HashSet::new(),
                focus_endpoint: false,
                check: Check::Idle,
                listed: HashMap::new(),
                listed_at: HashMap::new(),
                runtime,
            },
            secrets: SecretsPane { passwords, moving: None, said: None, store: None },
            kept: KeptPane::default(),
        };
        Self {
            viewport: ViewportId::from_hash_of("settings-window"),
            state: Arc::new(Mutex::new(state)),
            position,
            size: Self::size_for(settings),
        }
    }

    /// Turns to the AI section.
    pub fn show_ai(&self) {
        let mut state = self.state.lock().expect("settings state");
        state.section = Section::Ai;
        state.list = None;
    }

    /// Keeps the window on screen for this pass, as data windows are.
    pub fn show(&self, ctx: &egui::Context) {
        let mut builder = super::settings_window(self.size);
        if let Some(position) = self.position {
            builder = builder.with_position(position);
        }
        let state = Arc::clone(&self.state);
        ctx.show_viewport_deferred(self.viewport, builder, move |ui, class| {
            state.lock().expect("settings state").ui(ui, class);
            crate::font_colors::recolor(ui.ctx());
        });
    }
}

impl SettingsState {
    fn ui(&mut self, ui: &mut Ui, class: ViewportClass) {
        let ctx = ui.ctx().clone();
        let p = Palette::of(&ctx);
        // In tests egui draws child windows inside the main one, as with data windows.
        let native = class != ViewportClass::EmbeddedWindow;
        if native && let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            self.size = Some(rect.size().round());
        }
        let keys = std::mem::take(&mut self.keys);
        ctx.input_mut(|i| i.events.extend(keys));
        crate::menu::publish(&ctx, || {
            let mut state = crate::menu::MenuState::everywhere(&ctx);
            state.light(crate::menu::Command::CloseWindow, true);
            state
        });
        let close_key = ctx.input_mut(|i| i.consume_shortcut(&CLOSE));
        if close_key || (native && ctx.input(|i| i.viewport().close_requested())) {
            self.closed = true;
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        if native && cfg!(target_os = "macos") && super::title_bar(ui, &p, "Settings", true) {
            self.closed = true;
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        Panel::left("settings-sections")
            .exact_size(176.0)
            .resizable(false)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(8, 12)))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let sections = [
                    (Section::Appearance, Icon::Appearance, "Appearance"),
                    (Section::Table, Icon::Table, "Data table"),
                    (Section::Editor, Icon::Code, "Query editor"),
                    (Section::Ai, Icon::Spark, "AI"),
                    (Section::Startup, Icon::NewWindow, "Startup"),
                    (Section::History, Icon::Clock, "History"),
                    (Section::Secrets, Icon::Lock, "Secrets"),
                ];
                for (section, icon, label) in sections {
                    if widgets::side_item(ui, &p, icon, label, self.section == section).clicked() {
                        self.section = section;
                        self.list = None;
                    }
                }
            });
        let changed = CentralPanel::no_frame()
            .frame(Frame::new().fill(p.surface).inner_margin(Margin {
                left: 26,
                right: 26,
                top: 22,
                bottom: 18,
            }))
            // Scrolls when a section is taller than the window: Appearance with its
            // preview, or any of them at a large interface size.
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| match self.section {
                        Section::Appearance => self.appearance(ui, &p),
                        Section::Table => self.table_section(ui, &p),
                        Section::Editor => self.editor_section(ui, &p),
                        Section::Ai => self.ai_section(ui, &p),
                        Section::Startup => self.startup_section(ui, &p),
                        Section::History => self.history_section(ui, &p),
                        Section::Secrets => self.secrets_section(ui, &p),
                    })
                    .inner
            })
            .inner;
        if changed {
            self.publish(&ctx);
        }
    }

    /// Applies the settings to every window, and asks the app to save them.
    fn publish(&mut self, ctx: &egui::Context) {
        self.table.size = clamp_size(self.table.size, TableText::SIZES);
        self.editor.size = clamp_size(self.editor.size, EditorText::SIZES);
        ctx.set_theme(self.theme.preference());
        fonts::apply(ctx, &self.interface, &self.table, &self.editor);
        crate::font_colors::set(ctx, self.font_colors);
        self.changed = true;
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    fn appearance(&mut self, ui: &mut Ui, p: &Palette) -> bool {
        heading(ui, p, "Appearance", "How every window looks.");
        let mut changed = false;
        // Each switch in a scope of its own: the rows are alike, and so would their ids be.
        row(ui, p, "Theme", |ui| {
            let options = ThemeChoice::ALL.map(|t| (t, t.label()));
            changed = ui.push_id("theme", |ui| widgets::segmented(ui, p, &mut self.theme, &options)).inner;
        });
        let note = match self.theme {
            ThemeChoice::System => match ui.ctx().system_theme() {
                Some(Theme::Dark) => "Follows your OS appearance, which is dark right now.",
                Some(Theme::Light) => "Follows your OS appearance, which is light right now.",
                None => "Follows your OS appearance.",
            },
            ThemeChoice::Light => "Every window stays light, whatever the OS uses.",
            ThemeChoice::Dark => "Every window stays dark, whatever the OS uses.",
        };
        aside(ui, p, note);

        // The interface's fonts and size (proposal 16, decided 2026-10-29).
        changed |= self.font_row(ui, p, "Font", Which::Interface);
        let font = self.interface.font.clone();
        let semibold = (fonts::library().is_available(&font) == Some(true))
            .then(|| fonts::library().weights(&font).nearest(600))
            .filter(|w| *w != 600);
        match semibold.and_then(fonts::weight_name) {
            Some(nearest) => {
                aside(ui, p, &format!("{font} has no SemiBold, so names and headings use its {nearest}."))
            }
            None => aside(
                ui,
                p,
                "Everything that isn't data or SQL: lists, tabs, buttons, dialogs, the status bar.",
            ),
        }
        changed |= self.font_row(ui, p, "Labels", Which::Labels);
        aside(ui, p, "Headings in capitals, row counts beside tables, column types. Monospaced fonts only.");
        row(ui, p, "Size", |ui| {
            let options = InterfaceSize::ALL.map(|s| (s, s.label()));
            changed |=
                ui.push_id("size", |ui| widgets::segmented(ui, p, &mut self.interface.size, &options)).inner;
        });
        let k = self.interface.size.scale();
        aside(
            ui,
            p,
            &format!(
                "Scales every size together: status bar {:.1} pt, lists {:.1}, titles {:.1}. The Data table and \
                 Query editor keep their own sizes.",
                11.5 * k,
                13.5 * k,
                15.0 * k
            ),
        );

        // For trying fonts out: offered only while it's switched on in code.
        if crate::feature_font_debug::ENABLED {
            row(ui, p, "Font colors", |ui| {
                let text = RichText::new("Color text by the font setting it comes from").font(sans(12.5));
                changed |= ui.checkbox(&mut self.font_colors, text).changed();
            });
            aside(
                ui,
                p,
                "Data table blue, query editor green, interface magenta, labels orange. For trying fonts out.",
            );
        }

        ui.add_space(6.0);
        widgets::caps(ui, p, "preview");
        ui.add_space(6.0);
        interface_preview(ui, p, &mut self.interface_grid);
        let summary =
            format!("{} · {} · {}", self.interface.font, self.interface.labels, self.interface.size.label());
        if footer(ui, p, &summary) {
            self.interface = InterfaceText::default();
            changed = true;
        }
        changed
    }

    /// What saved secrets are locked to: this computer, or the credential
    /// store, switched both ways with a click; and how many there are.
    fn secrets_section(&mut self, ui: &mut Ui, p: &Palette) -> bool {
        heading(
            ui,
            p,
            "Secrets",
            "Saved database and SSH passwords, and AI keys: encrypted, in files on this computer.",
        );
        let service = ai::service(ui.ctx());
        let pane = &mut self.secrets;
        // A switch that's finished says how it went.
        let finished =
            pane.moving.as_ref().and_then(|(to, done)| Some((*to, done.lock().expect("switch").take()?)));
        if let Some((to, result)) = finished {
            let count = pane.passwords.count() + service.keys.count();
            pane.said = Some(result.map(|()| {
                let all = if count == 1 { "It's".to_owned() } else { format!("All {count}") };
                format!("{all} locked to {} now.", lock_phrase(to))
            }));
            pane.moving = None;
        }
        if pane.moving.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        let now = pane.passwords.vault().map_or(KeyPlace::Computer, |v| v.lock());
        let store = pane
            .store
            .get_or_insert_with(|| {
                pane.passwords.vault().map_or_else(vault::store_running, |v| v.store_running())
            })
            .clone();
        let mut picked = None;
        row(ui, p, "Locked to", |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let choices = [
                    (
                        KeyPlace::Computer,
                        Ok(()),
                        if cfg!(windows) {
                            "Tied to this computer and your Windows sign-in. Copied anywhere else, the files are useless."
                        } else {
                            "Tied to this computer. Copied anywhere else, the files are useless."
                        },
                    ),
                    (
                        KeyPlace::CredentialStore,
                        store.clone(),
                        if cfg!(target_os = "macos") {
                            "Other apps have to ask for the key, and it moves with your Keychain to a new Mac."
                        } else if cfg!(windows) {
                            "The key kept in Windows' list of saved passwords."
                        } else {
                            "The key kept in GNOME Keyring or KWallet."
                        },
                    ),
                ];
                for (n, (place, can, about)) in choices.into_iter().enumerate() {
                    if n > 0 {
                        ui.add_space(8.0);
                    }
                    let on = pane.moving.as_ref().map_or(now, |(to, _)| *to) == place;
                    let enabled = can.is_ok() && pane.moving.is_none();
                    let text = RichText::new(lock_name(place)).font(sans(12.5));
                    let radio = ui.add_enabled(enabled, egui::RadioButton::new(on, text));
                    if radio.clicked() && !on {
                        picked = Some(place);
                    }
                    let about = match &can {
                        Ok(()) => about.to_owned(),
                        Err(why) => why.clone(),
                    };
                    // Close under its choice, as in the mockup, whether one line or two.
                    ui.add_space(-6.0);
                    ui.horizontal_top(|ui| {
                        ui.add_space(ui.spacing().icon_width + ui.spacing().icon_spacing);
                        let color = if enabled || pane.moving.is_some() { p.muted } else { p.faint };
                        ui.add(egui::Label::new(RichText::new(about).font(sans(12.0)).color(color)).wrap());
                    });
                }
            });
        });
        match &pane.said {
            Some(Ok(text)) => aside_in(ui, &format!("✓ {text}"), p.ok),
            Some(Err(why)) => aside_in(ui, &format!("Nothing moved: {why}."), p.err),
            None => {}
        }
        let (passwords, keys) = (pane.passwords.count(), service.keys.count());
        row(ui, p, "Saved", |ui| {
            let text = match (passwords, keys) {
                (0, 0) => "None yet".to_owned(),
                _ => format!("{} · {}", count_of(passwords, "password"), count_of(keys, "AI key")),
            };
            ui.label(RichText::new(text).font(sans(12.5)).color(p.fg));
        });
        let unopenable = pane.passwords.unopenable() + service.keys.unopenable();
        if unopenable > 0 {
            let text = if unopenable == 1 {
                "1 was locked to another computer and can't be opened here: type it again when it connects."
                    .to_owned()
            } else {
                format!(
                    "{unopenable} were locked to another computer and can't be opened here: type each again when it connects."
                )
            };
            aside_in(ui, &text, p.accent);
        }
        if let Some(to) = picked {
            let done = Arc::new(Mutex::new(None));
            let (passwords, service, finished) = (pane.passwords.clone(), service.clone(), done.clone());
            let ctx = ui.ctx().clone();
            pane.said = None;
            pane.moving = Some((to, done));
            // The credential store may ask first (macOS's question): off the window's thread.
            self.ai.runtime.spawn_blocking(move || {
                let result = crate::secrets::relock_all(&*passwords, &service.keys, to);
                *finished.lock().expect("switch") = Some(result);
                ctx.request_repaint();
            });
        }
        false
    }

    /// Settings → History (QRY-15, design/query-history): what's kept for each
    /// environment, and for how long; how much there is, and clearing it.
    fn history_section(&mut self, ui: &mut Ui, p: &Palette) -> bool {
        heading(
            ui,
            p,
            "History",
            "What ran in query tabs, and what Commit and Import ran: kept on this computer, never sent anywhere, never read by the AI.",
        );
        let mut changed = false;
        let keep: Vec<(Keep, &str)> = Keep::ALL.iter().map(|k| (*k, k.label())).collect();
        row_top(ui, p, "Keep", |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for environment in Environment::ALL {
                    ui.horizontal(|ui| {
                        // The tags in a column, so the choices line up.
                        ui.allocate_ui_with_layout(
                            vec2(76.0, 28.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.set_width(76.0);
                                widgets::tag(ui, environment.label(), p.env(environment));
                            },
                        );
                        let choice = self.history.keep_mut(environment);
                        changed |= ui
                            .push_id(environment.label(), |ui| widgets::segmented(ui, p, choice, &keep))
                            .inner;
                    });
                }
            });
        });
        aside(
            ui,
            p,
            "Changes only: what changed data or the schema, from a query tab, Commit or Import; not the queries run to look around.",
        );
        row(ui, p, "Values", |ui| {
            let text = RichText::new("Keep the values a Commit writes").font(sans(12.5));
            changed |= ui.checkbox(&mut self.history.values, text).changed();
        });
        aside(ui, p, "Otherwise only how many: \"-- 12 changes in customers\".");
        row(ui, p, "Passwords", |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.label(RichText::new("Always left out:").font(sans(12.5)).color(p.fg));
            let sql = FontId::new(12.5, fonts::look(ui.ctx()).editor.family.clone());
            ui.label(RichText::new(format!("PASSWORD {}", crate::history::HIDDEN)).font(sql).color(p.fg));
        });
        aside(ui, p, "Without quotes, so opened again and run, it fails rather than setting a password.");
        let keep_for: Vec<(KeepFor, &str)> = KeepFor::ALL.iter().map(|k| (*k, k.label())).collect();
        row(ui, p, "Keep for", |ui| {
            changed |= ui
                .push_id("keep-for", |ui| widgets::segmented(ui, p, &mut self.history.keep_for, &keep_for))
                .inner;
        });
        self.kept_row(ui, p);
        changed
    }

    /// How much history there is, Clear Older Than… and Clear All…, and where it's kept.
    fn kept_row(&mut self, ui: &mut Ui, p: &Palette) {
        let history = crate::history::get(ui.ctx());
        let runtime = self.ai.runtime.clone();
        let viewport = ui.ctx().viewport_id();
        let pane = &mut self.kept;
        let finished = pane.clearing.as_ref().and_then(|done| done.lock().expect("clear").take());
        if let Some(result) = finished {
            pane.said = Some(result.map(|gone| match gone {
                0 => "Nothing to clear.".to_owned(),
                n => format!("Cleared {}.", runs_of(n)),
            }));
            pane.clearing = None;
        }
        // Read again whenever what's kept has changed.
        let version = history.version();
        if pane.read_at != Some(version) {
            pane.read_at = Some(version);
            let (size, history, ctx) = (pane.size.clone(), history.clone(), ui.ctx().clone());
            runtime.spawn(async move {
                let read = history.size().await;
                *size.lock().expect("size") = Some(read);
                ctx.request_repaint_of(viewport);
            });
        }
        let read = pane.size.lock().expect("size").clone();
        if read.is_none() || pane.clearing.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        let runs = match &read {
            Some(Ok((runs, _))) => Some(runs_of(u64::try_from(*runs).unwrap_or(0))),
            _ => None,
        };
        let mut go = None;
        if let Some(what) = pane.asking {
            // Asked in the row, where the button was.
            let question = match (what, &runs) {
                (Some(days), _) => format!(
                    "Clear what ran over {} ago?",
                    match days {
                        7 => "a week",
                        31 => "a month",
                        92 => "3 months",
                        _ => "a year",
                    }
                ),
                (None, Some(runs)) => format!("Clear all {runs}?"),
                (None, None) => "Clear all of it?".to_owned(),
            };
            row(ui, p, "Kept", |ui| {
                ui.label(RichText::new(question).font(sans(12.5)).color(p.fg));
                ui.add_space(4.0);
                if widgets::button(ui, p, Kind::Danger, "Clear", true).clicked() {
                    go = Some(what);
                }
                if widgets::button(ui, p, Kind::Ghost, "Cancel", true).clicked() {
                    pane.asking = None;
                }
            });
            aside(ui, p, "From every connection. It can't be undone.");
            if std::mem::take(&mut pane.reveal) {
                ui.scroll_to_cursor(Some(Align::BOTTOM));
            }
        } else {
            let mut ask = None;
            row(ui, p, "Kept", |ui| {
                let text = match (&read, &runs) {
                    (Some(Ok((_, bytes))), Some(runs)) => {
                        format!("{runs} · {}", crate::db::structure::size(u64::try_from(*bytes).unwrap_or(0)))
                    }
                    (Some(Err(why)), _) => why.clone(),
                    _ => "…".to_owned(),
                };
                ui.label(RichText::new(text).font(sans(12.5)).color(p.fg));
                ui.add_space(4.0);
                let idle = pane.clearing.is_none();
                let older = widgets::button(ui, p, Kind::Outline, "Clear Older Than…", idle);
                Popup::menu(&older).show(|ui| {
                    for (days, label) in [(7, "1 Week"), (31, "1 Month"), (92, "3 Months"), (366, "1 Year")] {
                        if widgets::menu_item(ui, label, String::new(), true) {
                            ask = Some(Some(days));
                            ui.close();
                        }
                    }
                    widgets::menu_width(ui);
                });
                if widgets::button(ui, p, Kind::Outline, "Clear All…", idle).clicked() {
                    ask = Some(None);
                }
            });
            if let Some(what) = ask {
                pane.asking = Some(what);
                pane.reveal = true;
                pane.said = None;
            }
            match &pane.said {
                Some(Ok(text)) => aside_in(ui, &format!("✓ {text}"), p.ok),
                Some(Err(why)) => aside_in(ui, &format!("Nothing cleared: {why}."), p.err),
                None => {}
            }
            if let Some(path) = history.path() {
                let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                ui.add_space(-8.0);
                ui.horizontal(|ui| {
                    ui.add_space(LABEL_WIDTH + ui.spacing().item_spacing.x);
                    let text = format!("In {name} beside your connections, readable only by you.");
                    ui.label(RichText::new(text).font(sans(12.0)).color(p.muted));
                    if widgets::link(ui, p, widgets::show_in_folder()) {
                        widgets::reveal(path);
                    }
                });
                ui.add_space(10.0);
            }
        }
        if let Some(what) = go {
            pane.asking = None;
            let done = Arc::new(Mutex::new(None));
            pane.clearing = Some(done.clone());
            let ctx = ui.ctx().clone();
            runtime.spawn(async move {
                let result = history.clear(what).await;
                // The file gives the room back, so Kept's size drops.
                if result.is_ok()
                    && let Err(why) = history.compact().await
                {
                    eprintln!("OttoSQL: {why}");
                }
                *done.lock().expect("clear") = Some(result);
                ctx.request_repaint_of(viewport);
            });
        }
    }

    fn startup_section(&mut self, ui: &mut Ui, p: &Palette) -> bool {
        heading(ui, p, "Startup", "What the app opens with.");
        let mut changed = false;
        row(ui, p, "Windows", |ui| {
            let text = RichText::new("Reopen the windows and tabs open when you quit").font(sans(12.5));
            changed |= ui.checkbox(&mut self.startup.reopen, text).changed();
        });
        aside(ui, p, "Each where it was, on its database and schema, with its tabs. Otherwise, Connections.");
        row(ui, p, "Production", |ui| {
            let text = RichText::new("Reconnect Production connections too").font(sans(12.5));
            let check = egui::Checkbox::new(&mut self.startup.reconnect_production, text);
            changed |= ui.add_enabled(self.startup.reopen, check).changed();
        });
        aside(ui, p, "Otherwise their windows open on Connections, ready to connect.");
        changed
    }

    fn table_section(&mut self, ui: &mut Ui, p: &Palette) -> bool {
        heading(
            ui,
            p,
            "Data table",
            "Cell values and column names in table tabs and query results. Column types keep the labels' font.",
        );
        let mut changed = self.font_row(ui, p, "Font", Which::Table);
        row(ui, p, "Size", |ui| {
            changed |= widgets::stepper(ui, p, "table-size", &mut self.table.size, TableText::SIZES, 0.5);
            ui.add_space(6.0);
            faint(ui, p, "10 – 18 pt");
        });
        row(ui, p, "Row height", |ui| {
            let options = Density::ALL.map(|d| (d, d.label()));
            changed |= widgets::segmented(ui, p, &mut self.table.density, &options);
            ui.add_space(6.0);
            faint(ui, p, &format!("{} px rows", self.table.row_height()));
        });
        row(ui, p, "Row stripes", |ui| {
            let text = RichText::new("Shade every other row").font(sans(12.5));
            changed |= ui.checkbox(&mut self.table.row_stripes, text).changed();
        });
        // Its own digits where they're one width already; else its tabular
        // ones where it has them, as Inter does; else the editor's font.
        let table_mono = fonts::library().is_monospaced(&self.table.font);
        let digits = fonts::library().digits(&self.table.font);
        row(ui, p, "Digits", |ui| {
            let already = if table_mono {
                Some(format!("{} is monospaced, so digits already line up", self.table.font))
            } else if digits == Digits::Even {
                Some(format!("{}'s digits are all one width, so they already line up", self.table.font))
            } else {
                None
            };
            if let Some(text) = already {
                ui.add_enabled(false, egui::Checkbox::new(&mut true, RichText::new(text).font(sans(12.5))));
            } else {
                let text = if digits == Digits::Tabular {
                    format!("Numbers and dates line up, in {}'s own tabular digits", self.table.font)
                } else {
                    format!("Numbers and dates line up, in {}", self.editor.font)
                };
                let check =
                    egui::Checkbox::new(&mut self.table.mono_numbers, RichText::new(text).font(sans(12.5)));
                changed |= ui.add(check).changed();
            }
        });
        row(ui, p, "Column types", |ui| {
            let text = RichText::new("Show each column's type beside its name").font(sans(12.5));
            changed |= ui.checkbox(&mut self.table.column_types, text).changed();
        });

        ui.add_space(6.0);
        widgets::caps(ui, p, "preview");
        ui.add_space(6.0);
        let height = grid::HEADER_HEIGHT + 6.0 * fonts::look(ui.ctx()).row_height + 2.0;
        preview_frame(p).show(ui, |ui| {
            ui.set_height(height);
            ui.set_width(ui.available_width());
            let mut source = Preview::new();
            grid::show(ui, p, "Data table preview", &preview_columns(), &mut self.preview_grid, &mut source);
        });
        let summary = format!(
            "{} {} · {:.1} pt · {} rows",
            self.table.font,
            self.weight_word(Which::Table),
            self.table.size,
            self.table.density.label()
        );
        if footer(ui, p, &summary) {
            self.table = TableText::default();
            changed = true;
        }
        changed
    }

    fn editor_section(&mut self, ui: &mut Ui, p: &Palette) -> bool {
        heading(
            ui,
            p,
            "Query editor",
            "SQL in query tabs. Only monospaced fonts are listed, so columns of SQL line up.",
        );
        let mut changed = self.font_row(ui, p, "Font", Which::Editor);
        row(ui, p, "Size", |ui| {
            changed |= widgets::stepper(ui, p, "editor-size", &mut self.editor.size, EditorText::SIZES, 0.5);
            ui.add_space(6.0);
            faint(ui, p, "10 – 24 pt");
        });

        ui.add_space(6.0);
        widgets::caps(ui, p, "preview");
        ui.add_space(6.0);
        let look = fonts::look(ui.ctx());
        let lines = SAMPLE_SQL.lines().count() as f32;
        let height = lines * (look.editor.size * 1.3).ceil() + 20.0;
        preview_frame(p).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
                ui.set_height(height);
                self.preview_editor.show(ui, p, &SchemaIndex::default());
            });
            let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(1.0, p.border));
            Frame::new().inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
                ui.label(RichText::new(SPECIMEN).font(look.editor.clone()).color(p.muted))
                    .on_hover_text("Characters that are easy to confuse");
            });
        });
        ui.add_space(14.0);
        widgets::caps(ui, p, "running sql");
        ui.add_space(8.0);
        let mut running = settings::running(ui.ctx());
        let ask = egui::Checkbox::new(
            &mut running.confirm_writes,
            RichText::new("Ask before running SQL that changes data on Staging and Prod connections")
                .font(sans(12.5)),
        );
        if ui.add(ask).changed() {
            settings::set_running(ui.ctx(), running);
            changed = true;
        }
        let summary =
            format!("{} {} · {:.1} pt", self.editor.font, self.weight_word(Which::Editor), self.editor.size);
        if footer(ui, p, &summary) {
            self.editor = EditorText::default();
            changed = true;
        }
        changed
    }

    fn ai_section(&mut self, ui: &mut Ui, p: &Palette) -> bool {
        let ctx = ui.ctx().clone();
        let service = ai::service(&ctx);
        let mut settings = settings::ai(&ctx);
        let before = settings.clone();
        let pane = &mut self.ai;
        pane.collect(&mut settings);
        heading(
            ui,
            p,
            "AI",
            "An AI panel in query tabs: ask about your SQL, or describe a query and it writes one. \
             OttoSQL never runs what the AI writes; you do.",
        );
        ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            let provider = settings.provider;
            row(ui, p, "Provider", |ui| {
                let chosen = ComboBox::from_id_salt("ai-provider")
                    .icon(widgets::dropdown_chevron(p.muted))
                    .selected_text(RichText::new(provider.label()).font(sans(12.5)))
                    .width(240.0)
                    // Every provider showing, with none to scroll to.
                    .height(300.0)
                    .show_ui(ui, |ui| {
                        for choice in Provider::ALL {
                            let text = RichText::new(choice.label()).font(sans(12.5));
                            ui.selectable_value(&mut settings.provider, choice, text);
                        }
                    });
                ui.ctx().accesskit_node_builder(chosen.response.id, |node| node.set_label("Provider"));
                if settings.provider.takes_endpoint()
                    && !pane.shows_endpoint(&settings)
                    && widgets::link(ui, p, "Use a custom endpoint")
                {
                    pane.endpoint_open.insert(settings.provider);
                    pane.focus_endpoint = true;
                }
            });
            let provider = settings.provider;
            if pane.shows_endpoint(&settings) {
                pane.endpoint_row(ui, p, &mut settings);
            }
            // The key field shows the key of the provider picked, or once an address
            // is typed, of its endpoint: a provider's key isn't sent to another address.
            let own = pane.at_endpoint(&settings);
            if pane.key_for != Some((provider, own)) {
                let key = if own { service.keys.get_for_endpoint(provider) } else { service.keys.get(provider) };
                pane.key = key.unwrap_or_default();
                pane.key_for = Some((provider, own));
                pane.check = Check::Idle;
            }
            pane.key_row(ui, p, &service, provider, own);
            pane.model_row(ui, p, &mut settings, own);
            row(ui, p, "Sends", |ui| {
                Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(8)
                    .inner_margin(Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width().min(440.0));
                            let text = "With each question: your words, the SQL you attach, and the schema of the \
                                        connection (table and column names and types, keys, indexes). Never row \
                                        data, never passwords.";
                            ui.add(egui::Label::new(RichText::new(text).font(sans(12.0)).color(p.fg)).wrap());
                        });
                    });
            });
            row(ui, p, "EXPLAIN", |ui| {
                let text = RichText::new("Let the AI run EXPLAIN to see query plans").font(sans(12.5));
                ui.checkbox(&mut settings.explain, text);
            });
            aside(ui, p, "Read-only: it reads no rows, and only the plan's estimates are sent.");
            row(ui, p, "Panel", |ui| {
                widgets::segmented(ui, p, &mut settings.full_height, &[(true, "Full"), (false, "Editor")]);
                ui.label(RichText::new("Height").font(sans(12.5)));
            });
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Keys are kept encrypted in ai-keys.json beside passwords.json, readable only by you.",
                )
                .font(sans(11.5))
                .color(p.faint),
            );
        });
        if settings == before {
            return false;
        }
        settings::set_ai(&ctx, settings);
        true
    }

    /// The Weight menu, beside the Font button for the data table and the
    /// editor (decided 2026-11-05, in place of a slider under Size): the
    /// font's named weights from Regular to SemiBold, each drawn in itself.
    /// The weight set stays as it is when a font lacks it; the closest one it
    /// has is shown and drawn, so one saved between the named weights (the
    /// slider went in steps of 10) shows as its number until another is
    /// picked. Greyed out when the font has one weight. Returns whether one
    /// was picked.
    fn weight_menu(&mut self, ui: &mut Ui, p: &Palette, which: Which) -> bool {
        let name = self.font(which).to_owned();
        let weights = fonts::library().weights(&name);
        let shown = weights.nearest(self.weight(which));
        let stops = weights.stops();
        let face = |weight| FontId::new(13.5, fonts::family(&name, weight));
        let text = fonts::weight_label(shown);
        let response = picker(ui, p, "Weight", &text, face(shown), 132.0, stops.len() > 1);
        let mut picked = None;
        Popup::menu(&response).show(|ui| {
            ui.set_width(response.rect.width() - 16.0);
            for &weight in &stops {
                let item =
                    widgets::check_item(ui, p, &fonts::weight_label(weight), face(weight), weight == shown);
                if item.clicked() {
                    picked = Some(weight);
                    ui.close();
                }
            }
        });
        let Some(weight) = picked.filter(|&w| w != self.weight(which)) else { return false };
        match which {
            Which::Table => self.table.weight = weight,
            Which::Editor => self.editor.weight = weight,
            Which::Interface | Which::Labels => {}
        }
        true
    }

    fn weight(&self, which: Which) -> u16 {
        match which {
            // The interface's text and labels are Regular; names and headings take SemiBold.
            Which::Interface | Which::Labels => 400,
            Which::Table => self.table.weight,
            Which::Editor => self.editor.weight,
        }
    }

    /// "Medium", or "450", as drawn.
    fn weight_word(&self, which: Which) -> String {
        fonts::weight_label(fonts::library().weights(self.font(which)).nearest(self.weight(which)))
    }

    fn font(&self, which: Which) -> &str {
        match which {
            Which::Interface => &self.interface.font,
            Which::Labels => &self.interface.labels,
            Which::Table => &self.table.font,
            Which::Editor => &self.editor.font,
        }
    }

    /// The Font row: a button showing the font in its own face, which opens
    /// the list, and for the data table and the editor the Weight menu.
    /// Returns whether a font or a weight was picked.
    fn font_row(&mut self, ui: &mut Ui, p: &Palette, label: &str, which: Which) -> bool {
        let current = self.font(which).to_owned();
        // The button shows the font in the weight picked.
        let weight = self.weight(which);
        let mut anchor = None;
        let mut weighed = false;
        row(ui, p, label, |ui| {
            let face = fonts::family(&current, fonts::library().weights(&current).nearest(weight));
            let response = picker(ui, p, label, &current, FontId::new(13.5, face), 260.0, true);
            let rect = response.rect;
            let opening =
                response.clicked() || (response.has_focus() && ui.input(|i| i.key_pressed(Key::ArrowDown)));
            if opening {
                self.list = match &self.list {
                    Some(list) if list.which == which => None,
                    _ => Some(FontList {
                        which,
                        search: String::new(),
                        active: shown_fonts(which, "").iter().position(|f| f.name == current).unwrap_or(0),
                        focus_search: true,
                        reveal: true,
                        offset: 0.0,
                    }),
                };
            }
            anchor = Some(rect);
            if matches!(which, Which::Table | Which::Editor) {
                weighed = self.weight_menu(ui, p, which);
            }
        });
        if fonts::library().is_available(&current) == Some(false) {
            let default = default_font(which);
            aside(ui, p, &format!("{current} isn't on this computer, so {default} is used instead."));
        }
        let open_here = self.list.as_ref().is_some_and(|l| l.which == which);
        let picked =
            anchor.filter(|_| open_here).and_then(|rect| self.font_list(ui.ctx(), p, rect, &current));
        let Some(name) = picked else { return weighed };
        match which {
            Which::Interface => self.interface.font = name,
            Which::Labels => self.interface.labels = name,
            Which::Table => self.table.font = name,
            Which::Editor => self.editor.font = name,
        }
        true
    }

    /// The open font list, under the Font button: a search box, then the
    /// bundled fonts and the installed ones, each name in its own face.
    /// Returns the font picked, if one was.
    fn font_list(&mut self, ctx: &egui::Context, p: &Palette, anchor: Rect, current: &str) -> Option<String> {
        let list = self.list.as_mut()?;
        let which = list.which;
        let default = default_font(which);
        let shown = shown_fonts(which, &list.search);
        let installed_ready = fonts::library().fonts(false).1.is_some();
        if !installed_ready {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        list.active = list.active.min(shown.len().saturating_sub(1));

        let (up, down, enter, escape) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if escape {
            self.list = None;
            return None;
        }
        if up || down {
            let last = shown.len().saturating_sub(1);
            list.active = if up { list.active.saturating_sub(1) } else { (list.active + 1).min(last) };
            list.reveal = true;
        }
        let mut chosen = (enter && !shown.is_empty()).then(|| shown[list.active].name.clone());

        // Group headings and fonts, every line one height, so only the lines
        // in view are drawn, and only their fonts are read.
        let lines = lines(&shown, installed_ready);
        let area = Area::new(Id::unique(("font-list", which)))
            .order(Order::Foreground)
            .fixed_pos(anchor.left_bottom() + vec2(0.0, 6.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border_strong))
                    .corner_radius(10)
                    .inner_margin(Margin::same(6))
                    .shadow(egui::Shadow { offset: [0, 10], blur: 28, spread: 0, color: p.shadow })
                    .show(ui, |ui| {
                        ui.set_width(300.0);
                        let search = widgets::input(
                            ui,
                            p,
                            &mut list.search,
                            InputOpts { hint: "Search fonts", mono: false, ..Default::default() },
                        );
                        ctx.accesskit_node_builder(search.id, |node| node.set_label("Search fonts"));
                        if std::mem::take(&mut list.focus_search) {
                            search.request_focus();
                        }
                        if search.changed() {
                            list.active = 0;
                            list.offset = 0.0;
                        }
                        ui.add_space(4.0);
                        // As tall as its lines, up to LIST_HEIGHT: egui gives the list only the
                        // room it had last frame, so it would stay as short as a search left it.
                        let height = (lines.len() as f32 * LINE).min(LIST_HEIGHT);
                        let mut scroll = ScrollArea::vertical()
                            .id_salt(("font-lines", which))
                            .max_height(LIST_HEIGHT)
                            .min_scrolled_height(height)
                            .auto_shrink([false, true]);
                        if std::mem::take(&mut list.reveal)
                            && let Some(index) = lines.iter().position(|l| *l == Line::Font(list.active))
                        {
                            let top = index as f32 * LINE;
                            list.offset = list.offset.min(top).max(top + LINE - LIST_HEIGHT);
                            scroll = scroll.vertical_scroll_offset(list.offset);
                        }
                        let output = scroll.show_rows(ui, LINE, lines.len(), |ui, range| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for line in &lines[range] {
                                match *line {
                                    Line::Heading(text) => {
                                        let (rect, _) = ui.allocate_exact_size(
                                            vec2(ui.available_width(), LINE),
                                            Sense::hover(),
                                        );
                                        ui.painter().text(
                                            pos2(rect.left() + 8.0, rect.bottom() - 6.0),
                                            egui::Align2::LEFT_BOTTOM,
                                            text.to_uppercase(),
                                            mono(10.0),
                                            p.faint,
                                        );
                                    }
                                    Line::Font(index) => {
                                        let font = &shown[index];
                                        let active = index == list.active;
                                        let response =
                                            font_line(ui, p, font, which, active, current, &default);
                                        let moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
                                        if response.hovered() && moved {
                                            list.active = index;
                                        }
                                        if response.clicked() {
                                            chosen = Some(font.name.clone());
                                        }
                                    }
                                    Line::Reading => note_line(ui, p, true, "Reading installed fonts…"),
                                    Line::Nothing => note_line(ui, p, false, "No font matches"),
                                }
                            }
                        });
                        list.offset = output.state.clamped_offset().y;
                    });
            });
        // A click anywhere else closes the list.
        let clicked_away = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !area.response.rect.contains(pos) && !anchor.contains(pos))
        });
        if chosen.is_some() || clicked_away {
            self.list = None;
        }
        chosen
    }
}

impl AiPane {
    /// Takes a finished key check: its models, and a model for a provider
    /// that had none picked.
    fn collect(&mut self, settings: &mut settings::Ai) {
        let Check::Running(provider, own, slot) = &self.check else { return };
        let (provider, own) = (*provider, *own);
        let Some(result) = slot.lock().expect("key check").take() else { return };
        self.check = Check::Done(result.as_ref().map(Vec::len).map_err(Clone::clone));
        if let Ok(models) = result {
            if own {
                // A name it no longer lists gives way; with no list, what was typed stays.
                let listed = settings
                    .endpoint_models
                    .get(&provider)
                    .is_some_and(|m| models.iter().any(|l| l.id == *m));
                if !listed && let Some(id) = provider::preferred(provider, &models) {
                    settings.endpoint_models.insert(provider, id);
                }
                self.listed_at.insert(provider, alphabetical(models));
                return;
            }
            if !settings.models.contains_key(&provider)
                && provider::default_model(provider).is_none()
                && let Some(id) = provider::preferred(provider, &models)
            {
                settings.models.insert(provider, id);
            }
            self.listed.insert(provider, alphabetical(models));
        }
    }

    /// What's typed for the provider's endpoint, starting from what's saved.
    fn endpoint_text(&mut self, settings: &settings::Ai) -> &mut String {
        self.endpoint_text
            .entry(settings.provider)
            .or_insert_with(|| settings.endpoints.get(&settings.provider).cloned().unwrap_or_default())
    }

    /// Whether the Endpoint row shows: always for Custom, which has no other
    /// address; for others once the link is clicked, or an address is saved.
    fn shows_endpoint(&self, settings: &settings::Ai) -> bool {
        let provider = settings.provider;
        provider.takes_endpoint()
            && (provider == Provider::Custom
                || self.endpoint_open.contains(&provider)
                || settings.endpoints.contains_key(&provider))
    }

    /// Whether the key and model below are the endpoint's, not the provider's.
    fn at_endpoint(&mut self, settings: &settings::Ai) -> bool {
        settings.provider == Provider::Custom
            || (self.shows_endpoint(settings) && !self.endpoint_text(settings).trim().is_empty())
    }

    fn endpoint_row(&mut self, ui: &mut Ui, p: &Palette, settings: &mut settings::Ai) {
        let provider = settings.provider;
        let focus = std::mem::take(&mut self.focus_endpoint);
        let text = self.endpoint_text(settings);
        let (mut changed, mut typing, mut back) = (false, false, false);
        row(ui, p, "Endpoint", |ui| {
            let edit = TextEdit::singleline(text)
                .font(mono(12.5))
                .margin(Margin::symmetric(10, 7))
                .desired_width(270.0)
                .hint_text(RichText::new(provider.address()).color(p.faint));
            let response = ui.add(edit);
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_label("Endpoint"));
            if focus {
                response.request_focus();
            }
            changed = response.changed();
            typing = response.has_focus();
            back = provider != Provider::Custom && widgets::link(ui, p, "Use default");
        });
        let address = Address::of(text);
        if back {
            text.clear();
            settings.endpoints.remove(&provider);
            self.endpoint_open.remove(&provider);
            self.listed_at.remove(&provider);
            self.check = Check::Idle;
            return;
        }
        if changed {
            match address {
                Address::Empty => {
                    settings.endpoints.remove(&provider);
                }
                Address::Fine | Address::NotEncrypted => {
                    settings.endpoints.insert(provider, text.trim().to_owned());
                }
                // What's saved stays, so a slip can't send anything to the provider's own address.
                Address::Refused(_) => {}
            }
            self.listed_at.remove(&provider);
            self.check = Check::Idle;
        }
        // Said on leaving the box, not under each keystroke of a half-typed address.
        if !typing {
            match address {
                Address::NotEncrypted => aside_in(
                    ui,
                    "Not encrypted: your key and schema could be read on the way there.",
                    p.accent,
                ),
                Address::Refused(why) => aside_in(ui, why, p.err),
                Address::Empty | Address::Fine => {}
            }
        }
    }

    fn key_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        service: &Arc<ai::Service>,
        provider: Provider,
        own: bool,
    ) {
        let mut error = None;
        let address =
            self.endpoint_text.get(&provider).filter(|text| own && Address::of(text).usable()).cloned();
        row(ui, p, "API key", |ui| {
            let edit = TextEdit::singleline(&mut self.key)
                .password(!self.show_key)
                .font(mono(12.5))
                .margin(Margin::symmetric(10, 7))
                .desired_width(270.0)
                .hint_text(
                    RichText::new(if own { Provider::Custom.key_hint() } else { provider.key_hint() })
                        .color(p.faint),
                );
            let response = ui.add(edit);
            ui.ctx().accesskit_node_builder(response.id, |node| node.set_label("API key"));
            if response.changed() {
                let saved = if own {
                    service.keys.set_for_endpoint(provider, &self.key)
                } else {
                    service.keys.set(provider, &self.key)
                };
                self.check = match saved {
                    Ok(()) => Check::Idle,
                    Err(e) => Check::Done(Err(e)),
                };
            }
            // Right against the box it belongs to.
            ui.add_space(2.0 - ui.spacing().item_spacing.x);
            let (icon, tip) =
                if self.show_key { (Icon::EyeOff, "Hide key") } else { (Icon::Eye, "Show key") };
            if widgets::icon_button(ui, p, icon, tip).on_hover_text(tip).clicked() {
                self.show_key = !self.show_key;
            }
            let checking = matches!(self.check, Check::Running(..));
            // An endpoint may need no key, so it's the address that it takes.
            let ready = if own { address.is_some() } else { !self.key.trim().is_empty() };
            let label = if own { "Check" } else { "Check key" };
            if widgets::button(ui, p, Kind::Outline, label, ready && !checking).clicked() {
                self.start_check(ui.ctx(), service, provider, address.as_deref(), own);
            }
            match &self.check {
                Check::Idle => {}
                Check::Running(..) => {
                    ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    ui.label(RichText::new("Checking…").font(sans(12.0)).color(p.muted));
                }
                Check::Done(Ok(_)) => {
                    let said = if own { "✓ Works" } else { "✓ Key works" };
                    ui.label(RichText::new(said).font(sans(12.0)).color(p.ok));
                }
                Check::Done(Err(e)) => {
                    let said = if own { "✕ Didn't work" } else { "✕ Refused" };
                    ui.label(RichText::new(said).font(sans(12.0)).color(p.err));
                    error = Some(e.clone());
                }
            }
        });
        if let Some(error) = error {
            aside_in(ui, &error, p.err);
        }
    }

    fn start_check(
        &mut self,
        ctx: &egui::Context,
        service: &Arc<ai::Service>,
        provider: Provider,
        address: Option<&str>,
        own: bool,
    ) {
        let slot = Arc::new(Mutex::new(None));
        let (api, out, ctx, key) =
            (service.api.through(provider, address), Arc::clone(&slot), ctx.clone(), self.key.clone());
        let viewport = ctx.viewport_id();
        self.runtime.spawn(async move {
            let result = api.models(provider, &key).await;
            *out.lock().expect("key check") = Some(result);
            ctx.request_repaint_of(viewport);
        });
        self.check = Check::Running(provider, own, slot);
    }

    /// The model drop-down: the known Claude models, or what the provider or
    /// its endpoint listed. An endpoint with no list has a box for the name.
    fn model_row(&mut self, ui: &mut Ui, p: &Palette, settings: &mut settings::Ai, own: bool) {
        let provider = settings.provider;
        let at_endpoint = own.then(|| self.listed_at.get(&provider).cloned()).flatten();
        let saved = settings.endpoint_models.get(&provider).filter(|_| own).cloned();
        let no_list = at_endpoint.as_ref().is_some_and(Vec::is_empty);
        if own && (no_list || (at_endpoint.is_none() && saved.is_some())) {
            let mut name = saved.unwrap_or_default();
            row(ui, p, "Model", |ui| {
                let edit = TextEdit::singleline(&mut name)
                    .font(sans(12.5))
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(240.0)
                    .hint_text(RichText::new("Type the model's name").color(p.faint));
                let response = ui.add(edit);
                ui.ctx().accesskit_node_builder(response.id, |node| node.set_label("Model"));
                if response.changed() {
                    if name.trim().is_empty() {
                        settings.endpoint_models.remove(&provider);
                    } else {
                        settings.endpoint_models.insert(provider, name.clone());
                    }
                }
                if no_list {
                    let note = "This endpoint doesn't list its models";
                    ui.add(egui::Label::new(RichText::new(note).font(sans(12.0)).color(p.muted)).wrap());
                }
            });
            return;
        }
        let models = match at_endpoint {
            Some(models) => models,
            None if own => Vec::new(),
            None => {
                self.listed.get(&provider).cloned().unwrap_or_else(|| alphabetical(provider::known(provider)))
            }
        };
        let current = if own { saved } else { settings.model() };
        let default = provider::default_model(provider).filter(|_| !own);
        let picks = if own { &mut settings.endpoint_models } else { &mut settings.models };
        row(ui, p, "Model", |ui| {
            if models.is_empty() {
                ui.add_enabled_ui(false, |ui| {
                    let empty = ComboBox::from_id_salt(("ai-model", provider))
                        .icon(widgets::dropdown_chevron(p.muted))
                        .selected_text(
                            RichText::new(if own {
                                "Check the endpoint first"
                            } else {
                                "Check your key first"
                            })
                            .font(sans(12.5)),
                        )
                        .width(240.0)
                        .show_ui(ui, |_| {});
                    ui.ctx().accesskit_node_builder(empty.response.id, |node| node.set_label("Model"));
                });
                if !own {
                    let note = format!("{} lists its models once the key works", provider.name());
                    ui.add(egui::Label::new(RichText::new(note).font(sans(12.0)).color(p.muted)).wrap());
                }
                return;
            }
            let picked = current.as_deref().and_then(|id| models.iter().find(|m| m.id == id));
            let shown = picked.map_or_else(|| current.clone().unwrap_or_default(), |m| m.name.clone());
            // A long list (OpenRouter's runs to hundreds) gets a filter on top.
            let long = models.len() > 20;
            let (filter, focus_filter) = (&mut self.model_filter, &mut self.focus_filter);
            let chosen = ComboBox::from_id_salt(("ai-model", provider))
                .icon(widgets::dropdown_chevron(p.muted))
                .selected_text(RichText::new(shown).font(sans(12.5)))
                .width(240.0)
                .height(320.0)
                // Typing in the filter mustn't close the list.
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    if long {
                        let field = ui.add(
                            TextEdit::singleline(filter)
                                .font(sans(12.5))
                                .desired_width(f32::INFINITY)
                                .hint_text(RichText::new("Filter models").color(p.faint)),
                        );
                        ui.ctx().accesskit_node_builder(field.id, |node| node.set_label("Filter models"));
                        if std::mem::take(focus_filter) {
                            field.request_focus();
                        }
                    }
                    let words = filter.to_lowercase();
                    let matches = |m: &&Model| {
                        !long
                            || words
                                .split_whitespace()
                                .all(|w| m.name.to_lowercase().contains(w) || m.id.to_lowercase().contains(w))
                    };
                    for model in models.iter().filter(matches) {
                        let mut text = model.name.clone();
                        if default.as_deref() == Some(model.id.as_str()) {
                            text.push_str("  (default)");
                        }
                        let selected = current.as_deref() == Some(model.id.as_str());
                        if ui.selectable_label(selected, RichText::new(text).font(sans(12.5))).clicked() {
                            picks.insert(provider, model.id.clone());
                            filter.clear();
                            ui.close();
                        }
                    }
                });
            if chosen.response.clicked() {
                self.focus_filter = true;
            }
            ui.ctx().accesskit_node_builder(chosen.response.id, |node| node.set_label("Model"));
            // Wraps, rather than running past the window at its smallest.
            if let Some(Model { price: Some(price), .. }) = picked {
                ui.add(egui::Label::new(RichText::new(price).font(sans(12.0)).color(p.muted)).wrap());
            }
        });
    }
}

/// The model list's order, by the names it shows. Only for showing: which
/// model a provider starts on goes by its own order, strongest first.
fn alphabetical(mut models: Vec<Model>) -> Vec<Model> {
    models.sort_by_cached_key(|m| m.name.to_lowercase());
    models
}

fn default_font(which: Which) -> String {
    match which {
        Which::Interface => InterfaceText::default().font,
        Which::Labels => InterfaceText::default().labels,
        Which::Table => TableText::default().font,
        Which::Editor => EditorText::default().font,
    }
}

/// A line of the font list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Heading(&'static str),
    /// An index into the fonts shown.
    Font(usize),
    Reading,
    Nothing,
}

/// The fonts a list shows for `search`: bundled first, then installed.
fn shown_fonts(which: Which, search: &str) -> Vec<FontEntry> {
    let (bundled, installed) = fonts::library().fonts(which.mono_only());
    let query = search.trim().to_lowercase();
    bundled
        .into_iter()
        .chain(installed.into_iter().flatten())
        .filter(|f| query.is_empty() || f.name.to_lowercase().contains(&query))
        .collect()
}

fn lines(shown: &[FontEntry], installed_ready: bool) -> Vec<Line> {
    let mut lines = Vec::new();
    let bundled = shown.iter().take_while(|f| f.bundled).count();
    if bundled > 0 {
        lines.push(Line::Heading("Bundled with OttoSQL"));
        lines.extend((0..bundled).map(Line::Font));
    }
    if !installed_ready {
        lines.push(Line::Heading("Installed on this computer"));
        lines.push(Line::Reading);
    } else if shown.len() > bundled {
        lines.push(Line::Heading("Installed on this computer"));
        lines.extend((bundled..shown.len()).map(Line::Font));
    }
    if shown.is_empty() && installed_ready {
        lines.push(Line::Nothing);
    }
    lines
}

/// One font in the list: its name in its own face, and tags.
fn font_line(
    ui: &mut Ui,
    p: &Palette,
    font: &FontEntry,
    which: Which,
    active: bool,
    current: &str,
    default: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::click());
    let selected = font.name == current;
    response.widget_info(|| WidgetInfo::selected(egui::Role::ListBoxOption, true, selected, &font.name));
    if active {
        ui.painter().rect_filled(rect, 6, p.hov);
    }
    let mut right = rect.right() - 8.0;
    let mut tags = Vec::new();
    if !which.mono_only() && font.mono {
        tags.push("MONO");
    }
    if font.name == default {
        tags.push("DEFAULT");
    }
    for tag in tags {
        let galley = ui.painter().layout_no_wrap(tag.to_owned(), semibold(9.0), p.faint);
        let pill = Rect::from_min_max(
            pos2(right - galley.size().x - 12.0, rect.center().y - 8.0),
            pos2(right, rect.center().y + 8.0),
        );
        ui.painter().rect_stroke(pill, 8, Stroke::new(1.0, p.border), StrokeKind::Inside);
        ui.painter().galley(pill.center() - galley.size() / 2.0, galley, p.faint);
        right = pill.left() - 6.0;
    }
    let color = if selected { p.accent } else { p.fg };
    let name = widgets::one_line(
        ui,
        &font.name,
        FontId::new(14.0, fonts::family(&font.name, 400)),
        color,
        right - rect.left() - 16.0,
    );
    ui.painter().galley(pos2(rect.left() + 8.0, rect.center().y - name.size().y / 2.0), name, color);
    response
}

/// A line of the font list that isn't a font: still reading, or no match.
fn note_line(ui: &mut Ui, p: &Palette, busy: bool, text: &str) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), LINE),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add_space(8.0);
            if busy {
                ui.add(egui::Spinner::new().size(11.0).color(p.accent));
            }
            ui.label(RichText::new(text).font(sans(12.5)).color(p.faint));
        },
    );
}

fn heading(ui: &mut Ui, p: &Palette, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).font(semibold(15.0)).color(p.fg));
    ui.add_space(2.0);
    ui.label(RichText::new(subtitle).font(sans(12.5)).color(p.muted));
    ui.add_space(16.0);
}

/// A setting: its label in a fixed column, then its control.
fn row(ui: &mut Ui, p: &Palette, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(vec2(LABEL_WIDTH, 32.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(LABEL_WIDTH);
            ui.label(RichText::new(label).font(semibold(12.5)).color(p.fg));
        });
        ui.spacing_mut().item_spacing.x = 8.0;
        add(ui);
    });
    ui.add_space(10.0);
}

/// The same, its label beside the top of a control taller than a line.
fn row_top(ui: &mut Ui, p: &Palette, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(LABEL_WIDTH, 28.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(LABEL_WIDTH);
            ui.label(RichText::new(label).font(semibold(12.5)).color(p.fg));
        });
        ui.spacing_mut().item_spacing.x = 8.0;
        add(ui);
    });
    ui.add_space(10.0);
}

/// The Font and Weight buttons: `text` in `font`, and a chevron, opening a
/// list. `label` is its accessible name.
fn picker(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    text: &str,
    font: FontId,
    width: f32,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, 32.0), sense);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(egui::Role::ComboBox, enabled, label);
        info.current_text_value = Some(text.to_owned());
        info
    });
    let fill = if enabled && response.hovered() { p.hov } else { p.surface };
    ui.painter().rect(rect, 8, fill, Stroke::new(1.0, p.border_strong), StrokeKind::Inside);
    let (color, chevron) = if enabled { (p.fg, p.muted) } else { (p.faint, p.faint) };
    let galley = widgets::one_line(ui, text, font, color, rect.width() - 40.0);
    ui.painter().galley(pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0), galley, color);
    widgets::paint_chevron(ui.painter(), pos2(rect.right() - 16.0, rect.center().y), chevron);
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), 8, Stroke::new(1.5, p.accent), StrokeKind::Outside);
    }
    response
}

/// A note under a setting, lined up with the controls.
fn aside(ui: &mut Ui, p: &Palette, text: &str) {
    aside_in(ui, text, p.muted);
}

/// The same in a color of its own: a warning, or what went wrong.
fn aside_in(ui: &mut Ui, text: &str, color: egui::Color32) {
    // Close under the row above.
    ui.add_space(-8.0);
    ui.horizontal(|ui| {
        ui.add_space(LABEL_WIDTH + ui.spacing().item_spacing.x);
        // Wraps, rather than running past the window at a large interface size.
        ui.add(egui::Label::new(RichText::new(text).font(sans(12.0)).color(color)).wrap());
    });
    ui.add_space(10.0);
}

/// What a lock is called here: This computer, or the credential store by its name.
fn lock_name(place: KeyPlace) -> &'static str {
    match place {
        KeyPlace::Computer | KeyPlace::Machine => "This computer",
        KeyPlace::CredentialStore => vault::store_name(),
    }
}

/// The same, as said mid-sentence: "locked to your Keychain".
fn lock_phrase(place: KeyPlace) -> &'static str {
    match place {
        KeyPlace::Computer | KeyPlace::Machine => "this computer",
        KeyPlace::CredentialStore if cfg!(target_os = "macos") => "your Keychain",
        KeyPlace::CredentialStore if cfg!(windows) => "Credential Manager",
        KeyPlace::CredentialStore => "your keyring",
    }
}

/// "1 run", "24,108 runs".
fn runs_of(n: u64) -> String {
    if n == 1 { "1 run".to_owned() } else { format!("{} runs", grid::thousands(n)) }
}

/// "1 password", "9 passwords".
fn count_of(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

fn faint(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(mono(11.0)).color(p.faint));
}

/// A small data window in the interface's fonts and size: its top bar, the
/// tables list, a tab with the Data | Structure switch over the grid, and the
/// status bar. The grid's values keep the data table's font and size.
fn interface_preview(ui: &mut Ui, p: &Palette, grid_state: &mut GridState) {
    const SIDE: f32 = 170.0;
    let rows = 4.0;
    let body = 34.0 + 36.0 + grid::HEADER_HEIGHT + rows * fonts::look(ui.ctx()).row_height + 2.0;
    preview_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        // The top bar: the database's mark, the connection's name and its tag.
        ui.horizontal(|ui| {
            ui.set_height(38.0);
            ui.add_space(12.0);
            let (mark, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
            widgets::driver_icon(Driver::Sqlite).paint(ui.painter(), mark.center(), p.muted);
            ui.add_space(8.0);
            ui.label(RichText::new("sample").font(semibold(13.5)).color(p.fg));
            ui.add_space(8.0);
            widgets::chip(ui, p, Environment::Local.label(), true, p.env(Environment::Local));
        });
        let line = |ui: &mut Ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(rect, 0, p.border);
        };
        line(ui);
        ui.horizontal_top(|ui| {
            // The tables list.
            let (side, _) = ui.allocate_exact_size(vec2(SIDE, body), Sense::hover());
            let painter = ui.painter_at(side);
            painter.rect_filled(side, 0, p.panel);
            let mut y = side.top() + 12.0;
            let caps = |painter: &egui::Painter, y: f32, text: &str| {
                painter.text(pos2(side.left() + 12.0, y), egui::Align2::LEFT_TOP, text, mono(10.0), p.faint);
            };
            caps(&painter, y, "TABLES · 3");
            y += 20.0;
            for (i, (name, count)) in
                [("customers", "500.0k"), ("documents", "12.4k"), ("plans", "3")].iter().enumerate()
            {
                let rect = Rect::from_min_size(pos2(side.left(), y), vec2(SIDE, 26.0));
                if i == 0 {
                    painter.rect_filled(rect, 0, p.hov);
                    painter.rect_filled(Rect::from_min_size(rect.min, vec2(2.0, rect.height())), 0, p.accent);
                }
                let font = if i == 0 { semibold(13.5) } else { sans(13.5) };
                painter.text(
                    pos2(rect.left() + 18.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    name,
                    font,
                    p.fg,
                );
                painter.text(
                    pos2(rect.right() - 10.0, rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    count,
                    mono(10.5),
                    p.faint,
                );
                y += 26.0;
            }
            caps(&painter, y + 8.0, "VIEWS · 1");
            painter.text(
                pos2(side.left() + 18.0, y + 41.0),
                egui::Align2::LEFT_CENTER,
                "scale_customers",
                sans(13.5),
                p.fg,
            );
            // The tab, its switch, and the grid.
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                let (tabs, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                ui.painter().rect_filled(tabs, 0, p.panel);
                let label = ui.painter().layout_no_wrap("customers".into(), sans(12.5), p.fg);
                let tab = Rect::from_min_size(tabs.min, vec2(label.size().x + 32.0, tabs.height()));
                ui.painter().rect_filled(tab, 0, p.surface);
                ui.painter().rect_filled(
                    Rect::from_min_max(pos2(tab.left(), tab.bottom() - 2.0), tab.max),
                    0,
                    p.accent,
                );
                ui.painter().galley(
                    pos2(tab.left() + 16.0, tab.center().y - label.size().y / 2.0),
                    label,
                    p.fg,
                );
                ui.horizontal(|ui| {
                    ui.set_height(36.0);
                    ui.add_space(10.0);
                    let mut view = 0;
                    let options = [(0, Some(Icon::Table), "Data"), (1, Some(Icon::List), "Structure")];
                    widgets::segmented_icons(ui, p, &mut view, &options, p.kind_table);
                    ui.add_space(12.0);
                    ui.label(RichText::new("table · 500,000 rows").font(sans(12.0)).color(p.muted));
                });
                let height = ui
                    .available_height()
                    .min(grid::HEADER_HEIGHT + rows * fonts::look(ui.ctx()).row_height + 2.0);
                ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
                    let mut source = Preview::new();
                    grid::show(ui, p, "Interface preview", &preview_columns(), grid_state, &mut source);
                });
            });
        });
        line(ui);
        // The status bar.
        let (status, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
        ui.painter().rect_filled(status, 0, p.panel);
        let text = "customers · 500,000 rows · rows 1–20 · first page 25 ms";
        ui.painter().text(
            pos2(status.left() + 12.0, status.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            sans(11.5),
            p.muted,
        );
    });
}

fn preview_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(8)
        .inner_margin(Margin::same(1))
}

/// Restore defaults on the left, a summary on the right; returns whether
/// Restore defaults was clicked.
fn footer(ui: &mut Ui, p: &Palette, summary: &str) -> bool {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        let restore = widgets::button(ui, p, Kind::Ghost, "Restore defaults", true).clicked();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| faint(ui, p, summary));
        restore
    })
    .inner
}

fn preview_columns() -> Vec<ColumnSpec> {
    [
        ("id", "integer", true),
        ("signed_up", "date", false),
        ("mrr", "numeric", true),
        ("email", "text", false),
        ("name", "text", false),
        ("plan", "text", false),
        ("country", "text", false),
    ]
    .into_iter()
    .map(|(name, type_name, numeric)| ColumnSpec {
        name: name.into(),
        type_name: type_name.into(),
        numeric,
        temporal: crate::db::browse::is_temporal(type_name),
    })
    .collect()
}

/// Sample rows for the preview, with two staged edits and a NULL.
struct Preview {
    rows: Vec<Row>,
}

impl Preview {
    fn new() -> Self {
        let rows = [
            ["1", "2019-02-07", "79.19", "grace.lovelace1@mail.dev", "Grace Lovelace", "starter", "US"],
            ["2", "2019-03-16", "158.38", "alan.lovelace2@corp.io", "Alan Lovelace", "starter", "DE"],
            [
                "3",
                "2019-04-22",
                "237.57",
                "katherine.lovelace3@post.org",
                "Katherine Lovelace",
                "starter",
                "BR",
            ],
            ["4", "2019-05-29", "316.76", "linus.lovelace4@example.com", "Linus Lovelace", "starter", "JP"],
            ["5", "2019-07-05", "395.95", "barbara.lovelace5@mail.dev", "Barbara Lovelace", "growth", ""],
            ["6", "2019-08-11", "1475.14", "edsger.lovelace6@corp.io", "Edsger Lovelace", "growth", "GB"],
        ]
        .into_iter()
        .map(|values| values.into_iter().map(|v| (!v.is_empty()).then(|| v.into())).collect())
        .collect();
        Self { rows }
    }
}

impl GridSource for Preview {
    fn row_count(&self) -> u64 {
        self.rows.len() as u64
    }

    fn visible(&mut self, _: std::ops::Range<u64>) {}

    fn row(&self, index: u64) -> RowState<'_> {
        self.rows.get(index as usize).map_or(RowState::Missing, |row| RowState::Ready(row))
    }

    fn staged(&self, row: u64, col: usize) -> Option<Option<&str>> {
        match (row, col) {
            (3, 3) => Some(Some("ada@lovelace.dev")),
            (4, 5) => Some(Some("scale")),
            _ => None,
        }
    }

    fn edit_blocker(&self, _: u64, _: usize) -> Option<String> {
        Some("This is a preview.".into())
    }

    fn stage(&mut self, _: u64, _: usize, _: Option<String>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_opens_at_its_last_size_but_never_smaller_than_its_first() {
        let mut settings = Settings::in_memory();
        assert_eq!(SettingsWindow::size_for(&settings), vec2(820.0, 600.0));
        settings.settings_window = Some([900.0, 780.0]);
        assert_eq!(SettingsWindow::size_for(&settings), vec2(900.0, 780.0));
        settings.settings_window = Some([500.0, 820.0]);
        assert_eq!(SettingsWindow::size_for(&settings), vec2(820.0, 820.0));
    }
}
