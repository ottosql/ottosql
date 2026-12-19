//! What the menus hold: every item, in order, with its key (proposal 19,
//! design/menus-screen.html). macOS shows them in its menu bar (`app::menu`), and
//! data windows on Windows and Linux in a strip of their own (`strip`). The window
//! in front says which items can act, by publishing a `MenuState`.
//!
//! An item with a key does what its key does: choosing it presses the key in the
//! window in front, so the two can't drift apart. An item without one is the
//! window's to carry out.

use std::collections::{BTreeMap, BTreeSet};

use egui::{
    Button, Event, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers, Panel, Popup, Ui, ViewportId,
};

use crate::theme::Palette;
use crate::{app, editor, grid, widgets, workspace};

const CUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::X);
const PASTE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::V);

/// What a menu item asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Command {
    Settings,
    NewConnection,
    NewQuery,
    NewWindow,
    /// Into the table in front or picked, or a new one (WS-13).
    Import,
    /// The tab in front, or the table picked in the list (proposal 22).
    Export,
    CloseTab,
    CloseWindow,
    Undo,
    Redo,
    Commit,
    Preview,
    Discard,
    Cut,
    Copy,
    Paste,
    SelectAll,
    /// Search Connections, in the Connections window.
    Find,
    /// Round a table's rows, its structure and its diagram, named for where it goes next.
    Flip,
    SectionsList,
    SectionsTabs,
    DdlPanel,
    AiPanel,
    Refresh,
    Filters,
    NextPage,
    PreviousPage,
    AddRow,
    DuplicateRow,
    DeleteRows,
    OpenEditor,
    SetNull,
    SetEmpty,
    Revert,
    AddColumn,
    AddIndex,
    AddForeignKey,
    AddCheck,
    /// A table that doesn't exist yet, in a tab on its Structure (2026-12-12).
    NewTable,
    RenameTable,
    TruncateTable,
    DeleteTable,
    Run,
    RunAll,
    Stop,
    Complete,
    /// The History tab (QRY-15).
    History,
    Connect,
    OpenInNewWindow,
    Disconnect,
    EditConnection,
    Save,
    Test,
    Duplicate,
    Delete,
    NextTab,
    PreviousTab,
    /// The tab at this place, from 1.
    Tab(u8),
    Connections,
    /// On macOS the system has these three: the strip's own.
    FullScreen,
    Exit,
    About,
    /// Help → Third-Party Notices: the page the packages carry, in the browser.
    Notices,
}

impl Command {
    /// The item's key, if it has one.
    pub fn shortcut(self) -> Option<KeyboardShortcut> {
        use Command::*;
        Some(match self {
            Settings => workspace::SETTINGS,
            NewConnection => workspace::NEW_CONNECTION,
            NewQuery => workspace::NEW_QUERY,
            NewWindow => workspace::NEW_WINDOW,
            Import => workspace::IMPORT,
            Export => workspace::EXPORT,
            CloseTab => workspace::CLOSE,
            CloseWindow => workspace::CLOSE_WINDOW,
            Undo => grid::UNDO,
            Redo => grid::REDO,
            Commit => workspace::COMMIT,
            Preview => workspace::PREVIEW_SQL,
            Discard => workspace::DISCARD,
            Cut => CUT,
            Copy => grid::COPY,
            Paste => PASTE,
            SelectAll => grid::SELECT_ALL,
            Find => app::FIND,
            Flip => workspace::STRUCTURE,
            DdlPanel => workspace::DDL_PANEL,
            AiPanel => workspace::AI_PANEL,
            Refresh => workspace::REFRESH,
            Filters => workspace::FILTERS,
            NextPage => workspace::NEXT_PAGE,
            PreviousPage => workspace::PREVIOUS_PAGE,
            AddRow => grid::ADD_ROW,
            DuplicateRow => grid::DUPLICATE_ROW,
            DeleteRows => grid::DELETE_ROWS,
            OpenEditor => grid::OPEN_EDITOR,
            SetNull => grid::SET_NULL,
            Run => editor::RUN,
            RunAll => editor::RUN_ALL,
            Stop => workspace::STOP,
            Complete => editor::COMPLETE,
            History => workspace::HISTORY,
            Save => app::SAVE,
            NextTab => workspace::NEXT_TAB,
            PreviousTab => workspace::PREVIOUS_TAB,
            Tab(place) => workspace::GO_TO_TAB[usize::from(place) - 1],
            Connections => workspace::SHOW_LIBRARY,
            FullScreen => workspace::FULL_SCREEN,
            _ => return None,
        })
    }

