//! The macOS menu bar. egui draws no native menus, so they come from `muda`,
//! built from the list in `crate::menu`. Choosing an item wakes the app, which
//! acts on it in its next tick.
//!
//! macOS takes a key for its item even when the item is grey, and does nothing
//! with it. So a grey item carries no key: that key reaches the window as it
//! would with no menu at all, and ⌘⌫ still works in a text box. muda can't take
//! a key off an item, so such an item is two in one place, one with the key and
//! lit, one without and grey, and only the one in force is in the menu. macOS adds
//! items of its own to the Window menu, which would throw out where these go, so
//! nothing directly in that menu is swapped (`Command::keeps_key_when_grey`).
//!
//! Other platforms have no app-wide menu bar.

use std::sync::mpsc::Receiver;

use crate::menu::{Command, MenuState};

pub struct MenuBar {
    commands: Receiver<Command>,
    #[cfg(target_os = "macos")]
    bar: mac::Bar,
}

impl MenuBar {
    /// Puts the menu bar in place. Call once, on the main thread, after the
    /// app has launched.
    #[cfg(target_os = "macos")]
    pub fn install(ctx: &egui::Context) -> Result<Self, String> {
        let (bar, commands) = mac::Bar::install(ctx).map_err(|e| e.to_string())?;
        Ok(Self { commands, bar })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn install(_ctx: &egui::Context) -> Result<Self, String> {
        Err("no app-wide menu bar on this platform".into())
    }

    /// Items chosen since the last call.
    pub fn commands(&self) -> Vec<Command> {
        self.commands.try_iter().collect()
    }

    /// Shows what the window in front said.
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    pub fn apply(&mut self, state: &MenuState) {
        #[cfg(target_os = "macos")]
        self.bar.apply(state);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashMap;
    use std::sync::mpsc::{Receiver, channel};

    use egui::{Key, KeyboardShortcut};
    use muda::accelerator::{Accelerator, Code, Modifiers};
    use muda::{
        AboutMetadata, CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
    };

    use crate::menu::{Command, Entry, MenuState, Native, menus};

    /// An item, and the grey twin that stands in for it if it has a key.
    struct Slot {
        command: Command,
        /// Its name in the list.
        title: &'static str,
        parent: Submenu,
        place: usize,
        item: MenuItem,
        grey: Option<MenuItem>,
        lit: bool,
        shown_title: String,
    }

    pub struct Bar {
        /// The menu stays alive as long as the app does.
        _menu: Menu,
        slots: Vec<Slot>,
        checks: Vec<(Command, CheckMenuItem)>,
        /// Submenus, lit when any item in them is.
        subs: Vec<(Submenu, Vec<Command>)>,
        last: Option<MenuState>,
    }

    impl Bar {
        pub fn install(ctx: &egui::Context) -> muda::Result<(Self, Receiver<Command>)> {
            let menu = Menu::new();
            let mut bar = Bar {
                _menu: menu.clone(),
                slots: Vec::new(),
                checks: Vec::new(),
                subs: Vec::new(),
                last: None,
            };
            let mut ids = HashMap::new();
            let mut window_menu = None;
            let mut help_menu = None;
            for list in menus(true) {
                // Named exactly "Edit", it would get what macOS adds there: Writing Tools,
                // AutoFill, Dictation and Emoji. They're for native text boxes, and egui's
                // aren't, so an invisible character keeps them out.
                let title = if list.title == "Edit" { "Edit\u{2060}" } else { list.title };
                let submenu = Submenu::new(title, true);
                bar.add(&submenu, &list.entries, &mut ids)?;
                menu.append(&submenu)?;
                match list.title {
                    "Window" => window_menu = Some(submenu),
                    "Help" => help_menu = Some(submenu),
                    _ => {}
                }
            }
            menu.init_for_nsapp();
            // These two get what macOS adds: the open windows, and the search box.
            if let Some(submenu) = window_menu {
                submenu.set_as_windows_menu_for_nsapp();
            }
            if let Some(submenu) = help_menu {
                submenu.set_as_help_menu_for_nsapp();
            }

            let (tx, commands) = channel();
            let ctx = ctx.clone();
            MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
                if let Some(command) = ids.get(event.id()) {
                    let _ = tx.send(*command);
                    // The Connections window may be hidden; its logic still runs.
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            }));
            Ok((bar, commands))
        }

        fn add(
            &mut self,
            parent: &Submenu,
            entries: &[Entry],
            ids: &mut HashMap<MenuId, Command>,
        ) -> muda::Result<()> {
            for (place, entry) in entries.iter().enumerate() {
                match entry {
                    Entry::Item(command, title) => {
                        let id = format!("{command:?}");
                        ids.insert(MenuId::new(&id), *command);
                        // All grey until the window in front says otherwise.
                        let keyed = key_of(*command);
                        let item = MenuItem::with_id(
                            &id,
                            title,
                            command.keeps_key_when_grey() || keyed.is_some(),
                            None,
                        );
                        if let Some(key) = keyed {
                            item.set_accelerator(Some(accelerator(&key)))?;
                        }
                        let grey = keyed
                            .filter(|_| !command.keeps_key_when_grey())
                            .map(|_| MenuItem::new(title, false, None));
                        match &grey {
                            Some(grey) => parent.append(grey)?,
                            None => parent.append(&item)?,
                        }
                        self.slots.push(Slot {
                            command: *command,
                            title,
                            parent: parent.clone(),
                            place,
                            item,
                            grey,
                            lit: command.keeps_key_when_grey(),
                            shown_title: (*title).to_owned(),
                        });
                    }
                    Entry::Check(command, title) => {
                        let id = format!("{command:?}");
                        ids.insert(MenuId::new(&id), *command);
                        let item = CheckMenuItem::with_id(&id, title, false, false, None);
                        parent.append(&item)?;
                        self.checks.push((*command, item));
                    }
                    Entry::Sub(title, inner) => {
                        let submenu = Submenu::new(title, false);
                        self.add(&submenu, inner, ids)?;
                        parent.append(&submenu)?;
                        self.subs.push((submenu, commands_in(inner)));
                    }
                    Entry::Separator => parent.append(&PredefinedMenuItem::separator())?,
                    Entry::Native(native) => parent.append(&native_item(*native))?,
                }
            }
            Ok(())
        }

        pub fn apply(&mut self, state: &MenuState) {
            if self.last.as_ref() == Some(state) {
                // A click ticks a check item on its own; the state may say otherwise.
                self.apply_checks(state);
                return;
            }
            for slot in &mut self.slots {
                let lit = state.is_lit(slot.command);
                let title = state.name_of(slot.command).unwrap_or(slot.title);
                if slot.shown_title != title {
                    slot.item.set_text(title);
                    if let Some(grey) = &slot.grey {
                        grey.set_text(title);
                    }
                    slot.shown_title = title.to_owned();
                }
                if slot.lit == lit {
                    continue;
                }
                slot.lit = lit;
                match &slot.grey {
                    None => slot.item.set_enabled(lit),
                    Some(grey) => {
                        let (going, coming) = if lit { (grey, &slot.item) } else { (&slot.item, grey) };
                        // Failing would leave it as it was, which is no worse than a stale item.
                        let _ = slot.parent.remove(going);
                        let _ = slot.parent.insert(coming, slot.place);
                    }
                }
            }
            self.apply_checks(state);
            for (submenu, commands) in &self.subs {
                submenu.set_enabled(commands.iter().any(|c| state.is_lit(*c)));
            }
            self.last = Some(state.clone());
        }

        fn apply_checks(&self, state: &MenuState) {
            for (command, item) in &self.checks {
                item.set_enabled(state.is_lit(*command));
                let ticked = state.is_ticked(*command);
                if item.is_checked() != ticked {
                    item.set_checked(ticked);
                }
            }
        }
    }

