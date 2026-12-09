//! Stream and metadata codecs. Compression runs above the page layer, and
//! callers can encode outside any lock and hand the result to a write.
//!
//! The built-in codecs ([`Codec::None`] and the zstd ones) have their own
//! paths; [`StreamCodec`] is how an application brings its own.

pub(crate) mod custom;

use ring::digest::{Context, SHA256};

use crate::error::{Error, Result};
use crate::ids::CodecName;

pub(crate) use custom::{Codecs, check_custom_name};
pub use custom::{EncodeWrite, StreamCodec};

/// How a stream's or metadata blob's bytes are compressed before they are
/// encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Codec {
    /// Stored as given.
    None,
    /// One zstd frame at level [`ZSTD_LEVEL`]. Reading from an offset
    /// decompresses everything before it.
    Zstd,
    /// One zstd frame at level [`ZSTD_MAX_LEVEL`]: smaller, much slower to
    /// write, as fast to read.
    ZstdMax,
    /// Independent 256 KiB zstd frames followed by a standard zstd seekable
    /// skippable-frame table, enabling O(log F) random-access seeking via
    /// [`StreamReader`](crate::StreamReader), which then seeks without
    /// decompressing from the start.
    ZstdSeekable,
    /// A [`StreamCodec`] the application brings, by its
    /// [name](StreamCodec::name). A container writes and reads it once it
    /// is registered with [`Options::codec`](crate::Options::codec);
    /// [`Encoded::encode_with`] encodes with it outside one. A reader seeks
    /// in it by decoding from the start, as for [`Codec::Zstd`].
    Custom(CodecName),
}

/// The zstd level of [`Codec::Zstd`] and [`Codec::ZstdSeekable`].
pub const ZSTD_LEVEL: i32 = 3;
/// The zstd level of [`Codec::ZstdMax`].
pub const ZSTD_MAX_LEVEL: i32 = 19;
/// Plaintext bytes per independent frame in [`Codec::ZstdSeekable`].
pub const SEEKABLE_FRAME_SIZE: usize = 256 * 1024;

pub(crate) const SEEKABLE_SKIPPABLE_MAGIC: u32 = 0x184D_2A5E;
pub(crate) const SEEKABLE_FOOTER_MAGIC: u32 = 0x8F92_EAB1;
pub(crate) const SEEKABLE_FOOTER_LEN: usize = 9;

impl Codec {
    /// The name the index records the codec under: `"none"`, `"zstd"`,
    /// `"zstd-max"`, `"zstd-seekable"`, or a custom codec's own name.
    #[must_use]
    pub const fn name(self) -> CodecName {
        match self {
            Self::None => CodecName::new("none"),
            Self::Zstd => CodecName::new("zstd"),
            Self::ZstdMax => CodecName::new("zstd-max"),
            Self::ZstdSeekable => CodecName::new("zstd-seekable"),
            Self::Custom(name) => name,
        }
    }

    /// The codec named `name`: a built-in codec for a built-in name,
    /// otherwise [`Codec::Custom`].
    #[must_use]
    pub fn from_name(name: CodecName) -> Self {
        name.to_str()
            .and_then(Self::builtin)
            .unwrap_or(Self::Custom(name))
    }

    /// Whether this is a [`Codec::Custom`].
    #[must_use]
    pub const fn is_custom(self) -> bool {
        matches!(self, Self::Custom(_))
    }

    /// The built-in codec named `name`.
    pub(crate) fn builtin(name: &str) -> Option<Self> {
        match name {
            "none" => Some(Self::None),
            "zstd" => Some(Self::Zstd),
            "zstd-max" => Some(Self::ZstdMax),
            "zstd-seekable" => Some(Self::ZstdSeekable),
            _ => None,
        }
    }

    /// The codec's name as the index's `codec` column holds it.
    pub(crate) fn to_sql(self) -> String {
        self.name().to_string()
    }

