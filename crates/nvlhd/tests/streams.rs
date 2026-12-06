//! Streams through the public API: the push-style writer, expectations and
//! content hashes, attributes, range and positional reads, verification,
//! and listings.

use std::io::{BufRead, Cursor, Read, Seek, SeekFrom, Write};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;

use nvlhd::advanced::PAGE_SIZE;
use nvlhd::prelude::*;
use nvlhd::{
    CheckDepth, Entity, Error, ErrorKind, Expect, NewObject, Placement, StreamCursor, StreamInfo,
    StreamOrder, content_digest,
};
use rand::{Rng, SeedableRng};

const CODECS: [Codec; 4] = [
    Codec::None,
    Codec::Zstd,
    Codec::ZstdMax,
    Codec::ZstdSeekable,
];

fn create(path: &Path) -> Container {
    Container::options().unprotected().create(path).unwrap()
}

fn id(id: &str) -> &ObjectId {
    ObjectId::new(id)
}

fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    (0..len).map(|_| rng.r#gen()).collect()
}

/// Bytes that compress: random words from a small alphabet.
fn text(seed: u64, len: usize) -> Vec<u8> {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    (0..len)
        .map(|_| b"abcdefgh \n"[rng.gen_range(0..10)])
        .collect()
}

fn object(c: &mut Container, name: &str) {
    c.write(|tx| {
        tx.create_object(NewObject::new("x").id(id(name)))?;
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

/// Free pages a repair would find that the free lists do not have.
fn leaked_pages(c: &mut Container) -> u64 {
    let before = c.stats().unwrap();
    c.repair().unwrap();
    let after = c.stats().unwrap();
    (after.free_pages + after.small_free_pages + (before.arena_pages - after.arena_pages))
        .saturating_sub(before.free_pages + before.small_free_pages)
}

/// Writes `plain` through a [`nvlhd::StreamWriter`] in uneven pieces.
fn write_in_pieces(
    c: &mut Container,
    object: &str,
    name: &str,
    plain: &[u8],
    codec: Codec,
) -> StreamInfo {
    c.write(|tx| {
        let mut writer = tx.write_stream(id(object), name).writer(codec)?;
        let mut rest = plain;
        let mut piece = 1;
        while !rest.is_empty() {
            let take = piece.min(rest.len());
            writer.write_all(&rest[..take])?;
            rest = &rest[take..];
            piece = piece * 3 + 7;
        }
        assert_eq!(writer.plain_size(), plain.len() as u64);
        writer.finish()
    })
    .unwrap()
}

#[test]
fn writer_round_trips_every_codec_and_size() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("w.nvlhd"));
    object(&mut c, "a");
    for len in [0, 1, 5_000, 70_000, 1_300_000, 3_000_000] {
        let plain = text(len as u64, len);
        let hash = content_digest(&plain);
        for codec in CODECS {
            let name = format!("{codec:?}-{len}");
            let info = write_in_pieces(&mut c, "a", &name, &plain, codec);
            assert_eq!(info.codec, codec, "{name}");
            assert_eq!(info.plain_size, len as u64, "{name}");
            // The same content has the same hash whatever the codec.
            assert_eq!(info.content_hash, Some(hash), "{name}");
            assert_eq!(c.stream(id("a"), &name).info().unwrap(), Some(info.clone()));
            assert_eq!(read(&c, "a", &name), plain, "{name}");
            let mut reader = c.stream(id("a"), &name).open().unwrap().unwrap();
            let mut back = Vec::new();
            reader.read_to_end(&mut back).unwrap();
            assert_eq!(back, plain, "{name}");
            assert!(reader.is_verified(), "{name}");
            c.stream(id("a"), &name).verify().unwrap();
            if codec != Codec::None && len >= 70_000 {
                assert!(info.stored_size < info.plain_size, "{name}");
            }
            if (1..10_000).contains(&len) {
                assert_eq!(info.placement, Placement::Small, "{name}");
            }
        }
    }
    assert_clean(&c);
    assert_eq!(leaked_pages(&mut c), 0);
}

#[test]
fn all_write_paths_agree() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("paths.nvlhd"));
    object(&mut c, "a");
    let plain = text(9, 600_000);
    for codec in CODECS {
        let infos = c
            .write(|tx| {
                let from_bytes = tx.write_stream(id("a"), "bytes").bytes(&plain, codec)?;
                let from_reader = tx
                    .write_stream(id("a"), "reader")
                    .reader(Cursor::new(&plain), codec)?;
                let encoded = Encoded::encode(&plain, codec)?;
                let from_encoded = tx.write_stream(id("a"), "encoded").encoded(&encoded)?;
                Ok([from_bytes, from_reader, from_encoded])
            })
            .unwrap();
        for info in &infos {
            assert_eq!(info.codec, codec);
            assert_eq!(info.plain_size, plain.len() as u64);
            assert_eq!(info.content_hash, Some(content_digest(&plain)), "{codec:?}");
        }
        for name in ["bytes", "reader", "encoded"] {
            assert_eq!(read(&c, "a", name), plain, "{codec:?} {name}");
        }
    }
    assert_clean(&c);
}

