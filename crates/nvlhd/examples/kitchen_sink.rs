//! Every part of the API in one run: options, migrations, writes (closure,
//! `try_write` with an app error, a hand-held `Tx`, deferred durability),
//! streams of every kind, tags and collections, queries with cursor paging,
//! the read cache, snapshot reads, commit notifications, app tables and
//! typed settings, key slots, maintenance, typed errors, and `Shared` for
//! many threads.
//!
//! ```text
//! cargo run --example kitchen_sink
//! ```

use std::io::{Read, Seek, SeekFrom};

use nvlhd::prelude::*;
use nvlhd::{
    Access, Alloc, AppId, CheckDepth, CustomSlotRef, Durability, Entity, Error, KEY_LEN,
    KdfParams, Membership, Migration, NewCollection, NewObject, NewTag, ObjectIdBuf, QueryCursor,
    SlotKind, SlotTag, Sort, StreamOrder, Zeroizing, content_digest,
};

// ---- the application's identity and schema ---------------------------------

/// Stamped into the file; opening with another id fails before any key
/// derivation.
const APP: AppId = AppId::new("KITCHEN-SINK");

/// Tags the recovery-key slot so the app can find it again.
const RECOVERY: SlotTag = SlotTag::new("recovery");

/// Tags slots unlocked by a hardware token (FIDO2 `hmac-secret`, Touch ID,
/// Windows Hello, a KMS...). Version it: the tag says how to derive the key.
const TOKEN: SlotTag = SlotTag::new("token-hmac-v1");

/// Stands in for a hardware token: it turns the challenge stored in the
/// slot into a 32-byte key-encryption key, using a secret that never
/// leaves the device.
struct Token {
    secret: &'static [u8],
}

impl Token {
    fn derive(&self, challenge: &[u8]) -> [u8; KEY_LEN] {
        content_digest(&[self.secret, challenge].concat())
    }
}

/// Typed settings: the key and the value's type, declared once.
const THEME: Setting<String> = Setting::new("theme");
const GRID_COLUMNS: Setting<u32> = Setting::new("grid_columns");

/// One entry per schema version, run in order, each in its own
/// transaction. Never edit or reorder one that has shipped: append.
const MIGRATIONS: &[Migration] = &[
    |tx| {
        tx.raw_execute_batch(
            "CREATE TABLE albums_seen (object_id TEXT PRIMARY KEY, views INTEGER NOT NULL)",
        )
    },
    |tx| tx.set_setting(THEME, "dark"),
];

/// Fast Argon2 for the demo; real apps keep `KdfParams::default()`.
const DEMO_KDF: KdfParams = KdfParams {
    memory_cost_kib: 1024,
    time_cost: 1,
    parallelism: 1,
};

// ---- an application error type, for `try_write` -----------------------------

#[derive(Debug)]
enum AppError {
    Container(Error),
    Rejected(&'static str),
}

impl From<Error> for AppError {
    fn from(error: Error) -> Self {
        Self::Container(error)
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Container(error) => write!(f, "container: {error}"),
            Self::Rejected(why) => write!(f, "rejected: {why}"),
        }
    }
}