    /// The codec an index `codec` column names.
    pub(crate) fn from_sql(name: &str) -> Result<Self> {
        if let Some(codec) = Self::builtin(name) {
            return Ok(codec);
        }
        match CodecName::try_new(name) {
            Ok(name) if !name.to_str().is_some_and(str::is_empty) => Ok(Self::Custom(name)),
            _ => Err(Error::corrupt(format!("unknown codec name {name:?}"))),
        }
    }

    pub(crate) fn level(self) -> Option<i32> {
        match self {
            Self::None | Self::Custom(_) => None,
            Self::Zstd | Self::ZstdSeekable => Some(ZSTD_LEVEL),
            Self::ZstdMax => Some(ZSTD_MAX_LEVEL),
        }
    }
}

/// A non-identity codec; used internally so [`Encoded`] cannot represent
/// uncompressed bytes with a mismatched `plain_size`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Compression {
    Zstd,
    ZstdMax,
    ZstdSeekable,
    Custom(CodecName),
}

impl Compression {
    fn of(codec: Codec) -> Option<Self> {
        match codec {
            Codec::None => None,
            Codec::Zstd => Some(Self::Zstd),
            Codec::ZstdMax => Some(Self::ZstdMax),
            Codec::ZstdSeekable => Some(Self::ZstdSeekable),
            Codec::Custom(name) => Some(Self::Custom(name)),
        }
    }

