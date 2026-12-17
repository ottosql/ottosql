//! Connection passwords, in `passwords.json` beside the connection list:
//! [`FileSecrets`]. Each is encrypted with a key from the [`Vault`]
//! (REQUIREMENTS.md SEC-7, decided 2026-11-13), locked to this computer or to
//! your Keychain as Settings → Secrets says (2026-12-12). From 2026-10-24 to
//! 2026-11-13 the file held them in plain text; such a file is encrypted the
//! first time it's opened.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ai::ApiKeys;
use crate::vault::{Kept, KeyPlace, Vault};

/// Version 3 holds passwords sealed with the key at `key`, locked as chosen;
/// version 2 always in the credential store (moved to this computer once,
/// 2026-12-12); version 1 held them in plain text.
const FILE_VERSION: u32 = 3;

pub trait SecretStore: Send + Sync {
    fn get(&self, id: Uuid) -> Result<Option<String>, String>;
    fn set(&self, id: Uuid, secret: &str) -> Result<(), String>;
    /// Deleting a secret that isn't there is not an error.
    fn delete(&self, id: Uuid) -> Result<(), String>;
    /// Where passwords go, in words for the form: "saved on this computer…".
    fn where_kept(&self) -> &'static str;

    /// What the saved passwords are locked to, once any are.
    fn locked_to(&self) -> Option<KeyPlace> {
        None
    }

    /// How many are saved.
    fn count(&self) -> usize;

    /// How many are saved but won't open with their key, as far as can be
    /// told without asking the Keychain: locked on another computer.
    fn unopenable(&self) -> usize {
        0
    }

    /// Seals every password again, locked to `to`, and saves; on failure
    /// nothing changes. One that won't open stays as it was.
    fn relock(&self, _to: KeyPlace) -> Result<(), String> {
        Ok(())
    }

    /// The vault their key comes from, where there is one.
    fn vault(&self) -> Option<Arc<Vault>> {
        None
    }
}

/// Locks every saved secret, passwords and AI keys, to `to` (Settings →
/// Secrets): all of them, or, if any can't be, none. Off the credential
/// store, its key is let go once nothing needs it.
pub fn relock_all(passwords: &dyn SecretStore, keys: &ApiKeys, to: KeyPlace) -> Result<(), String> {
    let vault = passwords.vault();
    let back = passwords.locked_to().or(vault.as_ref().map(|v| v.lock())).unwrap_or(KeyPlace::Computer);
    passwords.relock(to)?;
    if let Err(why) = keys.relock(to) {
        let _ = passwords.relock(back);
        return Err(why);
    }
    if let Some(vault) = vault {
        vault.set_lock(to);
        if to != KeyPlace::CredentialStore {
            // Nothing's lost if it stays: it just isn't needed.
            let _ = vault.forget_store_key();
        }
    }
    Ok(())
}

/// Passwords in a JSON file beside the connection list, so that list never
/// holds secrets and can be shared. Each is encrypted (see [`Vault`]), and
/// the file is readable only by your user account on macOS and Linux (mode
/// 0600).
pub struct FileSecrets {
    path: PathBuf,
    vault: Arc<Vault>,
    state: Mutex<Passwords>,
    /// Set when the file exists but couldn't be read; saving would destroy it.
    blocked: Option<String>,
    /// Opening moved it off the credential store, as every file locked there
    /// before 2026-12-12 is, once.
    pub moved: bool,
}

#[derive(Clone, Default)]
struct Passwords {
    /// Where the key that sealed them is; `None` until one is sealed.
    place: Option<KeyPlace>,
    by_id: BTreeMap<Uuid, Kept>,
}

impl Passwords {
    /// Each password with what it's sealed for: its connection.
    fn owned(&mut self) -> impl Iterator<Item = (String, &mut Kept)> {
        self.by_id.iter_mut().map(|(id, kept)| (owner(*id), kept))
    }
}

fn owner(id: Uuid) -> String {
    format!("password {id}")
}

#[derive(Serialize, Deserialize)]
struct PasswordFile {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<KeyPlace>,
    passwords: BTreeMap<Uuid, String>,
}

impl FileSecrets {
    /// `passwords.json` beside the given connection list.
    pub fn beside(library: &Path) -> PathBuf {
        library.with_file_name("passwords.json")
    }

