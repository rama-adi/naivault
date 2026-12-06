//! Custom stream codecs ([`StreamCodec`]): every write path, every read
//! path, verification, content hashes, checks, and a container opened
//! without the codec.

use std::io::{self, BufRead, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;

use nvlhd::prelude::*;
use nvlhd::{
    CheckDepth, CodecName, EncodeWrite, Error, ErrorKind, Expect, KdfParams, NewObject,
    StreamCodec, content_digest,
};
use rand::{Rng, SeedableRng};

const RLE: CodecName = CodecName::new("test-rle-v1");
const CUSTOM: Codec = Codec::Custom(RLE);

/// Run-length encoding: `(count, byte)` pairs, runs of at most 255.
#[derive(Debug)]
struct Rle;

struct RleEncoder<'w> {
    out: Box<dyn Write + Send + 'w>,
    run: Option<(u8, u8)>,
}

impl RleEncoder<'_> {
    fn flush_run(&mut self) -> io::Result<()> {
        if let Some((byte, count)) = self.run.take() {
            self.out.write_all(&[count, byte])?;
        }
        Ok(())
    }
}

impl Write for RleEncoder<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for &byte in buf {
            match &mut self.run {
                Some((current, count)) if *current == byte && *count < u8::MAX => *count += 1,
                _ => {
                    self.flush_run()?;
                    self.run = Some((byte, 1));
                }
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

impl EncodeWrite for RleEncoder<'_> {
    fn finish(mut self: Box<Self>) -> io::Result<()> {
        self.flush_run()?;
        self.out.flush()
    }
}

struct RleDecoder<'r> {
    input: Box<dyn BufRead + Send + 'r>,
    byte: u8,
    left: u8,
}

impl Read for RleDecoder<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        while n < out.len() {
            if self.left == 0 {
                let mut pair = [0_u8; 2];
                // A clean end between pairs ends the plain bytes.
                if self.input.fill_buf()?.is_empty() {
                    break;
                }
                self.input.read_exact(&mut pair)?;
                if pair[0] == 0 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "empty run"));
                }
                (self.left, self.byte) = (pair[0], pair[1]);
            }
            let take = usize::from(self.left).min(out.len() - n);
            out[n..n + take].fill(self.byte);
            self.left -= take as u8;
            n += take;
        }
        Ok(n)
    }
}

impl StreamCodec for Rle {
    fn name(&self) -> CodecName {
        RLE
    }

    fn encoder<'w>(
        &self,
        out: Box<dyn Write + Send + 'w>,
    ) -> io::Result<Box<dyn EncodeWrite + 'w>> {
        Ok(Box::new(RleEncoder { out, run: None }))
    }

    fn decoder<'r>(
        &self,
        input: Box<dyn BufRead + Send + 'r>,
    ) -> io::Result<Box<dyn Read + Send + 'r>> {
        Ok(Box::new(RleDecoder {
            input,
            byte: 0,
            left: 0,
        }))
    }
}

/// A codec claiming a built-in codec's name.
#[derive(Debug)]
struct Impostor;

impl StreamCodec for Impostor {
    fn name(&self) -> CodecName {
        CodecName::new("zstd")
    }

    fn encoder<'w>(
        &self,
        out: Box<dyn Write + Send + 'w>,
    ) -> io::Result<Box<dyn EncodeWrite + 'w>> {
        Rle.encoder(out)
    }

    fn decoder<'r>(
        &self,
        input: Box<dyn BufRead + Send + 'r>,
    ) -> io::Result<Box<dyn Read + Send + 'r>> {
        Rle.decoder(input)
    }
}

fn with_rle<'a>() -> nvlhd::Options<'a> {
    Container::options().codec(Arc::new(Rle))
}

fn id(id: &str) -> &ObjectId {
    ObjectId::new(id)
}

/// Bytes in runs of random length, so RLE shrinks them.
fn runs(seed: u64, len: usize) -> Vec<u8> {
    runs_of(seed, len, 600)
}

/// Bytes in runs shorter than `max_run`.
fn runs_of(seed: u64, len: usize, max_run: usize) -> Vec<u8> {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let byte: u8 = rng.r#gen();
        let run = rng.gen_range(1..max_run).min(len - out.len());
        out.extend(std::iter::repeat_n(byte, run));
    }
    out
}

const SIZES: [usize; 4] = [0, 1, 5_000, 3_000_000];

