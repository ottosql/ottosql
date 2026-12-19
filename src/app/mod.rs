//! The app shell. Every window shows Connections or one connection's
//! workspace (design/one-window.html, decided 2026-11-13). Connections is
//! the saved-connection library and one form that reshapes itself per driver,
//! in a column down the middle of the window, over a status bar. The app
//! opens on one window showing it; connecting turns that window into the
//! connection's workspace (see [`windows`]), and disconnecting turns it back.
//! The windows open when it last quit open again at launch (WIN-8).

mod form;
pub mod menu;
mod settings;
mod sidebar;
mod windows;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use egui::{
    Align, Align2, CentralPanel, Color32, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modal, Modifiers,
    Panel, Pos2, Rect, RichText, Role, Sense, Stroke, Ui, UiBuilder, Vec2, ViewportBuilder, ViewportClass,
    ViewportCommand, ViewportId, WidgetInfo, pos2, vec2,
};
use uuid::Uuid;

use crate::db::{self, Failure, HostKey, Probe, Session};
use crate::last_session::{LastSession, Saved, SavedWindow};
use crate::library::Library;
use crate::menu::{self as menus, Command, MenuState};
use crate::model::{self, ConnectionConfig, Draft, Driver, Environment, Field};
use crate::secrets::SecretStore;
use crate::settings::{self as app_settings, Settings, ThemeChoice};
use crate::theme::{Palette, sans, semibold};
use crate::widgets::{self, Kind, enter_key, shortcut_label};
use crate::workspace::{CLOSE, GridStats, NEW_CONNECTION, NEW_WINDOW, SETTINGS, Workspace};
use settings::SettingsWindow;
use windows::{DataWindow, Request};

pub(crate) const FIND: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
pub(crate) const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const FLASH_SECS: f64 = 4.0;
/// How wide Connections' list and form are at most, in the middle of a wider
/// window (decided 2026-11-13).
const COLUMN: f32 = 940.0;
/// How long the open windows stay as they are before they're saved: while
/// one is dragged, they're saved once a second at most.
const SAVE_AFTER: Duration = Duration::from_secs(1);

/// The app icon (assets/icon, built by scripts/make-icons.sh), decoded once.
/// On macOS eframe also shows it in the Dock.
pub fn app_icon() -> Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let png = include_bytes!("../../assets/icon/png/ottosql-512.png");
        Arc::new(eframe::icon_data::from_png_bytes(png).expect("the bundled app icon is a PNG"))
    })
    .clone()
}

/// Window settings shared by every window. On macOS the content runs under a
/// transparent title bar, with our own strip.
pub fn window_builder(title: &str) -> ViewportBuilder {
    let builder = ViewportBuilder::default().with_title(title).with_app_id("ottosql").with_icon(app_icon());
    if cfg!(target_os = "macos") {
        builder.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false)
    } else {
        builder
    }
}

/// A window of the app, showing Connections or a workspace: the same builder
/// either way, so turning from one to the other leaves it where it is.
/// `position` and `size` are where it opened and how big.
pub fn app_window(title: &str, position: Option<Pos2>, size: Option<Vec2>) -> ViewportBuilder {
    let builder = window_builder(title)
        .with_inner_size(size.unwrap_or(vec2(1200.0, 800.0)))
        .with_min_inner_size([760.0, 480.0]);
    match position {
        Some(position) => builder.with_position(position),
        None => builder,
    }
}

/// The window the app opens with, on Connections: where the first window
/// it reopens was, if it reopens any (WIN-8).
pub fn first_window(position: Option<Pos2>, size: Option<Vec2>) -> ViewportBuilder {
    // The name in macOS's menu bar can come from the title this window starts with,
    // the program file or the bundle, and which isn't clear: titled Connections from
    // the start, the menu bar says Connections. So all of them say the app's name, and
    // `ConnectApp::ui` gives this window its own title on the first frame.
    app_window(if cfg!(target_os = "macos") { crate::APP_NAME } else { "Connections" }, position, size)
}

/// The Settings window, `size` points big: like the Connections window, a
/// close button and no minimize or maximize (decided 2026-10-25). It can be
/// made bigger than its first size, not smaller.
pub fn settings_window(size: Vec2) -> ViewportBuilder {
    window_builder("Settings")
        .with_inner_size(size)
        .with_min_inner_size(settings::SIZE)
        .with_resizable(true)
        .with_titlebar_buttons_shown(false)
        .with_minimize_button(false)
        .with_maximize_button(false)
}

/// The logo's AI spark, faint, in the bands either side of Connections'
/// column: at the top left and at the bottom right, each cut off by the
/// window's edges (design/connections-bands.html, D, picked 2026-11-13; the
/// drum was at the top left at first). In the band's colour tinted towards
/// the accent; nothing once a band is too narrow to hold it.
fn watermark(painter: &egui::Painter, p: &Palette, rest: Rect, column: Rect) {
    let band = column.left() - rest.left();
    if band < 120.0 {
        return;
    }
    let size = 0.7 * (band * 2.2).max(420.0);
    let color = p.bg.lerp_to_gamma(p.accent, 0.08);
    // Two fifths of each past the window's edges.
    let top_left = rest.min - vec2(0.4, 0.38) * size;
    let bottom_right = rest.max + vec2(0.4, 0.38) * size - vec2(size, size);
    let left = Rect::from_min_max(rest.min, pos2(column.left(), rest.bottom()));
    let right = Rect::from_min_max(pos2(column.right(), rest.top()), rest.max);
    painter.with_clip_rect(left).add(spark(top_left, size, color));
    painter.with_clip_rect(right).add(spark(bottom_right, size, color));
}

/// The spark from assets/icon/ottosql.svg, its box there (x 620 to 864,
/// y 330 to 574) placed at `origin` and `size` points across.
fn spark(origin: Pos2, size: f32, color: Color32) -> egui::Shape {
    let k = size / 244.0;
    let middle = vec2(742.0, 452.0);
    let at = |p: Vec2| origin + (middle + p - vec2(620.0, 330.0)) * k;
    // A fan from its middle: it's a star, so every point can see it.
    let outline = spark_outline();
    let mut mesh = egui::epaint::Mesh::default();
    mesh.colored_vertex(at(Vec2::ZERO), color);
    for &p in &outline {
        mesh.colored_vertex(at(p), color);
    }
    let n = outline.len() as u32;
    for i in 1..=n {
        mesh.add_triangle(0, i, i % n + 1);
    }
    egui::Shape::mesh(mesh)
}

/// The spark's outline around its middle, as in assets/icon/ottosql.svg: four
/// tips 112 out, and between each two an inner corner, rounded off from 30%
/// of the way along both its sides (design/spark-corners.html, C, picked
/// 2026-12-13).
fn spark_outline() -> Vec<Vec2> {
    const ROUNDED: f32 = 0.3;
    const STEPS: usize = 16;
    let tips = [vec2(0.0, -112.0), vec2(112.0, 0.0), vec2(0.0, 112.0), vec2(-112.0, 0.0)];
    let corners = [vec2(25.3, -25.3), vec2(25.3, 25.3), vec2(-25.3, 25.3), vec2(-25.3, -25.3)];
    let mut outline = Vec::with_capacity(4 * (STEPS + 2));
    for (i, (&tip, &corner)) in tips.iter().zip(&corners).enumerate() {
        let next = tips[(i + 1) % 4];
        let (from, to) = (corner + (tip - corner) * ROUNDED, corner + (next - corner) * ROUNDED);
        outline.push(tip);
        // A curve from one side to the other, the corner pulling it in.
        for step in 0..=STEPS {
            let t = step as f32 / STEPS as f32;
            outline.push(from * (1.0 - t) * (1.0 - t) + corner * (2.0 * t * (1.0 - t)) + to * (t * t));
        }
    }
    outline
}

/// The close button's colours, as macOS draws its own.
const CLOSE_RED: Color32 = Color32::from_rgb(0xFF, 0x5F, 0x57);
const CLOSE_EDGE: Color32 = Color32::from_rgb(0xE0, 0x44, 0x3E);
const CLOSE_MARK: Color32 = Color32::from_rgb(0x4D, 0x00, 0x00);

/// The strip under the macOS traffic lights: the window's title, and a
/// handle to drag the window by (double-click to zoom). With `closable`,
/// for the Settings window, the traffic lights are ours: a lone close button
/// at the left end, and no zoom. Returns whether it was clicked.
fn title_bar(ui: &mut Ui, p: &Palette, title: &str, closable: bool) -> bool {
    Panel::top("titlebar")
        .exact_size(28.0)
        .resizable(false)
        .frame(Frame::new().fill(p.panel))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            let drag = ui.interact(rect, ui.scope_id().with("titlebar-drag"), Sense::click_and_drag());
            if drag.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            if drag.double_clicked() && !closable {
                let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, title, sans(12.5), p.muted);
            if !closable {
                return false;
            }
            let center = pos2(rect.left() + 16.0, rect.center().y);
            let close = ui.interact(
                Rect::from_center_size(center, vec2(18.0, 18.0)),
                ui.scope_id().with("close"),
                Sense::click(),
            );
            close.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Close window"));
            // Grey while the window is in the background, as macOS draws it.
            let focused = ui.input(|i| i.viewport().focused).unwrap_or(true);
            let (fill, edge) = if focused || close.hovered() {
                (CLOSE_RED, CLOSE_EDGE)
            } else {
                (p.border, p.border_strong)
            };
            ui.painter().circle(center, 6.0, fill, Stroke::new(0.5, edge));
            if close.hovered() {
                let mark = Stroke::new(1.2, CLOSE_MARK);
                for (a, b) in [(vec2(-2.5, -2.5), vec2(2.5, 2.5)), (vec2(-2.5, 2.5), vec2(2.5, -2.5))] {
                    ui.painter().line_segment([center + a, center + b], mark);
                }
            }
            close.clicked()
        })
        .inner
}