    /// Whether choosing it presses its key in the window in front. The app
    /// carries out the rest itself, whichever window that is.
    pub fn presses_key(self) -> bool {
        use Command::*;
        let app_does =
            matches!(self, Settings | NewConnection | Connections | Cut | Copy | Paste | FullScreen);
        !app_does && self.shortcut().is_some()
    }

    /// Whether its key can stay on it while it's grey. macOS swallows such a key,
    /// which is no loss if it means nothing else; any other grey item gives its
    /// key up, so that the key reaches the window.
    pub fn keeps_key_when_grey(self) -> bool {
        use Command::*;
        matches!(self, NextTab | PreviousTab | Settings | NewConnection | Connections | Exit)
    }
}

/// A line in a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Native {
    About,
    Services,
    Hide,
    HideOthers,
    ShowAll,
    FullScreen,
    Minimize,
    Zoom,
    BringAllToFront,
}

#[derive(Clone, Debug)]
pub enum Entry {
    Item(Command, &'static str),
    /// Ticked when it's the choice in force.
    Check(Command, &'static str),
    Sub(&'static str, Vec<Entry>),
    Separator,
    /// One the system provides.
    Native(Native),
}

pub struct Menu {
    pub title: &'static str,
    pub entries: Vec<Entry>,
}

/// The menus, in order. `mac` adds what only macOS has: its app menu, and the
/// window controls it expects to find. Third-Party Notices only where this copy
/// came with the page (`notices::page`).
pub fn menus(mac: bool) -> Vec<Menu> {
    menus_with(mac, crate::notices::page().is_some())
}

/// [`menus`], told whether there's a notices page to offer.
pub fn menus_with(mac: bool, notices: bool) -> Vec<Menu> {
    use Command::*;
    use Entry::{Check, Item, Separator as Line, Sub};
    use Native as N;
    let system = |n| Entry::Native(n);
    const TABS: [&str; 9] = ["Tab 1", "Tab 2", "Tab 3", "Tab 4", "Tab 5", "Tab 6", "Tab 7", "Tab 8", "Tab 9"];

    let mut all = Vec::new();
    if mac {
        all.push(Menu {
            title: crate::APP_NAME,
            entries: vec![
                system(N::About),
                Line,
                Item(Settings, "Settings…"),
                Line,
                system(N::Services),
                Line,
                system(N::Hide),
                system(N::HideOthers),
                system(N::ShowAll),
                Line,
                // Our own, not the system's: that one quits without asking
                // about staged edits (found 2026-11-14).
                Item(Exit, "Quit OttoSQL"),
            ],
        });
    }
    all.push(Menu {
        title: "File",
        entries: vec![
            Item(NewConnection, "New Connection"),
            Item(NewQuery, "New Query Tab"),
            Item(NewWindow, "New Window"),
            Line,
            Item(Import, "Import…"),
            Item(Export, "Export…"),
            Line,
            Item(CloseTab, "Close Tab"),
            Item(CloseWindow, "Close Window"),
        ],
    });
    if !mac {
        // What macOS keeps in its app menu.
        if let Some(file) = all.last_mut() {
            file.entries.extend([Line, Item(Settings, "Settings…"), Item(Exit, "Exit")]);
        }
    }
    all.push(Menu {
        title: "Edit",
        entries: vec![
            Item(Undo, "Undo"),
            Item(Redo, "Redo"),
            Line,
            Item(Commit, "Commit"),
            Item(Preview, "Preview SQL"),
            Item(Discard, "Discard Changes…"),
            Line,
            Item(Cut, "Cut"),
            Item(Copy, "Copy"),
            Item(Paste, "Paste"),
            Item(SelectAll, "Select All"),
            Line,
            Item(Find, "Search Connections"),
        ],
    });
    let mut view = vec![
        Item(Flip, "Show Structure"),
        Sub("Structure Sections", vec![Check(SectionsList, "List"), Check(SectionsTabs, "Tabs")]),
        Line,
        Item(DdlPanel, "Hide DDL Panel"),
        Item(AiPanel, "Show AI Panel"),
        Line,
        Item(Refresh, "Refresh"),
    ];
    if mac {
        view.extend([Line, system(N::FullScreen)]);
    } else {
        view.extend([Line, Item(FullScreen, "Enter Full Screen")]);
    }
    all.push(Menu { title: "View", entries: view });
    all.push(Menu {
        title: "Table",
        entries: vec![
            Item(Filters, "Where"),
            Item(NextPage, "Next Page"),
            Item(PreviousPage, "Previous Page"),
            Line,
            // SQL's word, as the strip's + Insert (2026-11-14; Add Row before).
            Item(AddRow, "Insert Row"),
            Item(DuplicateRow, "Duplicate Row"),
            Item(DeleteRows, "Delete Row"),
            Line,
            Item(OpenEditor, "Open in Editor"),
            Item(SetNull, "Set to NULL"),
            Item(SetEmpty, "Set to Empty"),
            Item(Revert, "Revert Cell"),
            Line,
            Sub(
                "Add to Structure",
                vec![
                    Item(AddColumn, "Column"),
                    Item(AddIndex, "Index"),
                    Item(AddForeignKey, "Foreign Key"),
                    Item(AddCheck, "Check"),
                ],
            ),
            Line,
            Item(NewTable, "New Table…"),
            Item(RenameTable, "Rename Table…"),
            Item(TruncateTable, "Truncate Table…"),
            Item(DeleteTable, "Delete Table…"),
        ],
    });
    all.push(Menu {
        title: "Query",
        entries: vec![
            Item(Run, "Run Current"),
            Item(RunAll, "Run All"),
            Item(Stop, "Stop"),
            Line,
            Item(Complete, "Autocomplete"),
            Line,
            Item(History, "History"),
        ],
    });
    all.push(Menu {
        title: "Connection",
        entries: vec![
            Item(Connect, "Connect"),
            Item(OpenInNewWindow, "Open in New Window"),
            Item(Disconnect, "Disconnect"),
            Line,
            Item(EditConnection, "Edit Connection…"),
            Item(Save, "Save Connection"),
            Item(Test, "Test Connection"),
            Item(Duplicate, "Duplicate Connection"),
            Item(Delete, "Delete Connection…"),
        ],
    });
    let mut window = Vec::new();
    if mac {
        window.extend([system(N::Minimize), system(N::Zoom), Line]);
    }
    window.extend([
        Item(NextTab, "Next Tab"),
        Item(PreviousTab, "Previous Tab"),
        Sub("Go to Tab", (1..=9).map(|n| Item(Tab(n), TABS[usize::from(n) - 1])).collect()),
        Line,
        Item(Connections, "Connections"),
    ]);
    if mac {
        window.extend([Line, system(N::BringAllToFront)]);
    }
    all.push(Menu { title: "Window", entries: window });
    // On macOS the system gives Help a box that finds any item, and About is in
    // the app menu; elsewhere About comes last, as Windows apps have it.
    let mut help = Vec::new();
    if notices {
        help.push(Item(Notices, "Third-Party Notices"));
    }
    if !mac {
        if notices {
            help.push(Line);
        }
        help.push(Item(About, "About OttoSQL"));
    }
    all.push(Menu { title: "Help", entries: help });
    all
}

/// What the window in front says about the items: which can act, and the
/// names that follow what's on screen. Anything it doesn't mention is grey.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuState {
    lit: BTreeSet<Command>,
    ticked: BTreeSet<Command>,
    names: BTreeMap<Command, String>,
}

impl MenuState {
    /// What any window offers: the app's own windows, and what a text box can do.
    pub fn everywhere(ctx: &egui::Context) -> Self {
        use Command::*;
        let mut state = Self::default();
        for command in [Settings, NewConnection, Connections, FullScreen, Exit, About, Notices] {
            state.light(command, true);
        }
        if ctx.input(|i| i.viewport().fullscreen).unwrap_or(false) {
            state.name(FullScreen, "Exit Full Screen");
        }
        let typing = ctx.text_edit_focused();
        for command in [Undo, Redo, Cut, Copy, Paste, SelectAll] {
            state.light(command, typing);
        }
        state
    }

    pub fn light(&mut self, command: Command, on: bool) {
        if on {
            self.lit.insert(command);
        } else {
            self.lit.remove(&command);
        }
    }

    pub fn tick(&mut self, command: Command, on: bool) {
        if on {
            self.ticked.insert(command);
        } else {
            self.ticked.remove(&command);
        }
    }

    pub fn name(&mut self, command: Command, name: impl Into<String>) {
        self.names.insert(command, name.into());
    }

    pub fn is_lit(&self, command: Command) -> bool {
        self.lit.contains(&command)
    }

    pub fn is_ticked(&self, command: Command) -> bool {
        self.ticked.contains(&command)
    }

    /// The name it goes by now, if that isn't the one in the menu's list.
    pub fn name_of(&self, command: Command) -> Option<&str> {
        self.names.get(&command).map(String::as_str)
    }

    /// What's lit, in the order of `Command`.
    pub fn lit(&self) -> impl Iterator<Item = Command> + '_ {
        self.lit.iter().copied()
    }
}

/// The window in front, and what it said last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Front {
    pub viewport: ViewportId,
    pub state: MenuState,
}

