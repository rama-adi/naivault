//! Reads, queries and concurrency through the public API: snapshots,
//! reader pools, `Shared`, commit notifications, typed settings, keyset
//! paging, streaming raw queries and per-transaction durability.

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use nvlhd::prelude::*;
use nvlhd::{
    CheckDepth, Commit, Durability, Error, ErrorKind, Hit, NewObject, ObjectIdBuf, QueryCursor,
    Sort,
};
use rand::{Rng, SeedableRng};

fn create(path: &Path) -> Container {
    Container::options().create(path).unwrap()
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

fn add(c: &mut Container, object: &str, secs: i64, image_len: usize) {
    c.write(|tx| {
        let object = tx.create_object(
            NewObject::new("image/png")
                .id(id(object))
                .created_at(Timestamp::from_unix_secs(secs)),
        )?;
        tx.write_stream(&object, "image")
            .bytes(&bytes(secs as u64, image_len), Codec::None)?;
        Ok(())
    })
    .unwrap();
}

/// `(start_page, page_count)` of each extent of a stream.
fn pages(c: &Container, object: &str, name: &str) -> Vec<(u64, u64)> {
    c.__stream_extents(id(object), name)
        .unwrap()
        .into_iter()
        .map(|(_, start, count)| (start, count))
        .collect()
}

fn overlaps(a: &[(u64, u64)], b: &[(u64, u64)]) -> bool {
    a.iter()
        .any(|&(s1, n1)| b.iter().any(|&(s2, n2)| s1 < s2 + n2 && s2 < s1 + n1))
}

fn assert_clean(c: &impl ReadOps) {
    let report = c.check(CheckDepth::Deep).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

fn ids(hits: &[Hit]) -> Vec<String> {
    hits.iter().map(|hit| hit.id.to_string()).collect()
}

// ---- snapshots ---------------------------------------------------------------

#[test]
fn reader_read_is_one_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("snap.nvlhd"));
    add(&mut c, "a", 1, 1000);
    c.write(|tx| {
        let tag = tx.ensure_tag(("subject", "sky"))?;
        tx.link_tag(id("a"), &tag)?;
        Ok(())
    })
    .unwrap();
    let r = c.reader().unwrap();
    assert!(!r.in_snapshot());
    r.read(|r| {
        assert!(r.in_snapshot());
        let before = r.query().count()?;
        let sky_before = r.query().text("sky").count()?;
        add(&mut c, "b", 2, 1000);
        c.write(|tx| {
            let tag = tx.ensure_tag(("subject", "sky"))?;
            tx.link_tag(id("b"), &tag)?;
            Ok(())
        })?;
        // The commits landed, but this snapshot predates them: counts,
        // pages, lookups and the read cache all agree with each other.
        assert_eq!(r.query().count()?, before);
        assert_eq!(r.query().text("sky").count()?, sky_before);
        assert!(r.object(id("b"))?.is_none());
        assert!(r.cache()?.object_links(id("b")).is_empty());
        // Nested reads continue the same snapshot.
        r.read(|r| {
            assert!(r.object(id("b"))?.is_none());
            Ok(())
        })?;
        Ok(())
    })
    .unwrap();
    assert!(!r.in_snapshot());
    assert_eq!(r.query().count().unwrap(), 2);
    assert_eq!(r.query().text("sky").count().unwrap(), 2);
    assert_eq!(r.cache().unwrap().object_tags(id("b")).count(), 1);
    // An error from the body ends the snapshot too.
    let failed: Result<(), Error> = r.read(|_| Err(Error::Invalid("no")));
    assert!(failed.is_err());
    assert!(!r.in_snapshot());
    drop(r);
    c.close().unwrap();
}

#[test]
fn page_total_agrees_with_hits_while_commits_land() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("page.nvlhd"));
    let r = c.reader().unwrap();
    let reading = std::thread::spawn(move || {
        for _ in 0..300 {
            let page = r.query().page().unwrap();
            assert_eq!(
                page.hits.len(),
                page.total,
                "count and hits from one snapshot"
            );
        }
    });
    for n in 0..300 {
        c.write(|tx| {
            tx.create_object(NewObject::new("x").created_at(Timestamp::from_unix_secs(n)))?;
            Ok(())
        })
        .unwrap();
    }
    reading.join().unwrap();
    c.close().unwrap();
}