#[test]
fn dropping_or_aborting_a_writer_keeps_the_old_stream_and_returns_pages() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("abort.nvlhd"));
    object(&mut c, "a");
    let old = bytes(1, 300_000);
    c.write(|tx| {
        tx.write_stream(id("a"), "s")
            .bytes(&old, Codec::None)
            .map(drop)
    })
    .unwrap();
    for codec in CODECS {
        for abort in [false, true] {
            c.write(|tx| {
                let mut writer = tx.write_stream(id("a"), "s").writer(codec)?;
                writer.write_all(&bytes(2, 2_500_000))?;
                if abort {
                    writer.abort();
                } else {
                    drop(writer);
                }
                // The transaction carries on, and still sees the old stream.
                assert_eq!(tx.stream(id("a"), "s").read()?.unwrap(), old);
                tx.write_stream(id("a"), "note")
                    .bytes(b"after", Codec::None)?;
                Ok(())
            })
            .unwrap();
            assert_eq!(read(&c, "a", "s"), old);
            assert_eq!(read(&c, "a", "note"), b"after");
            assert_eq!(leaked_pages(&mut c), 0, "{codec:?} abort={abort}");
        }
    }
    assert_clean(&c);
}

#[test]
fn writer_attributes_and_missing_objects() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("attrs.nvlhd"));
    object(&mut c, "a");
    let at = Timestamp::from_unix_secs(1_700_000_000);
    let (written, sniffed) = c
        .write(|tx| {
            let written = tx
                .write_stream(id("a"), "image")
                .content_type("image/webp")
                .written_at(at)
                .bytes(b"RIFF....WEBP", Codec::None)?;
            let mut writer = tx.write_stream(id("a"), "upload").writer(Codec::Zstd)?;
            writer.write_all(b"%PDF-1.7 ...")?;
            writer.set_content_type("application/pdf");
            let sniffed = writer.finish()?;
            Ok((written, sniffed))
        })
        .unwrap();
    assert_eq!(written.content_type.as_deref(), Some("image/webp"));
    assert_eq!(written.written_at, at);
    assert_eq!(sniffed.content_type.as_deref(), Some("application/pdf"));
    assert!(
        sniffed.written_at
            >= Timestamp::now()
                .unix_secs()
                .checked_sub(60)
                .map(Timestamp::from_unix_secs)
                .unwrap()
    );
    let info = c.stream(id("a"), "image").info().unwrap().unwrap();
    assert_eq!(info, written);
    let pdfs = c.streams().content_type("application/pdf").fetch().unwrap();
    assert_eq!(pdfs.len(), 1);
    assert_eq!(pdfs[0].name, "upload");

    let missing = c.write(|tx| {
        tx.write_stream(id("nope"), "s")
            .writer(Codec::None)
            .map(drop)
    });
    assert!(
        matches!(missing, Err(Error::NotFound(Entity::Object))),
        "{missing:?}"
    );
}