fn front_id() -> Id {
    Id::unique("ottosql-menu-front")
}

/// Says what the items can do, if this window is the one in front; the app
/// applies it on its next tick, which a change wakes it for.
pub fn publish(ctx: &egui::Context, state: impl FnOnce() -> MenuState) {
    if !ctx.input(|i| i.viewport().focused.unwrap_or(false)) {
        return;
    }
    let front = Front { viewport: ctx.viewport_id(), state: state() };
    if ctx.data(|d| d.get_temp::<Front>(front_id())).as_ref() != Some(&front) {
        ctx.data_mut(|d| d.insert_temp(front_id(), front));
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

pub fn front(ctx: &egui::Context) -> Option<Front> {
    ctx.data(|d| d.get_temp(front_id()))
}

/// The key press that does what an item does.
pub fn key_press(shortcut: KeyboardShortcut) -> Event {
    let mut modifiers = shortcut.modifiers;
    modifiers.mac_cmd = modifiers.command && cfg!(target_os = "macos");
    Event::Key { key: shortcut.logical_key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn windows_id() -> Id {
    Id::unique("ottosql-open-windows")
}

/// The data windows open, for the strip's Window menu; macOS keeps its own list.
pub fn set_open_windows(ctx: &egui::Context, windows: Vec<(ViewportId, String)>) {
    ctx.data_mut(|d| d.insert_temp(windows_id(), windows));
}

/// The menus as a strip in the window, for Windows and Linux, which have no
/// menu bar of their own. It's drawn like the right-click menus. Alt and a menu's
/// first letter opens that menu. Returns the item chosen.
pub fn strip(ui: &mut Ui, p: &Palette, state: &MenuState) -> Option<Command> {
    let mut chosen = None;
    Panel::top("menu-strip")
        .exact_size(26.0)
        .resizable(false)
        .frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(6, 0)))
        .show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                for menu in menus(false) {
                    let shown = ui.menu_button(menu.title, |ui| {
                        compact(ui);
                        entries(ui, &menu.entries, state, &mut chosen);
                        if menu.title == "Window" {
                            open_windows(ui);
                        }
                        widgets::menu_width(ui);
                    });
                    let letter = menu.title.get(..1).and_then(Key::from_name);
                    if let Some(letter) = letter
                        && ui.input_mut(|i| i.consume_key(Modifiers::ALT, letter))
                    {
                        Popup::open_id(ui.ctx(), Popup::default_response_id(&shown.response));
                    }
                }
            });
        });
    chosen
}