/// Live state of a saved connection. No entry means idle; connected means at
/// least one data window is open on it.
enum Link {
    Connecting,
    Connected(Probe),
    Failed(Failure),
}

/// The line above the form's buttons: the last test or connect outcome.
struct Banner {
    ok: bool,
    title: String,
    hint: Option<String>,
    /// An SSH server's key to trust, and whether that then connects or only tests.
    trust: Option<(HostKey, bool)>,
}

impl Banner {
    fn failure(f: &Failure, connecting: bool) -> Self {
        let trust = f.host_key.clone().map(|key| (key, connecting));
        Self { ok: false, title: f.message.clone(), hint: f.hint.clone(), trust }
    }
}

enum Msg {
    Tested {
        req: u64,
        outcome: Result<Probe, Failure>,
    },
    Opened {
        id: Uuid,
        outcome: Result<(Session, Probe), Failure>,
        /// The window that asked: one showing Connections, or a workspace
        /// wanting another window on its connection.
        asker: Option<ViewportId>,
        /// Whether the asker, showing Connections, turns into the workspace.
        fill: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Saved(Uuid),
    New,
}

#[derive(Clone, Copy)]
enum Dialog {
    Unsaved(Target),
    Delete(Uuid),
    /// Disconnecting would close windows holding staged edits.
    Disconnect(Uuid),
}

enum PasswordSource {
    Typed(String),
    Stored(Uuid),
    None,
}

/// What a window showing Connections keeps of its own: the connection
/// picked and the form, its last outcome, the search, a question it's
/// asking, a message in its status bar, and keys from the menu bar.
#[derive(Default)]
struct View {
    /// The saved connection the form edits; `None` while it holds a new one.
    selected: Option<Uuid>,
    draft: Draft,
    /// The draft as last saved (or as first opened), for unsaved-change checks.
    baseline: Draft,
    invalid: Option<Field>,
    banner: Option<Banner>,
    /// Request id of the test in flight, so a late answer for a draft the
    /// user has since left is dropped.
    testing: Option<u64>,
    dialog: Option<Dialog>,
    search: String,
    focus_search: bool,
    /// A short-lived message in the status bar, with the time it first showed.
    flash: Option<(String, Option<f64>)>,
    /// Key presses from the menu bar, for this window's next pass.
    keys: Vec<egui::Event>,
}

/// A window showing Connections, besides the first: the app draws it in its
/// own pass, with its `View`.
#[derive(Clone, Copy)]
struct LibraryWindow {
    viewport: ViewportId,
    position: Option<Pos2>,
    size: Option<Vec2>,
}

pub struct ConnectApp {
    library: Library,
    secrets: Arc<dyn SecretStore>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// The Connections state of the window being drawn or served (`with_view`).
    view: View,
    /// That window, while its state is in `view`.
    view_id: Option<ViewportId>,
    /// Every other window showing Connections, by window.
    views: HashMap<ViewportId, View>,
    next_req: u64,
    links: HashMap<Uuid, Link>,
    /// Windows showing a workspace, the first window among them while it does.
    windows: Vec<DataWindow>,
    windows_opened: u64,
    /// The windows showing Connections besides the first.
    library_windows: Vec<LibraryWindow>,
    /// Windows that turned into a workspace this pass (see `ui`).
    switched: Vec<ViewportId>,
    /// False once the first window has closed with others still open: eframe
    /// would end the app with it, so it's hidden instead.
    root_visible: bool,
    /// The last window closed, so the first may close for good.
    quitting: bool,
    settings: Settings,
    settings_window: Option<SettingsWindow>,
    menu: Option<menu::MenuBar>,
    /// Quit (Exit off macOS) was chosen: the windows with staged edits are
    /// asked in turn whether to drop them, before any window closes.
    exiting: bool,
    /// Those whose staged edits may be dropped, so far.
    let_go: HashSet<ViewportId>,
    /// Whether the first window has had its own title yet (`first_window`).
    titled: bool,
    /// Where the open windows are saved, for the next launch to reopen (WIN-8).
    last_session: LastSession,
    /// The windows to reopen, on the first tick.
    reopen: Option<Saved>,
    /// Windows reopened on Connections, waiting to connect: once one does,
    /// it's on the database and schema it was. In the order they were saved.
    restoring: Vec<(ViewportId, SavedWindow)>,
    /// The windows open as of the last tick.
    open_now: Saved,
    /// Since when they've differed from what's saved.
    changed_since: Option<Instant>,
    /// Windows that couldn't be saved, so they aren't tried again until they change.
    unsaved: Option<Saved>,
    /// The window last in front.
    front: Option<ViewportId>,
    /// A reopened window to bring to the front, after the pass that opened
    /// the others: the last window opened is in front otherwise.
    raise: Option<(ViewportId, u64)>,
    /// For reading where the windows are as the app ends, outside a pass.
    ctx: Option<egui::Context>,
    /// Last, so it outlives everything above when the app is dropped: fields
    /// drop in order, and data windows return connections through it.
    runtime: tokio::runtime::Runtime,
}

impl ConnectApp {
    pub fn new(library: Library, warning: Option<String>, secrets: Arc<dyn SecretStore>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ottosql-io")
            .enable_all()
            .build()
            .expect("failed to start the I/O runtime");
        let (tx, rx) = channel();
        let selected = library.connections().first().map(|c| c.id);
        let draft = library.connections().first().map(Draft::from_config).unwrap_or_default();
        let first = View {
            selected,
            baseline: draft.clone(),
            draft,
            banner: warning.map(|w| Banner {
                ok: false,
                title: "The connection library needs attention".into(),
                hint: Some(w),
                trust: None,
            }),
            ..View::default()
        };
        Self {
            library,
            secrets,
            runtime,
            tx,
            rx,
            view: View::default(),
            view_id: None,
            views: HashMap::from([(ViewportId::ROOT, first)]),
            next_req: 0,
            links: HashMap::new(),
            windows: Vec::new(),
            windows_opened: 0,
            library_windows: Vec::new(),
            switched: Vec::new(),
            root_visible: true,
            quitting: false,
            settings: Settings::in_memory(),
            settings_window: None,
            menu: None,
            exiting: false,
            let_go: HashSet::new(),
            titled: false,
            last_session: LastSession::in_memory(),
            reopen: None,
            restoring: Vec::new(),
            open_now: Saved::default(),
            changed_since: None,
            unsaved: None,
            front: None,
            raise: None,
            ctx: None,
        }
    }

    /// The first launch's sample isn't there: says so where the form's answers
    /// show, under its own heading (design/sample-failed-heading.html, B). A
    /// problem already shown keeps its heading, and the sample's line joins it.
    pub fn with_sample_failure(mut self, failure: crate::sample::ShopFailure) -> Self {
        let line = format!("{}. OttoSQL tries again at the next launch.", failure.reason);
        if let Some(view) = self.views.get_mut(&ViewportId::ROOT) {
            match &mut view.banner {
                Some(banner) => {
                    let joined = format!("{}: {line}", failure.heading);
                    banner.hint = Some(match banner.hint.take() {
                        Some(hint) => format!("{hint}\n{joined}"),
                        None => joined,
                    });
                }
                None => {
                    view.banner = Some(Banner {
                        ok: false,
                        title: failure.heading.into(),
                        hint: Some(line),
                        trust: None,
                    })
                }
            }
        }
        self
    }

    /// Settings loaded from disk, saved back when they change. Without
    /// this, they live in memory.
    pub fn with_settings(mut self, settings: Settings) -> Self {
        self.settings = settings;
        self
    }

    /// Where the open windows are saved as they change, and the windows to
    /// reopen at launch, which `first_window` has placed the first of. Without
    /// this, nothing is saved or reopened.
    pub fn with_last_session(mut self, last_session: LastSession, reopen: Saved) -> Self {
        self.last_session = last_session;
        self.reopen = Some(reopen);
        self
    }

    /// The menu bar whose items this app answers.
    pub fn with_menu(mut self, menu: menu::MenuBar) -> Self {
        self.menu = Some(menu);
        self
    }