#[test]
fn expectations_refuse_the_wrong_content_and_keep_the_old_stream() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("expect.nvlhd"));
    object(&mut c, "a");
    let old = text(1, 100_000);
    c.write(|tx| {
        tx.write_stream(id("a"), "s")
            .bytes(&old, Codec::Zstd)
            .map(drop)
    })
    .unwrap();
    let new = text(2, 250_000);
    let right = content_digest(&new);
    let wrong = content_digest(b"something else");
    for codec in CODECS {
        let outcomes = c
            .write(|tx| {
                let wrong_hash = tx
                    .write_stream(id("a"), "s")
                    .expect(Expect::content_hash(wrong))
                    .bytes(&new, codec);
                let wrong_size = tx
                    .write_stream(id("a"), "s")
                    .expect(Expect::content_hash(right).size(1))
                    .reader(Cursor::new(&new), codec);
                let mut writer = tx
                    .write_stream(id("a"), "s")
                    .expect(Expect::content_hash(wrong))
                    .writer(codec)?;
                writer.write_all(&new)?;
                let wrong_writer = writer.finish();
                // From parts without a hash: hashed only to check it.
                let encoded = Encoded::encode(&new, codec)?;
                let parts = Encoded::from_parts(
                    encoded.codec(),
                    encoded.as_bytes().to_vec(),
                    encoded.plain_size(),
                    None,
                )?;
                let wrong_parts = tx
                    .write_stream(id("a"), "s")
                    .expect(Expect::content_hash(wrong))
                    .encoded(&parts);
                assert_eq!(tx.stream(id("a"), "s").read()?.unwrap(), old);
                Ok([wrong_hash, wrong_size, wrong_writer, wrong_parts])
            })
            .unwrap();
        for outcome in outcomes {
            let error = outcome.unwrap_err();
            assert!(matches!(error, Error::ContentMismatch(_)), "{error:?}");
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
        assert_eq!(read(&c, "a", "s"), old);
        assert_eq!(leaked_pages(&mut c), 0, "{codec:?}");
    }
    // The right expectations pass, also for bytes encoded elsewhere.
    let encoded = Encoded::encode(&new, Codec::ZstdSeekable).unwrap();
    let parts = Encoded::from_parts(
        Codec::ZstdSeekable,
        encoded.into_bytes(),
        new.len() as u64,
        None,
    )
    .unwrap();
    let info = c
        .write(|tx| {
            tx.write_stream(id("a"), "s")
                .expect(Expect::content_hash(right).size(new.len() as u64))
                .encoded(&parts)
        })
        .unwrap();
    assert_eq!(info.content_hash, Some(right));
    assert_eq!(read(&c, "a", "s"), new);
    assert_clean(&c);
}

#[test]
fn encoded_carries_the_content_hash() {
    let plain = text(3, 200_000);
    let hash = content_digest(&plain);
    for codec in CODECS {
        assert_eq!(
            Encoded::encode(&plain, codec).unwrap().content_hash(),
            Some(hash)
        );
        assert_eq!(
            Encoded::compress(&plain, codec).unwrap().content_hash(),
            Some(hash)
        );
    }
    let noise = bytes(4, 50_000);
    // Kept uncompressed: still known.
    let kept = Encoded::compress(&noise, Codec::Zstd).unwrap();
    assert_eq!(kept.codec(), Codec::None);
    assert_eq!(kept.content_hash(), Some(content_digest(&noise)));
    let zstd = Encoded::encode(&plain, Codec::Zstd).unwrap();
    let parts = |hash| {
        Encoded::from_parts(
            Codec::Zstd,
            zstd.as_bytes().to_vec(),
            plain.len() as u64,
            hash,
        )
    };
    assert_eq!(parts(None).unwrap().content_hash(), None);
    assert_eq!(parts(Some(hash)).unwrap().content_hash(), Some(hash));
    // For uncompressed bytes the hash is checked.
    assert!(
        Encoded::from_parts(Codec::None, noise.clone(), noise.len() as u64, Some(hash)).is_err()
    );
    let raw = Encoded::from_parts(
        Codec::None,
        noise.clone(),
        noise.len() as u64,
        Some(content_digest(&noise)),
    )
    .unwrap();
    assert_eq!(raw.as_bytes(), noise);
}

