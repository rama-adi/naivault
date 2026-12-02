//! Container behaviour through the public API: the embedded index, streams,
//! allocation, tampering, and crash recovery (child processes that abort
//! mid-transaction stand in for kill -9).

use std::path::{Path, PathBuf};
use std::process::Command;

use nvlhd::{
    Alloc, Codec, Container, CreateOptions, Encoded, Error, KdfParams, NewKey, NewObject,
    OpenOptions, PAGE_SIZE, Sort, Unlock,
};
use rand::{Rng, SeedableRng};

const FAST_KDF: KdfParams = KdfParams {
    memory_cost_kib: 64,
    time_cost: 1,
    parallelism: 1,
};

fn create(path: &Path) -> Container {
    Container::create(path, NewKey::Open, CreateOptions::default()).unwrap()
}

fn open(path: &Path) -> Container {
    Container::open(path, Unlock::Open, OpenOptions::default()).unwrap()
}

fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    (0..len).map(|_| rng.r#gen()).collect()
}

fn add_object(c: &Container, id: &str, image_len: usize) {
    c.write(|tx| {
        tx.create_object(NewObject {
            id: Some(id),
            kind: "image/png",
            created_at: 1,
        })?;
        tx.put_stream(
            id,
            "image",
            &Encoded::raw(bytes(image_len as u64, image_len)),
        )?;
        tx.put_stream(id, "thumb", &Encoded::raw(bytes(7, 16_000)))?;
        Ok(())
    })
    .unwrap();
}

