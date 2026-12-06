//! Maintenance through the public API: progress and cancellation of
//! compaction, checks and backups; time-budgeted compaction; atomic and
//! streamed backups; rekeying copies; check reports; space statistics.

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use nvlhd::advanced::PAGE_SIZE;
use nvlhd::prelude::*;
use nvlhd::{
    CheckDepth, Error, ErrorKind, KEY_LEN, KdfParams, Kek, NewObject, ObjectIdBuf, PageOwner, Phase,
    Problem, Progress, RecoveryKey, SlotTag, WalLocation,
};
use rand::{Rng, SeedableRng};

const FAST_KDF: KdfParams = KdfParams {
    memory_cost_kib: 64,
    time_cost: 1,
    parallelism: 1,
};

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

/// An object with a large extent-placed "image" and a small "thumb".
fn add_object(c: &mut Container, object: &str, image_len: usize) {
    c.write(|tx| {
        let object = tx.create_object(NewObject::new("image/png").id(id(object)))?;
        tx.write_stream(&object, "image")
            .bytes(&bytes(image_len as u64, image_len), Codec::None)?;
        tx.write_stream(&object, "thumb")
            .bytes(&bytes(7, 16_000), Codec::None)?;
        Ok(())
    })
    .unwrap();
}

/// An object with one large extent-placed stream only.
fn add_big(c: &mut Container, object: &str, len: usize) {
    c.write(|tx| {
        let object = tx.create_object(NewObject::new("blob").id(id(object)))?;
        tx.write_stream(&object, "data")
            .bytes(&bytes(len as u64, len), Codec::None)?;
        Ok(())
    })
    .unwrap();
}

fn read(c: &impl ReadOps, object: &str, name: &str) -> Vec<u8> {
    c.stream(id(object), name).read().unwrap().unwrap()
}

fn assert_clean(c: &impl ReadOps) {
    let report = c.check(CheckDepth::Deep).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

/// A container with holes: 30 objects, every other one deleted.
fn holey(path: &Path) -> Container {
    let mut c = create(path);
    for index in 0..30 {
        add_object(&mut c, &format!("o{index}"), 100_000 + index * 1000);
    }
    c.write(|tx| {
        for index in (0..30).step_by(2) {
            tx.delete_object(id(&format!("o{index}")))?;
        }
        Ok(())
    })
    .unwrap();
    c
}

fn assert_survivors(c: &impl ReadOps) {
    for index in (1..30).step_by(2) {
        let object = format!("o{index}");
        assert_eq!(
            read(c, &object, "image"),
            bytes(100_000 + index as u64 * 1000, 100_000 + index * 1000)
        );
        assert_eq!(read(c, &object, "thumb"), bytes(7, 16_000));
    }
}

/// Every progress report of a run is consistent: one fixed total, `done`
/// never going down or past it.
fn assert_progress(reports: &[Progress]) {
    assert!(!reports.is_empty());
    let total = reports[0].total;
    let mut done = 0;
    for p in reports {
        assert_eq!(p.total, total, "{reports:?}");
        assert!(p.done >= done && p.done <= total, "{reports:?}");
        assert!((0.0..=1.0).contains(&p.fraction()));
        done = p.done;
    }
}

/// The files in `dir`, but an open container's write-ahead log.
fn files_in(dir: &Path) -> Vec<String> {
    let mut names = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.ends_with("-wal"))
        .collect::<Vec<_>>();
    names.sort();
    names
}

// ---- compaction -------------------------------------------------------------