    /// Opens the store. A missing file is an empty store; an unreadable one is
    /// moved aside rather than overwritten; one in plain text is encrypted.
    /// The string is a warning to show.
    pub fn open(path: PathBuf, vault: Arc<Vault>) -> (Self, Option<String>) {
        let mut store = Self { path, vault, state: Mutex::default(), blocked: None, moved: false };
        let text = match fs::read_to_string(&store.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (store, None),
            Err(e) => {
                let msg = format!("Couldn't read saved passwords from {}: {e}", store.path.display());
                store.blocked = Some(msg.clone());
                return (store, Some(msg));
            }
        };
        match serde_json::from_str::<PasswordFile>(&text) {
            Ok(file) => {
                let sealed = file.version >= 2;
                let by_id = file
                    .passwords
                    .into_iter()
                    .map(|(id, text)| (id, if sealed { Kept::Sealed(text) } else { Kept::Plain(text) }))
                    .collect();
                store.state = Mutex::new(Passwords { place: file.key, by_id });
                let mut warning = store.encrypt_plain().err();
                // Locked to the credential store before it was a choice: this computer now, once.
                let before_choice = file.version == 2
                    && matches!(file.key, Some(KeyPlace::CredentialStore | KeyPlace::Machine));
                if before_choice && warning.is_none() {
                    match store.relock(KeyPlace::Computer) {
                        Ok(()) => store.moved = true,
                        Err(why) => {
                            warning = Some(format!(
                                "Saved passwords couldn't be moved to this computer's lock: {why}."
                            ))
                        }
                    }
                }
                if let Some(place) = store.locked_to() {
                    store.vault.set_lock(place);
                }
                (store, warning)
            }
            Err(parse_err) => {
                let stamp =
                    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default();
                let aside = store.path.with_file_name(format!("passwords.corrupt-{stamp}.json"));
                let warning = match fs::rename(&store.path, &aside) {
                    Ok(()) => format!(
                        "passwords.json was unreadable ({parse_err}); moved it to {}. Enter passwords again as you connect.",
                        aside.display()
                    ),
                    Err(e) => {
                        let msg = format!(
                            "passwords.json is unreadable ({parse_err}) and couldn't be moved aside ({e})"
                        );
                        store.blocked = Some(msg.clone());
                        msg
                    }
                };
                (store, Some(warning))
            }
        }
    }

    /// Encrypts a file still in plain text, from before passwords were.
    fn encrypt_plain(&self) -> Result<(), String> {
        let mut state = self.state.lock().expect("passwords");
        if !state.by_id.values().any(|kept| matches!(kept, Kept::Plain(_))) {
            return Ok(());
        }
        let mut next = state.clone();
        let mut place = next.place;
        self.vault.seal_all(&mut place, next.owned()).map_err(|why| {
            format!("Saved passwords are still in plain text in {}: {why}.", self.path.display())
        })?;
        next.place = place;
        self.save(&next)?;
        *state = next;
        Ok(())
    }

    /// Writes the whole file to a temp file, owner-only, then renames it over
    /// the old one, so a crash never leaves a half-written file. In plain
    /// text only while some password couldn't be sealed.
    fn save(&self, passwords: &Passwords) -> Result<(), String> {
        if let Some(reason) = &self.blocked {
            return Err(reason.clone());
        }
        let plain = passwords.by_id.values().any(|kept| matches!(kept, Kept::Plain(_)));
        let file = PasswordFile {
            version: if plain { 1 } else { FILE_VERSION },
            key: if plain { None } else { passwords.place },
            passwords: passwords
                .by_id
                .iter()
                .map(|(id, kept)| match kept {
                    Kept::Sealed(text) | Kept::Plain(text) => (*id, text.clone()),
                })
                .collect(),
        };
        serde_json::to_string_pretty(&file)
            .map_err(io::Error::other)
            .and_then(|json| write_private(&self.path, &json))
            .map_err(|e| format!("Couldn't write {}: {e}", self.path.display()))
    }
}

/// Writes a file only its owner can read (mode 0600 on macOS and Linux): to a
/// temp file first, renamed over the old one, so a crash never leaves half.
pub(crate) fn write_private(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&tmp)?.write_all(text.as_bytes())?;
    fs::rename(&tmp, path)
}

