//! Stream and metadata codecs. Compression runs above the page layer, and
//! callers can encode outside any lock and hand the result to a write.

use ring::digest::{Context, SHA256, digest};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    None,
    Zstd,
    ZstdMax,
    /// Independent 256 KiB zstd frames followed by a standard zstd seekable
    /// skippable-frame table, enabling O(log F) random-access seeking via
    /// [`StreamReader`](crate::StreamReader), which then seeks without
    /// decompressing from the start.
    ZstdSeekable,
}

pub const ZSTD_LEVEL: i32 = 3;
pub const ZSTD_MAX_LEVEL: i32 = 19;
/// Plaintext bytes per independent frame in [`Codec::ZstdSeekable`].
pub const SEEKABLE_FRAME_SIZE: usize = 256 * 1024;

pub(crate) const SEEKABLE_SKIPPABLE_MAGIC: u32 = 0x184D_2A5E;
pub(crate) const SEEKABLE_FOOTER_MAGIC: u32 = 0x8F92_EAB1;
pub(crate) const SEEKABLE_FOOTER_LEN: usize = 9;

impl Codec {
    pub(crate) fn code(self) -> i64 {
        match self {
            Self::None => 0,
            Self::Zstd => 1,
            Self::ZstdMax => 2,
            Self::ZstdSeekable => 3,
        }
    }

    pub(crate) fn from_code(code: i64) -> Result<Self> {
        match code {
            0 => Ok(Self::None),
            1 => Ok(Self::Zstd),
            2 => Ok(Self::ZstdMax),
            3 => Ok(Self::ZstdSeekable),
            _ => Err(Error::corrupt(format!("unknown codec {code}"))),
        }
    }

    pub(crate) fn level(self) -> Option<i32> {
        match self {
            Self::None => None,
            Self::Zstd | Self::ZstdSeekable => Some(ZSTD_LEVEL),
            Self::ZstdMax => Some(ZSTD_MAX_LEVEL),
        }
    }
}

/// A non-identity compression codec; used internally so [`Encoded`] cannot
/// represent uncompressed bytes with a mismatched `plain_size`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Compression {
    Zstd,
    ZstdMax,
    ZstdSeekable,
}

