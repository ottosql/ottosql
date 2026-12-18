//! Saved secrets, encrypted: connection passwords and AI keys (REQUIREMENTS.md
//! SEC-7, decided 2026-11-13). One 256-bit key encrypts each secret in
//! passwords.json and ai-keys.json with AES-256-GCM: a fresh nonce each, and
//! bound to what it belongs to, so one can't be moved onto another.
//!
//! What the files are locked to is a choice, in Settings → Secrets (decided
//! 2026-12-12, design/secret-storage):
//!
//! - **This computer** ([`KeyPlace::Computer`]), the default: a key made from
//!   the computer's id and a random value kept in a file beside the secrets.
//!   Windows instead locks a random key to your sign-in (DPAPI). A copied file
//!   is useless on another computer; programs on this one, running as you,
//!   could rebuild the key.
//! - **Your Keychain** ([`KeyPlace::CredentialStore`]): a random key in the OS
//!   credential store (Keychain on macOS, Credential Manager on Windows,
//!   Secret Service on Linux). On macOS other apps have to ask for it.
//!
//! The key is read once, the first time a secret is needed, so macOS asks at
//! most once a run (an unsigned build looks new to it after every rebuild).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use aes_gcm::aead::{Aead, Generate, Key, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

/// The credential store's entry for the key.
const SERVICE: &str = "ottosql";
const ACCOUNT: &str = "saved-secrets-key";
const NONCE: usize = 12;

/// Where a file's key is kept, recorded in the file so it's read from there
/// again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyPlace {
    /// Your Keychain: the OS credential store.
    CredentialStore,
    /// From 2026-11-13 to 2026-12-12, Linux with no keyring: the machine id
    /// alone. Only read now, and moved to [`KeyPlace::Computer`].
    Machine,
    /// This computer (2026-12-12): its id and a random value, or on Windows
    /// a key locked to your sign-in.
    Computer,
}

/// Where a key comes from.
pub trait KeySource: Send + Sync {
    /// The key, made and kept the first time it's asked for.
    fn key(&self) -> Result<[u8; 32], String>;

    /// Lets the key go, once nothing is locked with it. Nothing to do for most.
    fn forget(&self) -> Result<(), String> {
        Ok(())
    }

    /// Whether whatever keeps the key answers at all, before anything is
    /// moved to it. Most always do.
    fn running(&self) -> Result<(), String> {
        Ok(())
    }
}

pub struct Vault {
    store: Box<dyn KeySource>,
    computer: Box<dyn KeySource>,
    /// The machine id alone, for files from before 2026-12-12 (Linux).
    machine: Option<Box<dyn KeySource>>,
    /// Each key as first read, or why it couldn't be, for the rest of the run:
    /// a refused Keychain prompt isn't put up again and again.
    keys: Mutex<HashMap<KeyPlace, Result<[u8; 32], String>>>,
    /// What new secrets are locked to: what the files are, or This computer.
    lock: Mutex<KeyPlace>,
}

impl Vault {
    /// The OS credential store, and this computer with its random value in
    /// `lock_file`.
    pub fn system(lock_file: PathBuf) -> Self {
        let machine: Option<Box<dyn KeySource>> = if cfg!(target_os = "linux") {
            Some(Box::new(MachineId {
                paths: vec!["/etc/machine-id".into(), "/var/lib/dbus/machine-id".into()],
            }))
        } else {
            None
        };
        let computer = ThisComputer { file: lock_file, id: Box::new(machine_id) };
        Self::with(Box::new(CredentialStore), Box::new(computer), machine)
    }

    pub fn with(
        store: Box<dyn KeySource>,
        computer: Box<dyn KeySource>,
        machine: Option<Box<dyn KeySource>>,
    ) -> Self {
        Self { store, computer, machine, keys: Mutex::default(), lock: Mutex::new(KeyPlace::Computer) }
    }

    /// A vault whose keys are `key` (the store's) and one made from it (this
    /// computer's), for tests.
    pub fn fixed(key: [u8; 32]) -> Self {
        Self::with(Box::new(Fixed(Ok(key))), Box::new(Fixed(Ok(key.map(|b| b ^ 0x5a)))), None)
    }

    /// A vault whose store and this computer each give a key or refuse, for tests.
    pub fn with_keys(store: Result<[u8; 32], String>, computer: Result<[u8; 32], String>) -> Self {
        Self::with(Box::new(Fixed(store)), Box::new(Fixed(computer)), None)
    }