/// Writes `plain` as `name` through write path `path`.
fn write_via(c: &mut Container, path: &str, name: &str, plain: &[u8]) -> nvlhd::StreamInfo {
    c.write(|tx| match path {
        "bytes" => tx.write_stream(id("a"), name).bytes(plain, CUSTOM),
        "encoded" => {
            let encoded = Encoded::encode_with(plain, &Rle)?;
            assert_eq!(encoded.codec(), CUSTOM);
            tx.write_stream(id("a"), name).encoded(&encoded)
        }
        "reader" => tx
            .write_stream(id("a"), name)
            .reader(Cursor::new(plain), CUSTOM),
        "writer" => {
            let mut writer = tx.write_stream(id("a"), name).writer(CUSTOM)?;
            for piece in plain.chunks(77_777) {
                writer.write_all(piece)?;
            }
            writer.finish()
        }
        _ => unreachable!(),
    })
    .unwrap()
}

fn create_with_object(path: &Path) -> Container {
    let mut c = with_rle().unprotected().create(path).unwrap();
    c.write(|tx| {
        tx.create_object(NewObject::new("x").id(id("a")))?;
        Ok(())
    })
    .unwrap();
    c
}

fn assert_reads(c: &impl ReadOps, name: &str, plain: &[u8]) {
    let stream = c.stream(id("a"), name);
    assert_eq!(stream.read().unwrap().unwrap(), plain, "{name}");
    let mut out = vec![1, 2, 3];
    assert!(stream.read_into(&mut out).unwrap());
    assert_eq!(out, plain, "{name}");
    stream.verify().unwrap();
    let len = plain.len() as u64;
    for (start, end) in [(0, len), (len / 3, len / 2), (len / 2, len), (len, len)] {
        let range = stream.read_range(start..end).unwrap().unwrap();
        assert_eq!(range, &plain[start as usize..end as usize], "{name}");
    }

    // In order: verified at the end.
    let mut reader = stream.open().unwrap().unwrap();
    let mut all = Vec::new();
    reader.read_to_end(&mut all).unwrap();
    assert_eq!(all, plain, "{name}");
    assert!(reader.is_verified(), "{name}");

    // Seeks forwards and backwards, and positional reads.
    let reader = stream.open().unwrap().unwrap();
    let mut reader = reader.read_ahead_pages(3);
    for at in [len / 2, len / 5, len.saturating_sub(10), 0] {
        reader.seek(SeekFrom::Start(at)).unwrap();
        let mut buf = vec![0_u8; 4096];
        let n = reader.read(&mut buf).unwrap();
        let want = (len - at).min(4096) as usize;
        assert!(n > 0 || want == 0, "{name}");
        assert_eq!(&buf[..n], &plain[at as usize..at as usize + n], "{name}");
        let mut at_buf = vec![0_u8; want];
        reader.read_exact_at(&mut at_buf, at).unwrap();
        assert_eq!(at_buf, &plain[at as usize..at as usize + want], "{name}");
    }
}

#[test]
fn custom_codec_round_trips_every_write_and_read_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rle.nvlhd");
    let mut c = create_with_object(&path);
    for len in SIZES {
        let plain = runs(len as u64, len);
        for via in ["bytes", "encoded", "reader", "writer"] {
            let name = format!("{via}-{len}");
            let info = write_via(&mut c, via, &name, &plain);
            assert_eq!(info.codec, CUSTOM, "{name}");
            assert_eq!(info.plain_size, len as u64, "{name}");
            assert_eq!(info.content_hash, Some(content_digest(&plain)), "{name}");
            if len >= 5_000 {
                assert!(info.stored_size < len as u64, "{name}: RLE shrinks runs");
            }
            // Every path stores the same bytes.
            let encoded = c.stream(id("a"), &name).read_encoded().unwrap().unwrap();
            assert_eq!(encoded.codec(), CUSTOM);
            assert_eq!(encoded.digest(), info.digest, "{name}");
            assert_reads(&c, &name, &plain);
        }
    }
    let listed = c.streams().codec(CUSTOM).fetch().unwrap();
    assert_eq!(listed.len(), SIZES.len() * 4);
    assert!(c.streams().not_codec(CUSTOM).fetch().unwrap().is_empty());

    // Readers of every kind use the codec too.
    let plain = runs(5_000, 5_000);
    let reader = c.reader().unwrap();
    assert_eq!(
        reader
            .stream(id("a"), "writer-5000")
            .read()
            .unwrap()
            .unwrap(),
        plain
    );
    drop(reader);
    let pool = c.read_pool(1);
    let read = pool
        .read(|r| r.stream(id("a"), "bytes-5000").read())
        .unwrap();
    assert_eq!(read.unwrap(), plain);
    drop(pool);

    let report = c.check(CheckDepth::Deep).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
    assert_eq!(report.streams_checked, (SIZES.len() * 4) as u64);
}

