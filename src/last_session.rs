//! What was open when the app last ran, saved as `session.json` beside the
//! connection library and opened again at launch (REQUIREMENTS.md WIN-8):
//! each workspace window's connection, database, schema and place on screen,
//! and its tabs, query tabs with their SQL. Owner-only, as the passwords file
//! is, for that SQL.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use egui::{Rect, vec2};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::library::Library;
use crate::settings::RowLimit;

/// The strip at a window's top it's dragged by, and how much of it must be
/// on a screen for that.
const TITLE_STRIP: f32 = 28.0;
const GRIP: f32 = 100.0;

/// The screens, in points, the main one first with its top left at 0,0, as
/// windows are placed; none where that isn't known yet, and then saved
/// windows go where they were (WIN-8).
#[cfg(target_os = "macos")]
pub fn screens() -> Vec<Rect> {
    use core_graphics::display::CGDisplay;
    let mut ids = CGDisplay::active_displays().unwrap_or_default();
    // The main one first, which Quartz's list has first too.
    ids.sort_by_key(|&id| id != CGDisplay::main().id);
    let rect = |id| {
        let b = CGDisplay::new(id).bounds();
        Rect::from_min_size(
            egui::pos2(b.origin.x as f32, b.origin.y as f32),
            vec2(b.size.width as f32, b.size.height as f32),
        )
    };
    ids.into_iter().map(rect).collect()
}

#[cfg(not(target_os = "macos"))]
pub fn screens() -> Vec<Rect> {
    Vec::new()
}

/// The windows open, the one that goes in the app's first window first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub windows: Vec<SavedWindow>,
    /// Which of them was in front.
    pub front: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub connection: Uuid,
    /// As the server named it; `None` for SQLite.
    #[serde(default)]
    pub database: Option<String>,
    /// The schema its list showed, on PostgreSQL with more than one.
    #[serde(default)]
    pub schema: Option<String>,
    /// Its frame's top left, in points.
    #[serde(default)]
    pub position: Option<[f32; 2]>,
    /// Its inside's size, in points.
    #[serde(default)]
    pub size: Option<[f32; 2]>,
    /// Its tabs, in order.
    #[serde(default)]
    pub tabs: Vec<SavedTab>,
    /// Which of them was in front.
    #[serde(default)]
    pub active: Option<usize>,
}

/// A tab, to open again. What it showed isn't kept, only what it was: a
/// table's rows are read again, and a query isn't run again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tab", rename_all = "lowercase")]
pub enum SavedTab {
    /// A table or view, on the view it showed, with the Where filter and
    /// sort it ran.
    Table {
        #[serde(default)]
        schema: Option<String>,
        name: String,
        #[serde(default)]
        view: TableView,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        filter: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        order: String,
    },
    /// A query tab, "Query <number>", and its SQL.
    Query {
        number: u64,
        #[serde(default)]
        sql: String,
        limit: RowLimit,
    },
    /// A function, procedure or sequence, by its kind's noun ("function").
    Object {
        kind: String,
        schema: String,
        name: String,
        /// Its argument types, where the name is used more than once.
        #[serde(default)]
        overload: Option<String>,
    },
    /// The History tab (QRY-15).
    History,
}

/// Which view a table tab showed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TableView {
    #[default]
    Data,
    Structure,
    Diagram,
}

impl Saved {
    /// Without the windows on connections since deleted.
    pub fn known(mut self, library: &Library) -> Self {
        let front = self.front.and_then(|i| self.windows.get(i)).cloned();
        self.windows.retain(|w| library.get(w.connection).is_some());
        self.front = front.and_then(|f| self.windows.iter().position(|w| *w == f));
        self
    }

    /// With each window that's no longer on one of `screens` moved onto one:
    /// a screen it was on may have gone. Unchanged when they aren't known.
    pub fn on_screens(mut self, screens: &[Rect]) -> Self {
        for window in &mut self.windows {
            window.keep_on(screens);
        }
        self
    }
}

impl SavedWindow {
    /// A window on `connection`, with nothing else known about it.
    pub fn on(connection: Uuid) -> Self {
        Self {
            connection,
            database: None,
            schema: None,
            position: None,
            size: None,
            tabs: Vec::new(),
            active: None,
        }
    }

