use naivault_vault::LockMode;
use naivault_vault::legacy::{VaultStore, configure_connection};
use rusqlite::Connection;

// Keep this in its own integration-test executable: SQLite's hard heap limit
// is process-wide and must not affect unrelated tests running in parallel.
#[test]
fn unchanged_compression_compacts_a_vault_larger_than_the_sqlite_heap_limit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("large.naivl");
    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    conn.execute_batch(
        "CREATE TABLE large_payloads (payload BLOB NOT NULL);
         WITH RECURSIVE rows(n) AS (
             SELECT 1 UNION ALL SELECT n + 1 FROM rows WHERE n < 512
         ) INSERT INTO large_payloads SELECT zeroblob(65536) FROM rows;",
    )
    .unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > 32 * 1024 * 1024);

    // Scale the production cache budget down so this regression needs only a
    // small fixture. The heap limit still leaves room for both pager caches.
    conn.execute_batch(
        "PRAGMA cache_size = -1024; PRAGMA shrink_memory; PRAGMA hard_heap_limit = 8388608;",
    )
    .unwrap();
    let store = VaultStore::create(conn, LockMode::Open, None).unwrap();
    // No codec change is necessary, but compression must still complete its
    // final VACUUM without allocating a vault-sized in-memory database.
    let result = store.compress_vault_batch("none", None, 1, 1024).unwrap();
    assert!(result.finalized);
    drop(store);

    let conn = Connection::open(&path).unwrap();
    let bytes: i64 = conn
        .query_row(
            "SELECT SUM(length(payload)) FROM large_payloads",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(bytes, 32 * 1024 * 1024);
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
}
