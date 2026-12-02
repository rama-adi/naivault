//! Using the embedded SQLite index for your own data, then maintaining the
//! container: versioned migrations, raw SQL on application tables, app
//! settings, what the authorizer refuses, compaction, checks and password
//! changes.
//!
//! ```text
//! cargo run --example app_tables
//! ```

use nvlhd::rusqlite::params;
use nvlhd::{
    Codec, Container, CreateOptions, Encoded, KdfParams, NewKey, NewObject, OpenOptions, Unlock,
};

fn main() -> nvlhd::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("app.nvlhd");
    let c = Container::create(&path, NewKey::Open, CreateOptions::default())?;

    // ---- migrations -------------------------------------------------------------
    // Each step runs in its own transaction and records the new version
    // (`app_schema_version` in `nvlhd_app_settings`) with it.
    let migrate = |c: &Container| {
        c.migrate_app(2, |tx, from| match from {
            0 => tx.raw_execute_batch(
                "CREATE TABLE app_bookmarks (
                     id        TEXT PRIMARY KEY,
                     object_id TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
                     note      TEXT NOT NULL
                 );",
            ),
            1 => tx.raw_execute_batch(
                "CREATE INDEX app_idx_bookmarks_object ON app_bookmarks(object_id);",
            ),
            _ => Ok(()),
        })
    };
    migrate(&c)?;
    migrate(&c)?; // already at version 2: nothing to do
    println!("app schema version: {}", c.app_schema_version()?);

    // ---- writes: built-in objects and app rows in one transaction --------------
    let payload = Encoded::encode(&vec![7_u8; 300_000], Codec::Zstd)?;
    let id = c.write(|tx| {
        let id = tx.create_object(NewObject {
            id: Some("doc-1"),
            kind: "application/octet-stream",
            created_at: 1_700_000_000,
        })?;
        tx.put_stream(&id, "body", &payload)?;
        tx.raw_execute(
            "INSERT INTO app_bookmarks (id, object_id, note) VALUES (?1, ?2, ?3)",
            params!["b1", &id, "read later"],
        )?;
        tx.set_app_setting("ui.theme", b"dark")?;
        Ok(id)
    })?;

    // ---- reads: any table, including nvlhd_* -----------------------------------
    let notes = c.raw_query(
        "SELECT b.note, o.kind FROM app_bookmarks b JOIN nvlhd_objects o ON o.id = b.object_id",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    println!("bookmarks: {notes:?}");
    println!("theme: {:?}", c.app_setting_str("ui.theme")?);

    // ---- what the authorizer refuses -------------------------------------------
    let refused = [
        "DELETE FROM nvlhd_objects",    // container tables are read-only
        "DROP TABLE nvlhd_streams",     // ...including their schema
        "PRAGMA journal_mode = MEMORY", // setting pragmas
        "ATTACH 'other.db' AS other",   // other databases
    ];
    for sql in refused {
        let result = c.write(|tx| tx.raw_execute(sql, []));
        assert!(matches!(result, Err(nvlhd::Error::Denied(_))), "{sql}");
    }
    assert!(matches!(
        c.raw_query("UPDATE app_bookmarks SET note = ''", [], |_| Ok(())),
        Err(nvlhd::Error::Denied(_))
    ));
    println!("authorizer refused {} statements", refused.len() + 1);

    // Deleting the object cascades into the app table through the foreign key.
    c.write(|tx| tx.delete_object(&id).map(|_| ()))?;
    let left: Vec<i64> = c.raw_query("SELECT COUNT(*) FROM app_bookmarks", [], |row| row.get(0))?;
    assert_eq!(left, [0]);

    // ---- maintenance -------------------------------------------------------------
    // Make some holes, then compact them away.
    let ids = c.write(|tx| {
        (0..20)
            .map(|n| {
                let id = tx.create_object(NewObject {
                    id: None,
                    kind: "blob",
                    created_at: n,
                })?;
                tx.put_stream(&id, "data", &Encoded::raw(vec![n as u8; 100_000]))?;
                Ok(id)
            })
            .collect::<nvlhd::Result<Vec<_>>>()
    })?;
    c.write(|tx| {
        for id in ids.iter().step_by(2) {
            tx.delete_object(id)?;
        }
        Ok(())
    })?;
    let before = c.file_size()?;
    let stats = c.compact(|_| {})?;
    println!(
        "compacted: {} streams moved, {} -> {} bytes",
        stats.streams_moved, before, stats.file_size
    );

    let report = c.check(true)?;
    assert!(report.is_clean(), "{:?}", report.problems);

    // Turn the open container into a password-protected one. Only the key
    // slot changes; no data page is rewritten.
    c.set_key(Some("s3cret"), KdfParams::default())?;
    c.close()?;
    assert!(Container::peek(&path)?.password);

    let c = Container::open(&path, Unlock::Password("s3cret"), OpenOptions::default())?;
    println!(
        "reopened with password: {} objects, schema v{}",
        c.object_count()?,
        c.app_schema_version()?
    );
    c.close()
}
