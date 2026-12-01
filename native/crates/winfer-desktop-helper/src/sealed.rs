//! The never-touch list on disk, sealed: `{ "list": …, "mac": HMAC-SHA256(key, list) }` with a
//! key only the helper holds (its Keychain item, see `macos::KeychainKey`; other processes get a
//! macOS prompt). Any process running as the user can write the file (the conductor's shell, an
//! agent), but not make a seal that verifies: such a file is moved aside, the shipped defaults
//! apply, and Settings → Jarvis says so. Changes take effect only through the helper, that is
//! through Settings → Jarvis.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use winfer_core::jarvis_policy::NeverTouchList;

/// Where the seal's key comes from.
pub trait KeySource: Send {
    /// The key, made (and stored) on first use.
    fn key(&self) -> Result<[u8; 32], String>;
}

/// A fixed key (tests; and helpers without a keychain, which then protect nothing).
pub struct MemKey(pub [u8; 32]);

impl KeySource for MemKey {
    fn key(&self) -> Result<[u8; 32], String> {
        Ok(self.0)
    }
}

pub fn hmac_sha256(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    k[..32].copy_from_slice(key);
    let (mut ipad, mut opad) = ([0x36u8; 64], [0x5cu8; 64]);
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let inner = Sha256::new().chain_update(ipad).chain_update(msg).finalize();
    let outer = Sha256::new().chain_update(opad).chain_update(inner).finalize();
    outer.into()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The bytes the seal covers: the list's canonical JSON.
fn covered(list: &NeverTouchList) -> Vec<u8> {
    serde_json::to_vec(list).unwrap_or_default()
}

#[derive(Serialize, Deserialize)]
struct Sealed {
    list: Value,
    mac: String,
}

/// What loading found.
#[derive(Debug, PartialEq)]
pub struct Loaded {
    pub list: NeverTouchList,
    /// Why the file wasn't used (shown in Settings → Jarvis), if it wasn't.
    pub warning: Option<String>,
}

fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Reads and verifies `bytes`; `Err` says why it doesn't count.
pub fn verify(bytes: &[u8], key: &[u8; 32]) -> Result<NeverTouchList, String> {
    let sealed: Sealed = serde_json::from_slice(bytes).map_err(|_| "the file isn't a sealed list".to_string())?;
    let list: NeverTouchList = serde_json::from_value(sealed.list).map_err(|_| "the list in it doesn't read".to_string())?;
    // Re-serialized, so the seal covers what is used, not the file's spelling of it.
    if !same(&hex(&hmac_sha256(key, &covered(&list))), &sealed.mac) {
        return Err("its seal doesn't match: it was changed outside Settings → Jarvis".into());
    }
    Ok(list)
}

pub fn seal(list: &NeverTouchList, key: &[u8; 32]) -> Vec<u8> {
    let sealed = Sealed { list: serde_json::to_value(list).unwrap_or(Value::Null), mac: hex(&hmac_sha256(key, &covered(list))) };
    serde_json::to_vec_pretty(&sealed).unwrap_or_default()
}

/// The helper's own settings, sealed like the list (`settings.json` beside it) so that no other
/// process can switch them: a file that doesn't verify is ignored and the safe defaults apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperSettings {
    /// Actions the user asked for run without a yes (card or spoken); those that seem to come
    /// from untrusted content still ask (docs/plans/jarvis-desktop.md 4.1, 4.4).
    #[serde(default)]
    pub auto_approve: bool,
}

/// The bytes the settings' seal covers (tagged, so a list's seal never verifies settings).
fn covered_settings(s: &HelperSettings) -> Vec<u8> {
    let mut v = b"winfer-desktop-helper settings\n".to_vec();
    v.extend(serde_json::to_vec(s).unwrap_or_default());
    v
}

#[derive(Serialize, Deserialize)]
struct SealedSettings {
    settings: Value,
    mac: String,
}

pub fn verify_settings(bytes: &[u8], key: &[u8; 32]) -> Result<HelperSettings, String> {
    let sealed: SealedSettings = serde_json::from_slice(bytes).map_err(|_| "the file isn't sealed settings".to_string())?;
    let settings: HelperSettings = serde_json::from_value(sealed.settings).map_err(|_| "the settings in it don't read".to_string())?;
    if !same(&hex(&hmac_sha256(key, &covered_settings(&settings))), &sealed.mac) {
        return Err("its seal doesn't match: it was changed outside Settings → Jarvis".into());
    }
    Ok(settings)
}