    /// Whether its credential store answers at all: on Linux there may be
    /// none running. A test's vault answers for itself, so tests never ask the
    /// computer's own.
    pub fn store_running(&self) -> Result<(), String> {
        self.store.running()
    }

    /// A vault that can't reach either key, for tests.
    pub fn unreachable(why: &str) -> Self {
        Self::with(Box::new(Fixed(Err(why.to_owned()))), Box::new(Fixed(Err(why.to_owned()))), None)
    }

    fn key(&self, place: KeyPlace) -> Result<[u8; 32], String> {
        let mut keys = self.keys.lock().expect("vault keys");
        keys.entry(place)
            .or_insert_with(|| match place {
                KeyPlace::CredentialStore => self.store.key(),
                KeyPlace::Computer => self.computer.key(),
                KeyPlace::Machine => match &self.machine {
                    Some(machine) => machine.key(),
                    None => Err("this computer's secrets were saved on another kind of system".to_owned()),
                },
            })
            .clone()
    }

    /// Where a file's secrets go when it has none yet: what the secrets are
    /// locked to.
    pub fn place_for_new(&self) -> Result<KeyPlace, String> {
        let lock = self.lock();
        self.key(lock).map(|_| lock)
    }

    /// What new secrets are locked to.
    pub fn lock(&self) -> KeyPlace {
        *self.lock.lock().expect("vault lock")
    }

    /// Locks new secrets to `place`: what the files say, or what Settings picked.
    pub fn set_lock(&self, place: KeyPlace) {
        *self.lock.lock().expect("vault lock") = place;
    }

    /// Whether the key at `place` can be had, making it if need be.
    pub fn reachable(&self, place: KeyPlace) -> Result<(), String> {
        self.key(place).map(|_| ())
    }

    /// Lets the credential store's key go, once nothing is locked with it.
    pub fn forget_store_key(&self) -> Result<(), String> {
        self.store.forget()?;
        self.keys.lock().expect("vault keys").remove(&KeyPlace::CredentialStore);
        Ok(())
    }

    /// `secret` encrypted with the key at `place`, bound to `owner`: base64 of
    /// the nonce and then the ciphertext with its tag.
    pub fn seal(&self, place: KeyPlace, secret: &str, owner: &str) -> Result<String, String> {
        let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(self.key(place)?));
        let nonce = Nonce::generate();
        let sealed = cipher
            .encrypt(&nonce, Payload { msg: secret.as_bytes(), aad: owner.as_bytes() })
            .map_err(|_| "couldn't encrypt it".to_owned())?;
        Ok(STANDARD.encode([nonce.as_slice(), &sealed].concat()))
    }

    /// The secret `seal` gave `sealed`, if it was sealed for `owner` with the
    /// key at `place` and hasn't been changed since.
    pub fn open(&self, place: KeyPlace, sealed: &str, owner: &str) -> Result<String, String> {
        let bytes = STANDARD.decode(sealed).map_err(|_| "it isn't in the form it was saved in".to_owned())?;
        if bytes.len() <= NONCE {
            return Err("it isn't in the form it was saved in".to_owned());
        }
        let (nonce, sealed) = bytes.split_at(NONCE);
        let nonce = Nonce::try_from(nonce).map_err(|_| "it isn't in the form it was saved in".to_owned())?;
        let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(self.key(place)?));
        let secret = cipher
            .decrypt(&nonce, Payload { msg: sealed, aad: owner.as_bytes() })
            .map_err(|_| "it doesn't open with this computer's key".to_owned())?;
        String::from_utf8(secret).map_err(|_| "it doesn't open with this computer's key".to_owned())
    }
}

/// A secret as a file holds it: sealed, or, in a file from before they were
/// (plain text from 2026-10-24 to 2026-11-13), plain until it can be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Sealed(String),
    Plain(String),
}

