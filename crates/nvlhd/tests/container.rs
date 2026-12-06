//! Container behaviour through the public API: the embedded index, streams,
//! allocation, tampering, and crash recovery (child processes that abort
//! mid-transaction stand in for kill -9).

use std::path::{Path, PathBuf};
use std::process::Command;

use nvlhd::advanced::{PAGE_SIZE, PAYLOAD_LEN};
use nvlhd::prelude::*;
use nvlhd::{
    FileStorage,
    Alloc, AppId, CheckDepth, CollectionIdBuf, Entity, Error, IoProfile, KdfParams, Kek,
    LockStrategy, Membership, Migration, NewObject, NewTag, ObjectIdBuf, Problem, RecoveryKey,
    SlotKind, SlotTag, Sort, WalLocation, unlock_fn,
};
use rand::{Rng, SeedableRng};

const FAST_KDF: KdfParams = KdfParams::INSECURE_FAST;

fn create(path: &Path) -> Container {
    Container::options().unprotected().create(path).unwrap()
}

fn open(path: &Path) -> Container {
    Container::options().open(path).unwrap()
}

fn id(id: &str) -> &ObjectId {
    ObjectId::new(id)
}

fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    (0..len).map(|_| rng.r#gen()).collect()
}

fn add_object(c: &mut Container, object: &str, image_len: usize) {
    c.write(|tx| {
        let object = tx.create_object(
            NewObject::new("image/png")
                .id(id(object))
                .created_at(Timestamp::from_unix_secs(1)),
        )?;
        tx.write_stream(&object, "image")
            .bytes(&bytes(image_len as u64, image_len), Codec::None)?;
        tx.write_stream(&object, "thumb")
            .bytes(&bytes(7, 16_000), Codec::None)?;
        Ok(())
    })
    .unwrap();
}

/// `(logical_page, start_page, page_count)` of each extent of a stream.
fn extents(c: &Container, object: &str, name: &str) -> Vec<(u64, u64, u64)> {
    c.__stream_extents(id(object), name).unwrap()
}

fn read(c: &impl ReadOps, object: &str, name: &str) -> Vec<u8> {
    c.stream(id(object), name).read().unwrap().unwrap()
}

fn assert_clean(c: &impl ReadOps) {
    let report = c.check(CheckDepth::Deep).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

#[test]
fn index_roundtrip_growth_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v.nvlhd");
    let mut c = create(&path);
    // Enough rows to grow the index past its first 256-page extent.
    c.write(|tx| {
        tx.raw_execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT NOT NULL)")?;
        for index in 0..4000 {
            tx.raw_execute(
                "INSERT INTO notes (body) VALUES (?1)",
                [format!("{index}:{}", "x".repeat(500))],
            )?;
        }
        Ok(())
    })
    .unwrap();
    assert_clean(&c);
    c.close().unwrap();
    assert!(!dir.path().join("v.nvlhd-journal").exists());
    assert!(Container::peek(&path).unwrap().clean);

    let c = open(&path);
    let count = c
        .raw_query_first("SELECT COUNT(*), MAX(length(body)) FROM notes", [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap()
        .unwrap();
    assert_eq!(count.0, 4000);
    assert_clean(&c);
    assert!(!Container::peek(&path).unwrap().clean);
    drop(c);
    assert!(Container::peek(&path).unwrap().clean);

    // Nothing readable in the file: no row text, no SQLite header.
    let raw = std::fs::read(&path).unwrap();
    assert!(!raw.windows(15).any(|w| w == b"SQLite format 3"));
    assert!(!raw.windows(8).any(|w| w == b"1999:xxx"));
}

#[test]
fn passwords_and_peek() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.nvlhd");
    // Forgetting the password does not make a readable file.
    assert!(matches!(
        Container::options().create(&path),
        Err(Error::CredentialsRequired)
    ));
    let c = Container::options()
        .password("hunter2")
        .kdf(FAST_KDF)
        .create(&path)
        .unwrap();
    assert!(c.is_new());
    assert_eq!(c.unlocked_slot(), None);
    let fingerprint = c.derive_key("id");
    drop(c);
    let header = Container::peek(&path).unwrap();
    assert!(header.is_protected());
    assert!(header.has_password());
    assert_eq!(header.password_kdf(), Some(FAST_KDF));
    assert!(matches!(
        Container::options().open(&path),
        Err(Error::CredentialsRequired)
    ));
    assert!(matches!(
        Container::options().password("nope").open(&path),
        Err(Error::WrongKey)
    ));
    let mut c = Container::options()
        .password("hunter2")
        .open(&path)
        .unwrap();
    assert_eq!(c.derive_key("id"), fingerprint);
    assert_ne!(c.derive_key("other"), fingerprint);
    assert!(!c.is_new());
    assert_eq!(c.unlocked_slot(), nvlhd::SlotId::new(1));
    // Dropping the password keeps the key (and so the fingerprint).
    c.remove_protection().unwrap();
    drop(c);
    assert!(matches!(
        Container::options().password("hunter2").open(&path),
        Err(Error::NotProtected)
    ));
    let mut c = open(&path);
    assert_eq!(c.derive_key("id"), fingerprint);
    assert!(!c.header().is_protected());
    // Adding a slot needs a protected container; set_keys protects it.
    assert!(matches!(
        c.add_key_slot(KeySpec::password("x")),
        Err(Error::Invalid(_))
    ));
    c.set_keys(&[KeySpec::password_with("again", FAST_KDF)])
        .unwrap();
    drop(c);
    let c = Container::options().password("again").open(&path).unwrap();
    assert_eq!(c.derive_key("id"), fingerprint);
}

#[test]
fn second_open_is_refused_until_close() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("l.nvlhd");
    let c = create(&path);
    assert!(matches!(
        Container::options().open(&path),
        Err(Error::Locked)
    ));
    drop(c);
    drop(open(&path));
}

#[test]
fn is_container_tells_containers_apart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.nvlhd");
    assert!(!Container::is_container(&path).unwrap());
    std::fs::write(&path, b"").unwrap();
    assert!(!Container::is_container(&path).unwrap());
    std::fs::write(&path, bytes(1, 20_000)).unwrap();
    assert!(!Container::is_container(&path).unwrap());
    assert!(matches!(Container::peek(&path), Err(Error::NotContainer)));
    std::fs::remove_file(&path).unwrap();
    drop(create(&path));
    assert!(Container::is_container(&path).unwrap());
}