    pub fn theme(&self) -> ThemeChoice {
        self.settings.theme
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn settings_open(&self) -> bool {
        self.settings_window.is_some()
    }

    /// How many windows show a workspace.
    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    /// How many windows show Connections.
    pub fn connections_windows(&self) -> usize {
        self.views.len() + usize::from(self.view_id.is_some())
    }

    /// The windows showing a workspace, oldest first; the first window is `ViewportId::ROOT`.
    pub fn workspace_viewports(&self) -> Vec<ViewportId> {
        self.windows.iter().map(|w| w.viewport).collect()
    }

    /// The schema each workspace window's list shows, oldest first.
    pub fn window_schemas(&self) -> Vec<Option<String>> {
        let schema = |w: &DataWindow| {
            w.state.lock().expect("window state").workspace.picked_schema().map(str::to_owned)
        };
        self.windows.iter().map(schema).collect()
    }

    /// The workspace windows' titles, oldest first.
    pub fn window_titles(&self) -> Vec<String> {
        self.windows.iter().map(|w| w.title().to_owned()).collect()
    }

    /// Each workspace window's tabs as they'd be saved, and which is in
    /// front, oldest window first.
    pub fn window_tabs(&self) -> Vec<(Vec<crate::last_session::SavedTab>, Option<usize>)> {
        self.windows.iter().map(|w| w.state.lock().expect("window state").workspace.tabs_to_keep()).collect()
    }

    /// The table tabs in each workspace window not read yet, oldest first.
    pub fn window_tabs_asleep(&self) -> Vec<usize> {
        self.windows.iter().map(|w| w.state.lock().expect("window state").workspace.tabs_asleep()).collect()
    }

    /// The staged edits each workspace window holds, oldest first.
    pub fn window_edits(&self) -> Vec<usize> {
        self.windows.iter().map(|w| w.state.lock().expect("window state").workspace.staged_edits()).collect()
    }

    /// Whether the first window is still open.
    pub fn first_window_open(&self) -> bool {
        self.root_visible
    }

    /// The search box's id in the window being served: each window has its own.
    fn search_id(&self) -> Id {
        Id::unique(("library-search", self.view_id))
    }

    /// Runs `f` with the window `id`'s Connections state in `view`, and puts
    /// it back after; `None` if that window doesn't show Connections.
    fn with_view<R>(&mut self, id: ViewportId, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let view = self.views.remove(&id)?;
        let outer = (std::mem::replace(&mut self.view, view), self.view_id.replace(id));
        let result = f(self);
        let view = std::mem::replace(&mut self.view, outer.0);
        self.view_id = outer.1;
        self.views.insert(id, view);
        Some(result)
    }

    /// Every window's Connections state, the one being served too.
    fn all_views(&mut self) -> impl Iterator<Item = &mut View> {
        let current = self.view_id.is_some().then_some(&mut self.view);
        self.views.values_mut().chain(current)
    }

    /// Each data window's grid numbers, oldest window first.
    pub fn window_stats(&self) -> Vec<GridStats> {
        self.windows.iter().map(|w| w.state.lock().expect("window state").workspace.stats()).collect()
    }

    fn windows_on(&self, id: Uuid) -> usize {
        self.windows.iter().filter(|w| w.connection == id).count()
    }

    /// The windows on a connection's database, `None` for SQLite's.
    fn windows_on_database<'a>(
        &'a self,
        id: Uuid,
        database: Option<&'a str>,
    ) -> impl DoubleEndedIterator<Item = &'a DataWindow> + 'a {
        self.windows.iter().filter(move |w| w.connection == id && w.database.as_deref() == database)
    }

    fn staged_edits_on(&self, id: Uuid) -> usize {
        self.windows
            .iter()
            .filter(|w| w.connection == id)
            .map(|w| w.state.lock().expect("window state").workspace.staged_edits())
            .sum()
    }

    fn is_dirty(&self) -> bool {
        self.view.draft != self.view.baseline
    }

    fn notify(&mut self, message: impl Into<String>) {
        self.view.flash = Some((message.into(), None));
    }

    /// Moves the form to another connection, asking first if edits would be lost.
    fn request(&mut self, target: Target) {
        let current = self.view.selected.map_or(Target::New, Target::Saved);
        if target == current && target != Target::New {
            return;
        }
        if self.is_dirty() {
            self.view.dialog = Some(Dialog::Unsaved(target));
        } else {
            self.go(target);
        }
    }

    fn go(&mut self, target: Target) {
        let config = match target {
            Target::Saved(id) => self.library.get(id),
            Target::New => None,
        };
        self.view.draft = config.map(Draft::from_config).unwrap_or_default();
        self.view.selected = config.map(|c| c.id);
        self.view.baseline = self.view.draft.clone();
        self.view.invalid = None;
        self.view.testing = None;
        self.view.banner = self.view.selected.and_then(|id| self.link_banner(id));
    }

    /// A connection's last failure stays visible when you come back to it;
    /// a live one is already told by the footer's status line.
    fn link_banner(&self, id: Uuid) -> Option<Banner> {
        match self.links.get(&id)? {
            Link::Failed(failure) => Some(Banner::failure(failure, true)),
            Link::Connecting | Link::Connected(_) => None,
        }
    }

    fn password_saved(&self) -> bool {
        self.view.selected.and_then(|id| self.library.get(id)).is_some_and(|c| c.password_saved)
    }

    /// Validates the draft, pointing the form at the first bad field.
    fn validated(&mut self) -> Option<ConnectionConfig> {
        match self.view.draft.to_config(self.password_saved()) {
            Ok(config) => {
                // A field's message goes with its outline, once it's put right.
                if self.view.invalid.take().is_some() {
                    self.view.banner = None;
                }
                Some(config)
            }
            Err(invalid) => {
                self.view.invalid = Some(invalid.field);
                self.view.banner =
                    Some(Banner { ok: false, title: invalid.message, hint: None, trust: None });
                None
            }
        }
    }

    fn save(&mut self) -> Option<ConnectionConfig> {
        let config = self.validated()?;
        let typed = [
            (config.id, &self.view.draft.password),
            (model::ssh_secret_id(config.id), &self.view.draft.ssh_secret),
        ];
        for (id, secret) in typed {
            let Some(secret) = secret else { continue };
            let stored =
                if secret.is_empty() { self.secrets.delete(id) } else { self.secrets.set(id, secret) };
            if let Err(e) = stored {
                self.view.banner = Some(Banner {
                    ok: false,
                    title: "Couldn't store the password".into(),
                    hint: Some(e),
                    trust: None,
                });
                return None;
            }
        }
        self.library.upsert(config.clone());
        if let Err(e) = self.library.save() {
            self.view.banner = Some(Banner {
                ok: false,
                title: format!("Couldn't write {}", self.library.path().display()),
                hint: Some(e.to_string()),
                trust: None,
            });
            return None;
        }
        self.view.selected = Some(config.id);
        self.view.draft = Draft::from_config(&config);
        self.view.baseline = self.view.draft.clone();
        Some(config)
    }

    fn password_source(&self, config: &ConnectionConfig) -> PasswordSource {
        match &self.view.draft.password {
            Some(typed) => PasswordSource::Typed(typed.clone()),
            None if config.password_saved => PasswordSource::Stored(config.id),
            None => PasswordSource::None,
        }
    }

    fn ssh_source(&self, config: &ConnectionConfig) -> PasswordSource {
        match &self.view.draft.ssh_secret {
            Some(typed) => PasswordSource::Typed(typed.clone()),
            None => stored_ssh_secret(config),
        }
    }

    /// Takes the SSH server's key as the right one, and tries again what it stopped.
    pub(super) fn trust_host_key(&mut self, fingerprint: String, connecting: bool, ctx: &egui::Context) {
        self.view.draft.ssh_trusted_key = fingerprint;
        self.view.banner = None;
        if connecting {
            self.connect(ctx);
        } else {
            self.test(ctx);
        }
    }

    fn test(&mut self, ctx: &egui::Context) {
        let Some(config) = self.validated() else { return };
        let source = self.password_source(&config);
        let ssh = self.ssh_source(&config);
        self.next_req += 1;
        let req = self.next_req;
        self.view.testing = Some(req);
        self.view.banner = None;
        let (tx, ctx, secrets) = (self.tx.clone(), ctx.clone(), self.secrets.clone());
        self.runtime.spawn(async move {
            let outcome = match resolve_both(secrets, source, ssh).await {
                Ok((password, ssh)) => db::test_with(&config, password, ssh).await,
                Err(failure) => Err(failure),
            };
            let _ = tx.send(Msg::Tested { req, outcome });
            ctx.request_repaint_of(ViewportId::ROOT);
        });
    }

    /// Saves the form, then brings the connection's window forward if one is
    /// open; if not, this window turns into the connection's workspace once
    /// its session opens.
    fn connect(&mut self, ctx: &egui::Context) {
        let typed = self.view.draft.password.clone();
        let typed_ssh = self.view.draft.ssh_secret.clone();
        // A reopened window whose connection was changed starts afresh (WIN-8).
        if self.is_dirty() {
            self.restoring.retain(|(v, _)| Some(*v) != self.view_id);
        }
        let Some(mut config) = self.save() else { return };
        // One reopened here goes back to the database it was on.
        if let Some(database) = self.reopening_here(config.id).and_then(|w| w.database.clone()) {
            config.server.database = database;
        }
        // A window on the database it opens on, not one opened on another of the
        // server's; when its settings don't say which, any window on it.
        let open = match config.opens_on() {
            Some(database) => self.windows_on_database(config.id, Some(database)).next_back(),
            None => self.windows.iter().rev().find(|w| w.connection == config.id),
        };
        if let Some(window) = open {
            ctx.send_viewport_cmd_to(window.viewport, ViewportCommand::Focus);
            return;
        }
        if matches!(self.links.get(&config.id), Some(Link::Connecting)) {
            return;
        }
        let source = match typed {
            Some(password) => PasswordSource::Typed(password),
            None if config.password_saved => PasswordSource::Stored(config.id),
            None => PasswordSource::None,
        };
        let ssh = typed_ssh.map_or_else(|| stored_ssh_secret(&config), PasswordSource::Typed);
        self.view.testing = None;
        self.view.banner = None;
        self.open_session(config, source, ssh, self.view_id, true, ctx);
    }

    /// What the window being served was, reopened on Connections, if it's
    /// connecting to `id` again.
    fn reopening_here(&self, id: Uuid) -> Option<&SavedWindow> {
        let viewport = self.view_id?;
        self.restoring.iter().find(|(v, w)| *v == viewport && w.connection == id).map(|(_, w)| w)
    }