#[test]
fn compaction_reports_progress_through_its_phases() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = holey(&dir.path().join("p.nvlhd"));
    let mut reports = Vec::new();
    let stats = c
        .compact()
        .progress(|p| {
            reports.push(*p);
            ControlFlow::Continue(())
        })
        .run()
        .unwrap();
    assert!(stats.completed);
    assert!(stats.streams_moved > 0, "{stats:?}");
    assert!(stats.pages_moved > 0, "{stats:?}");
    assert!(stats.file_size < stats.file_size_before, "{stats:?}");
    assert_eq!(
        stats.reclaimed_bytes(),
        stats.file_size_before - stats.file_size
    );
    assert_progress(&reports);
    let last = reports.last().unwrap();
    assert_eq!(last.done, last.total);
    assert_eq!(last.fraction(), 1.0);
    let phases = reports.iter().map(|p| p.phase).collect::<Vec<_>>();
    for phase in [
        Phase::MovingStreams,
        Phase::MovingSegments,
        Phase::MovingIndex,
        Phase::Trimming,
    ] {
        assert!(phases.contains(&phase), "{phase:?} missing from {phases:?}");
    }
    assert_clean(&c);
    assert_survivors(&c);
}

#[test]
fn a_cancelled_compaction_keeps_its_committed_batches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cancel.nvlhd");
    let mut c = holey(&path);
    // Stop after the first batch of stream moves.
    let mut calls = 0;
    let cancelled = c
        .compact()
        .progress(|p| {
            calls += 1;
            if p.phase == Phase::MovingStreams && p.done > 0 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .run();
    let error = cancelled.unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error:?}");
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert!(calls > 0);
    assert_clean(&c);
    assert_survivors(&c);

    // The rest still compacts, and all of it survives a reopen.
    let stats = c.compact().run().unwrap();
    assert!(stats.completed);
    c.close().unwrap();
    let c = open(&path);
    assert_clean(&c);
    assert_survivors(&c);
}

#[test]
fn a_compaction_budget_stops_early_and_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = holey(&dir.path().join("budget.nvlhd"));
    c.trim().unwrap();
    let before = c.stats().unwrap();

    // No time at all: nothing moves, but the run still trims and reports.
    let slice = c.compact().budget(Duration::ZERO).run().unwrap();
    assert!(!slice.completed, "{slice:?}");
    assert_eq!(slice.streams_moved + slice.segments_moved, 0, "{slice:?}");
    assert!(slice.file_size <= slice.file_size_before);
    assert_clean(&c);

    // Slices of idle time get there in the end.
    let mut slices = 0;
    loop {
        slices += 1;
        assert!(slices < 1000, "the budgeted compaction never finished");
        let slice = c.compact().budget(Duration::from_millis(1)).run().unwrap();
        if slice.completed {
            break;
        }
    }
    let after = c.stats().unwrap();
    assert!(after.file_size < before.file_size);
    assert_eq!(
        before.file_size - after.file_size,
        before.reclaimable_bytes()
    );
    assert_clean(&c);
    assert_survivors(&c);
}

#[test]
fn maintenance_that_writes_needs_a_writable_container() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ro.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "a", 100_000);
    drop(c);
    let mut c = Container::options().read_only().open(&path).unwrap();
    assert!(matches!(c.compact().run(), Err(Error::ReadOnly)));
    assert!(matches!(c.trim(), Err(Error::ReadOnly)));
    assert!(matches!(c.repair(), Err(Error::ReadOnly)));
    // Checks, stats and backups only read.
    assert_clean(&c);
    c.stats().unwrap();
    c.backup().to_path(dir.path().join("copy.nvlhd")).unwrap();
}

// ---- stats --------------------------------------------------------------------