#[test]
fn streams_roundtrip_and_codecs() {
    use std::io::{Read, Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.nvlhd");
    let mut c = create(&path);
    let big = bytes(1, 3_000_000);
    let text = b"hello hello hello hello hello hello hello hello".repeat(1000);
    let a = c
        .write(|tx| {
            let a = tx.create_object(NewObject::new("image/png").created_at(Timestamp::from_unix_secs(5)))?;
            let info = tx.write_stream(&a, "image").bytes(&big, Codec::None)?;
            assert_eq!(info.plain_size, big.len() as u64);
            tx.write_stream(&a, "text").bytes(&text, Codec::Zstd)?;
            tx.write_stream(&a, "empty")
                .encoded(&Encoded::plain(Vec::new()))?;
            tx.put_meta(&a, "json", b"{\"prompt\":\"x\"}", Codec::Zstd)?;
            Ok(a)
        })
        .unwrap();
    assert_eq!(c.object(&a).unwrap().unwrap().created_at, Timestamp::from_unix_secs(5));
    assert_eq!(c.stream(&a, "image").read().unwrap().unwrap(), big);
    assert_eq!(c.stream(&a, "text").read().unwrap().unwrap(), text);
    assert!(c.stream(&a, "empty").read().unwrap().unwrap().is_empty());
    assert!(c.stream(&a, "missing").read().unwrap().is_none());
    assert!(!c.stream(&a, "missing").exists().unwrap());
    assert_eq!(
        c.stream(&a, "text").info().unwrap().unwrap().codec,
        Codec::Zstd
    );
    assert_eq!(
        c.stream(&a, "text")
            .read_encoded()
            .unwrap()
            .unwrap()
            .codec(),
        Codec::Zstd
    );
    assert_eq!(c.meta(&a, "json").unwrap().unwrap(), b"{\"prompt\":\"x\"}");
    assert!(c.meta(&a, "nope").unwrap().is_none());
    let mut reader = c.stream(&a, "image").open().unwrap().unwrap();
    for (offset, len) in [(0, 10), (4063, 3), (100_000, 50_000), (2_999_990, 100)] {
        let end = (offset + len).min(big.len());
        let mut got = Vec::new();
        reader.seek(SeekFrom::Start(offset as u64)).unwrap();
        (&mut reader)
            .take(len as u64)
            .read_to_end(&mut got)
            .unwrap();
        assert_eq!(got, big[offset..end]);
    }
    assert_clean(&c);
}

#[test]
fn encode_is_exact_and_compress_keeps_the_smaller_form() {
    let noise = bytes(3, 10_000);
    let exact = Encoded::encode(&noise, Codec::ZstdMax).unwrap();
    assert_eq!(exact.codec(), Codec::ZstdMax);
    assert!(exact.as_bytes().len() >= noise.len());
    assert_eq!(exact.clone().decode().unwrap(), noise);
    let smaller = Encoded::compress(&noise, Codec::ZstdMax).unwrap();
    assert_eq!(smaller.codec(), Codec::None);
    assert_eq!(smaller.as_bytes(), noise);

    let text = b"abcabcabc".repeat(1000);
    let compressed = Encoded::compress(&text, Codec::Zstd).unwrap();
    assert_eq!(compressed.codec(), Codec::Zstd);
    assert_eq!(compressed.plain_size(), text.len() as u64);
    let copied =
        Encoded::from_parts(Codec::Zstd, compressed.as_bytes().to_vec(), text.len() as u64, None).unwrap();
    assert_eq!(copied.decode().unwrap(), text);
    assert!(matches!(
        Encoded::from_parts(Codec::None, vec![1, 2, 3], 4, None),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn tampered_or_swapped_pages_fail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "a", 100_000);
    add_object(&mut c, "b", 100_000);
    let a = extents(&c, "a", "image")[0].1;
    let b = extents(&c, "b", "image")[0].1;
    drop(c);

    let original = std::fs::read(&path).unwrap();
    let page = |n: u64| (n as usize) * PAGE_SIZE..(n as usize + 1) * PAGE_SIZE;

    // A flipped bit.
    let mut flipped = original.clone();
    flipped[page(a + 1).start + 17] ^= 0x40;
    std::fs::write(&path, &flipped).unwrap();
    let c = open(&path);
    assert!(c.stream(id("a"), "image").read().is_err());
    assert!(c.stream(id("b"), "image").read().is_ok());
    let report = c.check(CheckDepth::Deep).unwrap();
    assert!(
        report
            .problems
            .iter()
            .any(|p| matches!(p, Problem::Unreadable { object, .. } if object == "a")),
        "{:?}",
        report.problems
    );
    drop(c);

    // Two valid pages swapped.
    let mut swapped = original.clone();
    let (pa, pb) = (page(a), page(b));
    let first = original[pa.clone()].to_vec();
    swapped[pa].copy_from_slice(&original[pb.clone()]);
    swapped[pb].copy_from_slice(&first);
    std::fs::write(&path, &swapped).unwrap();
    let c = open(&path);
    assert!(c.stream(id("a"), "image").read().is_err());
    assert!(c.stream(id("b"), "image").read().is_err());
    drop(c);

    // A superblock edited without the key is refused.
    std::fs::write(&path, &original).unwrap();
    let mut edited = std::fs::read(&path).unwrap();
    let header = Container::peek(&path).unwrap();
    assert!(!header.is_protected());
    // Flip the clean flag in both slots and fix up nothing else: the crc
    // catches it before unlock.
    edited[60] ^= 1;
    edited[PAGE_SIZE + 60] ^= 1;
    std::fs::write(&path, &edited).unwrap();
    assert!(Container::options().open(&path).is_err());
}

#[test]
fn allocator_never_overlaps_and_reuses_space() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.nvlhd");
    let mut c = create(&path);
    let mut rng = rand::rngs::StdRng::seed_from_u64(42);
    let mut live: Vec<String> = Vec::new();
    let mut expected = std::collections::HashMap::new();
    for round in 0..300 {
        let delete = !live.is_empty() && rng.gen_bool(0.4);
        if delete {
            let object = live.swap_remove(rng.gen_range(0..live.len()));
            assert!(c.write(|tx| tx.delete_object(id(&object))).unwrap());
            expected.remove(&object);
        } else {
            let object = format!("o{round}");
            let image = bytes(round, rng.gen_range(1..400_000));
            let thumb = bytes(round + 10_000, rng.gen_range(1..60_000));
            c.write(|tx| {
                let o = tx.create_object(
                    NewObject::new("x")
                        .id(id(&object))
                        .created_at(Timestamp::from_unix_secs(round as i64)),
                )?;
                tx.write_stream(&o, "image").bytes(&image, Codec::None)?;
                tx.write_stream(&o, "thumb").bytes(&thumb, Codec::None)?;
                // Rewrite in the same transaction: the first copy's pages
                // must not be handed out again before commit.
                tx.write_stream(&o, "thumb").bytes(&thumb, Codec::None)?;
                Ok(())
            })
            .unwrap();
            expected.insert(object.clone(), (image, thumb));
            live.push(object);
        }
    }
    assert_clean(&c);
    for (object, (image, thumb)) in &expected {
        assert_eq!(&read(&c, object, "image"), image);
        assert_eq!(&read(&c, object, "thumb"), thumb);
    }
    let size_before = c.file_size().unwrap();
    // Freed space is reused: churn the same amount again without growth.
    for object in live.clone() {
        let (image, thumb) = expected[&object].clone();
        c.write(|tx| {
            tx.write_stream(id(&object), "image")
                .bytes(&image, Codec::None)?;
            tx.write_stream(id(&object), "thumb")
                .bytes(&thumb, Codec::None)?;
            Ok(())
        })
        .unwrap();
    }
    assert_clean(&c);
    assert!(c.file_size().unwrap() <= size_before + 8 * 1024 * 1024);
    // Deleting everything leaves only free space, which close trims.
    for object in &live {
        c.write(|tx| tx.delete_object(id(object))).unwrap();
    }
    assert_clean(&c);
    drop(c);
    let c = open(&path);
    assert_clean(&c);
    assert!(
        c.file_size().unwrap() < 4 * 1024 * 1024,
        "{}",
        c.file_size().unwrap()
    );
}

#[test]
fn failed_write_rolls_back_and_returns_pages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "keep", 50_000);
    let result: nvlhd::Result<()> = c.write(|tx| {
        let gone = tx.create_object(NewObject::new("x").id(id("gone")))?;
        tx.write_stream(&gone, "image")
            .bytes(&bytes(9, 900_000), Codec::None)?;
        tx.delete_object(id("keep"))?;
        Err(Error::Invalid("abort"))
    });
    assert!(result.is_err());
    assert!(c.object(id("gone")).unwrap().is_none());
    assert!(c.stream(id("keep"), "image").read().is_ok());
    assert_clean(&c);
    drop(c);
    let c = open(&path);
    assert_clean(&c);
    // The superblock area, the first index extent and one small-object
    // segment (whose tail the old file had not reached yet).
    assert!(c.file_size().unwrap() <= (16 + 256 + 256) * PAGE_SIZE as u64);
}

/// Yields `ok` bytes, then fails.
struct FailingReader {
    ok: usize,
}

impl std::io::Read for FailingReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.ok == 0 {
            return Err(std::io::Error::other("network went away"));
        }
        let n = buf.len().min(self.ok);
        buf[..n].fill(0x5A);
        self.ok -= n;
        Ok(n)
    }
}

/// Free pages a repair would find that the free lists do not have.
fn leaked_pages(c: &mut Container) -> u64 {
    let before = c.stats().unwrap();
    c.repair().unwrap();
    let after = c.stats().unwrap();
    (after.free_pages + after.small_free_pages + (before.arena_pages - after.arena_pages))
        .saturating_sub(before.free_pages + before.small_free_pages)
}