    /// Another window on a saved connection, with its own session, asked for
    /// by the window `asker`: on `database` of the server's, or the one its
    /// settings name. With `fill`, `asker` shows Connections and turns into it.
    fn open_new_window(
        &mut self,
        id: Uuid,
        asker: Option<ViewportId>,
        database: Option<String>,
        fill: bool,
        ctx: &egui::Context,
    ) {
        let Some(mut config) = self.library.get(id).cloned() else { return };
        if let Some(database) = database {
            config.server.database = database;
        }
        let source =
            if config.password_saved { PasswordSource::Stored(config.id) } else { PasswordSource::None };
        let ssh = stored_ssh_secret(&config);
        self.open_session(config, source, ssh, asker, fill, ctx);
    }

    fn open_session(
        &mut self,
        config: ConnectionConfig,
        source: PasswordSource,
        ssh: PasswordSource,
        asker: Option<ViewportId>,
        fill: bool,
        ctx: &egui::Context,
    ) {
        if self.windows_on(config.id) == 0 {
            self.links.insert(config.id, Link::Connecting);
        }
        let (tx, ctx, secrets) = (self.tx.clone(), ctx.clone(), self.secrets.clone());
        let id = config.id;
        self.runtime.spawn(async move {
            let outcome = match resolve_both(secrets, source, ssh).await {
                Ok((password, ssh)) => db::open_with(&config, password, ssh).await,
                Err(failure) => Err(failure),
            };
            let _ = tx.send(Msg::Opened { id, outcome, asker, fill });
            ctx.request_repaint_of(ViewportId::ROOT);
        });
    }

    /// A window's title on a connection: its name and, on a server, its
    /// database ("app · postgres / analytics", as the toolbar writes it),
    /// numbered from the second window on that database.
    fn title_for(&self, config: &ConnectionConfig) -> String {
        let database = config.server_database();
        let name = match database {
            Some(database) => format!("{} / {database}", config.name),
            None => config.name.clone(),
        };
        match self.windows_on_database(config.id, database).count() {
            0 => name,
            n => format!("{name} ({})", n + 1),
        }
    }

    /// Where a new window goes: down and right of the window `near` (the first
    /// window if none), and at its size (decided 2026-11-13).
    fn cascade(&self, near: Option<ViewportId>, ctx: &egui::Context) -> (Option<Pos2>, Option<Vec2>) {
        ctx.input_for(near.unwrap_or(ViewportId::ROOT), |i| {
            let viewport = i.viewport();
            (viewport.outer_rect.map(|r| r.min + vec2(28.0, 28.0)), viewport.inner_rect.map(|r| r.size()))
        })
    }

    fn next_viewport(&mut self) -> ViewportId {
        self.windows_opened += 1;
        ViewportId::from_hash_of(("window", self.windows_opened))
    }

    /// A new window on a connection's workspace, near the window `near`.
    fn add_window(
        &mut self,
        config: &ConnectionConfig,
        session: Session,
        near: Option<ViewportId>,
        ctx: &egui::Context,
    ) {
        let viewport = self.next_viewport();
        let (position, size) = self.cascade(near, ctx);
        let title = self.title_for(config);
        let mut workspace = Workspace::new(config, session, self.runtime.handle().clone(), ctx, viewport);
        let database = config.server_database().map(str::to_owned);
        // Another window on the same database starts on the schema its first shows (WS-18).
        let from = self
            .windows
            .iter()
            .find(|w| Some(w.viewport) == near && w.connection == config.id && w.database == database);
        if let Some(from) = from {
            let schema =
                from.state.lock().expect("window state").workspace.picked_schema().map(str::to_owned);
            workspace.start_on_schema(schema);
        }
        self.windows.push(DataWindow::new(viewport, config.id, database, workspace, title, position, size));
    }

    /// The window `viewport`, showing Connections, turns into a connection's
    /// workspace where it is.
    fn fill_window(
        &mut self,
        viewport: ViewportId,
        config: &ConnectionConfig,
        session: Session,
        ctx: &egui::Context,
    ) {
        self.views.remove(&viewport);
        let (position, size) = match self.library_windows.iter().position(|w| w.viewport == viewport) {
            Some(index) => {
                let window = self.library_windows.remove(index);
                (window.position, window.size)
            }
            None => (None, None),
        };
        let title = self.title_for(config);
        if viewport == ViewportId::ROOT {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Title(title.clone()));
        } else {
            self.switched.push(viewport);
        }
        let mut workspace = Workspace::new(config, session, self.runtime.handle().clone(), ctx, viewport);
        // Reopened (WIN-8): on the schema it showed, with its tabs.
        if let Some(index) = self.restoring.iter().position(|(v, _)| *v == viewport) {
            let (_, was) = self.restoring.remove(index);
            if was.connection == config.id {
                workspace.start_on_schema(was.schema);
                workspace.reopen_tabs(was.tabs, was.active);
            }
        }
        let database = config.server_database().map(str::to_owned);
        self.windows.push(DataWindow::new(viewport, config.id, database, workspace, title, position, size));
    }

    /// A new window showing Connections, at `target`, near the window `near`.
    fn open_connections(&mut self, near: Option<ViewportId>, target: Target, ctx: &egui::Context) {
        let viewport = self.next_viewport();
        let (position, size) = self.cascade(near, ctx);
        self.views.insert(viewport, View::default());
        self.with_view(viewport, |s| s.go(target));
        self.library_windows.push(LibraryWindow { viewport, position, size });
    }

    /// Ends a workspace window's session; a connection with no window left
    /// is idle again.
    fn end_session(&mut self, window: &DataWindow) {
        let session = window.state.lock().expect("window state").workspace.session().clone();
        self.runtime.spawn(async move { session.close().await });
        if self.windows_on(window.connection) == 0 {
            self.links.remove(&window.connection);
            self.clear_banners(window.connection);
        }
    }

    /// Takes a connection's last outcome off every form showing it.
    fn clear_banners(&mut self, id: Uuid) {
        for view in self.all_views().filter(|v| v.selected == Some(id)) {
            view.banner = None;
        }
    }

    /// Closes a workspace window and its session.
    fn close_window(&mut self, index: usize, ctx: &egui::Context) {
        self.save_if_last(ctx);
        let window = self.windows.remove(index);
        self.end_session(&window);
        if window.viewport == ViewportId::ROOT {
            self.hide_root(ctx);
        }
        self.quit_if_none_left(ctx);
    }