#[test]
fn content_hash_finds_what_was_imported() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("dedupe.nvlhd"));
    let photo = bytes(5, 400_000);
    let hash = content_digest(&photo);
    assert!(c.streams().content_hash(&hash).first().unwrap().is_none());
    c.write(|tx| {
        for (object, codec) in [("a", Codec::None), ("b", Codec::Zstd)] {
            tx.create_object(NewObject::new("x").id(id(object)))?;
            tx.write_stream(id(object), "image").bytes(&photo, codec)?;
            tx.write_stream(id(object), "thumb")
                .bytes(&photo[..1000], codec)?;
        }
        Ok(())
    })
    .unwrap();
    let first = c.streams().content_hash(&hash).first().unwrap().unwrap();
    assert_eq!((first.object.as_str(), first.name.as_str()), ("a", "image"));
    let all = c.streams().content_hash(&hash).fetch().unwrap();
    assert_eq!(all.len(), 2);
    // Extents are not shared: each copy has pages of its own.
    c.write(|tx| tx.delete_object(id("a")).map(drop)).unwrap();
    assert_eq!(read(&c, "b", "image"), photo);
    assert_eq!(c.streams().content_hash(&hash).fetch().unwrap().len(), 1);
    assert_clean(&c);
}

#[test]
fn range_and_positional_reads_every_codec() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("range.nvlhd"));
    object(&mut c, "a");
    let plain = text(6, 1_100_000);
    let len = plain.len() as u64;
    for codec in CODECS {
        let name = format!("{codec:?}");
        c.write(|tx| {
            tx.write_stream(id("a"), &name)
                .bytes(&plain, codec)
                .map(drop)
        })
        .unwrap();
        let stream = c.stream(id("a"), &name);
        let slice = |from: u64, to: u64| plain[from as usize..to as usize].to_vec();
        assert_eq!(stream.read_range(..).unwrap().unwrap(), plain);
        assert_eq!(stream.read_range(..10).unwrap().unwrap(), slice(0, 10));
        assert_eq!(
            stream.read_range(4000..=4100).unwrap().unwrap(),
            slice(4000, 4101)
        );
        assert_eq!(
            stream.read_range(len - 7..).unwrap().unwrap(),
            slice(len - 7, len)
        );
        assert_eq!(
            stream.read_range(300_000..700_000).unwrap().unwrap(),
            slice(300_000, 700_000)
        );
        // Clamped to the stream.
        assert_eq!(
            stream.read_range(len - 3..len + 100).unwrap().unwrap(),
            slice(len - 3, len)
        );
        assert!(stream.read_range(len + 5..).unwrap().unwrap().is_empty());
        let (from, to) = (10, 5); // a reversed range reads nothing
        assert!(stream.read_range(from..to).unwrap().unwrap().is_empty());
        assert!(
            c.stream(id("a"), "missing")
                .read_range(..)
                .unwrap()
                .is_none()
        );

        // One reader serves concurrent positional reads.
        let reader = Arc::new(stream.open().unwrap().unwrap());
        std::thread::scope(|scope| {
            for t in 0..4_u64 {
                let reader = reader.clone();
                let plain = &plain;
                scope.spawn(move || {
                    let mut rng = rand::rngs::StdRng::seed_from_u64(t);
                    for _ in 0..12 {
                        let at = rng.gen_range(0..len);
                        let mut buf = vec![0_u8; rng.gen_range(1..200_000)];
                        let n = reader.read_at(&mut buf, at).unwrap();
                        let end = (at + n as u64) as usize;
                        assert_eq!(end, (at as usize + buf.len()).min(plain.len()));
                        assert_eq!(buf[..n], plain[at as usize..end]);
                    }
                });
            }
        });
        let mut buf = [0_u8; 16];
        assert_eq!(reader.read_at(&mut buf, len).unwrap(), 0);
        assert!(reader.read_exact_at(&mut buf, len - 8).is_err());
        reader.read_exact_at(&mut buf, 16).unwrap();
        assert_eq!(buf[..], plain[16..32]);
    }
}

#[test]
fn buffered_reads_every_codec() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("lines.nvlhd"));
    object(&mut c, "a");
    let plain = text(7, 900_000);
    let lines = plain.split(|&b| b == b'\n').count();
    for codec in CODECS {
        let name = format!("{codec:?}");
        c.write(|tx| {
            tx.write_stream(id("a"), &name)
                .bytes(&plain, codec)
                .map(drop)
        })
        .unwrap();
        let mut reader = c
            .stream(id("a"), &name)
            .open()
            .unwrap()
            .unwrap()
            .read_ahead_pages(8);
        let mut count = 0;
        let mut back = Vec::new();
        loop {
            let mut line = Vec::new();
            if reader.read_until(b'\n', &mut line).unwrap() == 0 {
                break;
            }
            back.extend_from_slice(&line);
            count += 1;
        }
        assert_eq!(back, plain, "{name}");
        assert_eq!(count, lines - usize::from(plain.ends_with(b"\n")), "{name}");
        assert!(reader.is_verified(), "{name}");
    }
}

