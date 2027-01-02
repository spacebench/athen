//! The folders that the user trusts, on this computer: the files of a project can give instructions to the
//! agents, and make their programs run commands. The list is not in the project, which could lie.
use std::path::{Path, PathBuf};

/// Where the list is kept, in the settings of the user.
fn list() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let settings = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))
    };
    Some(settings?.join("athen").join("trusted.json"))
}

fn read(list: &Path) -> Vec<PathBuf> {
    std::fs::read(list).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

/// An empty folder has nothing to fear.
fn is_trusted(folder: &Path, list: Option<&Path>) -> bool {
    let empty = std::fs::read_dir(folder).is_ok_and(|mut files| files.next().is_none());
    let known = || Some(read(list?).contains(&folder.canonicalize().ok()?));
    empty || !folder.exists() || known().unwrap_or(false)
}

fn add(folder: &Path, list: &Path) -> std::io::Result<()> {
    let (folder, mut all) = (folder.canonicalize()?, read(list));
    if !all.contains(&folder) {
        all.push(folder);
        std::fs::create_dir_all(list.parent().unwrap_or(list))?;
        std::fs::write(list, serde_json::to_vec_pretty(&all)?)?;
    }
    Ok(())
}

pub fn has(folder: &Path) -> bool {
    is_trusted(folder, list().as_deref())
}

/// If it cannot be kept, the question comes back next time.
pub fn keep(folder: &Path) {
    let _ = list().map(|list| add(folder, &list));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_with_files_is_trusted_once_the_user_says_so() {
        let base = std::env::temp_dir().join(format!("athen-trust-{}", std::process::id()));
        let (mine, other, list) = (base.join("mine"), base.join("other"), base.join("settings").join("trusted.json"));
        for folder in [&mine, &other] {
            std::fs::create_dir_all(folder).unwrap();
            assert!(is_trusted(folder, Some(&list)), "it is empty");
            std::fs::write(folder.join("file"), "").unwrap();
            assert!(!is_trusted(folder, Some(&list)));
        }
        add(&mine, &list).unwrap();
        add(&mine, &list).unwrap();
        assert!(is_trusted(&mine, Some(&list)) && is_trusted(&other.join("..").join("mine"), Some(&list)));
        assert!(!is_trusted(&other, Some(&list)) && !is_trusted(&base, Some(&list)) && !is_trusted(&mine, None));
        std::fs::create_dir(mine.join("inside")).unwrap();
        std::fs::write(mine.join("inside").join("file"), "").unwrap();
        assert!(!is_trusted(&mine.join("inside"), Some(&list)), "each folder is asked for");
        std::fs::write(&list, "broken").unwrap();
        assert!(!is_trusted(&mine, Some(&list)));
        std::fs::remove_dir_all(base).unwrap();
    }
}