impl Vault {
    /// Seals every plain secret, each for its owner, with the key at `place`,
    /// or where a new file's go if `place` doesn't say yet. All or none.
    pub fn seal_all<'a>(
        &self,
        place: &mut Option<KeyPlace>,
        kept: impl IntoIterator<Item = (String, &'a mut Kept)>,
    ) -> Result<(), String> {
        let mut plain: Vec<(String, &mut Kept)> =
            kept.into_iter().filter(|(_, kept)| matches!(kept, Kept::Plain(_))).collect();
        if plain.is_empty() {
            return Ok(());
        }
        let at = match *place {
            Some(at) => at,
            None => self.place_for_new()?,
        };
        let sealed = plain
            .iter()
            .map(|(owner, kept)| match kept {
                Kept::Plain(secret) => self.seal(at, secret, owner),
                Kept::Sealed(sealed) => Ok(sealed.clone()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        for ((_, kept), sealed) in plain.iter_mut().zip(sealed) {
            **kept = Kept::Sealed(sealed);
        }
        *place = Some(at);
        Ok(())
    }

    /// Seals every secret again with the key at `to`, from the key at
    /// `place`, and says `place` is `to` now. The old key has to be there; a
    /// secret that won't open with it (locked on another computer) stays as
    /// it was, opening no more than it did. All or none.
    pub fn relock<'a>(
        &self,
        place: &mut Option<KeyPlace>,
        to: KeyPlace,
        kept: impl IntoIterator<Item = (String, &'a mut Kept)>,
    ) -> Result<(), String> {
        let mut kept: Vec<(String, &mut Kept)> = kept.into_iter().collect();
        if let Some(from) = *place
            && kept.iter().any(|(_, k)| matches!(k, Kept::Sealed(_)))
        {
            self.key(from)?;
        }
        self.key(to)?;
        let mut opened = Vec::with_capacity(kept.len());
        for (owner, k) in &kept {
            opened.push(match k {
                Kept::Plain(secret) => Some(secret.clone()),
                Kept::Sealed(_) => self.reveal(*place, k, owner).ok(),
            });
        }
        let mut sealed = Vec::with_capacity(kept.len());
        for ((owner, _), secret) in kept.iter().zip(&opened) {
            sealed.push(match secret {
                Some(secret) => Some(self.seal(to, secret, owner)?),
                None => None,
            });
        }
        for ((_, k), sealed) in kept.iter_mut().zip(sealed) {
            if let Some(sealed) = sealed {
                **k = Kept::Sealed(sealed);
            }
        }
        *place = Some(to);
        Ok(())
    }

    /// Whether secrets locked at `place` can be tried without asking anyone:
    /// this computer's key, or the store's once it's been read this run.
    pub fn can_check(&self, place: KeyPlace) -> bool {
        match place {
            KeyPlace::Computer | KeyPlace::Machine => true,
            KeyPlace::CredentialStore => {
                self.keys.lock().expect("vault keys").get(&place).is_some_and(Result::is_ok)
            }
        }
    }

    /// The secret `kept` holds for `owner`.
    pub fn reveal(&self, place: Option<KeyPlace>, kept: &Kept, owner: &str) -> Result<String, String> {
        match (kept, place) {
            (Kept::Plain(secret), _) => Ok(secret.clone()),
            (Kept::Sealed(sealed), Some(place)) => self.open(place, sealed, owner),
            (Kept::Sealed(_), None) => Err("the file doesn't say where its key is".to_owned()),
        }
    }
}

/// The key in the OS credential store, made on first use.
struct CredentialStore;

impl KeySource for CredentialStore {
    fn key(&self) -> Result<[u8; 32], String> {
        let place = if cfg!(target_os = "macos") {
            "the Keychain"
        } else if cfg!(windows) {
            "Credential Manager"
        } else {
            "the keyring"
        };
        let fail = |e: keyring::Error| format!("couldn't reach {place}: {e}");
        let entry = keyring::Entry::new(SERVICE, ACCOUNT).map_err(fail)?;
        match entry.get_password() {
            Ok(text) => STANDARD
                .decode(text.trim())
                .ok()
                .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
                .ok_or_else(|| format!("the key in {place} isn't one this app made")),
            Err(keyring::Error::NoEntry) => {
                let key: [u8; 32] = Key::<Aes256Gcm>::generate().into();
                entry.set_password(&STANDARD.encode(key)).map_err(fail)?;
                Ok(key)
            }
            Err(e) => Err(fail(e)),
        }
    }

    fn forget(&self) -> Result<(), String> {
        let entry = keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| e.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn running(&self) -> Result<(), String> {
        store_running()
    }
}

/// The credential store's name on this system, as Settings says it.
pub fn store_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Your Keychain"
    } else if cfg!(windows) {
        "Credential Manager"
    } else {
        "Your keyring"
    }
}

/// Whether a credential store answers at all: on Linux there may be none
/// running. Asked only there; elsewhere there always is one, and asking
/// macOS's would put up its question.
pub fn store_running() -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let entry = keyring::Entry::new(SERVICE, "is-there-a-keyring").map_err(|e| e.to_string())?;
    match entry.get_password() {
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err("None is running here: GNOME Keyring or KWallet.".to_owned()),
    }
}

/// A key made from this computer (2026-12-12): its id and a random value kept
/// in `file`, beside the secrets, made the first time; on Windows, a random
/// key in `file`, locked to your sign-in by Windows (DPAPI). A file there
/// that can't be read is left alone: making a new one would lock out what the
/// old one opens.
pub struct ThisComputer {
    pub file: PathBuf,
    /// The computer's id (macOS's hardware UUID, Linux's machine-id).
    pub id: Box<dyn Fn() -> Result<String, String> + Send + Sync>,
}

/// What `secrets-lock.json` holds: the random value, or Windows' locked key.
#[derive(Serialize, Deserialize)]
struct LockFile {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    random: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protected: Option<String>,
}

impl ThisComputer {
    /// What the file holds, or `None` when there's no file yet.
    fn read(&self) -> Result<Option<LockFile>, String> {
        let unreadable = |why: String| format!("couldn't read {}: {why}", self.file.display());
        match std::fs::read_to_string(&self.file) {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| unreadable(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(unreadable(e.to_string())),
        }
    }

    fn write(&self, file: &LockFile) -> Result<(), String> {
        serde_json::to_string_pretty(file)
            .map_err(std::io::Error::other)
            .and_then(|json| crate::secrets::write_private(&self.file, &json))
            .map_err(|e| format!("couldn't write {}: {e}", self.file.display()))
    }

    fn bytes(text: &str, what: &str) -> Result<Vec<u8>, String> {
        STANDARD.decode(text.trim()).map_err(|_| format!("{what} isn't one this app made"))
    }

    /// The id and random value, mixed. (Windows locks its key instead.)
    #[cfg_attr(windows, allow(dead_code))]
    fn made(&self) -> Result<[u8; 32], String> {
        use sha2::{Digest, Sha256};
        let id = (self.id)()?;
        let random = match self.read()? {
            Some(LockFile { random: Some(random), .. }) => Self::bytes(&random, "the random value")?,
            Some(_) => return Err(format!("{} was made on another kind of system", self.file.display())),
            None => {
                let random: [u8; 32] = Key::<Aes256Gcm>::generate().into();
                let file = LockFile { version: 1, random: Some(STANDARD.encode(random)), protected: None };
                self.write(&file)?;
                random.to_vec()
            }
        };
        let mut hash = Sha256::new();
        hash.update(b"ottosql saved secrets\0");
        hash.update(id.trim().as_bytes());
        hash.update(b"\0");
        hash.update(&random);
        Ok(hash.finalize().into())
    }

    /// Windows' way: a random key, locked to your sign-in.
    #[cfg(windows)]
    fn locked(&self) -> Result<[u8; 32], String> {
        match self.read()? {
            Some(LockFile { protected: Some(text), .. }) => {
                let opened = dpapi::unprotect(&Self::bytes(&text, "the locked key")?)?;
                <[u8; 32]>::try_from(opened).map_err(|_| "the locked key isn't one this app made".to_owned())
            }
            Some(_) => Err(format!("{} was made on another kind of system", self.file.display())),
            None => {
                let key: [u8; 32] = Key::<Aes256Gcm>::generate().into();
                let protected = STANDARD.encode(dpapi::protect(&key)?);
                self.write(&LockFile { version: 1, random: None, protected: Some(protected) })?;
                Ok(key)
            }
        }
    }
}

impl KeySource for ThisComputer {
    #[cfg(windows)]
    fn key(&self) -> Result<[u8; 32], String> {
        self.locked()
    }

