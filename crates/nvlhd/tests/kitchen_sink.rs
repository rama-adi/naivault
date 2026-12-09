//! Every part of the API in one run, in the order an application meets it:
//! options, migrations, writes (closure, `try_write` with an app error, a
//! hand-held `Tx`, deferred durability), streams of every kind, tags and
//! collections, queries with cursor paging, the read cache, snapshot reads,
//! commit notifications, app tables and typed settings, key slots,
//! maintenance, storage other than a file, typed errors, and `Shared` for many
//! threads. The other test files cover each part in depth; this one catches
//! parts that stop working together.

use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::ControlFlow;
use std::time::Duration;

use nvlhd::prelude::*;
use nvlhd::{
    Access, Alloc, AppId, BoxError, CheckDepth, CustomSlotRef, Durability, Enroller, Entity, Error,
    ErrorKind, Expect, KdfParams, Kek, Membership, MemoryStorage, Migration, NewCollection,
    NewObject, NewTag, ObjectIdBuf, Progress, QueryCursor, RecoveryKey, SlotTag, Sort, StreamOrder,
    Unlocker, content_digest,
};

// ---- the application's identity and schema ---------------------------------

/// Stamped into the file; opening with another id fails before any key
/// derivation.
const APP: AppId = AppId::new("KITCHEN-SINK");

/// Stands in for a hardware token (FIDO2 `hmac-secret`, Touch ID, Windows
/// Hello, a KMS...): it turns the challenge stored in a slot into a
/// key-encryption key, using a secret that never leaves the device.
struct Token {
    secret: &'static [u8],
}

impl Token {
    /// Tags the slots tokens unlock. Version it: the tag says how to
    /// derive the key.
    const TAG: SlotTag = SlotTag::new("token-hmac-v1");

    fn derive(&self, challenge: &[u8]) -> Kek {
        Kek::derive(&[self.secret, challenge].concat(), "kitchen-sink token v1")
    }
}

/// Asked about each slot tagged `Token::TAG` when opening; `Ok(None)`
/// skips one (a device that is not plugged in, a cancelled prompt).
impl Unlocker for Token {
    fn tag(&self) -> SlotTag {
        Self::TAG
    }

    fn unlock(&self, slot: &CustomSlotRef<'_>) -> Result<Option<Kek>, BoxError> {
        println!("  asking the token about slot #{}", slot.id);
        Ok(Some(self.derive(slot.metadata)))
    }
}

/// Makes new slots: a fresh challenge each, kept as the slot's public
/// metadata (up to 4 KiB) and handed back to `unlock`.
impl Enroller for Token {
    fn enroll(&self) -> Result<(Kek, Vec<u8>), BoxError> {
        let challenge = Kek::random().as_bytes().to_vec();
        Ok((self.derive(&challenge), challenge))
    }
}

/// Typed settings: the key and the value's type, declared once.
const THEME: Setting<String> = Setting::new("theme");
const GRID_COLUMNS: Setting<u32> = Setting::new("grid_columns");

/// One named step per schema version, run in order, each in its own
/// transaction. Never rename, edit or reorder one that has shipped: append.
const MIGRATIONS: &[Migration] = &[
    Migration::new("albums seen", |tx| {
        tx.raw_execute_batch(
            "CREATE TABLE albums_seen (object_id TEXT PRIMARY KEY, views INTEGER NOT NULL)",
        )
    }),
    Migration::new("dark theme", |tx| tx.set_setting(THEME, "dark")),
];

/// Fast Argon2 for the demo; real apps leave `kdf` out.
const DEMO_KDF: KdfParams = KdfParams::new(1024, 1, 1);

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