#[test]
fn stats_say_what_compaction_and_trim_give_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("stats.nvlhd"));
    for index in 0..6 {
        add_big(&mut c, &format!("b{index}"), 200_000);
    }
    c.compact().run().unwrap();
    let packed = c.stats().unwrap();
    assert_eq!(packed.fragmentation(), 0.0, "{packed:?}");
    assert_eq!(packed.free_pages, 0, "{packed:?}");

    assert_eq!(packed.reclaimable_bytes(), 0, "{packed:?}");

    // A hole in the middle: fragmented, reclaimable by compaction only.
    c.write(|tx| tx.delete_object(id("b2"))).unwrap();
    let holed = c.stats().unwrap();
    assert!(holed.fragmentation() > 0.0, "{holed:?}");
    assert!(holed.trimmable_bytes() <= holed.reclaimable_bytes());
    assert!(holed.tail_free_pages <= holed.free_pages);
    // The definition, spelled out.
    let expected = (holed.free_pages - holed.tail_free_pages) as f64
        / (holed.arena_pages - holed.tail_free_pages) as f64;
    assert_eq!(holed.fragmentation(), expected);

    // A hole at the end: a trim gives back what the stats said.
    c.write(|tx| tx.delete_object(id("b5"))).unwrap();
    let tailed = c.stats().unwrap();
    assert!(tailed.tail_free_pages > 0, "{tailed:?}");
    let trimmed = c.trim().unwrap();
    assert_eq!(
        tailed.file_size - trimmed,
        tailed.trimmable_bytes(),
        "{tailed:?}"
    );

    // Compaction gives back what the stats said, and then nothing more.
    let before = c.stats().unwrap();
    let stats = c.compact().run().unwrap();
    assert_eq!(
        stats.reclaimed_bytes(),
        before.reclaimable_bytes(),
        "{before:?}"
    );
    let after = c.stats().unwrap();
    assert_eq!(after.reclaimable_bytes(), 0, "{after:?}");
    assert!(after.fragmentation() <= holed.fragmentation(), "{after:?}");
    assert_clean(&c);
}

#[test]
fn reclaimable_bytes_predict_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = holey(&dir.path().join("predict.nvlhd"));
    // Grow the index past some streams, so an index extent sits after them.
    c.write(|tx| {
        tx.raw_execute_batch("CREATE TABLE pad (x TEXT)")?;
        for _ in 0..400 {
            tx.raw_execute("INSERT INTO pad VALUES (?1)", ["p".repeat(900)])?;
        }
        Ok(())
    })
    .unwrap();
    for index in 30..40 {
        add_object(&mut c, &format!("o{index}"), 150_000);
    }
    c.write(|tx| {
        for index in (31..40).step_by(3) {
            tx.delete_object(id(&format!("o{index}")))?;
        }
        Ok(())
    })
    .unwrap();
    c.trim().unwrap();
    let before = c.stats().unwrap();
    assert!(before.reclaimable_bytes() > 0, "{before:?}");
    let stats = c.compact().run().unwrap();
    assert_eq!(
        stats.reclaimed_bytes(),
        before.reclaimable_bytes(),
        "{before:?} {stats:?}"
    );
    assert_eq!(c.stats().unwrap().reclaimable_bytes(), 0);
    assert_clean(&c);
}

// ---- check --------------------------------------------------------------------