impl SecretStore for FileSecrets {
    fn get(&self, id: Uuid) -> Result<Option<String>, String> {
        let state = self.state.lock().expect("passwords");
        let Some(kept) = state.by_id.get(&id) else { return Ok(None) };
        self.vault.reveal(state.place, kept, &owner(id)).map(Some)
    }

    fn set(&self, id: Uuid, secret: &str) -> Result<(), String> {
        let mut state = self.state.lock().expect("passwords");
        let mut next = state.clone();
        next.by_id.insert(id, Kept::Plain(secret.to_owned()));
        let mut place = next.place;
        self.vault.seal_all(&mut place, next.owned())?;
        next.place = place;
        self.save(&next)?;
        *state = next;
        Ok(())
    }

    fn delete(&self, id: Uuid) -> Result<(), String> {
        let mut state = self.state.lock().expect("passwords");
        if !state.by_id.contains_key(&id) {
            return Ok(());
        }
        let mut next = state.clone();
        next.by_id.remove(&id);
        // Those left in plain text are sealed if they can be now; if not,
        // they stay as they were.
        let mut place = next.place;
        if self.vault.seal_all(&mut place, next.owned()).is_ok() {
            next.place = place;
        }
        self.save(&next)?;
        *state = next;
        Ok(())
    }

    fn where_kept(&self) -> &'static str {
        "saved encrypted on this computer, not in the connection list"
    }

    fn locked_to(&self) -> Option<KeyPlace> {
        self.state.lock().expect("passwords").place
    }

    fn count(&self) -> usize {
        self.state.lock().expect("passwords").by_id.len()
    }

    fn unopenable(&self) -> usize {
        let state = self.state.lock().expect("passwords");
        let Some(place) = state.place else { return 0 };
        if !self.vault.can_check(place) {
            return 0;
        }
        state
            .by_id
            .iter()
            .filter(|(id, kept)| self.vault.reveal(Some(place), kept, &owner(**id)).is_err())
            .count()
    }

    fn relock(&self, to: KeyPlace) -> Result<(), String> {
        let mut state = self.state.lock().expect("passwords");
        let mut next = state.clone();
        let mut place = next.place;
        self.vault.relock(&mut place, to, next.owned())?;
        next.place = place;
        self.save(&next)?;
        *state = next;
        Ok(())
    }

    fn vault(&self) -> Option<Arc<Vault>> {
        Some(self.vault.clone())
    }
}

