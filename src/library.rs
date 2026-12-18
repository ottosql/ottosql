//! The saved-connection library, persisted as `connections.json` in the OS
//! config directory. Passwords are never written here.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::ConnectionConfig;

const FILE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct LibraryFile {
    version: u32,
    connections: Vec<ConnectionConfig>,
}

pub struct Library {
    path: PathBuf,
    connections: Vec<ConnectionConfig>,
    /// Set when the file exists but couldn't be read; saving would destroy it.
    blocked: Option<String>,
}

impl Library {
    pub fn default_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("dev", "ottosql", "ottosql")
            .map(|dirs| dirs.config_dir().join("connections.json"))
    }

    /// On the first launch under the name OttoSQL, copies across what was saved
    /// when the app was dbsql: connections, passwords, AI keys and settings. The
    /// old folder stays as it was. Returns what to tell the user if that failed.
    pub fn adopt_old_folder() -> Option<String> {
        let old = directories::ProjectDirs::from("dev", "dbsql", "dbsql")?.config_dir().to_path_buf();
        let path = Self::default_path()?;
        let new = path.parent()?;
        copy_old_folder(&old, new).err().map(|e| {
            format!(
                "Couldn't bring your connections over from dbsql ({e}). They're still in {}.",
                old.display()
            )
        })
    }

    /// Loads the library. A missing file is an empty library; a corrupt one is
    /// moved aside so the next save can't overwrite it. The returned string is
    /// a warning to show the user.
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let mut library = Self { path, connections: Vec::new(), blocked: None };
        let text = match fs::read_to_string(&library.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (library, None),
            Err(e) => {
                let msg = format!("Couldn't read {}: {e}", library.path.display());
                library.blocked = Some(msg.clone());
                return (library, Some(msg));
            }
        };
        match serde_json::from_str::<LibraryFile>(&text) {
            Ok(file) => {
                library.connections = file.connections;
                (library, None)
            }
            Err(parse_err) => {
                let stamp =
                    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default();
                let aside = library.path.with_file_name(format!("connections.corrupt-{stamp}.json"));
                let warning = match fs::rename(&library.path, &aside) {
                    Ok(()) => format!(
                        "connections.json was unreadable ({parse_err}); moved it to {}",
                        aside.display()
                    ),
                    Err(e) => {
                        let msg = format!(
                            "connections.json is unreadable ({parse_err}) and couldn't be moved aside ({e})"
                        );
                        library.blocked = Some(msg.clone());
                        msg
                    }
                };
                (library, Some(warning))
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn connections(&self) -> &[ConnectionConfig] {
        &self.connections
    }

    pub fn get(&self, id: Uuid) -> Option<&ConnectionConfig> {
        self.connections.iter().find(|c| c.id == id)
    }

    pub fn upsert(&mut self, config: ConnectionConfig) {
        match self.connections.iter_mut().find(|c| c.id == config.id) {
            Some(slot) => *slot = config,
            None => self.connections.push(config),
        }
    }

    pub fn remove(&mut self, id: Uuid) -> Option<ConnectionConfig> {
        let index = self.connections.iter().position(|c| c.id == id)?;
        Some(self.connections.remove(index))
    }

    /// Writes to a temp file and renames it over the old one, so a crash
    /// mid-write never leaves a half-written library.
    pub fn save(&self) -> io::Result<()> {
        if let Some(reason) = &self.blocked {
            return Err(io::Error::other(reason.clone()));
        }
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = LibraryFile { version: FILE_VERSION, connections: self.connections.clone() };
        let json = serde_json::to_string_pretty(&file).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, &self.path)
    }
}

/// Copies the folder `old` to `new`, if there's something to copy and nothing there
/// yet, and says whether it did. It's built under another name and moved into place
/// last, so a copy cut short can't pass for the real thing; the next launch starts it again.
pub fn copy_old_folder(old: &Path, new: &Path) -> std::io::Result<bool> {
    if new.exists() || !old.is_dir() {
        return Ok(false);
    }
    let mut copying = new.as_os_str().to_owned();
    copying.push(".copying");
    let copying = PathBuf::from(copying);
    if copying.exists() {
        fs::remove_dir_all(&copying)?;
    }
    if let Some(parent) = new.parent() {
        fs::create_dir_all(parent)?;
    }
    copy_dir(old, &copying)?;
    fs::rename(&copying, new)?;
    Ok(true)
}