#[test]
fn a_check_reports_progress_and_can_stop_part_way() {
    let dir = tempfile::tempdir().unwrap();
    let c = holey(&dir.path().join("check.nvlhd"));
    let mut reports = Vec::new();
    let report = c
        .check_with(CheckDepth::Deep)
        .progress(|p| {
            reports.push(*p);
            ControlFlow::Continue(())
        })
        .run()
        .unwrap();
    assert!(report.is_clean() && report.is_complete(), "{report:?}");
    assert_eq!(report.depth, CheckDepth::Deep);
    assert_eq!(report.streams_checked, 30);
    assert_progress(&reports);
    assert_eq!(reports.last().unwrap().fraction(), 1.0);
    assert!(reports.iter().any(|p| p.phase == Phase::ReadingStreams));

    // Stopped part way: a partial report, not an error, never clean.
    let mut streams_read = 0;
    let partial = c
        .check_with(CheckDepth::Deep)
        .progress(|p| {
            if p.phase == Phase::ReadingStreams {
                streams_read += 1;
            }
            if streams_read > 5 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .run()
        .unwrap();
    assert!(!partial.is_complete() && !partial.is_clean());
    assert!(partial.problems.is_empty());
    assert!(partial.streams_checked > 0 && partial.streams_checked < 30);
}

#[test]
fn a_damaged_stream_is_named_and_not_repairable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "a", 100_000);
    add_object(&mut c, "b", 100_000);
    let page = c.__stream_extents(id("a"), "image").unwrap()[0].1 + 1;
    drop(c);
    let mut raw = std::fs::read(&path).unwrap();
    raw[page as usize * PAGE_SIZE + 99] ^= 0x01;
    std::fs::write(&path, &raw).unwrap();

    let c = open(&path);
    let report = c.check(CheckDepth::Deep).unwrap();
    assert!(!report.is_clean());
    assert!(!report.needs_repair(), "{:?}", report.problems);
    assert_eq!(
        report.damaged_streams(),
        [(ObjectIdBuf::from("a"), "image".to_owned())]
    );
    let problem = &report.problems[0];
    assert!(!problem.fixed_by_repair());
    match problem {
        Problem::Unreadable {
            object,
            name,
            error,
        } => {
            assert_eq!((object.as_str(), name.as_str()), ("a", "image"));
            assert_eq!(error.kind(), ErrorKind::Corrupt);
            // The typed error is the source.
            let source = std::error::Error::source(problem).unwrap();
            assert!(source.to_string().contains("authenticate"), "{source}");
        }
        other => panic!("{other:?}"),
    }
    // A quick check does not read streams.
    assert!(c.check(CheckDepth::Quick).unwrap().is_clean());
}

#[test]
fn page_owners_name_what_holds_a_range() {
    let stream = PageOwner::Stream {
        object: ObjectIdBuf::from("a"),
        name: "image".to_owned(),
    };
    assert_eq!(stream.stream(), Some((id("a"), "image")));
    assert!(!stream.is_free() && PageOwner::Free.is_free());
    assert_eq!(stream.to_string(), "stream a/image");
}

const CHILD_ENV: &str = "NVLHD_MAINTENANCE_CRASH_CHILD";

/// In a child copy of this test binary: run a scenario that aborts.
/// Returns false in the parent.
fn run_child_scenario() -> bool {
    let Ok(spec) = std::env::var(CHILD_ENV) else {
        return false;
    };
    let (scenario, path) = spec.split_once('|').unwrap();
    let mut c = open(&PathBuf::from(path));
    match scenario {
        // Streams written, never committed.
        "uncommitted" => {
            let _: nvlhd::Result<()> = c.write(|tx| {
                for index in 0..10 {
                    let o =
                        tx.create_object(NewObject::new("x").id(id(&format!("crash{index}"))))?;
                    tx.write_stream(&o, "image")
                        .bytes(&bytes(index, 300_000), Codec::None)?;
                }
                std::process::abort();
            });
        }
        // A commit still only in the write-ahead log.
        "committed" => {
            add_object(&mut c, "logged", 100_000);
            std::process::abort();
        }
        _ => unreachable!(),
    }
    unreachable!("the child aborts");
}

/// Runs `scenario` in a child copy of the test binary running `test`.
fn crash_child(test: &str, scenario: &str, path: &Path) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, format!("{scenario}|{}", path.display()))
        .status()
        .unwrap();
    assert!(!status.success(), "the child should have aborted");
}

