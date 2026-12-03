use rusqlite::Connection;
use std::path::{Path, PathBuf};

pub fn configure_connection(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "cache_size", -65536)?;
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