#[test]
fn custom_codec_hashes_checks_expectations_and_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = create_with_object(&dir.path().join("rle.nvlhd"));
    let plain = runs(9, 200_000);
    let encoded = Encoded::encode_with(&plain, &Rle).unwrap();
    // Parts without a hash: the write decodes them to check the expected one.
    let parts = Encoded::from_parts(
        CUSTOM,
        encoded.as_bytes().to_vec(),
        plain.len() as u64,
        None,
    )
    .unwrap();
    let info = c
        .write(|tx| {
            tx.write_stream(id("a"), "checked")
                .expect(Expect::content_hash(content_digest(&plain)))
                .encoded(&parts)
        })
        .unwrap();
    assert_eq!(info.content_hash, Some(content_digest(&plain)));
    let wrong = c.write(|tx| {
        tx.write_stream(id("a"), "checked")
            .expect(Expect::content_hash([7; 32]))
            .encoded(&parts)
    });
    assert!(matches!(wrong, Err(Error::ContentMismatch(_))), "{wrong:?}");
    let mismatch = c.write(|tx| {
        tx.write_stream(id("a"), "sized")
            .expect(Expect::new().size(3))
            .writer(CUSTOM)?
            .finish()
    });
    assert!(matches!(mismatch, Err(Error::ContentMismatch(_))));

    // Metadata in the custom codec.
    c.write(|tx| tx.put_meta(id("a"), "notes", &plain[..1000], CUSTOM))
        .unwrap();
    assert_eq!(c.meta(id("a"), "notes").unwrap().unwrap(), &plain[..1000]);
    assert_eq!(
        c.meta_encoded(id("a"), "notes").unwrap().unwrap().codec(),
        CUSTOM
    );

    // Bytes that do not decode are corrupt.
    let garbage = Encoded::from_parts(CUSTOM, vec![0, 1, 0], 5, None).unwrap();
    c.write(|tx| tx.write_stream(id("a"), "garbage").encoded(&garbage))
        .unwrap();
    let error = c.stream(id("a"), "garbage").read().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    let mut reader = c.stream(id("a"), "garbage").open().unwrap().unwrap();
    assert!(reader.read_to_end(&mut Vec::new()).is_err());
    // Its stored bytes are intact, so it verifies and checks clean.
    c.stream(id("a"), "garbage").verify().unwrap();
    assert!(c.check(CheckDepth::Deep).unwrap().is_clean());
}