#[test]
fn a_read_only_container_with_a_log_to_replay_is_not_backed_up() {
    if run_child_scenario() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logged.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "base", 100_000);
    drop(c);
    crash_child(
        "a_read_only_container_with_a_log_to_replay_is_not_backed_up",
        "committed",
        &path,
    );

    // Read-only, the commit is visible through the log, but a copy made of
    // the index pages would miss it: refused, and nothing left behind.
    let c = Container::options().read_only().open(&path).unwrap();
    assert!(c.object(id("logged")).unwrap().is_some());
    let dest = dir.path().join("copy.nvlhd");
    assert!(matches!(c.backup().to_path(&dest), Err(Error::ReadOnly)));
    assert!(matches!(
        c.backup().to_writer(std::io::sink()),
        Err(Error::ReadOnly)
    ));
    assert!(!dest.exists());
    drop(c);

    // Writable, the log is checkpointed and the copy has the commit.
    let c = open(&path);
    c.backup().to_path(&dest).unwrap();
    let copy = Container::options().read_only().open(&dest).unwrap();
    assert_eq!(read(&copy, "logged", "image"), bytes(100_000, 100_000));
    assert_clean(&copy);
}

#[test]
fn leaked_pages_are_found_and_repaired() {
    if run_child_scenario() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leak.nvlhd");
    let mut c = create(&path);
    for index in 0..3 {
        add_object(&mut c, &format!("base{index}"), 200_000);
    }
    drop(c);
    crash_child("leaked_pages_are_found_and_repaired", "uncommitted", &path);

    // Read-only, nothing recovers the file: the uncommitted streams' pages
    // are neither free nor in use.
    let c = Container::options().read_only().open(&path).unwrap();
    let report = c.check(CheckDepth::Quick).unwrap();
    assert!(!report.is_clean());
    assert!(report.needs_repair(), "{:?}", report.problems);
    assert!(report.damaged_streams().is_empty());
    let leaked = report
        .problems
        .iter()
        .map(|problem| match problem {
            Problem::Leaked { count, .. } => {
                assert!(problem.fixed_by_repair());
                *count
            }
            other => panic!("{other:?}"),
        })
        .sum::<u64>();
    assert!(leaked * PAGE_SIZE as u64 >= 10 * 300_000, "{leaked} pages");
    drop(c);

    // A writable open recovers them; so does an explicit repair.
    let mut c = open(&path);
    assert_clean(&c);
    c.repair().unwrap();
    assert_clean(&c);
}

// ---- backups ------------------------------------------------------------------

#[test]
fn backups_report_progress_and_match_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let c = holey(&dir.path().join("src.nvlhd"));
    let dest = dir.path().join("copy.nvlhd");
    let mut reports = Vec::new();
    let size = c
        .backup()
        .progress(|p| {
            reports.push(*p);
            ControlFlow::Continue(())
        })
        .to_path(&dest)
        .unwrap();
    assert_eq!(size, std::fs::metadata(&dest).unwrap().len());
    assert_progress(&reports);
    assert!(reports.iter().any(|p| p.phase == Phase::Copying));
    assert!(reports.iter().any(|p| p.phase == Phase::Finishing));
    // No temporary file is left behind.
    assert_eq!(files_in(dir.path()), ["copy.nvlhd", "src.nvlhd"]);
    assert!(Container::peek(&dest).unwrap().clean);

    // Streamed, the copy is the same bytes, but for the first index page:
    // each copy seals it again (with a fresh nonce) to drop the log flag.
    let mut streamed = Vec::new();
    let written = c.backup().to_writer(&mut streamed).unwrap();
    assert_eq!(written, streamed.len() as u64);
    let file = std::fs::read(&dest).unwrap();
    let differing = streamed
        .chunks(PAGE_SIZE)
        .zip(file.chunks(PAGE_SIZE))
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(page, _)| page)
        .collect::<Vec<_>>();
    assert_eq!(streamed.len(), file.len());
    assert!(
        differing.len() <= 1 && differing.iter().all(|page| *page >= 16),
        "{differing:?}"
    );

    let copy = Container::options().read_only().open(&dest).unwrap();
    assert_clean(&copy);
    assert_survivors(&copy);
}