pub fn seal_settings(settings: &HelperSettings, key: &[u8; 32]) -> Vec<u8> {
    let sealed = SealedSettings { settings: serde_json::to_value(settings).unwrap_or(Value::Null), mac: hex(&hmac_sha256(key, &covered_settings(settings))) };
    serde_json::to_vec_pretty(&sealed).unwrap_or_default()
}

/// The list's file and its key.
pub struct ListFile {
    pub path: PathBuf,
    pub key: Box<dyn KeySource>,
}

impl ListFile {
    pub fn new(path: PathBuf, key: impl KeySource + 'static) -> Self {
        Self { path, key: Box::new(key) }
    }

    fn rejected(&self) -> PathBuf {
        self.path.with_extension("json.rejected")
    }

    /// The list: the file's if it verifies, else the defaults with a warning (a file that fails
    /// is moved aside, so the next save starts clean and the user can look at it).
    pub fn load(&self) -> Loaded {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Loaded { list: NeverTouchList::with_defaults(), warning: None },
            Err(e) => return Loaded { list: NeverTouchList::with_defaults(), warning: Some(format!("The never-touch list couldn't be read ({e}); the defaults apply.")) },
        };
        let key = match self.key.key() {
            Ok(k) => k,
            Err(e) => return Loaded { list: NeverTouchList::with_defaults(), warning: Some(format!("The never-touch list's key couldn't be read ({e}); the defaults apply.")) },
        };
        match verify(&bytes, &key) {
            Ok(list) => Loaded { list, warning: None },
            Err(why) => {
                let _ = std::fs::rename(&self.path, self.rejected());
                Loaded {
                    list: NeverTouchList::with_defaults(),
                    warning: Some(format!("The saved never-touch list was refused: {why}. The defaults apply; your changes from before need to be made again here. (The refused file: {})", self.rejected().display())),
                }
            }
        }
    }

    fn settings_path(&self) -> PathBuf {
        self.path.with_file_name("settings.json")
    }

    /// The helper's settings: the file's if it verifies, else the defaults (with why not).
    pub fn load_settings(&self) -> (HelperSettings, Option<String>) {
        let bytes = match std::fs::read(self.settings_path()) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (HelperSettings::default(), None),
            Err(e) => return (HelperSettings::default(), Some(format!("Jarvis's settings couldn't be read ({e}); it asks before risky actions."))),
        };
        match self.key.key().and_then(|k| verify_settings(&bytes, &k)) {
            Ok(s) => (s, None),
            Err(why) => (HelperSettings::default(), Some(format!("Jarvis's saved settings were refused: {why}. It asks before risky actions until you change them here."))),
        }
    }

    pub fn save_settings(&self, settings: &HelperSettings) -> io::Result<()> {
        let key = self.key.key().map_err(io::Error::other)?;
        if let Some(dir) = self.path.parent() {
            crate::service::create_private_dir(dir)?;
        }
        write_private(&self.settings_path(), &seal_settings(settings, &key))
    }

    pub fn save(&self, list: &NeverTouchList) -> io::Result<()> {
        let key = self.key.key().map_err(io::Error::other)?;
        if let Some(dir) = self.path.parent() {
            crate::service::create_private_dir(dir)?;
        }
        write_private(&self.path, &seal(list, &key))
    }
}