#[test]
fn snapshot_keeps_pages_it_can_see() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("pins.nvlhd"));
    add(&mut c, "old", 1, 300_000);
    let old_bytes = bytes(1, 300_000);
    let old_pages = pages(&c, "old", "image");
    let r = c.reader().unwrap();
    r.read(|r| {
        // The writer deletes the object and writes another of the same
        // size, which would take the freed pages if nothing held them.
        c.write(|tx| tx.delete_object(id("old")))?;
        add(&mut c, "new", 2, 300_000);
        assert!(!overlaps(&pages(&c, "new", "image"), &old_pages));
        // The snapshot still sees the deleted object, and its bytes.
        assert_eq!(r.stream(id("old"), "image").read()?.unwrap(), old_bytes);
        Ok(())
    })
    .unwrap();
    // Once the snapshot ended, the pages are free for the next write.
    add(&mut c, "newer", 3, 300_000);
    assert!(overlaps(&pages(&c, "newer", "image"), &old_pages));
    assert!(r.stream(id("old"), "image").read().unwrap().is_none());
    assert_clean(&c);
    drop(r);
    c.close().unwrap();
}

#[test]
fn try_clone_gives_another_thread_its_own_reader() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("clone.nvlhd"));
    add(&mut c, "a", 1, 100);
    let r = c.reader().unwrap();
    let r2 = r.try_clone().unwrap();
    let count = std::thread::spawn(move || r2.query().count().unwrap())
        .join()
        .unwrap();
    assert_eq!(count, 1);
    drop(r);
    c.close().unwrap();
}

// ---- pools and Shared ----------------------------------------------------------

#[test]
fn read_pool_serves_threads_and_closes_with_the_container() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pool.nvlhd");
    let mut c = create(&path);
    for n in 0..5 {
        add(&mut c, &format!("o{n}"), n, 100);
    }
    let pool = c.read_pool(2);
    assert_eq!(pool.max_readers(), 2);
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let pool = pool.clone();
            std::thread::spawn(move || {
                pool.read(|r| {
                    std::thread::sleep(Duration::from_millis(5));
                    r.query().count()
                })
                .unwrap()
            })
        })
        .collect();
    for worker in workers {
        assert_eq!(worker.join().unwrap(), 5);
    }
    assert!(format!("{pool:?}").contains("open: 2"), "{pool:?}");
    // Idle pooled readers close with the container: a clean close.
    c.close().unwrap();
    assert!(Container::peek(&path).unwrap().clean);
    assert!(matches!(
        pool.read(|r| r.query().count()),
        Err(Error::Closed)
    ));
    // The file is free again.
    open(&path).close().unwrap();
}

#[test]
fn closing_while_a_pooled_reader_is_lent_out_is_readers_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lent.nvlhd");
    let c = create(&path);
    let pool = c.read_pool(1);
    let closed = pool.read(move |_| Ok(c.close())).unwrap();
    assert!(matches!(closed, Err(Error::ReadersOpen)));
    let c = open(&path);
    assert_clean(&c);
    c.close().unwrap();
}

#[test]
fn shared_reads_never_wait_on_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared.nvlhd");
    let mut c = create(&path);
    add(&mut c, "a", 1, 100);
    let shared = c.into_shared_with(2);
    let guard = shared.lock().unwrap(); // a long write or maintenance
    let (done, finished) = mpsc::channel();
    let reader = shared.clone();
    std::thread::spawn(move || {
        done.send(reader.read(|r| r.query().count()).unwrap())
            .unwrap();
    });
    assert_eq!(finished.recv_timeout(Duration::from_secs(10)).unwrap(), 1);
    drop(guard);
    shared.close().unwrap();
    assert!(Container::peek(&path).unwrap().clean);
}