#[test]
fn a_failed_stream_write_keeps_the_old_stream_and_leaks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("sw.nvlhd"));
    add_object(&mut c, "a", 300_000);
    let old = read(&c, "a", "image");
    for codec in [Codec::None, Codec::Zstd, Codec::ZstdSeekable] {
        c.write(|tx| {
            let failed = tx
                .write_stream(id("a"), "image")
                .reader(FailingReader { ok: 2_500_000 }, codec);
            assert!(matches!(failed, Err(Error::Io(_))), "{failed:?}");
            // The transaction carries on after the failed write.
            tx.write_stream(id("a"), "note").bytes(b"still here", Codec::None)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(read(&c, "a", "image"), old);
        assert_eq!(read(&c, "a", "note"), b"still here");
        assert_clean(&c);
        assert_eq!(leaked_pages(&mut c), 0, "{codec:?}");
    }
}

#[test]
fn savepoints_roll_back_one_item_of_a_batch() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("sp.nvlhd"));
    let tag = c.write(|tx| tx.ensure_tag(("kind", "photo"))).unwrap();
    let mut skipped = 0;
    c.write(|tx| {
        for n in 0..6_u64 {
            let imported = tx.savepoint(|tx| {
                let object = tx.create_object(NewObject::new("x").id(id(&format!("o{n}"))))?;
                tx.write_stream(&object, "image")
                    .bytes(&bytes(n, 200_000 + n as usize * 70_000), Codec::None)?;
                tx.link_tag(&object, &tag)?;
                // Nested: the inner one fails, the outer one keeps going.
                let inner = tx.savepoint(|tx| {
                    tx.write_stream(&object, "thumb").bytes(&bytes(n, 9_000), Codec::None)?;
                    Err::<(), _>(Error::Invalid("inner"))
                });
                assert!(inner.is_err());
                if n % 2 == 1 {
                    return Err(Error::Invalid("odd"));
                }
                Ok(())
            });
            if imported.is_err() {
                skipped += 1;
            }
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(skipped, 3);
    for n in 0..6 {
        let object = format!("o{n}");
        assert_eq!(c.object(id(&object)).unwrap().is_some(), n % 2 == 0);
        assert!(!c.stream(id(&object), "thumb").exists().unwrap());
    }
    assert_eq!(c.query().tag("kind", "photo").count().unwrap(), 3);
    assert_clean(&c);
    assert_eq!(leaked_pages(&mut c), 0);
}

#[test]
fn try_write_carries_the_callers_error_and_rolls_back() {
    #[derive(Debug)]
    enum AppError {
        Container(Error),
        Refused,
    }
    impl From<Error> for AppError {
        fn from(error: Error) -> Self {
            Self::Container(error)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("try.nvlhd"));
    let result: Result<(), AppError> = c.try_write(|tx| {
        tx.create_object(NewObject::new("x").id(id("gone")))?;
        Err(AppError::Refused)
    });
    assert!(matches!(result, Err(AppError::Refused)));
    assert!(c.object(id("gone")).unwrap().is_none());

    // nvlhd errors inside the body convert into the caller's type.
    let result: Result<(), AppError> = c.try_write(|tx| {
        tx.create_object(NewObject::new("x").id(id("dup")))?;
        tx.create_object(NewObject::new("x").id(id("dup")))?;
        Ok(())
    });
    let Err(AppError::Container(error)) = result else {
        panic!("expected a converted container error, got {result:?}");
    };
    assert!(!error.to_string().is_empty());
    assert!(c.object(id("dup")).unwrap().is_none());

    let kept = c
        .try_write(|tx| tx.create_object("x").map_err(AppError::from))
        .unwrap();
    assert!(c.object(&kept).unwrap().is_some());
    assert_clean(&c);
}

#[test]
fn dropped_transactions_roll_back_and_see_their_own_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tx.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "keep", 10_000);
    let size = c.file_size().unwrap();
    {
        let mut tx = c.transaction().unwrap();
        let gone = tx
            .create_object(NewObject::new("x").id(id("gone")))
            .unwrap();
        tx.write_stream(&gone, "image")
            .bytes(&bytes(5, 2_000_000), Codec::None)
            .unwrap();
        let tag = tx.ensure_tag(("subject", "sky")).unwrap();
        tx.link_tag(&gone, &tag).unwrap();
        // Reads through the transaction see its writes, cached ones too.
        assert!(tx.object(&gone).unwrap().is_some());
        assert_eq!(
            tx.stream(&gone, "image").read().unwrap().unwrap().len(),
            2_000_000
        );
        assert_eq!(
            tx.cache()
                .unwrap()
                .object_tags(&gone)
                .map(|t| t.text.clone())
                .collect::<Vec<_>>(),
            ["sky"]
        );
        assert_eq!(tx.query().text("sky").count().unwrap(), 1);
        assert!(tx.delete_object(id("keep")).unwrap());
        // Dropped without commit.
    }
    assert!(c.object(id("gone")).unwrap().is_none());
    assert!(c.object(id("keep")).unwrap().is_some());
    assert!(c.find_tag("subject", "sky").unwrap().is_none());
    assert_eq!(c.query().text("sky").count().unwrap(), 0);
    assert_clean(&c);

    // An explicit rollback is the same; a commit keeps the writes.
    let tx = c.transaction().unwrap();
    tx.rollback();
    let mut tx = c.transaction().unwrap();
    tx.create_object(NewObject::new("x").id(id("kept")))
        .unwrap();
    tx.commit().unwrap();
    assert!(c.object(id("kept")).unwrap().is_some());
    drop(c);
    let c = open(&path);
    assert_clean(&c);
    assert!(c.file_size().unwrap() <= size + 256 * PAGE_SIZE as u64);
}

#[test]
fn tags_collections_and_queries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("q.nvlhd");
    let mut c = create(&path);
    let (fav, other) = c
        .write(|tx| {
            let fav = tx.create_collection("Favorites")?;
            let other = tx.create_collection("Other")?;
            for (index, object) in ["a", "b", "c", "d"].iter().enumerate() {
                tx.create_object(
                    NewObject::new("image/png")
                        .id(id(object))
                        .created_at(Timestamp::from_unix_secs(100 + index as i64)),
                )?;
            }
            let blue = tx.ensure_tag(("generic", "Blue Hair"))?;
            assert_eq!(tx.ensure_tag(("generic", "blue hair"))?, blue);
            let girl = tx.ensure_tag(NewTag::new("generic", "1girl"))?;
            let chara = tx.ensure_tag(("chara", "blue eyes"))?;
            tx.link_tag(id("a"), &blue)?;
            tx.link_tag(id("a"), &girl)?;
            tx.link_tag(id("b"), &girl)?;
            tx.link_tag_qualified(id("c"), &chara, 0)?;
            tx.add_to_collection(id("a"), &fav)?;
            tx.add_to_collection(id("b"), &fav)?;
            tx.add_to_collection(id("b"), &other)?;
            assert!(matches!(
                tx.add_to_collection(id("zzz"), &fav),
                Err(Error::NotFound(Entity::Object))
            ));
            assert!(matches!(
                tx.link_tag(id("a"), TagId::new("no-such-tag")),
                Err(Error::NotFound(Entity::Tag))
            ));
            Ok((fav, other))
        })
        .unwrap();

    let ids = |hits: Vec<nvlhd::Hit>| {
        hits.into_iter()
            .map(|hit| hit.id.into_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(c.query().fetch().unwrap()), ["d", "c", "b", "a"]);
    assert_eq!(c.query().count().unwrap(), 4);
    assert_eq!(
        ids(c
            .query()
            .sort(Sort::Oldest)
            .offset(1)
            .limit(2)
            .fetch()
            .unwrap()),
        ["b", "c"]
    );
    assert_eq!(
        ids(c.query().membership(Membership::InNone).fetch().unwrap()),
        ["d", "c"]
    );
    assert_eq!(
        ids(c.query().membership(Membership::InSome).fetch().unwrap()),
        ["b", "a"]
    );
    assert_eq!(
        ids(c
            .query()
            .membership(Membership::AllOf(vec![fav.clone(), other.clone()]))
            .fetch()
            .unwrap()),
        ["b"]
    );
    assert_eq!(
        ids(c
            .query()
            .membership(Membership::AnyOf(vec![other.clone()]))
            .fetch()
            .unwrap()),
        ["b"]
    );
    assert!(
        c.query()
            .membership(Membership::AnyOf(Vec::<CollectionIdBuf>::new()))
            .fetch()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        ids(c
            .query()
            .in_collection(&fav)
            .in_collection(&other)
            .fetch()
            .unwrap()),
        ["b"]
    );
    assert_eq!(
        ids(c.query().tag("generic", "1GIRL").fetch().unwrap()),
        ["b", "a"]
    );
    assert_eq!(ids(c.query().text("blue").fetch().unwrap()), ["c", "a"]);
    assert_eq!(ids(c.query().text("favor").fetch().unwrap()), ["b", "a"]);
    let page = c.query().text("blue").limit(1).page().unwrap();
    assert_eq!((page.hits.len(), page.total), (1, 2));
    assert_eq!(
        ids(c.query().created_since(Timestamp::from_unix_secs(102)).fetch().unwrap()),
        ["d", "c"]
    );
    assert_eq!(
        ids(c.query().created_before(Timestamp::from_unix_secs(102)).fetch().unwrap()),
        ["b", "a"]
    );
    assert_eq!(
        ids(c.query().kind("image/png").limit(1).fetch().unwrap()),
        ["d"]
    );

    {
        let cache = c.cache().unwrap();
        let tags = cache
            .object_tags(id("a"))
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>();
        // Namespace ASC, then newest first.
        assert_eq!(tags, ["1girl", "Blue Hair"]);
        assert_eq!(cache.object_collections(id("b")).count(), 2);
        let links = cache.object_links(id("b"));
        assert_eq!(links.tags().count(), 1);
        assert!(!links.is_empty());
        assert!(cache.matches_text(id("a"), "BLUE"));
        assert!(!cache.matches_text(id("d"), "blue"));
        let counts = cache.tag_counts(|_| true);
        let girl = counts.iter().find(|c| c.tag.text == "1girl").unwrap();
        assert_eq!(girl.count, 2);
        let linked = cache.linked_tags();
        let girl = linked.iter().find(|l| l.tag.text == "1girl").unwrap();
        assert_eq!(girl.objects, [id("a"), id("b")]);
    }

    // Writes patch the cache.
    c.write(|tx| {
        assert!(tx.remove_from_collection(id("a"), &fav)?);
        assert!(tx.delete_object(id("b"))?);
        // "1girl" is still linked from "a": it stays.
        assert_eq!(tx.delete_orphaned_tags()?, 0);
        Ok(())
    })
    .unwrap();
    assert!(c.query().text("favor").fetch().unwrap().is_empty());
    let collections = c.collections().unwrap();
    assert_eq!(collections.len(), 2);
    assert!(collections.iter().all(|col| col.objects == 0));
    assert!(c.find_tag("generic", "1girl").unwrap().is_some());
    assert!(c.write(|tx| tx.delete_collection(&fav)).unwrap());
    assert_eq!(c.collections().unwrap().len(), 1);
    c.write(|tx| tx.rename_collection(&other, "Renamed"))
        .unwrap();
    assert_eq!(
        ids(c.query().text("renamed").fetch().unwrap()),
        Vec::<String>::new()
    );

    // Unlinking the last link orphans a tag.
    c.write(|tx| {
        assert_eq!(tx.unlink_tags(id("a"))?, 2);
        assert_eq!(tx.delete_orphaned_tags()?, 2);
        Ok(())
    })
    .unwrap();
    assert!(c.find_tag("generic", "1girl").unwrap().is_none());
    assert!(c.find_tag("chara", "blue eyes").unwrap().is_some());
    assert_eq!(ids(c.query().text("blue").fetch().unwrap()), ["c"]);
    assert_clean(&c);
}

#[test]
fn reader_caches_reload_after_link_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("cache.nvlhd"));
    let a = c.write(|tx| tx.create_object("image/png")).unwrap();
    let r = c.reader().unwrap();
    assert_eq!(r.cache().unwrap().object_tags(&a).count(), 0);
    assert_eq!(r.query().text("sky").count().unwrap(), 0);
    c.write(|tx| {
        let tag = tx.ensure_tag(("subject", "sky"))?;
        tx.link_tag(&a, &tag)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        r.cache()
            .unwrap()
            .object_tags(&a)
            .map(|t| t.text.clone())
            .collect::<Vec<_>>(),
        ["sky"]
    );
    assert_eq!(r.query().text("sky").count().unwrap(), 1);
    let fav = c
        .write(|tx| {
            let fav = tx.create_collection("Favorites")?;
            tx.add_to_collection(&a, &fav)?;
            Ok(fav)
        })
        .unwrap();
    assert_eq!(r.collection_ids(&a).unwrap(), [fav]);
    assert_eq!(r.query().text("favor").count().unwrap(), 1);
}

