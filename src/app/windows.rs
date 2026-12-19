//! Workspace windows. Each shows one connection's workspace with its own
//! database session, so work in one window can't affect another, and closing
//! a window disconnects just that window.
//!
//! Besides the first window, they are egui "deferred" viewports: each
//! repaints on its own, so a grid loading pages in one window doesn't redraw
//! the others. egui runs each window's UI in that window's own pass, so its
//! state sits behind a mutex. The first window draws its workspace in the
//! app's own pass.

use std::sync::{Arc, Mutex};

use egui::{Frame, Margin, Modal, Pos2, RichText, Ui, Vec2, ViewportClass, ViewportCommand, ViewportId};
use uuid::Uuid;

use crate::menu::{self, Command, MenuState};
use crate::theme::{Palette, sans, semibold};
use crate::widgets::{self, Kind};
use crate::workspace::{Action, Workspace};

/// What a window asks of the app. The app handles requests on its next tick,
/// which the window wakes it for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Request {
    ShowLibrary,
    NewConnection,
    Disconnect,
    /// The Connections window, with this window's connection selected.
    EditConnection,
    /// The app quits, once each window with staged edits has said it may (`ConnectApp::serve_exit`).
    Exit,
    NewWindow,
    /// A window on this connection's database of that name, brought forward or opened.
    OpenDatabase(String),
    ShowSettings,
    /// Settings, at its AI section.
    ShowAiSettings,
    /// How SQL runs changed in this window; save it.
    SaveSettings,
    Close,
}

pub(super) struct DataWindow {
    pub viewport: ViewportId,
    pub connection: Uuid,
    /// The database it's on, as the server said; None for SQLite.
    pub database: Option<String>,
    pub state: Arc<Mutex<WindowState>>,
    title: String,
    /// Where it opened and how big, kept so the window stays put as it turns
    /// from Connections to a workspace and back.
    position: Option<Pos2>,
    size: Option<Vec2>,
}

pub(super) struct WindowState {
    pub workspace: Workspace,
    pub requests: Vec<Request>,
    /// Menu items chosen, for this window's next pass.
    pub commands: Vec<Command>,
    title: String,
    /// Asking whether to drop staged edits before closing.
    confirm_close: bool,
    /// Asking whether to drop them so the app can quit.
    confirm_quit: bool,
    /// The answer to that: true to drop them and quit, false to stay.
    pub quit_answer: Option<bool>,
    /// Showing About, from the strip's Help menu.
    about: bool,
    /// Asking whether to drop staged edits before disconnecting.
    confirm_disconnect: bool,
    /// Where the window was, how big, its schema, whether it was in front and
    /// its tabs, as of its last pass: when one changes, the app saves the
    /// windows (WIN-8).
    seen: Option<Seen>,
}

type Seen = (Option<egui::Rect>, Option<egui::Rect>, Option<String>, Option<bool>, u64);

impl DataWindow {
    pub fn new(
        viewport: ViewportId,
        connection: Uuid,
        database: Option<String>,
        workspace: Workspace,
        title: String,
        position: Option<Pos2>,
        size: Option<Vec2>,
    ) -> Self {
        let state = WindowState {
            workspace,
            requests: Vec::new(),
            commands: Vec::new(),
            title: title.clone(),
            confirm_close: false,
            confirm_quit: false,
            quit_answer: None,
            about: false,
            confirm_disconnect: false,
            seen: None,
        };
        Self { viewport, connection, database, state: Arc::new(Mutex::new(state)), title, position, size }
    }

    /// Where the window opened, and how big.
    pub fn placement(&self) -> (Option<Pos2>, Option<Vec2>) {
        (self.position, self.size)
    }

    /// Keeps the window on screen for this pass. The app calls this every pass
    /// for every open window; a window it stops showing is closed.
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn show(&self, ctx: &egui::Context) {
        let builder = super::app_window(&self.title, self.position, self.size);
        let state = Arc::clone(&self.state);
        ctx.show_viewport_deferred(self.viewport, builder, move |ui, class| {
            state.lock().expect("window state").ui(ui, class);
            crate::font_colors::recolor(ui.ctx());
        });
    }

    /// Draws the workspace in `ui`, for the first window, which the app draws itself.
    pub fn draw(&self, ui: &mut Ui, class: ViewportClass) {
        self.state.lock().expect("window state").ui(ui, class);
        crate::font_colors::recolor(ui.ctx());
    }
}