fn assert_clean(c: &Container) {
    let report = c.check(true).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

#[test]
fn index_roundtrip_growth_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v.nvlhd");
    let c = create(&path);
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
        .raw_query("SELECT COUNT(*), MAX(length(body)) FROM notes", [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap();
    assert_eq!(count[0].0, 4000);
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
    let c = Container::create(
        &path,
        NewKey::Password {
            password: "hunter2",
            kdf: FAST_KDF,
        },
        CreateOptions::default(),
    )
    .unwrap();
    let id = c.key_fingerprint(b"id");
    drop(c);
    let header = Container::peek(&path).unwrap();
    assert!(header.password);
    assert!(matches!(
        Container::open(&path, Unlock::Open, OpenOptions::default()),
        Err(Error::MissingPassword)
    ));
    assert!(matches!(
        Container::open(&path, Unlock::Password("nope"), OpenOptions::default()),
        Err(Error::Crypto)
    ));
    let c = Container::open(&path, Unlock::Password("hunter2"), OpenOptions::default()).unwrap();
    assert_eq!(c.key_fingerprint(b"id"), id);
    // Dropping the password keeps the key (and so the id).
    c.set_key(None, FAST_KDF).unwrap();
    drop(c);
    let c = open(&path);
    assert_eq!(c.key_fingerprint(b"id"), id);
    assert!(!c.is_password_protected().unwrap());
}

#[test]
fn second_open_is_refused_until_close() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("l.nvlhd");
    let c = create(&path);
    assert!(matches!(
        Container::open(&path, Unlock::Open, OpenOptions::default()),
        Err(Error::Locked)
    ));
    drop(c);
    drop(open(&path));
}

#[test]
fn streams_roundtrip_ranges_and_codecs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.nvlhd");
    let c = create(&path);
    let big = bytes(1, 3_000_000);
    let text = b"hello hello hello hello hello hello hello hello".repeat(1000);
    c.write(|tx| {
        tx.create_object(NewObject {
            id: Some("a"),
            kind: "image/png",
            created_at: 5,
        })?;
        tx.put_stream("a", "image", &Encoded::raw(big.clone()))?;
        tx.put_stream("a", "text", &Encoded::encode(&text, Codec::Zstd)?)?;
        tx.put_stream("a", "empty", &Encoded::raw(Vec::new()))?;
        tx.put_meta("a", "json", b"{\"prompt\":\"x\"}", Codec::Zstd)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(c.read_stream("a", "image").unwrap(), big);
    assert_eq!(c.read_stream("a", "text").unwrap(), text);
    assert!(c.read_stream("a", "empty").unwrap().is_empty());
    assert_eq!(
        c.stream_info("a", "text").unwrap().unwrap().codec,
        Codec::Zstd
    );
    assert_eq!(c.meta("a", "json").unwrap().unwrap(), b"{\"prompt\":\"x\"}");
    for (offset, len) in [(0, 10), (4063, 3), (100_000, 50_000), (2_999_990, 100)] {
        let got = c.read_stream_range("a", "image", offset, len).unwrap();
        let end = (offset + len).min(big.len() as u64) as usize;
        assert_eq!(got, big[offset as usize..end]);
    }
    // Incompressible data stays uncompressed.
    let noise = Encoded::encode(&bytes(3, 10_000), Codec::ZstdMax).unwrap();
    assert_eq!(noise.codec(), Codec::None);
    assert_clean(&c);
}

#[test]
fn tampered_or_swapped_pages_fail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.nvlhd");
    let c = create(&path);
    add_object(&c, "a", 100_000);
    add_object(&c, "b", 100_000);
    let a = c.stream_extents("a", "image").unwrap()[0];
    let b = c.stream_extents("b", "image").unwrap()[0];
    drop(c);

    let original = std::fs::read(&path).unwrap();
    let page = |n: u64| (n as usize) * PAGE_SIZE..(n as usize + 1) * PAGE_SIZE;

    // A flipped bit.
    let mut flipped = original.clone();
    flipped[page(a.start_page + 1).start + 17] ^= 0x40;
    std::fs::write(&path, &flipped).unwrap();
    let c = open(&path);
    assert!(c.read_stream("a", "image").is_err());
    assert!(c.read_stream("b", "image").is_ok());
    drop(c);

    // Two valid pages swapped.
    let mut swapped = original.clone();
    let (pa, pb) = (page(a.start_page), page(b.start_page));
    let first = original[pa.clone()].to_vec();
    swapped[pa].copy_from_slice(&original[pb.clone()]);
    swapped[pb].copy_from_slice(&first);
    std::fs::write(&path, &swapped).unwrap();
    let c = open(&path);
    assert!(c.read_stream("a", "image").is_err());
    assert!(c.read_stream("b", "image").is_err());
    drop(c);

    // A superblock edited without the key is refused.
    std::fs::write(&path, &original).unwrap();
    let mut edited = std::fs::read(&path).unwrap();
    let header = Container::peek(&path).unwrap();
    assert!(!header.password);
    // Flip the clean flag in both slots and fix up nothing else: the crc
    // catches it before unlock.
    edited[60] ^= 1;
    edited[PAGE_SIZE + 60] ^= 1;
    std::fs::write(&path, &edited).unwrap();
    assert!(Container::open(&path, Unlock::Open, OpenOptions::default()).is_err());
}

#[test]
fn allocator_never_overlaps_and_reuses_space() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.nvlhd");
    let c = create(&path);
    let mut rng = rand::rngs::StdRng::seed_from_u64(42);
    let mut live: Vec<String> = Vec::new();
    let mut expected = std::collections::HashMap::new();
    for round in 0..300 {
        let delete = !live.is_empty() && rng.gen_bool(0.4);
        if delete {
            let id = live.swap_remove(rng.gen_range(0..live.len()));
            c.write(|tx| tx.delete_object(&id).map(|_| ())).unwrap();
            expected.remove(&id);
        } else {
            let id = format!("o{round}");
            let image = bytes(round, rng.gen_range(1..400_000));
            let thumb = bytes(round + 10_000, rng.gen_range(1..60_000));
            c.write(|tx| {
                tx.create_object(NewObject {
                    id: Some(&id),
                    kind: "x",
                    created_at: round as i64,
                })?;
                tx.put_stream(&id, "image", &Encoded::raw(image.clone()))?;
                tx.put_stream(&id, "thumb", &Encoded::raw(thumb.clone()))?;
                // Rewrite in the same transaction: the first copy's pages
                // must not be handed out again before commit.
                tx.put_stream(&id, "thumb", &Encoded::raw(thumb.clone()))?;
                Ok(())
            })
            .unwrap();
            expected.insert(id.clone(), (image, thumb));
            live.push(id);
        }
    }
    assert_clean(&c);
    for (id, (image, thumb)) in &expected {
        assert_eq!(&c.read_stream(id, "image").unwrap(), image);
        assert_eq!(&c.read_stream(id, "thumb").unwrap(), thumb);
    }
    let size_before = c.file_size().unwrap();
    // Freed space is reused: churn the same amount again without growth.
    for id in live.clone() {
        let (image, thumb) = expected[&id].clone();
        c.write(|tx| {
            tx.put_stream(&id, "image", &Encoded::raw(image.clone()))?;
            tx.put_stream(&id, "thumb", &Encoded::raw(thumb.clone()))?;
            Ok(())
        })
        .unwrap();
    }
    assert_clean(&c);
    assert!(c.file_size().unwrap() <= size_before + 8 * 1024 * 1024);
    // Deleting everything leaves only free space, which close trims.
    for id in &live {
        c.write(|tx| tx.delete_object(id).map(|_| ())).unwrap();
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
    let c = create(&path);
    add_object(&c, "keep", 50_000);
    let size = c.file_size().unwrap();
    let result: nvlhd::Result<()> = c.write(|tx| {
        tx.create_object(NewObject {
            id: Some("gone"),
            kind: "x",
            created_at: 1,
        })?;
        tx.put_stream("gone", "image", &Encoded::raw(bytes(9, 900_000)))?;
        tx.delete_object("keep")?;
        Err(Error::Invalid("abort"))
    });
    assert!(result.is_err());
    assert!(c.object("gone").unwrap().is_none());
    assert!(c.read_stream("keep", "image").is_ok());
    assert_clean(&c);
    drop(c);
    let c = open(&path);
    assert_clean(&c);
    // The superblock area, the first index extent and one small-object
    // segment (whose tail the old file had not reached yet).
    let _ = size;
    assert!(c.file_size().unwrap() <= (16 + 256 + 256) * PAGE_SIZE as u64);
}

#[test]
fn tags_collections_and_queries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("q.nvlhd");
    let c = create(&path);
    let (fav, other) = c
        .write(|tx| {
            let fav = tx.create_collection("Favorites")?;
            let other = tx.create_collection("Other")?;
            for (index, id) in ["a", "b", "c", "d"].iter().enumerate() {
                tx.create_object(NewObject {
                    id: Some(id),
                    kind: "image/png",
                    created_at: 100 + index as i64,
                })?;
            }
            let blue = tx.tag("generic", "Blue Hair")?;
            assert_eq!(tx.tag("generic", "blue hair")?, blue);
            let girl = tx.tag("generic", "1girl")?;
            let chara = tx.tag("chara", "blue eyes")?;
            tx.link_tag("a", &blue, None)?;
            tx.link_tag("a", &girl, None)?;
            tx.link_tag("b", &girl, None)?;
            tx.link_tag("c", &chara, Some(0))?;
            tx.add_to_collection("a", &fav)?;
            tx.add_to_collection("b", &fav)?;
            tx.add_to_collection("b", &other)?;
            Ok((fav, other))
        })
        .unwrap();

    let ids = |page: nvlhd::QueryPage| page.rows.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
    assert_eq!(ids(c.query().page(0, 10).unwrap()), ["d", "c", "b", "a"]);
    assert_eq!(
        ids(c.query().sort(Sort::Oldest).page(1, 2).unwrap()),
        ["b", "c"]
    );
    assert_eq!(
        ids(c.query().in_no_collection().page(0, 10).unwrap()),
        ["d", "c"]
    );
    assert_eq!(
        ids(c.query().in_any_collection().page(0, 10).unwrap()),
        ["b", "a"]
    );
    assert_eq!(
        ids(c
            .query()
            .collections_all(&[fav.clone(), other.clone()])
            .page(0, 10)
            .unwrap()),
        ["b"]
    );
    assert_eq!(
        ids(c
            .query()
            .collections_any(std::slice::from_ref(&other))
            .page(0, 10)
            .unwrap()),
        ["b"]
    );
    assert_eq!(
        ids(c.query().tag("generic", "1GIRL").page(0, 10).unwrap()),
        ["b", "a"]
    );
    assert_eq!(ids(c.query().text("blue").page(0, 10).unwrap()), ["c", "a"]);
    assert_eq!(
        ids(c.query().text("favor").page(0, 10).unwrap()),
        ["b", "a"]
    );
    assert_eq!(c.query().text("blue").page(0, 1).unwrap().total, 2);
    assert_eq!(
        ids(c.query().created_after(102).page(0, 10).unwrap()),
        ["d", "c"]
    );

    c.with_cache(|cache| {
        let tags = cache
            .object_tags("a")
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>();
        // Namespace ASC, then newest first.
        assert_eq!(tags, ["1girl", "Blue Hair"]);
        assert_eq!(cache.object_collections("b").count(), 2);
        Ok(())
    })
    .unwrap();

    // Writes patch the cache.
    c.write(|tx| {
        tx.remove_from_collection("a", &fav)?;
        let tags = tx.delete_object("b")?.unwrap();
        for tag in tags {
            tx.delete_tag_if_unlinked(&tag)?;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        ids(c.query().text("favor").page(0, 10).unwrap()),
        Vec::<String>::new()
    );
    let collections = c.collections().unwrap();
    assert_eq!(collections.len(), 2);
    assert!(collections.iter().all(|col| col.object_count == 0));
    assert!(c.find_tag("generic", "1girl").unwrap().is_some());
    c.write(|tx| tx.delete_collection(&fav).map(|_| ()))
        .unwrap();
    assert_eq!(c.collections().unwrap().len(), 1);
}

#[test]
fn linking_a_tag_twice_stores_one_link() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("links.nvlhd");
    let c = create(&path);
    c.write(|tx| {
        tx.create_object(NewObject {
            id: Some("a"),
            kind: "image/png",
            created_at: 1,
        })?;
        // A caption that repeats a token, or two tokens that normalize alike.
        let tag = tx.tag("generic", "blue hair")?;
        assert_eq!(tx.tag("generic", " Blue Hair ")?, tag);
        for qualifier in [None, None, Some(1), Some(1), None] {
            tx.link_tag("a", &tag, qualifier)?;
        }
        Ok(())
    })
    .unwrap();
    let mut links = c.object_tag_ids("a").unwrap();
    links.sort();
    assert_eq!(links.len(), 2, "{links:?}");
    assert_eq!(links[0].1, None);
    assert_eq!(links[1].1, Some(1));
    assert_clean(&c);
    c.repair().unwrap();
    assert_eq!(c.object_tag_ids("a").unwrap().len(), 2);
}

#[test]
fn raw_sql_cannot_touch_container_tables() {
    let dir = tempfile::tempdir().unwrap();
    let c = create(&dir.path().join("raw.nvlhd"));
    c.write(|tx| {
        tx.raw_execute_batch(
            "CREATE TABLE app (id TEXT PRIMARY KEY, v INTEGER);
             INSERT INTO app VALUES ('x', 1);",
        )
    })
    .unwrap();
    for sql in [
        "DELETE FROM nvlhd_free",
        "INSERT INTO nvlhd_objects VALUES ('x', 'y', 1)",
        "UPDATE nvlhd_tags SET text = 'x'",
        "DROP TABLE nvlhd_streams",
        "CREATE INDEX nvlhd_x ON app(v)",
        "CREATE TRIGGER t AFTER INSERT ON nvlhd_objects BEGIN SELECT 1; END",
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
    let rows = c
        .raw_query("SELECT COUNT(*) FROM nvlhd_objects", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();
    assert_eq!(rows, [0]);
    c.migrate_app(2, |tx, from| {
        tx.raw_execute(&format!("INSERT INTO app VALUES ('m{from}', {from})"), [])
            .map(|_| ())
    })
    .unwrap();
    assert_eq!(c.app_schema_version().unwrap(), 2);
    assert_clean(&c);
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
    let c = open(&path);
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
            c.debug_pragma("cache_size", 8).unwrap();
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
                    let id = format!("crash{index}");
                    tx.create_object(NewObject {
                        id: Some(&id),
                        kind: "x",
                        created_at: 1,
                    })?;
                    tx.put_stream(&id, "image", &Encoded::raw(bytes(index, 300_000)))?;
                }
                tx.delete_object("base0")?;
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
    let c = create(&path);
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
    let c = Container::open(
        &path,
        Unlock::Open,
        OpenOptions {
            read_only: true,
            ..Default::default()
        },
    )
    .unwrap();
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
    let c = create(&path);
    for index in 0..5 {
        add_object(&c, &format!("base{index}"), 200_000);
    }
    let size = c.file_size().unwrap();
    drop(c);
    crash_child("crash_mid_stream_writes_reclaims_pages", "streams", &path);
    assert!(std::fs::metadata(&path).unwrap().len() > size + 4_000_000);

    let c = open(&path);
    assert!(c.object("crash0").unwrap().is_none());
    assert!(c.read_stream("base0", "image").is_ok());
    assert_eq!(c.object_count().unwrap(), 5);
    assert_clean(&c);
    assert!(
        c.file_size().unwrap() <= size,
        "{} > {size}",
        c.file_size().unwrap()
    );
    // The reclaimed space is usable.
    add_object(&c, "after", 200_000);
    assert_clean(&c);
}

#[test]
fn incomplete_containers_need_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("i.nvlhd");
    let c = Container::create(
        &path,
        NewKey::Open,
        CreateOptions {
            incomplete: true,
            ..CreateOptions::default()
        },
    )
    .unwrap();
    drop(c);
    assert!(Container::peek(&path).unwrap().incomplete);
    assert!(matches!(
        Container::open(&path, Unlock::Open, OpenOptions::default()),
        Err(Error::Incomplete)
    ));
    let c = Container::open(
        &path,
        Unlock::Open,
        OpenOptions {
            allow_incomplete: true,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    c.set_incomplete(false).unwrap();
    drop(c);
    drop(open(&path));
}

#[test]
fn relocation_slides_streams_down() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.nvlhd");
    let c = create(&path);
    for index in 0..6 {
        add_object(&c, &format!("o{index}"), 300_000);
    }
    let last = c.stream_extents("o5", "image").unwrap()[0].start_page;
    c.write(|tx| {
        tx.delete_object("o0")?;
        tx.delete_object("o1")?;
        Ok(())
    })
    .unwrap();
    let image = c.read_stream("o5", "image").unwrap();
    assert!(c.write(|tx| tx.relocate_stream("o5", "image")).unwrap());
    let moved = c.stream_extents("o5", "image").unwrap();
    assert!(moved[0].start_page < last);
    assert_eq!(c.read_stream("o5", "image").unwrap(), image);
    assert_clean(&c);
    let _ = Alloc::BestFit;
}

#[test]
fn compaction_shrinks_the_file_and_keeps_every_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.nvlhd");
    let c = create(&path);
    // Enough index rows to need a second index extent later in the file.
    c.write(|tx| {
        tx.raw_execute_batch("CREATE TABLE pad (body TEXT)")?;
        Ok(())
    })
    .unwrap();
    for index in 0..40 {
        add_object(&c, &format!("o{index}"), 150_000 + index * 1000);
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
        c.write(|tx| tx.delete_object(&format!("o{index}")).map(|_| ()))
            .unwrap();
    }
    let before = c.file_size().unwrap();
    let mut calls = 0;
    let stats = c.compact(|_| calls += 1).unwrap();
    assert!(calls > 0);
    assert!(stats.streams_moved > 0, "{stats:?}");
    assert!(stats.file_size < before, "{stats:?} vs {before}");
    assert_clean(&c);
    for index in (1..40).step_by(2) {
        let id = format!("o{index}");
        assert_eq!(
            c.read_stream(&id, "image").unwrap(),
            bytes(150_000 + index * 1000, 150_000 + index as usize * 1000)
        );
        assert_eq!(c.read_stream(&id, "thumb").unwrap(), bytes(7, 16_000));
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
    let c = create(&dir.path().join("r.nvlhd"));
    let big = bytes(11, 900_000);
    let text = b"the quick brown fox ".repeat(20_000);
    c.write(|tx| {
        tx.create_object(NewObject {
            id: Some("a"),
            kind: "x",
            created_at: 1,
        })?;
        tx.put_stream("a", "big", &Encoded::raw(big.clone()))?;
        tx.put_stream("a", "text", &Encoded::encode(&text, Codec::Zstd)?)?;
        Ok(())
    })
    .unwrap();

    let mut reader = c.open_stream("a", "big").unwrap();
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

    let mut decoded = Vec::new();
    c.open_stream("a", "text")
        .unwrap()
        .decoded()
        .unwrap()
        .read_to_end(&mut decoded)
        .unwrap();
    assert_eq!(decoded, text);

    // Delete the stream under an open reader, then write enough to reuse
    // every free page: the reader still reads what it opened.
    reader.seek(SeekFrom::Start(0)).unwrap();
    let pinned = c.stream_extents("a", "big").unwrap();
    c.write(|tx| tx.delete_stream("a", "big").map(|_| ()))
        .unwrap();
    c.write(|tx| tx.put_stream("a", "other", &Encoded::raw(bytes(12, 900_000))))
        .unwrap();
    let other = c.stream_extents("a", "other").unwrap();
    for (o, p) in other
        .iter()
        .flat_map(|o| pinned.iter().map(move |p| (o, p)))
    {
        assert!(
            o.start_page + o.page_count <= p.start_page
                || p.start_page + p.page_count <= o.start_page,
            "a pinned page was reallocated"
        );
    }
    let mut again = Vec::new();
    reader.read_to_end(&mut again).unwrap();
    assert_eq!(again, big);
    drop(reader);
    // Unpinned, the space is reused.
    c.write(|tx| tx.put_stream("a", "third", &Encoded::raw(bytes(13, 800_000))))
        .unwrap();
    let third = c.stream_extents("a", "third").unwrap();
    assert!(third[0].start_page < other[0].start_page);
    assert_clean(&c);
}

#[test]
fn repair_rebuilds_lost_free_space() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fix.nvlhd");
    let c = create(&path);
    for index in 0..4 {
        add_object(&c, &format!("o{index}"), 200_000);
    }
    c.write(|tx| tx.delete_object("o1").map(|_| ())).unwrap();
    c.write(|tx| tx.raw_execute_batch("CREATE TABLE junk (x)"))
        .unwrap();
    let before = c.file_size().unwrap();
    c.repair().unwrap();
    assert_clean(&c);
    assert!(c.file_size().unwrap() <= before);
    add_object(&c, "after", 200_000);
    assert!(c.file_size().unwrap() <= before);
    assert_clean(&c);
}

#[test]
fn compaction_moves_index_extents_with_unwritten_pages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index-move.nvlhd");
    let c = create(&path);
    // A large stream right after the first index extent...
    add_object(&c, "big", 3 << 20);
    // ...then grow the index past it, so its next extent lands after the
    // stream with spare (never written) pages at its end.
    c.migrate_app(1, |tx, _| {
        tx.raw_execute_batch("CREATE TABLE app_blobs (id INTEGER PRIMARY KEY, data BLOB NOT NULL)")
    })
    .unwrap();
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
    c.write(|tx| tx.delete_object("big").map(|_| ())).unwrap();

    let stats = c.compact(|_| {}).unwrap();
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
    let c = create(&path);
    // Leave two holes, then fill them (and the arena end) with one stream,
    // big enough that full reads split it across threads.
    for n in 0..5 {
        add_object(&c, &format!("x{n}"), 3_000_000);
    }
    c.write(|tx| {
        tx.delete_object("x1")?;
        tx.delete_object("x3")?;
        Ok(())
    })
    .unwrap();
    let data = bytes(9, 10_000_000);
    c.write(|tx| {
        tx.create_object(NewObject {
            id: Some("s"),
            kind: "blob",
            created_at: 1,
        })?;
        tx.put_stream_with(
            "s",
            "data",
            &Encoded::raw(data.clone()),
            Alloc::LowestBelow(u64::MAX),
        )
    })
    .unwrap();
    let extents = c.stream_extents("s", "data").unwrap();
    assert!(extents.len() >= 3, "{extents:?}");

    assert_eq!(c.read_stream("s", "data").unwrap(), data);
    let payload = nvlhd::PAYLOAD_LEN as u64;
    let mut offsets = vec![0, 1, payload - 1, payload, 9_999_999];
    for extent in &extents[1..] {
        let boundary = extent.logical_page * payload;
        offsets.extend([boundary - 7, boundary - 1, boundary, boundary + 1]);
    }
    let mut reader = c.open_stream("s", "data").unwrap();
    for &offset in &offsets {
        for len in [1_u64, 9, payload, 3 * payload + 5, 1_000_000] {
            let end = (offset + len).min(data.len() as u64) as usize;
            let want = &data[offset as usize..end];
            assert_eq!(
                c.read_stream_range("s", "data", offset, len).unwrap(),
                want,
                "range {offset}+{len}"
            );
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
    use std::os::unix::fs::FileExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback.nvlhd");
    let c = create(&path);
    let put = |seed: u64| {
        c.write(|tx| {
            if c.object("a")?.is_none() {
                tx.create_object(NewObject {
                    id: Some("a"),
                    kind: "k",
                    created_at: 1,
                })?;
            }
            tx.put_stream("a", "s", &Encoded::raw(bytes(seed, 10_000)))
        })
        .unwrap();
        c.stream_extents("a", "s").unwrap()[0]
    };
    let first = put(1);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let mut old = vec![0_u8; PAGE_SIZE];
    file.read_exact_at(&mut old, first.start_page * PAGE_SIZE as u64)
        .unwrap();
    c.write(|tx| tx.delete_stream("a", "s").map(drop)).unwrap();
    let second = put(2);
    // The freed slot is reused, so the old page sits at the same number.
    assert_eq!(second.start_page, first.start_page);
    file.write_all_at(&old, first.start_page * PAGE_SIZE as u64)
        .unwrap();
    assert!(matches!(c.read_stream("a", "s"), Err(Error::Corrupt(_))));
    // Range reads authenticate pages only, as documented.
    assert_eq!(
        c.read_stream_range("a", "s", 0, 100).unwrap(),
        bytes(1, 10_000)[..100]
    );
    assert!(!c.check(true).unwrap().is_clean());
}