#[test]
fn sequential_reads_verify_and_seeks_or_positional_reads_stop_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("verify.nvlhd"));
    object(&mut c, "a");
    let plain = text(8, 1_500_000);
    for codec in CODECS {
        let name = format!("{codec:?}");
        c.write(|tx| {
            tx.write_stream(id("a"), &name)
                .bytes(&plain, codec)
                .map(drop)
        })
        .unwrap();
        let open = || c.stream(id("a"), &name).open().unwrap().unwrap();

        // read_exact of exactly the length verifies on the last byte.
        let mut reader = open();
        assert!(!reader.is_verified());
        let mut all = vec![0_u8; plain.len()];
        reader.read_exact(&mut all).unwrap();
        assert!(reader.is_verified(), "{name}");
        assert_eq!(reader.read(&mut [0_u8; 4]).unwrap(), 0);

        // Asking for the position is not a seek.
        let mut reader = open();
        reader.read_exact(&mut [0_u8; 10]).unwrap();
        assert_eq!(reader.stream_position().unwrap(), 10);
        std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
        assert!(reader.is_verified(), "{name}");

        let mut reader = open();
        reader.seek(SeekFrom::Start(1000)).unwrap();
        reader.seek(SeekFrom::Start(0)).unwrap();
        std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
        assert!(!reader.is_verified(), "{name}");

        let mut reader = open();
        reader.read_at(&mut [0_u8; 10], 50).unwrap();
        std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
        assert!(!reader.is_verified(), "{name}");
        assert!(format!("{reader:?}").contains("StreamReader"));
    }
}

#[test]
fn verification_catches_an_older_page_put_back() {
    use std::os::unix::fs::FileExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback.nvlhd");
    let mut c = create(&path);
    object(&mut c, "a");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    for codec in CODECS {
        let put = |c: &mut Container, seed: u64| {
            c.write(|tx| {
                tx.write_stream(id("a"), "s")
                    .bytes(&text(seed, 10_000), codec)
                    .map(drop)
            })
            .unwrap();
            c.__stream_extents(id("a"), "s").unwrap()[0].1
        };
        let first = put(&mut c, 1);
        let mut old = vec![0_u8; PAGE_SIZE];
        file.read_exact_at(&mut old, first * PAGE_SIZE as u64)
            .unwrap();
        assert!(c.write(|tx| tx.delete_stream(id("a"), "s")).unwrap());
        let second = put(&mut c, 2);
        if second != first {
            continue; // the slot was not reused: nothing to replay
        }
        let mut new = vec![0_u8; PAGE_SIZE];
        file.read_exact_at(&mut new, first * PAGE_SIZE as u64)
            .unwrap();
        file.write_all_at(&old, first * PAGE_SIZE as u64).unwrap();

        let stream = c.stream(id("a"), "s");
        assert!(
            matches!(stream.verify(), Err(Error::Corrupt(_))),
            "{codec:?}"
        );
        let mut reader = stream.open().unwrap().unwrap();
        let mut back = Vec::new();
        let error = reader.read_to_end(&mut back).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{codec:?}");
        assert!(!reader.is_verified());
        // It keeps failing at the end.
        assert!(reader.read(&mut [0_u8; 4]).is_err());

        file.write_all_at(&new, first * PAGE_SIZE as u64).unwrap();
        stream.verify().unwrap();
    }
    assert!(matches!(
        c.stream(id("a"), "missing").verify(),
        Err(Error::NotFound(Entity::Stream))
    ));
}