#[test]
fn a_backup_never_overwrites_and_a_cancelled_one_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let c = holey(&dir.path().join("src.nvlhd"));
    let dest = dir.path().join("copy.nvlhd");

    std::fs::write(&dest, b"precious").unwrap();
    let error = c.backup().to_path(&dest).unwrap_err();
    assert!(
        matches!(&error, Error::Io(e) if e.kind() == std::io::ErrorKind::AlreadyExists),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&dest).unwrap(), b"precious");
    std::fs::remove_file(&dest).unwrap();

    // Stopped part way through the copy.
    let mut calls = 0;
    let cancelled = c
        .backup()
        .progress(|_| {
            calls += 1;
            if calls < 2 {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        })
        .to_path(&dest);
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    assert_eq!(files_in(dir.path()), ["src.nvlhd"]);

    // A writer keeps what it got.
    let mut partial = Vec::new();
    let cancelled = c
        .backup()
        .progress(|p| {
            if p.done > 0 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .to_writer(&mut partial);
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    assert!(!partial.is_empty());
}

#[test]
fn a_backup_of_a_container_with_an_embedded_log_is_clean() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("embedded.nvlhd");
    let mut c = Container::options()
        .unprotected()
        .wal(WalLocation::Embedded)
        .create(&path)
        .unwrap();
    for index in 0..4 {
        add_object(&mut c, &format!("o{index}"), 120_000);
    }
    assert!(c.stats().unwrap().wal_pages > 0);

    let dest = dir.path().join("copy.nvlhd");
    c.backup().to_path(&dest).unwrap();
    assert!(Container::peek(&dest).unwrap().clean);
    let copy = Container::options().read_only().open(&dest).unwrap();
    assert_clean(&copy);
    assert_eq!(read(&copy, "o3", "image"), bytes(120_000, 120_000));
    drop(copy);

    // Streamed, the copy cannot be fixed up: it is marked for recovery,
    // which its first writable open runs.
    let streamed = dir.path().join("streamed.nvlhd");
    let mut out = std::fs::File::create_new(&streamed).unwrap();
    c.backup().to_writer(&mut out).unwrap();
    drop(out);
    assert!(!Container::peek(&streamed).unwrap().clean);
    let copy = open(&streamed);
    assert_clean(&copy);
    assert_eq!(read(&copy, "o3", "image"), bytes(120_000, 120_000));

    let rekeyed = dir.path().join("rekeyed.nvlhd");
    c.backup()
        .rekey(&[KeySpec::password_with("new", FAST_KDF)])
        .to_path(&rekeyed)
        .unwrap();
    let copy = Container::options()
        .password("new")
        .read_only()
        .open(&rekeyed)
        .unwrap();
    assert_clean(&copy);
}

// ---- rekeying -------------------------------------------------------------------

const RECOVERY: SlotTag = SlotTag::new("recovery");

fn protected(path: &Path) -> Container {
    let mut c = Container::options()
        .password("old")
        .kdf(FAST_KDF)
        .create(path)
        .unwrap();
    for index in 0..8 {
        add_object(&mut c, &format!("o{index}"), 90_000 + index * 5000);
    }
    c.write(|tx| {
        let o = tx.create_object(NewObject::new("text").id(id("z")))?;
        tx.write_stream(&o, "body")
            .bytes(&b"zstd zstd zstd ".repeat(20_000), Codec::Zstd)?;
        tx.write_stream(&o, "empty").bytes(b"", Codec::None)?;
        tx.raw_execute_batch("CREATE TABLE app_notes (body TEXT)")?;
        tx.raw_execute("INSERT INTO app_notes VALUES (?1)", ["kept"])?;
        Ok(())
    })
    .unwrap();
    // Deleted data leaves free pages that still hold old ciphertext.
    c.write(|tx| {
        tx.delete_object(id("o1"))?;
        tx.delete_object(id("o4"))
    })
    .unwrap();
    c
}

#[test]
fn a_rekeyed_copy_opens_with_the_new_keys_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.nvlhd");
    let c = protected(&path);
    let recovery = Kek::from_bytes([9_u8; KEY_LEN]);
    let dest = dir.path().join("new.nvlhd");
    let mut reports = Vec::new();
    c.backup()
        .progress(|p| {
            reports.push(*p);
            ControlFlow::Continue(())
        })
        .rekey(&[
            KeySpec::password_with("new", FAST_KDF),
            KeySpec::raw_key(&recovery, RECOVERY),
        ])
        .to_path(&dest)
        .unwrap();
    assert_progress(&reports);
    assert_eq!(files_in(dir.path()), ["new.nvlhd", "old.nvlhd"]);

    let header = Container::peek(&dest).unwrap();
    assert!(header.clean);
    assert_eq!(header.slots.len(), 2);
    assert_eq!(header.app_id, c.header().app_id);
    assert!(matches!(
        Container::options().password("old").open(&dest),
        Err(Error::WrongKey)
    ));

    let by_password = Container::options().password("new");
    let by_recovery = Container::options().raw_key(&recovery, RECOVERY);
    for options in [by_password, by_recovery] {
        let copy = options.open(&dest).unwrap();
        assert_clean(&copy);
        assert_ne!(copy.derive_key("x"), c.derive_key("x"));
        for index in [0, 2, 3, 5, 6, 7] {
            let object = format!("o{index}");
            assert_eq!(read(&copy, &object, "image"), read(&c, &object, "image"));
            assert_eq!(read(&copy, &object, "thumb"), bytes(7, 16_000));
        }
        assert!(copy.object(id("o1")).unwrap().is_none());
        assert_eq!(read(&copy, "z", "body"), b"zstd zstd zstd ".repeat(20_000));
        assert!(read(&copy, "z", "empty").is_empty());
        let notes: Vec<String> = copy
            .raw_query("SELECT body FROM app_notes", [], |row| row.get(0))
            .unwrap();
        assert_eq!(notes, ["kept"]);
    }

    // The copy is an ordinary container: it writes, compacts and reopens.
    let mut copy = Container::options().password("new").open(&dest).unwrap();
    add_object(&mut copy, "after", 100_000);
    copy.compact().run().unwrap();
    copy.close().unwrap();
    let copy = Container::options().password("new").open(&dest).unwrap();
    assert_clean(&copy);
    assert_eq!(read(&copy, "after", "image"), bytes(100_000, 100_000));
}