#[test]
fn shared_writes_from_threads_and_closes_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("threads.nvlhd");
    let shared = create(&path).into_shared();
    let commits = shared.subscribe();
    let writers: Vec<_> = (0..4)
        .map(|n| {
            let shared = shared.clone();
            std::thread::spawn(move || {
                for k in 0..10 {
                    shared
                        .write(|tx| {
                            let o = tx.create_object("x")?;
                            tx.put_meta(&o, "n", format!("{n}-{k}").as_bytes(), Codec::None)
                        })
                        .unwrap();
                }
            })
        })
        .collect();
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let shared = shared.clone();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    let page = shared.read(|r| r.query().page()).unwrap();
                    assert_eq!(page.hits.len(), page.total);
                }
            })
        })
        .collect();
    for thread in writers.into_iter().chain(readers) {
        thread.join().unwrap();
    }
    assert_eq!(shared.read(|r| r.query().count()).unwrap(), 40);
    assert_eq!(commits.try_iter().count(), 40);
    // `try_write` with an app error rolls back.
    #[derive(Debug)]
    struct AppError;
    impl From<Error> for AppError {
        fn from(_: Error) -> Self {
            Self
        }
    }
    let refused: Result<(), AppError> = shared.try_write(|tx| {
        tx.create_object("x")?;
        Err(AppError)
    });
    assert!(refused.is_err());
    assert_eq!(shared.read(|r| r.query().count()).unwrap(), 40);
    assert_clean(&*shared.lock().unwrap());
    let other = shared.clone();
    // Closing inside a read of the same pool would wait for itself.
    let inside = shared.read(|_| Ok(other.clone().close()));
    assert!(matches!(inside, Ok(Err(Error::Invalid(_)))));
    shared.close().unwrap();
    assert!(matches!(
        other.read(|r| r.query().count()),
        Err(Error::Closed)
    ));
    assert!(matches!(other.write(|_| Ok(())), Err(Error::Closed)));
    assert!(matches!(other.lock(), Err(Error::Closed)));
    assert!(Container::peek(&path).unwrap().clean);
}

#[test]
fn dropping_the_last_shared_closes_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drop.nvlhd");
    let shared = create(&path).into_shared();
    shared.write(|tx| tx.create_object("x").map(drop)).unwrap();
    shared.read(|r| r.query().count()).unwrap(); // leaves a pooled reader open
    let clone = shared.clone();
    drop(shared);
    assert_eq!(clone.read(|r| r.query().count()).unwrap(), 1);
    drop(clone);
    assert!(Container::peek(&path).unwrap().clean);
    open(&path).close().unwrap();
}

// ---- notifications ---------------------------------------------------------------