#[test]
fn linking_a_tag_twice_stores_one_link() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("links.nvlhd");
    let mut c = create(&path);
    c.write(|tx| {
        let a = tx.create_object(NewObject::new("image/png").id(id("a")))?;
        // A caption that repeats a token, or two tokens that normalize alike.
        let tag = tx.ensure_tag(("generic", "blue hair"))?;
        assert_eq!(tx.ensure_tag(("generic", " Blue Hair "))?, tag);
        assert!(tx.link_tag(&a, &tag)?);
        assert!(!tx.link_tag(&a, &tag)?);
        assert!(tx.link_tag_qualified(&a, &tag, 1)?);
        assert!(!tx.link_tag_qualified(&a, &tag, 1)?);
        assert!(!tx.link_tag(&a, &tag)?);
        Ok(())
    })
    .unwrap();
    let mut links = c.tag_links(id("a")).unwrap();
    links.sort_by_key(|link| link.qualifier);
    assert_eq!(links.len(), 2, "{links:?}");
    assert_eq!(links[0].qualifier, None);
    assert_eq!(links[1].qualifier, Some(1));
    let tag = c.tag(&links[0].tag).unwrap().unwrap();
    assert_eq!(
        (tag.namespace.as_str(), tag.text.as_str()),
        ("generic", "blue hair")
    );
    assert_clean(&c);
    c.repair().unwrap();
    assert_eq!(c.tag_links(id("a")).unwrap().len(), 2);
    assert_eq!(
        c.write(|tx| tx.unlink_tag(id("a"), &links[0].tag)).unwrap(),
        2
    );
    assert!(c.tag_links(id("a")).unwrap().is_empty());
}

fn create_app_table(tx: &mut Tx<'_>) -> nvlhd::Result<()> {
    tx.raw_execute_batch("CREATE TABLE app (id TEXT PRIMARY KEY, v INTEGER)")
}

fn insert_m1(tx: &mut Tx<'_>) -> nvlhd::Result<()> {
    tx.raw_execute("INSERT INTO app VALUES ('m1', 1)", [])
        .map(drop)
}

fn insert_m2(tx: &mut Tx<'_>) -> nvlhd::Result<()> {
    tx.raw_execute("INSERT INTO app VALUES ('m2', 2)", [])
        .map(drop)
}

#[test]
fn raw_sql_cannot_touch_container_tables() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("raw.nvlhd"));
    c.write(|tx| {
        create_app_table(tx)?;
        tx.raw_execute_batch("INSERT INTO app VALUES ('x', 1);")
    })
    .unwrap();
    for sql in [
        "DELETE FROM nvlhd_free",
        "INSERT INTO nvlhd_objects VALUES ('x', 'y', 1)",
        "UPDATE nvlhd_tags SET text = 'x'",
        "DROP TABLE nvlhd_streams",
        "CREATE INDEX nvlhd_x ON app(v)",
        "CREATE TRIGGER t AFTER INSERT ON nvlhd_objects BEGIN SELECT 1; END",
        "INSERT INTO app SELECT id, 1 FROM nvlhd_objects",
        "PRAGMA journal_mode = OFF",
        "COMMIT",
        "ATTACH 'x' AS y",
    ] {
        let result = c.write(|tx| tx.raw_execute(sql, []).map(|_| ()));
        assert!(matches!(result, Err(Error::Denied(_))), "{sql}: {result:?}");
    }
    // A trigger on an app table cannot reach the container's tables either.
    let result = c.write(|tx| {
        tx.raw_execute_batch(
            "CREATE TRIGGER sneaky AFTER INSERT ON app BEGIN DELETE FROM nvlhd_free; END;
             INSERT INTO app VALUES ('y', 2);",
        )
    });
    assert!(result.is_err());
    assert!(c.raw_query("DELETE FROM app", [], |_| Ok(())).is_err());
    // The container's tables are not readable either: the typed API is.
    for sql in [
        "SELECT COUNT(*) FROM nvlhd_objects",
        "SELECT id FROM nvlhd_tags",
        "SELECT a.id FROM app a JOIN nvlhd_objects o ON o.id = a.id",
    ] {
        let result = c.raw_query(sql, [], |row| row.get::<_, i64>(0));
        assert!(matches!(result, Err(Error::Denied(_))), "{sql}: {result:?}");
    }
    let rows = c
        .raw_query("SELECT COUNT(*) FROM app", [], |row| row.get::<_, i64>(0))
        .unwrap();
    assert_eq!(rows, [1]);
    assert_eq!(
        c.raw_query_first("SELECT v FROM app WHERE id = 'nope'", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        None
    );
    assert_clean(&c);
}

#[test]
fn migrations_run_once_and_refuse_newer_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mig.nvlhd");
    let mut c = create(&path);
    let steps = [
        Migration::new("app table", create_app_table),
        Migration::new("m1", insert_m1),
        Migration::new("m2", insert_m2),
    ];
    assert_eq!(c.app_schema_version().unwrap(), 0);
    assert_eq!(c.migrate(&steps[..2]).unwrap(), 2);
    assert_eq!(c.app_schema_version().unwrap(), 2);
    assert_eq!(c.migrate(&steps[..2]).unwrap(), 0);
    assert_eq!(c.migrate(&steps).unwrap(), 1);
    assert_eq!(c.app_schema_version().unwrap(), 3);
    let rows = c
        .raw_query("SELECT id FROM app ORDER BY id", [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap();
    assert_eq!(rows, ["m1", "m2"]);
    assert!(matches!(
        c.migrate(&steps[..1]),
        Err(Error::SchemaTooNew {
            found: 3,
            supported: 1
        })
    ));
    // The version is the container's own: the app's settings do not show it.
    assert!(c.setting(Setting::raw("app_schema_version")).unwrap().is_none());
    drop(c);

    // Read-only, an up-to-date schema needs no write.
    let mut c = Container::options().read_only().open(&path).unwrap();
    assert!(!c.is_writable());
    assert_eq!(c.migrate(&steps).unwrap(), 0);
    drop(c);

    // A version recorded in the application settings (older containers) is
    // read, then moved on the next migration.
    let path = dir.path().join("legacy.nvlhd");
    let mut c = create(&path);
    c.write(|tx| {
        create_app_table(tx)?;
        tx.set_setting(Setting::<String>::new("app_schema_version"), "1")
    })
    .unwrap();
    assert_eq!(c.app_schema_version().unwrap(), 1);
    assert_eq!(c.migrate(&steps[..2]).unwrap(), 1);
    assert_eq!(c.app_schema_version().unwrap(), 2);
    assert!(c.setting(Setting::raw("app_schema_version")).unwrap().is_none());
}

#[test]
fn app_settings_roundtrip() {
    const THEME: Setting<String> = Setting::new("theme");
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("set.nvlhd"));
    c.write(|tx| {
        tx.set_setting(THEME, "dark")?;
        tx.set_setting(Setting::raw("blob"), [0xff_u8, 0])
    })
    .unwrap();
    assert_eq!(c.setting(THEME).unwrap().as_deref(), Some("dark"));
    assert_eq!(c.setting(Setting::raw("blob")).unwrap().unwrap(), [0xff, 0]);
    assert!(c.setting(Setting::<String>::new("blob")).is_err());
    assert!(c.write(|tx| tx.delete_setting(THEME)).unwrap());
    assert!(!c.write(|tx| tx.delete_setting(THEME)).unwrap());
    assert!(c.setting(THEME).unwrap().is_none());
}

// ---- crash tests ------------------------------------------------------------

const CHILD_ENV: &str = "NVLHD_CRASH_CHILD";

/// Runs `scenario` in a child copy of this test binary, which aborts
/// partway through a transaction.
fn crash_child(test: &str, scenario: &str, path: &Path) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, format!("{scenario}|{}", path.display()))
        .status()
        .unwrap();
    assert!(!status.success(), "the child should have aborted");
}

/// In the child: run the scenario and abort. Returns false in the parent.
fn run_child_scenario() -> bool {
    let Ok(spec) = std::env::var(CHILD_ENV) else {
        return false;
    };
    let (scenario, path) = spec.split_once('|').unwrap();
    let path = PathBuf::from(path);
    let mut c = open(&path);
    match scenario {
        // Many index rows with a tiny page cache: SQLite spills modified
        // pages into the container before the commit.
        "index" => {
            // Committed, still only in the write-ahead log: must survive.
            c.write(|tx| {
                for index in 0..10 {
                    tx.raw_execute(
                        "INSERT INTO notes (body) VALUES (?1)",
                        [format!("kept {index}")],
                    )?;
                }
                Ok(())
            })
            .unwrap();
            c.__set_pragma("cache_size", 8).unwrap();
            let _: nvlhd::Result<()> = c.write(|tx| {
                for index in 0..3000 {
                    tx.raw_execute(
                        "INSERT INTO notes (body) VALUES (?1)",
                        [format!("crash {index} {}", "y".repeat(400))],
                    )?;
                }
                tx.raw_execute("DELETE FROM notes WHERE id < 50", [])?;
                std::process::abort();
            });
        }
        // Streams written at the arena end, never committed.
        "streams" => {
            let _: nvlhd::Result<()> = c.write(|tx| {
                for index in 0..20 {
                    let object = format!("crash{index}");
                    let o = tx.create_object(NewObject::new("x").id(id(&object)))?;
                    tx.write_stream(&o, "image")
                        .bytes(&bytes(index, 300_000), Codec::None)?;
                }
                tx.delete_object(id("base0"))?;
                std::process::abort();
            });
        }
        _ => unreachable!(),
    }
    unreachable!("the scenario aborts");
}