#[test]
fn nothing_sealed_under_the_old_key_survives_a_rekey() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.nvlhd");
    let c = protected(&path);
    let dest = dir.path().join("new.nvlhd");
    c.backup()
        .rekey(&[KeySpec::password_with("new", FAST_KDF)])
        .to_path(&dest)
        .unwrap();
    drop(c);

    let old = std::fs::read(&path).unwrap();
    let new = std::fs::read(&dest).unwrap();
    // Neither a whole page nor a page's GCM trailer (nonce and tag) of the
    // original appears in the copy, other than blank ones.
    let arena = 16 * PAGE_SIZE;
    let pages = |file: &[u8]| -> Vec<Vec<u8>> {
        file[arena.min(file.len())..]
            .chunks(PAGE_SIZE)
            .map(<[u8]>::to_vec)
            .filter(|page| page.iter().any(|byte| *byte != 0))
            .collect()
    };
    let trailers = |file: &[u8]| -> HashSet<Vec<u8>> {
        pages(file)
            .into_iter()
            .map(|page| page[PAGE_SIZE - 32..].to_vec())
            .filter(|trailer| trailer.iter().any(|byte| *byte != 0))
            .collect()
    };
    let old_trailers = trailers(&old);
    assert!(!old_trailers.is_empty());
    assert!(old_trailers.is_disjoint(&trailers(&new)));
    let old_pages = pages(&old).into_iter().collect::<HashSet<_>>();
    assert!(pages(&new).iter().all(|page| !old_pages.contains(page)));
}

