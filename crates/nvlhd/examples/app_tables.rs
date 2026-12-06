//! Using the embedded SQLite index for your own data, then maintaining the
//! container: versioned migrations, raw SQL on application tables, app
//! settings, what the authorizer refuses, compaction, checks and password
//! changes.
//!
//! ```text
//! cargo run --example app_tables
//! ```

use nvlhd::prelude::*;
use nvlhd::rusqlite::params;
use nvlhd::{CheckDepth, Migration, NewObject};

/// A typed application setting, stored next to the app's tables.
const THEME: Setting<String> = Setting::new("ui.theme");

/// Schema steps, in order: a container at version `n` has run the first
/// `n`. Append new steps; never rename, edit or reorder shipped ones (the
/// container records the names and refuses a mismatch).
const MIGRATIONS: &[Migration] = &[
    Migration::new("bookmarks table", |tx| {
        tx.raw_execute_batch(
            "CREATE TABLE app_bookmarks (
                 id        TEXT PRIMARY KEY,
                 object_id TEXT NOT NULL,
                 note      TEXT NOT NULL
             );",
        )
    }),
    Migration::new("bookmarks by object", |tx| {
        tx.raw_execute_batch("CREATE INDEX app_idx_bookmarks_object ON app_bookmarks(object_id);")
    }),
];

fn main() -> nvlhd::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("app.nvlhd");
    // ---- migrations -------------------------------------------------------
    // `migrations` runs the due steps on every open (or create), each in its
    // own transaction, which records the new version.
    let mut c = Container::options()
        .unprotected()
        .migrations(MIGRATIONS)
        .open_or_create(&path)?;
    assert!(c.is_new());
    assert_eq!(c.migrate(MIGRATIONS)?, 0); // already at version 2
    println!("app schema version: {}", c.app_schema_version()?);

    // ---- writes: built-in objects and app rows in one transaction ---------
    let payload = Encoded::compress(&vec![7_u8; 300_000], Codec::Zstd)?;
    let id = c.write(|tx| {
        let id = tx.create_object(
            NewObject::new("application/octet-stream")
                .id(ObjectId::new("doc-1"))
                .created_at(Timestamp::from_unix_secs(1_700_000_000)),
        )?;
        tx.write_stream(&id, "body").encoded(&payload)?;
        tx.raw_execute(
            "INSERT INTO app_bookmarks (id, object_id, note) VALUES (?1, ?2, ?3)",
            params!["b1", &id, "read later"],
        )?;
        tx.set_setting(THEME, "dark")?;
        Ok(id)
    })?;

    // ---- reads: application tables in SQL, the container's through the API
    let notes = c.raw_query("SELECT object_id, note FROM app_bookmarks", [], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for (object, note) in &notes {
        let kind = c.object(ObjectId::new(object))?.map(|o| o.kind);
        println!("bookmark on {object} ({kind:?}): {note}");
    }
    println!("theme: {:?}", c.setting(THEME)?);

    // ---- what the authorizer refuses --------------------------------------
    let refused = [
        "DELETE FROM nvlhd_objects",    // container tables are off limits
        "DROP TABLE nvlhd_streams",     // ...including their schema
        "PRAGMA journal_mode = MEMORY", // setting pragmas
        "ATTACH 'other.db' AS other",   // other databases
    ];
    for sql in refused {
        let result = c.write(|tx| tx.raw_execute(sql, []));
        assert!(matches!(result, Err(nvlhd::Error::Denied(_))), "{sql}");
    }
    // Reads of the container's tables, and writes through a read.
    assert!(matches!(
        c.raw_query("SELECT * FROM nvlhd_objects", [], |_| Ok(())),
        Err(nvlhd::Error::Denied(_))
    ));
    assert!(matches!(
        c.raw_query("UPDATE app_bookmarks SET note = ''", [], |_| Ok(())),
        Err(nvlhd::Error::Denied(_))
    ));
    println!("authorizer refused {} statements", refused.len() + 2);

    // App rows that point at objects are the app's to clean up, in the same
    // transaction as the delete.
    c.write(|tx| {
        tx.delete_object(&id)?;
        tx.raw_execute("DELETE FROM app_bookmarks WHERE object_id = ?1", [&id])?;
        Ok(())
    })?;
    let left: Vec<i64> = c.raw_query("SELECT COUNT(*) FROM app_bookmarks", [], |row| row.get(0))?;
    assert_eq!(left, [0]);

    // ---- maintenance ------------------------------------------------------
    // Make some holes, then compact them away.
    let ids = c.write(|tx| {
        (0..20)
            .map(|n| {
                let id = tx.create_object(NewObject::new("blob").created_at(Timestamp::from_unix_secs(n)))?;
                tx.write_stream(&id, "data")
                    .bytes(&vec![n as u8; 100_000], Codec::None)?;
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
    let stats = c.compact().run()?;
    println!(
        "compacted: {} streams moved, {} -> {} bytes",
        stats.streams_moved, before, stats.file_size
    );

    let report = c.check(CheckDepth::Deep)?;
    assert!(report.is_clean(), "{:?}", report.problems);

    // Turn the open container into a password-protected one. Only the key
    // slot changes; no data page is rewritten.
    c.set_keys(&[KeySpec::password("s3cret")])?;
    c.close()?;
    assert!(Container::peek(&path)?.has_password());

    let c = Container::options().password("s3cret").open(&path)?;
    println!(
        "reopened with password: {} objects, schema v{}",
        c.stats()?.objects,
        c.app_schema_version()?
    );
    c.close()
}