impl std::error::Error for AppError {}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("kitchen.nvlhd");

    // ---- create & migrate --------------------------------------------------
    let mut c = Container::options()
        .key(KeySpec::Password {
            password: "hunter2",
            kdf: DEMO_KDF,
        })
        .app_id(APP)
        .create(&path)?;
    let ran = c.migrate(MIGRATIONS)?;
    println!("created {} (ran {ran} migrations)", path.display());

    // Every later commit arrives here as a `Commit`: what it created,
    // deleted and changed. Without subscribers, nothing is tracked.
    let commits = c.subscribe();

    // ---- write: the closure form -------------------------------------------
    // Compression is CPU work: do it before the transaction (or on threads).
    let photo = Encoded::compress(&pixels(1, 300_000), Codec::Zstd)?;
    let video = Encoded::encode(&pixels(2, 900_000), Codec::ZstdSeekable)?;

    let (sunset, clip, trips) = c.write(|tx| {
        let trips = tx.create_collection(NewCollection::new("Trips").created_at(Timestamp::from_unix_secs(1_700_000_000)))?;

        // A generated, time-ordered id...
        let sunset = tx.create_object(NewObject::new("image/png").created_at(Timestamp::from_unix_secs(1_700_000_100)))?;
        tx.write_stream(&sunset, "image").encoded(&photo)?;
        tx.write_stream(&sunset, "thumb")
            .bytes(&pixels(3, 6_000), Codec::None)?; // small: packed into a segment
        tx.put_meta(&sunset, "exif", b"{\"iso\":100}", Codec::Zstd)?;

        // ...or one you pick.
        let clip = tx.create_object(
            NewObject::new("video/mp4")
                .id(ObjectId::new("clip-0001"))
                .created_at(Timestamp::from_unix_secs(1_700_000_200)),
        )?;
        // Streams can come from any `Read`, in constant memory.
        tx.write_stream(&clip, "video")
            .reader(&pixels(2, 900_000)[..], Codec::ZstdSeekable)?;

        // Tags are get-or-create by (namespace, text); text matching ignores
        // case and surrounding space.
        let sky = tx.ensure_tag(("subject", "Sky"))?;
        let beach = tx.ensure_tag(NewTag::new("place", "beach").created_at(Timestamp::from_unix_secs(1_700_000_000)))?;
        let alice = tx.ensure_tag(("person", "alice"))?;
        tx.link_tag(&sunset, &sky)?;
        tx.link_tag(&sunset, &beach)?;
        tx.link_tag(&clip, &beach)?;
        tx.link_tag_qualified(&clip, &alice, 0)?; // qualifier: e.g. "person #0 in frame"

        tx.add_to_collection(&sunset, &trips)?;
        tx.add_to_collection(&clip, &trips)?;
        Ok((sunset, clip, trips))
    })?;
    // The seekable encoding is ready-made; store it under another name.
    c.write(|tx| tx.write_stream(&clip, "video-pre").encoded(&video))?;

    // ---- write: try_write with the app's own error -------------------------
    let refused: Result<ObjectIdBuf, AppError> = c.try_write(|tx| {
        let id = tx.create_object("image/gif")?; // nvlhd error -> AppError via `?`
        if tx.query().kind("image/gif").count()? > 0 {
            return Err(AppError::Rejected("no GIFs")); // rolls back the object above
        }
        Ok(id)
    });
    println!("try_write: {}", refused.unwrap_err());
    assert_eq!(c.query().kind("image/gif").count()?, 0);

    // ---- write: a hand-held Tx ---------------------------------------------
    // For control flow a closure gets in the way of. A Tx reads its own
    // writes; dropping it uncommitted rolls back.
    {
        let mut tx = c.transaction()?;
        let draft = tx.create_object("text/plain")?;
        tx.write_stream(&draft, "body")
            .bytes(b"draft", Codec::None)?;
        assert!(tx.object(&draft)?.is_some());
        tx.rollback();
    }
    {
        let mut tx = c.transaction()?;
        tx.raw_execute(
            "INSERT INTO albums_seen (object_id, views) VALUES (?1, 1)",
            [sunset.as_str()],
        )?;
        tx.commit()?;
    }

    // ---- write: deferred durability ------------------------------------------
    // Many small, losable commits (view counts, UI state) can skip the log
    // sync: a crash may lose them, never corrupt the file.
    for _ in 0..3 {
        c.write(|tx| {
            tx.durability(Durability::Deferred);
            tx.raw_execute(
                "UPDATE albums_seen SET views = views + 1 WHERE object_id = ?1",
                [sunset.as_str()],
            )
        })?;
    }
    c.sync()?; // everything committed so far is durable now

    // ---- read: objects, metadata, streams ----------------------------------
    let info = c.object(&sunset)?.expect("just created");
    println!("object {} is {}", info.id, info.kind);

    let exif = c.meta(&sunset, "exif")?.unwrap_or_default();
    println!("exif: {}", String::from_utf8_lossy(&exif));

    let image = c.stream(&sunset, "image");
    let stored = image.info()?.expect("written above");
    println!(
        "image: {} plain bytes stored as {} ({:?}, {:?})",
        stored.plain_size, stored.stored_size, stored.codec, stored.placement
    );
    assert_eq!(image.read()?.as_deref(), Some(&pixels(1, 300_000)[..]));

    // Reuse one buffer across many reads.
    let mut buf = Vec::new();
    for name in ["image", "thumb"] {
        c.stream(&sunset, name).read_into(&mut buf)?;
        println!("  {name}: {} bytes", buf.len());
    }

    // Random access over plain bytes, on any codec.
    let mut video_reader = c.stream(&clip, "video").open()?.expect("written above");
    video_reader.seek(SeekFrom::Start(500_000))?;
    let mut window = [0_u8; 16];
    video_reader.read_exact(&mut window)?;
    assert_eq!(window, pixels(2, 900_000)[500_000..500_016]);
    println!("seeked to 500000 of {} video bytes", video_reader.len());
    drop(video_reader);

    assert!(c.stream(&clip, "nope").read()?.is_none()); // missing is None, not an error

    // Listings and totals across every stream.
    let totals = c.streams().named("image").named("video").totals()?;
    println!(
        "{} image/video streams over {} objects: {} -> {} bytes",
        totals.streams, totals.objects, totals.plain_bytes, totals.stored_bytes
    );
    for entry in c.streams().order(StreamOrder::Position).limit(10).fetch()? {
        println!("  {}/{} {:?}", entry.object, entry.name, entry.info.codec);
    }

    // ---- query ---------------------------------------------------------------
    let page = c
        .query()
        .tag("place", "BEACH") // case-insensitive
        .membership(Membership::AnyOf(vec![trips.clone()]))
        .created_since(Timestamp::from_unix_secs(1_700_000_000))
        .sort(Sort::Oldest)
        .offset(0)
        .limit(20)
        .page()?;
    println!("beach in Trips: {} of {}", page.hits.len(), page.total);

    // Keyset paging: `next` is where the following page starts. Unlike an
    // offset it does not shift as objects come and go, and it travels as a
    // string (e.g. in a URL).
    let mut pages = 0;
    let mut cursor: Option<QueryCursor> = None;
    loop {
        let mut query = c.query().sort(Sort::Newest).limit(1);
        if let Some(after) = &cursor {
            query = query.after(after);
        }
        let page = query.page()?;
        pages += 1;
        match page.next {
            Some(next) => cursor = Some(next.to_string().parse()?),
            None => break,
        }
    }
    println!("paged through {} objects one at a time", pages);

    let by_text = c.query().text("sky").fetch()?; // substring over tags + collection titles
    let in_trips = c.query().in_collection(&trips).count()?;
    let loose = c.query().membership(Membership::InNone).count()?;
    println!(
        "text \"sky\": {}, in Trips: {in_trips}, in no collection: {loose}",
        by_text.len()
    );

    // ---- the read cache: every tag and collection link, in memory ----------
    {
        let cache = c.cache()?;
        for hit in &page.hits {
            let links = cache.object_links(&hit.id);
            let tags: Vec<String> = links
                .tags()
                .map(|tag| format!("{}:{}", tag.namespace, tag.text))
                .collect();
            let albums: Vec<&str> = links.collections().map(|c| c.title.as_str()).collect();
            println!("  {} tags={tags:?} albums={albums:?}", hit.id);
        }
        // Facet counts for whatever the user is looking at.
        let visible: std::collections::HashSet<_> =
            page.hits.iter().map(|hit| hit.id.clone()).collect();
        for count in cache.tag_counts(|id| visible.contains(id)) {
            println!(
                "  facet {}:{} x{}",
                count.tag.namespace, count.tag.text, count.count
            );
        }
    }

    // Tags, links and collections without the cache.
    let beach_info = c.find_tag("place", "beach")?.expect("linked above");
    let beach = beach_info.id.clone();
    assert_eq!(c.tag(&beach)?, Some(beach_info.clone()));
    let links = c.tag_links(&clip)?;
    println!(
        "tag {}:{} has id {beach}; clip has {} tag links ({:?} qualifiers)",
        beach_info.namespace,
        beach_info.text,
        links.len(),
        links.iter().map(|link| link.qualifier).collect::<Vec<_>>()
    );
    for album in c.collections()? {
        println!("  album {:?}: {} objects", album.title, album.objects);
    }

    // ---- app tables and settings -------------------------------------------
    let views: Option<i64> = c.raw_query_first(
        "SELECT views FROM albums_seen WHERE object_id = ?1",
        [sunset.as_str()],
        |row| row.get(0),
    )?;
    c.write(|tx| tx.set_setting(GRID_COLUMNS, 6_u32))?;
    println!(
        "views: {views:?}, theme: {:?}, columns: {}, schema v{}",
        c.setting(THEME)?,
        c.setting(GRID_COLUMNS)?.unwrap_or(4),
        c.app_schema_version()?
    );
    // The container's own tables are off limits to raw SQL.
    assert!(matches!(
        c.raw_query("SELECT * FROM nvlhd_objects", [], |_| Ok(())),
        Err(Error::Denied(_))
    ));

    // ---- concurrent readers -------------------------------------------------
    // A Reader is Send: hand it to another thread; it never waits on the
    // writer. `read` runs several reads on one snapshot, so they agree even
    // while this thread commits.
    let reader = c.reader()?;
    let sunset_id = sunset.clone();
    let worker = std::thread::spawn(move || {
        reader.read(|r| {
            let count = r.query().count()?;
            let image = r.stream(&sunset_id, "image").read()?;
            Ok((count, image.map(|bytes| bytes.len())))
        })
    });
    c.write(|tx| {
        tx.rename_collection(&trips, "Trips 2023")?;
        tx.unlink_tag(&sunset, &beach)?;
        tx.delete_meta(&sunset, "exif")?;
        Ok(())
    })?;
    let (count, image_len) = worker.join().expect("thread")?;
    println!("reader thread saw {count} objects and a {image_len:?}-byte image in one snapshot");

    // What the commits so far changed, as the subscriber saw them.
    for commit in commits.try_iter() {
        println!(
            "  commit: +{} -{} streams={} meta={} links={} tags={} collections={} settings={} app={}",
            commit.created.len(),
            commit.deleted.len(),
            commit.streams.len(),
            commit.meta.len(),
            commit.links.len(),
            commit.tags,
            commit.collections,
            commit.settings,
            commit.app_tables,
        );
    }

    // ---- key slots: LUKS-style ----------------------------------------------
    // Add a recovery key next to the password; either unlocks the file.
    let recovery_key = [7_u8; KEY_LEN];
    let recovery_slot = c.add_key_slot(KeySpec::raw_key(&recovery_key, RECOVERY))?;

    // A custom slot: the token's key wraps the vault key, and up to 48 bytes
    // of public metadata (here, the challenge) are stored with the slot and
    // handed back at unlock time. Enroll one slot per device.
    let laptop_key = Token {
        secret: b"laptop-secure-enclave",
    };
    let yubikey = Token {
        secret: b"yubikey-hmac-secret",
    };
    for (token, challenge) in [
        (&laptop_key, &b"challenge:laptop"[..]),
        (&yubikey, &b"challenge:yubikey"[..]),
    ] {
        let kek = token.derive(challenge);
        c.add_key_slot(KeySpec::custom(&kek, TOKEN, challenge))?;
    }
    println!(
        "slots: {:?}",
        c.header()
            .slots
            .iter()
            .map(|slot| &slot.kind)
            .collect::<Vec<_>>()
    );

    // ---- maintenance ---------------------------------------------------------
    c.write(|tx| tx.delete_object(&clip))?; // leaves holes
    let stats = c.stats()?;
    println!(
        "before compact: {} bytes, {:.0}% fragmented",
        stats.file_size,
        stats.fragmentation() * 100.0
    );
    let compacted = c.compact_with_progress(|progress| {
        println!("  compacting: {} streams moved", progress.streams_moved);
    })?;
    println!("after compact: {} bytes", compacted.file_size);

    // Move one stream to the front of the file explicitly.
    let image = c.stream(&sunset, "image").read()?.expect("still there");
    c.write(|tx| {
        tx.write_stream(&sunset, "image")
            .alloc(Alloc::Front)
            .bytes(&image, Codec::Zstd)
    })?;

    let report = c.check(CheckDepth::Deep)?; // Quick skips reading streams
    assert!(report.is_clean(), "{:?}", report.problems);
    println!(
        "check: {} objects, {} streams read, clean",
        report.objects, report.streams_checked
    );

    let backup = dir.path().join("backup.nvlhd");
    c.backup_to(&backup)?;
    c.close()?;

    // ---- peek, reopen, and typed errors -------------------------------------
    let header = Container::peek(&path)?;
    println!(
        "peek: app {}, protected: {}, password: {}, recovery slots: {}",
        header.app_id,
        header.is_protected(),
        header.has_password(),
        header.slots_tagged(RECOVERY).count()
    );
    assert!(Container::is_container(&backup)?);

    let wrong_app = Container::options()
        .password("hunter2")
        .app_id(AppId::new("SOMETHING-ELSE"))
        .open(&path);
    assert!(matches!(wrong_app, Err(Error::AppIdMismatch { .. })));
    let no_key = Container::options().app_id(APP).open(&path);
    assert!(matches!(no_key, Err(Error::CredentialsRequired)));
    let wrong_key = Container::options().password("nope").open(&path);
    assert!(matches!(wrong_key, Err(Error::WrongKey)));

    // ---- custom auth: unlock with a hardware token ---------------------------
    // The resolver is called for each custom slot (in slot order) with its
    // id, tag and metadata. Return the key to try it, or `None` to skip the
    // slot (another tag, a device that is not plugged in, a cancelled prompt).
    let plugged_in = &yubikey;
    let resolve = |slot: &CustomSlotRef<'_>| {
        if slot.tag != TOKEN {
            return Ok(None);
        }
        println!("  asking the token about slot #{}", slot.id.get());
        Ok(Some(Zeroizing::new(plugged_in.derive(slot.metadata))))
    };
    let c = Container::options()
        .resolve_custom(&resolve)
        .app_id(APP)
        .open(&path)?;
    println!("unlocked with the plugged-in token");
    drop(c);

    // When the UI already knows which slot to use (the user picked
    // "YubiKey"), offer only that one: the resolver runs once.
    let yubikey_slot = header
        .slots_tagged(TOKEN)
        .find_map(|slot| match &slot.kind {
            SlotKind::Custom { metadata, .. } if metadata.as_slice() == b"challenge:yubikey" => {
                Some(slot.id)
            }
            _ => None,
        })
        .expect("enrolled above");
    let c = Container::options()
        .resolve_custom(&resolve)
        .only_slot(yubikey_slot)
        .app_id(APP)
        .open(&path)?;
    drop(c);

    // With the key-encryption key already in hand (cached by the OS
    // keychain, say), skip the resolver: every slot with the tag is tried.
    let laptop_kek = laptop_key.derive(b"challenge:laptop");
    let c = Container::options()
        .key(KeySpec::custom(&laptop_kek, TOKEN, &[]))
        .app_id(APP)
        .open(&path)?;
    drop(c);

    // A token with the wrong secret unlocks nothing.
    let stranger = Token {
        secret: b"someone-else",
    };
    let stolen =
        |slot: &CustomSlotRef<'_>| Ok(Some(Zeroizing::new(stranger.derive(slot.metadata))));
    assert!(matches!(
        Container::options().resolve_custom(&stolen).open(&path),
        Err(Error::WrongKey)
    ));

    // Unlock with the recovery key instead of the password, read-only.
    let ro = Container::options()
        .key(KeySpec::raw_key(&recovery_key, RECOVERY))
        .app_id(APP)
        .access(Access::ReadOnly)
        .open(&path)?;
    assert!(!ro.is_writable());
    assert!(ro.object(ObjectId::new("clip-0001"))?.is_none()); // deleted above
    drop(ro);

    // Rotate credentials: drop the recovery slot, then strip protection.
    let mut c = Container::options().password("hunter2").open(&path)?;
    c.remove_key_slot(recovery_slot)?;
    assert!(matches!(
        c.remove_key_slot(recovery_slot),
        Err(Error::NotFound(Entity::KeySlot))
    ));
    c.remove_protection()?;
    c.close()?;
    let c = Container::options().open(&path)?; // no credentials needed now
    println!("reopened unprotected: {} objects", c.query().count()?);

    // ---- many threads: Shared --------------------------------------------------
    // Clone it into every thread. Writes take turns through a mutex; reads
    // come from a pool of readers and never wait on a write.
    let shared = c.into_shared();
    let changes = shared.subscribe();
    let writers: Vec<_> = (0..4)
        .map(|n| {
            let shared = shared.clone();
            std::thread::spawn(move || {
                shared.write(|tx| {
                    let id = tx.create_object("text/plain")?;
                    tx.write_stream(&id, "body")
                        .bytes(format!("note {n}").as_bytes(), Codec::None)?;
                    Ok(id)
                })
            })
        })
        .collect();
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let shared = shared.clone();
            std::thread::spawn(move || {
                shared.read(|r| {
                    // One snapshot: the count and the page agree.
                    let page = r.query().kind("text/plain").limit(10).page()?;
                    assert!(page.hits.len() <= page.total);
                    Ok(page.total)
                })
            })
        })
        .collect();
    for writer in writers {
        writer.join().expect("writer")?;
    }
    for reader in readers {
        reader.join().expect("reader")?;
    }
    let notes = shared.read(|r| r.query().kind("text/plain").count())?;
    println!(
        "shared: {notes} notes from 4 threads, {} commits seen",
        changes.try_iter().count()
    );
    shared.lock()?.check(CheckDepth::Quick)?; // the container itself, for maintenance
    shared.close()?; // readers first, then the container: a clean close
    Ok(())
}

/// Deterministic, compressible bytes.
fn pixels(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i / 7) as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}