impl Compression {
    fn as_codec(self) -> Codec {
        match self {
            Self::Zstd => Codec::Zstd,
            Self::ZstdMax => Codec::ZstdMax,
            Self::ZstdSeekable => Codec::ZstdSeekable,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EncodedData {
    Raw(Vec<u8>),
    Compressed {
        compression: Compression,
        plain_size: u64,
        bytes: Vec<u8>,
    },
}

fn zstd_compress(plain: &[u8], level: i32) -> Result<Vec<u8>> {
    zstd::bulk::compress(plain, level).map_err(|_| Error::Invalid("compression failed"))
}

/// Encodes `plain` as independent [`SEEKABLE_FRAME_SIZE`] zstd frames with a
/// trailing standard zstd seekable table.
pub(crate) fn encode_zstd_seekable(plain: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(plain.len() / 2 + 64);
    let mut entries: Vec<(u32, u32)> = Vec::new();
    for chunk in plain.chunks(SEEKABLE_FRAME_SIZE) {
        let compressed = zstd::bulk::compress(chunk, ZSTD_LEVEL)
            .map_err(|_| Error::Invalid("compression failed"))?;
        let comp_len = u32::try_from(compressed.len())
            .map_err(|_| Error::Invalid("compressed frame too large"))?;
        let plain_len = chunk.len() as u32;
        out.extend_from_slice(&compressed);
        entries.push((comp_len, plain_len));
    }
    append_seek_table(&mut out, &entries)?;
    Ok(out)
}

/// Appends the standard zstd seekable skippable frame for `entries`
/// `(compressed_size, decompressed_size)`.
pub(crate) fn append_seek_table(out: &mut Vec<u8>, entries: &[(u32, u32)]) -> Result<()> {
    let num_frames =
        u32::try_from(entries.len()).map_err(|_| Error::Invalid("too many seekable frames"))?;
    let payload_len = num_frames
        .checked_mul(8)
        .and_then(|n| n.checked_add(SEEKABLE_FOOTER_LEN as u32))
        .ok_or(Error::Invalid("seek table overflow"))?;
    out.extend_from_slice(&SEEKABLE_SKIPPABLE_MAGIC.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());
    for &(comp_len, plain_len) in entries {
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&plain_len.to_le_bytes());
    }
    out.extend_from_slice(&num_frames.to_le_bytes());
    out.push(0); // descriptor: no per-frame checksums
    out.extend_from_slice(&SEEKABLE_FOOTER_MAGIC.to_le_bytes());
    Ok(())
}

/// Decodes a multi-frame (e.g. `ZstdSeekable`) zstd stream into `plain_size` bytes.
pub(crate) fn decode_zstd_frames(stored: &[u8], plain_size: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let capacity = usize::try_from(plain_size).map_err(|_| Error::corrupt("stream size"))?;
    let mut decoder =
        zstd::stream::read::Decoder::new(stored).map_err(|_| Error::corrupt("stream decoder"))?;
    let mut plain = Vec::with_capacity(capacity);
    decoder
        .read_to_end(&mut plain)
        .map_err(|_| Error::corrupt("stream failed to decompress"))?;
    if plain.len() as u64 != plain_size {
        return Err(Error::corrupt("stream size mismatch"));
    }
    Ok(plain)
}

/// Bytes as stored: after compression, before page encryption. For
/// [`Codec::None`] the plain size is always the byte length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded(EncodedData);

impl Encoded {
    /// Encodes `plain` with exactly `codec`, even when compressing does not
    /// make it smaller: the stored codec then says how it was processed.
    /// See [`Self::compress`] to keep the smaller form instead.
    pub fn encode(plain: &[u8], codec: Codec) -> Result<Self> {
        let (compression, compressed) = match codec {
            Codec::None => return Ok(Self::plain(plain.to_vec())),
            Codec::Zstd => (Compression::Zstd, zstd_compress(plain, ZSTD_LEVEL)?),
            Codec::ZstdMax => (Compression::ZstdMax, zstd_compress(plain, ZSTD_MAX_LEVEL)?),
            Codec::ZstdSeekable => (Compression::ZstdSeekable, encode_zstd_seekable(plain)?),
        };
        Ok(Self(EncodedData::Compressed {
            compression,
            plain_size: plain.len() as u64,
            bytes: compressed,
        }))
    }

    /// Compresses `plain` with `codec`, keeping it uncompressed
    /// ([`Codec::None`]) when that is not smaller, e.g. for a JPEG.
    pub fn compress(plain: &[u8], codec: Codec) -> Result<Self> {
        let encoded = Self::encode(plain, codec)?;
        if encoded.codec() != Codec::None && encoded.bytes().len() >= plain.len() {
            return Ok(Self::plain(plain.to_vec()));
        }
        Ok(encoded)
    }

    /// Bytes stored as they are ([`Codec::None`]).
    pub fn plain(bytes: Vec<u8>) -> Self {
        Self(EncodedData::Raw(bytes))
    }

    /// Bytes already encoded with `codec`, e.g. copied from another store,
    /// that decode to `plain_size` bytes. Refused for [`Codec::None`] when
    /// `plain_size` is not their length.
    pub fn from_parts(codec: Codec, bytes: Vec<u8>, plain_size: u64) -> Result<Self> {
        let compression = match codec {
            Codec::None => {
                if plain_size != bytes.len() as u64 {
                    return Err(Error::Invalid("uncompressed bytes with another plain size"));
                }
                return Ok(Self(EncodedData::Raw(bytes)));
            }
            Codec::Zstd => Compression::Zstd,
            Codec::ZstdMax => Compression::ZstdMax,
            Codec::ZstdSeekable => Compression::ZstdSeekable,
        };
        Ok(Self(EncodedData::Compressed {
            compression,
            plain_size,
            bytes,
        }))
    }

    pub fn codec(&self) -> Codec {
        match &self.0 {
            EncodedData::Raw(_) => Codec::None,
            EncodedData::Compressed { compression, .. } => compression.as_codec(),
        }
    }

    /// Size after decoding.
    pub fn plain_size(&self) -> u64 {
        match &self.0 {
            EncodedData::Raw(bytes) => bytes.len() as u64,
            EncodedData::Compressed { plain_size, .. } => *plain_size,
        }
    }

    /// The stored bytes.
    pub fn bytes(&self) -> &[u8] {
        match &self.0 {
            EncodedData::Raw(bytes) | EncodedData::Compressed { bytes, .. } => bytes,
        }
    }

    pub fn into_bytes(self) -> Vec<u8> {
        match self.0 {
            EncodedData::Raw(bytes) | EncodedData::Compressed { bytes, .. } => bytes,
        }
    }

    pub fn decode(self) -> Result<Vec<u8>> {
        match self.0 {
            EncodedData::Raw(bytes) => Ok(bytes),
            EncodedData::Compressed {
                compression: Compression::ZstdSeekable,
                plain_size,
                bytes,
            } => decode_zstd_frames(&bytes, plain_size),
            EncodedData::Compressed {
                plain_size, bytes, ..
            } => {
                let capacity =
                    usize::try_from(plain_size).map_err(|_| Error::corrupt("stream size"))?;
                let plain = zstd::bulk::decompress(&bytes, capacity)
                    .map_err(|_| Error::corrupt("stream failed to decompress"))?;
                if plain.len() as u64 != plain_size {
                    return Err(Error::corrupt("stream size mismatch"));
                }
                Ok(plain)
            }
        }
    }

    /// [`content_digest`] of the stored bytes.
    pub fn digest(&self) -> [u8; 32] {
        content_digest(self.bytes())
    }
}

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    digest(&SHA256, bytes).as_ref().try_into().unwrap()
}

/// From this many bytes on, a digest is hashed on every core, and while
/// the pages are written.
const PARALLEL_MIN: usize = 1 << 20;

/// The content digest of a stream's stored bytes
/// ([`StreamInfo::digest`](crate::StreamInfo)): BLAKE3-256. Unlike SHA-256,
/// BLAKE3 is a tree hash, so one large input is hashed on every core.
pub fn content_digest(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    if bytes.len() >= PARALLEL_MIN {
        hasher.update_rayon(bytes);
    } else {
        hasher.update(bytes);
    }
    *hasher.finalize().as_bytes()
}

/// [`content_digest`] of `bytes`, computed while `work` runs: alongside it
/// for large inputs.
pub(crate) fn digest_alongside<T>(
    bytes: &[u8],
    work: impl FnOnce() -> Result<T>,
) -> Result<([u8; 32], T)> {
    if bytes.len() < PARALLEL_MIN {
        let value = work()?;
        return Ok((content_digest(bytes), value));
    }
    std::thread::scope(|scope| {
        let hasher = scope.spawn(|| content_digest(bytes));
        let value = work();
        let digest = hasher
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        Ok((digest, value?))
    })
}

/// A stream's seal (`docs/format.md` §5): SHA-256 over the GCM tags of
/// its pages in logical order. Each tag already authenticates its page's
/// bytes and position, so the seal pins the exact pages the index
/// committed, catching an older page put back in place, at a 254th of
/// the cost of hashing the bytes.
#[derive(Clone)]
pub(crate) struct Seal(Context);

/// Where page tags go as pages are read: straight into a [`Seal`], or kept
/// in order to be added to one later (a parallel read's parts).
pub(crate) trait TagSink {
    fn add(&mut self, tag: &[u8]);
}

impl TagSink for Seal {
    fn add(&mut self, tag: &[u8]) {
        self.0.update(tag);
    }
}

impl TagSink for Vec<u8> {
    fn add(&mut self, tag: &[u8]) {
        self.extend_from_slice(tag);
    }
}

impl Seal {
    pub(crate) fn new() -> Self {
        Self(Context::new(&SHA256))
    }

    pub(crate) fn finish(self) -> [u8; 32] {
        self.0.finish().as_ref().try_into().unwrap()
    }
}