    #[cfg(not(windows))]
    fn key(&self) -> Result<[u8; 32], String> {
        self.made()
    }
}

/// This computer's id: macOS's hardware UUID, Linux's machine-id. (Windows
/// locks its key with DPAPI instead.)
fn machine_id() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        #[repr(C)]
        struct Timespec {
            seconds: i64,
            nanoseconds: i64,
        }
        unsafe extern "C" {
            /// The hardware UUID, as System Information shows it (libSystem).
            fn gethostuuid(id: *mut u8, wait: *const Timespec) -> i32;
        }
        let mut id = [0u8; 16];
        let wait = Timespec { seconds: 0, nanoseconds: 0 };
        // SAFETY: `id` is the 16 bytes a uuid_t is, and `wait` lives through the call.
        let failed = unsafe { gethostuuid(id.as_mut_ptr(), &wait) } != 0;
        if failed || id == [0; 16] {
            return Err("this Mac gave no hardware id to make a key from".to_owned());
        }
        Ok(id.iter().map(|b| format!("{b:02x}")).collect())
    }
    #[cfg(not(target_os = "macos"))]
    {
        ["/etc/machine-id", "/var/lib/dbus/machine-id"]
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok().filter(|id| !id.trim().is_empty()))
            .ok_or_else(|| "this computer has no machine id to make a key from".to_owned())
    }
}

