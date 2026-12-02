use naivault_vault::legacy::{VaultStore, configure_connection};
use naivault_vault::{ImageInput, LockMode};
use rusqlite::Connection;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn disk_full_rewrite_preserves_payload_and_can_retry() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("full.naivl");
    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    let store = VaultStore::create(conn, LockMode::Open, None).unwrap();
    store.compress_vault_batch("zstd", None, 1, 1024).unwrap();
    let image = vec![42; 1024 * 1024];
    store
        .insert_image(ImageInput {
            id: Some("image"),
            metadata_comment_json: r#"{"prompt":"disk full test"}"#,
            image_type: "image/png",
            image_bytes: &image,
            thumbnail_bytes: b"thumbnail",
            created_at: Some(1),
        })
        .unwrap();
    drop(store);

    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    conn.pragma_update(None, "max_page_count", pages).unwrap();
    let store = VaultStore::unlock(conn, None).unwrap();
    let error = store
        .compress_vault_batch("none", None, 1, 2 * 1024 * 1024)
        .unwrap_err();
    assert!(
        matches!(error, naivault_vault::StoreError::Db(rusqlite::Error::SqliteFailure(code, _))
        if code.code == rusqlite::ErrorCode::DiskFull)
    );
    assert_eq!(store.load_full_image_bytes("image").unwrap().1, image);
    drop(store);

    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    let store = VaultStore::unlock(conn, None).unwrap();
    assert!(
        store
            .compress_vault_batch("none", None, 1, 2 * 1024 * 1024)
            .unwrap()
            .finalized
    );
    assert_eq!(store.load_full_image_bytes("image").unwrap().1, image);
}

#[test]
fn killed_writer_recovers_and_resumes_compression() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("recovery.naivl");
    let ready = directory.path().join("ready");
    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    let store = VaultStore::create(conn, LockMode::Open, None).unwrap();
    let image = vec![42; 1024 * 1024];
    for id in ["first", "second", "third"] {
        store
            .insert_image(ImageInput {
                id: Some(id),
                metadata_comment_json: r#"{"prompt":"recovery test"}"#,
                image_type: "image/png",
                image_bytes: &image,
                thumbnail_bytes: b"thumbnail",
                created_at: Some(1),
            })
            .unwrap();
    }
    drop(store);

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "interrupted_writer_child", "--nocapture"])
        .env("NAIVAULT_RECOVERY_TEST_PATH", &path)
        .env("NAIVAULT_RECOVERY_TEST_READY", &ready)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready.exists() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("writer exited before interruption: {status}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let reached_write = ready.exists();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(
        reached_write,
        "writer must reach its uncommitted transaction"
    );

    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let completed: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM images WHERE image_codec = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        completed, 1,
        "keep the committed chunk, roll back the interrupted write"
    );
    let store = VaultStore::unlock(conn, None).unwrap();
    for id in ["first", "second", "third"] {
        assert_eq!(store.load_full_image_bytes(id).unwrap().1, image);
    }
    let resumed = store
        .compress_vault_batch("zstd", None, 1, 2 * 1024 * 1024)
        .unwrap();
    assert_eq!(resumed.processed, 2);
    assert_eq!(resumed.queued_items, 1);
    let finished = store
        .compress_vault_batch("zstd", None, 1, 2 * 1024 * 1024)
        .unwrap();
    assert!(finished.finalized);
    for id in ["first", "second", "third"] {
        assert_eq!(store.load_full_image_bytes(id).unwrap().1, image);
    }
}

#[test]
fn interrupted_writer_child() {
    let Some(path) = std::env::var_os("NAIVAULT_RECOVERY_TEST_PATH") else {
        return;
    };
    let ready = std::env::var_os("NAIVAULT_RECOVERY_TEST_READY").unwrap();
    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    let store = VaultStore::unlock(conn, None).unwrap();
    let batch = store
        .compress_vault_batch("zstd", None, 1, 2 * 1024 * 1024)
        .unwrap();
    assert_eq!(batch.processed, 1);
    drop(store);
    let conn = Connection::open(path).unwrap();
    configure_connection(&conn).unwrap();
    // Force dirty pages onto disk while retaining a hot rollback journal, then
    // let the parent kill us without running Rust or SQLite destructors.
    conn.execute_batch(
        "PRAGMA cache_size = 1; BEGIN IMMEDIATE;
        UPDATE images SET image = zeroblob(1048576), image_codec = 1 WHERE id = 'second';",
    )
    .unwrap();
    std::fs::write(ready, b"ready").unwrap();
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn wal_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("-wal");
    name.into()
}

#[test]
fn killed_wal_session_keeps_committed_writes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("wal-crash.naivl");
    let ready = directory.path().join("ready");
    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    drop(VaultStore::create(conn, LockMode::Open, None).unwrap());

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "wal_session_child", "--nocapture"])
        .env("NAIVAULT_WAL_TEST_PATH", &path)
        .env("NAIVAULT_WAL_TEST_READY", &ready)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready.exists() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("session exited before being killed: {status}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready.exists(), "session must commit before being killed");
    child.kill().unwrap();
    child.wait().unwrap();
    // The kill skipped the clean close, so the commit is only in the WAL.
    assert!(std::fs::metadata(wal_path(&path)).unwrap().len() > 0);

    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    let store = VaultStore::unlock(conn, None).unwrap();
    assert_eq!(
        store.load_full_image_bytes("committed").unwrap().1,
        vec![7; 256 * 1024]
    );
    drop(store);
    assert!(!wal_path(&path).exists(), "a clean close removes the WAL");
    let conn = Connection::open(&path).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
}

#[test]
fn wal_session_child() {
    let Some(path) = std::env::var_os("NAIVAULT_WAL_TEST_PATH") else {
        return;
    };
    let ready = std::env::var_os("NAIVAULT_WAL_TEST_READY").unwrap();
    let conn = Connection::open(&path).unwrap();
    configure_connection(&conn).unwrap();
    let store = VaultStore::unlock(conn, None).unwrap();
    store
        .insert_image(ImageInput {
            id: Some("committed"),
            metadata_comment_json: r#"{"prompt":"wal crash test"}"#,
            image_type: "image/png",
            image_bytes: &[7; 256 * 1024],
            thumbnail_bytes: b"thumbnail",
            created_at: Some(1),
        })
        .unwrap();
    std::fs::write(ready, b"ready").unwrap();
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}