    /// Moves it onto the screen most of it is on, or the main one, unless
    /// enough of its title strip is on one to drag it by.
    fn keep_on(&mut self, screens: &[Rect]) {
        let (Some(position), Some(main)) = (self.position(), screens.first()) else { return };
        let size = self.size().unwrap_or(vec2(1200.0, 800.0));
        let strip = Rect::from_min_size(position, vec2(size.x, TITLE_STRIP));
        let reachable = screens.iter().any(|screen| {
            let on = screen.intersect(strip);
            on.width() >= GRIP.min(size.x) && on.height() >= TITLE_STRIP
        });
        if reachable {
            return;
        }
        let window = Rect::from_min_size(position, size);
        let overlap = |screen: &&Rect| screen.intersect(window).area();
        let screen =
            screens.iter().filter(|s| s.intersects(window)).max_by(|a, b| overlap(a).total_cmp(&overlap(b)));
        let screen = screen.unwrap_or(main);
        let size = size.min(screen.size());
        let position = position.clamp(screen.min, screen.max - size);
        self.position = Some([position.x.round(), position.y.round()]);
        self.size = self.size.map(|_| [size.x.round(), size.y.round()]);
    }

    pub fn position(&self) -> Option<egui::Pos2> {
        self.position.map(|[x, y]| egui::pos2(x, y))
    }

    pub fn size(&self) -> Option<egui::Vec2> {
        self.size.map(|[w, h]| egui::vec2(w, h))
    }
}

/// Where the windows are saved, and what was written there last.
pub struct LastSession {
    /// `None` keeps them in memory (tests).
    path: Option<PathBuf>,
    written: Saved,
}

impl LastSession {
    pub fn in_memory() -> Self {
        Self { path: None, written: Saved::default() }
    }

    /// `session.json` in the same folder as the library file.
    pub fn beside(library: &Path) -> PathBuf {
        library.with_file_name("session.json")
    }