/// Writes `bytes` to `path` (0600) through a temporary file and a rename.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut f = options.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        std::env::temp_dir().join(format!("wdh-seal-{}", rand::random::<u64>()))
    }

    #[test]
    fn hmac_matches_the_rfc_4231_style_vector() {
        // HMAC-SHA256 with a 32-byte key of 0x0b and "Hi There" (RFC 4231 case 1 uses 20 bytes;
        // padding the key with zeros to 64 bytes is the same computation).
        let mut key = [0u8; 32];
        key[..20].copy_from_slice(&[0x0b; 20]);
        assert_eq!(hex(&hmac_sha256(&key, b"Hi There")), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
    }

    #[test]
    fn settings_are_sealed_and_a_forged_file_is_ignored() {
        let d = dir();
        let f = ListFile::new(d.join("never-touch.json"), MemKey([7; 32]));
        assert_eq!(f.load_settings(), (HelperSettings::default(), None));
        f.save_settings(&HelperSettings { auto_approve: true }).unwrap();
        assert_eq!(f.load_settings(), (HelperSettings { auto_approve: true }, None));
        // Another key (another process) can't make settings that count.
        let forged = seal_settings(&HelperSettings { auto_approve: true }, &[8; 32]);
        std::fs::write(d.join("settings.json"), forged).unwrap();
        let (s, warning) = f.load_settings();
        assert!(!s.auto_approve && warning.is_some());
        // Nor does editing the value, or passing a list's seal off as settings.
        std::fs::write(d.join("settings.json"), br#"{"settings":{"auto_approve":true},"mac":"00"}"#).unwrap();
        assert!(!f.load_settings().0.auto_approve);
        let list = seal(&NeverTouchList::with_defaults(), &[7; 32]);
        assert!(verify_settings(&list, &[7; 32]).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_sealed_list_round_trips() {
        let d = dir();
        let f = ListFile::new(d.join("never-touch.json"), MemKey([7; 32]));
        assert_eq!(f.load(), Loaded { list: NeverTouchList::with_defaults(), warning: None });
        let mut list = NeverTouchList::with_defaults();
        list.add_domain("Bank", "bank.example").unwrap();
        list.remove("1password", true).unwrap();
        f.save(&list).unwrap();
        assert_eq!(f.load(), Loaded { list, warning: None });
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn edits_outside_the_helper_are_refused() {
        let d = dir();
        let path = d.join("never-touch.json");
        let f = ListFile::new(path.clone(), MemKey([7; 32]));
        let mut list = NeverTouchList::with_defaults();
        list.add_domain("Bank", "bank.example").unwrap();
        f.save(&list).unwrap();
        // A shell removes 1Password from the list and keeps the old seal.
        let text = std::fs::read_to_string(&path).unwrap();
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v["list"]["removed_defaults"] = serde_json::json!(["1password"]);
        std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
        let got = f.load();
        assert_eq!(got.list, NeverTouchList::with_defaults());
        assert!(got.warning.as_deref().unwrap().contains("seal doesn't match"), "{got:?}");
        assert!(!path.exists() && path.with_extension("json.rejected").exists());
        // The next load starts from the defaults without a warning; the next save seals again.
        assert_eq!(f.load().warning, None);
        f.save(&list).unwrap();
        assert_eq!(f.load().list, list);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn unsealed_foreign_and_unreadable_files_fall_back() {
        let d = dir();
        let path = d.join("never-touch.json");
        crate::service::create_private_dir(&d).unwrap();
        let f = ListFile::new(path.clone(), MemKey([7; 32]));
        // The old unsealed format (or a hand-written list).
        std::fs::write(&path, br#"{"user":[],"removed_defaults":["1password"]}"#).unwrap();
        let got = f.load();
        assert_eq!(got.list, NeverTouchList::with_defaults());
        assert!(got.warning.is_some());
        // Sealed with another key (copied from another machine or made up).
        let mut other = NeverTouchList::with_defaults();
        other.remove("1password", true).unwrap();
        std::fs::write(&path, seal(&other, &[9; 32])).unwrap();
        assert!(f.load().warning.is_some());
        std::fs::write(&path, b"garbage").unwrap();
        assert!(f.load().warning.is_some());
        let _ = std::fs::remove_dir_all(d);
    }

    struct NoKey;
    impl KeySource for NoKey {
        fn key(&self) -> Result<[u8; 32], String> {
            Err("keychain locked".into())
        }
    }

    #[test]
    fn without_its_key_the_list_is_the_defaults() {
        let d = dir();
        let path = d.join("never-touch.json");
        let mut list = NeverTouchList::with_defaults();
        list.remove("1password", true).unwrap();
        ListFile::new(path.clone(), MemKey([1; 32])).save(&list).unwrap();
        let got = ListFile::new(path.clone(), NoKey).load();
        assert_eq!(got.list, NeverTouchList::with_defaults());
        assert!(got.warning.unwrap().contains("keychain locked"));
        // Not moved aside: the key may come back.
        assert!(path.exists());
        assert!(ListFile::new(path, NoKey).save(&list).is_err());
        let _ = std::fs::remove_dir_all(d);
    }
}