    /// A workspace window's session ends, and the window turns back to
    /// Connections with its connection picked (decided 2026-11-13).
    fn disconnect_window(&mut self, index: usize, ctx: &egui::Context) {
        let window = self.windows.remove(index);
        self.end_session(&window);
        let viewport = window.viewport;
        self.views.insert(viewport, View::default());
        self.with_view(viewport, |s| s.go(Target::Saved(window.connection)));
        if viewport == ViewportId::ROOT {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Title("Connections".to_owned()));
        } else {
            let (position, size) = window.placement();
            self.library_windows.push(LibraryWindow { viewport, position, size });
        }
    }

    /// Disconnects a connection everywhere: every window on it turns back to
    /// Connections.
    fn disconnect(&mut self, id: Uuid, ctx: &egui::Context) {
        while let Some(index) = self.windows.iter().position(|w| w.connection == id) {
            self.disconnect_window(index, ctx);
        }
        self.links.remove(&id);
        self.clear_banners(id);
    }

    /// Disconnects, asking first if that would drop staged edits.
    fn request_disconnect(&mut self, id: Uuid, ctx: &egui::Context) {
        if self.staged_edits_on(id) > 0 {
            self.view.dialog = Some(Dialog::Disconnect(id));
        } else {
            self.disconnect(id, ctx);
        }
    }

    /// The first window closes while others stay open. eframe would end the
    /// app with it, so it's hidden, and shows nothing more.
    fn hide_root(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(false));
        self.root_visible = false;
        self.views.remove(&ViewportId::ROOT);
        self.restoring.retain(|(v, _)| *v != ViewportId::ROOT);
    }

    /// Quits once no window is left open.
    fn quit_if_none_left(&mut self, ctx: &egui::Context) {
        let others = self.library_windows.len()
            + self.windows.iter().filter(|w| w.viewport != ViewportId::ROOT).count();
        if !self.root_visible && others == 0 {
            self.quitting = true;
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        }
    }

    /// Opens the windows open when the app last quit (WIN-8), each where it
    /// was, on Connections with its connection picked and connecting. One
    /// that connects turns into its workspace, on the database and schema it
    /// was on; one that can't stays on Connections saying why, and goes to
    /// them once connected. A Production one waits there to be connected,
    /// unless Settings → Startup says to reconnect it. The first goes in the
    /// app's first window, which `first_window` put in its place.
    fn reopen_windows(&mut self, saved: Saved, ctx: &egui::Context) {
        // The last window opened comes out in front, so the one that was opens last.
        let mut order: Vec<usize> = (0..saved.windows.len()).collect();
        if let Some(front) = saved.front.filter(|&f| f > 0 && f < order.len()) {
            order.retain(|&i| i != front);
            order.push(front);
        }
        for i in order {
            let window = saved.windows[i].clone();
            let Some(config) = self.library.get(window.connection).cloned() else { continue };
            let viewport = if i == 0 { ViewportId::ROOT } else { self.next_viewport() };
            if i == 0 {
                // A warning about the library stays.
                let warning = self.views.get_mut(&viewport).and_then(|v| v.banner.take());
                self.with_view(viewport, |s| {
                    s.go(Target::Saved(config.id));
                    s.view.banner = warning.or(s.view.banner.take());
                });
            } else {
                self.views.insert(viewport, View::default());
                self.with_view(viewport, |s| s.go(Target::Saved(config.id)));
                let (position, size) = (window.position(), window.size());
                self.library_windows.push(LibraryWindow { viewport, position, size });
            }
            if saved.front == Some(i) {
                self.raise = Some((viewport, ctx.cumulative_pass_nr()));
            }
            self.restoring.push((viewport, window.clone()));
            if config.environment != Environment::Prod || self.settings.startup.reconnect_production {
                self.open_new_window(config.id, Some(viewport), window.database, true, ctx);
            }
        }
        ctx.request_repaint();
    }

    /// The windows open now, for the next launch to reopen: those showing a
    /// workspace, and those reopened on Connections and waiting to connect.
    /// The app's first window comes first, as the first reopens in it.
    fn open_windows(&self, ctx: &egui::Context) -> Saved {
        let placed = |viewport: ViewportId, opened: (Option<Pos2>, Option<Vec2>)| {
            let (outer, inner) =
                ctx.input_for(viewport, |i| (i.viewport().outer_rect, i.viewport().inner_rect));
            let position = outer.map(|r| r.min).or(opened.0).map(|p| [p.x.round(), p.y.round()]);
            let size = inner.map(|r| r.size()).or(opened.1).map(|s| [s.x.round(), s.y.round()]);
            (position, size)
        };
        let mut open = Vec::new();
        for window in &self.windows {
            let state = window.state.lock().expect("window state");
            let schema = state.workspace.schema_to_keep().map(str::to_owned);
            let (tabs, active) = state.workspace.tabs_to_keep();
            let (position, size) = placed(window.viewport, window.placement());
            let database = window.database.clone();
            open.push((
                window.viewport,
                SavedWindow { connection: window.connection, database, schema, position, size, tabs, active },
            ));
        }
        for (viewport, was) in &self.restoring {
            let opened = self
                .library_windows
                .iter()
                .find(|w| w.viewport == *viewport)
                .map_or((None, None), |w| (w.position, w.size));
            let (position, size) = placed(*viewport, opened);
            open.push((*viewport, SavedWindow { position, size, ..was.clone() }));
        }
        open.sort_by_key(|(viewport, _)| *viewport != ViewportId::ROOT);
        let front = self.front.and_then(|f| open.iter().position(|(viewport, _)| *viewport == f));
        Saved { windows: open.into_iter().map(|(_, window)| window).collect(), front }
    }

    /// Notes the window in front, if one of the app's is.
    fn note_front(&mut self, ctx: &egui::Context) {
        let windows = self.windows.iter().map(|w| w.viewport);
        let others = self.library_windows.iter().map(|w| w.viewport);
        let mut all = windows.chain(others).chain(self.root_visible.then_some(ViewportId::ROOT));
        if let Some(front) = all.find(|&v| ctx.input_for(v, |i| i.viewport().focused == Some(true))) {
            self.front = Some(front);
        }
    }

    /// Saves the windows open once they've stayed as they are for a moment,
    /// unless they're closing because the app is quitting (WIN-8).
    fn keep_session(&mut self, ctx: &egui::Context) {
        if !self.settings.startup.reopen || self.exiting || self.quitting {
            return;
        }
        self.note_front(ctx);
        self.open_now = self.open_windows(ctx);
        if self.open_now == *self.last_session.written() || self.unsaved.as_ref() == Some(&self.open_now) {
            self.changed_since = None;
            return;
        }
        let since = *self.changed_since.get_or_insert_with(Instant::now);
        match SAVE_AFTER.checked_sub(since.elapsed()) {
            Some(wait) if !wait.is_zero() => ctx.request_repaint_after(wait),
            _ => self.save_session(),
        }
    }

    /// Saves the windows open right now: they're about to close as the app quits.
    fn save_session_now(&mut self, ctx: &egui::Context) {
        if !self.settings.startup.reopen || self.exiting || self.quitting {
            return;
        }
        self.note_front(ctx);
        self.open_now = self.open_windows(ctx);
        self.save_session();
    }

    fn save_session(&mut self) {
        self.changed_since = None;
        match self.last_session.save(&self.open_now) {
            Ok(()) => self.unsaved = None,
            Err(e) => {
                eprintln!("OttoSQL: couldn't save the open windows: {e}");
                self.unsaved = Some(self.open_now.clone());
            }
        }
    }

    /// Before a window closes: the last one closing quits the app, so the
    /// windows are saved with it, as at Quit.
    fn save_if_last(&mut self, ctx: &egui::Context) {
        if self.others() + usize::from(self.root_visible) <= 1 {
            self.save_session_now(ctx);
        }
    }

    /// Brings the Settings window forward, opening it over the middle of the
    /// first window if it isn't open.
    fn open_settings(&mut self, ctx: &egui::Context) {
        if let Some(window) = &self.settings_window {
            ctx.send_viewport_cmd_to(window.viewport, ViewportCommand::Focus);
            return;
        }
        let half = SettingsWindow::size_for(&self.settings) / 2.0;
        let position = ctx.input(|i| i.viewport().outer_rect).map(|r| r.center() - half);
        self.settings_window = Some(SettingsWindow::new(
            &self.settings,
            position,
            self.runtime.handle().clone(),
            self.secrets.clone(),
        ));
    }

    /// Settings, at its AI section: where the AI panel sends you to set up.
    fn open_ai_settings(&mut self, ctx: &egui::Context) {
        self.open_settings(ctx);
        if let Some(window) = &self.settings_window {
            window.show_ai();
        }
    }

    /// Saves what changed in the Settings window, and redraws every window in
    /// the new look; drops the window once it's closed, keeping its size.
    fn serve_settings(&mut self, ctx: &egui::Context) {
        let Some(window) = &self.settings_window else { return };
        let mut prune = false;
        let (changed, closed) = {
            let mut state = window.state.lock().expect("settings state");
            let mut changed = std::mem::take(&mut state.changed);
            if changed {
                self.settings.theme = state.theme;
                self.settings.interface = state.interface.clone();
                self.settings.table = state.table.clone();
                self.settings.editor = state.editor.clone();
                self.settings.font_colors = state.font_colors;
                if self.settings.startup.reopen && !state.startup.reopen {
                    // Nothing's to reopen, so nothing's kept (WIN-8).
                    if let Err(e) = self.last_session.forget() {
                        eprintln!("OttoSQL: couldn't remove the saved windows: {e}");
                    }
                }
                self.settings.startup = state.startup;
                if self.settings.history != state.history {
                    // Kept for less: what's older goes now, not at the next launch.
                    prune = self.settings.history.keep_for != state.history.keep_for;
                    self.settings.history = state.history;
                    crate::settings::set_history(ctx, state.history);
                }
            }
            if state.closed
                && let Some(size) = state.size
                && self.settings.settings_window != Some([size.x, size.y])
            {
                self.settings.settings_window = Some([size.x, size.y]);
                changed = true;
            }
            (changed, state.closed)
        };
        if changed {
            self.save_settings(ctx);
            for window in &self.windows {
                ctx.request_repaint_of(window.viewport);
            }
            ctx.request_repaint();
        }
        if prune {
            self.prune_history(ctx);
        }
        if closed {
            self.settings_window = None;
        }
    }

    /// Quit, or Exit off macOS: first the windows holding staged edits are
    /// asked whether to drop them (`serve_exit`).
    fn start_quit(&mut self, ctx: &egui::Context) {
        if self.exiting || self.quitting {
            return;
        }
        self.save_session_now(ctx);
        self.exiting = true;
        self.let_go.clear();
        ctx.request_repaint();
    }

    /// Asks each window holding staged edits in turn, in front, whether to
    /// drop them; once each has said yes, every window closes and the app
    /// quits. Cancel in one, and nothing closes (decided 2026-11-14): the
    /// edits that window holds, and any others', are still staged.
    fn serve_exit(&mut self, ctx: &egui::Context) {
        if !self.exiting {
            return;
        }
        let (mut cancelled, mut asking, mut next) = (false, false, None);
        for window in &self.windows {
            let mut state = window.state.lock().expect("window state");
            match state.quit_answer.take() {
                Some(true) => {
                    self.let_go.insert(window.viewport);
                }
                Some(false) => cancelled = true,
                None => {}
            }
            asking |= state.asking_to_quit();
            let held = state.workspace.staged_edits() > 0 && !self.let_go.contains(&window.viewport);
            if held && next.is_none() {
                next = Some(window.viewport);
            }
        }
        if cancelled {
            self.exiting = false;
            self.let_go.clear();
            return;
        }
        if asking {
            return;
        }
        if let Some(viewport) = next {
            if let Some(window) = self.windows.iter().find(|w| w.viewport == viewport) {
                window.state.lock().expect("window state").ask_to_quit();
            }
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
            ctx.request_repaint_of(viewport);
            return;
        }
        self.quitting = true;
        crate::quit_hook::allow(ctx);
        while !self.windows.is_empty() {
            self.close_window(0, ctx);
        }
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        self.exiting = false;
    }

    /// Shows what the window in front said about the menu bar's items, and
    /// passes on the ones chosen.
    fn serve_menu(&mut self, ctx: &egui::Context) {
        if !ctx.os().is_mac() {
            let open = self.windows.iter().map(|w| (w.viewport, w.title().to_owned())).collect();
            menus::set_open_windows(ctx, open);
        }
        let front = menus::front(ctx);
        let Some(bar) = &mut self.menu else { return };
        if let Some(front) = &front {
            bar.apply(&front.state);
        }
        let commands = bar.commands();
        let target = front.map_or(ViewportId::ROOT, |f| f.viewport);
        for command in commands {
            self.menu_command(command, target, ctx);
        }
    }

    /// Carries out a menu item, for the window `target`. A data window sees to its
    /// own, as it does for the strip; here's the rest.
    pub fn menu_command(&mut self, command: Command, target: ViewportId, ctx: &egui::Context) {
        ctx.request_repaint_of(target);
        // From whichever window is in front: Connections and Settings too.
        if command == Command::Exit {
            self.start_quit(ctx);
            return;
        }
        if command == Command::Notices {
            crate::notices::open(ctx);
            return;
        }
        if let Some(window) = self.windows.iter().find(|w| w.viewport == target) {
            window.state.lock().expect("window state").commands.push(command);
            return;
        }
        match command {
            Command::Settings => self.open_settings(ctx),
            Command::Cut => ctx.send_viewport_cmd_to(target, ViewportCommand::RequestCut),
            Command::Paste => ctx.send_viewport_cmd_to(target, ViewportCommand::RequestPaste),
            Command::Copy => ctx.send_viewport_cmd_to(target, ViewportCommand::RequestCopy),
            _ => {}
        }
        if self.views.contains_key(&target) {
            self.with_view(target, |s| s.connections_command(command, ctx));
        } else if let Some(window) = self.settings_window.as_ref().filter(|w| w.viewport == target) {
            let key = command.shortcut().filter(|_| command.presses_key());
            window.state.lock().expect("settings state").keys.extend(key.map(menus::key_press));
        }
    }

    /// Carries out a menu item for the window showing Connections being served.
    fn connections_command(&mut self, command: Command, ctx: &egui::Context) {
        match command {
            Command::NewConnection => self.request(Target::New),
            Command::NewWindow => {
                let target = self.view.selected.map_or(Target::New, Target::Saved);
                self.open_connections(self.view_id, target, ctx);
            }
            Command::Connect => self.primary_action(ctx),
            Command::OpenInNewWindow => {
                if let Some(id) = self.view.selected {
                    self.open_new_window(id, self.view_id, None, false, ctx);
                }
            }
            Command::Disconnect => {
                if let Some(id) = self.view.selected {
                    self.request_disconnect(id, ctx);
                }
            }
            Command::Test => self.test(ctx),
            Command::Duplicate => {
                if let Some(id) = self.view.selected {
                    self.duplicate(id);
                }
            }
            Command::Delete => {
                if let Some(id) = self.view.selected {
                    self.view.dialog = Some(Dialog::Delete(id));
                }
            }
            _ => {
                if command.presses_key()
                    && let Some(key) = command.shortcut()
                {
                    self.view.keys.push(menus::key_press(key));
                }
            }
        }
    }

    /// The menu bar's items, with a window showing Connections in front.
    fn menu_state(&self, ctx: &egui::Context) -> MenuState {
        use Command::*;
        let mut s = MenuState::everywhere(ctx);
        if self.view.dialog.is_some() {
            return s;
        }
        let link = self.view.selected.and_then(|id| self.links.get(&id));
        let connecting = matches!(link, Some(Link::Connecting));
        let saved = self.view.selected.is_some();
        s.light(CloseWindow, true);
        s.light(NewWindow, true);
        s.light(Find, true);
        s.light(Save, self.is_dirty() || !saved);
        s.light(Test, self.view.testing.is_none());
        s.light(Connect, !connecting);
        s.light(OpenInNewWindow, saved && !connecting);
        s.light(Disconnect, matches!(link, Some(Link::Connected(_))));
        s.light(Duplicate, saved);
        s.light(Delete, saved);
        s
    }

    /// Every window open besides the first.
    pub fn viewports(&self) -> Vec<ViewportId> {
        let workspaces = self.windows.iter().map(|w| w.viewport).filter(|v| *v != ViewportId::ROOT);
        let libraries = self.library_windows.iter().map(|w| w.viewport);
        let settings = self.settings_window.as_ref().map(|w| w.viewport);
        workspaces.chain(libraries).chain(settings).collect()
    }

    fn duplicate(&mut self, id: Uuid) {
        let Some(original) = self.library.get(id) else { return };
        let mut copy = original.clone();
        copy.id = Uuid::new_v4();
        copy.name = format!("{} copy", original.name);
        copy.password_saved = false;
        copy.ssh.secret_saved = false;
        let had_password = original.password_saved || original.ssh.secret_saved;
        self.library.upsert(copy.clone());
        match self.library.save() {
            Ok(()) => {
                self.go(Target::Saved(copy.id));
                if had_password {
                    self.notify("Duplicated. Passwords aren't copied, so enter it again.");
                }
            }
            Err(e) => self.notify(format!("Couldn't save the library: {e}")),
        }
    }

    /// Clears history older than Settings → History keeps.
    fn prune_history(&self, ctx: &egui::Context) {
        let Some(days) = self.settings.history.keep_for.days() else { return };
        let history = crate::history::get(ctx);
        self.runtime.spawn(async move {
            if let Err(why) = history.clear(Some(days)).await {
                eprintln!("OttoSQL: {why}");
            }
        });
    }

    fn delete(&mut self, id: Uuid, ctx: &egui::Context) {
        self.disconnect(id, ctx);
        let Some(removed) = self.library.remove(id) else { return };
        if let Err(e) = self.library.save() {
            self.library.upsert(removed);
            self.notify(format!("Couldn't save the library: {e}"));
            return;
        }
        let forgotten = self.secrets.delete(id).and(self.secrets.delete(model::ssh_secret_id(id)));
        // Its history goes with it (QRY-15).
        let history = crate::history::get(ctx);
        self.runtime.spawn(async move {
            if let Err(why) = history.forget_connection(id).await {
                eprintln!("OttoSQL: {why}");
            }
        });
        if self.view.selected == Some(id) {
            let next = self.library.connections().first().map(|c| c.id);
            self.go(next.map_or(Target::New, Target::Saved));
        }
        match forgotten {
            Ok(()) => self.notify(format!("Deleted “{}”", removed.name)),
            Err(e) => self.notify(format!("Deleted “{}”, but its stored password stayed: {e}", removed.name)),
        }
    }

    fn drain(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Tested { req, outcome } => {
                    // The form that asked, unless it has since moved on.
                    let Some(view) = self.all_views().find(|v| v.testing == Some(req)) else { continue };
                    view.testing = None;
                    view.banner = Some(match outcome {
                        Ok(probe) => {
                            let title = success_title_for(&view.draft, &probe);
                            Banner { ok: true, title, hint: None, trust: None }
                        }
                        Err(failure) => Banner::failure(&failure, false),
                    });
                }
                Msg::Opened { id, outcome, asker, fill } => self.opened(id, outcome, asker, fill, ctx),
            }
        }
    }

    /// A session opened, or didn't: the window that asked turns into its
    /// workspace if it's still showing Connections and was to, and otherwise
    /// a new window opens near it.
    fn opened(
        &mut self,
        id: Uuid,
        outcome: Result<(Session, Probe), Failure>,
        asker: Option<ViewportId>,
        fill: bool,
        ctx: &egui::Context,
    ) {
        let Some(mut config) = self.library.get(id).cloned() else {
            // Deleted while connecting.
            if let Ok((session, _)) = outcome {
                self.runtime.spawn(async move { session.close().await });
            }
            return;
        };
        match outcome {
            Ok((session, probe)) => {
                // The window knows its database as the server named it: the one
                // picked, or PostgreSQL's default when the settings named none.
                if let Some(database) = &probe.database {
                    config.server.database = database.clone();
                }
                let title = success_title(&config, &probe);
                for view in self.all_views().filter(|v| v.selected == Some(id)) {
                    view.banner = Some(Banner { ok: true, title: title.clone(), hint: None, trust: None });
                }
                self.links.insert(id, Link::Connected(probe));
                match asker.filter(|v| fill && self.views.contains_key(v)) {
                    Some(viewport) => self.fill_window(viewport, &config, session, ctx),
                    None => self.add_window(&config, session, asker, ctx),
                }
            }
            Err(failure) => {
                let asked_from = asker.and_then(|v| self.windows.iter().find(|w| w.viewport == v));
                if let Some(window) = asked_from {
                    // Another window was asked for from a data window: say why
                    // it didn't open there, where the user is looking.
                    let mut state = window.state.lock().expect("window state");
                    state.workspace.notify(format!("Couldn't open another window: {}", failure.message));
                    ctx.request_repaint_of(window.viewport);
                } else if self.windows_on(id) == 0 {
                    for view in self.all_views().filter(|v| v.selected == Some(id)) {
                        view.banner = Some(Banner::failure(&failure, true));
                    }
                    self.links.insert(id, Link::Failed(failure));
                } else if let Some(viewport) = asker.filter(|v| fill && self.views.contains_key(v)) {
                    // A reopened window says why, with another on the connection open (WIN-8).
                    self.with_view(viewport, |s| s.view.banner = Some(Banner::failure(&failure, true)));
                }
            }
        }
    }

    /// Acts on what data windows asked for since the last tick.
    fn serve_windows(&mut self, ctx: &egui::Context) {
        let mut closing = Vec::new();
        let mut more = Vec::new();
        let mut databases = Vec::new();
        let mut connections = Vec::new();
        let mut disconnecting = Vec::new();
        let mut exit = false;
        let mut show_settings = false;
        let mut show_ai_settings = false;
        let mut save_settings = false;
        for (index, window) in self.windows.iter().enumerate() {
            let requests = std::mem::take(&mut window.state.lock().expect("window state").requests);
            for request in requests {
                match request {
                    Request::Close => closing.push(index),
                    // On the database the window is on.
                    Request::NewWindow => {
                        more.push((window.connection, window.viewport, window.database.clone()))
                    }
                    Request::OpenDatabase(name) => databases.push((window.connection, window.viewport, name)),
                    // Connections in a new window, every time (decided 2026-11-13).
                    Request::ShowLibrary | Request::EditConnection => {
                        connections.push((window.viewport, Target::Saved(window.connection)));
                    }
                    Request::NewConnection => connections.push((window.viewport, Target::New)),
                    Request::Disconnect => disconnecting.push(window.viewport),
                    Request::Exit => exit = true,
                    Request::ShowSettings => show_settings = true,
                    Request::ShowAiSettings => show_ai_settings = true,
                    Request::SaveSettings => save_settings = true,
                }
            }
        }
        for index in closing.into_iter().rev() {
            self.close_window(index, ctx);
        }
        for (connection, from, database) in more {
            self.open_new_window(connection, Some(from), database, false, ctx);
        }
        // A window already on that database comes forward; one opens otherwise
        // (decided 2026-11-13: this window stays on its own).
        for (connection, from, name) in databases {
            let open = self.windows_on_database(connection, Some(&name)).next_back().map(|w| w.viewport);
            match open {
                Some(viewport) => ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus),
                None => self.open_new_window(connection, Some(from), Some(name), false, ctx),
            }
        }
        for (near, target) in connections {
            self.open_connections(Some(near), target, ctx);
        }
        if exit {
            self.start_quit(ctx);
        }
        // Each asked first about staged edits, in its own window.
        for viewport in disconnecting {
            if let Some(index) = self.windows.iter().position(|w| w.viewport == viewport) {
                self.disconnect_window(index, ctx);
            }
        }
        if show_settings {
            self.open_settings(ctx);
        }
        if show_ai_settings {
            self.open_ai_settings(ctx);
        }
        if save_settings {
            self.save_settings(ctx);
        }
    }

    /// Saves the settings, taking how SQL runs from the context, where data
    /// windows and the Settings window change it.
    fn save_settings(&mut self, ctx: &egui::Context) {
        self.settings.running = app_settings::running(ctx);
        self.settings.ai = app_settings::ai(ctx);
        self.settings.structure_tabs = app_settings::structure_tabs(ctx);
        self.settings.row_side_by_side = app_settings::row_side_by_side(ctx);
        if let Err(e) = self.settings.save() {
            self.notify(format!("Couldn't save settings: {e}"));
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if self.view.dialog.is_some() {
            return;
        }
        let (new, find, save, settings, close, window) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&NEW_CONNECTION),
                i.consume_shortcut(&FIND),
                i.consume_shortcut(&SAVE),
                i.consume_shortcut(&SETTINGS),
                i.consume_shortcut(&CLOSE),
                i.consume_shortcut(&NEW_WINDOW),
            )
        });
        // As its close button does.
        if close {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if window {
            self.connections_command(Command::NewWindow, ctx);
        }
        if settings {
            self.open_settings(ctx);
        }
        if new {
            self.request(Target::New);
        }
        if find {
            self.view.focus_search = true;
        }
        if save && self.save().is_some() {
            self.notify(format!("Saved “{}”", self.view.draft.effective_name()));
        }

        let focused = ctx.memory(|m| m.focused());
        let in_search = focused == Some(self.search_id());
        let popup = ctx.any_popup_open();
        let (enter, up, down) = ctx.input(|i| {
            let plain = i.modifiers.is_none();
            (
                plain && i.key_pressed(Key::Enter),
                plain && i.key_pressed(Key::ArrowUp),
                plain && i.key_pressed(Key::ArrowDown),
            )
        });
        if enter && !in_search && !popup {
            self.primary_action(ctx);
        }
        if (up || down) && (focused.is_none() || in_search) {
            self.step_selection(if down { 1 } else { -1 });
        }
    }

    /// What ↩ does: connect, which also brings an open window forward;
    /// nothing while connecting.
    fn primary_action(&mut self, ctx: &egui::Context) {
        let connecting = self.view.selected.and_then(|id| self.links.get(&id));
        if !matches!(connecting, Some(Link::Connecting)) {
            self.connect(ctx);
        }
    }

    fn step_selection(&mut self, delta: isize) {
        let ids = self.visible_ids();
        if ids.is_empty() {
            return;
        }
        let next = match self.view.selected.and_then(|id| ids.iter().position(|x| *x == id)) {
            Some(i) => (i as isize + delta).clamp(0, ids.len() as isize - 1) as usize,
            None => 0,
        };
        self.request(Target::Saved(ids[next]));
    }

    fn status_bar(&self, ui: &mut Ui, p: &Palette) {
        Panel::bottom("statusbar")
            .exact_size(30.0)
            .resizable(false)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(14, 0)))
            .show(ui, |ui| {
                // Key hints claim the right first; the summary and any flash
                // message get what's left and truncate rather than collide.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let hints = [
                        ("connect", enter_key(ui.ctx()).to_owned()),
                        ("search", shortcut_label(ui.ctx(), &FIND)),
                        ("new", shortcut_label(ui.ctx(), &NEW_CONNECTION)),
                    ];
                    for (i, (what, keys)) in hints.into_iter().enumerate() {
                        if i > 0 {
                            ui.add_space(8.0);
                        }
                        ui.label(RichText::new(what).font(sans(11.5)).color(p.faint));
                        widgets::kbd(ui, p, &keys);
                    }
                    ui.add_space(16.0);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let total = self.library.connections().len();
                        let live = self.links.values().filter(|l| matches!(l, Link::Connected(_))).count();
                        let mut summary = format!(
                            "{total} connection{} · {live} connected",
                            if total == 1 { "" } else { "s" }
                        );
                        match self.windows.len() {
                            0 => {}
                            1 => summary.push_str(" · 1 window"),
                            n => summary.push_str(&format!(" · {n} windows")),
                        }
                        ui.label(RichText::new(summary).font(sans(11.5)).color(p.muted));
                        if let Some((message, Some(shown))) = &self.view.flash {
                            let age = ui.input(|i| i.time) - shown;
                            let fade = ((FLASH_SECS - age) / 0.4).clamp(0.0, 1.0) as f32;
                            ui.label(RichText::new("·").font(sans(11.5)).color(p.faint));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(message).font(sans(11.5)).color(p.fg.gamma_multiply(fade)),
                                )
                                .truncate(),
                            );
                        }
                    });
                });
            });
    }

    /// Starts the flash message's clock on its first frame and clears it once
    /// it has had its time.
    fn tick_flash(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let Some((_, shown)) = &mut self.view.flash else { return };
        if now - *shown.get_or_insert(now) > FLASH_SECS {
            self.view.flash = None;
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(dialog) = self.view.dialog else { return };
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin::same(20));

        #[derive(PartialEq)]
        enum Choice {
            Confirm,
            Discard,
            Cancel,
        }
        let name_of = |id: Uuid| self.library.get(id).map_or(String::new(), |c| c.name.clone());
        let (title, body, confirm, danger) = match dialog {
            Dialog::Unsaved(_) => (
                "Unsaved changes".to_owned(),
                format!("“{}” has changes that haven't been saved.", self.view.draft.effective_name()),
                "Save",
                false,
            ),
            Dialog::Delete(id) => (
                format!("Delete “{}”?", name_of(id)),
                "This removes it from the library and forgets its password and its history. The database itself isn't touched.".to_owned(),
                "Delete",
                true,
            ),
            Dialog::Disconnect(id) => {
                let edits = self.staged_edits_on(id);
                (
                    format!("Disconnect “{}”?", name_of(id)),
                    format!(
                        "Its windows will close, and {edits} staged edit{} that {} been written will be lost.",
                        if edits == 1 { "" } else { "s" },
                        if edits == 1 { "hasn't" } else { "haven't" }
                    ),
                    "Disconnect",
                    true,
                )
            }
        };

        let mut choice = None;
        let modal = Modal::new(Id::unique(("dialog", self.view_id))).frame(frame).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new(title).font(semibold(15.0)).color(p.fg));
            ui.add_space(2.0);
            ui.label(RichText::new(body).font(sans(13.0)).color(p.muted));
            ui.add_space(16.0);
            widgets::button_row(ui, |ui| {
                let kind = if danger { Kind::Danger } else { Kind::Primary };
                if widgets::button(ui, p, kind, confirm, true).clicked() {
                    choice = Some(Choice::Confirm);
                }
                if widgets::button(ui, p, Kind::Outline, "Cancel", true).clicked() {
                    choice = Some(Choice::Cancel);
                }
                if matches!(dialog, Dialog::Unsaved(_))
                    && widgets::button(ui, p, Kind::Ghost, "Discard", true).clicked()
                {
                    choice = Some(Choice::Discard);
                }
            });
        });
        if choice.is_none() && modal.should_close() {
            choice = Some(Choice::Cancel);
        }
        let Some(choice) = choice else { return };
        self.view.dialog = None;
        match (dialog, choice) {
            (_, Choice::Cancel) => {}
            (Dialog::Unsaved(target), Choice::Confirm) => {
                if self.save().is_some() {
                    self.go(target);
                }
            }
            (Dialog::Unsaved(target), Choice::Discard) => self.go(target),
            (Dialog::Delete(id), _) => self.delete(id, ctx),
            (Dialog::Disconnect(id), _) => self.disconnect(id, ctx),
        }
    }
}