#[test]
fn a_rekey_needs_a_key_and_a_free_destination() {
    let dir = tempfile::tempdir().unwrap();
    let c = protected(&dir.path().join("old.nvlhd"));
    let dest = dir.path().join("new.nvlhd");
    assert!(matches!(
        c.backup().rekey(&[]).to_path(&dest),
        Err(Error::Invalid(_))
    ));
    assert!(!dest.exists());

    std::fs::write(&dest, b"precious").unwrap();
    let error = c
        .backup()
        .rekey(&[KeySpec::password_with("new", FAST_KDF)])
        .to_path(&dest)
        .unwrap_err();
    assert!(
        matches!(&error, Error::Io(e) if e.kind() == std::io::ErrorKind::AlreadyExists),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&dest).unwrap(), b"precious");
    std::fs::remove_file(&dest).unwrap();

    let cancelled = c
        .backup()
        .rekey(&[KeySpec::password_with("new", FAST_KDF)])
        .progress(|p| {
            if p.done > 0 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .to_path(&dest);
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    assert_eq!(files_in(dir.path()), ["old.nvlhd"]);
}

#[test]
fn a_rekey_carries_a_damaged_stream_as_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.nvlhd");
    let mut c = create(&path);
    add_object(&mut c, "a", 100_000);
    add_object(&mut c, "b", 100_000);
    let page = c.__stream_extents(id("a"), "image").unwrap()[0].1 + 1;
    drop(c);
    let mut raw = std::fs::read(&path).unwrap();
    raw[page as usize * PAGE_SIZE + 5] ^= 0x80;
    std::fs::write(&path, &raw).unwrap();

    let c = open(&path);
    let dest = dir.path().join("new.nvlhd");
    c.backup()
        .rekey(&[KeySpec::password_with("new", FAST_KDF)])
        .to_path(&dest)
        .unwrap();
    let copy = Container::options().password("new").open(&dest).unwrap();
    let report = copy.check(CheckDepth::Deep).unwrap();
    assert_eq!(
        report.damaged_streams(),
        [(ObjectIdBuf::from("a"), "image".to_owned())],
        "{:?}",
        report.problems
    );
    assert_eq!(read(&copy, "b", "image"), bytes(100_000, 100_000));
    assert_eq!(read(&copy, "a", "thumb"), bytes(7, 16_000));
}

#[test]
fn rekey_replaces_the_file_in_place_and_keeps_working() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.nvlhd");
    let c = protected(&path);
    let before = read(&c, "o3", "image");
    let old_key = c.derive_key("x");
    let recovery = RecoveryKey::generate();

    let mut c = c
        .rekey(&[
            KeySpec::password_with("new", FAST_KDF),
            KeySpec::recovery(&recovery),
        ])
        .unwrap();
    // Still open and writable, with the data and the new key.
    assert_eq!(read(&c, "o3", "image"), before);
    assert_ne!(c.derive_key("x"), old_key);
    add_object(&mut c, "after", 10_000);
    c.close().unwrap();
    // Only the container is left: no copy, no old log.
    assert_eq!(files_in(dir.path()), ["old.nvlhd"]);

    assert!(matches!(
        Container::options().password("old").open(&path),
        Err(Error::WrongKey)
    ));
    let copy = Container::options().recovery_key(&recovery).open(&path).unwrap();
    assert_clean(&copy);
    assert_eq!(read(&copy, "o3", "image"), before);
    assert!(copy.object(id("after")).unwrap().is_some());
    drop(copy);

    // Read-only containers and empty key lists are refused before anything
    // is written.
    let ro = Container::options().password("new").read_only().open(&path).unwrap();
    assert!(matches!(
        ro.rekey(&[KeySpec::password("x")]),
        Err(Error::ReadOnly)
    ));
    let c = Container::options().password("new").open(&path).unwrap();
    assert!(matches!(c.rekey(&[]), Err(Error::Invalid(_))));
    assert_eq!(files_in(dir.path()), ["old.nvlhd"]);
}
