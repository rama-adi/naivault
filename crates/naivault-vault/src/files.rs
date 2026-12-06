//! Vault files on disk: telling formats apart, and removing a vault so a
//! new one can be created at its path.

use std::io::Read;
use std::path::{Path, PathBuf};

/// What a file at a vault path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultFileKind {
    /// Missing or empty.
    Empty,
    /// An NVLHD container (`.nvlhd`).
    Container,
    /// A legacy SQLite vault (`.naivl`).
    Legacy,
    /// Anything else.
    Other,
}

const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

pub fn inspect(path: &Path) -> std::io::Result<VaultFileKind> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(VaultFileKind::Empty);
        }
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Ok(VaultFileKind::Other);
    }
    let mut header = Vec::with_capacity(16);
    file.take(16).read_to_end(&mut header)?;
    Ok(if header.is_empty() {
        VaultFileKind::Empty
    } else if header == SQLITE_HEADER {
        VaultFileKind::Legacy
    } else {
        match nvlhd::Container::peek(path) {
            Ok(header) if header.app_id == crate::NAIVAULT_APP_ID => VaultFileKind::Container,
            Ok(_) | Err(nvlhd::Error::NotContainer) => VaultFileKind::Other,
            // A container this build cannot read, or a damaged one.
            Err(_) => VaultFileKind::Container,
        }
    })
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Files that can sit next to a vault: the container's write-ahead log and
/// rollback journal, an unfinished upgrade and its own, and SQLite's
/// sidecars for a legacy vault.
const SIDECARS: [&str; 6] = [
    "-wal",
    "-journal",
    ".partial",
    ".partial-wal",
    ".partial-journal",
    "-shm",
];

/// Removes the vault at `path` and its sidecars, so a new vault can be
/// created there. Only an empty file, a container or a legacy vault is
/// removed; anything else fails with `InvalidData` and is left untouched.
/// The main file goes first: if it cannot be removed, its sidecars (which
/// can hold committed data) stay. The caller makes sure nothing has it open.
pub fn remove_vault_files(path: &Path) -> std::io::Result<()> {
    if inspect(path)? == VaultFileKind::Other {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the existing file is not a NaiVault vault",
        ));
    }
    remove_if_present(path)?;
    for suffix in SIDECARS {
        remove_if_present(&with_suffix(path, suffix))?;
    }
    Ok(())
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_vaults_but_not_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("v.nvlhd");
        drop(crate::Vault::create(&vault, crate::LockMode::Open, None).unwrap());
        assert_eq!(inspect(&vault).unwrap(), VaultFileKind::Container);
        std::fs::write(with_suffix(&vault, "-journal"), b"j").unwrap();
        remove_vault_files(&vault).unwrap();
        assert!(!vault.exists());
        assert!(!with_suffix(&vault, "-journal").exists());
        assert_eq!(inspect(&vault).unwrap(), VaultFileKind::Empty);

        let legacy = dir.path().join("old.naivl");
        std::fs::write(&legacy, b"SQLite format 3\0rest").unwrap();
        assert_eq!(inspect(&legacy).unwrap(), VaultFileKind::Legacy);
        remove_vault_files(&legacy).unwrap();

        let notes = dir.path().join("notes.nvlhd");
        std::fs::write(&notes, b"not a vault").unwrap();
        assert_eq!(
            remove_vault_files(&notes).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(notes.exists());
        assert_eq!(inspect(dir.path()).unwrap(), VaultFileKind::Other);
    }
}
