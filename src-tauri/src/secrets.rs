//! Passwords and session cookies, kept in the operating system's keychain:
//! Windows Credential Manager, the macOS Keychain, or the Secret Service on
//! Linux (GNOME Keyring, KWallet). They never reach the web view: commands
//! only say whether a secret is set.
//!
//! Where no keychain is available (e.g. a Linux session without a keyring
//! service), secrets go to `secrets.json` in the app's data folder instead,
//! readable by this user only, and [`Stored::File`] tells the UI so.
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The keychain "service" every secret of the app is filed under.
const SERVICE: &str = "app.openkaraoke.desktop";
const FALLBACK: &str = "secrets.json";

/// Where a secret was saved.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Stored {
    Keychain,
    File,
}

/// A keychain: the system's, or an in-memory one in tests.
pub trait Vault: Send + Sync {
    /// `Ok(None)`: no such secret. `Err`: the keychain can't be used.
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    fn set(&self, name: &str, value: &str) -> Result<(), String>;
    fn delete(&self, name: &str) -> Result<(), String>;
}

/// The operating system's keychain.
pub struct System;

impl System {
    fn entry(name: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, name).map_err(|e| e.to_string())
    }
}

impl Vault for System {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        match Self::entry(name)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        Self::entry(name)?.set_password(value).map_err(|e| e.to_string())
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        match Self::entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

static APP: std::sync::OnceLock<Secrets> = std::sync::OnceLock::new();

/// Set up the app's secrets (at startup, once the data folder is known).
pub fn init(data: &Path) {
    let _ = APP.set(Secrets::new(data));
}

/// The app's secrets. Calls may block (the keychain can ask the user to
/// unlock it): from async code, run them with `spawn_blocking`.
pub fn app() -> &'static Secrets {
    APP.get().expect("secrets::init runs at startup")
}

/// The secrets of this app, in `vault` or, without one, in a file.
pub struct Secrets<V: Vault = System> {
    vault: V,
    file: PathBuf,
    /// Serialises read-modify-write of the fallback file.
    lock: Mutex<()>,
}

impl Secrets<System> {
    pub fn new(data: &Path) -> Self {
        Self::with_vault(System, data)
    }
}

impl<V: Vault> Secrets<V> {
    pub fn with_vault(vault: V, data: &Path) -> Self {
        Self { vault, file: data.join(FALLBACK), lock: Mutex::new(()) }
    }

    fn read_file(&self) -> BTreeMap<String, String> {
        std::fs::read(&self.file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn write_file(&self, all: &BTreeMap<String, String>) -> Result<(), String> {
        if all.is_empty() {
            let _ = std::fs::remove_file(&self.file);
            return Ok(());
        }
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&self.file, serde_json::to_vec_pretty(all).unwrap()).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.file, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn file_remove(&self, name: &str) {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.read_file();
        if all.remove(name).is_some() {
            let _ = self.write_file(&all);
        }
    }

    pub fn get(&self, name: &str) -> Option<String> {
        match self.vault.get(name) {
            Ok(Some(v)) => Some(v),
            // Not in the keychain (or no keychain): maybe in the file.
            _ => {
                let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
                self.read_file().remove(name)
            }
        }
    }

    pub fn set(&self, name: &str, value: &str) -> Result<Stored, String> {
        match self.vault.set(name, value) {
            Ok(()) => {
                // Saved properly now: drop any copy in the file.
                self.file_remove(name);
                Ok(Stored::Keychain)
            }
            Err(_) => {
                let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
                let mut all = self.read_file();
                all.insert(name.to_string(), value.to_string());
                self.write_file(&all)?;
                Ok(Stored::File)
            }
        }
    }

    pub fn delete(&self, name: &str) {
        let _ = self.vault.delete(name);
        self.file_remove(name);
    }

    /// Whether the keychain works here (a test write and delete).
    pub fn keychain_works(&self) -> bool {
        let probe = "open-karaoke-probe";
        let ok = self.vault.set(probe, "1").is_ok() && self.vault.get(probe).ok().flatten().as_deref() == Some("1");
        let _ = self.vault.delete(probe);
        ok
    }
}

#[cfg(test)]
pub mod test_vault {
    use super::Vault;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// An in-memory keychain; `broken` acts like a system without one.
    #[derive(Default)]
    pub struct Memory {
        pub items: Mutex<HashMap<String, String>>,
        pub broken: bool,
    }

    impl Vault for Memory {
        fn get(&self, name: &str) -> Result<Option<String>, String> {
            if self.broken {
                return Err("no keychain".into());
            }
            Ok(self.items.lock().unwrap().get(name).cloned())
        }
        fn set(&self, name: &str, value: &str) -> Result<(), String> {
            if self.broken {
                return Err("no keychain".into());
            }
            self.items.lock().unwrap().insert(name.into(), value.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<(), String> {
            if self.broken {
                return Err("no keychain".into());
            }
            self.items.lock().unwrap().remove(name);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_vault::Memory;
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ok-secrets-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn keeps_secrets_in_the_keychain() {
        let dir = temp_dir("keychain");
        let s = Secrets::with_vault(Memory::default(), &dir);
        assert_eq!(s.set("usdb", "hunter2"), Ok(Stored::Keychain));
        assert_eq!(s.get("usdb").as_deref(), Some("hunter2"));
        assert!(!dir.join(FALLBACK).exists(), "nothing written to disk");
        s.delete("usdb");
        assert_eq!(s.get("usdb"), None);
        assert!(s.keychain_works());
    }

    #[test]
    fn falls_back_to_a_file_without_a_keychain() {
        let dir = temp_dir("file");
        let s = Secrets::with_vault(Memory { broken: true, ..Default::default() }, &dir);
        assert!(!s.keychain_works());
        assert_eq!(s.set("a", "1"), Ok(Stored::File));
        assert_eq!(s.set("b", "2"), Ok(Stored::File));
        assert_eq!(s.get("a").as_deref(), Some("1"));
        s.delete("a");
        assert_eq!(s.get("a"), None);
        assert_eq!(s.get("b").as_deref(), Some("2"));
        s.delete("b");
        assert!(!dir.join(FALLBACK).exists(), "empty file removed");
    }

    /// The real system keychain, with a throwaway entry:
    /// `cargo test --lib -- --ignored system_keychain`.
    #[test]
    #[ignore = "uses the system keychain"]
    fn system_keychain_round_trip() {
        let name = format!("open-karaoke-test-{}", std::process::id());
        let v = System;
        v.set(&name, "secret value ✓").expect("set");
        assert_eq!(v.get(&name).expect("get").as_deref(), Some("secret value ✓"));
        v.delete(&name).expect("delete");
        assert_eq!(v.get(&name).expect("get after delete"), None);
        assert!(Secrets::with_vault(System, &temp_dir("system")).keychain_works());
    }

    #[test]
    fn moving_to_the_keychain_drops_the_file_copy() {
        let dir = temp_dir("move");
        Secrets::with_vault(Memory { broken: true, ..Default::default() }, &dir).set("a", "old").unwrap();
        let s = Secrets::with_vault(Memory::default(), &dir);
        assert_eq!(s.get("a").as_deref(), Some("old"), "still readable from the file");
        assert_eq!(s.set("a", "new"), Ok(Stored::Keychain));
        assert!(!dir.join(FALLBACK).exists());
        assert_eq!(s.get("a").as_deref(), Some("new"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