    fn commands_in(entries: &[Entry]) -> Vec<Command> {
        entries
            .iter()
            .filter_map(|e| match e {
                Entry::Item(c, _) | Entry::Check(c, _) => Some(*c),
                _ => None,
            })
            .collect()
    }

    fn native_item(native: Native) -> PredefinedMenuItem {
        match native {
            Native::About => PredefinedMenuItem::about(
                Some("About OttoSQL"),
                Some(AboutMetadata {
                    name: Some(crate::APP_NAME.into()),
                    version: Some(env!("CARGO_PKG_VERSION").into()),
                    icon: about_icon(),
                    ..Default::default()
                }),
            ),
            Native::Services => PredefinedMenuItem::services(None),
            Native::Hide => PredefinedMenuItem::hide(Some("Hide OttoSQL")),
            Native::HideOthers => PredefinedMenuItem::hide_others(None),
            Native::ShowAll => PredefinedMenuItem::show_all(None),
            Native::FullScreen => PredefinedMenuItem::fullscreen(Some("Enter Full Screen")),
            Native::Minimize => PredefinedMenuItem::minimize(None),
            Native::Zoom => PredefinedMenuItem::maximize(Some("Zoom")),
            Native::BringAllToFront => PredefinedMenuItem::bring_all_to_front(None),
        }
    }