#[test]
fn subscribers_get_what_each_commit_changed() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("sub.nvlhd"));
    add(&mut c, "a", 1, 100);
    add(&mut c, "b", 2, 100);
    let commits = c.subscribe();
    let next = || commits.try_recv().expect("a commit");

    let col = c
        .write(|tx| {
            tx.create_object(NewObject::new("x").id(id("new")))?;
            tx.write_stream(id("a"), "thumb").bytes(b"t", Codec::None)?;
            tx.put_meta(id("b"), "exif", b"{}", Codec::None)?;
            let tag = tx.ensure_tag(("subject", "sky"))?;
            tx.link_tag(id("b"), &tag)?;
            tx.link_tag(id("new"), &tag)?;
            tx.create_collection("Trips")
        })
        .unwrap();
    let commit = next();
    assert_eq!(commit.created, [ObjectIdBuf::from(id("new"))]);
    assert!(commit.deleted.is_empty());
    assert_eq!(commit.streams, [ObjectIdBuf::from(id("a"))]);
    assert_eq!(commit.meta, [ObjectIdBuf::from(id("b"))]);
    assert_eq!(commit.links, [ObjectIdBuf::from(id("b"))]); // `new` is in `created`
    assert!(commit.tags && commit.collections && !commit.settings && !commit.app_tables);
    assert!(commit.touches(id("new")) && commit.touches(id("a")) && !commit.touches(id("zz")));
    assert_eq!(commit.objects().count(), 3);

    // Created and deleted in one transaction: never existed for anyone.
    c.write(|tx| {
        let o = tx.create_object("x")?;
        tx.delete_object(&o)?;
        tx.delete_object(id("a"))?;
        Ok(())
    })
    .unwrap();
    let commit = next();
    assert!(commit.created.is_empty());
    assert_eq!(commit.deleted, [ObjectIdBuf::from(id("a"))]);

    // Deleting a collection changes its members' links.
    c.write(|tx| tx.add_to_collection(id("b"), &col).map(drop))
        .unwrap();
    assert_eq!(next().links, [ObjectIdBuf::from(id("b"))]);
    c.write(|tx| tx.delete_collection(&col).map(drop)).unwrap();
    let commit = next();
    assert!(commit.collections);
    assert_eq!(commit.links, [ObjectIdBuf::from(id("b"))]);

    // A rolled-back savepoint's changes are not reported.
    c.write(|tx| {
        let _ = tx.savepoint(|tx| {
            tx.put_meta(id("b"), "gone", b"x", Codec::None)?;
            Err::<(), _>(Error::Invalid("undo"))
        });
        tx.raw_execute_batch("CREATE TABLE app_notes (body TEXT)")?;
        tx.set_setting(Setting::<bool>::new("flag"), true)
    })
    .unwrap();
    let commit = next();
    assert!(commit.meta.is_empty());
    assert!(commit.app_tables && commit.settings);

    // Nothing changed (or rolled back): nothing sent.
    c.write(|_| Ok(())).unwrap();
    let _ = c.write(|tx| {
        tx.create_object("x")?;
        Err::<(), _>(Error::Invalid("rollback"))
    });
    assert!(commits.try_recv().is_err());

    // A dropped receiver is pruned; another keeps receiving.
    let second = c.subscribe();
    drop(commits);
    c.write(|tx| tx.create_object("x").map(drop)).unwrap();
    let commit: Commit = second.try_recv().unwrap();
    assert_eq!(commit.created.len(), 1);
    c.close().unwrap();
}

// ---- settings ------------------------------------------------------------------

#[test]
fn typed_settings_roundtrip() {
    const THEME: Setting<String> = Setting::new("theme");
    const COLUMNS: Setting<u32> = Setting::new("columns");
    const BIG: Setting<u64> = Setting::new("big");
    const OFFSET: Setting<i64> = Setting::new("offset");
    const SCALE: Setting<f64> = Setting::new("scale");
    const ON: Setting<bool> = Setting::new("on");
    const SEEN: Setting<Timestamp> = Setting::new("seen");
    const BLOB: Setting<Vec<u8>> = Setting::new("blob");

    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("settings.nvlhd"));
    assert_eq!(c.setting(THEME).unwrap(), None);
    c.write(|tx| {
        tx.set_setting(THEME, "dark")?;
        tx.set_setting(COLUMNS, 6_u32)?;
        tx.set_setting(BIG, u64::MAX)?;
        tx.set_setting(OFFSET, -3)?;
        tx.set_setting(SCALE, 1.5)?;
        tx.set_setting(ON, true)?;
        tx.set_setting(SEEN, Timestamp::from_unix_secs(1_700_000_000))?;
        tx.set_setting(BLOB, &[0_u8, 255][..])?;
        // Keys made at run time work the same.
        let key = format!("plugin.{}.enabled", 7);
        tx.set_setting(Setting::<bool>::new(&key), false)
    })
    .unwrap();
    let r = c.reader().unwrap();
    assert_eq!(r.setting(THEME).unwrap().as_deref(), Some("dark"));
    assert_eq!(r.setting(COLUMNS).unwrap(), Some(6));
    assert_eq!(r.setting(BIG).unwrap(), Some(u64::MAX));
    assert_eq!(r.setting(OFFSET).unwrap(), Some(-3));
    assert_eq!(r.setting(SCALE).unwrap(), Some(1.5));
    assert_eq!(r.setting(ON).unwrap(), Some(true));
    assert_eq!(
        r.setting(SEEN).unwrap(),
        Some(Timestamp::from_unix_secs(1_700_000_000))
    );
    assert_eq!(r.setting(BLOB).unwrap(), Some(vec![0, 255]));
    assert_eq!(
        r.setting(Setting::<bool>::new("plugin.7.enabled")).unwrap(),
        Some(false)
    );
    assert_eq!(
        r.setting(Setting::raw("columns")).unwrap(),
        Some(b"6".to_vec())
    );
    // Integers read as another integer type when they fit.
    assert_eq!(r.setting(Setting::<u64>::new("columns")).unwrap(), Some(6));

    // The wrong type is an error naming the key.
    let wrong = r.setting(Setting::<u32>::new("theme")).unwrap_err();
    assert_eq!(wrong.kind(), ErrorKind::InvalidInput);
    assert!(matches!(&wrong, Error::InvalidSetting { key, .. } if key == "theme"));
    assert!(r.setting(Setting::<u32>::new("offset")).is_err());
    drop(r);

    assert!(c.write(|tx| tx.delete_setting(THEME)).unwrap());
    assert!(!c.write(|tx| tx.delete_setting(THEME)).unwrap());
    assert_eq!(c.setting(THEME).unwrap(), None);
    c.close().unwrap();
}

