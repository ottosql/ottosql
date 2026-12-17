//! API keys for the AI providers: one per provider, and apart from it one for
//! its custom endpoint, so a provider's key is never sent to another address.
//!
//! Kept in `ai-keys.json` beside `passwords.json` (decided 2026-10-25), each
//! encrypted with the same key as the passwords, locked the same way
//! (src/vault.rs, decided 2026-11-13; the lock a choice since 2026-12-12); a
//! file from before then, in plain text, is encrypted the first time it's
//! opened.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::Provider;
use crate::secrets::write_private;
use crate::vault::{Kept, KeyPlace, Vault};

/// Version 3 holds keys sealed with the key at `key`, locked as chosen;
/// version 2 always in the credential store (moved to this computer once,
/// 2026-12-12); version 1 held them in plain text.
const FILE_VERSION: u32 = 3;

pub struct ApiKeys {
    /// Where they're saved, and what seals them there; `None` keeps them in
    /// memory (tests, or a file that couldn't be read).
    file: Option<(PathBuf, Arc<Vault>)>,
    keys: Mutex<Keys>,
    /// Opening moved it off the credential store, once (2026-12-12).
    pub moved: bool,
}

#[derive(Clone, Default)]
struct Keys {
    /// Where the key that sealed them is; `None` until one is sealed.
    place: Option<KeyPlace>,
    providers: BTreeMap<Provider, Kept>,
    endpoints: BTreeMap<Provider, Kept>,
}

impl Keys {
    /// Each key with what it's sealed for: a provider, or its endpoint.
    fn owned(&mut self) -> impl Iterator<Item = (String, &mut Kept)> {
        let providers = self.providers.iter_mut().map(|(p, kept)| (owner(*p, false), kept));
        providers.chain(self.endpoints.iter_mut().map(|(p, kept)| (owner(*p, true), kept)))
    }
}

fn owner(provider: Provider, endpoint: bool) -> String {
    let name = serde_json::to_value(provider).ok().and_then(|v| v.as_str().map(str::to_owned));
    format!("{} {}", if endpoint { "ai-endpoint-key" } else { "ai-key" }, name.unwrap_or_default())
}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<KeyPlace>,
    keys: BTreeMap<Provider, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    endpoint_keys: BTreeMap<Provider, String>,
}

impl ApiKeys {
    pub fn in_memory() -> Self {
        Self { file: None, keys: Mutex::default(), moved: false }
    }

    /// `ai-keys.json` beside the passwords file.
    pub fn beside(passwords: &Path) -> PathBuf {
        passwords.with_file_name("ai-keys.json")
    }