    /// The app's icon for the About panel. Outside a bundle macOS has none of its
    /// own to show there, and draws a generic one.
    fn about_icon() -> Option<muda::Icon> {
        let icon = crate::app::app_icon();
        muda::Icon::from_rgba(icon.rgba.clone(), icon.width, icon.height).ok()
    }

    /// Quit's key: macOS's own, which no window has.
    const QUIT: KeyboardShortcut = KeyboardShortcut::new(egui::Modifiers::MAC_CMD, Key::Q);

    /// An item's key in the menu bar.
    fn key_of(command: Command) -> Option<KeyboardShortcut> {
        command.shortcut().or((command == Command::Exit).then_some(QUIT))
    }

    /// An egui shortcut as macOS's key for the item.
    fn accelerator(shortcut: &KeyboardShortcut) -> Accelerator {
        let m = shortcut.modifiers;
        let mut mods = Modifiers::empty();
        if m.command || m.mac_cmd {
            mods |= Modifiers::META;
        }
        if m.shift {
            mods |= Modifiers::SHIFT;
        }
        if m.alt {
            mods |= Modifiers::ALT;
        }
        if m.ctrl {
            mods |= Modifiers::CONTROL;
        }
        Accelerator::new(mods, code(shortcut.logical_key))
    }

    fn code(key: Key) -> Code {
        match key {
            Key::A => Code::KeyA,
            Key::B => Code::KeyB,
            Key::C => Code::KeyC,
            Key::D => Code::KeyD,
            Key::E => Code::KeyE,
            Key::F => Code::KeyF,
            Key::I => Code::KeyI,
            Key::K => Code::KeyK,
            Key::L => Code::KeyL,
            Key::M => Code::KeyM,
            Key::N => Code::KeyN,
            Key::P => Code::KeyP,
            Key::Q => Code::KeyQ,
            Key::R => Code::KeyR,
            Key::S => Code::KeyS,
            Key::T => Code::KeyT,
            Key::V => Code::KeyV,
            Key::W => Code::KeyW,
            Key::X => Code::KeyX,
            Key::Y => Code::KeyY,
            Key::Z => Code::KeyZ,
            Key::Num1 => Code::Digit1,
            Key::Num2 => Code::Digit2,
            Key::Num3 => Code::Digit3,
            Key::Num4 => Code::Digit4,
            Key::Num5 => Code::Digit5,
            Key::Num6 => Code::Digit6,
            Key::Num7 => Code::Digit7,
            Key::Num8 => Code::Digit8,
            Key::Num9 => Code::Digit9,
            Key::Comma => Code::Comma,
            Key::Period => Code::Period,
            Key::OpenBracket => Code::BracketLeft,
            Key::CloseBracket => Code::BracketRight,
            Key::Enter => Code::Enter,
            Key::Backspace => Code::Backspace,
            Key::ArrowLeft => Code::ArrowLeft,
            Key::ArrowRight => Code::ArrowRight,
            Key::Space => Code::Space,
            other => unreachable!("no menu item uses {other:?}"),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn check(entries: &[Entry]) {
            for entry in entries {
                match entry {
                    Entry::Item(command, _) => {
                        if let Some(key) = key_of(*command) {
                            accelerator(&key);
                        }
                    }
                    Entry::Sub(_, inner) => check(inner),
                    _ => {}
                }
            }
        }

        #[test]
        fn the_about_panel_has_the_app_s_icon() {
            assert!(about_icon().is_some());
        }

        #[test]
        fn every_item_s_key_has_a_macos_key() {
            for list in menus(true) {
                check(&list.entries);
            }
        }
    }
}