/// Windows' own encryption, locked to the signed-in user (CryptProtectData).
#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;

    #[repr(C)]
    struct Blob {
        len: u32,
        data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    /// Never a dialog.
    const UI_FORBIDDEN: u32 = 0x1;
    const ENTROPY: &[u8] = b"ottosql saved secrets";

    fn blob(bytes: &[u8]) -> Blob {
        Blob { len: bytes.len() as u32, data: bytes.as_ptr().cast_mut() }
    }

    /// Copies what Windows gave out, and frees it.
    fn taken(output: Blob) -> Vec<u8> {
        // SAFETY: Windows filled `output` with `len` bytes it allocated, freed here once copied.
        unsafe {
            let bytes = std::slice::from_raw_parts(output.data, output.len as usize).to_vec();
            LocalFree(output.data.cast());
            bytes
        }
    }

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        let (input, entropy) = (blob(data), blob(ENTROPY));
        let mut output = Blob { len: 0, data: std::ptr::null_mut() };
        let reserved = std::ptr::null_mut();
        // SAFETY: the blobs point at slices that outlive the call; Windows only reads them.
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &entropy,
                reserved,
                std::ptr::null(),
                UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(format!("Windows couldn't lock the key: {}", std::io::Error::last_os_error()));
        }
        Ok(taken(output))
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
        let (input, entropy) = (blob(data), blob(ENTROPY));
        let mut output = Blob { len: 0, data: std::ptr::null_mut() };
        let (no_description, reserved) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: as in `protect`.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                no_description,
                &entropy,
                reserved,
                std::ptr::null(),
                UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(format!(
                "it was locked by another Windows sign-in: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(taken(output))
    }
}

/// A key made from the machine's id alone (Linux's machine-id), as files were
/// locked from 2026-11-13 to 2026-12-12 with no keyring: read to move them.
pub struct MachineId {
    pub paths: Vec<PathBuf>,
}

impl KeySource for MachineId {
    fn key(&self) -> Result<[u8; 32], String> {
        use sha2::{Digest, Sha256};
        let id = self
            .paths
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok().filter(|id| !id.trim().is_empty()))
            .ok_or_else(|| "this computer has no machine id to make a key from".to_owned())?;
        Ok(Sha256::digest(format!("ottosql saved secrets {}", id.trim())).into())
    }
}

struct Fixed(Result<[u8; 32], String>);

