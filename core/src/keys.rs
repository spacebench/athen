//! The keys of the server's two doors: the API, for the user, and the tools, for the agents.
//!
//! - The password of the user gives every right in the project. Only its hash is kept, in `.athen/password`,
//!   and it is read again each time: a new password closes the door to the old one at once.
//! - The window that has the server inside it uses a key that lives as long as the program.
//! - Each turn of an agent has its own key, which says who it is and in which channel. It ends with the turn.
//!
//! They all have 256 random bits: a fast hash is enough, as nobody can try them all.
use crate::Result;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type Hash = [u8; 32];

pub struct Keys {
    password: PathBuf,
    window: String,
    /// The agent and the channel of each turn.
    turns: Mutex<HashMap<Hash, (String, String)>>,
    /// Held while a wrong key is being answered.
    pub wrong: Mutex<()>,
}

impl Keys {
    pub fn open(dir: &Path) -> Result<Self> {
        Ok(Self {
            password: dir.join("password"),
            window: new_key("window")?,
            turns: Mutex::default(),
            wrong: Mutex::default(),
        })
    }

    /// The key of the window that is in this program.
    pub fn window(&self) -> &str {
        &self.window
    }

    pub fn has_password(&self) -> bool {
        self.password_hash().is_some()
    }

    fn password_hash(&self) -> Option<Hash> {
        let text = fs::read_to_string(&self.password).ok()?;
        let hex = text.trim().strip_prefix("sha256:").filter(|h| h.len() == 64 && h.is_ascii())?;
        let mut hash = Hash::default();
        for (i, byte) in hash.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(hash)
    }

    pub fn is_user(&self, key: &str) -> bool {
        let given = hash(key);
        same(&given, &hash(&self.window)) | self.password_hash().is_some_and(|h| same(&given, &h))
    }

    /// A key for one turn.
    pub fn start_turn(&self, agent: &str, channel: &str) -> Result<String> {
        let key = new_key("agent")?;
        self.turns.lock().unwrap().insert(hash(&key), (agent.into(), channel.into()));
        Ok(key)
    }

    pub fn end_turn(&self, key: &str) {
        self.turns.lock().unwrap().remove(&hash(key));
    }

    pub fn turn(&self, key: &str) -> Option<(String, String)> {
        self.turns.lock().unwrap().get(&hash(key)).cloned()
    }
}

/// Make a new password for the project of a folder. It is the only time that it can be read.
pub fn new_password(dir: &Path) -> Result<String> {
    let key = new_key("user")?;
    let hex: String = hash(&key).iter().map(|b| format!("{b:02x}")).collect();
    write_private(&dir.join("password"), &format!("sha256:{hex}\n"))?;
    Ok(key)
}

/// `athen_user_...`: the beginning says what it is to who finds it where it should not be.
fn new_key(kind: &str) -> Result<String> {
    let mut bytes = Hash::default();
    getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(format!("athen_{kind}_{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

fn hash(key: &str) -> Hash {
    Sha256::digest(key.as_bytes()).into()
}

/// Takes the same time whatever differs.
fn same(a: &Hash, b: &Hash) -> bool {
    std::hint::black_box(a.iter().zip(b).fold(0, |all, (a, b)| all | (a ^ b))) == 0
}

/// A folder that only this user of the computer can open.
pub fn make_private_folder(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// Write a file that only this user of the computer can read.
pub fn write_private(path: &Path, content: &str) -> Result<()> {
    let _ = fs::remove_file(path); // another file could have other rights
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    Ok(options.open(path)?.write_all(content.as_bytes())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(new_key("test").unwrap());
        make_private_folder(&dir).unwrap();
        dir
    }

    #[test]
    fn only_the_hash_of_the_password_is_kept_and_a_new_one_ends_the_old_one() {
        let dir = folder();
        let keys = Keys::open(&dir).unwrap();
        assert!(!keys.has_password() && !keys.is_user("") && keys.is_user(keys.window()));
        let first = new_password(&dir).unwrap();
        let file = fs::read_to_string(dir.join("password")).unwrap();
        assert!(file.starts_with("sha256:") && !file.contains(&first[11..]));
        assert!(keys.is_user(&first) && !keys.is_user(&first[1..]) && !keys.is_user(file.trim()));
        let second = new_password(&dir).unwrap();
        assert!(!keys.is_user(&first) && keys.is_user(&second));
    }

    #[test]
    fn the_key_of_an_agent_opens_its_door_only_and_ends_with_the_turn() {
        let keys = Keys::open(&folder()).unwrap();
        let (louis, marie) = (keys.start_turn("louis", "general").unwrap(), keys.start_turn("marie", "a").unwrap());
        assert_ne!(louis, marie);
        assert!(!keys.is_user(&louis) && keys.turn(keys.window()).is_none());
        assert_eq!(keys.turn(&louis), Some(("louis".into(), "general".into())));
        keys.end_turn(&louis);
        assert!(keys.turn(&louis).is_none() && keys.turn(&marie).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_what_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder();
        fs::write(dir.join("x"), "old").unwrap();
        fs::set_permissions(dir.join("x"), fs::Permissions::from_mode(0o666)).unwrap();
        write_private(&dir.join("x"), "new").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&dir.join("x"))), (0o700, 0o600));
    }
}