/// Rows short enough that the longest menu fits the smallest window.
fn compact(ui: &mut Ui) {
    let spacing = ui.spacing_mut();
    spacing.interact_size.y = 24.0;
    spacing.item_spacing.y = 1.0;
}

fn entries(ui: &mut Ui, list: &[Entry], state: &MenuState, chosen: &mut Option<Command>) {
    for entry in list {
        match entry {
            Entry::Item(command, title) => {
                let name = state.name_of(*command).unwrap_or(title);
                let keys =
                    command.shortcut().map_or_else(String::new, |s| widgets::shortcut_label(ui.ctx(), &s));
                if widgets::menu_item(ui, name, keys, state.is_lit(*command)) {
                    *chosen = Some(*command);
                    ui.close();
                }
            }
            Entry::Check(command, title) => {
                let button = Button::new(*title).selected(state.is_ticked(*command));
                if ui.add_enabled(state.is_lit(*command), button).clicked() {
                    *chosen = Some(*command);
                    ui.close();
                }
            }
            Entry::Sub(title, inner) => {
                let lit = inner
                    .iter()
                    .any(|e| matches!(e, Entry::Item(c, _) | Entry::Check(c, _) if state.is_lit(*c)));
                ui.add_enabled_ui(lit, |ui| {
                    let button = Button::new(*title).right_text(widgets::submenu_chevron());
                    egui::containers::menu::SubMenuButton::from_button(button).ui(ui, |ui| {
                        compact(ui);
                        entries(ui, inner, state, chosen);
                        widgets::menu_width(ui);
                    });
                });
            }
            Entry::Separator => {
                ui.separator();
            }
            Entry::Native(_) => {}
        }
    }
}

fn open_windows(ui: &mut Ui) {
    let windows = ui.ctx().data(|d| d.get_temp::<Vec<(ViewportId, String)>>(windows_id()));
    let Some(windows) = windows.filter(|w| !w.is_empty()) else { return };
    ui.separator();
    let here = ui.ctx().viewport_id();
    for (viewport, title) in windows {
        if ui.add(Button::new(title).selected(viewport == here)).clicked() {
            ui.ctx().send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
            ui.close();
        }
    }
}