#[test]
fn crash_mid_index_transaction_rolls_back() {
    if run_child_scenario() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crash.nvlhd");
    let mut c = create(&path);
    c.write(|tx| {
        tx.raw_execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT NOT NULL)")?;
        for index in 0..200 {
            tx.raw_execute(
                "INSERT INTO notes (body) VALUES (?1)",
                [format!("n{index}")],
            )?;
        }
        Ok(())
    })
    .unwrap();
    drop(c);
    crash_child("crash_mid_index_transaction_rolls_back", "index", &path);
    assert!(
        dir.path().join("crash.nvlhd-wal").exists(),
        "the crash should leave a write-ahead log"
    );
    assert!(!Container::peek(&path).unwrap().clean);
    let count = |c: &Container| {
        c.raw_query("SELECT COUNT(*), MIN(id) FROM notes", [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap()
    };

    // A read-only open sees the committed state without changing the file.
    let before = std::fs::read(&path).unwrap();
    let c = Container::options().read_only().open(&path).unwrap();
    assert_eq!(count(&c), [(210, 1)]);
    drop(c);
    assert!(std::fs::read(&path).unwrap() == before);

    let c = open(&path);
    assert_eq!(count(&c), [(210, 1)]);
    assert_clean(&c);
    drop(c);
    assert!(!dir.path().join("crash.nvlhd-wal").exists());
}

#[test]
fn crash_mid_stream_writes_reclaims_pages() {
    if run_child_scenario() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crash2.nvlhd");
    let mut c = create(&path);
    for index in 0..5 {
        add_object(&mut c, &format!("base{index}"), 200_000);
    }
    let size = c.file_size().unwrap();
    drop(c);
    crash_child("crash_mid_stream_writes_reclaims_pages", "streams", &path);
    assert!(std::fs::metadata(&path).unwrap().len() > size + 4_000_000);

    let mut c = open(&path);
    assert!(c.object(id("crash0")).unwrap().is_none());
    assert!(c.stream(id("base0"), "image").read().is_ok());
    assert_eq!(c.stats().unwrap().objects, 5);
    assert_clean(&c);
    assert!(
        c.file_size().unwrap() <= size,
        "{} > {size}",
        c.file_size().unwrap()
    );
    // The reclaimed space is usable.
    add_object(&mut c, "after", 200_000);
    assert_clean(&c);
}

#[test]
fn incomplete_containers_need_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("i.nvlhd");
    let c = Container::options().unprotected().incomplete().create(&path).unwrap();
    assert!(c.header().incomplete);
    drop(c);
    assert!(Container::peek(&path).unwrap().incomplete);
    assert!(matches!(
        Container::options().open(&path),
        Err(Error::Incomplete)
    ));
    let mut c = Container::options().incomplete().open(&path).unwrap();
    c.mark_complete().unwrap();
    assert!(!c.header().incomplete);
    drop(c);
    let mut c = open(&path);
    c.mark_incomplete().unwrap();
    drop(c);
    assert!(Container::peek(&path).unwrap().incomplete);
}

#[test]
fn alloc_front_slides_a_rewritten_stream_down() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.nvlhd");
    let mut c = create(&path);
    for index in 0..6 {
        add_object(&mut c, &format!("o{index}"), 300_000);
    }
    let last = extents(&c, "o5", "image")[0].1;
    c.write(|tx| {
        tx.delete_object(id("o0"))?;
        tx.delete_object(id("o1"))?;
        Ok(())
    })
    .unwrap();
    let image = read(&c, "o5", "image");
    // Best fit is free to land anywhere; front only ever goes lower.
    c.write(|tx| {
        tx.write_stream(id("o5"), "image")
            .alloc(Alloc::Front)
            .bytes(&image, Codec::None)
            .map(drop)
    })
    .unwrap();
    let moved = extents(&c, "o5", "image");
    assert!(moved[0].1 < last, "{moved:?} vs {last}");
    assert_eq!(read(&c, "o5", "image"), image);
    assert_clean(&c);
}

#[test]
fn compaction_shrinks_the_file_and_keeps_every_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.nvlhd");
    let mut c = create(&path);
    // Enough index rows to need a second index extent later in the file.
    c.write(|tx| tx.raw_execute_batch("CREATE TABLE pad (body TEXT)"))
        .unwrap();
    for index in 0..40 {
        add_object(&mut c, &format!("o{index}"), 150_000 + index * 1000);
        if index == 20 {
            c.write(|tx| {
                for _ in 0..1500 {
                    tx.raw_execute("INSERT INTO pad VALUES (?1)", ["z".repeat(600)])?;
                }
                Ok(())
            })
            .unwrap();
        }
    }
    for index in (0..40).step_by(2) {
        c.write(|tx| tx.delete_object(id(&format!("o{index}"))))
            .unwrap();
    }
    let before = c.file_size().unwrap();
    let mut calls = 0;
    let stats = c
        .compact()
        .progress(|_| {
            calls += 1;
            std::ops::ControlFlow::Continue(())
        })
        .run()
        .unwrap();
    assert!(calls > 0);
    assert!(stats.streams_moved > 0, "{stats:?}");
    assert!(stats.file_size < before, "{stats:?} vs {before}");
    assert_clean(&c);
    for index in (1..40).step_by(2) {
        let object = format!("o{index}");
        assert_eq!(
            read(&c, &object, "image"),
            bytes(150_000 + index as u64 * 1000, 150_000 + index * 1000)
        );
        assert_eq!(read(&c, &object, "thumb"), bytes(7, 16_000));
    }
    let pad = c
        .raw_query("SELECT COUNT(*) FROM pad", [], |row| row.get::<_, i64>(0))
        .unwrap();
    assert_eq!(pad, [1500]);
    drop(c);
    let c = open(&path);
    assert_clean(&c);
    assert!(c.file_size().unwrap() <= stats.file_size);
}

#[test]
fn stream_readers_seek_decode_and_pin_their_pages() {
    use std::io::{Read, Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("r.nvlhd"));
    let big = bytes(11, 900_000);
    let text = b"the quick brown fox ".repeat(20_000);
    c.write(|tx| {
        let a = tx.create_object(NewObject::new("x").id(id("a")))?;
        tx.write_stream(&a, "big").bytes(&big, Codec::None)?;
        tx.write_stream(&a, "text").bytes(&text, Codec::Zstd)?;
        Ok(())
    })
    .unwrap();

    let mut reader = c.stream(id("a"), "big").open().unwrap().unwrap();
    assert_eq!(reader.len(), big.len() as u64);
    let mut all = Vec::new();
    reader.read_to_end(&mut all).unwrap();
    assert_eq!(all, big);
    for offset in [0_u64, 4063, 4064, 500_000, 899_990] {
        reader.seek(SeekFrom::Start(offset)).unwrap();
        let mut chunk = vec![0; 100];
        let read = reader.read(&mut chunk).unwrap();
        assert!(read > 0);
        assert_eq!(chunk[..read], big[offset as usize..offset as usize + read]);
    }
    reader.seek(SeekFrom::End(-5)).unwrap();
    let mut tail = Vec::new();
    reader.read_to_end(&mut tail).unwrap();
    assert_eq!(tail, big[big.len() - 5..]);

    // Compressed streams read as plain bytes.
    let mut decoded = Vec::new();
    let mut text_reader = c.stream(id("a"), "text").open().unwrap().unwrap();
    assert_eq!(text_reader.len(), text.len() as u64);
    text_reader.read_to_end(&mut decoded).unwrap();
    assert_eq!(decoded, text);
    assert!(c.stream(id("a"), "nope").open().unwrap().is_none());

    // Delete the stream under an open reader, then write enough to reuse
    // every free page: the reader still reads what it opened.
    reader.seek(SeekFrom::Start(0)).unwrap();
    let pinned = extents(&c, "a", "big");
    assert!(c.write(|tx| tx.delete_stream(id("a"), "big")).unwrap());
    c.write(|tx| {
        tx.write_stream(id("a"), "other")
            .bytes(&bytes(12, 900_000), Codec::None)
            .map(drop)
    })
    .unwrap();
    let other = extents(&c, "a", "other");
    for (o, p) in other
        .iter()
        .flat_map(|o| pinned.iter().map(move |p| (o, p)))
    {
        assert!(
            o.1 + o.2 <= p.1 || p.1 + p.2 <= o.1,
            "a pinned page was reallocated"
        );
    }
    let mut again = Vec::new();
    reader.read_to_end(&mut again).unwrap();
    assert_eq!(again, big);
    drop(reader);
    // Unpinned, the space is reused.
    c.write(|tx| {
        tx.write_stream(id("a"), "third")
            .bytes(&bytes(13, 800_000), Codec::None)
            .map(drop)
    })
    .unwrap();
    let third = extents(&c, "a", "third");
    assert!(third[0].1 < other[0].1);
    assert_clean(&c);
}

#[test]
fn repair_rebuilds_lost_free_space() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fix.nvlhd");
    let mut c = create(&path);
    for index in 0..4 {
        add_object(&mut c, &format!("o{index}"), 200_000);
    }
    c.write(|tx| tx.delete_object(id("o1"))).unwrap();
    c.write(|tx| tx.raw_execute_batch("CREATE TABLE junk (x)"))
        .unwrap();
    let before = c.file_size().unwrap();
    c.repair().unwrap();
    assert_clean(&c);
    assert!(c.file_size().unwrap() <= before);
    add_object(&mut c, "after", 200_000);
    assert!(c.file_size().unwrap() <= before);
    assert_clean(&c);
}

fn create_blobs(tx: &mut Tx<'_>) -> nvlhd::Result<()> {
    tx.raw_execute_batch("CREATE TABLE app_blobs (id INTEGER PRIMARY KEY, data BLOB NOT NULL)")
}