    fn as_codec(self) -> Codec {
        match self {
            Self::Zstd => Codec::Zstd,
            Self::ZstdMax => Codec::ZstdMax,
            Self::ZstdSeekable => Codec::ZstdSeekable,
            Self::Custom(name) => Codec::Custom(name),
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
    zstd::bulk::compress(plain, level).map_err(Error::Compression)
}

/// Encodes `plain` as independent [`SEEKABLE_FRAME_SIZE`] zstd frames with a
/// trailing standard zstd seekable table.
pub(crate) fn encode_zstd_seekable(plain: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(plain.len() / 2 + 64);
    let mut entries: Vec<(u32, u32)> = Vec::new();
    for chunk in plain.chunks(SEEKABLE_FRAME_SIZE) {
        let compressed = zstd::bulk::compress(chunk, ZSTD_LEVEL).map_err(Error::Compression)?;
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
///
/// It also carries the [content hash](Self::content_hash) of the plain
/// bytes when it was made from them, so a stream written from it records
/// one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    data: EncodedData,
    /// BLAKE3 of the plain bytes, for compressed data (for
    /// [`Codec::None`] it is the hash of the bytes themselves).
    content_hash: Option<[u8; 32]>,
}

impl Encoded {
    /// Encodes `plain` with exactly `codec`, even when compressing does not
    /// make it smaller: the stored codec then says how it was processed.
    /// See [`Self::compress`] to keep the smaller form instead, and
    /// [`Self::encode_with`] for a [`Codec::Custom`].
    ///
    /// # Errors
    ///
    /// [`Error::Compression`] if zstd fails; [`Error::Invalid`] for a
    /// [`Codec::Custom`], which has no implementation here.
    pub fn encode(plain: &[u8], codec: Codec) -> Result<Self> {
        let Some(compression) = Compression::of(codec) else {
            return Ok(Self::plain(plain.to_vec()));
        };
        // The content hash is computed while compressing.
        let (hash, bytes) = digest_alongside(plain, || match compression {
            Compression::Zstd => zstd_compress(plain, ZSTD_LEVEL),
            Compression::ZstdMax => zstd_compress(plain, ZSTD_MAX_LEVEL),
            Compression::ZstdSeekable => encode_zstd_seekable(plain),
            Compression::Custom(_) => Err(Error::Invalid(
                "a custom codec encodes with Encoded::encode_with",
            )),
        })?;
        Ok(Self {
            data: EncodedData::Compressed {
                compression,
                plain_size: plain.len() as u64,
                bytes,
            },
            content_hash: Some(hash),
        })
    }

    /// Compresses `plain` with `codec`, keeping it uncompressed
    /// ([`Codec::None`]) when that is not smaller, e.g. for a JPEG.
    ///
    /// # Errors
    ///
    /// As for [`Self::encode`].
    pub fn compress(plain: &[u8], codec: Codec) -> Result<Self> {
        Self::smaller(plain, Self::encode(plain, codec)?)
    }

    /// Encodes `plain` with exactly the custom `codec`, recorded as
    /// [`Codec::Custom`]`(codec.name())`, with the content hash of `plain`.
    /// A container writes it once the same codec is registered with
    /// [`Options::codec`](crate::Options::codec).
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] if the codec's name is not a valid custom name
    /// (see [`StreamCodec::name`]); [`Error::Compression`] if it fails.
    pub fn encode_with(plain: &[u8], codec: &dyn StreamCodec) -> Result<Self> {
        let name = codec.name();
        check_custom_name(name)?;
        let (hash, bytes) = digest_alongside(plain, || {
            let mut out = Vec::new();
            codec.encode(plain, &mut out).map_err(Error::Compression)?;
            Ok(out)
        })?;
        Ok(Self {
            data: EncodedData::Compressed {
                compression: Compression::Custom(name),
                plain_size: plain.len() as u64,
                bytes,
            },
            content_hash: Some(hash),
        })
    }

    /// [`Self::encode_with`], keeping `plain` uncompressed
    /// ([`Codec::None`]) when that is not smaller.
    ///
    /// # Errors
    ///
    /// As for [`Self::encode_with`].
    pub fn compress_with(plain: &[u8], codec: &dyn StreamCodec) -> Result<Self> {
        Self::smaller(plain, Self::encode_with(plain, codec)?)
    }

    /// `encoded`, or `plain` as it is when that is not larger.
    fn smaller(plain: &[u8], encoded: Self) -> Result<Self> {
        if encoded.codec() != Codec::None && encoded.as_bytes().len() >= plain.len() {
            return Ok(Self::plain(plain.to_vec()));
        }
        Ok(encoded)
    }

    /// Bytes stored as they are ([`Codec::None`]).
    #[must_use]
    pub fn plain(bytes: Vec<u8>) -> Self {
        Self {
            data: EncodedData::Raw(bytes),
            content_hash: None,
        }
    }

    /// Bytes already encoded with `codec`, e.g. copied from another store,
    /// that decode to `plain_size` bytes whose
    /// [content hash](Self::content_hash) is `content_hash`, if known. A
    /// stream written from it without a content hash records none.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for [`Codec::None`] when `plain_size` is not the
    /// bytes' length or `content_hash` is not theirs, or for a
    /// [`Codec::Custom`] whose name is not a valid custom name.
    pub fn from_parts(
        codec: Codec,
        bytes: Vec<u8>,
        plain_size: u64,
        content_hash: Option<[u8; 32]>,
    ) -> Result<Self> {
        let Some(compression) = Compression::of(codec) else {
            if plain_size != bytes.len() as u64 {
                return Err(Error::Invalid("uncompressed bytes with another plain size"));
            }
            if content_hash.is_some_and(|hash| hash != content_digest(&bytes)) {
                return Err(Error::Invalid(
                    "uncompressed bytes with another content hash",
                ));
            }
            return Ok(Self::plain(bytes));
        };
        if let Compression::Custom(name) = compression {
            check_custom_name(name)?;
        }
        Ok(Self {
            data: EncodedData::Compressed {
                compression,
                plain_size,
                bytes,
            },
            content_hash,
        })
    }

    /// How the bytes are encoded.
    #[must_use]
    pub fn codec(&self) -> Codec {
        match &self.data {
            EncodedData::Raw(_) => Codec::None,
            EncodedData::Compressed { compression, .. } => compression.as_codec(),
        }
    }

    /// Size after decoding.
    #[must_use]
    pub fn plain_size(&self) -> u64 {
        match &self.data {
            EncodedData::Raw(bytes) => bytes.len() as u64,
            EncodedData::Compressed { plain_size, .. } => *plain_size,
        }
    }

    /// The stored bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        match &self.data {
            EncodedData::Raw(bytes) | EncodedData::Compressed { bytes, .. } => bytes,
        }
    }