// ---- keyset paging --------------------------------------------------------------

/// Pages through `query` (a fresh one per page) `limit` at a time.
fn page_all(c: &Container, sort: Sort, text: Option<&str>, limit: usize) -> Vec<String> {
    let mut all = Vec::new();
    let mut cursor: Option<QueryCursor> = None;
    loop {
        let mut query = c.query().sort(sort).limit(limit);
        if let Some(text) = text {
            query = query.text(text);
        }
        if let Some(after) = &cursor {
            query = query.after(after);
        }
        let page = query.page().unwrap();
        assert!(page.hits.len() <= limit);
        all.extend(ids(&page.hits));
        match page.next {
            // Through a string, as a client would hold it.
            Some(next) => cursor = Some(next.to_string().parse().unwrap()),
            None => break,
        }
    }
    all
}

#[test]
fn cursor_paging_covers_every_sort_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("cursor.nvlhd"));
    // Many objects share a creation time: the id breaks ties.
    c.write(|tx| {
        for n in 0..40 {
            let o = tx.create_object(
                NewObject::new("x")
                    .id(ObjectId::new(&format!("o{n:02}")))
                    .created_at(Timestamp::from_unix_secs(n / 4)),
            )?;
            // A tag of its own on each: a text search for "tag" matches
            // more tags than the selective path takes, so it scans.
            let tag = tx.ensure_tag(("t", format!("tag{n}").as_str()))?;
            tx.link_tag(&o, &tag)?;
        }
        Ok(())
    })
    .unwrap();
    for sort in [Sort::Newest, Sort::Oldest] {
        for text in [None, Some("tag"), Some("tag1")] {
            let mut expected = c.query().sort(sort);
            if let Some(text) = text {
                expected = expected.text(text);
            }
            let expected = ids(&expected.fetch().unwrap());
            for limit in [1, 7, 40, 100] {
                assert_eq!(
                    page_all(&c, sort, text, limit),
                    expected,
                    "{sort:?} {text:?} {limit}"
                );
            }
        }
    }
    let newest = ids(&c.query().fetch().unwrap());
    let oldest = ids(&c.query().sort(Sort::Oldest).fetch().unwrap());
    assert_eq!(
        newest.iter().rev().collect::<Vec<_>>(),
        oldest.iter().collect::<Vec<_>>()
    );

    // The total ignores the cursor; `next` is None on the last page.
    let first = c.query().limit(10).page().unwrap();
    assert_eq!(first.total, 40);
    let next = first.next.clone().unwrap();
    assert_eq!(next, first.hits.last().unwrap().cursor());
    let second = c.query().limit(10).after(&next).page().unwrap();
    assert_eq!(second.total, 40);
    assert_eq!(second.hits.len(), 10);
    let rest = c.query().after(&next).page().unwrap();
    assert_eq!(rest.hits.len(), 30);
    assert!(rest.next.is_none());
    assert_eq!(c.query().after(&next).count().unwrap(), 40);
    // Offset still works, after a cursor too.
    let skipped = c.query().after(&next).offset(5).limit(5).fetch().unwrap();
    assert_eq!(ids(&skipped), ids(&second.hits[5..]));

    // Objects added before the cursor do not shift the next page.
    c.write(|tx| {
        tx.create_object(NewObject::new("x").created_at(Timestamp::from_unix_secs(1_000)))?;
        Ok(())
    })
    .unwrap();
    let again = c.query().limit(10).after(&next).fetch().unwrap();
    assert_eq!(ids(&again), ids(&second.hits));

    assert!("nonsense".parse::<QueryCursor>().is_err());
    c.close().unwrap();
}