/// Passwords held in memory for one run, never written anywhere. For tests.
#[derive(Default)]
pub struct MemorySecrets(Mutex<BTreeMap<Uuid, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, id: Uuid) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(&id).cloned())
    }

    fn set(&self, id: Uuid, secret: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(id, secret.to_owned());
        Ok(())
    }

    fn delete(&self, id: Uuid) -> Result<(), String> {
        self.0.lock().unwrap().remove(&id);
        Ok(())
    }

    fn where_kept(&self) -> &'static str {
        "kept in memory until you quit"
    }

    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> Arc<Vault> {
        Arc::new(Vault::fixed([7; 32]))
    }

    #[test]
    fn passwords_survive_a_restart_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let id = Uuid::new_v4();
        {
            let (store, warning) = FileSecrets::open(path.clone(), vault());
            assert!(warning.is_none());
            store.set(id, "dba-secret").unwrap();
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("dba-secret"), "{text}");
        assert!(text.contains("\"version\": 3") && text.contains("\"key\": \"computer\""), "{text}");
        let (store, _) = FileSecrets::open(path.clone(), vault());
        assert_eq!(store.get(id).unwrap().as_deref(), Some("dba-secret"));
        store.delete(id).unwrap();
        let (store, _) = FileSecrets::open(path, vault());
        assert_eq!(store.get(id).unwrap(), None);
    }

    #[test]
    fn a_plain_file_is_encrypted_when_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let id = Uuid::new_v4();
        fs::write(&path, format!(r#"{{"version": 1, "passwords": {{"{id}": "dba-secret"}}}}"#)).unwrap();
        let (store, warning) = FileSecrets::open(path.clone(), vault());
        assert_eq!(warning, None);
        assert!(!fs::read_to_string(&path).unwrap().contains("dba-secret"));
        assert_eq!(store.get(id).unwrap().as_deref(), Some("dba-secret"));
    }

    /// With no key to be had (the Keychain refused, say), a plain file is left
    /// as it was and says so, and a new password isn't written in plain text.
    #[test]
    fn without_its_key_a_plain_file_stays_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let id = Uuid::new_v4();
        let plain = format!(r#"{{"version": 1, "passwords": {{"{id}": "dba-secret"}}}}"#);
        fs::write(&path, &plain).unwrap();
        let (store, warning) = FileSecrets::open(path.clone(), Arc::new(Vault::unreachable("no keychain")));
        let warning = warning.unwrap();
        assert!(warning.contains("still in plain text") && warning.contains("no keychain"), "{warning}");
        assert_eq!(store.get(id).unwrap().as_deref(), Some("dba-secret"));
        assert_eq!(store.set(Uuid::new_v4(), "new-secret"), Err("no keychain".to_owned()));
        assert_eq!(fs::read_to_string(&path).unwrap(), plain);
    }

    #[test]
    fn a_password_moved_to_another_connection_doesnt_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let (store, _) = FileSecrets::open(path.clone(), vault());
        store.set(a, "dba-secret").unwrap();
        let moved = fs::read_to_string(&path).unwrap().replace(&a.to_string(), &b.to_string());
        fs::write(&path, moved).unwrap();
        let (store, _) = FileSecrets::open(path, vault());
        assert!(store.get(b).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_readable_only_by_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let (store, _) = FileSecrets::open(path.clone(), vault());
        store.set(Uuid::new_v4(), "dba").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn an_unreadable_file_is_moved_aside_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        fs::write(&path, "{ not json").unwrap();
        let (store, warning) = FileSecrets::open(path.clone(), vault());
        assert!(warning.unwrap().contains("moved it to"));
        store.set(Uuid::new_v4(), "dba").unwrap();
        let aside = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().starts_with("passwords.corrupt-"))
            .unwrap();
        assert_eq!(fs::read_to_string(aside.path()).unwrap(), "{ not json");
    }

    /// A file as it was from 2026-11-13: version 2, locked to the store.
    fn locked_in_store(path: &Path, vault: &Vault, id: Uuid, secret: &str) {
        let sealed = vault.seal(KeyPlace::CredentialStore, secret, &owner(id)).unwrap();
        let text =
            format!(r#"{{"version": 2, "key": "credential-store", "passwords": {{"{id}": "{sealed}"}}}}"#);
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_file_locked_in_the_store_before_it_was_a_choice_moves_to_this_computer_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let id = Uuid::new_v4();
        locked_in_store(&path, &vault(), id, "dba-secret");
        let (store, warning) = FileSecrets::open(path.clone(), vault());
        assert_eq!(warning, None);
        assert!(store.moved);
        assert_eq!(store.locked_to(), Some(KeyPlace::Computer));
        assert_eq!(store.get(id).unwrap().as_deref(), Some("dba-secret"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"version\": 3") && text.contains("\"key\": \"computer\""), "{text}");
        // Once: opened again, it's where it is.
        let (store, _) = FileSecrets::open(path, vault());
        assert!(!store.moved);
        assert_eq!(store.get(id).unwrap().as_deref(), Some("dba-secret"));
    }

    /// The store refuses (Deny in the Keychain's question): it stays as it was
    /// and says so, to move next time.
    #[test]
    fn a_file_the_store_won_t_open_stays_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let id = Uuid::new_v4();
        locked_in_store(&path, &vault(), id, "dba-secret");
        let before = fs::read_to_string(&path).unwrap();
        let refused = Arc::new(Vault::with_keys(Err("denied".into()), Ok([9; 32])));
        let (store, warning) = FileSecrets::open(path.clone(), refused);
        let warning = warning.unwrap();
        assert!(warning.contains("couldn't be moved") && warning.contains("denied"), "{warning}");
        assert!(!store.moved);
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    /// Chosen in Settings after 2026-12-12, the store is kept, and new
    /// passwords go there too.
    #[test]
    fn a_file_locked_to_the_store_by_choice_stays_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let (store, _) = FileSecrets::open(path.clone(), vault());
        store.set(Uuid::new_v4(), "one").unwrap();
        store.relock(KeyPlace::CredentialStore).unwrap();
        let vault = vault();
        let (store, _) = FileSecrets::open(path, vault.clone());
        assert!(!store.moved);
        assert_eq!(store.locked_to(), Some(KeyPlace::CredentialStore));
        assert_eq!(vault.lock(), KeyPlace::CredentialStore, "new ones go there too");
    }

    #[test]
    fn every_secret_switches_lock_both_ways_and_a_failure_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let vault = vault();
        let (passwords, _) = FileSecrets::open(path.clone(), vault.clone());
        let (keys, _) = ApiKeys::open(ApiKeys::beside(&path), vault.clone());
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        passwords.set(a, "dba-a").unwrap();
        passwords.set(b, "dba-b").unwrap();
        keys.set(crate::ai::Provider::Anthropic, "sk-ant").unwrap();
        assert_eq!((passwords.count(), keys.count()), (2, 1));

        relock_all(&passwords, &keys, KeyPlace::CredentialStore).unwrap();
        assert_eq!(passwords.locked_to(), Some(KeyPlace::CredentialStore));
        assert_eq!(keys.locked_to(), Some(KeyPlace::CredentialStore));
        assert_eq!(vault.lock(), KeyPlace::CredentialStore);
        let (again, _) = FileSecrets::open(path.clone(), vault.clone());
        assert_eq!(again.get(a).unwrap().as_deref(), Some("dba-a"));
        let (again_keys, _) = ApiKeys::open(ApiKeys::beside(&path), vault.clone());
        assert_eq!(again_keys.get(crate::ai::Provider::Anthropic).as_deref(), Some("sk-ant"));

        relock_all(&passwords, &keys, KeyPlace::Computer).unwrap();
        assert_eq!(passwords.locked_to(), Some(KeyPlace::Computer));
        assert_eq!(passwords.get(b).unwrap().as_deref(), Some("dba-b"));

        // A store that refuses: nothing moves, the files as they were.
        let (files, kfile) =
            (fs::read_to_string(&path).unwrap(), fs::read_to_string(ApiKeys::beside(&path)).unwrap());
        let refused = Arc::new(Vault::with_keys(Err("denied".into()), Ok([7u8; 32].map(|b| b ^ 0x5a))));
        let (passwords, _) = FileSecrets::open(path.clone(), refused.clone());
        let (keys, _) = ApiKeys::open(ApiKeys::beside(&path), refused);
        assert_eq!(relock_all(&passwords, &keys, KeyPlace::CredentialStore), Err("denied".to_owned()));
        assert_eq!(fs::read_to_string(&path).unwrap(), files);
        assert_eq!(fs::read_to_string(ApiKeys::beside(&path)).unwrap(), kfile);
        assert_eq!(passwords.get(a).unwrap().as_deref(), Some("dba-a"));
    }

    /// Saved on another computer, it won't open here: counted, and carried
    /// through a switch as it was, so it opens no less.
    #[test]
    fn one_locked_on_another_computer_is_counted_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = FileSecrets::beside(&dir.path().join("connections.json"));
        let (elsewhere, here) = (Uuid::new_v4(), Uuid::new_v4());
        {
            let other = Arc::new(Vault::with_keys(Ok([1; 32]), Ok([2; 32])));
            let (store, _) = FileSecrets::open(path.clone(), other);
            store.set(elsewhere, "from-the-old-mac").unwrap();
        }
        let this = Arc::new(Vault::with_keys(Ok([1; 32]), Ok([3; 32])));
        let (store, _) = FileSecrets::open(path.clone(), this.clone());
        store.set(here, "typed-here").unwrap();
        assert_eq!((store.count(), store.unopenable()), (2, 1));
        assert!(store.get(elsewhere).is_err());
        store.relock(KeyPlace::CredentialStore).unwrap();
        assert_eq!(store.get(here).unwrap().as_deref(), Some("typed-here"));
        assert_eq!(store.count(), 2, "kept");
        // Typed again, it's saved again, and opens.
        store.set(elsewhere, "typed-again").unwrap();
        assert_eq!(store.get(elsewhere).unwrap().as_deref(), Some("typed-again"));
    }
}