impl ConnectApp {
    /// The windows open besides the first, Settings aside.
    fn others(&self) -> usize {
        self.library_windows.len() + self.windows.iter().filter(|w| w.viewport != ViewportId::ROOT).count()
    }

    /// Draws Connections in the window being served (`with_view`): the list
    /// and the form in a column down the middle, at most `COLUMN` wide, over
    /// the status bar. True when that window, not the first, was asked to close.
    fn connections(&mut self, ui: &mut Ui, class: ViewportClass) -> bool {
        let ctx = ui.ctx().clone();
        let p = Palette::of(&ctx);
        // In tests egui draws other windows inside the first; then the title
        // strip and closing belong to the first.
        let native = class != ViewportClass::EmbeddedWindow;
        let closed =
            native && self.view_id != Some(ViewportId::ROOT) && ctx.input(|i| i.viewport().close_requested());
        let keys = std::mem::take(&mut self.view.keys);
        ctx.input_mut(|i| i.events.extend(keys));
        self.handle_keys(&ctx);
        self.tick_flash(&ctx);
        if native && cfg!(target_os = "macos") {
            title_bar(ui, &p, "Connections", false);
        }
        self.status_bar(ui, &p);
        let rest = ui.available_rect_before_wrap();
        let column = Rect::from_center_size(rest.center(), vec2(rest.width().min(COLUMN), rest.height()));
        if column.width() < rest.width() {
            ui.painter().rect_filled(rest, 0.0, p.bg);
            watermark(ui.painter(), &p, rest, column);
            for x in [column.left(), column.right()] {
                ui.painter().vline(x, column.y_range(), Stroke::new(1.0, p.border_strong));
            }
        }
        let mut column_ui = ui.new_child(UiBuilder::new().max_rect(column));
        Panel::left("library")
            .resizable(true)
            .default_size(300.0)
            .size_range(240.0..=420.0)
            .frame(Frame::new().fill(p.panel))
            .show(&mut column_ui, |ui| self.sidebar(ui, &p));
        CentralPanel::no_frame()
            .frame(Frame::new().fill(p.surface))
            .show(&mut column_ui, |ui| self.form(ui, &p));

        self.dialogs(&ctx, &p);
        menus::publish(&ctx, || self.menu_state(&ctx));
        // Text colored by the font setting it comes from, when switched on.
        crate::font_colors::recolor(&ctx);
        closed
    }
}

