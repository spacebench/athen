//! Each turn of an agent has its own key for the tools, which says who it is and in which channel. It has
//! 256 random bits, and ends with the turn.
use crate::Result;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

type Hash = [u8; 32];

/// The agent and the channel of each turn.
#[derive(Default)]
pub struct Keys(Mutex<HashMap<Hash, (String, String)>>);

impl Keys {
    /// A key for one turn.
    pub fn start_turn(&self, agent: &str, channel: &str) -> Result<String> {
        let key = new_key()?;
        self.0.lock().unwrap().insert(hash(&key), (agent.into(), channel.into()));
        Ok(key)
    }

    pub fn end_turn(&self, key: &str) {
        self.0.lock().unwrap().remove(&hash(key));
    }

    pub fn turn(&self, key: &str) -> Option<(String, String)> {
        self.0.lock().unwrap().get(&hash(key)).cloned()
    }
}

fn new_key() -> Result<String> {
    let mut bytes = Hash::default();
    getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn hash(key: &str) -> Hash {
    Sha256::digest(key.as_bytes()).into()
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

    #[test]
    fn a_key_says_who_it_is_and_ends_with_the_turn() {
        let keys = Keys::default();
        let (louis, marie) = (keys.start_turn("louis", "general").unwrap(), keys.start_turn("marie", "a").unwrap());
        assert_eq!(keys.turn(&louis), Some(("louis".into(), "general".into())));
        keys.end_turn(&louis);
        assert!(keys.turn(&louis).is_none() && keys.turn(&marie).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_what_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(new_key().unwrap());
        make_private_folder(&dir).unwrap();
        fs::write(dir.join("x"), "old").unwrap();
        fs::set_permissions(dir.join("x"), fs::Permissions::from_mode(0o666)).unwrap();
        write_private(&dir.join("x"), "new").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&dir.join("x"))), (0o700, 0o600));
    }
}