/// A folder and what's in it. `fs::copy` keeps each file's permissions, so the
/// passwords stay readable only by their owner; the folder takes its own at the end.
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    fs::set_permissions(to, fs::metadata(from)?.permissions())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Draft;

    #[test]
    fn saves_and_loads_without_passwords() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connections.json");
        let (mut lib, warning) = Library::load(path.clone());
        assert!(warning.is_none());

        let mut draft = Draft::new();
        draft.name = "app".into();
        draft.user = "app".into();
        draft.password = Some("s3cret".into());
        let cfg = draft.to_config(false).unwrap();
        lib.upsert(cfg.clone());
        lib.save().unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("s3cret"));
        let (reloaded, _) = Library::load(path);
        assert_eq!(reloaded.connections(), &[cfg]);
    }

    #[test]
    fn corrupt_file_is_moved_aside_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connections.json");
        fs::write(&path, "{ not json").unwrap();

        let (lib, warning) = Library::load(path.clone());
        assert!(warning.unwrap().contains("moved it to"));
        assert!(lib.connections().is_empty());
        let kept: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("connections.corrupt-"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read_to_string(kept[0].path()).unwrap(), "{ not json");
        lib.save().unwrap();
    }

    fn old_folder(dir: &Path) -> PathBuf {
        let old = dir.join("old");
        fs::create_dir_all(old.join("nested")).unwrap();
        fs::write(old.join("connections.json"), "the connections").unwrap();
        fs::write(old.join("passwords.json"), "the passwords").unwrap();
        fs::write(old.join("nested/kept.json"), "kept").unwrap();
        old
    }

    #[test]
    fn the_old_folder_is_copied_on_the_first_launch_and_left_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let old = old_folder(dir.path());
        let new = dir.path().join("deeper/new");
        assert!(copy_old_folder(&old, &new).unwrap());
        assert_eq!(fs::read_to_string(new.join("connections.json")).unwrap(), "the connections");
        assert_eq!(fs::read_to_string(new.join("passwords.json")).unwrap(), "the passwords");
        assert_eq!(fs::read_to_string(new.join("nested/kept.json")).unwrap(), "kept");
        assert_eq!(
            fs::read_to_string(old.join("passwords.json")).unwrap(),
            "the passwords",
            "the old one stays"
        );
    }

    #[test]
    fn a_new_folder_already_there_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let old = old_folder(dir.path());
        let new = dir.path().join("new");
        fs::create_dir(&new).unwrap();
        fs::write(new.join("connections.json"), "newer").unwrap();
        assert!(!copy_old_folder(&old, &new).unwrap());
        assert_eq!(fs::read_to_string(new.join("connections.json")).unwrap(), "newer");
        assert!(!new.join("passwords.json").exists());
    }

    #[test]
    fn with_no_old_folder_nothing_happens() {
        let dir = tempfile::tempdir().unwrap();
        let new = dir.path().join("new");
        assert!(!copy_old_folder(&dir.path().join("old"), &new).unwrap());
        assert!(!new.exists());
    }

    #[test]
    fn a_copy_cut_short_is_started_again() {
        let dir = tempfile::tempdir().unwrap();
        let old = old_folder(dir.path());
        let new = dir.path().join("new");
        let cut_short = dir.path().join("new.copying");
        fs::create_dir(&cut_short).unwrap();
        fs::write(cut_short.join("connections.json"), "half").unwrap();
        assert!(copy_old_folder(&old, &new).unwrap());
        assert_eq!(fs::read_to_string(new.join("connections.json")).unwrap(), "the connections");
        assert!(!cut_short.exists());
    }

    #[cfg(unix)]
    #[test]
    fn passwords_stay_readable_only_by_their_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let old = old_folder(dir.path());
        fs::set_permissions(old.join("passwords.json"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&old, fs::Permissions::from_mode(0o700)).unwrap();
        let new = dir.path().join("new");
        copy_old_folder(&old, &new).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&new.join("passwords.json")), 0o600);
        assert_eq!(mode(&new), 0o700);
    }
}