#[test]
fn compaction_moves_index_extents_with_unwritten_pages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index-move.nvlhd");
    let mut c = create(&path);
    // A large stream right after the first index extent...
    add_object(&mut c, "big", 3 << 20);
    // ...then grow the index past it, so its next extent lands after the
    // stream with spare (never written) pages at its end.
    c.migrate(&[Migration::new("blobs", create_blobs)]).unwrap();
    c.write(|tx| {
        for n in 0..300_i64 {
            tx.raw_execute(
                "INSERT INTO app_blobs (id, data) VALUES (?1, ?2)",
                nvlhd::rusqlite::params![n, bytes(n as u64, 5_000)],
            )?;
        }
        Ok(())
    })
    .unwrap();
    c.write(|tx| tx.delete_object(id("big"))).unwrap();

    let stats = c.compact().run().unwrap();
    assert!(stats.index_extents_moved > 0, "{stats:?}");
    assert_clean(&c);
    c.close().unwrap();

    let c = open(&path);
    assert_clean(&c);
    let rows: Vec<i64> = c
        .raw_query("SELECT COUNT(*) FROM app_blobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, [300]);
}

#[test]
fn reads_across_extent_boundaries() {
    use std::io::{Read, Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("split.nvlhd");
    let mut c = create(&path);
    // Leave two holes, then fill them (and the arena end) with one stream,
    // big enough that full reads split it across threads.
    for n in 0..5 {
        add_object(&mut c, &format!("x{n}"), 3_000_000);
    }
    c.write(|tx| {
        tx.delete_object(id("x1"))?;
        tx.delete_object(id("x3"))?;
        Ok(())
    })
    .unwrap();
    let data = bytes(9, 10_000_000);
    c.write(|tx| {
        let s = tx.create_object(NewObject::new("blob").id(id("s")))?;
        tx.write_stream(&s, "data")
            .alloc(Alloc::Front)
            .encoded(&Encoded::plain(data.clone()))
            .map(drop)
    })
    .unwrap();
    let extents = extents(&c, "s", "data");
    assert!(extents.len() >= 3, "{extents:?}");

    assert_eq!(read(&c, "s", "data"), data);
    let mut into = Vec::new();
    assert!(c.stream(id("s"), "data").read_into(&mut into).unwrap());
    assert_eq!(into, data);
    let payload = PAYLOAD_LEN as u64;
    let mut offsets = vec![0, 1, payload - 1, payload, 9_999_999];
    for extent in &extents[1..] {
        let boundary = extent.0 * payload;
        offsets.extend([boundary - 7, boundary - 1, boundary, boundary + 1]);
    }
    let mut reader = c.stream(id("s"), "data").open().unwrap().unwrap();
    for &offset in &offsets {
        for len in [1_u64, 9, payload, 3 * payload + 5, 1_000_000] {
            let end = (offset + len).min(data.len() as u64) as usize;
            let want = &data[offset as usize..end];
            let mut got = vec![0_u8; want.len()];
            reader.seek(SeekFrom::Start(offset)).unwrap();
            reader.read_exact(&mut got).unwrap();
            assert_eq!(got, want, "reader {offset}+{len}");
        }
    }
    assert_clean(&c);
}

/// A page that authenticates but is older than what the index committed (an
/// earlier write put back at the same place) is caught by the stream's seal.
#[cfg(unix)]
#[test]
fn full_reads_refuse_an_older_page_put_back() {
    use std::io::Read;
    use std::os::unix::fs::FileExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback.nvlhd");
    let mut c = create(&path);
    let put = |c: &mut Container, seed: u64| {
        c.write(|tx| {
            if tx.object(id("a"))?.is_none() {
                tx.create_object(NewObject::new("k").id(id("a")))?;
            }
            tx.write_stream(id("a"), "s")
                .bytes(&bytes(seed, 10_000), Codec::None)
                .map(drop)
        })
        .unwrap();
        extents(c, "a", "s")[0].1
    };
    let first = put(&mut c, 1);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let mut old = vec![0_u8; PAGE_SIZE];
    file.read_exact_at(&mut old, first * PAGE_SIZE as u64)
        .unwrap();
    assert!(c.write(|tx| tx.delete_stream(id("a"), "s")).unwrap());
    let second = put(&mut c, 2);
    // The freed slot is reused, so the old page sits at the same number.
    assert_eq!(second, first);
    file.write_all_at(&old, first * PAGE_SIZE as u64).unwrap();
    assert!(matches!(
        c.stream(id("a"), "s").read(),
        Err(Error::Corrupt(_))
    ));
    // Stream readers authenticate pages only, as documented.
    let mut head = vec![0_u8; 100];
    c.stream(id("a"), "s")
        .open()
        .unwrap()
        .unwrap()
        .read_exact(&mut head)
        .unwrap();
    assert_eq!(head, bytes(1, 10_000)[..100]);
    assert!(!c.check(CheckDepth::Deep).unwrap().is_clean());
    assert!(c.check(CheckDepth::Quick).unwrap().is_clean());
}

#[test]
fn concurrent_readers_and_detached_stream_readers_work_across_threads() {
    use std::io::{Read, Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("concurrent.nvlhd");
    let mut c = create(&path);
    let initial = bytes(77, 300_000);
    c.write(|tx| {
        let seed = tx.create_object(NewObject::new("blob").id(id("seed")))?;
        tx.write_stream(&seed, "data")
            .bytes(&initial, Codec::None)
            .map(drop)
    })
    .unwrap();

    // A detached StreamReader on a background thread while the writer
    // deletes and rewrites the stream.
    let mut detached = c
        .stream(id("seed"), "data")
        .open()
        .unwrap()
        .unwrap()
        .read_ahead_pages(16);
    let stream_thread = std::thread::spawn(move || {
        detached.seek(SeekFrom::Start(50_000)).unwrap();
        let mut out = vec![0_u8; 100_000];
        detached.read_exact(&mut out).unwrap();
        out
    });

    // Two concurrent Readers on background threads while the writer
    // commits new objects.
    let r1 = c.reader().unwrap();
    let r2 = c.reader().unwrap();
    let t1 = std::thread::spawn(move || {
        for _ in 0..40 {
            assert!(r1.query().count().unwrap() >= 1);
            std::thread::yield_now();
        }
        r1
    });
    let t2 = std::thread::spawn(move || {
        let mut buf = Vec::new();
        for _ in 0..20 {
            let _ = r2.stream(id("seed"), "data").read_into(&mut buf);
            std::thread::yield_now();
        }
        r2
    });

    for i in 0..40 {
        c.write(|tx| {
            let o = tx.create_object(
                NewObject::new("blob")
                    .id(id(&format!("obj-{i:03}")))
                    .created_at(Timestamp::from_unix_secs(10 + i as i64)),
            )?;
            tx.write_stream(&o, "thumb")
                .bytes(&bytes(i as u64, 8_000), Codec::None)
                .map(drop)
        })
        .unwrap();
    }
    // Rewrite "seed" while the detached reader pins its old pages.
    c.write(|tx| {
        tx.write_stream(id("seed"), "data")
            .bytes(&bytes(88, 300_000), Codec::None)
            .map(drop)
    })
    .unwrap();

    let got_slice = stream_thread.join().unwrap();
    assert_eq!(got_slice, initial[50_000..150_000]);
    let r1 = t1.join().unwrap();
    let r2 = t2.join().unwrap();
    // Both readers see the latest commit.
    assert_eq!(r1.query().count().unwrap(), 41);
    assert_eq!(r2.stats().unwrap().objects, 41);
    assert_eq!(r2.path(), c.path());
    assert!(c.path().is_some());

    // Drop the readers, close cleanly, and reopen read-only.
    drop(r1);
    drop(r2);
    assert_clean(&c);
    c.close().unwrap();

    let ro = Container::options().read_only().open(&path).unwrap();
    assert_eq!(ro.query().count().unwrap(), 41);
    assert_eq!(read(&ro, "seed", "data"), bytes(88, 300_000));
    // Readers of a read-only container work too.
    let r = ro.reader().unwrap();
    assert_eq!(read(&r, "seed", "data"), bytes(88, 300_000));
}

#[test]
fn closing_with_a_reader_open_leaves_a_recoverable_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("readers-open.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "a", 100_000);
    let r = c.reader().unwrap();
    assert!(matches!(c.close(), Err(Error::ReadersOpen)));
    // The reader still reads; the file stays locked until it drops.
    assert_eq!(read(&r, "a", "image"), bytes(100_000, 100_000));
    assert!(matches!(
        Container::options().open(&path),
        Err(Error::Locked)
    ));
    drop(r);
    assert!(!Container::peek(&path).unwrap().clean);
    let mut c = open(&path);
    assert_eq!(read(&c, "a", "image"), bytes(100_000, 100_000));
    assert_clean(&c);
    add_object(&mut c, "b", 10_000);
    c.close().unwrap();
    assert!(Container::peek(&path).unwrap().clean);
}

#[test]
fn streaming_writes_and_seeking_every_codec() {
    use std::io::{Cursor, Read, Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streaming.nvlhd");
    let mut c = create(&path);

    // Multi-frame (> 256 KiB * 3) compressible payload.
    let big_plain = (0..900_000_usize)
        .map(|i| ((i / 17) ^ (i % 7)) as u8)
        .collect::<Vec<_>>();
    let max_plain = big_plain[..200_000].to_vec();
    let small_plain = b"hello small streaming payload!".repeat(100);

    c.write(|tx| {
        let doc =
            tx.create_object(NewObject::new("application/octet-stream").id(id("doc")))?;
        let raw = tx
            .write_stream(&doc, "raw")
            .reader(Cursor::new(&big_plain), Codec::None)?;
        assert_eq!(raw.plain_size, big_plain.len() as u64);
        assert_eq!(raw.stored_size, big_plain.len() as u64);

        let zstd = tx
            .write_stream(&doc, "zstd")
            .reader(Cursor::new(&big_plain), Codec::Zstd)?;
        assert_eq!(zstd.plain_size, big_plain.len() as u64);
        assert!(zstd.stored_size < big_plain.len() as u64);

        let seekable = tx
            .write_stream(&doc, "seekable")
            .reader(Cursor::new(&big_plain), Codec::ZstdSeekable)?;
        assert_eq!(seekable.codec, Codec::ZstdSeekable);
        assert_eq!(seekable.plain_size, big_plain.len() as u64);
        assert!(seekable.stored_size < big_plain.len() as u64);

        let max = tx
            .write_stream(&doc, "max")
            .bytes(&max_plain, Codec::ZstdMax)?;
        assert_eq!(max.codec, Codec::ZstdMax);

        let small = tx
            .write_stream(&doc, "small")
            .reader(Cursor::new(&small_plain), Codec::None)?;
        assert_eq!(small.placement, nvlhd::Placement::Small);
        let empty = tx
            .write_stream(&doc, "empty")
            .reader(std::io::empty(), Codec::Zstd)?;
        assert_eq!(empty.plain_size, 0);
        Ok(())
    })
    .unwrap();

    // Full reads into one reused buffer.
    let mut reuse = Vec::new();
    for name in ["raw", "zstd", "seekable"] {
        assert!(c.stream(id("doc"), name).read_into(&mut reuse).unwrap());
        assert_eq!(reuse, big_plain, "{name}");
    }
    assert!(c.stream(id("doc"), "max").read_into(&mut reuse).unwrap());
    assert_eq!(reuse, max_plain);
    assert!(c.stream(id("doc"), "small").read_into(&mut reuse).unwrap());
    assert_eq!(reuse, small_plain);
    assert!(
        !c.stream(id("doc"), "missing")
            .read_into(&mut reuse)
            .unwrap()
    );
    assert!(reuse.is_empty());
    assert!(c.stream(id("doc"), "empty").read_into(&mut reuse).unwrap());
    assert!(reuse.is_empty());

    // Every codec seeks over its plain bytes, forwards and backwards.
    for (name, plain) in [
        ("raw", &big_plain),
        ("zstd", &big_plain),
        ("seekable", &big_plain),
        ("max", &max_plain),
    ] {
        let mut reader = c.stream(id("doc"), name).open().unwrap().unwrap();
        assert_eq!(reader.len(), plain.len() as u64, "{name}");
        let len = plain.len() as u64;
        for (pos, take) in [
            (0_u64, 1000_usize),
            (262_000 % len, 4000), // crosses a 256 KiB frame boundary
            (len - 300_000.min(len - 1), 32_768),
            (len - 1000, 1000),
            (10_000, 2048), // backwards
            (10_000, 2048), // the same place again
        ] {
            reader.seek(SeekFrom::Start(pos)).unwrap();
            let mut buf = vec![0_u8; take];
            reader.read_exact(&mut buf).unwrap();
            assert_eq!(
                buf,
                plain[pos as usize..pos as usize + take],
                "{name} {pos}+{take}"
            );
        }
        reader.seek(SeekFrom::End(-500)).unwrap();
        let mut tail = Vec::new();
        reader.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, plain[plain.len() - 500..], "{name}");
        // Past the end reads nothing; before the start is an error.
        reader.seek(SeekFrom::Start(len + 10)).unwrap();
        assert_eq!(reader.read(&mut [0_u8; 8]).unwrap(), 0, "{name}");
        assert!(reader.seek(SeekFrom::Current(-(len as i64) - 100)).is_err());
    }

    // Stream listings and totals.
    let all = c.streams().object(id("doc")).fetch().unwrap();
    assert_eq!(all.len(), 6);
    let compressed = c.streams().not_codec(Codec::None).totals().unwrap();
    assert_eq!((compressed.streams, compressed.objects), (4, 1));
    let named = c
        .streams()
        .named("zstd")
        .named("max")
        .order(nvlhd::StreamOrder::Position)
        .fetch()
        .unwrap();
    assert_eq!(named.len(), 2);
    // The empty stream keeps the codec it was written with.
    let mut zstd_only = c.streams().codec(Codec::Zstd).fetch().unwrap();
    zstd_only.sort_by(|a, b| a.name.cmp(&b.name));
    let names = zstd_only
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["empty", "zstd"]);
    assert_eq!(zstd_only[0].object, "doc");
    let totals = c.streams().named("raw").totals().unwrap();
    assert_eq!(totals.plain_bytes, big_plain.len() as u64);
    assert_eq!(c.streams().limit(2).fetch().unwrap().len(), 2);

    assert_clean(&c);
    c.close().unwrap();
}

#[test]
fn multi_key_slots_custom_auth_app_id_and_revocation() {
    const APP: AppId = AppId::new("ACME-VAULT-1");
    const OTHER_APP: AppId = AppId::new("OTHER-APP");
    const KEYCHAIN: SlotTag = SlotTag::new("os-keychain");
    const HW: SlotTag = SlotTag::new("fido2-hmac-v1");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys.nvlhd");
    let recovery = RecoveryKey::generate();
    let mut c = Container::options()
        .password("primary-pw")
        .kdf(FAST_KDF)
        .recovery_key(&recovery)
        .app_id(APP)
        .create(&path)
        .unwrap();
    let fp = c.derive_key("vault");
    assert_eq!(c.header().app_id, APP);
    assert_eq!(c.header().slots.len(), 2);
    assert!(c.header().has_recovery_key());
    let primary_slot_id = c.header().slots[0].id;
    let recovery_id = c.header().slots[1].id;

    // A second password, a raw keychain key, and a custom-auth (e.g.
    // FIDO2 hmac-secret) slot with large metadata.
    let pw2_id = c
        .add_key_slot(KeySpec::password_with("backup-pw", FAST_KDF))
        .unwrap();
    let keychain = Kek::random();
    let keychain_id = c.add_key_slot(KeySpec::raw_key(&keychain, KEYCHAIN)).unwrap();
    let hw_meta = [b"cred-id:".as_slice(), &[0xC3; 200]].concat();
    let hw = unlock_fn(HW, |slot| {
        Ok(Some(Kek::derive(slot.metadata, "test hw")))
    });
    let hw_kek = Kek::derive(&hw_meta, "test hw");
    let custom_id = c
        .add_key_slot(KeySpec::custom(&hw_kek, HW, &hw_meta))
        .unwrap();
    assert_eq!(c.header().slots.len(), 5);
    c.close().unwrap();

    // Peek shows the app id and every slot, without secrets.
    let header = Container::peek(&path).unwrap();
    assert_eq!(header.app_id, APP);
    assert!(header.is_protected());
    assert_eq!(header.slots.len(), 5);
    assert!(matches!(header.slots[3].kind, SlotKind::RawKey { tag } if tag == KEYCHAIN));
    let custom: Vec<_> = header.custom_slots(HW).collect();
    assert_eq!(custom.len(), 1);
    assert_eq!((custom[0].id, custom[0].metadata), (custom_id, hw_meta.as_slice()));

    // Another app id is refused before running Argon2id.
    match Container::options()
        .password("primary-pw")
        .app_id(OTHER_APP)
        .open(&path)
    {
        Err(Error::AppIdMismatch { expected, found }) => {
            assert_eq!((expected, found), (OTHER_APP, APP));
        }
        other => panic!("{:?}", other.map(|_| ())),
    }

    // The recovery key, typed back with a different look, unlocks.
    let typed: RecoveryKey = recovery.to_string().to_lowercase().parse().unwrap();
    let c = Container::options()
        .recovery_key(&typed)
        .app_id(APP)
        .open(&path)
        .unwrap();
    assert_eq!(c.derive_key("vault"), fp);
    assert_eq!(c.unlocked_slot(), Some(recovery_id));
    c.close().unwrap();

    // Credentials are tried in order: a wrong password, then the keychain.
    let c = Container::options()
        .password("wrong")
        .raw_key(&keychain, KEYCHAIN)
        .open(&path)
        .unwrap();
    assert_eq!(c.unlocked_slot(), Some(keychain_id));
    c.close().unwrap();

    // Unlock through the custom unlocker offered only custom_id, revoke
    // the other slots by their stable ids, and the last one cannot go.
    let mut c = Container::options()
        .unlock_with(&hw)
        .slot(custom_id)
        .open(&path)
        .unwrap();
    assert_eq!(c.derive_key("vault"), fp);
    for id in [primary_slot_id, pw2_id, recovery_id, keychain_id] {
        c.remove_key_slot(id).unwrap();
    }
    assert!(matches!(
        c.remove_key_slot(recovery_id),
        Err(Error::NotFound(Entity::KeySlot))
    ));
    assert_eq!(c.header().slots.len(), 1);
    assert!(matches!(
        c.remove_key_slot(custom_id),
        Err(Error::Invalid(_))
    ));
    c.close().unwrap();

    // Revoked credentials no longer fit any slot; the custom slot unlocks.
    assert!(matches!(
        Container::options().password("primary-pw").open(&path),
        Err(Error::NoMatchingSlot)
    ));
    assert!(matches!(
        Container::options().recovery_key(&recovery).open(&path),
        Err(Error::NoMatchingSlot)
    ));
    let c = Container::options().unlock_with(&hw).open(&path).unwrap();
    assert_eq!(c.derive_key("vault"), fp);
    c.close().unwrap();
}

#[test]
fn options_refuse_settings_for_the_other_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("modes.nvlhd");
    let hw = unlock_fn(SlotTag::new("x"), |_| Ok(None));
    let refused = |result: nvlhd::Result<Container>| matches!(result, Err(Error::Invalid(_)));
    assert!(refused(Container::options().password("pw").unlock_with(&hw).create(&path)));
    assert!(refused(Container::options().unprotected().read_only().create(&path)));
    assert!(refused(
        Container::options().unprotected().slot(nvlhd::SlotId::new(1).unwrap()).create(&path)
    ));
    assert!(refused(
        Container::options()
            .password("pw")
            .unprotected()
            .create(&path)
    ));
    assert!(!path.exists());
    create(&path).close().unwrap();
    assert!(refused(Container::options().unprotected().open(&path)));
    let kek = Kek::random();
    assert!(refused(
        Container::options()
            .protect(KeySpec::raw_key(&kek, SlotTag::new("k")))
            .open(&path)
    ));
}