    /// Reads the keys. A missing file has none; an unreadable one is left
    /// alone (saving would overwrite it) and reported; one in plain text is
    /// encrypted.
    pub fn open(path: PathBuf, vault: Arc<Vault>) -> (Self, Option<String>) {
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return (Self { file: Some((path, vault)), keys: Mutex::default(), moved: false }, None);
            }
            Err(e) => {
                let warning = format!("Couldn't read the AI keys in {}: {e}", path.display());
                return (Self::in_memory(), Some(warning));
            }
        };
        match serde_json::from_str::<KeyFile>(&text) {
            Ok(file) => {
                let sealed = file.version >= 2;
                let kept = |keys: BTreeMap<Provider, String>| {
                    keys.into_iter()
                        .map(|(p, text)| (p, if sealed { Kept::Sealed(text) } else { Kept::Plain(text) }))
                        .collect()
                };
                let keys =
                    Keys { place: file.key, providers: kept(file.keys), endpoints: kept(file.endpoint_keys) };
                let mut store =
                    Self { file: Some((path, vault.clone())), keys: Mutex::new(keys), moved: false };
                let mut warning = store.encrypt_plain().err();
                // Locked to the credential store before it was a choice: this computer now, once.
                let before_choice = file.version == 2
                    && matches!(file.key, Some(KeyPlace::CredentialStore | KeyPlace::Machine));
                if before_choice && warning.is_none() {
                    match store.relock(KeyPlace::Computer) {
                        Ok(()) => store.moved = true,
                        Err(why) => {
                            warning =
                                Some(format!("AI keys couldn't be moved to this computer's lock: {why}."))
                        }
                    }
                }
                if let Some(place) = store.locked_to() {
                    vault.set_lock(place);
                }
                (store, warning)
            }
            Err(e) => {
                let warning = format!(
                    "{} is unreadable ({e}); add your AI key again in Settings → AI.",
                    path.display()
                );
                // Keep the bad file for the user to look at; new keys stay in memory.
                (Self::in_memory(), Some(warning))
            }
        }
    }

    /// Encrypts a file still in plain text, from before keys were.
    fn encrypt_plain(&self) -> Result<(), String> {
        let Some((path, vault)) = &self.file else { return Ok(()) };
        let mut keys = self.keys.lock().expect("keys");
        let mut next = keys.clone();
        if !next.owned().any(|(_, kept)| matches!(kept, Kept::Plain(_))) {
            return Ok(());
        }
        let mut place = next.place;
        vault
            .seal_all(&mut place, next.owned())
            .map_err(|why| format!("AI keys are still in plain text in {}: {why}.", path.display()))?;
        next.place = place;
        save(path, &next)?;
        *keys = next;
        Ok(())
    }

    /// What they're locked to, once any are.
    pub fn locked_to(&self) -> Option<KeyPlace> {
        self.keys.lock().expect("keys").place
    }

    /// How many are saved: providers' and endpoints'.
    pub fn count(&self) -> usize {
        let keys = self.keys.lock().expect("keys");
        keys.providers.len() + keys.endpoints.len()
    }

    /// How many won't open with their key, as far as can be told without
    /// asking the Keychain: locked on another computer.
    pub fn unopenable(&self) -> usize {
        let Some((_, vault)) = &self.file else { return 0 };
        let mut keys = self.keys.lock().expect("keys");
        let Some(place) = keys.place else { return 0 };
        if !vault.can_check(place) {
            return 0;
        }
        keys.owned().filter(|(owner, kept)| vault.reveal(Some(place), kept, owner).is_err()).count()
    }

    /// Seals every key again, locked to `to`, and saves; on failure nothing
    /// changes. One that won't open stays as it was.
    pub fn relock(&self, to: KeyPlace) -> Result<(), String> {
        let Some((path, vault)) = &self.file else { return Ok(()) };
        let mut keys = self.keys.lock().expect("keys");
        let mut next = keys.clone();
        let mut place = next.place;
        vault.relock(&mut place, to, next.owned())?;
        next.place = place;
        save(path, &next)?;
        *keys = next;
        Ok(())
    }

    /// A provider's key, opened. `None` when there's none, or it won't open
    /// (the Keychain refused, say).
    pub fn get(&self, provider: Provider) -> Option<String> {
        self.reveal(provider, false)
    }

    /// The key for a provider's custom endpoint.
    pub fn get_for_endpoint(&self, provider: Provider) -> Option<String> {
        self.reveal(provider, true)
    }

    /// Whether a provider has a key, without opening it: the AI panel asks
    /// every frame, and opening it may mean asking the Keychain.
    pub fn has(&self, provider: Provider) -> bool {
        self.keys.lock().expect("keys").providers.get(&provider).is_some_and(|kept| match kept {
            Kept::Plain(key) => !key.trim().is_empty(),
            Kept::Sealed(_) => true,
        })
    }

    fn reveal(&self, provider: Provider, endpoint: bool) -> Option<String> {
        let keys = self.keys.lock().expect("keys");
        let kept = if endpoint { keys.endpoints.get(&provider) } else { keys.providers.get(&provider) }?;
        let key = match (kept, &self.file) {
            (Kept::Plain(key), _) => key.clone(),
            (Kept::Sealed(_), Some((_, vault))) => {
                vault.reveal(keys.place, kept, &owner(provider, endpoint)).ok()?
            }
            (Kept::Sealed(_), None) => return None,
        };
        Some(key).filter(|key| !key.trim().is_empty())
    }

    /// Sets (or, with an empty key, removes) a provider's key, and saves.
    pub fn set(&self, provider: Provider, key: &str) -> Result<(), String> {
        self.change(|keys| &mut keys.providers, provider, key)
    }

    /// The same for a provider's custom endpoint.
    pub fn set_for_endpoint(&self, provider: Provider, key: &str) -> Result<(), String> {
        self.change(|keys| &mut keys.endpoints, provider, key)
    }

    fn change(
        &self,
        slot: impl Fn(&mut Keys) -> &mut BTreeMap<Provider, Kept>,
        provider: Provider,
        key: &str,
    ) -> Result<(), String> {
        let mut keys = self.keys.lock().expect("keys");
        let mut next = keys.clone();
        match key.trim() {
            "" => slot(&mut next).remove(&provider),
            key => slot(&mut next).insert(provider, Kept::Plain(key.to_owned())),
        };
        if let Some((path, vault)) = &self.file {
            let mut place = next.place;
            vault
                .seal_all(&mut place, next.owned())
                .map_err(|why| format!("Couldn't save the key encrypted: {why}"))?;
            next.place = place;
            save(path, &next)?;
        }
        *keys = next;
        Ok(())
    }
}