// ---- raw queries ------------------------------------------------------------------

#[test]
fn raw_query_each_streams_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("raw.nvlhd"));
    c.write(|tx| {
        tx.raw_execute_batch("CREATE TABLE app_n (n INTEGER)")?;
        for n in 0..100 {
            tx.raw_execute("INSERT INTO app_n (n) VALUES (?1)", [n])?;
        }
        Ok(())
    })
    .unwrap();
    let mut seen = Vec::new();
    c.raw_query_each("SELECT n FROM app_n ORDER BY n", [], |row| {
        seen.push(row.get::<_, i64>(0)?);
        Ok(if seen.len() == 10 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        })
    })
    .unwrap();
    assert_eq!(seen, (0..10).collect::<Vec<_>>());
    let mut sum = 0;
    let mut prepared = c
        .prepare_raw_query("SELECT n FROM app_n WHERE n >= ?1")
        .unwrap();
    prepared
        .each([50], |row| {
            sum += row.get::<_, i64>(0)?;
            Ok(ControlFlow::Continue(()))
        })
        .unwrap();
    assert_eq!(sum, (50..100).sum::<i64>());
    drop(prepared);
    // The body's own error comes back.
    let failed = c.raw_query_each("SELECT n FROM app_n", [], |_| Err(Error::Invalid("stop")));
    assert!(matches!(failed, Err(Error::Invalid("stop"))));
    assert!(matches!(
        c.raw_query_each("SELECT * FROM nvlhd_objects", [], |_| Ok(
            ControlFlow::Continue(())
        )),
        Err(Error::Denied(_))
    ));
    c.close().unwrap();
}

// ---- durability ---------------------------------------------------------------------

#[test]
fn deferred_commits_are_visible_and_durable_after_sync() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deferred.nvlhd");
    let mut c = create(&path);
    add(&mut c, "base", 1, 300_000);
    let base_pages = pages(&c, "base", "image");
    let r = c.reader().unwrap();
    c.write(|tx| {
        tx.durability(Durability::Deferred);
        tx.delete_object(id("base"))
    })
    .unwrap();
    assert!(r.object(id("base")).unwrap().is_none()); // visible at once
    drop(r);
    // Until the log is synced, a crash could undo the delete: its pages
    // are not reused.
    add(&mut c, "next", 2, 300_000);
    assert!(!overlaps(&pages(&c, "next", "image"), &base_pages));
    c.sync().unwrap();
    add(&mut c, "after_sync", 3, 300_000);
    assert!(overlaps(&pages(&c, "after_sync", "image"), &base_pages));

    // An immediate commit makes earlier deferred ones durable as well.
    c.write(|tx| {
        tx.durability(Durability::Deferred);
        tx.delete_object(id("next"))
    })
    .unwrap();
    let next_pages = c.__stream_extents(id("after_sync"), "image").unwrap();
    assert!(!next_pages.is_empty());
    c.write(|tx| tx.create_object("x").map(drop)).unwrap();
    add(&mut c, "reuse", 4, 300_000);
    assert_clean(&c);
    c.close().unwrap();

    let c = open(&path);
    assert!(c.object(id("base")).unwrap().is_none());
    assert!(c.object(id("next")).unwrap().is_none());
    assert!(c.object(id("reuse")).unwrap().is_some());
    assert_clean(&c);
    c.close().unwrap();

    let ro = Container::options().read_only().open(&path).unwrap();
    assert!(matches!(ro.sync(), Err(Error::ReadOnly)));
}