#[test]
fn without_the_codec_raw_paths_work_and_decoding_fails_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rle.nvlhd");
    // Short runs: about as large stored as plain, placed in extents.
    let plain = runs_of(3, 400_000, 4);
    {
        let mut c = create_with_object(&path);
        // A hole before the stream, for compaction to fill.
        c.write(|tx| {
            tx.write_stream(id("a"), "filler")
                .bytes(&runs(4, 1_000_000), Codec::None)?;
            Ok(())
        })
        .unwrap();
        write_via(&mut c, "writer", "big", &plain);
        write_via(&mut c, "bytes", "small", &plain[..2000]);
        c.write(|tx| tx.put_meta(id("a"), "notes", b"aaaa", CUSTOM))
            .unwrap();
        c.write(|tx| tx.delete_stream(id("a"), "filler")).unwrap();
        c.close().unwrap();
    }

    let mut c = Container::options().open(&path).unwrap();
    let unavailable = |error: Error| {
        assert!(
            matches!(error, Error::CodecUnavailable(name) if name == RLE),
            "{error:?}"
        );
        assert_eq!(error.kind(), ErrorKind::Incompatible);
    };
    let stream = c.stream(id("a"), "big");
    assert_eq!(stream.info().unwrap().unwrap().codec, CUSTOM);
    unavailable(stream.read().unwrap_err());
    unavailable(stream.read_into(&mut Vec::new()).unwrap_err());
    unavailable(stream.read_range(..10).unwrap_err());
    unavailable(stream.open().unwrap_err());
    unavailable(c.meta(id("a"), "notes").unwrap_err());
    // The stored bytes read, verify and decode with the codec in hand.
    let encoded = stream.read_encoded().unwrap().unwrap();
    unavailable(encoded.clone().decode().unwrap_err());
    assert_eq!(encoded.decode_with(&Rle).unwrap(), plain);
    stream.verify().unwrap();
    // Writing it is a caller error.
    let refused = c.write(|tx| tx.write_stream(id("a"), "new").bytes(b"x", CUSTOM));
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    let refused = c.write(|tx| tx.write_stream(id("a"), "new").writer(CUSTOM).map(drop));
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");

    // Maintenance needs no codec.
    let report = c.check(CheckDepth::Deep).unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
    let stats = c.compact().run().unwrap();
    assert!(stats.streams_moved > 0, "{stats:?}");
    let copy = dir.path().join("copy.nvlhd");
    c.backup().to(&copy).unwrap();
    let rekeyed = dir.path().join("rekeyed.nvlhd");
    const FAST_KDF: KdfParams = KdfParams {
        memory_cost_kib: 64,
        time_cost: 1,
        parallelism: 1,
    };
    c.backup()
        .rekey(&[KeySpec::password_with("pw", FAST_KDF)])
        .to(&rekeyed)
        .unwrap();
    c.close().unwrap();

    // Every copy reads with the codec.
    for (path, options) in [
        (&path, with_rle()),
        (&copy, with_rle()),
        (&rekeyed, with_rle().password("pw")),
    ] {
        let c = options.read_only().open(path).unwrap();
        assert!(c.check(CheckDepth::Deep).unwrap().is_clean());
        assert_eq!(c.stream(id("a"), "big").read().unwrap().unwrap(), plain);
        assert_eq!(
            c.stream(id("a"), "small").read().unwrap().unwrap(),
            &plain[..2000]
        );
        assert_eq!(c.meta(id("a"), "notes").unwrap().unwrap(), b"aaaa");
    }

    // Container::rekey reopens with the codecs it had.
    let c = with_rle().open(&path).unwrap();
    let c = c.rekey(&[KeySpec::password_with("pw", FAST_KDF)]).unwrap();
    assert_eq!(c.stream(id("a"), "big").read().unwrap().unwrap(), plain);
}

#[test]
fn custom_codec_names_and_encoded_values() {
    let dir = tempfile::tempdir().unwrap();
    for options in [
        Container::options().codec(Arc::new(Impostor)),
        with_rle().codec(Arc::new(Rle)),
    ] {
        let error = options
            .unprotected()
            .create(dir.path().join("bad.nvlhd"))
            .unwrap_err();
        assert!(matches!(error, Error::Invalid(_)), "{error:?}");
    }
    assert!(!dir.path().join("bad.nvlhd").exists());

    assert_eq!(Codec::from_name(CodecName::new("zstd")), Codec::Zstd);
    assert_eq!(Codec::from_name(RLE), CUSTOM);
    assert_eq!(Codec::ZstdSeekable.name(), CodecName::new("zstd-seekable"));
    assert!(CUSTOM.is_custom() && !Codec::Zstd.is_custom());

    let plain = runs(1, 10_000);
    assert!(matches!(
        Encoded::encode(&plain, CUSTOM),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        Encoded::encode_with(&plain, &Impostor),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        Encoded::from_parts(Codec::Custom(CodecName::new("zstd")), vec![], 0, None),
        Err(Error::Invalid(_))
    ));
    let encoded = Encoded::encode_with(&plain, &Rle).unwrap();
    assert_eq!(encoded.content_hash(), Some(content_digest(&plain)));
    assert_eq!(encoded.clone().decode_with(&Rle).unwrap(), plain);
    assert!(matches!(
        encoded.decode(),
        Err(Error::CodecUnavailable(name)) if name == RLE
    ));
    // Noise doubles under RLE: kept plain.
    let noise: Vec<u8> = (0..1000_u32).map(|n| (n * 7919 % 251) as u8).collect();
    let kept = Encoded::compress_with(&noise, &Rle).unwrap();
    assert_eq!(kept.codec(), Codec::None);
    // Built-in codecs decode whatever codec is given.
    let zstd = Encoded::encode(&plain, Codec::Zstd).unwrap();
    assert_eq!(zstd.decode_with(&Rle).unwrap(), plain);
}