/// Writes the file, owner-only; every key in it sealed.
fn save(path: &Path, keys: &Keys) -> Result<(), String> {
    let text = |kept: &BTreeMap<Provider, Kept>| {
        kept.iter()
            .map(|(p, kept)| match kept {
                Kept::Sealed(text) | Kept::Plain(text) => (*p, text.clone()),
            })
            .collect()
    };
    let file = KeyFile {
        version: FILE_VERSION,
        key: keys.place,
        keys: text(&keys.providers),
        endpoint_keys: text(&keys.endpoints),
    };
    serde_json::to_string_pretty(&file)
        .map_err(io::Error::other)
        .and_then(|json| write_private(path, &json))
        .map_err(|e| format!("Couldn't save the key to {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> Arc<Vault> {
        Arc::new(Vault::fixed([7; 32]))
    }

    #[test]
    fn keys_survive_a_restart_encrypted_in_a_file_only_you_can_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = ApiKeys::beside(&dir.path().join("passwords.json"));
        let (keys, warning) = ApiKeys::open(path.clone(), vault());
        assert!(warning.is_none());
        keys.set(Provider::Anthropic, " sk-ant-1 ").unwrap();
        keys.set(Provider::Google, "AIza-2").unwrap();
        let (keys, _) = ApiKeys::open(path.clone(), vault());
        assert_eq!(keys.get(Provider::Anthropic).as_deref(), Some("sk-ant-1"));
        assert_eq!(keys.get(Provider::OpenAi), None);
        keys.set(Provider::Google, "").unwrap();
        let (keys, _) = ApiKeys::open(path.clone(), vault());
        assert_eq!(keys.get(Provider::Google), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Encrypted: the provider's name shows, its key doesn't.
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"anthropic\": \"") && !text.contains("sk-ant-1"), "{text}");
    }

    #[test]
    fn an_endpoints_key_is_kept_apart_from_its_providers() {
        let dir = tempfile::tempdir().unwrap();
        let path = ApiKeys::beside(&dir.path().join("passwords.json"));
        // A file from before there were endpoint keys, in plain text then, still
        // reads, and is encrypted.
        fs::write(&path, r#"{"version": 1, "keys": {"openai": "sk-real"}}"#).unwrap();
        let (keys, warning) = ApiKeys::open(path.clone(), vault());
        assert!(warning.is_none());
        assert!(!fs::read_to_string(&path).unwrap().contains("sk-real"));
        assert_eq!(keys.get(Provider::OpenAi).as_deref(), Some("sk-real"));
        assert_eq!(keys.get_for_endpoint(Provider::OpenAi), None);

        keys.set_for_endpoint(Provider::OpenAi, " gw-1 ").unwrap();
        let (keys, _) = ApiKeys::open(path.clone(), vault());
        assert_eq!(keys.get(Provider::OpenAi).as_deref(), Some("sk-real"));
        assert_eq!(keys.get_for_endpoint(Provider::OpenAi).as_deref(), Some("gw-1"));

        keys.set_for_endpoint(Provider::OpenAi, "").unwrap();
        let (keys, _) = ApiKeys::open(path, vault());
        assert_eq!(keys.get(Provider::OpenAi).as_deref(), Some("sk-real"), "its provider's stays");
        assert_eq!(keys.get_for_endpoint(Provider::OpenAi), None);
    }

    #[test]
    fn an_unreadable_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai-keys.json");
        fs::write(&path, "{ nope").unwrap();
        let (keys, warning) = ApiKeys::open(path.clone(), vault());
        assert!(warning.unwrap().contains("unreadable"));
        keys.set(Provider::Anthropic, "sk-ant-1").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ nope");
    }

    /// Locked in the credential store before it was a choice (version 2): moved
    /// to this computer the first time it's opened, once.
    #[test]
    fn a_file_locked_in_the_store_before_it_was_a_choice_moves_to_this_computer_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = ApiKeys::beside(&dir.path().join("passwords.json"));
        let vault = vault();
        let sealed =
            vault.seal(KeyPlace::CredentialStore, "sk-ant-1", &owner(Provider::Anthropic, false)).unwrap();
        fs::write(
            &path,
            format!(r#"{{"version": 2, "key": "credential-store", "keys": {{"anthropic": "{sealed}"}}}}"#),
        )
        .unwrap();
        let (keys, warning) = ApiKeys::open(path.clone(), vault.clone());
        assert_eq!(warning, None);
        assert!(keys.moved);
        assert_eq!(keys.locked_to(), Some(KeyPlace::Computer));
        assert_eq!(keys.get(Provider::Anthropic).as_deref(), Some("sk-ant-1"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"version\": 3") && text.contains("\"key\": \"computer\""), "{text}");
        let (keys, _) = ApiKeys::open(path, vault);
        assert!(!keys.moved, "once");
    }
}