const CHILD_ENV: &str = "NVLHD_READS_CRASH_CHILD";

/// Runs the deferred-commit scenario in a child copy of this test binary,
/// which aborts after its commits.
fn crash_child(test: &str, path: &Path) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, path)
        .status()
        .unwrap();
    assert!(!status.success(), "the child should have aborted");
}

#[test]
fn crash_after_deferred_commits_loses_them_at_most() {
    if let Some(path) = std::env::var_os(CHILD_ENV) {
        let mut c = open(&PathBuf::from(path));
        // Deferred: delete the base object, then write over where its
        // pages were if they were reusable, and crash before any sync.
        c.write(|tx| {
            tx.durability(Durability::Deferred);
            tx.delete_object(id("base"))
        })
        .unwrap();
        c.write(|tx| {
            tx.durability(Durability::Deferred);
            let o = tx.create_object(NewObject::new("x").id(id("over")))?;
            tx.write_stream(&o, "image")
                .bytes(&bytes(9, 300_000), Codec::None)?;
            Ok(())
        })
        .unwrap();
        std::process::abort();
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crash.nvlhd");
    let mut c = create(&path);
    add(&mut c, "base", 1, 300_000);
    c.close().unwrap();
    crash_child("crash_after_deferred_commits_loses_them_at_most", &path);

    let c = open(&path);
    assert_clean(&c);
    // Either the deferred commits survived, or they are lost and the base
    // object is intact: never a base object whose pages were overwritten.
    match c.object(id("base")).unwrap() {
        Some(_) => assert_eq!(
            c.stream(id("base"), "image").read().unwrap().unwrap(),
            bytes(1, 300_000)
        ),
        None => assert!(c.object(id("over")).unwrap().is_some()),
    }
    c.close().unwrap();
}

// ---- lookups and debug output --------------------------------------------------------

#[test]
fn find_tag_returns_the_tag() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("tag.nvlhd"));
    let tag = c
        .write(|tx| tx.ensure_tag(("camera", "Fujifilm X-T5")))
        .unwrap();
    let found = c.find_tag("camera", "  FUJIFILM x-t5 ").unwrap().unwrap();
    assert_eq!(found.id, tag);
    assert_eq!(found.text, "Fujifilm X-T5");
    assert_eq!(c.tag(&tag).unwrap(), Some(found));
    assert!(c.find_tag("camera", "nikon").unwrap().is_none());
    c.close().unwrap();
}

#[test]
fn debug_output_shows_handles_not_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("debug.nvlhd");
    let mut c = Container::options()
        .password("hunter2-secret")
        .key(KeySpec::Password {
            password: "hunter2-secret",
            kdf: nvlhd::KdfParams {
                memory_cost_kib: 64,
                time_cost: 1,
                parallelism: 1,
            },
        })
        .create(&path)
        .unwrap();
    add(&mut c, "a", 1, 10);
    let shown = format!("{c:?}");
    assert!(
        shown.contains("debug.nvlhd") && shown.contains("writable: true"),
        "{shown}"
    );
    assert!(!shown.contains("hunter2"));
    let r = c.reader().unwrap();
    assert!(format!("{r:?}").contains("in_snapshot: false"));
    let query = c.query().kind("image/png").limit(3);
    assert!(format!("{query:?}").contains("image/png"));
    assert!(format!("{:?}", c.cache().unwrap()).contains("ReadCache"));
    assert!(format!("{:?}", c.cache().unwrap().object_links(id("a"))).contains("tags"));
    let raw = c.prepare_raw_query("SELECT 1").unwrap();
    assert!(format!("{raw:?}").contains("SELECT 1"));
    drop(raw);
    drop(r);
    let tx = c.transaction().unwrap();
    assert!(format!("{tx:?}").contains("Immediate"));
    drop(tx);
    let shared = c.into_shared();
    assert!(format!("{shared:?}").contains("debug.nvlhd"));
    let seen: HashSet<_> = [format!("{:?}", Setting::<u32>::new("k"))].into();
    assert!(seen.iter().any(|s| s.contains("u32")));
    shared.close().unwrap();
}