#[test]
fn every_part_of_the_api() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("kitchen.nvlhd");

    // ---- create & migrate --------------------------------------------------
    // Opens the file, or creates it with a password slot, and runs the
    // migrations that are due either way.
    let mut c = Container::options()
        .password("hunter2")
        .kdf(DEMO_KDF)
        .app_id(APP)
        .migrations(MIGRATIONS)
        .open_or_create(&path)?;
    let ran = c.app_schema_version()?;
    println!("created {} (ran {ran} migrations)", path.display());

    // Every later commit arrives here as a `Commit`: what it created,
    // deleted and changed. Without subscribers, nothing is tracked.
    let commits = c.subscribe();

    // ---- write: the closure form -------------------------------------------
    // Compression is CPU work: do it before the transaction (or on threads).
    let photo = Encoded::compress(&pixels(1, 300_000), Codec::Zstd)?;
    let video = Encoded::encode(&pixels(2, 900_000), Codec::ZstdSeekable)?;

    let (sunset, clip, trips) = c.write(|tx| {
        let trips = tx.create_collection(
            NewCollection::new("Trips").created_at(Timestamp::from_unix_secs(1_700_000_000)),
        )?;

        // A generated, time-ordered id...
        let sunset = tx.create_object(
            NewObject::new("image/png").created_at(Timestamp::from_unix_secs(1_700_000_100)),
        )?;
        tx.write_stream(&sunset, "image")
            .content_type("image/png") // kept in StreamInfo, for serving it
            .encoded(&photo)?;
        tx.write_stream(&sunset, "thumb")
            .bytes(&pixels(3, 6_000), Codec::None)?; // small: packed into a segment
        tx.put_meta(&sunset, "exif", b"{\"iso\":100}", Codec::Zstd)?;

        // ...or one you pick.
        let clip = tx.create_object(
            NewObject::new("video/mp4")
                .id(ObjectId::new("clip-0001"))
                .created_at(Timestamp::from_unix_secs(1_700_000_200)),
        )?;
        // Streams can come from any `Read`, in constant memory...
        tx.write_stream(&clip, "video")
            .content_type("video/mp4")
            .reader(&pixels(2, 900_000)[..], Codec::ZstdSeekable)?;
        // ...or be pushed a piece at a time (an upload, an encoder's output)
        // through a `Write`r, also in constant memory. The writer borrows the
        // transaction, so it cannot commit with a stream half written;
        // dropping the writer unfinished keeps the old stream.
        let mut upload = tx
            .write_stream(&clip, "poster")
            .content_type("image/png")
            .writer(Codec::Zstd)?;
        for chunk in pixels(4, 120_000).chunks(16 * 1024) {
            upload.write_all(chunk)?;
        }
        let poster = upload.finish()?;
        assert_eq!(poster.plain_size, 120_000);

        // Tags are get-or-create by (namespace, text); text matching ignores
        // case and surrounding space.
        let sky = tx.ensure_tag(("subject", "Sky"))?;
        let beach = tx.ensure_tag(
            NewTag::new("place", "beach").created_at(Timestamp::from_unix_secs(1_700_000_000)),
        )?;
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
    // Positional reads take `&self`: one reader (in an `Arc`) serves many
    // HTTP Range requests at once, without moving its position.
    video_reader.read_exact_at(&mut window, 100)?;
    assert_eq!(window, pixels(2, 900_000)[100..116]);
    drop(video_reader);

    // Or, for one range, without a reader (clamped to the stream).
    let range = c.stream(&clip, "video").read_range(500_000..500_016)?;
    assert_eq!(
        range.as_deref(),
        Some(&pixels(2, 900_000)[500_000..500_016])
    );

    // Read in order from the start, a reader also checks the whole stream
    // (seal and digest) as it goes: a mismatch fails the last read with
    // `InvalidData`. `verify` does the same check without the bytes.
    let mut whole = c.stream(&clip, "video").open()?.expect("written above");
    std::io::copy(&mut whole, &mut std::io::sink())?;
    assert!(whole.is_verified());
    drop(whole); // a stream reader keeps the file open
    c.stream(&clip, "video").verify()?;

    assert!(c.stream(&clip, "nope").read()?.is_none()); // missing is None, not an error

    // Listings and totals across every stream.
    let totals = c.streams().named("image").named("video").totals()?;
    println!(
        "{} image/video streams over {} objects: {} -> {} bytes",
        totals.streams, totals.objects, totals.plain_bytes, totals.stored_bytes
    );
    for entry in c.streams().order(StreamOrder::Position).limit(10).fetch()? {
        println!(
            "  {}/{} {:?} {}",
            entry.object,
            entry.name,
            entry.info.codec,
            entry.info.content_type.as_deref().unwrap_or("-")
        );
    }
    // Large listings: page with a cursor, or visit rows without a Vec.
    let mut query = c.streams().name_prefix("video").limit(1);
    let mut videos = 0;
    loop {
        let page = query.page()?;
        videos += page.entries.len();
        let Some(next) = page.next else { break };
        query = query.after(&next);
    }
    assert_eq!(videos, 2); // "video" and "video-pre"
    let mut largest = 0;
    c.streams().for_each(|entry| {
        largest = largest.max(entry.info.plain_size);
        ControlFlow::Continue(())
    })?;
    println!("largest stream: {largest} bytes");

    // Every stream records the BLAKE3 hash of its plain bytes, whatever the
    // codec: find content already imported before storing it again...
    let incoming = pixels(1, 300_000);
    let hash = content_digest(&incoming);
    let existing = c
        .streams()
        .content_hash(&hash)
        .first()?
        .expect("the sunset");
    println!("already imported as {}/{}", existing.object, existing.name);
    // ...or refuse an upload that does not match the hash it came with. The
    // failed write changes nothing.
    let corrupted = c.write(|tx| {
        tx.write_stream(&sunset, "image")
            .expect(Expect::content_hash(hash).size(incoming.len() as u64))
            .bytes(&incoming[..1000], Codec::Zstd)
    });
    assert_eq!(corrupted.unwrap_err().kind(), ErrorKind::InvalidInput);
    assert_eq!(c.stream(&sunset, "image").read()?, Some(incoming));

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
    // A recovery key next to the password; either unlocks the file. Show it
    // to the user once.
    let recovery = RecoveryKey::generate();
    let recovery_slot = c.add_key_slot(KeySpec::recovery(&recovery))?;
    println!("recovery key (write it down): {recovery}");

    // Custom slots: each token's key wraps the vault key, and its public
    // metadata (a challenge) is stored with the slot and handed back at
    // unlock time. Enroll one slot per device.
    let laptop_key = Token {
        secret: b"laptop-secure-enclave",
    };
    let yubikey = Token {
        secret: b"yubikey-hmac-secret",
    };
    let laptop_slot = c.enroll(&laptop_key)?;
    let yubikey_slot = c.enroll(&yubikey)?;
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
        "before compact: {} bytes, {:.0}% holes, up to {} bytes reclaimable ({} by trim alone)",
        stats.file_size,
        stats.fragmentation() * 100.0,
        stats.reclaimable_bytes(),
        stats.trimmable_bytes()
    );

    // Compact in idle-time slices: each run starts no new moves after its
    // budget, trims, and says whether it finished; the next picks up where
    // it left off. The callback draws a progress bar (returning `Break`
    // would stop it, keeping every batch already committed).
    let mut slices = 0;
    let compacted = loop {
        slices += 1;
        let slice = c
            .compact()
            .budget(Duration::from_millis(20))
            .progress(|p| {
                bar("compact", p);
                ControlFlow::Continue(())
            })
            .run()?;
        println!();
        if slice.completed {
            break slice;
        }
    };
    println!(
        "after compact: {} bytes, {} streams moved in the last of {slices} slice(s)",
        compacted.file_size, compacted.streams_moved
    );

    // Move one stream to the front of the file explicitly.
    let image = c.stream(&sunset, "image").read()?.expect("still there");
    c.write(|tx| {
        tx.write_stream(&sunset, "image")
            .alloc(Alloc::Front)
            .bytes(&image, Codec::Zstd)
    })?;

    // Check, with the same progress callback. Quick skips reading streams.
    let report = c
        .check_with(CheckDepth::Deep)
        .progress(|p| {
            bar("check", p);
            ControlFlow::Continue(())
        })
        .run()?;
    println!();
    for problem in &report.problems {
        println!(
            "  {problem} (repair fixes it: {})",
            problem.fixed_by_repair()
        );
    }
    if report.needs_repair() {
        c.repair()?; // leaked or doubly free pages
    }
    for (object, stream) in report.damaged_streams() {
        println!("  damaged: {object}/{stream}: restore it from a backup");
    }
    assert!(report.is_clean(), "{:?}", report.problems);
    println!(
        "check: {} objects, {} streams read, clean",
        report.objects, report.streams_checked
    );

    // Stopped half way, a check returns what it found so far, marked
    // incomplete (never "clean").
    let partial = c
        .check_with(CheckDepth::Deep)
        .progress(|p| {
            if p.fraction() < 0.5 {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        })
        .run()?;
    assert!(!partial.is_complete() && !partial.is_clean());

    // ---- backups -------------------------------------------------------------
    // A backup goes to a temporary file next to its destination and is
    // renamed into place when complete, so `backup.nvlhd` is never half
    // written. Cancelled, it leaves nothing behind.
    let backup = dir.path().join("backup.nvlhd");
    let cancelled = c.backup().progress(|_| ControlFlow::Break(())).to(&backup);
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    assert!(!backup.exists());
    let size = c
        .backup()
        .progress(|p| {
            bar("backup", p);
            ControlFlow::Continue(())
        })
        .to(&backup)?;
    println!();
    println!("backup: {size} bytes");

    // Or stream it, e.g. into an upload.
    let mut upload = Vec::new();
    c.backup().to_writer(&mut upload)?;
    println!("streamed backup: {} bytes", upload.len());

    // Revoke a password that may have leaked: write a copy re-encrypted
    // under a fresh key, unlocked only by the new password, then swap it
    // in for the original. Nothing sealed under the old key survives.
    let rekeyed = dir.path().join("rekeyed.nvlhd");
    c.backup()
        .rekey(&[KeySpec::password_with("correct horse", DEMO_KDF)])
        .to(&rekeyed)?;
    let copy = Container::options()
        .password("correct horse")
        .app_id(APP)
        .open(&rekeyed)?;
    assert!(copy.check(CheckDepth::Deep)?.is_clean());
    assert_ne!(copy.derive_key("demo"), c.derive_key("demo"));
    drop(copy);
    assert!(matches!(
        Container::options().password("hunter2").open(&rekeyed),
        Err(Error::WrongKey)
    ));
    println!("rekeyed copy opens with the new password only");
    c.close()?;

    // ---- storage: a container in memory ----------------------------------------
    // Every path above can be any `Storage` instead. A `MemoryStorage` keeps
    // the container in memory; clones share its bytes.
    let memory = MemoryStorage::new();
    let mut scratch = Container::options()
        .password("scratch")
        .kdf(DEMO_KDF)
        .app_id(APP)
        .create(memory.clone())?;
    scratch.write(|tx| {
        let id = tx.create_object("text/plain")?;
        tx.write_stream(&id, "body")
            .bytes(b"kept in memory", Codec::None)?;
        Ok(id)
    })?;
    assert_eq!(scratch.path(), None);
    // From memory to a file, atomically, while it stays open.
    let saved = dir.path().join("from-memory.nvlhd");
    scratch.backup().to(&saved)?;
    scratch.close()?;
    // Closed, its bytes are a whole container: store or upload them, and
    // open them again later, from memory or as a file.
    let bytes = memory.to_bytes();
    assert!(Container::is_container(&saved)?);
    let again = Container::options()
        .password("scratch")
        .app_id(APP)
        .read_only()
        .open(MemoryStorage::from_bytes(bytes))?;
    println!(
        "memory container: {} bytes, {} object, saved to a file too",
        memory.len(),
        again.query().count()?
    );

    // ---- peek, reopen, and typed errors -------------------------------------
    let header = Container::peek(&path)?;
    println!(
        "peek: app {}, protected: {}, password: {}, recovery key: {}",
        header.app_id,
        header.is_protected(),
        header.has_password(),
        header.has_recovery_key()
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
    // Handle errors by what to do about them, not by variant.
    assert_eq!(
        wrong_key.err().map(|e| e.kind()),
        Some(ErrorKind::Credentials)
    );

    // ---- custom auth: unlock with a hardware token ---------------------------
    // The unlocker is asked about each slot with its tag, in slot order.
    let c = Container::options()
        .unlock_with(&yubikey)
        .app_id(APP)
        .open(&path)?;
    println!(
        "unlocked slot #{:?} with the plugged-in token",
        c.unlocked_slot()
    );
    drop(c);

    // When the UI already knows which slot to use (the user picked
    // "YubiKey" from `header.custom_slots(Token::TAG)`), offer only that
    // one: the token is asked once.
    assert_eq!(header.custom_slots(Token::TAG).count(), 2);
    let c = Container::options()
        .unlock_with(&yubikey)
        .slot(yubikey_slot)
        .app_id(APP)
        .open(&path)?;
    assert_eq!(c.unlocked_slot(), Some(yubikey_slot));
    drop(c);

    // "Touch your token or type your password": credentials are tried in
    // the order given, so the first that works wins.
    let c = Container::options()
        .unlock_with(&laptop_key)
        .password("hunter2")
        .app_id(APP)
        .open(&path)?;
    assert_eq!(c.unlocked_slot(), Some(laptop_slot));
    drop(c);

    // A token with the wrong secret unlocks nothing.
    let stranger = Token {
        secret: b"someone-else",
    };
    assert!(matches!(
        Container::options().unlock_with(&stranger).open(&path),
        Err(Error::WrongKey)
    ));

    // Unlock with the recovery key, as the user types it back, read-only.
    let typed: RecoveryKey = recovery.to_string().to_lowercase().parse()?;
    let ro = Container::options()
        .recovery_key(&typed)
        .app_id(APP)
        .access(Access::ReadOnly)
        .open(&path)?;
    assert!(!ro.is_writable());
    assert_eq!(ro.unlocked_slot(), Some(recovery_slot));
    assert!(ro.object(ObjectId::new("clip-0001"))?.is_none()); // deleted above
    drop(ro);

    // Rotate credentials: change the password in place (same slot, the
    // tokens and recovery key untouched), drop the recovery slot, then strip
    // protection.
    let mut c = Container::options().password("hunter2").open(&path)?;
    let password_slot = c.unlocked_slot().expect("opened with the password");
    c.replace_key_slot(password_slot, KeySpec::password_with("hunter3", DEMO_KDF))?;
    c.remove_key_slot(recovery_slot)?;
    assert!(matches!(
        c.remove_key_slot(recovery_slot),
        Err(Error::NotFound(Entity::KeySlot))
    ));
    c.remove_protection()?;
    c.close()?;
    let c = Container::options().open(&path)?; // no credentials needed now
    // A file anyone can read is never made by accident: creating without
    // credentials needs `.unprotected()`.
    let accident = Container::options().create(dir.path().join("oops.nvlhd"));
    assert!(matches!(accident, Err(Error::CredentialsRequired)));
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

/// Redraws a one-line progress bar.
fn bar(label: &str, p: &Progress) {
    let filled = (p.fraction() * 24.0).round() as usize;
    print!(
        "\r  {label:<8}[{:<24}] {:>3.0}%  {:<30}",
        "#".repeat(filled),
        p.fraction() * 100.0,
        p.phase.to_string()
    );
    let _ = std::io::stdout().flush();
}

/// Deterministic, compressible bytes.
fn pixels(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i / 7) as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}