#[test]
fn listings_filter_page_and_visit() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("list.nvlhd"));
    c.write(|tx| {
        for n in 0..25_u64 {
            let object = tx.create_object(NewObject::new("x").id(id(&format!("o{n:02}"))))?;
            tx.write_stream(&object, "image")
                .bytes(&bytes(n, 70_000 + n as usize * 100), Codec::None)?;
            tx.write_stream(&object, "thumb/small")
                .bytes(&bytes(n, 500), Codec::None)?;
            tx.write_stream(&object, "thumb/large")
                .bytes(&bytes(n, 5000), Codec::Zstd)?;
            if n % 5 == 0 {
                tx.write_stream(&object, "empty").bytes(b"", Codec::None)?;
            }
        }
        Ok(())
    })
    .unwrap();

    let thumbs = c.streams().name_prefix("thumb/").fetch().unwrap();
    assert_eq!(thumbs.len(), 50);
    assert!(thumbs.iter().all(|e| e.name.starts_with("thumb/")));
    assert_eq!(c.streams().name_prefix("").fetch().unwrap().len(), 80);
    assert_eq!(
        c.streams().name_prefix("thumb/l").totals().unwrap().streams,
        25
    );

    for order in [StreamOrder::Object, StreamOrder::Position] {
        let all = c.streams().order(order).fetch().unwrap();
        assert_eq!(all.len(), 80);
        let mut paged = Vec::new();
        let mut query = c.streams().order(order).limit(7);
        let mut pages = 0;
        loop {
            let page = query.page().unwrap();
            pages += 1;
            assert!(page.entries.len() <= 7);
            paged.extend(page.entries);
            let Some(next) = page.next else { break };
            query = query.after(&next);
        }
        assert_eq!(pages, 12, "{order:?}");
        assert_eq!(paged, all, "{order:?}");
    }
    // An exact multiple ends without an empty page.
    let page = c.streams().named("image").limit(25).page().unwrap();
    assert_eq!((page.entries.len(), page.next.is_none()), (25, true));

    // A cursor belongs to its order.
    let cursor: StreamCursor = c.streams().limit(1).page().unwrap().next.unwrap();
    let mixed = c
        .streams()
        .order(StreamOrder::Position)
        .after(&cursor)
        .fetch();
    assert!(matches!(mixed, Err(Error::Invalid(_))), "{mixed:?}");

    // Visit without collecting, stopping early.
    let mut seen = 0;
    let mut stored = 0;
    c.streams()
        .for_each(|entry| {
            seen += 1;
            stored += entry.info.stored_size;
            if seen == 30 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap();
    assert_eq!(seen, 30);
    assert!(stored > 0);
    let mut limited = 0;
    c.streams()
        .limit(4)
        .for_each(|_| {
            limited += 1;
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(limited, 4);
    assert!(format!("{:?}", c.streams().name_prefix("x")).contains("name_prefix"));
    assert!(format!("{:?}", c.stream(id("o01"), "image")).contains("image"));
}

#[test]
fn writers_borrow_the_transaction() {
    // `tx.commit()` while a writer is open does not compile; a writer in
    // its own scope finishes (or aborts) before the commit.
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("borrow.nvlhd"));
    object(&mut c, "a");
    let mut tx = c.transaction().unwrap();
    {
        let mut writer = tx.write_stream(id("a"), "s").writer(Codec::Zstd).unwrap();
        write!(writer, "hello {}", 42).unwrap();
        assert!(format!("{writer:?}").contains("StreamWriter"));
        writer.finish().unwrap();
    }
    tx.commit().unwrap();
    assert_eq!(read(&c, "a", "s"), b"hello 42");
}

#[test]
fn writer_commits_notify_subscribers_and_aborts_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create(&dir.path().join("notify.nvlhd"));
    c.write(|tx| tx.create_object(NewObject::new("video").id(id("v"))))
        .unwrap();
    let commits = c.subscribe();

    c.write(|tx| {
        let mut writer = tx.write_stream(id("v"), "body").writer(Codec::Zstd)?;
        writer.write_all(&[7; 100_000])?;
        writer.finish()
    })
    .unwrap();
    let commit = commits.try_recv().expect("a commit");
    assert_eq!(commit.streams, [id("v").to_owned()]);

    // An aborted writer changes nothing, so the commit is empty and not sent.
    c.write(|tx| {
        let mut writer = tx.write_stream(id("v"), "body").writer(Codec::None)?;
        writer.write_all(b"discarded")?;
        writer.abort();
        Ok(())
    })
    .unwrap();
    assert!(commits.try_recv().is_err());
}