impl KeySource for Fixed {
    fn key(&self) -> Result<[u8; 32], String> {
        self.0.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: KeyPlace = KeyPlace::CredentialStore;

    #[test]
    fn a_secret_opens_only_for_its_owner_and_key() {
        let vault = Vault::fixed([7; 32]);
        let sealed = vault.seal(PLACE, "dba", "password a").unwrap();
        assert!(!sealed.contains("dba"));
        assert_eq!(vault.open(PLACE, &sealed, "password a").unwrap(), "dba");
        // Moved onto another connection, or opened with another key, it doesn't open.
        assert!(vault.open(PLACE, &sealed, "password b").is_err());
        assert!(Vault::fixed([8; 32]).open(PLACE, &sealed, "password a").is_err());
        // Changed by one character, it doesn't either.
        let mut bytes = STANDARD.decode(&sealed).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        assert!(vault.open(PLACE, &STANDARD.encode(bytes), "password a").is_err());
        assert!(vault.open(PLACE, "not base64!", "password a").is_err());
    }

    #[test]
    fn the_same_secret_seals_differently_each_time() {
        let vault = Vault::fixed([7; 32]);
        let (a, b) = (vault.seal(PLACE, "dba", "x").unwrap(), vault.seal(PLACE, "dba", "x").unwrap());
        assert_ne!(a, b);
    }

    #[test]
    fn with_no_credential_store_the_machine_id_keys_it() {
        let dir = tempfile::tempdir().unwrap();
        let id = dir.path().join("machine-id");
        std::fs::write(&id, "4c4c4544004e3410\n").unwrap();
        let machine = || Box::new(MachineId { paths: vec![dir.path().join("missing"), id.clone()] });
        let none = || Box::new(Fixed(Err("no keyring".into())));
        let vault = Vault::with(none(), none(), Some(machine()));
        let sealed = vault.seal(KeyPlace::Machine, "dba", "x").unwrap();
        // The same machine makes the same key; another doesn't.
        let again = Vault::with(none(), none(), Some(machine()));
        assert_eq!(again.open(KeyPlace::Machine, &sealed, "x").unwrap(), "dba");
        std::fs::write(&id, "a-different-machine").unwrap();
        let other = Vault::with(none(), none(), Some(machine()));
        assert!(other.open(KeyPlace::Machine, &sealed, "x").is_err());
        // Without a key, it says why.
        assert_eq!(Vault::unreachable("no keyring").place_for_new(), Err("no keyring".to_owned()));
    }

    fn this_computer(file: &std::path::Path, id: &'static str) -> Box<ThisComputer> {
        Box::new(ThisComputer { file: file.to_owned(), id: Box::new(move || Ok(id.to_owned())) })
    }

    /// This computer's key: its id and a random value made once, in a file only
    /// you can read. The same id and file make the same key; another id, or
    /// another file's random value, don't.
    #[cfg(not(windows))]
    #[test]
    fn this_computer_s_key_is_its_id_and_a_random_value_made_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secrets-lock.json");
        let unused = || Box::new(Fixed(Err("not asked".into())));
        let vault = Vault::with(unused(), this_computer(&file, "id-1"), None);
        assert_eq!(vault.place_for_new(), Ok(KeyPlace::Computer), "the default");
        let sealed = vault.seal(KeyPlace::Computer, "dba", "x").unwrap();
        let made = std::fs::read_to_string(&file).unwrap();
        assert!(made.contains("\"random\""), "{made}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let again = Vault::with(unused(), this_computer(&file, "id-1"), None);
        assert_eq!(again.open(KeyPlace::Computer, &sealed, "x").unwrap(), "dba");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), made, "made once");
        // Another computer, with the files copied to it.
        let elsewhere = Vault::with(unused(), this_computer(&file, "id-2"), None);
        assert!(elsewhere.open(KeyPlace::Computer, &sealed, "x").is_err());
        // The random value lost: a new one, which doesn't open what the old one locked.
        std::fs::remove_file(&file).unwrap();
        let fresh = Vault::with(unused(), this_computer(&file, "id-1"), None);
        assert!(fresh.open(KeyPlace::Computer, &sealed, "x").is_err());
    }

    /// A file there that can't be read isn't replaced: what it opens would be lost.
    #[cfg(not(windows))]
    #[test]
    fn an_unreadable_lock_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secrets-lock.json");
        std::fs::write(&file, "{ not json").unwrap();
        let vault = Vault::with(Box::new(Fixed(Err("unused".into()))), this_computer(&file, "id-1"), None);
        let why = vault.place_for_new().unwrap_err();
        assert!(why.contains("couldn't read"), "{why}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
    }

    /// What new secrets are locked to follows the choice.
    #[test]
    fn new_secrets_go_where_the_lock_says() {
        let vault = Vault::fixed([7; 32]);
        assert_eq!(vault.place_for_new(), Ok(KeyPlace::Computer));
        vault.set_lock(KeyPlace::CredentialStore);
        assert_eq!(vault.place_for_new(), Ok(KeyPlace::CredentialStore));
        let sealed = vault.seal(KeyPlace::CredentialStore, "dba", "x").unwrap();
        assert!(vault.open(KeyPlace::Computer, &sealed, "x").is_err(), "two keys");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_s_id_is_its_hardware_uuid() {
        let id = machine_id().unwrap();
        assert_eq!(id.len(), 32, "16 bytes, in hex");
        assert_eq!(machine_id().unwrap(), id, "the same every time");
    }
}
