use rusqlite::Connection;
use std::path::{Path, PathBuf};

pub fn configure_connection(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "cache_size", -65536)?;
    // VACUUM builds a temporary copy of the entire vault. MEMORY makes that
    // copy unspillable, so large vaults exhaust the host process's allocator.
    conn.pragma_update(None, "temp_store", "FILE")?;
    conn.pragma_update(None, "mmap_size", 268_435_456_i64)?;
    Ok(())
}

/// The files SQLite may keep next to a vault: the write-ahead log and its
/// shared-memory index (WAL mode), and the rollback journal (DELETE mode).
pub const VAULT_SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// `path` with a sidecar suffix appended, e.g. `vault.naivl-wal`.
pub fn vault_sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Every SQLite database file starts with this header.
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// Removes the vault at `path` and any SQLite sidecars next to it, so a new
/// vault can be created there. Creating a vault over an existing one would
/// otherwise write a second vault key into the old file and orphan its data,
/// and a stale `-wal` or `-journal` left beside a fresh file would be replayed
/// into it on the next open.
///
/// Only an empty file or a SQLite database is removed; anything else fails
/// with `InvalidData` and is left untouched, so a mistyped path never deletes
/// an unrelated file. The main file goes first: if it cannot be removed, its
/// sidecars (which can hold committed data) are left alone. Missing files are
/// not an error. The caller must make sure no connection has this vault open.
pub fn remove_vault_files(path: &Path) -> std::io::Result<()> {
    if !is_empty_or_sqlite_file(path)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the existing file is not a NaiVault vault",
        ));
    }
    remove_if_present(path)?;
    for suffix in VAULT_SIDECAR_SUFFIXES {
        remove_if_present(&vault_sidecar_path(path, suffix))?;
    }
    Ok(())
}

/// Whether `path` is missing, empty, or starts with the SQLite header.
fn is_empty_or_sqlite_file(path: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Ok(false);
    }
    let mut header = Vec::with_capacity(SQLITE_HEADER.len());
    file.take(SQLITE_HEADER.len() as u64)
        .read_to_end(&mut header)?;
    Ok(header.is_empty() || header == SQLITE_HEADER)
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
    fn removes_a_vault_and_its_sidecars_but_not_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault.naivl");
        Connection::open(&vault)
            .unwrap()
            .execute_batch("CREATE TABLE t (x)")
            .unwrap();
        for suffix in VAULT_SIDECAR_SUFFIXES {
            std::fs::write(vault_sidecar_path(&vault, suffix), b"sidecar").unwrap();
        }
        remove_vault_files(&vault).unwrap();
        assert!(!vault.exists());
        for suffix in VAULT_SIDECAR_SUFFIXES {
            assert!(!vault_sidecar_path(&vault, suffix).exists());
        }

        // Nothing there, or an empty file: nothing to protect.
        remove_vault_files(&vault).unwrap();
        std::fs::write(&vault, b"").unwrap();
        remove_vault_files(&vault).unwrap();
        assert!(!vault.exists());

        // Not a database: refused, and its sidecar-named neighbours stay too.
        let notes = dir.path().join("notes.naivl");
        std::fs::write(&notes, b"not a database").unwrap();
        std::fs::write(vault_sidecar_path(&notes, "-wal"), b"keep").unwrap();
        let error = remove_vault_files(&notes).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(notes.exists());
        assert!(vault_sidecar_path(&notes, "-wal").exists());
        assert_eq!(
            remove_vault_files(dir.path()).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }
}