#[test]
fn open_or_create_migrates_and_upgrades_kdf() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ooc.nvlhd");
    const STEPS: &[Migration] = &[Migration::new("app table", create_app_table)];
    let options = Container::options()
        .password("pw")
        .kdf(FAST_KDF)
        .migrations(STEPS);
    let c = options.open_or_create(&path).unwrap();
    assert!(c.is_new());
    assert_eq!(c.app_schema_version().unwrap(), 1);
    c.close().unwrap();
    let c = options.open_or_create(&path).unwrap();
    assert!(!c.is_new());
    c.close().unwrap();

    // A renamed step that already ran is caught.
    const RENAMED: &[Migration] = &[Migration::new("renamed", create_app_table)];
    assert!(matches!(
        Container::options().password("pw").migrations(RENAMED).open(&path),
        Err(Error::MigrationMismatch { version: 0, .. })
    ));
    // A read-only open that would need a migration is refused.
    const MORE: &[Migration] = &[
        Migration::new("app table", create_app_table),
        Migration::new("m1", insert_m1),
    ];
    assert!(matches!(
        Container::options().password("pw").read_only().migrations(MORE).open(&path),
        Err(Error::SchemaTooOld { found: 1, required: 2 })
    ));

    // A cheap password slot is rewrapped with the target parameters.
    let target = KdfParams::new(128, 2, 1);
    Container::options()
        .password("pw")
        .upgrade_kdf(target)
        .open(&path)
        .unwrap()
        .close()
        .unwrap();
    assert_eq!(Container::peek(&path).unwrap().password_kdf(), Some(target));
    // And a slot above the ceiling is refused rather than derived.
    assert!(matches!(
        Container::options()
            .password("pw")
            .max_kdf(KdfParams::new(64, 1, 1))
            .open(&path),
        Err(Error::KdfTooExpensive { .. })
    ));

    // Changing one password keeps the slot id and the other slots.
    let recovery = RecoveryKey::generate();
    let mut c = Container::options().password("pw").open(&path).unwrap();
    let id = c.unlocked_slot().unwrap();
    c.add_key_slot(KeySpec::recovery(&recovery)).unwrap();
    c.replace_key_slot(id, KeySpec::password_with("new", FAST_KDF))
        .unwrap();
    c.close().unwrap();
    let c = Container::options().password("new").open(&path).unwrap();
    assert_eq!(c.unlocked_slot(), Some(id));
    assert!(c.header().has_recovery_key());
}