/// What closing, disconnecting or quitting would lose.
fn lost(edits: usize) -> String {
    let (s, have) = if edits == 1 { ("", "hasn't") } else { ("s", "haven't") };
    format!("{edits} staged edit{s} {have} been written to the database and will be lost.")
}

impl WindowState {
    fn ui(&mut self, ui: &mut Ui, class: ViewportClass) {
        let ctx = ui.ctx().clone();
        let p = Palette::of(&ctx);
        // In tests egui draws child windows inside the main one; then the
        // close button and title strip belong to the host window, not this one.
        let native = class != ViewportClass::EmbeddedWindow;

        if native && ctx.input(|i| i.viewport().close_requested()) {
            self.close();
        }
        if native && cfg!(target_os = "macos") {
            super::title_bar(ui, &p, &self.title, false);
        }
        // Windows and Linux have no menu bar of their own. Under the test harness the
        // host window would have it, as with the title strip, but it's tried here.
        if !ctx.os().is_mac() {
            let state = self.menu_state(&ctx);
            self.commands.extend(menu::strip(ui, &p, &state));
            if ctx.input_mut(|i| i.consume_shortcut(&crate::workspace::FULL_SCREEN)) {
                self.commands.push(Command::FullScreen);
            }
        }
        for command in std::mem::take(&mut self.commands) {
            self.run(command, &ctx);
        }
        match self.workspace.ui(ui, &p) {
            Some(Action::ShowLibrary) => self.ask(Request::ShowLibrary),
            Some(Action::NewConnection) => self.ask(Request::NewConnection),
            Some(Action::NewWindow) => self.ask(Request::NewWindow),
            Some(Action::OpenDatabase(name)) => self.ask(Request::OpenDatabase(name)),
            Some(Action::Settings) => self.ask(Request::ShowSettings),
            Some(Action::AiSettings) => self.ask(Request::ShowAiSettings),
            Some(Action::SaveSettings) => self.ask(Request::SaveSettings),
            Some(Action::Close) => self.close(),
            None => {}
        }
        if self.confirm_close || self.confirm_quit {
            self.confirm_close_dialog(&ctx, &p);
        }
        if self.about {
            self.about_dialog(&ctx, &p);
        }
        if self.confirm_disconnect {
            self.confirm_disconnect_dialog(&ctx, &p);
        }
        menu::publish(&ctx, || self.menu_state(&ctx));
        // The app's own passes run with the first window's, which a window
        // moved, resized or brought forward on its own doesn't have.
        let seen = ctx.input(|i| {
            let v = i.viewport();
            let schema = self.workspace.schema_to_keep().map(str::to_owned);
            (v.outer_rect, v.inner_rect, schema, v.focused, self.workspace.tabs_seen())
        });
        if self.seen.replace(seen.clone()).is_some_and(|before| before != seen) {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        if !self.requests.is_empty() {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    fn menu_state(&self, ctx: &egui::Context) -> MenuState {
        if self.confirm_close || self.confirm_quit || self.about || self.confirm_disconnect {
            MenuState::everywhere(ctx)
        } else {
            self.workspace.menu_state(ctx)
        }
    }

    /// Carries out a menu item, from the menu bar or the strip.
    fn run(&mut self, command: Command, ctx: &egui::Context) {
        use Command::*;
        match command {
            Settings => self.ask(Request::ShowSettings),
            Connections => self.ask(Request::ShowLibrary),
            NewConnection => self.ask(Request::NewConnection),
            Disconnect => self.disconnect(),
            EditConnection => self.ask(Request::EditConnection),
            Exit => self.ask(Request::Exit),
            About => self.about = true,
            Notices => crate::notices::open(ctx),
            FullScreen => {
                let on = ctx.input(|i| i.viewport().fullscreen).unwrap_or(false);
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!on));
            }
            Cut => ctx.send_viewport_cmd(ViewportCommand::RequestCut),
            Paste => ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            Copy => {
                // The grid only takes it with the focus.
                self.workspace.menu_command(command, ctx);
                ctx.send_viewport_cmd(ViewportCommand::RequestCopy);
            }
            _ => {
                self.workspace.menu_command(command, ctx);
                if command.presses_key()
                    && let Some(key) = command.shortcut()
                {
                    ctx.input_mut(|i| i.events.push(menu::key_press(key)));
                }
            }
        }
    }

    fn about_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin::same(20));
        let id = egui::Id::unique(("about", &self.title));
        let modal = Modal::new(id).frame(frame).show(ctx, |ui| {
            ui.set_width(280.0);
            ui.label(RichText::new(crate::APP_NAME).font(semibold(15.0)).color(p.fg));
            ui.add_space(2.0);
            let version = format!("Version {}", env!("CARGO_PKG_VERSION"));
            ui.label(RichText::new(version).font(sans(13.0)).color(p.muted));
            ui.add_space(16.0);
            widgets::button_row(ui, |ui| widgets::button(ui, p, Kind::Primary, "OK", true).clicked())
        });
        if modal.inner || modal.should_close() {
            self.about = false;
        }
    }

    /// Asks whether to drop its staged edits so the app can quit.
    pub fn ask_to_quit(&mut self) {
        self.confirm_quit = true;
    }

    /// Whether it's waiting for an answer about quitting.
    pub fn asking_to_quit(&self) -> bool {
        self.confirm_quit
    }

    fn ask(&mut self, request: Request) {
        if !self.requests.contains(&request) {
            self.requests.push(request);
        }
    }

    /// Disconnects now, back to Connections, or asks first when there are
    /// staged edits to lose.
    fn disconnect(&mut self) {
        if self.workspace.staged_edits() > 0 {
            self.confirm_disconnect = true;
        } else {
            self.ask(Request::Disconnect);
        }
    }

    fn confirm_disconnect_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let edits = self.workspace.staged_edits();
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin::same(20));
        let mut choice = None;
        let id = egui::Id::unique(("disconnect-window", &self.title));
        let modal = Modal::new(id).frame(frame).show(ctx, |ui| {
            ui.set_width(380.0);
            let title = format!("Disconnect “{}”?", self.title);
            ui.label(RichText::new(title).font(semibold(15.0)).color(p.fg));
            ui.add_space(2.0);
            ui.label(RichText::new(lost(edits)).font(sans(13.0)).color(p.muted));
            ui.add_space(16.0);
            widgets::button_row(ui, |ui| {
                if widgets::button(ui, p, Kind::Danger, "Disconnect", true).clicked() {
                    choice = Some(true);
                }
                if widgets::button(ui, p, Kind::Outline, "Cancel", true).clicked() {
                    choice = Some(false);
                }
            });
        });
        if choice.is_none() && modal.should_close() {
            choice = Some(false);
        }
        if let Some(disconnect) = choice {
            self.confirm_disconnect = false;
            if disconnect {
                self.ask(Request::Disconnect);
            }
        }
    }

    /// Closes now, or asks first when there are staged edits to lose.
    pub(super) fn close(&mut self) {
        if self.workspace.staged_edits() > 0 {
            self.confirm_close = true;
        } else {
            self.ask(Request::Close);
        }
    }

    /// Asks whether to drop the staged edits, to close the window or, with
    /// `confirm_quit`, for the app to quit.
    fn confirm_close_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let quitting = self.confirm_quit;
        let (title, drop) = if quitting {
            (format!("Quit {}?", crate::APP_NAME), "Discard and quit")
        } else {
            ("Close this window?".to_owned(), "Discard and close")
        };
        let edits = self.workspace.staged_edits();
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin::same(20));
        let mut choice = None;
        let id = egui::Id::unique(("close-window", &self.title, quitting));
        let modal = Modal::new(id).frame(frame).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new(title).font(semibold(15.0)).color(p.fg));
            ui.add_space(2.0);
            ui.label(RichText::new(lost(edits)).font(sans(13.0)).color(p.muted));
            ui.add_space(16.0);
            widgets::button_row(ui, |ui| {
                if widgets::button(ui, p, Kind::Danger, drop, true).clicked() {
                    choice = Some(true);
                }
                if widgets::button(ui, p, Kind::Outline, "Cancel", true).clicked() {
                    choice = Some(false);
                }
            });
        });
        if choice.is_none() && modal.should_close() {
            choice = Some(false);
        }
        match choice {
            Some(answer) if quitting => {
                self.confirm_quit = false;
                self.quit_answer = Some(answer);
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            Some(close) => {
                self.confirm_close = false;
                if close {
                    self.ask(Request::Close);
                }
            }
            None => {}
        }
    }
}