    /// The file, and the windows it holds. A missing file holds none; an
    /// unreadable one none too, with a warning, and is replaced on the next save.
    pub fn load(path: PathBuf) -> (Self, Saved, Option<String>) {
        let mut last = Self { path: Some(path.clone()), written: Saved::default() };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (last, Saved::default(), None),
            Err(e) => {
                return (last, Saved::default(), Some(format!("Couldn't read {}: {e}", path.display())));
            }
        };
        match serde_json::from_str::<Saved>(&text) {
            Ok(saved) => {
                last.written = saved.clone();
                (last, saved, None)
            }
            Err(e) => {
                let warning = format!("session.json was unreadable ({e}); no windows were reopened");
                (last, Saved::default(), Some(warning))
            }
        }
    }

    /// What was written last, or read at launch.
    pub fn written(&self) -> &Saved {
        &self.written
    }

    /// Writes `saved` unless it's what's there already.
    pub fn save(&mut self, saved: &Saved) -> io::Result<()> {
        if *saved == self.written {
            return Ok(());
        }
        if let Some(path) = &self.path {
            let json = serde_json::to_string_pretty(saved).map_err(io::Error::other)?;
            crate::secrets::write_private(path, &json)?;
        }
        self.written = saved.clone();
        Ok(())
    }

    /// Removes the file: nothing is to be reopened.
    pub fn forget(&mut self) -> io::Result<()> {
        self.written = Saved::default();
        match &self.path {
            Some(path) => match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(connection: Uuid, database: &str) -> SavedWindow {
        SavedWindow {
            database: Some(database.into()),
            schema: Some("pgboss".into()),
            position: Some([120.0, 80.0]),
            size: Some([1200.0, 800.0]),
            ..SavedWindow::on(connection)
        }
    }

    #[test]
    fn saves_and_loads_the_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = LastSession::beside(&dir.path().join("connections.json"));
        let (mut last, saved, warning) = LastSession::load(path.clone());
        assert_eq!((saved, warning), (Saved::default(), None));

        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let saved = Saved { windows: vec![window(a, "math_db"), window(b, "shop")], front: Some(1) };
        last.save(&saved).unwrap();
        let (_, loaded, warning) = LastSession::load(path.clone());
        assert_eq!((loaded, warning), (saved, None));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }

        last.forget().unwrap();
        assert!(!path.exists());
        assert_eq!(LastSession::load(path).1, Saved::default());
    }

    /// Unreadable: nothing reopens, and it says so. Missing keys take their
    /// defaults, so a file from before a key was added loads.
    #[test]
    fn a_broken_file_reopens_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = LastSession::beside(&dir.path().join("connections.json"));
        fs::write(&path, "{ not json").unwrap();
        let (_, saved, warning) = LastSession::load(path.clone());
        assert_eq!(saved, Saved::default());
        assert!(warning.unwrap().starts_with("session.json was unreadable"));

        let id = Uuid::new_v4();
        fs::write(&path, format!(r#"{{ "windows": [{{ "connection": "{id}" }}] }}"#)).unwrap();
        let (_, saved, warning) = LastSession::load(path);
        assert_eq!(warning, None);
        assert_eq!(saved.windows.len(), 1);
        assert_eq!((saved.windows[0].database.as_deref(), saved.front), (None, None));
    }

    /// A window still on a screen stays where it was, even partly off it;
    /// one whose screen has gone moves onto the one most of it's on, or the
    /// main one, and shrinks to fit it.
    #[test]
    fn a_window_whose_screen_has_gone_moves_onto_one() {
        let main = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(1728.0, 1117.0));
        let left = Rect::from_min_size(egui::pos2(-2560.0, -200.0), vec2(2560.0, 1440.0));
        let at = |x: f32, y: f32, w: f32, h: f32| SavedWindow {
            position: Some([x, y]),
            size: Some([w, h]),
            ..SavedWindow::on(Uuid::nil())
        };
        let kept = |w: SavedWindow, screens: &[Rect]| {
            let saved = Saved { windows: vec![w], front: None }.on_screens(screens);
            (saved.windows[0].position.unwrap(), saved.windows[0].size.unwrap())
        };
        let both = [main, left];
        assert_eq!(kept(at(140.0, 120.0, 1000.0, 640.0), &both), ([140.0, 120.0], [1000.0, 640.0]));
        assert_eq!(kept(at(-1800.0, 100.0, 1000.0, 640.0), &both), ([-1800.0, 100.0], [1000.0, 640.0]));
        // Half off the main screen's right edge: its strip is still there to drag.
        assert_eq!(kept(at(1200.0, 300.0, 1000.0, 640.0), &both), ([1200.0, 300.0], [1000.0, 640.0]));

        // The left screen unplugged.
        assert_eq!(kept(at(-1800.0, 100.0, 1000.0, 640.0), &[main]), ([0.0, 100.0], [1000.0, 640.0]));
        // Past the main screen's corner, where macOS would leave a sliver of it.
        assert_eq!(kept(at(3200.0, 1800.0, 900.0, 600.0), &[main]), ([828.0, 517.0], [900.0, 600.0]));
        // On a big screen that's gone: smaller, to fit.
        assert_eq!(kept(at(-2400.0, 0.0, 2400.0, 1300.0), &[main]), ([0.0, 0.0], [1728.0, 1117.0]));
        // Screens not known: as saved.
        assert_eq!(kept(at(3200.0, 1800.0, 900.0, 600.0), &[]), ([3200.0, 1800.0], [900.0, 600.0]));
    }

    /// A window on a connection since deleted is left out, and the one in
    /// front stays in front.
    #[test]
    fn windows_on_deleted_connections_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let (mut library, _) = Library::load(dir.path().join("connections.json"));
        let mut d = crate::model::Draft::new();
        d.name = "kept".into();
        d.set_driver(crate::model::Driver::Sqlite);
        d.path = "/tmp/kept.sqlite3".into();
        let kept = d.to_config(false).unwrap();
        library.upsert(kept.clone());

        let gone = Uuid::new_v4();
        let saved = Saved { windows: vec![window(gone, "a"), window(kept.id, "b")], front: Some(1) };
        let known = saved.known(&library);
        assert_eq!(known.windows, [window(kept.id, "b")]);
        assert_eq!(known.front, Some(0));

        let saved = Saved { windows: vec![window(kept.id, "b"), window(gone, "a")], front: Some(1) };
        assert_eq!(saved.known(&library).front, None);
    }
}