impl eframe::App for ConnectApp {
    /// Runs before every pass of the first window, and on its own while that
    /// window is hidden: it answers background work and windows' requests,
    /// then asks for a pass whenever the set of windows changed, since only a
    /// pass can open or close one.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.ctx.is_none() {
            // History older than Settings → History keeps goes, once a launch (QRY-15).
            self.prune_history(ctx);
        }
        self.ctx.get_or_insert_with(|| ctx.clone());
        if let Some(saved) = self.reopen.take() {
            self.reopen_windows(saved, ctx);
        }
        let before = self.viewports();
        self.drain(ctx);
        self.serve_windows(ctx);
        self.serve_menu(ctx);
        self.serve_settings(ctx);
        // Quit from the Dock, logout or shutdown, with edits staged: the same
        // questions as Quit's (quit_hook).
        let staged =
            self.windows.iter().map(|w| w.state.lock().expect("window state").workspace.staged_edits()).sum();
        crate::quit_hook::set_staged(ctx, staged);
        if crate::quit_hook::take_asked(ctx) {
            self.start_quit(ctx);
        }
        self.serve_exit(ctx);
        self.keep_session(ctx);
        if let Some((viewport, pass)) = self.raise
            && ctx.cumulative_pass_nr() > pass
        {
            self.raise = None;
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
        }

        // The first window, closing. eframe would end the app with it, so while
        // other windows are open it's hidden instead. A workspace in it asks
        // first about staged edits, then closes (`close_window`).
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            let workspace = self.windows.iter().any(|w| w.viewport == ViewportId::ROOT);
            if workspace || self.others() > 0 {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            if !workspace && self.others() > 0 {
                self.hide_root(ctx);
            }
        }

        if !self.root_visible && before != self.viewports() {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !std::mem::replace(&mut self.titled, true) && cfg!(target_os = "macos") {
            ctx.send_viewport_cmd(ViewportCommand::Title("Connections".to_owned()));
        }
        // A window that turned into a workspace this pass draws it once more as
        // part of this pass, before it draws itself. A repaint it asked for while
        // drawn here would otherwise still be waiting, and egui lets no other
        // through until it has painted on its own (egui 0.37 and 0.38); so it would show
        // Connections until the pointer moved over it.
        for viewport in std::mem::take(&mut self.switched) {
            let Some(window) = self.windows.iter().find(|w| w.viewport == viewport) else { continue };
            if !ctx.embed_viewports() {
                let (position, size) = window.placement();
                let builder = app_window(window.title(), position, size);
                ctx.show_viewport_immediate(viewport, builder, |ui, class| window.draw(ui, class));
            }
        }
        for window in self.windows.iter().filter(|w| w.viewport != ViewportId::ROOT) {
            window.show(&ctx);
        }
        // The other windows showing Connections, each with its own state.
        for window in self.library_windows.clone() {
            let builder = app_window("Connections", window.position, window.size);
            let closed = ctx.show_viewport_immediate(window.viewport, builder, |ui, class| {
                self.with_view(window.viewport, |s| s.connections(ui, class)).unwrap_or(false)
            });
            if closed {
                self.save_if_last(&ctx);
                self.views.remove(&window.viewport);
                self.library_windows.retain(|w| w.viewport != window.viewport);
                self.restoring.retain(|(v, _)| *v != window.viewport);
                self.quit_if_none_left(&ctx);
            }
        }
        if let Some(window) = &self.settings_window {
            window.show(&ctx);
        }
        // This window: a workspace, or Connections, or nothing once it's closed.
        if let Some(window) = self.windows.iter().find(|w| w.viewport == ViewportId::ROOT) {
            window.draw(ui, ViewportClass::Root);
        } else {
            self.with_view(ViewportId::ROOT, |s| s.connections(ui, ViewportClass::Root));
        }
    }

    /// The app is ending. On macOS, Quit ends it here without closing its
    /// windows first, so they're saved as they are (WIN-8).
    fn on_exit(&mut self) {
        if let Some(ctx) = self.ctx.clone() {
            self.save_session_now(&ctx);
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

/// A saved connection's SSH password or key passphrase, if it has one.
fn stored_ssh_secret(config: &ConnectionConfig) -> PasswordSource {
    if config.ssh.secret_saved {
        PasswordSource::Stored(model::ssh_secret_id(config.id))
    } else {
        PasswordSource::None
    }
}

async fn resolve_both(
    secrets: Arc<dyn SecretStore>,
    password: PasswordSource,
    ssh: PasswordSource,
) -> Result<(Option<String>, Option<String>), Failure> {
    Ok((resolve_password(secrets.clone(), password).await?, resolve_password(secrets, ssh).await?))
}

async fn resolve_password(
    secrets: Arc<dyn SecretStore>,
    source: PasswordSource,
) -> Result<Option<String>, Failure> {
    match source {
        PasswordSource::Typed(password) => Ok(Some(password)),
        PasswordSource::None => Ok(None),
        PasswordSource::Stored(id) => tokio::task::spawn_blocking(move || secrets.get(id))
            .await
            .map_err(|e| Failure::plain(e.to_string()))?
            .map_err(|e| {
                Failure::new(
                    "The saved password won't open",
                    format!("{e}. Type it in Password to connect; Save keeps it again."),
                )
            }),
    }
}

/// "Connected · PostgreSQL 16.4 · 12 ms" or "Opened shop.db · SQLite 3.46.0 · 2 tables · 1 ms"
fn success_title(config: &ConnectionConfig, probe: &Probe) -> String {
    success_line(config.driver, &config.file.path, probe)
}

fn success_title_for(draft: &Draft, probe: &Probe) -> String {
    success_line(draft.driver, &draft.path, probe)
}

fn success_line(driver: Driver, path: &str, probe: &Probe) -> String {
    match driver {
        Driver::Sqlite => {
            let file = Path::new(path.trim()).file_name().map(|f| f.to_string_lossy().into_owned());
            format!("Opened {} · {}", file.as_deref().unwrap_or("file"), probe.summary())
        }
        Driver::Postgres | Driver::Mysql | Driver::Mariadb => format!("Connected · {}", probe.summary()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The spark's inner corners are rounded: its outline never comes as
    /// close to the middle as the sharp corner did, and its waist is wider.
    #[test]
    fn the_spark_s_inner_corners_are_rounded() {
        let outline = spark_outline();
        let sharp = vec2(25.3, 25.3).length();
        let nearest = outline.iter().map(|p| p.length()).fold(f32::MAX, f32::min);
        assert!(nearest > sharp + 4.0, "{nearest} from the middle; the sharp corner was {sharp}");
        let farthest = outline.iter().map(|p| p.length()).fold(0.0, f32::max);
        assert_eq!(farthest, 112.0, "the tips stay where they were");
    }
}