    /// The stored bytes, taken out.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        match self.data {
            EncodedData::Raw(bytes) | EncodedData::Compressed { bytes, .. } => bytes,
        }
    }

    /// BLAKE3 of the plain (decoded) bytes, as
    /// [`StreamInfo::content_hash`](crate::StreamInfo) records it: known
    /// when this was made from plain bytes ([`Self::encode`],
    /// [`Self::compress`]) or given to [`Self::from_parts`]. For
    /// [`Codec::None`] it is always known, and hashed on each call.
    #[must_use]
    pub fn content_hash(&self) -> Option<[u8; 32]> {
        match &self.data {
            EncodedData::Raw(bytes) => Some(content_digest(bytes)),
            EncodedData::Compressed { .. } => self.content_hash,
        }
    }

    /// The hash recorded for compressed data, without hashing raw bytes.
    pub(crate) fn known_content_hash(&self) -> Option<[u8; 32]> {
        self.content_hash
    }

    /// The plain bytes. A [`Codec::Custom`] decodes with
    /// [`Self::decode_with`].
    ///
    /// # Errors
    ///
    /// [`Error::Corrupt`] if the bytes do not decode to the plain size;
    /// [`Error::CodecUnavailable`] for a [`Codec::Custom`].
    pub fn decode(self) -> Result<Vec<u8>> {
        self.decode_in(&Codecs::default())
    }

    /// The plain bytes, decoded with `codec` when they are encoded with
    /// that custom codec (built-in codecs decode as with [`Self::decode`]).
    ///
    /// # Errors
    ///
    /// [`Error::CodecUnavailable`] if they are encoded with another custom
    /// codec; [`Error::Corrupt`] if they do not decode to the plain size.
    pub fn decode_with(self, codec: &dyn StreamCodec) -> Result<Vec<u8>> {
        match self.data {
            EncodedData::Compressed {
                compression: Compression::Custom(name),
                plain_size,
                bytes,
            } => {
                if codec.name() != name {
                    return Err(Error::CodecUnavailable(name));
                }
                custom::decode_custom(codec, &bytes, plain_size)
            }
            _ => self.decode(),
        }
    }

    /// The plain bytes, a custom codec decoding with its implementation in
    /// `codecs`.
    pub(crate) fn decode_in(self, codecs: &Codecs) -> Result<Vec<u8>> {
        match self.data {
            EncodedData::Raw(bytes) => Ok(bytes),
            EncodedData::Compressed {
                compression: Compression::Custom(name),
                plain_size,
                bytes,
            } => {
                let codec = codecs
                    .for_read(Codec::Custom(name))?
                    .ok_or(Error::CodecUnavailable(name))?;
                custom::decode_custom(&**codec, &bytes, plain_size)
            }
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
    #[must_use]
    pub fn digest(&self) -> [u8; 32] {
        content_digest(self.as_bytes())
    }
}

/// BLAKE3 of the plain bytes `stored` decodes to with `codec` (a custom
/// one from `codecs`), streamed through the decoder in constant memory.
pub(crate) fn plain_hash_of(stored: &[u8], codec: Codec, codecs: &Codecs) -> Result<[u8; 32]> {
    if codec == Codec::None {
        return Ok(content_digest(stored));
    }
    if let Some(custom) = codecs.for_read(codec)? {
        return custom::plain_hash_custom(&**custom, stored);
    }
    let mut decoder =
        zstd::stream::read::Decoder::new(stored).map_err(|_| Error::corrupt("stream decoder"))?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut decoder, &mut hasher)
        .map_err(|_| Error::corrupt("stream failed to decompress"))?;
    Ok(*hasher.finalize().as_bytes())
}

/// From this many bytes on, a digest is hashed on every core, and while
/// the pages are written.
const PARALLEL_MIN: usize = 1 << 20;

/// The content digest of a stream's stored bytes
/// ([`StreamInfo::digest`](crate::StreamInfo)): BLAKE3-256. Unlike SHA-256,
/// BLAKE3 is a tree hash, so one large input is hashed on every core.
#[must_use]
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

/// A stream's seal ([`crate::index::toc`]): SHA-256 over the GCM tags of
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
