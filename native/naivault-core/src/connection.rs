use rusqlite::Connection;

pub fn configure_connection(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "cache_size", -65536)?;
    // VACUUM builds a temporary copy of the entire vault. MEMORY makes that
    // copy unspillable, so large vaults exhaust the host process's allocator.
    conn.pragma_update(None, "temp_store", "FILE")?;
    conn.pragma_update(None, "mmap_size", 268_435_456_i64)?;
    Ok(())
}