#[test]
fn embedded_single_file_wal_and_network_profile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nas.nvlhd");
    let mut c = Container::options()
        .unprotected()
        .io(IoProfile::Network)
        .wal(WalLocation::Embedded)
        .create(&path)
        .unwrap();

    // The lock file exists while open, and no -wal sidecar does.
    assert!(dir.path().join("nas.nvlhd.lock").exists());
    assert!(!dir.path().join("nas.nvlhd-wal").exists());

    // A second open through the lock file is refused.
    assert!(matches!(
        Container::options()
            .io(IoProfile::Network)
            .open(FileStorage::new(&path).lock(LockStrategy::LockFile)),
        Err(Error::Locked)
    ));

    let payload = bytes(123, 500_000);
    c.write(|tx| {
        for i in 0..30 {
            let o = tx.create_object(
                NewObject::new("image/png")
                    .id(id(&format!("n-{i:02}")))
                    .created_at(Timestamp::from_unix_secs(i as i64)),
            )?;
            tx.write_stream(&o, "img").bytes(&payload, Codec::None)?;
        }
        Ok(())
    })
    .unwrap();
    // Still a single file.
    assert!(!dir.path().join("nas.nvlhd-wal").exists());
    assert_eq!(read(&c, "n-15", "img"), payload);
    assert_clean(&c);
    c.close().unwrap();

    // The lock file goes on close, the superblock is clean, and the
    // embedded log is reclaimed.
    assert!(!dir.path().join("nas.nvlhd.lock").exists());
    assert!(!dir.path().join("nas.nvlhd-wal").exists());
    assert!(Container::peek(&path).unwrap().clean);

    let c = Container::options()
        .io(IoProfile::Network)
        .open(&path)
        .unwrap();
    assert_eq!(c.query().count().unwrap(), 30);
    assert_eq!(read(&c, "n-29", "img"), payload);
    assert_clean(&c);
    c.close().unwrap();
}

#[test]
fn read_only_access_and_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ro.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "a", 10_000);
    drop(c);
    let mut c = Container::options()
        .access(nvlhd::Access::ReadOnly)
        .open(&path)
        .unwrap();
    assert!(!c.is_writable());
    assert!(matches!(c.transaction(), Err(Error::ReadOnly)));
    assert!(matches!(c.mark_complete(), Err(Error::ReadOnly)));
    assert_eq!(read(&c, "a", "image"), bytes(10_000, 10_000));
    drop(c);
    let c = Container::options()
        .access(nvlhd::Access::ReadWriteOrReadOnly)
        .open(&path)
        .unwrap();
    assert!(c.is_writable());
}

#[test]
fn stats_backup_and_prepared_raw_sql() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.nvlhd");
    let backup = dir.path().join("ops.backup.nvlhd");
    let mut c = create(&path);

    c.write(|tx| {
        tx.raw_execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v INTEGER NOT NULL)")?;
        let mut insert = tx.prepare_raw_execute("INSERT INTO kv (k, v) VALUES (?1, ?2)")?;
        for i in 0..20 {
            insert.execute(nvlhd::rusqlite::params![format!("k{i}"), i])?;
        }
        drop(insert);
        // Prepared raw statements still enforce the authorizer.
        assert!(matches!(
            tx.prepare_raw_execute("DELETE FROM nvlhd_objects"),
            Err(Error::Denied(_))
        ));
        // Reads through the transaction see its rows.
        assert_eq!(
            tx.raw_query_first("SELECT COUNT(*) FROM kv", [], |row| row.get::<_, i64>(0))?,
            Some(20)
        );
        for i in 0..20 {
            let o = tx.create_object(
                NewObject::new("blob")
                    .id(id(&format!("o{i}")))
                    .created_at(Timestamp::from_unix_secs(i)),
            )?;
            tx.write_stream(&o, "data")
                .bytes(&bytes(i as u64, 100_000), Codec::None)?;
        }
        Ok(())
    })
    .unwrap();

    // A prepared query, reused.
    let mut query = c
        .prepare_raw_query("SELECT v FROM kv WHERE k = ?1")
        .unwrap();
    assert_eq!(
        query.query(["k7"], |row| row.get::<_, i64>(0)).unwrap(),
        vec![7]
    );
    assert_eq!(
        query
            .query_first(["k19"], |row| row.get::<_, i64>(0))
            .unwrap(),
        Some(19)
    );
    drop(query);
    assert_eq!(
        c.objects([id("o3"), id("nope"), id("o1")])
            .unwrap()
            .into_iter()
            .map(|o| o.id)
            .collect::<Vec<_>>(),
        [ObjectIdBuf::from("o3"), ObjectIdBuf::from("o1")]
    );

    // Delete half and look at stats before and after compaction.
    c.write(|tx| {
        for i in (0..20).step_by(2) {
            tx.delete_object(id(&format!("o{i}")))?;
        }
        Ok(())
    })
    .unwrap();
    let before_stats = c.stats().unwrap();
    assert_eq!(before_stats.objects, 10);
    assert_eq!(before_stats.streams, 10);
    assert!(before_stats.free_pages > 0);
    assert!(before_stats.fragmentation() > 0.2);

    // An online backup while open.
    c.backup().to(&backup).unwrap();
    assert!(Container::peek(&backup).unwrap().clean);

    let b_ro = Container::options().read_only().open(&backup).unwrap();
    assert_eq!(b_ro.stats().unwrap().objects, 10);
    assert_eq!(read(&b_ro, "o1", "data"), bytes(1, 100_000));
    drop(b_ro);

    let b_rw = open(&backup);
    assert_clean(&b_rw);
    b_rw.close().unwrap();

    // Compaction lowers fragmentation.
    c.compact().run().unwrap();
    let after_stats = c.stats().unwrap();
    assert!(after_stats.fragmentation() < before_stats.fragmentation());
    assert_clean(&c);
    c.close().unwrap();
}

#[test]
fn remove_deletes_the_container_and_its_sidecars_but_not_while_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gone.nvlhd");
    let c = create(&path);
    assert!(matches!(Container::remove(&path), Err(Error::Locked)));
    assert!(path.exists());
    drop(c);
    let wal = dir.path().join("gone.nvlhd-wal");
    std::fs::write(&wal, b"stale").unwrap();
    Container::remove(&path).unwrap();
    assert!(!path.exists() && !wal.exists());
    // Nothing left to remove is fine.
    Container::remove(&path).unwrap();
}
